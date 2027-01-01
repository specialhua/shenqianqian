//! P3 关系图独立三层投影与查证模块：
//! - 严格实现「项目事件 → 筛选事件 → 可见事件」三层独立投影（另独立统计「任务命中」集合）；
//! - 每条有向边保留去重后的确定事件集合，笔数与金额永远从该集合实时重算；
//! - `A → B` 与反向 `B → A` 严格分列为两条独立有向边，绝不做净额抵消；
//! - 未知/掩码对手事件单列为独立记录，绝不把所有未知对手合并成一个公共节点；
//! - 隐藏节点仅改变画布可见视图，绝不改写全项目、筛选或任务输入集合；
//! - 支持账号/户名/时间/金额组合筛选并保留每笔命中理由，绝不用姓名直接连边。

use crate::{named, yuan, Event, IdentityContext, Row};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CardFilter {
    #[default]
    All,
    /// 仅筛选「空值卡号 / 无卡账户级流水」（如结息、计息、账户管理费），确保按卡查看时不漏账
    BlankCardOnly,
    /// 仅筛选指定卡号的流水
    Card(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphFilter {
    /// 关键字：匹配本方/对方账号、户名、卡号、参考号、摘要或备注（仅用于筛选，绝不按姓名连边）
    pub query: String,
    /// 起始日期 YYYY-MM-DD（含）
    pub date_from: String,
    /// 截止日期 YYYY-MM-DD（含）
    pub date_to: String,
    /// 最小金额（分，含）
    pub min_amount: Option<i64>,
    /// 最大金额（分，含）
    pub max_amount: Option<i64>,
    /// P4 卡号筛选（全部 / 仅无卡账户级流水 / 指定卡号）
    pub card_filter: CardFilter,
    /// P4 可选视图折叠：按已确认人员/主体折叠多账户（仅改视图，绝不篡改原行）
    pub fold_by_principal: bool,
}

/// 严格校验公历日期文本 `YYYY-MM-DD`（含闰年与各月真实天数），绝不接受 2025-02-30 或非补零格式。
pub fn parse_valid_iso_date(raw: &str) -> Result<(i32, u32, u32), String> {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(format!(
            "日期「{s}」格式无效，必须为 YYYY-MM-DD（如 2025-06-01）。"
        ));
    }
    if !bytes[0..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return Err(format!("日期「{s}」包含非数字字符，必须为 YYYY-MM-DD。"));
    }
    let y: i32 = s[0..4].parse().map_err(|_| format!("年份无效：{s}"))?;
    let m: u32 = s[5..7].parse().map_err(|_| format!("月份无效：{s}"))?;
    let d: u32 = s[8..10].parse().map_err(|_| format!("日无效：{s}"))?;
    if !(1..=9999).contains(&y) {
        return Err(format!("日期「{s}」年份超出有效范围（0001~9999）。"));
    }
    if !(1..=12).contains(&m) {
        return Err(format!("日期「{s}」月份 {m} 无效（必须为 01~12）。"));
    }
    let is_leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
    let max_day = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap {
                29
            } else {
                28
            }
        }
        _ => unreachable!(),
    };
    if d < 1 || d > max_day {
        return Err(format!(
            "日期「{s}」在公历中不存在（{y:04} 年 {m:02} 月仅有 {max_day} 天）。"
        ));
    }
    Ok((y, m, d))
}

impl GraphFilter {
    pub fn is_empty(&self) -> bool {
        self.query.trim().is_empty()
            && self.date_from.trim().is_empty()
            && self.date_to.trim().is_empty()
            && self.min_amount.is_none()
            && self.max_amount.is_none()
            && self.card_filter == CardFilter::All
    }

    /// 严格校验筛选条件：真实公历日期、起日 <= 止日、非负金额且最小金额 <= 最大金额。
    pub fn validate(&self) -> Result<(), String> {
        let df = self.date_from.trim();
        let dt = self.date_to.trim();
        let parsed_from = if df.is_empty() {
            None
        } else {
            Some(parse_valid_iso_date(df)?)
        };
        let parsed_to = if dt.is_empty() {
            None
        } else {
            Some(parse_valid_iso_date(dt)?)
        };
        if let (Some(f), Some(t)) = (parsed_from, parsed_to) {
            if f > t {
                return Err(format!("起始日期「{df}」不能晚于截止日期「{dt}」。"));
            }
        }
        if let Some(min_a) = self.min_amount {
            if min_a < 0 {
                return Err("最小金额不能为负数。".into());
            }
        }
        if let Some(max_a) = self.max_amount {
            if max_a < 0 {
                return Err("最大金额不能为负数。".into());
            }
        }
        if let (Some(min_a), Some(max_a)) = (self.min_amount, self.max_amount) {
            if min_a > max_a {
                return Err(format!(
                    "最小金额（{} 元）不能大于最大金额（{} 元）。",
                    yuan(min_a.into()),
                    yuan(max_a.into())
                ));
            }
        }
        Ok(())
    }

    /// 检验单笔事件是否满足组合筛选条件；命中时返回具体匹配理由列表，未命中返回 None。
    pub fn match_event(&self, ev: &Event) -> Option<Vec<String>> {
        let mut reasons = Vec::new();
        let day_prefix = ev.row.stamp.get(..10).unwrap_or(ev.row.stamp.as_str());

        let df = self.date_from.trim();
        if !df.is_empty() {
            if day_prefix < df {
                return None;
            }
            reasons.push(format!("日期≥{df}"));
        }
        let dt = self.date_to.trim();
        if !dt.is_empty() {
            if day_prefix > dt {
                return None;
            }
            reasons.push(format!("日期≤{dt}"));
        }
        if let Some(min_a) = self.min_amount {
            if ev.row.amount < min_a {
                return None;
            }
            reasons.push(format!("金额≥{}元", yuan(min_a.into())));
        }
        if let Some(max_a) = self.max_amount {
            if ev.row.amount > max_a {
                return None;
            }
            reasons.push(format!("金额≤{}元", yuan(max_a.into())));
        }

        let q = self.query.trim();
        if !q.is_empty() {
            let ql = q.to_ascii_lowercase();
            let mut hit_reasons = Vec::new();
            let contains_ci = |hay: &str| hay.to_ascii_lowercase().contains(&ql);

            if contains_ci(&ev.row.src) {
                hit_reasons.push(format!("付款账号({})", ev.row.src));
            }
            if contains_ci(&ev.row.dst) {
                hit_reasons.push(format!("收款账号({})", ev.row.dst));
            }
            for r in &ev.refs {
                if !r.meta.self_card.is_empty() && contains_ci(&r.meta.self_card) {
                    hit_reasons.push(format!("本方卡号({})", r.meta.self_card));
                }
                if !r.meta.counter_name.is_empty() && contains_ci(&r.meta.counter_name) {
                    hit_reasons.push(format!("对方户名({})", r.meta.counter_name));
                }
                if !r.meta.bank_ref.is_empty() && contains_ci(&r.meta.bank_ref) {
                    hit_reasons.push(format!("参考号({})", r.meta.bank_ref));
                }
                if !r.meta.summary.is_empty() && contains_ci(&r.meta.summary) {
                    hit_reasons.push(format!("摘要({})", r.meta.summary));
                }
                if hit_reasons.is_empty() && contains_ci(&r.note) {
                    hit_reasons.push("户名/摘要备注命中".into());
                }
            }
            if hit_reasons.is_empty() {
                return None;
            }
            hit_reasons.sort();
            hit_reasons.dedup();
            reasons.push(format!("关键字「{q}」命中：{}", hit_reasons.join("、")));
        }

        match &self.card_filter {
            CardFilter::All => {}
            CardFilter::BlankCardOnly => {
                if !ev.refs.iter().any(|r| r.meta.self_card.trim().is_empty()) {
                    return None;
                }
                reasons.push("卡号筛选：仅空值卡号/无卡账户级流水".into());
            }
            CardFilter::Card(target_card) => {
                let tc = target_card.trim();
                if !tc.is_empty() {
                    if !ev.refs.iter().any(|r| r.meta.self_card.trim() == tc) {
                        return None;
                    }
                    reasons.push(format!("卡号筛选：指定卡号({tc})"));
                }
            }
        }

        Some(reasons)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetStats {
    /// 按 event_id 去重后的确定事件笔数（含具名双端与缺对手确定事件）
    pub confirmed_event_count: usize,
    /// 按 event_id 去重后的确定事件发生额合计（分，单币种 CNY 内按事件计一次）
    pub confirmed_total: i128,
    /// 具名可连边确定事件笔数
    pub named_edge_event_count: usize,
    /// 具名可连边确定事件发生额合计（分）
    pub named_edge_total: i128,
    /// 未决待核事件数（绝不计入确定总额）
    pub pending_event_count: usize,
    /// 缺对手/掩码对手事件数（绝不并成公共未知节点）
    pub unknown_counterparty_count: usize,
    /// 有向边数量（A→B 与 B→A 分别计数）
    pub edge_count: usize,
}

#[derive(Clone, Debug)]
pub struct DirectedEdge {
    pub src: String,
    pub dst: String,
    pub currency: String,
    /// 该有向边保留的去重确定事件集合；金额与笔数永远从该集合动态重算。
    pub events: Vec<Event>,
    /// 该方向上尚未解决的待核候选事件数（仅用于 (+待核) 提示，不计入边金额）。
    pub pending_count: usize,
}

impl DirectedEdge {
    pub fn count(&self) -> usize {
        self.events.len()
    }

    pub fn amount(&self) -> i128 {
        self.events.iter().map(|e| i128::from(e.row.amount)).sum()
    }

    pub fn total_evidence_rows(&self) -> usize {
        self.events.iter().map(|e| e.refs.len()).sum()
    }

    /// 返回该边全部确定事件的日期范围 `(min_day, max_day)`（截取 YYYY-MM-DD）。
    pub fn date_range(&self) -> Option<(String, String)> {
        let mut min_d: Option<&str> = None;
        let mut max_d: Option<&str> = None;
        for ev in &self.events {
            let day = ev
                .row
                .stamp
                .get(..10)
                .unwrap_or(ev.row.stamp.as_str())
                .trim();
            if day.is_empty() {
                continue;
            }
            min_d = Some(match min_d {
                Some(cur) if cur <= day => cur,
                _ => day,
            });
            max_d = Some(match max_d {
                Some(cur) if cur >= day => cur,
                _ => day,
            });
        }
        Some((min_d?.to_owned(), max_d?.to_owned()))
    }
}

#[derive(Clone, Debug)]
pub struct GraphProjection {
    /// 展示名不参加聚合。隐藏、固定、选中都引用稳定节点键。
    pub node_labels: BTreeMap<String, String>,
    pub event_edges: BTreeMap<String, (String, String)>,
    pub project_stats: SetStats,
    /// 项目全量证据中已导入本方流水的账户集合（绝不随筛选、任务或隐藏节点改变）
    pub project_own_ledger_accounts: BTreeSet<String>,
    pub task_stats: Option<SetStats>,
    pub filtered_events: Vec<Event>,
    pub filtered_match_reasons: BTreeMap<String, Vec<String>>,
    pub filtered_stats: SetStats,
    pub visible_events: Vec<Event>,
    pub visible_stats: SetStats,
    pub visible_edges: BTreeMap<(String, String), DirectedEdge>,
    pub visible_nodes: BTreeSet<String>,
    /// 缺对手或掩码对手的独立事件（绝不合并为公共“未知”节点）
    pub unknown_counterparty_events: Vec<Event>,
}

pub fn principal_node_key(pid: &str) -> String {
    format!("@principal:{pid}")
}

impl GraphProjection {
    pub fn label<'a>(&'a self, key: &'a str) -> &'a str {
        self.node_labels.get(key).map(String::as_str).unwrap_or(key)
    }
}

fn dedup_events_by_id(events: &[Event]) -> Vec<Event> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(events.len());
    for e in events {
        if seen.insert(e.event_id()) {
            out.push(e.clone());
        }
    }
    out
}

fn compute_set_stats_deduped(deduped: &[Event]) -> SetStats {
    let mut stats = SetStats::default();
    let mut edge_keys: BTreeSet<(&str, &str)> = BTreeSet::new();

    for e in deduped {
        if e.pending {
            stats.pending_event_count += 1;
            continue;
        }
        stats.confirmed_event_count += 1;
        stats.confirmed_total += i128::from(e.row.amount);
        if named(&e.row.src) && named(&e.row.dst) {
            stats.named_edge_event_count += 1;
            stats.named_edge_total += i128::from(e.row.amount);
            edge_keys.insert((e.row.src.as_str(), e.row.dst.as_str()));
        } else {
            stats.unknown_counterparty_count += 1;
        }
    }
    stats.edge_count = edge_keys.len();
    stats
}

pub fn compute_set_stats(events: &[Event]) -> SetStats {
    let deduped = dedup_events_by_id(events);
    compute_set_stats_deduped(&deduped)
}

pub fn project_three_tier(
    project_events: &[Event],
    task_events: Option<&[Event]>,
    filter: &GraphFilter,
    hidden_nodes: &BTreeSet<String>,
) -> GraphProjection {
    project_three_tier_with_identity(
        project_events,
        task_events,
        filter,
        hidden_nodes,
        &IdentityContext::default(),
    )
}

/// 独立执行「项目事件 → 筛选事件 → 可见事件」三层投影，并独立统计「任务命中」集合。
/// - 支持 P4 可选「按已确认人员折叠视图」（`filter.fold_by_principal`）：
///   仅改变画布节点与边端点视图，绝不修改任何原行观察、全项目统计或任务输入！
pub fn project_three_tier_with_identity(
    project_events: &[Event],
    task_events: Option<&[Event]>,
    filter: &GraphFilter,
    hidden_nodes: &BTreeSet<String>,
    id_ctx: &IdentityContext,
) -> GraphProjection {
    let proj_dedup = dedup_events_by_id(project_events);
    let project_stats = compute_set_stats_deduped(&proj_dedup);

    let mut node_labels = BTreeMap::new();
    let mut event_edges = BTreeMap::new();
    let mut map_node = |acct: &str, stamp: &str| {
        if filter.fold_by_principal {
            if let Some((pid, name)) = id_ctx.principal_for_account_on_date(acct, stamp) {
                let key = principal_node_key(&pid);
                node_labels.insert(key.clone(), format!("{name}[主体]"));
                return key;
            }
        }
        if acct.starts_with("@principal:") || acct.starts_with("@account:") {
            let key = format!("@account:{acct}");
            node_labels.insert(key.clone(), acct.to_owned());
            return key;
        }
        acct.to_owned()
    };

    // 账簿取得状态严格取自项目全量证据（含已核与待核原行），绝不随筛选、任务或隐藏节点变化
    let mut project_own_ledger_accounts: BTreeSet<String> = BTreeSet::new();
    for e in &proj_dedup {
        for r in &e.refs {
            if named(&r.owner) {
                project_own_ledger_accounts.insert(r.owner.clone());
                if filter.fold_by_principal {
                    project_own_ledger_accounts.insert(map_node(&r.owner, &r.stamp));
                }
            }
        }
    }

    let task_dedup = task_events.map(dedup_events_by_id);
    let task_stats = task_dedup.as_deref().map(compute_set_stats_deduped);

    let base_events = task_dedup.as_deref().unwrap_or(&proj_dedup);

    // 第 2 层：筛选事件（保留匹配理由）
    let mut filtered_events = Vec::with_capacity(base_events.len());
    let mut filtered_match_reasons = BTreeMap::new();
    let filter_empty = filter.is_empty();
    for e in base_events {
        if filter_empty {
            filtered_events.push(e.clone());
        } else if let Some(reasons) = filter.match_event(e) {
            if !reasons.is_empty() {
                filtered_match_reasons.insert(e.event_id(), reasons);
            }
            filtered_events.push(e.clone());
        }
    }
    let filtered_stats = compute_set_stats_deduped(&filtered_events);

    // 第 3 层：画布可见事件（隐藏节点仅剔除可见层，绝不改写 project_stats / task_stats / filtered_stats）
    let mut visible_events = Vec::with_capacity(filtered_events.len());
    let mut visible_edges: BTreeMap<(String, String), DirectedEdge> = BTreeMap::new();
    let mut visible_nodes: BTreeSet<String> = BTreeSet::new();
    let mut unknown_counterparty_events: Vec<Event> = Vec::new();
    let mut pending_by_dir: BTreeMap<(String, String), usize> = BTreeMap::new();

    for e in &filtered_events {
        let src_named = named(&e.row.src);
        let dst_named = named(&e.row.dst);
        let view_src = if src_named {
            map_node(&e.row.src, &e.row.stamp)
        } else {
            e.row.src.clone()
        };
        let view_dst = if dst_named {
            map_node(&e.row.dst, &e.row.stamp)
        } else {
            e.row.dst.clone()
        };
        let view_owner = if named(&e.row.owner) {
            map_node(&e.row.owner, &e.row.stamp)
        } else {
            e.row.owner.clone()
        };

        let owner_hidden =
            hidden_nodes.contains(&e.row.owner) || hidden_nodes.contains(&view_owner);
        let src_hidden =
            src_named && (hidden_nodes.contains(&e.row.src) || hidden_nodes.contains(&view_src));
        let dst_hidden =
            dst_named && (hidden_nodes.contains(&e.row.dst) || hidden_nodes.contains(&view_dst));
        if src_hidden || dst_hidden || (!src_named && !dst_named && owner_hidden) {
            continue;
        }
        visible_events.push(e.clone());

        if src_named && dst_named {
            let key = (view_src.clone(), view_dst.clone());
            if e.pending {
                *pending_by_dir.entry(key).or_insert(0) += 1;
            } else {
                visible_nodes.insert(view_src.clone());
                visible_nodes.insert(view_dst.clone());
                event_edges.insert(e.stable_event_id(), key.clone());
                let entry = visible_edges.entry(key).or_insert_with(|| DirectedEdge {
                    src: view_src,
                    dst: view_dst,
                    currency: e.row.currency.clone(),
                    events: Vec::new(),
                    pending_count: 0,
                });
                entry.events.push(e.clone());
            }
        } else if !e.pending {
            // 缺对手/掩码对手：保留已知本方节点（若未隐藏），但绝不为未知对手创建公共节点！
            if named(&e.row.owner) && !owner_hidden {
                visible_nodes.insert(view_owner);
            }
            unknown_counterparty_events.push(e.clone());
        }
    }

    for (key, cnt) in pending_by_dir {
        if let Some(edge) = visible_edges.get_mut(&key) {
            edge.pending_count = cnt;
        }
    }

    let visible_stats = compute_set_stats_deduped(&visible_events);

    // 编号仅用于对照同名节点，绝不保存为身份凭据。
    let mut by_name: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, label) in &node_labels {
        if key.starts_with("@principal:") {
            by_name.entry(label.clone()).or_default().push(key.clone());
        }
    }
    for (label, keys) in by_name {
        if keys.len() > 1 {
            for (i, key) in keys.into_iter().enumerate() {
                node_labels.insert(key, format!("{label}·{}", i + 1));
            }
        }
    }
    GraphProjection {
        node_labels,
        event_edges,
        project_stats,
        project_own_ledger_accounts,
        task_stats,
        filtered_events,
        filtered_match_reasons,
        filtered_stats,
        visible_events,
        visible_stats,
        visible_edges,
        visible_nodes,
        unknown_counterparty_events,
    }
}

fn format_evidence_row(r: &Row) -> String {
    let side = if r.owner == r.src {
        format!("付方({})", r.owner)
    } else if r.owner == r.dst {
        format!("收方({})", r.owner)
    } else {
        format!("本方({})", r.owner)
    };
    let mut extras = Vec::new();
    if !r.meta.self_card.is_empty() {
        extras.push(format!("卡号={}", r.meta.self_card));
    }
    if !r.meta.bank_ref.is_empty() {
        extras.push(format!("参考号={}", r.meta.bank_ref));
    }
    let extra_str = if extras.is_empty() {
        String::new()
    } else {
        format!(" [{}]", extras.join(" | "))
    };
    format!(
        "    - [{side}] {}  {}  {}{extra_str}\n",
        r.stamp, r.evidence, r.note
    )
}

/// 点击有向边（如 `A → B`）的下钻报告：显示边笔数与合计金额（从边事件集合重算），
/// 并逐笔展开全部双方/多方证据原行与筛选匹配理由。
pub fn format_edge_detail(
    edge: &DirectedEdge,
    match_reasons: &BTreeMap<String, Vec<String>>,
) -> String {
    format_edge_page(edge, match_reasons, 0..edge.count(), &edge.src, &edge.dst)
}

/// 只格式化本页证据，汇总金额与笔数仍取整条边。
pub fn format_edge_page(
    edge: &DirectedEdge,
    match_reasons: &BTreeMap<String, Vec<String>>,
    range: std::ops::Range<usize>,
    src: &str,
    dst: &str,
) -> String {
    let mut out = format!(
        "【有向边查证】{} → {}  |  {} 笔  |  合计 {} 元 ({})  |  共 {} 条证据行\n",
        src,
        dst,
        edge.count(),
        yuan(edge.amount()),
        edge.currency,
        edge.total_evidence_rows(),
    );
    if edge.pending_count > 0 {
        out.push_str(&format!(
            "提示：该方向另有 {} 条待核镜像/重报观察未计入上述边总额，请点「查看候选」。\n",
            edge.pending_count
        ));
    }
    out.push_str("（金额为单币种内按去重事件计一次的发生额，严禁与反向边净额抵消，也不代表财政本金归属）\n\n");

    for (idx, ev) in edge
        .events
        .iter()
        .enumerate()
        .skip(range.start)
        .take(range.len())
    {
        let has_payer = ev.refs.iter().any(|r| r.owner == r.src);
        let has_payee = ev.refs.iter().any(|r| r.owner == r.dst);
        let proof = match (has_payer, has_payee) {
            (true, true) => format!("双边已核 · {} 条证据", ev.refs.len()),
            (true, false) => format!("仅付方记录 · {} 条证据", ev.refs.len()),
            (false, true) => format!("仅收方记录 · {} 条证据", ev.refs.len()),
            (false, false) => format!("{} 条证据", ev.refs.len()),
        };
        out.push_str(&format!(
            "  第 {} 笔：{}  {} 元  [{proof}]\n",
            idx + 1,
            ev.row.stamp,
            yuan(ev.row.amount.into())
        ));
        if let Some(reasons) = match_reasons.get(&ev.event_id()) {
            out.push_str(&format!("    匹配理由：{}\n", reasons.join("；")));
        }
        for r in &ev.refs {
            out.push_str(&format_evidence_row(r));
        }
    }
    out
}

/// 点击账户节点（如 `A`）的收支查证报告：列出流入、流出、各对手汇总及该账户独立的无对手/掩码对手记录。
pub fn format_node_detail(account: &str, proj: &GraphProjection, is_pinned: bool) -> String {
    format_node_detail_with_rendered(account, proj, is_pinned, None)
}

/// 与画布截断口径一致的节点收支查证报告：
/// - 账簿取得状态严格取自项目全量证据 (`proj.project_own_ledger_accounts`)，绝不随筛选/任务/隐藏变化；
/// - 若传入 `rendered_edges`（当前画布实际已绘制的有向边集合），则主收支与明细严格对齐画布已绘制边，
///   并把因画布超限截断而未绘制的边单独分列汇总，避免画布统计与节点详情口径打架。
pub fn format_node_detail_with_rendered(
    account: &str,
    proj: &GraphProjection,
    is_pinned: bool,
    rendered_edges: Option<&BTreeSet<(String, String)>>,
) -> String {
    format_node_page(account, proj, is_pinned, rendered_edges, 0..usize::MAX).0
}

/// 依次分页已绘制流入、流出、截断、未具名及待核记录。每页保留完整统计。
pub fn format_node_page(
    account: &str,
    proj: &GraphProjection,
    is_pinned: bool,
    rendered_edges: Option<&BTreeSet<(String, String)>>,
    page: std::ops::Range<usize>,
) -> (String, usize) {
    let has_own_ledger = proj.project_own_ledger_accounts.contains(account);
    let ledger_status = if has_own_ledger {
        "已取得本方账簿（期间完整性仍需核对）"
    } else {
        "仅见于交易对手流水，本方账簿待调取"
    };
    let pin_status = if is_pinned {
        "已拖动固定坐标"
    } else {
        "自动布局坐标"
    };

    let is_drawn = |e: &DirectedEdge| -> bool {
        rendered_edges.is_none_or(|set| set.contains(&(e.src.clone(), e.dst.clone())))
    };

    let mut drawn_in: Vec<&DirectedEdge> = Vec::new();
    let mut omitted_in: Vec<&DirectedEdge> = Vec::new();
    let mut drawn_out: Vec<&DirectedEdge> = Vec::new();
    let mut omitted_out: Vec<&DirectedEdge> = Vec::new();

    for e in proj.visible_edges.values() {
        if e.dst == account {
            if is_drawn(e) {
                drawn_in.push(e);
            } else {
                omitted_in.push(e);
            }
        }
        if e.src == account {
            if is_drawn(e) {
                drawn_out.push(e);
            } else {
                omitted_out.push(e);
            }
        }
    }
    drawn_in.sort_by(|a, b| b.amount().cmp(&a.amount()).then(a.src.cmp(&b.src)));
    omitted_in.sort_by(|a, b| b.amount().cmp(&a.amount()).then(a.src.cmp(&b.src)));
    drawn_out.sort_by(|a, b| b.amount().cmp(&a.amount()).then(a.dst.cmp(&b.dst)));
    omitted_out.sort_by(|a, b| b.amount().cmp(&a.amount()).then(a.dst.cmp(&b.dst)));

    let drawn_in_count: usize = drawn_in.iter().map(|e| e.count()).sum();
    let drawn_in_total: i128 = drawn_in.iter().map(|e| e.amount()).sum();
    let drawn_out_count: usize = drawn_out.iter().map(|e| e.count()).sum();
    let drawn_out_total: i128 = drawn_out.iter().map(|e| e.amount()).sum();

    let omitted_in_count: usize = omitted_in.iter().map(|e| e.count()).sum();
    let omitted_in_total: i128 = omitted_in.iter().map(|e| e.amount()).sum();
    let omitted_out_count: usize = omitted_out.iter().map(|e| e.count()).sum();
    let omitted_out_total: i128 = omitted_out.iter().map(|e| e.amount()).sum();

    let display = proj.label(account);
    let mut s = format!(
        "【节点收支查证】账户：{display}  |  {ledger_status}  |  {pin_status}\n\
         画布已绘制流入：{drawn_in_count} 笔，{} 元  |  画布已绘制流出：{drawn_out_count} 笔，{} 元\n",
        yuan(drawn_in_total),
        yuan(drawn_out_total),
    );
    if !omitted_in.is_empty() || !omitted_out.is_empty() {
        s.push_str(&format!(
            "截断未绘制流入：{omitted_in_count} 笔，{} 元  |  截断未绘制流出：{omitted_out_count} 笔，{} 元（筛选可见合计：流入 {} 笔 {} 元 / 流出 {} 笔 {} 元）\n",
            yuan(omitted_in_total),
            yuan(omitted_out_total),
            drawn_in_count + omitted_in_count,
            yuan(drawn_in_total + omitted_in_total),
            drawn_out_count + omitted_out_count,
            yuan(drawn_out_total + omitted_out_total),
        ));
    }
    let mut total = 0;
    let mut section = |count: usize| {
        let offset = total;
        total += count;
        page.start.saturating_sub(offset).min(count)..page.end.saturating_sub(offset).min(count)
    };
    let items = section(drawn_in.len());
    if !items.is_empty() {
        s.push_str("\n  ▶ 已绘制流入来源（按金额降序）：\n");
        for e in &drawn_in[items] {
            s.push_str(&format!(
                "    {} → {display}  {} 元  （{} 笔，{} 条证据）\n",
                proj.label(&e.src),
                yuan(e.amount()),
                e.count(),
                e.total_evidence_rows()
            ));
        }
    }
    let items = section(drawn_out.len());
    if !items.is_empty() {
        s.push_str("\n  ▶ 已绘制流出去向（按金额降序）：\n");
        for e in &drawn_out[items] {
            s.push_str(&format!(
                "    {display} → {}  {} 元  （{} 笔，{} 条证据）\n",
                proj.label(&e.dst),
                yuan(e.amount()),
                e.count(),
                e.total_evidence_rows()
            ));
        }
    }
    let items = section(omitted_in.len() + omitted_out.len());
    if !items.is_empty() {
        s.push_str(&format!(
            "\n  ▶ 因画布截断未绘制的边（共 {} 条，未计入已绘制小计）：\n",
            omitted_in.len() + omitted_out.len()
        ));
        for e in omitted_in
            .iter()
            .chain(omitted_out.iter())
            .skip(items.start)
            .take(items.len())
        {
            s.push_str(&format!(
                "    {} → {}  {} 元  （{} 笔，{} 条证据）\n",
                proj.label(&e.src),
                proj.label(&e.dst),
                yuan(e.amount()),
                e.count(),
                e.total_evidence_rows()
            ));
        }
    }

    // 独立列出该账户的缺对手/掩码对手事件（绝不合并成公共“未知”节点）
    let own_unknowns: Vec<&Event> = proj
        .unknown_counterparty_events
        .iter()
        .filter(|e| e.row.owner == account)
        .collect();
    let items = section(own_unknowns.len());
    if !items.is_empty() {
        s.push_str(&format!(
            "\n  ▶ 无具名对手记录（{} 笔，独立展示、绝不并入公共未知节点）：\n",
            own_unknowns.len()
        ));
        for ev in &own_unknowns[items] {
            let dir = if ev.row.dst == account { "收" } else { "付" };
            let other = if ev.row.dst == account {
                &ev.row.src
            } else {
                &ev.row.dst
            };
            let other_label = if other.is_empty() {
                "（空对手/现金或结息）"
            } else {
                other.as_str()
            };
            s.push_str(&format!(
                "    {} [{dir}] {} 元  对手={other_label}  {}  {}\n",
                ev.row.stamp,
                yuan(ev.row.amount.into()),
                ev.row.evidence,
                ev.row.note
            ));
        }
    }

    let pending_own: Vec<&Event> = proj
        .visible_events
        .iter()
        .filter(|e| e.pending && (e.row.src == account || e.row.dst == account))
        .collect();
    let items = section(pending_own.len());
    if !items.is_empty() {
        s.push_str(&format!(
            "\n  ▶ 待核候选记录（{} 条，未计入确定收支）：\n",
            pending_own.len()
        ));
        for ev in &pending_own[items] {
            s.push_str(&format!(
                "    {}  {} → {}  {} 元  {}\n",
                ev.row.stamp,
                ev.row.src,
                ev.row.dst,
                yuan(ev.row.amount.into()),
                ev.row.evidence
            ));
        }
    }

    (s, total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{resolve_events, Decision, MatchConfig, ReviewKind, RowMeta};

    fn mk_row(
        id: &str,
        owner: &str,
        src: &str,
        dst: &str,
        stamp: &str,
        amount: i64,
        counter_name: &str,
        summary: &str,
    ) -> Row {
        Row {
            id: id.into(),
            owner: owner.into(),
            src: src.into(),
            dst: dst.into(),
            currency: "CNY".into(),
            stamp: stamp.into(),
            amount,
            after: None,
            orig_seq: 0,
            ledger_seq: None,
            meta: RowMeta {
                counter_name: counter_name.into(),
                summary: summary.into(),
                ..RowMeta::default()
            },
            evidence: format!("{owner} 流水!{id}"),
            note: format!("{counter_name} {summary}"),
        }
    }

    /// P3 纯 Rust 核心测试 1：三层独立投影、A→B 两笔 70 万展开 4 行双方证据、反向 B→A 独立两条边绝不抵消。
    #[test]
    fn p3_three_tier_projection_ab_70w_four_rows_and_bidirectional_no_netting() {
        let a_in = mk_row(
            "bA:2",
            "A",
            "F",
            "A",
            "2025-06-01 10:00:00",
            100_000_000,
            "财政F",
            "拨款",
        );
        let a_b1 = mk_row(
            "bA:3",
            "A",
            "A",
            "B",
            "2025-06-02 10:00:00",
            60_000_000,
            "单位B",
            "工程款1",
        );
        let a_c = mk_row(
            "bA:4",
            "A",
            "A",
            "C",
            "2025-06-03 10:00:00",
            30_000_000,
            "单位C",
            "服务费",
        );
        let a_b2 = mk_row(
            "bA:5",
            "A",
            "A",
            "B",
            "2025-06-04 10:00:00",
            10_000_000,
            "单位B",
            "工程款2",
        );
        let b_a1 = mk_row(
            "bB:2",
            "B",
            "A",
            "B",
            "2025-06-02 10:00:00",
            60_000_000,
            "单位A",
            "收工程款1",
        );
        let b_a2 = mk_row(
            "bB:3",
            "B",
            "A",
            "B",
            "2025-06-04 10:00:00",
            10_000_000,
            "单位A",
            "收工程款2",
        );
        let b_c = mk_row(
            "bB:4",
            "B",
            "B",
            "C",
            "2025-06-05 10:00:00",
            65_000_000,
            "单位C",
            "转付C",
        );
        // 添加反向回流 B -> A 20 万（必须独立为第二条箭头，绝不能与 A -> B 70 万抵消成 50 万！）
        let b_back_a = mk_row(
            "bB:5",
            "B",
            "B",
            "A",
            "2025-06-06 10:00:00",
            20_000_000,
            "单位A",
            "退回款",
        );

        let rows = vec![
            a_in.clone(),
            a_b1.clone(),
            a_c.clone(),
            a_b2.clone(),
            b_a1.clone(),
            b_a2.clone(),
            b_c.clone(),
            b_back_a.clone(),
        ];
        let decisions = vec![
            Decision {
                a: a_b1.id.clone(),
                b: b_a1.id.clone(),
                kind: ReviewKind::Confirmed,
                reason: "回单1一致".into(),
            },
            Decision {
                a: a_b2.id.clone(),
                b: b_a2.id.clone(),
                kind: ReviewKind::Confirmed,
                reason: "回单2一致".into(),
            },
        ];
        let all_events = resolve_events(&rows, &decisions, MatchConfig::default());
        assert_eq!(all_events.len(), 6);

        // 1. 全项目无筛选无隐藏
        let proj_all =
            project_three_tier(&all_events, None, &GraphFilter::default(), &BTreeSet::new());
        assert_eq!(proj_all.project_stats.confirmed_event_count, 6);
        assert_eq!(proj_all.project_stats.confirmed_total, 285_000_000);
        assert_eq!(proj_all.visible_edges.len(), 5);

        // 点击 A -> B：2 笔合计 70 万，展开 4 行双方证据
        let ab = &proj_all.visible_edges[&("A".into(), "B".into())];
        assert_eq!(ab.count(), 2);
        assert_eq!(ab.amount(), 70_000_000);
        assert_eq!(ab.total_evidence_rows(), 4);
        let detail = format_edge_detail(ab, &proj_all.filtered_match_reasons);
        assert!(detail.contains("700000.00 元"));
        assert!(detail.contains("2 笔"));
        assert!(detail.contains("共 4 条证据行"));
        assert!(detail.contains("bA:3") && detail.contains("bB:2"));
        assert!(detail.contains("bA:5") && detail.contains("bB:3"));

        // 反向 B -> A 必须作为独立边存在且为 20 万，绝不与 A -> B 净额抵消
        let ba = &proj_all.visible_edges[&("B".into(), "A".into())];
        assert_eq!(ba.count(), 1);
        assert_eq!(ba.amount(), 20_000_000);
        assert_eq!(ab.amount(), 70_000_000);

        // 2. 隐藏节点 C：仅改变 visible_stats，绝不改变 project_stats / task_stats / filtered_stats！
        let hidden = BTreeSet::from(["C".to_owned()]);
        let proj_hide_c = project_three_tier(
            &all_events,
            Some(&all_events),
            &GraphFilter::default(),
            &hidden,
        );
        assert_eq!(proj_hide_c.project_stats.confirmed_total, 285_000_000);
        assert_eq!(
            proj_hide_c.task_stats.as_ref().unwrap().confirmed_total,
            285_000_000
        );
        assert_eq!(proj_hide_c.filtered_stats.confirmed_total, 285_000_000);
        // 可见层剔除了 A->C (30万) 与 B->C (65万)
        assert_eq!(proj_hide_c.visible_stats.confirmed_total, 190_000_000);
        assert_eq!(proj_hide_c.visible_edges.len(), 3);
        assert!(!proj_hide_c.visible_nodes.contains("C"));

        // 3. 组合筛选（按户名/摘要关键字 + 金额范围）：保留匹配理由，且不改变全项目统计
        let filt = GraphFilter {
            query: "工程款".into(),
            date_from: "2025-06-02".into(),
            date_to: "2025-06-04".into(),
            min_amount: Some(5_000_000),
            max_amount: Some(70_000_000),
            ..GraphFilter::default()
        };
        let proj_filt = project_three_tier(&all_events, None, &filt, &BTreeSet::new());
        assert_eq!(proj_filt.project_stats.confirmed_event_count, 6);
        assert_eq!(proj_filt.filtered_stats.confirmed_event_count, 2);
        assert_eq!(proj_filt.filtered_stats.confirmed_total, 70_000_000);
        assert_eq!(proj_filt.filtered_match_reasons.len(), 2);
        let ab_filt = &proj_filt.visible_edges[&("A".into(), "B".into())];
        let filt_detail = format_edge_detail(ab_filt, &proj_filt.filtered_match_reasons);
        assert!(filt_detail.contains("匹配理由"));
        assert!(filt_detail.contains("工程款"));
    }

    /// P3 红线测试 2：禁止把所有未知/掩码对手并成一个公共节点，且禁止用相同姓名自动连边。
    #[test]
    fn p3_unknown_counterparties_never_merged_and_names_never_link_edges() {
        let a_cash = mk_row(
            "bA:2",
            "A",
            "A",
            "",
            "2025-06-01 09:00:00",
            500_000,
            "",
            "ATM取现",
        );
        let a_interest = mk_row(
            "bA:3",
            "A",
            "",
            "A",
            "2025-06-21 00:00:00",
            2_743,
            "",
            "结息",
        );
        let b_masked = mk_row(
            "bB:2",
            "B",
            "B",
            "6228****9999",
            "2025-06-02 10:00:00",
            300_000,
            "同名张三",
            "转出",
        );
        let a_masked = mk_row(
            "bA:4",
            "A",
            "A",
            "6228****9999",
            "2025-06-02 11:00:00",
            400_000,
            "同名张三",
            "转出",
        );

        let events = resolve_events(
            &[a_cash, a_interest, b_masked, a_masked],
            &[],
            MatchConfig::default(),
        );
        let proj = project_three_tier(&events, None, &GraphFilter::default(), &BTreeSet::new());

        // 严禁把 "" 或 "6228****9999" 或 "同名张三" 建成公共节点或连边！
        assert!(proj.visible_edges.is_empty());
        assert!(!proj.visible_nodes.contains(""));
        assert!(!proj.visible_nodes.contains("6228****9999"));
        assert!(!proj.visible_nodes.contains("同名张三"));
        assert!(!proj.visible_nodes.contains("未知"));
        assert_eq!(proj.visible_nodes.len(), 2); // 仅保留 A、B 两个真实本方账户
        assert_eq!(proj.unknown_counterparty_events.len(), 4);

        // 点击节点 A 时可看到其独立的 3 条无具名对手记录
        let detail_a = format_node_detail("A", &proj, false);
        assert!(detail_a.contains("无具名对手记录（3 笔"));
        assert!(detail_a.contains("ATM取现"));
        assert!(detail_a.contains("结息"));
    }

    /// P3.1 反例测试 1：账簿取得状态必须取自项目全量证据，不随筛选、任务或隐藏节点改变。
    /// 场景：甲付乙 100 元（甲账簿），乙付丙 50 元（乙账簿）；筛选最小金额 100 元后仅可见 甲→乙 100，
    /// 但乙仍必须显示「已取得本方账簿」，丙仍显示「本方账簿待调取」。
    #[test]
    fn p31_own_ledger_status_stays_true_under_filter_task_and_hide() {
        let jia_to_yi = mk_row(
            "bJ:2",
            "甲",
            "甲",
            "乙",
            "2025-06-01 10:00:00",
            10_000,
            "乙单位",
            "付款100",
        );
        let yi_to_bing = mk_row(
            "bY:2",
            "乙",
            "乙",
            "丙",
            "2025-06-02 10:00:00",
            5_000,
            "丙单位",
            "付款50",
        );
        let all_events = resolve_events(&[jia_to_yi, yi_to_bing], &[], MatchConfig::default());

        // 1. 筛最小金额 100 元 -> 乙→丙 50 元被滤掉，可见集合只剩甲账簿的 甲→乙 100 元
        let min_100 = GraphFilter {
            min_amount: Some(10_000),
            ..GraphFilter::default()
        };
        let proj_filt = project_three_tier(&all_events, None, &min_100, &BTreeSet::new());
        assert_eq!(proj_filt.visible_edges.len(), 1);
        assert!(proj_filt.project_own_ledger_accounts.contains("甲"));
        assert!(proj_filt.project_own_ledger_accounts.contains("乙"));
        assert!(!proj_filt.project_own_ledger_accounts.contains("丙"));
        let detail_yi = format_node_detail("乙", &proj_filt, false);
        assert!(
            detail_yi.contains("已取得本方账簿"),
            "筛选后乙账簿状态退化：{detail_yi}"
        );

        // 2. 任务仅命中 甲→乙 100 元 -> 乙依然显示已取得本方账簿
        let task_only_jia = vec![all_events[0].clone()];
        let proj_task = project_three_tier(
            &all_events,
            Some(&task_only_jia),
            &GraphFilter::default(),
            &BTreeSet::new(),
        );
        assert!(proj_task.project_own_ledger_accounts.contains("乙"));
        assert!(format_node_detail("乙", &proj_task, false).contains("已取得本方账簿"));

        // 3. 隐藏节点 丙 -> 乙→丙 不可见，乙依然显示已取得本方账簿，丙（若未隐藏时）仍待调取
        let hide_bing = BTreeSet::from(["丙".to_owned()]);
        let proj_hide = project_three_tier(&all_events, None, &GraphFilter::default(), &hide_bing);
        assert_eq!(proj_hide.visible_edges.len(), 1);
        assert!(proj_hide.project_own_ledger_accounts.contains("乙"));
        assert!(format_node_detail("乙", &proj_hide, false).contains("已取得本方账簿"));
        assert!(format_node_detail("丙", &proj_hide, false).contains("本方账簿待调取"));
    }

    /// P3.1 反例测试 2：严格公历日期、起止先后与最大/最小金额筛选校验。
    #[test]
    fn p31_filter_strict_calendar_and_range_validation() {
        assert!(parse_valid_iso_date("2024-02-29").is_ok()); // 闰年合法
        assert!(parse_valid_iso_date("2025-06-01").is_ok());
        for bad in [
            "2025-02-29", // 平年无29日
            "2025-02-30",
            "2025-04-31",
            "2025-13-01",
            "2025-00-10",
            "2025-06-00",
            "2025-6-1",
            "2025/06/01",
            "abc",
        ] {
            assert!(
                parse_valid_iso_date(bad).is_err(),
                "非法日期竟被放行：{bad}"
            );
        }

        // 起日 > 止日必须拒绝
        let rev_date = GraphFilter {
            date_from: "2025-06-10".into(),
            date_to: "2025-06-01".into(),
            ..GraphFilter::default()
        };
        assert!(rev_date.validate().is_err());

        // 最小金额 > 最大金额必须拒绝
        let rev_amt = GraphFilter {
            min_amount: Some(20_000),
            max_amount: Some(10_000),
            ..GraphFilter::default()
        };
        assert!(rev_amt.validate().is_err());

        // 合法最大金额筛选应生效并保留匹配理由
        let r1 = mk_row(
            "b:1",
            "A",
            "A",
            "B",
            "2025-06-01 09:00:00",
            5_000,
            "B",
            "小额",
        );
        let r2 = mk_row(
            "b:2",
            "A",
            "A",
            "C",
            "2025-06-02 09:00:00",
            50_000,
            "C",
            "大额",
        );
        let evs = resolve_events(&[r1, r2], &[], MatchConfig::default());
        let max_filt = GraphFilter {
            max_amount: Some(10_000),
            ..GraphFilter::default()
        };
        assert!(max_filt.validate().is_ok());
        let proj = project_three_tier(&evs, None, &max_filt, &BTreeSet::new());
        assert_eq!(proj.filtered_stats.confirmed_event_count, 1);
        assert_eq!(proj.filtered_stats.confirmed_total, 5_000);
        let reasons = proj.filtered_match_reasons.values().next().unwrap();
        assert!(reasons.iter().any(|r| r.contains("金额≤100.00元")));
    }

    /// P3.1 反例测试 3：42 点 41 边各 1 元星形截断至 40 点 39 边 39 元时，节点详情与截断统计口径完全一致。
    #[test]
    fn p31_node_detail_with_rendered_edges_matches_truncation_totals() {
        let mut rows = Vec::new();
        for i in 1..=41usize {
            rows.push(mk_row(
                &format!("b:{i}"),
                "HUB",
                "HUB",
                &format!("L{:02}", i),
                "2025-06-01 10:00:00",
                100, // 1.00 元
                "叶节点",
                "分拨",
            ));
        }
        let evs = resolve_events(&rows, &[], MatchConfig::default());
        let proj = project_three_tier(&evs, None, &GraphFilter::default(), &BTreeSet::new());
        assert_eq!(proj.visible_nodes.len(), 42);
        assert_eq!(proj.visible_edges.len(), 41);

        // 模拟截断后仅绘制前 39 条边
        let rendered_39: BTreeSet<(String, String)> =
            proj.visible_edges.keys().take(39).cloned().collect();
        let detail = format_node_detail_with_rendered("HUB", &proj, false, Some(&rendered_39));
        assert!(
            detail.contains("画布已绘制流出：39 笔，39.00 元"),
            "{detail}"
        );
        assert!(detail.contains("截断未绘制流出：2 笔，2.00 元"), "{detail}");
        assert!(
            detail.contains("筛选可见合计：流入 0 笔 0.00 元 / 流出 41 笔 41.00 元"),
            "{detail}"
        );
    }

    /// P4 核心测试 3：无卡号/空卡号账户级流水单独筛选，以及已确认主体可选折叠（不修改原行）。
    #[test]
    fn p470_same_name_distinct_principals() {
        let mut rows = vec![];
        let mut accts = vec![];
        for i in 1..=2 {
            let dst = format!("DEST{i}");
            rows.push(mk_row(
                &format!("s:{i}"),
                "HUB",
                "HUB",
                &dst,
                "2025-06-01 10:00:00",
                100 * i,
                "同名",
                "",
            ));
            accts.push(crate::ConfirmedAccountIdentity {
                account_id: format!("a{i}"),
                ledger_key: dst,
                master_account: None,
                principal_id: Some(format!("p{i}")),
                principal_name: Some("同名".into()),
                principal_verified: true,
            });
        }
        let ctx = IdentityContext::from_confirmed(accts, vec![]);
        let ev = resolve_events(&rows, &[], MatchConfig::default());
        let project = |hidden| {
            project_three_tier_with_identity(
                &ev,
                None,
                &GraphFilter {
                    fold_by_principal: true,
                    ..Default::default()
                },
                &hidden,
                &ctx,
            )
        };
        let p = project(BTreeSet::new());
        let one = principal_node_key("p1");
        let two = principal_node_key("p2");
        assert_ne!(p.label(&one), p.label(&two));
        assert_eq!(p.visible_edges[&("HUB".into(), one.clone())].amount(), 100);
        assert_eq!(p.visible_edges[&("HUB".into(), two.clone())].amount(), 200);
        let single = project(BTreeSet::from([one]));
        assert_eq!(single.visible_edges.len(), 1);
        assert!(single.visible_nodes.contains(&two));
        assert_eq!(single.project_stats, p.project_stats);
    }

    #[test]
    fn p4_blank_card_filter_and_optional_principal_folding() {
        let mut r_card = mk_row(
            "b1:2",
            "ACC_ABC",
            "ACC_ABC",
            "ACC_C",
            "2025-06-02 10:00:00",
            10_000,
            "丙",
            "消费",
        );
        r_card.meta.self_card = "622848_1".into();
        let r_blank = mk_row(
            "b1:3",
            "ACC_ABC",
            "BANK_INT",
            "ACC_ABC",
            "2025-06-03 08:00:00",
            2_743,
            "银行结息",
            "结息",
        );
        let r_ccb = mk_row(
            "b2:2",
            "ACC_CCB",
            "ACC_CCB",
            "ACC_C",
            "2025-06-04 10:00:00",
            20_000,
            "丙",
            "转账",
        );
        let evs = resolve_events(&[r_card, r_blank, r_ccb], &[], MatchConfig::default());

        // 1. 仅筛空卡号账户级流水（结息）
        let blank_filt = GraphFilter {
            card_filter: CardFilter::BlankCardOnly,
            ..GraphFilter::default()
        };
        let proj_blank = project_three_tier(&evs, None, &blank_filt, &BTreeSet::new());
        assert_eq!(proj_blank.filtered_stats.confirmed_event_count, 2); // r_blank + r_ccb both have empty self_card
        assert!(proj_blank
            .filtered_events
            .iter()
            .any(|e| e.row.id == "b1:3"));
        assert!(!proj_blank
            .filtered_events
            .iter()
            .any(|e| e.row.id == "b1:2"));

        // 2. 仅筛指定卡号 622848_1
        let card_filt = GraphFilter {
            card_filter: CardFilter::Card("622848_1".into()),
            ..GraphFilter::default()
        };
        let proj_card = project_three_tier(&evs, None, &card_filt, &BTreeSet::new());
        assert_eq!(proj_card.filtered_stats.confirmed_event_count, 1);
        assert_eq!(proj_card.filtered_events[0].row.id, "b1:2");

        // 3. 可选按已确认人员折叠：ACC_ABC 与 ACC_CCB 同属「张三」，折叠后指向 ACC_C 合并为一条视觉边 300 元 2 笔，原行不变
        let id_ctx = IdentityContext::from_confirmed(
            vec![
                crate::ConfirmedAccountIdentity {
                    account_id: "a1".into(),
                    ledger_key: "ACC_ABC".into(),
                    master_account: Some("ACC_ABC".into()),
                    principal_id: Some("p_zs".into()),
                    principal_name: Some("张三".into()),
                    principal_verified: true,
                },
                crate::ConfirmedAccountIdentity {
                    account_id: "a2".into(),
                    ledger_key: "ACC_CCB".into(),
                    master_account: Some("ACC_CCB".into()),
                    principal_id: Some("p_zs".into()),
                    principal_name: Some("张三".into()),
                    principal_verified: true,
                },
            ],
            vec![],
        );
        let fold_filt = GraphFilter {
            fold_by_principal: true,
            ..GraphFilter::default()
        };
        let proj_fold =
            project_three_tier_with_identity(&evs, None, &fold_filt, &BTreeSet::new(), &id_ctx);
        assert!(proj_fold.visible_nodes.contains("@principal:p_zs"));
        let zs_to_c = &proj_fold.visible_edges[&("@principal:p_zs".into(), "ACC_C".into())];
        assert_eq!(zs_to_c.count(), 2);
        assert_eq!(zs_to_c.amount(), 30_000);
        // 原行账号未篡改
        assert_eq!(zs_to_c.events[0].row.src, "ACC_ABC");
        assert_eq!(zs_to_c.events[1].row.src, "ACC_CCB");
        // 关闭折叠立即恢复独立账户节点
        let unfold_filt = GraphFilter::default();
        let proj_unfold =
            project_three_tier_with_identity(&evs, None, &unfold_filt, &BTreeSet::new(), &id_ctx);
        assert!(proj_unfold.visible_nodes.contains("ACC_ABC"));
        assert!(proj_unfold.visible_nodes.contains("ACC_CCB"));
    }
}
