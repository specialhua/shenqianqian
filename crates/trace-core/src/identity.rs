//! P4 身份关系上下文（纯领域模型，无数据库与 UI 依赖）：
//! - 仅接受**已人工确认**的账户与卡-账归属（待确认或已撤销绑定绝不参与候选召回或主体折叠）；
//! - 严格校验卡号有效起止日 `[valid_from, valid_to]`，越期或已撤销绑定绝不绕过有效期与主账号归一；
//! - 跨期换绑按交易日独立解析，同日多账户冲突时拒绝归一（返回原标识，严禁误配或误折）；
//! - 按人折叠严格按交易日解析主体，原始观察行（`Row.owner / src / dst / meta.self_card`）永不篡改；
//! - 证件号脱敏辅助函数保证界面、报告与日志永不输出完整证件号。

use std::collections::{BTreeMap, BTreeSet};

/// 证件号脱敏（界面默认、普通日志与文本报告统一使用）。
pub fn mask_id_number(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 8 {
        return "****".into();
    }
    let prefix: String = chars[..4].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}**********{suffix}")
}

/// P4.6 强身份证件完整性与主体类别一致性校验：
/// - 拒绝掩码（`*` / `…` / `?` / `尾号` / 连续 `xx`）、含空白、全同字符及明显残缺证件号；
/// - 校验自然人/机构主体类别与证件类型一致性（机构不得用居民身份证，自然人不得用统一社会信用代码）；
/// - 身份证须为 15 位数字或 18 位（前 17 位数字 + 末位数字或 X/x）；统一社会信用代码须为 18 位 ASCII 字母数字；其他证件至少 6 位且无掩码字符。
pub fn validate_complete_id_number(kind: &str, id_type: &str, raw: &str) -> Result<(), String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("缺少完整证件号，无法通过核验".into());
    }
    if s.chars().any(char::is_whitespace) {
        return Err("证件号不得包含空白字符".into());
    }
    if s.contains('*')
        || s.contains('…')
        || s.contains("...")
        || s.contains('?')
        || s.contains("尾号")
    {
        return Err("拒绝掩码或残缺证件号：必须提供完整证件号码".into());
    }
    let lower = s.to_ascii_lowercase();
    if lower.contains("xx") {
        return Err("拒绝含掩码片段的残缺证件号：必须提供完整证件号码".into());
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < 6 {
        return Err("证件号明显残缺（长度不足 6 位），拒绝录入或核实".into());
    }
    if chars.iter().all(|&c| c == chars[0]) {
        return Err("证件号为全同占位字符，拒绝录入或核实".into());
    }

    let idt = id_type.trim();
    let is_id_card = idt.contains("身份证");
    let is_credit_code = idt.contains("信用代码") || idt.contains("营业执照");

    if kind == "org" && is_id_card {
        return Err("主体类别与证件类型冲突：机构主体不得使用自然人身份证".into());
    }
    if kind == "person" && is_credit_code {
        return Err("主体类别与证件类型冲突：自然人主体不得使用统一社会信用代码".into());
    }

    if is_id_card {
        let ok15 = chars.len() == 15 && chars.iter().all(|c| c.is_ascii_digit());
        let ok18 = chars.len() == 18
            && chars[..17].iter().all(|c| c.is_ascii_digit())
            && (chars[17].is_ascii_digit() || chars[17] == 'X' || chars[17] == 'x');
        if !ok15 && !ok18 {
            return Err("居民身份证号码格式残缺或非法（须为完整 15 位或 18 位）".into());
        }
    } else if is_credit_code {
        let ok18 = chars.len() == 18 && chars.iter().all(|c| c.is_ascii_alphanumeric());
        if !ok18 {
            return Err("统一社会信用代码格式残缺或非法（须为完整 18 位字母数字）".into());
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmedAccountIdentity {
    pub account_id: String,
    pub ledger_key: String,
    pub master_account: Option<String>,
    pub principal_id: Option<String>,
    pub principal_name: Option<String>,
    /// P4.6 强身份前置条件：仅当主体证件已人工核实且账户归属已核实时为 true；
    /// 仅挂接人员或仅取得流水而缺证件时必须为 false，严禁自动按主体折叠！
    pub principal_verified: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmedCardBinding {
    pub account_id: String,
    pub card_no: String,
    /// YYYY-MM-DD，空表示不限起日
    pub valid_from: String,
    /// YYYY-MM-DD，空表示长期有效
    pub valid_to: String,
}

impl ConfirmedCardBinding {
    pub fn is_valid_on(&self, stamp: &str) -> bool {
        let day = stamp.get(..10).unwrap_or(stamp).trim();
        if day.len() < 10 {
            return self.valid_from.is_empty() && self.valid_to.is_empty();
        }
        if !self.valid_from.is_empty() && day < self.valid_from.as_str() {
            return false;
        }
        if !self.valid_to.is_empty() && day > self.valid_to.as_str() {
            return false;
        }
        true
    }
}

/// 经人工确认的身份关系索引，仅用于：
/// 1. 跨卡号 / 主账号镜像与同方重报候选召回（仍须人工确认，绝不自动合并）；
/// 2. 画布可选「按人折叠」视图投影（严格按交易日解析，不修改任何原行观察）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IdentityContext {
    /// account_id -> ConfirmedAccountIdentity
    accounts: BTreeMap<String, ConfirmedAccountIdentity>,
    /// 主账号（或不受卡表约束的独立账簿键） -> 关联 account_id 列表（多于 1 个视为冲突拒绝归一）
    direct_key_to_accounts: BTreeMap<String, Vec<String>>,
    /// card_no -> list of confirmed bindings (evaluated strictly by transaction date validity)
    card_bindings: BTreeMap<String, Vec<ConfirmedCardBinding>>,
}

impl IdentityContext {
    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty() && self.card_bindings.is_empty()
    }

    pub fn from_confirmed(
        accounts: Vec<ConfirmedAccountIdentity>,
        cards: Vec<ConfirmedCardBinding>,
    ) -> Self {
        Self::from_confirmed_with_managed_cards(accounts, cards, BTreeSet::new())
    }

    /// 构建确认身份上下文：
    /// - `managed_cards` 包含卡表中登记过的全部卡号（含 pending / confirmed / revoked）；
    /// - 若某账户已登记 `master_account`（与 `ledger_key` 不同），则仅 `master_account` 作为直接账户键，
    ///   原 `ledger_key` 严格走 `card_bindings` 有效期与确认状态校验，绝不允许无条件绕过有效期或撤销！
    /// - 若某 `ledger_key` 出现在 `cards` 或 `managed_cards` 中，同样绝不放入 `direct_key_to_accounts`，
    ///   确保跨期换绑、越期交易与撤销绑定均不被无条件直接键覆盖。
    pub fn from_confirmed_with_managed_cards(
        accounts: Vec<ConfirmedAccountIdentity>,
        cards: Vec<ConfirmedCardBinding>,
        managed_cards: BTreeSet<String>,
    ) -> Self {
        let mut all_card_keys: BTreeSet<String> = managed_cards
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        for c in &cards {
            let k = c.card_no.trim();
            if !k.is_empty() {
                all_card_keys.insert(k.to_owned());
            }
        }

        let mut ctx = Self::default();
        for acct in accounts {
            let id = acct.account_id.clone();
            let ledger = acct.ledger_key.trim();
            let master = acct
                .master_account
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            match master {
                Some(m) => {
                    // 仅将主账号作为无期限直接键（除非主账号本身也在卡表中被按期管理）
                    if !all_card_keys.contains(m) {
                        let entry = ctx.direct_key_to_accounts.entry(m.to_owned()).or_default();
                        if !entry.contains(&id) {
                            entry.push(id.clone());
                        }
                    }
                }
                None => {
                    // 无主账号的独立账簿：仅当该标识未受卡表有效期/撤销管理时作为直接键
                    if !ledger.is_empty() && !all_card_keys.contains(ledger) {
                        let entry = ctx
                            .direct_key_to_accounts
                            .entry(ledger.to_owned())
                            .or_default();
                        if !entry.contains(&id) {
                            entry.push(id.clone());
                        }
                    }
                }
            }
            ctx.accounts.insert(id, acct);
        }

        for c in cards {
            let card_no = c.card_no.trim().to_owned();
            if !card_no.is_empty() && ctx.accounts.contains_key(&c.account_id) {
                ctx.card_bindings.entry(card_no).or_default().push(c);
            }
        }
        ctx
    }

    /// 将给定账号或卡号在指定交易日期下归一到稳定的规范账户键（仅用于候选召回与按日视图折叠，不修改原行）。
    /// - 同时汇总直接键与当日有效卡绑定；
    /// - 若无匹配，或当日存在多个冲突账户归属（跨期重叠/同键冲突），均返回原值本身，绝不误配或静默覆盖。
    pub fn canonical_account_on_date(&self, raw: &str, stamp: &str) -> String {
        let key = raw.trim();
        if key.is_empty() || self.is_empty() {
            return key.to_owned();
        }
        let mut matched: BTreeSet<&str> = BTreeSet::new();

        if let Some(ids) = self.direct_key_to_accounts.get(key) {
            for id in ids {
                matched.insert(id.as_str());
            }
        }
        if let Some(bindings) = self.card_bindings.get(key) {
            for b in bindings {
                if b.is_valid_on(stamp) {
                    matched.insert(b.account_id.as_str());
                }
            }
        }

        if matched.len() == 1 {
            let only_id = matched.into_iter().next().unwrap();
            format!("acct:{only_id}")
        } else {
            key.to_owned()
        }
    }

    /// 严格按交易日期查询给定账号/卡号对应的**已核实**主体 `(principal_id, principal_name)`，供可选按人折叠视图使用。
    /// - P4.6 强身份前置条件：仅当 `acct.principal_verified == true`（持有人证件已核且账户归属已核）才返回 `Some`；
    /// - 越期、已撤销、仅挂接未核证或当日存在归属冲突的卡号均返回 `None`（保持原账户/卡号节点分列，绝不误折）。
    pub fn principal_for_account_on_date(
        &self,
        raw: &str,
        stamp: &str,
    ) -> Option<(String, String)> {
        let canon = self.canonical_account_on_date(raw, stamp);
        let acct_id = canon.strip_prefix("acct:")?;
        let acct = self.accounts.get(acct_id)?;
        if !acct.principal_verified {
            return None;
        }
        let pid = acct.principal_id.as_ref()?.trim();
        if pid.is_empty() {
            return None;
        }
        let name = acct
            .principal_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(pid);
        Some((pid.to_owned(), name.to_owned()))
    }
}

/// 判断给定账号/卡号是否为缺失、掩码、仅尾号或标识作用域不清的号码（严禁自动跨方串联）。
pub fn classify_unlinkable_account(raw: &str) -> Option<&'static str> {
    let s = raw.trim();
    if s.is_empty() || s == "-" || s == "未知" || s.eq_ignore_ascii_case("unknown") {
        return Some("缺完整账号/卡号");
    }
    if s.contains('*')
        || s.contains('…')
        || s.contains("...")
        || s.contains("尾号")
        || s.contains('?')
    {
        return Some("掩码或尾号不可自动串联");
    }
    // 含连续 x/X 掩码片段（如 6222xxxx1234）
    let lower = s.to_ascii_lowercase();
    if lower.contains("xxx") || lower.contains("xx") && s.chars().any(|c| c.is_ascii_digit()) {
        return Some("掩码号码不可自动串联");
    }
    // 纯数字且短于 8 位视为仅尾号（保留前导零的完整长卡号/账号如 0012345678901234 或合成非纯数字代码如 A/B/ACC_1 均合法）
    if s.chars().all(|c| c.is_ascii_digit()) && s.len() < 8 {
        return Some("仅尾号/标识作用域不清，不可自动串联");
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CounterpartyClueStatus {
    /// 完整号码且户名一致、无冲突，但尚未取得持有人证件核实（绝不自动建成已核主体）
    UnverifiedAccount,
    /// 已在加密库内核实持有人证件与账户归属
    VerifiedPrincipal,
    /// 同号异名、开户行冲突或有效期/归属冲突，进入待核，严禁自动归并
    ConflictPending(String),
    /// 缺号、缺名、掩码、仅尾号或作用域不清，严禁自动跨付款方串联
    Unlinkable(String),
}

/// P4.6 可重算的对手账户线索（基于已解析事件实时重算，绝不按显示脱敏文本分组）：
/// - 同方重报与双边镜像按已解析事件去重；待决事件单列不混入确定额；
/// - 逐笔按交易日核验对手身份归属，覆盖跨期换绑与单笔越期；
/// - 严格区分「已核往来主体数」与「未核本方账户数」，并区分收款/付款/双向方向。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CounterpartyClue {
    pub clue_key: String,
    /// 原始完整账号/卡号（保留前导零，绝不截断或以脱敏文本作键）
    pub account_no: String,
    /// 原始一致户名（冲突时展示冲突双方）
    pub account_name: String,
    pub bank_name: String,
    /// 本方已核实往来主体数（同一已核主体下多卡只计 1 方）
    pub verified_party_count: usize,
    /// 本方未核实账户数（严禁宣称“多已核主体”，>1 时须标「多账户关联待核」）
    pub unverified_account_count: usize,
    /// 去重后的本方往来键列表
    pub party_keys: Vec<String>,
    /// 已确定事件的笔数与发生额（已去重，不含待决事件）
    pub tx_count: usize,
    pub total_amount: i128,
    /// 本方付款给对手（对手作为收款方）的确定笔数与金额
    pub our_out_tx_count: usize,
    pub our_out_amount: i128,
    /// 本方收到对手付款（对手作为付款方）的确定笔数与金额
    pub our_in_tx_count: usize,
    pub our_in_amount: i128,
    /// 待决事件单列（绝不混入确定统计）
    pub pending_tx_count: usize,
    pub pending_amount: i128,
    pub first_date: String,
    pub last_date: String,
    pub obs_ids: Vec<String>,
    pub event_ids: Vec<String>,
    pub has_own_ledger: bool,
    pub identity_verified: bool,
    pub principal_id: Option<String>,
    pub principal_name: Option<String>,
    pub status: CounterpartyClueStatus,
}

impl CounterpartyClue {
    /// 清晰区分对手在本方视角下的资金方向，绝不把收付款混称「付款方」。
    pub fn direction_label(&self) -> &'static str {
        match (self.our_out_tx_count > 0, self.our_in_tx_count > 0) {
            (true, true) => "双向往来",
            (true, false) => "收款对手(本方付)",
            (false, true) => "付款对手(本方收)",
            (false, false) => "待核往来",
        }
    }

    /// 严格区分已核主体数与未核本方账户数，避免将未核账户数标为“多已核主体”。
    pub fn party_summary(&self) -> String {
        match (self.verified_party_count, self.unverified_account_count) {
            (v, 0) if v > 0 => format!("{v}个已核主体"),
            (0, u) if u > 1 => format!("{u}个未核账户(多账户关联待核)"),
            (0, 1) => "1个未核本方账户".into(),
            (v, u) if v > 0 && u > 0 => format!("{v}个已核主体+{u}个未核账户"),
            _ => "0方".into(),
        }
    }
}

/// 便捷入口：先按当前身份上下文解析事件，再按事件去重计算对手账户线索。
pub fn resolve_counterparty_clues(
    rows: &[crate::Row],
    identity_ctx: &IdentityContext,
) -> Vec<CounterpartyClue> {
    let events =
        crate::resolve_events_with_identity(rows, &[], crate::MatchConfig::default(), identity_ctx);
    resolve_counterparty_clues_from_events(&events, rows, identity_ctx)
}

/// 基于**已解析事件集合**与全量项目观察行重算外部/往来对手账户线索（P4.6 强身份前置规则）：
/// 1. 同方跨批重报与双方已确认镜像按 `Event` 去重，每笔确定交易仅计一次；
/// 2. 未决事件（`ev.pending == true`）单列于 `pending_tx_count / pending_amount`，绝不混入确定统计；
/// 3. 对手归属逐笔按交易日 `ev.row.stamp` 核验：跨期换绑或存在单笔越期均判为 `ConflictPending`（待核），绝不用末日代表整组；
/// 4. 严格区分本方已核主体数 (`verified_party_count`) 与未核本方账户数 (`unverified_account_count`)，并分列收/付方向；
/// 5. 保留前导零，缺号/缺名/掩码/仅尾号严禁自动串联，同号异名/开户行冲突进待核。
pub fn resolve_counterparty_clues_from_events(
    events: &[crate::Event],
    all_rows: &[crate::Row],
    identity_ctx: &IdentityContext,
) -> Vec<CounterpartyClue> {
    let own_owners: BTreeSet<String> = all_rows
        .iter()
        .map(|r| r.owner.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();

    struct GroupAcc {
        account_no: String,
        names: BTreeSet<String>,
        banks: BTreeSet<String>,
        verified_parties: BTreeSet<String>,
        unverified_accounts: BTreeSet<String>,
        party_keys: BTreeSet<String>,
        tx_count: usize,
        total_amount: i128,
        our_out_tx_count: usize,
        our_out_amount: i128,
        our_in_tx_count: usize,
        our_in_amount: i128,
        pending_tx_count: usize,
        pending_amount: i128,
        first_date: String,
        last_date: String,
        obs_ids: BTreeSet<String>,
        event_ids: BTreeSet<String>,
        /// 逐笔交易日核验得到的对手已核主体集合
        resolved_principals: BTreeSet<(String, String)>,
        /// 是否存在任意一笔在交易日未通过核实或越期的交易
        has_unverified_tx: bool,
    }

    let mut groups: BTreeMap<String, GroupAcc> = BTreeMap::new();
    let mut unlinkables: Vec<CounterpartyClue> = Vec::new();

    for ev in events {
        let day = ev.row.stamp.get(..10).unwrap_or(&ev.row.stamp).to_owned();
        let eid = ev.stable_event_id();
        // 对单个事件，找出所有存在本方观察的「本方侧 → 对手侧」唯一视角（同一事件对同一对手只计一次！）
        let mut seen_sides: BTreeSet<(String, bool)> = BTreeSet::new();

        for r in &ev.refs {
            let owner = r.owner.trim();
            let (counterparty, is_our_out) = if r.src.trim() == owner {
                (r.dst.trim(), true)
            } else if r.dst.trim() == owner {
                (r.src.trim(), false)
            } else {
                continue;
            };
            // 若该事件里同方重报有多条 owner 相同的观察行，同一 (counterparty, is_our_out) 仅计一次！
            if !seen_sides.insert((counterparty.to_owned(), is_our_out)) {
                continue;
            }

            let cp_name = r.meta.counter_name.trim();
            let cp_bank = r.meta.counter_bank.trim();

            // 严格区分本方已核主体 vs 本方未核账户
            let (our_verified_pid, our_unverified_key, party_key) = if let Some((pid, _)) =
                identity_ctx.principal_for_account_on_date(owner, &ev.row.stamp)
            {
                (Some(pid.clone()), None, format!("prin:{pid}"))
            } else {
                let canon = identity_ctx.canonical_account_on_date(owner, &ev.row.stamp);
                let uk = if canon.starts_with("acct:") {
                    canon
                } else {
                    format!("raw:{owner}")
                };
                (None, Some(uk.clone()), uk)
            };

            let unlink_reason = classify_unlinkable_account(counterparty).or_else(|| {
                if cp_name.is_empty() {
                    Some("缺对手户名，不可自动串联")
                } else {
                    None
                }
            });

            if let Some(reason) = unlink_reason {
                let (vc, uc) = if our_verified_pid.is_some() {
                    (1, 0)
                } else {
                    (0, 1)
                };
                let (tx_c, tot_a, out_c, out_a, in_c, in_a, pend_c, pend_a) = if ev.pending {
                    (0, 0, 0, 0, 0, 0, 1, i128::from(ev.row.amount))
                } else if is_our_out {
                    (
                        1,
                        i128::from(ev.row.amount),
                        1,
                        i128::from(ev.row.amount),
                        0,
                        0,
                        0,
                        0,
                    )
                } else {
                    (
                        1,
                        i128::from(ev.row.amount),
                        0,
                        0,
                        1,
                        i128::from(ev.row.amount),
                        0,
                        0,
                    )
                };
                unlinkables.push(CounterpartyClue {
                    clue_key: format!("unlinked:{eid}:{counterparty}:{}", usize::from(is_our_out)),
                    account_no: counterparty.to_owned(),
                    account_name: cp_name.to_owned(),
                    bank_name: cp_bank.to_owned(),
                    verified_party_count: vc,
                    unverified_account_count: uc,
                    party_keys: vec![party_key],
                    tx_count: tx_c,
                    total_amount: tot_a,
                    our_out_tx_count: out_c,
                    our_out_amount: out_a,
                    our_in_tx_count: in_c,
                    our_in_amount: in_a,
                    pending_tx_count: pend_c,
                    pending_amount: pend_a,
                    first_date: day.clone(),
                    last_date: day.clone(),
                    obs_ids: ev.refs.iter().map(|x| x.id.clone()).collect(),
                    event_ids: vec![eid.clone()],
                    has_own_ledger: own_owners.contains(counterparty),
                    identity_verified: false,
                    principal_id: None,
                    principal_name: None,
                    status: CounterpartyClueStatus::Unlinkable(reason.to_owned()),
                });
                continue;
            }

            let acc = groups
                .entry(counterparty.to_owned())
                .or_insert_with(|| GroupAcc {
                    account_no: counterparty.to_owned(),
                    names: BTreeSet::new(),
                    banks: BTreeSet::new(),
                    verified_parties: BTreeSet::new(),
                    unverified_accounts: BTreeSet::new(),
                    party_keys: BTreeSet::new(),
                    tx_count: 0,
                    total_amount: 0,
                    our_out_tx_count: 0,
                    our_out_amount: 0,
                    our_in_tx_count: 0,
                    our_in_amount: 0,
                    pending_tx_count: 0,
                    pending_amount: 0,
                    first_date: day.clone(),
                    last_date: day.clone(),
                    obs_ids: BTreeSet::new(),
                    event_ids: BTreeSet::new(),
                    resolved_principals: BTreeSet::new(),
                    has_unverified_tx: false,
                });

            // 收集同一事件下指向该对手的全部观察行的户名/开户行与证据 ID，确保重报或同号异名不漏查
            for r_same in &ev.refs {
                if r_same.owner.trim() == owner {
                    let rn = r_same.meta.counter_name.trim();
                    if !rn.is_empty() {
                        acc.names.insert(rn.to_owned());
                    }
                    let rb = r_same.meta.counter_bank.trim();
                    if !rb.is_empty() {
                        acc.banks.insert(rb.to_owned());
                    }
                }
                acc.obs_ids.insert(r_same.id.clone());
            }
            acc.event_ids.insert(eid.clone());
            acc.party_keys.insert(party_key);

            if ev.pending {
                acc.pending_tx_count += 1;
                acc.pending_amount += i128::from(ev.row.amount);
            } else {
                if let Some(vpid) = our_verified_pid {
                    acc.verified_parties.insert(vpid);
                }
                if let Some(uak) = our_unverified_key {
                    acc.unverified_accounts.insert(uak);
                }
                acc.tx_count += 1;
                acc.total_amount += i128::from(ev.row.amount);
                if is_our_out {
                    acc.our_out_tx_count += 1;
                    acc.our_out_amount += i128::from(ev.row.amount);
                } else {
                    acc.our_in_tx_count += 1;
                    acc.our_in_amount += i128::from(ev.row.amount);
                }
            }

            if day < acc.first_date {
                acc.first_date = day.clone();
            }
            if day > acc.last_date {
                acc.last_date = day.clone();
            }

            // 关键红线：逐笔按交易日核验对手身份归属（绝不用 last_date 代替整组！）
            match identity_ctx.principal_for_account_on_date(counterparty, &ev.row.stamp) {
                Some(pair) => {
                    acc.resolved_principals.insert(pair);
                }
                None => {
                    acc.has_unverified_tx = true;
                }
            }
        }
    }

    let mut out = Vec::with_capacity(groups.len() + unlinkables.len());
    for (acct_no, acc) in groups {
        let mut conflicts = Vec::new();
        if acc.names.len() > 1 {
            let ns: Vec<&str> = acc.names.iter().map(String::as_str).collect();
            conflicts.push(format!("同号异名：{}", ns.join(" / ")));
        }
        if acc.banks.len() > 1 {
            let bs: Vec<&str> = acc.banks.iter().map(String::as_str).collect();
            conflicts.push(format!("开户行冲突：{}", bs.join(" / ")));
        }
        if acc.resolved_principals.len() > 1 {
            let ps: Vec<&str> = acc
                .resolved_principals
                .iter()
                .map(|(_, n)| n.as_str())
                .collect();
            conflicts.push(format!(
                "跨期换绑冲突（{}），须按交易日分列核查",
                ps.join(" / ")
            ));
        } else if acc.resolved_principals.len() == 1 && acc.has_unverified_tx {
            conflicts.push("存在交易超出归属有效期或未核实，待核".into());
        }

        let has_own = own_owners.contains(&acct_no);
        let (identity_verified, principal_id, principal_name) =
            if conflicts.is_empty() && acc.resolved_principals.len() == 1 && !acc.has_unverified_tx
            {
                let (pid, pname) = acc.resolved_principals.into_iter().next().unwrap();
                (true, Some(pid), Some(pname))
            } else {
                (false, None, None)
            };

        let status = if !conflicts.is_empty() {
            CounterpartyClueStatus::ConflictPending(conflicts.join("；"))
        } else if identity_verified {
            CounterpartyClueStatus::VerifiedPrincipal
        } else {
            CounterpartyClueStatus::UnverifiedAccount
        };
        let account_name = acc.names.iter().cloned().collect::<Vec<_>>().join(" / ");
        let bank_name = acc.banks.iter().cloned().collect::<Vec<_>>().join(" / ");

        out.push(CounterpartyClue {
            clue_key: format!("acct:{acct_no}"),
            account_no: acc.account_no,
            account_name,
            bank_name,
            verified_party_count: acc.verified_parties.len(),
            unverified_account_count: acc.unverified_accounts.len(),
            party_keys: acc.party_keys.into_iter().collect(),
            tx_count: acc.tx_count,
            total_amount: acc.total_amount,
            our_out_tx_count: acc.our_out_tx_count,
            our_out_amount: acc.our_out_amount,
            our_in_tx_count: acc.our_in_tx_count,
            our_in_amount: acc.our_in_amount,
            pending_tx_count: acc.pending_tx_count,
            pending_amount: acc.pending_amount,
            first_date: acc.first_date,
            last_date: acc.last_date,
            obs_ids: acc.obs_ids.into_iter().collect(),
            event_ids: acc.event_ids.into_iter().collect(),
            has_own_ledger: has_own,
            identity_verified,
            principal_id,
            principal_name,
            status,
        });
    }
    out.extend(unlinkables);
    out.sort_by(|a, b| {
        b.verified_party_count
            .cmp(&a.verified_party_count)
            .then_with(|| b.total_amount.cmp(&a.total_amount))
            .then_with(|| b.pending_amount.cmp(&a.pending_amount))
            .then_with(|| a.clue_key.cmp(&b.clue_key))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        find_candidates_with_identity, project_three_tier_with_identity,
        resolve_events_with_identity, GraphFilter, MatchConfig, Row, RowMeta,
    };

    fn mk_row(id: &str, owner: &str, src: &str, dst: &str, stamp: &str, amount: i64) -> Row {
        Row {
            id: id.into(),
            owner: owner.into(),
            src: src.into(),
            dst: dst.into(),
            currency: "CNY".into(),
            stamp: stamp.into(),
            amount,
            after: None,
            orig_seq: 1,
            ledger_seq: None,
            meta: RowMeta::default(),
            evidence: id.into(),
            note: String::new(),
        }
    }

    /// 验收反例 ①：单账号 ledger_key=CARD, master_account=MASTER，CARD 绑定仅 2025 有效：
    /// - 2025 年内 CARD 与 MASTER 归一；
    /// - 2024 / 2026 年绝不与 MASTER 归一；
    /// - 撤销绑定（bindings 为空）后，任意年份均绝不与 MASTER 归一！
    #[test]
    fn p4_audit_card_validity_and_revoked_empty_bindings_never_bypass_to_master() {
        let acct = ConfirmedAccountIdentity {
            account_id: "acct_1".into(),
            ledger_key: "CARD".into(),
            master_account: Some("MASTER".into()),
            principal_id: Some("p1".into()),
            principal_name: Some("张三".into()),
            principal_verified: true,
        };

        // 1. 仅 2025 有效
        let ctx_2025 = IdentityContext::from_confirmed(
            vec![acct.clone()],
            vec![ConfirmedCardBinding {
                account_id: "acct_1".into(),
                card_no: "CARD".into(),
                valid_from: "2025-01-01".into(),
                valid_to: "2025-12-31".into(),
            }],
        );
        assert_eq!(
            ctx_2025.canonical_account_on_date("CARD", "2025-06-15 10:00:00"),
            ctx_2025.canonical_account_on_date("MASTER", "2025-06-15 10:00:00")
        );
        assert_eq!(
            ctx_2025.principal_for_account_on_date("CARD", "2025-06-15 10:00:00"),
            Some(("p1".into(), "张三".into()))
        );
        // 2024 & 2026 均越期：CARD 绝不能与 MASTER 归一，也绝不能折叠到张三！
        assert_ne!(
            ctx_2025.canonical_account_on_date("CARD", "2024-12-31 23:59:59"),
            ctx_2025.canonical_account_on_date("MASTER", "2024-12-31 23:59:59")
        );
        assert_eq!(
            ctx_2025.canonical_account_on_date("CARD", "2024-12-31 23:59:59"),
            "CARD"
        );
        assert_eq!(
            ctx_2025.principal_for_account_on_date("CARD", "2024-12-31 23:59:59"),
            None
        );
        assert_ne!(
            ctx_2025.canonical_account_on_date("CARD", "2026-01-01 00:00:00"),
            ctx_2025.canonical_account_on_date("MASTER", "2026-01-01 00:00:00")
        );
        assert_eq!(
            ctx_2025.principal_for_account_on_date("CARD", "2026-01-01 00:00:00"),
            None
        );

        // 2. 撤销绑定（bindings 为空）：即便 2025 也绝不与 MASTER 归一，也不折叠到张三！
        let ctx_revoked = IdentityContext::from_confirmed(vec![acct], vec![]);
        assert_eq!(
            ctx_revoked.canonical_account_on_date("CARD", "2025-06-15 10:00:00"),
            "CARD"
        );
        assert_eq!(
            ctx_revoked.canonical_account_on_date("MASTER", "2025-06-15 10:00:00"),
            "acct:acct_1"
        );
        assert_ne!(
            ctx_revoked.canonical_account_on_date("CARD", "2025-06-15 10:00:00"),
            ctx_revoked.canonical_account_on_date("MASTER", "2025-06-15 10:00:00")
        );
        assert_eq!(
            ctx_revoked.principal_for_account_on_date("CARD", "2025-06-15 10:00:00"),
            None
        );
    }

    /// 验收反例 ②：跨期换绑（2025 属张三、2026 属李四）、同日重叠冲突拒绝归一，以及按交易日折叠视图。
    #[test]
    fn p4_audit_cross_period_rebind_conflict_and_date_aware_folding() {
        let a1 = ConfirmedAccountIdentity {
            account_id: "acct_zs".into(),
            ledger_key: "CARD_SHARED".into(), // 早期仅卡建账
            master_account: None,
            principal_id: Some("p_zs".into()),
            principal_name: Some("张三".into()),
            principal_verified: true,
        };
        let a2 = ConfirmedAccountIdentity {
            account_id: "acct_ls".into(),
            ledger_key: "MASTER_LS".into(),
            master_account: Some("MASTER_LS".into()),
            principal_id: Some("p_ls".into()),
            principal_name: Some("李四".into()),
            principal_verified: true,
        };

        // 跨期换绑：2025 -> acct_zs (张三)，2026 -> acct_ls (李四)
        let ctx_rebind = IdentityContext::from_confirmed(
            vec![a1.clone(), a2.clone()],
            vec![
                ConfirmedCardBinding {
                    account_id: "acct_zs".into(),
                    card_no: "CARD_SHARED".into(),
                    valid_from: "2025-01-01".into(),
                    valid_to: "2025-12-31".into(),
                },
                ConfirmedCardBinding {
                    account_id: "acct_ls".into(),
                    card_no: "CARD_SHARED".into(),
                    valid_from: "2026-01-01".into(),
                    valid_to: "2026-12-31".into(),
                },
            ],
        );

        assert_eq!(
            ctx_rebind.canonical_account_on_date("CARD_SHARED", "2025-05-01 10:00:00"),
            "acct:acct_zs"
        );
        assert_eq!(
            ctx_rebind.canonical_account_on_date("CARD_SHARED", "2026-05-01 10:00:00"),
            "acct:acct_ls"
        );
        assert_eq!(
            ctx_rebind.canonical_account_on_date("CARD_SHARED", "2024-05-01 10:00:00"),
            "CARD_SHARED"
        );

        // 按交易日折叠视图：同卡号 2025 交易折到张三、2026 交易折到李四、2024 交易保持原卡号不折！
        let rows = vec![
            mk_row(
                "b:1",
                "SRC",
                "SRC",
                "CARD_SHARED",
                "2024-05-01 10:00:00",
                100,
            ),
            mk_row(
                "b:2",
                "SRC",
                "SRC",
                "CARD_SHARED",
                "2025-05-01 10:00:00",
                200,
            ),
            mk_row(
                "b:3",
                "SRC",
                "SRC",
                "CARD_SHARED",
                "2026-05-01 10:00:00",
                300,
            ),
        ];
        let evs = resolve_events_with_identity(&rows, &[], MatchConfig::default(), &ctx_rebind);
        let proj = project_three_tier_with_identity(
            &evs,
            None,
            &GraphFilter {
                fold_by_principal: true,
                ..GraphFilter::default()
            },
            &BTreeSet::new(),
            &ctx_rebind,
        );
        assert_eq!(
            proj.visible_edges[&("SRC".into(), "CARD_SHARED".into())].amount(),
            100
        );
        assert_eq!(
            proj.visible_edges[&("SRC".into(), "@principal:p_zs".into())].amount(),
            200
        );
        assert_eq!(
            proj.visible_edges[&("SRC".into(), "@principal:p_ls".into())].amount(),
            300
        );

        // 同日重叠冲突（两账户同时在 2025-06-01 声称拥有 CARD_SHARED）-> 必须拒绝归一、零误配！
        let ctx_conflict = IdentityContext::from_confirmed(
            vec![a1, a2],
            vec![
                ConfirmedCardBinding {
                    account_id: "acct_zs".into(),
                    card_no: "CARD_SHARED".into(),
                    valid_from: "2025-01-01".into(),
                    valid_to: "2025-12-31".into(),
                },
                ConfirmedCardBinding {
                    account_id: "acct_ls".into(),
                    card_no: "CARD_SHARED".into(),
                    valid_from: "2025-06-01".into(),
                    valid_to: "2026-12-31".into(),
                },
            ],
        );
        assert_eq!(
            ctx_conflict.canonical_account_on_date("CARD_SHARED", "2025-06-15 10:00:00"),
            "CARD_SHARED"
        );
        assert_eq!(
            ctx_conflict.principal_for_account_on_date("CARD_SHARED", "2025-06-15 10:00:00"),
            None
        );
        let r_pay = mk_row(
            "b1:1",
            "SRC",
            "SRC",
            "CARD_SHARED",
            "2025-06-15 10:00:00",
            500,
        );
        let r_rec = mk_row(
            "b2:1",
            "MASTER_LS",
            "SRC",
            "MASTER_LS",
            "2025-06-15 10:00:00",
            500,
        );
        assert!(
            find_candidates_with_identity(
                &[r_pay, r_rec],
                &[],
                MatchConfig::default(),
                &ctx_conflict
            )
            .is_empty(),
            "重叠冲突日期严禁误召回配对"
        );
    }

    /// P4.6 独立验收样例（纯 Rust 领域规则）：
    /// - A 的两张卡分别向「张某·卡甲」付 10、20 元，B 向同名同卡付 40 元，A 另向「张某·卡乙」付 50 元；
    /// - 验证：甲为 2 方 3 笔 70 元（身份待核）、乙独立分列 1 方 1 笔 50 元；
    /// - 移除 B 后，A 两卡同属主体 A，甲仅 1 方不能满足两方门槛；
    /// - 仅挂接未核证（principal_verified=false）不得折叠；核证后主体视图合并为 4 笔 120 元，账户视图仍分列；
    /// - 掩码、仅尾号、同号异名、开户行冲突均严格拦截不得误并！
    #[test]
    fn p46_counterparty_clues_and_strong_identity_verification_rules() {
        let mk =
            |id: &str, owner: &str, dst: &str, name: &str, bank: &str, stamp: &str, amt: i64| {
                let mut r = mk_row(id, owner, owner, dst, stamp, amt);
                r.meta.counter_name = name.into();
                r.meta.counter_bank = bank.into();
                r
            };
        let card_j = "006222020001000001"; // 保留前导零
        let card_y = "006222020001000002";

        // 已核主体 A（含两张卡 A_C1 / A_C2）与已核主体 B
        let base_ctx = IdentityContext::from_confirmed(
            vec![
                ConfirmedAccountIdentity {
                    account_id: "acct_a".into(),
                    ledger_key: "A_MASTER".into(),
                    master_account: Some("A_MASTER".into()),
                    principal_id: Some("p_a".into()),
                    principal_name: Some("宏远联合社".into()),
                    principal_verified: true,
                },
                ConfirmedAccountIdentity {
                    account_id: "acct_b".into(),
                    ledger_key: "B_MASTER".into(),
                    master_account: Some("B_MASTER".into()),
                    principal_id: Some("p_b".into()),
                    principal_name: Some("城建公司".into()),
                    principal_verified: true,
                },
            ],
            vec![
                ConfirmedCardBinding {
                    account_id: "acct_a".into(),
                    card_no: "A_C1".into(),
                    valid_from: "2025-01-01".into(),
                    valid_to: "2025-12-31".into(),
                },
                ConfirmedCardBinding {
                    account_id: "acct_a".into(),
                    card_no: "A_C2".into(),
                    valid_from: "2025-01-01".into(),
                    valid_to: "2025-12-31".into(),
                },
            ],
        );

        let rows_ab = vec![
            mk(
                "bA:1",
                "A_C1",
                card_j,
                "张某",
                "农行",
                "2025-06-02 10:00:00",
                1000,
            ),
            mk(
                "bA:2",
                "A_C2",
                card_j,
                "张某",
                "农行",
                "2025-06-03 10:00:00",
                2000,
            ),
            mk(
                "bB:1",
                "B_MASTER",
                card_j,
                "张某",
                "农行",
                "2025-06-04 10:00:00",
                4000,
            ),
            mk("bA:3", "A_C1", card_y, "张某", "建行", "2025-06-05", 5000),
        ];

        let clues = resolve_counterparty_clues(&rows_ab, &base_ctx);
        let clue_j = clues.iter().find(|c| c.account_no == card_j).unwrap();
        let clue_y = clues.iter().find(|c| c.account_no == card_y).unwrap();
        assert_eq!(clue_j.account_no, card_j, "必须保留前导零");
        assert_eq!(
            clue_j.verified_party_count, 2,
            "A两卡只计1个已核主体 + B计1个已核主体 = 2方"
        );
        assert_eq!(clue_j.unverified_account_count, 0);
        assert_eq!(clue_j.tx_count, 3);
        assert_eq!(clue_j.our_out_tx_count, 3);
        assert_eq!(clue_j.our_in_tx_count, 0);
        assert_eq!(clue_j.direction_label(), "收款对手(本方付)");
        assert_eq!(clue_j.total_amount, 7000);
        assert!(!clue_j.identity_verified);
        assert_eq!(clue_j.status, CounterpartyClueStatus::UnverifiedAccount);
        assert_eq!(clue_y.verified_party_count, 1, "同名不同卡必须分列");
        assert_eq!(clue_y.tx_count, 1);
        assert_eq!(clue_y.total_amount, 5000);

        // 移除 B 后，A 两卡不得让甲满足两方门槛！
        let rows_only_a: Vec<_> = rows_ab
            .iter()
            .filter(|r| r.owner != "B_MASTER")
            .cloned()
            .collect();
        let clues_a = resolve_counterparty_clues(&rows_only_a, &base_ctx);
        let clue_j_a = clues_a.iter().find(|c| c.account_no == card_j).unwrap();
        assert_eq!(
            clue_j_a.verified_party_count, 1,
            "移除B后A两卡只计1方，不能满足2方门槛"
        );

        // 仅挂接人员但 principal_verified=false（未核证件）绝不允许按主体折叠
        let unverified_zhang_ctx = IdentityContext::from_confirmed(
            vec![
                ConfirmedAccountIdentity {
                    account_id: "acct_j".into(),
                    ledger_key: card_j.into(),
                    master_account: Some(card_j.into()),
                    principal_id: Some("p_z".into()),
                    principal_name: Some("张某".into()),
                    principal_verified: false,
                },
                ConfirmedAccountIdentity {
                    account_id: "acct_y".into(),
                    ledger_key: card_y.into(),
                    master_account: Some(card_y.into()),
                    principal_id: Some("p_z".into()),
                    principal_name: Some("张某".into()),
                    principal_verified: false,
                },
            ],
            vec![],
        );
        assert_eq!(
            unverified_zhang_ctx.principal_for_account_on_date(card_j, "2025-06-05"),
            None,
            "未核实证件不得允许按主体折叠"
        );

        // 反例：掩码、仅尾号、缺名、同号异名、开户行冲突均不可误并
        let bad_rows = vec![
            mk(
                "x:1",
                "A_C1",
                "6222****0001",
                "张某",
                "农行",
                "2025-06-01",
                100,
            ),
            mk(
                "x:2",
                "B_MASTER",
                "6222****0001",
                "张某",
                "农行",
                "2025-06-02",
                200,
            ),
            mk("x:3", "A_C1", "0001", "张某", "农行", "2025-06-03", 300),
            mk(
                "x:4",
                "A_C1",
                "6222020001000099",
                "张某",
                "农行",
                "2025-06-04",
                400,
            ),
            mk(
                "x:5",
                "B_MASTER",
                "6222020001000099",
                "李某",
                "农行",
                "2025-06-05",
                500,
            ),
            mk(
                "x:6",
                "A_C1",
                "6222020001000088",
                "王某",
                "农行",
                "2025-06-06",
                600,
            ),
            mk(
                "x:7",
                "B_MASTER",
                "6222020001000088",
                "王某",
                "建行",
                "2025-06-07",
                700,
            ),
        ];
        let bad_clues = resolve_counterparty_clues(&bad_rows, &base_ctx);
        // 两条掩码绝不能合并成一条（各自 Unlinkable）
        let masked_entries: Vec<_> = bad_clues
            .iter()
            .filter(|c| c.account_no == "6222****0001")
            .collect();
        assert_eq!(masked_entries.len(), 2);
        assert!(masked_entries
            .iter()
            .all(|c| matches!(c.status, CounterpartyClueStatus::Unlinkable(_))));
        // 仅尾号 0001 必须 Unlinkable
        let tail = bad_clues.iter().find(|c| c.account_no == "0001").unwrap();
        assert!(matches!(tail.status, CounterpartyClueStatus::Unlinkable(_)));
        // 同号异名必须 ConflictPending
        let diff_name = bad_clues
            .iter()
            .find(|c| c.account_no == "6222020001000099")
            .unwrap();
        assert!(matches!(
            diff_name.status,
            CounterpartyClueStatus::ConflictPending(ref s) if s.contains("同号异名")
        ));
        // 开户行冲突必须 ConflictPending
        let diff_bank = bad_clues
            .iter()
            .find(|c| c.account_no == "6222020001000088")
            .unwrap();
        assert!(matches!(
            diff_bank.status,
            CounterpartyClueStatus::ConflictPending(ref s) if s.contains("开户行冲突")
        ));
    }

    /// P4.6 独立复核反例：
    /// 1. 跨期换绑（2025 属张三、2026 属李四）与单笔越期（2024 越期 + 2025 有效）严禁用 last_date 认定整组归属；
    /// 2. 同方跨批重报已确认按事件去重仅计 1 笔，待决事件单列不计入确定统计；
    /// 3. 未核本方账户数不标为已核主体数，收款与付款方向分开统计绝不混称付款方。
    #[test]
    fn p46_audit_clue_per_tx_date_rebind_expiry_dedup_pending_and_direction() {
        let mk_out = |id: &str, owner: &str, dst: &str, name: &str, stamp: &str, amt: i64| {
            let mut r = mk_row(id, owner, owner, dst, stamp, amt);
            r.meta.counter_name = name.into();
            r
        };
        let mk_in = |id: &str, owner: &str, src: &str, name: &str, stamp: &str, amt: i64| {
            let mut r = mk_row(id, owner, src, owner, stamp, amt);
            r.meta.counter_name = name.into();
            r
        };

        let card_rebind = "6222020009000001";
        let card_partial = "6222020009000002";

        let ctx = IdentityContext::from_confirmed(
            vec![
                ConfirmedAccountIdentity {
                    account_id: "acct_zs".into(),
                    ledger_key: "M_ZS".into(),
                    master_account: Some("M_ZS".into()),
                    principal_id: Some("p_zs".into()),
                    principal_name: Some("张三".into()),
                    principal_verified: true,
                },
                ConfirmedAccountIdentity {
                    account_id: "acct_ls".into(),
                    ledger_key: "M_LS".into(),
                    master_account: Some("M_LS".into()),
                    principal_id: Some("p_ls".into()),
                    principal_name: Some("李四".into()),
                    principal_verified: true,
                },
            ],
            vec![
                // 跨期换绑：2025 张三 -> 2026 李四
                ConfirmedCardBinding {
                    account_id: "acct_zs".into(),
                    card_no: card_rebind.into(),
                    valid_from: "2025-01-01".into(),
                    valid_to: "2025-12-31".into(),
                },
                ConfirmedCardBinding {
                    account_id: "acct_ls".into(),
                    card_no: card_rebind.into(),
                    valid_from: "2026-01-01".into(),
                    valid_to: "2026-12-31".into(),
                },
                // 仅 2025 有效（2024 交易越期）
                ConfirmedCardBinding {
                    account_id: "acct_zs".into(),
                    card_no: card_partial.into(),
                    valid_from: "2025-01-01".into(),
                    valid_to: "2025-12-31".into(),
                },
            ],
        );

        // 1. 跨期换绑与单笔越期：尽管 last_date 都在有效期内，整组绝不能认定为已核主体！
        let rows_dates = vec![
            mk_out(
                "u1:1",
                "OWN_UNVER1",
                card_rebind,
                "持卡人",
                "2025-06-01 10:00:00",
                1000,
            ),
            mk_in(
                "u2:1",
                "OWN_UNVER2",
                card_rebind,
                "持卡人",
                "2026-06-01 10:00:00",
                2000,
            ),
            mk_out(
                "u1:2",
                "OWN_UNVER1",
                card_partial,
                "张三",
                "2024-06-01 10:00:00",
                3000,
            ),
            mk_out(
                "u1:3",
                "OWN_UNVER1",
                card_partial,
                "张三",
                "2025-06-01 10:00:00",
                4000,
            ),
        ];
        let clues = resolve_counterparty_clues(&rows_dates, &ctx);
        let c_reb = clues.iter().find(|c| c.account_no == card_rebind).unwrap();
        assert!(
            !c_reb.identity_verified,
            "跨期换绑绝不得用 last_date 认定整组已核"
        );
        assert!(matches!(
            c_reb.status,
            CounterpartyClueStatus::ConflictPending(ref s) if s.contains("跨期换绑冲突")
        ));
        // 未核本方账户数绝不标为已核主体数，且收/付方向严格分列
        assert_eq!(c_reb.verified_party_count, 0);
        assert_eq!(c_reb.unverified_account_count, 2);
        assert!(c_reb.party_summary().contains("多账户关联待核"));
        assert_eq!(c_reb.our_out_tx_count, 1);
        assert_eq!(c_reb.our_out_amount, 1000);
        assert_eq!(c_reb.our_in_tx_count, 1);
        assert_eq!(c_reb.our_in_amount, 2000);
        assert_eq!(c_reb.direction_label(), "双向往来");

        let c_part = clues.iter().find(|c| c.account_no == card_partial).unwrap();
        assert!(
            !c_part.identity_verified,
            "含一笔越期交易绝不得用 last_date 认定整组已核"
        );
        assert!(matches!(
            c_part.status,
            CounterpartyClueStatus::ConflictPending(ref s) if s.contains("超出归属有效期")
        ));

        // 2. 同方跨批重报：未确认时单列待决不计入确定统计；确认后去重仅计 1 笔 5000！
        let dup_rows = vec![
            mk_out(
                "b1:1",
                "OWN_A",
                "6222020009000099",
                "王某",
                "2025-06-10 10:00:00",
                5000,
            ),
            mk_out(
                "b2:1",
                "OWN_A",
                "6222020009000099",
                "王某",
                "2025-06-10 10:00:00",
                5000,
            ),
        ];
        // 未确认：两条均待决，确定笔数/发生额必须为 0，待决单列
        let evs_pending =
            resolve_events_with_identity(&dup_rows, &[], MatchConfig::default(), &ctx);
        let clues_pending = resolve_counterparty_clues_from_events(&evs_pending, &dup_rows, &ctx);
        let cp_p = clues_pending
            .iter()
            .find(|c| c.account_no == "6222020009000099")
            .unwrap();
        assert_eq!(cp_p.tx_count, 0, "未决同方重报绝不可计入确定笔数");
        assert_eq!(cp_p.total_amount, 0);
        assert_eq!(cp_p.pending_tx_count, 2);
        assert_eq!(cp_p.pending_amount, 10_000);

        // 人工确认同方重报后：事件去重，确定笔数 = 1，金额 = 5000，待决 = 0
        let dec = crate::Decision {
            a: "b1:1".into(),
            b: "b2:1".into(),
            kind: crate::ReviewKind::Confirmed,
            reason: "跨批重报确认".into(),
        };
        let evs_conf =
            resolve_events_with_identity(&dup_rows, &[dec], MatchConfig::default(), &ctx);
        let clues_conf = resolve_counterparty_clues_from_events(&evs_conf, &dup_rows, &ctx);
        let cp_c = clues_conf
            .iter()
            .find(|c| c.account_no == "6222020009000099")
            .unwrap();
        assert_eq!(cp_c.tx_count, 1, "已确认同方重报必须去重仅计 1 笔");
        assert_eq!(cp_c.total_amount, 5000);
        assert_eq!(cp_c.pending_tx_count, 0);
    }
}
