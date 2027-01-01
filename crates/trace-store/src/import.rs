//! 统一质量校验与导入引擎（P2 / P2.5 / P2.6）：
//! - 原表内存直检（`inspect_standard_workbook`）与标准合同 XLSX（`inspect`）走**完全同一套**校验与余额链引擎；
//! - 明确分离原序 (`orig_seq`)、交易时间 (`stamp`) 与账面入账序 (`ledger_seq`)；
//! - 同日余额链明确区分四态：顺序闭环/唯一重排 (`UniqueReconciled`)、多解 (`Ambiguous`)、真实断点 (`Broken`)、搜索预算耗尽 (`BudgetExhausted`)；
//! - 原件摘要 (`source_hash`)、文件摘要 (`file_hash`)、工作表 (`sheet_name`)、解析批次 (`hash`) 与映射/规则版本 (`mapping_version`/`rules_version`/`rules_digest`) 严格分离；
//! - 逐行强制 CNY、拒绝超分精度与科学计数法，结构化保留来源、卡号、参考号与扩展字段。

use calamine::{open_workbook_from_rs, Data, Range, Reader, Xlsx};
use chrono::{NaiveDate, NaiveTime};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::Cursor,
    path::Path,
};
use trace_core::{cents, named, yuan, Row, RowMeta};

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
pub struct BalanceChainConfig {
    /// 同日余额链闭环搜索的最大 DFS 步数预算（超限报告 `BALANCE_CHAIN_BUDGET_EXHAUSTED`，严禁误报为 `BALANCE_BREAK`）。
    pub max_dfs_steps: usize,
}

impl Default for BalanceChainConfig {
    fn default() -> Self {
        Self {
            max_dfs_steps: 10_000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DayChainState {
    Sequential,
    UniqueReconciled,
    Unverified,
    Ambiguous,
    Broken,
    BudgetExhausted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayBalanceOutcome {
    pub date: String,
    pub state: DayChainState,
    pub row_count: usize,
    pub orig_lines: Vec<usize>,
    pub ledger_lines: Vec<usize>,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssueSeverity {
    /// 全批暂缓：合同结构破坏、公式污染、重复列、混币、单位冲突、未确认多卡或余额链异常等，整批不可入库。
    BatchHold,
    /// 逐行隔离待核：单行核验状态未核/异常、长卡号精度失真、超分精度或科学计数法等，隔离保存且不计入确定统计。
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
    /// 解析批次唯一 ID（标准直导文件为文件 SHA-256；原始/转换表按 `(source_hash, sheet_name, mapping_version)` 派生，支持多 Sheet 独立与转换重入防重）。
    pub hash: String,
    /// 实际读入文件的字节 SHA-256。
    pub file_hash: String,
    /// 原始件（原银行表/原件）SHA-256；转换后的标准 XLSX 仍携带原件摘要。
    pub source_hash: String,
    /// 源流水工作表名（多 Sheet 文件中各表独立）。
    pub sheet_name: String,
    /// 导入源文件名（如 `A.xlsx` / `某银行流水.xlsx`，供流水管理直接展示）。
    pub source_filename: String,
    /// 映射方案版本与指纹（如 `standard-v1`、`legacy` 或 `map-v1:<fingerprint>`）。
    pub mapping_version: String,
    /// 实际生效的规则版本标识。
    pub rules_version: String,
    /// 实际生效规则文件的 SHA-256 摘要。
    pub rules_digest: String,
    pub meta: String,
    pub rows: Vec<Row>,
    pub quarantined: Vec<QuarantinedRow>,
    pub issues: Vec<RowIssue>,
    pub balance_outcomes: Vec<DayBalanceOutcome>,
    pub summary: BatchSummary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchSummary {
    pub hash: String,
    pub file_hash: String,
    pub source_hash: String,
    pub sheet_name: String,
    pub mapping_version: String,
    pub rules_version: String,
    pub rules_digest: String,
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
             批次/文件摘要 (SHA-256)：{hash}\n\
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
            "【提示：当前工作库已存在同原件同工作表批次，确认写入不会重复入库】\n"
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
            "（存在隔离待核、缺失余额或未证顺序段落，余额链暂不作为确定归属依据）"
        } else {
            "（余额勾稽通过）"
        };
        let rules_line = if self.rules_digest.is_empty() {
            format!("映射版本：{}", self.mapping_version)
        } else {
            format!(
                "映射版本：{}  |  规则版本：{}  |  规则摘要：{}",
                self.mapping_version,
                self.rules_version,
                &self.rules_digest[..self.rules_digest.len().min(16)]
            )
        };
        let mut out = format!(
            "{dup}【导入前预检（尚未写入数据库）】\n\
             本方账簿：{}（{}）  |  工作表：{}\n\
             声明期间：{}  |  流水实际期间：{}\n\
             有效已核行数：{} 行  |  隔离待核行数：{} 行\n\
             收入合计：{} 笔，{} 元\n\
             支出合计：{} 笔，{} 元\n\
             首尾交易后余额：{bal} {chain_note}\n\
             解析批次 ID：{}\n\
             原件摘要 (SHA-256)：{}\n\
             {rules_line}\n",
            self.owner,
            if self.owner_name.is_empty() {
                "户名未填"
            } else {
                &self.owner_name
            },
            self.sheet_name,
            self.declared_period,
            self.actual_period,
            self.row_count,
            self.quarantined_count,
            self.inflow_count,
            yuan(self.inflow_total),
            self.outflow_count,
            yuan(self.outflow_total),
            self.hash,
            self.source_hash,
        );
        if !self.reconciled_days.is_empty() {
            out.push_str(&format!(
                "同日余额链闭环核验提示（共 {} 日，原序与原表物理行号均已独立保留）：\n",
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

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F'))
}

fn sha256_str(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}

fn derive_parse_batch_id(source_hash: &str, sheet_name: &str, mapping_version: &str) -> String {
    sha256_str(&format!(
        "batch-v2\0{source_hash}\0{sheet_name}\0{mapping_version}"
    ))
}

fn parse_extract_version_tags(extract: &str) -> (String, String, String) {
    // 支持 trace-importer/<rules_version>|map=<fp>|rules_sha=<sha256>
    if let Some(rest) = extract.strip_prefix("trace-importer/") {
        let mut rules_ver = String::new();
        let mut map_fp = String::new();
        let mut rules_sha = String::new();
        for part in rest.split('|') {
            if let Some(v) = part.strip_prefix("map=") {
                map_fp = v.to_owned();
            } else if let Some(v) = part.strip_prefix("rules_sha=") {
                rules_sha = v.to_owned();
            } else if rules_ver.is_empty() {
                rules_ver = part.to_owned();
            } else {
                rules_ver.push('|');
                rules_ver.push_str(part);
            }
        }
        let mapping_version = if map_fp.is_empty() {
            format!("trace-importer/{rules_ver}")
        } else {
            format!("map-v1:{map_fp}")
        };
        return (mapping_version, rules_ver, rules_sha);
    }
    ("standard-v1".into(), extract.to_owned(), String::new())
}

/// 从标准合同导出时拼接在 `摘要` 尾部的 `[扩展线索: k=v | ...]` 中还原结构化摘要与扩展字段。
fn split_exported_extra_clues(summary: &str) -> (String, String, String, BTreeMap<String, String>) {
    let mut self_card = String::new();
    let mut counter_bank = String::new();
    let mut extra_fields = BTreeMap::new();
    let Some(start) = summary.find("[扩展线索:") else {
        return (summary.to_owned(), self_card, counter_bank, extra_fields);
    };
    let Some(rel_end) = summary[start..].rfind(']') else {
        return (summary.to_owned(), self_card, counter_bank, extra_fields);
    };
    let pure_summary = summary[..start].trim().to_owned();
    let body = summary[start + "[扩展线索:".len()..start + rel_end].trim();
    for item in body.split('|') {
        let item = item.trim();
        if let Some((k, v)) = item.split_once('=') {
            let k = k.trim();
            let v = v.trim();
            if !k.is_empty() && !v.is_empty() {
                if k == "卡号" && v != "(无卡/主账户)" {
                    self_card = v.to_owned();
                } else if k == "对方行" {
                    counter_bank = v.to_owned();
                }
                extra_fields.insert(k.to_owned(), v.to_owned());
            }
        }
    }
    (pure_summary, self_card, counter_bank, extra_fields)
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

fn has_sub_cent_precision(s: &str) -> bool {
    let t = s.trim();
    let t = t.strip_prefix(['-', '+']).unwrap_or(t);
    let Some((int_part, frac_part)) = t.split_once('.') else {
        return false;
    };
    if int_part.is_empty()
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    frac_part.len() > 2 && frac_part[2..].bytes().any(|b| b != b'0')
}

fn amount_text(s: &str) -> Result<i64, (&'static str, String)> {
    let trimmed = s.trim();
    if is_scientific_notation(trimmed) {
        return Err((
            "SCIENTIFIC_NOTATION",
            "金额为科学计数法文本，疑似精度丢失".into(),
        ));
    }
    if has_sub_cent_precision(trimmed) {
        return Err((
            "SUB_CENT_PRECISION",
            format!("金额小数精度超过分（禁止四舍五入）：{trimmed}"),
        ));
    }
    // 兼容末尾多余的 0（如 100.500）
    let normalized = if let Some((a, b)) = trimmed.split_once('.') {
        if b.len() > 2 && b[2..].bytes().all(|ch| ch == b'0') {
            format!("{a}.{}", &b[..2])
        } else {
            trimmed.to_owned()
        }
    } else {
        trimmed.to_owned()
    };
    cents(&normalized).ok_or((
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

/// 统一预检引擎的中间行表示（标准 XLSX 与原表内存直检均先转为本结构，再走同一套质检与余额链算法）。
enum PreRowItem {
    AlreadyQuarantined {
        sheet: String,
        line: usize,
        col: String,
        code: String,
        raw_value: String,
        detail: String,
        rough_stamp: String,
        rough_amount: Option<i64>,
        raw_line: String,
    },
    Candidate(Box<PreCandidateRow>),
}

struct PreCandidateRow {
    orig_seq: i64,
    sheet: String,
    line: usize,
    owner: String,
    counter_account: String,
    counter_name: String,
    counter_bank: String,
    self_card: String,
    bank_ref: String,
    summary: String,
    extra_clues_text: String,
    extra_fields: BTreeMap<String, String>,
    orig_sheet: String,
    orig_row: Option<i64>,
    orig_page: String,
    page_seq: String,
    verify_status: String,
    currency: String,
    trade_date: String,
    trade_time: String,
    /// `Some(signed_cents)` 用于旧版 legacy 有符号金额直接传入；标准口径用 `direction` + `amount_str`
    signed_amount_override: Option<i64>,
    direction: String,
    amount_str: String,
    balance_str: String,
    evidence_sheet_label: String,
    source_id: String,
    legacy_source_label: Option<String>,
    raw_line: String,
}

struct PreBatchInput {
    batch_hash: String,
    file_hash: String,
    source_hash: String,
    sheet_name: String,
    source_filename: String,
    mapping_version: String,
    rules_version: String,
    rules_digest: String,
    legacy: bool,
    meta: BTreeMap<String, String>,
    initial_owner: String,
    initial_balance: Option<i64>,
    initial_holds: Vec<RowIssue>,
    items: Vec<PreRowItem>,
}

struct PendingLedgerRow {
    date: NaiveDate,
    time: Option<NaiveTime>,
    sheet: String,
    line: usize,
    delta: i64,
    after: Option<i64>,
    row: Row,
    /// 该行之前是否隔着被隔离待核的行（若隔着则不能与前面的余额连链）
    broken_before: bool,
}

/// 严格检查顺序余额闭环：要求当日每行均具备交易后余额（无余额或缺余额一律返回 false，绝不虚报闭环），
/// 且每一步严格满足 `前值 + Δ = 交易后余额`。
fn sequential_balance_closed(prev_bal: Option<i64>, items: &[PendingLedgerRow]) -> bool {
    if items.is_empty() || items.iter().any(|it| it.after.is_none()) {
        return false;
    }
    let mut cur = prev_bal;
    for item in items {
        let actual = item.after.unwrap();
        if let Some(p) = cur {
            if p.checked_add(item.delta) != Some(actual) {
                return false;
            }
        }
        cur = Some(actual);
    }
    true
}

/// 当日所有记录均具备精确交易时间且严格升序时返回 true（可与余额闭环共同证明同日入账序）。
fn strictly_increasing_times(items: &[PendingLedgerRow]) -> bool {
    let mut prev: Option<NaiveTime> = None;
    for item in items {
        let Some(t) = item.time else {
            return false;
        };
        if let Some(pt) = prev {
            if t <= pt {
                return false;
            }
        }
        prev = Some(t);
    }
    true
}

enum ChainSolveResult {
    Unique(Vec<usize>),
    Ambiguous(Vec<Vec<usize>>),
    Broken,
    BudgetExhausted { visited_steps: usize },
}

/// 在同一天内按「前值 + Δ = 交易后余额」穷举并判定余额链四态：
/// - `Unique(order)`：搜索完备且仅存在唯一闭环排列；
/// - `Ambiguous(samples)`：发现至少 2 条不同物理行排列均满足余额闭环（绝不静默挑其一）；
/// - `Broken`：O(N) 欧拉度/连通性剪枝或完备 DFS 证明不存在任何闭环排列；
/// - `BudgetExhausted`：超过步数预算仍未完备证明唯一性（绝不误报为 `BALANCE_BREAK`）。
fn solve_same_day_balance_chain(
    prev_bal: Option<i64>,
    items: &[PendingLedgerRow],
    max_steps: usize,
) -> ChainSolveResult {
    let n = items.len();
    if n < 2 {
        return ChainSolveResult::Broken;
    }

    let mut by_req_prev: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    let mut adj_balances: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    let mut req_counts: BTreeMap<i64, i64> = BTreeMap::new();
    let mut after_counts: BTreeMap<i64, i64> = BTreeMap::new();
    let mut all_balances: BTreeSet<i64> = BTreeSet::new();

    for (i, item) in items.iter().enumerate() {
        let Some(a) = item.after else {
            return ChainSolveResult::Broken;
        };
        let Some(rp) = a.checked_sub(item.delta) else {
            return ChainSolveResult::Broken;
        };
        by_req_prev.entry(rp).or_default().push(i);
        adj_balances.entry(rp).or_default().push(a);
        *req_counts.entry(rp).or_insert(0) += 1;
        *after_counts.entry(a).or_insert(0) += 1;
        all_balances.insert(rp);
        all_balances.insert(a);
    }

    // 1. O(N) 欧拉通路度数必要条件快速判伪（真断点绝不会浪费预算误报成 BudgetExhausted）
    let mut pos_excess: Vec<(i64, i64)> = Vec::new();
    let mut neg_excess: Vec<(i64, i64)> = Vec::new();
    for &b in &all_balances {
        let out_d = req_counts.get(&b).copied().unwrap_or(0);
        let in_d = after_counts.get(&b).copied().unwrap_or(0);
        let diff = out_d - in_d;
        if diff > 1 || diff < -1 {
            return ChainSolveResult::Broken;
        }
        if diff == 1 {
            pos_excess.push((b, diff));
        } else if diff == -1 {
            neg_excess.push((b, diff));
        }
    }
    if pos_excess.len() > 1 || neg_excess.len() > 1 || pos_excess.len() != neg_excess.len() {
        return ChainSolveResult::Broken;
    }

    let start_balances: Vec<i64> = if let Some(b0) = prev_bal {
        if !req_counts.contains_key(&b0) {
            return ChainSolveResult::Broken;
        }
        if let Some(&(sb, _)) = pos_excess.first() {
            if sb != b0 {
                return ChainSolveResult::Broken;
            }
        }
        vec![b0]
    } else if let Some(&(sb, _)) = pos_excess.first() {
        vec![sb]
    } else {
        // 欧拉回路且无期初余额：任一出现过的 req_prev 余额均可为起点
        req_counts.keys().copied().collect()
    };

    // 2. O(N) 有向可达性必要条件（对单一起点直接判连通性）
    if start_balances.len() == 1 {
        let mut vis = BTreeSet::new();
        let mut q = VecDeque::from([start_balances[0]]);
        vis.insert(start_balances[0]);
        while let Some(u) = q.pop_front() {
            if let Some(nexts) = adj_balances.get(&u) {
                for &v in nexts {
                    if vis.insert(v) {
                        q.push_back(v);
                    }
                }
            }
        }
        if !req_counts.keys().all(|b| vis.contains(b)) {
            return ChainSolveResult::Broken;
        }
    }

    let mut starts = Vec::new();
    for sb in start_balances {
        if let Some(list) = by_req_prev.get(&sb) {
            starts.extend(list.iter().copied());
        }
    }
    if starts.is_empty() {
        return ChainSolveResult::Broken;
    }

    #[allow(clippy::too_many_arguments)]
    fn dfs(
        items: &[PendingLedgerRow],
        by_req_prev: &BTreeMap<i64, Vec<usize>>,
        used: &mut [bool],
        path: &mut Vec<usize>,
        solutions: &mut Vec<Vec<usize>>,
        steps_used: &mut usize,
        max_steps: usize,
        budget_hit: &mut bool,
    ) {
        if solutions.len() >= 2 || *budget_hit {
            return;
        }
        if path.len() == items.len() {
            solutions.push(path.clone());
            return;
        }
        if *steps_used >= max_steps {
            *budget_hit = true;
            return;
        }
        *steps_used += 1;
        let cur_bal = items[*path.last().unwrap()].after.unwrap();
        let Some(cands) = by_req_prev.get(&cur_bal) else {
            return;
        };
        for &idx in cands {
            if used[idx] {
                continue;
            }
            used[idx] = true;
            path.push(idx);
            dfs(
                items,
                by_req_prev,
                used,
                path,
                solutions,
                steps_used,
                max_steps,
                budget_hit,
            );
            path.pop();
            used[idx] = false;
            if solutions.len() >= 2 || *budget_hit {
                return;
            }
        }
    }

    let mut used = vec![false; n];
    let mut path = Vec::with_capacity(n);
    let mut solutions: Vec<Vec<usize>> = Vec::new();
    let mut steps_used = 0usize;
    let mut budget_hit = false;

    for s_idx in starts {
        if solutions.len() >= 2 || budget_hit {
            break;
        }
        if steps_used >= max_steps {
            budget_hit = true;
            break;
        }
        steps_used += 1;
        used[s_idx] = true;
        path.push(s_idx);
        dfs(
            items,
            &by_req_prev,
            &mut used,
            &mut path,
            &mut solutions,
            &mut steps_used,
            max_steps,
            &mut budget_hit,
        );
        path.pop();
        used[s_idx] = false;
    }

    if solutions.len() >= 2 {
        ChainSolveResult::Ambiguous(solutions)
    } else if budget_hit {
        ChainSolveResult::BudgetExhausted {
            visited_steps: steps_used,
        }
    } else if solutions.len() == 1 {
        ChainSolveResult::Unique(solutions.pop().unwrap())
    } else {
        ChainSolveResult::Broken
    }
}

fn verify_and_reconcile_rows(
    initial_balance: Option<i64>,
    pending: Vec<PendingLedgerRow>,
    balance_chain_unverified: &mut bool,
    cfg: BalanceChainConfig,
    holds: &mut Vec<RowIssue>,
) -> (Vec<Row>, Vec<String>, Vec<DayBalanceOutcome>) {
    let mut out_rows = Vec::with_capacity(pending.len());
    let mut reconciled_days = Vec::new();
    let mut outcomes = Vec::new();
    let mut balance = initial_balance;
    let mut next_ledger_seq = 1i64;
    let mut segment_verified = !*balance_chain_unverified;

    let report_sequential_breaks = |start_bal: Option<i64>,
                                    slice: &[PendingLedgerRow],
                                    holds: &mut Vec<RowIssue>|
     -> bool {
        let mut cur = start_bal;
        let mut found_break = false;
        for item in slice {
            if let (Some(prev_bal), Some(actual_bal)) = (cur, item.after) {
                let expected = prev_bal.checked_add(item.delta);
                if expected != Some(actual_bal) {
                    found_break = true;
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
            cur = item.after;
        }
        found_break
    };

    // 按「同日期且中间无隔离断口」分段核验
    let mut idx = 0usize;
    while idx < pending.len() {
        if pending[idx].broken_before {
            balance = None;
            segment_verified = false;
        }
        let day_date = pending[idx].date;
        let mut end = idx + 1;
        while end < pending.len() && pending[end].date == day_date && !pending[end].broken_before {
            end += 1;
        }
        let slice = &pending[idx..end];
        let orig_lines: Vec<usize> = slice.iter().map(|it| it.line).collect();
        let all_have_balance = slice.iter().all(|it| it.after.is_some());

        // 1. 当日无余额或存在缺余额行：先查已给出的相邻余额是否矛盾，绝不对缺余额段落宣称闭环或赋已证 ledger_seq
        if !all_have_balance {
            let had_break = report_sequential_breaks(balance, slice, holds);
            *balance_chain_unverified = true;
            segment_verified = false;
            balance = slice.last().and_then(|it| it.after);
            for item in slice {
                let mut r = item.row.clone();
                r.ledger_seq = None;
                out_rows.push(r);
            }
            outcomes.push(DayBalanceOutcome {
                date: day_date.to_string(),
                state: if had_break {
                    DayChainState::Broken
                } else {
                    DayChainState::Unverified
                },
                row_count: slice.len(),
                orig_lines,
                ledger_lines: Vec::new(),
                detail: if had_break {
                    "存在缺失余额且已给余额段出现断点".into()
                } else {
                    "无交易后余额或存在余额缺失，未证明余额链闭环与账面序".into()
                },
            });
            idx = end;
            continue;
        }

        // 2. 当日仅 1 行且有余额：检查与前日余额衔接；若整批仅此 1 行且无期初余额（零次余额等式核验），标记 Unverified 不虚报闭环
        if slice.len() == 1 {
            let item = &slice[0];
            if report_sequential_breaks(balance, slice, holds) {
                balance = item.after;
                let mut r = item.row.clone();
                r.ledger_seq = None;
                out_rows.push(r);
                outcomes.push(DayBalanceOutcome {
                    date: day_date.to_string(),
                    state: DayChainState::Broken,
                    row_count: 1,
                    orig_lines,
                    ledger_lines: Vec::new(),
                    detail: "余额断点".into(),
                });
            } else {
                let verified_by_prev_or_next = balance.is_some()
                    || pending
                        .get(end)
                        .is_some_and(|next| !next.broken_before && next.after.is_some());
                balance = item.after;
                let mut r = item.row.clone();
                if segment_verified && verified_by_prev_or_next {
                    r.ledger_seq = Some(next_ledger_seq);
                    next_ledger_seq += 1;
                    out_rows.push(r);
                    outcomes.push(DayBalanceOutcome {
                        date: day_date.to_string(),
                        state: DayChainState::Sequential,
                        row_count: 1,
                        orig_lines: orig_lines.clone(),
                        ledger_lines: orig_lines,
                        detail: "单行日余额衔接通过".into(),
                    });
                } else {
                    *balance_chain_unverified = true;
                    r.ledger_seq = None;
                    out_rows.push(r);
                    outcomes.push(DayBalanceOutcome {
                        date: day_date.to_string(),
                        state: DayChainState::Unverified,
                        row_count: 1,
                        orig_lines,
                        ledger_lines: Vec::new(),
                        detail: "缺少期初与后续对照余额，未完成余额链闭环核验".into(),
                    });
                }
            }
            idx = end;
            continue;
        }

        // 3. 当日 >= 2 行且全有余额：
        // 仅当“顺序余额闭环”且“精确时间严格升序”同时成立时，才直接认定原序已证闭环；
        // 若存在缺时、同秒或原序断链，一律进入同日余额链四态求解器（防止原序恰好闭合但存在可交换回路时误宣称已证！）
        let seq_closed = sequential_balance_closed(balance, slice);
        let strict_time = strictly_increasing_times(slice);
        if seq_closed && strict_time {
            let mut ledger_lines = Vec::with_capacity(slice.len());
            for item in slice {
                balance = item.after;
                let mut r = item.row.clone();
                if segment_verified {
                    r.ledger_seq = Some(next_ledger_seq);
                    next_ledger_seq += 1;
                } else {
                    r.ledger_seq = None;
                }
                ledger_lines.push(item.line);
                out_rows.push(r);
            }
            outcomes.push(DayBalanceOutcome {
                date: day_date.to_string(),
                state: DayChainState::Sequential,
                row_count: slice.len(),
                orig_lines,
                ledger_lines,
                detail: "按时间与原序顺序闭环".into(),
            });
        } else {
            match solve_same_day_balance_chain(balance, slice, cfg.max_dfs_steps) {
                ChainSolveResult::Unique(perm) => {
                    let is_identity = perm.iter().enumerate().all(|(i, &p)| i == p);
                    let ledger_lines: Vec<usize> = perm.iter().map(|&i| slice[i].line).collect();
                    if is_identity {
                        outcomes.push(DayBalanceOutcome {
                            date: day_date.to_string(),
                            state: DayChainState::Sequential,
                            row_count: slice.len(),
                            orig_lines,
                            ledger_lines,
                            detail: "同日存在缺时或同秒，已由余额链完备证明原序为唯一闭环".into(),
                        });
                    } else {
                        let line_order: Vec<String> = perm
                            .iter()
                            .map(|&i| format!("第{}行", slice[i].line))
                            .collect();
                        let first_after = slice[perm[0]].after;
                        let last_after = slice[*perm.last().unwrap()].after;
                        let bal_span = match (first_after, last_after) {
                            (Some(a), Some(b)) => {
                                format!("{} → {} 元", yuan(a.into()), yuan(b.into()))
                            }
                            _ => "已闭环".into(),
                        };
                        let detail = format!(
                            "{day_date}：同日 {} 笔导出序与账面入账序不一致，已按余额链唯一闭环核验（入账序：{}，余额 {bal_span}）",
                            slice.len(),
                            line_order.join(" → ")
                        );
                        reconciled_days.push(detail.clone());
                        outcomes.push(DayBalanceOutcome {
                            date: day_date.to_string(),
                            state: DayChainState::UniqueReconciled,
                            row_count: slice.len(),
                            orig_lines,
                            ledger_lines,
                            detail,
                        });
                    }
                    for &i in &perm {
                        balance = slice[i].after;
                        let mut r = slice[i].row.clone();
                        if segment_verified {
                            r.ledger_seq = Some(next_ledger_seq);
                            next_ledger_seq += 1;
                        } else {
                            r.ledger_seq = None;
                        }
                        out_rows.push(r);
                    }
                }
                ChainSolveResult::Ambiguous(samples) => {
                    let fmt_ord = |ord: &[usize]| -> String {
                        ord.iter()
                            .map(|&i| format!("第{}行", slice[i].line))
                            .collect::<Vec<_>>()
                            .join("→")
                    };
                    let sample_desc: Vec<String> = samples.iter().map(|o| fmt_ord(o)).collect();
                    let prefix = if seq_closed {
                        "同日缺时/同秒且原序虽可闭合，但存在可交换余额回路导致多解"
                    } else {
                        "同日余额链存在多解"
                    };
                    let detail = format!(
                        "{prefix}（至少 {} 种不同入账序均满足余额勾稽，如 {}），账面顺序未证，禁止宣称唯一闭环或赋已证账面序",
                        samples.len(),
                        sample_desc.join(" ； ")
                    );
                    *balance_chain_unverified = true;
                    holds.push(RowIssue {
                        sheet: slice[0].sheet.clone(),
                        row: slice[0].line,
                        col: "交易后余额".into(),
                        code: "BALANCE_CHAIN_AMBIGUOUS".into(),
                        raw_value: day_date.to_string(),
                        detail: detail.clone(),
                        severity: IssueSeverity::BatchHold,
                    });
                    outcomes.push(DayBalanceOutcome {
                        date: day_date.to_string(),
                        state: DayChainState::Ambiguous,
                        row_count: slice.len(),
                        orig_lines,
                        ledger_lines: Vec::new(),
                        detail,
                    });
                    for item in slice {
                        let mut r = item.row.clone();
                        r.ledger_seq = None;
                        out_rows.push(r);
                    }
                    // 当日账面序未唯一确定，不可把原序末行余额当作次日期初余额，防止次日误报 BALANCE_BREAK
                    balance = None;
                }
                ChainSolveResult::BudgetExhausted { visited_steps } => {
                    let detail = format!(
                        "同日余额链搜索超过步数预算（已探索 {visited_steps} 步 / 预算 {} 步），无法完备证明是否唯一闭环，请核对原表时间或拆分核验",
                        cfg.max_dfs_steps
                    );
                    *balance_chain_unverified = true;
                    holds.push(RowIssue {
                        sheet: slice[0].sheet.clone(),
                        row: slice[0].line,
                        col: "交易后余额".into(),
                        code: "BALANCE_CHAIN_BUDGET_EXHAUSTED".into(),
                        raw_value: day_date.to_string(),
                        detail: detail.clone(),
                        severity: IssueSeverity::BatchHold,
                    });
                    outcomes.push(DayBalanceOutcome {
                        date: day_date.to_string(),
                        state: DayChainState::BudgetExhausted,
                        row_count: slice.len(),
                        orig_lines,
                        ledger_lines: Vec::new(),
                        detail,
                    });
                    for item in slice {
                        let mut r = item.row.clone();
                        r.ledger_seq = None;
                        out_rows.push(r);
                    }
                    // 当日搜索预算耗尽，末行余额未证明，次日不继承未证实余额
                    balance = None;
                }
                ChainSolveResult::Broken => {
                    let break_reported = report_sequential_breaks(balance, slice, holds);
                    for item in slice {
                        balance = item.after;
                        let mut r = item.row.clone();
                        r.ledger_seq = None;
                        out_rows.push(r);
                    }
                    if !break_reported {
                        holds.push(RowIssue {
                            sheet: slice[0].sheet.clone(),
                            row: slice[0].line,
                            col: "交易后余额".into(),
                            code: "BALANCE_BREAK".into(),
                            raw_value: day_date.to_string(),
                            detail: "同日余额链无法闭合，存在余额断点".into(),
                            severity: IssueSeverity::BatchHold,
                        });
                    }
                    outcomes.push(DayBalanceOutcome {
                        date: day_date.to_string(),
                        state: DayChainState::Broken,
                        row_count: slice.len(),
                        orig_lines,
                        ledger_lines: Vec::new(),
                        detail: "同日存在真实余额断点".into(),
                    });
                }
            }
        }
        idx = end;
    }

    (out_rows, reconciled_days, outcomes)
}

/// 统一质检核心：标准 XLSX (`inspect`) 与原表内存 (`inspect_standard_workbook`) 均调用本函数。
fn validate_pre_batch(pre: PreBatchInput, cfg: BalanceChainConfig) -> ImportOutcome {
    let hash = pre.batch_hash;
    let mut holds = pre.initial_holds;
    let mut own = pre.initial_owner;

    if !pre.legacy {
        for k in META {
            if !pre.meta.contains_key(k) {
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
        if pre.meta["格式版本"] != "1" || pre.meta["币种"] != "CNY" || pre.meta["金额单位"] != "元"
        {
            holds.push(RowIssue {
                sheet: "来源".into(),
                row: 0,
                col: "格式版本/币种/金额单位".into(),
                code: "UNSUPPORTED_CONTRACT".into(),
                raw_value: format!(
                    "{}/{}/{}",
                    pre.meta["格式版本"], pre.meta["币种"], pre.meta["金额单位"]
                ),
                detail: "首版仅支持 格式版本=1、币种=CNY、金额单位=元".into(),
                severity: IssueSeverity::BatchHold,
            });
        }
        own = pre.meta["本方账号"].clone();
        if !named(&own) || pre.meta["原件编号"].is_empty() {
            holds.push(RowIssue {
                sheet: "来源".into(),
                row: 0,
                col: "本方账号/原件编号".into(),
                code: "INVALID_OWNER_OR_SOURCE".into(),
                raw_value: format!("{own} / {}", pre.meta["原件编号"]),
                detail: "本方账号或原件编号不明".into(),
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

    let mut pending_rows: Vec<PendingLedgerRow> = Vec::new();
    let mut quarantined: Vec<QuarantinedRow> = Vec::new();
    let mut row_issues: Vec<RowIssue> = Vec::new();
    let mut balance_chain_unverified = false;
    let mut broken_before_next = false;
    let mut prev_date: Option<NaiveDate> = None;
    let mut prev_time_no_bal: Option<NaiveTime> = None;

    for item in pre.items {
        match item {
            PreRowItem::AlreadyQuarantined {
                sheet,
                line,
                col,
                code,
                raw_value,
                detail,
                rough_stamp,
                rough_amount,
                raw_line,
            } => {
                broken_before_next = true;
                balance_chain_unverified = true;
                row_issues.push(RowIssue {
                    sheet: sheet.clone(),
                    row: line,
                    col: col.clone(),
                    code: code.clone(),
                    raw_value: raw_value.clone(),
                    detail: detail.clone(),
                    severity: IssueSeverity::RowQuarantine,
                });
                quarantined.push(QuarantinedRow {
                    id: format!("{hash}:{line}"),
                    sheet,
                    line,
                    col,
                    code,
                    raw_value,
                    detail,
                    owner: own.clone(),
                    stamp: rough_stamp,
                    amount: rough_amount,
                    raw_line,
                });
            }
            PreRowItem::Candidate(cand) => {
                let line = cand.line;
                let rough_stamp = if cand.trade_time.is_empty() {
                    cand.trade_date.clone()
                } else {
                    format!("{} {}", cand.trade_date, cand.trade_time)
                };
                let rough_amount = cand
                    .signed_amount_override
                    .map(i64::abs)
                    .or_else(|| cents(&cand.amount_str));

                let mut push_q =
                    |owner_s: &str, col_name: &str, code: &str, raw_val: String, detail: String| {
                        broken_before_next = true;
                        balance_chain_unverified = true;
                        row_issues.push(RowIssue {
                            sheet: cand.sheet.clone(),
                            row: line,
                            col: col_name.into(),
                            code: code.into(),
                            raw_value: raw_val.clone(),
                            detail: detail.clone(),
                            severity: IssueSeverity::RowQuarantine,
                        });
                        quarantined.push(QuarantinedRow {
                            id: format!("{hash}:{line}"),
                            sheet: cand.sheet.clone(),
                            line,
                            col: col_name.into(),
                            code: code.into(),
                            raw_value: raw_val,
                            detail,
                            owner: owner_s.into(),
                            stamp: rough_stamp.clone(),
                            amount: rough_amount,
                            raw_line: cand.raw_line.clone(),
                        });
                    };

                // 逐行强制 CNY
                if !cand.currency.is_empty() && cand.currency != "CNY" {
                    holds.push(RowIssue {
                        sheet: cand.sheet.clone(),
                        row: line,
                        col: "币种".into(),
                        code: "UNSUPPORTED_CURRENCY".into(),
                        raw_value: cand.currency.clone(),
                        detail: format!(
                            "第 {line} 行币种为「{}」，首版仅支持单币种 CNY",
                            cand.currency
                        ),
                        severity: IssueSeverity::BatchHold,
                    });
                    continue;
                }

                if !pre.legacy && cand.verify_status != "已核" {
                    let code = if cand.verify_status == "未核" {
                        "UNVERIFIED_OCR"
                    } else {
                        "ABNORMAL_VERIFY_STATUS"
                    };
                    push_q(
                        &own,
                        "核验状态",
                        code,
                        cand.verify_status.clone(),
                        format!(
                            "核验状态为「{}」，行已隔离至待核区，未计入确定统计",
                            cand.verify_status
                        ),
                    );
                    continue;
                }

                let parsed = (|| -> Result<
                    (NaiveDate, Option<NaiveTime>, String, i64, Option<i64>),
                    (&str, &'static str, String, String),
                > {
                    let x = if let Some(signed) = cand.signed_amount_override {
                        if signed == 0 || signed == i64::MIN {
                            return Err(("金额", "INVALID_ROW", signed.to_string(), "金额无效".into()));
                        }
                        signed
                    } else {
                        let m = amount_text(&cand.amount_str)
                            .map_err(|(c, d)| ("金额", c, cand.amount_str.clone(), d))?;
                        if m <= 0 {
                            return Err((
                                "金额",
                                "NON_POSITIVE_AMOUNT",
                                cand.amount_str.clone(),
                                "金额须为正数".into(),
                            ));
                        }
                        match cand.direction.as_str() {
                            "收" => m,
                            "付" => -m,
                            _ => {
                                return Err((
                                    "方向",
                                    "INVALID_DIRECTION",
                                    cand.direction.clone(),
                                    "方向须为「收」或「付」".into(),
                                ))
                            }
                        }
                    };

                    if !named(&cand.owner) || x == 0 || x == i64::MIN {
                        return Err((
                            "本方/金额",
                            "INVALID_ROW",
                            cand.owner.clone(),
                            "本方账号或金额无效".into(),
                        ));
                    }

                    let date = day(&cand.trade_date)
                        .map_err(|(c, d)| ("交易日期", c, cand.trade_date.clone(), d))?;
                    if !pre.legacy {
                        for k in ["查询起日", "查询止日"] {
                            if !pre.meta[k].is_empty() {
                                let bound = day(&pre.meta[k])
                                    .map_err(|(c, d)| (k, c, pre.meta[k].clone(), d))?;
                                if (k == "查询起日" && date < bound)
                                    || (k == "查询止日" && date > bound)
                                {
                                    return Err((
                                        "交易日期",
                                        "OUT_OF_PERIOD",
                                        cand.trade_date.clone(),
                                        format!("交易日期超出声明{k}（{}）", pre.meta[k]),
                                    ));
                                }
                            }
                        }
                    }

                    let (parsed_time, stamp) = if cand.trade_time.is_empty() {
                        // 保留日精度，严禁为缺时行补 00:00:00
                        (None, cand.trade_date.clone())
                    } else {
                        if cand.trade_time.len() != 8 {
                            return Err((
                                "交易时间",
                                "INVALID_TIME",
                                cand.trade_time.clone(),
                                "时间格式须为 HH:MM:SS（缺时请留空）".into(),
                            ));
                        }
                        let nt = NaiveTime::parse_from_str(&cand.trade_time, "%H:%M:%S").map_err(
                            |_| {
                                (
                                    "交易时间",
                                    "INVALID_TIME",
                                    cand.trade_time.clone(),
                                    "时间值无效（须为 HH:MM:SS）".into(),
                                )
                            },
                        )?;
                        (Some(nt), format!("{} {}", cand.trade_date, cand.trade_time))
                    };

                    let after = if cand.balance_str.is_empty() {
                        None
                    } else {
                        Some(
                            amount_text(&cand.balance_str)
                                .map_err(|(c, d)| ("交易后余额", c, cand.balance_str.clone(), d))?,
                        )
                    };
                    Ok((date, parsed_time, stamp, x, after))
                })();

                let (date, parsed_time, stamp, x, after) = match parsed {
                    Ok(v) => v,
                    Err((c, code, rv, det)) => {
                        push_q(&own, c, code, rv, det);
                        continue;
                    }
                };

                if !own.is_empty() && cand.owner != own {
                    holds.push(RowIssue {
                        sheet: cand.sheet.clone(),
                        row: line,
                        col: "本方账号".into(),
                        code: "OWNER_CHANGED".into(),
                        raw_value: cand.owner.clone(),
                        detail: format!("同一工作簿内本方账号发生变化（原 {own}）"),
                        severity: IssueSeverity::BatchHold,
                    });
                    continue;
                }
                own = cand.owner.clone();

                // 跨日倒序严格隔离；同日有余额列时统一交由同日余额链四态引擎判定（允许日终 00:00:00 结息由余额链唯一还原），
                // 仅当同日无余额列且相邻两行均具备精确时间且倒序时隔离 ORDER_ANOMALY。
                if let Some(pd) = prev_date {
                    if date < pd {
                        push_q(
                            &own,
                            "交易日期",
                            "ORDER_ANOMALY",
                            stamp.clone(),
                            format!("交易日期早于上一有效行（{pd}）"),
                        );
                        continue;
                    }
                    if date == pd && after.is_none() {
                        if let (Some(pt), Some(ct)) = (prev_time_no_bal, parsed_time) {
                            if ct < pt {
                                push_q(
                                    &own,
                                    "交易时间",
                                    "ORDER_ANOMALY",
                                    stamp.clone(),
                                    format!("无余额列时同日精确时间早于上一有效行（{pt}）"),
                                );
                                continue;
                            }
                        }
                    }
                }
                prev_date = Some(date);
                prev_time_no_bal = if after.is_none() { parsed_time } else { None };

                let (src, dst) = if x > 0 {
                    (cand.counter_account.clone(), own.clone())
                } else {
                    (own.clone(), cand.counter_account.clone())
                };

                let source_desc = if let Some(lbl) = cand.legacy_source_label {
                    lbl
                } else if cand.orig_page.is_empty() {
                    let row_lbl = cand
                        .orig_row
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| line.to_string());
                    format!("{} {} 第{}行", cand.source_id, cand.orig_sheet, row_lbl)
                } else {
                    let row_lbl = cand
                        .orig_row
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| line.to_string());
                    format!(
                        "{} {} {}行 PDF{}页{}笔",
                        cand.source_id, cand.orig_sheet, row_lbl, cand.orig_page, cand.page_seq
                    )
                };

                let owner_name = pre.meta.get("本方户名").map(String::as_str).unwrap_or("");
                let mut note = if pre.legacy {
                    String::new()
                } else {
                    format!(
                        "{owner_name} {} {} {}",
                        cand.counter_name, cand.summary, cand.bank_ref
                    )
                };
                if !cand.extra_clues_text.is_empty() {
                    note.push_str(" | 扩展线索: ");
                    note.push_str(&cand.extra_clues_text);
                }

                let row_meta = RowMeta {
                    source_id: cand.source_id,
                    orig_sheet: cand.orig_sheet,
                    orig_row: cand.orig_row,
                    orig_page: cand.orig_page,
                    page_seq: cand.page_seq,
                    verify_status: cand.verify_status,
                    self_card: cand.self_card,
                    counter_name: cand.counter_name,
                    counter_bank: cand.counter_bank,
                    bank_ref: cand.bank_ref,
                    summary: cand.summary,
                    extra_fields: cand.extra_fields,
                };

                pending_rows.push(PendingLedgerRow {
                    date,
                    time: parsed_time,
                    sheet: cand.sheet.clone(),
                    line,
                    delta: x,
                    after,
                    broken_before: broken_before_next,
                    row: Row {
                        id: format!("{hash}:{line}"),
                        owner: own.clone(),
                        src,
                        dst,
                        currency: "CNY".into(),
                        stamp,
                        amount: x.abs(),
                        after,
                        orig_seq: cand.orig_seq,
                        ledger_seq: None,
                        meta: row_meta,
                        evidence: format!(
                            "{own} {}!{line} · {source_desc}",
                            cand.evidence_sheet_label
                        ),
                        note,
                    },
                });
                broken_before_next = false;
            }
        }
    }

    // 保留对 time 字段读取（供调试/未来扩展）
    let _ = pending_rows.iter().filter(|r| r.time.is_some()).count();

    let (rows, reconciled_days, balance_outcomes) = verify_and_reconcile_rows(
        pre.initial_balance,
        pending_rows,
        &mut balance_chain_unverified,
        cfg,
        &mut holds,
    );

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
        let start = pre.meta.get("查询起日").map(String::as_str).unwrap_or("");
        let end = pre.meta.get("查询止日").map(String::as_str).unwrap_or("");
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
        file_hash: pre.file_hash.clone(),
        source_hash: pre.source_hash.clone(),
        sheet_name: pre.sheet_name.clone(),
        mapping_version: pre.mapping_version.clone(),
        rules_version: pre.rules_version.clone(),
        rules_digest: pre.rules_digest.clone(),
        owner: own,
        owner_name: pre.meta.get("本方户名").cloned().unwrap_or_default(),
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
        file_hash: pre.file_hash,
        source_hash: pre.source_hash,
        sheet_name: pre.sheet_name,
        source_filename: pre.source_filename,
        mapping_version: pre.mapping_version,
        rules_version: pre.rules_version,
        rules_digest: pre.rules_digest,
        meta: format!("{:?}", pre.meta),
        rows,
        quarantined,
        issues: row_issues,
        balance_outcomes,
        summary,
    })
}

/// 完整预检（默认预算）：与原表内存直检共用同一套 `validate_pre_batch` 质检与余额链引擎。
pub fn inspect(path: &Path, legacy: bool) -> ImportOutcome {
    inspect_with_config(path, legacy, BalanceChainConfig::default())
}

/// 支持自定义余额链搜索预算的标准 XLSX 预检入口。
pub fn inspect_with_config(path: &Path, legacy: bool, cfg: BalanceChainConfig) -> ImportOutcome {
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
    let file_hash = format!("{:x}", Sha256::digest(&bytes));
    if bytes.len() > 16 * 1024 * 1024 {
        return ImportOutcome::Held {
            hash: file_hash,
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
                hash: file_hash,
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
    let mut initial_balance = Some(0i64);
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
                    hash: file_hash,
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
                hash: file_hash,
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
                hash: file_hash,
                issues: holds,
            };
        }
        own = meta["本方账号"].clone();
        initial_balance = if meta["期初余额"].is_empty() {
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
                hash: file_hash,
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
                hash: file_hash,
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
            hash: file_hash,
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
            hash: file_hash,
            issues: holds,
        };
    };

    let mut items: Vec<PreRowItem> = Vec::new();
    let mut distinct_orig_sheets: BTreeSet<String> = BTreeSet::new();
    let mut orig_seq = 0i64;

    for (j, row) in ledger_range.rows().enumerate().skip(hdr_idx + 1) {
        let line = offset + j + 1;
        if row.iter().all(|d| d == &Data::Empty) {
            continue;
        }
        orig_seq += 1;
        let raw_line = make_raw_line(row, &col_names);
        let col = |k: &str| headers.get(k).and_then(|i| row.get(*i));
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

        let f = |k: &'static str| -> Result<String, (&'static str, &'static str, String)> {
            cell(col(k)).map_err(|(code, detail)| (k, code, detail))
        };

        if legacy {
            let parsed_legacy =
                (|| -> Result<PreCandidateRow, (&str, &'static str, String, String)> {
                    let x = if headers.contains_key("有符号金额") {
                        let s = f("有符号金额")
                            .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                        amount_text(&s)
                            .map_err(|(code, det)| ("有符号金额", code, s.clone(), det))?
                    } else {
                        let credit = f("贷方")
                            .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                        let debit = f("借方")
                            .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                        match (credit.is_empty(), debit.is_empty()) {
                            (true, false) => {
                                let v = amount_text(&debit)
                                    .map_err(|(code, det)| ("借方", code, debit.clone(), det))?;
                                if v <= 0 {
                                    return Err((
                                        "借方",
                                        "INVALID_AMOUNT",
                                        debit,
                                        "借方金额应为正".into(),
                                    ));
                                }
                                -v
                            }
                            (false, true) => {
                                let v = amount_text(&credit)
                                    .map_err(|(code, det)| ("贷方", code, credit.clone(), det))?;
                                if v <= 0 {
                                    return Err((
                                        "贷方",
                                        "INVALID_AMOUNT",
                                        credit,
                                        "贷方金额应为正".into(),
                                    ));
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
                    let d =
                        f("日期").map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let ab =
                        f("余额").map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    Ok(PreCandidateRow {
                        orig_seq,
                        sheet: "流水".into(),
                        line,
                        owner: a,
                        counter_account: b,
                        counter_name: String::new(),
                        counter_bank: String::new(),
                        self_card: String::new(),
                        bank_ref: String::new(),
                        summary: String::new(),
                        extra_clues_text: String::new(),
                        extra_fields: BTreeMap::new(),
                        orig_sheet: "流水".into(),
                        orig_row: Some(line as i64),
                        orig_page: String::new(),
                        page_seq: String::new(),
                        verify_status: "已核".into(),
                        currency: "CNY".into(),
                        trade_date: d,
                        trade_time: String::new(),
                        signed_amount_override: Some(x),
                        direction: String::new(),
                        amount_str: String::new(),
                        balance_str: ab,
                        evidence_sheet_label: "流水".into(),
                        source_id: "legacy".into(),
                        legacy_source_label: Some("旧样例".into()),
                        raw_line: raw_line.clone(),
                    })
                })();
            match parsed_legacy {
                Ok(cand) => items.push(PreRowItem::Candidate(Box::new(cand))),
                Err((col_name, code, rv, detail)) => {
                    items.push(PreRowItem::AlreadyQuarantined {
                        sheet: "流水".into(),
                        line,
                        col: col_name.into(),
                        code: code.into(),
                        raw_value: rv,
                        detail,
                        rough_stamp,
                        rough_amount,
                        raw_line,
                    });
                }
            }
        } else {
            let parsed_std =
                (|| -> Result<PreCandidateRow, (&str, &'static str, String, String)> {
                    let verify_status = f("核验状态")
                        .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    // 先放行未核/异常状态给统一核心转为隔离待核（避免先被其他字段掩盖核验状态）
                    if verify_status != "已核" {
                        return Ok(PreCandidateRow {
                            orig_seq,
                            sheet: "流水".into(),
                            line,
                            owner: own.clone(),
                            counter_account: String::new(),
                            counter_name: String::new(),
                            counter_bank: String::new(),
                            self_card: String::new(),
                            bank_ref: String::new(),
                            summary: String::new(),
                            extra_clues_text: String::new(),
                            extra_fields: BTreeMap::new(),
                            orig_sheet: raw_display(col("原表名")),
                            orig_row: raw_display(col("原行号")).parse::<i64>().ok(),
                            orig_page: raw_display(col("原页码")),
                            page_seq: raw_display(col("页内序号")),
                            verify_status,
                            currency: meta["币种"].clone(),
                            trade_date: raw_date.clone(),
                            trade_time: raw_time.clone(),
                            signed_amount_override: None,
                            direction: String::new(),
                            amount_str: String::new(),
                            balance_str: String::new(),
                            evidence_sheet_label: "流水".into(),
                            source_id: meta["原件编号"].clone(),
                            legacy_source_label: None,
                            raw_line: raw_line.clone(),
                        });
                    }
                    let amount_str =
                        f("金额").map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let direction =
                        f("方向").map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let counter_account =
                        account_cell(col("对方账号")).map_err(|(code, det)| {
                            ("对方账号", code, raw_display(col("对方账号")), det)
                        })?;
                    let trade_date = f("交易日期")
                        .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let trade_time = f("交易时间")
                        .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let balance_str = f("交易后余额")
                        .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let orig_sheet = f("原表名")
                        .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let orig_row_str = f("原行号")
                        .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let orig_page = f("原页码")
                        .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let page_seq = f("页内序号")
                        .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let counter_name = f("对方户名")
                        .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let raw_summary =
                        f("摘要").map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;
                    let bank_ref = f("银行参考号")
                        .map_err(|(c, code, det)| (c, code, raw_display(col(c)), det))?;

                    if !orig_sheet.is_empty() {
                        distinct_orig_sheets.insert(orig_sheet.clone());
                    }
                    let (pure_summary, self_card, counter_bank, extra_fields) =
                        split_exported_extra_clues(&raw_summary);
                    let orig_row = orig_row_str.trim().parse::<i64>().ok();
                    Ok(PreCandidateRow {
                        orig_seq,
                        sheet: "流水".into(),
                        line,
                        owner: own.clone(),
                        counter_account,
                        counter_name,
                        counter_bank,
                        self_card,
                        bank_ref,
                        summary: if extra_fields.is_empty() {
                            raw_summary
                        } else {
                            // 保留原始完整摘要文本在 note 里以兼容既有断言，同时将纯摘要/结构化字段拆存
                            pure_summary
                        },
                        extra_clues_text: if extra_fields.is_empty() {
                            String::new()
                        } else {
                            extra_fields
                                .iter()
                                .map(|(k, v)| format!("{k}={v}"))
                                .collect::<Vec<_>>()
                                .join(" | ")
                        },
                        extra_fields,
                        orig_sheet,
                        orig_row,
                        orig_page,
                        page_seq,
                        verify_status,
                        currency: meta["币种"].clone(),
                        trade_date,
                        trade_time,
                        signed_amount_override: None,
                        direction,
                        amount_str,
                        balance_str,
                        evidence_sheet_label: "流水".into(),
                        source_id: meta["原件编号"].clone(),
                        legacy_source_label: None,
                        raw_line: raw_line.clone(),
                    })
                })();
            match parsed_std {
                Ok(cand) => items.push(PreRowItem::Candidate(Box::new(cand))),
                Err((col_name, code, rv, detail)) => {
                    items.push(PreRowItem::AlreadyQuarantined {
                        sheet: "流水".into(),
                        line,
                        col: col_name.into(),
                        code: code.into(),
                        raw_value: rv,
                        detail,
                        rough_stamp,
                        rough_amount,
                        raw_line,
                    });
                }
            }
        }
    }

    // 分离原件摘要 / 工作表 / 映射版本 / 解析批次 ID：
    // - 若标准 XLSX 的「原件摘要」为合法 64 位 SHA-256（例如由 trace-importer 导出留底），
    //   则 source_hash 沿用原件摘要，sheet_name 沿用原表名，batch_hash 按 (source_hash, sheet_name, mapping_version) 派生，
    //   彻底防止“原表直导 + 转标准 XLSX 重导”造成重复入库；
    // - 其余直接手写/上游标准表（或 legacy 样例）沿用 file_hash 作为 batch_hash 与 source_hash，100% 向下兼容。
    let (source_hash, sheet_name, mapping_version, rules_version, rules_digest, batch_hash) =
        if legacy {
            (
                file_hash.clone(),
                "流水".to_owned(),
                "legacy".to_owned(),
                String::new(),
                String::new(),
                file_hash.clone(),
            )
        } else {
            let meta_src_hash = meta.get("原件摘要").map(String::as_str).unwrap_or("");
            let extract_ver = meta.get("提取版本").map(String::as_str).unwrap_or("");
            let (map_ver, r_ver, r_sha) = parse_extract_version_tags(extract_ver);
            if is_sha256_hex(meta_src_hash) {
                let s_name = if distinct_orig_sheets.len() == 1 {
                    distinct_orig_sheets.into_iter().next().unwrap()
                } else {
                    "流水".to_owned()
                };
                let b_hash = derive_parse_batch_id(meta_src_hash, &s_name, &map_ver);
                (
                    meta_src_hash.to_ascii_lowercase(),
                    s_name,
                    map_ver,
                    r_ver,
                    r_sha,
                    b_hash,
                )
            } else {
                let s_name = if distinct_orig_sheets.len() == 1 {
                    distinct_orig_sheets.into_iter().next().unwrap()
                } else {
                    "流水".to_owned()
                };
                (
                    file_hash.clone(),
                    s_name,
                    map_ver,
                    r_ver,
                    r_sha,
                    file_hash.clone(),
                )
            }
        };

    let source_filename = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    validate_pre_batch(
        PreBatchInput {
            batch_hash,
            file_hash,
            source_hash,
            sheet_name,
            source_filename,
            mapping_version,
            rules_version,
            rules_digest,
            legacy,
            meta,
            initial_owner: own,
            initial_balance,
            initial_holds: holds,
            items,
        },
        cfg,
    )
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

/// 将 `trace-importer` 经人工确认后物化的标准合同工作簿（StandardWorkbook）送入与标准 XLSX 完全一致的统一质检引擎。
pub fn inspect_standard_workbook(sw: &trace_importer::StandardWorkbook) -> ImportOutcome {
    inspect_standard_workbook_with_config(sw, BalanceChainConfig::default())
}

/// 支持自定义余额链搜索预算的原表内存直检入口。
pub fn inspect_standard_workbook_with_config(
    sw: &trace_importer::StandardWorkbook,
    cfg: BalanceChainConfig,
) -> ImportOutcome {
    let source_hash = sw.original_hash.to_ascii_lowercase();
    let sheet_name = sw.source_sheet.clone();
    let mapping_version = sw.mapping_version.clone();
    let batch_hash = derive_parse_batch_id(&source_hash, &sheet_name, &mapping_version);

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
    for h in &sw.blocking_holds {
        holds.push(RowIssue {
            sheet: h.sheet.clone(),
            row: h.row,
            col: h.col.clone(),
            code: h.code.clone(),
            raw_value: h.raw_value.clone(),
            detail: h.detail.clone(),
            severity: IssueSeverity::BatchHold,
        });
    }

    let initial_balance = match sw.meta.get("期初余额").map(String::as_str).unwrap_or("") {
        "" => None,
        s => match amount_text(s) {
            Ok(v) => Some(v),
            Err((code, detail)) => {
                holds.push(RowIssue {
                    sheet: "来源".into(),
                    row: 0,
                    col: "期初余额".into(),
                    code: code.into(),
                    raw_value: s.into(),
                    detail,
                    severity: IssueSeverity::BatchHold,
                });
                None
            }
        },
    };

    let own = sw.meta.get("本方账号").cloned().unwrap_or_default();
    let source_id = sw.meta.get("原件编号").cloned().unwrap_or_default();

    let mut items = Vec::with_capacity(sw.rows.len());
    for (idx, item) in sw.rows.iter().enumerate() {
        let orig_seq = (idx + 1) as i64;
        match item {
            trace_importer::MaterializedRow::Quarantine { issue, .. } => {
                items.push(PreRowItem::AlreadyQuarantined {
                    sheet: issue.sheet.clone(),
                    line: issue.row,
                    col: issue.col.clone(),
                    code: issue.code.clone(),
                    raw_value: issue.raw_value.clone(),
                    detail: issue.detail.clone(),
                    rough_stamp: issue.rough_stamp.clone(),
                    rough_amount: issue.rough_amount,
                    raw_line: issue.raw_line.clone(),
                });
            }
            trace_importer::MaterializedRow::Valid(sr) => {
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
                items.push(PreRowItem::Candidate(Box::new(PreCandidateRow {
                    orig_seq,
                    sheet: sr.orig_sheet.clone(),
                    line: sr.orig_row,
                    owner: own.clone(),
                    counter_account: sr.counter_account.clone(),
                    counter_name: sr.counter_name.clone(),
                    counter_bank: sr.counter_bank.clone(),
                    self_card: sr.self_card.clone(),
                    bank_ref: sr.bank_ref.clone(),
                    summary: sr.summary.clone(),
                    extra_clues_text: sr.extra_clues.clone(),
                    extra_fields: sr.extra_fields.clone(),
                    orig_sheet: sr.orig_sheet.clone(),
                    orig_row: Some(sr.orig_row as i64),
                    orig_page: sr.orig_page.clone(),
                    page_seq: sr.page_seq.clone(),
                    verify_status: sr.verify_status.clone(),
                    currency: sr.currency.clone(),
                    trade_date: sr.trade_date.clone(),
                    trade_time: sr.trade_time.clone(),
                    signed_amount_override: None,
                    direction: sr.direction.clone(),
                    amount_str: sr.amount.clone(),
                    balance_str: sr.balance.clone(),
                    evidence_sheet_label: sr.orig_sheet.clone(),
                    source_id: source_id.clone(),
                    legacy_source_label: None,
                    raw_line,
                })));
            }
        }
    }

    validate_pre_batch(
        PreBatchInput {
            batch_hash,
            file_hash: sw.original_hash.clone(),
            source_hash,
            sheet_name,
            source_filename: if !sw.original_name.trim().is_empty() {
                sw.original_name.trim().to_owned()
            } else {
                sw.source_sheet.clone()
            },
            mapping_version,
            rules_version: sw.rules_version.clone(),
            rules_digest: sw.rules_digest.clone(),
            legacy: false,
            meta: sw.meta.clone(),
            initial_owner: own,
            initial_balance,
            initial_holds: holds,
            items,
        },
        cfg,
    )
}
