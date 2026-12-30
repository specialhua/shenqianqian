//! 后台单写线程：所有 XLSX 解析、加密库打开/新建/提交、镜像配对、任务保存重跑与批次删除
//! 均在唯一的写线程内串行执行；所有请求与响应均携带 `(db_id, revision, seq)`，界面拒收过期响应。

use crate::probe;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use trace_core::{mirrors, yuan, Event};
use trace_store::import::{read, Batch, BatchSummary};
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
    pub events: Vec<Event>,
    pub batches: Vec<BatchRecord>,
    pub tasks: Vec<TaskRecord>,
    pub first_inflow_row_id: Option<String>,
    pub last_batch_hash: Option<String>,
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
    CommitImport {
        preview_seq: u64,
    },
    CancelImport,
    ReviewCandidate,
    ConfirmPair {
        a: String,
        b: String,
    },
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
        pending_pair: Option<(String, String)>,
        task_events: Option<Vec<Event>>,
    },
    ImportPreviewed {
        snapshot: Snapshot,
        preview_seq: u64,
        summary: BatchSummary,
        duplicate_in_db: bool,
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

struct WorkerEngine {
    store: Option<Store>,
    db_id: String,
    revision: i64,
    mode: DbMode,
    staged: Option<StagedImport>,
}

impl WorkerEngine {
    fn new() -> Self {
        Self {
            store: None,
            db_id: String::new(),
            revision: 0,
            mode: DbMode::MemoryDemo,
            staged: None,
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
        let events = db.view().map_err(|e| e.to_string())?;
        let batches = db.batches().map_err(|e| e.to_string())?;
        let last_batch_hash = batches.last().map(|b| b.hash.clone());
        let tasks = db.tasks().map_err(|e| e.to_string())?;
        Ok(Snapshot {
            db_id,
            revision,
            mode: self.mode.clone(),
            row_count: rows.len(),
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
            if expected_rev != self.revision {
                return Err(format!(
                    "数据修订已更新（请求修订 {expected_rev}，当前修订 {}），请重新核对后再提交",
                    self.revision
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
                self.store = None;
                return None;
            }
            Command::OpenMemoryDemo {
                auto_load_a,
                fixture_a,
            } => (|| -> Result<ResponseBody, String> {
                self.staged = None;
                let mut db = Store::open(":memory:", "synthetic")
                    .map_err(|e| format!("初始化内存演示失败：{e}"))?;
                let mut msg =
                    "已切换至内存演示模式（关闭窗口即清空，仅用于合成样例体验）。".to_owned();
                if auto_load_a {
                    let b = read(&fixture_a, false)?;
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
                    pending_pair: None,
                    task_events: None,
                })
            })(),
            Command::CreateEncryptedDb { path, key } => (|| -> Result<ResponseBody, String> {
                let path_str = path.to_string_lossy().into_owned();
                let db = Store::create_new(&path_str, &key).map_err(|e| e.to_string())?;
                let ver = db.cipher_version().map_err(|e| e.to_string())?;
                self.staged = None;
                self.store = Some(db);
                self.mode = DbMode::Persistent(path.clone());
                let snapshot = self.snapshot()?;
                let message = format!(
                    "已新建空白加密工作库（禁止自动灌入样例数据）。\n\
                     路径：{}\n\
                     库 ID：{}\n\
                     修订号：{}\n\
                     加密引擎：SQLCipher {ver}\n\
                     当前观察 0 条。请在下方选择标准 XLSX 并点击「预览导入」。",
                    path.display(),
                    snapshot.db_id,
                    snapshot.revision,
                );
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    pending_pair: None,
                    task_events: None,
                })
            })(),
            Command::UnlockEncryptedDb { path, key } => (|| -> Result<ResponseBody, String> {
                let path_str = path.to_string_lossy().into_owned();
                // 先在临时变量中验证解锁，失败时不关闭、不破坏当前会话，也不覆盖目标文件。
                let db = Store::open_existing(&path_str, &key).map_err(|e| e.to_string())?;
                let ver = db.cipher_version().map_err(|e| e.to_string())?;
                self.staged = None;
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
                     已有批次：{} 批  |  已保存任务：{task_list}\n\n{body}",
                    path.display(),
                    snapshot.db_id,
                    snapshot.revision,
                    snapshot.batches.len(),
                );
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    pending_pair: None,
                    task_events: None,
                })
            })(),
            Command::PreviewImport { path } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                match read(&path, false) {
                    Ok(batch) => {
                        let dup = self
                            .store
                            .as_ref()
                            .ok_or("当前尚未打开任何工作库")?
                            .has_batch(&batch.hash)
                            .map_err(|e| e.to_string())?;
                        let summary = batch.summary.clone();
                        let message = summary.format_preview(dup);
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
                    Err(err) => Err(format!(
                        "【导入前预检失败（未写入任何数据）】\n文件：{}\n异常原因：{err}",
                        path.display()
                    )),
                }
            })(),
            Command::CommitImport { preview_seq } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                let Some(staged) = self.staged.take() else {
                    return Err("当前没有待确认的导入预检，请先点击「预览导入」".into());
                };
                if staged.preview_seq != preview_seq || staged.db_id != self.db_id {
                    return Err("预检状态已过期，请重新点击「预览导入」后再确认写入".into());
                }
                let added = self
                    .store
                    .as_mut()
                    .ok_or("当前尚未打开任何工作库")?
                    .add(&staged.batch)
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                let pending = snapshot.events.iter().filter(|e| e.pending).count();
                let mut message = if added {
                    format!(
                        "已原子提交批次 {}（本方 {}，新增 {} 条观察，修订号 {}）。",
                        &staged.batch.hash[..12],
                        staged.batch.summary.owner,
                        staged.batch.rows.len(),
                        snapshot.revision,
                    )
                } else {
                    format!(
                        "相同文件摘要已存在于工作库中，未重复写入（修订号仍为 {}）。",
                        snapshot.revision
                    )
                };
                if pending > 0 {
                    message += &format!(
                        "\n检测到 {pending} 条待核镜像行，暂未计入确定边，请点「查看候选」。"
                    );
                }
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    pending_pair: None,
                    task_events: None,
                })
            })(),
            Command::CancelImport => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let snapshot = self.snapshot()?;
                Ok(ResponseBody::Updated {
                    snapshot,
                    message: "已取消本次导入，未向工作库写入任何数据。".into(),
                    pending_pair: None,
                    task_events: None,
                })
            })(),
            Command::ReviewCandidate => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let snapshot = self.snapshot()?;
                let es = &snapshot.events;
                let mates = |a: &Event| {
                    es.iter()
                        .filter(|b| b.pending && mirrors(&a.row, &b.row))
                        .collect::<Vec<_>>()
                };
                let mut pending_pair = None;
                let mut message =
                    "没有唯一可核对的镜像对。多对多冲突需在命令行按原行 ID 核对。".to_owned();
                for a in es.iter().filter(|e| e.pending) {
                    let bs = mates(a);
                    if bs.len() == 1 && mates(bs[0]).len() == 1 {
                        let b = &bs[0].row;
                        let a = &a.row;
                        message = format!(
                            "待确认  {} → {}   {} 元   请核对两行及其原始凭据，金额和日期相同只代表候选。\n{}  {}  {}\n{}  {}  {}",
                            a.src,
                            a.dst,
                            yuan(a.amount.into()),
                            a.stamp,
                            a.evidence,
                            a.note,
                            b.stamp,
                            b.evidence,
                            b.note
                        );
                        pending_pair = Some((a.id.clone(), b.id.clone()));
                        break;
                    }
                }
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    pending_pair,
                    task_events: None,
                })
            })(),
            Command::ConfirmPair { a, b } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                self.store
                    .as_mut()
                    .ok_or("当前尚未打开任何工作库")?
                    .link(&a, &b)
                    .map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                let pending = snapshot.events.iter().filter(|e| e.pending).count();
                let mut message = format!(
                    "已确认一对镜像交易（修订号 {}）。再次点「查看候选」，或点击图上金额查原行。",
                    snapshot.revision
                );
                if pending > 0 {
                    message +=
                        &format!("\n仍有 {pending} 条待核行未计入确定边，请继续点击「查看候选」。");
                }
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    pending_pair: None,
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
                db.task(&name, &anchor, hops).map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                Ok(ResponseBody::Updated {
                    snapshot,
                    message: format!("已保存命名任务「{name}」：锚点 {anchor}，最大跳数 {hops}。"),
                    pending_pair: None,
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
                let (task_events, prev) = db.run(&name).map_err(|e| e.to_string())?;
                let snapshot = self.snapshot()?;
                let message = format!("前次修订 {prev:?} · 时序候选\n{}", report(&task_events));
                Ok(ResponseBody::Updated {
                    snapshot,
                    message,
                    pending_pair: None,
                    task_events: Some(task_events),
                })
            })(),
            Command::DeleteBatch { hash } => (|| -> Result<ResponseBody, String> {
                self.check_context(exp_db, expected_revision)?;
                self.staged = None;
                let db = self.store.as_mut().ok_or("当前尚未打开任何工作库")?;
                db.delete(&hash).map_err(|e| e.to_string())?;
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
                        "已删除批次 {} 及相关配对与运行摘要（修订号 {rev}）。\n\n{body}",
                        &hash[..hash.len().min(12)],
                    ),
                    pending_pair: None,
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
                    pending_pair: None,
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
        // 旧序号到达必须被拒收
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
        // 新序号但属于已切换前的旧库也必须被拒收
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

        // 1. 新建加密库：禁止自动灌入 A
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

        // 2. 预检 A 展示摘要，取消导入后零写入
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

        // 3. 预检 bad.xlsx 返回余额异常且零写入
        let bad = call(
            &handle,
            &rx,
            &mut guard,
            Command::PreviewImport { path: fixture_bad },
        );
        assert!(bad.result.unwrap_err().contains("余额"));

        // 4. 关闭后校验：重复新建拒绝、错误口令解锁拒绝且文件字节 SHA-256 完全不变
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

        // === 会话 1：GUI 后台写线程新建空库 -> 预检并导入 A -> 保存锚点任务 -> 运行 -> 退出 ===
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

        // === 会话 2：重启后解锁 -> 补 B -> 重复补 B -> 两次确认本对 -> 运行任务 -> 删 B -> 运行任务 ===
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

        // 补 B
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

        // 重复补 B：预检提示重复，提交不增加批次也不改修订号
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

        // 确认两对镜像
        for _ in 0..2 {
            let rev = call(&h2, &rx2, &mut g2, Command::ReviewCandidate);
            let ResponseBody::Updated { pending_pair, .. } = rev.result.unwrap() else {
                panic!("expected review");
            };
            let (a, b) = pending_pair.expect("expected mirror candidate");
            call(&h2, &rx2, &mut g2, Command::ConfirmPair { a, b })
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

        // 删 B 再运行任务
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

        // === 用 trace-store 的 ledger 二进制（或直接通过 Store）对比完全一致的输出 ===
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
            // 即使在单独 cargo test -p trace-desktop（尚未先构建 ledger）时也通过 Store 逐字校验一致
            let mut db = Store::open(cli_db.to_str().unwrap(), key).unwrap();
            let ba = read(&fixture_a, false).unwrap();
            let bb = read(&fixture_b, false).unwrap();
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
}
