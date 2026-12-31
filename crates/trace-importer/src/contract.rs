//! 将人工确认后的映射方案（MappingPlan）物化为审钱钱标准合同 v1（StandardWorkbook），
//! 并支持导出标准合同 v1 XLSX 留底（保留原表名、原行号与核验状态）。

use crate::mapper::{ImportAnalysis, MappingPlan, TableMode};
use crate::normalize::{
    format_cents_plain, parse_account_cell, parse_amount_cell, parse_date_time_cell,
};
use crate::reader::{col_letter, CellVal, FormulaCell};
use crate::schema::{normalize_currency, parse_direction_text, FieldRole, RULES_VERSION};
use rust_xlsxwriter::{Color, Format, Workbook};
use std::collections::BTreeMap;
use std::path::Path;

pub const CONTRACT_META_KEYS: [&str; 13] = [
    "格式版本",
    "本方账号",
    "本方户名",
    "币种",
    "金额单位",
    "来源类型",
    "原件编号",
    "原件摘要",
    "提取版本",
    "查询起日",
    "查询止日",
    "期初余额",
    "完整性依据",
];

pub const CONTRACT_HEAD_COLS: [&str; 14] = [
    "交易日期",
    "交易时间",
    "方向",
    "金额",
    "交易后余额",
    "对方账号",
    "对方户名",
    "银行参考号",
    "摘要",
    "原表名",
    "原行号",
    "原页码",
    "页内序号",
    "核验状态",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandardRow {
    pub trade_date: String,
    pub trade_time: String,
    pub direction: String, // "收" 或 "付"
    pub amount: String,    // 正数元，两位小数
    pub balance: String,   // 空或元，两位小数
    pub self_card: String, // 本行原始交易卡号（与主账号独立保留）
    pub counter_account: String,
    pub counter_name: String,
    pub counter_bank: String,
    pub bank_ref: String,
    pub summary: String,
    pub extra_clues: String, // 扩展审计线索（交易渠道/扩充备注/商户/第三方订单号/IP/MAC等）
    pub orig_sheet: String,
    pub orig_row: usize, // 1-based physical row in original file
    pub orig_page: String,
    pub page_seq: String,
    pub verify_status: String, // "已核" / "异常" / "未核"
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormalizedIssue {
    pub sheet: String,
    pub row: usize,
    pub col: String,
    pub code: String,
    pub raw_value: String,
    pub detail: String,
    pub raw_line: String,
    pub rough_stamp: String,
    pub rough_amount: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MaterializedRow {
    Valid(StandardRow),
    Quarantine {
        issue: NormalizedIssue,
        row_for_export: StandardRow,
    },
}

#[derive(Clone, Debug)]
pub struct StandardWorkbook {
    pub original_hash: String,
    pub original_name: String,
    pub meta: BTreeMap<String, String>,
    pub rows: Vec<MaterializedRow>,
    pub formula_holds: Vec<FormulaCell>,
    pub warnings: Vec<String>,
    pub excluded_footer_count: usize,
}

impl StandardWorkbook {
    /// 导出为审钱钱标准合同 v1 `.xlsx`（两张工作表：「来源」+「流水」），便于审计底稿留存与复核。
    pub fn export_standard_xlsx(&self, out_path: &Path) -> Result<(), String> {
        if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败：{e}"))?;
        }
        let mut wb = Workbook::new();
        let hdr_fmt = Format::new()
            .set_bold()
            .set_background_color(Color::RGB(0x18465c))
            .set_font_color(Color::White);

        let s_meta = wb.add_worksheet();
        s_meta
            .set_name("来源")
            .map_err(|e| format!("创建来源表失败：{e}"))?;
        let _ = s_meta.set_column_width(0, 20);
        let _ = s_meta.set_column_width(1, 48);
        for (i, k) in CONTRACT_META_KEYS.iter().enumerate() {
            s_meta
                .write_string_with_format(i as u32, 0, *k, &hdr_fmt)
                .map_err(|e| format!("写入来源键失败：{e}"))?;
            let v = self.meta.get(*k).map(String::as_str).unwrap_or("");
            s_meta
                .write_string(i as u32, 1, v)
                .map_err(|e| format!("写入来源值失败：{e}"))?;
        }

        let s_ledger = wb.add_worksheet();
        s_ledger
            .set_name("流水")
            .map_err(|e| format!("创建流水表失败：{e}"))?;
        let _ = s_ledger.set_freeze_panes(1, 2);
        for (i, k) in CONTRACT_HEAD_COLS.iter().enumerate() {
            let _ = s_ledger.set_column_width(i as u16, 18);
            s_ledger
                .write_string_with_format(0, i as u16, *k, &hdr_fmt)
                .map_err(|e| format!("写入流水表头失败：{e}"))?;
        }

        for (idx, item) in self.rows.iter().enumerate() {
            let r = match item {
                MaterializedRow::Valid(sr) => sr,
                MaterializedRow::Quarantine { row_for_export, .. } => row_for_export,
            };
            let export_summary = if r.extra_clues.is_empty() {
                r.summary.clone()
            } else if r.summary.is_empty() {
                format!("[扩展线索: {}]", r.extra_clues)
            } else {
                format!("{} [扩展线索: {}]", r.summary, r.extra_clues)
            };
            let vals = [
                r.trade_date.as_str(),
                r.trade_time.as_str(),
                r.direction.as_str(),
                r.amount.as_str(),
                r.balance.as_str(),
                r.counter_account.as_str(),
                r.counter_name.as_str(),
                r.bank_ref.as_str(),
                export_summary.as_str(),
                r.orig_sheet.as_str(),
                &r.orig_row.to_string(),
                r.orig_page.as_str(),
                r.page_seq.as_str(),
                r.verify_status.as_str(),
            ];
            let excel_row = idx as u32 + 1;
            for (c, val) in vals.iter().enumerate() {
                s_ledger
                    .write_string(excel_row, c as u16, *val)
                    .map_err(|e| format!("写入流水第{}行失败：{e}", excel_row + 1))?;
            }
        }

        wb.save(out_path)
            .map_err(|e| format!("保存标准合同 XLSX 失败：{e}"))?;
        Ok(())
    }
}

/// 根据人工确认的 `MappingPlan` 将原始表格归一为 `StandardWorkbook`。
/// 若仍有未解决的列冲突或缺失本方账号/核心列，直接返回中文错误原因，绝不静默猜测。
pub fn materialize(
    analysis: &ImportAnalysis,
    plan: &MappingPlan,
) -> Result<StandardWorkbook, String> {
    if plan.sheet_index >= analysis.workbook.sheets.len() {
        return Err("选中的工作表编号无效".into());
    }
    if plan.sheet_index != analysis.selected_sheet {
        return Err("当前分析结果与所选工作表不一致，请先切换工作表重新识别".into());
    }
    if analysis.header_row_idx.is_none() {
        return Err("所选工作表未检测到流水表头，请切换正确的工作表".into());
    }

    let (eff_maps, eff_conflicts, mode) = analysis.effective_mappings(plan);
    if !eff_conflicts.is_empty() {
        let names: Vec<String> = eff_conflicts
            .iter()
            .map(|c| format!("{}({})", c.role.label(), c.role.code()))
            .collect();
        return Err(format!(
            "存在未解决的列冲突：{}。请在映射微调框显式指定列号后再继续",
            names.join("、")
        ));
    }

    let col_of = |role: FieldRole| -> Option<usize> {
        eff_maps
            .iter()
            .find(|m| m.role == role)
            .and_then(|m| m.col_idx)
    };

    let date_col = col_of(FieldRole::TradeDate)
        .ok_or_else(|| "缺少「交易日期」列映射，请显式指定".to_owned())?;
    if mode == TableMode::Unknown {
        return Err(
            "未明确金额/方向列映射（须提供「金额+方向」「收入+支出分列」「有符号金额」或「付款方+收款方+金额」之一）"
                .into(),
        );
    }

    let owner_trimmed = plan.owner_account.trim();
    if owner_trimmed.is_empty()
        && col_of(FieldRole::SelfAccount).is_none()
        && col_of(FieldRole::SelfCard).is_none()
    {
        return Err("缺少「本方主账号/卡号」：请先在界面填写本方账号或卡号，或映射本方列".into());
    }
    if !owner_trimmed.is_empty() && crate::normalize::is_scientific_notation(owner_trimmed) {
        return Err("本方账号为科学计数法文本，疑似精度丢失，禁止猜测还原".into());
    }

    let sheet = &analysis.workbook.sheets[analysis.selected_sheet];
    let time_col = col_of(FieldRole::TradeTime);
    let dir_col = col_of(FieldRole::Direction);
    let amt_col = col_of(FieldRole::Amount);
    let inc_col = col_of(FieldRole::IncomeAmount);
    let exp_col = col_of(FieldRole::ExpenseAmount);
    let bal_col = col_of(FieldRole::Balance);
    let self_acct_col = col_of(FieldRole::SelfAccount);
    let self_card_col = col_of(FieldRole::SelfCard);
    let self_name_col = col_of(FieldRole::SelfName);
    let other_acct_col = col_of(FieldRole::CounterAccount);
    let other_name_col = col_of(FieldRole::CounterName);
    let other_bank_col = col_of(FieldRole::CounterBank);
    let payer_acct_col = col_of(FieldRole::PayerAccount);
    let payer_name_col = col_of(FieldRole::PayerName);
    let payee_acct_col = col_of(FieldRole::PayeeAccount);
    let payee_name_col = col_of(FieldRole::PayeeName);
    let ref_col = col_of(FieldRole::BankRef);
    let summary_col = col_of(FieldRole::Summary);
    let curr_col = col_of(FieldRole::Currency);

    let confirmed_cards: std::collections::BTreeSet<String> =
        plan.parsed_cards().into_iter().collect();
    let eff_mapped_cols: std::collections::BTreeSet<usize> =
        eff_maps.iter().filter_map(|m| m.col_idx).collect();
    let active_extra_cols: Vec<(usize, String)> = analysis
        .extra_clue_columns
        .iter()
        .filter(|(idx, _)| !eff_mapped_cols.contains(idx))
        .cloned()
        .collect();

    let mut effective_owner = owner_trimmed.to_owned();
    let mut effective_owner_name = plan.owner_name.trim().to_owned();
    let mut currency = normalize_currency(&plan.currency);

    let mut materialized: Vec<MaterializedRow> = Vec::new();
    let slice = sheet
        .rows
        .get(analysis.data_start_idx..analysis.data_end_exclusive)
        .unwrap_or(&[]);

    // 预先探测单账户方向模式下，全表「借/付」行的正负号习惯：
    // - 绝大多数银行正常借方金额为正数，负数为红字冲正（借方 -5000 表示资金回冲 +5000）；
    // - 少数银行习惯全表支出全部带负号（此时全表不存在正数借方行）。
    let has_positive_debit = if mode == TableMode::SingleAccountDirection {
        slice.iter().any(|row| {
            let dir_txt = dir_col
                .and_then(|c| row.get(c))
                .map(CellVal::display_text)
                .unwrap_or_default();
            if parse_direction_text(&dir_txt) == Some(false) {
                amt_col
                    .and_then(|c| {
                        parse_amount_cell(row.get(c), plan.amount_unit)
                            .ok()
                            .flatten()
                    })
                    .is_some_and(|v| v > 0)
            } else {
                false
            }
        })
    } else {
        true
    };

    // 若用户确认倒序重排，则保留每条记录原始物理行号，按原行逆序迭代
    let row_indices: Vec<usize> = if plan.reverse_order {
        (0..slice.len()).rev().collect()
    } else {
        (0..slice.len()).collect()
    };

    for rel_i in row_indices {
        let row = &slice[rel_i];
        if row.iter().all(CellVal::is_empty) {
            continue;
        }
        let phys_row = sheet.physical_row(analysis.data_start_idx + rel_i);
        let raw_line = make_raw_line(row, &analysis.headers);

        let get_cell = |c: Option<usize>| c.and_then(|i| row.get(i));
        let get_text = |c: Option<usize>| {
            c.and_then(|i| row.get(i))
                .map(CellVal::display_text)
                .unwrap_or_default()
        };

        // 从行内首条有效记录补齐本方户名/币种（仅当计划未填时）
        if effective_owner_name.is_empty() {
            let n = get_text(self_name_col);
            if !n.is_empty() {
                effective_owner_name = n;
            }
        }
        if let Some(cc) = curr_col {
            let rc = get_text(Some(cc));
            if !rc.is_empty() {
                let norm_c = normalize_currency(&rc);
                if norm_c != currency && plan.currency.trim().is_empty() {
                    currency = norm_c;
                }
            }
        }

        let rough_date = get_text(Some(date_col));
        let rough_time = get_text(time_col);
        let rough_stamp = if rough_time.is_empty() {
            rough_date.clone()
        } else {
            format!("{rough_date} {rough_time}")
        };
        let rough_amount = amt_col
            .and_then(|c| {
                parse_amount_cell(row.get(c), plan.amount_unit)
                    .ok()
                    .flatten()
            })
            .map(i64::abs);

        let build_extra_clues =
            |row_self_card: &str, row_other_bank: &str, reversal_tag: Option<&str>| -> String {
                let mut parts = Vec::new();
                if !row_self_card.is_empty() {
                    parts.push(format!("卡号={row_self_card}"));
                } else if self_card_col.is_some() {
                    // 显式保留账户级无卡流水（如结息、计息、账户费）标记，避免按卡筛选时遗漏
                    parts.push("卡号=(无卡/主账户)".into());
                }
                if let Some(tag) = reversal_tag {
                    parts.push(format!("冲正红字={tag}"));
                }
                if !row_other_bank.is_empty() {
                    parts.push(format!("对方行={row_other_bank}"));
                }
                for (c_idx, col_name) in &active_extra_cols {
                    let val = row
                        .get(*c_idx)
                        .map(CellVal::display_text)
                        .unwrap_or_default();
                    if !val.is_empty() {
                        parts.push(format!("{col_name}={val}"));
                    }
                }
                parts.join(" | ")
            };

        let make_quarantine = |col: &str, code: &str, raw_val: String, detail: String| {
            let row_card = get_text(self_card_col);
            let row_bank = get_text(other_bank_col);
            let export_row = StandardRow {
                trade_date: rough_date.clone(),
                trade_time: rough_time.clone(),
                direction: String::new(),
                amount: rough_amount.map(format_cents_plain).unwrap_or_default(),
                balance: get_text(bal_col),
                self_card: row_card.clone(),
                counter_account: get_text(other_acct_col),
                counter_name: get_text(other_name_col),
                counter_bank: row_bank.clone(),
                bank_ref: get_text(ref_col),
                summary: get_text(summary_col),
                extra_clues: build_extra_clues(&row_card, &row_bank, None),
                orig_sheet: sheet.name.clone(),
                orig_row: phys_row,
                orig_page: String::new(),
                page_seq: String::new(),
                verify_status: "异常".into(),
            };
            MaterializedRow::Quarantine {
                issue: NormalizedIssue {
                    sheet: sheet.name.clone(),
                    row: phys_row,
                    col: col.to_owned(),
                    code: code.to_owned(),
                    raw_value: raw_val,
                    detail,
                    raw_line: raw_line.clone(),
                    rough_stamp: rough_stamp.clone(),
                    rough_amount,
                },
                row_for_export: export_row,
            }
        };

        // 若有本方账号列，先检验本方账号单元格安全性；
        // 若用户确认了「主账号 + 关联卡号」，允许行内账号列取主账号或已确认的关联卡号（兼容把卡号写在「账号」列的银行）。
        let mut row_self_card = String::new();
        if let Some(cc) = self_card_col {
            match parse_account_cell(row.get(cc)) {
                Ok(c_val) => {
                    if effective_owner.is_empty() && !c_val.is_empty() {
                        effective_owner = c_val.clone();
                    }
                    row_self_card = c_val;
                }
                Err((code, detail)) => {
                    materialized.push(make_quarantine(
                        "本方卡号",
                        code,
                        get_text(Some(cc)),
                        detail,
                    ));
                    continue;
                }
            }
        }
        if let Some(sc) = self_acct_col {
            match parse_account_cell(row.get(sc)) {
                Ok(a) if !a.is_empty() => {
                    if effective_owner.is_empty() {
                        effective_owner = a;
                    } else if a != effective_owner && !confirmed_cards.contains(&a) {
                        materialized.push(make_quarantine(
                            "本方账号",
                            "OWNER_MISMATCH",
                            a,
                            format!(
                                "行内本方账号与已确认主账号（{effective_owner}）及关联卡号均不一致"
                            ),
                        ));
                        continue;
                    } else if a != effective_owner && row_self_card.is_empty() {
                        row_self_card = a;
                    }
                }
                Ok(_) => {}
                Err((code, detail)) => {
                    materialized.push(make_quarantine(
                        "本方账号",
                        code,
                        get_text(Some(sc)),
                        detail,
                    ));
                    continue;
                }
            }
        }

        // 1. 解析日期与时间
        let (date, time_opt) =
            match parse_date_time_cell(get_cell(Some(date_col)), get_cell(time_col)) {
                Ok(v) => v,
                Err((code, detail)) => {
                    materialized.push(make_quarantine(
                        if code == "INVALID_TIME" {
                            "交易时间"
                        } else {
                            "交易日期"
                        },
                        code,
                        if code == "INVALID_TIME" {
                            rough_time.clone()
                        } else {
                            rough_date.clone()
                        },
                        detail,
                    ));
                    continue;
                }
            };

        let row_summary_text = get_text(summary_col);
        let row_is_reversal_hint = is_reversal_text(&row_summary_text)
            || active_extra_cols.iter().any(|(c_idx, _)| {
                row.get(*c_idx)
                    .map(CellVal::display_text)
                    .is_some_and(|t| is_reversal_text(&t))
            });

        // 2. 按模式解析方向、金额、对手账号/户名与可选红字冲正标记
        let resolved: Result<
            (bool, i64, String, String, Option<String>),
            (&str, &str, String, String),
        > = match mode {
            TableMode::SingleAccountDirection => (|| {
                let raw_dir = get_text(dir_col);
                let base_is_in = parse_direction_text(&raw_dir).ok_or((
                    "方向",
                    "INVALID_DIRECTION",
                    raw_dir.clone(),
                    format!("无法识别的方向取值：「{raw_dir}」"),
                ))?;
                let amt = parse_amount_cell(get_cell(amt_col), plan.amount_unit)
                    .map_err(|(c, d)| ("金额", c, get_text(amt_col), d))?
                    .ok_or(("金额", "EMPTY_AMOUNT", get_text(amt_col), "金额为空".into()))?;
                if amt == 0 {
                    return Err((
                        "金额",
                        "NON_POSITIVE_AMOUNT",
                        get_text(amt_col),
                        "金额为零".into(),
                    ));
                }
                let (effective_is_in, reversal_tag) = if amt < 0 {
                    if base_is_in {
                        // 贷方负数：红字冲正，实际账面资金减少（付）
                        (
                            false,
                            Some(format!("贷方负数({})", format_cents_plain(amt))),
                        )
                    } else if has_positive_debit || row_is_reversal_hint {
                        // 借方负数且同表正常借方为正数（或摘要标明冲正/抹账/红字）：
                        // 借方红字冲正，实际账面资金回冲增加（收）
                        (true, Some(format!("借方负数({})", format_cents_plain(amt))))
                    } else {
                        // 全表借方均带负号（支出自带负号的银行格式）
                        (false, None)
                    }
                } else {
                    (base_is_in, None)
                };
                let other_acct = parse_account_cell(get_cell(other_acct_col))
                    .map_err(|(c, d)| ("对方账号", c, get_text(other_acct_col), d))?;
                let other_name = get_text(other_name_col);
                Ok((
                    effective_is_in,
                    amt.abs(),
                    other_acct,
                    other_name,
                    reversal_tag,
                ))
            })(),
            TableMode::SingleAccountSplitAmt => (|| {
                let inc = parse_amount_cell(get_cell(inc_col), plan.amount_unit)
                    .map_err(|(c, d)| ("收入/贷方金额", c, get_text(inc_col), d))?;
                let exp = parse_amount_cell(get_cell(exp_col), plan.amount_unit)
                    .map_err(|(c, d)| ("支出/借方金额", c, get_text(exp_col), d))?;
                let inc_nz = inc.filter(|&v| v != 0);
                let exp_nz = exp.filter(|&v| v != 0);
                let (is_in, amt, reversal_tag) = match (inc_nz, exp_nz) {
                    (Some(v), None) if v > 0 => (true, v, None),
                    (Some(v), None) => (
                        false,
                        v.abs(),
                        Some(format!("贷方负数({})", format_cents_plain(v))),
                    ),
                    (None, Some(v)) if v > 0 => (false, v, None),
                    (None, Some(v)) => (
                        true,
                        v.abs(),
                        Some(format!("借方负数({})", format_cents_plain(v))),
                    ),
                    _ => {
                        return Err((
                            "借方/贷方",
                            "DEBIT_CREDIT_CONFLICT",
                            format!("借方={} / 贷方={}", get_text(exp_col), get_text(inc_col)),
                            "收入列与支出列同时有值或同时为空/零".into(),
                        ));
                    }
                };
                let other_acct = parse_account_cell(get_cell(other_acct_col))
                    .map_err(|(c, d)| ("对方账号", c, get_text(other_acct_col), d))?;
                let other_name = get_text(other_name_col);
                Ok((is_in, amt, other_acct, other_name, reversal_tag))
            })(),
            TableMode::SingleAccountSignedAmt => (|| {
                let amt = parse_amount_cell(get_cell(amt_col), plan.amount_unit)
                    .map_err(|(c, d)| ("金额", c, get_text(amt_col), d))?
                    .ok_or(("金额", "EMPTY_AMOUNT", get_text(amt_col), "金额为空".into()))?;
                if amt == 0 {
                    return Err((
                        "金额",
                        "NON_POSITIVE_AMOUNT",
                        get_text(amt_col),
                        "金额为零".into(),
                    ));
                }
                let is_in = amt > 0;
                let other_acct = parse_account_cell(get_cell(other_acct_col))
                    .map_err(|(c, d)| ("对方账号", c, get_text(other_acct_col), d))?;
                let other_name = get_text(other_name_col);
                Ok((is_in, amt.abs(), other_acct, other_name, None))
            })(),
            TableMode::DualParty => (|| {
                let payer_acct = parse_account_cell(get_cell(payer_acct_col))
                    .map_err(|(c, d)| ("付款方账号", c, get_text(payer_acct_col), d))?;
                let payee_acct = parse_account_cell(get_cell(payee_acct_col))
                    .map_err(|(c, d)| ("收款方账号", c, get_text(payee_acct_col), d))?;
                let payer_name = get_text(payer_name_col);
                let payee_name = get_text(payee_name_col);
                let amt = if let Some(ac) = amt_col {
                    parse_amount_cell(row.get(ac), plan.amount_unit)
                        .map_err(|(c, d)| ("金额", c, get_text(Some(ac)), d))?
                        .ok_or((
                            "金额",
                            "EMPTY_AMOUNT",
                            get_text(Some(ac)),
                            "金额为空".into(),
                        ))?
                } else {
                    return Err((
                        "金额",
                        "EMPTY_AMOUNT",
                        String::new(),
                        "双端模式缺少金额列".into(),
                    ));
                };
                if amt == 0 {
                    return Err((
                        "金额",
                        "NON_POSITIVE_AMOUNT",
                        get_text(amt_col),
                        "金额为零".into(),
                    ));
                }
                let is_self =
                    |acct: &str| acct == effective_owner || confirmed_cards.contains(acct);
                let (base_is_in, other_acct, other_name) =
                    if is_self(&payer_acct) && !is_self(&payee_acct) {
                        (false, payee_acct, payee_name)
                    } else if is_self(&payee_acct) && !is_self(&payer_acct) {
                        (true, payer_acct, payer_name)
                    } else if let Some(dc) = dir_col {
                        let raw_dir = get_text(Some(dc));
                        let is_in = parse_direction_text(&raw_dir).ok_or((
                            "方向",
                            "OWNER_MISMATCH_IN_DUAL_PARTY",
                            format!("付={payer_acct}, 收={payee_acct}"),
                            "付款方与收款方均无法唯一匹配本方账号，且方向列无法识别".into(),
                        ))?;
                        if is_in {
                            (true, payer_acct, payer_name)
                        } else {
                            (false, payee_acct, payee_name)
                        }
                    } else {
                        return Err((
                            "付款方/收款方",
                            "OWNER_MISMATCH_IN_DUAL_PARTY",
                            format!("付={payer_acct}, 收={payee_acct}"),
                            format!(
                            "付款方与收款方均未唯一匹配本方账号（{effective_owner}），无法判定方向"
                        ),
                        ));
                    };
                let (effective_is_in, reversal_tag) = if amt < 0 {
                    (
                        !base_is_in,
                        Some(format!("双端红字({})", format_cents_plain(amt))),
                    )
                } else {
                    (base_is_in, None)
                };
                Ok((
                    effective_is_in,
                    amt.abs(),
                    other_acct,
                    other_name,
                    reversal_tag,
                ))
            })(),
            TableMode::Unknown => unreachable!(),
        };

        let (is_in, amount_cents, other_acct, other_name, reversal_tag) = match resolved {
            Ok(v) => v,
            Err((col, code, raw_val, detail)) => {
                materialized.push(make_quarantine(col, code, raw_val, detail));
                continue;
            }
        };

        // 3. 解析交易后余额（可空）
        let bal_cents = match parse_amount_cell(get_cell(bal_col), plan.amount_unit) {
            Ok(v) => v,
            Err((code, detail)) => {
                materialized.push(make_quarantine(
                    "交易后余额",
                    code,
                    get_text(bal_col),
                    detail,
                ));
                continue;
            }
        };

        let other_bank = get_text(other_bank_col);
        let extra_clues = build_extra_clues(&row_self_card, &other_bank, reversal_tag.as_deref());

        materialized.push(MaterializedRow::Valid(StandardRow {
            trade_date: date.format("%Y-%m-%d").to_string(),
            trade_time: time_opt
                .map(|t| t.format("%H:%M:%S").to_string())
                .unwrap_or_default(),
            direction: if is_in { "收".into() } else { "付".into() },
            amount: format_cents_plain(amount_cents),
            balance: bal_cents.map(format_cents_plain).unwrap_or_default(),
            self_card: row_self_card,
            counter_account: other_acct,
            counter_name: other_name,
            counter_bank: other_bank,
            bank_ref: get_text(ref_col),
            summary: get_text(summary_col),
            extra_clues,
            orig_sheet: sheet.name.clone(),
            orig_row: phys_row,
            orig_page: String::new(),
            page_seq: String::new(),
            verify_status: "已核".into(),
        }));
    }

    if effective_owner.is_empty() {
        return Err("未能确定本方账号，请手动填写本方账号后再预检".into());
    }

    // 整理期初余额（若在元/万元口径下存在）
    let opening_bal_norm = if plan.opening_balance.trim().is_empty() {
        String::new()
    } else {
        match crate::normalize::parse_decimal_cents_text(&plan.opening_balance, plan.amount_unit) {
            Ok(c) => format_cents_plain(c),
            Err((_, d)) => return Err(format!("期初余额格式无效：{d}")),
        }
    };

    let mut meta = BTreeMap::new();
    meta.insert("格式版本".into(), "1".into());
    meta.insert("本方账号".into(), effective_owner);
    meta.insert("本方户名".into(), effective_owner_name);
    meta.insert("币种".into(), currency);
    meta.insert("金额单位".into(), "元".into());
    meta.insert(
        "来源类型".into(),
        match analysis.workbook.kind {
            crate::reader::FileKind::Csv => "银行CSV".into(),
            _ => "银行表格".into(),
        },
    );
    meta.insert(
        "原件编号".into(),
        if plan.source_id.trim().is_empty() {
            analysis.workbook.path_name.clone()
        } else {
            plan.source_id.trim().to_owned()
        },
    );
    meta.insert("原件摘要".into(), analysis.workbook.hash.clone());
    meta.insert("提取版本".into(), format!("trace-importer/{RULES_VERSION}"));
    meta.insert("查询起日".into(), plan.period_start.trim().to_owned());
    meta.insert("查询止日".into(), plan.period_end.trim().to_owned());
    meta.insert("期初余额".into(), opening_bal_norm);
    let cards_note = if plan.owner_cards.trim().is_empty() {
        String::new()
    } else {
        format!("，关联卡号={}", plan.owner_cards.trim())
    };
    meta.insert(
        "完整性依据".into(),
        format!(
            "引导映射确认（{}，表={}，倒序重排={}，排除尾行={}{cards_note}）",
            analysis.workbook.kind.label(),
            sheet.name,
            if plan.reverse_order { "是" } else { "否" },
            analysis.excluded_footer_rows.len()
        ),
    );

    Ok(StandardWorkbook {
        original_hash: analysis.workbook.hash.clone(),
        original_name: analysis.workbook.path_name.clone(),
        meta,
        rows: materialized,
        formula_holds: sheet.formulas.clone(),
        warnings: analysis.workbook.warnings.clone(),
        excluded_footer_count: analysis.excluded_footer_rows.len(),
    })
}

fn is_reversal_text(s: &str) -> bool {
    ["冲正", "抹账", "抹帐", "红字", "冲销", "反交易"]
        .iter()
        .any(|k| s.contains(k))
}

fn make_raw_line(row: &[CellVal], headers: &[String]) -> String {
    row.iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let v = c.display_text();
            if v.is_empty() {
                None
            } else {
                let name = headers
                    .get(i)
                    .filter(|s| !s.trim().is_empty())
                    .cloned()
                    .unwrap_or_else(|| format!("{}列", col_letter(i)));
                Some(format!("{name}={v}"))
            }
        })
        .collect::<Vec<_>>()
        .join(" | ")
}
