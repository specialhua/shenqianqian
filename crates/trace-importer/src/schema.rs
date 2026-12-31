//! 本项目独立维护的银行流水表头归一规则库（import-rules-v1）。
//! 设计原则：
//! 1. 强语义主词优先，次级候补词仅在同表缺失主词时启用；
//! 2. 明确拦截语义不兼容字段（如「可用余额」「起息日」「查询账号」），防止破坏余额链与交易日期口径；
//! 3. 任何同级多列竞争均标为冲突，交由人工显式选定，禁止静默覆盖。

pub const RULES_VERSION: &str = "import-rules-v1";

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

/// 规范化表头文本：去空白、换行、全角标点与序号前缀，并保留括号内单位线索（如 (元)/(万元)）。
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

    // 去除开头类似 "1."、"01、" 的序号前缀
    let stripped = strip_leading_index(trimmed);

    // 去掉括号及其内容得到核心词（例如 "交易金额(元)" -> "交易金额"）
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

/// 严禁自动绑定到核心字段的易混淆列名（审计红线）。
pub fn blocked_header_reason(norm: &NormalizedHeader) -> Option<&'static str> {
    let keys = [norm.no_parens.as_str(), norm.compact.as_str()];
    for k in keys {
        if matches!(
            k,
            "可用余额"
                | "冻结余额"
                | "冻结金额"
                | "止付金额"
                | "透支余额"
                | "授信余额"
                | "留存余额"
                | "可用资金"
                | "availablebalance"
        ) {
            return Some("非交易后账面余额，禁止自动映射为交易后余额（防止破坏余额链勾稽）");
        }
        if matches!(
            k,
            "起息日"
                | "起息日期"
                | "开户日期"
                | "开户日"
                | "销户日期"
                | "打印日期"
                | "打印时间"
                | "导出日期"
                | "导出时间"
                | "制表日期"
                | "生成日期"
                | "查询日期"
                | "valuedate"
        ) {
            return Some("非交易发生日期，禁止自动映射为交易日期");
        }
        if matches!(
            k,
            "查询账号" | "查询卡号" | "筛选账号" | "打印人" | "制表人"
        ) {
            return Some("查询条件或制表字段，不作为交易主体列");
        }
    }
    None
}

/// 根据标准化后的列名匹配候选角色与规则层级。
/// 注意：同一列可能同时匹配 TradeDate 和 TradeTime（例如「交易时间」列在部分银行里装的是完整日期时间），
/// 后续由 mapper 结合样本值做精准区分。
pub fn match_header_roles(norm: &NormalizedHeader) -> Vec<(FieldRole, RuleTier)> {
    if blocked_header_reason(norm).is_some() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let mut check = |role: FieldRole, primary: &[&str], fallback: &[&str]| {
        if primary
            .iter()
            .any(|&p| norm.no_parens == p || norm.compact == p)
        {
            hits.push((role, RuleTier::Primary));
        } else if fallback
            .iter()
            .any(|&p| norm.no_parens == p || norm.compact == p)
        {
            hits.push((role, RuleTier::Fallback));
        }
    };

    check(
        FieldRole::TradeDate,
        &[
            "交易日期",
            "交易日期时间",
            "业务日期",
            "业务日期时间",
            "发生日期",
            "转账日期",
            "交易时间",
            "发生时间",
            "业务时间",
            "日期时间",
            "日期",
            "tradedate",
            "transdate",
            "txndate",
            "date",
        ],
        &[
            "记账日期",
            "记帐日期",
            "记账日",
            "记帐日",
            "入账日期",
            "入帐日期",
            "入账日",
            "入帐日",
            "会计日期",
            "账务日期",
            "帐务日期",
            "过账日期",
            "交易日",
        ],
    );

    check(
        FieldRole::TradeTime,
        &[
            "交易时间",
            "发生时间",
            "业务时间",
            "转账时间",
            "记账时间",
            "入账时间",
            "时间",
            "tradetime",
            "transtime",
            "txntime",
            "time",
        ],
        &["处理时间", "受理时间"],
    );

    check(
        FieldRole::Direction,
        &[
            "方向",
            "交易方向",
            "收支方向",
            "收付方向",
            "借贷方向",
            "资金方向",
            "资金流向",
            "收付标志",
            "收支标志",
            "借贷标志",
            "进出标志",
            "交易借贷标志",
            "收付标记",
            "收支标记",
            "借贷标记",
            "进出标记",
            "交易借贷标记",
            "收付标识",
            "收支标识",
            "借贷标识",
            "进出标识",
            "借贷别",
            "收付别",
            "收支别",
            "借贷方",
            "借贷类型",
            "收支类型",
            "收付类型",
            "借贷状态",
            "借贷",
            "收支",
            "收付",
            "收/支",
            "收/付",
            "借/贷",
            "借/贷标志",
            "借/贷标记",
            "收/支标志",
            "收/付标志",
            "借方/贷方",
            "direction",
            "dr/cr",
            "drcr",
        ],
        &[],
    );

    check(
        FieldRole::Amount,
        &[
            "金额",
            "交易金额",
            "转账金额",
            "发生金额",
            "本方交易金额",
            "本方金额",
            "交易发生额",
            "有符号金额",
            "amount",
            "txnamt",
            "trxamt",
        ],
        &[
            "发生额",
            "变动金额",
            "本次发生额",
            "交易额",
            "人民币金额",
            "出入账金额",
            "出入帐金额",
        ],
    );

    check(
        FieldRole::IncomeAmount,
        &[
            "收入金额",
            "收入发生额",
            "收入",
            "贷方发生额",
            "贷方金额",
            "贷方",
            "转入金额",
            "存入金额",
            "收方发生额",
            "收方金额",
            "入账金额",
            "发生额/贷方",
            "发生额/收入",
            "交易金额/贷方",
            "交易金额/收入",
            "贷方发生额存",
            "贷方发生额收",
            "收入贷方",
            "credit",
            "income",
        ],
        &["贷方发生额入", "存入"],
    );

    check(
        FieldRole::ExpenseAmount,
        &[
            "支出金额",
            "支出发生额",
            "支出",
            "借方发生额",
            "借方金额",
            "借方",
            "转出金额",
            "支取金额",
            "付方发生额",
            "付方金额",
            "出账金额",
            "发生额/借方",
            "发生额/支出",
            "交易金额/借方",
            "交易金额/支出",
            "借方发生额取",
            "借方发生额支",
            "支出借方",
            "debit",
            "expense",
        ],
        &["借方发生额出", "支取"],
    );

    check(
        FieldRole::Balance,
        &[
            "交易后余额",
            "账户余额",
            "帐户余额",
            "账面余额",
            "当前余额",
            "本次余额",
            "交易余额",
            "余额",
            "balance",
        ],
        &["联机余额", "结余", "活期余额"],
    );

    check(
        FieldRole::SelfAccount,
        &[
            "借记卡主账户账号",
            "主账户账号",
            "主账号",
            "活期主账号",
            "活期账号",
            "母账号",
            "本方账号",
            "本方账户",
            "本方账卡号",
            "本方",
            "交易账号",
            "客户账号",
            "本人账号",
            "被查询账号",
            "银行账号",
            "账号",
            "账卡号",
            "账号/卡号",
            "卡号/账号",
        ],
        &["主端账号", "调单账号", "公司账号", "账户"],
    );

    check(
        FieldRole::SelfCard,
        &[
            "交易卡号",
            "本方卡号",
            "银行卡号",
            "借记卡号",
            "借记卡卡号",
            "关联卡号",
            "本人卡号",
            "被查询卡号",
            "卡号",
        ],
        &["主端卡号", "调单卡号", "已调单卡号"],
    );

    check(
        FieldRole::SelfName,
        &[
            "本方户名",
            "本方名称",
            "本方姓名",
            "客户名称",
            "客户户名",
            "账户名称",
            "账户名",
            "户名",
            "被查询人",
            "被查询人姓名",
            "被查询人名称",
            "被查询客户",
            "持卡人",
            "持卡人姓名",
        ],
        &["开户名称", "开户人", "开户人姓名", "户主"],
    );

    check(
        FieldRole::CounterAccount,
        &[
            "对方账号",
            "对方帐号",
            "对方卡号",
            "对方账户",
            "对方账户号",
            "对方账户账号",
            "对方账卡号",
            "对方帐卡号",
            "对手账号",
            "对手帐号",
            "对手卡号",
            "对手账卡号",
            "交易对方账号",
            "交易对手账号",
            "交易对手账卡号",
            "对手",
            "对方",
            "对方信息/账号",
            "交易对方/账号",
            "对方账户信息/账号",
            "对手信息/账号",
            "对方信息/卡号",
            "交易对方/卡号",
            "收付方账号",
            "收/付方账号",
            "cptyacct",
            "cptyaccount",
        ],
        &["往来账号", "对手方账号"],
    );

    check(
        FieldRole::CounterName,
        &[
            "对方户名",
            "对方名称",
            "对方姓名",
            "对方账户名",
            "对方账户名称",
            "对手户名",
            "对手名称",
            "对手方名称",
            "交易对方户名",
            "交易对方名称",
            "交易对方",
            "交易对手",
            "交易对手名称",
            "对方信息/户名",
            "对方信息/名称",
            "交易对方/户名",
            "交易对方/名称",
            "对方账户信息/户名",
            "对手信息/户名",
            "收付方名称",
            "收/付方名称",
            "收付方户名",
            "收/付方户名",
            "cptyname",
        ],
        &["往来单位", "往来单位名称", "往来单位简称"],
    );

    check(
        FieldRole::CounterBank,
        &[
            "对方开户行",
            "对方行名",
            "对方银行",
            "对方开户机构",
            "对方开户网点",
            "对手开户行",
            "对手行名",
            "交易对方开户行",
            "对方信息/开户行",
            "交易对方/开户行",
        ],
        &["对方行号", "收付方开户行"],
    );

    check(
        FieldRole::PayerAccount,
        &[
            "付款方账号",
            "付款人账号",
            "付款账号",
            "付方账号",
            "付款人卡号",
            "付款卡号",
            "转出账号",
            "转出卡号",
            "出账账号",
            "借方账号",
            "汇款人账号",
            "付款方/账号",
            "付款人/账号",
            "付方/账号",
            "付款方信息/账号",
        ],
        &[],
    );

    check(
        FieldRole::PayerName,
        &[
            "付款方户名",
            "付款方名称",
            "付款人户名",
            "付款人名称",
            "付款户名",
            "付款人",
            "付款方",
            "付方户名",
            "付方名称",
            "转出户名",
            "转出方名称",
            "借方户名",
            "汇款人名称",
            "汇款人户名",
            "付款方/户名",
            "付款方/名称",
            "付款人/户名",
            "付方/户名",
            "付款方信息/户名",
        ],
        &[],
    );

    check(
        FieldRole::PayeeAccount,
        &[
            "收款方账号",
            "收款人账号",
            "收款账号",
            "收方账号",
            "收款人卡号",
            "收款卡号",
            "转入账号",
            "转入卡号",
            "入账账号",
            "贷方账号",
            "收款方/账号",
            "收款人/账号",
            "收方/账号",
            "收款方信息/账号",
        ],
        &[],
    );

    check(
        FieldRole::PayeeName,
        &[
            "收款方户名",
            "收款方名称",
            "收款人户名",
            "收款人名称",
            "收款户名",
            "收款人",
            "收款方",
            "收方户名",
            "收方名称",
            "转入户名",
            "转入方名称",
            "贷方户名",
            "收款方/户名",
            "收款方/名称",
            "收款人/户名",
            "收方/户名",
            "收款方信息/户名",
        ],
        &[],
    );

    check(
        FieldRole::BankRef,
        &[
            "银行参考号",
            "交易流水号",
            "流水号",
            "流水编号",
            "交易单号",
            "交易编号",
            "交易序号",
            "业务编号",
            "凭证号",
            "凭证编号",
            "参考号",
            "订单号",
            "交易订单号",
            "serialno",
        ],
        &["网银流水号", "核心流水号", "回单编号"],
    );

    check(
        FieldRole::Summary,
        &[
            "摘要",
            "交易摘要",
            "用途",
            "附言",
            "备注",
            "交易附言",
            "用途及附言",
            "摘要/附言",
            "交易说明",
            "说明",
            "remark",
        ],
        &["业务摘要", "交易用途", "客户附言"],
    );

    check(
        FieldRole::Currency,
        &[
            "币种",
            "交易币种",
            "货币",
            "货币种类",
            "货币代号",
            "currency",
        ],
        &["钞汇标志"],
    );

    hits
}

/// 识别对审计查证有高价值的扩展线索列（如交易渠道、扩充备注、商户名称、第三方订单号、IP/MAC、对方行名/行号、交易机构、柜员号等）。
/// 这些列不进入核心金额/方向计算，但会随原行完整保留到扩展线索与证据备注中，避免信息流失。
pub fn is_extra_clue_header(norm: &NormalizedHeader) -> bool {
    if blocked_header_reason(norm).is_some() {
        return false;
    }
    let keys = [norm.no_parens.as_str(), norm.compact.as_str()];
    keys.iter().any(|&k| {
        matches!(
            k,
            "扩充备注"
                | "扩展备注"
                | "交易渠道"
                | "交易渠道/方式"
                | "交易方式"
                | "业务类型"
                | "交易类型"
                | "渠道"
                | "第三方订单号"
                | "商户号"
                | "商户编号"
                | "商户名称"
                | "ip地址"
                | "ip"
                | "mac地址"
                | "mac"
                | "自助设备编号"
                | "终端号"
                | "终端编号"
                | "设备编号"
                | "交易机构号"
                | "交易机构名"
                | "交易机构名称"
                | "交易网点"
                | "柜员号"
                | "柜员"
                | "操作员"
                | "对方行名"
                | "对方行号"
                | "对方开户行"
                | "钞汇"
                | "钞汇标志"
                | "册号"
                | "笔号"
                | "存期"
                | "活期存款"
                | "账户类型"
                | "手续费"
                | "附言"
                | "用途"
                | "备注"
        )
    })
}

/// 识别收/付方向文本。返回 `Some(true)` 表示收款（入账），`Some(false)` 表示付款（出账），
/// `None` 表示无法判定（严禁瞎猜）。
pub fn parse_direction_text(raw: &str) -> Option<bool> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "收" | "入" | "进" | "存" | "贷" | "c" | "cr" | "in" | "credit" | "income" | "+"
    ) {
        return Some(true);
    }
    if matches!(
        lower.as_str(),
        "付" | "支" | "出" | "取" | "借" | "d" | "dr" | "out" | "debit" | "expense" | "-"
    ) {
        return Some(false);
    }
    let has_in = [
        "收入",
        "收款",
        "转入",
        "存入",
        "入账",
        "进账",
        "贷方",
        "贷记",
        "收方",
        "贷(",
        "贷（",
        "c(贷)",
        "c（贷）",
        "credit",
        "income",
    ]
    .iter()
    .any(|k| lower.contains(k));
    let has_out = [
        "支出",
        "付款",
        "转出",
        "支取",
        "取款",
        "出账",
        "付出",
        "借方",
        "借记",
        "付方",
        "借(",
        "借（",
        "d(借)",
        "d（借）",
        "debit",
        "expense",
    ]
    .iter()
    .any(|k| lower.contains(k));
    match (has_in, has_out) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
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
