//! 后台单写线程：所有 XLSX 解析、加密库打开/新建/提交、多候选复核决定、撤销、
//! 任务保存重跑与批次删除均在唯一的写线程内串行执行；所有请求与响应均携带
//! `(db_id, revision, seq)`，界面拒收过期响应。

use crate::probe;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use trace_core::{yuan, Candidate, Decision, Event, ReviewKind, Row};
use trace_importer::{analyze_file, materialize, parse_override_spec, ImportAnalysis, MappingPlan};
use trace_store::import::{
    inspect, inspect_standard_workbook, Batch, BatchSummary, ImportOutcome, QuarantinedRow,
};
use trace_store::{report, BatchRecord, Store, TaskRecord};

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
    pub mode: DbMode,
    pub row_count: usize,
    pub rows: Vec<Row>,
    pub quarantined: Vec<QuarantinedRow>,
    pub candidates: Vec<Candidate>,
    pub decisions: Vec<Decision>,
    pub events: Vec<Event>,
    pub batches: Vec<BatchRecord>,
    pub tasks: Vec<TaskRecord>,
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
    },
    ImportPreviewed {
        snapshot: Snapshot,
        preview_seq: u64,
        summary: BatchSummary,
        duplicate_in_db: bool,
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

struct StagedImport {
    preview_seq: u64,
    db_id: String,
    batch: Batch,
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
    mode: DbMode,
    staged: Option<StagedImport>,
    staged_mapping: Option<StagedRawMapping>,
}

impl WorkerEngine {
    fn new() -> Self {
        Self {
            store: None,
            db_id: String::new(),
            revision: 0,
            mode: DbMode::MemoryDemo,
            staged: None,
            staged_mapping: None,
        }
    }

    fn snapshot(&mut self) -> Result<Snapshot, String> {
        let db = self.store.as_ref().ok_or("当前尚未打开任何工作库")?;
        let db_id = db.db_id().map_err(|e| e.to_string())?;
        let revision = db.revision().map_err(|e| e.to_string())?;
        self.db_id = db_id.clone();
        self.revision = revision;
        let rows = db.rows().map_err(|e| e.to_string())?;
        let first_inflow_row_id = rows
            .iter()
            .find(|r| r.dst == r.owner)
            .or_else(|| rows.first())
            .map(|r| r.id.clone());
        let quarantined = db.quarantined().map_err(|e| e.to_string())?;
        let candidates = db.candidates().map_err(|e| e.to_string())?;
        let decisions = db.decisions().map_err(|e| e.to_string())?;
        let events = db.view().map_err(|e| e.to_string())?;
        let batches = db.batches().map_err(|e| e.to_string())?;
        let last_batch_hash = batches.last().map(|b| b.hash.clone());
        let tasks = db.tasks().map_err(|e| e.to_string())?;
        let row_count = rows.len();
        Ok(Snapshot {
            db_id,
            revision,
            mode: self.mode.clone(),
            row_count,
            rows,
            quarantined,
            candidates,
            decisions,
            events,
            batches,
            tasks,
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
                self.staged = None;
                self.staged_mapping = None;
                self.store = None;
                return None;
            }
            Command::OpenMemoryDemo {
                auto_load_a,
                fixture_a,
            } => (|| -> Result<ResponseBody, String> {
                self.staged = None;
                self.staged_mapping = None;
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
                Ok(ResponseBody::Updated {
                    snapshot,
                    message: msg,
                    review_mode: false,
                    task_events: None,
                })
            })(),
            Command::CreateEncryptedDb { path, key } => (|| -> Result<ResponseBody, String> {
                let path_str = path.to_string_lossy().into_owned();
                let db = Store::create_new(&path_str, &key).map_err(|e| e.to_string())?;
                let ver = db.cipher_version().map_err(|e| e.to_string())?;
                self.staged = None;
                self.staged_mapping = None;
                self.store = Some(db);
                self.mode = DbMode::Persistent(path.clone());
                let snapshot = self.snapshot()?;
                let message = format!(
                    "已新建空白加密工作库（禁止自动灌入样例数据）。\n\
                     路径：{}\n\
                     库 ID：{}\n\
                     修订号：{}\n\
                     加密引擎：SQLCipher {ver}\n\
                     当前观察 0 条。请在下方选择标准 XLSX 或银行原始 XLSX/XLS/CSV 并点击「预览导入」。",
                    path.display(),
                    snapshot.db_id,
                    snapshot.revision,
                );
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    review_mode: false,
                    task_events: None,
                })
            })(),
            Command::UnlockEncryptedDb { path, key } => (|| -> Result<ResponseBody, String> {
                let path_str = path.to_string_lossy().into_owned();
                let db = Store::open_existing(&path_str, &key).map_err(|e| e.to_string())?;
                let ver = db.cipher_version().map_err(|e| e.to_string())?;
                self.staged = None;
                self.staged_mapping = None;
                self.store = Some(db);
                self.mode = DbMode::Persistent(path.clone());
                let snapshot = self.snapshot()?;
                let task_list = if snapshot.tasks.is_empty() {
                    "无".to_owned()
                } else {
                    snapshot
                        .tasks
                        .iter()
                        .map(|t| {
                            format!(
                                "{} (锚点={}, {}跳)",
                                t.name,
                                t.anchor.as_deref().unwrap_or("已失效"),
                                t.hops
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("；")
                };
                let body = if snapshot.events.is_empty() {
                    "当前工作库为空，尚未导入流水批次。".to_owned()
                } else {
                    report(&snapshot.events)
                };
                let message = format!(
                    "已解锁加密工作库（SQLCipher {ver}）。\n\
                     路径：{}\n\
                     库 ID：{}  |  修订号：{}\n\
                     已有批次：{} 批  |  隔离待核：{} 行  |  待核候选：{} 组  |  已保存任务：{task_list}\n\n{body}",
                    path.display(),
                    snapshot.db_id,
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
                        let dup = self
                            .store
                            .as_ref()
                            .ok_or("当前尚未打开任何工作库")?
                            .has_batch_for(&batch)
                            .map_err(|e| e.to_string())?;
                        let summary = batch.summary.clone();
                        let message = summary.format_preview_with_issues(dup, &batch.issues);
                        self.staged = Some(StagedImport {
                            preview_seq: seq,
                            db_id: self.db_id.clone(),
                            batch,
                        });
                        let snapshot = self.snapshot()?;
                        Ok(ResponseBody::ImportPreviewed {
                            snapshot,
                            preview_seq: seq,
                            summary,
                            duplicate_in_db: dup,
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
                match inspect_standard_workbook(&std_wb) {
                    ImportOutcome::Ready(batch) => {
                        let dup = self
                            .store
                            .as_ref()
                            .ok_or("当前尚未打开任何工作库")?
                            .has_batch_for(&batch)
                            .map_err(|e| e.to_string())?;
                        let summary = batch.summary.clone();
                        let mut message = summary.format_preview_with_issues(dup, &batch.issues);
                        if std_wb.excluded_footer_count > 0 {
                            message.push_str(&format!(
                                "\n（本次映射已显式排除 {} 行尾部合计/附注行）",
                                std_wb.excluded_footer_count
                            ));
                        }
                        self.staged = Some(StagedImport {
                            preview_seq: seq,
                            db_id: self.db_id.clone(),
                            batch,
                        });
                        let snapshot = self.snapshot()?;
                        Ok(ResponseBody::ImportPreviewed {
                            snapshot,
                            preview_seq: seq,
                            summary,
                            duplicate_in_db: dup,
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
            Command::CommitImport { preview_seq } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let Some(staged) = self.staged.take() else {
                    return Err("当前没有待确认的导入预检，请先点击「预览导入」".into());
                };
                if staged.preview_seq != preview_seq || staged.db_id != self.db_id {
                    return Err("预检状态已过期，请重新点击「预览导入」后再确认写入".into());
                }
                self.staged_mapping = None;
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let added = match expected_revision {
                    Some(exp) => db.add_if_revision(&staged.batch, exp),
                    None => db.add(&staged.batch),
                }
                .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                let mut message = if added {
                    format!(
                        "已原子提交批次 {}（本方 {}，有效已核 {} 行，隔离待核 {} 行，修订号 {}）。",
                        &staged.batch.hash[..12],
                        staged.batch.summary.owner,
                        staged.batch.rows.len(),
                        staged.batch.quarantined.len(),
                        snapshot.revision,
                    )
                } else {
                    format!(
                        "相同文件摘要已存在于工作库中，未重复写入（修订号仍为 {}）。",
                        snapshot.revision
                    )
                };
                if !snapshot.candidates.is_empty() {
                    message += &format!(
                        "\n检测到 {} 组待核候选（含双方镜像/同方重报），暂未计入确定边，请点「查看候选」。",
                        snapshot.candidates.len()
                    );
                }
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    review_mode: false,
                    task_events: None,
                })
            })(),
            Command::CancelImport => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                self.staged_mapping = None;
                let snapshot = self.snapshot()?;
                Ok(ResponseBody::Updated {
                    snapshot,
                    message: "已取消本次导入，未向工作库写入任何数据。".into(),
                    review_mode: false,
                    task_events: None,
                })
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
                })
            })(),
            Command::DecideCandidate { a, b, kind, reason } => {
                (|| -> Result<ResponseBody, String> {
                    self.check_context(exp_db, expected_revision)?;
                    self.staged = None;
                    let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                    match expected_revision {
                        Some(exp) => db.decide_if_revision(&a, &b, kind, &reason, exp),
                        None => db.decide(&a, &b, kind, &reason),
                    }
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
                        "{verb}（修订号 {}，理由：{reason_text}）。\n\n{}",
                        snapshot.revision,
                        snapshot.format_candidate_panel(0)
                    );
                    Ok(ResponseBody::Updated {
                        snapshot,
                        message,
                        review_mode: true,
                        task_events: None,
                    })
                })()
            }
            Command::UndoDecision { a, b } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                match expected_revision {
                    Some(exp) => db.undo_decision_if_revision(&a, &b, exp),
                    None => db.undo_decision(&a, &b),
                }
                .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                let message = format!(
                    "已撤销复核决定（修订号 {}），相关候选已恢复未决状态。\n\n{}",
                    snapshot.revision,
                    snapshot.format_candidate_panel(0)
                );
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    review_mode: true,
                    task_events: None,
                })
            })(),
            Command::ShowQuarantine => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let snapshot = self.snapshot()?;
                let message = snapshot.format_quarantine_panel();
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    review_mode: false,
                    task_events: None,
                })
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
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                match expected_revision {
                    Some(exp) => db.task_if_revision(&name, &anchor, hops, exp),
                    None => db.task(&name, &anchor, hops),
                }
                .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(ResponseBody::Updated {
                    snapshot,
                    message: format!("已保存命名任务「{name}」：锚点 {anchor}，最大跳数 {hops}。"),
                    review_mode: false,
                    task_events: None,
                })
            })(),
            Command::RunTask { name } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let name = name.trim().to_owned();
                if name.is_empty() {
                    return Err("请输入要运行的任务名称".into());
                }
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                let (task_events, prev) = db
                    .run_if_revision(&name, expected_revision)
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                let message = format!("前次修订 {prev:?} · 时序候选\n{}", report(&task_events));
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    review_mode: false,
                    task_events: Some(task_events),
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
                    "工作库当前已无剩余观察记录。".to_owned()
                } else {
                    report(&snapshot.events)
                };
                Ok(ResponseBody::Updated {
                    snapshot,
                    message: format!(
                        "已删除批次 {} 及相关配对、隔离行与运行摘要（修订号 {rev}）。\n\n{body}",
                        &hash[..hash.len().min(12)],
                    ),
                    review_mode: false,
                    task_events: None,
                })
            })(),
            Command::ShowAll => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let snapshot = self.snapshot()?;
                let message = if snapshot.events.is_empty() {
                    "当前工作库暂无观察记录。请选择标准 XLSX 后点击「预览导入」。".to_owned()
                } else {
                    report(&snapshot.events)
                };
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    review_mode: false,
                    task_events: None,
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
}
