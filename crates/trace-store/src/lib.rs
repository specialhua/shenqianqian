pub mod import;
pub mod p4_ops;
pub mod p4_types;
pub mod schema;

use import::{Batch, QuarantinedRow};
use p4_ops::{
    attach_stable_event_ids, bump_project_revision, clear_project_cache, ensure_project_exists,
    invalidate_runs_for_batch_in_project, mark_project_tasks_needs_refresh,
    prune_derived_canvas_and_task_state_in_project,
};
pub use p4_types::{
    AccountCardRecord, AccountRecord, BatchImpactPreview, IdentityHistoryEntry, IdentityMatchHint,
    ImportIdentityCheck, ImportIdentityMergeSpec, LocalBatchCatalogEntry, PrincipalAggregate,
    PrincipalRecord, ProjectBatchRef, ProjectRecord, SuspendedDecisionRecord, TaskCanvasState,
    TaskImpactReport, TaskRecord, TaskRunRecord, TaskRunResult,
};
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use schema::{
    create_v4_schema, decode_string_list_json, encode_string_list_json, gen_uid,
    infer_time_precision, migrate_to_v4, now_utc_string,
};
pub use schema::{DEFAULT_PROJECT_ID, DEFAULT_PROJECT_NAME, DEFAULT_RULE_VERSION, SCHEMA_VERSION};
use std::collections::BTreeSet;
use std::path::Path;
use trace_core::{
    classify_pair_with_identity, decode_string_map_json, encode_string_map_json,
    find_candidates_with_identity, pair_key, project, resolve_events_with_identity, total,
    validate_confirm_decision_with_identity, yuan, Candidate, CandidateKind, CardFilter,
    ConfirmedAccountIdentity, ConfirmedCardBinding, Decision, Event, IdentityContext, MatchConfig,
    ReviewKind, Row, RowMeta,
};

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchRecord {
    pub hash: String,
    pub file_hash: String,
    pub source_hash: String,
    pub sheet_name: String,
    pub mapping_version: String,
    pub rules_version: String,
    pub rules_digest: String,
    pub reconciled_summary: String,
    pub meta: String,
    pub owner: String,
    pub row_count: usize,
    pub origin_project_id: String,
    pub acquired_at: String,
    pub period_summary: String,
    pub source_filename: String,
    pub quality_summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewHistoryEntry {
    pub seq: i64,
    pub project_id: String,
    pub revision: i64,
    pub action: String,
    pub a: String,
    pub b: String,
    pub kind: String,
    pub reason: String,
    pub created_at: String,
}

/// SQL 查询层严格隔离读取指定项目的全部观察行（支持卡号/空卡号单筛）。
pub(crate) fn read_rows_for_project(conn: &Connection, project_id: &str) -> Res<Vec<Row>> {
    read_rows_for_project_filtered(conn, project_id, &CardFilter::All)
}

pub(crate) fn read_rows_for_project_filtered(
    conn: &Connection,
    project_id: &str,
    card_filter: &CardFilter,
) -> Res<Vec<Row>> {
    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Row> {
        let extra_raw: String = r.get(21)?;
        let extra_fields = decode_string_map_json(&extra_raw).unwrap_or_default();
        Ok(Row {
            id: r.get(0)?,
            owner: r.get(1)?,
            src: r.get(2)?,
            dst: r.get(3)?,
            currency: r.get(4)?,
            stamp: r.get(5)?,
            amount: r.get(6)?,
            after: r.get(7)?,
            orig_seq: r.get(8)?,
            ledger_seq: r.get(9)?,
            meta: RowMeta {
                source_id: r.get(10)?,
                orig_sheet: r.get(11)?,
                orig_row: r.get(12)?,
                orig_page: r.get(13)?,
                page_seq: r.get(14)?,
                verify_status: r.get(15)?,
                self_card: r.get(16)?,
                counter_name: r.get(17)?,
                counter_bank: r.get(18)?,
                bank_ref: r.get(19)?,
                summary: r.get(20)?,
                extra_fields,
            },
            evidence: r.get(22)?,
            note: r.get(23)?,
        })
    };

    match card_filter {
        CardFilter::All => {
            let mut q = conn.prepare(
                "SELECT o.id,o.owner,o.src,o.dst,o.currency,o.stamp,o.amount,o.bal,o.orig_seq,o.ledger_seq,
                        o.source_id,o.orig_sheet,o.orig_row,o.orig_page,o.page_seq,o.verify_status,
                        o.self_card,o.counter_name,o.counter_bank,o.bank_ref,o.summary,o.extra_json,
                        o.evidence,o.note
                 FROM obs o
                 INNER JOIN project_batches pb ON pb.batch_hash = o.batch
                 WHERE pb.project_id = ?1
                 ORDER BY substr(o.stamp,1,10),
                          CASE WHEN o.ledger_seq IS NOT NULL THEN 0 ELSE 1 END,
                          o.ledger_seq,
                          o.stamp,
                          o.orig_seq,
                          o.id",
            )?;
            let rows = q.query_map([project_id], map_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        }
        CardFilter::BlankCardOnly => {
            let mut q = conn.prepare(
                "SELECT o.id,o.owner,o.src,o.dst,o.currency,o.stamp,o.amount,o.bal,o.orig_seq,o.ledger_seq,
                        o.source_id,o.orig_sheet,o.orig_row,o.orig_page,o.page_seq,o.verify_status,
                        o.self_card,o.counter_name,o.counter_bank,o.bank_ref,o.summary,o.extra_json,
                        o.evidence,o.note
                 FROM obs o
                 INNER JOIN project_batches pb ON pb.batch_hash = o.batch
                 WHERE pb.project_id = ?1 AND trim(o.self_card) = ''
                 ORDER BY substr(o.stamp,1,10),
                          CASE WHEN o.ledger_seq IS NOT NULL THEN 0 ELSE 1 END,
                          o.ledger_seq,
                          o.stamp,
                          o.orig_seq,
                          o.id",
            )?;
            let rows = q.query_map([project_id], map_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        }
        CardFilter::Card(card_no) => {
            let mut q = conn.prepare(
                "SELECT o.id,o.owner,o.src,o.dst,o.currency,o.stamp,o.amount,o.bal,o.orig_seq,o.ledger_seq,
                        o.source_id,o.orig_sheet,o.orig_row,o.orig_page,o.page_seq,o.verify_status,
                        o.self_card,o.counter_name,o.counter_bank,o.bank_ref,o.summary,o.extra_json,
                        o.evidence,o.note
                 FROM obs o
                 INNER JOIN project_batches pb ON pb.batch_hash = o.batch
                 WHERE pb.project_id = ?1 AND trim(o.self_card) = ?2
                 ORDER BY substr(o.stamp,1,10),
                          CASE WHEN o.ledger_seq IS NOT NULL THEN 0 ELSE 1 END,
                          o.ledger_seq,
                          o.stamp,
                          o.orig_seq,
                          o.id",
            )?;
            let rows = q.query_map(params![project_id, card_no.trim()], map_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        }
    }
}

/// SQL 查询层严格隔离读取指定项目的有效复核决定（仅含两端均在本项目已引用批次且未被挂起的决定）。
pub(crate) fn read_decisions_for_project(
    conn: &Connection,
    project_id: &str,
) -> Res<Vec<Decision>> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut q = conn.prepare(
        "SELECT d.a, d.b, d.kind, d.reason
         FROM review_decisions d
         INNER JOIN obs oa ON oa.id = d.a
         INNER JOIN project_batches pba ON pba.batch_hash = oa.batch AND pba.project_id = d.project_id
         INNER JOIN obs ob ON ob.id = d.b
         INNER JOIN project_batches pbb ON pbb.batch_hash = ob.batch AND pbb.project_id = d.project_id
         WHERE d.project_id = ?1 AND d.status = 'active'
         ORDER BY d.rowid ASC",
    )?;
    for item in q.query_map([project_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })? {
        let (a, b, kind_s, reason) = item?;
        if let Some(kind) = ReviewKind::parse(&kind_s) {
            let (k1, k2) = pair_key(&a, &b);
            seen.insert((k1.to_owned(), k2.to_owned()));
            out.push(Decision { a, b, kind, reason });
        }
    }
    Ok(out)
}

/// SQL 查询层严格隔离读取指定项目的已确认身份关系：
/// - 待确认/已撤销卡绝不进入召回上下文；
/// - P4.6 强身份前置条件：仅当主体与账户均显式 `identity_status = 'verified'` 且加密库内存在完整证件类型与号码时，
///   `principal_verified` 才为 `true`，否则严禁按主体跨账户折叠！
pub(crate) fn read_identity_context_for_project(
    conn: &Connection,
    project_id: &str,
) -> Res<IdentityContext> {
    let accounts: Vec<ConfirmedAccountIdentity> = {
        let mut q = conn.prepare(
            "SELECT a.id, a.ledger_key, a.master_account, a.principal_id, p.name,
                    CASE WHEN a.identity_status = 'verified'
                          AND p.identity_status = 'verified'
                          AND trim(COALESCE(p.id_type, '')) != ''
                          AND trim(COALESCE(p.id_number_raw, '')) != ''
                         THEN 1 ELSE 0 END AS prin_verified
             FROM accounts a
             LEFT JOIN principals p ON p.id = a.principal_id AND p.project_id = a.project_id
             WHERE a.project_id = ?1 AND a.confirmed = 1
             ORDER BY a.rowid ASC",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok(ConfirmedAccountIdentity {
                account_id: r.get(0)?,
                ledger_key: r.get(1)?,
                master_account: r.get(2)?,
                principal_id: r.get(3)?,
                principal_name: r.get(4)?,
                principal_verified: r.get::<_, i64>(5)? != 0,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };

    let cards: Vec<ConfirmedCardBinding> = {
        let mut q = conn.prepare(
            "SELECT c.account_id, c.card_no, c.valid_from, c.valid_to
             FROM account_cards c
             INNER JOIN accounts a ON a.id = c.account_id AND a.project_id = c.project_id
             WHERE c.project_id = ?1 AND c.status = 'confirmed' AND a.confirmed = 1
             ORDER BY c.rowid ASC",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok(ConfirmedCardBinding {
                account_id: r.get(0)?,
                card_no: r.get(1)?,
                valid_from: r.get(2)?,
                valid_to: r.get(3)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };

    let managed_cards: BTreeSet<String> = {
        let mut q = conn.prepare("SELECT card_no FROM account_cards WHERE project_id = ?1")?;
        let rows = q.query_map([project_id], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<BTreeSet<_>>>()?
    };

    Ok(IdentityContext::from_confirmed_with_managed_cards(
        accounts,
        cards,
        managed_cards,
    ))
}

pub(crate) fn bump_revision_checked(tx: &Transaction<'_>, expected_rev: Option<i64>) -> Res<i64> {
    if let Some(exp) = expected_rev {
        let changed = tx.execute(
            "UPDATE info SET revision = revision + 1 WHERE revision = ?1",
            [exp],
        )?;
        if changed == 0 {
            let actual: i64 =
                tx.query_row("SELECT revision FROM info LIMIT 1", [], |r| r.get(0))?;
            return Err(format!(
                "跨进程修订冲突：预期修订 {exp}，当前修订 {actual}，未写入任何数据"
            )
            .into());
        }
        Ok(exp + 1)
    } else {
        tx.execute("UPDATE info SET revision = revision + 1", [])?;
        let new_rev: i64 = tx.query_row("SELECT revision FROM info LIMIT 1", [], |r| r.get(0))?;
        Ok(new_rev)
    }
}

pub struct Store(pub(crate) Connection);

impl Store {
    fn configure_pragmas(db: &Connection) -> Res<()> {
        db.execute_batch(
            "PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON; PRAGMA temp_store=MEMORY;",
        )?;
        Ok(())
    }

    fn init_or_migrate(mut db: Connection, key: &str, must_exist: bool) -> Res<Self> {
        if key.is_empty() {
            return Err("需要独立库口令".into());
        }
        db.pragma_update(None, "key", key)?;
        let ver: String = db.query_row("PRAGMA cipher_version", [], |r| r.get(0))?;
        if ver.trim().is_empty() {
            return Err("未启用 SQLCipher 加密，拒绝打开".into());
        }
        // 在任何写操作之前验证解密是否成功，确保错口令不触发任何写入或覆盖
        let _: i64 = db
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
            .map_err(|_| "口令错误或文件不是有效的加密工作库（原文件未被修改）")?;

        let has_info: i64 = db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='info'",
            [],
            |r| r.get(0),
        )?;

        if has_info == 0 {
            if must_exist {
                return Err("该加密库缺少审钱钱基础表结构（原文件未被修改）".into());
            }
            Self::configure_pragmas(&db)?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            create_v4_schema(&tx)?;
            tx.commit()?;
            return Ok(Self(db));
        }

        // 先只读检查数据库版本，未知版本（如未来 v99 或损坏 v0）直接拒绝且零写入
        let db_ver: i64 = db
            .query_row("SELECT version FROM info LIMIT 1", [], |r| r.get(0))
            .map_err(|_| "无法读取数据库版本号（原文件未被修改）")?;

        if !(1..=SCHEMA_VERSION).contains(&db_ver) {
            return Err(format!(
                "不支持的数据库版本 v{db_ver}（当前程序仅支持 v1..=v{SCHEMA_VERSION}），已拒绝打开且原文件未被修改"
            )
            .into());
        }

        Self::configure_pragmas(&db)?;
        if db_ver < SCHEMA_VERSION {
            migrate_to_v4(&mut db, db_ver)?;
        } else {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            create_v4_schema(&tx)?;
            tx.commit()?;
        }

        Ok(Self(db))
    }

    pub fn open(path: &str, key: &str) -> Res<Self> {
        if key.is_empty() {
            return Err("需要独立库口令".into());
        }
        let db = Connection::open(path)?;
        Self::init_or_migrate(db, key, false)
    }

    /// 显式新建加密库：若目标文件已存在则拒绝，避免误覆盖已有工作库；绝不自动灌入任何测试数据。
    pub fn create_new(path: &str, key: &str) -> Res<Self> {
        if path.trim().is_empty() || path == ":memory:" {
            return Err("请指定有效的加密库文件路径".into());
        }
        if key.is_empty() {
            return Err("需要独立库口令".into());
        }
        let target = Path::new(path);
        if target.exists() {
            return Err("目标库文件已存在，请使用「解锁加密库」或更换路径".into());
        }
        if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let db = Connection::open_with_flags(
            target,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        match Self::init_or_migrate(db, key, false) {
            Ok(store) => Ok(store),
            Err(err) => {
                let _ = std::fs::remove_file(target);
                Err(err)
            }
        }
    }

    /// 显式解锁已有加密库：文件不存在则报错，不创建新文件；口令错误或未知版本时零写入即退出，绝不覆盖原文件。
    pub fn open_existing(path: &str, key: &str) -> Res<Self> {
        if path.trim().is_empty() || path == ":memory:" {
            return Err("请指定已有的加密库文件路径".into());
        }
        if key.is_empty() {
            return Err("需要独立库口令".into());
        }
        let target = Path::new(path);
        if !target.exists() {
            return Err("目标加密库文件不存在，请检查路径或先点击「新建加密库」".into());
        }
        let db = Connection::open_with_flags(
            target,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Self::init_or_migrate(db, key, true)
    }

    pub fn db_id(&self) -> Res<String> {
        Ok(self
            .0
            .query_row("SELECT uid FROM info LIMIT 1", [], |r| r.get(0))?)
    }

    pub fn revision(&self) -> Res<i64> {
        Ok(self
            .0
            .query_row("SELECT revision FROM info LIMIT 1", [], |r| r.get(0))?)
    }

    pub fn schema_version(&self) -> Res<i64> {
        Ok(self
            .0
            .query_row("SELECT version FROM info LIMIT 1", [], |r| r.get(0))?)
    }

    pub fn has_batch(&self, hash: &str) -> Res<bool> {
        let count: i64 = self.0.query_row(
            "SELECT count(*) FROM batch WHERE hash=?1 OR file_hash=?1",
            [hash],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    /// 按解析批次 ID、`(原件摘要, 工作表名)` 或 `v1-migrated` 旧批次文件/原件摘要判断是否已导入本机库。
    pub fn has_batch_for(&self, b: &Batch) -> Res<bool> {
        let count: i64 = self.0.query_row(
            "SELECT count(*) FROM batch
             WHERE hash=?1
                OR (source_hash=?2 AND sheet_name=?3)
                OR (mapping_version='v1-migrated' AND (
                        (sheet_name IN (?3, '流水') AND (file_hash=?4 OR hash=?4 OR file_hash=?2 OR hash=?2 OR source_hash=?2))
                     OR (?4 != ?2 AND (file_hash=?4 OR hash=?4))
                ))",
            params![b.hash, b.source_hash, b.sheet_name, b.file_hash],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn has_batch_in_project(&self, project_id: &str, b: &Batch) -> Res<bool> {
        ensure_project_exists(&self.0, project_id)?;
        let count: i64 = self.0.query_row(
            "SELECT count(*) FROM batch b
             INNER JOIN project_batches pb ON pb.batch_hash = b.hash
             WHERE pb.project_id = ?5
               AND (b.hash=?1
                OR (b.source_hash=?2 AND b.sheet_name=?3)
                OR (b.mapping_version='v1-migrated' AND (
                        (b.sheet_name IN (?3, '流水') AND (b.file_hash=?4 OR b.hash=?4 OR b.file_hash=?2 OR b.hash=?2 OR b.source_hash=?2))
                     OR (?4 != ?2 AND (b.file_hash=?4 OR b.hash=?4))
                )))",
            params![b.hash, b.source_hash, b.sheet_name, b.file_hash, project_id],
            |r| r.get(0),
        )?;
        Ok(count > 0)
    }

    /// 列出本机工作库全部本地批次（仅用于跨年项目引用挑选，不含其他项目派生结果）。
    pub fn all_local_batches(&self) -> Res<Vec<BatchRecord>> {
        let mut q = self.0.prepare(
            "SELECT b.hash, b.file_hash, b.source_hash, b.sheet_name, b.mapping_version,
                    b.rules_version, b.rules_digest, b.reconciled_summary, b.meta,
                    COALESCE(min(o.owner), ''), count(o.id),
                    b.origin_project_id, b.acquired_at,
                    b.period_summary, b.source_filename, b.quality_summary
             FROM batch b
             LEFT JOIN obs o ON o.batch = b.hash
             GROUP BY b.hash, b.file_hash, b.source_hash, b.sheet_name, b.mapping_version,
                      b.rules_version, b.rules_digest, b.reconciled_summary, b.meta,
                      b.origin_project_id, b.acquired_at,
                      b.period_summary, b.source_filename, b.quality_summary
             ORDER BY b.rowid ASC",
        )?;
        let rows = q.query_map([], |r| {
            Ok(BatchRecord {
                hash: r.get(0)?,
                file_hash: r.get(1)?,
                source_hash: r.get(2)?,
                sheet_name: r.get(3)?,
                mapping_version: r.get(4)?,
                rules_version: r.get(5)?,
                rules_digest: r.get(6)?,
                reconciled_summary: r.get(7)?,
                meta: r.get(8)?,
                owner: r.get(9)?,
                row_count: r.get::<_, i64>(10)? as usize,
                origin_project_id: r.get(11)?,
                acquired_at: r.get(12)?,
                period_summary: r.get(13)?,
                source_filename: r.get(14)?,
                quality_summary: r.get(15)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// SQL 隔离读取指定项目引用的批次清单。
    pub fn batches_in_project(&self, project_id: &str) -> Res<Vec<BatchRecord>> {
        ensure_project_exists(&self.0, project_id)?;
        let mut q = self.0.prepare(
            "SELECT b.hash, b.file_hash, b.source_hash, b.sheet_name, b.mapping_version,
                    b.rules_version, b.rules_digest, b.reconciled_summary, b.meta,
                    COALESCE(min(o.owner), ''), count(o.id),
                    b.origin_project_id, b.acquired_at,
                    b.period_summary, b.source_filename, b.quality_summary
             FROM batch b
             INNER JOIN project_batches pb ON pb.batch_hash = b.hash
             LEFT JOIN obs o ON o.batch = b.hash
             WHERE pb.project_id = ?1
             GROUP BY b.hash, b.file_hash, b.source_hash, b.sheet_name, b.mapping_version,
                      b.rules_version, b.rules_digest, b.reconciled_summary, b.meta,
                      b.origin_project_id, b.acquired_at,
                      b.period_summary, b.source_filename, b.quality_summary
             ORDER BY pb.rowid ASC",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok(BatchRecord {
                hash: r.get(0)?,
                file_hash: r.get(1)?,
                source_hash: r.get(2)?,
                sheet_name: r.get(3)?,
                mapping_version: r.get(4)?,
                rules_version: r.get(5)?,
                rules_digest: r.get(6)?,
                reconciled_summary: r.get(7)?,
                meta: r.get(8)?,
                owner: r.get(9)?,
                row_count: r.get::<_, i64>(10)? as usize,
                origin_project_id: r.get(11)?,
                acquired_at: r.get(12)?,
                period_summary: r.get(13)?,
                source_filename: r.get(14)?,
                quality_summary: r.get(15)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn batches(&self) -> Res<Vec<BatchRecord>> {
        self.batches_in_project(DEFAULT_PROJECT_ID)
    }

    pub fn tasks(&self) -> Res<Vec<TaskRecord>> {
        self.tasks_in_project(DEFAULT_PROJECT_ID)
    }

    pub fn review_history_in_project(&self, project_id: &str) -> Res<Vec<ReviewHistoryEntry>> {
        ensure_project_exists(&self.0, project_id)?;
        let mut q = self.0.prepare(
            "SELECT seq, project_id, revision, action, a, b, kind, reason, created_at
             FROM review_history
             WHERE project_id = ?1
             ORDER BY seq ASC",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok(ReviewHistoryEntry {
                seq: r.get(0)?,
                project_id: r.get(1)?,
                revision: r.get(2)?,
                action: r.get(3)?,
                a: r.get(4)?,
                b: r.get(5)?,
                kind: r.get(6)?,
                reason: r.get(7)?,
                created_at: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn review_history(&self) -> Res<Vec<ReviewHistoryEntry>> {
        self.review_history_in_project(DEFAULT_PROJECT_ID)
    }

    pub fn cipher_version(&self) -> Res<String> {
        let ver: String = self
            .0
            .query_row("PRAGMA cipher_version", [], |r| r.get(0))?;
        if ver.trim().is_empty() {
            return Err("未启用 SQLCipher 加密，拒绝继续".into());
        }
        Ok(ver)
    }

    pub fn verify_integrity(&self) -> Res<String> {
        let ver = self.cipher_version()?;
        let integrity: String = self
            .0
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if integrity != "ok" {
            return Err(format!("integrity_check 失败：{integrity}").into());
        }
        let mut fk = self.0.prepare("PRAGMA foreign_key_check")?;
        if fk.query_map([], |_| Ok(()))?.next().is_some() {
            return Err("foreign_key_check 存在外键异常".into());
        }
        let mut ci = self.0.prepare("PRAGMA cipher_integrity_check")?;
        let mut cipher_issues = Vec::new();
        for row in ci.query_map([], |r| r.get::<_, String>(0))? {
            cipher_issues.push(row?);
        }
        if !cipher_issues.is_empty() {
            return Err(
                format!("cipher_integrity_check 异常：{}", cipher_issues.join("; ")).into(),
            );
        }
        Ok(ver)
    }

    fn add_to_project_inner(
        &mut self,
        project_id: &str,
        b: &Batch,
        purpose: &str,
        expected_rev: Option<i64>,
        identity_merge: Option<&ImportIdentityMergeSpec>,
    ) -> Res<(bool, Option<String>)> {
        for r in &b.rows {
            if r.currency != "CNY" {
                return Err(format!("拒绝写入非 CNY 币种观察：{}（{}）", r.id, r.currency).into());
            }
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        if let Some(exp) = expected_rev {
            let actual: i64 =
                tx.query_row("SELECT revision FROM info LIMIT 1", [], |r| r.get(0))?;
            if actual != exp {
                return Err(format!(
                    "跨进程修订冲突：预期修订 {exp}，当前修订 {actual}，未写入任何数据"
                )
                .into());
            }
        }

        let existing: Option<(String, String, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT hash, mapping_version, origin_project_id, acquired_at FROM batch
                 WHERE hash=?1
                    OR (source_hash=?2 AND sheet_name=?3)
                    OR (mapping_version='v1-migrated' AND (
                            (sheet_name IN (?3, '流水') AND (file_hash=?4 OR hash=?4 OR file_hash=?2 OR hash=?2 OR source_hash=?2))
                         OR (?4 != ?2 AND (file_hash=?4 OR hash=?4))
                    ))
                 LIMIT 1",
            )?;
            let mut rows = stmt.query(params![b.hash, b.source_hash, b.sheet_name, b.file_hash])?;
            if let Some(r) = rows.next()? {
                Some((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            } else {
                None
            }
        };
        if let Some((exist_hash, exist_map, origin_proj, acq_at)) = existing {
            let in_this_project: i64 = tx.query_row(
                "SELECT count(*) FROM project_batches WHERE project_id=?1 AND batch_hash=?2",
                params![project_id, exist_hash],
                |r| r.get(0),
            )?;
            if in_this_project > 0 {
                if exist_hash == b.hash
                    || exist_map == b.mapping_version
                    || exist_map == "v1-migrated"
                    || exist_map == "standard-v1"
                    || b.mapping_version == "standard-v1"
                {
                    // 重复导入幂等：直接返回 (false, None)，绝不修改已有身份关系或推进修订号！
                    return Ok((false, None));
                }
                return Err(format!(
                    "同原件（{}）工作表「{}」已按另一映射版本（{}）导入，请先删除旧批次再按新映射（{}）重导",
                    &b.source_hash[..b.source_hash.len().min(12)],
                    b.sheet_name,
                    exist_map,
                    b.mapping_version
                )
                .into());
            }
            return Err(format!(
                "本机工作库已存在该批次 {}（原始来源项目：{origin_proj}，取得时间：{acq_at}），请通过「引用历史批次」确认引用目的后引入项目「{project_id}」，绝不静默复制或改写来源",
                &exist_hash[..exist_hash.len().min(12)]
            )
            .into());
        }

        let now = now_utc_string();
        let obj_uid = gen_uid(&tx, "batch")?;
        let reconciled_summary = b.summary.reconciled_days.join("\n");
        let period_summary = if !b.summary.actual_period.trim().is_empty() {
            b.summary.actual_period.clone()
        } else {
            b.summary.declared_period.clone()
        };
        let source_filename = if !b.source_filename.trim().is_empty() {
            b.source_filename.trim().to_owned()
        } else {
            b.rows
                .first()
                .map(|r| {
                    if !r.meta.source_id.trim().is_empty() {
                        r.meta.source_id.trim().to_owned()
                    } else {
                        b.sheet_name.clone()
                    }
                })
                .unwrap_or_else(|| b.sheet_name.clone())
        };
        let quality_summary = if b.quarantined.is_empty() {
            if b.summary.reconciled_days.is_empty() {
                "有效通过".to_owned()
            } else {
                format!("通过(余额链{}日)", b.summary.reconciled_days.len())
            }
        } else {
            format!("有效{} / 隔离{}行", b.rows.len(), b.quarantined.len())
        };
        tx.execute(
            "INSERT INTO batch(
                hash,meta,file_hash,source_hash,sheet_name,mapping_version,
                rules_version,rules_digest,reconciled_summary,object_uid,
                origin_project_id,acquired_at,owner_hint,period_summary,row_count_hint,
                source_filename,quality_summary
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
            params![
                b.hash,
                b.meta,
                b.file_hash,
                b.source_hash,
                b.sheet_name,
                b.mapping_version,
                b.rules_version,
                b.rules_digest,
                reconciled_summary,
                obj_uid,
                project_id,
                now,
                b.summary.owner,
                period_summary,
                b.rows.len() as i64,
                source_filename,
                quality_summary
            ],
        )?;
        let ref_purpose = if purpose.trim().is_empty() {
            "本机首次导入"
        } else {
            purpose.trim()
        };
        tx.execute(
            "INSERT INTO project_batches(project_id,batch_hash,source_project_id,acquired_at,purpose,referenced_at)
             VALUES(?1,?2,?1,?3,?4,?3)",
            params![project_id, b.hash, now, ref_purpose],
        )?;

        for r in &b.rows {
            let extra_json = encode_string_map_json(&r.meta.extra_fields);
            let time_prec = infer_time_precision(&r.stamp);
            tx.execute(
                "INSERT INTO obs(
                    id,batch,owner,src,dst,stamp,amount,bal,evidence,note,
                    currency,orig_seq,ledger_seq,source_id,orig_sheet,orig_row,
                    orig_page,page_seq,verify_status,self_card,counter_name,
                    counter_bank,bank_ref,summary,extra_json,time_precision
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26)",
                params![
                    r.id,
                    b.hash,
                    r.owner,
                    r.src,
                    r.dst,
                    r.stamp,
                    r.amount,
                    r.after,
                    r.evidence,
                    r.note,
                    r.currency,
                    r.orig_seq,
                    r.ledger_seq,
                    r.meta.source_id,
                    r.meta.orig_sheet,
                    r.meta.orig_row,
                    r.meta.orig_page,
                    r.meta.page_seq,
                    r.meta.verify_status,
                    r.meta.self_card,
                    r.meta.counter_name,
                    r.meta.counter_bank,
                    r.meta.bank_ref,
                    r.meta.summary,
                    extra_json,
                    time_prec
                ],
            )?;
        }

        for q in &b.quarantined {
            tx.execute(
                "INSERT INTO quarantine VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                params![
                    q.id,
                    b.hash,
                    q.sheet,
                    q.line as i64,
                    q.col,
                    q.code,
                    q.raw_value,
                    q.detail,
                    q.owner,
                    q.stamp,
                    q.amount,
                    q.raw_line
                ],
            )?;
        }

        // 若为「写入并归并」，在同一 SQLCipher 写事务内原子完成主体存在性校验、账户不静默改绑校验与待核卡绑定，任一步失败整体回滚！
        let merged_account_id = if let Some(spec) = identity_merge {
            let ledger_key = spec.ledger_key.trim();
            let target_pid = spec.target_principal_id.trim();
            if ledger_key.is_empty() || target_pid.is_empty() {
                return Err("写入并归并缺少有效的账簿标识或目标主体 ID，已整体回滚".into());
            }
            let prin_ok: i64 = tx.query_row(
                "SELECT count(*) FROM principals WHERE project_id = ?1 AND id = ?2",
                params![project_id, target_pid],
                |r| r.get(0),
            )?;
            if prin_ok == 0 {
                return Err(format!(
                    "目标主体「{target_pid}」不存在于项目「{project_id}」中，已整体回滚（未写入批次）"
                )
                .into());
            }

            let existing_acct: Option<(String, Option<String>)> = tx
                .query_row(
                    "SELECT id, principal_id FROM accounts WHERE project_id = ?1 AND ledger_key = ?2",
                    params![project_id, ledger_key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;

            let acct_id = match existing_acct {
                Some((_eid, Some(cur_pid))) if cur_pid != target_pid => {
                    return Err(format!(
                        "账簿「{ledger_key}」已归属另一主体「{cur_pid}」，禁止静默改绑至「{target_pid}」（请先显式撤销原归属关系），本次导入已整体回滚"
                    )
                    .into());
                }
                Some((eid, _)) => {
                    tx.execute(
                        "UPDATE accounts
                         SET principal_id = ?1,
                             bank_name = CASE WHEN ?2 != '' THEN ?2 ELSE bank_name END,
                             account_name = CASE WHEN ?3 != '' THEN ?3 ELSE account_name END,
                             source_basis = CASE WHEN ?4 != '' THEN ?4 ELSE source_basis END,
                             confirmed = 1
                         WHERE project_id = ?5 AND id = ?6",
                        params![
                            target_pid,
                            spec.bank_name.trim(),
                            spec.account_name.trim(),
                            spec.source_basis.trim(),
                            project_id,
                            eid
                        ],
                    )?;
                    eid
                }
                None => {
                    let aid = gen_uid(&tx, "acct")?;
                    tx.execute(
                        "INSERT INTO accounts(
                            id,project_id,principal_id,ledger_key,master_account,bank_name,
                            account_name,currency,source_basis,confirmed,created_at
                         ) VALUES(?1,?2,?3,?4,NULL,?5,?6,'CNY',?7,1,?8)",
                        params![
                            aid,
                            project_id,
                            target_pid,
                            ledger_key,
                            spec.bank_name.trim(),
                            spec.account_name.trim(),
                            spec.source_basis.trim(),
                            now
                        ],
                    )?;
                    aid
                }
            };

            let mut seen_cards = BTreeSet::new();
            for raw_card in &spec.pending_cards {
                let card_no = raw_card.trim();
                if card_no.is_empty()
                    || card_no == ledger_key
                    || !seen_cards.insert(card_no.to_owned())
                {
                    continue;
                }
                // 若该卡号在当前项目已确认归属另一账户，严禁吞错或静默覆盖，整体回滚！
                let conflict_acct: Option<String> = tx
                    .query_row(
                        "SELECT account_id FROM account_cards
                         WHERE project_id = ?1 AND card_no = ?2 AND status = 'confirmed' AND account_id != ?3
                         LIMIT 1",
                        params![project_id, card_no, acct_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(other_acct) = conflict_acct {
                    return Err(format!(
                        "关联卡号「{card_no}」已确认归属于另一账户「{other_acct}」，禁止静默改绑，本次导入已整体回滚"
                    )
                    .into());
                }
                let already_on_acct: i64 = tx.query_row(
                    "SELECT count(*) FROM account_cards
                     WHERE project_id = ?1 AND account_id = ?2 AND card_no = ?3",
                    params![project_id, acct_id, card_no],
                    |r| r.get(0),
                )?;
                if already_on_acct == 0 {
                    let cid = gen_uid(&tx, "card")?;
                    tx.execute(
                        "INSERT INTO account_cards(
                            id,project_id,account_id,card_no,valid_from,valid_to,
                            source_basis,status,confirmed_at,revoked_at,revoke_reason
                         ) VALUES(?1,?2,?3,?4,'','',?5,'pending','','','')",
                        params![
                            cid,
                            project_id,
                            acct_id,
                            card_no,
                            "原表开户页提取（待人工确认卡有效期）"
                        ],
                    )?;
                }
            }

            Some(acct_id)
        } else {
            None
        };

        clear_project_cache(&tx, project_id)?;
        mark_project_tasks_needs_refresh(
            &tx,
            project_id,
            Some(&b.summary.owner),
            &format!(
                "项目新增批次 {}（本方 {}，{} 行）",
                &b.hash[..b.hash.len().min(12)],
                b.summary.owner,
                b.rows.len()
            ),
        )?;
        bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        tx.commit()?;
        Ok((true, merged_account_id))
    }

    pub fn add(&mut self, b: &Batch) -> Res<bool> {
        Ok(self
            .add_to_project_inner(DEFAULT_PROJECT_ID, b, "本机首次导入", None, None)?
            .0)
    }

    pub fn add_if_revision(&mut self, b: &Batch, expected_rev: i64) -> Res<bool> {
        Ok(self
            .add_to_project_inner(
                DEFAULT_PROJECT_ID,
                b,
                "本机首次导入",
                Some(expected_rev),
                None,
            )?
            .0)
    }

    pub fn add_to_project(
        &mut self,
        project_id: &str,
        b: &Batch,
        purpose: &str,
        expected_rev: Option<i64>,
    ) -> Res<bool> {
        Ok(self
            .add_to_project_inner(project_id, b, purpose, expected_rev, None)?
            .0)
    }

    /// 单一 SQLCipher 写事务原子完成「导入批次 + 人工确认归并主体 + 待核卡登记」：
    /// 任一步骤失败（含主体不存在、账簿已归属其他主体、卡号冲突或约束错误）整体回滚且绝不吞错；
    /// 重复导入返回 `(false, None)`，绝不修改已有身份关系或推进修订号。
    pub fn add_to_project_with_identity_merge(
        &mut self,
        project_id: &str,
        b: &Batch,
        purpose: &str,
        expected_rev: Option<i64>,
        merge_spec: &ImportIdentityMergeSpec,
    ) -> Res<(bool, Option<String>)> {
        self.add_to_project_inner(project_id, b, purpose, expected_rev, Some(merge_spec))
    }

    fn delete_inner(&mut self, hash: &str, expected_rev: Option<i64>) -> Res<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(exp) = expected_rev {
            let actual: i64 =
                tx.query_row("SELECT revision FROM info LIMIT 1", [], |r| r.get(0))?;
            if actual != exp {
                return Err(format!(
                    "跨进程修订冲突：预期修订 {exp}，当前修订 {actual}，未删除任何批次"
                )
                .into());
            }
        }
        let affected_projects: Vec<String> = {
            let mut q = tx
                .prepare("SELECT DISTINCT project_id FROM project_batches WHERE batch_hash = ?1")?;
            let rows = q.query_map([hash], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let affected_decs: Vec<(String, String, String, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT d.project_id, d.a, d.b, d.kind, d.reason
                 FROM review_decisions d
                 WHERE d.a IN (SELECT id FROM obs WHERE batch=?1)
                    OR d.b IN (SELECT id FROM obs WHERE batch=?1)",
            )?;
            let rows = stmt.query_map([hash], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        let now = now_utc_string();
        for pid in &affected_projects {
            // 1. 清除并失效引用了该批次的任务运行明细（严禁历史快照泄露已删数据）
            invalidate_runs_for_batch_in_project(&tx, pid, hash, "输入已删除，无法重现")?;
            clear_project_cache(&tx, pid)?;

            // 2. 更新任务范围与失效锚点状态
            let tasks: Vec<(String, Option<String>, String)> = {
                let mut q = tx.prepare(
                    "SELECT name, anchor, scope_batches_json FROM tasks WHERE project_id = ?1",
                )?;
                let rows = q.query_map([pid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for (tname, anchor, scope_json) in tasks {
                let mut scope = decode_string_list_json(&scope_json);
                scope.retain(|h| h != hash);
                let new_scope_json = encode_string_list_json(&scope);
                let anchor_in_batch = anchor.as_deref().is_some_and(|aid| {
                    tx.query_row(
                        "SELECT count(*) FROM obs WHERE id = ?1 AND batch = ?2",
                        params![aid, hash],
                        |r| r.get::<_, i64>(0),
                    )
                    .unwrap_or(0)
                        > 0
                });
                if anchor_in_batch {
                    tx.execute(
                        "UPDATE tasks
                         SET anchor_status = 'deleted',
                             scope_batches_json = ?1,
                             needs_refresh = 1,
                             impact_note = '锚点所在本机批次已物理删除，输入已删除，锚点已失效',
                             updated_at = ?2
                         WHERE project_id = ?3 AND name = ?4",
                        params![new_scope_json, now, pid, tname],
                    )?;
                } else {
                    tx.execute(
                        "UPDATE tasks
                         SET scope_batches_json = ?1,
                             needs_refresh = 1,
                             impact_note = '关联本机批次已物理删除，请重跑任务',
                             updated_at = ?2
                         WHERE project_id = ?3 AND name = ?4",
                        params![new_scope_json, now, pid, tname],
                    )?;
                }
            }
        }

        if tx.execute("DELETE FROM batch WHERE hash=?", [hash])? != 1 {
            return Err("批次不存在".into());
        }
        // 清理已无任何支持观察的孤立稳定事件
        tx.execute(
            "DELETE FROM stable_events
             WHERE NOT EXISTS (
                 SELECT 1 FROM stable_event_obs so
                 WHERE so.project_id = stable_events.project_id
                   AND so.stable_event_id = stable_events.stable_event_id
             )",
            [],
        )?;
        // 物理删除底层批次后，逐个受影响项目裁剪已失效的画布节点/选中事件与任务派生账户缓存（绝不影响其他项目合法数据）
        for pid in &affected_projects {
            prune_derived_canvas_and_task_state_in_project(&tx, pid)?;
        }
        tx.execute("DELETE FROM runs", [])?;

        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        for pid in &affected_projects {
            bump_project_revision(&tx, pid)?;
        }
        for (pid, a, b, kind, reason) in affected_decs {
            tx.execute(
                "INSERT INTO review_history(project_id,revision,action,a,b,kind,reason,created_at)
                 VALUES(?1,?2,'batch_deleted',?3,?4,?5,?6,?7)",
                params![pid, new_rev, a, b, kind, reason, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete(&mut self, hash: &str) -> Res<()> {
        self.delete_inner(hash, None)
    }

    pub fn delete_if_revision(&mut self, hash: &str, expected_rev: i64) -> Res<()> {
        self.delete_inner(hash, Some(expected_rev))
    }

    pub fn rows(&self) -> Res<Vec<Row>> {
        self.rows_in_project(DEFAULT_PROJECT_ID)
    }

    pub fn quarantined_in_project(&self, project_id: &str) -> Res<Vec<QuarantinedRow>> {
        ensure_project_exists(&self.0, project_id)?;
        let mut q = self.0.prepare(
            "SELECT q.id,q.sheet,q.line,q.col,q.code,q.raw_value,q.detail,q.owner,q.stamp,q.amount,q.raw_line
             FROM quarantine q
             INNER JOIN project_batches pb ON pb.batch_hash = q.batch
             WHERE pb.project_id = ?1
             ORDER BY q.batch,q.line,q.id",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok(QuarantinedRow {
                id: r.get(0)?,
                sheet: r.get(1)?,
                line: r.get::<_, i64>(2)? as usize,
                col: r.get(3)?,
                code: r.get(4)?,
                raw_value: r.get(5)?,
                detail: r.get(6)?,
                owner: r.get(7)?,
                stamp: r.get(8)?,
                amount: r.get(9)?,
                raw_line: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn quarantined(&self) -> Res<Vec<QuarantinedRow>> {
        self.quarantined_in_project(DEFAULT_PROJECT_ID)
    }

    pub fn decisions_in_project(&self, project_id: &str) -> Res<Vec<Decision>> {
        ensure_project_exists(&self.0, project_id)?;
        read_decisions_for_project(&self.0, project_id)
    }

    pub fn decisions(&self) -> Res<Vec<Decision>> {
        self.decisions_in_project(DEFAULT_PROJECT_ID)
    }

    pub fn candidates_in_project(&self, project_id: &str) -> Res<Vec<Candidate>> {
        ensure_project_exists(&self.0, project_id)?;
        let rows = read_rows_for_project(&self.0, project_id)?;
        let decs = read_decisions_for_project(&self.0, project_id)?;
        let id_ctx = read_identity_context_for_project(&self.0, project_id)?;
        Ok(find_candidates_with_identity(
            &rows,
            &decs,
            MatchConfig::default(),
            &id_ctx,
        ))
    }

    pub fn candidates(&self) -> Res<Vec<Candidate>> {
        self.candidates_in_project(DEFAULT_PROJECT_ID)
    }

    pub fn view_in_project(&self, project_id: &str) -> Res<Vec<Event>> {
        ensure_project_exists(&self.0, project_id)?;
        let rows = read_rows_for_project(&self.0, project_id)?;
        let decs = read_decisions_for_project(&self.0, project_id)?;
        let id_ctx = read_identity_context_for_project(&self.0, project_id)?;
        let mut events =
            resolve_events_with_identity(&rows, &decs, MatchConfig::default(), &id_ctx);
        attach_stable_event_ids(&self.0, project_id, &mut events)?;
        Ok(events)
    }

    pub fn view(&self) -> Res<Vec<Event>> {
        self.view_in_project(DEFAULT_PROJECT_ID)
    }

    fn decide_in_project_inner(
        &mut self,
        project_id: &str,
        a: &str,
        b: &str,
        kind: ReviewKind,
        reason: &str,
        expected_rev: Option<i64>,
    ) -> Res<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        if let Some(exp) = expected_rev {
            let actual: i64 =
                tx.query_row("SELECT revision FROM info LIMIT 1", [], |r| r.get(0))?;
            if actual != exp {
                return Err(format!(
                    "跨进程修订冲突：预期修订 {exp}，当前修订 {actual}，未保存复核决定"
                )
                .into());
            }
        }
        let rows = read_rows_for_project(&tx, project_id)?;
        let existing = read_decisions_for_project(&tx, project_id)?;
        let id_ctx = read_identity_context_for_project(&tx, project_id)?;
        let cfg = MatchConfig::default();

        let cand_kind = match kind {
            ReviewKind::Confirmed => {
                validate_confirm_decision_with_identity(&rows, &existing, a, b, cfg, &id_ctx)?
            }
            ReviewKind::Distinct => {
                let find = |s: &str| {
                    rows.iter()
                        .find(|r| r.id == s)
                        .ok_or("观察不存在于当前项目的已引用批次中")
                };
                let (ra, rb) = (find(a)?, find(b)?);
                let Some((ck, _)) = classify_pair_with_identity(ra, rb, cfg, &id_ctx) else {
                    return Err("不符合镜像或同方重报候选条件".into());
                };
                ck
            }
        };

        let (ka, kb) = pair_key(a, b);
        let reason = reason.trim();

        tx.execute(
            "INSERT OR REPLACE INTO review_decisions(project_id,a,b,kind,reason,status,suspended_reason)
             VALUES(?1,?2,?3,?4,?5,'active','')",
            params![project_id, ka, kb, kind.as_str(), reason],
        )?;

        if project_id == DEFAULT_PROJECT_ID {
            if kind == ReviewKind::Confirmed && cand_kind == CandidateKind::TwoSidedMirror {
                let pairs_busy: i64 = tx.query_row(
                    "SELECT count(*) FROM pairs WHERE a IN (?1,?2) OR b IN (?1,?2)",
                    params![ka, kb],
                    |r| r.get(0),
                )?;
                if pairs_busy == 0 {
                    tx.execute(
                        "INSERT OR IGNORE INTO pairs(a,b) VALUES(?1,?2)",
                        params![ka, kb],
                    )?;
                }
            } else {
                tx.execute(
                    "DELETE FROM pairs WHERE (a=?1 AND b=?2) OR (a=?2 AND b=?1)",
                    params![ka, kb],
                )?;
            }
        }

        clear_project_cache(&tx, project_id)?;
        mark_project_tasks_needs_refresh(
            &tx,
            project_id,
            None,
            "复核决定已变更，请重跑任务查看最新差异",
        )?;
        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        tx.execute(
            "INSERT INTO review_history(project_id,revision,action,a,b,kind,reason,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                project_id,
                new_rev,
                kind.as_str(),
                ka,
                kb,
                kind.as_str(),
                reason,
                now_utc_string()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn decide_in_project(
        &mut self,
        project_id: &str,
        a: &str,
        b: &str,
        kind: ReviewKind,
        reason: &str,
        expected_rev: Option<i64>,
    ) -> Res<()> {
        self.decide_in_project_inner(project_id, a, b, kind, reason, expected_rev)
    }

    pub fn decide(&mut self, a: &str, b: &str, kind: ReviewKind, reason: &str) -> Res<()> {
        self.decide_in_project_inner(DEFAULT_PROJECT_ID, a, b, kind, reason, None)
    }

    pub fn decide_if_revision(
        &mut self,
        a: &str,
        b: &str,
        kind: ReviewKind,
        reason: &str,
        expected_rev: i64,
    ) -> Res<()> {
        self.decide_in_project_inner(DEFAULT_PROJECT_ID, a, b, kind, reason, Some(expected_rev))
    }

    fn undo_decision_in_project_inner(
        &mut self,
        project_id: &str,
        a: &str,
        b: &str,
        expected_rev: Option<i64>,
    ) -> Res<()> {
        let (ka, kb) = pair_key(a, b);
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        if let Some(exp) = expected_rev {
            let actual: i64 =
                tx.query_row("SELECT revision FROM info LIMIT 1", [], |r| r.get(0))?;
            if actual != exp {
                return Err(format!(
                    "跨进程修订冲突：预期修订 {exp}，当前修订 {actual}，未撤销复核决定"
                )
                .into());
            }
        }
        let prev: Option<(String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT kind, reason FROM review_decisions
                 WHERE project_id=?1 AND ((a=?2 AND b=?3) OR (a=?3 AND b=?2)) LIMIT 1",
            )?;
            let mut rows = stmt.query(params![project_id, ka, kb])?;
            if let Some(r) = rows.next()? {
                Some((r.get(0)?, r.get(1)?))
            } else {
                None
            }
        };
        let n1 = tx.execute(
            "DELETE FROM review_decisions
             WHERE project_id=?1 AND ((a=?2 AND b=?3) OR (a=?3 AND b=?2))",
            params![project_id, ka, kb],
        )?;
        let n2 = if project_id == DEFAULT_PROJECT_ID {
            tx.execute(
                "DELETE FROM pairs WHERE (a=?1 AND b=?2) OR (a=?2 AND b=?1)",
                params![ka, kb],
            )?
        } else {
            0
        };
        if n1 == 0 && n2 == 0 {
            return Err("没有这条复核决定".into());
        }
        clear_project_cache(&tx, project_id)?;
        mark_project_tasks_needs_refresh(
            &tx,
            project_id,
            None,
            "已撤销复核决定，请重跑任务刷新结果",
        )?;
        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        let (prev_kind, prev_reason) = prev.unwrap_or_else(|| ("confirmed".into(), String::new()));
        tx.execute(
            "INSERT INTO review_history(project_id,revision,action,a,b,kind,reason,created_at)
             VALUES(?1,?2,'undo',?3,?4,?5,?6,?7)",
            params![
                project_id,
                new_rev,
                ka,
                kb,
                prev_kind,
                prev_reason,
                now_utc_string()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn undo_decision_in_project(
        &mut self,
        project_id: &str,
        a: &str,
        b: &str,
        expected_rev: Option<i64>,
    ) -> Res<()> {
        self.undo_decision_in_project_inner(project_id, a, b, expected_rev)
    }

    pub fn undo_decision(&mut self, a: &str, b: &str) -> Res<()> {
        self.undo_decision_in_project_inner(DEFAULT_PROJECT_ID, a, b, None)
    }

    pub fn undo_decision_if_revision(&mut self, a: &str, b: &str, expected_rev: i64) -> Res<()> {
        self.undo_decision_in_project_inner(DEFAULT_PROJECT_ID, a, b, Some(expected_rev))
    }

    pub fn link(&mut self, a: &str, b: &str) -> Res<()> {
        self.decide(a, b, ReviewKind::Confirmed, "")
    }

    pub fn unlink(&mut self, a: &str) -> Res<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prevs: Vec<(String, String, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT a, b, kind, reason FROM review_decisions
                 WHERE project_id=?1 AND (a=?2 OR b=?2)",
            )?;
            let rows = stmt.query_map(params![DEFAULT_PROJECT_ID, a], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let n1 = tx.execute("DELETE FROM pairs WHERE a=?1 OR b=?1", [a])?;
        let n2 = tx.execute(
            "DELETE FROM review_decisions WHERE project_id=?1 AND (a=?2 OR b=?2)",
            params![DEFAULT_PROJECT_ID, a],
        )?;
        if n1 == 0 && n2 == 0 {
            return Err("没有这条配对或复核决定".into());
        }
        clear_project_cache(&tx, DEFAULT_PROJECT_ID)?;
        let new_rev = bump_revision_checked(&tx, None)?;
        bump_project_revision(&tx, DEFAULT_PROJECT_ID)?;
        let ts = now_utc_string();
        if prevs.is_empty() {
            tx.execute(
                "INSERT INTO review_history(project_id,revision,action,a,b,kind,reason,created_at)
                 VALUES(?1,?2,'unlink',?3,'','confirmed','',?4)",
                params![DEFAULT_PROJECT_ID, new_rev, a, ts],
            )?;
        } else {
            for (ra, rb, kind, reason) in prevs {
                tx.execute(
                    "INSERT INTO review_history(project_id,revision,action,a,b,kind,reason,created_at)
                     VALUES(?1,?2,'unlink',?3,?4,?5,?6,?7)",
                    params![DEFAULT_PROJECT_ID, new_rev, ra, rb, kind, reason, ts],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn task(&mut self, name: &str, anchor: &str, hops: u32) -> Res<()> {
        let _ = self.save_task_in_project(DEFAULT_PROJECT_ID, name, anchor, hops, None, None)?;
        Ok(())
    }

    pub fn task_if_revision(
        &mut self,
        name: &str,
        anchor: &str,
        hops: u32,
        expected_rev: i64,
    ) -> Res<()> {
        let _ = self.save_task_in_project(
            DEFAULT_PROJECT_ID,
            name,
            anchor,
            hops,
            None,
            Some(expected_rev),
        )?;
        Ok(())
    }

    pub fn run(&mut self, name: &str) -> Res<(Vec<Event>, Option<i64>)> {
        self.run_if_revision(name, None)
    }

    pub fn run_if_revision(
        &mut self,
        name: &str,
        expected_rev: Option<i64>,
    ) -> Res<(Vec<Event>, Option<i64>)> {
        let res = self.run_task_in_project(DEFAULT_PROJECT_ID, name, expected_rev)?;
        Ok((res.events, res.prev_revision))
    }
}

pub fn report(es: &[Event]) -> String {
    let mut s = String::new();
    for ((a, b), list) in project(es) {
        s += &format!("{a} → {b}  {} 元  {} 笔\n", yuan(total(&list)), list.len());
        for e in list {
            for r in e.refs {
                s += &format!("  {}  {}  {}\n", r.stamp, r.evidence, r.note)
            }
        }
    }
    for e in es
        .iter()
        .filter(|e| e.pending || !trace_core::named(&e.row.dst) || !trace_core::named(&e.row.src))
    {
        s += &format!("未计入边  {} {}\n", e.row.evidence, e.row.id)
    }
    s
}
