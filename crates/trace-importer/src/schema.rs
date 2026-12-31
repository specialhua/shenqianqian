//! 表头规范化与规则匹配逻辑（词表与拦截规则完全由 `rules/ledger-rules.toml` 驱动）。

use crate::rules::RuleBundle;

pub const RULES_VERSION: &str = "ledger-rules-v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmountUnit {
    Yuan,
    TenThousandYuan,
}

impl AmountUnit {
    pub fn label(self) -> &'static str {
        match self {
            Self::Yuan => "元",
            Self::TenThousandYuan => "万元",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FieldRole {
    TradeDate,
    TradeTime,
    Direction,
    Amount,
    IncomeAmount,
    ExpenseAmount,
    Balance,
    SelfAccount,
    SelfCard,
    SelfName,
    CounterAccount,
    CounterName,
    CounterBank,
    PayerAccount,
    PayerName,
    PayeeAccount,
    PayeeName,
    BankRef,
    Summary,
    Currency,
}

impl FieldRole {
    pub const ALL: [FieldRole; 20] = [
        Self::TradeDate,
        Self::TradeTime,
        Self::Direction,
        Self::Amount,
        Self::IncomeAmount,
        Self::ExpenseAmount,
        Self::Balance,
        Self::SelfAccount,
        Self::SelfCard,
        Self::SelfName,
        Self::CounterAccount,
        Self::CounterName,
        Self::CounterBank,
        Self::PayerAccount,
        Self::PayerName,
        Self::PayeeAccount,
        Self::PayeeName,
        Self::BankRef,
        Self::Summary,
        Self::Currency,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::TradeDate => "交易日期",
            Self::TradeTime => "交易时间",
            Self::Direction => "方向",
            Self::Amount => "金额",
            Self::IncomeAmount => "收入/贷方金额",
            Self::ExpenseAmount => "支出/借方金额",
            Self::Balance => "交易后余额",
            Self::SelfAccount => "本方账号",
            Self::SelfCard => "本方卡号",
            Self::SelfName => "本方户名",
            Self::CounterAccount => "对方账号",
            Self::CounterName => "对方户名",
            Self::CounterBank => "对方开户行",
            Self::PayerAccount => "付款方账号",
            Self::PayerName => "付款方户名",
            Self::PayeeAccount => "收款方账号",
            Self::PayeeName => "收款方户名",
            Self::BankRef => "银行参考号",
            Self::Summary => "摘要",
            Self::Currency => "币种",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::TradeDate => "date",
            Self::TradeTime => "time",
            Self::Direction => "dir",
            Self::Amount => "amount",
            Self::IncomeAmount => "income",
            Self::ExpenseAmount => "expense",
            Self::Balance => "balance",
            Self::SelfAccount => "self_acct",
            Self::SelfCard => "self_card",
            Self::SelfName => "self_name",
            Self::CounterAccount => "other_acct",
            Self::CounterName => "other_name",
            Self::CounterBank => "other_bank",
            Self::PayerAccount => "payer_acct",
            Self::PayerName => "payer_name",
            Self::PayeeAccount => "payee_acct",
            Self::PayeeName => "payee_name",
            Self::BankRef => "ref",
            Self::Summary => "summary",
            Self::Currency => "currency",
        }
    }

    pub fn parse_key(s: &str) -> Option<Self> {
        let t = s.trim().to_ascii_lowercase();
        for role in Self::ALL {
            if t == role.code() || s.trim() == role.label() {
                return Some(role);
            }
        }
        match s.trim() {
            "日期" => Some(Self::TradeDate),
            "时间" => Some(Self::TradeTime),
            "收支方向" => Some(Self::Direction),
            "收入" | "贷方" => Some(Self::IncomeAmount),
            "支出" | "借方" => Some(Self::ExpenseAmount),
            "余额" => Some(Self::Balance),
            "本方" | "账号" => Some(Self::SelfAccount),
            "卡号" | "交易卡号" => Some(Self::SelfCard),
            "对方" | "对手" => Some(Self::CounterAccount),
            "对方行名" | "开户行" => Some(Self::CounterBank),
            "流水号" | "参考号" => Some(Self::BankRef),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleTier {
    Primary,
    Fallback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormalizedHeader {
    pub raw: String,
    pub compact: String,
    pub no_parens: String,
    pub unit_hint: Option<AmountUnit>,
}

/// 规范化表头文本：去空白、换行、全角标点与序号前缀，统一“帐”→“账”，并保留括号内单位线索（如 (元)/(万元)）。
pub fn normalize_header(raw: &str) -> NormalizedHeader {
    let trimmed = raw.trim();
    let unit_hint = if trimmed.contains("万元")
        || trimmed.contains("(万)")
        || trimmed.contains("（万）")
    {
        Some(AmountUnit::TenThousandYuan)
    } else if trimmed.contains("(元)") || trimmed.contains("（元）") || trimmed.contains("人民币元")
    {
        Some(AmountUnit::Yuan)
    } else {
        None
    };

    let stripped = strip_leading_index(trimmed);

    let mut no_parens_raw = String::new();
    let mut depth = 0usize;
    for ch in stripped.chars() {
        match ch {
            '(' | '（' | '[' | '【' => depth += 1,
            ')' | '）' | ']' | '】' => depth = depth.saturating_sub(1),
            _ if depth == 0 => no_parens_raw.push(ch),
            _ => {}
        }
    }

    let clean = |input: &str| -> String {
        input
            .chars()
            .filter(|c| {
                !c.is_whitespace()
                    && !matches!(
                        c,
                        '\u{3000}'
                            | ':'
                            | '：'
                            | '*'
                            | '·'
                            | '('
                            | ')'
                            | '（'
                            | '）'
                            | '['
                            | ']'
                            | '【'
                            | '】'
                    )
            })
            .map(|c| match c {
                '帐' => '账',
                other => other.to_ascii_lowercase(),
            })
            .collect()
    };

    NormalizedHeader {
        raw: trimmed.to_owned(),
        compact: clean(stripped),
        no_parens: clean(&no_parens_raw),
        unit_hint,
    }
}

fn strip_leading_index(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i > 0 && i < bytes.len() {
        let rest = &s[i..];
        if let Some(after) = rest
            .strip_prefix('.')
            .or_else(|| rest.strip_prefix('、'))
            .or_else(|| rest.strip_prefix('-'))
            .or_else(|| rest.strip_prefix(')'))
            .or_else(|| rest.strip_prefix('）'))
        {
            return after.trim_start();
        }
    }
    s
}

/// 严禁自动绑定到核心字段的易混淆列名（由 `ledger-rules.toml` 的 `[[blocked]]` 驱动）。
pub fn blocked_header_reason<'a>(
    norm: &NormalizedHeader,
    rules: &'a RuleBundle,
) -> Option<&'a str> {
    rules
        .blocked_map
        .get(&norm.no_parens)
        .or_else(|| rules.blocked_map.get(&norm.compact))
        .map(String::as_str)
}

/// 根据 `ledger-rules.toml` 匹配候选角色与规则层级。
pub fn match_header_roles(
    norm: &NormalizedHeader,
    rules: &RuleBundle,
) -> Vec<(FieldRole, RuleTier)> {
    if blocked_header_reason(norm, rules).is_some() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for role in FieldRole::ALL {
        let p_hit = rules
            .field_primary
            .get(&role)
            .is_some_and(|s| s.contains(&norm.no_parens) || s.contains(&norm.compact));
        if p_hit {
            hits.push((role, RuleTier::Primary));
            continue;
        }
        let f_hit = rules
            .field_fallback
            .get(&role)
            .is_some_and(|s| s.contains(&norm.no_parens) || s.contains(&norm.compact));
        if f_hit {
            hits.push((role, RuleTier::Fallback));
        }
    }
    hits
}

/// 判断是否为对审计查证有高价值的扩展线索列（由 `ledger-rules.toml` 的 `extra_clues` 驱动）。
pub fn is_extra_clue_header(norm: &NormalizedHeader, rules: &RuleBundle) -> bool {
    if blocked_header_reason(norm, rules).is_some() {
        return false;
    }
    rules.extra_clue_set.contains(&norm.no_parens) || rules.extra_clue_set.contains(&norm.compact)
}

/// 识别收/付方向文本（由 `ledger-rules.toml` 的 `[direction]` 驱动）。
/// 返回 `Some(true)` 表示收款，`Some(false)` 表示付款，`None` 表示无法判定（严禁瞎猜）。
pub fn parse_direction_text(raw: &str, rules: &RuleBundle) -> Option<bool> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    if rules.in_exact_set.contains(&lower) {
        return Some(true);
    }
    if rules.out_exact_set.contains(&lower) {
        return Some(false);
    }
    let has_in = rules
        .ledger
        .direction
        .in_contains
        .iter()
        .any(|k| lower.contains(&k.to_ascii_lowercase()));
    let has_out = rules
        .ledger
        .direction
        .out_contains
        .iter()
        .any(|k| lower.contains(&k.to_ascii_lowercase()));
    match (has_in, has_out) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
}

/// 判断摘要/备注是否包含冲正/抹账/红字关键词（由 `ledger-rules.toml` 驱动）。
pub fn is_reversal_text(s: &str, rules: &RuleBundle) -> bool {
    rules
        .ledger
        .direction
        .reversal_keywords
        .iter()
        .any(|k| !k.is_empty() && s.contains(k.as_str()))
}

/// 归一化常见币种名称到 ISO 代码。
pub fn normalize_currency(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return "CNY".into();
    }
    let upper = t.to_ascii_uppercase();
    if upper.contains("人民币")
        || upper == "RMB"
        || upper == "CNY"
        || upper == "156"
        || upper == "01"
    {
        "CNY".into()
    } else if upper.contains("美元") || upper == "USD" {
        "USD".into()
    } else if upper.contains("港币") || upper.contains("港元") || upper == "HKD" {
        "HKD".into()
    } else if upper.contains("欧元") || upper == "EUR" {
        "EUR".into()
    } else {
        t.to_owned()
    }
}
