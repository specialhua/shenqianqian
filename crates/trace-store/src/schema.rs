//! P4 数据库结构与版本化事务迁移（v1 / v2 -> v3，支持空库直建 v3、失败原子回滚、拒绝未知版本）：
//! - `SCHEMA_VERSION = 3`；
//! - 新增 `projects`、`project_batches`、`principals`、`accounts`、`account_cards`、
//!   `stable_events`、`stable_event_obs`、`task_runs`、`task_run_events`、`task_canvas`、`project_cache`；
//! - 为 `obs` 增列 `time_precision`，为 `batch` 增列 `object_uid / origin_project_id / acquired_at`，
//!   将 `review_decisions` / `tasks` 升级为带 `project_id` 主键以实现 SQL 查询层项目严格隔离；
//! - 所有迁移在单一 `BEGIN IMMEDIATE` 事务内执行，任一步骤或外键校验失败自动原子回滚，绝不留半迁移表。

use crate::Res;
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: i64 = 4;
pub const DEFAULT_PROJECT_ID: &str = "default";
pub const DEFAULT_PROJECT_NAME: &str = "默认项目";
pub const DEFAULT_RULE_VERSION: &str = "v1.2-p4.6";

pub fn now_utc_string() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".into())
}

pub fn infer_time_precision(stamp: &str) -> &'static str {
    let s = stamp.trim();
    if s.len() >= 19 {
        "second"
    } else if s.len() >= 16 {
        "minute"
    } else {
        "date_only"
    }
}

pub fn gen_uid(tx: &Transaction<'_>, prefix: &str) -> rusqlite::Result<String> {
    let hex: String = tx.query_row("SELECT lower(hex(randomblob(8)))", [], |r| r.get(0))?;
    Ok(format!("{prefix}-{hex}"))
}

pub fn encode_string_list_json(items: &[String]) -> String {
    let mut out = String::from("[");
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        push_json_str(item, &mut out);
    }
    out.push(']');
    out
}

pub fn decode_string_list_json(raw: &str) -> Vec<String> {
    let bytes = raw.as_bytes();
    let mut pos = 0usize;
    let skip_ws = |p: &mut usize| {
        while *p < bytes.len() && bytes[*p].is_ascii_whitespace() {
            *p += 1;
        }
    };
    skip_ws(&mut pos);
    if bytes.get(pos) != Some(&b'[') {
        return Vec::new();
    }
    pos += 1;
    let mut out = Vec::new();
    loop {
        skip_ws(&mut pos);
        if bytes.get(pos) == Some(&b']') || pos >= bytes.len() {
            break;
        }
        if let Some(s) = parse_json_str(raw, &mut pos) {
            out.push(s);
        } else {
            break;
        }
        skip_ws(&mut pos);
        if bytes.get(pos) == Some(&b',') {
            pos += 1;
        } else {
            break;
        }
    }
    out
}

pub fn encode_pinned_coords_json(coords: &BTreeMap<String, (f32, f32)>) -> String {
    let mut out = String::from("{");
    for (idx, (k, (x, y))) in coords.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        push_json_str(k, &mut out);
        out.push(':');
        let val = format!("{x:.3},{y:.3}");
        push_json_str(&val, &mut out);
    }
    out.push('}');
    out
}

pub fn decode_pinned_coords_json(raw: &str) -> BTreeMap<String, (f32, f32)> {
    let mut out = BTreeMap::new();
    if let Ok(map) = trace_core::decode_string_map_json(raw) {
        for (k, v) in map {
            if let Some((xs, ys)) = v.split_once(',') {
                if let (Ok(x), Ok(y)) = (xs.trim().parse::<f32>(), ys.trim().parse::<f32>()) {
                    if x.is_finite() && y.is_finite() {
                        out.insert(k, (x, y));
                    }
                }
            }
        }
    }
    out
}

fn push_json_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn parse_json_str(raw: &str, pos: &mut usize) -> Option<String> {
    let bytes = raw.as_bytes();
    while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
        *pos += 1;
    }
    if bytes.get(*pos) != Some(&b'"') {
        return None;
    }
    *pos += 1;
    let mut s = String::new();
    while *pos < bytes.len() {
        let b = bytes[*pos];
        if b == b'"' {
            *pos += 1;
            return Some(s);
        }
        if b == b'\\' {
            *pos += 1;
            let esc = *bytes.get(*pos)?;
            *pos += 1;
            match esc {
                b'"' => s.push('"'),
                b'\\' => s.push('\\'),
                b'/' => s.push('/'),
                b'n' => s.push('\n'),
                b'r' => s.push('\r'),
                b't' => s.push('\t'),
                b'u' => {
                    let hex = raw.get(*pos..*pos + 4)?;
                    let code = u32::from_str_radix(hex, 16).ok()?;
                    s.push(char::from_u32(code)?);
                    *pos += 4;
                }
                _ => return None,
            }
        } else {
            let ch = raw[*pos..].chars().next()?;
            s.push(ch);
            *pos += ch.len_utf8();
        }
    }
    None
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

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F'))
}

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

/// 空库直接初始化完整的 v4 结构（含默认项目 `default`、独立身份核实状态与身份审计留痕表）。
pub fn create_v4_schema(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let now = now_utc_string();
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS info(uid TEXT PRIMARY KEY,revision INTEGER,version INTEGER);
 INSERT INTO info SELECT lower(hex(randomblob(16))),0,4 WHERE NOT EXISTS(SELECT 1 FROM info);
 CREATE TABLE IF NOT EXISTS schema_migrations(version INTEGER PRIMARY KEY,detail TEXT NOT NULL,migrated_at TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS projects(
     id TEXT PRIMARY KEY,
     uid TEXT NOT NULL UNIQUE,
     name TEXT NOT NULL UNIQUE,
     fiscal_year INTEGER,
     description TEXT NOT NULL DEFAULT '',
     revision INTEGER NOT NULL DEFAULT 0,
     created_at TEXT NOT NULL
 );
 CREATE TABLE IF NOT EXISTS batch(
     hash TEXT PRIMARY KEY,
     meta TEXT,
     file_hash TEXT NOT NULL DEFAULT '',
     source_hash TEXT NOT NULL DEFAULT '',
     sheet_name TEXT NOT NULL DEFAULT '',
     mapping_version TEXT NOT NULL DEFAULT '',
     rules_version TEXT NOT NULL DEFAULT '',
     rules_digest TEXT NOT NULL DEFAULT '',
     reconciled_summary TEXT NOT NULL DEFAULT '',
     object_uid TEXT NOT NULL DEFAULT '',
     origin_project_id TEXT NOT NULL DEFAULT 'default',
     acquired_at TEXT NOT NULL DEFAULT '',
     owner_hint TEXT NOT NULL DEFAULT '',
     period_summary TEXT NOT NULL DEFAULT '',
     row_count_hint INTEGER NOT NULL DEFAULT 0,
     source_filename TEXT NOT NULL DEFAULT '',
     quality_summary TEXT NOT NULL DEFAULT ''
 );
 CREATE UNIQUE INDEX IF NOT EXISTS idx_batch_source_sheet ON batch(source_hash, sheet_name);
 CREATE TABLE IF NOT EXISTS project_batches(
     project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
     batch_hash TEXT NOT NULL REFERENCES batch(hash) ON DELETE CASCADE,
     source_project_id TEXT NOT NULL DEFAULT '',
     acquired_at TEXT NOT NULL DEFAULT '',
     purpose TEXT NOT NULL DEFAULT '',
     referenced_at TEXT NOT NULL,
     PRIMARY KEY(project_id, batch_hash)
 );
 CREATE INDEX IF NOT EXISTS idx_project_batches_proj ON project_batches(project_id);
 CREATE INDEX IF NOT EXISTS idx_project_batches_batch ON project_batches(batch_hash);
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
     extra_json TEXT NOT NULL DEFAULT '{}',
     time_precision TEXT NOT NULL DEFAULT 'date_only'
 );
 CREATE INDEX IF NOT EXISTS ledger ON obs(owner,stamp);
 CREATE INDEX IF NOT EXISTS idx_obs_batch_ledger ON obs(batch,ledger_seq,orig_seq);
 CREATE TABLE IF NOT EXISTS pairs(a TEXT PRIMARY KEY REFERENCES obs ON DELETE CASCADE,b TEXT UNIQUE REFERENCES obs ON DELETE CASCADE);
 CREATE TABLE IF NOT EXISTS quarantine(
     id TEXT PRIMARY KEY,
     batch TEXT REFERENCES batch ON DELETE CASCADE,
     sheet TEXT,
     line INT,
     col TEXT,
     code TEXT,
     raw_value TEXT,
     detail TEXT,
     owner TEXT,
     stamp TEXT,
     amount INT,
     raw_line TEXT
 );
 CREATE TABLE IF NOT EXISTS review_decisions(
     project_id TEXT NOT NULL DEFAULT 'default' REFERENCES projects(id) ON DELETE CASCADE,
     a TEXT NOT NULL REFERENCES obs(id) ON DELETE CASCADE,
     b TEXT NOT NULL REFERENCES obs(id) ON DELETE CASCADE,
     kind TEXT NOT NULL,
     reason TEXT NOT NULL,
     status TEXT NOT NULL DEFAULT 'active',
     suspended_reason TEXT NOT NULL DEFAULT '',
     PRIMARY KEY(project_id, a, b)
 );
 CREATE INDEX IF NOT EXISTS idx_review_decisions_proj ON review_decisions(project_id);
 CREATE TABLE IF NOT EXISTS review_history(
     seq INTEGER PRIMARY KEY AUTOINCREMENT,
     project_id TEXT NOT NULL DEFAULT 'default',
     revision INTEGER NOT NULL,
     action TEXT NOT NULL,
     a TEXT NOT NULL,
     b TEXT NOT NULL,
     kind TEXT NOT NULL,
     reason TEXT NOT NULL,
     created_at TEXT NOT NULL
 );
 CREATE INDEX IF NOT EXISTS idx_review_history_proj ON review_history(project_id, seq);
 CREATE TABLE IF NOT EXISTS principals(
     id TEXT PRIMARY KEY,
     project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
     name TEXT NOT NULL,
     kind TEXT NOT NULL DEFAULT 'person',
     id_type TEXT NOT NULL DEFAULT '',
     id_number_raw TEXT NOT NULL DEFAULT '',
     id_number_masked TEXT NOT NULL DEFAULT '',
     phone_masked TEXT NOT NULL DEFAULT '',
     notes TEXT NOT NULL DEFAULT '',
     identity_status TEXT NOT NULL DEFAULT 'unverified',
     identity_basis TEXT NOT NULL DEFAULT '',
     identity_verified_at TEXT NOT NULL DEFAULT '',
     identity_revoked_at TEXT NOT NULL DEFAULT '',
     identity_revoke_reason TEXT NOT NULL DEFAULT '',
     created_at TEXT NOT NULL
 );
 CREATE INDEX IF NOT EXISTS idx_principals_proj ON principals(project_id);
 CREATE INDEX IF NOT EXISTS idx_principals_proj_idnum ON principals(project_id, id_number_raw);
 CREATE TABLE IF NOT EXISTS accounts(
     id TEXT PRIMARY KEY,
     project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
     principal_id TEXT REFERENCES principals(id) ON DELETE SET NULL,
     ledger_key TEXT NOT NULL,
     master_account TEXT,
     bank_name TEXT NOT NULL DEFAULT '',
     account_name TEXT NOT NULL DEFAULT '',
     currency TEXT NOT NULL DEFAULT 'CNY',
     source_basis TEXT NOT NULL DEFAULT '',
     confirmed INTEGER NOT NULL DEFAULT 0,
     identity_status TEXT NOT NULL DEFAULT 'unverified',
     identity_basis TEXT NOT NULL DEFAULT '',
     identity_verified_at TEXT NOT NULL DEFAULT '',
     identity_revoked_at TEXT NOT NULL DEFAULT '',
     identity_revoke_reason TEXT NOT NULL DEFAULT '',
     created_at TEXT NOT NULL,
     UNIQUE(project_id, ledger_key)
 );
 CREATE INDEX IF NOT EXISTS idx_accounts_proj ON accounts(project_id);
 CREATE INDEX IF NOT EXISTS idx_accounts_principal ON accounts(project_id, principal_id);
 CREATE TABLE IF NOT EXISTS account_cards(
     id TEXT PRIMARY KEY,
     project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
     account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
     card_no TEXT NOT NULL,
     valid_from TEXT NOT NULL DEFAULT '',
     valid_to TEXT NOT NULL DEFAULT '',
     source_basis TEXT NOT NULL DEFAULT '',
     status TEXT NOT NULL DEFAULT 'pending',
     confirmed_at TEXT NOT NULL DEFAULT '',
     revoked_at TEXT NOT NULL DEFAULT '',
     revoke_reason TEXT NOT NULL DEFAULT '',
     UNIQUE(project_id, account_id, card_no)
 );
 CREATE INDEX IF NOT EXISTS idx_account_cards_proj ON account_cards(project_id);
 CREATE INDEX IF NOT EXISTS idx_account_cards_card ON account_cards(project_id, card_no);
 CREATE TABLE IF NOT EXISTS identity_history(
     seq INTEGER PRIMARY KEY AUTOINCREMENT,
     project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
     revision INTEGER NOT NULL,
     target_kind TEXT NOT NULL,
     target_id TEXT NOT NULL,
     action TEXT NOT NULL,
     basis TEXT NOT NULL DEFAULT '',
     detail TEXT NOT NULL DEFAULT '',
     created_at TEXT NOT NULL
 );
 CREATE INDEX IF NOT EXISTS idx_identity_history_proj ON identity_history(project_id, seq);
 CREATE TABLE IF NOT EXISTS stable_events(
     project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
     stable_event_id TEXT NOT NULL,
     src TEXT NOT NULL,
     dst TEXT NOT NULL,
     currency TEXT NOT NULL,
     amount INTEGER NOT NULL,
     stamp TEXT NOT NULL,
     basis_kind TEXT NOT NULL,
     rule_version TEXT NOT NULL,
     updated_rev INTEGER NOT NULL,
     PRIMARY KEY(project_id, stable_event_id)
 );
 CREATE TABLE IF NOT EXISTS stable_event_obs(
     project_id TEXT NOT NULL,
     stable_event_id TEXT NOT NULL,
     obs_id TEXT NOT NULL REFERENCES obs(id) ON DELETE CASCADE,
     PRIMARY KEY(project_id, obs_id),
     FOREIGN KEY(project_id, stable_event_id) REFERENCES stable_events(project_id, stable_event_id) ON DELETE CASCADE
 );
 CREATE TABLE IF NOT EXISTS tasks(
     project_id TEXT NOT NULL DEFAULT 'default' REFERENCES projects(id) ON DELETE CASCADE,
     name TEXT NOT NULL,
     task_uid TEXT NOT NULL UNIQUE,
     anchor TEXT REFERENCES obs(id) ON DELETE SET NULL,
     anchor_status TEXT NOT NULL DEFAULT 'valid',
     hops INTEGER NOT NULL,
     direction TEXT NOT NULL DEFAULT 'forward',
     hop_window_days INTEGER,
     cutoff_date TEXT NOT NULL DEFAULT '',
     rule_version TEXT NOT NULL DEFAULT 'v1.2-p4.6',
     scope_batches_json TEXT NOT NULL DEFAULT '[]',
     known_accounts_json TEXT NOT NULL DEFAULT '[]',
     missing_counterparties_json TEXT NOT NULL DEFAULT '[]',
     needs_refresh INTEGER NOT NULL DEFAULT 0,
     impact_note TEXT NOT NULL DEFAULT '',
     created_at TEXT NOT NULL,
     updated_at TEXT NOT NULL,
     PRIMARY KEY(project_id, name)
 );
 CREATE TABLE IF NOT EXISTS runs(name TEXT,revision INT,n INT,PRIMARY KEY(name,revision));
 CREATE TABLE IF NOT EXISTS task_runs(
     run_id INTEGER PRIMARY KEY AUTOINCREMENT,
     project_id TEXT NOT NULL,
     task_name TEXT NOT NULL,
     revision INTEGER NOT NULL,
     rule_version TEXT NOT NULL,
     scope_batches_json TEXT NOT NULL,
     known_accounts_json TEXT NOT NULL,
     missing_counterparties_json TEXT NOT NULL,
     event_count INTEGER NOT NULL,
     total_amount INTEGER NOT NULL,
     status TEXT NOT NULL DEFAULT 'active',
     diff_summary TEXT NOT NULL DEFAULT '',
     created_at TEXT NOT NULL,
     FOREIGN KEY(project_id, task_name) REFERENCES tasks(project_id, name) ON DELETE CASCADE
 );
 CREATE INDEX IF NOT EXISTS idx_task_runs_proj_task ON task_runs(project_id, task_name, run_id);
 CREATE TABLE IF NOT EXISTS task_run_events(
     run_id INTEGER NOT NULL REFERENCES task_runs(run_id) ON DELETE CASCADE,
     project_id TEXT NOT NULL,
     stable_event_id TEXT NOT NULL,
     src TEXT NOT NULL,
     dst TEXT NOT NULL,
     currency TEXT NOT NULL,
     amount INTEGER NOT NULL,
     stamp TEXT NOT NULL,
     pending INTEGER NOT NULL,
     obs_ids_json TEXT NOT NULL,
     batch_hashes_json TEXT NOT NULL
 );
 CREATE INDEX IF NOT EXISTS idx_task_run_events_run ON task_run_events(run_id);
 CREATE INDEX IF NOT EXISTS idx_task_run_events_proj ON task_run_events(project_id);
 CREATE TABLE IF NOT EXISTS task_canvas(
     project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
     task_name TEXT NOT NULL,
     pinned_json TEXT NOT NULL DEFAULT '{}',
     hidden_json TEXT NOT NULL DEFAULT '[]',
     zoom REAL NOT NULL DEFAULT 1.0,
     pan_x REAL NOT NULL DEFAULT 0.0,
     pan_y REAL NOT NULL DEFAULT 0.0,
     fold_by_principal INTEGER NOT NULL DEFAULT 0,
     selected_events_json TEXT NOT NULL DEFAULT '[]',
     updated_at TEXT NOT NULL,
     PRIMARY KEY(project_id, task_name)
 );
 CREATE TABLE IF NOT EXISTS project_cache(
     project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
     cache_key TEXT NOT NULL,
     revision INTEGER NOT NULL,
     payload TEXT NOT NULL,
     updated_at TEXT NOT NULL,
     PRIMARY KEY(project_id, cache_key)
 );",
    )?;
    let default_uid = gen_uid(tx, "proj")?;
    tx.execute(
        "INSERT OR IGNORE INTO projects(id,uid,name,fiscal_year,description,revision,created_at)
         VALUES(?1,?2,?3,NULL,'默认本机工作项目',0,?4)",
        params![DEFAULT_PROJECT_ID, default_uid, DEFAULT_PROJECT_NAME, now],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO schema_migrations(version,detail,migrated_at) VALUES(4,'initial v4 schema (P4.6 identity verification)',?1)",
        [now],
    )?;
    Ok(())
}

/// v1 -> v2 步骤（在调用方事务内执行，保证 v1 -> v3 单一原子事务回滚）。
fn migrate_step_v1_to_v2(tx: &Transaction<'_>) -> Res<()> {
    ensure_column(tx, "batch", "file_hash", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "batch", "source_hash", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "batch", "sheet_name", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "batch", "mapping_version", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "batch", "rules_version", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "batch", "rules_digest", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(
        tx,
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

    ensure_column(tx, "obs", "currency", "TEXT NOT NULL DEFAULT 'CNY'")?;
    ensure_column(tx, "obs", "orig_seq", "INTEGER NOT NULL DEFAULT 0")?;
    ensure_column(tx, "obs", "ledger_seq", "INTEGER")?;
    ensure_column(tx, "obs", "source_id", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "obs", "orig_sheet", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "obs", "orig_row", "INTEGER")?;
    ensure_column(tx, "obs", "orig_page", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "obs", "page_seq", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "obs", "verify_status", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "obs", "self_card", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "obs", "counter_name", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "obs", "counter_bank", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "obs", "bank_ref", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "obs", "summary", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "obs", "extra_json", "TEXT NOT NULL DEFAULT '{}'")?;
    tx.execute(
        "CREATE INDEX IF NOT EXISTS idx_obs_batch_ledger ON obs(batch,ledger_seq,orig_seq)",
        [],
    )?;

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

    tx.execute(
        "INSERT OR REPLACE INTO schema_migrations(version,detail,migrated_at) VALUES(2,'v1->v2 transactional migration',?1)",
        [now_utc_string()],
    )?;
    tx.execute("UPDATE info SET version = 2 WHERE version = 1", [])?;
    Ok(())
}

/// v2 -> v3 步骤（在调用方事务内执行，保留全部旧批次、旧复核、旧任务与旧运行，无缝迁移到默认项目）。
fn migrate_step_v2_to_v3(tx: &Transaction<'_>) -> Res<()> {
    let now = now_utc_string();

    // 1. 创建 projects 表并确保默认项目存在
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS projects(
            id TEXT PRIMARY KEY,
            uid TEXT NOT NULL UNIQUE,
            name TEXT NOT NULL UNIQUE,
            fiscal_year INTEGER,
            description TEXT NOT NULL DEFAULT '',
            revision INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL
        );",
    )?;
    let default_uid = gen_uid(tx, "proj")?;
    let cur_rev: i64 = tx.query_row("SELECT revision FROM info LIMIT 1", [], |r| r.get(0))?;
    tx.execute(
        "INSERT OR IGNORE INTO projects(id,uid,name,fiscal_year,description,revision,created_at)
         VALUES(?1,?2,?3,NULL,'默认本机工作项目（旧库迁移保留）',?4,?5)",
        params![
            DEFAULT_PROJECT_ID,
            default_uid,
            DEFAULT_PROJECT_NAME,
            cur_rev,
            now
        ],
    )?;

    // 2. 扩充 batch 元数据列 & 创建 project_batches 并自动关联全部既有批次到默认项目
    ensure_column(tx, "batch", "object_uid", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(
        tx,
        "batch",
        "origin_project_id",
        "TEXT NOT NULL DEFAULT 'default'",
    )?;
    ensure_column(tx, "batch", "acquired_at", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "batch", "owner_hint", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "batch", "period_summary", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "batch", "row_count_hint", "INTEGER NOT NULL DEFAULT 0")?;

    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_batches(
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            batch_hash TEXT NOT NULL REFERENCES batch(hash) ON DELETE CASCADE,
            source_project_id TEXT NOT NULL DEFAULT '',
            acquired_at TEXT NOT NULL DEFAULT '',
            purpose TEXT NOT NULL DEFAULT '',
            referenced_at TEXT NOT NULL,
            PRIMARY KEY(project_id, batch_hash)
        );
        CREATE INDEX IF NOT EXISTS idx_project_batches_proj ON project_batches(project_id);
        CREATE INDEX IF NOT EXISTS idx_project_batches_batch ON project_batches(batch_hash);",
    )?;

    let existing_batches: Vec<String> = {
        let mut q = tx.prepare("SELECT hash FROM batch ORDER BY rowid ASC")?;
        let rows = q.query_map([], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for bhash in &existing_batches {
        let buid = gen_uid(tx, "batch")?;
        let (owner_hint, min_d, max_d, rcnt): (String, String, String, i64) = tx.query_row(
            "SELECT COALESCE(min(owner), ''),
                    COALESCE(min(substr(stamp,1,10)), ''),
                    COALESCE(max(substr(stamp,1,10)), ''),
                    count(*)
             FROM obs WHERE batch = ?1",
            [bhash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let period_summary = if min_d.is_empty() {
            String::new()
        } else if min_d == max_d {
            min_d
        } else {
            format!("{min_d}..{max_d}")
        };
        tx.execute(
            "UPDATE batch SET
                object_uid = CASE WHEN object_uid = '' THEN ?1 ELSE object_uid END,
                origin_project_id = CASE WHEN origin_project_id = '' THEN ?2 ELSE origin_project_id END,
                acquired_at = CASE WHEN acquired_at = '' THEN ?3 ELSE acquired_at END,
                owner_hint = CASE WHEN owner_hint = '' THEN ?4 ELSE owner_hint END,
                period_summary = CASE WHEN period_summary = '' THEN ?5 ELSE period_summary END,
                row_count_hint = CASE WHEN row_count_hint = 0 THEN ?6 ELSE row_count_hint END
             WHERE hash = ?7",
            params![
                buid,
                DEFAULT_PROJECT_ID,
                now,
                owner_hint,
                period_summary,
                rcnt,
                bhash
            ],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO project_batches(project_id,batch_hash,source_project_id,acquired_at,purpose,referenced_at)
             VALUES(?1,?2,?1,?3,'旧库迁移自动引用',?3)",
            params![DEFAULT_PROJECT_ID, bhash, now],
        )?;
    }

    // 3. 为 obs 增列 time_precision 并依据 stamp 回填
    ensure_column(
        tx,
        "obs",
        "time_precision",
        "TEXT NOT NULL DEFAULT 'date_only'",
    )?;
    tx.execute(
        "UPDATE obs SET time_precision = CASE
            WHEN length(trim(COALESCE(stamp,''))) >= 19 THEN 'second'
            WHEN length(trim(COALESCE(stamp,''))) >= 16 THEN 'minute'
            ELSE 'date_only'
         END",
        [],
    )?;

    // 4. 重建 review_decisions 以携带 project_id 联合主键（保留旧复核及旧 pairs）
    if !table_has_column(tx, "review_decisions", "project_id")? {
        tx.execute_batch(
            "CREATE TABLE review_decisions_v3(
                project_id TEXT NOT NULL DEFAULT 'default' REFERENCES projects(id) ON DELETE CASCADE,
                a TEXT NOT NULL REFERENCES obs(id) ON DELETE CASCADE,
                b TEXT NOT NULL REFERENCES obs(id) ON DELETE CASCADE,
                kind TEXT NOT NULL,
                reason TEXT NOT NULL,
                PRIMARY KEY(project_id, a, b)
            );
            INSERT OR IGNORE INTO review_decisions_v3(project_id,a,b,kind,reason)
              SELECT 'default', CASE WHEN a<=b THEN a ELSE b END, CASE WHEN a<=b THEN b ELSE a END, kind, reason
              FROM review_decisions;
            INSERT OR IGNORE INTO review_decisions_v3(project_id,a,b,kind,reason)
              SELECT 'default', CASE WHEN a<=b THEN a ELSE b END, CASE WHEN a<=b THEN b ELSE a END, 'confirmed', ''
              FROM pairs;
            DROP TABLE review_decisions;
            ALTER TABLE review_decisions_v3 RENAME TO review_decisions;
            CREATE INDEX IF NOT EXISTS idx_review_decisions_proj ON review_decisions(project_id);",
        )?;
    }

    // 5. 为 review_history 增列 project_id
    ensure_column(
        tx,
        "review_history",
        "project_id",
        "TEXT NOT NULL DEFAULT 'default'",
    )?;
    tx.execute(
        "CREATE INDEX IF NOT EXISTS idx_review_history_proj ON review_history(project_id, seq)",
        [],
    )?;

    // 6. 重建 tasks 表以携带 project_id / 固定范围 / 规则版本 / 锚点状态 / 待补对手（保留全部旧任务！）
    let scope_json = encode_string_list_json(&existing_batches);
    if !table_has_column(tx, "tasks", "project_id")? {
        let old_tasks: Vec<(String, Option<String>, i64)> = {
            let mut q = tx.prepare("SELECT name, anchor, hops FROM tasks ORDER BY rowid ASC")?;
            let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.execute_batch(
            "CREATE TABLE tasks_v3(
                project_id TEXT NOT NULL DEFAULT 'default' REFERENCES projects(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                task_uid TEXT NOT NULL UNIQUE,
                anchor TEXT REFERENCES obs(id) ON DELETE SET NULL,
                anchor_status TEXT NOT NULL DEFAULT 'valid',
                hops INTEGER NOT NULL,
                direction TEXT NOT NULL DEFAULT 'forward',
                hop_window_days INTEGER,
                cutoff_date TEXT NOT NULL DEFAULT '',
                rule_version TEXT NOT NULL DEFAULT 'v1.2-p4',
                scope_batches_json TEXT NOT NULL DEFAULT '[]',
                known_accounts_json TEXT NOT NULL DEFAULT '[]',
                missing_counterparties_json TEXT NOT NULL DEFAULT '[]',
                needs_refresh INTEGER NOT NULL DEFAULT 0,
                impact_note TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY(project_id, name)
            );",
        )?;
        for (tname, anchor, hops) in old_tasks {
            let tuid = gen_uid(tx, "task")?;
            let a_status = if anchor.is_some() { "valid" } else { "deleted" };
            tx.execute(
                "INSERT INTO tasks_v3(
                    project_id,name,task_uid,anchor,anchor_status,hops,direction,
                    hop_window_days,cutoff_date,rule_version,scope_batches_json,
                    known_accounts_json,missing_counterparties_json,needs_refresh,
                    impact_note,created_at,updated_at
                 ) VALUES(?1,?2,?3,?4,?5,?6,'forward',NULL,'',?7,?8,'[]','[]',0,'',?9,?9)",
                params![
                    DEFAULT_PROJECT_ID,
                    tname,
                    tuid,
                    anchor,
                    a_status,
                    hops,
                    DEFAULT_RULE_VERSION,
                    scope_json,
                    now
                ],
            )?;
        }
        tx.execute_batch("DROP TABLE tasks; ALTER TABLE tasks_v3 RENAME TO tasks;")?;
    }

    // 7. 补建 P4 其余全部表（四级人员库、稳定事件、任务历史运行快照、画布持久化、项目缓存）
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS principals(
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            kind TEXT NOT NULL DEFAULT 'person',
            id_type TEXT NOT NULL DEFAULT '',
            id_number_raw TEXT NOT NULL DEFAULT '',
            id_number_masked TEXT NOT NULL DEFAULT '',
            phone_masked TEXT NOT NULL DEFAULT '',
            notes TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_principals_proj ON principals(project_id);
        CREATE INDEX IF NOT EXISTS idx_principals_proj_idnum ON principals(project_id, id_number_raw);
        CREATE TABLE IF NOT EXISTS accounts(
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            principal_id TEXT REFERENCES principals(id) ON DELETE SET NULL,
            ledger_key TEXT NOT NULL,
            master_account TEXT,
            bank_name TEXT NOT NULL DEFAULT '',
            account_name TEXT NOT NULL DEFAULT '',
            currency TEXT NOT NULL DEFAULT 'CNY',
            source_basis TEXT NOT NULL DEFAULT '',
            confirmed INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            UNIQUE(project_id, ledger_key)
        );
        CREATE INDEX IF NOT EXISTS idx_accounts_proj ON accounts(project_id);
        CREATE INDEX IF NOT EXISTS idx_accounts_principal ON accounts(project_id, principal_id);
        CREATE TABLE IF NOT EXISTS account_cards(
            id TEXT PRIMARY KEY,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
            card_no TEXT NOT NULL,
            valid_from TEXT NOT NULL DEFAULT '',
            valid_to TEXT NOT NULL DEFAULT '',
            source_basis TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'pending',
            confirmed_at TEXT NOT NULL DEFAULT '',
            revoked_at TEXT NOT NULL DEFAULT '',
            revoke_reason TEXT NOT NULL DEFAULT '',
            UNIQUE(project_id, account_id, card_no)
        );
        CREATE INDEX IF NOT EXISTS idx_account_cards_proj ON account_cards(project_id);
        CREATE INDEX IF NOT EXISTS idx_account_cards_card ON account_cards(project_id, card_no);
        CREATE TABLE IF NOT EXISTS stable_events(
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            stable_event_id TEXT NOT NULL,
            src TEXT NOT NULL,
            dst TEXT NOT NULL,
            currency TEXT NOT NULL,
            amount INTEGER NOT NULL,
            stamp TEXT NOT NULL,
            basis_kind TEXT NOT NULL,
            rule_version TEXT NOT NULL,
            updated_rev INTEGER NOT NULL,
            PRIMARY KEY(project_id, stable_event_id)
        );
        CREATE TABLE IF NOT EXISTS stable_event_obs(
            project_id TEXT NOT NULL,
            stable_event_id TEXT NOT NULL,
            obs_id TEXT NOT NULL REFERENCES obs(id) ON DELETE CASCADE,
            PRIMARY KEY(project_id, obs_id),
            FOREIGN KEY(project_id, stable_event_id) REFERENCES stable_events(project_id, stable_event_id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS task_runs(
            run_id INTEGER PRIMARY KEY AUTOINCREMENT,
            project_id TEXT NOT NULL,
            task_name TEXT NOT NULL,
            revision INTEGER NOT NULL,
            rule_version TEXT NOT NULL,
            scope_batches_json TEXT NOT NULL,
            known_accounts_json TEXT NOT NULL,
            missing_counterparties_json TEXT NOT NULL,
            event_count INTEGER NOT NULL,
            total_amount INTEGER NOT NULL,
            status TEXT NOT NULL DEFAULT 'active',
            diff_summary TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL,
            FOREIGN KEY(project_id, task_name) REFERENCES tasks(project_id, name) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_task_runs_proj_task ON task_runs(project_id, task_name, run_id);
        CREATE TABLE IF NOT EXISTS task_run_events(
            run_id INTEGER NOT NULL REFERENCES task_runs(run_id) ON DELETE CASCADE,
            project_id TEXT NOT NULL,
            stable_event_id TEXT NOT NULL,
            src TEXT NOT NULL,
            dst TEXT NOT NULL,
            currency TEXT NOT NULL,
            amount INTEGER NOT NULL,
            stamp TEXT NOT NULL,
            pending INTEGER NOT NULL,
            obs_ids_json TEXT NOT NULL,
            batch_hashes_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_task_run_events_run ON task_run_events(run_id);
        CREATE INDEX IF NOT EXISTS idx_task_run_events_proj ON task_run_events(project_id);
        CREATE TABLE IF NOT EXISTS task_canvas(
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            task_name TEXT NOT NULL,
            pinned_json TEXT NOT NULL DEFAULT '{}',
            hidden_json TEXT NOT NULL DEFAULT '[]',
            zoom REAL NOT NULL DEFAULT 1.0,
            pan_x REAL NOT NULL DEFAULT 0.0,
            pan_y REAL NOT NULL DEFAULT 0.0,
            fold_by_principal INTEGER NOT NULL DEFAULT 0,
            selected_events_json TEXT NOT NULL DEFAULT '[]',
            updated_at TEXT NOT NULL,
            PRIMARY KEY(project_id, task_name)
        );
        CREATE TABLE IF NOT EXISTS project_cache(
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            cache_key TEXT NOT NULL,
            revision INTEGER NOT NULL,
            payload TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY(project_id, cache_key)
        );",
    )?;

    // 8. 保留旧 runs 历史记录到 task_runs（若对应任务仍存在）
    let old_runs: Vec<(String, i64, i64)> = {
        let mut q = tx.prepare(
            "SELECT r.name, r.revision, r.n
             FROM runs r
             INNER JOIN tasks t ON t.project_id = ?1 AND t.name = r.name
             ORDER BY r.revision ASC",
        )?;
        let rows = q.query_map([DEFAULT_PROJECT_ID], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (tname, rev, n) in old_runs {
        tx.execute(
            "INSERT INTO task_runs(
                project_id,task_name,revision,rule_version,scope_batches_json,
                known_accounts_json,missing_counterparties_json,event_count,
                total_amount,status,diff_summary,created_at
             ) VALUES(?1,?2,?3,'v2-migrated',?4,'[]','[]',?5,0,'legacy_migrated','旧库迁移保留的历史运行摘要',?6)",
            params![DEFAULT_PROJECT_ID, tname, rev, scope_json, n, now],
        )?;
    }

    tx.execute(
        "INSERT OR REPLACE INTO schema_migrations(version,detail,migrated_at) VALUES(3,'v2->v3 transactional migration',?1)",
        [now],
    )?;
    let updated = tx.execute("UPDATE info SET version = 3 WHERE version = 2", [])?;
    if updated != 1 {
        return Err("迁移更新 info.version 至 v3 失败，已原子回滚".into());
    }
    Ok(())
}

/// v3 -> v4 步骤（P4.6 独立身份核实状态、批次文件名/质量摘要、复核挂起与身份留痕表）：
/// **硬红线**：旧 `principals` 与 `accounts` 即使已有 `confirmed = 1` 或已挂接人员，
/// 迁移后 `identity_status` 必须严格保持 `'unverified'`，绝不得自动升级为已核实身份！
fn migrate_step_v3_to_v4(tx: &Transaction<'_>) -> Res<()> {
    let now = now_utc_string();

    ensure_column(tx, "batch", "source_filename", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(tx, "batch", "quality_summary", "TEXT NOT NULL DEFAULT ''")?;
    tx.execute(
        "UPDATE batch
         SET quality_summary = CASE WHEN quality_summary = '' THEN reconciled_summary ELSE quality_summary END,
             source_filename = CASE WHEN source_filename = '' THEN sheet_name ELSE source_filename END",
        [],
    )?;

    ensure_column(
        tx,
        "principals",
        "identity_status",
        "TEXT NOT NULL DEFAULT 'unverified'",
    )?;
    ensure_column(
        tx,
        "principals",
        "identity_basis",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    ensure_column(
        tx,
        "principals",
        "identity_verified_at",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    ensure_column(
        tx,
        "principals",
        "identity_revoked_at",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    ensure_column(
        tx,
        "principals",
        "identity_revoke_reason",
        "TEXT NOT NULL DEFAULT ''",
    )?;

    ensure_column(
        tx,
        "accounts",
        "identity_status",
        "TEXT NOT NULL DEFAULT 'unverified'",
    )?;
    ensure_column(tx, "accounts", "identity_basis", "TEXT NOT NULL DEFAULT ''")?;
    ensure_column(
        tx,
        "accounts",
        "identity_verified_at",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    ensure_column(
        tx,
        "accounts",
        "identity_revoked_at",
        "TEXT NOT NULL DEFAULT ''",
    )?;
    ensure_column(
        tx,
        "accounts",
        "identity_revoke_reason",
        "TEXT NOT NULL DEFAULT ''",
    )?;

    ensure_column(
        tx,
        "review_decisions",
        "status",
        "TEXT NOT NULL DEFAULT 'active'",
    )?;
    ensure_column(
        tx,
        "review_decisions",
        "suspended_reason",
        "TEXT NOT NULL DEFAULT ''",
    )?;

    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS identity_history(
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            revision INTEGER NOT NULL,
            target_kind TEXT NOT NULL,
            target_id TEXT NOT NULL,
            action TEXT NOT NULL,
            basis TEXT NOT NULL DEFAULT '',
            detail TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_identity_history_proj ON identity_history(project_id, seq);",
    )?;

    tx.execute(
        "INSERT OR REPLACE INTO schema_migrations(version,detail,migrated_at) VALUES(4,'v3->v4 transactional migration (P4.6 identity verification)',?1)",
        [now],
    )?;
    let updated = tx.execute(
        "UPDATE info SET version = ?1 WHERE version = 3",
        [SCHEMA_VERSION],
    )?;
    if updated != 1 {
        return Err("迁移更新 info.version 至 v4 失败，已原子回滚".into());
    }
    Ok(())
}

/// 单一原子 `BEGIN IMMEDIATE` 事务内完成 v1/v2/v3 -> v4 迁移；任意失败整体回滚。
pub fn migrate_to_v4(db: &mut Connection, from_version: i64) -> Res<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    match from_version {
        1 => {
            migrate_step_v1_to_v2(&tx)?;
            migrate_step_v2_to_v3(&tx)?;
            migrate_step_v3_to_v4(&tx)?;
        }
        2 => {
            migrate_step_v2_to_v3(&tx)?;
            migrate_step_v3_to_v4(&tx)?;
        }
        3 => {
            migrate_step_v3_to_v4(&tx)?;
        }
        _ => return Err(format!("不支持从 v{from_version} 迁移至 v{SCHEMA_VERSION}").into()),
    }

    {
        let mut fk = tx.prepare("PRAGMA foreign_key_check")?;
        if fk.query_map([], |_| Ok(()))?.next().is_some() {
            return Err("迁移后外键检查失败，已原子回滚".into());
        }
    }

    tx.commit()?;
    Ok(())
}
