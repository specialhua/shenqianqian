//! 表头列映射、表格模式判定、样本提取、冲突检测与人工确认方案（MappingPlan）。

use crate::normalize::{
    looks_like_date_value, looks_like_pure_time_value, parse_amount_cell, parse_date_time_cell,
};
use crate::reader::{col_letter, CellVal, RawSheet, RawWorkbook};
use crate::rules::RuleBundle;
use crate::schema::{
    blocked_header_reason, is_extra_clue_header, match_header_roles, normalize_currency,
    normalize_header, AmountUnit, FieldRole, RuleTier,
};
use crate::structure::{
    classify_sheets, detect_footer_rows, detect_header_row, extract_meta_from_rows, merge_meta,
    ExcludedRow, ExtractedMeta, SheetSummary,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableMode {
    SingleAccountDirection,
    SingleAccountSplitAmt,
    SingleAccountSignedAmt,
    DualParty,
    Unknown,
}

impl TableMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::SingleAccountDirection => "单账户流水（方向列 + 金额列）",
            Self::SingleAccountSplitAmt => "单账户流水（借贷 / 收支分列）",
            Self::SingleAccountSignedAmt => "单账户流水（有符号金额列）",
            Self::DualParty => "双端收付流水（付款方 / 收款方并列）",
            Self::Unknown => "未明确金额或方向模式（需人工指定列映射）",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchKind {
    AutoPrimary,
    AutoFallback,
    Manual,
    Conflict,
    Unmapped,
}

impl MatchKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::AutoPrimary => "自动(主词)",
            Self::AutoFallback => "自动(候补)",
            Self::Manual => "人工指定",
            Self::Conflict => "冲突待选",
            Self::Unmapped => "未映射",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnMapping {
    pub role: FieldRole,
    pub col_idx: Option<usize>,
    pub header_text: String,
    pub match_kind: MatchKind,
    pub candidates: Vec<(usize, String)>,
    pub samples: Vec<String>,
    pub unit_hint: Option<AmountUnit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MappingConflict {
    pub role: FieldRole,
    pub detail: String,
    pub candidate_cols: Vec<(usize, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MappingPlan {
    pub sheet_index: usize,
    pub owner_account: String,
    pub owner_cards: String,
    pub owner_name: String,
    pub currency: String,
    pub period_start: String,
    pub period_end: String,
    pub opening_balance: String,
    pub source_id: String,
    pub reverse_order: bool,
    pub amount_unit: AmountUnit,
    /// 多卡流水是否已获人工显式确认归并到同一主账号账簿；未确认时严禁自动合账。
    pub confirm_multi_card_merge: bool,
    pub column_overrides: BTreeMap<FieldRole, Option<usize>>,
}

impl MappingPlan {
    pub fn parsed_cards(&self) -> Vec<String> {
        self.owner_cards
            .split([',', '，', ';', '；', ' '])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

#[derive(Clone, Debug)]
pub struct ImportAnalysis {
    pub is_standard_contract: bool,
    pub rules_version: String,
    pub rules_digest: String,
    pub rules_source: String,
    pub rules: RuleBundle,
    pub workbook: RawWorkbook,
    pub sheet_summaries: Vec<SheetSummary>,
    pub selected_sheet: usize,
    pub header_row_idx: Option<usize>,
    pub group_header_row_idx: Option<usize>,
    pub data_start_idx: usize,
    pub data_end_exclusive: usize,
    pub headers: Vec<String>,
    pub blocked_columns: Vec<(usize, String, String)>,
    pub extra_clue_columns: Vec<(usize, String)>,
    pub extracted_meta: ExtractedMeta,
    /// 开户信息页/表头区预先声明的关联卡号（区别于明细行中临时发现的未确认多卡）
    pub sheet_declared_cards: Vec<String>,
    pub distinct_self_accounts: Vec<String>,
    pub distinct_self_cards: Vec<String>,
    pub blank_self_card_rows: usize,
    pub requires_multi_card_confirmation: bool,
    pub distinct_currencies: Vec<String>,
    pub unit_conflicts: Vec<String>,
    pub mode: TableMode,
    pub mappings: Vec<ColumnMapping>,
    pub conflicts: Vec<MappingConflict>,
    pub excluded_footer_rows: Vec<ExcludedRow>,
    pub detected_reverse_order: bool,
    pub detected_amount_unit: AmountUnit,
    pub data_row_count: usize,
}

impl ImportAnalysis {
    pub fn analyze_workbook(wb: RawWorkbook, sheet_override: Option<usize>) -> Self {
        Self::analyze_workbook_with_rules(wb, sheet_override, &RuleBundle::active())
    }

    pub fn analyze_workbook_with_rules(
        wb: RawWorkbook,
        sheet_override: Option<usize>,
        rules: &RuleBundle,
    ) -> Self {
        let is_standard_contract = wb.is_standard_contract_v1();
        let (sheet_summaries, recommended_sheet, global_meta) = classify_sheets(&wb, rules);
        let selected_sheet = sheet_override
            .filter(|&i| i < wb.sheets.len())
            .unwrap_or(recommended_sheet);

        let sheet = &wb.sheets[selected_sheet];
        let detected = detect_header_row(sheet, rules);

        let mut extracted_meta = ExtractedMeta::default();
        // 先采纳选中流水页表头之前的抬头区信息，再由开户信息页补全缺失项
        let (header_row_idx, group_header_row_idx, data_start_idx, headers) =
            if let Some(d) = detected {
                let preamble_end = d.group_row_idx.unwrap_or(d.header_row_idx);
                extract_meta_from_rows(sheet, preamble_end, &mut extracted_meta, rules);
                (
                    Some(d.header_row_idx),
                    d.group_row_idx,
                    d.data_start_idx,
                    d.headers,
                )
            } else {
                extract_meta_from_rows(sheet, sheet.rows.len().min(30), &mut extracted_meta, rules);
                (None, None, 0, Vec::new())
            };
        merge_meta(&mut extracted_meta, &global_meta);
        let sheet_declared_cards: Vec<String> = extracted_meta
            .owner_cards
            .iter()
            .map(|c| c.value.clone())
            .collect();

        let (mut mappings, conflicts, blocked_columns, detected_amount_unit, unit_conflicts) =
            build_column_mappings(sheet, data_start_idx, &headers, rules);

        let date_col = mappings
            .iter()
            .find(|m| m.role == FieldRole::TradeDate)
            .and_then(|m| m.col_idx);
        let (data_end_exclusive, excluded_footer_rows) = if header_row_idx.is_some() {
            detect_footer_rows(sheet, data_start_idx, date_col, rules)
        } else {
            (sheet.rows.len(), Vec::new())
        };
        for m in &mut mappings {
            if let Some(c) = m.col_idx {
                m.samples = collect_samples(sheet, data_start_idx, data_end_exclusive, c, 3);
            }
        }

        let data_row_count = if header_row_idx.is_some() {
            sheet.rows[data_start_idx..data_end_exclusive]
                .iter()
                .filter(|r| !r.iter().all(CellVal::is_empty))
                .count()
        } else {
            0
        };

        // 抽样统计流水表中的本方账号、本方卡号、本方户名、币种，补齐主体身份候选并检测混表风险
        let mut distinct_self_accounts = Vec::new();
        let mut distinct_self_cards = Vec::new();
        let mut blank_self_card_rows = 0usize;
        let mut distinct_currencies = Vec::new();
        let data_rows = sheet
            .rows
            .get(data_start_idx..data_end_exclusive)
            .unwrap_or(&[]);

        if let Some(self_col) = mappings
            .iter()
            .find(|m| m.role == FieldRole::SelfAccount)
            .and_then(|m| m.col_idx)
        {
            let mut set = std::collections::BTreeSet::new();
            for row in data_rows {
                if let Some(CellVal::Text(s)) = row.get(self_col) {
                    let t = s.trim();
                    if !t.is_empty() {
                        set.insert(t.to_owned());
                    }
                }
            }
            distinct_self_accounts = set.into_iter().collect();
            if extracted_meta.owner_account.is_none() && distinct_self_accounts.len() == 1 {
                extracted_meta.owner_account = Some(crate::structure::MetaItem {
                    value: distinct_self_accounts[0].clone(),
                    source: format!("{}!{}列", sheet.name, col_letter(self_col)),
                });
            }
        }

        if let Some(card_col) = mappings
            .iter()
            .find(|m| m.role == FieldRole::SelfCard)
            .and_then(|m| m.col_idx)
        {
            let mut set = std::collections::BTreeSet::new();
            for row in data_rows {
                if row.iter().all(CellVal::is_empty) {
                    continue;
                }
                let txt = row
                    .get(card_col)
                    .map(CellVal::display_text)
                    .unwrap_or_default();
                if txt.is_empty() || txt == "-" || txt == "--" {
                    blank_self_card_rows += 1;
                } else {
                    set.insert(txt);
                }
            }
            distinct_self_cards = set.into_iter().collect();
            let src = format!("{}!{}列", sheet.name, col_letter(card_col));
            for card in &distinct_self_cards {
                if extracted_meta
                    .owner_account
                    .as_ref()
                    .is_none_or(|a| &a.value != card)
                {
                    extracted_meta.push_card(card.clone(), src.clone());
                }
            }
        }

        if extracted_meta.owner_name.is_none() {
            if let Some(name_col) = mappings
                .iter()
                .find(|m| m.role == FieldRole::SelfName)
                .and_then(|m| m.col_idx)
            {
                let mut set = std::collections::BTreeSet::new();
                for row in data_rows {
                    if let Some(CellVal::Text(s)) = row.get(name_col) {
                        let t = s.trim();
                        if !t.is_empty() {
                            set.insert(t.to_owned());
                            if set.len() > 2 {
                                break;
                            }
                        }
                    }
                }
                if set.len() == 1 {
                    extracted_meta.owner_name = Some(crate::structure::MetaItem {
                        value: set.into_iter().next().unwrap(),
                        source: format!("{}!{}列", sheet.name, col_letter(name_col)),
                    });
                }
            }
        }

        if let Some(curr_col) = mappings
            .iter()
            .find(|m| m.role == FieldRole::Currency)
            .and_then(|m| m.col_idx)
        {
            let mut set = std::collections::BTreeSet::new();
            for row in data_rows {
                let txt = row
                    .get(curr_col)
                    .map(CellVal::display_text)
                    .unwrap_or_default();
                if !txt.is_empty() {
                    set.insert(normalize_currency(&txt));
                }
            }
            distinct_currencies = set.into_iter().collect();
            if extracted_meta.currency.is_none() && distinct_currencies.len() == 1 {
                extracted_meta.currency = Some(crate::structure::MetaItem {
                    value: distinct_currencies[0].clone(),
                    source: format!("{}!{}列", sheet.name, col_letter(curr_col)),
                });
            }
        }

        // 收集未被核心列占用、但对审计查证有高价值的扩展线索列（如渠道、商户、第三方订单号、扩充备注、IP/MAC、对方行号等）
        let mapped_cols: std::collections::BTreeSet<usize> =
            mappings.iter().filter_map(|m| m.col_idx).collect();
        let blocked_idx: std::collections::BTreeSet<usize> =
            blocked_columns.iter().map(|(i, _, _)| *i).collect();
        let mut extra_clue_columns = Vec::new();
        for (idx, h) in headers.iter().enumerate() {
            if h.trim().is_empty() || mapped_cols.contains(&idx) || blocked_idx.contains(&idx) {
                continue;
            }
            let norm = normalize_header(h);
            if is_extra_clue_header(&norm, rules) {
                extra_clue_columns.push((idx, h.clone()));
            }
        }

        let declared_set: BTreeSet<&str> =
            sheet_declared_cards.iter().map(String::as_str).collect();
        let all_cards_declared_under_master = extracted_meta.owner_account.is_some()
            && !distinct_self_cards.is_empty()
            && distinct_self_cards.iter().all(|c| {
                declared_set.contains(c.as_str())
                    || extracted_meta
                        .owner_account
                        .as_ref()
                        .is_some_and(|m| m.value == *c)
            });
        let requires_multi_card_confirmation = distinct_self_accounts.len() > 1
            || (distinct_self_cards.len() > 1 && !all_cards_declared_under_master);

        let mode = detect_table_mode(sheet, data_start_idx, data_end_exclusive, &mappings);
        let detected_reverse_order =
            detect_reverse_order(sheet, data_start_idx, data_end_exclusive, date_col);

        Self {
            is_standard_contract,
            rules_version: rules.version_tag(),
            rules_digest: rules.digest().to_owned(),
            rules_source: rules.source_desc.clone(),
            rules: rules.clone(),
            workbook: wb,
            sheet_summaries,
            selected_sheet,
            header_row_idx,
            group_header_row_idx,
            data_start_idx,
            data_end_exclusive,
            headers,
            blocked_columns,
            extra_clue_columns,
            extracted_meta,
            sheet_declared_cards,
            distinct_self_accounts,
            distinct_self_cards,
            blank_self_card_rows,
            requires_multi_card_confirmation,
            distinct_currencies,
            unit_conflicts,
            mode,
            mappings,
            conflicts,
            excluded_footer_rows,
            detected_reverse_order,
            detected_amount_unit,
            data_row_count,
        }
    }

    pub fn default_plan(&self) -> MappingPlan {
        // 若无明确主账号且明细存在多张不同卡号，绝不默认挑第一张卡当作主账号静默合账
        let owner_account =
            if self.extracted_meta.owner_account.is_none() && self.distinct_self_cards.len() > 1 {
                String::new()
            } else {
                self.extracted_meta
                    .preferred_owner()
                    .map(|m| m.value.clone())
                    .unwrap_or_default()
            };
        // 当检测到未确认多卡时，刻意清空默认「关联卡号」输入框（仅在报告中另列候选卡号），
        // 避免界面预填后直接点「按映射预检」或「存标准表」绕过多卡显式人工确认。
        let owner_cards = if self.requires_multi_card_confirmation {
            String::new()
        } else {
            self.extracted_meta
                .owner_cards
                .iter()
                .filter(|c| c.value != owner_account)
                .map(|c| c.value.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let owner_name = self
            .extracted_meta
            .owner_name
            .as_ref()
            .map(|m| m.value.clone())
            .unwrap_or_default();
        let currency = self
            .extracted_meta
            .currency
            .as_ref()
            .map(|m| m.value.clone())
            .unwrap_or_else(|| "CNY".into());
        let period_start = self
            .extracted_meta
            .period_start
            .as_ref()
            .map(|m| m.value.clone())
            .unwrap_or_default();
        let period_end = self
            .extracted_meta
            .period_end
            .as_ref()
            .map(|m| m.value.clone())
            .unwrap_or_default();
        let opening_balance = self
            .extracted_meta
            .opening_balance
            .as_ref()
            .map(|m| m.value.clone())
            .unwrap_or_default();
        MappingPlan {
            sheet_index: self.selected_sheet,
            owner_account,
            owner_cards,
            owner_name,
            currency,
            period_start,
            period_end,
            opening_balance,
            source_id: self.workbook.path_name.clone(),
            reverse_order: self.detected_reverse_order,
            amount_unit: self.detected_amount_unit,
            confirm_multi_card_merge: !self.requires_multi_card_confirmation,
            column_overrides: BTreeMap::new(),
        }
    }

    /// 计算本次映射方案的确定性指纹，用于分离“原件摘要 / 工作表 / 解析批次 / 映射版本”。
    pub fn mapping_fingerprint(&self, plan: &MappingPlan) -> String {
        let (eff_maps, _, _) = self.effective_mappings(plan);
        let sheet = &self.workbook.sheets[self.selected_sheet];
        let mut cards = plan.parsed_cards();
        cards.sort();
        cards.dedup();
        let mut payload = format!(
            "sheet={}|rev={}|unit={}|owner={}|cards={}|merge={}|",
            sheet.name,
            plan.reverse_order,
            plan.amount_unit.label(),
            plan.owner_account.trim(),
            cards.join(","),
            plan.confirm_multi_card_merge,
        );
        for m in &eff_maps {
            if let Some(c) = m.col_idx {
                payload.push_str(&format!("{}={};", m.role.code(), c));
            }
        }
        let digest = format!("{:x}", Sha256::digest(payload.as_bytes()));
        digest[..16].to_owned()
    }

    /// 计算应用人工覆盖后的最终列映射与剩余冲突。
    pub fn effective_mappings(
        &self,
        plan: &MappingPlan,
    ) -> (Vec<ColumnMapping>, Vec<MappingConflict>, TableMode) {
        let sheet = &self.workbook.sheets[self.selected_sheet];
        let mut out = self.mappings.clone();
        for m in &mut out {
            if let Some(over) = plan.column_overrides.get(&m.role) {
                m.col_idx = *over;
                match over {
                    Some(c) => {
                        m.header_text = self.headers.get(*c).cloned().unwrap_or_default();
                        m.unit_hint = normalize_header(&m.header_text).unit_hint;
                        m.match_kind = MatchKind::Manual;
                        m.samples = collect_samples(
                            sheet,
                            self.data_start_idx,
                            self.data_end_exclusive,
                            *c,
                            3,
                        );
                    }
                    None => {
                        m.header_text.clear();
                        m.unit_hint = None;
                        m.match_kind = MatchKind::Unmapped;
                        m.samples.clear();
                    }
                }
            }
        }
        let remaining_conflicts: Vec<MappingConflict> = self
            .conflicts
            .iter()
            .filter(|c| !plan.column_overrides.contains_key(&c.role))
            .cloned()
            .collect();
        let mode = detect_table_mode(sheet, self.data_start_idx, self.data_end_exclusive, &out);
        (out, remaining_conflicts, mode)
    }

    /// 生成供桌面 GUI / CLI 展示的清晰中文引导映射报告。
    pub fn format_report(&self, plan: &MappingPlan) -> String {
        let (eff_maps, eff_conflicts, eff_mode) = self.effective_mappings(plan);
        let sheet = &self.workbook.sheets[self.selected_sheet];
        let mut s = String::new();
        s.push_str("【原始电子流水引导映射（尚未入库，请核对后点击「按映射预检」）】\n");
        s.push_str(&format!(
            "文件：{}  |  格式：{}  |  编码：{}\n",
            self.workbook.path_name,
            self.workbook.kind.label(),
            self.workbook.encoding
        ));
        if let Some(d) = self.workbook.delimiter {
            let dl = match d {
                ',' => "逗号 (,)",
                '\t' => "制表符 (Tab)",
                ';' => "分号 (;)",
                '|' => "竖线 (|)",
                other => return format!("{other}"),
            };
            s.push_str(&format!("CSV 分隔符：{dl}\n"));
        }
        s.push_str(&format!(
            "规则版本：{}  |  规则来源：{}\n实际规则摘要 (SHA-256)：{}\n原始文件摘要 (SHA-256)：{}\n",
            self.rules_version, self.rules_source, self.rules_digest, self.workbook.hash
        ));

        s.push_str("\n1. 工作表结构扫描：\n");
        for ss in &self.sheet_summaries {
            let mark = if ss.index == self.selected_sheet {
                "▶ [当前选中]"
            } else {
                "  "
            };
            s.push_str(&format!(
                "{mark} Sheet#{}「{}」— {}（{}）\n",
                ss.index + 1,
                ss.name,
                ss.role.label(),
                ss.note
            ));
        }

        s.push_str("\n2. 主体与账簿身份核对（请核对主账号、关联卡号与户名，可人工补正）：\n");
        let show_meta = |label: &str, val: &str, item: Option<&crate::structure::MetaItem>| {
            if val.is_empty() {
                format!("  - {label}：（未识别，请手动填写）\n")
            } else if let Some(m) = item {
                if m.value == val {
                    format!("  - {label}：{val}  [来源：{}]\n", m.source)
                } else {
                    format!("  - {label}：{val}  [人工修改，原识别：{}]\n", m.value)
                }
            } else {
                format!("  - {label}：{val}  [人工填写]\n")
            }
        };
        s.push_str(&show_meta(
            "本方主账号/账簿标识",
            &plan.owner_account,
            self.extracted_meta.preferred_owner(),
        ));
        s.push_str(&show_meta(
            "本方户名",
            &plan.owner_name,
            self.extracted_meta.owner_name.as_ref(),
        ));
        if !plan.owner_cards.trim().is_empty() {
            let srcs: Vec<String> = self
                .extracted_meta
                .owner_cards
                .iter()
                .map(|c| format!("{}[{}]", c.value, c.source))
                .collect();
            if srcs.is_empty() {
                s.push_str(&format!(
                    "  - 关联卡号（1账号→N卡号）：{}  [人工填写]\n",
                    plan.owner_cards.trim()
                ));
            } else {
                s.push_str(&format!(
                    "  - 关联卡号（1账号→N卡号）：{}  [自动识别：{}]\n",
                    plan.owner_cards.trim(),
                    srcs.join(" ; ")
                ));
            }
        }
        if self.blank_self_card_rows > 0 {
            s.push_str(&format!(
                "  - 无卡/空卡号流水：{} 行（如结息、计息、账户费用等，已保留归属主账号并标记为「卡号=(无卡/主账户)」，不会漏账）\n",
                self.blank_self_card_rows
            ));
        }
        if let Some(cid) = &self.extracted_meta.customer_id {
            s.push_str(&format!(
                "  - 客户编号：{}  [来源：{}]\n",
                cid.value, cid.source
            ));
        }
        if let Some(bank) = &self.extracted_meta.bank_name {
            s.push_str(&format!(
                "  - 开户机构：{}  [来源：{}]\n",
                bank.value, bank.source
            ));
        }
        if let Some(id_masked) = &self.extracted_meta.id_number_masked {
            let id_kind = self
                .extracted_meta
                .id_type
                .as_ref()
                .map(|t| t.value.as_str())
                .unwrap_or("证件");
            s.push_str(&format!(
                "  - {id_kind}(仅核验脱敏展示)：{}  [来源：{}]\n",
                id_masked.value, id_masked.source
            ));
        }
        if let Some(phone) = &self.extracted_meta.phone_masked {
            s.push_str(&format!(
                "  - 联系电话(仅核验脱敏展示)：{}  [来源：{}]\n",
                phone.value, phone.source
            ));
        }
        if let Some(at) = &self.extracted_meta.account_type {
            s.push_str(&format!(
                "  - 账户类型：{}  [来源：{}]\n",
                at.value, at.source
            ));
        }
        if let Some(st) = &self.extracted_meta.account_status {
            s.push_str(&format!(
                "  - 账户状态：{}  [来源：{}]\n",
                st.value, st.source
            ));
        }
        if let Some(od) = &self.extracted_meta.open_date {
            s.push_str(&format!(
                "  - 开户日期：{}  [来源：{}]\n",
                od.value, od.source
            ));
        }
        for note in &self.extracted_meta.notes {
            s.push_str(&format!("  * 身份提示：{note}\n"));
        }
        if self.distinct_self_accounts.len() > 1 {
            s.push_str(&format!(
                "  ! 混表提醒：明细中检测到 {} 个不同本方账号（{}），请核实是否含多个子账户\n",
                self.distinct_self_accounts.len(),
                self.distinct_self_accounts.join(" / ")
            ));
        }
        if self.requires_multi_card_confirmation && !plan.confirm_multi_card_merge {
            s.push_str(&format!(
                "  ! 多卡合账待确认：检测到 {} 张候选卡号（{}），已清空默认「关联卡号」输入以防预填误合并；若确认归属同一主账号，请核对后显式填入全部关联卡号\n",
                self.distinct_self_cards.len(),
                self.distinct_self_cards.join(", ")
            ));
        }
        if !self.unit_conflicts.is_empty() {
            for uc in &self.unit_conflicts {
                s.push_str(&format!("  ! 金额单位冲突：{uc}\n"));
            }
        }
        if self.distinct_currencies.len() > 1 {
            s.push_str(&format!(
                "  ! 多币种提醒：明细中检测到 {} 种币种（{}），首版仅支持单币种 CNY\n",
                self.distinct_currencies.len(),
                self.distinct_currencies.join(" / ")
            ));
        }
        s.push_str(&format!(
            "  - 币种：{}  |  金额单位：{}  |  查询期间：{} ~ {}\n",
            plan.currency,
            plan.amount_unit.label(),
            if plan.period_start.is_empty() {
                "未声明"
            } else {
                &plan.period_start
            },
            if plan.period_end.is_empty() {
                "未声明"
            } else {
                &plan.period_end
            }
        ));
        if !plan.opening_balance.is_empty() {
            s.push_str(&format!("  - 期初余额：{}\n", plan.opening_balance));
        }

        s.push_str(&format!(
            "\n3. 流水模式与顺序：{}  |  数据行约 {} 行  |  倒序重排：{}\n",
            eff_mode.label(),
            self.data_row_count,
            if plan.reverse_order {
                "已勾选（检测到时间降序，归一时按原行逆序排成升序并保留原行号）"
            } else {
                "未勾选（保持原表顺序）"
            }
        ));
        if let Some(hdr) = self.header_row_idx {
            let hdr_desc = match self.group_header_row_idx {
                Some(g) => format!(
                    "第 {}-{} 行（双层分组表头）",
                    sheet.physical_row(g),
                    sheet.physical_row(hdr)
                ),
                None => format!("第 {} 行", sheet.physical_row(hdr)),
            };
            s.push_str(&format!("   表头定位：{}!{hdr_desc}\n", sheet.name));
        }

        s.push_str("\n4. 列映射与前 3 行取样（如需调整，可在映射微调框填如 `date=1,amount=4,balance=6`）：\n");
        for m in &eff_maps {
            if m.match_kind == MatchKind::Unmapped && !is_core_display_role(m.role, eff_mode) {
                continue;
            }
            let col_desc = match m.col_idx {
                Some(c) => format!("第{}列({}列)「{}」", c + 1, col_letter(c), m.header_text),
                None => "未绑定".into(),
            };
            let sample_str = if m.samples.is_empty() {
                String::new()
            } else {
                format!(" | 样本：[{}]", m.samples.join(" ; "))
            };
            s.push_str(&format!(
                "  - {:<10} ({:<10}) => {:<24} [{}]{sample_str}\n",
                m.role.label(),
                m.role.code(),
                col_desc,
                m.match_kind.label()
            ));
        }

        if !self.headers.is_empty() {
            let col_list: Vec<String> = self
                .headers
                .iter()
                .enumerate()
                .map(|(i, h)| format!("{}={}({})", i + 1, h, col_letter(i)))
                .collect();
            s.push_str(&format!("   原表全部列编号：{}\n", col_list.join(" | ")));
        }

        if !eff_conflicts.is_empty() {
            s.push_str("\n【待解决列冲突（必须人工指定后才能预检）】\n");
            for c in &eff_conflicts {
                let cands: Vec<String> = c
                    .candidate_cols
                    .iter()
                    .map(|(i, h)| format!("第{}列「{}」", i + 1, h))
                    .collect();
                s.push_str(&format!(
                    "  ! {} ({})：{} — 候选：{}\n",
                    c.role.label(),
                    c.role.code(),
                    c.detail,
                    cands.join(" / ")
                ));
            }
        }

        if !self.extra_clue_columns.is_empty() {
            let clue_names: Vec<String> = self
                .extra_clue_columns
                .iter()
                .map(|(i, h)| format!("第{}列「{}」", i + 1, h))
                .collect();
            s.push_str(&format!(
                "\n【已自动保留的扩展审计线索列：{} 列（随原行入库，不丢弃）】\n  {}\n",
                self.extra_clue_columns.len(),
                clue_names.join("、")
            ));
        }

        if !self.blocked_columns.is_empty() {
            s.push_str("\n【已主动排除的易混淆列（审计红线）】\n");
            for (c, h, reason) in &self.blocked_columns {
                s.push_str(&format!("  - 第{}列「{}」：{}\n", c + 1, h, reason));
            }
        }

        if !self.excluded_footer_rows.is_empty() {
            s.push_str(&format!(
                "\n【已识别并排除的尾部非交易行：{} 行】\n",
                self.excluded_footer_rows.len()
            ));
            for ex in &self.excluded_footer_rows {
                s.push_str(&format!(
                    "  - {}!第{}行：{} | 原文=\"{}\"\n",
                    ex.sheet, ex.physical_row, ex.reason, ex.raw_preview
                ));
            }
        }

        if !self.workbook.warnings.is_empty() {
            s.push_str("\n【文件级提示】\n");
            for w in &self.workbook.warnings {
                s.push_str(&format!("  * {w}\n"));
            }
        }

        s
    }
}

fn is_core_display_role(role: FieldRole, mode: TableMode) -> bool {
    match mode {
        TableMode::SingleAccountSplitAmt => matches!(
            role,
            FieldRole::TradeDate
                | FieldRole::TradeTime
                | FieldRole::IncomeAmount
                | FieldRole::ExpenseAmount
                | FieldRole::Balance
                | FieldRole::CounterAccount
                | FieldRole::CounterName
                | FieldRole::Summary
        ),
        TableMode::DualParty => matches!(
            role,
            FieldRole::TradeDate
                | FieldRole::TradeTime
                | FieldRole::PayerAccount
                | FieldRole::PayerName
                | FieldRole::PayeeAccount
                | FieldRole::PayeeName
                | FieldRole::Amount
                | FieldRole::Balance
                | FieldRole::Summary
        ),
        _ => matches!(
            role,
            FieldRole::TradeDate
                | FieldRole::TradeTime
                | FieldRole::Direction
                | FieldRole::Amount
                | FieldRole::Balance
                | FieldRole::CounterAccount
                | FieldRole::CounterName
                | FieldRole::Summary
        ),
    }
}

/// 解析用户在映射微调输入框写入的紧凑指令，如 `"date=1,amount=4,balance=6,time=0"`（1-based 列号，0 表示取消映射）。
pub fn parse_override_spec(
    spec: &str,
    max_cols: usize,
) -> Result<BTreeMap<FieldRole, Option<usize>>, String> {
    let mut map = BTreeMap::new();
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Ok(map);
    }
    for part in trimmed.split([',', '，', ';', '；']) {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let Some((k, v)) = p.split_once('=').or_else(|| p.split_once(':')) else {
            return Err(format!(
                "列微调语法错误：「{p}」（正确示例：date=1,amount=4）"
            ));
        };
        let role = FieldRole::parse_key(k)
            .ok_or_else(|| format!("无法识别的目标字段名：「{}」", k.trim()))?;
        let val_str = v.trim();
        if val_str == "0" || val_str == "-" || val_str.eq_ignore_ascii_case("none") {
            map.insert(role, None);
        } else {
            let one_based: usize = val_str
                .parse()
                .map_err(|_| format!("列号须为正整数或 0：「{val_str}」"))?;
            if one_based == 0 || one_based > max_cols {
                return Err(format!(
                    "列号 {one_based} 超出原表列数范围（1..={max_cols}）"
                ));
            }
            map.insert(role, Some(one_based - 1));
        }
    }
    Ok(map)
}

fn collect_samples(
    sheet: &RawSheet,
    start: usize,
    end: usize,
    col_idx: usize,
    limit: usize,
) -> Vec<String> {
    let mut samples = Vec::new();
    for row in sheet.rows.get(start..end).unwrap_or(&[]) {
        if let Some(cell) = row.get(col_idx) {
            let txt = cell.display_text();
            if !txt.is_empty() {
                samples.push(txt);
                if samples.len() >= limit {
                    break;
                }
            }
        }
    }
    samples
}

fn is_money_role(role: FieldRole) -> bool {
    matches!(
        role,
        FieldRole::Amount | FieldRole::IncomeAmount | FieldRole::ExpenseAmount | FieldRole::Balance
    )
}

fn build_column_mappings(
    sheet: &RawSheet,
    data_start: usize,
    headers: &[String],
    rules: &RuleBundle,
) -> (
    Vec<ColumnMapping>,
    Vec<MappingConflict>,
    Vec<(usize, String, String)>,
    AmountUnit,
    Vec<String>,
) {
    let mut primary_cands: BTreeMap<FieldRole, Vec<(usize, String)>> = BTreeMap::new();
    let mut fallback_cands: BTreeMap<FieldRole, Vec<(usize, String)>> = BTreeMap::new();
    let mut blocked = Vec::new();
    let mut col_unit_hints: BTreeMap<usize, AmountUnit> = BTreeMap::new();

    let sample_end = sheet.rows.len().min(data_start + 15);

    for (idx, h) in headers.iter().enumerate() {
        if h.trim().is_empty() {
            continue;
        }
        let norm = normalize_header(h);
        if let Some(reason) = blocked_header_reason(&norm, rules) {
            blocked.push((idx, h.clone(), reason.to_owned()));
            continue;
        }
        if let Some(u) = norm.unit_hint {
            col_unit_hints.insert(idx, u);
        }
        let hits = match_header_roles(&norm, rules);
        if hits.is_empty() {
            continue;
        }

        // 若同一列同时命中 TradeDate 和 TradeTime（例如「交易时间」），结合样本值消歧：
        // - 样本全是纯时间（HH:MM:SS）→ 只归为 TradeTime；
        // - 样本含日期（YYYY-MM-DD ...）→ 只归为 TradeDate。
        let has_date_hit = hits.iter().any(|(r, _)| *r == FieldRole::TradeDate);
        let has_time_hit = hits.iter().any(|(r, _)| *r == FieldRole::TradeTime);
        let filtered_hits: Vec<(FieldRole, RuleTier)> = if has_date_hit && has_time_hit {
            let sample_cells: Vec<&CellVal> = sheet
                .rows
                .get(data_start..sample_end)
                .unwrap_or(&[])
                .iter()
                .filter_map(|r| r.get(idx))
                .filter(|c| !c.is_empty())
                .take(8)
                .collect();
            let date_votes = sample_cells
                .iter()
                .filter(|c| looks_like_date_value(c))
                .count();
            let pure_time_votes = sample_cells
                .iter()
                .filter(|c| looks_like_pure_time_value(c))
                .count();
            if pure_time_votes > date_votes {
                hits.into_iter()
                    .filter(|(r, _)| *r != FieldRole::TradeDate)
                    .collect()
            } else {
                hits.into_iter()
                    .filter(|(r, _)| *r != FieldRole::TradeTime)
                    .collect()
            }
        } else {
            hits
        };

        for (role, tier) in filtered_hits {
            match tier {
                RuleTier::Primary => primary_cands
                    .entry(role)
                    .or_default()
                    .push((idx, h.clone())),
                RuleTier::Fallback => fallback_cands
                    .entry(role)
                    .or_default()
                    .push((idx, h.clone())),
            }
        }
    }

    let mut mappings = Vec::new();
    let mut conflicts = Vec::new();

    for role in FieldRole::ALL {
        let p = primary_cands.remove(&role).unwrap_or_default();
        let f = fallback_cands.remove(&role).unwrap_or_default();
        if p.len() == 1 {
            let (col_idx, header_text) = p[0].clone();
            let samples = collect_samples(sheet, data_start, sheet.rows.len(), col_idx, 3);
            mappings.push(ColumnMapping {
                role,
                col_idx: Some(col_idx),
                header_text,
                match_kind: MatchKind::AutoPrimary,
                candidates: p,
                samples,
                unit_hint: col_unit_hints.get(&col_idx).copied(),
            });
        } else if p.len() > 1 {
            conflicts.push(MappingConflict {
                role,
                detail: format!("存在 {} 个同级候选列，禁止静默择一，请人工指定", p.len()),
                candidate_cols: p.clone(),
            });
            mappings.push(ColumnMapping {
                role,
                col_idx: None,
                header_text: String::new(),
                match_kind: MatchKind::Conflict,
                candidates: p,
                samples: Vec::new(),
                unit_hint: None,
            });
        } else if f.len() == 1 {
            let (col_idx, header_text) = f[0].clone();
            let samples = collect_samples(sheet, data_start, sheet.rows.len(), col_idx, 3);
            mappings.push(ColumnMapping {
                role,
                col_idx: Some(col_idx),
                header_text,
                match_kind: MatchKind::AutoFallback,
                candidates: f,
                samples,
                unit_hint: col_unit_hints.get(&col_idx).copied(),
            });
        } else if f.len() > 1 {
            conflicts.push(MappingConflict {
                role,
                detail: format!("存在 {} 个候补列竞争，请人工指定", f.len()),
                candidate_cols: f.clone(),
            });
            mappings.push(ColumnMapping {
                role,
                col_idx: None,
                header_text: String::new(),
                match_kind: MatchKind::Conflict,
                candidates: f,
                samples: Vec::new(),
                unit_hint: None,
            });
        } else {
            mappings.push(ColumnMapping {
                role,
                col_idx: None,
                header_text: String::new(),
                match_kind: MatchKind::Unmapped,
                candidates: Vec::new(),
                samples: Vec::new(),
                unit_hint: None,
            });
        }
    }

    // 检查所有金额/余额列头标注的金额单位是否一致（禁止元与万元混用）
    let mut money_units: Vec<(String, AmountUnit)> = Vec::new();
    for m in &mappings {
        if is_money_role(m.role) {
            if let Some(u) = m.unit_hint {
                money_units.push((m.header_text.clone(), u));
            }
        }
    }
    let has_yuan = money_units.iter().any(|(_, u)| *u == AmountUnit::Yuan);
    let has_wan = money_units
        .iter()
        .any(|(_, u)| *u == AmountUnit::TenThousandYuan);
    let mut unit_conflicts = Vec::new();
    let detected_unit = if has_yuan && has_wan {
        let desc: Vec<String> = money_units
            .iter()
            .map(|(h, u)| format!("「{h}」={}", u.label()))
            .collect();
        unit_conflicts.push(format!(
            "同一表内金额/余额列存在不一致单位（{}），禁止静默折算",
            desc.join(" vs ")
        ));
        AmountUnit::Yuan
    } else if has_wan {
        AmountUnit::TenThousandYuan
    } else {
        AmountUnit::Yuan
    };

    (mappings, conflicts, blocked, detected_unit, unit_conflicts)
}

fn detect_table_mode(
    sheet: &RawSheet,
    start: usize,
    end: usize,
    mappings: &[ColumnMapping],
) -> TableMode {
    let has = |r: FieldRole| mappings.iter().any(|m| m.role == r && m.col_idx.is_some());
    let has_inc = has(FieldRole::IncomeAmount);
    let has_exp = has(FieldRole::ExpenseAmount);
    let has_amt = has(FieldRole::Amount);
    let has_dir = has(FieldRole::Direction);
    let has_payer = has(FieldRole::PayerAccount);
    let has_payee = has(FieldRole::PayeeAccount);

    if has_inc && has_exp && !has_amt {
        return TableMode::SingleAccountSplitAmt;
    }
    if has_payer && has_payee && (has_amt || (has_inc && has_exp)) {
        return TableMode::DualParty;
    }
    if has_amt && has_dir {
        return TableMode::SingleAccountDirection;
    }
    if has_amt {
        // 检查金额列样本是否含负号
        if let Some(amt_col) = mappings
            .iter()
            .find(|m| m.role == FieldRole::Amount)
            .and_then(|m| m.col_idx)
        {
            let mut has_neg = false;
            for row in sheet.rows.get(start..end).unwrap_or(&[]).iter().take(50) {
                if let Ok(Some(v)) = parse_amount_cell(row.get(amt_col), AmountUnit::Yuan) {
                    if v < 0 {
                        has_neg = true;
                        break;
                    }
                }
            }
            if has_neg {
                return TableMode::SingleAccountSignedAmt;
            }
        }
        return TableMode::SingleAccountSignedAmt;
    }
    TableMode::Unknown
}

fn detect_reverse_order(
    sheet: &RawSheet,
    start: usize,
    end: usize,
    date_col: Option<usize>,
) -> bool {
    let Some(col) = date_col else {
        return false;
    };
    let mut prev: Option<(chrono::NaiveDate, Option<chrono::NaiveTime>)> = None;
    let mut asc = 0usize;
    let mut desc = 0usize;
    for row in sheet.rows.get(start..end).unwrap_or(&[]).iter().take(80) {
        if let Ok((d, t)) = parse_date_time_cell(row.get(col), None) {
            let key = (d, t);
            if let Some((pd, pt)) = prev {
                if d > pd || (d == pd && pt.is_some() && t.is_some() && t > pt) {
                    asc += 1;
                } else if d < pd || (d == pd && pt.is_some() && t.is_some() && t < pt) {
                    desc += 1;
                }
            }
            prev = Some(key);
        }
    }
    desc > 0 && (asc == 0 || desc >= asc * 3)
}
