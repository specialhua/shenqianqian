//! 后台单写线程：所有 XLSX 解析、加密库打开/新建/提交、多候选复核决定、撤销、
//! 任务保存重跑与批次删除均在唯一的写线程内串行执行；所有请求与响应均携带
//! `(db_id, revision, seq)`，界面拒收过期响应。

use crate::probe;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use trace_core::{yuan, Candidate, Decision, Event, IdentityContext, ReviewKind, Row, TaskRunDiff};
use trace_importer::{
    analyze_file, materialize, parse_override_spec, ImportAnalysis, MappingPlan, SensitiveValue,
};
use trace_store::import::{
    inspect, inspect_standard_workbook, Batch, BatchSummary, ImportOutcome, QuarantinedRow,
};
use trace_store::{
    report, AccountCardRecord, AccountRecord, BatchRecord, IdentityHistoryEntry, IdentityMatchHint,
    ImportIdentityCheck, ImportIdentityMergeSpec, LocalBatchCatalogEntry, PrincipalRecord,
    ProjectRecord, Store, SuspendedDecisionRecord, TaskCanvasState, TaskRecord, DEFAULT_PROJECT_ID,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DbMode {
    MemoryDemo,
    Persistent(PathBuf),
}

impl DbMode {
    pub fn label(&self) -> String {
        match self {
            Self::MemoryDemo => "内存演示（关闭清空）".into(),
            Self::Persistent(p) => {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string());
                format!("加密工作库：{name}")
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub db_id: String,
    pub revision: i64,
    pub active_project_id: String,
    pub projects: Vec<ProjectRecord>,
    pub mode: DbMode,
    pub row_count: usize,
    pub rows: Vec<Row>,
    pub quarantined: Vec<QuarantinedRow>,
    pub candidates: Vec<Candidate>,
    pub decisions: Vec<Decision>,
    pub events: Vec<Event>,
    pub batches: Vec<BatchRecord>,
    pub tasks: Vec<TaskRecord>,
    pub identity_ctx: IdentityContext,
    pub principals: Vec<PrincipalRecord>,
    pub accounts: Vec<AccountRecord>,
    pub account_cards: Vec<AccountCardRecord>,
    pub identity_history: Vec<IdentityHistoryEntry>,
    pub suspended_decisions: Vec<SuspendedDecisionRecord>,
    pub saved_project_canvas: Option<TaskCanvasState>,
    pub first_inflow_row_id: Option<String>,
    pub last_batch_hash: Option<String>,
}

impl Snapshot {
    pub fn format_candidate_panel(&self, selected_idx: usize) -> String {
        if self.candidates.is_empty() {
            let mut out = "当前没有未决的双方镜像或同方重报候选。".to_owned();
            if !self.decisions.is_empty() {
                out.push_str("\n\n已保存的复核决定（可点「撤销复核」撤销最近一条）：\n");
                for (i, d) in self.decisions.iter().enumerate() {
                    let tag = match d.kind {
                        ReviewKind::Confirmed => "确认同一笔",
                        ReviewKind::Distinct => "标为不同笔",
                    };
                    let reason = if d.reason.is_empty() {
                        "（未填理由）"
                    } else {
                        d.reason.as_str()
                    };
                    out.push_str(&format!(
                        "  {}. [{tag}] {} <-> {} | 理由：{reason}\n",
                        i + 1,
                        d.a,
                        d.b
                    ));
                }
            }
            return out;
        }
        let idx = selected_idx.min(self.candidates.len() - 1);
        let by_id: BTreeMap<&str, &Row> = self.rows.iter().map(|r| (r.id.as_str(), r)).collect();
        let mut out = format!(
            "【多候选并列复核】共 {} 组待核候选（当前选中第 {}/{} 组，严禁按文件顺序自动抢占）\n\
             可点「上一对」「下一对」任选候选，填写复核理由后点「确认同一笔」或「标为不同笔」。\n\n",
            self.candidates.len(),
            idx + 1,
            self.candidates.len()
        );
        for (i, c) in self.candidates.iter().enumerate() {
            let marker = if i == idx { "▶ " } else { "  " };
            let gap = if c.day_gap == 0 {
                "同日".to_owned()
            } else {
                format!("跨{}日", c.day_gap)
            };
            if let (Some(a), Some(b)) = (by_id.get(c.a.as_str()), by_id.get(c.b.as_str())) {
                out.push_str(&format!(
                    "{marker}[#{} {} · {gap}] {} → {}  {} 元 ({})\n\
                       行A：{}  {}  {}  [{}]\n\
                       行B：{}  {}  {}  [{}]\n",
                    i + 1,
                    c.kind.label(),
                    a.src,
                    a.dst,
                    yuan(a.amount.into()),
                    a.currency,
                    a.stamp,
                    a.evidence,
                    a.note,
                    a.id,
                    b.stamp,
                    b.evidence,
                    b.note,
                    b.id,
                ));
            }
        }
        out
    }

    pub fn format_quarantine_panel(&self) -> String {
        if self.quarantined.is_empty() {
            return "当前工作库无隔离待核行。".into();
        }
        let mut out = format!(
            "【隔离待核区】共 {} 条（保留原行与定位，未计入确定边与统计）\n",
            self.quarantined.len()
        );
        for (i, q) in self.quarantined.iter().enumerate() {
            out.push_str(&format!(
                "{}. {}!第{}行 [{}] ({}) 原值=\"{}\" ：{}\n   原行快照：{}\n",
                i + 1,
                q.sheet,
                q.line,
                q.col,
                q.code,
                q.raw_value,
                q.detail,
                q.raw_line
            ));
        }
        out
    }
}

#[derive(Debug)]
pub struct Request {
    pub seq: u64,
    pub expected_db_id: Option<String>,
    pub expected_revision: Option<i64>,
    pub cmd: Command,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportIdentityDecision {
    None,
    ConfirmMergePrincipal(String),
    RejectMerge,
}

#[derive(Debug)]
pub enum Command {
    OpenMemoryDemo {
        auto_load_a: bool,
        fixture_a: PathBuf,
    },
    CreateEncryptedDb {
        path: PathBuf,
        key: String,
    },
    UnlockEncryptedDb {
        path: PathBuf,
        key: String,
    },
    PreviewImport {
        path: PathBuf,
    },
    UpdateRawMapping {
        mapping_seq: u64,
        sheet_index: usize,
        owner_account: String,
        owner_name: String,
        owner_cards: String,
        reverse_order: bool,
        override_spec: String,
    },
    ConfirmRawMapping {
        mapping_seq: u64,
        owner_account: String,
        owner_name: String,
        owner_cards: String,
        reverse_order: bool,
        override_spec: String,
    },
    ExportStandardXlsx {
        mapping_seq: u64,
        out_path: PathBuf,
        owner_account: String,
        owner_name: String,
        owner_cards: String,
        reverse_order: bool,
        override_spec: String,
    },
    CommitImport {
        preview_seq: u64,
    },
    CommitImportWithIdentity {
        preview_seq: u64,
        decision: ImportIdentityDecision,
    },
    CancelImport,
    ReviewCandidates,
    DecideCandidate {
        a: String,
        b: String,
        kind: ReviewKind,
        reason: String,
    },
    UndoDecision {
        a: String,
        b: String,
    },
    ShowQuarantine,
    SaveTask {
        name: String,
        anchor: String,
        hops: u32,
    },
    RunTask {
        name: String,
    },
    DeleteBatch {
        hash: String,
    },
    PreviewDeleteBatch {
        hash: String,
    },
    CreateProject {
        id: String,
        name: String,
        fiscal_year: Option<i64>,
        description: String,
    },
    SwitchProject {
        project_id: String,
    },
    ListReferenceCatalog,
    PreviewReferenceBatch {
        batch_query: String,
        purpose: String,
    },
    ConfirmReferenceBatch {
        ref_seq: u64,
    },
    CancelReferenceBatch,
    PreviewUnlinkBatch {
        batch_hash: String,
    },
    UnlinkBatch {
        batch_hash: String,
    },
    CheckTaskImpact {
        name: String,
    },
    SaveCanvas {
        task_name: String,
        canvas: TaskCanvasState,
    },
    ShowPersonnel,
    RegisterPrincipal {
        name: String,
        kind: String,
        id_type: String,
        id_number_raw: String,
        phone_masked: String,
        notes: String,
        confirm_merge_principal_id: Option<String>,
    },
    ConfirmPrincipalMerge {
        existing_principal_id: String,
    },
    RejectPrincipalMerge,
    RegisterAccount {
        ledger_key: String,
        bank_name: String,
        account_name: String,
        master_account: Option<String>,
        principal_id: Option<String>,
        source_basis: String,
    },
    UnlinkAccountFromPrincipal {
        account_id: String,
        reason: String,
    },
    BackfillMasterAccount {
        account_id: String,
        master_account: String,
        source_basis: String,
        valid_from: String,
        valid_to: String,
    },
    BindCard {
        account_id: String,
        card_no: String,
        valid_from: String,
        valid_to: String,
        source_basis: String,
    },
    ConfirmCard {
        card_id: String,
    },
    RevokeCard {
        card_id: String,
        reason: String,
    },
    VerifyPrincipalIdentity {
        principal_id: String,
        id_type: String,
        id_number_raw: String,
        basis: String,
    },
    RevokePrincipalIdentity {
        principal_id: String,
        reason: String,
    },
    LinkAccountToPrincipal {
        account_id: String,
        principal_id: String,
        source_basis: String,
    },
    VerifyAccountIdentity {
        account_id: String,
        principal_id: String,
        basis: String,
    },
    RevokeAccountIdentity {
        account_id: String,
        reason: String,
    },
    ShowAll,
    RunCryptoSelfTest {
        out_path: PathBuf,
        fixture_a: PathBuf,
    },
    Shutdown,
}

#[derive(Clone, Debug)]
pub struct Response {
    pub seq: u64,
    pub db_id: String,
    pub revision: i64,
    pub is_db_switch: bool,
    pub result: Result<ResponseBody, String>,
}

#[derive(Clone, Debug)]
pub enum ResponseBody {
    Updated {
        snapshot: Snapshot,
        message: String,
        review_mode: bool,
        task_events: Option<Vec<Event>>,
        active_task_name: Option<String>,
        run_diff: Option<TaskRunDiff>,
        restored_canvas: Option<TaskCanvasState>,
        pending_merge_principal_id: Option<String>,
    },
    CanvasSaved {
        snapshot: Snapshot,
        message: String,
    },
    ImportPreviewed {
        snapshot: Snapshot,
        preview_seq: u64,
        summary: BatchSummary,
        duplicate_in_db: bool,
        same_id_principal: Option<(String, String)>,
        message: String,
    },
    ReferencePreviewed {
        ref_seq: u64,
        message: String,
    },
    RawMappingAnalyzed {
        snapshot: Snapshot,
        mapping_seq: u64,
        sheet_count: usize,
        selected_sheet: usize,
        owner_account: String,
        owner_name: String,
        owner_cards: String,
        reverse_order: bool,
        has_conflicts: bool,
        message: String,
    },
    CatalogLoaded {
        entries: Vec<LocalBatchCatalogEntry>,
        message: String,
    },
    DiagnosticText {
        message: String,
    },
}

/// 界面侧响应序与修订防串台守卫：拒收旧请求序号或旧库 ID 的过期结果覆盖新画面。
#[derive(Default, Debug)]
pub struct ResponseGuard {
    next_seq: u64,
    latest_applied_seq: u64,
    pub active_db_id: String,
    pub active_revision: i64,
}

impl ResponseGuard {
    pub fn next_request_seq(&mut self) -> u64 {
        self.next_seq += 1;
        self.next_seq
    }

    pub fn accept(&mut self, resp: &Response) -> bool {
        if resp.seq < self.latest_applied_seq {
            return false;
        }
        if !resp.is_db_switch
            && !self.active_db_id.is_empty()
            && !resp.db_id.is_empty()
            && resp.db_id != self.active_db_id
        {
            return false;
        }
        self.latest_applied_seq = resp.seq;
        if resp.result.is_ok() && !resp.db_id.is_empty() {
            self.active_db_id = resp.db_id.clone();
            self.active_revision = resp.revision;
        }
        true
    }
}

struct StagedImportIdentity {
    owner_account: String,
    owner_name: String,
    bank_name: String,
    cards: Vec<String>,
    matched_principal: Option<PrincipalRecord>,
}

struct StagedImport {
    preview_seq: u64,
    db_id: String,
    project_id: String,
    batch: Batch,
    import_identity: Option<StagedImportIdentity>,
}

struct StagedReference {
    ref_seq: u64,
    db_id: String,
    target_project_id: String,
    batch_hash: String,
    purpose: String,
}

struct StagedPrincipalMerge {
    db_id: String,
    project_id: String,
    existing_principal_id: String,
    name: String,
    kind: String,
    id_type: String,
    id_number_raw: SensitiveValue,
    phone_masked: String,
    notes: String,
}

struct StagedRawMapping {
    mapping_seq: u64,
    db_id: String,
    path: PathBuf,
    analysis: ImportAnalysis,
    plan: MappingPlan,
}

struct WorkerEngine {
    store: Option<Store>,
    db_id: String,
    revision: i64,
    active_project_id: String,
    mode: DbMode,
    staged: Option<StagedImport>,
    staged_mapping: Option<StagedRawMapping>,
    staged_reference: Option<StagedReference>,
    staged_principal_merge: Option<StagedPrincipalMerge>,
}

fn mk_updated(snapshot: Snapshot, message: String) -> ResponseBody {
    ResponseBody::Updated {
        snapshot,
        message,
        review_mode: false,
        task_events: None,
        active_task_name: None,
        run_diff: None,
        restored_canvas: None,
        pending_merge_principal_id: None,
    }
}

impl WorkerEngine {
    fn new() -> Self {
        Self {
            store: None,
            db_id: String::new(),
            revision: 0,
            active_project_id: DEFAULT_PROJECT_ID.to_owned(),
            mode: DbMode::MemoryDemo,
            staged: None,
            staged_mapping: None,
            staged_reference: None,
            staged_principal_merge: None,
        }
    }

    fn clear_ephemeral_staged(&mut self) {
        self.staged = None;
        self.staged_mapping = None;
        self.staged_reference = None;
        self.staged_principal_merge = None;
    }

    fn snapshot(&mut self) -> Result<Snapshot, String> {
        let db = self.store.as_ref().ok_or("当前尚未打开任何工作库")?;
        let db_id = db.db_id().map_err(|e| e.to_string())?;
        let revision = db.revision().map_err(|e| e.to_string())?;
        self.db_id = db_id.clone();
        self.revision = revision;
        let pid = self.active_project_id.clone();
        let projects = db.projects().map_err(|e| e.to_string())?;
        let rows = db.rows_in_project(&pid).map_err(|e| e.to_string())?;
        let first_inflow_row_id = rows
            .iter()
            .find(|r| r.dst == r.owner)
            .or_else(|| rows.first())
            .map(|r| r.id.clone());
        let quarantined = db.quarantined_in_project(&pid).map_err(|e| e.to_string())?;
        let candidates = db.candidates_in_project(&pid).map_err(|e| e.to_string())?;
        let decisions = db.decisions_in_project(&pid).map_err(|e| e.to_string())?;
        let events = db.view_in_project(&pid).map_err(|e| e.to_string())?;
        let batches = db.batches_in_project(&pid).map_err(|e| e.to_string())?;
        let last_batch_hash = batches.last().map(|b| b.hash.clone());
        let tasks = db.tasks_in_project(&pid).map_err(|e| e.to_string())?;
        let identity_ctx = db
            .identity_context_in_project(&pid)
            .map_err(|e| e.to_string())?;
        let principals = db.principals_in_project(&pid).map_err(|e| e.to_string())?;
        let accounts = db.accounts_in_project(&pid).map_err(|e| e.to_string())?;
        let account_cards = db
            .account_cards_in_project(&pid)
            .map_err(|e| e.to_string())?;
        let identity_history = db
            .identity_history_in_project(&pid)
            .map_err(|e| e.to_string())?;
        let suspended_decisions = db
            .suspended_decisions_in_project(&pid)
            .map_err(|e| e.to_string())?;
        let saved_project_canvas = db.load_canvas(&pid, "").map_err(|e| e.to_string())?;
        let row_count = rows.len();
        Ok(Snapshot {
            db_id,
            revision,
            active_project_id: pid,
            projects,
            mode: self.mode.clone(),
            row_count,
            rows,
            quarantined,
            candidates,
            decisions,
            events,
            batches,
            tasks,
            identity_ctx,
            principals,
            accounts,
            account_cards,
            identity_history,
            suspended_decisions,
            saved_project_canvas,
            first_inflow_row_id,
            last_batch_hash,
        })
    }

    fn check_context(
        &self,
        expected_db_id: Option<&str>,
        expected_revision: Option<i64>,
    ) -> Result<(), String> {
        if let Some(expected_db) = expected_db_id {
            if !expected_db.is_empty() && expected_db != self.db_id {
                return Err("工作库已切换，已忽略旧库请求".into());
            }
        }
        if let Some(expected_rev) = expected_revision {
            let live_rev = self
                .store
                .as_ref()
                .and_then(|db| db.revision().ok())
                .unwrap_or(self.revision);
            if expected_rev != live_rev {
                return Err(format!(
                    "数据修订已更新（请求修订 {expected_rev}，当前修订 {live_rev}），请重新核对后再提交"
                ));
            }
        }
        Ok(())
    }

    fn commit_staged_import(
        &mut self,
        exp_db: Option<&str>,
        expected_revision: Option<i64>,
        preview_seq: u64,
        decision: ImportIdentityDecision,
    ) -> Result<ResponseBody, String> {
        self.check_context(exp_db, expected_revision)?;
        {
            let Some(staged_ref) = self.staged.as_ref() else {
                return Err("当前没有待确认的导入预检，请先点击「预览导入」".into());
            };
            if staged_ref.preview_seq != preview_seq
                || staged_ref.db_id != self.db_id
                || staged_ref.project_id != self.active_project_id
            {
                return Err(
                    "预检状态已过期或项目已切换，请重新点击「预览导入」后再确认写入".into(),
                );
            }
            if let Some(id_info) = staged_ref.import_identity.as_ref() {
                if let Some(existing) = id_info.matched_principal.as_ref() {
                    match &decision {
                        ImportIdentityDecision::None => {
                            return Err(format!(
                                "原表开户页检测到同证件号已有主体「{}」（{}），禁止静默合并！请明确点击「写入并归并」或「写入(拒归并)」。",
                                existing.name, existing.id
                            ));
                        }
                        ImportIdentityDecision::ConfirmMergePrincipal(chosen_id)
                            if chosen_id != &existing.id =>
                        {
                            return Err(format!(
                                "确认归并的目标主体 ID（{chosen_id}）与预检命中的已有主体（{}）不一致，已拦截",
                                existing.id
                            ));
                        }
                        _ => {}
                    }
                }
            }
        }

        let staged = self.staged.take().unwrap();
        self.staged_mapping = None;
        let pid = self.active_project_id.clone();
        let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;

        let (added, identity_note) = match (&staged.import_identity, &decision) {
            (Some(id_info), ImportIdentityDecision::ConfirmMergePrincipal(target_pid)) => {
                let merge_spec = ImportIdentityMergeSpec {
                    target_principal_id: target_pid.clone(),
                    ledger_key: id_info.owner_account.clone(),
                    bank_name: id_info.bank_name.clone(),
                    account_name: id_info.owner_name.clone(),
                    pending_cards: id_info.cards.clone(),
                    source_basis: "原表开户页同证件人工确认归并".into(),
                };
                let (was_added, acct_id_opt) = db
                    .add_to_project_with_identity_merge(
                        &pid,
                        &staged.batch,
                        "界面导入",
                        expected_revision,
                        &merge_spec,
                    )
                    .map_err(|e| e.to_string())?;
                let note = if was_added {
                    format!(
                        "\n已在同一事务内按人工确认将本批账簿 {}（账户ID {}）归入已有主体 {target_pid}（可随时通过「解绑人」撤销）。",
                        id_info.owner_account,
                        acct_id_opt.as_deref().unwrap_or("-")
                    )
                } else {
                    "\n重复导入已跳过，未修改已有主体/账户关系或修订号。".into()
                };
                (was_added, note)
            }
            (_, ImportIdentityDecision::RejectMerge) => {
                let was_added = db
                    .add_to_project(&pid, &staged.batch, "界面导入", expected_revision)
                    .map_err(|e| e.to_string())?;
                let note = if was_added {
                    "\n已按人工决定拒绝归并至已有主体，本批仅保留独立账簿，未发生自动合并。".into()
                } else {
                    String::new()
                };
                (was_added, note)
            }
            _ => {
                let was_added = db
                    .add_to_project(&pid, &staged.batch, "界面导入", expected_revision)
                    .map_err(|e| e.to_string())?;
                (was_added, String::new())
            }
        };

        let snapshot = self.snapshot()?;
        let mut message = if added {
            format!(
                "已原子提交批次 {} 至项目「{pid}」（本方 {}，有效已核 {} 行，隔离待核 {} 行，修订号 {}）。{identity_note}",
                &staged.batch.hash[..12],
                staged.batch.summary.owner,
                staged.batch.rows.len(),
                staged.batch.quarantined.len(),
                snapshot.revision,
            )
        } else {
            format!(
                "相同文件摘要已存在于当前项目「{pid}」中，未重复写入（修订号仍为 {}）。{identity_note}",
                snapshot.revision
            )
        };
        if !snapshot.candidates.is_empty() {
            message += &format!(
                "\n检测到 {} 组待核候选（含双方镜像/同方重报），暂未计入确定边，请点「查看候选」。",
                snapshot.candidates.len()
            );
        }
        let refresh_tasks: Vec<&str> = snapshot
            .tasks
            .iter()
            .filter(|t| t.needs_refresh)
            .map(|t| t.name.as_str())
            .collect();
        if added && !refresh_tasks.is_empty() {
            message += &format!(
                "\n提示：以下已有任务受新批次影响且尚未自动刷新：{}。请先点「影响预检」或核对候选后由您手动重跑任务。",
                refresh_tasks.join("、")
            );
        }
        Ok(mk_updated(snapshot, message))
    }

    fn handle(&mut self, req: Request) -> Option<Response> {
        let Request {
            seq,
            expected_db_id,
            expected_revision,
            cmd,
        } = req;
        let exp_db = expected_db_id.as_deref();
        let is_db_switch = matches!(
            cmd,
            Command::OpenMemoryDemo { .. }
                | Command::CreateEncryptedDb { .. }
                | Command::UnlockEncryptedDb { .. }
        );
        let result = match cmd {
            Command::Shutdown => {
                self.clear_ephemeral_staged();
                self.store = None;
                return None;
            }
            Command::OpenMemoryDemo {
                auto_load_a,
                fixture_a,
            } => (|| -> Result<ResponseBody, String> {
                self.clear_ephemeral_staged();
                self.active_project_id = DEFAULT_PROJECT_ID.to_owned();
                let mut db = Store::open(":memory:", "synthetic")
                    .map_err(|e| format!("初始化内存演示失败：{e}"))?;
                let mut msg =
                    "已切换至内存演示模式（关闭窗口即清空，仅用于合成样例体验）。".to_owned();
                if auto_load_a {
                    let b = trace_store::import::read(&fixture_a, false)?;
                    db.add(&b).map_err(|e| e.to_string())?;
                    msg = format!(
                        "内存演示模式：已自动加载合成样例 {}（{} 条观察）。\n\n{}",
                        fixture_a.display(),
                        b.rows.len(),
                        report(&db.view().map_err(|e| e.to_string())?),
                    );
                }
                self.store = Some(db);
                self.mode = DbMode::MemoryDemo;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(snapshot, msg))
            })(),
            Command::CreateEncryptedDb { path, key } => (|| -> Result<ResponseBody, String> {
                let path_str = path.to_string_lossy().into_owned();
                let db = Store::create_new(&path_str, &key).map_err(|e| e.to_string())?;
                let ver = db.cipher_version().map_err(|e| e.to_string())?;
                self.clear_ephemeral_staged();
                self.active_project_id = DEFAULT_PROJECT_ID.to_owned();
                self.store = Some(db);
                self.mode = DbMode::Persistent(path.clone());
                let snapshot = self.snapshot()?;
                let message = format!(
                    "已新建空白加密工作库（禁止自动灌入样例数据，结构 v3）。\n\
                     路径：{}\n\
                     库 ID：{}  |  当前项目：{}\n\
                     修订号：{}\n\
                     加密引擎：SQLCipher {ver}\n\
                     当前观察 0 条。请在下方选择标准 XLSX 或银行原始 XLSX/XLS/CSV 并点击「预览导入」。",
                    path.display(),
                    snapshot.db_id,
                    snapshot.active_project_id,
                    snapshot.revision,
                );
                Ok(mk_updated(snapshot, message))
            })(),
            Command::UnlockEncryptedDb { path, key } => (|| -> Result<ResponseBody, String> {
                let path_str = path.to_string_lossy().into_owned();
                let db = Store::open_existing(&path_str, &key).map_err(|e| e.to_string())?;
                let ver = db.cipher_version().map_err(|e| e.to_string())?;
                self.clear_ephemeral_staged();
                self.active_project_id = DEFAULT_PROJECT_ID.to_owned();
                self.store = Some(db);
                self.mode = DbMode::Persistent(path.clone());
                let snapshot = self.snapshot()?;
                let restored_canvas = snapshot.saved_project_canvas.clone();
                let task_list = if snapshot.tasks.is_empty() {
                    "无".to_owned()
                } else {
                    snapshot
                        .tasks
                        .iter()
                        .map(|t| {
                            let status = if t.anchor.is_none() || t.anchor_status != "valid" {
                                format!("锚点已失效:{}", t.anchor_status)
                            } else if t.needs_refresh {
                                "待重跑".into()
                            } else {
                                "正常".into()
                            };
                            format!("{} ({status}, {}跳)", t.name, t.hops)
                        })
                        .collect::<Vec<_>>()
                        .join("；")
                };
                let body = if snapshot.events.is_empty() {
                    "当前项目为空，尚未导入或引用流水批次。".to_owned()
                } else {
                    report(&snapshot.events)
                };
                let message = format!(
                    "已解锁加密工作库（SQLCipher {ver}，结构 v3）。\n\
                     路径：{}\n\
                     库 ID：{}  |  当前项目：{}（共 {} 个项目）  |  修订号：{}\n\
                     本项目批次：{} 批  |  隔离待核：{} 行  |  待核候选：{} 组  |  已保存任务：{task_list}\n\n{body}",
                    path.display(),
                    snapshot.db_id,
                    snapshot.active_project_id,
                    snapshot.projects.len(),
                    snapshot.revision,
                    snapshot.batches.len(),
                    snapshot.quarantined.len(),
                    snapshot.candidates.len(),
                );
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    review_mode: false,
                    task_events: None,
                    active_task_name: Some(String::new()),
                    run_diff: None,
                    restored_canvas,
                    pending_merge_principal_id: None,
                })
            })(),
            Command::PreviewImport { path } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                self.staged_mapping = None;

                // 先由独立 trace-importer 探测文件：若符合审钱钱标准合同 v1 则直通 P2 严格预检；
                // 否则进入 P2.5 银行原始电子流水（XLSX / XLS / CSV）引导映射确认流程。
                let is_raw = match analyze_file(&path, None) {
                    Ok(analysis) if !analysis.is_standard_contract => {
                        let plan = analysis.default_plan();
                        let message = analysis.format_report(&plan);
                        let sheet_count = analysis.sheet_summaries.len();
                        let selected_sheet = analysis.selected_sheet;
                        let owner_account = plan.owner_account.clone();
                        let owner_name = plan.owner_name.clone();
                        let owner_cards = plan.owner_cards.clone();
                        let reverse_order = plan.reverse_order;
                        let has_conflicts = !analysis.conflicts.is_empty();
                        self.staged_mapping = Some(StagedRawMapping {
                            mapping_seq: seq,
                            db_id: self.db_id.clone(),
                            path: path.clone(),
                            analysis,
                            plan,
                        });
                        let snapshot = self.snapshot()?;
                        return Ok(ResponseBody::RawMappingAnalyzed {
                            snapshot,
                            mapping_seq: seq,
                            sheet_count,
                            selected_sheet,
                            owner_account,
                            owner_name,
                            owner_cards,
                            reverse_order,
                            has_conflicts,
                            message,
                        });
                    }
                    Ok(_) => false,
                    Err(err) => {
                        // 外部规则目录配置错误必须立即显式报错，严禁吞错回退
                        if err.contains("SHENQIANQIAN_RULES_DIR") {
                            return Err(err);
                        }
                        // 对于非标准扩展名（.xls / .csv）直接返回 importer 的结构化错误；
                        // 对于 .xlsx 交回 inspect 以便输出标准全批暂缓报告。
                        let ext = path
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        if ext != "xlsx" {
                            return Err(err);
                        }
                        false
                    }
                };
                let _ = is_raw;

                match inspect(&path, false) {
                    ImportOutcome::Ready(batch) => {
                        let pid = self.active_project_id.clone();
                        let db = self.store.as_ref().ok_or("当前尚未打开任何工作库")?;
                        let dup = db
                            .has_batch_in_project(&pid, &batch)
                            .map_err(|e| e.to_string())?;
                        let id_check = db
                            .check_import_identity_in_project(
                                &pid,
                                &batch.summary.owner_name,
                                "",
                                None,
                            )
                            .map_err(|e| e.to_string())?;
                        let summary = batch.summary.clone();
                        let mut message = summary.format_preview_with_issues(dup, &batch.issues);
                        if let ImportIdentityCheck::SameNameOnlyWarning { warning, .. } = id_check {
                            message.push('\n');
                            message.push_str(&warning);
                        }
                        self.staged = Some(StagedImport {
                            preview_seq: seq,
                            db_id: self.db_id.clone(),
                            project_id: pid,
                            batch,
                            import_identity: None,
                        });
                        let snapshot = self.snapshot()?;
                        Ok(ResponseBody::ImportPreviewed {
                            snapshot,
                            preview_seq: seq,
                            summary,
                            duplicate_in_db: dup,
                            same_id_principal: None,
                            message,
                        })
                    }
                    ImportOutcome::Held { hash, issues } => {
                        Err(ImportOutcome::format_held_report(&path, &hash, &issues))
                    }
                }
            })(),
            Command::UpdateRawMapping {
                mapping_seq,
                sheet_index,
                owner_account,
                owner_name,
                owner_cards,
                reverse_order,
                override_spec,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let Some(mut staged_map) = self.staged_mapping.take() else {
                    return Err("当前没有待调整的原始表映射，请先点击「预览导入」".into());
                };
                if staged_map.mapping_seq != mapping_seq || staged_map.db_id != self.db_id {
                    return Err("映射会话已过期，请重新点击「预览导入」".into());
                }
                if sheet_index != staged_map.analysis.selected_sheet {
                    let re_analysis = analyze_file(&staged_map.path, Some(sheet_index))?;
                    let mut new_plan = re_analysis.default_plan();
                    if !owner_account.trim().is_empty() && new_plan.owner_account.is_empty() {
                        new_plan.owner_account = owner_account.trim().to_owned();
                    }
                    if !owner_name.trim().is_empty() && new_plan.owner_name.is_empty() {
                        new_plan.owner_name = owner_name.trim().to_owned();
                    }
                    if !owner_cards.trim().is_empty() && new_plan.owner_cards.is_empty() {
                        new_plan.owner_cards = owner_cards.trim().to_owned();
                    }
                    staged_map.analysis = re_analysis;
                    staged_map.plan = new_plan;
                } else {
                    staged_map.plan.owner_account = owner_account.trim().to_owned();
                    staged_map.plan.owner_name = owner_name.trim().to_owned();
                    staged_map.plan.owner_cards = owner_cards.trim().to_owned();
                    staged_map.plan.reverse_order = reverse_order;
                    staged_map.plan.confirm_multi_card_merge =
                        !staged_map.analysis.requires_multi_card_confirmation
                            || (!staged_map.plan.owner_account.is_empty()
                                && !staged_map.plan.owner_cards.is_empty());
                    staged_map.plan.column_overrides =
                        parse_override_spec(&override_spec, staged_map.analysis.headers.len())?;
                }
                let (_, eff_conflicts, _) =
                    staged_map.analysis.effective_mappings(&staged_map.plan);
                let message = staged_map.analysis.format_report(&staged_map.plan);
                let sheet_count = staged_map.analysis.sheet_summaries.len();
                let selected_sheet = staged_map.analysis.selected_sheet;
                let owner_out = staged_map.plan.owner_account.clone();
                let name_out = staged_map.plan.owner_name.clone();
                let cards_out = staged_map.plan.owner_cards.clone();
                let rev_out = staged_map.plan.reverse_order;
                let has_conflicts = !eff_conflicts.is_empty();
                staged_map.mapping_seq = seq;
                self.staged_mapping = Some(staged_map);
                let snapshot = self.snapshot()?;
                Ok(ResponseBody::RawMappingAnalyzed {
                    snapshot,
                    mapping_seq: seq,
                    sheet_count,
                    selected_sheet,
                    owner_account: owner_out,
                    owner_name: name_out,
                    owner_cards: cards_out,
                    reverse_order: rev_out,
                    has_conflicts,
                    message,
                })
            })(),
            Command::ConfirmRawMapping {
                mapping_seq,
                owner_account,
                owner_name,
                owner_cards,
                reverse_order,
                override_spec,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let Some(staged_map) = self.staged_mapping.as_mut() else {
                    return Err("当前没有待确认的原始表映射，请先点击「预览导入」".into());
                };
                if staged_map.mapping_seq != mapping_seq || staged_map.db_id != self.db_id {
                    return Err("映射会话已过期，请重新点击「预览导入」".into());
                }
                staged_map.plan.owner_account = owner_account.trim().to_owned();
                staged_map.plan.owner_name = owner_name.trim().to_owned();
                staged_map.plan.owner_cards = owner_cards.trim().to_owned();
                staged_map.plan.reverse_order = reverse_order;
                staged_map.plan.confirm_multi_card_merge =
                    !staged_map.analysis.requires_multi_card_confirmation
                        || (!staged_map.plan.owner_account.is_empty()
                            && !staged_map.plan.owner_cards.is_empty());
                staged_map.plan.column_overrides =
                    parse_override_spec(&override_spec, staged_map.analysis.headers.len())?;
                let std_wb = materialize(&staged_map.analysis, &staged_map.plan)?;
                let src_path = staged_map.path.clone();
                let extracted_id_raw = staged_map.analysis.extracted_meta.id_number_raw.clone();
                let extracted_id_type = staged_map
                    .analysis
                    .extracted_meta
                    .id_type
                    .as_ref()
                    .map(|m| m.value.clone())
                    .unwrap_or_default();
                let extracted_bank = staged_map
                    .analysis
                    .extracted_meta
                    .bank_name
                    .as_ref()
                    .map(|m| m.value.clone())
                    .unwrap_or_default();
                let extracted_cards: Vec<String> = staged_map
                    .plan
                    .owner_cards
                    .split([',', '，', ';', '；'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                let raw_filename = staged_map
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let plan_owner_acct = staged_map.plan.owner_account.clone();
                let plan_owner_name = staged_map.plan.owner_name.clone();
                match inspect_standard_workbook(&std_wb) {
                    ImportOutcome::Ready(mut batch) => {
                        if !raw_filename.is_empty() {
                            batch.source_filename = raw_filename;
                        }
                        let pid = self.active_project_id.clone();
                        let db = self.store.as_ref().ok_or("当前尚未打开任何工作库")?;
                        let dup = db
                            .has_batch_in_project(&pid, &batch)
                            .map_err(|e| e.to_string())?;
                        let id_check = db
                            .check_import_identity_in_project(
                                &pid,
                                &plan_owner_name,
                                &extracted_id_type,
                                extracted_id_raw
                                    .as_ref()
                                    .map(SensitiveValue::expose_for_encrypted_store),
                            )
                            .map_err(|e| e.to_string())?;
                        let summary = batch.summary.clone();
                        let mut message = summary.format_preview_with_issues(dup, &batch.issues);
                        if std_wb.excluded_footer_count > 0 {
                            message.push_str(&format!(
                                "\n（本次映射已显式排除 {} 行尾部合计/附注行）",
                                std_wb.excluded_footer_count
                            ));
                        }
                        let mut matched_principal = None;
                        let mut same_id_principal = None;
                        match id_check {
                            ImportIdentityCheck::SameIdNumberMatch {
                                existing, prompt, ..
                            } => {
                                message.push('\n');
                                message.push_str(&prompt);
                                same_id_principal =
                                    Some((existing.id.clone(), existing.name.clone()));
                                matched_principal = Some(existing);
                            }
                            ImportIdentityCheck::SameNameOnlyWarning { warning, .. } => {
                                message.push('\n');
                                message.push_str(&warning);
                            }
                            ImportIdentityCheck::None => {}
                        }
                        let import_identity =
                            if matched_principal.is_some() || !plan_owner_acct.is_empty() {
                                Some(StagedImportIdentity {
                                    owner_account: if plan_owner_acct.is_empty() {
                                        summary.owner.clone()
                                    } else {
                                        plan_owner_acct
                                    },
                                    owner_name: plan_owner_name,
                                    bank_name: extracted_bank,
                                    cards: extracted_cards,
                                    matched_principal,
                                })
                            } else {
                                None
                            };
                        self.staged = Some(StagedImport {
                            preview_seq: seq,
                            db_id: self.db_id.clone(),
                            project_id: pid,
                            batch,
                            import_identity,
                        });
                        let snapshot = self.snapshot()?;
                        Ok(ResponseBody::ImportPreviewed {
                            snapshot,
                            preview_seq: seq,
                            summary,
                            duplicate_in_db: dup,
                            same_id_principal,
                            message,
                        })
                    }
                    ImportOutcome::Held { hash, issues } => {
                        Err(ImportOutcome::format_held_report(&src_path, &hash, &issues))
                    }
                }
            })(),
            Command::ExportStandardXlsx {
                mapping_seq,
                out_path,
                owner_account,
                owner_name,
                owner_cards,
                reverse_order,
                override_spec,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let Some(staged_map) = self.staged_mapping.as_mut() else {
                    return Err("当前没有可导出的原始表映射，请先预览银行原始表".into());
                };
                if staged_map.mapping_seq != mapping_seq || staged_map.db_id != self.db_id {
                    return Err("映射会话已过期，请重新点击「预览导入」".into());
                }
                staged_map.plan.owner_account = owner_account.trim().to_owned();
                staged_map.plan.owner_name = owner_name.trim().to_owned();
                staged_map.plan.owner_cards = owner_cards.trim().to_owned();
                staged_map.plan.reverse_order = reverse_order;
                staged_map.plan.confirm_multi_card_merge =
                    !staged_map.analysis.requires_multi_card_confirmation
                        || (!staged_map.plan.owner_account.is_empty()
                            && !staged_map.plan.owner_cards.is_empty());
                staged_map.plan.column_overrides =
                    parse_override_spec(&override_spec, staged_map.analysis.headers.len())?;
                let std_wb = materialize(&staged_map.analysis, &staged_map.plan)?;
                std_wb.export_standard_xlsx(&out_path)?;
                Ok(ResponseBody::DiagnosticText {
                    message: format!(
                        "已导出审钱钱标准合同 v1 工作簿留底：\n  输出路径：{}\n  记录数：{} 行（含有效/待核）\n  原件摘要 (SHA-256)：{}\n\n提示：您仍可直接点击「按映射预检」将本文件导入当前工作库，或日后直接导入上述标准表。",
                        out_path.display(),
                        std_wb.rows.len(),
                        std_wb.original_hash
                    ),
                })
            })(),
            Command::CommitImport { preview_seq } => self.commit_staged_import(
                exp_db,
                expected_revision,
                preview_seq,
                ImportIdentityDecision::None,
            ),
            Command::CommitImportWithIdentity {
                preview_seq,
                decision,
            } => self.commit_staged_import(exp_db, expected_revision, preview_seq, decision),
            Command::CancelImport => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                self.staged_mapping = None;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    "已取消本次导入，未向工作库写入任何数据。".into(),
                ))
            })(),
            Command::ReviewCandidates => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let snapshot = self.snapshot()?;
                let message = snapshot.format_candidate_panel(0);
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    review_mode: true,
                    task_events: None,
                    active_task_name: None,
                    run_diff: None,
                    restored_canvas: None,
                    pending_merge_principal_id: None,
                })
            })(),
            Command::DecideCandidate { a, b, kind, reason } => {
                (|| -> Result<ResponseBody, String> {
                    self.check_context(exp_db, expected_revision)?;
                    self.staged = None;
                    let pid = self.active_project_id.clone();
                    let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                    db.decide_in_project(&pid, &a, &b, kind, &reason, expected_revision)
                        .map_err(|e| e.to_string())?;
                    let snapshot = self.snapshot()?;
                    let verb = match kind {
                        ReviewKind::Confirmed => "已确认为同一笔",
                        ReviewKind::Distinct => "已标为不同笔",
                    };
                    let reason_text = if reason.trim().is_empty() {
                        "（未填理由）"
                    } else {
                        reason.trim()
                    };
                    let message = format!(
                        "{verb}（项目 {pid} · 修订号 {}，理由：{reason_text}）。\n\n{}",
                        snapshot.revision,
                        snapshot.format_candidate_panel(0)
                    );
                    Ok(ResponseBody::Updated {
                        snapshot,
                        message,
                        review_mode: true,
                        task_events: None,
                        active_task_name: None,
                        run_diff: None,
                        restored_canvas: None,
                        pending_merge_principal_id: None,
                    })
                })()
            }
            Command::UndoDecision { a, b } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                db.undo_decision_in_project(&pid, &a, &b, expected_revision)
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                let message = format!(
                    "已撤销复核决定（项目 {pid} · 修订号 {}），相关候选已恢复未决状态。\n\n{}",
                    snapshot.revision,
                    snapshot.format_candidate_panel(0)
                );
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    review_mode: true,
                    task_events: None,
                    active_task_name: None,
                    run_diff: None,
                    restored_canvas: None,
                    pending_merge_principal_id: None,
                })
            })(),
            Command::ShowQuarantine => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let snapshot = self.snapshot()?;
                let message = snapshot.format_quarantine_panel();
                Ok(mk_updated(snapshot, message))
            })(),
            Command::SaveTask { name, anchor, hops } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let name = name.trim().to_owned();
                let anchor = anchor.trim().to_owned();
                if name.is_empty() {
                    return Err("任务名称不能为空".into());
                }
                if anchor.is_empty() {
                    return Err("请填写或自动填入锚点行 ID（格式：批次摘要:物理行号）".into());
                }
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let saved = db
                    .save_task_in_project(&pid, &name, &anchor, hops, None, expected_revision)
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                let missing_txt = if saved.missing_counterparties.is_empty() {
                    "无".into()
                } else {
                    saved.missing_counterparties.join("、")
                };
                Ok(mk_updated(
                    snapshot,
                    format!(
                        "已保存项目「{pid}」命名任务「{name}」：锚点 {anchor}，最大跳数 {hops}，规则版本 {}，固定批次 {} 个，当前待补对手：{missing_txt}。",
                        saved.rule_version,
                        saved.scope_batches.len()
                    ),
                ))
            })(),
            Command::RunTask { name } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let name = name.trim().to_owned();
                if name.is_empty() {
                    return Err("请输入要运行的任务名称".into());
                }
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let res = db
                    .run_task_in_project(&pid, &name, expected_revision)
                    .map_err(|e| e.to_string())?;
                let restored_canvas = db.load_canvas(&pid, &name).map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                let message = format!(
                    "前次修订 {:?} · 时序候选\n{}",
                    res.prev_revision,
                    report(&res.events)
                );
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    review_mode: false,
                    task_events: Some(res.events),
                    active_task_name: Some(name),
                    run_diff: Some(res.diff),
                    restored_canvas,
                    pending_merge_principal_id: None,
                })
            })(),
            Command::CheckTaskImpact { name } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_ref().ok_or("当前尚未打开任何工作库")?;
                let imp = db
                    .task_impact_in_project(&pid, name.trim())
                    .map_err(|e| e.to_string())?;
                Ok(ResponseBody::DiagnosticText {
                    message: imp.summary,
                })
            })(),
            Command::SaveCanvas { task_name, canvas } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let tname = task_name.trim().to_owned();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                db.save_canvas(&pid, &tname, &canvas, expected_revision)
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                let label = if tname.is_empty() {
                    "项目默认画布".to_owned()
                } else {
                    format!("任务「{tname}」画布")
                };
                Ok(ResponseBody::CanvasSaved {
                    snapshot,
                    message: format!(
                        "已保存项目「{pid}」的{label}（固定点 {} 个，隐藏点 {} 个，缩放 {:.0}%，按人折叠={}）。",
                        canvas.pinned_positions.len(),
                        canvas.hidden_nodes.len(),
                        canvas.zoom * 100.0,
                        canvas.fold_by_principal
                    ),
                })
            })(),
            Command::PreviewDeleteBatch { hash } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let db = self.store.as_ref().ok_or("当前尚未打开任何工作库")?;
                let imp = db.preview_delete_batch(&hash).map_err(|e| e.to_string())?;
                Ok(ResponseBody::DiagnosticText {
                    message: format!(
                        "{}\n如确认执行物理删除，请再次点击「确认删末批」。",
                        imp.summary
                    ),
                })
            })(),
            Command::DeleteBatch { hash } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                match expected_revision {
                    Some(exp) => db.delete_if_revision(&hash, exp),
                    None => db.delete(&hash),
                }
                .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                let rev = snapshot.revision;
                let body = if snapshot.events.is_empty() {
                    "当前项目已无剩余观察记录。".to_owned()
                } else {
                    report(&snapshot.events)
                };
                Ok(mk_updated(
                    snapshot,
                    format!(
                        "已物理删除本机批次 {} 及全部关联观察、配对、派生运行明细与缓存（修订号 {rev}）。\n\n{body}",
                        &hash[..hash.len().min(12)],
                    ),
                ))
            })(),
            Command::CreateProject {
                id,
                name,
                fiscal_year,
                description,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                self.staged_mapping = None;
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let p = db
                    .create_project(&id, &name, fiscal_year, &description)
                    .map_err(|e| e.to_string())?;
                self.active_project_id = p.id.clone();
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    format!(
                        "已新建并切换至项目「{}」（{}，UID={}）。该项目与本机其他项目在 SQL 查询层完全隔离，当前引用批次 0 批。",
                        p.id, p.name, p.uid
                    ),
                ))
            })(),
            Command::SwitchProject { project_id } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.clear_ephemeral_staged();
                let target = project_id.trim().to_owned();
                let db = self.store.as_ref().ok_or("当前尚未打开任何工作库")?;
                let _ = db.project_revision(&target).map_err(|e| e.to_string())?;
                self.active_project_id = target.clone();
                let snapshot = self.snapshot()?;
                let restored_canvas = snapshot.saved_project_canvas.clone();
                let body = if snapshot.events.is_empty() {
                    "该项目当前暂无引用批次（严禁读入其他无关项目数据）。".to_owned()
                } else {
                    report(&snapshot.events)
                };
                Ok(ResponseBody::Updated {
                    snapshot: snapshot.clone(),
                    message: format!(
                        "已切换至项目「{target}」（引用批次 {} 批，观察 {} 行，人员 {} 人，任务 {} 个）。\n\n{body}",
                        snapshot.batches.len(),
                        snapshot.row_count,
                        snapshot.principals.len(),
                        snapshot.tasks.len()
                    ),
                    review_mode: false,
                    task_events: None,
                    active_task_name: None,
                    run_diff: None,
                    restored_canvas,
                    pending_merge_principal_id: None,
                })
            })(),
            Command::ListReferenceCatalog => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_ref().ok_or("当前尚未打开任何工作库")?;
                let projects = db.projects().map_err(|e| e.to_string())?;
                let catalog = db
                    .list_referenceable_batches(&pid)
                    .map_err(|e| e.to_string())?;
                let mut s = format!(
                    "【可引用历史批次目录 · 当前项目：{pid}】\n\
                     常规工作区不加载无关项目数据；以下目录按需读取最小索引。\n\n1. 本机项目：\n",
                );
                for p in &projects {
                    let mark = if p.id == pid { "▶ " } else { "  " };
                    let yr = p
                        .fiscal_year
                        .map(|y| format!("{y}年"))
                        .unwrap_or_else(|| "跨年".into());
                    s.push_str(&format!(
                        "{mark}{}（{yr}）· 批次 {} 批 · 修订 {}\n",
                        p.name, p.batch_count, p.revision
                    ));
                }
                s.push_str(
                    "\n2. 本机历史批次（下一步：在左侧勾选待引入批次、填写引用目的，依次点击「预检选中引用」「确认引用」）：\n",
                );
                if catalog.is_empty() {
                    s.push_str("  （本机尚无已导入批次）\n");
                }
                for e in &catalog {
                    let tag = if e.already_in_target_project {
                        "[已在当前项目]"
                    } else {
                        "[可勾选引用]"
                    };
                    let period = if e.period_summary.is_empty() {
                        "未记录"
                    } else {
                        e.period_summary.as_str()
                    };
                    s.push_str(&format!(
                        "  - {tag} 本方：{} · {} 行 · 期间：{period} · 原属项目：{} · 取得日期：{}\n",
                        e.owner,
                        e.row_count,
                        e.origin_project_id,
                        e.acquired_at.get(..10).unwrap_or(&e.acquired_at)
                    ));
                }
                Ok(ResponseBody::CatalogLoaded {
                    entries: catalog,
                    message: s,
                })
            })(),
            Command::PreviewReferenceBatch {
                batch_query,
                purpose,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged_reference = None;
                let pid = self.active_project_id.clone();
                let db = self.store.as_ref().ok_or("当前尚未打开任何工作库")?;
                let (entry, prompt) = db
                    .preview_reference_batch(&pid, &batch_query, &purpose)
                    .map_err(|e| e.to_string())?;
                self.staged_reference = Some(StagedReference {
                    ref_seq: seq,
                    db_id: self.db_id.clone(),
                    target_project_id: pid,
                    batch_hash: entry.batch_hash,
                    purpose: purpose.trim().to_owned(),
                });
                Ok(ResponseBody::ReferencePreviewed {
                    ref_seq: seq,
                    message: prompt,
                })
            })(),
            Command::ConfirmReferenceBatch { ref_seq } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let Some(staged_ref) = self.staged_reference.take() else {
                    return Err("当前没有待确认的历史批次引用预检，请先点击「预检引用」".into());
                };
                if staged_ref.ref_seq != ref_seq
                    || staged_ref.db_id != self.db_id
                    || staged_ref.target_project_id != self.active_project_id
                {
                    return Err("引用预检会话已过期，请重新点击「预检引用」".into());
                }
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let r = db
                    .reference_batch_into_project(
                        &staged_ref.target_project_id,
                        &staged_ref.batch_hash,
                        &staged_ref.purpose,
                        expected_revision,
                    )
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    format!(
                        "已确认引用历史批次 {} 至项目「{}」（原属来源项目：{}，取得时间：{}，引用目的：{}，未改写原来源）。",
                        &r.batch_hash[..r.batch_hash.len().min(12)],
                        r.project_id,
                        r.source_project_id,
                        r.acquired_at,
                        r.purpose
                    ),
                ))
            })(),
            Command::CancelReferenceBatch => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged_reference = None;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    "已取消历史批次引用，未向当前项目写入任何引用关系。".into(),
                ))
            })(),
            Command::PreviewUnlinkBatch { batch_hash } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_ref().ok_or("当前尚未打开任何工作库")?;
                let imp = db
                    .preview_unlink_batch(&pid, batch_hash.trim())
                    .map_err(|e| e.to_string())?;
                Ok(ResponseBody::DiagnosticText {
                    message: format!(
                        "{}\n如确认解除当前项目引用，请再次点击「确认解除引用」。",
                        imp.summary
                    ),
                })
            })(),
            Command::UnlinkBatch { batch_hash } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                db.unlink_batch_from_project(&pid, batch_hash.trim(), expected_revision)
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    format!(
                        "已从项目「{pid}」解除批次 {} 的引用并清理本项目派生缓存与相关运行明细。\n提示：本机底层批次数据仍保留，其他项目引用不受影响。",
                        &batch_hash[..batch_hash.len().min(12)]
                    ),
                ))
            })(),
            Command::ShowPersonnel => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_ref().ok_or("当前尚未打开任何工作库")?;
                let text = db
                    .format_personnel_report(&pid)
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(snapshot, text))
            })(),
            Command::RegisterPrincipal {
                name,
                kind,
                id_type,
                id_number_raw,
                phone_masked,
                notes,
                confirm_merge_principal_id,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged_principal_merge = None;
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let hint = db
                    .register_principal(
                        &pid,
                        &name,
                        &kind,
                        &id_type,
                        &id_number_raw,
                        &phone_masked,
                        &notes,
                        confirm_merge_principal_id.as_deref(),
                        expected_revision,
                    )
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                match hint {
                    IdentityMatchHint::Created(p) => {
                        let kind_zh = if p.kind == "org" {
                            "机构"
                        } else {
                            "自然人"
                        };
                        let id_zh = if p.id_number_masked.is_empty() {
                            "未录证件（身份待核）".to_owned()
                        } else {
                            format!("{} {}（待核实）", p.id_type, p.id_number_masked)
                        };
                        Ok(mk_updated(
                            snapshot,
                            format!(
                                "已登记{kind_zh}主体「{}」（{id_zh}）。\n下一步：核对证件底档后点击「人工核实身份」。",
                                p.name
                            ),
                        ))
                    }
                    IdentityMatchHint::MergedConfirmed(p) => {
                        let kind_zh = if p.kind == "org" {
                            "机构"
                        } else {
                            "自然人"
                        };
                        Ok(mk_updated(
                            snapshot,
                            format!(
                                "已人工确认归并至已有{kind_zh}主体「{}」（证件脱敏：{}）。",
                                p.name, p.id_number_masked
                            ),
                        ))
                    }
                    IdentityMatchHint::SameIdNumberRequiresConfirm {
                        existing, prompt, ..
                    } => {
                        // 在后台写线程内存暂存待归并敏感证件值（界面输入框已清空，点击「确认归并」绝不会误建新人员）
                        self.staged_principal_merge = Some(StagedPrincipalMerge {
                            db_id: self.db_id.clone(),
                            project_id: pid,
                            existing_principal_id: existing.id.clone(),
                            name,
                            kind,
                            id_type,
                            id_number_raw: SensitiveValue::new(id_number_raw),
                            phone_masked,
                            notes,
                        });
                        Ok(ResponseBody::Updated {
                            snapshot,
                            message: format!(
                                "{prompt}\n下一步：核对后点击「确认同证归并」归入已有主体「{}」，或点击「拒绝归并」放弃。",
                                existing.name
                            ),
                            review_mode: false,
                            task_events: None,
                            active_task_name: None,
                            run_diff: None,
                            restored_canvas: None,
                            pending_merge_principal_id: Some(existing.id),
                        })
                    }
                    IdentityMatchHint::CreatedWithSameNameWarning { warning, .. } => {
                        Ok(mk_updated(snapshot, warning))
                    }
                }
            })(),
            Command::ConfirmPrincipalMerge {
                existing_principal_id,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let Some(staged) = self.staged_principal_merge.take() else {
                    return Err(
                        "当前没有待确认的同证件归并会话，请先点击「登记主体」触发同证件比对".into(),
                    );
                };
                if staged.db_id != self.db_id
                    || staged.project_id != self.active_project_id
                    || staged.existing_principal_id != existing_principal_id
                {
                    return Err("待归并会话已过期或项目已切换，请重新登记核对".into());
                }
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let hint = db
                    .register_principal(
                        &pid,
                        &staged.name,
                        &staged.kind,
                        &staged.id_type,
                        staged.id_number_raw.expose_for_encrypted_store(),
                        &staged.phone_masked,
                        &staged.notes,
                        Some(&staged.existing_principal_id),
                        expected_revision,
                    )
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                match hint {
                    IdentityMatchHint::MergedConfirmed(p) => {
                        let kind_zh = if p.kind == "org" {
                            "机构"
                        } else {
                            "自然人"
                        };
                        Ok(mk_updated(
                            snapshot,
                            format!(
                                "已人工确认归并至已有{kind_zh}主体「{}」（证件脱敏：{}，未新建重复主体）。",
                                p.name, p.id_number_masked
                            ),
                        ))
                    }
                    _ => Err("确认归并未能匹配到原主体，已中止以防误建新主体".into()),
                }
            })(),
            Command::RejectPrincipalMerge => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged_principal_merge = None;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    "已按人工决定拒绝同证件归并，未修改已有主体且未新建重复主体。".into(),
                ))
            })(),
            Command::RegisterAccount {
                ledger_key,
                bank_name,
                account_name,
                master_account,
                principal_id,
                source_basis,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let acct = db
                    .register_account(
                        &pid,
                        &ledger_key,
                        &bank_name,
                        &account_name,
                        master_account.as_deref(),
                        principal_id.as_deref(),
                        &source_basis,
                        true,
                        expected_revision,
                    )
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                let bank_zh = if acct.bank_name.is_empty() {
                    "未填开户行"
                } else {
                    acct.bank_name.as_str()
                };
                let master_zh = acct
                    .master_account
                    .as_deref()
                    .filter(|m| !m.is_empty())
                    .map(|m| format!("，主账号 {m}"))
                    .unwrap_or_else(|| "（主账号待补）".into());
                Ok(mk_updated(
                    snapshot,
                    format!(
                        "已登记账户：{bank_zh} · {}{master_zh}。\n下一步：选中对应已核主体后点击「核实账户归属」。",
                        acct.ledger_key
                    ),
                ))
            })(),
            Command::UnlinkAccountFromPrincipal { account_id, reason } => {
                (|| -> Result<ResponseBody, String> {
                    self.check_context(exp_db, expected_revision)?;
                    let pid = self.active_project_id.clone();
                    let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                    db.unlink_account_from_principal(&pid, &account_id, &reason, expected_revision)
                        .map_err(|e| e.to_string())?;
                    let snapshot = self.snapshot()?;
                    Ok(mk_updated(
                        snapshot,
                        format!(
                            "已解除该账户的人员/机构关联（原因：{}，原始流水未改动）。",
                            if reason.trim().is_empty() {
                                "人工撤销"
                            } else {
                                reason.trim()
                            }
                        ),
                    ))
                })()
            }
            Command::BackfillMasterAccount {
                account_id,
                master_account,
                source_basis,
                valid_from,
                valid_to,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let acct = db
                    .backfill_master_account(
                        &pid,
                        &account_id,
                        &master_account,
                        &source_basis,
                        &valid_from,
                        &valid_to,
                        expected_revision,
                    )
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    format!(
                        "已为账簿 {} 补全主账号 {}（原流水记录未修改）。",
                        acct.ledger_key,
                        acct.master_account.as_deref().unwrap_or("")
                    ),
                ))
            })(),
            Command::BindCard {
                account_id,
                card_no,
                valid_from,
                valid_to,
                source_basis,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let card = db
                    .bind_card(
                        &pid,
                        &account_id,
                        &card_no,
                        &valid_from,
                        &valid_to,
                        &source_basis,
                        expected_revision,
                    )
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    format!(
                        "已登记待确认卡号 {}。\n下一步：选中该卡后点击「确认选中卡」，确认后才参与跨卡镜像召回。",
                        card.card_no
                    ),
                ))
            })(),
            Command::ConfirmCard { card_id } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                db.confirm_card(&pid, &card_id, expected_revision)
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    "已人工确认该卡-账归属（跨卡候选召回已启用，仍须人工复核镜像）。".into(),
                ))
            })(),
            Command::RevokeCard { card_id, reason } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                db.revoke_card(&pid, &card_id, &reason, expected_revision)
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    "已撤销该卡-账归属（跨卡候选召回已停用，受影响判断已挂起复核，原始流水未改动）。".into(),
                ))
            })(),
            Command::VerifyPrincipalIdentity {
                principal_id,
                id_type,
                id_number_raw,
                basis,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let raw_opt = if id_number_raw.trim().is_empty() {
                    None
                } else {
                    Some(id_number_raw.as_str())
                };
                let p = db
                    .verify_principal_identity(
                        &pid,
                        &principal_id,
                        &id_type,
                        raw_opt,
                        &basis,
                        expected_revision,
                    )
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    format!(
                        "已完成主体「{}」身份核实（{} {} · 依据：{}）。\n下一步：选中名下账户点击「核实账户归属」。",
                        p.name, p.id_type, p.id_number_masked, p.identity_basis
                    ),
                ))
            })(),
            Command::RevokePrincipalIdentity {
                principal_id,
                reason,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let suspended = db
                    .revoke_principal_identity(&pid, &principal_id, &reason, expected_revision)
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    format!(
                        "已撤销该主体身份核实（理由：{}，名下账户恢复分列，挂起 {suspended} 条相关判断，原始流水未改动）。",
                        reason.trim()
                    ),
                ))
            })(),
            Command::LinkAccountToPrincipal {
                account_id,
                principal_id,
                source_basis,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                db.link_account_to_principal(
                    &pid,
                    &account_id,
                    &principal_id,
                    &source_basis,
                    expected_revision,
                )
                .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    "已将账户关联至选中主体（仅关联不自动视为已核实）。\n下一步：核对证件与开户依据后点击「核实账户归属」。".into(),
                ))
            })(),
            Command::VerifyAccountIdentity {
                account_id,
                principal_id,
                basis,
            } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let pid = self.active_project_id.clone();
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let acct = db
                    .verify_account_identity(
                        &pid,
                        &account_id,
                        &principal_id,
                        &basis,
                        expected_revision,
                    )
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(mk_updated(
                    snapshot,
                    format!(
                        "已完成账户 {} 归属核实（依据：{}）。\n下一步：返回分析工作台可切换「按主体折叠」查看合并视图，原始流水保持不变。",
                        acct.ledger_key, acct.identity_basis
                    ),
                ))
            })(),
            Command::RevokeAccountIdentity { account_id, reason } => {
                (|| -> Result<ResponseBody, String> {
                    self.check_context(exp_db, expected_revision)?;
                    let pid = self.active_project_id.clone();
                    let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                    let suspended = db
                        .revoke_account_identity(&pid, &account_id, &reason, expected_revision)
                        .map_err(|e| e.to_string())?;
                    let snapshot = self.snapshot()?;
                    Ok(mk_updated(
                        snapshot,
                        format!(
                            "已撤销该账户归属核实（理由：{}，已恢复账户分列，挂起 {suspended} 条判断，原始流水未改动）。",
                            reason.trim()
                        ),
                    ))
                })()
            }
            Command::ShowAll => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let snapshot = self.snapshot()?;
                let restored_canvas = snapshot.saved_project_canvas.clone();
                let message = if snapshot.events.is_empty() {
                    "当前项目暂无观察记录。请选择标准 XLSX 后点击「预览导入」，或引用本机历史批次。"
                        .to_owned()
                } else {
                    report(&snapshot.events)
                };
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    review_mode: false,
                    task_events: None,
                    active_task_name: Some(String::new()),
                    run_diff: None,
                    restored_canvas,
                    pending_merge_principal_id: None,
                })
            })(),
            Command::RunCryptoSelfTest {
                out_path,
                fixture_a,
            } => probe::run_crypto_selftest(&out_path, &fixture_a)
                .map(|message| ResponseBody::DiagnosticText { message }),
        };

        Some(Response {
            seq,
            db_id: self.db_id.clone(),
            revision: self.revision,
            is_db_switch,
            result,
        })
    }
}

pub struct WorkerHandle {
    tx: Sender<Request>,
    join: Option<JoinHandle<()>>,
}

impl WorkerHandle {
    pub fn spawn<F>(on_response: F) -> Self
    where
        F: Fn(Response) + Send + 'static,
    {
        let (tx, rx): (Sender<Request>, Receiver<Request>) = mpsc::channel();
        let join = thread::Builder::new()
            .name("sqq-db-writer".into())
            .spawn(move || {
                let mut engine = WorkerEngine::new();
                while let Ok(req) = rx.recv() {
                    match engine.handle(req) {
                        Some(resp) => on_response(resp),
                        None => break,
                    }
                }
            })
            .expect("启动后台单写线程失败");
        Self {
            tx,
            join: Some(join),
        }
    }

    pub fn send(&self, req: Request) -> Result<(), String> {
        self.tx.send(req).map_err(|_| "后台写线程已退出".to_owned())
    }

    pub fn shutdown(&mut self) {
        let _ = self.tx.send(Request {
            seq: u64::MAX,
            expected_db_id: None,
            expected_revision: None,
            cmd: Command::Shutdown,
        });
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::process::{Command as ProcCommand, Stdio};
    use std::sync::mpsc;

    fn temp_db(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "shenqianqian-p1-{tag}-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn sha256(path: &PathBuf) -> String {
        format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
    }

    fn spawn_sync() -> (WorkerHandle, mpsc::Receiver<Response>, ResponseGuard) {
        let (tx, rx) = mpsc::channel();
        let handle = WorkerHandle::spawn(move |resp| {
            let _ = tx.send(resp);
        });
        (handle, rx, ResponseGuard::default())
    }

    fn call(
        handle: &WorkerHandle,
        rx: &mpsc::Receiver<Response>,
        guard: &mut ResponseGuard,
        cmd: Command,
    ) -> Response {
        let seq = guard.next_request_seq();
        let expected_db_id = (!guard.active_db_id.is_empty()).then(|| guard.active_db_id.clone());
        let expected_revision = (!guard.active_db_id.is_empty()).then_some(guard.active_revision);
        handle
            .send(Request {
                seq,
                expected_db_id,
                expected_revision,
                cmd,
            })
            .unwrap();
        let resp = rx.recv().unwrap();
        assert!(guard.accept(&resp));
        resp
    }

    #[test]
    fn guard_rejects_stale_seq_and_old_db_responses() {
        let mut guard = ResponseGuard::default();
        let s1 = guard.next_request_seq();
        let s2 = guard.next_request_seq();
        let r2 = Response {
            seq: s2,
            db_id: "db-new".into(),
            revision: 3,
            is_db_switch: true,
            result: Ok(ResponseBody::DiagnosticText {
                message: "ok".into(),
            }),
        };
        assert!(guard.accept(&r2));
        let stale_seq = Response {
            seq: s1,
            db_id: "db-new".into(),
            revision: 2,
            is_db_switch: false,
            result: Ok(ResponseBody::DiagnosticText {
                message: "stale".into(),
            }),
        };
        assert!(!guard.accept(&stale_seq));
        let s3 = guard.next_request_seq();
        let stale_db = Response {
            seq: s3,
            db_id: "db-old".into(),
            revision: 9,
            is_db_switch: false,
            result: Ok(ResponseBody::DiagnosticText {
                message: "old db".into(),
            }),
        };
        assert!(!guard.accept(&stale_db));
    }

    #[test]
    fn new_encrypted_db_is_empty_wrong_key_never_overwrites_and_cancel_writes_nothing() {
        let db_path = temp_db("empty-cancel");
        let fixture_a = probe::resolve_fixture("A.xlsx");
        let fixture_bad = probe::resolve_fixture("bad.xlsx");
        let (mut handle, rx, mut guard) = spawn_sync();

        let resp = call(
            &handle,
            &rx,
            &mut guard,
            Command::CreateEncryptedDb {
                path: db_path.clone(),
                key: "correct-p1-key".into(),
            },
        );
        let ResponseBody::Updated { snapshot, .. } = resp.result.unwrap() else {
            panic!("expected Updated");
        };
        assert_eq!(snapshot.row_count, 0);
        assert_eq!(snapshot.batches.len(), 0);
        assert_eq!(snapshot.revision, 0);

        let prev = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewImport {
                path: fixture_a.clone(),
            },
        );
        let ResponseBody::ImportPreviewed {
            summary,
            duplicate_in_db,
            ..
        } = prev.result.unwrap()
        else {
            panic!("expected ImportPreviewed");
        };
        assert_eq!(summary.owner, "A");
        assert_eq!(summary.row_count, 4);
        assert_eq!(summary.inflow_total, 100_000_000);
        assert_eq!(summary.outflow_total, 100_000_000);
        assert!(!duplicate_in_db);

        let canceled = call(&handle, &rx, &mut guard, Command::CancelImport);
        let ResponseBody::Updated { snapshot, .. } = canceled.result.unwrap() else {
            panic!("expected Updated");
        };
        assert_eq!(snapshot.row_count, 0);
        assert_eq!(snapshot.revision, 0);

        let bad = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewImport { path: fixture_bad },
        );
        let bad_err = bad.result.unwrap_err();
        assert!(bad_err.contains("BALANCE_BREAK"));
        assert!(bad_err.contains("余额断点"));

        handle.shutdown();
        let before_hash = sha256(&db_path);
        let (mut handle2, rx2, mut guard2) = spawn_sync();
        let dup_create = call(
            &handle2,
            &rx2,
            &mut guard2,
            Command::CreateEncryptedDb {
                path: db_path.clone(),
                key: "other-key".into(),
            },
        );
        assert!(dup_create.result.is_err());
        assert_eq!(sha256(&db_path), before_hash);

        let wrong_unlock = call(
            &handle2,
            &rx2,
            &mut guard2,
            Command::UnlockEncryptedDb {
                path: db_path.clone(),
                key: "wrong-key".into(),
            },
        );
        assert!(wrong_unlock.result.is_err());
        assert_eq!(sha256(&db_path), before_hash);

        handle2.shutdown();
        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn persistent_lifecycle_matches_ledger_cli_exact_output() {
        let gui_db = temp_db("gui-parity");
        let cli_db = temp_db("cli-parity");
        let fixture_a = probe::resolve_fixture("A.xlsx");
        let fixture_b = probe::resolve_fixture("B.xlsx");
        let key = "synthetic-demo-only";

        let (mut h1, rx1, mut g1) = spawn_sync();
        call(
            &h1,
            &rx1,
            &mut g1,
            Command::CreateEncryptedDb {
                path: gui_db.clone(),
                key: key.into(),
            },
        )
        .result
        .unwrap();

        let prev_a = call(
            &h1,
            &rx1,
            &mut g1,
            Command::PreviewImport {
                path: fixture_a.clone(),
            },
        );
        let ResponseBody::ImportPreviewed { preview_seq, .. } = prev_a.result.unwrap() else {
            panic!("expected preview A");
        };
        let commit_a = call(&h1, &rx1, &mut g1, Command::CommitImport { preview_seq });
        let ResponseBody::Updated { snapshot, .. } = commit_a.result.unwrap() else {
            panic!("expected commit A");
        };
        let anchor = snapshot.first_inflow_row_id.clone().unwrap();

        call(
            &h1,
            &rx1,
            &mut g1,
            Command::SaveTask {
                name: "sample".into(),
                anchor: anchor.clone(),
                hops: 3,
            },
        )
        .result
        .unwrap();
        let run1 = call(
            &h1,
            &rx1,
            &mut g1,
            Command::RunTask {
                name: "sample".into(),
            },
        );
        let ResponseBody::Updated {
            message: gui_after_a,
            ..
        } = run1.result.unwrap()
        else {
            panic!("expected run1");
        };
        h1.shutdown();

        let (mut h2, rx2, mut g2) = spawn_sync();
        let unlocked = call(
            &h2,
            &rx2,
            &mut g2,
            Command::UnlockEncryptedDb {
                path: gui_db.clone(),
                key: key.into(),
            },
        );
        let ResponseBody::Updated { snapshot, .. } = unlocked.result.unwrap() else {
            panic!("expected unlock");
        };
        assert_eq!(snapshot.row_count, 4);
        assert_eq!(snapshot.tasks.len(), 1);
        assert_eq!(snapshot.tasks[0].name, "sample");

        let prev_b = call(
            &h2,
            &rx2,
            &mut g2,
            Command::PreviewImport {
                path: fixture_b.clone(),
            },
        );
        let ResponseBody::ImportPreviewed {
            preview_seq: seq_b,
            summary: sum_b,
            ..
        } = prev_b.result.unwrap()
        else {
            panic!("expected preview B");
        };
        let hash_b = sum_b.hash.clone();
        call(
            &h2,
            &rx2,
            &mut g2,
            Command::CommitImport { preview_seq: seq_b },
        )
        .result
        .unwrap();
        let rev_after_b = g2.active_revision;

        let prev_b_dup = call(
            &h2,
            &rx2,
            &mut g2,
            Command::PreviewImport {
                path: fixture_b.clone(),
            },
        );
        let ResponseBody::ImportPreviewed {
            preview_seq: seq_b2,
            duplicate_in_db,
            ..
        } = prev_b_dup.result.unwrap()
        else {
            panic!("expected duplicate preview B");
        };
        assert!(duplicate_in_db);
        call(
            &h2,
            &rx2,
            &mut g2,
            Command::CommitImport {
                preview_seq: seq_b2,
            },
        )
        .result
        .unwrap();
        assert_eq!(g2.active_revision, rev_after_b);

        for _ in 0..2 {
            let rev = call(&h2, &rx2, &mut g2, Command::ReviewCandidates);
            let ResponseBody::Updated { snapshot, .. } = rev.result.unwrap() else {
                panic!("expected review");
            };
            let cand = snapshot.candidates[0].clone();
            call(
                &h2,
                &rx2,
                &mut g2,
                Command::DecideCandidate {
                    a: cand.a,
                    b: cand.b,
                    kind: ReviewKind::Confirmed,
                    reason: "双边凭证核对一致".into(),
                },
            )
            .result
            .unwrap();
        }
        let run2 = call(
            &h2,
            &rx2,
            &mut g2,
            Command::RunTask {
                name: "sample".into(),
            },
        );
        let ResponseBody::Updated {
            message: gui_after_b,
            ..
        } = run2.result.unwrap()
        else {
            panic!("expected run2");
        };

        call(
            &h2,
            &rx2,
            &mut g2,
            Command::DeleteBatch {
                hash: hash_b.clone(),
            },
        )
        .result
        .unwrap();
        let run3 = call(
            &h2,
            &rx2,
            &mut g2,
            Command::RunTask {
                name: "sample".into(),
            },
        );
        let ResponseBody::Updated {
            message: gui_after_del,
            ..
        } = run3.result.unwrap()
        else {
            panic!("expected run3");
        };
        h2.shutdown();

        let ledger_bin =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/ledger");
        let run_cli = |args: &[&str]| -> String {
            let mut child = ProcCommand::new(&ledger_bin)
                .arg(&cli_db)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn ledger");
            use std::io::Write;
            writeln!(child.stdin.as_mut().unwrap(), "{key}").unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "ledger {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };

        if ledger_bin.exists() {
            let a_str = fixture_a.to_string_lossy().into_owned();
            let b_str = fixture_b.to_string_lossy().into_owned();
            run_cli(&["add", &a_str]);
            let rows_out = run_cli(&["rows"]);
            let hash_a = rows_out.lines().next().unwrap().split(':').next().unwrap();
            let cli_anchor = format!("{hash_a}:2");
            assert_eq!(anchor, cli_anchor);
            run_cli(&["task", "sample", &cli_anchor, "3"]);
            let cli_after_a = run_cli(&["run", "sample"]);
            run_cli(&["add", &b_str]);
            let dup_out = run_cli(&["add", &b_str]);
            assert!(dup_out.contains("相同文件已存在"));
            let pair1_a = format!("{hash_a}:3");
            let pair1_b = format!("{hash_b}:2");
            let pair2_a = format!("{hash_a}:5");
            let pair2_b = format!("{hash_b}:3");
            run_cli(&["pair", &pair1_a, &pair1_b]);
            run_cli(&["pair", &pair2_a, &pair2_b]);
            let cli_after_b = run_cli(&["run", "sample"]);
            run_cli(&["delete", &hash_b, "CONFIRM"]);
            let cli_after_del = run_cli(&["run", "sample"]);

            assert_eq!(gui_after_a.trim(), cli_after_a.trim());
            assert_eq!(gui_after_b.trim(), cli_after_b.trim());
            assert_eq!(gui_after_del.trim(), cli_after_del.trim());
        } else {
            let mut db = Store::open(cli_db.to_str().unwrap(), key).unwrap();
            let ba = trace_store::import::read(&fixture_a, false).unwrap();
            let bb = trace_store::import::read(&fixture_b, false).unwrap();
            db.add(&ba).unwrap();
            db.task("sample", &ba.rows[0].id, 3).unwrap();
            let (r1, p1) = db.run("sample").unwrap();
            assert_eq!(
                gui_after_a.trim(),
                format!("前次修订 {p1:?} · 时序候选\n{}", report(&r1)).trim()
            );
            db.add(&bb).unwrap();
            assert!(!db.add(&bb).unwrap());
            db.link(&ba.rows[1].id, &bb.rows[0].id).unwrap();
            db.link(&ba.rows[3].id, &bb.rows[1].id).unwrap();
            let (r2, p2) = db.run("sample").unwrap();
            assert_eq!(
                gui_after_b.trim(),
                format!("前次修订 {p2:?} · 时序候选\n{}", report(&r2)).trim()
            );
            db.delete(&bb.hash).unwrap();
            let (r3, p3) = db.run("sample").unwrap();
            assert_eq!(
                gui_after_del.trim(),
                format!("前次修订 {p3:?} · 时序候选\n{}", report(&r3)).trim()
            );
        }

        let _ = std::fs::remove_file(&gui_db);
        let _ = std::fs::remove_file(&cli_db);
    }

    #[test]
    fn p2_worker_supports_picking_any_candidate_distinct_and_undo() {
        let fixture_a = probe::resolve_fixture("A.xlsx");
        let fixture_b = probe::resolve_fixture("B.xlsx");
        let (mut handle, rx, mut guard) = spawn_sync();

        call(
            &handle,
            &rx,
            &mut guard,
            Command::OpenMemoryDemo {
                auto_load_a: true,
                fixture_a,
            },
        )
        .result
        .unwrap();

        let prev_b = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewImport { path: fixture_b },
        );
        let ResponseBody::ImportPreviewed { preview_seq, .. } = prev_b.result.unwrap() else {
            panic!("expected preview B");
        };
        call(
            &handle,
            &rx,
            &mut guard,
            Command::CommitImport { preview_seq },
        )
        .result
        .unwrap();

        // 查看候选：2 组并列，直接选第 2 组（索引 1）标为不同笔并保存理由
        let rev = call(&handle, &rx, &mut guard, Command::ReviewCandidates);
        let ResponseBody::Updated { snapshot, .. } = rev.result.unwrap() else {
            panic!("expected review");
        };
        assert_eq!(snapshot.candidates.len(), 2);
        let second = snapshot.candidates[1].clone();

        let decided = call(
            &handle,
            &rx,
            &mut guard,
            Command::DecideCandidate {
                a: second.a.clone(),
                b: second.b.clone(),
                kind: ReviewKind::Distinct,
                reason: "人工核验属不同笔".into(),
            },
        );
        let ResponseBody::Updated { snapshot, .. } = decided.result.unwrap() else {
            panic!("expected decided");
        };
        assert_eq!(snapshot.candidates.len(), 1);
        assert_eq!(snapshot.decisions.len(), 1);
        assert_eq!(snapshot.decisions[0].reason, "人工核验属不同笔");

        // 撤销后恢复为 2 组候选
        let undone = call(
            &handle,
            &rx,
            &mut guard,
            Command::UndoDecision {
                a: second.a,
                b: second.b,
            },
        );
        let ResponseBody::Updated { snapshot, .. } = undone.result.unwrap() else {
            panic!("expected undone");
        };
        assert_eq!(snapshot.candidates.len(), 2);
        assert!(snapshot.decisions.is_empty());

        handle.shutdown();
    }

    #[test]
    fn p25_worker_guided_mapping_export_and_commit_flow() {
        let csv_path =
            std::env::temp_dir().join(format!("sqq-p25-worker-{}.csv", std::process::id()));
        let export_path = std::env::temp_dir().join(format!(
            "sqq-p25-worker-{}.standard.xlsx",
            std::process::id()
        ));
        let db_path = temp_db("p25-raw");
        let csv_content = "\
账户交易明细（合成测试）\n\
本方账号,=\"0062220210010000999\",本方户名,合作社测试\n\
交易日期,收支方向,交易金额,交易后余额,对方账号,对方户名,摘要\n\
2025-06-02,支出,600000.00,400000.00,B,单位B,转出\n\
2025-06-01,收入,1000000.00,1000000.00,F,财政F,拨款\n\
合计,,1600000.00,,,,\n";
        std::fs::write(&csv_path, csv_content).unwrap();

        let (mut handle, rx, mut guard) = spawn_sync();
        call(
            &handle,
            &rx,
            &mut guard,
            Command::CreateEncryptedDb {
                path: db_path.clone(),
                key: "p25-secret".into(),
            },
        )
        .result
        .unwrap();

        // 1. 预览原始 CSV -> 返回引导映射视图（非标准合同绝不静默落库）
        let analyzed = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewImport {
                path: csv_path.clone(),
            },
        );
        let ResponseBody::RawMappingAnalyzed {
            mapping_seq,
            owner_account,
            owner_name,
            owner_cards,
            reverse_order,
            has_conflicts,
            ..
        } = analyzed.result.unwrap()
        else {
            panic!("expected RawMappingAnalyzed");
        };
        assert_eq!(owner_account, "0062220210010000999");
        assert_eq!(owner_name, "合作社测试");
        assert!(reverse_order);
        assert!(!has_conflicts);

        // 2. 导出标准合同 v1 XLSX 留底
        let exp = call(
            &handle,
            &rx,
            &mut guard,
            Command::ExportStandardXlsx {
                mapping_seq,
                out_path: export_path.clone(),
                owner_account: owner_account.clone(),
                owner_name: owner_name.clone(),
                owner_cards: owner_cards.clone(),
                reverse_order,
                override_spec: String::new(),
            },
        );
        assert!(exp.result.is_ok());
        assert!(export_path.exists());

        // 3. 人工确认映射 -> 进入 P2 预检（尚未入库）
        let previewed = call(
            &handle,
            &rx,
            &mut guard,
            Command::ConfirmRawMapping {
                mapping_seq,
                owner_account,
                owner_name,
                owner_cards,
                reverse_order,
                override_spec: String::new(),
            },
        );
        let ResponseBody::ImportPreviewed {
            preview_seq,
            summary,
            ..
        } = previewed.result.unwrap()
        else {
            panic!("expected ImportPreviewed");
        };
        assert_eq!(summary.row_count, 2);
        assert_eq!(summary.inflow_total, 100_000_000);
        assert_eq!(summary.outflow_total, 60_000_000);

        // 4. 确认写入 -> 加密库持久化成功
        let committed = call(
            &handle,
            &rx,
            &mut guard,
            Command::CommitImport { preview_seq },
        );
        let ResponseBody::Updated { snapshot, .. } = committed.result.unwrap() else {
            panic!("expected Updated");
        };
        assert_eq!(snapshot.row_count, 2);
        assert_eq!(snapshot.batches.len(), 1);

        // 5. P2.6 ⑤ 防转换重入重复：再次预览刚刚导出的标准 XLSX，worker 必须识别为已存在（duplicate_in_db = true），提交不重复入库
        let re_prev = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewImport {
                path: export_path.clone(),
            },
        );
        let ResponseBody::ImportPreviewed {
            preview_seq: re_seq,
            duplicate_in_db,
            ..
        } = re_prev.result.unwrap()
        else {
            panic!("expected ImportPreviewed on converted standard xlsx");
        };
        assert!(
            duplicate_in_db,
            "原表已入库时，转换导出的标准 XLSX 重入必须识别为重复"
        );
        let rev_before = guard.active_revision;
        let re_commit = call(
            &handle,
            &rx,
            &mut guard,
            Command::CommitImport {
                preview_seq: re_seq,
            },
        );
        let ResponseBody::Updated { snapshot, .. } = re_commit.result.unwrap() else {
            panic!("expected Updated");
        };
        assert_eq!(snapshot.row_count, 2);
        assert_eq!(snapshot.revision, rev_before);

        // 6. P2.6 ⑥ 跨进程修订原子校验：外部连接先删批推进修订号后，worker 持旧修订号发起 SaveTask 与删批均必须报错拒写
        let batch_hash = snapshot.batches[0].hash.clone();
        let anchor_id = snapshot.rows[0].id.clone();
        {
            let mut ext_db = Store::open_existing(db_path.to_str().unwrap(), "p25-secret").unwrap();
            ext_db.delete(&batch_hash).unwrap();
        }
        let stale_save_task = call(
            &handle,
            &rx,
            &mut guard,
            Command::SaveTask {
                name: "stale_task".into(),
                anchor: anchor_id,
                hops: 2,
            },
        );
        assert!(
            stale_save_task.result.is_err(),
            "跨进程修订已变时 worker 持旧修订号 SaveTask 必须拒写"
        );
        let stale_del = call(
            &handle,
            &rx,
            &mut guard,
            Command::DeleteBatch { hash: batch_hash },
        );
        assert!(
            stale_del.result.is_err(),
            "跨进程修订已变时 worker 持旧修订号写操作必须被拒绝"
        );

        handle.shutdown();
        let _ = std::fs::remove_file(&csv_path);
        let _ = std::fs::remove_file(&export_path);
        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn p26_worker_multicard_blocks_prefill_bypass_until_explicit_card_confirmation() {
        let csv_path = std::env::temp_dir().join(format!(
            "sqq-p26-worker-multicard-{}.csv",
            std::process::id()
        ));
        let export_path = std::env::temp_dir().join(format!(
            "sqq-p26-worker-multicard-{}.standard.xlsx",
            std::process::id()
        ));
        let db_path = temp_db("p26-multicard");
        let csv = "\
本方账号,110000000000001234,本方户名,多卡测试户\n\
交易日期,交易卡号,借贷方向,交易金额,账户余额,对方账号,摘要\n\
2025-06-01,6228000000000001111,贷,15000.00,15000.00,ACCT-F,入账\n\
2025-06-02,6228000000000002222,借,5000.00,10000.00,ACCT-B,支出\n\
2025-06-21,,贷,12.34,10012.34,,结息\n";
        std::fs::write(&csv_path, csv).unwrap();

        let (mut handle, rx, mut guard) = spawn_sync();
        call(
            &handle,
            &rx,
            &mut guard,
            Command::CreateEncryptedDb {
                path: db_path.clone(),
                key: "p26-secret".into(),
            },
        )
        .result
        .unwrap();

        // 1. 预览多卡原始 CSV：主账号可预填，但未确认多卡默认关联卡输入必须为空，并在报告中展示候选卡号
        let analyzed = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewImport {
                path: csv_path.clone(),
            },
        );
        let ResponseBody::RawMappingAnalyzed {
            mapping_seq,
            owner_account,
            owner_name,
            owner_cards,
            reverse_order,
            message,
            ..
        } = analyzed.result.unwrap()
        else {
            panic!("expected RawMappingAnalyzed");
        };
        assert_eq!(owner_account, "110000000000001234");
        assert!(
            owner_cards.is_empty(),
            "多卡默认关联卡输入必须清空，防止预填直接绕过确认"
        );
        assert!(message.contains("6228000000000001111"));
        assert!(message.contains("6228000000000002222"));

        // 2. 直接拿默认预填点「按映射预检」与「存标准表」，均必须被 UNCONFIRMED_MULTI_CARD 阻断
        let prefill_confirm = call(
            &handle,
            &rx,
            &mut guard,
            Command::ConfirmRawMapping {
                mapping_seq,
                owner_account: owner_account.clone(),
                owner_name: owner_name.clone(),
                owner_cards: owner_cards.clone(),
                reverse_order,
                override_spec: String::new(),
            },
        );
        assert!(
            prefill_confirm
                .result
                .unwrap_err()
                .contains("UNCONFIRMED_MULTI_CARD"),
            "未显式填入多卡时按映射预检必须阻断"
        );

        let prefill_export = call(
            &handle,
            &rx,
            &mut guard,
            Command::ExportStandardXlsx {
                mapping_seq,
                out_path: export_path.clone(),
                owner_account: owner_account.clone(),
                owner_name: owner_name.clone(),
                owner_cards: owner_cards.clone(),
                reverse_order,
                override_spec: String::new(),
            },
        );
        assert!(
            prefill_export
                .result
                .unwrap_err()
                .contains("UNCONFIRMED_MULTI_CARD"),
            "未显式填入多卡时存标准表必须阻断"
        );
        assert!(!export_path.exists());

        // 3. 仅填其中 1 张卡仍必须被 UNCONFIRMED_MULTI_CARD 阻断
        let partial_confirm = call(
            &handle,
            &rx,
            &mut guard,
            Command::ConfirmRawMapping {
                mapping_seq,
                owner_account: owner_account.clone(),
                owner_name: owner_name.clone(),
                owner_cards: "6228000000000001111".into(),
                reverse_order,
                override_spec: String::new(),
            },
        );
        assert!(partial_confirm
            .result
            .unwrap_err()
            .contains("UNCONFIRMED_MULTI_CARD"));

        // 4. 审计人员显式填入全部确认关联卡号后，「存标准表」「按映射预检」「确认写入」全部通过
        let explicit_cards = "6228000000000001111, 6228000000000002222".to_owned();
        let exp_ok = call(
            &handle,
            &rx,
            &mut guard,
            Command::ExportStandardXlsx {
                mapping_seq,
                out_path: export_path.clone(),
                owner_account: owner_account.clone(),
                owner_name: owner_name.clone(),
                owner_cards: explicit_cards.clone(),
                reverse_order,
                override_spec: String::new(),
            },
        );
        assert!(exp_ok.result.is_ok());
        assert!(export_path.exists());

        let preview_ok = call(
            &handle,
            &rx,
            &mut guard,
            Command::ConfirmRawMapping {
                mapping_seq,
                owner_account,
                owner_name,
                owner_cards: explicit_cards,
                reverse_order,
                override_spec: String::new(),
            },
        );
        let ResponseBody::ImportPreviewed {
            preview_seq,
            summary,
            ..
        } = preview_ok.result.unwrap()
        else {
            panic!("expected ImportPreviewed after explicit multi-card confirmation");
        };
        assert_eq!(summary.row_count, 3);

        let committed = call(
            &handle,
            &rx,
            &mut guard,
            Command::CommitImport { preview_seq },
        );
        let ResponseBody::Updated { snapshot, .. } = committed.result.unwrap() else {
            panic!("expected Updated");
        };
        assert_eq!(snapshot.row_count, 3);

        handle.shutdown();
        let _ = std::fs::remove_file(&csv_path);
        let _ = std::fs::remove_file(&export_path);
        let _ = std::fs::remove_file(&db_path);
    }

    /// P4 桌面后台单写线程端到端测试：项目隔离、跨年引用与解除引用、脱敏人员库与人工归并确认、
    /// 补 B 影响预检 + 实算差异、以及每任务画布持久化跨重开恢复。
    #[test]
    fn p4_worker_projects_personnel_diff_and_canvas_reopen() {
        let db_path = temp_db("p4-worker-e2e");
        let key = "p4-worker-synthetic-key";
        let fixture_a = probe::resolve_fixture("A.xlsx");
        let fixture_b = probe::resolve_fixture("B.xlsx");

        let (mut handle, rx, mut guard) = spawn_sync();
        call(
            &handle,
            &rx,
            &mut guard,
            Command::CreateEncryptedDb {
                path: db_path.clone(),
                key: key.into(),
            },
        )
        .result
        .unwrap();

        // 1. default 导入 A、保存任务 t_p4 并首次运行
        let prev_a = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewImport {
                path: fixture_a.clone(),
            },
        );
        let ResponseBody::ImportPreviewed {
            preview_seq: seq_a,
            summary: sum_a,
            ..
        } = prev_a.result.unwrap()
        else {
            panic!("expected preview A");
        };
        let hash_a = sum_a.hash.clone();
        call(
            &handle,
            &rx,
            &mut guard,
            Command::CommitImport { preview_seq: seq_a },
        )
        .result
        .unwrap();
        let anchor = format!("{hash_a}:2");
        call(
            &handle,
            &rx,
            &mut guard,
            Command::SaveTask {
                name: "t_p4".into(),
                anchor: anchor.clone(),
                hops: 3,
            },
        )
        .result
        .unwrap();
        call(
            &handle,
            &rx,
            &mut guard,
            Command::RunTask {
                name: "t_p4".into(),
            },
        )
        .result
        .unwrap();

        // 保存单任务画布状态
        let mut saved_canvas = TaskCanvasState::default();
        saved_canvas.task_name = "t_p4".into();
        saved_canvas.zoom = 1.4;
        saved_canvas.pan_x = 64.0;
        saved_canvas.pan_y = -22.0;
        saved_canvas
            .pinned_positions
            .insert("A".into(), (180.0, 90.0));
        saved_canvas.hidden_nodes.insert("C".into());
        call(
            &handle,
            &rx,
            &mut guard,
            Command::SaveCanvas {
                task_name: "t_p4".into(),
                canvas: saved_canvas.clone(),
            },
        )
        .result
        .unwrap();

        // 2. 新建跨年项目 p2026：验证 SQL 严格隔离（0 行）-> 引用 A -> 解除引用不影响 default
        let cr = call(
            &handle,
            &rx,
            &mut guard,
            Command::CreateProject {
                id: "p2026".into(),
                name: "2026延伸".into(),
                fiscal_year: Some(2026),
                description: "次年".into(),
            },
        );
        let ResponseBody::Updated { snapshot, .. } = cr.result.unwrap() else {
            panic!("expected Updated");
        };
        assert_eq!(snapshot.active_project_id, "p2026");
        assert_eq!(snapshot.row_count, 0);
        assert!(snapshot.tasks.is_empty());

        let prev_ref = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewReferenceBatch {
                batch_query: hash_a.clone(),
                purpose: "跨年延伸审计".into(),
            },
        );
        let ResponseBody::ReferencePreviewed { ref_seq, .. } = prev_ref.result.unwrap() else {
            panic!("expected ReferencePreviewed");
        };
        call(
            &handle,
            &rx,
            &mut guard,
            Command::ConfirmReferenceBatch { ref_seq },
        )
        .result
        .unwrap();
        let unl = call(
            &handle,
            &rx,
            &mut guard,
            Command::UnlinkBatch {
                batch_hash: hash_a.clone(),
            },
        );
        let ResponseBody::Updated { snapshot, .. } = unl.result.unwrap() else {
            panic!("expected Updated");
        };
        assert_eq!(snapshot.row_count, 0);

        // 切回 default：原数据丝毫未损
        let sw = call(
            &handle,
            &rx,
            &mut guard,
            Command::SwitchProject {
                project_id: DEFAULT_PROJECT_ID.into(),
            },
        );
        let ResponseBody::Updated { snapshot, .. } = sw.result.unwrap() else {
            panic!("expected Updated");
        };
        assert_eq!(snapshot.row_count, 4);

        // 3. 人员库：登记带证件号人员 -> 同证提示人工归并 -> 脱敏不露明文 -> 仅同名不自动合并
        let raw_id = "440101199103034567";
        let reg1 = call(
            &handle,
            &rx,
            &mut guard,
            Command::RegisterPrincipal {
                name: "赵六".into(),
                kind: "person".into(),
                id_type: "身份证".into(),
                id_number_raw: raw_id.into(),
                phone_masked: String::new(),
                notes: String::new(),
                confirm_merge_principal_id: None,
            },
        );
        let ResponseBody::Updated { message, .. } = reg1.result.unwrap() else {
            panic!("expected Updated");
        };
        assert!(!message.contains(raw_id));
        assert!(message.contains("4401**********4567"));

        let reg_dup = call(
            &handle,
            &rx,
            &mut guard,
            Command::RegisterPrincipal {
                name: "赵六（他行）".into(),
                kind: "person".into(),
                id_type: "身份证".into(),
                id_number_raw: raw_id.into(),
                phone_masked: String::new(),
                notes: String::new(),
                confirm_merge_principal_id: None,
            },
        );
        let ResponseBody::Updated {
            pending_merge_principal_id,
            message: dup_msg,
            ..
        } = reg_dup.result.unwrap()
        else {
            panic!("expected Updated");
        };
        assert!(pending_merge_principal_id.is_some());
        assert!(!dup_msg.contains(raw_id));

        // 4. 补 B -> 影响预检 -> 确认两对 -> 重跑验证实算差异
        let prev_b = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewImport {
                path: fixture_b.clone(),
            },
        );
        let ResponseBody::ImportPreviewed {
            preview_seq: seq_b, ..
        } = prev_b.result.unwrap()
        else {
            panic!("expected preview B");
        };
        call(
            &handle,
            &rx,
            &mut guard,
            Command::CommitImport { preview_seq: seq_b },
        )
        .result
        .unwrap();
        let imp = call(
            &handle,
            &rx,
            &mut guard,
            Command::CheckTaskImpact {
                name: "t_p4".into(),
            },
        );
        let ResponseBody::DiagnosticText { message: imp_msg } = imp.result.unwrap() else {
            panic!("expected impact");
        };
        assert!(imp_msg.contains("命中原待补账簿对手：B"), "{imp_msg}");

        for _ in 0..2 {
            let rev = call(&handle, &rx, &mut guard, Command::ReviewCandidates);
            let ResponseBody::Updated { snapshot, .. } = rev.result.unwrap() else {
                panic!("expected review");
            };
            let cand = snapshot.candidates[0].clone();
            call(
                &handle,
                &rx,
                &mut guard,
                Command::DecideCandidate {
                    a: cand.a,
                    b: cand.b,
                    kind: ReviewKind::Confirmed,
                    reason: "P4核实".into(),
                },
            )
            .result
            .unwrap();
        }
        let run2 = call(
            &handle,
            &rx,
            &mut guard,
            Command::RunTask {
                name: "t_p4".into(),
            },
        );
        let ResponseBody::Updated {
            run_diff,
            restored_canvas,
            ..
        } = run2.result.unwrap()
        else {
            panic!("expected run2");
        };
        let diff = run_diff.expect("run_diff must be computed");
        assert_eq!(diff.added_edges.len(), 1);
        assert_eq!(diff.added_edges[0].curr_amount, 65_000_000);
        assert_eq!(diff.evidence_increased.len(), 2);
        assert!(restored_canvas.is_some());
        handle.shutdown();

        // 5. 完全关闭并在新 worker 进程/线程重开加密库，运行 t_p4 精准恢复画布
        let (mut h2, rx2, mut g2) = spawn_sync();
        call(
            &h2,
            &rx2,
            &mut g2,
            Command::UnlockEncryptedDb {
                path: db_path.clone(),
                key: key.into(),
            },
        )
        .result
        .unwrap();
        let run_reopen = call(
            &h2,
            &rx2,
            &mut g2,
            Command::RunTask {
                name: "t_p4".into(),
            },
        );
        let ResponseBody::Updated {
            restored_canvas: rc,
            ..
        } = run_reopen.result.unwrap()
        else {
            panic!("expected run after reopen");
        };
        let rc = rc.expect("canvas must restore after reopen");
        assert!((rc.zoom - 1.4).abs() < 1e-3);
        assert!((rc.pan_x - 64.0).abs() < 1e-2);
        assert!((rc.pan_y - (-22.0)).abs() < 1e-2);
        assert!(rc.hidden_nodes.contains("C"));
        assert_eq!(rc.pinned_positions["A"], (180.0, 90.0));
        h2.shutdown();

        let _ = std::fs::remove_file(&db_path);
    }

    /// P4 独立验收阻断回归：
    /// 1. 原表开户页提取的 `id_number_raw` 串入预检同证件强提示（仅当前项目比对），允许显式确认归并或拒绝归并、禁止静默合并；
    /// 2. 常规 Snapshot 不装载无关项目批次，仅主动 `ListReferenceCatalog` / `PreviewReferenceBatch` 按需取最小目录并两步确认，禁止空前缀或歧义前缀；
    /// 3. `ConfirmPrincipalMerge` 使用后台暂存证件值归并，不会在 UI 清空密码框后误建新人员；支持机构与撤销人员-账户关系。
    #[test]
    fn p4_audit_raw_import_same_id_confirm_reject_on_demand_catalog_and_pending_merge() {
        let db_path = temp_db("p4-audit-worker");
        let key = "p4-audit-worker-key";
        let raw_id = "110101198808081234";
        let masked_id = "1101**********1234";

        // 构造两份带前置开户抬头（含证件号码）+ 交易明细的合成银行原始 CSV
        let make_raw_csv = |tag: &str, acct: &str, card: &str, day: &str| -> PathBuf {
            let p = std::env::temp_dir().join(format!(
                "shenqianqian-p4-raw-{tag}-{}.csv",
                std::process::id()
            ));
            let content = format!(
                "账户名称：{name}\n\
                 证件类型：身份证\n\
                 证件号码：{raw_id}\n\
                 借记卡主账户账号：{acct}\n\
                 卡号：{card}\n\
                 开户机构名称：合成银行\n\
                 交易日期,交易时间,借贷方向,交易金额,账户余额,对方账号,对方户名,摘要\n\
                 {day},10:00:00,贷,500.00,500.00,SRC_OTHER,对手方,收款\n",
                name = "张三"
            );
            std::fs::write(&p, content).unwrap();
            p
        };

        let raw1 = make_raw_csv("raw1", "622800001001", "622848001001", "2025-06-01");
        let raw2 = make_raw_csv("raw2", "622800001002", "622848001002", "2025-06-02");

        let (mut handle, rx, mut guard) = spawn_sync();
        call(
            &handle,
            &rx,
            &mut guard,
            Command::CreateEncryptedDb {
                path: db_path.clone(),
                key: key.into(),
            },
        )
        .result
        .unwrap();

        // 1. 先在 default 登记张三（含合成证件号）并测试 ConfirmPrincipalMerge 不会误建新人员
        let r1 = call(
            &handle,
            &rx,
            &mut guard,
            Command::RegisterPrincipal {
                name: "张三".into(),
                kind: "person".into(),
                id_type: "身份证".into(),
                id_number_raw: raw_id.into(),
                phone_masked: String::new(),
                notes: String::new(),
                confirm_merge_principal_id: None,
            },
        );
        let ResponseBody::Updated { snapshot, .. } = r1.result.unwrap() else {
            panic!("expected Updated");
        };
        let zs_id = snapshot.principals[0].id.clone();

        // 再次用同证件登记 -> 触发暂存，直接调 ConfirmPrincipalMerge（无需再传证件号）-> 归并成功且总数仍为 1
        let r_dup = call(
            &handle,
            &rx,
            &mut guard,
            Command::RegisterPrincipal {
                name: "张三(别名)".into(),
                kind: "person".into(),
                id_type: "身份证".into(),
                id_number_raw: raw_id.into(),
                phone_masked: String::new(),
                notes: "核验备注".into(),
                confirm_merge_principal_id: None,
            },
        );
        let ResponseBody::Updated {
            pending_merge_principal_id,
            ..
        } = r_dup.result.unwrap()
        else {
            panic!("expected pending merge");
        };
        assert_eq!(pending_merge_principal_id.as_deref(), Some(zs_id.as_str()));
        let r_merged = call(
            &handle,
            &rx,
            &mut guard,
            Command::ConfirmPrincipalMerge {
                existing_principal_id: zs_id.clone(),
            },
        );
        let ResponseBody::Updated { snapshot, .. } = r_merged.result.unwrap() else {
            panic!("expected merged");
        };
        assert_eq!(snapshot.principals.len(), 1);

        // 2. 预检原表 raw1：开户页证件号自动比对当前项目命中「张三」，输出脱敏强提示，禁止静默 CommitImport，支持显式 RejectMerge！
        let p1 = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewImport { path: raw1.clone() },
        );
        let ResponseBody::RawMappingAnalyzed {
            mapping_seq: m1,
            owner_account: oa1,
            owner_name: on1,
            owner_cards: oc1,
            reverse_order: rev1,
            ..
        } = p1.result.unwrap()
        else {
            panic!("expected RawMappingAnalyzed");
        };
        let c1 = call(
            &handle,
            &rx,
            &mut guard,
            Command::ConfirmRawMapping {
                mapping_seq: m1,
                owner_account: oa1,
                owner_name: on1,
                owner_cards: oc1,
                reverse_order: rev1,
                override_spec: String::new(),
            },
        );
        let ResponseBody::ImportPreviewed {
            preview_seq: pseq1,
            same_id_principal,
            message: pmsg1,
            ..
        } = c1.result.unwrap()
        else {
            panic!("expected ImportPreviewed");
        };
        assert_eq!(
            same_id_principal,
            Some((zs_id.clone(), "张三".to_owned())),
            "原表开户页同证件必须在预检阶段触发强提示"
        );
        assert!(pmsg1.contains(masked_id), "{pmsg1}");
        assert!(!pmsg1.contains(raw_id), "预检提示严禁包含明文证件号");

        // 直接 CommitImport（未显式选择归并或拒绝）必须被拦截！
        let silent_err = call(
            &handle,
            &rx,
            &mut guard,
            Command::CommitImport { preview_seq: pseq1 },
        );
        assert!(silent_err.result.unwrap_err().contains("禁止静默合并"));

        // 人工选择拒绝归并 -> 批次入库但绝不归属张三！
        let rej_commit = call(
            &handle,
            &rx,
            &mut guard,
            Command::CommitImportWithIdentity {
                preview_seq: pseq1,
                decision: ImportIdentityDecision::RejectMerge,
            },
        );
        let ResponseBody::Updated { snapshot, .. } = rej_commit.result.unwrap() else {
            panic!("expected Updated after reject merge");
        };
        assert_eq!(snapshot.row_count, 1);
        assert!(
            snapshot.accounts.is_empty(),
            "拒绝归并后不得悄悄将账户挂到已有主体"
        );
        let hash_raw1 = snapshot.batches[0].hash.clone();

        // 3. 预检原表 raw2 -> 人工显式确认归并至张三 -> 账户归属张三 -> 再撤销人员-账户关系！
        let p2 = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewImport { path: raw2.clone() },
        );
        let ResponseBody::RawMappingAnalyzed {
            mapping_seq: m2,
            owner_account: oa2,
            owner_name: on2,
            owner_cards: oc2,
            reverse_order: rev2,
            ..
        } = p2.result.unwrap()
        else {
            panic!("expected RawMappingAnalyzed raw2");
        };
        let c2 = call(
            &handle,
            &rx,
            &mut guard,
            Command::ConfirmRawMapping {
                mapping_seq: m2,
                owner_account: oa2,
                owner_name: on2,
                owner_cards: oc2,
                reverse_order: rev2,
                override_spec: String::new(),
            },
        );
        let ResponseBody::ImportPreviewed {
            preview_seq: pseq2,
            same_id_principal: sp2,
            ..
        } = c2.result.unwrap()
        else {
            panic!("expected ImportPreviewed raw2");
        };
        assert_eq!(sp2, Some((zs_id.clone(), "张三".to_owned())));
        let ok_merge = call(
            &handle,
            &rx,
            &mut guard,
            Command::CommitImportWithIdentity {
                preview_seq: pseq2,
                decision: ImportIdentityDecision::ConfirmMergePrincipal(zs_id.clone()),
            },
        );
        let ResponseBody::Updated { snapshot, .. } = ok_merge.result.unwrap() else {
            panic!("expected Updated after confirmed merge");
        };
        assert_eq!(snapshot.accounts.len(), 1);
        assert_eq!(
            snapshot.accounts[0].principal_id.as_deref(),
            Some(zs_id.as_str())
        );
        let linked_acct_id = snapshot.accounts[0].id.clone();

        // 撤销人员-账户关系
        let unlinked = call(
            &handle,
            &rx,
            &mut guard,
            Command::UnlinkAccountFromPrincipal {
                account_id: linked_acct_id,
                reason: "核实错误归属".into(),
            },
        );
        let ResponseBody::Updated { snapshot, .. } = unlinked.result.unwrap() else {
            panic!("expected Updated after unlink principal");
        };
        assert!(snapshot.accounts[0].principal_id.is_none());

        // 重复导入同一 raw2 并选「写入并归并」-> added=false，绝不改已撤销的账户归属，也绝不推进修订号！
        let rev_before_dup = guard.active_revision;
        let p2_dup = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewImport { path: raw2.clone() },
        );
        let ResponseBody::RawMappingAnalyzed {
            mapping_seq: m2d,
            owner_account: oa2d,
            owner_name: on2d,
            owner_cards: oc2d,
            reverse_order: rev2d,
            ..
        } = p2_dup.result.unwrap()
        else {
            panic!("expected RawMappingAnalyzed dup raw2");
        };
        let c2_dup = call(
            &handle,
            &rx,
            &mut guard,
            Command::ConfirmRawMapping {
                mapping_seq: m2d,
                owner_account: oa2d,
                owner_name: on2d,
                owner_cards: oc2d,
                reverse_order: rev2d,
                override_spec: String::new(),
            },
        );
        let ResponseBody::ImportPreviewed {
            preview_seq: pseq2d,
            duplicate_in_db,
            ..
        } = c2_dup.result.unwrap()
        else {
            panic!("expected ImportPreviewed dup raw2");
        };
        assert!(duplicate_in_db);
        let dup_commit = call(
            &handle,
            &rx,
            &mut guard,
            Command::CommitImportWithIdentity {
                preview_seq: pseq2d,
                decision: ImportIdentityDecision::ConfirmMergePrincipal(zs_id.clone()),
            },
        );
        let ResponseBody::Updated { snapshot, .. } = dup_commit.result.unwrap() else {
            panic!("expected Updated on dup commit");
        };
        assert_eq!(snapshot.revision, rev_before_dup, "重复导入不得推进修订号");
        assert!(
            snapshot.accounts[0].principal_id.is_none(),
            "重复导入不得悄悄把已解绑账户重新归并"
        );

        // 4. 新建隔离项目 p_iso：按需目录 + 严格两步引用（拒空前缀、拒非十六进制通配符、预检展示来源/期间/用途、确认后生效）
        call(
            &handle,
            &rx,
            &mut guard,
            Command::CreateProject {
                id: "p_iso".into(),
                name: "2026独立项目".into(),
                fiscal_year: Some(2026),
                description: "".into(),
            },
        )
        .result
        .unwrap();
        let cat = call(&handle, &rx, &mut guard, Command::ListReferenceCatalog);
        let ResponseBody::CatalogLoaded {
            entries: cat_entries,
            message: cat_msg,
        } = cat.result.unwrap()
        else {
            panic!("expected catalog loaded");
        };
        assert!(cat_entries.iter().any(|e| e.batch_hash == hash_raw1));
        assert!(cat_msg.contains("可勾选引用"), "{cat_msg}");

        // 空前缀拒绝
        let empty_ref = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewReferenceBatch {
                batch_query: String::new(),
                purpose: "测试".into(),
            },
        );
        assert!(empty_ref.result.unwrap_err().contains("禁止空前缀"));

        // 唯一前缀预检 -> 尚未写入 -> 确认引用后才写入
        let prev_ref = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewReferenceBatch {
                batch_query: hash_raw1[..12].to_owned(),
                purpose: "2026核对历史入账".into(),
            },
        );
        let ResponseBody::ReferencePreviewed { ref_seq, message } = prev_ref.result.unwrap() else {
            panic!("expected ReferencePreviewed");
        };
        assert!(message.contains("原始来源项目：default"), "{message}");
        assert!(message.contains("2026核对历史入账"), "{message}");

        let conf_ref = call(
            &handle,
            &rx,
            &mut guard,
            Command::ConfirmReferenceBatch { ref_seq },
        );
        let ResponseBody::Updated { snapshot, .. } = conf_ref.result.unwrap() else {
            panic!("expected Updated after ConfirmReferenceBatch");
        };
        assert_eq!(snapshot.row_count, 1);

        handle.shutdown();
        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_file(&raw1);
        let _ = std::fs::remove_file(&raw2);
    }
}
