pub mod import;
use import::{Batch, QuarantinedRow};
use rusqlite::{params, Connection, OpenFlags, Transaction, TransactionBehavior};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use trace_core::{
    classify_pair, decode_string_map_json, encode_string_map_json, find_candidates, forward,
    pair_key, project, resolve_events, total, validate_confirm_decision, yuan, Candidate,
    CandidateKind, Decision, Event, MatchConfig, ReviewKind, Row, RowMeta,
};

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;
pub const SCHEMA_VERSION: i64 = 2;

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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRecord {
    pub name: String,
    pub anchor: Option<String>,
    pub hops: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewHistoryEntry {
    pub seq: i64,
    pub revision: i64,
    pub action: String,
    pub a: String,
    pub b: String,
    pub kind: String,
    pub reason: String,
    pub created_at: String,
}

fn now_utc_string() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".into())
}

fn table_has_column(tx: &Transaction<'_>, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut stmt = tx.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols = stmt.query_map([], |r| r.get::<_, String>(1))?;
    for c in cols {
        if c? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn ensure_column(
    tx: &Transaction<'_>,
    table: &str,
    column: &str,
    ddl_type: &str,
) -> rusqlite::Result<()> {
    if !table_has_column(tx, table, column)? {
        tx.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {ddl_type}"),
            [],
        )?;
    }
    Ok(())
}

fn create_v2_schema(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS info(uid TEXT PRIMARY KEY,revision INTEGER,version INTEGER);
 INSERT INTO info SELECT lower(hex(randomblob(16))),0,2 WHERE NOT EXISTS(SELECT 1 FROM info);
 CREATE TABLE IF NOT EXISTS schema_migrations(version INTEGER PRIMARY KEY,detail TEXT NOT NULL,migrated_at TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS batch(
     hash TEXT PRIMARY KEY,
     meta TEXT,
     file_hash TEXT NOT NULL DEFAULT '',
     source_hash TEXT NOT NULL DEFAULT '',
     sheet_name TEXT NOT NULL DEFAULT '',
     mapping_version TEXT NOT NULL DEFAULT '',
     rules_version TEXT NOT NULL DEFAULT '',
     rules_digest TEXT NOT NULL DEFAULT '',
     reconciled_summary TEXT NOT NULL DEFAULT ''
 );
 CREATE UNIQUE INDEX IF NOT EXISTS idx_batch_source_sheet ON batch(source_hash, sheet_name);
 CREATE TABLE IF NOT EXISTS obs(
     id TEXT PRIMARY KEY,
     batch TEXT REFERENCES batch ON DELETE CASCADE,
     owner TEXT,
     src TEXT,
     dst TEXT,
     stamp TEXT,
     amount INTEGER,
     bal INTEGER,
     evidence TEXT,
     note TEXT,
     currency TEXT NOT NULL DEFAULT 'CNY',
     orig_seq INTEGER NOT NULL DEFAULT 0,
     ledger_seq INTEGER,
     source_id TEXT NOT NULL DEFAULT '',
     orig_sheet TEXT NOT NULL DEFAULT '',
     orig_row INTEGER,
     orig_page TEXT NOT NULL DEFAULT '',
     page_seq TEXT NOT NULL DEFAULT '',
     verify_status TEXT NOT NULL DEFAULT '',
     self_card TEXT NOT NULL DEFAULT '',
     counter_name TEXT NOT NULL DEFAULT '',
     counter_bank TEXT NOT NULL DEFAULT '',
     bank_ref TEXT NOT NULL DEFAULT '',
     summary TEXT NOT NULL DEFAULT '',
     extra_json TEXT NOT NULL DEFAULT '{}'
 );
 CREATE INDEX IF NOT EXISTS ledger ON obs(owner,stamp);
 CREATE INDEX IF NOT EXISTS idx_obs_batch_ledger ON obs(batch,ledger_seq,orig_seq);
 CREATE TABLE IF NOT EXISTS pairs(a TEXT PRIMARY KEY REFERENCES obs ON DELETE CASCADE,b TEXT UNIQUE REFERENCES obs ON DELETE CASCADE);
 CREATE TABLE IF NOT EXISTS tasks(name TEXT PRIMARY KEY,anchor TEXT REFERENCES obs ON DELETE SET NULL,hops INT);
 CREATE TABLE IF NOT EXISTS runs(name TEXT,revision INT,n INT,PRIMARY KEY(name,revision));
 CREATE TABLE IF NOT EXISTS quarantine(id TEXT PRIMARY KEY,batch TEXT REFERENCES batch ON DELETE CASCADE,sheet TEXT,line INT,col TEXT,code TEXT,raw_value TEXT,detail TEXT,owner TEXT,stamp TEXT,amount INT,raw_line TEXT);
 CREATE TABLE IF NOT EXISTS review_decisions(a TEXT NOT NULL REFERENCES obs ON DELETE CASCADE,b TEXT NOT NULL REFERENCES obs ON DELETE CASCADE,kind TEXT NOT NULL,reason TEXT NOT NULL,PRIMARY KEY(a,b));
 CREATE TABLE IF NOT EXISTS review_history(
     seq INTEGER PRIMARY KEY AUTOINCREMENT,
     revision INTEGER NOT NULL,
     action TEXT NOT NULL,
     a TEXT NOT NULL,
     b TEXT NOT NULL,
     kind TEXT NOT NULL,
     reason TEXT NOT NULL,
     created_at TEXT NOT NULL
 );",
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO schema_migrations(version,detail,migrated_at) VALUES(2,'initial v2 schema',?1)",
        [now_utc_string()],
    )?;
    Ok(())
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F'))
}

/// 从旧 v1 `batch.meta`（`format!("{:?}", BTreeMap)` 文本）中提取指定键的值。
fn extract_debug_map_value(meta_str: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\": \"");
    let start = meta_str.find(&needle)? + needle.len();
    let rest = &meta_str[start..];
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => {
                if let Some(esc) = chars.next() {
                    out.push(esc);
                } else {
                    return None;
                }
            }
            other => out.push(other),
        }
    }
    None
}

/// 从旧 v1 `batch.meta` 的 `完整性依据`（如 `表=CSV，...`）提取工作表名。
fn extract_sheet_from_v1_meta(meta_str: &str) -> Option<String> {
    let integrity = extract_debug_map_value(meta_str, "完整性依据")?;
    let start = integrity.find("表=")? + "表=".len();
    let rest = &integrity[start..];
    let end = rest
        .find(['，', ',', '）', ')', '；', ';'])
        .unwrap_or(rest.len());
    let sheet = rest[..end].trim();
    if sheet.is_empty() {
        None
    } else {
        Some(sheet.to_owned())
    }
}

/// 从旧 v1 `obs.evidence`（形如 `A 流水!2 · src.csv CSV 第2行` 或 `A Sheet!2 · ...`）提取统一工作表名。
fn extract_sheet_from_v1_evidences(evidences: &[String]) -> Option<String> {
    let mut sheets = BTreeSet::new();
    for ev in evidences {
        if let Some((_, right)) = ev.split_once(" · ") {
            let tokens: Vec<&str> = right.split_whitespace().collect();
            if tokens.len() >= 3 {
                let cand = tokens[tokens.len() - 2];
                if !cand.is_empty() && cand != "流水" {
                    sheets.insert(cand.to_owned());
                    continue;
                }
            }
        }
        if let Some((left, _)) = ev.split_once('!') {
            if let Some(sheet) = left.split_whitespace().last() {
                if !sheet.is_empty() {
                    sheets.insert(sheet.to_owned());
                }
            }
        }
    }
    if sheets.len() == 1 {
        sheets.into_iter().next()
    } else {
        None
    }
}

/// 事务化 v1 -> v2 迁移：任意步骤失败自动回滚，绝不留下半迁移状态。
fn migrate_v1_to_v2(db: &mut Connection) -> Res<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;

    // 1. 补齐 batch 结构化来源/工作表/映射/规则摘要列并回填旧数据（尽量从旧 meta / evidence 还原真实原件摘要与原表名）
    ensure_column(&tx, "batch", "file_hash", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "batch", "source_hash", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "batch", "sheet_name", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "batch", "mapping_version", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "batch", "rules_version", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "batch", "rules_digest", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(
        &tx,
        "batch",
        "reconciled_summary",
        "TEXT NOT NULL DEFAULT ''",
    )?;

    let v1_batches: Vec<(String, String)> = {
        let mut q = tx.prepare("SELECT hash, COALESCE(meta, '') FROM batch ORDER BY rowid ASC")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut claimed_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for (old_hash, old_meta) in v1_batches {
        let evs: Vec<String> = {
            let mut q = tx.prepare("SELECT COALESCE(evidence, '') FROM obs WHERE batch=?1")?;
            let rows = q.query_map([&old_hash], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let extracted_src = extract_debug_map_value(&old_meta, "原件摘要")
            .filter(|s| is_sha256_hex(s))
            .map(|s| s.to_ascii_lowercase());
        let extracted_sheet = extract_sheet_from_v1_meta(&old_meta)
            .or_else(|| extract_sheet_from_v1_evidences(&evs))
            .unwrap_or_else(|| "流水".to_owned());

        let candidate_src = extracted_src.unwrap_or_else(|| old_hash.clone());
        let (final_src, final_sheet) =
            if claimed_pairs.insert((candidate_src.clone(), extracted_sheet.clone())) {
                (candidate_src, extracted_sheet)
            } else {
                claimed_pairs.insert((old_hash.clone(), "流水".to_owned()));
                (old_hash.clone(), "流水".to_owned())
            };

        tx.execute(
            "UPDATE batch SET
                file_hash = CASE WHEN file_hash = '' THEN ?1 ELSE file_hash END,
                source_hash = CASE WHEN source_hash = '' THEN ?2 ELSE source_hash END,
                sheet_name = CASE WHEN sheet_name = '' THEN ?3 ELSE sheet_name END,
                mapping_version = CASE WHEN mapping_version = '' THEN 'v1-migrated' ELSE mapping_version END
             WHERE hash = ?1",
            params![old_hash, final_src, final_sheet],
        )?;
    }
    tx.execute(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_batch_source_sheet ON batch(source_hash, sheet_name)",
        [],
    )?;

    // 2. 补齐 obs 结构化币种/排序/来源/卡号/参考号/扩展字段列
    ensure_column(&tx, "obs", "currency", "TEXT NOT NULL DEFAULT 'CNY'")?;
    ensure_column(&tx, "obs", "orig_seq", "INTEGER NOT NULL DEFAULT 0")?;
    ensure_column(&tx, "obs", "ledger_seq", "INTEGER")?;
    ensure_column(&tx, "obs", "source_id", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "obs", "orig_sheet", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "obs", "orig_row", "INTEGER")?;
    ensure_column(&tx, "obs", "orig_page", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "obs", "page_seq", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "obs", "verify_status", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "obs", "self_card", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "obs", "counter_name", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "obs", "counter_bank", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "obs", "bank_ref", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "obs", "summary", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(&tx, "obs", "extra_json", "TEXT NOT NULL DEFAULT '{}'")?;
    tx.execute(
        "CREATE INDEX IF NOT EXISTS idx_obs_batch_ledger ON obs(batch,ledger_seq,orig_seq)",
        [],
    )?;

    // 为 v1 历史 obs 回填 orig_row / orig_seq（从 id 的 `:行号` 提取）
    let v1_obs: Vec<(String, String)> = {
        let mut q = tx.prepare("SELECT id, batch FROM obs ORDER BY rowid ASC")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut seq_by_batch: BTreeMap<String, i64> = BTreeMap::new();
    for (id, batch) in v1_obs {
        let seq = seq_by_batch.entry(batch).or_insert(0);
        *seq += 1;
        let orig_row = id.rsplit_once(':').and_then(|(_, n)| n.parse::<i64>().ok());
        tx.execute(
            "UPDATE obs SET orig_seq = CASE WHEN orig_seq = 0 THEN ?1 ELSE orig_seq END,
                            orig_row = COALESCE(orig_row, ?2)
             WHERE id = ?3",
            params![*seq, orig_row, id],
        )?;
    }

    // 3. 补齐增量表与复核历史表，并同步旧 pairs 到 review_decisions
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS quarantine(id TEXT PRIMARY KEY,batch TEXT REFERENCES batch ON DELETE CASCADE,sheet TEXT,line INT,col TEXT,code TEXT,raw_value TEXT,detail TEXT,owner TEXT,stamp TEXT,amount INT,raw_line TEXT);
 CREATE TABLE IF NOT EXISTS review_decisions(a TEXT NOT NULL REFERENCES obs ON DELETE CASCADE,b TEXT NOT NULL REFERENCES obs ON DELETE CASCADE,kind TEXT NOT NULL,reason TEXT NOT NULL,PRIMARY KEY(a,b));
 CREATE TABLE IF NOT EXISTS review_history(
     seq INTEGER PRIMARY KEY AUTOINCREMENT,
     revision INTEGER NOT NULL,
     action TEXT NOT NULL,
     a TEXT NOT NULL,
     b TEXT NOT NULL,
     kind TEXT NOT NULL,
     reason TEXT NOT NULL,
     created_at TEXT NOT NULL
 );
 CREATE TABLE IF NOT EXISTS schema_migrations(version INTEGER PRIMARY KEY,detail TEXT NOT NULL,migrated_at TEXT NOT NULL);
 INSERT OR IGNORE INTO review_decisions(a,b,kind,reason)
   SELECT CASE WHEN a<=b THEN a ELSE b END, CASE WHEN a<=b THEN b ELSE a END, 'confirmed', '' FROM pairs;",
    )?;

    // 4. 登记迁移版本并推进 info.version = 2
    tx.execute(
        "INSERT OR REPLACE INTO schema_migrations(version,detail,migrated_at) VALUES(2,'v1->v2 transactional migration',?1)",
        [now_utc_string()],
    )?;
    let updated = tx.execute(
        "UPDATE info SET version = ?1 WHERE version = 1",
        [SCHEMA_VERSION],
    )?;
    if updated != 1 {
        return Err("迁移更新 info.version 失败，已回滚".into());
    }

    // 5. 提交前验证外键一致性
    {
        let mut fk = tx.prepare("PRAGMA foreign_key_check")?;
        if fk.query_map([], |_| Ok(()))?.next().is_some() {
            return Err("迁移后外键检查失败，已原子回滚".into());
        }
    }

    tx.commit()?;
    Ok(())
}

fn read_rows_from_conn(conn: &Connection) -> Res<Vec<Row>> {
    let mut q = conn.prepare(
        "SELECT id,owner,src,dst,currency,stamp,amount,bal,orig_seq,ledger_seq,
                source_id,orig_sheet,orig_row,orig_page,page_seq,verify_status,
                self_card,counter_name,counter_bank,bank_ref,summary,extra_json,
                evidence,note
         FROM obs
         ORDER BY substr(stamp,1,10),
                  CASE WHEN ledger_seq IS NOT NULL THEN 0 ELSE 1 END,
                  ledger_seq,
                  stamp,
                  orig_seq,
                  id",
    )?;
    let rows = q.query_map([], |r| {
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
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn read_decisions_from_conn(conn: &Connection) -> Res<Vec<Decision>> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut q = conn.prepare("SELECT a,b,kind,reason FROM review_decisions ORDER BY rowid ASC")?;
    for item in q.query_map([], |r| {
        let a: String = r.get(0)?;
        let b: String = r.get(1)?;
        let kind_s: String = r.get(2)?;
        let reason: String = r.get(3)?;
        Ok((a, b, kind_s, reason))
    })? {
        let (a, b, kind_s, reason) = item?;
        if let Some(kind) = ReviewKind::parse(&kind_s) {
            let (k1, k2) = pair_key(&a, &b);
            seen.insert((k1.to_owned(), k2.to_owned()));
            out.push(Decision { a, b, kind, reason });
        }
    }
    // 兼容直接由早期 ledger pair 写入的 pairs 表
    let mut qp = conn.prepare("SELECT a,b FROM pairs ORDER BY rowid ASC")?;
    for item in qp.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (a, b) = item?;
        let (k1, k2) = pair_key(&a, &b);
        if seen.insert((k1.to_owned(), k2.to_owned())) {
            out.push(Decision {
                a,
                b,
                kind: ReviewKind::Confirmed,
                reason: String::new(),
            });
        }
    }
    Ok(out)
}

fn bump_revision_checked(tx: &Transaction<'_>, expected_rev: Option<i64>) -> Res<i64> {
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

pub struct Store(Connection);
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
            create_v2_schema(&tx)?;
            tx.commit()?;
            return Ok(Self(db));
        }

        // 先只读检查数据库版本，未知版本（如未来 v3 或损坏 v0）直接拒绝且零写入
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
        if db_ver == 1 {
            migrate_v1_to_v2(&mut db)?;
        } else {
            // v2 幂等兜底：仅确保必要表存在
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            create_v2_schema(&tx)?;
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

    /// 按解析批次 ID、`(原件摘要, 工作表名)` 或 `v1-migrated` 旧批次文件/原件摘要判断是否已导入，
    /// 防止原表直导、标准 XLSX 转换重入及 v1 迁移库重复入库，同时绝不影响新库多 Sheet 独立导入。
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

    pub fn batches(&self) -> Res<Vec<BatchRecord>> {
        let mut q = self.0.prepare(
            "SELECT b.hash, b.file_hash, b.source_hash, b.sheet_name, b.mapping_version,
                    b.rules_version, b.rules_digest, b.reconciled_summary, b.meta,
                    COALESCE(min(o.owner), ''), count(o.id)
             FROM batch b
             LEFT JOIN obs o ON o.batch = b.hash
             GROUP BY b.hash, b.file_hash, b.source_hash, b.sheet_name, b.mapping_version,
                      b.rules_version, b.rules_digest, b.reconciled_summary, b.meta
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
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn tasks(&self) -> Res<Vec<TaskRecord>> {
        let mut q = self
            .0
            .prepare("SELECT name, anchor, hops FROM tasks ORDER BY name ASC")?;
        let rows = q.query_map([], |r| {
            Ok(TaskRecord {
                name: r.get(0)?,
                anchor: r.get(1)?,
                hops: r.get::<_, i64>(2)? as u32,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn review_history(&self) -> Res<Vec<ReviewHistoryEntry>> {
        let mut q = self.0.prepare(
            "SELECT seq, revision, action, a, b, kind, reason, created_at
             FROM review_history ORDER BY seq ASC",
        )?;
        let rows = q.query_map([], |r| {
            Ok(ReviewHistoryEntry {
                seq: r.get(0)?,
                revision: r.get(1)?,
                action: r.get(2)?,
                a: r.get(3)?,
                b: r.get(4)?,
                kind: r.get(5)?,
                reason: r.get(6)?,
                created_at: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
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

    fn add_inner(&mut self, b: &Batch, expected_rev: Option<i64>) -> Res<bool> {
        for r in &b.rows {
            if r.currency != "CNY" {
                return Err(format!("拒绝写入非 CNY 币种观察：{}（{}）", r.id, r.currency).into());
            }
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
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

        // 检查同批次 ID、同 (source_hash, sheet_name) 或 v1-migrated 旧批次文件/原件摘要是否已存在
        // （防重复导入、防转换重入重复、防 v1 迁移库重导旧文件，同时绝不影响新库多 Sheet 独立导入）
        let existing: Option<(String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT hash, mapping_version FROM batch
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
                Some((r.get(0)?, r.get(1)?))
            } else {
                None
            }
        };
        if let Some((exist_hash, exist_map)) = existing {
            if exist_hash == b.hash
                || exist_map == b.mapping_version
                || exist_map == "v1-migrated"
                || exist_map == "standard-v1"
                || b.mapping_version == "standard-v1"
            {
                return Ok(false);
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

        let reconciled_summary = b.summary.reconciled_days.join("\n");
        tx.execute(
            "INSERT INTO batch(hash,meta,file_hash,source_hash,sheet_name,mapping_version,rules_version,rules_digest,reconciled_summary)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                b.hash,
                b.meta,
                b.file_hash,
                b.source_hash,
                b.sheet_name,
                b.mapping_version,
                b.rules_version,
                b.rules_digest,
                reconciled_summary
            ],
        )?;

        for r in &b.rows {
            let extra_json = encode_string_map_json(&r.meta.extra_fields);
            tx.execute(
                "INSERT INTO obs(
                    id,batch,owner,src,dst,stamp,amount,bal,evidence,note,
                    currency,orig_seq,ledger_seq,source_id,orig_sheet,orig_row,
                    orig_page,page_seq,verify_status,self_card,counter_name,
                    counter_bank,bank_ref,summary,extra_json
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25)",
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
                    extra_json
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

        bump_revision_checked(&tx, expected_rev)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn add(&mut self, b: &Batch) -> Res<bool> {
        self.add_inner(b, None)
    }

    pub fn add_if_revision(&mut self, b: &Batch, expected_rev: i64) -> Res<bool> {
        self.add_inner(b, Some(expected_rev))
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
        // 在级联删除前收集受影响的复核决定，留痕至 review_history
        let affected: Vec<(String, String, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT d.a, d.b, d.kind, d.reason
                 FROM review_decisions d
                 WHERE d.a IN (SELECT id FROM obs WHERE batch=?1)
                    OR d.b IN (SELECT id FROM obs WHERE batch=?1)",
            )?;
            let rows =
                stmt.query_map([hash], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if tx.execute("DELETE FROM batch WHERE hash=?", [hash])? != 1 {
            return Err("批次不存在".into());
        }
        tx.execute("DELETE FROM runs", [])?;
        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        let ts = now_utc_string();
        for (a, b, kind, reason) in affected {
            tx.execute(
                "INSERT INTO review_history(revision,action,a,b,kind,reason,created_at)
                 VALUES(?1,'batch_deleted',?2,?3,?4,?5,?6)",
                params![new_rev, a, b, kind, reason, ts],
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
        read_rows_from_conn(&self.0)
    }

    pub fn quarantined(&self) -> Res<Vec<QuarantinedRow>> {
        let mut q = self.0.prepare(
            "SELECT id,sheet,line,col,code,raw_value,detail,owner,stamp,amount,raw_line
             FROM quarantine ORDER BY batch,line,id",
        )?;
        let rows = q.query_map([], |r| {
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

    pub fn decisions(&self) -> Res<Vec<Decision>> {
        read_decisions_from_conn(&self.0)
    }

    pub fn candidates(&self) -> Res<Vec<Candidate>> {
        Ok(find_candidates(
            &self.rows()?,
            &self.decisions()?,
            MatchConfig::default(),
        ))
    }

    pub fn view(&self) -> Res<Vec<Event>> {
        Ok(resolve_events(
            &self.rows()?,
            &self.decisions()?,
            MatchConfig::default(),
        ))
    }

    fn decide_inner(
        &mut self,
        a: &str,
        b: &str,
        kind: ReviewKind,
        reason: &str,
        expected_rev: Option<i64>,
    ) -> Res<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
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
        let rows = read_rows_from_conn(&tx)?;
        let existing = read_decisions_from_conn(&tx)?;
        let cfg = MatchConfig::default();

        let cand_kind = match kind {
            ReviewKind::Confirmed => validate_confirm_decision(&rows, &existing, a, b, cfg)?,
            ReviewKind::Distinct => {
                let find = |s: &str| rows.iter().find(|r| r.id == s).ok_or("观察不存在");
                let (ra, rb) = (find(a)?, find(b)?);
                let Some((ck, _)) = classify_pair(ra, rb, cfg) else {
                    return Err("不符合镜像或同方重报候选条件".into());
                };
                ck
            }
        };

        let (ka, kb) = pair_key(a, b);
        let reason = reason.trim();

        tx.execute(
            "INSERT OR REPLACE INTO review_decisions(a,b,kind,reason) VALUES(?1,?2,?3,?4)",
            params![ka, kb, kind.as_str(), reason],
        )?;

        if kind == ReviewKind::Confirmed && cand_kind == CandidateKind::TwoSidedMirror {
            // 仅在旧 pairs 表无端点冲突时同步写入，避免 3/4 证据多连边触发 pairs UNIQUE 冲突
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

        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        tx.execute(
            "INSERT INTO review_history(revision,action,a,b,kind,reason,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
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

    pub fn decide(&mut self, a: &str, b: &str, kind: ReviewKind, reason: &str) -> Res<()> {
        self.decide_inner(a, b, kind, reason, None)
    }

    pub fn decide_if_revision(
        &mut self,
        a: &str,
        b: &str,
        kind: ReviewKind,
        reason: &str,
        expected_rev: i64,
    ) -> Res<()> {
        self.decide_inner(a, b, kind, reason, Some(expected_rev))
    }

    fn undo_decision_inner(&mut self, a: &str, b: &str, expected_rev: Option<i64>) -> Res<()> {
        let (ka, kb) = pair_key(a, b);
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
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
                 WHERE (a=?1 AND b=?2) OR (a=?2 AND b=?1) LIMIT 1",
            )?;
            let mut rows = stmt.query(params![ka, kb])?;
            if let Some(r) = rows.next()? {
                Some((r.get(0)?, r.get(1)?))
            } else {
                None
            }
        };
        let n1 = tx.execute(
            "DELETE FROM review_decisions WHERE (a=?1 AND b=?2) OR (a=?2 AND b=?1)",
            params![ka, kb],
        )?;
        let n2 = tx.execute(
            "DELETE FROM pairs WHERE (a=?1 AND b=?2) OR (a=?2 AND b=?1)",
            params![ka, kb],
        )?;
        if n1 == 0 && n2 == 0 {
            return Err("没有这条复核决定".into());
        }
        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        let (prev_kind, prev_reason) = prev.unwrap_or_else(|| ("confirmed".into(), String::new()));
        tx.execute(
            "INSERT INTO review_history(revision,action,a,b,kind,reason,created_at)
             VALUES(?1,'undo',?2,?3,?4,?5,?6)",
            params![new_rev, ka, kb, prev_kind, prev_reason, now_utc_string()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn undo_decision(&mut self, a: &str, b: &str) -> Res<()> {
        self.undo_decision_inner(a, b, None)
    }

    pub fn undo_decision_if_revision(&mut self, a: &str, b: &str, expected_rev: i64) -> Res<()> {
        self.undo_decision_inner(a, b, Some(expected_rev))
    }

    pub fn link(&mut self, a: &str, b: &str) -> Res<()> {
        self.decide(a, b, ReviewKind::Confirmed, "")
    }

    pub fn unlink(&mut self, a: &str) -> Res<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prevs: Vec<(String, String, String, String)> = {
            let mut stmt =
                tx.prepare("SELECT a, b, kind, reason FROM review_decisions WHERE a=?1 OR b=?1")?;
            let rows = stmt.query_map([a], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let n1 = tx.execute("DELETE FROM pairs WHERE a=?1 OR b=?1", [a])?;
        let n2 = tx.execute("DELETE FROM review_decisions WHERE a=?1 OR b=?1", [a])?;
        if n1 == 0 && n2 == 0 {
            return Err("没有这条配对或复核决定".into());
        }
        let new_rev = bump_revision_checked(&tx, None)?;
        let ts = now_utc_string();
        if prevs.is_empty() {
            tx.execute(
                "INSERT INTO review_history(revision,action,a,b,kind,reason,created_at)
                 VALUES(?1,'unlink',?2,'','confirmed','',?3)",
                params![new_rev, a, ts],
            )?;
        } else {
            for (ra, rb, kind, reason) in prevs {
                tx.execute(
                    "INSERT INTO review_history(revision,action,a,b,kind,reason,created_at)
                     VALUES(?1,'unlink',?2,?3,?4,?5,?6)",
                    params![new_rev, ra, rb, kind, reason, ts],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn task(&self, name: &str, anchor: &str, hops: u32) -> Res<()> {
        if !(1..=8).contains(&hops) {
            return Err("跳数应为1到8".into());
        }
        self.0.execute(
            "INSERT INTO tasks VALUES(?,?,?)",
            params![name, anchor, hops],
        )?;
        Ok(())
    }

    /// 跨进程原子修订校验保存任务：在 `BEGIN IMMEDIATE` 写事务内校验修订号并用
    /// `INSERT INTO tasks ... SELECT ... FROM info WHERE revision = ?expected` 条件写入，旧修订严格拒写。
    pub fn task_if_revision(
        &mut self,
        name: &str,
        anchor: &str,
        hops: u32,
        expected_rev: i64,
    ) -> Res<()> {
        if !(1..=8).contains(&hops) {
            return Err("跳数应为1到8".into());
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let actual: i64 = tx.query_row("SELECT revision FROM info LIMIT 1", [], |r| r.get(0))?;
        if actual != expected_rev {
            return Err(format!(
                "跨进程修订冲突：预期修订 {expected_rev}，当前修订 {actual}，未保存任务"
            )
            .into());
        }
        let changed = tx.execute(
            "INSERT INTO tasks(name,anchor,hops) SELECT ?1,?2,?3 FROM info WHERE revision=?4",
            params![name, anchor, hops, expected_rev],
        )?;
        if changed != 1 {
            return Err("跨进程修订冲突，未保存任务".into());
        }
        tx.commit()?;
        Ok(())
    }

    pub fn run(&mut self, name: &str) -> Res<(Vec<Event>, Option<i64>)> {
        self.run_if_revision(name, None)
    }

    /// 跨进程原子修订校验运行任务：在单一快照事务中读取任务、修订号、观察与复核决定，
    /// 再在 `BEGIN IMMEDIATE` 写事务中以 `WHERE revision = ?rev` 原子写入运行摘要。
    pub fn run_if_revision(
        &mut self,
        name: &str,
        expected_rev: Option<i64>,
    ) -> Res<(Vec<Event>, Option<i64>)> {
        let (id, hops, rev, prev, rows, decisions) = {
            let tx = self.0.transaction()?;
            let (id, hops, rev): (Option<String>, usize, i64) = tx.query_row(
                "SELECT anchor,hops,revision FROM tasks,info WHERE name=?",
                [name],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            if let Some(exp) = expected_rev {
                if rev != exp {
                    return Err(
                        format!("跨进程修订冲突：预期修订 {exp}，当前修订 {rev}，请重跑").into(),
                    );
                }
            }
            let id = id.ok_or("锚点已删除")?;
            let prev = tx.query_row(
                "SELECT max(revision) FROM runs WHERE name=? AND revision<?",
                params![name, rev],
                |r| r.get::<_, Option<i64>>(0),
            )?;
            let rows = read_rows_from_conn(&tx)?;
            let decisions = read_decisions_from_conn(&tx)?;
            tx.commit()?;
            (id, hops, rev, prev, rows, decisions)
        };

        let events = resolve_events(&rows, &decisions, MatchConfig::default());
        let results = forward(&events, &id, hops)?;

        let tx_w = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx_w.execute(
            "INSERT OR REPLACE INTO runs SELECT ?1,revision,?2 FROM info WHERE revision=?3",
            params![name, results.len(), rev],
        )?;
        if changed == 0 {
            return Err("修订已变，重跑".into());
        }
        tx_w.commit()?;
        Ok((results, prev))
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
