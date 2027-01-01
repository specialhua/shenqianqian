//! P4 领域数据结构（项目、批次引用与影响预估、四级人员库、任务与运行差异、任务画布持久化）。
//! 红线：`PrincipalRecord` 绝不包含未脱敏证件号，避免界面、报告、CLI 与日志泄露敏感值。

use std::collections::{BTreeMap, BTreeSet};
use trace_core::{Event, TaskRunDiff};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRecord {
    pub id: String,
    pub uid: String,
    pub name: String,
    pub fiscal_year: Option<i64>,
    pub description: String,
    pub revision: i64,
    pub batch_count: usize,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectBatchRef {
    pub project_id: String,
    pub batch_hash: String,
    pub owner: String,
    pub row_count: usize,
    pub source_project_id: String,
    pub acquired_at: String,
    pub purpose: String,
    pub referenced_at: String,
}

/// 仅在用户主动打开「项目清单/可引用历史批次目录」时按需加载的最小目录项（不扫描无关项目 `obs` / `meta` / 余额摘要）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalBatchCatalogEntry {
    pub batch_hash: String,
    pub owner: String,
    pub period_summary: String,
    pub row_count: usize,
    pub sheet_name: String,
    pub origin_project_id: String,
    pub acquired_at: String,
    pub already_in_target_project: bool,
}

/// 导入原表开户页/抬头时在当前项目内进行的证件号与户名预检结果（严格脱敏、绝不自动合并）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportIdentityCheck {
    None,
    SameIdNumberMatch {
        existing: PrincipalRecord,
        incoming_name: String,
        id_type: String,
        id_number_masked: String,
        prompt: String,
    },
    SameNameOnlyWarning {
        existing_ids: Vec<String>,
        incoming_name: String,
        warning: String,
    },
}

/// 原子「导入批次 + 人工确认归并主体 + 待核卡绑定」单事务参数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportIdentityMergeSpec {
    pub target_principal_id: String,
    pub ledger_key: String,
    pub bank_name: String,
    pub account_name: String,
    pub pending_cards: Vec<String>,
    pub source_basis: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchImpactPreview {
    pub batch_hash: String,
    pub owner: String,
    pub row_count: usize,
    pub source_project_id: String,
    pub is_physical_delete: bool,
    pub affected_projects: Vec<String>,
    pub affected_tasks: Vec<(String, String)>, // (project_id, task_name)
    pub invalidated_anchor_tasks: Vec<(String, String)>,
    pub affected_decisions_count: usize,
    pub shared_events_still_supported: usize,
    pub summary: String,
}

/// 人员/机构档案公开视图：仅含脱敏证件号 `id_number_masked`，严禁暴露原始证件号。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrincipalRecord {
    pub id: String,
    pub project_id: String,
    pub name: String,
    /// `"person"`（自然人）或 `"org"`（机构）
    pub kind: String,
    pub id_type: String,
    pub id_number_masked: String,
    pub has_id_number: bool,
    pub phone_masked: String,
    pub notes: String,
    /// P4.6 独立身份核实状态：`"unverified"` | `"verified"` | `"revoked"`
    pub identity_status: String,
    pub identity_basis: String,
    pub identity_verified_at: String,
    pub identity_revoked_at: String,
    pub identity_revoke_reason: String,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountRecord {
    pub id: String,
    pub project_id: String,
    pub principal_id: Option<String>,
    pub ledger_key: String,
    pub master_account: Option<String>,
    pub bank_name: String,
    pub account_name: String,
    pub currency: String,
    pub source_basis: String,
    pub confirmed: bool,
    /// P4.6 独立账户归属身份核实状态：`"unverified"` | `"verified"` | `"revoked"`
    pub identity_status: String,
    pub identity_basis: String,
    pub identity_verified_at: String,
    pub identity_revoked_at: String,
    pub identity_revoke_reason: String,
    pub batch_count: usize,
    pub row_count: usize,
    pub blank_card_row_count: usize,
    pub created_at: String,
}

/// P4.6 身份核实 / 绑定 / 撤销 / 挂起审计留痕（按项目隔离、仅追加）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityHistoryEntry {
    pub seq: i64,
    pub project_id: String,
    pub revision: i64,
    pub target_kind: String,
    pub target_id: String,
    pub action: String,
    pub basis: String,
    pub detail: String,
    pub created_at: String,
}

/// P4.6 因撤销身份或卡归属而被挂起复核的人工判断记录（保留双方原行定位与挂起原因）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuspendedDecisionRecord {
    pub project_id: String,
    pub a: String,
    pub b: String,
    pub kind: String,
    pub reason: String,
    pub suspended_reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountCardRecord {
    pub id: String,
    pub project_id: String,
    pub account_id: String,
    pub card_no: String,
    pub valid_from: String,
    pub valid_to: String,
    pub source_basis: String,
    /// `"pending"` | `"confirmed"` | `"revoked"`
    pub status: String,
    pub confirmed_at: String,
    pub revoked_at: String,
    pub revoke_reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrincipalAggregate {
    pub principal: PrincipalRecord,
    pub accounts: Vec<AccountRecord>,
    pub cards: Vec<AccountCardRecord>,
    pub total_batches: usize,
    pub total_rows: usize,
}

/// 登记人员时的匹配提示：
/// - 同证件号必须返回 `SameIdNumberRequiresConfirm` 由人工显式确认归并，绝不静默覆盖；
/// - 仅同名无一致证件号绝不自动合并，新建独立人员并返回 `CreatedWithSameNameWarning`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentityMatchHint {
    Created(PrincipalRecord),
    MergedConfirmed(PrincipalRecord),
    SameIdNumberRequiresConfirm {
        existing: PrincipalRecord,
        incoming_name: String,
        id_type: String,
        id_number_masked: String,
        prompt: String,
    },
    CreatedWithSameNameWarning {
        created: PrincipalRecord,
        existing_same_name_ids: Vec<String>,
        warning: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRecord {
    pub project_id: String,
    pub name: String,
    pub task_uid: String,
    pub anchor: Option<String>,
    /// `"valid"` | `"deleted"` | `"unlinked"`
    pub anchor_status: String,
    pub hops: u32,
    pub rule_version: String,
    pub scope_batches: Vec<String>,
    pub known_accounts: Vec<String>,
    pub missing_counterparties: Vec<String>,
    pub needs_refresh: bool,
    pub impact_note: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskImpactReport {
    pub project_id: String,
    pub task_name: String,
    pub anchor_valid: bool,
    pub anchor_status: String,
    pub needs_refresh: bool,
    pub added_batches: Vec<(String, String)>, // (batch_hash, owner)
    pub removed_batches: Vec<String>,
    pub matched_missing_counterparties: Vec<String>,
    pub impact_note: String,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRunRecord {
    pub run_id: i64,
    pub project_id: String,
    pub task_name: String,
    pub revision: i64,
    pub rule_version: String,
    pub scope_batches: Vec<String>,
    pub known_accounts: Vec<String>,
    pub missing_counterparties: Vec<String>,
    pub event_count: usize,
    pub total_amount: i128,
    /// `"active"` | `"invalidated_input_deleted"` | `"legacy_migrated"`
    pub status: String,
    pub diff_summary: String,
    pub created_at: String,
}

#[derive(Clone, Debug)]
pub struct TaskRunResult {
    pub run: TaskRunRecord,
    pub prev_revision: Option<i64>,
    pub events: Vec<Event>,
    pub diff: TaskRunDiff,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TaskCanvasState {
    pub project_id: String,
    pub task_name: String,
    pub pinned_positions: BTreeMap<String, (f32, f32)>,
    pub hidden_nodes: BTreeSet<String>,
    pub zoom: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    pub fold_by_principal: bool,
    pub selected_events: Vec<String>,
}

impl Default for TaskCanvasState {
    fn default() -> Self {
        Self {
            project_id: crate::DEFAULT_PROJECT_ID.into(),
            task_name: String::new(),
            pinned_positions: BTreeMap::new(),
            hidden_nodes: BTreeSet::new(),
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            fold_by_principal: false,
            selected_events: Vec::new(),
        }
    }
}
