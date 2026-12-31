use calamine::{open_workbook_from_rs, Data, Range, Reader, Xlsx};
use chrono::{NaiveDate, NaiveTime};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io::Cursor, path::Path};
use trace_core::{cents, named, yuan, Row};

pub type Res<T> = Result<T, String>;

pub const META: [&str; 13] = [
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

pub const HEAD: [&str; 14] = [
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssueSeverity {
    /// 全批暂缓：合同结构破坏、公式污染、重复列或余额断点等，整批不可入库。
    BatchHold,
    /// 逐行隔离待核：单行核验状态未核/异常、长卡号精度失真或科学计数法等，隔离保存且不计入确定统计。
    RowQuarantine,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowIssue {
    pub sheet: String,
    pub row: usize,
    pub col: String,
    pub code: String,
    pub raw_value: String,
    pub detail: String,
    pub severity: IssueSeverity,
}

impl RowIssue {
    pub fn format_line(&self) -> String {
        let sev = match self.severity {
            IssueSeverity::BatchHold => "全批暂缓",
            IssueSeverity::RowQuarantine => "隔离待核",
        };
        format!(
            "[{sev}] {}!第{}行 [{}] ({}) 原值=\"{}\" ：{}",
            self.sheet, self.row, self.col, self.code, self.raw_value, self.detail
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuarantinedRow {
    pub id: String,
    pub sheet: String,
    pub line: usize,
    pub col: String,
    pub code: String,
    pub raw_value: String,
    pub detail: String,
    pub owner: String,
    pub stamp: String,
    pub amount: Option<i64>,
    pub raw_line: String,
}

#[derive(Clone, Debug)]
pub struct Batch {
    pub hash: String,
    pub meta: String,
    pub rows: Vec<Row>,
    pub quarantined: Vec<QuarantinedRow>,
    pub issues: Vec<RowIssue>,
    pub summary: BatchSummary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchSummary {
    pub hash: String,
    pub owner: String,
    pub owner_name: String,
    pub declared_period: String,
    pub actual_period: String,
    pub row_count: usize,
    pub quarantined_count: usize,
    pub balance_chain_unverified: bool,
    pub reconciled_days: Vec<String>,
    pub inflow_count: usize,
    pub inflow_total: i128,
    pub outflow_count: usize,
    pub outflow_total: i128,
    pub first_balance: Option<i64>,
    pub last_balance: Option<i64>,
}

#[derive(Clone, Debug)]
pub enum ImportOutcome {
    Ready(Batch),
    Held { hash: String, issues: Vec<RowIssue> },
}

impl ImportOutcome {
    pub fn format_held_report(path: &Path, hash: &str, issues: &[RowIssue]) -> String {
        let mut s = format!(
            "【导入前预检：全批暂缓（未写入任何数据）】\n\
             文件：{}\n\
             文件摘要 (SHA-256)：{hash}\n\
             阻断问题数：{}\n",
            path.display(),
            issues.len()
        );
        for issue in issues {
            s.push_str("  - ");
            s.push_str(&issue.format_line());
            s.push('\n');
        }
        s
    }
}

impl BatchSummary {
    pub fn format_preview_with_issues(&self, duplicate_in_db: bool, issues: &[RowIssue]) -> String {
        let dup = if duplicate_in_db {
            "【提示：当前工作库已存在相同文件摘要，确认写入不会重复入库】\n"
        } else {
            ""
        };
        let bal = match (self.first_balance, self.last_balance) {
            (Some(a), Some(b)) => format!("{} 元 → {} 元", yuan(a.into()), yuan(b.into())),
            (Some(a), None) => format!("{} 元 → 未知", yuan(a.into())),
            (None, Some(b)) => format!("未知 → {} 元", yuan(b.into())),
            (None, None) => "未提供".into(),
        };
        let chain_note = if self.balance_chain_unverified {
            "（存在隔离待核行，余额链暂不作为确定归属依据）"
        } else {
            "（余额勾稽通过）"
        };
        let mut out = format!(
            "{dup}【导入前预检（尚未写入数据库）】\n\
             本方账簿：{}（{}）\n\
             声明期间：{}  |  流水实际期间：{}\n\
             有效已核行数：{} 行  |  隔离待核行数：{} 行\n\
             收入合计：{} 笔，{} 元\n\
             支出合计：{} 笔，{} 元\n\
             首尾交易后余额：{bal} {chain_note}\n\
             文件摘要 (SHA-256)：{}\n",
            self.owner,
            if self.owner_name.is_empty() {
                "户名未填"
            } else {
                &self.owner_name
            },
            self.declared_period,
            self.actual_period,
            self.row_count,
            self.quarantined_count,
            self.inflow_count,
            yuan(self.inflow_total),
            self.outflow_count,
            yuan(self.outflow_total),
            self.hash,
        );
        if !self.reconciled_days.is_empty() {
            out.push_str(&format!(
                "同日余额链闭环核验提示（共 {} 日，原表物理行号均已原样保留）：\n",
                self.reconciled_days.len()
            ));
            for note in &self.reconciled_days {
                out.push_str("  * ");
                out.push_str(note);
                out.push('\n');
            }
        }
        if !issues.is_empty() {
            out.push_str("隔离待核明细（保留原行定位，不计入确定边）：\n");
            for issue in issues {
                out.push_str("  - ");
                out.push_str(&issue.format_line());
                out.push('\n');
            }
        }
        out.push_str("请核对上述信息后点击「确认写入」，或点击「取消导入」（取消无任何写入）。");
        out
    }

    pub fn format_preview(&self, duplicate_in_db: bool) -> String {
        self.format_preview_with_issues(duplicate_in_db, &[])
    }
}

fn col_letter(idx: usize) -> String {
    let mut n = idx + 1;
    let mut out = String::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        out.push((b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    out.chars().rev().collect()
}

fn raw_display(d: Option<&Data>) -> String {
    match d {
        None | Some(Data::Empty) => String::new(),
        Some(Data::String(s)) => s.trim().into(),
        Some(Data::Int(n)) => n.to_string(),
        Some(Data::Float(n)) => n.to_string(),
        Some(Data::Bool(b)) => b.to_string(),
        Some(Data::DateTime(v)) => format!("DateTime({})", v.as_f64()),
        Some(Data::DateTimeIso(s)) => s.trim().into(),
        Some(Data::DurationIso(s)) => s.trim().into(),
        Some(Data::Error(e)) => format!("Error({e:?})"),
    }
}

/// 识别文本形式的科学计数法（如 "6.22202E+18"、"1.23e15"），防止失真账号/金额悄然入库。
pub fn is_scientific_notation(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() {
        return false;
    }
    let Some(pos) = s.find(['e', 'E']) else {
        return false;
    };
    let (mantissa, exp) = (&s[..pos], &s[pos + 1..]);
    let mantissa = mantissa.strip_prefix(['+', '-']).unwrap_or(mantissa);
    let exp = exp.strip_prefix(['+', '-']).unwrap_or(exp);
    if mantissa.is_empty() || exp.is_empty() || !exp.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut parts = mantissa.split('.');
    let Some(int_part) = parts.next() else {
        return false;
    };
    let frac_part = parts.next();
    if parts.next().is_some() {
        return false;
    }
    let int_ok = !int_part.is_empty() && int_part.bytes().all(|b| b.is_ascii_digit());
    let frac_ok = frac_part.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()));
    int_ok && frac_ok
}

fn cell(d: Option<&Data>) -> Result<String, (&'static str, String)> {
    match d {
        None | Some(Data::Empty) => Ok(String::new()),
        Some(Data::String(s)) => Ok(s.trim().into()),
        Some(Data::Int(n)) => Ok(n.to_string()),
        Some(Data::Float(n)) if n.is_finite() && n.abs() < 1e12 => Ok(n.to_string()),
        _ => Err(("CELL_TYPE_ERROR", "单元格类型或精度异常".into())),
    }
}

fn account_cell(d: Option<&Data>) -> Result<String, (&'static str, String)> {
    match d {
        None | Some(Data::Empty) => Ok(String::new()),
        Some(Data::String(s)) => {
            let trimmed = s.trim();
            if is_scientific_notation(trimmed) {
                return Err((
                    "SCIENTIFIC_NOTATION",
                    "账号为文本科学计数法，疑似精度已丢失，禁止猜测还原".into(),
                ));
            }
            Ok(trimmed.into())
        }
        Some(Data::Int(_) | Data::Float(_)) => Err((
            "NUMERIC_LONG_ACCOUNT",
            "账号为数值单元格而非文本，长卡号可能丢失前导零或末位精度，禁止补零猜值".into(),
        )),
        _ => Err(("ACCOUNT_TYPE_ERROR", "账号必须存为文本".into())),
    }
}

fn amount_text(s: &str) -> Result<i64, (&'static str, String)> {
    if is_scientific_notation(s) {
        return Err((
            "SCIENTIFIC_NOTATION",
            "金额为科学计数法文本，疑似精度丢失".into(),
        ));
    }
    cents(s).ok_or((
        "INVALID_AMOUNT",
        "金额格式错误（须为最多两位小数的十进制元）".into(),
    ))
}

fn day(s: &str) -> Result<NaiveDate, (&'static str, String)> {
    if s.len() != 10 || !s.is_ascii() {
        return Err(("INVALID_DATE", "日期格式应为 YYYY-MM-DD 文本".into()));
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| ("INVALID_DATE", "日期值无效".into()))
}

fn scan_formulas(
    sheet_name: &str,
    formulas: &Range<String>,
    header_names: Option<(&[String], usize)>,
) -> Vec<RowIssue> {
    let mut out = Vec::new();
    let row_off = formulas.start().map(|p| p.0 as usize).unwrap_or(0);
    let col_off = formulas.start().map(|p| p.1 as usize).unwrap_or(0);
    for (r_idx, row) in formulas.rows().enumerate() {
        for (c_idx, val) in row.iter().enumerate() {
            if !val.trim().is_empty() {
                let col_abs = col_off + c_idx;
                let col_label = header_names
                    .and_then(|(names, hdr_col_off)| {
                        col_abs.checked_sub(hdr_col_off).and_then(|i| names.get(i))
                    })
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| format!("{}列", col_letter(col_abs)));
                out.push(RowIssue {
                    sheet: sheet_name.into(),
                    row: row_off + r_idx + 1,
                    col: col_label,
                    code: "FORMULA_CELL".into(),
                    raw_value: format!("={}", val.trim()),
                    detail: "检测到公式单元格，禁止信任公式缓存值，请导出纯值后再导入".into(),
                    severity: IssueSeverity::BatchHold,
                });
            }
        }
    }
    out
}

fn make_raw_line(row: &[Data], col_names: &[String]) -> String {
    row.iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let v = raw_display(Some(c));
            if v.is_empty() {
                None
            } else {
                let name = col_names
                    .get(i)
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| format!("{}列", col_letter(i)));
                Some(format!("{name}={v}"))
            }
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// 完整预检：区分「全批暂缓 (Held)」与「可入库 (Ready，含有效行 + 逐行隔离待核行)」，
/// 每条问题均定位到工作表、物理行号、列、原因码与原值。
pub fn inspect(path: &Path, legacy: bool) -> ImportOutcome {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            return ImportOutcome::Held {
                hash: String::new(),
                issues: vec![RowIssue {
                    sheet: "-".into(),
                    row: 0,
                    col: "-".into(),
                    code: "IO_ERROR".into(),
                    raw_value: path.display().to_string(),
                    detail: e.to_string(),
                    severity: IssueSeverity::BatchHold,
                }],
            };
        }
    };
    let hash = format!("{:x}", Sha256::digest(&bytes));
    if bytes.len() > 16 * 1024 * 1024 {
        return ImportOutcome::Held {
            hash,
            issues: vec![RowIssue {
                sheet: "-".into(),
                row: 0,
                col: "-".into(),
                code: "FILE_TOO_LARGE".into(),
                raw_value: format!("{} bytes", bytes.len()),
                detail: "超过 16 MiB 单文件限制".into(),
                severity: IssueSeverity::BatchHold,
            }],
        };
    }

    let mut w: Xlsx<_> = match open_workbook_from_rs(Cursor::new(bytes)) {
        Ok(wb) => wb,
        Err(e) => {
            return ImportOutcome::Held {
                hash,
                issues: vec![RowIssue {
                    sheet: "-".into(),
                    row: 0,
                    col: "-".into(),
                    code: "WORKBOOK_OPEN_ERROR".into(),
                    raw_value: path.display().to_string(),
                    detail: e.to_string(),
                    severity: IssueSeverity::BatchHold,
                }],
            };
        }
    };

    let mut holds: Vec<RowIssue> = Vec::new();
    let mut meta = BTreeMap::new();
    let mut balance = Some(0i64);
    let mut own = String::new();

    if !legacy {
        let meta_range = match w.worksheet_range("来源") {
            Ok(s) => s,
            Err(_) => {
                holds.push(RowIssue {
                    sheet: "来源".into(),
                    row: 0,
                    col: "-".into(),
                    code: "MISSING_SHEET".into(),
                    raw_value: "来源".into(),
                    detail: "缺少「来源」工作表".into(),
                    severity: IssueSeverity::BatchHold,
                });
                return ImportOutcome::Held {
                    hash,
                    issues: holds,
                };
            }
        };
        match w.worksheet_formula("来源") {
            Ok(f) => holds.extend(scan_formulas("来源", &f, None)),
            Err(_) => holds.push(RowIssue {
                sheet: "来源".into(),
                row: 0,
                col: "-".into(),
                code: "FORMULA_READ_ERROR".into(),
                raw_value: String::new(),
                detail: "来源工作表公式检查失败".into(),
                severity: IssueSeverity::BatchHold,
            }),
        }

        let meta_off = meta_range.start().map(|p| p.0 as usize).unwrap_or(0);
        for (idx, row) in meta_range.rows().enumerate() {
            let line = meta_off + idx + 1;
            let k = match cell(row.first()) {
                Ok(v) => v,
                Err((code, detail)) => {
                    holds.push(RowIssue {
                        sheet: "来源".into(),
                        row: line,
                        col: "A列".into(),
                        code: code.into(),
                        raw_value: raw_display(row.first()),
                        detail,
                        severity: IssueSeverity::BatchHold,
                    });
                    continue;
                }
            };
            if k.is_empty() {
                continue;
            }
            let val_res = if k == "本方账号" {
                account_cell(row.get(1))
            } else {
                cell(row.get(1))
            };
            let val = match val_res {
                Ok(v) => v,
                Err((code, detail)) => {
                    holds.push(RowIssue {
                        sheet: "来源".into(),
                        row: line,
                        col: k.clone(),
                        code: code.into(),
                        raw_value: raw_display(row.get(1)),
                        detail,
                        severity: IssueSeverity::BatchHold,
                    });
                    continue;
                }
            };
            if meta.insert(k.clone(), val.clone()).is_some() {
                holds.push(RowIssue {
                    sheet: "来源".into(),
                    row: line,
                    col: k,
                    code: "DUPLICATE_META_KEY".into(),
                    raw_value: val,
                    detail: "重复的来源字段".into(),
                    severity: IssueSeverity::BatchHold,
                });
            }
        }
        if !holds.is_empty() {
            return ImportOutcome::Held {
                hash,
                issues: holds,
            };
        }
        for k in META {
            if !meta.contains_key(k) {
                holds.push(RowIssue {
                    sheet: "来源".into(),
                    row: 0,
                    col: k.into(),
                    code: "MISSING_META_KEY".into(),
                    raw_value: String::new(),
                    detail: format!("缺少必填来源字段：{k}"),
                    severity: IssueSeverity::BatchHold,
                });
            }
        }
        if !holds.is_empty() {
            return ImportOutcome::Held {
                hash,
                issues: holds,
            };
        }
        if meta["格式版本"] != "1" || meta["币种"] != "CNY" || meta["金额单位"] != "元" {
            holds.push(RowIssue {
                sheet: "来源".into(),
                row: 0,
                col: "格式版本/币种/金额单位".into(),
                code: "UNSUPPORTED_CONTRACT".into(),
                raw_value: format!("{}/{}/{}", meta["格式版本"], meta["币种"], meta["金额单位"]),
                detail: "首版仅支持 格式版本=1、币种=CNY、金额单位=元".into(),
                severity: IssueSeverity::BatchHold,
            });
        }
        own = meta["本方账号"].clone();
        if !named(&own) || meta["原件编号"].is_empty() {
            holds.push(RowIssue {
                sheet: "来源".into(),
                row: 0,
                col: "本方账号/原件编号".into(),
                code: "INVALID_OWNER_OR_SOURCE".into(),
                raw_value: format!("{own} / {}", meta["原件编号"]),
                detail: "本方账号或原件编号不明".into(),
                severity: IssueSeverity::BatchHold,
            });
        }
        balance = if meta["期初余额"].is_empty() {
            None
        } else {
            match amount_text(&meta["期初余额"]) {
                Ok(v) => Some(v),
                Err((code, detail)) => {
                    holds.push(RowIssue {
                        sheet: "来源".into(),
                        row: 0,
                        col: "期初余额".into(),
                        code: code.into(),
                        raw_value: meta["期初余额"].clone(),
                        detail,
                        severity: IssueSeverity::BatchHold,
                    });
                    None
                }
            }
        };
    }

    let ledger_range = match w.worksheet_range("流水") {
        Ok(s) => s,
        Err(_) => {
            holds.push(RowIssue {
                sheet: "流水".into(),
                row: 0,
                col: "-".into(),
                code: "MISSING_SHEET".into(),
                raw_value: "流水".into(),
                detail: "缺少「流水」工作表".into(),
                severity: IssueSeverity::BatchHold,
            });
            return ImportOutcome::Held {
                hash,
                issues: holds,
            };
        }
    };

    let fields = if legacy {
        vec!["日期", "本方", "对手"]
    } else {
        HEAD.to_vec()
    };
    let normalize = |k: String| {
        if legacy {
            match k.as_str() {
                "记账日" => "日期".into(),
                "账号" => "本方".into(),
                "对手账号" | "交易对方" => "对手".into(),
                "交易后余额" => "余额".into(),
                _ => k,
            }
        } else {
            k
        }
    };

    let offset = ledger_range.start().map(|p| p.0 as usize).unwrap_or(0);
    let ledger_col_off = ledger_range.start().map(|p| p.1 as usize).unwrap_or(0);
    let mut headers: BTreeMap<String, usize> = BTreeMap::new();
    let mut col_names: Vec<String> = Vec::new();
    let mut header_row_idx: Option<usize> = None;

    for (j, row) in ledger_range.rows().enumerate() {
        let line = offset + j + 1;
        let mut names = Vec::with_capacity(row.len());
        let mut bad_header_cell = false;
        for (i, c) in row.iter().enumerate() {
            match cell(Some(c)) {
                Ok(v) => names.push(normalize(v)),
                Err((code, detail)) => {
                    holds.push(RowIssue {
                        sheet: "流水".into(),
                        row: line,
                        col: format!("{}列", col_letter(i)),
                        code: code.into(),
                        raw_value: raw_display(Some(c)),
                        detail,
                        severity: IssueSeverity::BatchHold,
                    });
                    bad_header_cell = true;
                }
            }
        }
        if bad_header_cell {
            return ImportOutcome::Held {
                hash,
                issues: holds,
            };
        }
        if fields.iter().all(|h| names.iter().any(|n| n == h)) {
            for (i, k) in names.iter().enumerate() {
                if !k.is_empty() && headers.insert(k.clone(), i).is_some() {
                    holds.push(RowIssue {
                        sheet: "流水".into(),
                        row: line,
                        col: k.clone(),
                        code: "DUPLICATE_HEADER".into(),
                        raw_value: k.clone(),
                        detail: format!("「流水」表头存在重复列名：{k}"),
                        severity: IssueSeverity::BatchHold,
                    });
                }
            }
            col_names = names;
            header_row_idx = Some(j);
            if legacy
                && (!headers.contains_key("余额")
                    || !(headers.contains_key("有符号金额")
                        ^ (headers.contains_key("贷方") && headers.contains_key("借方"))))
            {
                holds.push(RowIssue {
                    sheet: "流水".into(),
                    row: line,
                    col: "金额".into(),
                    code: "LEGACY_AMOUNT_AMBIGUOUS".into(),
                    raw_value: String::new(),
                    detail: "旧表金额列不明确".into(),
                    severity: IssueSeverity::BatchHold,
                });
            }
            break;
        } else if !legacy || j >= 15 {
            let missing: Vec<_> = fields
                .iter()
                .filter(|h| !names.iter().any(|n| n == **h))
                .copied()
                .collect();
            holds.push(RowIssue {
                sheet: "流水".into(),
                row: line,
                col: missing.join(","),
                code: "MISSING_HEADER".into(),
                raw_value: names.join(" | "),
                detail: format!("未找到唯一完整表头，缺少列：{}", missing.join("、")),
                severity: IssueSeverity::BatchHold,
            });
            break;
        }
    }

    match w.worksheet_formula("流水") {
        Ok(f) => holds.extend(scan_formulas(
            "流水",
            &f,
            Some((&col_names, ledger_col_off)),
        )),
        Err(_) => holds.push(RowIssue {
            sheet: "流水".into(),
            row: 0,
            col: "-".into(),
            code: "FORMULA_READ_ERROR".into(),
            raw_value: String::new(),
            detail: "流水工作表公式检查失败".into(),
            severity: IssueSeverity::BatchHold,
        }),
    }

    if !holds.is_empty() {
        return ImportOutcome::Held {
            hash,
            issues: holds,
        };
    }

    let Some(hdr_idx) = header_row_idx else {
        holds.push(RowIssue {
            sheet: "流水".into(),
            row: 0,
            col: "-".into(),
            code: "MISSING_HEADER".into(),
            raw_value: String::new(),
            detail: "流水工作表为空或缺少表头".into(),
            severity: IssueSeverity::BatchHold,
        });
        return ImportOutcome::Held {
            hash,
            issues: holds,
        };
    };

    let mut rows: Vec<Row> = Vec::new();
    let mut quarantined: Vec<QuarantinedRow> = Vec::new();
    let mut row_issues: Vec<RowIssue> = Vec::new();
    let mut balance_chain_unverified = false;
    let mut prev_date: Option<NaiveDate> = None;
    let mut prev_time: Option<NaiveTime> = None;

    for (j, row) in ledger_range.rows().enumerate().skip(hdr_idx + 1) {
        let line = offset + j + 1;
        if row.iter().all(|d| d == &Data::Empty) {
            continue;
        }
        let raw_line = make_raw_line(row, &col_names);
        let col = |k: &str| headers.get(k).and_then(|i| row.get(*i));

        // 提取可用于隔离记录的尽量多的上下文（日期/金额）
        let raw_date = raw_display(if legacy {
            col("日期")
        } else {
            col("交易日期")
        });
        let raw_time = if legacy {
            String::new()
        } else {
            raw_display(col("交易时间"))
        };
        let rough_stamp = if raw_time.is_empty() {
            raw_date.clone()
        } else {
            format!("{raw_date} {raw_time}")
        };
        let rough_amount = if legacy {
            None
        } else {
            cents(&raw_display(col("金额")))
        };

        let mut push_quarantine =
            |owner: &str, col_name: &str, code: &str, raw_val: String, detail: String| {
                balance = None;
                balance_chain_unverified = true;
                row_issues.push(RowIssue {
                    sheet: "流水".into(),
                    row: line,
                    col: col_name.into(),
                    code: code.into(),
                    raw_value: raw_val.clone(),
                    detail: detail.clone(),
                    severity: IssueSeverity::RowQuarantine,
                });
                quarantined.push(QuarantinedRow {
                    id: format!("{hash}:{line}"),
                    sheet: "流水".into(),
                    line,
                    col: col_name.into(),
                    code: code.into(),
                    raw_value: raw_val,
                    detail,
                    owner: owner.into(),
                    stamp: rough_stamp.clone(),
                    amount: rough_amount,
                    raw_line: raw_line.clone(),
                });
            };

        let f = |k: &'static str| -> Result<String, (&'static str, &'static str, String)> {
            cell(col(k)).map_err(|(code, detail)| (k, code, detail))
        };

        if !legacy {
            let status = match f("核验状态") {
                Ok(v) => v,
                Err((c, code, detail)) => {
                    push_quarantine(&own, c, code, raw_display(col(c)), detail);
                    continue;
                }
            };
            if status != "已核" {
                let code = if status == "未核" {
                    "UNVERIFIED_OCR"
                } else {
                    "ABNORMAL_VERIFY_STATUS"
                };
                push_quarantine(
                    &own,
                    "核验状态",
                    code,
                    status.clone(),
                    format!("核验状态为「{status}」，行已隔离至待核区，未计入确定统计"),
                );
                continue;
            }
        }

        let parsed = (|| -> Result<
            (
                String,
                String,
                NaiveDate,
                Option<NaiveTime>,
                String,
                i64,
                Option<i64>,
                String,
                String,
            ),
            (&str, &'static str, String, String),
        > {
            let (a, b, d, t, x, ab, source, note) = if legacy {
                let x = if headers.contains_key("有符号金额") {
                    let s = f("有符号金额")
                        .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    amount_text(&s)
                        .map_err(|(code, det)| ("有符号金额", code, s.clone(), det))?
                } else {
                    let credit =
                        f("贷方").map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let debit =
                        f("借方").map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    match (credit.is_empty(), debit.is_empty()) {
                        (true, false) => {
                            let v = amount_text(&debit)
                                .map_err(|(code, det)| ("借方", code, debit.clone(), det))?;
                            if v <= 0 {
                                return Err(("借方", "INVALID_AMOUNT", debit, "借方金额应为正".into()));
                            }
                            -v
                        }
                        (false, true) => {
                            let v = amount_text(&credit)
                                .map_err(|(code, det)| ("贷方", code, credit.clone(), det))?;
                            if v <= 0 {
                                return Err(("贷方", "INVALID_AMOUNT", credit, "贷方金额应为正".into()));
                            }
                            v
                        }
                        _ => {
                            return Err((
                                "借方/贷方",
                                "DEBIT_CREDIT_CONFLICT",
                                format!("{debit}/{credit}"),
                                "借贷列冲突".into(),
                            ))
                        }
                    }
                };
                let a = account_cell(col("本方"))
                    .map_err(|(code, det)| ("本方", code, raw_display(col("本方")), det))?;
                let b = account_cell(col("对手"))
                    .map_err(|(code, det)| ("对手", code, raw_display(col("对手")), det))?;
                let d = f("日期").map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                let ab = f("余额").map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                (a, b, d, String::new(), x, ab, "旧样例".into(), String::new())
            } else {
                let m_str =
                    f("金额").map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                let m = amount_text(&m_str)
                    .map_err(|(code, det)| ("金额", code, m_str.clone(), det))?;
                if m <= 0 {
                    return Err(("金额", "NON_POSITIVE_AMOUNT", m_str, "金额须为正数".into()));
                }
                let dir_str =
                    f("方向").map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                let x = match dir_str.as_str() {
                    "收" => m,
                    "付" => -m,
                    _ => {
                        return Err((
                            "方向",
                            "INVALID_DIRECTION",
                            dir_str,
                            "方向须为「收」或「付」".into(),
                        ))
                    }
                };
                let b = account_cell(col("对方账号"))
                    .map_err(|(code, det)| ("对方账号", code, raw_display(col("对方账号")), det))?;
                let d = f("交易日期")
                    .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                let t = f("交易时间")
                    .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                let ab = f("交易后余额")
                    .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                let orig_sheet = f("原表名")
                    .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                let orig_row = f("原行号")
                    .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                let orig_page = f("原页码")
                    .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                let page_seq = f("页内序号")
                    .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                let other_name = f("对方户名")
                    .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                let summary_txt = f("摘要")
                    .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                let bank_ref = f("银行参考号")
                    .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;

                let source = if orig_page.is_empty() {
                    format!("{} {} 第{}行", meta["原件编号"], orig_sheet, orig_row)
                } else {
                    format!(
                        "{} {} {}行 PDF{}页{}笔",
                        meta["原件编号"], orig_sheet, orig_row, orig_page, page_seq
                    )
                };
                let note = format!(
                    "{} {} {} {}",
                    meta["本方户名"], other_name, summary_txt, bank_ref
                );
                (own.clone(), b, d, t, x, ab, source, note)
            };

            if !named(&a) || x == 0 || x == i64::MIN {
                return Err(("本方/金额", "INVALID_ROW", a, "本方账号或金额无效".into()));
            }
            let date = day(&d).map_err(|(code, det)| ("交易日期", code, d.clone(), det))?;
            if !legacy {
                for k in ["查询起日", "查询止日"] {
                    if !meta[k].is_empty() {
                        let bound = day(&meta[k])
                            .map_err(|(code, det)| (k, code, meta[k].clone(), det))?;
                        if (k == "查询起日" && date < bound) || (k == "查询止日" && date > bound)
                        {
                            return Err((
                                "交易日期",
                                "OUT_OF_PERIOD",
                                d.clone(),
                                format!("交易日期超出声明{k}（{}）", meta[k]),
                            ));
                        }
                    }
                }
            }
            let (parsed_time, stamp) = if t.is_empty() {
                // 保留日精度，严禁为缺时行补 00:00:00
                (None, d)
            } else {
                if t.len() != 8 {
                    return Err((
                        "交易时间",
                        "INVALID_TIME",
                        t,
                        "时间格式须为 HH:MM:SS（缺时请留空）".into(),
                    ));
                }
                let nt = NaiveTime::parse_from_str(&t, "%H:%M:%S").map_err(|_| {
                    (
                        "交易时间",
                        "INVALID_TIME",
                        t.clone(),
                        "时间值无效（须为 HH:MM:SS）".into(),
                    )
                })?;
                (Some(nt), format!("{d} {t}"))
            };
            let after = if ab.is_empty() {
                None
            } else {
                Some(
                    amount_text(&ab)
                        .map_err(|(code, det)| ("交易后余额", code, ab.clone(), det))?,
                )
            };
            Ok((a, b, date, parsed_time, stamp, x, after, source, note))
        })();

        let (a, b, date, parsed_time, stamp, x, after, source, note) = match parsed {
            Ok(v) => v,
            Err((col_name, code, raw_val, detail)) => {
                push_quarantine(&own, col_name, code, raw_val, detail);
                continue;
            }
        };

        if !own.is_empty() && a != own {
            holds.push(RowIssue {
                sheet: "流水".into(),
                row: line,
                col: "本方账号".into(),
                code: "OWNER_CHANGED".into(),
                raw_value: a,
                detail: format!("同一工作簿内本方账号发生变化（原 {own}）"),
                severity: IssueSeverity::BatchHold,
            });
            continue;
        }
        own = a.clone();

        // 仅在跨日倒序，或同日且相邻两行均具备精确时间且倒序时提示顺序异常；
        // 同日缺时行不补零点，不虚构顺序。
        if let Some(pd) = prev_date {
            if date < pd {
                push_quarantine(
                    &own,
                    "交易日期",
                    "ORDER_ANOMALY",
                    stamp.clone(),
                    format!("交易日期早于上一有效行（{}）", pd),
                );
                continue;
            }
            if date == pd {
                if let (Some(pt), Some(ct)) = (prev_time, parsed_time) {
                    if ct < pt {
                        push_quarantine(
                            &own,
                            "交易时间",
                            "ORDER_ANOMALY",
                            stamp.clone(),
                            format!("同日精确时间早于上一有效行（{}）", pt),
                        );
                        continue;
                    }
                }
            }
        }
        prev_date = Some(date);
        prev_time = parsed_time;

        // 余额勾稽：报告前值、预期值、实值、差额，绝不悄悄翻符号或填平；余额断点触发全批暂缓。
        if let (Some(prev_bal), Some(actual_bal)) = (balance, after) {
            let expected = prev_bal.checked_add(x);
            if expected != Some(actual_bal) {
                let exp_str = expected
                    .map(|e| yuan(e.into()))
                    .unwrap_or_else(|| "溢出".into());
                let diff_str = expected
                    .map(|e| yuan(i128::from(actual_bal) - i128::from(e)))
                    .unwrap_or_else(|| "溢出".into());
                holds.push(RowIssue {
                    sheet: "流水".into(),
                    row: line,
                    col: "交易后余额".into(),
                    code: "BALANCE_BREAK".into(),
                    raw_value: yuan(actual_bal.into()),
                    detail: format!(
                        "余额断点：前值={} 元，本笔变化={} 元，预期={} 元，实值={} 元，差额={} 元",
                        yuan(prev_bal.into()),
                        yuan(x.into()),
                        exp_str,
                        yuan(actual_bal.into()),
                        diff_str
                    ),
                    severity: IssueSeverity::BatchHold,
                });
            }
        }
        balance = after;

        let (src, dst) = if x > 0 {
            (b, a.clone())
        } else {
            (a.clone(), b)
        };
        let currency = if legacy {
            "CNY".to_owned()
        } else {
            meta["币种"].clone()
        };
        rows.push(Row {
            id: format!("{hash}:{line}"),
            owner: a.clone(),
            src,
            dst,
            currency,
            stamp,
            amount: x.abs(),
            after,
            evidence: format!("{a} 流水!{line} · {source}"),
            note,
        });
    }

    if !holds.is_empty() {
        return ImportOutcome::Held {
            hash,
            issues: holds,
        };
    }

    if rows.is_empty() && quarantined.is_empty() {
        return ImportOutcome::Held {
            hash,
            issues: vec![RowIssue {
                sheet: "流水".into(),
                row: 0,
                col: "-".into(),
                code: "EMPTY_LEDGER".into(),
                raw_value: String::new(),
                detail: "没有可读取的记录".into(),
                severity: IssueSeverity::BatchHold,
            }],
        };
    }

    let mut inflow_count = 0usize;
    let mut inflow_total = 0i128;
    let mut outflow_count = 0usize;
    let mut outflow_total = 0i128;
    for r in &rows {
        if r.dst == r.owner {
            inflow_count += 1;
            inflow_total += i128::from(r.amount);
        } else {
            outflow_count += 1;
            outflow_total += i128::from(r.amount);
        }
    }
    let declared_period = {
        let start = meta.get("查询起日").map(String::as_str).unwrap_or("");
        let end = meta.get("查询止日").map(String::as_str).unwrap_or("");
        if start.is_empty() && end.is_empty() {
            "未声明".into()
        } else {
            format!(
                "{} ~ {}",
                if start.is_empty() { "未知" } else { start },
                if end.is_empty() { "未知" } else { end }
            )
        }
    };
    let actual_period = if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
        format!("{} ~ {}", &first.stamp[..10], &last.stamp[..10])
    } else {
        "无有效已核行".into()
    };
    let summary = BatchSummary {
        hash: hash.clone(),
        owner: own,
        owner_name: meta.get("本方户名").cloned().unwrap_or_default(),
        declared_period,
        actual_period,
        row_count: rows.len(),
        quarantined_count: quarantined.len(),
        balance_chain_unverified,
        reconciled_days: Vec::new(),
        inflow_count,
        inflow_total,
        outflow_count,
        outflow_total,
        first_balance: rows.first().and_then(|r| r.after),
        last_balance: rows.last().and_then(|r| r.after),
    };

    ImportOutcome::Ready(Batch {
        hash,
        meta: format!("{meta:?}"),
        rows,
        quarantined,
        issues: row_issues,
        summary,
    })
}

/// 兼容旧调用接口：全批暂缓时返回包含结构化定位信息的 Err；可入库时返回 Batch（含有效行与隔离待核行）。
pub fn read(path: &Path, legacy: bool) -> Res<Batch> {
    match inspect(path, legacy) {
        ImportOutcome::Ready(batch) => Ok(batch),
        ImportOutcome::Held { hash, issues } => {
            Err(ImportOutcome::format_held_report(path, &hash, &issues))
        }
    }
}

struct PendingLedgerRow {
    date: NaiveDate,
    sheet: String,
    line: usize,
    delta: i64,
    after: Option<i64>,
    row: Row,
    /// 该行之前是否隔着被隔离待核的行（若隔着则不能与前面的余额连链）
    broken_before: bool,
}

fn sequential_balance_ok(prev_bal: Option<i64>, items: &[PendingLedgerRow]) -> bool {
    let mut cur = prev_bal;
    for item in items {
        if let (Some(p), Some(a)) = (cur, item.after) {
            if p.checked_add(item.delta) != Some(a) {
                return false;
            }
        }
        cur = item.after;
    }
    true
}

/// 在同一天内按「前值 + Δ = 交易后余额」寻找严格首尾相接的余额链排列（O(N log N) 索引 + 有界 DFS）。
/// 解决银行日终结息（时间记 00:00:00 或空）被银行导出插到白天交易前面造成的假余额断点；
/// 若账面存在真实缺行或金额差错，必返回 None 并照常触发 BALANCE_BREAK 全批暂缓。
fn find_same_day_balance_chain(
    prev_bal: Option<i64>,
    items: &[PendingLedgerRow],
) -> Option<Vec<usize>> {
    let n = items.len();
    if n < 2 {
        return None;
    }
    let mut by_req_prev: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    let mut req_counts: BTreeMap<i64, usize> = BTreeMap::new();
    let mut after_counts: BTreeMap<i64, usize> = BTreeMap::new();

    for (i, item) in items.iter().enumerate() {
        let a = item.after?;
        let rp = a.checked_sub(item.delta)?;
        by_req_prev.entry(rp).or_default().push(i);
        *req_counts.entry(rp).or_insert(0) += 1;
        *after_counts.entry(a).or_insert(0) += 1;
    }

    let starts: Vec<usize> = if let Some(b0) = prev_bal {
        by_req_prev.get(&b0).cloned().unwrap_or_default()
    } else {
        // 无期初余额（如首日）：按欧拉通路入度/出度定位唯一链头余额
        let mut unbalanced_starts = Vec::new();
        for (&bal, &rc) in &req_counts {
            let ac = after_counts.get(&bal).copied().unwrap_or(0);
            if rc > ac {
                if rc - ac > 1 {
                    return None;
                }
                unbalanced_starts.push(bal);
            }
        }
        if unbalanced_starts.len() > 1 {
            return None;
        }
        if let Some(&start_bal) = unbalanced_starts.first() {
            by_req_prev.get(&start_bal).cloned().unwrap_or_default()
        } else {
            (0..n).collect()
        }
    };

    if starts.is_empty() {
        return None;
    }

    fn dfs(
        items: &[PendingLedgerRow],
        by_req_prev: &BTreeMap<i64, Vec<usize>>,
        used: &mut [bool],
        path: &mut Vec<usize>,
        budget: &mut usize,
    ) -> bool {
        if path.len() == items.len() {
            return true;
        }
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let cur_bal = items[*path.last().unwrap()].after.unwrap();
        let Some(cands) = by_req_prev.get(&cur_bal) else {
            return false;
        };
        let mut tried_pairs: Vec<(i64, i64)> = Vec::new();
        for &idx in cands {
            if used[idx] {
                continue;
            }
            let sig = (items[idx].delta, items[idx].after.unwrap());
            if tried_pairs.contains(&sig) {
                continue;
            }
            tried_pairs.push(sig);
            used[idx] = true;
            path.push(idx);
            if dfs(items, by_req_prev, used, path, budget) {
                return true;
            }
            path.pop();
            used[idx] = false;
        }
        false
    }

    let mut used = vec![false; n];
    let mut path = Vec::with_capacity(n);
    let mut budget = 10_000usize;
    let mut tried_start_sigs: Vec<(i64, i64)> = Vec::new();
    for s_idx in starts {
        let sig = (items[s_idx].delta, items[s_idx].after.unwrap());
        if tried_start_sigs.contains(&sig) {
            continue;
        }
        tried_start_sigs.push(sig);
        used[s_idx] = true;
        path.push(s_idx);
        if dfs(items, &by_req_prev, &mut used, &mut path, &mut budget) {
            return Some(path);
        }
        path.pop();
        used[s_idx] = false;
    }
    None
}

fn verify_and_reconcile_rows(
    initial_balance: Option<i64>,
    pending: Vec<PendingLedgerRow>,
    holds: &mut Vec<RowIssue>,
) -> (Vec<Row>, Vec<String>) {
    let mut out_rows = Vec::with_capacity(pending.len());
    let mut reconciled_days = Vec::new();
    let mut balance = initial_balance;

    // 按「同日期且中间无隔离断口」分段核验
    let mut idx = 0usize;
    while idx < pending.len() {
        if pending[idx].broken_before {
            balance = None;
        }
        let day_date = pending[idx].date;
        let mut end = idx + 1;
        while end < pending.len() && pending[end].date == day_date && !pending[end].broken_before {
            end += 1;
        }
        let slice = &pending[idx..end];
        if sequential_balance_ok(balance, slice) {
            for item in slice {
                balance = item.after;
                out_rows.push(item.row.clone());
            }
        } else if let Some(perm) = find_same_day_balance_chain(balance, slice) {
            let line_order: Vec<String> = perm
                .iter()
                .map(|&i| format!("第{}行", slice[i].line))
                .collect();
            let last_after = slice[*perm.last().unwrap()].after;
            let first_after = slice[perm[0]].after;
            let bal_span = match (first_after, last_after) {
                (Some(a), Some(b)) => format!("{} → {} 元", yuan(a.into()), yuan(b.into())),
                _ => "已闭环".into(),
            };
            reconciled_days.push(format!(
                "{day_date}：同日 {} 笔导出序与账面入账序不一致，已按余额链闭环核验（入账序：{}，余额 {bal_span}）",
                slice.len(),
                line_order.join(" → ")
            ));
            for &i in &perm {
                balance = slice[i].after;
                out_rows.push(slice[i].row.clone());
            }
        } else {
            for item in slice {
                if let (Some(prev_bal), Some(actual_bal)) = (balance, item.after) {
                    let expected = prev_bal.checked_add(item.delta);
                    if expected != Some(actual_bal) {
                        let exp_str = expected
                            .map(|e| yuan(e.into()))
                            .unwrap_or_else(|| "溢出".into());
                        let diff_str = expected
                            .map(|e| yuan(i128::from(actual_bal) - i128::from(e)))
                            .unwrap_or_else(|| "溢出".into());
                        holds.push(RowIssue {
                            sheet: item.sheet.clone(),
                            row: item.line,
                            col: "交易后余额".into(),
                            code: "BALANCE_BREAK".into(),
                            raw_value: yuan(actual_bal.into()),
                            detail: format!(
                                "余额断点：前值={} 元，本笔变化={} 元，预期={} 元，实值={} 元，差额={} 元",
                                yuan(prev_bal.into()),
                                yuan(item.delta.into()),
                                exp_str,
                                yuan(actual_bal.into()),
                                diff_str
                            ),
                            severity: IssueSeverity::BatchHold,
                        });
                    }
                }
                balance = item.after;
                out_rows.push(item.row.clone());
            }
        }
        idx = end;
    }

    (out_rows, reconciled_days)
}

/// 将 `trace-importer` 经人工确认后物化的标准合同工作簿（StandardWorkbook）送入与 P2 完全一致的质量核验引擎：
/// - 原始文件公式单元格 / 余额断点 -> 全批暂缓（BatchHold）
/// - 同一天内因银行日终结息（00:00:00 或空时间）插队导致的顺序错位，按「前值 + Δ = 余额」做同日余额链闭环核验并明示提示
/// - 归一化阶段或行级校验异常（科学计数法、数值长卡号、方向无法识别等）-> 逐行隔离待核（RowQuarantine）
/// - 批次摘要（SHA-256）严格沿用原始输入文件字节摘要，确保重复导入同一原始银行表自动去重。
pub fn inspect_standard_workbook(sw: &trace_importer::StandardWorkbook) -> ImportOutcome {
    let hash = sw.original_hash.clone();
    let mut holds: Vec<RowIssue> = Vec::new();

    for f in &sw.formula_holds {
        holds.push(RowIssue {
            sheet: f.sheet.clone(),
            row: f.row,
            col: format!("{}列", col_letter(f.col_idx)),
            code: "FORMULA_CELL".into(),
            raw_value: format!("={}", f.formula),
            detail: "检测到公式单元格，禁止信任公式缓存值，请导出纯值后再导入".into(),
            severity: IssueSeverity::BatchHold,
        });
    }

    for k in META {
        if !sw.meta.contains_key(k) {
            holds.push(RowIssue {
                sheet: "来源".into(),
                row: 0,
                col: k.into(),
                code: "MISSING_META_KEY".into(),
                raw_value: String::new(),
                detail: format!("缺少必填来源字段：{k}"),
                severity: IssueSeverity::BatchHold,
            });
        }
    }
    if !holds.is_empty() {
        return ImportOutcome::Held {
            hash,
            issues: holds,
        };
    }

    if sw.meta["格式版本"] != "1" || sw.meta["币种"] != "CNY" || sw.meta["金额单位"] != "元"
    {
        holds.push(RowIssue {
            sheet: "来源".into(),
            row: 0,
            col: "格式版本/币种/金额单位".into(),
            code: "UNSUPPORTED_CONTRACT".into(),
            raw_value: format!(
                "{}/{}/{}",
                sw.meta["格式版本"], sw.meta["币种"], sw.meta["金额单位"]
            ),
            detail: "首版仅支持 格式版本=1、币种=CNY、金额单位=元".into(),
            severity: IssueSeverity::BatchHold,
        });
    }

    let own = sw.meta["本方账号"].clone();
    if !named(&own) || sw.meta["原件编号"].is_empty() {
        holds.push(RowIssue {
            sheet: "来源".into(),
            row: 0,
            col: "本方账号/原件编号".into(),
            code: "INVALID_OWNER_OR_SOURCE".into(),
            raw_value: format!("{own} / {}", sw.meta["原件编号"]),
            detail: "本方账号或原件编号不明".into(),
            severity: IssueSeverity::BatchHold,
        });
    }

    let initial_balance = if sw.meta["期初余额"].is_empty() {
        None
    } else {
        match amount_text(&sw.meta["期初余额"]) {
            Ok(v) => Some(v),
            Err((code, detail)) => {
                holds.push(RowIssue {
                    sheet: "来源".into(),
                    row: 0,
                    col: "期初余额".into(),
                    code: code.into(),
                    raw_value: sw.meta["期初余额"].clone(),
                    detail,
                    severity: IssueSeverity::BatchHold,
                });
                None
            }
        }
    };

    if !holds.is_empty() {
        return ImportOutcome::Held {
            hash,
            issues: holds,
        };
    }

    let mut pending_rows: Vec<PendingLedgerRow> = Vec::new();
    let mut quarantined: Vec<QuarantinedRow> = Vec::new();
    let mut row_issues: Vec<RowIssue> = Vec::new();
    let mut balance_chain_unverified = false;
    let mut broken_before_next = false;
    let mut prev_date: Option<NaiveDate> = None;

    for item in &sw.rows {
        match item {
            trace_importer::MaterializedRow::Quarantine { issue, .. } => {
                broken_before_next = true;
                balance_chain_unverified = true;
                row_issues.push(RowIssue {
                    sheet: issue.sheet.clone(),
                    row: issue.row,
                    col: issue.col.clone(),
                    code: issue.code.clone(),
                    raw_value: issue.raw_value.clone(),
                    detail: issue.detail.clone(),
                    severity: IssueSeverity::RowQuarantine,
                });
                quarantined.push(QuarantinedRow {
                    id: format!("{hash}:{}", issue.row),
                    sheet: issue.sheet.clone(),
                    line: issue.row,
                    col: issue.col.clone(),
                    code: issue.code.clone(),
                    raw_value: issue.raw_value.clone(),
                    detail: issue.detail.clone(),
                    owner: own.clone(),
                    stamp: issue.rough_stamp.clone(),
                    amount: issue.rough_amount,
                    raw_line: issue.raw_line.clone(),
                });
            }
            trace_importer::MaterializedRow::Valid(sr) => {
                let line = sr.orig_row;
                let rough_stamp = if sr.trade_time.is_empty() {
                    sr.trade_date.clone()
                } else {
                    format!("{} {}", sr.trade_date, sr.trade_time)
                };
                let rough_amount = cents(&sr.amount);
                let raw_line = format!(
                    "日期={} | 时间={} | 方向={} | 金额={} | 余额={} | 对方账号={} | 对方户名={} | 摘要={}",
                    sr.trade_date,
                    sr.trade_time,
                    sr.direction,
                    sr.amount,
                    sr.balance,
                    sr.counter_account,
                    sr.counter_name,
                    sr.summary
                );

                let mut push_q = |col_name: &str, code: &str, raw_val: String, detail: String| {
                    broken_before_next = true;
                    balance_chain_unverified = true;
                    row_issues.push(RowIssue {
                        sheet: sr.orig_sheet.clone(),
                        row: line,
                        col: col_name.into(),
                        code: code.into(),
                        raw_value: raw_val.clone(),
                        detail: detail.clone(),
                        severity: IssueSeverity::RowQuarantine,
                    });
                    quarantined.push(QuarantinedRow {
                        id: format!("{hash}:{line}"),
                        sheet: sr.orig_sheet.clone(),
                        line,
                        col: col_name.into(),
                        code: code.into(),
                        raw_value: raw_val,
                        detail,
                        owner: own.clone(),
                        stamp: rough_stamp.clone(),
                        amount: rough_amount,
                        raw_line: raw_line.clone(),
                    });
                };

                let parsed = (|| -> Result<(NaiveDate, String, i64, Option<i64>), (&str, &'static str, String, String)> {
                    let m = amount_text(&sr.amount)
                        .map_err(|(c, d)| ("金额", c, sr.amount.clone(), d))?;
                    if m <= 0 {
                        return Err(("金额", "NON_POSITIVE_AMOUNT", sr.amount.clone(), "金额须为正数".into()));
                    }
                    let x = match sr.direction.as_str() {
                        "收" => m,
                        "付" => -m,
                        _ => return Err(("方向", "INVALID_DIRECTION", sr.direction.clone(), "方向须为「收」或「付」".into())),
                    };
                    let date = day(&sr.trade_date)
                        .map_err(|(c, d)| ("交易日期", c, sr.trade_date.clone(), d))?;
                    for k in ["查询起日", "查询止日"] {
                        if !sw.meta[k].is_empty() {
                            let bound = day(&sw.meta[k])
                                .map_err(|(c, d)| (k, c, sw.meta[k].clone(), d))?;
                            if (k == "查询起日" && date < bound) || (k == "查询止日" && date > bound) {
                                return Err((
                                    "交易日期",
                                    "OUT_OF_PERIOD",
                                    sr.trade_date.clone(),
                                    format!("交易日期超出声明{k}（{}）", sw.meta[k]),
                                ));
                            }
                        }
                    }
                    let stamp = if sr.trade_time.is_empty() {
                        sr.trade_date.clone()
                    } else {
                        NaiveTime::parse_from_str(&sr.trade_time, "%H:%M:%S").map_err(|_| {
                            ("交易时间", "INVALID_TIME", sr.trade_time.clone(), "时间格式须为 HH:MM:SS".into())
                        })?;
                        format!("{} {}", sr.trade_date, sr.trade_time)
                    };
                    let after = if sr.balance.is_empty() {
                        None
                    } else {
                        Some(
                            amount_text(&sr.balance)
                                .map_err(|(c, d)| ("交易后余额", c, sr.balance.clone(), d))?,
                        )
                    };
                    Ok((date, stamp, x, after))
                })();

                let (date, stamp, x, after) = match parsed {
                    Ok(v) => v,
                    Err((c, code, rv, det)) => {
                        push_q(c, code, rv, det);
                        continue;
                    }
                };

                // 跨日期倒序仍严格隔离；同日内的时间/行序错位（如银行日终结息记 00:00:00 插在白天交易前）
                // 统一交由同日余额链闭环核验，凭账面余额证明真实入账序。
                if let Some(pd) = prev_date {
                    if date < pd {
                        push_q(
                            "交易日期",
                            "ORDER_ANOMALY",
                            stamp.clone(),
                            format!("交易日期早于上一有效行（{pd}）"),
                        );
                        continue;
                    }
                }
                prev_date = Some(date);

                let (src, dst) = if x > 0 {
                    (sr.counter_account.clone(), own.clone())
                } else {
                    (own.clone(), sr.counter_account.clone())
                };
                let source = format!("{} {} 第{}行", sw.meta["原件编号"], sr.orig_sheet, line);
                let mut note = format!(
                    "{} {} {} {}",
                    sw.meta["本方户名"], sr.counter_name, sr.summary, sr.bank_ref
                );
                if !sr.extra_clues.is_empty() {
                    note.push_str(" | 线索: ");
                    note.push_str(&sr.extra_clues);
                }
                pending_rows.push(PendingLedgerRow {
                    date,
                    sheet: sr.orig_sheet.clone(),
                    line,
                    delta: x,
                    after,
                    broken_before: broken_before_next,
                    row: Row {
                        id: format!("{hash}:{line}"),
                        owner: own.clone(),
                        src,
                        dst,
                        currency: sw.meta["币种"].clone(),
                        stamp,
                        amount: x.abs(),
                        after,
                        evidence: format!("{own} {}!{line} · {source}", sr.orig_sheet),
                        note,
                    },
                });
                broken_before_next = false;
            }
        }
    }

    let (rows, reconciled_days) =
        verify_and_reconcile_rows(initial_balance, pending_rows, &mut holds);

    if !holds.is_empty() {
        return ImportOutcome::Held {
            hash,
            issues: holds,
        };
    }

    if rows.is_empty() && quarantined.is_empty() {
        return ImportOutcome::Held {
            hash,
            issues: vec![RowIssue {
                sheet: "流水".into(),
                row: 0,
                col: "-".into(),
                code: "EMPTY_LEDGER".into(),
                raw_value: String::new(),
                detail: "没有可读取的记录".into(),
                severity: IssueSeverity::BatchHold,
            }],
        };
    }

    let mut inflow_count = 0usize;
    let mut inflow_total = 0i128;
    let mut outflow_count = 0usize;
    let mut outflow_total = 0i128;
    for r in &rows {
        if r.dst == r.owner {
            inflow_count += 1;
            inflow_total += i128::from(r.amount);
        } else {
            outflow_count += 1;
            outflow_total += i128::from(r.amount);
        }
    }
    let declared_period = {
        let start = sw.meta.get("查询起日").map(String::as_str).unwrap_or("");
        let end = sw.meta.get("查询止日").map(String::as_str).unwrap_or("");
        if start.is_empty() && end.is_empty() {
            "未声明".into()
        } else {
            format!(
                "{} ~ {}",
                if start.is_empty() { "未知" } else { start },
                if end.is_empty() { "未知" } else { end }
            )
        }
    };
    let actual_period = if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
        format!("{} ~ {}", &first.stamp[..10], &last.stamp[..10])
    } else {
        "无有效已核行".into()
    };
    let summary = BatchSummary {
        hash: hash.clone(),
        owner: own,
        owner_name: sw.meta.get("本方户名").cloned().unwrap_or_default(),
        declared_period,
        actual_period,
        row_count: rows.len(),
        quarantined_count: quarantined.len(),
        balance_chain_unverified,
        reconciled_days,
        inflow_count,
        inflow_total,
        outflow_count,
        outflow_total,
        first_balance: rows.first().and_then(|r| r.after),
        last_balance: rows.last().and_then(|r| r.after),
    };

    ImportOutcome::Ready(Batch {
        hash,
        meta: format!("{:?}", sw.meta),
        rows,
        quarantined,
        issues: row_issues,
        summary,
    })
}
