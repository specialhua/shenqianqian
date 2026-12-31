//! 工作簿结构识别（由 `rules/account-rules.toml` 与 `rules/ledger-rules.toml` 共同驱动）：
//! 1. 多 Sheet 角色分类：AccountInfo（个人/对公户开户信息页） vs TransactionLedger（流水明细页） vs Other；
//! 2. 跳过流水页前置抬头区定位真正表头行（支持双层分组表头）；
//! 3. 按 `account-rules.toml` 从开户信息页和前置抬头区提取主体与账簿档案（主账号、卡号、户名、证件类型/号、
//!    手机号、地址、客户编号、开户机构、账户类型/状态、开户日期、查询期间、币种、期初余额），并保留来源定位；
//! 4. 按 `ledger-rules.toml` 显式识别并记录末尾合计/小计/打印信息等非交易尾行。

use crate::normalize::{looks_like_amount_value, looks_like_date_value, parse_date_only};
use crate::reader::{CellVal, RawSheet, RawWorkbook};
use crate::rules::{AccountKeyKind, RuleBundle};
use crate::schema::{match_header_roles, normalize_currency, normalize_header, FieldRole};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetRole {
    TransactionLedger,
    AccountInfo,
    Other,
}

impl SheetRole {
    pub fn label(self) -> &'static str {
        match self {
            Self::TransactionLedger => "流水明细表",
            Self::AccountInfo => "开户/账户信息表",
            Self::Other => "其他/辅助表",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetSummary {
    pub index: usize,
    pub name: String,
    pub role: SheetRole,
    pub total_rows: usize,
    pub header_physical_row: Option<usize>,
    pub group_header_physical_row: Option<usize>,
    pub estimated_data_rows: usize,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetaItem {
    pub value: String,
    pub source: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SensitiveValue(String);

impl SensitiveValue {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn expose_for_encrypted_store(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SensitiveValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("\"<REDACTED>\"")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtractedMeta {
    pub owner_account: Option<MetaItem>,
    pub owner_account_is_master: bool,
    pub owner_card: Option<MetaItem>,
    pub owner_cards: Vec<MetaItem>,
    pub owner_name: Option<MetaItem>,
    pub customer_id: Option<MetaItem>,
    pub bank_name: Option<MetaItem>,
    pub id_type: Option<MetaItem>,
    /// 原始完整证件号：仅用于写入 SQLCipher 加密库及精确比对，Debug/日志/报告均脱敏不输出。
    pub id_number_raw: Option<SensitiveValue>,
    pub id_number_masked: Option<MetaItem>,
    pub phone_masked: Option<MetaItem>,
    pub address: Option<MetaItem>,
    pub account_type: Option<MetaItem>,
    pub account_status: Option<MetaItem>,
    pub open_date: Option<MetaItem>,
    pub currency: Option<MetaItem>,
    pub period_start: Option<MetaItem>,
    pub period_end: Option<MetaItem>,
    pub opening_balance: Option<MetaItem>,
    pub notes: Vec<String>,
}

impl ExtractedMeta {
    pub fn preferred_owner(&self) -> Option<&MetaItem> {
        self.owner_account
            .as_ref()
            .or(self.owner_card.as_ref())
            .or_else(|| self.owner_cards.first())
    }

    pub fn push_card(&mut self, value: String, source: String) {
        let v = value.trim();
        if v.is_empty() {
            return;
        }
        if self.owner_card.is_none() {
            self.owner_card = Some(MetaItem {
                value: v.to_owned(),
                source: source.clone(),
            });
        }
        if !self.owner_cards.iter().any(|c| c.value == v) {
            self.owner_cards.push(MetaItem {
                value: v.to_owned(),
                source,
            });
        }
    }

    pub fn formatted_cards(&self) -> String {
        self.owner_cards
            .iter()
            .map(|c| c.value.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExcludedRow {
    pub sheet: String,
    pub physical_row: usize,
    pub reason: String,
    pub raw_preview: String,
}

#[derive(Clone, Debug)]
pub struct DetectedHeader {
    pub header_row_idx: usize,
    pub group_row_idx: Option<usize>,
    pub headers: Vec<String>,
    pub score: usize,
    pub data_start_idx: usize,
}

fn is_group_parent_label(s: &str, rules: &RuleBundle) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    rules
        .ledger
        .structure
        .group_parent_keywords
        .iter()
        .any(|k| !k.is_empty() && t.contains(k.as_str()))
}

fn is_leaf_child_label(s: &str, rules: &RuleBundle) -> bool {
    let t = s.trim();
    rules
        .ledger
        .structure
        .leaf_child_headers
        .iter()
        .any(|k| k == t)
}

fn build_combined_headers(
    sheet: &RawSheet,
    hdr_idx: usize,
    rules: &RuleBundle,
) -> (Option<usize>, Vec<String>) {
    let leaf_row = &sheet.rows[hdr_idx];
    let leaf_texts: Vec<String> = leaf_row.iter().map(CellVal::display_text).collect();

    if hdr_idx == 0 {
        return (None, leaf_texts);
    }
    let prev_row = &sheet.rows[hdr_idx - 1];
    let prev_texts: Vec<String> = prev_row.iter().map(CellVal::display_text).collect();

    let has_leaf_child = leaf_texts.iter().any(|s| is_leaf_child_label(s, rules));
    let has_group_parent = prev_texts.iter().any(|s| is_group_parent_label(s, rules));
    let leaf_has_data = leaf_row
        .iter()
        .any(|c| looks_like_date_value(c) || looks_like_amount_value(c));
    if !has_leaf_child || !has_group_parent || leaf_has_data {
        return (None, leaf_texts);
    }

    let non_empty_leaves: Vec<&str> = leaf_texts
        .iter()
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .collect();
    let leaf_label_hits = non_empty_leaves
        .iter()
        .filter(|s| {
            is_leaf_child_label(s, rules)
                || !match_header_roles(&normalize_header(s), rules).is_empty()
        })
        .count();
    if non_empty_leaves.is_empty() || leaf_label_hits * 2 < non_empty_leaves.len() {
        return (None, leaf_texts);
    }

    let max_cols = leaf_texts.len().max(prev_texts.len());
    let mut expanded_parents = vec![String::new(); max_cols];
    let mut current_parent = String::new();
    for c in 0..max_cols {
        let p = prev_texts.get(c).map(String::as_str).unwrap_or("").trim();
        let l = leaf_texts.get(c).map(String::as_str).unwrap_or("").trim();
        if !p.is_empty() {
            if is_group_parent_label(p, rules) && !l.is_empty() {
                current_parent = p.to_owned();
                expanded_parents[c] = current_parent.clone();
            } else {
                current_parent.clear();
                expanded_parents[c] = p.to_owned();
            }
        } else if !current_parent.is_empty() && is_leaf_child_label(l, rules) {
            expanded_parents[c] = current_parent.clone();
        } else {
            current_parent.clear();
        }
    }

    let mut combined = Vec::with_capacity(max_cols);
    let mut used_group = false;
    for c in 0..max_cols {
        let p = expanded_parents[c].trim();
        let l = leaf_texts.get(c).map(String::as_str).unwrap_or("").trim();
        if !p.is_empty()
            && !l.is_empty()
            && p != l
            && is_group_parent_label(p, rules)
            && is_leaf_child_label(l, rules)
        {
            combined.push(format!("{p}/{l}"));
            used_group = true;
        } else if !l.is_empty() {
            combined.push(l.to_owned());
        } else {
            combined.push(p.to_owned());
            if !p.is_empty() {
                used_group = true;
            }
        }
    }

    if used_group {
        (Some(hdr_idx - 1), combined)
    } else {
        (None, leaf_texts)
    }
}

/// 在工作表前 50 行中定位最可能的流水表头行。
pub fn detect_header_row(sheet: &RawSheet, rules: &RuleBundle) -> Option<DetectedHeader> {
    let limit = sheet.rows.len().min(50);
    let mut best: Option<DetectedHeader> = None;

    for r in 0..limit {
        let row = &sheet.rows[r];
        let non_empty = row.iter().filter(|c| !c.is_empty()).count();
        if non_empty < 3 {
            continue;
        }
        let text_cells = row
            .iter()
            .filter(|c| matches!(c, CellVal::Text(s) if !s.trim().is_empty()))
            .count();
        if text_cells * 2 < non_empty {
            continue;
        }

        let (group_idx, headers) = build_combined_headers(sheet, r, rules);
        let mut roles = BTreeSet::new();
        let mut primary_hits = 0usize;
        let mut matched_cols = 0usize;
        for h in &headers {
            if h.trim().is_empty() {
                continue;
            }
            let norm = normalize_header(h);
            let m = match_header_roles(&norm, rules);
            if !m.is_empty() {
                matched_cols += 1;
                if m.iter()
                    .any(|(_, t)| *t == crate::schema::RuleTier::Primary)
                {
                    primary_hits += 1;
                }
                for (role, _) in m {
                    roles.insert(role);
                }
            }
        }

        let has_date = roles.contains(&FieldRole::TradeDate);
        let has_money = roles.contains(&FieldRole::Amount)
            || roles.contains(&FieldRole::IncomeAmount)
            || roles.contains(&FieldRole::ExpenseAmount);
        if !(has_date && has_money) {
            continue;
        }

        let mut data_like = 0usize;
        for next_row in sheet.rows.iter().skip(r + 1).take(12) {
            if next_row.iter().all(CellVal::is_empty) {
                continue;
            }
            let has_date_val = next_row.iter().any(looks_like_date_value);
            let has_amt_val = next_row.iter().any(looks_like_amount_value);
            if has_date_val && has_amt_val {
                data_like += 1;
            }
        }

        let mut score = matched_cols * 20 + primary_hits * 10 + roles.len() * 15 + 40;
        if data_like > 0 {
            score += 50 + data_like.min(5) * 10;
        }
        if group_idx.is_some() {
            score += 12;
        }

        let candidate = DetectedHeader {
            header_row_idx: r,
            group_row_idx: group_idx,
            headers,
            score,
            data_start_idx: r + 1,
        };
        if best.as_ref().is_none_or(|b| candidate.score > b.score) {
            best = Some(candidate);
        }
    }
    best
}

pub fn mask_id_number(raw: &str) -> String {
    let s = raw.trim();
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 8 {
        return "****".into();
    }
    let prefix: String = chars[..4].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}**********{suffix}")
}

pub fn mask_phone(raw: &str) -> String {
    let s = raw.trim();
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < 7 {
        return "****".into();
    }
    let prefix: String = chars[..3].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}****{suffix}")
}

fn assign_meta_kv(
    meta: &mut ExtractedMeta,
    key_raw: &str,
    val_raw: &str,
    source: &str,
    rules: &RuleBundle,
) -> bool {
    let val = val_raw.trim();
    if key_raw.trim().is_empty() || val.is_empty() {
        return false;
    }
    let Some(kind) = rules.lookup_account_key(key_raw) else {
        return false;
    };

    let set_if_empty = |slot: &mut Option<MetaItem>, value: String| -> bool {
        if slot.is_none() {
            *slot = Some(MetaItem {
                value,
                source: source.to_owned(),
            });
            true
        } else {
            false
        }
    };

    match kind {
        AccountKeyKind::MasterAccount => {
            if !meta.owner_account_is_master {
                if let Some(prev) = meta.owner_account.take() {
                    if prev.value != val {
                        meta.push_card(prev.value.clone(), prev.source.clone());
                        meta.notes.push(format!(
                            "检测到同时存在「{}」与普通「账号」，已将「{}」({val}) 设为主账号，原「账号」({}) 列为关联卡号，请人工复核",
                            key_raw.trim(),
                            key_raw.trim(),
                            prev.value
                        ));
                    }
                }
                meta.owner_account = Some(MetaItem {
                    value: val.to_owned(),
                    source: source.to_owned(),
                });
                meta.owner_account_is_master = true;
                true
            } else {
                false
            }
        }
        AccountKeyKind::Account => {
            if meta.owner_account_is_master {
                if meta.owner_account.as_ref().is_none_or(|m| m.value != val) {
                    let prev_len = meta.owner_cards.len();
                    meta.push_card(val.to_owned(), source.to_owned());
                    meta.owner_cards.len() != prev_len
                } else {
                    false
                }
            } else {
                set_if_empty(&mut meta.owner_account, val.to_owned())
            }
        }
        AccountKeyKind::Card => {
            let prev_len = meta.owner_cards.len();
            meta.push_card(val.to_owned(), source.to_owned());
            meta.owner_cards.len() != prev_len
        }
        AccountKeyKind::HolderName => set_if_empty(&mut meta.owner_name, val.to_owned()),
        AccountKeyKind::CustomerId => set_if_empty(&mut meta.customer_id, val.to_owned()),
        AccountKeyKind::BankName => set_if_empty(&mut meta.bank_name, val.to_owned()),
        AccountKeyKind::IdType => set_if_empty(&mut meta.id_type, val.to_owned()),
        AccountKeyKind::IdNumber => {
            if meta.id_number_raw.is_none() {
                meta.id_number_raw = Some(SensitiveValue::new(val.to_owned()));
            }
            set_if_empty(&mut meta.id_number_masked, mask_id_number(val))
        }
        AccountKeyKind::Phone => set_if_empty(&mut meta.phone_masked, mask_phone(val)),
        AccountKeyKind::Address => set_if_empty(&mut meta.address, val.to_owned()),
        AccountKeyKind::AccountType => set_if_empty(&mut meta.account_type, val.to_owned()),
        AccountKeyKind::AccountStatus => set_if_empty(&mut meta.account_status, val.to_owned()),
        AccountKeyKind::OpenDate => {
            let formatted = parse_date_only(val)
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_else(|| val.to_owned());
            set_if_empty(&mut meta.open_date, formatted)
        }
        AccountKeyKind::Currency => set_if_empty(&mut meta.currency, normalize_currency(val)),
        AccountKeyKind::PeriodStart => {
            if let Some(d) = parse_date_only(val) {
                set_if_empty(&mut meta.period_start, d.format("%Y-%m-%d").to_string())
            } else {
                false
            }
        }
        AccountKeyKind::PeriodEnd => {
            if let Some(d) = parse_date_only(val) {
                set_if_empty(&mut meta.period_end, d.format("%Y-%m-%d").to_string())
            } else {
                false
            }
        }
        AccountKeyKind::PeriodRange => {
            let (s, e) = parse_period_range(val);
            let mut changed = false;
            if let Some(ds) = s {
                changed |= set_if_empty(&mut meta.period_start, ds);
            }
            if let Some(de) = e {
                changed |= set_if_empty(&mut meta.period_end, de);
            }
            changed
        }
        AccountKeyKind::OpeningBalance => set_if_empty(&mut meta.opening_balance, val.to_owned()),
    }
}

fn parse_period_range(s: &str) -> (Option<String>, Option<String>) {
    let separators = ["至", "~", "～", "—", "--", "到", " - "];
    for sep in separators {
        if let Some((a, b)) = s.split_once(sep) {
            let da = parse_date_only(a.trim()).map(|d| d.format("%Y-%m-%d").to_string());
            let db = parse_date_only(b.trim()).map(|d| d.format("%Y-%m-%d").to_string());
            if da.is_some() || db.is_some() {
                return (da, db);
            }
        }
    }
    if let Some((a, b)) = s.split_once('-') {
        if a.trim().len() == 8 && b.trim().len() == 8 {
            let da = parse_date_only(a.trim()).map(|d| d.format("%Y-%m-%d").to_string());
            let db = parse_date_only(b.trim()).map(|d| d.format("%Y-%m-%d").to_string());
            if da.is_some() && db.is_some() {
                return (da, db);
            }
        }
    }
    (None, None)
}

/// 按 `account-rules.toml` 从单元格区域提取个人/对公户元数据（支持横表、同格多键值对与合并单元格跨空列）。
pub fn extract_meta_from_rows(
    sheet: &RawSheet,
    end_row_exclusive: usize,
    meta: &mut ExtractedMeta,
    rules: &RuleBundle,
) {
    let limit = end_row_exclusive.min(sheet.rows.len());

    // 1. 先检查横表形态（第 r 行为账户属性列头，第 r+1 行起为数据）
    if limit >= 2 {
        for r in 0..limit.saturating_sub(1) {
            let hdr_cells: Vec<String> = sheet.rows[r].iter().map(CellVal::display_text).collect();
            let acct_hdr_hits = hdr_cells
                .iter()
                .filter(|k| rules.lookup_account_key(k).is_some())
                .count();
            if acct_hdr_hits >= 2 {
                let data_end = (r + 21).min(limit);
                for dr in (r + 1)..data_end {
                    let val_cells: Vec<String> =
                        sheet.rows[dr].iter().map(CellVal::display_text).collect();
                    if val_cells.iter().all(|s| s.trim().is_empty()) {
                        continue;
                    }
                    let src = format!("{}!第{}行", sheet.name, sheet.physical_row(dr));
                    for (c, k) in hdr_cells.iter().enumerate() {
                        if let Some(v) = val_cells.get(c) {
                            if !v.trim().is_empty() {
                                assign_meta_kv(meta, k, v, &src, rules);
                            }
                        }
                    }
                }
                return;
            }
        }
    }

    // 2. 逐行扫描同格「键：值」（含单格多组键值对）或邻格 `[键, (可选空合并格), 值]`
    for r in 0..limit {
        let row = &sheet.rows[r];
        let src = format!("{}!第{}行", sheet.name, sheet.physical_row(r));
        let mut c = 0;
        while c < row.len() {
            let text = row[c].display_text();
            if text.is_empty() {
                c += 1;
                continue;
            }
            let pairs = split_multi_inline_kv(&text);
            if !pairs.is_empty() {
                let mut matched_any = false;
                for (k, v) in pairs {
                    if !v.is_empty() {
                        matched_any |= assign_meta_kv(meta, k, v, &src, rules);
                    }
                }
                if matched_any {
                    c += 1;
                    continue;
                }
            }
            let next_val_opt = row
                .get(c + 1)
                .map(CellVal::display_text)
                .filter(|s| !s.is_empty())
                .map(|v| (c + 1, v))
                .or_else(|| {
                    row.get(c + 2)
                        .map(CellVal::display_text)
                        .filter(|s| !s.is_empty())
                        .map(|v| (c + 2, v))
                });
            if let Some((val_col, next_val)) = next_val_opt {
                if split_inline_kv(&next_val).is_none()
                    && assign_meta_kv(meta, &text, &next_val, &src, rules)
                {
                    c = val_col + 1;
                    continue;
                }
            }
            c += 1;
        }
    }
}

fn split_multi_inline_kv(s: &str) -> Vec<(&str, &str)> {
    let colon_count = s.matches('：').count() + s.matches(':').count();
    if colon_count == 0 {
        return Vec::new();
    }
    if colon_count == 1 {
        return split_inline_kv(s).into_iter().collect();
    }
    let mut out = Vec::new();
    for seg in s.split([';', '；', '|', '\t']) {
        for sub in seg.split("  ") {
            let trimmed = sub.trim();
            if let Some((k, v)) = split_inline_kv(trimmed) {
                out.push((k, v));
            }
        }
    }
    if out.is_empty() {
        if let Some(pair) = split_inline_kv(s) {
            out.push(pair);
        }
    }
    out
}

fn split_inline_kv(s: &str) -> Option<(&str, &str)> {
    let pos = s.find('：').or_else(|| s.find(':'))?;
    let key = s[..pos].trim();
    let rest = s[pos + s[pos..].chars().next()?.len_utf8()..].trim();
    if key.is_empty() || key.chars().count() > 16 {
        return None;
    }
    Some((key, rest))
}

fn is_account_info_sheet(sheet: &RawSheet, rules: &RuleBundle) -> (bool, ExtractedMeta) {
    let mut meta = ExtractedMeta::default();
    let scan_rows = sheet.rows.len().min(40);
    extract_meta_from_rows(sheet, scan_rows, &mut meta, rules);
    let hits = [
        meta.owner_account.is_some(),
        !meta.owner_cards.is_empty(),
        meta.owner_name.is_some(),
        meta.bank_name.is_some(),
        meta.id_number_masked.is_some(),
        meta.phone_masked.is_some(),
        meta.customer_id.is_some(),
        meta.period_start.is_some() || meta.period_end.is_some(),
    ]
    .into_iter()
    .filter(|&b| b)
    .count();
    let name_hint = rules
        .account
        .sheet_name_hints
        .iter()
        .any(|k| !k.is_empty() && sheet.name.contains(k.as_str()));
    (hits >= 2 || (hits >= 1 && name_hint), meta)
}

/// 对整个工作簿的所有工作表做角色分类，并推荐主流水 Sheet。
pub fn classify_sheets(
    wb: &RawWorkbook,
    rules: &RuleBundle,
) -> (Vec<SheetSummary>, usize, ExtractedMeta) {
    let mut summaries = Vec::with_capacity(wb.sheets.len());
    let mut best_ledger: Option<(usize, usize)> = None;
    let mut global_account_meta = ExtractedMeta::default();

    for (idx, sheet) in wb.sheets.iter().enumerate() {
        if let Some(hdr) = detect_header_row(sheet, rules) {
            let est_data = sheet
                .rows
                .iter()
                .skip(hdr.data_start_idx)
                .filter(|r| !r.iter().all(CellVal::is_empty))
                .count();
            let role = SheetRole::TransactionLedger;
            let note = if let Some(gr) = hdr.group_row_idx {
                format!(
                    "检测到双层表头（第{}-{}行），约 {} 行记录",
                    sheet.physical_row(gr),
                    sheet.physical_row(hdr.header_row_idx),
                    est_data
                )
            } else {
                format!(
                    "表头位于第{}行，约 {} 行记录",
                    sheet.physical_row(hdr.header_row_idx),
                    est_data
                )
            };
            summaries.push(SheetSummary {
                index: idx,
                name: sheet.name.clone(),
                role,
                total_rows: sheet.rows.len(),
                header_physical_row: Some(sheet.physical_row(hdr.header_row_idx)),
                group_header_physical_row: hdr.group_row_idx.map(|g| sheet.physical_row(g)),
                estimated_data_rows: est_data,
                note,
            });
            let rank = hdr.score + est_data.min(500);
            if best_ledger.is_none_or(|(_, s)| rank > s) {
                best_ledger = Some((idx, rank));
            }
        } else {
            let (is_acct, acct_meta) = is_account_info_sheet(sheet, rules);
            let role = if is_acct {
                merge_meta(&mut global_account_meta, &acct_meta);
                SheetRole::AccountInfo
            } else {
                SheetRole::Other
            };
            let note = if is_acct {
                let mut parts = Vec::new();
                if let Some(a) = acct_meta.preferred_owner() {
                    parts.push(format!("主标识={}", a.value));
                }
                if let Some(n) = &acct_meta.owner_name {
                    parts.push(format!("户名={}", n.value));
                }
                if acct_meta.id_number_masked.is_some() {
                    parts.push("含证件号(脱敏)".into());
                }
                if acct_meta.phone_masked.is_some() {
                    parts.push("含手机号(脱敏)".into());
                }
                format!("识别为开户/账户信息页（{}）", parts.join("，"))
            } else {
                "未检测到流水表头或开户信息".into()
            };
            summaries.push(SheetSummary {
                index: idx,
                name: sheet.name.clone(),
                role,
                total_rows: sheet.rows.len(),
                header_physical_row: None,
                group_header_physical_row: None,
                estimated_data_rows: 0,
                note,
            });
        }
    }

    let selected = best_ledger.map(|(i, _)| i).unwrap_or(0);
    (summaries, selected, global_account_meta)
}

pub fn merge_meta(target: &mut ExtractedMeta, src: &ExtractedMeta) {
    if src.owner_account_is_master && !target.owner_account_is_master {
        if let Some(prev) = target.owner_account.take() {
            if src
                .owner_account
                .as_ref()
                .is_none_or(|m| m.value != prev.value)
            {
                target.push_card(prev.value, prev.source);
            }
        }
        target.owner_account = src.owner_account.clone();
        target.owner_account_is_master = true;
    } else if target.owner_account.is_none() {
        target.owner_account = src.owner_account.clone();
        target.owner_account_is_master = src.owner_account_is_master;
    }
    for card in &src.owner_cards {
        target.push_card(card.value.clone(), card.source.clone());
    }
    macro_rules! fill {
        ($field:ident) => {
            if target.$field.is_none() {
                target.$field = src.$field.clone();
            }
        };
    }
    fill!(owner_name);
    fill!(customer_id);
    fill!(bank_name);
    fill!(id_type);
    fill!(id_number_raw);
    fill!(id_number_masked);
    fill!(phone_masked);
    fill!(address);
    fill!(account_type);
    fill!(account_status);
    fill!(open_date);
    fill!(currency);
    fill!(period_start);
    fill!(period_end);
    fill!(opening_balance);
    for note in &src.notes {
        if !target.notes.contains(note) {
            target.notes.push(note.clone());
        }
    }
}

/// 按 `ledger-rules.toml` 识别并分离流水底部的「合计 / 小计 / 打印时间」等非交易尾行，绝不静默丢弃。
pub fn detect_footer_rows(
    sheet: &RawSheet,
    data_start_idx: usize,
    date_col: Option<usize>,
    rules: &RuleBundle,
) -> (usize, Vec<ExcludedRow>) {
    let mut end_exclusive = sheet.rows.len();
    let mut excluded = Vec::new();

    while end_exclusive > data_start_idx {
        let r_idx = end_exclusive - 1;
        let row = &sheet.rows[r_idx];
        if row.iter().all(CellVal::is_empty) {
            end_exclusive -= 1;
            continue;
        }
        let date_cell_is_date = date_col
            .and_then(|c| row.get(c))
            .is_some_and(looks_like_date_value);
        if date_cell_is_date {
            break;
        }
        let joined: String = row
            .iter()
            .map(CellVal::display_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" | ");
        let matched_kw = rules
            .ledger
            .structure
            .footer_keywords
            .iter()
            .find(|kw| !kw.is_empty() && joined.contains(kw.as_str()));
        if let Some(kw) = matched_kw {
            excluded.push(ExcludedRow {
                sheet: sheet.name.clone(),
                physical_row: sheet.physical_row(r_idx),
                reason: format!("尾部非交易汇总/附注行（命中「{kw}」）"),
                raw_preview: joined.chars().take(80).collect(),
            });
            end_exclusive -= 1;
        } else {
            break;
        }
    }
    excluded.reverse();
    (end_exclusive, excluded)
}
