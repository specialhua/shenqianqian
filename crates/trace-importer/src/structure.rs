//! 工作簿结构识别：
//! 1. 多 Sheet 角色分类：AccountInfo（开户/账户信息页） vs TransactionLedger（流水明细页） vs Other；
//! 2. 跳过流水页前置抬头区定位真正表头行（支持双层分组表头）；
//! 3. 从开户信息页和流水前置抬头区提取本方元数据（账号/卡号/户名/查询期间/币种/期初余额/脱敏证件号），
//!    并完整记录每项元数据的来源定位；
//! 4. 显式识别并记录末尾合计/小计/打印信息等非交易尾行。

use crate::normalize::{looks_like_amount_value, looks_like_date_value, parse_date_only};
use crate::reader::{CellVal, RawSheet, RawWorkbook};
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
    pub id_number_masked: Option<MetaItem>,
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

fn is_group_parent_label(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    [
        "对方",
        "对手",
        "付款",
        "付方",
        "收款",
        "收方",
        "本方",
        "发生额",
        "交易金额",
        "交易",
        "账户",
    ]
    .iter()
    .any(|k| t.contains(k))
}

fn is_leaf_child_label(s: &str) -> bool {
    let t = s.trim();
    matches!(
        t,
        "账号"
            | "帐号"
            | "卡号"
            | "户名"
            | "名称"
            | "姓名"
            | "开户行"
            | "借方"
            | "贷方"
            | "收入"
            | "支出"
            | "借方金额"
            | "贷方金额"
            | "日期"
            | "时间"
    )
}

fn build_combined_headers(sheet: &RawSheet, hdr_idx: usize) -> (Option<usize>, Vec<String>) {
    let leaf_row = &sheet.rows[hdr_idx];
    let leaf_texts: Vec<String> = leaf_row.iter().map(CellVal::display_text).collect();

    if hdr_idx == 0 {
        return (None, leaf_texts);
    }
    let prev_row = &sheet.rows[hdr_idx - 1];
    let prev_texts: Vec<String> = prev_row.iter().map(CellVal::display_text).collect();

    // 若上一行存在分组父标题（如「对方信息」「发生额」），且本行包含需要父前缀消歧的叶子列（如「账号」「借方」），
    // 且本行本身不含日期/金额等交易数据值（排除把第一行数据误认作子表头），
    // 则按左向填充展开父标题，拼接成「父/子」再匹配。
    let has_leaf_child = leaf_texts.iter().any(|s| is_leaf_child_label(s));
    let has_group_parent = prev_texts.iter().any(|s| is_group_parent_label(s));
    let leaf_has_data = leaf_row
        .iter()
        .any(|c| looks_like_date_value(c) || looks_like_amount_value(c));
    if !has_leaf_child || !has_group_parent || leaf_has_data {
        return (None, leaf_texts);
    }

    // 确认本行确实是子表头形态（非空单元格绝大多数为短表头标签，而非普通交易文本）
    let non_empty_leaves: Vec<&str> = leaf_texts
        .iter()
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .collect();
    let leaf_label_hits = non_empty_leaves
        .iter()
        .filter(|s| is_leaf_child_label(s) || !match_header_roles(&normalize_header(s)).is_empty())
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
            if is_group_parent_label(p) && !l.is_empty() {
                current_parent = p.to_owned();
                expanded_parents[c] = current_parent.clone();
            } else {
                // 跨两行合并的普通列（例如「交易日期」只在上一行，本行为空）
                current_parent.clear();
                expanded_parents[c] = p.to_owned();
            }
        } else if !current_parent.is_empty() && is_leaf_child_label(l) {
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
            && is_group_parent_label(p)
            && is_leaf_child_label(l)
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
pub fn detect_header_row(sheet: &RawSheet) -> Option<DetectedHeader> {
    let limit = sheet.rows.len().min(50);
    let mut best: Option<DetectedHeader> = None;

    for r in 0..limit {
        let row = &sheet.rows[r];
        let non_empty = row.iter().filter(|c| !c.is_empty()).count();
        if non_empty < 3 {
            continue;
        }
        // 表头单元格不应出现纯大数字或日期序列号占多数
        let text_cells = row
            .iter()
            .filter(|c| matches!(c, CellVal::Text(s) if !s.trim().is_empty()))
            .count();
        if text_cells * 2 < non_empty {
            continue;
        }

        let (group_idx, headers) = build_combined_headers(sheet, r);
        let mut roles = BTreeSet::new();
        let mut primary_hits = 0usize;
        let mut matched_cols = 0usize;
        for h in &headers {
            if h.trim().is_empty() {
                continue;
            }
            let norm = normalize_header(h);
            let m = match_header_roles(&norm);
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
        // 流水明细表必须具备「交易日期」且具备「交易金额/借贷分列」；
        // 防止把含 20+ 列的 Sheet1 开户信息横表误判为流水表。
        if !(has_date && has_money) {
            continue;
        }

        // 检查表头下方前 8 行非空行是否具备交易数据形态（日期 + 金额）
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

        let mut score = matched_cols * 20 + primary_hits * 10 + roles.len() * 15;
        if has_date && has_money {
            score += 40;
        }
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

fn assign_meta_kv(meta: &mut ExtractedMeta, key_raw: &str, val_raw: &str, source: &str) {
    let key = key_raw
        .trim()
        .trim_end_matches([':', '：', ' ', '\t'])
        .replace([' ', '\t', '\u{3000}'], "")
        .replace('帐', "账");
    let val = val_raw.trim();
    if key.is_empty() || val.is_empty() {
        return;
    }

    let set_if_empty = |slot: &mut Option<MetaItem>, value: String| {
        if slot.is_none() {
            *slot = Some(MetaItem {
                value,
                source: source.to_owned(),
            });
        }
    };

    // 显式「借记卡主账户账号 / 主账户账号 / 主账号 / 母账号」优先级最高：
    // 部分银行在 Sheet1 里把银行卡号写在「账号」列，把真正的活期主账号写在「借记卡主账户账号」列；
    // 若同时存在，自动将后者提为主账号，将原「账号」降为关联卡号并明确提示人工复核。
    if matches!(
        key.as_str(),
        "借记卡主账户账号" | "主账户账号" | "主账号" | "活期主账号" | "母账号"
    ) {
        if !meta.owner_account_is_master {
            if let Some(prev) = meta.owner_account.take() {
                if prev.value != val {
                    meta.push_card(prev.value.clone(), prev.source.clone());
                    meta.notes.push(format!(
                        "检测到同时存在「{key}」与普通「账号」，已将「{key}」({val}) 设为主账号，原「账号」({}) 列为关联卡号，请人工复核",
                        prev.value
                    ));
                }
            }
            meta.owner_account = Some(MetaItem {
                value: val.to_owned(),
                source: source.to_owned(),
            });
            meta.owner_account_is_master = true;
        }
    } else if matches!(
        key.as_str(),
        "账号"
            | "本方账号"
            | "账户账号"
            | "客户账号"
            | "账户号"
            | "活期账号"
            | "账户"
            | "账/卡号"
            | "账号/卡号"
            | "查询账号"
            | "被查询账号"
            | "银行账号"
    ) {
        if meta.owner_account_is_master {
            if meta.owner_account.as_ref().is_none_or(|m| m.value != val) {
                meta.push_card(val.to_owned(), source.to_owned());
            }
        } else {
            set_if_empty(&mut meta.owner_account, val.to_owned());
        }
    } else if matches!(
        key.as_str(),
        "卡号"
            | "本方卡号"
            | "交易卡号"
            | "银行卡号"
            | "借记卡号"
            | "借记卡卡号"
            | "关联卡号"
            | "查询卡号"
            | "被查询卡号"
    ) {
        meta.push_card(val.to_owned(), source.to_owned());
    } else if matches!(
        key.as_str(),
        "户名"
            | "本方户名"
            | "客户名称"
            | "客户姓名"
            | "账户名称"
            | "开户名称"
            | "姓名"
            | "单位名称"
            | "持卡人"
            | "持卡人姓名"
            | "被查询人"
            | "被查询人姓名"
            | "被查询人名称"
            | "被查询客户"
            | "开户人"
            | "开户人姓名"
            | "户主"
    ) {
        set_if_empty(&mut meta.owner_name, val.to_owned());
    } else if matches!(key.as_str(), "客户编号" | "客户号" | "核心客户号") {
        set_if_empty(&mut meta.customer_id, val.to_owned());
    } else if matches!(
        key.as_str(),
        "开户行"
            | "开户银行"
            | "开户网点"
            | "开户机构"
            | "开户机构名称"
            | "开户机构名"
            | "所属银行"
    ) {
        set_if_empty(&mut meta.bank_name, val.to_owned());
    } else if matches!(key.as_str(), "证件类型" | "证照类型") {
        set_if_empty(&mut meta.id_type, val.to_owned());
    } else if matches!(
        key.as_str(),
        "身份证号" | "身份证号码" | "证件号码" | "证件号" | "统一社会信用代码"
    ) {
        set_if_empty(&mut meta.id_number_masked, mask_id_number(val));
    } else if matches!(key.as_str(), "币种" | "货币" | "货币种类") {
        set_if_empty(&mut meta.currency, normalize_currency(val));
    } else if matches!(
        key.as_str(),
        "查询起日" | "起始日期" | "开始日期" | "起止日期起"
    ) {
        if let Some(d) = parse_date_only(val) {
            set_if_empty(&mut meta.period_start, d.format("%Y-%m-%d").to_string());
        }
    } else if matches!(
        key.as_str(),
        "查询止日" | "截止日期" | "结束日期" | "终止日期"
    ) {
        if let Some(d) = parse_date_only(val) {
            set_if_empty(&mut meta.period_end, d.format("%Y-%m-%d").to_string());
        }
    } else if matches!(
        key.as_str(),
        "查询期间" | "查询日期" | "起止日期" | "交易期间" | "明细期间" | "时间范围"
    ) {
        let (s, e) = parse_period_range(val);
        if let Some(ds) = s {
            set_if_empty(&mut meta.period_start, ds);
        }
        if let Some(de) = e {
            set_if_empty(&mut meta.period_end, de);
        }
    } else if matches!(key.as_str(), "期初余额" | "上期余额" | "起始余额") {
        set_if_empty(&mut meta.opening_balance, val.to_owned());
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
    // 兼容 "20250601-20250630"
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

/// 从一个单元格列表区域提取键值对（支持同格「键：值」与相邻格 `[键, 值]`，以及两行横表形态）。
pub fn extract_meta_from_rows(
    sheet: &RawSheet,
    end_row_exclusive: usize,
    meta: &mut ExtractedMeta,
) {
    let limit = end_row_exclusive.min(sheet.rows.len());

    // 1. 先检查横表形态（例如开户信息表第 1 行是列头「账户名称 | 证件类型 | 证件号码 | 账号 | 借记卡主账户账号 | 开户机构名称」，第 2 行起为数据）
    if limit >= 2 {
        for r in 0..limit.saturating_sub(1) {
            let hdr_cells: Vec<String> = sheet.rows[r].iter().map(CellVal::display_text).collect();
            let acct_hdr_hits = hdr_cells
                .iter()
                .filter(|k| {
                    let kk = k.trim().replace([' ', '\u{3000}'], "").replace('帐', "账");
                    matches!(
                        kk.as_str(),
                        "账号"
                            | "本方账号"
                            | "借记卡主账户账号"
                            | "主账户账号"
                            | "主账号"
                            | "卡号"
                            | "交易卡号"
                            | "户名"
                            | "客户名称"
                            | "账户名称"
                            | "被查询人"
                            | "证件类型"
                            | "身份证号"
                            | "身份证号码"
                            | "证件号码"
                            | "客户编号"
                            | "开户行"
                            | "开户机构名称"
                            | "账户类型"
                            | "币种"
                            | "查询起日"
                            | "查询止日"
                            | "查询期间"
                    )
                })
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
                                assign_meta_kv(meta, k, v, &src);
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
            // 同格内多个以连续空格/分号/制表符分隔的 "键：值"，或者单个 "键：值"
            let pairs = split_multi_inline_kv(&text);
            if !pairs.is_empty() {
                let mut matched_any = false;
                for (k, v) in pairs {
                    if !v.is_empty() {
                        assign_meta_kv(meta, k, v, &src);
                        matched_any = true;
                    }
                }
                if matched_any {
                    c += 1;
                    continue;
                }
            }
            // 相邻非空单元格（允许跳过 1 个因合并单元格产生的空列）作值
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
                if split_inline_kv(&next_val).is_none() {
                    let before = (
                        meta.owner_account.clone(),
                        meta.owner_cards.len(),
                        meta.owner_name.is_some(),
                        meta.customer_id.is_some(),
                        meta.bank_name.is_some(),
                        meta.id_type.is_some(),
                        meta.id_number_masked.is_some(),
                        meta.currency.is_some(),
                        meta.period_start.is_some(),
                        meta.period_end.is_some(),
                        meta.opening_balance.is_some(),
                    );
                    assign_meta_kv(meta, &text, &next_val, &src);
                    let after = (
                        meta.owner_account.clone(),
                        meta.owner_cards.len(),
                        meta.owner_name.is_some(),
                        meta.customer_id.is_some(),
                        meta.bank_name.is_some(),
                        meta.id_type.is_some(),
                        meta.id_number_masked.is_some(),
                        meta.currency.is_some(),
                        meta.period_start.is_some(),
                        meta.period_end.is_some(),
                        meta.opening_balance.is_some(),
                    );
                    if before != after {
                        c = val_col + 1;
                        continue;
                    }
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
    // 先按分号/竖线/制表符或双空格切分，再逐段提取 键：值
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

fn is_account_info_sheet(sheet: &RawSheet) -> (bool, ExtractedMeta) {
    let mut meta = ExtractedMeta::default();
    let scan_rows = sheet.rows.len().min(40);
    extract_meta_from_rows(sheet, scan_rows, &mut meta);
    let hits = [
        meta.owner_account.is_some(),
        meta.owner_card.is_some(),
        meta.owner_name.is_some(),
        meta.bank_name.is_some(),
        meta.id_number_masked.is_some(),
        meta.period_start.is_some() || meta.period_end.is_some(),
    ]
    .into_iter()
    .filter(|&b| b)
    .count();
    let name_hint = ["开户", "账户", "客户", "基本", "信息", "来源", "封面"]
        .iter()
        .any(|k| sheet.name.contains(k));
    (hits >= 2 || (hits >= 1 && name_hint), meta)
}

/// 对整个工作簿的所有工作表做角色分类，并推荐主流水 Sheet。
pub fn classify_sheets(wb: &RawWorkbook) -> (Vec<SheetSummary>, usize, ExtractedMeta) {
    let mut summaries = Vec::with_capacity(wb.sheets.len());
    let mut best_ledger: Option<(usize, usize)> = None; // (sheet_idx, score)
    let mut global_account_meta = ExtractedMeta::default();

    for (idx, sheet) in wb.sheets.iter().enumerate() {
        if let Some(hdr) = detect_header_row(sheet) {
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
            let (is_acct, acct_meta) = is_account_info_sheet(sheet);
            let role = if is_acct {
                // 合并开户信息页提取到的元数据
                merge_meta(&mut global_account_meta, &acct_meta);
                SheetRole::AccountInfo
            } else {
                SheetRole::Other
            };
            let note = if is_acct {
                let mut parts = Vec::new();
                if let Some(a) = acct_meta.preferred_owner() {
                    parts.push(format!("账号/卡号={}", a.value));
                }
                if let Some(n) = &acct_meta.owner_name {
                    parts.push(format!("户名={}", n.value));
                }
                if acct_meta.id_number_masked.is_some() {
                    parts.push("含证件号(已脱敏)".into());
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
    if target.owner_name.is_none() {
        target.owner_name = src.owner_name.clone();
    }
    if target.customer_id.is_none() {
        target.customer_id = src.customer_id.clone();
    }
    if target.bank_name.is_none() {
        target.bank_name = src.bank_name.clone();
    }
    if target.id_type.is_none() {
        target.id_type = src.id_type.clone();
    }
    if target.id_number_masked.is_none() {
        target.id_number_masked = src.id_number_masked.clone();
    }
    if target.currency.is_none() {
        target.currency = src.currency.clone();
    }
    if target.period_start.is_none() {
        target.period_start = src.period_start.clone();
    }
    if target.period_end.is_none() {
        target.period_end = src.period_end.clone();
    }
    if target.opening_balance.is_none() {
        target.opening_balance = src.opening_balance.clone();
    }
    for note in &src.notes {
        if !target.notes.contains(note) {
            target.notes.push(note.clone());
        }
    }
}

/// 识别并分离流水底部的「合计 / 小计 / 打印时间 / 制表人 / 说明」等非交易尾行，绝不静默丢弃。
pub fn detect_footer_rows(
    sheet: &RawSheet,
    data_start_idx: usize,
    date_col: Option<usize>,
) -> (usize, Vec<ExcludedRow>) {
    let mut end_exclusive = sheet.rows.len();
    let mut excluded = Vec::new();
    let keywords = [
        "合计",
        "小计",
        "总计",
        "共计",
        "汇总",
        "笔数",
        "打印时间",
        "打印日期",
        "制表人",
        "制表日期",
        "导出时间",
        "审核人",
        "复核人",
        "说明",
        "备注：",
        "第",
        "页",
    ];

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
        let matched_kw = keywords.iter().find(|&&kw| joined.contains(kw)).copied();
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
