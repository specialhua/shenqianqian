//! P4 任务运行历史快照与真实差异计算引擎：
//! - 每次任务运行保存独立快照（`RunSnapshot`），旧运行与新运行严格分存；
//! - 对比前后两次运行时，基于 `stable_event_id` 与重叠观察集合精确计算：
//!   1. 新增有向边与新增事件（如补 B 后新增 `B → C 650000.00 元`）；
//!   2. 失效/移除有向边与事件（如删 B 后 `B → C` 移除）；
//!   3. 已有稳定事件的证据增减（如 `A → B` 两笔 60 万 + 10 万各自证据 `1 → 2`，共两处证据增加）；
//!   4. 金额不变的有向边（如 `A → B` 两笔 700000.00 元金额与笔数不变）；
//!   5. 待补对手/缺失账簿集合变化（如补 B 后 `B` 移出缺口，删 B 后 `B` 重新回到缺口）。

use crate::{named, yuan, Event};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunEventSnapshot {
    pub stable_event_id: String,
    pub src: String,
    pub dst: String,
    pub currency: String,
    pub amount: i64,
    pub stamp: String,
    pub pending: bool,
    pub obs_ids: Vec<String>,
}

impl RunEventSnapshot {
    pub fn from_event(e: &Event) -> Self {
        let mut obs_ids: Vec<String> = e.refs.iter().map(|r| r.id.clone()).collect();
        obs_ids.sort();
        obs_ids.dedup();
        Self {
            stable_event_id: e.stable_event_id().to_owned(),
            src: e.row.src.clone(),
            dst: e.row.dst.clone(),
            currency: e.row.currency.clone(),
            amount: e.row.amount,
            stamp: e.row.stamp.clone(),
            pending: e.pending,
            obs_ids,
        }
    }

    pub fn evidence_count(&self) -> usize {
        self.obs_ids.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSnapshot {
    pub run_id: i64,
    pub revision: i64,
    pub rule_version: String,
    pub scope_batches: Vec<String>,
    pub known_accounts: Vec<String>,
    pub missing_counterparties: Vec<String>,
    pub events: Vec<RunEventSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeDiffEntry {
    pub src: String,
    pub dst: String,
    pub currency: String,
    pub prev_count: usize,
    pub curr_count: usize,
    pub prev_amount: i128,
    pub curr_amount: i128,
    pub prev_evidence: usize,
    pub curr_evidence: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventEvidenceChange {
    pub stable_event_id: String,
    pub src: String,
    pub dst: String,
    pub stamp: String,
    pub amount: i64,
    pub prev_evidence_count: usize,
    pub curr_evidence_count: usize,
    pub added_obs_ids: Vec<String>,
    pub removed_obs_ids: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskRunDiff {
    pub prev_run_id: Option<i64>,
    pub curr_run_id: i64,
    pub prev_revision: Option<i64>,
    pub curr_revision: i64,
    pub added_edges: Vec<EdgeDiffEntry>,
    pub removed_edges: Vec<EdgeDiffEntry>,
    pub changed_amount_edges: Vec<EdgeDiffEntry>,
    pub unchanged_amount_edges: Vec<EdgeDiffEntry>,
    pub added_events: Vec<RunEventSnapshot>,
    pub removed_events: Vec<RunEventSnapshot>,
    pub evidence_increased: Vec<EventEvidenceChange>,
    pub evidence_decreased: Vec<EventEvidenceChange>,
    pub filled_counterparties: Vec<String>,
    pub newly_missing_counterparties: Vec<String>,
    pub remaining_missing_counterparties: Vec<String>,
}

fn aggregate_edges(
    events: &[RunEventSnapshot],
) -> BTreeMap<(String, String, String), (usize, i128, usize)> {
    let mut map: BTreeMap<(String, String, String), (usize, i128, usize)> = BTreeMap::new();
    for ev in events {
        if ev.pending || !named(&ev.src) || !named(&ev.dst) {
            continue;
        }
        let entry = map
            .entry((ev.src.clone(), ev.dst.clone(), ev.currency.clone()))
            .or_insert((0, 0, 0));
        entry.0 += 1;
        entry.1 += i128::from(ev.amount);
        entry.2 += ev.evidence_count();
    }
    map
}

/// 真实比对前次与本次任务运行快照，产出结构化差异报告。
pub fn compute_run_diff(prev: Option<&RunSnapshot>, curr: &RunSnapshot) -> TaskRunDiff {
    let mut diff = TaskRunDiff {
        prev_run_id: prev.map(|p| p.run_id),
        curr_run_id: curr.run_id,
        prev_revision: prev.map(|p| p.revision),
        curr_revision: curr.revision,
        ..TaskRunDiff::default()
    };

    let prev_edges = prev.map(|p| aggregate_edges(&p.events)).unwrap_or_default();
    let curr_edges = aggregate_edges(&curr.events);

    let mut all_edge_keys: BTreeSet<(String, String, String)> = BTreeSet::new();
    all_edge_keys.extend(prev_edges.keys().cloned());
    all_edge_keys.extend(curr_edges.keys().cloned());

    for key in all_edge_keys {
        let p = prev_edges.get(&key).copied();
        let c = curr_edges.get(&key).copied();
        let (src, dst, currency) = key;
        match (p, c) {
            (None, Some((cc, ca, ce))) => diff.added_edges.push(EdgeDiffEntry {
                src,
                dst,
                currency,
                prev_count: 0,
                curr_count: cc,
                prev_amount: 0,
                curr_amount: ca,
                prev_evidence: 0,
                curr_evidence: ce,
            }),
            (Some((pc, pa, pe)), None) => diff.removed_edges.push(EdgeDiffEntry {
                src,
                dst,
                currency,
                prev_count: pc,
                curr_count: 0,
                prev_amount: pa,
                curr_amount: 0,
                prev_evidence: pe,
                curr_evidence: 0,
            }),
            (Some((pc, pa, pe)), Some((cc, ca, ce))) => {
                let entry = EdgeDiffEntry {
                    src,
                    dst,
                    currency,
                    prev_count: pc,
                    curr_count: cc,
                    prev_amount: pa,
                    curr_amount: ca,
                    prev_evidence: pe,
                    curr_evidence: ce,
                };
                if pc == cc && pa == ca {
                    diff.unchanged_amount_edges.push(entry);
                } else {
                    diff.changed_amount_edges.push(entry);
                }
            }
            (None, None) => {}
        }
    }

    // 逐稳定事件比对：先按 stable_event_id 匹配，再按共享 obs_id 兜底（兼容旧库过渡）
    let prev_events = prev.map(|p| p.events.as_slice()).unwrap_or(&[]);
    let mut matched_prev: BTreeSet<usize> = BTreeSet::new();
    let mut matched_curr: BTreeSet<usize> = BTreeSet::new();

    let mut pairs: Vec<(usize, usize)> = Vec::new();
    // Pass 1: exact stable_event_id match
    for (ci, cev) in curr.events.iter().enumerate() {
        if let Some((pi, _)) = prev_events.iter().enumerate().find(|(pi, pev)| {
            !matched_prev.contains(pi) && pev.stable_event_id == cev.stable_event_id
        }) {
            matched_prev.insert(pi);
            matched_curr.insert(ci);
            pairs.push((pi, ci));
        }
    }
    // Pass 2: overlapping obs_ids fallback for same-event evolution across migrations
    for (ci, cev) in curr.events.iter().enumerate() {
        if matched_curr.contains(&ci) {
            continue;
        }
        let c_set: BTreeSet<&str> = cev.obs_ids.iter().map(String::as_str).collect();
        if let Some((pi, _)) = prev_events.iter().enumerate().find(|(pi, pev)| {
            !matched_prev.contains(pi)
                && pev.src == cev.src
                && pev.dst == cev.dst
                && pev.amount == cev.amount
                && pev.obs_ids.iter().any(|id| c_set.contains(id.as_str()))
        }) {
            matched_prev.insert(pi);
            matched_curr.insert(ci);
            pairs.push((pi, ci));
        }
    }

    for (pi, ci) in pairs {
        let pev = &prev_events[pi];
        let cev = &curr.events[ci];
        let p_set: BTreeSet<&str> = pev.obs_ids.iter().map(String::as_str).collect();
        let c_set: BTreeSet<&str> = cev.obs_ids.iter().map(String::as_str).collect();
        let added_obs_ids: Vec<String> =
            c_set.difference(&p_set).map(|s| (*s).to_owned()).collect();
        let removed_obs_ids: Vec<String> =
            p_set.difference(&c_set).map(|s| (*s).to_owned()).collect();
        if !added_obs_ids.is_empty() || !removed_obs_ids.is_empty() {
            let change = EventEvidenceChange {
                stable_event_id: cev.stable_event_id.clone(),
                src: cev.src.clone(),
                dst: cev.dst.clone(),
                stamp: cev.stamp.clone(),
                amount: cev.amount,
                prev_evidence_count: pev.evidence_count(),
                curr_evidence_count: cev.evidence_count(),
                added_obs_ids,
                removed_obs_ids,
            };
            if change.curr_evidence_count > change.prev_evidence_count {
                diff.evidence_increased.push(change);
            } else if change.curr_evidence_count < change.prev_evidence_count {
                diff.evidence_decreased.push(change);
            }
        }
    }

    for (ci, cev) in curr.events.iter().enumerate() {
        if !matched_curr.contains(&ci) {
            diff.added_events.push(cev.clone());
        }
    }
    for (pi, pev) in prev_events.iter().enumerate() {
        if !matched_prev.contains(&pi) {
            diff.removed_events.push(pev.clone());
        }
    }

    // 待补对手/缺失账簿集合变化
    let prev_missing: BTreeSet<String> = prev
        .map(|p| p.missing_counterparties.iter().cloned().collect())
        .unwrap_or_default();
    let curr_missing: BTreeSet<String> = curr.missing_counterparties.iter().cloned().collect();
    diff.filled_counterparties = prev_missing.difference(&curr_missing).cloned().collect();
    diff.newly_missing_counterparties = curr_missing.difference(&prev_missing).cloned().collect();
    diff.remaining_missing_counterparties = curr_missing.into_iter().collect();

    diff
}

impl TaskRunDiff {
    pub fn format_report(&self) -> String {
        let mut s = String::new();
        match (self.prev_run_id, self.prev_revision) {
            (Some(pr), Some(prev_rev)) => {
                s.push_str(&format!(
                    "【任务运行差异】运行 #{} (修订 {prev_rev}) → 运行 #{} (修订 {})\n",
                    pr, self.curr_run_id, self.curr_revision
                ));
            }
            _ => {
                s.push_str(&format!(
                    "【任务首次运行快照】运行 #{} (修订 {})\n",
                    self.curr_run_id, self.curr_revision
                ));
            }
        }

        if !self.added_edges.is_empty() {
            s.push_str(&format!(
                "  + 新增去向边（{} 条）：\n",
                self.added_edges.len()
            ));
            for e in &self.added_edges {
                s.push_str(&format!(
                    "    新增 {} → {}  {} 元（{} 笔，{} 条证据）\n",
                    e.src,
                    e.dst,
                    yuan(e.curr_amount),
                    e.curr_count,
                    e.curr_evidence
                ));
            }
        }
        if !self.removed_edges.is_empty() {
            s.push_str(&format!(
                "  - 移除/失效去向边（{} 条）：\n",
                self.removed_edges.len()
            ));
            for e in &self.removed_edges {
                s.push_str(&format!(
                    "    移除 {} → {}  原 {} 元（{} 笔）\n",
                    e.src,
                    e.dst,
                    yuan(e.prev_amount),
                    e.prev_count
                ));
            }
        }
        if !self.evidence_increased.is_empty() {
            s.push_str(&format!(
                "  ✓ 证据增加（{} 处）：\n",
                self.evidence_increased.len()
            ));
            for ch in &self.evidence_increased {
                s.push_str(&format!(
                    "    {} → {}  {} 元 ({})：证据 {} → {} 条（新增 {}）\n",
                    ch.src,
                    ch.dst,
                    yuan(ch.amount.into()),
                    ch.stamp,
                    ch.prev_evidence_count,
                    ch.curr_evidence_count,
                    ch.added_obs_ids.join(", ")
                ));
            }
        }
        if !self.evidence_decreased.is_empty() {
            s.push_str(&format!(
                "  ! 证据减少（{} 处）：\n",
                self.evidence_decreased.len()
            ));
            for ch in &self.evidence_decreased {
                s.push_str(&format!(
                    "    {} → {}  {} 元 ({})：证据 {} → {} 条\n",
                    ch.src,
                    ch.dst,
                    yuan(ch.amount.into()),
                    ch.stamp,
                    ch.prev_evidence_count,
                    ch.curr_evidence_count
                ));
            }
        }
        if !self.unchanged_amount_edges.is_empty() {
            s.push_str("  = 金额与笔数不变的边：\n");
            for e in &self.unchanged_amount_edges {
                let ev_note = if e.prev_evidence != e.curr_evidence {
                    format!("，证据 {} → {} 条", e.prev_evidence, e.curr_evidence)
                } else {
                    String::new()
                };
                s.push_str(&format!(
                    "    {} → {}  {} 笔 {} 元不变{ev_note}\n",
                    e.src,
                    e.dst,
                    e.curr_count,
                    yuan(e.curr_amount)
                ));
            }
        }
        if !self.changed_amount_edges.is_empty() {
            s.push_str("  ~ 金额或笔数变化的边：\n");
            for e in &self.changed_amount_edges {
                s.push_str(&format!(
                    "    {} → {}  {} 笔 {} 元 → {} 笔 {} 元\n",
                    e.src,
                    e.dst,
                    e.prev_count,
                    yuan(e.prev_amount),
                    e.curr_count,
                    yuan(e.curr_amount)
                ));
            }
        }
        if !self.filled_counterparties.is_empty() {
            s.push_str(&format!(
                "  账簿补齐：{}\n",
                self.filled_counterparties.join("、")
            ));
        }
        if !self.newly_missing_counterparties.is_empty() {
            s.push_str(&format!(
                "  重新出现账簿缺口：{}\n",
                self.newly_missing_counterparties.join("、")
            ));
        }
        if !self.remaining_missing_counterparties.is_empty() {
            s.push_str(&format!(
                "  当前仍待补账簿对手：{}\n",
                self.remaining_missing_counterparties.join("、")
            ));
        }
        s
    }
}
