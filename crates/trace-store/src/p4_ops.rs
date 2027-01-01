//! P4 仓储核心实现：
//! - 跨年多项目与显式批次引用、解除引用与物理删除影响预估及派生清理；
//! - SQL 查询层严格项目隔离（批次、观察、隔离行、候选/复核、身份、稳定事件、任务、画布、缓存）；
//! - 四级人员库（`principals` / `accounts` / `account_cards` / `obs`）：证件号仅加密保存、公开视图严格脱敏、
//!   同证件号强制人工确认、仅同名严禁自动合并、卡有效期与撤销、仅卡补主号不改 `obs`、空卡号单筛；
//! - 任务固定范围/锚点/规则版本、历史运行快照与真实差异计算、单任务画布状态持久化。

use crate::p4_types::{
    AccountCardRecord, AccountRecord, BatchImpactPreview, IdentityHistoryEntry, IdentityMatchHint,
    ImportIdentityCheck, LocalBatchCatalogEntry, PrincipalAggregate, PrincipalRecord,
    ProjectBatchRef, ProjectRecord, SuspendedDecisionRecord, TaskCanvasState, TaskImpactReport,
    TaskRecord, TaskRunRecord, TaskRunResult,
};
use crate::schema::{
    decode_pinned_coords_json, decode_string_list_json, encode_pinned_coords_json,
    encode_string_list_json, gen_uid, now_utc_string, DEFAULT_PROJECT_ID, DEFAULT_RULE_VERSION,
};
use crate::{
    bump_revision_checked, read_decisions_for_project, read_identity_context_for_project,
    read_rows_for_project, read_rows_for_project_filtered, Res, Store,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use trace_core::{
    compute_run_diff, forward_with_identity, mask_id_number, named, parse_valid_iso_date,
    resolve_events_with_identity, validate_complete_id_number, CardFilter, Event, IdentityContext,
    MatchConfig, Row, RunEventSnapshot, RunSnapshot,
};

pub(crate) fn ensure_project_exists(conn: &Connection, project_id: &str) -> Res<()> {
    let exists: i64 = conn.query_row(
        "SELECT count(*) FROM projects WHERE id = ?1",
        [project_id],
        |r| r.get(0),
    )?;
    if exists == 0 {
        return Err(format!("项目「{project_id}」不存在").into());
    }
    Ok(())
}

pub(crate) fn bump_project_revision(
    tx: &Transaction<'_>,
    project_id: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE projects SET revision = revision + 1 WHERE id = ?1",
        [project_id],
    )?;
    Ok(())
}

pub(crate) fn clear_project_cache(tx: &Transaction<'_>, project_id: &str) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM project_cache WHERE project_id = ?1",
        [project_id],
    )?;
    Ok(())
}

pub(crate) fn mark_project_tasks_needs_refresh(
    tx: &Transaction<'_>,
    project_id: &str,
    batch_owner_opt: Option<&str>,
    note: &str,
) -> rusqlite::Result<()> {
    let now = now_utc_string();
    let tasks: Vec<(String, String)> = {
        let mut q = tx
            .prepare("SELECT name, missing_counterparties_json FROM tasks WHERE project_id = ?1")?;
        let rows = q.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (tname, missing_json) in tasks {
        let missing = decode_string_list_json(&missing_json);
        let full_note = if let Some(owner) = batch_owner_opt {
            if !owner.is_empty() && missing.iter().any(|m| m == owner) {
                format!("{note}（命中待补对手 {owner}，请复核后重跑任务）")
            } else {
                note.to_owned()
            }
        } else {
            note.to_owned()
        };
        tx.execute(
            "UPDATE tasks SET needs_refresh = 1, impact_note = ?1, updated_at = ?2
             WHERE project_id = ?3 AND name = ?4",
            params![full_note, now, project_id, tname],
        )?;
    }
    Ok(())
}

/// 在事务内为解析出的事件分配并持久化稳定事件 ID（`stable_events` + `stable_event_obs`）。
/// 保证同一笔交易在「单方 A → 补 B 确认双边 → 删 B 回退单方」全周期保持同一 `stable_event_id`。
pub(crate) fn sync_stable_events_in_tx(
    tx: &Transaction<'_>,
    project_id: &str,
    events: &mut [Event],
    rule_version: &str,
    revision: i64,
) -> Res<()> {
    let existing_obs_map: BTreeMap<String, String> = {
        let mut q = tx.prepare(
            "SELECT obs_id, stable_event_id FROM stable_event_obs WHERE project_id = ?1",
        )?;
        let rows = q.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<BTreeMap<_, _>>>()?
    };

    let mut used_ids: BTreeSet<String> = BTreeSet::new();
    for ev in events.iter_mut() {
        let mut candidate_existing: Vec<&str> = ev
            .refs
            .iter()
            .filter_map(|r| existing_obs_map.get(&r.id).map(String::as_str))
            .filter(|id| !used_ids.contains(*id))
            .collect();
        candidate_existing.sort_unstable();
        let chosen = if let Some(prev_id) = candidate_existing.first() {
            (*prev_id).to_owned()
        } else {
            let seed = format!("{project_id}:{}", ev.event_id());
            let hex = format!("{:x}", Sha256::digest(seed.as_bytes()));
            let mut id = format!("evt-{}", &hex[..16]);
            let mut suffix = 1u32;
            while used_ids.contains(&id) {
                id = format!("evt-{}-{suffix}", &hex[..14]);
                suffix += 1;
            }
            id
        };
        used_ids.insert(chosen.clone());
        ev.stable_id = chosen;
    }

    // 重建本项目的稳定事件映射（严格限定 project_id）
    tx.execute(
        "DELETE FROM stable_event_obs WHERE project_id = ?1",
        [project_id],
    )?;
    tx.execute(
        "DELETE FROM stable_events WHERE project_id = ?1",
        [project_id],
    )?;

    for ev in events.iter() {
        let basis = if ev.pending {
            "pending"
        } else if ev.refs.len() > 1 {
            "multi_evidence_confirmed"
        } else {
            "single_observation"
        };
        tx.execute(
            "INSERT INTO stable_events(
                project_id,stable_event_id,src,dst,currency,amount,stamp,
                basis_kind,rule_version,updated_rev
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                project_id,
                ev.stable_id,
                ev.row.src,
                ev.row.dst,
                ev.row.currency,
                ev.row.amount,
                ev.row.stamp,
                basis,
                rule_version,
                revision
            ],
        )?;
        for r in &ev.refs {
            tx.execute(
                "INSERT OR REPLACE INTO stable_event_obs(project_id,stable_event_id,obs_id)
                 VALUES(?1,?2,?3)",
                params![project_id, ev.stable_id, r.id],
            )?;
        }
    }
    Ok(())
}

/// 只读附加持久化稳定事件 ID（用于 `view_in_project` 等只读视图，避免只读查询写库）。
pub(crate) fn attach_stable_event_ids(
    conn: &Connection,
    project_id: &str,
    events: &mut [Event],
) -> Res<()> {
    let existing_obs_map: BTreeMap<String, String> = {
        let mut q = conn.prepare(
            "SELECT obs_id, stable_event_id FROM stable_event_obs WHERE project_id = ?1",
        )?;
        let rows = q.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<BTreeMap<_, _>>>()?
    };
    let mut used = BTreeSet::new();
    for ev in events.iter_mut() {
        let mut cands: Vec<&str> = ev
            .refs
            .iter()
            .filter_map(|r| existing_obs_map.get(&r.id).map(String::as_str))
            .filter(|id| !used.contains(*id))
            .collect();
        cands.sort_unstable();
        let chosen = if let Some(prev) = cands.first() {
            (*prev).to_owned()
        } else {
            let seed = format!("{project_id}:{}", ev.event_id());
            let hex = format!("{:x}", Sha256::digest(seed.as_bytes()));
            format!("evt-{}", &hex[..16])
        };
        used.insert(chosen.clone());
        ev.stable_id = chosen;
    }
    Ok(())
}

/// 计算本组事件涉及的「已读账户」与「待补账簿对手」集合。
pub(crate) fn compute_known_and_missing_accounts(
    all_project_rows: &[Row],
    reached_events: &[Event],
) -> (Vec<String>, Vec<String>) {
    let known: BTreeSet<String> = all_project_rows
        .iter()
        .filter(|r| named(&r.owner))
        .map(|r| r.owner.clone())
        .collect();
    let mut missing: BTreeSet<String> = BTreeSet::new();
    for ev in reached_events {
        if named(&ev.row.dst) && !known.contains(&ev.row.dst) {
            missing.insert(ev.row.dst.clone());
        }
    }
    (known.into_iter().collect(), missing.into_iter().collect())
}

fn append_identity_history(
    tx: &Transaction<'_>,
    project_id: &str,
    revision: i64,
    target_kind: &str,
    target_id: &str,
    action: &str,
    basis: &str,
    detail: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO identity_history(
            project_id,revision,target_kind,target_id,action,basis,detail,created_at
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            project_id,
            revision,
            target_kind,
            target_id,
            action,
            basis.trim(),
            detail.trim(),
            now_utc_string()
        ],
    )?;
    Ok(())
}

/// 当身份核实或卡-账归属被撤销时，挂起本项目内涉及对应账户/卡号的跨端/异号人工复核决定（保留原行与挂起原因，禁止静默沿用）。
fn suspend_decisions_touching_keys(
    tx: &Transaction<'_>,
    project_id: &str,
    keys: &BTreeSet<String>,
    suspend_reason: &str,
) -> rusqlite::Result<usize> {
    if keys.is_empty() {
        return Ok(0);
    }
    let active_decs: Vec<(
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
    )> = {
        let mut q = tx.prepare(
            "SELECT d.a, d.b,
                    oa.owner, oa.src, oa.dst, oa.self_card,
                    ob.owner, ob.src, ob.dst, ob.self_card
             FROM review_decisions d
             INNER JOIN obs oa ON oa.id = d.a
             INNER JOIN obs ob ON ob.id = d.b
             WHERE d.project_id = ?1 AND d.status = 'active'",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                format!(
                    "{}\n{}\n{}\n{}",
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?
                ),
                format!(
                    "{}\n{}\n{}\n{}",
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?
                ),
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut suspended = 0usize;
    for (a, b, a_fields, b_fields, a_src, a_dst, b_src, b_dst) in active_decs {
        let touches = a_fields
            .lines()
            .chain(b_fields.lines())
            .any(|v| !v.is_empty() && keys.contains(v));
        // 若两观察原本端点不同（跨卡/主号依赖身份映射）或直接涉及被撤销归属的账户，挂起该判断供复核
        let endpoint_diff = a_src != b_src || a_dst != b_dst;
        if touches && endpoint_diff {
            tx.execute(
                "UPDATE review_decisions
                 SET status = 'suspended', suspended_reason = ?1
                 WHERE project_id = ?2 AND a = ?3 AND b = ?4",
                params![suspend_reason, project_id, a, b],
            )?;
            if project_id == DEFAULT_PROJECT_ID {
                tx.execute(
                    "DELETE FROM pairs WHERE (a=?1 AND b=?2) OR (a=?2 AND b=?1)",
                    params![a, b],
                )?;
            }
            suspended += 1;
        }
    }
    Ok(suspended)
}

fn validate_optional_date(raw: &str, label: &str) -> Res<String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    parse_valid_iso_date(s).map_err(|e| format!("{label}无效：{e}"))?;
    Ok(s.to_owned())
}

/// 清理并失效引用了指定批次的任务历史运行快照（确保历史明细绝不泄露已删除/解除引用的内容）。
pub(crate) fn invalidate_runs_for_batch_in_project(
    tx: &Transaction<'_>,
    project_id: &str,
    batch_hash: &str,
    reason_label: &str,
) -> rusqlite::Result<()> {
    let run_ids: Vec<(i64, String)> = {
        let mut q =
            tx.prepare("SELECT run_id, scope_batches_json FROM task_runs WHERE project_id = ?1")?;
        let rows = q.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut affected_runs = BTreeSet::new();
    for (rid, scope_json) in run_ids {
        let scope = decode_string_list_json(&scope_json);
        if scope.iter().any(|h| h == batch_hash) {
            affected_runs.insert(rid);
        }
    }
    {
        let mut q = tx.prepare(
            "SELECT DISTINCT run_id, batch_hashes_json FROM task_run_events WHERE project_id = ?1",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        for item in rows {
            let (rid, bh_json) = item?;
            if decode_string_list_json(&bh_json)
                .iter()
                .any(|h| h == batch_hash)
            {
                affected_runs.insert(rid);
            }
        }
    }

    for rid in affected_runs {
        tx.execute("DELETE FROM task_run_events WHERE run_id = ?1", [rid])?;
        tx.execute(
            "UPDATE task_runs
             SET status = 'invalidated_input_deleted',
                 diff_summary = ?1,
                 scope_batches_json = '[]',
                 known_accounts_json = '[]',
                 missing_counterparties_json = '[]',
                 event_count = 0,
                 total_amount = 0
             WHERE run_id = ?2",
            params![reason_label, rid],
        )?;
    }
    Ok(())
}

/// 在物理删除或解除项目引用后，清理指定项目内画布与任务派生状态中已失效的账号与事件引用：
/// - `task_canvas`：仅保留当前项目仍存在的账户（及存续主体折叠名）与仍存在的稳定事件 ID；若本项目已无任何观察则清空画布缓存；
/// - `tasks`：将 `known_accounts_json` 与 `missing_counterparties_json` 裁剪至本项目仍存在的账户集合；
/// - 严格限定 `project_id`，绝不影响其他项目的合法数据！
pub(crate) fn prune_derived_canvas_and_task_state_in_project(
    tx: &Transaction<'_>,
    project_id: &str,
) -> rusqlite::Result<()> {
    let mut surviving_owners: BTreeSet<String> = BTreeSet::new();
    let mut surviving_accounts: BTreeSet<String> = BTreeSet::new();
    {
        let mut q = tx.prepare(
            "SELECT o.owner, o.src, o.dst
             FROM obs o
             INNER JOIN project_batches pb ON pb.batch_hash = o.batch
             WHERE pb.project_id = ?1",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for item in rows {
            let (owner, src, dst) = item?;
            if named(&owner) {
                surviving_owners.insert(owner.clone());
                surviving_accounts.insert(owner);
            }
            if named(&src) {
                surviving_accounts.insert(src);
            }
            if named(&dst) {
                surviving_accounts.insert(dst);
            }
        }
    }

    // 允许仍存续账户对应的已确认主体折叠名保留在画布中
    let mut surviving_canvas_keys = surviving_accounts.clone();
    if !surviving_accounts.is_empty() {
        let mut q = tx.prepare(
            "SELECT a.ledger_key, a.master_account, p.id
             FROM accounts a
             INNER JOIN principals p ON p.id = a.principal_id AND p.project_id = a.project_id
             WHERE a.project_id = ?1 AND a.confirmed = 1 AND a.identity_status = 'verified' AND p.identity_status = 'verified'",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for item in rows {
            let (lk, master, pname) = item?;
            let alive = surviving_accounts.contains(&lk)
                || master
                    .as_deref()
                    .is_some_and(|m| surviving_accounts.contains(m));
            if alive && !pname.trim().is_empty() {
                surviving_canvas_keys.insert(trace_core::graph::principal_node_key(&pname));
            }
        }
    }

    let surviving_events: BTreeSet<String> = {
        let mut q =
            tx.prepare("SELECT stable_event_id FROM stable_events WHERE project_id = ?1")?;
        let rows = q.query_map([project_id], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<BTreeSet<_>>>()?
    };

    // 1. 清理/裁剪 task_canvas
    if surviving_accounts.is_empty() {
        tx.execute(
            "DELETE FROM task_canvas WHERE project_id = ?1",
            [project_id],
        )?;
    } else {
        let canvases: Vec<(String, String, String, String)> = {
            let mut q = tx.prepare(
                "SELECT task_name, pinned_json, hidden_json, selected_events_json
                 FROM task_canvas WHERE project_id = ?1",
            )?;
            let rows = q.query_map([project_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let now = now_utc_string();
        for (tname, pinned_j, hidden_j, sel_j) in canvases {
            let mut pinned = decode_pinned_coords_json(&pinned_j);
            pinned.retain(|k, _| surviving_canvas_keys.contains(k));
            let mut hidden: Vec<String> = decode_string_list_json(&hidden_j)
                .into_iter()
                .filter(|k| surviving_canvas_keys.contains(k))
                .collect();
            hidden.sort();
            hidden.dedup();
            let sel: Vec<String> = decode_string_list_json(&sel_j)
                .into_iter()
                .filter(|eid| surviving_events.contains(eid))
                .collect();
            tx.execute(
                "UPDATE task_canvas
                 SET pinned_json = ?1, hidden_json = ?2, selected_events_json = ?3, updated_at = ?4
                 WHERE project_id = ?5 AND task_name = ?6",
                params![
                    encode_pinned_coords_json(&pinned),
                    encode_string_list_json(&hidden),
                    encode_string_list_json(&sel),
                    now,
                    project_id,
                    tname
                ],
            )?;
        }
    }

    // 2. 裁剪 tasks 中的派生账户缓存（known_accounts_json / missing_counterparties_json）
    let task_rows: Vec<(String, String, String)> = {
        let mut q = tx.prepare(
            "SELECT name, known_accounts_json, missing_counterparties_json
             FROM tasks WHERE project_id = ?1",
        )?;
        let rows = q.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (tname, known_j, missing_j) in task_rows {
        let known: Vec<String> = decode_string_list_json(&known_j)
            .into_iter()
            .filter(|a| surviving_owners.contains(a))
            .collect();
        let missing: Vec<String> = decode_string_list_json(&missing_j)
            .into_iter()
            .filter(|a| surviving_accounts.contains(a) && !surviving_owners.contains(a))
            .collect();
        tx.execute(
            "UPDATE tasks SET known_accounts_json = ?1, missing_counterparties_json = ?2
             WHERE project_id = ?3 AND name = ?4",
            params![
                encode_string_list_json(&known),
                encode_string_list_json(&missing),
                project_id,
                tname
            ],
        )?;
    }

    Ok(())
}

impl Store {
    // -------------------------------------------------------------------------
    // 1. 跨年项目管理与显式批次引用 / 解除引用 / 物理删除影响预估
    // -------------------------------------------------------------------------

    pub fn create_project(
        &mut self,
        id: &str,
        name: &str,
        fiscal_year: Option<i64>,
        description: &str,
    ) -> Res<ProjectRecord> {
        let id = id.trim();
        let name = name.trim();
        if id.is_empty() || name.is_empty() {
            return Err("项目 ID 与项目名称均不能为空".into());
        }
        if !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err("项目 ID 仅允许 ASCII 字母、数字、- 和 _".into());
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let uid = gen_uid(&tx, "proj")?;
        let now = now_utc_string();
        tx.execute(
            "INSERT INTO projects(id,uid,name,fiscal_year,description,revision,created_at)
             VALUES(?1,?2,?3,?4,?5,0,?6)",
            params![id, uid, name, fiscal_year, description.trim(), now],
        )
        .map_err(|e| format!("新建项目失败（ID 或名称可能已存在）：{e}"))?;
        tx.commit()?;
        Ok(ProjectRecord {
            id: id.to_owned(),
            uid,
            name: name.to_owned(),
            fiscal_year,
            description: description.trim().to_owned(),
            revision: 0,
            batch_count: 0,
            created_at: now,
        })
    }

    pub fn projects(&self) -> Res<Vec<ProjectRecord>> {
        let mut q = self.0.prepare(
            "SELECT p.id, p.uid, p.name, p.fiscal_year, p.description, p.revision, p.created_at,
                    count(pb.batch_hash)
             FROM projects p
             LEFT JOIN project_batches pb ON pb.project_id = p.id
             GROUP BY p.id, p.uid, p.name, p.fiscal_year, p.description, p.revision, p.created_at
             ORDER BY p.rowid ASC",
        )?;
        let rows = q.query_map([], |r| {
            Ok(ProjectRecord {
                id: r.get(0)?,
                uid: r.get(1)?,
                name: r.get(2)?,
                fiscal_year: r.get(3)?,
                description: r.get(4)?,
                revision: r.get(5)?,
                created_at: r.get(6)?,
                batch_count: r.get::<_, i64>(7)? as usize,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn project_revision(&self, project_id: &str) -> Res<i64> {
        ensure_project_exists(&self.0, project_id)?;
        Ok(self.0.query_row(
            "SELECT revision FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )?)
    }

    pub fn project_batch_refs(&self, project_id: &str) -> Res<Vec<ProjectBatchRef>> {
        ensure_project_exists(&self.0, project_id)?;
        let mut q = self.0.prepare(
            "SELECT pb.project_id, pb.batch_hash, COALESCE(min(o.owner), ''), count(o.id),
                    pb.source_project_id, pb.acquired_at, pb.purpose, pb.referenced_at
             FROM project_batches pb
             LEFT JOIN obs o ON o.batch = pb.batch_hash
             WHERE pb.project_id = ?1
             GROUP BY pb.project_id, pb.batch_hash, pb.source_project_id, pb.acquired_at, pb.purpose, pb.referenced_at
             ORDER BY pb.rowid ASC",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok(ProjectBatchRef {
                project_id: r.get(0)?,
                batch_hash: r.get(1)?,
                owner: r.get(2)?,
                row_count: r.get::<_, i64>(3)? as usize,
                source_project_id: r.get(4)?,
                acquired_at: r.get(5)?,
                purpose: r.get(6)?,
                referenced_at: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 仅在用户主动查看「可引用历史批次目录」时按需加载的最小目录（绝不扫描无关项目 `obs`、`meta` 或余额摘要）。
    pub fn list_referenceable_batches(
        &self,
        target_project_id: &str,
    ) -> Res<Vec<LocalBatchCatalogEntry>> {
        ensure_project_exists(&self.0, target_project_id)?;
        let mut q = self.0.prepare(
            "SELECT b.hash, b.owner_hint, b.period_summary, b.row_count_hint, b.sheet_name,
                    b.origin_project_id, b.acquired_at,
                    EXISTS(SELECT 1 FROM project_batches pb
                           WHERE pb.project_id = ?1 AND pb.batch_hash = b.hash) AS in_target
             FROM batch b
             ORDER BY b.rowid ASC",
        )?;
        let rows = q.query_map([target_project_id], |r| {
            Ok(LocalBatchCatalogEntry {
                batch_hash: r.get(0)?,
                owner: r.get(1)?,
                period_summary: r.get(2)?,
                row_count: r.get::<_, i64>(3)? as usize,
                sheet_name: r.get(4)?,
                origin_project_id: r.get(5)?,
                acquired_at: r.get(6)?,
                already_in_target_project: r.get::<_, i64>(7)? != 0,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 严格解析历史批次完整摘要或唯一前缀：禁止空前缀、禁止非十六进制通配符（如 `%`/`_`）、禁止歧义前缀静默取首个！
    pub fn resolve_batch_hash_strict(&self, query: &str) -> Res<String> {
        let q = query.trim();
        if q.is_empty() {
            return Err("必须明确指定历史批次完整摘要或唯一前缀，禁止空前缀默认引用".into());
        }
        if q.len() > 64 || !q.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "批次前缀「{q}」包含非法字符或通配符，仅允许 1~64 位十六进制字符（0-9、a-f）"
            )
            .into());
        }
        let q_lower = q.to_ascii_lowercase();
        let mut stmt = self.0.prepare(
            "SELECT hash FROM batch WHERE lower(substr(hash, 1, length(?1))) = ?1 ORDER BY rowid ASC LIMIT 3",
        )?;
        let matches: Vec<String> = stmt
            .query_map([&q_lower], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        match matches.len() {
            0 => Err(format!("未找到匹配前缀「{q}」的本机历史批次").into()),
            1 => Ok(matches.into_iter().next().unwrap()),
            _ => Err(format!(
                "批次前缀「{q}」匹配到多个本机历史批次（存在歧义），请提供更长前缀或完整 64 位摘要，禁止静默选取首个"
            )
            .into()),
        }
    }

    /// 跨年/跨项目引用历史批次前预检：严格校验唯一批次与非空用途，输出原属来源、期间/取得时间与用途供用户人工确认。
    pub fn preview_reference_batch(
        &self,
        target_project_id: &str,
        batch_query: &str,
        purpose: &str,
    ) -> Res<(LocalBatchCatalogEntry, String)> {
        ensure_project_exists(&self.0, target_project_id)?;
        let purpose = purpose.trim();
        if purpose.is_empty() {
            return Err("跨年/跨项目引用历史批次必须填写引用目的并由用户确认".into());
        }
        let resolved_hash = self.resolve_batch_hash_strict(batch_query)?;
        let entry = self
            .list_referenceable_batches(target_project_id)?
            .into_iter()
            .find(|e| e.batch_hash == resolved_hash)
            .ok_or("目标历史批次不存在")?;
        if entry.already_in_target_project {
            return Err(format!("项目「{target_project_id}」已引用该批次，无需重复引用").into());
        }
        let period_txt = if entry.period_summary.is_empty() {
            "未记录".into()
        } else {
            entry.period_summary.clone()
        };
        let prompt = format!(
            "【跨年/历史批次引用预检（尚未写入，请核对后确认）】\n\
             目标项目：{target_project_id}\n\
             批次摘要：{}\n\
             本方账簿：{}（工作表：{}，{} 行）\n\
             原始来源项目：{}（引用后原来源保持不变）\n\
             流水期间：{period_txt}  |  本机取得时间：{}\n\
             本次引用目的：{purpose}\n\n\
             请核对上述来源、期间与用途后，点击「确认引用」完成写入，或点击「取消引用」放弃。",
            entry.batch_hash,
            entry.owner,
            entry.sheet_name,
            entry.row_count,
            entry.origin_project_id,
            entry.acquired_at,
        );
        Ok((entry, prompt))
    }

    /// 跨年项目显式引用本机已有批次：保留原始来源项目与取得时间，绝不改写原批次来源，要求填写引用目的。
    pub fn reference_batch_into_project(
        &mut self,
        target_project_id: &str,
        batch_hash: &str,
        purpose: &str,
        expected_rev: Option<i64>,
    ) -> Res<ProjectBatchRef> {
        let purpose = purpose.trim();
        if purpose.is_empty() {
            return Err("跨年/跨项目引用历史批次必须填写引用目的并由用户确认".into());
        }
        let resolved_hash = self.resolve_batch_hash_strict(batch_hash)?;
        let batch_hash = resolved_hash.as_str();
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, target_project_id)?;
        let (origin_project, acquired_at, owner, row_count): (String, String, String, usize) = tx
            .query_row(
                "SELECT b.origin_project_id, b.acquired_at, COALESCE(min(o.owner), ''), count(o.id)
                 FROM batch b
                 LEFT JOIN obs o ON o.batch = b.hash
                 WHERE b.hash = ?1
                 GROUP BY b.hash, b.origin_project_id, b.acquired_at",
                [batch_hash],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get::<_, i64>(3)? as usize,
                    ))
                },
            )
            .optional()?
            .ok_or("目标本机批次不存在")?;

        let already: i64 = tx.query_row(
            "SELECT count(*) FROM project_batches WHERE project_id = ?1 AND batch_hash = ?2",
            params![target_project_id, batch_hash],
            |r| r.get(0),
        )?;
        if already > 0 {
            return Err(format!("项目「{target_project_id}」已引用该批次，无需重复引用").into());
        }

        let now = now_utc_string();
        tx.execute(
            "INSERT INTO project_batches(project_id,batch_hash,source_project_id,acquired_at,purpose,referenced_at)
             VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                target_project_id,
                batch_hash,
                origin_project,
                acquired_at,
                purpose,
                now
            ],
        )?;
        clear_project_cache(&tx, target_project_id)?;
        mark_project_tasks_needs_refresh(
            &tx,
            target_project_id,
            Some(&owner),
            &format!(
                "项目新引用历史批次 {}（原属项目 {origin_project}，本方 {owner}）",
                &batch_hash[..batch_hash.len().min(12)]
            ),
        )?;
        bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, target_project_id)?;
        tx.commit()?;
        Ok(ProjectBatchRef {
            project_id: target_project_id.to_owned(),
            batch_hash: batch_hash.to_owned(),
            owner,
            row_count,
            source_project_id: origin_project,
            acquired_at,
            purpose: purpose.to_owned(),
            referenced_at: now,
        })
    }

    /// 预估「从当前项目解除引用」的影响（绝不删除本机底层批次或其他项目的引用）。
    pub fn preview_unlink_batch(
        &self,
        project_id: &str,
        batch_hash: &str,
    ) -> Res<BatchImpactPreview> {
        ensure_project_exists(&self.0, project_id)?;
        self.build_batch_impact_preview(Some(project_id), batch_hash)
    }

    /// 预估「物理删除本机批次」对全部引用项目、共享事件、复核与任务锚点的影响。
    pub fn preview_delete_batch(&self, batch_hash: &str) -> Res<BatchImpactPreview> {
        self.build_batch_impact_preview(None, batch_hash)
    }

    fn build_batch_impact_preview(
        &self,
        only_project: Option<&str>,
        batch_hash: &str,
    ) -> Res<BatchImpactPreview> {
        let (source_project_id, owner, row_count): (String, String, usize) = self
            .0
            .query_row(
                "SELECT b.origin_project_id, COALESCE(min(o.owner), ''), count(o.id)
                 FROM batch b
                 LEFT JOIN obs o ON o.batch = b.hash
                 WHERE b.hash = ?1
                 GROUP BY b.hash, b.origin_project_id",
                [batch_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as usize)),
            )
            .optional()?
            .ok_or("批次不存在")?;

        let affected_projects: Vec<String> = match only_project {
            Some(pid) => {
                let exists: i64 = self.0.query_row(
                    "SELECT count(*) FROM project_batches WHERE project_id = ?1 AND batch_hash = ?2",
                    params![pid, batch_hash],
                    |r| r.get(0),
                )?;
                if exists == 0 {
                    return Err(format!("项目「{pid}」未引用该批次").into());
                }
                vec![pid.to_owned()]
            }
            None => {
                let mut q = self.0.prepare(
                    "SELECT project_id FROM project_batches WHERE batch_hash = ?1 ORDER BY project_id ASC",
                )?;
                let rows = q.query_map([batch_hash], |r| r.get(0))?;
                rows.collect::<rusqlite::Result<Vec<String>>>()?
            }
        };

        let mut affected_tasks = Vec::new();
        let mut invalidated_anchor_tasks = Vec::new();
        let mut affected_decisions_count = 0usize;
        let mut shared_events_still_supported = 0usize;

        for pid in &affected_projects {
            let mut qt = self.0.prepare(
                "SELECT name, anchor, scope_batches_json FROM tasks WHERE project_id = ?1 ORDER BY name ASC",
            )?;
            let task_rows: Vec<(String, Option<String>, String)> = qt
                .query_map([pid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (tname, anchor, scope_json) in task_rows {
                let anchor_in_batch = anchor.as_deref().is_some_and(|aid| {
                    self.0
                        .query_row(
                            "SELECT count(*) FROM obs WHERE id = ?1 AND batch = ?2",
                            params![aid, batch_hash],
                            |r| r.get::<_, i64>(0),
                        )
                        .unwrap_or(0)
                        > 0
                });
                let scope = decode_string_list_json(&scope_json);
                if anchor_in_batch {
                    invalidated_anchor_tasks.push((pid.clone(), tname.clone()));
                }
                if anchor_in_batch || scope.iter().any(|h| h == batch_hash) {
                    affected_tasks.push((pid.clone(), tname));
                }
            }

            let dec_cnt: i64 = self.0.query_row(
                "SELECT count(*) FROM review_decisions d
                 WHERE d.project_id = ?1
                   AND (d.a IN (SELECT id FROM obs WHERE batch = ?2)
                     OR d.b IN (SELECT id FROM obs WHERE batch = ?2))",
                params![pid, batch_hash],
                |r| r.get(0),
            )?;
            affected_decisions_count += dec_cnt as usize;

            // 统计共享事件中在移除本批后仍有其他独立来源观察支持的笔数
            let rows = read_rows_for_project(&self.0, pid)?;
            let decs = read_decisions_for_project(&self.0, pid)?;
            let id_ctx = read_identity_context_for_project(&self.0, pid)?;
            let evs = resolve_events_with_identity(&rows, &decs, MatchConfig::default(), &id_ctx);
            for ev in evs {
                let has_target = ev.refs.iter().any(|r| r.batch_id() == batch_hash);
                let has_other = ev.refs.iter().any(|r| r.batch_id() != batch_hash);
                if has_target && has_other {
                    shared_events_still_supported += 1;
                }
            }
        }

        let is_physical_delete = only_project.is_none();
        let mode_label = if is_physical_delete {
            "物理删除本机批次（不可恢复，将清除底层观察与全部项目派生明细）"
        } else {
            "仅从当前项目解除引用（本机批次仍保留，其他项目不受影响）"
        };
        let mut summary = format!(
            "【影响预估】{mode_label}\n\
             批次：{}  |  本方：{owner}  |  观察数：{row_count} 行  |  原始来源项目：{source_project_id}\n\
             受影响项目：{}\n\
             受影响任务：{} 个（其中锚点将失效：{} 个）\n\
             受影响复核决定：{} 条  |  仍有独立来源支持的共享事件：{} 笔\n",
            &batch_hash[..batch_hash.len().min(12)],
            if affected_projects.is_empty() {
                "无".into()
            } else {
                affected_projects.join("、")
            },
            affected_tasks.len(),
            invalidated_anchor_tasks.len(),
            affected_decisions_count,
            shared_events_still_supported,
        );
        if !invalidated_anchor_tasks.is_empty() {
            let names: Vec<String> = invalidated_anchor_tasks
                .iter()
                .map(|(p, t)| format!("{p}/{t}"))
                .collect();
            summary.push_str(&format!(
                "警告：以下任务的锚点位于该批次，操作后锚点将明确标为失效：{}\n",
                names.join("、")
            ));
        }

        Ok(BatchImpactPreview {
            batch_hash: batch_hash.to_owned(),
            owner,
            row_count,
            source_project_id,
            is_physical_delete,
            affected_projects,
            affected_tasks,
            invalidated_anchor_tasks,
            affected_decisions_count,
            shared_events_still_supported,
            summary,
        })
    }

    /// 解除项目对某批次的引用：绝不删除 `batch`/`obs`，其他项目不受任何影响；
    /// 仅清理当前项目的复核、派生缓存、引用该批的历史运行明细，并清晰标记失效锚点。
    pub fn unlink_batch_from_project(
        &mut self,
        project_id: &str,
        batch_hash: &str,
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
                    "跨进程修订冲突：预期修订 {exp}，当前修订 {actual}，未解除引用"
                )
                .into());
            }
        }
        let deleted_ref = tx.execute(
            "DELETE FROM project_batches WHERE project_id = ?1 AND batch_hash = ?2",
            params![project_id, batch_hash],
        )?;
        if deleted_ref != 1 {
            return Err(format!("项目「{project_id}」未引用该批次").into());
        }

        // 记录并清理本项目内涉及该批次的复核决定
        let affected_decs: Vec<(String, String, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT a, b, kind, reason FROM review_decisions
                 WHERE project_id = ?1
                   AND (a IN (SELECT id FROM obs WHERE batch = ?2)
                     OR b IN (SELECT id FROM obs WHERE batch = ?2))",
            )?;
            let rows = stmt.query_map(params![project_id, batch_hash], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.execute(
            "DELETE FROM review_decisions
             WHERE project_id = ?1
               AND (a IN (SELECT id FROM obs WHERE batch = ?2)
                 OR b IN (SELECT id FROM obs WHERE batch = ?2))",
            params![project_id, batch_hash],
        )?;

        // 清理本项目涉及该批次的稳定事件观察引用
        tx.execute(
            "DELETE FROM stable_event_obs
             WHERE project_id = ?1 AND obs_id IN (SELECT id FROM obs WHERE batch = ?2)",
            params![project_id, batch_hash],
        )?;
        tx.execute(
            "DELETE FROM stable_events
             WHERE project_id = ?1
               AND NOT EXISTS (
                   SELECT 1 FROM stable_event_obs so
                   WHERE so.project_id = stable_events.project_id
                     AND so.stable_event_id = stable_events.stable_event_id
               )",
            [project_id],
        )?;

        // 失效本项目引用该批的任务历史运行快照（清除 task_run_events 防信息残留）
        invalidate_runs_for_batch_in_project(
            &tx,
            project_id,
            batch_hash,
            "输入批次已从本项目解除引用，无法重现",
        )?;
        clear_project_cache(&tx, project_id)?;
        prune_derived_canvas_and_task_state_in_project(&tx, project_id)?;

        // 更新本项目内任务的固定范围与锚点失效状态
        let now = now_utc_string();
        let tasks: Vec<(String, Option<String>, String)> = {
            let mut q = tx.prepare(
                "SELECT name, anchor, scope_batches_json FROM tasks WHERE project_id = ?1",
            )?;
            let rows = q.query_map([project_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (tname, anchor, scope_json) in tasks {
            let mut scope = decode_string_list_json(&scope_json);
            scope.retain(|h| h != batch_hash);
            let new_scope_json = encode_string_list_json(&scope);
            let anchor_in_batch = anchor.as_deref().is_some_and(|aid| {
                tx.query_row(
                    "SELECT count(*) FROM obs WHERE id = ?1 AND batch = ?2",
                    params![aid, batch_hash],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                    > 0
            });
            if anchor_in_batch {
                tx.execute(
                    "UPDATE tasks
                     SET anchor_status = 'unlinked',
                         scope_batches_json = ?1,
                         needs_refresh = 1,
                         impact_note = '锚点所在批次已从本项目解除引用，锚点已失效',
                         updated_at = ?2
                     WHERE project_id = ?3 AND name = ?4",
                    params![new_scope_json, now, project_id, tname],
                )?;
            } else {
                tx.execute(
                    "UPDATE tasks
                     SET scope_batches_json = ?1,
                         needs_refresh = 1,
                         impact_note = '项目已解除部分批次引用，请重跑任务刷新结果',
                         updated_at = ?2
                     WHERE project_id = ?3 AND name = ?4",
                    params![new_scope_json, now, project_id, tname],
                )?;
            }
        }

        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        for (a, b, kind, reason) in affected_decs {
            tx.execute(
                "INSERT INTO review_history(project_id,revision,action,a,b,kind,reason,created_at)
                 VALUES(?1,?2,'batch_unlinked',?3,?4,?5,?6,?7)",
                params![project_id, new_rev, a, b, kind, reason, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // 2. 项目隔离的派生缓存（证明隔离与清理）
    // -------------------------------------------------------------------------

    pub fn put_project_cache(
        &mut self,
        project_id: &str,
        cache_key: &str,
        payload: &str,
    ) -> Res<()> {
        ensure_project_exists(&self.0, project_id)?;
        let rev = self.project_revision(project_id)?;
        self.0.execute(
            "INSERT OR REPLACE INTO project_cache(project_id,cache_key,revision,payload,updated_at)
             VALUES(?1,?2,?3,?4,?5)",
            params![project_id, cache_key, rev, payload, now_utc_string()],
        )?;
        Ok(())
    }

    pub fn get_project_cache(&self, project_id: &str, cache_key: &str) -> Res<Option<String>> {
        ensure_project_exists(&self.0, project_id)?;
        Ok(self
            .0
            .query_row(
                "SELECT payload FROM project_cache WHERE project_id = ?1 AND cache_key = ?2",
                params![project_id, cache_key],
                |r| r.get(0),
            )
            .optional()?)
    }

    // -------------------------------------------------------------------------
    // 3. 四级人员库（principals -> accounts -> account_cards -> obs）
    // -------------------------------------------------------------------------

    /// 登记人员/机构：
    /// - 完整证件号仅加密保存于 SQLCipher `principals.id_number_raw`；
    /// - 若本项目内已存在相同完整证件号，且未传 `confirm_merge_principal_id = Some(existing.id)`，
    ///   绝不静默合并或重复建人，返回 `SameIdNumberRequiresConfirm` 要求人工确认；
    /// - 若仅姓名相同而无一致证件号，严禁自动合并，新建独立主体并返回 `CreatedWithSameNameWarning`。
    #[allow(clippy::too_many_arguments)]
    pub fn register_principal(
        &mut self,
        project_id: &str,
        name: &str,
        kind: &str,
        id_type: &str,
        id_number_raw: &str,
        phone_masked: &str,
        notes: &str,
        confirm_merge_principal_id: Option<&str>,
        expected_rev: Option<i64>,
    ) -> Res<IdentityMatchHint> {
        let name = name.trim();
        if name.is_empty() {
            return Err("人员/机构名称不能为空".into());
        }
        let kind_norm = match kind.trim() {
            "org" | "机构" => "org",
            "person" | "自然人" | "" => "person",
            other => return Err(format!("不支持的主体类型：{other}（应为 person 或 org）").into()),
        };
        let raw_id = id_number_raw.trim();
        let id_type_clean = id_type.trim();
        if !raw_id.is_empty() {
            validate_complete_id_number(kind_norm, id_type_clean, raw_id)?;
        }
        let masked_id = mask_id_number(raw_id);

        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        if let Some(exp) = expected_rev {
            let actual: i64 =
                tx.query_row("SELECT revision FROM info LIMIT 1", [], |r| r.get(0))?;
            if actual != exp {
                return Err(format!(
                    "跨进程修订冲突：预期修订 {exp}，当前修订 {actual}，未登记人员"
                )
                .into());
            }
        }

        // 1. 同项目精确证件号匹配（仅在 SQLCipher 加密库内部比对，公开结构永不暴露原证件号）
        if !raw_id.is_empty() {
            let existing: Option<PrincipalRecord> = tx
                .query_row(
                    "SELECT id, project_id, name, kind, id_type, id_number_masked,
                            CASE WHEN id_number_raw != '' THEN 1 ELSE 0 END,
                            phone_masked, notes,
                            identity_status, identity_basis, identity_verified_at,
                            identity_revoked_at, identity_revoke_reason, created_at
                     FROM principals
                     WHERE project_id = ?1 AND id_number_raw = ?2
                     LIMIT 1",
                    params![project_id, raw_id],
                    |r| {
                        Ok(PrincipalRecord {
                            id: r.get(0)?,
                            project_id: r.get(1)?,
                            name: r.get(2)?,
                            kind: r.get(3)?,
                            id_type: r.get(4)?,
                            id_number_masked: r.get(5)?,
                            has_id_number: r.get::<_, i64>(6)? != 0,
                            phone_masked: r.get(7)?,
                            notes: r.get(8)?,
                            identity_status: r.get(9)?,
                            identity_basis: r.get(10)?,
                            identity_verified_at: r.get(11)?,
                            identity_revoked_at: r.get(12)?,
                            identity_revoke_reason: r.get(13)?,
                            created_at: r.get(14)?,
                        })
                    },
                )
                .optional()?;

            if let Some(ex) = existing {
                if ex.kind != kind_norm {
                    return Err(format!(
                        "主体类别冲突：同证件号已登记主体「{}」为 {}，与本次 {} 冲突，禁止归并",
                        ex.name, ex.kind, kind_norm
                    )
                    .into());
                }
                if !ex.id_type.trim().is_empty()
                    && !id_type_clean.is_empty()
                    && ex.id_type.trim() != id_type_clean
                {
                    return Err(format!(
                        "证件类型冲突：同证件号已登记为「{}」，与本次「{}」冲突，禁止归并",
                        ex.id_type, id_type_clean
                    )
                    .into());
                }
                if confirm_merge_principal_id != Some(ex.id.as_str()) {
                    let prompt = format!(
                        "检测到同证件号（{} {}）已登记人员「{}」（ID: {}），请人工确认是否归入该已有人员，绝不静默合并。",
                        if id_type.trim().is_empty() {
                            &ex.id_type
                        } else {
                            id_type.trim()
                        },
                        masked_id,
                        ex.name,
                        ex.id
                    );
                    return Ok(IdentityMatchHint::SameIdNumberRequiresConfirm {
                        existing: ex,
                        incoming_name: name.to_owned(),
                        id_type: id_type.trim().to_owned(),
                        id_number_masked: masked_id,
                        prompt,
                    });
                }
                // 人工已显式确认归并到已有主体：仅补充备注/脱敏手机号，不新建重复人
                if !notes.trim().is_empty() || !phone_masked.trim().is_empty() {
                    let new_notes = if notes.trim().is_empty() {
                        ex.notes.clone()
                    } else if ex.notes.is_empty() {
                        notes.trim().to_owned()
                    } else {
                        format!("{}；{}", ex.notes, notes.trim())
                    };
                    let new_phone = if ex.phone_masked.is_empty() {
                        phone_masked.trim().to_owned()
                    } else {
                        ex.phone_masked.clone()
                    };
                    tx.execute(
                        "UPDATE principals SET phone_masked = ?1, notes = ?2
                         WHERE project_id = ?3 AND id = ?4",
                        params![new_phone, new_notes, project_id, ex.id],
                    )?;
                    bump_revision_checked(&tx, expected_rev)?;
                    bump_project_revision(&tx, project_id)?;
                    tx.commit()?;
                    return Ok(IdentityMatchHint::MergedConfirmed(PrincipalRecord {
                        phone_masked: new_phone,
                        notes: new_notes,
                        ..ex
                    }));
                }
                return Ok(IdentityMatchHint::MergedConfirmed(ex));
            }
        }

        // 2. 检查是否存在同名人员（严禁自动合并，新建独立记录并给出明确警告）
        let same_name_ids: Vec<String> = {
            let mut q = tx.prepare(
                "SELECT id FROM principals WHERE project_id = ?1 AND name = ?2 ORDER BY rowid ASC",
            )?;
            let rows = q.query_map(params![project_id, name], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        let pid = gen_uid(&tx, "prin")?;
        let now = now_utc_string();
        tx.execute(
            "INSERT INTO principals(
                id,project_id,name,kind,id_type,id_number_raw,id_number_masked,
                phone_masked,notes,created_at
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                pid,
                project_id,
                name,
                kind_norm,
                id_type.trim(),
                raw_id,
                masked_id,
                phone_masked.trim(),
                notes.trim(),
                now
            ],
        )?;
        bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        tx.commit()?;

        let rec = PrincipalRecord {
            id: pid,
            project_id: project_id.to_owned(),
            name: name.to_owned(),
            kind: kind_norm.to_owned(),
            id_type: id_type.trim().to_owned(),
            id_number_masked: masked_id,
            has_id_number: !raw_id.is_empty(),
            phone_masked: phone_masked.trim().to_owned(),
            notes: notes.trim().to_owned(),
            identity_status: "unverified".into(),
            identity_basis: String::new(),
            identity_verified_at: String::new(),
            identity_revoked_at: String::new(),
            identity_revoke_reason: String::new(),
            created_at: now,
        };

        if !same_name_ids.is_empty() {
            let warning = format!(
                "项目内已存在 {} 位同名人员「{name}」（{}），因无一致证件号按审计红线严禁自动合并，已新建独立人员 {}。",
                same_name_ids.len(),
                same_name_ids.join("、"),
                rec.id
            );
            Ok(IdentityMatchHint::CreatedWithSameNameWarning {
                created: rec,
                existing_same_name_ids: same_name_ids,
                warning,
            })
        } else {
            Ok(IdentityMatchHint::Created(rec))
        }
    }

    /// 登记银行账户（支持仅给卡号时 `master_account = None`，以卡号作 `ledger_key`，不篡改 `obs`）。
    #[allow(clippy::too_many_arguments)]
    pub fn register_account(
        &mut self,
        project_id: &str,
        ledger_key: &str,
        bank_name: &str,
        account_name: &str,
        master_account: Option<&str>,
        principal_id: Option<&str>,
        source_basis: &str,
        confirmed: bool,
        expected_rev: Option<i64>,
    ) -> Res<AccountRecord> {
        let ledger_key = ledger_key.trim();
        if ledger_key.is_empty() {
            return Err("账簿标识（主账号或卡号）不能为空".into());
        }
        let master_opt = master_account
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let prin_opt = principal_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        if let Some(ref pid) = prin_opt {
            let ok: i64 = tx.query_row(
                "SELECT count(*) FROM principals WHERE project_id = ?1 AND id = ?2",
                params![project_id, pid],
                |r| r.get(0),
            )?;
            if ok == 0 {
                return Err(format!("人员「{pid}」不存在于项目「{project_id}」中").into());
            }
        }

        let existing_acct: Option<(String, Option<String>, String)> = tx
            .query_row(
                "SELECT id, principal_id, identity_status FROM accounts WHERE project_id = ?1 AND ledger_key = ?2",
                params![project_id, ledger_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let now = now_utc_string();
        let acct_id = if let Some((eid, cur_pid, cur_id_status)) = existing_acct {
            if cur_id_status == "verified" {
                if let Some(ref target_pid) = prin_opt {
                    if cur_pid.as_deref() != Some(target_pid.as_str()) {
                        return Err(format!(
                            "该账户已核实归属其他主体（{}），禁止直接换绑绕过撤销流程，请先撤销原账户归属",
                            cur_pid.as_deref().unwrap_or("")
                        )
                        .into());
                    }
                }
            }
            tx.execute(
                "UPDATE accounts
                 SET principal_id = COALESCE(?1, principal_id),
                     master_account = COALESCE(?2, master_account),
                     bank_name = CASE WHEN ?3 != '' THEN ?3 ELSE bank_name END,
                     account_name = CASE WHEN ?4 != '' THEN ?4 ELSE account_name END,
                     source_basis = CASE WHEN ?5 != '' THEN ?5 ELSE source_basis END,
                     confirmed = CASE WHEN ?6 != 0 THEN 1 ELSE confirmed END
                 WHERE project_id = ?7 AND id = ?8",
                params![
                    prin_opt,
                    master_opt,
                    bank_name.trim(),
                    account_name.trim(),
                    source_basis.trim(),
                    i64::from(confirmed),
                    project_id,
                    eid
                ],
            )?;
            eid
        } else {
            let aid = gen_uid(&tx, "acct")?;
            tx.execute(
                "INSERT INTO accounts(
                    id,project_id,principal_id,ledger_key,master_account,bank_name,
                    account_name,currency,source_basis,confirmed,created_at
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,'CNY',?8,?9,?10)",
                params![
                    aid,
                    project_id,
                    prin_opt,
                    ledger_key,
                    master_opt,
                    bank_name.trim(),
                    account_name.trim(),
                    source_basis.trim(),
                    i64::from(confirmed),
                    now
                ],
            )?;
            aid
        };

        clear_project_cache(&tx, project_id)?;
        bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        tx.commit()?;

        self.accounts_in_project(project_id)?
            .into_iter()
            .find(|a| a.id == acct_id)
            .ok_or_else(|| "读取刚登记的账户失败".into())
    }

    /// 导入原表开户页/抬头预检时在当前项目内按证件号与户名进行主体比对（严格隔离当前项目，返回脱敏提示，绝不自动合并）。
    pub fn check_import_identity_in_project(
        &self,
        project_id: &str,
        owner_name: &str,
        id_type: &str,
        id_number_raw: Option<&str>,
    ) -> Res<ImportIdentityCheck> {
        ensure_project_exists(&self.0, project_id)?;
        if let Some(raw_id) = id_number_raw.map(str::trim).filter(|s| !s.is_empty()) {
            // 掩码或明显残缺证件号严禁用于同证匹配提示
            if validate_complete_id_number("", id_type.trim(), raw_id).is_ok() {
                let existing: Option<PrincipalRecord> = self
                    .0
                    .query_row(
                        "SELECT id, project_id, name, kind, id_type, id_number_masked,
                                CASE WHEN id_number_raw != '' THEN 1 ELSE 0 END,
                                phone_masked, notes,
                                identity_status, identity_basis, identity_verified_at,
                                identity_revoked_at, identity_revoke_reason, created_at
                         FROM principals
                         WHERE project_id = ?1 AND id_number_raw = ?2
                         LIMIT 1",
                        params![project_id, raw_id],
                        |r| {
                            Ok(PrincipalRecord {
                                id: r.get(0)?,
                                project_id: r.get(1)?,
                                name: r.get(2)?,
                                kind: r.get(3)?,
                                id_type: r.get(4)?,
                                id_number_masked: r.get(5)?,
                                has_id_number: r.get::<_, i64>(6)? != 0,
                                phone_masked: r.get(7)?,
                                notes: r.get(8)?,
                                identity_status: r.get(9)?,
                                identity_basis: r.get(10)?,
                                identity_verified_at: r.get(11)?,
                                identity_revoked_at: r.get(12)?,
                                identity_revoke_reason: r.get(13)?,
                                created_at: r.get(14)?,
                            })
                        },
                    )
                    .optional()?;
                if let Some(ex) = existing {
                    let inc_idt = id_type.trim();
                    let ex_idt = ex.id_type.trim();
                    let id_type_conflict =
                        !inc_idt.is_empty() && !ex_idt.is_empty() && inc_idt != ex_idt;
                    let kind_conflict = validate_complete_id_number(
                        &ex.kind,
                        if inc_idt.is_empty() { ex_idt } else { inc_idt },
                        raw_id,
                    )
                    .is_err();
                    if id_type_conflict || kind_conflict {
                        return Err(format!(
                            "开户页证件类型或主体类别与已有主体「{}」（{} · {}）冲突，禁止归并",
                            ex.name, ex.kind, ex.id_type
                        )
                        .into());
                    }
                    let masked = mask_id_number(raw_id);
                    let idt = if inc_idt.is_empty() {
                        ex.id_type.clone()
                    } else {
                        inc_idt.to_owned()
                    };
                    let prompt = format!(
                        "【开户页同证件强提示】原表开户页证件号（{idt} {masked}）与当前项目已有主体「{}」（ID: {}）一致。\n\
                         请由人工显式选择「确认写入并归入已有主体」或「确认写入(拒绝归并)」，系统绝不自动合并！",
                        ex.name, ex.id
                    );
                    return Ok(ImportIdentityCheck::SameIdNumberMatch {
                        existing: ex,
                        incoming_name: owner_name.trim().to_owned(),
                        id_type: idt,
                        id_number_masked: masked,
                        prompt,
                    });
                }
            }
        }
        let name = owner_name.trim();
        if !name.is_empty() {
            let mut q = self.0.prepare(
                "SELECT id FROM principals WHERE project_id = ?1 AND name = ?2 ORDER BY rowid ASC",
            )?;
            let ids: Vec<String> = q
                .query_map(params![project_id, name], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if !ids.is_empty() {
                let warning = format!(
                    "【同名不自动合并提示】当前项目已有 {} 位同名主体「{name}」（{}），因无一致证件号按审计红线严禁自动合并，导入后将保持独立账簿。",
                    ids.len(),
                    ids.join("、")
                );
                return Ok(ImportIdentityCheck::SameNameOnlyWarning {
                    existing_ids: ids,
                    incoming_name: name.to_owned(),
                    warning,
                });
            }
        }
        Ok(ImportIdentityCheck::None)
    }

    /// 人工确认将账户挂接到指定人员/机构。
    pub fn link_account_to_principal(
        &mut self,
        project_id: &str,
        account_id: &str,
        principal_id: &str,
        source_basis: &str,
        expected_rev: Option<i64>,
    ) -> Res<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        let p_ok: i64 = tx.query_row(
            "SELECT count(*) FROM principals WHERE project_id = ?1 AND id = ?2",
            params![project_id, principal_id],
            |r| r.get(0),
        )?;
        if p_ok == 0 {
            return Err(format!("人员「{principal_id}」不存在于项目「{project_id}」中").into());
        }
        let (cur_pid, cur_id_status): (Option<String>, String) = tx
            .query_row(
                "SELECT principal_id, identity_status FROM accounts WHERE project_id = ?1 AND id = ?2",
                params![project_id, account_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| format!("账户「{account_id}」不存在于项目「{project_id}」中"))?;
        if cur_id_status == "verified" && cur_pid.as_deref() != Some(principal_id) {
            return Err(format!(
                "账户「{account_id}」已核实归属主体「{}」，禁止直接换绑至另一主体绕过撤销流程，请先撤销原账户归属",
                cur_pid.as_deref().unwrap_or("")
            )
            .into());
        }
        tx.execute(
            "UPDATE accounts
             SET principal_id = ?1,
                 confirmed = 1,
                 source_basis = CASE WHEN ?2 != '' THEN ?2 ELSE source_basis END
             WHERE project_id = ?3 AND id = ?4",
            params![principal_id, source_basis.trim(), project_id, account_id],
        )?;
        clear_project_cache(&tx, project_id)?;
        bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        tx.commit()?;
        Ok(())
    }

    /// 撤销「人员/机构 ↔ 账户」归属关系：保留账户与原行 `obs` 不变，清缓存并写入 `review_history` 审计留痕。
    pub fn unlink_account_from_principal(
        &mut self,
        project_id: &str,
        account_id: &str,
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
                    "跨进程修订冲突：预期修订 {exp}，当前修订 {actual}，未撤销人员-账户关系"
                )
                .into());
            }
        }
        let prev_principal: Option<String> = tx
            .query_row(
                "SELECT principal_id FROM accounts WHERE project_id = ?1 AND id = ?2",
                params![project_id, account_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| format!("账户「{account_id}」不存在于项目「{project_id}」中"))?;
        let Some(old_pid) = prev_principal else {
            return Err(format!("账户「{account_id}」当前未关联任何人员/机构，无需撤销").into());
        };
        tx.execute(
            "UPDATE accounts
             SET principal_id = NULL,
                 identity_status = CASE WHEN identity_status = 'verified' THEN 'revoked' ELSE identity_status END,
                 identity_revoked_at = CASE WHEN identity_status = 'verified' THEN ?3 ELSE identity_revoked_at END,
                 identity_revoke_reason = CASE WHEN identity_status = 'verified' THEN ?4 ELSE identity_revoke_reason END
             WHERE project_id = ?1 AND id = ?2",
            params![project_id, account_id, now_utc_string(), reason.trim()],
        )?;
        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        append_identity_history(
            &tx,
            project_id,
            new_rev,
            "account",
            account_id,
            "unlink_account",
            reason,
            &format!("解除与主体 {old_pid} 的关联"),
        )?;
        clear_project_cache(&tx, project_id)?;
        mark_project_tasks_needs_refresh(
            &tx,
            project_id,
            None,
            "已撤销人员-账户归属关系，主体聚合视图已更新",
        )?;
        tx.execute(
            "INSERT INTO review_history(project_id,revision,action,a,b,kind,reason,created_at)
             VALUES(?1,?2,'unlink_principal_account',?3,?4,'identity',?5,?6)",
            params![
                project_id,
                new_rev,
                account_id,
                old_pid,
                reason.trim(),
                now_utc_string()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// P4.6 独立身份核实（人员/机构）：
    /// - 必须在加密库内核对完整证件类型与完整证件号及来源依据；
    /// - 缺证件号或无依据拒绝核实；若与同项目另一主体证件号冲突，严格拦截禁止归并；
    /// - 若本主体已有不同证件号，严禁静默覆盖（证件冲突拦截）；
    /// - 写入 `identity_history` 审计留痕，原始流水零篡改。
    #[allow(clippy::too_many_arguments)]
    pub fn verify_principal_identity(
        &mut self,
        project_id: &str,
        principal_id: &str,
        id_type: &str,
        id_number_raw: Option<&str>,
        basis: &str,
        expected_rev: Option<i64>,
    ) -> Res<PrincipalRecord> {
        let basis = basis.trim();
        if basis.is_empty() {
            return Err("人工核实主体身份必须填写核实来源依据（如开户资料/证件底档）".into());
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        let (existing_id_type, existing_id_raw, pname, pkind): (String, String, String, String) = tx
            .query_row(
                "SELECT id_type, id_number_raw, name, kind FROM principals WHERE project_id = ?1 AND id = ?2",
                params![project_id, principal_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or_else(|| format!("主体「{principal_id}」不存在于项目「{project_id}」中"))?;

        let supplied_type = id_type.trim();
        if !existing_id_type.trim().is_empty()
            && !supplied_type.is_empty()
            && existing_id_type.trim() != supplied_type
        {
            return Err(format!(
                "证件类型冲突：该主体已登记证件类型为「{}」，与待核「{}」不一致，禁止静默覆盖",
                existing_id_type, supplied_type
            )
            .into());
        }

        let supplied_raw = id_number_raw.map(str::trim).filter(|s| !s.is_empty());
        let final_raw = match (existing_id_raw.trim().is_empty(), supplied_raw) {
            (false, Some(new_raw)) if new_raw != existing_id_raw.trim() => {
                return Err(
                    "证件号冲突：待核证件号与该主体已登记证件号不一致，禁止静默覆盖或归并".into(),
                );
            }
            (false, _) => existing_id_raw.trim().to_owned(),
            (true, Some(new_raw)) => new_raw.to_owned(),
            (true, None) => {
                return Err(
                    "缺少完整证件号：仅凭流水或姓名无法完成主体身份核实，请先补录完整证件号".into(),
                );
            }
        };
        let final_type = if !supplied_type.is_empty() {
            supplied_type.to_owned()
        } else if !existing_id_type.trim().is_empty() {
            existing_id_type.trim().to_owned()
        } else {
            return Err("请填写证件类型（如身份证/统一社会信用代码）".into());
        };

        // 严格拒绝掩码/残缺证件号及主体类别与证件类型冲突
        validate_complete_id_number(&pkind, &final_type, &final_raw)?;

        // 同项目不同主体证件号冲突校验
        let conflict: Option<(String, String)> = tx
            .query_row(
                "SELECT id, name FROM principals WHERE project_id = ?1 AND id_number_raw = ?2 AND id != ?3 LIMIT 1",
                params![project_id, final_raw, principal_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((cid, cname)) = conflict {
            return Err(format!(
                "证件号冲突：本项目已有另一主体「{cname}」({cid})登记相同证件号，禁止重复建档或自动归并"
            )
            .into());
        }

        let masked = mask_id_number(&final_raw);
        let now = now_utc_string();
        tx.execute(
            "UPDATE principals
             SET id_type = ?1,
                 id_number_raw = ?2,
                 id_number_masked = ?3,
                 identity_status = 'verified',
                 identity_basis = ?4,
                 identity_verified_at = ?5,
                 identity_revoked_at = '',
                 identity_revoke_reason = ''
             WHERE project_id = ?6 AND id = ?7",
            params![
                final_type,
                final_raw,
                masked,
                basis,
                now,
                project_id,
                principal_id
            ],
        )?;
        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        clear_project_cache(&tx, project_id)?;
        append_identity_history(
            &tx,
            project_id,
            new_rev,
            "principal",
            principal_id,
            "verify_principal",
            basis,
            &format!("已核实主体「{pname}」（{final_type} {masked}）"),
        )?;
        mark_project_tasks_needs_refresh(
            &tx,
            project_id,
            None,
            &format!("主体「{pname}」已完成身份核实，请重算受影响视图与任务"),
        )?;
        tx.commit()?;

        self.principals_in_project(project_id)?
            .into_iter()
            .find(|p| p.id == principal_id)
            .ok_or_else(|| "读取刚核实的主体失败".into())
    }

    /// P4.6 撤销主体身份核实：
    /// - 立即将主体及名下已核账户转为 `revoked`，禁止继续按主体折叠；
    /// - 挂起依赖该主体跨卡归属的人工判断（`status = 'suspended'`）并记录理由与留痕；
    /// - 原始观察行 `obs` 丝毫不变。
    pub fn revoke_principal_identity(
        &mut self,
        project_id: &str,
        principal_id: &str,
        reason: &str,
        expected_rev: Option<i64>,
    ) -> Res<usize> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err("撤销主体身份核实必须填写撤销理由".into());
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        let pname: String = tx
            .query_row(
                "SELECT name FROM principals WHERE project_id = ?1 AND id = ?2",
                params![project_id, principal_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| format!("主体「{principal_id}」不存在于项目「{project_id}」中"))?;

        let now = now_utc_string();
        tx.execute(
            "UPDATE principals
             SET identity_status = 'revoked',
                 identity_revoked_at = ?1,
                 identity_revoke_reason = ?2
             WHERE project_id = ?3 AND id = ?4",
            params![now, reason, project_id, principal_id],
        )?;

        let mut affected_keys = BTreeSet::new();
        {
            let mut q = tx.prepare(
                "SELECT id, ledger_key, master_account FROM accounts
                 WHERE project_id = ?1 AND principal_id = ?2",
            )?;
            let accts: Vec<(String, String, Option<String>)> = q
                .query_map(params![project_id, principal_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (aid, lk, ma) in accts {
                affected_keys.insert(lk);
                if let Some(m) = ma {
                    affected_keys.insert(m);
                }
                let mut qc = tx.prepare(
                    "SELECT card_no FROM account_cards WHERE project_id = ?1 AND account_id = ?2",
                )?;
                for cn in qc
                    .query_map(params![project_id, aid], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                {
                    affected_keys.insert(cn);
                }
            }
        }

        tx.execute(
            "UPDATE accounts
             SET identity_status = 'revoked',
                 identity_revoked_at = ?1,
                 identity_revoke_reason = ?2
             WHERE project_id = ?3 AND principal_id = ?4",
            params![
                now,
                format!("持有人身份已撤销：{reason}"),
                project_id,
                principal_id
            ],
        )?;

        let suspended = suspend_decisions_touching_keys(
            &tx,
            project_id,
            &affected_keys,
            &format!("主体「{pname}」身份核实已撤销（{reason}），相关判断已挂起复核"),
        )?;
        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        clear_project_cache(&tx, project_id)?;
        append_identity_history(
            &tx,
            project_id,
            new_rev,
            "principal",
            principal_id,
            "revoke_principal",
            reason,
            &format!("已撤销主体「{pname}」身份核实，挂起 {suspended} 条相关判断"),
        )?;
        mark_project_tasks_needs_refresh(
            &tx,
            project_id,
            None,
            &format!("已撤销主体「{pname}」身份核实，请复核相关任务与挂起判断"),
        )?;
        tx.commit()?;
        Ok(suspended)
    }

    /// P4.6 独立核实「账户 ↔ 已核主体」归属：
    /// - 要求目标主体已通过 `verify_principal_identity`（具备已核完整证件号与来源依据）；
    /// - 要求填写逐账户归属来源依据（如银行开户资料/查询回单）；
    /// - 核实后该账户方可在主体视图中按交易日折叠，原始流水不变。
    pub fn verify_account_identity(
        &mut self,
        project_id: &str,
        account_id: &str,
        principal_id: &str,
        basis: &str,
        expected_rev: Option<i64>,
    ) -> Res<AccountRecord> {
        let basis = basis.trim();
        if basis.is_empty() {
            return Err("核实账户归属必须填写逐账户归属依据（如开户回单/银行证明）".into());
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        let (pname, pstatus, pid_type, pid_raw): (String, String, String, String) = tx
            .query_row(
                "SELECT name, identity_status, id_type, id_number_raw
                 FROM principals WHERE project_id = ?1 AND id = ?2",
                params![project_id, principal_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or_else(|| format!("主体「{principal_id}」不存在于项目「{project_id}」中"))?;

        if pstatus != "verified" || pid_type.trim().is_empty() || pid_raw.trim().is_empty() {
            return Err(format!(
                "主体「{pname}」尚未完成证件身份核实（仅取得流水或户名不能替代证件核验），请先核实主体证件后再确认账户归属"
            )
            .into());
        }

        let (ledger_key, cur_pid, cur_id_status): (String, Option<String>, String) = tx
            .query_row(
                "SELECT ledger_key, principal_id, identity_status FROM accounts WHERE project_id = ?1 AND id = ?2",
                params![project_id, account_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or_else(|| format!("账户「{account_id}」不存在于项目「{project_id}」中"))?;

        if cur_id_status == "verified" && cur_pid.as_deref() != Some(principal_id) {
            return Err(format!(
                "账户 {ledger_key} 已核实归属其他主体（{}），禁止直接换绑至「{pname}」绕过撤销流程！请先撤销原归属留痕后再重新核实",
                cur_pid.as_deref().unwrap_or("")
            )
            .into());
        }

        let now = now_utc_string();
        tx.execute(
            "UPDATE accounts
             SET principal_id = ?1,
                 confirmed = 1,
                 source_basis = CASE WHEN source_basis = '' THEN ?2 ELSE source_basis END,
                 identity_status = 'verified',
                 identity_basis = ?2,
                 identity_verified_at = ?3,
                 identity_revoked_at = '',
                 identity_revoke_reason = ''
             WHERE project_id = ?4 AND id = ?5",
            params![principal_id, basis, now, project_id, account_id],
        )?;
        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        clear_project_cache(&tx, project_id)?;
        append_identity_history(
            &tx,
            project_id,
            new_rev,
            "account",
            account_id,
            "verify_account",
            basis,
            &format!("确认账户 {ledger_key} 归属于已核主体「{pname}」"),
        )?;
        mark_project_tasks_needs_refresh(
            &tx,
            project_id,
            None,
            &format!("账户 {ledger_key} 已核实归属主体「{pname}」，可按主体视图重算"),
        )?;
        tx.commit()?;

        self.accounts_in_project(project_id)?
            .into_iter()
            .find(|a| a.id == account_id)
            .ok_or_else(|| "读取刚核实的账户失败".into())
    }

    /// P4.6 撤销账户归属核实：恢复账户分列、挂起受影响的人工判断并写入身份留痕，原始流水不变。
    pub fn revoke_account_identity(
        &mut self,
        project_id: &str,
        account_id: &str,
        reason: &str,
        expected_rev: Option<i64>,
    ) -> Res<usize> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err("撤销账户归属必须填写撤销理由".into());
        }
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        let (ledger_key, master_account): (String, Option<String>) = tx
            .query_row(
                "SELECT ledger_key, master_account FROM accounts WHERE project_id = ?1 AND id = ?2",
                params![project_id, account_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| format!("账户「{account_id}」不存在于项目「{project_id}」中"))?;

        let mut affected_keys = BTreeSet::new();
        affected_keys.insert(ledger_key.clone());
        if let Some(m) = master_account {
            affected_keys.insert(m);
        }
        {
            let mut qc = tx.prepare(
                "SELECT card_no FROM account_cards WHERE project_id = ?1 AND account_id = ?2",
            )?;
            for cn in qc
                .query_map(params![project_id, account_id], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
            {
                affected_keys.insert(cn);
            }
        }

        let now = now_utc_string();
        tx.execute(
            "UPDATE accounts
             SET principal_id = NULL,
                 identity_status = 'revoked',
                 identity_revoked_at = ?1,
                 identity_revoke_reason = ?2
             WHERE project_id = ?3 AND id = ?4",
            params![now, reason, project_id, account_id],
        )?;
        let suspended = suspend_decisions_touching_keys(
            &tx,
            project_id,
            &affected_keys,
            &format!("账户 {ledger_key} 归属核实已撤销（{reason}），相关判断已挂起复核"),
        )?;
        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        clear_project_cache(&tx, project_id)?;
        append_identity_history(
            &tx,
            project_id,
            new_rev,
            "account",
            account_id,
            "revoke_account",
            reason,
            &format!("已撤销账户 {ledger_key} 归属核实（恢复分列），挂起 {suspended} 条判断"),
        )?;
        mark_project_tasks_needs_refresh(
            &tx,
            project_id,
            None,
            &format!("账户 {ledger_key} 归属核实已撤销，已恢复账户分列"),
        )?;
        tx.commit()?;
        Ok(suspended)
    }

    pub fn identity_history_in_project(&self, project_id: &str) -> Res<Vec<IdentityHistoryEntry>> {
        ensure_project_exists(&self.0, project_id)?;
        let mut q = self.0.prepare(
            "SELECT seq, project_id, revision, target_kind, target_id, action, basis, detail, created_at
             FROM identity_history
             WHERE project_id = ?1
             ORDER BY seq ASC",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok(IdentityHistoryEntry {
                seq: r.get(0)?,
                project_id: r.get(1)?,
                revision: r.get(2)?,
                target_kind: r.get(3)?,
                target_id: r.get(4)?,
                action: r.get(5)?,
                basis: r.get(6)?,
                detail: r.get(7)?,
                created_at: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn suspended_decisions_in_project(
        &self,
        project_id: &str,
    ) -> Res<Vec<SuspendedDecisionRecord>> {
        ensure_project_exists(&self.0, project_id)?;
        let mut q = self.0.prepare(
            "SELECT project_id, a, b, kind, reason, suspended_reason
             FROM review_decisions
             WHERE project_id = ?1 AND status = 'suspended'
             ORDER BY rowid ASC",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok(SuspendedDecisionRecord {
                project_id: r.get(0)?,
                a: r.get(1)?,
                b: r.get(2)?,
                kind: r.get(3)?,
                reason: r.get(4)?,
                suspended_reason: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 仅卡号建账后续补全主账号（`backfill_master_account`）：
    /// - 更新 `accounts.master_account` 并把原 `ledger_key`（卡号）以已确认状态登记到 `account_cards`；
    /// - **绝对不修改任何 `obs` 原行**，无需重新导入，不断链，并立即支持跨卡/主账号候选召回！
    #[allow(clippy::too_many_arguments)]
    pub fn backfill_master_account(
        &mut self,
        project_id: &str,
        account_id: &str,
        master_account: &str,
        source_basis: &str,
        valid_from: &str,
        valid_to: &str,
        expected_rev: Option<i64>,
    ) -> Res<AccountRecord> {
        let master = master_account.trim();
        if master.is_empty() {
            return Err("补全的主账号不能为空".into());
        }
        let vf = validate_optional_date(valid_from, "卡有效起日")?;
        let vt = validate_optional_date(valid_to, "卡有效止日")?;
        if !vf.is_empty() && !vt.is_empty() && vf > vt {
            return Err("卡有效起日不能晚于有效止日".into());
        }

        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        let ledger_key: String = tx
            .query_row(
                "SELECT ledger_key FROM accounts WHERE project_id = ?1 AND id = ?2",
                params![project_id, account_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or("目标账户不存在于当前项目中")?;

        tx.execute(
            "UPDATE accounts
             SET master_account = ?1,
                 confirmed = 1,
                 source_basis = CASE WHEN ?2 != '' THEN ?2 ELSE source_basis END
             WHERE project_id = ?3 AND id = ?4",
            params![master, source_basis.trim(), project_id, account_id],
        )?;

        // 若原账簿标识（卡号）与补全的主账号不同，将其自动登记为该主账号下已确认的关联卡号
        if ledger_key != master {
            let now = now_utc_string();
            let existing_card: Option<String> = tx
                .query_row(
                    "SELECT id FROM account_cards
                     WHERE project_id = ?1 AND account_id = ?2 AND card_no = ?3",
                    params![project_id, account_id, ledger_key],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(cid) = existing_card {
                tx.execute(
                    "UPDATE account_cards
                     SET valid_from = ?1, valid_to = ?2, source_basis = ?3,
                         status = 'confirmed', confirmed_at = ?4, revoked_at = '', revoke_reason = ''
                     WHERE id = ?5",
                    params![vf, vt, source_basis.trim(), now, cid],
                )?;
            } else {
                let cid = gen_uid(&tx, "card")?;
                tx.execute(
                    "INSERT INTO account_cards(
                        id,project_id,account_id,card_no,valid_from,valid_to,
                        source_basis,status,confirmed_at,revoked_at,revoke_reason
                     ) VALUES(?1,?2,?3,?4,?5,?6,?7,'confirmed',?8,'','')",
                    params![
                        cid,
                        project_id,
                        account_id,
                        ledger_key,
                        vf,
                        vt,
                        source_basis.trim(),
                        now
                    ],
                )?;
            }
        }

        clear_project_cache(&tx, project_id)?;
        bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        tx.commit()?;

        self.accounts_in_project(project_id)?
            .into_iter()
            .find(|a| a.id == account_id)
            .ok_or_else(|| "读取补全后的账户失败".into())
    }

    /// 新增 1 账号 → N 卡号归属记录（默认 `status = 'pending'`，需经 `confirm_card` 人工确认后才参与跨卡召回）。
    #[allow(clippy::too_many_arguments)]
    pub fn bind_card(
        &mut self,
        project_id: &str,
        account_id: &str,
        card_no: &str,
        valid_from: &str,
        valid_to: &str,
        source_basis: &str,
        expected_rev: Option<i64>,
    ) -> Res<AccountCardRecord> {
        let card = card_no.trim();
        if card.is_empty() {
            return Err("关联卡号不能为空（空卡号账户级流水请通过无卡单筛查看）".into());
        }
        let vf = validate_optional_date(valid_from, "卡有效起日")?;
        let vt = validate_optional_date(valid_to, "卡有效止日")?;
        if !vf.is_empty() && !vt.is_empty() && vf > vt {
            return Err("卡有效起日不能晚于有效止日".into());
        }

        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        let acct_ok: i64 = tx.query_row(
            "SELECT count(*) FROM accounts WHERE project_id = ?1 AND id = ?2",
            params![project_id, account_id],
            |r| r.get(0),
        )?;
        if acct_ok == 0 {
            return Err(format!("账户「{account_id}」不存在于项目「{project_id}」中").into());
        }
        let cid = gen_uid(&tx, "card")?;
        tx.execute(
            "INSERT INTO account_cards(
                id,project_id,account_id,card_no,valid_from,valid_to,
                source_basis,status,confirmed_at,revoked_at,revoke_reason
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,'pending','','','')",
            params![
                cid,
                project_id,
                account_id,
                card,
                vf,
                vt,
                source_basis.trim()
            ],
        )
        .map_err(|e| format!("绑定卡号失败（可能已存在相同卡-账记录）：{e}"))?;
        bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        tx.commit()?;

        Ok(AccountCardRecord {
            id: cid,
            project_id: project_id.to_owned(),
            account_id: account_id.to_owned(),
            card_no: card.to_owned(),
            valid_from: vf,
            valid_to: vt,
            source_basis: source_basis.trim().to_owned(),
            status: "pending".into(),
            confirmed_at: String::new(),
            revoked_at: String::new(),
            revoke_reason: String::new(),
        })
    }

    /// 人工确认卡-账归属（同时将所属账户标为 `confirmed = 1`，立即启用有效期内跨卡/主账号候选召回）。
    pub fn confirm_card(
        &mut self,
        project_id: &str,
        card_id: &str,
        expected_rev: Option<i64>,
    ) -> Res<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        let acct_id: String = tx
            .query_row(
                "SELECT account_id FROM account_cards WHERE project_id = ?1 AND id = ?2",
                params![project_id, card_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or("目标卡号绑定不存在于当前项目中")?;
        let now = now_utc_string();
        tx.execute(
            "UPDATE account_cards
             SET status = 'confirmed', confirmed_at = ?1, revoked_at = '', revoke_reason = ''
             WHERE project_id = ?2 AND id = ?3",
            params![now, project_id, card_id],
        )?;
        tx.execute(
            "UPDATE accounts SET confirmed = 1 WHERE project_id = ?1 AND id = ?2",
            params![project_id, acct_id],
        )?;
        clear_project_cache(&tx, project_id)?;
        mark_project_tasks_needs_refresh(
            &tx,
            project_id,
            None,
            "已人工确认卡-账归属，可能召回新的跨卡镜像候选",
        )?;
        bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        tx.commit()?;
        Ok(())
    }

    /// 撤销卡-账归属：保留留痕记录（`status = 'revoked'`），立即停止该卡参与跨卡召回与折叠，不修改 `obs`。
    pub fn revoke_card(
        &mut self,
        project_id: &str,
        card_id: &str,
        reason: &str,
        expected_rev: Option<i64>,
    ) -> Res<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        let card_no: String = tx
            .query_row(
                "SELECT card_no FROM account_cards WHERE project_id = ?1 AND id = ?2",
                params![project_id, card_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or("目标卡号绑定不存在于当前项目中")?;
        let now = now_utc_string();
        tx.execute(
            "UPDATE account_cards
             SET status = 'revoked', revoked_at = ?1, revoke_reason = ?2
             WHERE project_id = ?3 AND id = ?4",
            params![now, reason.trim(), project_id, card_id],
        )?;
        let mut keys = BTreeSet::new();
        keys.insert(card_no.clone());
        let suspended = suspend_decisions_touching_keys(
            &tx,
            project_id,
            &keys,
            &format!(
                "卡号 {card_no} 归属已撤销（{}），相关跨卡判断已挂起复核",
                reason.trim()
            ),
        )?;
        clear_project_cache(&tx, project_id)?;
        mark_project_tasks_needs_refresh(
            &tx,
            project_id,
            None,
            "已撤销卡-账归属，相关跨卡候选召回已停用",
        )?;
        let new_rev = bump_revision_checked(&tx, expected_rev)?;
        bump_project_revision(&tx, project_id)?;
        append_identity_history(
            &tx,
            project_id,
            new_rev,
            "card",
            card_id,
            "revoke_card",
            reason,
            &format!("已撤销卡号 {card_no} 归属，挂起 {suspended} 条跨卡判断"),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn principals_in_project(&self, project_id: &str) -> Res<Vec<PrincipalRecord>> {
        ensure_project_exists(&self.0, project_id)?;
        let mut q = self.0.prepare(
            "SELECT id, project_id, name, kind, id_type, id_number_masked,
                    CASE WHEN id_number_raw != '' THEN 1 ELSE 0 END,
                    phone_masked, notes,
                    identity_status, identity_basis, identity_verified_at,
                    identity_revoked_at, identity_revoke_reason, created_at
             FROM principals
             WHERE project_id = ?1
             ORDER BY rowid ASC",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok(PrincipalRecord {
                id: r.get(0)?,
                project_id: r.get(1)?,
                name: r.get(2)?,
                kind: r.get(3)?,
                id_type: r.get(4)?,
                id_number_masked: r.get(5)?,
                has_id_number: r.get::<_, i64>(6)? != 0,
                phone_masked: r.get(7)?,
                notes: r.get(8)?,
                identity_status: r.get(9)?,
                identity_basis: r.get(10)?,
                identity_verified_at: r.get(11)?,
                identity_revoked_at: r.get(12)?,
                identity_revoke_reason: r.get(13)?,
                created_at: r.get(14)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn accounts_in_project(&self, project_id: &str) -> Res<Vec<AccountRecord>> {
        ensure_project_exists(&self.0, project_id)?;
        let mut q = self.0.prepare(
            "SELECT a.id, a.project_id, a.principal_id, a.ledger_key, a.master_account,
                    a.bank_name, a.account_name, a.currency, a.source_basis, a.confirmed,
                    a.identity_status, a.identity_basis, a.identity_verified_at,
                    a.identity_revoked_at, a.identity_revoke_reason, a.created_at,
                    (SELECT count(DISTINCT o.batch) FROM obs o
                     INNER JOIN project_batches pb ON pb.batch_hash = o.batch AND pb.project_id = a.project_id
                     WHERE o.owner = a.ledger_key OR (a.master_account IS NOT NULL AND o.owner = a.master_account)) AS b_cnt,
                    (SELECT count(*) FROM obs o
                     INNER JOIN project_batches pb ON pb.batch_hash = o.batch AND pb.project_id = a.project_id
                     WHERE o.owner = a.ledger_key OR (a.master_account IS NOT NULL AND o.owner = a.master_account)) AS r_cnt,
                    (SELECT count(*) FROM obs o
                     INNER JOIN project_batches pb ON pb.batch_hash = o.batch AND pb.project_id = a.project_id
                     WHERE (o.owner = a.ledger_key OR (a.master_account IS NOT NULL AND o.owner = a.master_account))
                       AND trim(o.self_card) = '') AS blank_cnt
             FROM accounts a
             WHERE a.project_id = ?1
             ORDER BY a.rowid ASC",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok(AccountRecord {
                id: r.get(0)?,
                project_id: r.get(1)?,
                principal_id: r.get(2)?,
                ledger_key: r.get(3)?,
                master_account: r.get(4)?,
                bank_name: r.get(5)?,
                account_name: r.get(6)?,
                currency: r.get(7)?,
                source_basis: r.get(8)?,
                confirmed: r.get::<_, i64>(9)? != 0,
                identity_status: r.get(10)?,
                identity_basis: r.get(11)?,
                identity_verified_at: r.get(12)?,
                identity_revoked_at: r.get(13)?,
                identity_revoke_reason: r.get(14)?,
                created_at: r.get(15)?,
                batch_count: r.get::<_, i64>(16)? as usize,
                row_count: r.get::<_, i64>(17)? as usize,
                blank_card_row_count: r.get::<_, i64>(18)? as usize,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn account_cards_in_project(&self, project_id: &str) -> Res<Vec<AccountCardRecord>> {
        ensure_project_exists(&self.0, project_id)?;
        let mut q = self.0.prepare(
            "SELECT id, project_id, account_id, card_no, valid_from, valid_to,
                    source_basis, status, confirmed_at, revoked_at, revoke_reason
             FROM account_cards
             WHERE project_id = ?1
             ORDER BY rowid ASC",
        )?;
        let rows = q.query_map([project_id], |r| {
            Ok(AccountCardRecord {
                id: r.get(0)?,
                project_id: r.get(1)?,
                account_id: r.get(2)?,
                card_no: r.get(3)?,
                valid_from: r.get(4)?,
                valid_to: r.get(5)?,
                source_basis: r.get(6)?,
                status: r.get(7)?,
                confirmed_at: r.get(8)?,
                revoked_at: r.get(9)?,
                revoke_reason: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 人员库聚合视图：按人员汇总跨行账户、关联卡号与各账户流水份数（如「张三 → 农行 1 份 + 建行 1 份」）。
    pub fn principal_aggregates_in_project(
        &self,
        project_id: &str,
    ) -> Res<Vec<PrincipalAggregate>> {
        let principals = self.principals_in_project(project_id)?;
        let accounts = self.accounts_in_project(project_id)?;
        let cards = self.account_cards_in_project(project_id)?;

        let mut out = Vec::with_capacity(principals.len());
        for p in principals {
            let p_accts: Vec<AccountRecord> = accounts
                .iter()
                .filter(|a| a.principal_id.as_deref() == Some(p.id.as_str()))
                .cloned()
                .collect();
            let acct_ids: BTreeSet<&str> = p_accts.iter().map(|a| a.id.as_str()).collect();
            let p_cards: Vec<AccountCardRecord> = cards
                .iter()
                .filter(|c| acct_ids.contains(c.account_id.as_str()))
                .cloned()
                .collect();
            let total_batches = p_accts.iter().map(|a| a.batch_count).sum();
            let total_rows = p_accts.iter().map(|a| a.row_count).sum();
            out.push(PrincipalAggregate {
                principal: p,
                accounts: p_accts,
                cards: p_cards,
                total_batches,
                total_rows,
            });
        }
        Ok(out)
    }

    /// 生成脱敏的人员库中文报告（绝不包含任何未脱敏证件号）。
    pub fn format_personnel_report(&self, project_id: &str) -> Res<String> {
        let aggs = self.principal_aggregates_in_project(project_id)?;
        let all_accts = self.accounts_in_project(project_id)?;
        let all_cards = self.account_cards_in_project(project_id)?;

        let mut s = format!(
            "【项目「{project_id}」人员库与人-账-卡四级档案】（证件号仅加密保存，界面/报告/日志全程脱敏）\n"
        );
        if aggs.is_empty() && all_accts.is_empty() {
            s.push_str("当前项目尚未登记人员或账户档案。\n");
            return Ok(s);
        }
        for agg in &aggs {
            let p = &agg.principal;
            let kind_zh = if p.kind == "org" {
                "机构"
            } else {
                "自然人"
            };
            let id_txt = if p.has_id_number {
                format!(
                    "{} {}",
                    if p.id_type.is_empty() {
                        "证件"
                    } else {
                        &p.id_type
                    },
                    p.id_number_masked
                )
            } else {
                "未登记证件".into()
            };
            s.push_str(&format!(
                "\n▶ {} [{} · {}] ({id_txt})  |  名下 {} 个账户 · 流水 {} 份 / {} 行\n",
                p.name,
                kind_zh,
                p.id,
                agg.accounts.len(),
                agg.total_batches,
                agg.total_rows
            ));
            for a in &agg.accounts {
                let bank = if a.bank_name.is_empty() {
                    "银行未填"
                } else {
                    &a.bank_name
                };
                let master_txt = match &a.master_account {
                    Some(m) if m != &a.ledger_key => {
                        format!("主账号={m} / 原卡账簿={}", a.ledger_key)
                    }
                    Some(m) => format!("主账号={m}"),
                    None => format!("仅卡号账簿={}（主账号待补）", a.ledger_key),
                };
                s.push_str(&format!(
                    "    - 账户 [{}] {bank} · {master_txt} · 流水 {} 份 ({} 行，其中空卡号账户级 {} 行) [{}]\n",
                    a.id,
                    a.batch_count,
                    a.row_count,
                    a.blank_card_row_count,
                    if a.confirmed { "已确认" } else { "待确认" }
                ));
                for c in agg.cards.iter().filter(|c| c.account_id == a.id) {
                    let span = match (c.valid_from.is_empty(), c.valid_to.is_empty()) {
                        (true, true) => "长期".into(),
                        (false, true) => format!("{}起", c.valid_from),
                        (true, false) => format!("至{}", c.valid_to),
                        (false, false) => format!("{}~{}", c.valid_from, c.valid_to),
                    };
                    s.push_str(&format!(
                        "        · 卡 [{}] {}  有效期:{span}  状态:{}  依据:{}\n",
                        c.id, c.card_no, c.status, c.source_basis
                    ));
                }
            }
        }
        let unlinked: Vec<&AccountRecord> = all_accts
            .iter()
            .filter(|a| a.principal_id.is_none())
            .collect();
        if !unlinked.is_empty() {
            s.push_str(&format!(
                "\n▶ 尚未归属人员的独立账户（{} 个）：\n",
                unlinked.len()
            ));
            for a in unlinked {
                s.push_str(&format!(
                    "    - [{}] {} 账簿={} 主账号={:?} 流水 {} 份 ({} 行，空卡 {} 行)\n",
                    a.id,
                    a.bank_name,
                    a.ledger_key,
                    a.master_account,
                    a.batch_count,
                    a.row_count,
                    a.blank_card_row_count
                ));
                for c in all_cards.iter().filter(|c| c.account_id == a.id) {
                    s.push_str(&format!(
                        "        · 卡 [{}] {} 状态:{} 有效期:{}~{}\n",
                        c.id, c.card_no, c.status, c.valid_from, c.valid_to
                    ));
                }
            }
        }
        Ok(s)
    }

    // -------------------------------------------------------------------------
    // 4. SQL 隔离的项目级查询与任务固定范围 / 影响提示 / 真实差异 / 单任务画布
    // -------------------------------------------------------------------------

    pub fn rows_in_project(&self, project_id: &str) -> Res<Vec<Row>> {
        ensure_project_exists(&self.0, project_id)?;
        read_rows_for_project(&self.0, project_id)
    }

    pub fn rows_in_project_filtered(
        &self,
        project_id: &str,
        card_filter: &CardFilter,
    ) -> Res<Vec<Row>> {
        ensure_project_exists(&self.0, project_id)?;
        read_rows_for_project_filtered(&self.0, project_id, card_filter)
    }

    pub fn identity_context_in_project(&self, project_id: &str) -> Res<IdentityContext> {
        ensure_project_exists(&self.0, project_id)?;
        read_identity_context_for_project(&self.0, project_id)
    }

    pub fn save_task_in_project(
        &mut self,
        project_id: &str,
        name: &str,
        anchor: &str,
        hops: u32,
        rule_version: Option<&str>,
        expected_rev: Option<i64>,
    ) -> Res<TaskRecord> {
        let name = name.trim();
        let anchor = anchor.trim();
        if name.is_empty() {
            return Err("任务名不能为空".into());
        }
        if !(1..=8).contains(&hops) {
            return Err("跳数应为1到8".into());
        }
        let rv = rule_version
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_RULE_VERSION);

        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_project_exists(&tx, project_id)?;
        if let Some(exp) = expected_rev {
            let actual: i64 =
                tx.query_row("SELECT revision FROM info LIMIT 1", [], |r| r.get(0))?;
            if actual != exp {
                return Err(format!(
                    "跨进程修订冲突：预期修订 {exp}，当前修订 {actual}，未保存任务"
                )
                .into());
            }
        }

        // 严格校验锚点观察必须属于当前项目的已引用批次（绝不跨项目引用）
        let anchor_ok: i64 = tx.query_row(
            "SELECT count(*) FROM obs o
             INNER JOIN project_batches pb ON pb.batch_hash = o.batch
             WHERE pb.project_id = ?1 AND o.id = ?2",
            params![project_id, anchor],
            |r| r.get(0),
        )?;
        if anchor_ok == 0 {
            return Err(
                format!("锚点观察「{anchor}」不存在于项目「{project_id}」的已引用批次中").into(),
            );
        }

        let scope_batches: Vec<String> = {
            let mut q = tx.prepare(
                "SELECT batch_hash FROM project_batches WHERE project_id = ?1 ORDER BY rowid ASC",
            )?;
            let rows = q.query_map([project_id], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let rows = read_rows_for_project(&tx, project_id)?;
        let decs = read_decisions_for_project(&tx, project_id)?;
        let id_ctx = read_identity_context_for_project(&tx, project_id)?;
        let evs = resolve_events_with_identity(&rows, &decs, MatchConfig::default(), &id_ctx);
        let reached =
            forward_with_identity(&evs, anchor, hops as usize, &id_ctx).unwrap_or_default();
        let (known_accounts, missing_counterparties) =
            compute_known_and_missing_accounts(&rows, &reached);

        let tuid = gen_uid(&tx, "task")?;
        let now = now_utc_string();
        let scope_json = encode_string_list_json(&scope_batches);
        let known_json = encode_string_list_json(&known_accounts);
        let missing_json = encode_string_list_json(&missing_counterparties);

        let changed = if let Some(exp) = expected_rev {
            tx.execute(
                "INSERT INTO tasks(
                    project_id,name,task_uid,anchor,anchor_status,hops,direction,
                    hop_window_days,cutoff_date,rule_version,scope_batches_json,
                    known_accounts_json,missing_counterparties_json,needs_refresh,
                    impact_note,created_at,updated_at
                 ) SELECT ?1,?2,?3,?4,'valid',?5,'forward',NULL,'',?6,?7,?8,?9,0,'',?10,?10
                   FROM info WHERE revision = ?11",
                params![
                    project_id,
                    name,
                    tuid,
                    anchor,
                    hops,
                    rv,
                    scope_json,
                    known_json,
                    missing_json,
                    now,
                    exp
                ],
            )?
        } else {
            tx.execute(
                "INSERT INTO tasks(
                    project_id,name,task_uid,anchor,anchor_status,hops,direction,
                    hop_window_days,cutoff_date,rule_version,scope_batches_json,
                    known_accounts_json,missing_counterparties_json,needs_refresh,
                    impact_note,created_at,updated_at
                 ) VALUES(?1,?2,?3,?4,'valid',?5,'forward',NULL,'',?6,?7,?8,?9,0,'',?10,?10)",
                params![
                    project_id,
                    name,
                    tuid,
                    anchor,
                    hops,
                    rv,
                    scope_json,
                    known_json,
                    missing_json,
                    now
                ],
            )?
        };
        if changed != 1 {
            return Err("跨进程修订冲突，未保存任务".into());
        }
        tx.commit()?;

        Ok(TaskRecord {
            project_id: project_id.to_owned(),
            name: name.to_owned(),
            task_uid: tuid,
            anchor: Some(anchor.to_owned()),
            anchor_status: "valid".into(),
            hops,
            rule_version: rv.to_owned(),
            scope_batches,
            known_accounts,
            missing_counterparties,
            needs_refresh: false,
            impact_note: String::new(),
        })
    }

    pub fn tasks_in_project(&self, project_id: &str) -> Res<Vec<TaskRecord>> {
        ensure_project_exists(&self.0, project_id)?;
        let mut q = self.0.prepare(
            "SELECT project_id, name, task_uid, anchor, anchor_status, hops, rule_version,
                    scope_batches_json, known_accounts_json, missing_counterparties_json,
                    needs_refresh, impact_note
             FROM tasks
             WHERE project_id = ?1
             ORDER BY name ASC",
        )?;
        let rows = q.query_map([project_id], |r| {
            let scope_json: String = r.get(7)?;
            let known_json: String = r.get(8)?;
            let missing_json: String = r.get(9)?;
            Ok(TaskRecord {
                project_id: r.get(0)?,
                name: r.get(1)?,
                task_uid: r.get(2)?,
                anchor: r.get(3)?,
                anchor_status: r.get(4)?,
                hops: r.get::<_, i64>(5)? as u32,
                rule_version: r.get(6)?,
                scope_batches: decode_string_list_json(&scope_json),
                known_accounts: decode_string_list_json(&known_json),
                missing_counterparties: decode_string_list_json(&missing_json),
                needs_refresh: r.get::<_, i64>(10)? != 0,
                impact_note: r.get(11)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 补入新批次或复核变更后，在用户重跑前明确提示受影响范围、新增批次、命中待补对手及锚点状态。
    pub fn task_impact_in_project(
        &self,
        project_id: &str,
        task_name: &str,
    ) -> Res<TaskImpactReport> {
        let task = self
            .tasks_in_project(project_id)?
            .into_iter()
            .find(|t| t.name == task_name)
            .ok_or_else(|| format!("任务「{task_name}」不存在于项目「{project_id}」中"))?;

        let cur_refs = self.project_batch_refs(project_id)?;
        let cur_set: BTreeMap<String, String> = cur_refs
            .iter()
            .map(|r| (r.batch_hash.clone(), r.owner.clone()))
            .collect();
        let old_set: BTreeSet<String> = task.scope_batches.iter().cloned().collect();

        let added_batches: Vec<(String, String)> = cur_set
            .iter()
            .filter(|(h, _)| !old_set.contains(*h))
            .map(|(h, o)| (h.clone(), o.clone()))
            .collect();
        let removed_batches: Vec<String> = old_set
            .iter()
            .filter(|h| !cur_set.contains_key(*h))
            .cloned()
            .collect();
        let matched_missing_counterparties: Vec<String> = added_batches
            .iter()
            .filter(|(_, owner)| task.missing_counterparties.iter().any(|m| m == owner))
            .map(|(_, owner)| owner.clone())
            .collect();

        let anchor_valid = task.anchor.is_some() && task.anchor_status == "valid";
        let mut summary = format!(
            "【任务影响提示】项目「{project_id}」/ 任务「{task_name}」（规则版本 {}）\n",
            task.rule_version
        );
        if !anchor_valid {
            summary.push_str(&format!(
                "  ⚠ 锚点已失效（状态：{}），无法直接重跑，需重新指定有效锚点。\n",
                task.anchor_status
            ));
        }
        if !added_batches.is_empty() {
            let desc: Vec<String> = added_batches
                .iter()
                .map(|(h, o)| format!("{}({o})", &h[..h.len().min(10)]))
                .collect();
            summary.push_str(&format!("  + 项目新增可用批次：{}\n", desc.join("、")));
        }
        if !matched_missing_counterparties.is_empty() {
            summary.push_str(&format!(
                "  ✓ 新增批次命中原待补账簿对手：{}\n",
                matched_missing_counterparties.join("、")
            ));
        }
        if !removed_batches.is_empty() {
            summary.push_str(&format!(
                "  - 原任务范围内已移除/删除批次：{} 个\n",
                removed_batches.len()
            ));
        }
        if !task.impact_note.is_empty() {
            summary.push_str(&format!("  说明：{}\n", task.impact_note));
        }
        if task.needs_refresh || !added_batches.is_empty() || !removed_batches.is_empty() {
            summary
                .push_str("  当前旧运行结果未自动改写，请确认后点击「运行任务」重跑并查看差异。\n");
        } else {
            summary.push_str("  当前任务范围与项目数据一致，无待刷新变更。\n");
        }

        Ok(TaskImpactReport {
            project_id: project_id.to_owned(),
            task_name: task_name.to_owned(),
            anchor_valid,
            anchor_status: task.anchor_status,
            needs_refresh: task.needs_refresh
                || !added_batches.is_empty()
                || !removed_batches.is_empty(),
            added_batches,
            removed_batches,
            matched_missing_counterparties,
            impact_note: task.impact_note,
            summary,
        })
    }

    pub fn task_runs_in_project(
        &self,
        project_id: &str,
        task_name: &str,
    ) -> Res<Vec<TaskRunRecord>> {
        ensure_project_exists(&self.0, project_id)?;
        let mut q = self.0.prepare(
            "SELECT run_id, project_id, task_name, revision, rule_version,
                    scope_batches_json, known_accounts_json, missing_counterparties_json,
                    event_count, total_amount, status, diff_summary, created_at
             FROM task_runs
             WHERE project_id = ?1 AND task_name = ?2
             ORDER BY run_id ASC",
        )?;
        let rows = q.query_map(params![project_id, task_name], |r| {
            let scope_j: String = r.get(5)?;
            let known_j: String = r.get(6)?;
            let missing_j: String = r.get(7)?;
            Ok(TaskRunRecord {
                run_id: r.get(0)?,
                project_id: r.get(1)?,
                task_name: r.get(2)?,
                revision: r.get(3)?,
                rule_version: r.get(4)?,
                scope_batches: decode_string_list_json(&scope_j),
                known_accounts: decode_string_list_json(&known_j),
                missing_counterparties: decode_string_list_json(&missing_j),
                event_count: r.get::<_, i64>(8)? as usize,
                total_amount: r.get::<_, i64>(9)? as i128,
                status: r.get(10)?,
                diff_summary: r.get(11)?,
                created_at: r.get(12)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn task_run_snapshot(&self, project_id: &str, run_id: i64) -> Res<Option<RunSnapshot>> {
        ensure_project_exists(&self.0, project_id)?;
        let run_opt: Option<TaskRunRecord> = self
            .0
            .query_row(
                "SELECT run_id, project_id, task_name, revision, rule_version,
                        scope_batches_json, known_accounts_json, missing_counterparties_json,
                        event_count, total_amount, status, diff_summary, created_at
                 FROM task_runs
                 WHERE project_id = ?1 AND run_id = ?2",
                params![project_id, run_id],
                |r| {
                    let scope_j: String = r.get(5)?;
                    let known_j: String = r.get(6)?;
                    let missing_j: String = r.get(7)?;
                    Ok(TaskRunRecord {
                        run_id: r.get(0)?,
                        project_id: r.get(1)?,
                        task_name: r.get(2)?,
                        revision: r.get(3)?,
                        rule_version: r.get(4)?,
                        scope_batches: decode_string_list_json(&scope_j),
                        known_accounts: decode_string_list_json(&known_j),
                        missing_counterparties: decode_string_list_json(&missing_j),
                        event_count: r.get::<_, i64>(8)? as usize,
                        total_amount: r.get::<_, i64>(9)? as i128,
                        status: r.get(10)?,
                        diff_summary: r.get(11)?,
                        created_at: r.get(12)?,
                    })
                },
            )
            .optional()?;
        let Some(run) = run_opt else {
            return Ok(None);
        };
        let mut q = self.0.prepare(
            "SELECT stable_event_id, src, dst, currency, amount, stamp, pending, obs_ids_json
             FROM task_run_events
             WHERE project_id = ?1 AND run_id = ?2
             ORDER BY rowid ASC",
        )?;
        let events: Vec<RunEventSnapshot> = q
            .query_map(params![project_id, run_id], |r| {
                let obs_j: String = r.get(7)?;
                Ok(RunEventSnapshot {
                    stable_event_id: r.get(0)?,
                    src: r.get(1)?,
                    dst: r.get(2)?,
                    currency: r.get(3)?,
                    amount: r.get(4)?,
                    stamp: r.get(5)?,
                    pending: r.get::<_, i64>(6)? != 0,
                    obs_ids: decode_string_list_json(&obs_j),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some(RunSnapshot {
            run_id: run.run_id,
            revision: run.revision,
            rule_version: run.rule_version,
            scope_batches: run.scope_batches,
            known_accounts: run.known_accounts,
            missing_counterparties: run.missing_counterparties,
            events,
        }))
    }

    /// 由用户显式重跑指定项目内的任务：
    /// - 严格校验锚点仍属于当前项目已引用批次（已删除或已解除引用时明确报错）；
    /// - 同步持久化稳定事件 ID（`stable_events`）；
    /// - 写入独立的新历史快照（`task_runs` + `task_run_events`），绝不覆盖旧运行；
    /// - 实算与前一次有效运行的完整 `TaskRunDiff`（新增边、证据增减、金额不变边、缺口变化）。
    pub fn run_task_in_project(
        &mut self,
        project_id: &str,
        name: &str,
        expected_rev: Option<i64>,
    ) -> Res<TaskRunResult> {
        ensure_project_exists(&self.0, project_id)?;
        let (
            anchor_opt,
            anchor_status,
            hops,
            rule_version,
            rev,
            prev_active_run_id,
            prev_rev,
            scope_batches,
            rows,
            decisions,
            id_ctx,
        ) = {
            let tx = self.0.transaction()?;
            let (anchor, anchor_status, hops, rule_version, rev): (
                Option<String>,
                String,
                usize,
                String,
                i64,
            ) = tx
                .query_row(
                    "SELECT t.anchor, t.anchor_status, t.hops, t.rule_version, i.revision
                     FROM tasks t, info i
                     WHERE t.project_id = ?1 AND t.name = ?2",
                    params![project_id, name],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?
                .ok_or_else(|| format!("任务「{name}」不存在于项目「{project_id}」中"))?;

            if let Some(exp) = expected_rev {
                if rev != exp {
                    return Err(
                        format!("跨进程修订冲突：预期修订 {exp}，当前修订 {rev}，请重跑").into(),
                    );
                }
            }

            let prev_active: Option<(i64, i64)> = tx
                .query_row(
                    "SELECT run_id, revision FROM task_runs
                     WHERE project_id = ?1 AND task_name = ?2 AND status = 'active'
                     ORDER BY run_id DESC LIMIT 1",
                    params![project_id, name],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let prev_rev_legacy: Option<i64> = if prev_active.is_none() {
                tx.query_row(
                    "SELECT revision FROM task_runs
                     WHERE project_id = ?1 AND task_name = ?2 AND status = 'legacy_migrated'
                     ORDER BY run_id DESC LIMIT 1",
                    params![project_id, name],
                    |r| r.get(0),
                )
                .optional()?
            } else {
                prev_active.map(|(_, pr)| pr)
            };

            let scope_batches: Vec<String> = {
                let mut q = tx.prepare(
                    "SELECT batch_hash FROM project_batches WHERE project_id = ?1 ORDER BY rowid ASC",
                )?;
                let rs = q.query_map([project_id], |r| r.get(0))?;
                rs.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let rows = read_rows_for_project(&tx, project_id)?;
            let decisions = read_decisions_for_project(&tx, project_id)?;
            let id_ctx = read_identity_context_for_project(&tx, project_id)?;
            tx.commit()?;
            (
                anchor,
                anchor_status,
                hops,
                rule_version,
                rev,
                prev_active.map(|(rid, _)| rid),
                prev_rev_legacy,
                scope_batches,
                rows,
                decisions,
                id_ctx,
            )
        };

        if anchor_status == "unlinked" {
            return Err("锚点所在批次已从本项目解除引用，锚点已失效".into());
        }
        let anchor_id = anchor_opt.ok_or("锚点已删除，原输入已清除，无法重现")?;
        if !rows.iter().any(|r| r.id == anchor_id) {
            return Err("锚点已失效（当前项目已引用批次中未找到该锚点观察）".into());
        }

        let prev_snapshot = match prev_active_run_id {
            Some(rid) => self.task_run_snapshot(project_id, rid)?,
            None => None,
        };

        let mut all_events =
            resolve_events_with_identity(&rows, &decisions, MatchConfig::default(), &id_ctx);

        let tx_w = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let live_rev: i64 =
            tx_w.query_row("SELECT revision FROM info LIMIT 1", [], |r| r.get(0))?;
        if live_rev != rev {
            return Err("修订已变，重跑".into());
        }

        sync_stable_events_in_tx(&tx_w, project_id, &mut all_events, &rule_version, rev)?;
        let reached = forward_with_identity(&all_events, &anchor_id, hops, &id_ctx)?;
        let (known_accounts, missing_counterparties) =
            compute_known_and_missing_accounts(&rows, &reached);

        let curr_event_snaps: Vec<RunEventSnapshot> =
            reached.iter().map(RunEventSnapshot::from_event).collect();
        let total_amount: i128 = reached
            .iter()
            .filter(|e| !e.pending)
            .map(|e| i128::from(e.row.amount))
            .sum();

        let now = now_utc_string();
        let scope_json = encode_string_list_json(&scope_batches);
        let known_json = encode_string_list_json(&known_accounts);
        let missing_json = encode_string_list_json(&missing_counterparties);

        tx_w.execute(
            "INSERT INTO task_runs(
                project_id,task_name,revision,rule_version,scope_batches_json,
                known_accounts_json,missing_counterparties_json,event_count,
                total_amount,status,diff_summary,created_at
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'active','',?10)",
            params![
                project_id,
                name,
                rev,
                rule_version,
                scope_json,
                known_json,
                missing_json,
                reached.len() as i64,
                total_amount as i64,
                now
            ],
        )?;
        let run_id = tx_w.last_insert_rowid();

        for (ev, snap) in reached.iter().zip(curr_event_snaps.iter()) {
            let mut bhashes: Vec<String> =
                ev.refs.iter().map(|r| r.batch_id().to_owned()).collect();
            bhashes.sort();
            bhashes.dedup();
            tx_w.execute(
                "INSERT INTO task_run_events(
                    run_id,project_id,stable_event_id,src,dst,currency,amount,
                    stamp,pending,obs_ids_json,batch_hashes_json
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![
                    run_id,
                    project_id,
                    snap.stable_event_id,
                    snap.src,
                    snap.dst,
                    snap.currency,
                    snap.amount,
                    snap.stamp,
                    i64::from(snap.pending),
                    encode_string_list_json(&snap.obs_ids),
                    encode_string_list_json(&bhashes)
                ],
            )?;
        }

        let curr_snapshot = RunSnapshot {
            run_id,
            revision: rev,
            rule_version: rule_version.clone(),
            scope_batches: scope_batches.clone(),
            known_accounts: known_accounts.clone(),
            missing_counterparties: missing_counterparties.clone(),
            events: curr_event_snaps,
        };
        let diff = compute_run_diff(prev_snapshot.as_ref(), &curr_snapshot);
        let diff_summary = diff.format_report();

        tx_w.execute(
            "UPDATE task_runs SET diff_summary = ?1 WHERE run_id = ?2",
            params![diff_summary, run_id],
        )?;
        tx_w.execute(
            "UPDATE tasks
             SET scope_batches_json = ?1,
                 known_accounts_json = ?2,
                 missing_counterparties_json = ?3,
                 needs_refresh = 0,
                 impact_note = '',
                 updated_at = ?4
             WHERE project_id = ?5 AND name = ?6",
            params![scope_json, known_json, missing_json, now, project_id, name],
        )?;
        if project_id == DEFAULT_PROJECT_ID {
            tx_w.execute(
                "INSERT OR REPLACE INTO runs(name,revision,n) VALUES(?1,?2,?3)",
                params![name, rev, reached.len() as i64],
            )?;
        }
        tx_w.commit()?;

        let run = TaskRunRecord {
            run_id,
            project_id: project_id.to_owned(),
            task_name: name.to_owned(),
            revision: rev,
            rule_version,
            scope_batches,
            known_accounts,
            missing_counterparties,
            event_count: reached.len(),
            total_amount,
            status: "active".into(),
            diff_summary,
            created_at: now,
        };

        Ok(TaskRunResult {
            run,
            prev_revision: prev_rev,
            events: reached,
            diff,
        })
    }

    // -------------------------------------------------------------------------
    // 5. 每任务画布状态持久化（固定坐标、隐藏节点、缩放平移、按人折叠）
    // -------------------------------------------------------------------------

    pub fn save_canvas(
        &mut self,
        project_id: &str,
        task_name: &str,
        canvas: &TaskCanvasState,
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
                    "跨进程修订冲突：预期修订 {exp}，当前修订 {actual}，未保存画布"
                )
                .into());
            }
        }
        let hidden_vec: Vec<String> = canvas.hidden_nodes.iter().cloned().collect();
        let zoom = canvas.zoom.clamp(0.35, 2.50);
        let pan_x = if canvas.pan_x.is_finite() {
            canvas.pan_x
        } else {
            0.0
        };
        let pan_y = if canvas.pan_y.is_finite() {
            canvas.pan_y
        } else {
            0.0
        };
        tx.execute(
            "INSERT OR REPLACE INTO task_canvas(
                project_id,task_name,pinned_json,hidden_json,zoom,pan_x,pan_y,
                fold_by_principal,selected_events_json,updated_at
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                project_id,
                task_name,
                encode_pinned_coords_json(&canvas.pinned_positions),
                encode_string_list_json(&hidden_vec),
                f64::from(zoom),
                f64::from(pan_x),
                f64::from(pan_y),
                i64::from(canvas.fold_by_principal),
                encode_string_list_json(&canvas.selected_events),
                now_utc_string()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn load_canvas(&self, project_id: &str, task_name: &str) -> Res<Option<TaskCanvasState>> {
        ensure_project_exists(&self.0, project_id)?;
        let row = self
            .0
            .query_row(
                "SELECT pinned_json, hidden_json, zoom, pan_x, pan_y, fold_by_principal, selected_events_json
                 FROM task_canvas
                 WHERE project_id = ?1 AND task_name = ?2",
                params![project_id, task_name],
                |r| {
                    let pinned_j: String = r.get(0)?;
                    let hidden_j: String = r.get(1)?;
                    let zoom: f64 = r.get(2)?;
                    let pan_x: f64 = r.get(3)?;
                    let pan_y: f64 = r.get(4)?;
                    let fold: i64 = r.get(5)?;
                    let sel_j: String = r.get(6)?;
                    Ok(TaskCanvasState {
                        project_id: project_id.to_owned(),
                        task_name: task_name.to_owned(),
                        pinned_positions: decode_pinned_coords_json(&pinned_j),
                        hidden_nodes: decode_string_list_json(&hidden_j).into_iter().collect(),
                        zoom: (zoom as f32).clamp(0.35, 2.50),
                        pan_x: pan_x as f32,
                        pan_y: pan_y as f32,
                        fold_by_principal: fold != 0,
                        selected_events: decode_string_list_json(&sel_j),
                    })
                },
            )
            .optional()?;
        Ok(row)
    }
}
