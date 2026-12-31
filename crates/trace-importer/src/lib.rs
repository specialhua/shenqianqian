//! `trace-importer` — 审钱钱独立电子流水导入与引导映射模块（P2.5）。
//!
//! 职责边界：
//! - 统一读取 `.xlsx`、`.xls`、`UTF-8 / GB18030 CSV` 原始银行流水；
//! - 自动识别多工作表角色（如 Sheet1 开户信息 + Sheet2 流水明细）、跳过前置抬头与双层表头、排除尾部合计行；
//! - 基于独立维护的版本化规则库（`import-rules-v1`）生成候选列映射、样本值与冲突清单；
//! - 严禁静默猜列落库：须由人工确认 `MappingPlan` 后再物化为标准合同 v1（支持直接内存入检或导出标准 `.xlsx` 留底）。

pub mod contract;
pub mod mapper;
pub mod normalize;
pub mod reader;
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
pub use schema::{AmountUnit, FieldRole, RuleTier, RULES_VERSION};
pub use structure::{ExcludedRow, ExtractedMeta, MetaItem, SheetRole, SheetSummary};

use std::path::Path;

/// 探测并分析任意电子流水文件（`.xlsx` / `.xls` / `.csv`）。
/// 返回的 `ImportAnalysis` 包含 `is_standard_contract` 标记、多 Sheet 角色、抬头元数据、列映射候选、样本值与冲突清单。
pub fn analyze_file(path: &Path, sheet_override: Option<usize>) -> Result<ImportAnalysis, String> {
    let wb = read_workbook(path)?;
    Ok(ImportAnalysis::analyze_workbook(wb, sheet_override))
}
