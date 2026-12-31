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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmedAccountIdentity {
    pub account_id: String,
    pub ledger_key: String,
    pub master_account: Option<String>,
    pub principal_id: Option<String>,
    pub principal_name: Option<String>,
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

    /// 严格按交易日期查询给定账号/卡号对应的已确认主体 `(principal_id, principal_name)`，供可选按人折叠视图使用。
    /// - 越期、已撤销或当日存在归属冲突的卡号均返回 `None`（保持原卡号节点不折叠）。
    pub fn principal_for_account_on_date(
        &self,
        raw: &str,
        stamp: &str,
    ) -> Option<(String, String)> {
        let canon = self.canonical_account_on_date(raw, stamp);
        let acct_id = canon.strip_prefix("acct:")?;
        let acct = self.accounts.get(acct_id)?;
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
        };
        let a2 = ConfirmedAccountIdentity {
            account_id: "acct_ls".into(),
            ledger_key: "MASTER_LS".into(),
            master_account: Some("MASTER_LS".into()),
            principal_id: Some("p_ls".into()),
            principal_name: Some("李四".into()),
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
            proj.visible_edges[&("SRC".into(), "张三[主体]".into())].amount(),
            200
        );
        assert_eq!(
            proj.visible_edges[&("SRC".into(), "李四[主体]".into())].amount(),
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
}
