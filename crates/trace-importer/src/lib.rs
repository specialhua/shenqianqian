//! `trace-importer` — 审钱钱独立电子流水导入与引导映射模块（P2.5）。
//!
//! 职责边界：
//! - 统一读取 `.xlsx`、`.xls`、`UTF-8 / GB18030 CSV` 原始银行流水；
//! - 由两套独立声明式 TOML 规则驱动（支持编译期内置 + 外部目录热加载）：
//!   1. `rules/ledger-rules.toml`：流水表头归一、方向/冲正、扩展审计线索、审计红线拦截、双层表头与尾行规则；
//!   2. `rules/account-rules.toml`：个人/对公户及开户信息页（Sheet1 / 前置抬头）主体档案规则；
//! - 严禁静默猜列落库：须由人工核对主体信息与映射方案 `MappingPlan` 后再物化为标准合同 v1（支持直接内存入检或导出标准 `.xlsx` 留底）。

pub mod contract;
pub mod mapper;
pub mod normalize;
pub mod reader;
pub mod rules;
pub mod schema;
pub mod structure;

pub use contract::{
    materialize, MaterializedRow, NormalizedIssue, StandardRow, StandardWorkbook,
    CONTRACT_HEAD_COLS, CONTRACT_META_KEYS,
};
pub use mapper::{
    parse_override_spec, ColumnMapping, ImportAnalysis, MappingConflict, MappingPlan, MatchKind,
    TableMode,
};
pub use reader::{
    read_workbook, read_workbook_bytes, CellVal, FileKind, FormulaCell, RawSheet, RawWorkbook,
};
pub use rules::{
    AccountKeyKind, AccountRules, LedgerRules, RuleBundle, BUILTIN_ACCOUNT_TOML,
    BUILTIN_LEDGER_TOML,
};
pub use schema::{AmountUnit, FieldRole, RuleTier, RULES_VERSION};
pub use structure::{ExcludedRow, ExtractedMeta, MetaItem, SheetRole, SheetSummary};

use std::path::Path;

/// 使用当前生效的双 TOML 规则集（内置或 `SHENQIANQIAN_RULES_DIR`）探测并分析任意电子流水文件（`.xlsx` / `.xls` / `.csv`）。
pub fn analyze_file(path: &Path, sheet_override: Option<usize>) -> Result<ImportAnalysis, String> {
    let rules = RuleBundle::active();
    analyze_file_with_rules(path, sheet_override, &rules)
}

/// 使用显式指定的 `RuleBundle` 分析电子流水文件（便于外置规则热更新与多银行回归测试）。
pub fn analyze_file_with_rules(
    path: &Path,
    sheet_override: Option<usize>,
    rules: &RuleBundle,
) -> Result<ImportAnalysis, String> {
    let wb = read_workbook(path)?;
    Ok(ImportAnalysis::analyze_workbook_with_rules(
        wb,
        sheet_override,
        rules,
    ))
}
