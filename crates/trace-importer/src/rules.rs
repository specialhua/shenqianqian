//! 双 TOML 声明式规则加载器：
//! - `rules/ledger-rules.toml`：流水明细表头归一、方向/冲正、扩展线索、审计红线、双层表头与尾行规则；
//! - `rules/account-rules.toml`：个人/对公户及开户信息页（Sheet1 / 前置抬头）字段规则。
//!
//! 默认使用编译期 `include_str!` 内置规则（零外部文件依赖，单机离线即开即用）；
//! 当配置环境变量 `SHENQIANQIAN_RULES_DIR` 时，通过 `RuleBundle::active_checked()` 严格加载外部规则：
//! - 外部目录不存在、不含规则文件或 TOML 语法/字段错误时**必须显式报错**，严禁静默回退到内置规则；
//! - 同时计算并记录实际生效规则文件的 SHA-256 摘要，供导入预检与数据库批次持久留痕。

use crate::schema::FieldRole;
use serde::Deserialize;
use sha2::{Digest, Sha256};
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
    pub ledger_sha256: String,
    pub account_sha256: String,
    pub bundle_digest: String,
    pub source_desc: String,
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

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl RuleBundle {
    /// 获取编译期内置的双 TOML 规则集（`ledger-rules.toml` + `account-rules.toml`）。
    pub fn builtin() -> &'static Self {
        static BUILTIN: OnceLock<RuleBundle> = OnceLock::new();
        BUILTIN.get_or_init(|| {
            let mut b = Self::from_toml_strs(BUILTIN_LEDGER_TOML, BUILTIN_ACCOUNT_TOML)
                .expect("内置 ledger-rules.toml / account-rules.toml 语法必须有效");
            b.source_desc = "内置规则".into();
            b
        })
    }

    /// 严格获取当前生效规则集：
    /// - 未设置 `SHENQIANQIAN_RULES_DIR`（或为空）时返回内置规则；
    /// - 若设置了 `SHENQIANQIAN_RULES_DIR`，则强制校验目录、文件存在性与 TOML 语法，
    ///   任何错误均显式返回 `Err`，绝不静默回退到内置规则。
    pub fn active_checked() -> Result<Self, String> {
        match std::env::var("SHENQIANQIAN_RULES_DIR") {
            Ok(dir) => {
                let trimmed = dir.trim();
                if trimmed.is_empty() {
                    return Ok(Self::builtin().clone());
                }
                Self::load_from_dir(Path::new(trimmed)).map_err(|e| {
                    format!("外部规则目录 SHENQIANQIAN_RULES_DIR 加载失败（已阻止静默回退）：{e}")
                })
            }
            Err(_) => Ok(Self::builtin().clone()),
        }
    }

    /// 兼容调用方：未配置外部规则或外部规则有效时返回生效规则，外部规则出错时请优先使用 `active_checked()`。
    pub fn active() -> Self {
        Self::active_checked().unwrap_or_else(|_| Self::builtin().clone())
    }

    /// 从外部目录加载 `ledger-rules.toml` 与/或 `account-rules.toml`。
    /// 目录不存在、或目录下两份规则文件均缺失、或任一文件语法错误时明确报错。
    pub fn load_from_dir(dir: &Path) -> Result<Self, String> {
        if !dir.exists() || !dir.is_dir() {
            return Err(format!("规则目录不存在或不是目录：{}", dir.display()));
        }
        let ledger_path = dir.join("ledger-rules.toml");
        let account_path = dir.join("account-rules.toml");
        let has_ledger = ledger_path.exists();
        let has_account = account_path.exists();
        if !has_ledger && !has_account {
            return Err(format!(
                "目录 {} 中未找到 ledger-rules.toml 或 account-rules.toml",
                dir.display()
            ));
        }
        let ledger_str = if has_ledger {
            std::fs::read_to_string(&ledger_path)
                .map_err(|e| format!("读取 {} 失败：{e}", ledger_path.display()))?
        } else {
            BUILTIN_LEDGER_TOML.to_owned()
        };
        let account_str = if has_account {
            std::fs::read_to_string(&account_path)
                .map_err(|e| format!("读取 {} 失败：{e}", account_path.display()))?
        } else {
            BUILTIN_ACCOUNT_TOML.to_owned()
        };
        let mut bundle = Self::from_toml_strs(&ledger_str, &account_str)?;
        let detail = match (has_ledger, has_account) {
            (true, true) => "ledger+account",
            (true, false) => "ledger(外部)+account(内置)",
            (false, true) => "ledger(内置)+account(外部)",
            (false, false) => unreachable!(),
        };
        bundle.source_desc = format!("外部目录({})[{detail}]", dir.display());
        Ok(bundle)
    }

    /// 从两段 TOML 文本编译规则集，计算实际 SHA-256 摘要，并做完整性校验。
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

        let ledger_sha256 = sha256_hex(ledger_toml.as_bytes());
        let account_sha256 = sha256_hex(account_toml.as_bytes());
        let bundle_digest = sha256_hex(format!("{ledger_sha256}:{account_sha256}").as_bytes());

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
            ledger_sha256,
            account_sha256,
            bundle_digest,
            source_desc: "自定义TOML文本".into(),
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

    pub fn digest(&self) -> &str {
        &self.bundle_digest
    }

    pub fn lookup_account_key(&self, raw_key: &str) -> Option<AccountKeyKind> {
        let k = norm_rule_key(raw_key);
        self.account_key_map.get(&k).copied()
    }
}
