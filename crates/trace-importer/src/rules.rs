//! 双 TOML 声明式规则加载器：
//! - `rules/ledger-rules.toml`：流水明细表头归一、方向/冲正、扩展线索、审计红线、双层表头与尾行规则；
//! - `rules/account-rules.toml`：个人/对公户及开户信息页（Sheet1 / 前置抬头）字段规则。
//!
//! 默认使用编译期 `include_str!` 内置规则（零外部文件依赖，单机离线即开即用）；
//! 同时支持通过 `RuleBundle::load_from_dir` 或环境变量 `SHENQIANQIAN_RULES_DIR` 热加载外部更新的 TOML 规则文件。

use crate::schema::FieldRole;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

pub const BUILTIN_LEDGER_TOML: &str = include_str!("../rules/ledger-rules.toml");
pub const BUILTIN_ACCOUNT_TOML: &str = include_str!("../rules/account-rules.toml");

#[derive(Clone, Debug, Deserialize)]
pub struct BlockedRule {
    pub reason: String,
    pub headers: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct RoleSynonyms {
    #[serde(default)]
    pub primary: Vec<String>,
    #[serde(default)]
    pub fallback: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LedgerFieldRules {
    pub trade_date: RoleSynonyms,
    pub trade_time: RoleSynonyms,
    pub direction: RoleSynonyms,
    pub amount: RoleSynonyms,
    pub income_amount: RoleSynonyms,
    pub expense_amount: RoleSynonyms,
    pub balance: RoleSynonyms,
    pub self_account: RoleSynonyms,
    pub self_card: RoleSynonyms,
    pub self_name: RoleSynonyms,
    pub counter_account: RoleSynonyms,
    pub counter_name: RoleSynonyms,
    pub counter_bank: RoleSynonyms,
    pub payer_account: RoleSynonyms,
    pub payer_name: RoleSynonyms,
    pub payee_account: RoleSynonyms,
    pub payee_name: RoleSynonyms,
    pub bank_ref: RoleSynonyms,
    pub summary: RoleSynonyms,
    pub currency: RoleSynonyms,
}

impl LedgerFieldRules {
    pub fn by_role(&self, role: FieldRole) -> &RoleSynonyms {
        match role {
            FieldRole::TradeDate => &self.trade_date,
            FieldRole::TradeTime => &self.trade_time,
            FieldRole::Direction => &self.direction,
            FieldRole::Amount => &self.amount,
            FieldRole::IncomeAmount => &self.income_amount,
            FieldRole::ExpenseAmount => &self.expense_amount,
            FieldRole::Balance => &self.balance,
            FieldRole::SelfAccount => &self.self_account,
            FieldRole::SelfCard => &self.self_card,
            FieldRole::SelfName => &self.self_name,
            FieldRole::CounterAccount => &self.counter_account,
            FieldRole::CounterName => &self.counter_name,
            FieldRole::CounterBank => &self.counter_bank,
            FieldRole::PayerAccount => &self.payer_account,
            FieldRole::PayerName => &self.payer_name,
            FieldRole::PayeeAccount => &self.payee_account,
            FieldRole::PayeeName => &self.payee_name,
            FieldRole::BankRef => &self.bank_ref,
            FieldRole::Summary => &self.summary,
            FieldRole::Currency => &self.currency,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct DirectionRules {
    pub in_exact: Vec<String>,
    pub out_exact: Vec<String>,
    pub in_contains: Vec<String>,
    pub out_contains: Vec<String>,
    pub reversal_keywords: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct StructureRules {
    pub group_parent_keywords: Vec<String>,
    pub leaf_child_headers: Vec<String>,
    pub footer_keywords: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct LedgerRules {
    pub version: String,
    pub blocked: Vec<BlockedRule>,
    pub fields: LedgerFieldRules,
    pub extra_clues: Vec<String>,
    pub direction: DirectionRules,
    pub structure: StructureRules,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AccountKeyRules {
    pub master_account: Vec<String>,
    pub account: Vec<String>,
    pub card: Vec<String>,
    pub holder_name: Vec<String>,
    pub customer_id: Vec<String>,
    pub bank_name: Vec<String>,
    pub id_type: Vec<String>,
    pub id_number: Vec<String>,
    pub phone: Vec<String>,
    pub address: Vec<String>,
    pub account_type: Vec<String>,
    pub account_status: Vec<String>,
    pub open_date: Vec<String>,
    pub currency: Vec<String>,
    pub period_start: Vec<String>,
    pub period_end: Vec<String>,
    pub period_range: Vec<String>,
    pub opening_balance: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AccountRules {
    pub version: String,
    pub sheet_name_hints: Vec<String>,
    pub keys: AccountKeyRules,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountKeyKind {
    MasterAccount,
    Account,
    Card,
    HolderName,
    CustomerId,
    BankName,
    IdType,
    IdNumber,
    Phone,
    Address,
    AccountType,
    AccountStatus,
    OpenDate,
    Currency,
    PeriodStart,
    PeriodEnd,
    PeriodRange,
    OpeningBalance,
}

#[derive(Clone, Debug)]
pub struct RuleBundle {
    pub ledger: LedgerRules,
    pub account: AccountRules,
    pub(crate) blocked_map: BTreeMap<String, String>,
    pub(crate) field_primary: BTreeMap<FieldRole, BTreeSet<String>>,
    pub(crate) field_fallback: BTreeMap<FieldRole, BTreeSet<String>>,
    pub(crate) extra_clue_set: BTreeSet<String>,
    pub(crate) in_exact_set: BTreeSet<String>,
    pub(crate) out_exact_set: BTreeSet<String>,
    pub(crate) account_key_map: BTreeMap<String, AccountKeyKind>,
}

pub(crate) fn norm_rule_key(s: &str) -> String {
    s.trim()
        .trim_end_matches([':', '：', ' ', '\t'])
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{3000}')
        .map(|c| match c {
            '帐' => '账',
            other => other.to_ascii_lowercase(),
        })
        .collect()
}

impl RuleBundle {
    /// 获取编译期内置的双 TOML 规则集（`ledger-rules.toml` + `account-rules.toml`）。
    pub fn builtin() -> &'static Self {
        static BUILTIN: OnceLock<RuleBundle> = OnceLock::new();
        BUILTIN.get_or_init(|| {
            Self::from_toml_strs(BUILTIN_LEDGER_TOML, BUILTIN_ACCOUNT_TOML)
                .expect("内置 ledger-rules.toml / account-rules.toml 语法必须有效")
        })
    }

    /// 获取当前生效规则集：若设置了环境变量 `SHENQIANQIAN_RULES_DIR` 且目录含有效规则文件则热加载，否则使用内置规则。
    pub fn active() -> Self {
        if let Ok(dir) = std::env::var("SHENQIANQIAN_RULES_DIR") {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                if let Ok(loaded) = Self::load_from_dir(Path::new(trimmed)) {
                    return loaded;
                }
            }
        }
        Self::builtin().clone()
    }

    /// 从外部目录加载 `ledger-rules.toml` 与/或 `account-rules.toml`（任一文件缺失时自动回退到内置版本）。
    pub fn load_from_dir(dir: &Path) -> Result<Self, String> {
        let ledger_path = dir.join("ledger-rules.toml");
        let account_path = dir.join("account-rules.toml");
        let ledger_str = if ledger_path.exists() {
            std::fs::read_to_string(&ledger_path)
                .map_err(|e| format!("读取 {} 失败：{e}", ledger_path.display()))?
        } else {
            BUILTIN_LEDGER_TOML.to_owned()
        };
        let account_str = if account_path.exists() {
            std::fs::read_to_string(&account_path)
                .map_err(|e| format!("读取 {} 失败：{e}", account_path.display()))?
        } else {
            BUILTIN_ACCOUNT_TOML.to_owned()
        };
        Self::from_toml_strs(&ledger_str, &account_str)
    }

    /// 从两段 TOML 文本编译规则集，并做完整性校验。
    pub fn from_toml_strs(ledger_toml: &str, account_toml: &str) -> Result<Self, String> {
        let ledger: LedgerRules =
            toml::from_str(ledger_toml).map_err(|e| format!("解析 ledger-rules.toml 失败：{e}"))?;
        let account: AccountRules = toml::from_str(account_toml)
            .map_err(|e| format!("解析 account-rules.toml 失败：{e}"))?;
        if ledger.version.trim().is_empty() {
            return Err("ledger-rules.toml 缺少非空 version".into());
        }
        if account.version.trim().is_empty() {
            return Err("account-rules.toml 缺少非空 version".into());
        }

        let mut blocked_map = BTreeMap::new();
        for b in &ledger.blocked {
            for h in &b.headers {
                let k = norm_rule_key(h);
                if !k.is_empty() {
                    blocked_map.insert(k, b.reason.clone());
                }
            }
        }

        let mut field_primary = BTreeMap::new();
        let mut field_fallback = BTreeMap::new();
        for role in FieldRole::ALL {
            let syn = ledger.fields.by_role(role);
            let p_set: BTreeSet<String> = syn
                .primary
                .iter()
                .map(|s| norm_rule_key(s))
                .filter(|s| !s.is_empty())
                .collect();
            let f_set: BTreeSet<String> = syn
                .fallback
                .iter()
                .map(|s| norm_rule_key(s))
                .filter(|s| !s.is_empty())
                .collect();
            field_primary.insert(role, p_set);
            field_fallback.insert(role, f_set);
        }

        let extra_clue_set: BTreeSet<String> = ledger
            .extra_clues
            .iter()
            .map(|s| norm_rule_key(s))
            .filter(|s| !s.is_empty())
            .collect();
        let in_exact_set: BTreeSet<String> = ledger
            .direction
            .in_exact
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .collect();
        let out_exact_set: BTreeSet<String> = ledger
            .direction
            .out_exact
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .collect();

        let mut account_key_map = BTreeMap::new();
        let mut reg = |list: &[String], kind: AccountKeyKind| {
            for item in list {
                let k = norm_rule_key(item);
                if !k.is_empty() {
                    account_key_map.entry(k).or_insert(kind);
                }
            }
        };
        // 按优先级注册（master_account 优先于普通 account）
        reg(&account.keys.master_account, AccountKeyKind::MasterAccount);
        reg(&account.keys.account, AccountKeyKind::Account);
        reg(&account.keys.card, AccountKeyKind::Card);
        reg(&account.keys.holder_name, AccountKeyKind::HolderName);
        reg(&account.keys.customer_id, AccountKeyKind::CustomerId);
        reg(&account.keys.bank_name, AccountKeyKind::BankName);
        reg(&account.keys.id_type, AccountKeyKind::IdType);
        reg(&account.keys.id_number, AccountKeyKind::IdNumber);
        reg(&account.keys.phone, AccountKeyKind::Phone);
        reg(&account.keys.address, AccountKeyKind::Address);
        reg(&account.keys.account_type, AccountKeyKind::AccountType);
        reg(&account.keys.account_status, AccountKeyKind::AccountStatus);
        reg(&account.keys.open_date, AccountKeyKind::OpenDate);
        reg(&account.keys.currency, AccountKeyKind::Currency);
        reg(&account.keys.period_start, AccountKeyKind::PeriodStart);
        reg(&account.keys.period_end, AccountKeyKind::PeriodEnd);
        reg(&account.keys.period_range, AccountKeyKind::PeriodRange);
        reg(
            &account.keys.opening_balance,
            AccountKeyKind::OpeningBalance,
        );

        Ok(Self {
            ledger,
            account,
            blocked_map,
            field_primary,
            field_fallback,
            extra_clue_set,
            in_exact_set,
            out_exact_set,
            account_key_map,
        })
    }

    pub fn version_tag(&self) -> String {
        format!(
            "ledger:{}|account:{}",
            self.ledger.version, self.account.version
        )
    }

    pub fn lookup_account_key(&self, raw_key: &str) -> Option<AccountKeyKind> {
        let k = norm_rule_key(raw_key);
        self.account_key_map.get(&k).copied()
    }
}
