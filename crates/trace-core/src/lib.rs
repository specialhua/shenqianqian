//! All amounts are CNY fen (or minor units of `currency`). Observations survive a two-sided
//! or same-side duplicate resolution. Never auto-merge ambiguous candidates by file order.

use petgraph::graphmap::DiGraphMap;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub owner: String,
    pub src: String,
    pub dst: String,
    pub currency: String,
    pub stamp: String,
    pub amount: i64,
    pub after: Option<i64>,
    pub evidence: String,
    pub note: String,
}

impl Row {
    pub fn batch_id(&self) -> &str {
        self.id.split_once(':').map(|(b, _)| b).unwrap_or(&self.id)
    }
}

pub fn cents(s: &str) -> Option<i64> {
    let s = s.trim();
    let neg = s.starts_with('-');
    let t = s.strip_prefix('-').unwrap_or(s);
    let (a, b) = t.split_once('.').unwrap_or((t, ""));
    if a.is_empty() || b.len() > 2 || !a.bytes().chain(b.bytes()).all(|x| x.is_ascii_digit()) {
        return None;
    }
    let n = a
        .parse::<i64>()
        .ok()?
        .checked_mul(100)?
        .checked_add(format!("{b:0<2}").parse().ok()?)?;
    Some(if neg { -n } else { n })
}

pub fn yuan(v: i128) -> String {
    format!(
        "{}{}.{:02}",
        if v < 0 { "-" } else { "" },
        v.unsigned_abs() / 100,
        v.unsigned_abs() % 100
    )
}

pub fn bounds(b: i64, p: i64, l: i64, u: i64) -> Option<((i64, i64), (i64, i64))> {
    if !(0 <= l && l <= u && u <= b && p >= 0 && p <= b) {
        return None;
    }
    Some((
        ((p - (b - l)).max(0), p.min(u)),
        ((l - p).max(0), u.min(b - p)),
    ))
}

pub fn named(a: &str) -> bool {
    !a.is_empty() && !a.contains(['*', '…', '?', '•', '×'])
}

/// 将 YYYY-MM-DD 前缀转为连续整数天数（Howard Hinnant civil-to-days 算法），无外部依赖。
fn parse_day_number(stamp: &str) -> Option<i64> {
    let d = stamp.get(..10)?;
    let bytes = d.as_bytes();
    if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    let y: i64 = d.get(0..4)?.parse().ok()?;
    let m: i64 = d.get(5..7)?.parse().ok()?;
    let day: i64 = d.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let y_adj = y - if m <= 2 { 1 } else { 0 };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CandidateKind {
    TwoSidedMirror,
    SameSideDuplicate,
}

impl CandidateKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::TwoSidedMirror => "双方镜像",
            Self::SameSideDuplicate => "同方重报",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewKind {
    Confirmed,
    Distinct,
}

impl ReviewKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Distinct => "distinct",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "confirmed" => Some(Self::Confirmed),
            "distinct" => Some(Self::Distinct),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub a: String,
    pub b: String,
    pub kind: ReviewKind,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub a: String,
    pub b: String,
    pub kind: CandidateKind,
    pub day_gap: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchConfig {
    /// 双方镜像允许的最大日期差（默认 1 天，覆盖跨午夜与 T+1 跨行延迟；仍严格仅列候选不自动确认）。
    pub mirror_max_day_gap: i64,
    /// 同方跨批重报允许的最大日期差（默认 0 天，同日同向同额跨不同批次）。
    pub same_side_max_day_gap: i64,
}

impl Default for MatchConfig {
    fn default() -> Self {
        Self {
            mirror_max_day_gap: 1,
            same_side_max_day_gap: 0,
        }
    }
}

pub fn pair_key<'a>(a: &'a str, b: &'a str) -> (&'a str, &'a str) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

/// 判定两条观察是否构成合法的双方镜像候选或同方跨批重报候选。
/// 红线：同一批次/文件内的两笔真实同额付款绝不会被识别为同方重报！
pub fn classify_pair(a: &Row, b: &Row, cfg: MatchConfig) -> Option<(CandidateKind, i64)> {
    if a.id == b.id
        || a.currency != b.currency
        || a.src != b.src
        || a.dst != b.dst
        || a.amount != b.amount
        || !named(&a.src)
        || !named(&a.dst)
    {
        return None;
    }
    let da = parse_day_number(&a.stamp)?;
    let db = parse_day_number(&b.stamp)?;
    let day_gap = (da - db).abs();

    if a.owner != b.owner {
        let opposite_sides =
            (a.owner == a.src && b.owner == b.dst) || (a.owner == a.dst && b.owner == b.src);
        if opposite_sides && day_gap <= cfg.mirror_max_day_gap {
            return Some((CandidateKind::TwoSidedMirror, day_gap));
        }
        return None;
    }

    // 同方重报必须来自不同批次/文件，严禁压缩同文件内的真实双笔付款。
    if a.batch_id() != b.batch_id() && day_gap <= cfg.same_side_max_day_gap {
        return Some((CandidateKind::SameSideDuplicate, day_gap));
    }
    None
}

pub fn mirrors(a: &Row, b: &Row) -> bool {
    matches!(
        classify_pair(
            a,
            b,
            MatchConfig {
                mirror_max_day_gap: 0,
                same_side_max_day_gap: 0,
            }
        ),
        Some((CandidateKind::TwoSidedMirror, 0))
    )
}

#[derive(Clone, Debug)]
pub struct Event {
    pub row: Row,
    pub refs: Vec<Row>,
    pub pending: bool,
}

fn canonical_candidate_order<'a>(
    x: &'a Row,
    y: &'a Row,
    kind: CandidateKind,
) -> (&'a Row, &'a Row) {
    match kind {
        CandidateKind::TwoSidedMirror => {
            if x.owner == x.src {
                (x, y)
            } else {
                (y, x)
            }
        }
        CandidateKind::SameSideDuplicate => {
            if (&x.stamp, &x.id) <= (&y.stamp, &y.id) {
                (x, y)
            } else {
                (y, x)
            }
        }
    }
}

/// 按 `(币种, 付款方, 收款方, 金额)` 分桶建立候选索引，再用日期范围缩小集合，
/// 保持多候选并列输出，严禁以文件顺序抢占配对。
pub fn find_candidates(rows: &[Row], decisions: &[Decision], cfg: MatchConfig) -> Vec<Candidate> {
    let by_id: BTreeMap<&str, &Row> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut confirmed_used: BTreeSet<&str> = BTreeSet::new();
    let mut distinct_pairs: BTreeSet<(&str, &str)> = BTreeSet::new();

    for d in decisions {
        match d.kind {
            ReviewKind::Confirmed => {
                if let (Some(x), Some(y)) = (by_id.get(d.a.as_str()), by_id.get(d.b.as_str())) {
                    if classify_pair(x, y, cfg).is_some()
                        && !confirmed_used.contains(d.a.as_str())
                        && !confirmed_used.contains(d.b.as_str())
                    {
                        confirmed_used.insert(d.a.as_str());
                        confirmed_used.insert(d.b.as_str());
                    }
                }
            }
            ReviewKind::Distinct => {
                distinct_pairs.insert(pair_key(&d.a, &d.b));
            }
        }
    }

    let mut buckets: BTreeMap<(&str, &str, &str, i64), Vec<&Row>> = BTreeMap::new();
    for r in rows {
        if confirmed_used.contains(r.id.as_str()) || !named(&r.src) || !named(&r.dst) {
            continue;
        }
        buckets
            .entry((
                r.currency.as_str(),
                r.src.as_str(),
                r.dst.as_str(),
                r.amount,
            ))
            .or_default()
            .push(r);
    }

    let mut out = Vec::new();
    for group in buckets.values() {
        if group.len() < 2 {
            continue;
        }
        for i in 0..group.len() {
            for j in (i + 1)..group.len() {
                let x = group[i];
                let y = group[j];
                if distinct_pairs.contains(&pair_key(&x.id, &y.id)) {
                    continue;
                }
                if let Some((kind, day_gap)) = classify_pair(x, y, cfg) {
                    let (first, second) = canonical_candidate_order(x, y, kind);
                    out.push(Candidate {
                        a: first.id.clone(),
                        b: second.id.clone(),
                        kind,
                        day_gap,
                    });
                }
            }
        }
    }
    out.sort_by(|x, y| (x.day_gap, x.kind, &x.a, &x.b).cmp(&(y.day_gap, y.kind, &y.a, &y.b)));
    out
}

pub fn resolve_events(rows: &[Row], decisions: &[Decision], cfg: MatchConfig) -> Vec<Event> {
    let by_id: BTreeMap<&str, &Row> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut used: BTreeSet<&str> = BTreeSet::new();
    let mut out = Vec::new();

    for d in decisions {
        if d.kind != ReviewKind::Confirmed {
            continue;
        }
        if let (Some(x), Some(y)) = (by_id.get(d.a.as_str()), by_id.get(d.b.as_str())) {
            if let Some((kind, _)) = classify_pair(x, y, cfg) {
                if !used.contains(d.a.as_str()) && !used.contains(d.b.as_str()) {
                    used.insert(d.a.as_str());
                    used.insert(d.b.as_str());
                    let (first, second) = canonical_candidate_order(x, y, kind);
                    out.push(Event {
                        row: first.clone(),
                        refs: vec![first.clone(), second.clone()],
                        pending: false,
                    });
                }
            }
        }
    }

    let active_candidates = find_candidates(rows, decisions, cfg);
    let mut pending_ids: BTreeSet<&str> = BTreeSet::new();
    for c in &active_candidates {
        pending_ids.insert(c.a.as_str());
        pending_ids.insert(c.b.as_str());
    }

    for r in rows {
        if used.contains(r.id.as_str()) {
            continue;
        }
        out.push(Event {
            row: r.clone(),
            refs: vec![r.clone()],
            pending: pending_ids.contains(r.id.as_str()),
        });
    }
    out.sort_by_key(|e| (e.row.stamp.clone(), e.row.id.clone()));
    out
}

pub fn events(rows: &[Row], links: &[(String, String)]) -> Vec<Event> {
    let decisions: Vec<Decision> = links
        .iter()
        .map(|(a, b)| Decision {
            a: a.clone(),
            b: b.clone(),
            kind: ReviewKind::Confirmed,
            reason: String::new(),
        })
        .collect();
    resolve_events(
        rows,
        &decisions,
        MatchConfig {
            mirror_max_day_gap: 0,
            same_side_max_day_gap: 0,
        },
    )
}

pub type Edges = BTreeMap<(String, String), Vec<Event>>;

pub fn project(events: &[Event]) -> Edges {
    let mut edges = Edges::new();
    for e in events {
        if !e.pending && named(&e.row.src) && named(&e.row.dst) {
            edges
                .entry((e.row.src.clone(), e.row.dst.clone()))
                .or_default()
                .push(e.clone());
        }
    }
    edges
}

pub fn total(es: &[Event]) -> i128 {
    es.iter().map(|e| i128::from(e.row.amount)).sum()
}

// Query relation candidates only. Never add path amounts to claim attribution.
pub fn forward(es: &[Event], anchor: &str, hops: usize) -> Result<Vec<Event>, String> {
    let i = es
        .iter()
        .position(|e| e.refs.iter().any(|r| r.id == anchor))
        .ok_or("锚点已失效")?;
    let mut todo = VecDeque::from([(i, 0)]);
    let mut seen = BTreeSet::new();
    while let Some((a, depth)) = todo.pop_front() {
        if !seen.insert(a) || depth >= hops {
            continue;
        }
        let e = &es[a];
        if e.pending || !named(&e.row.dst) {
            continue;
        }
        let Some(incoming) = e.refs.iter().find(|r| r.owner == r.dst) else {
            continue;
        };
        for (j, b) in es.iter().enumerate() {
            let r = &b.row;
            if !b.pending
                && r.src == incoming.dst
                && r.owner == r.src
                && (r.stamp[..10] > incoming.stamp[..10]
                    || (r.stamp.len() == 19
                        && incoming.stamp.len() == 19
                        && r.stamp > incoming.stamp))
            {
                todo.push_back((j, depth + 1));
            }
        }
    }
    Ok(seen.into_iter().map(|i| es[i].clone()).collect())
}

pub fn layout(edges: &Edges, root: &str) -> BTreeMap<String, (usize, usize)> {
    let mut g = DiGraphMap::<&str, ()>::new();
    for (a, b) in edges.keys() {
        g.add_edge(a, b, ());
    }
    let mut pos = BTreeMap::new();
    let mut levels = BTreeMap::new();
    let mut starts: Vec<_> = g.nodes().collect();
    starts.sort_by_key(|s| {
        (
            *s != root,
            g.neighbors_directed(*s, petgraph::Incoming).count(),
            *s,
        )
    });
    for start in starts {
        let mut q = VecDeque::from([(start, 0usize)]);
        while let Some((a, d)) = q.pop_front() {
            if pos.contains_key(a) {
                continue;
            }
            let n = levels.entry(d).or_insert(0);
            pos.insert(a.to_string(), (d, *n));
            *n += 1;
            let mut children: Vec<_> = g.neighbors(a).collect();
            children.sort();
            q.extend(children.into_iter().map(|b| (b, d + 1)));
        }
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_row(
        id: &str,
        owner: &str,
        src: &str,
        dst: &str,
        currency: &str,
        stamp: &str,
        amount: i64,
    ) -> Row {
        Row {
            id: id.into(),
            owner: owner.into(),
            src: src.into(),
            dst: dst.into(),
            currency: currency.into(),
            stamp: stamp.into(),
            amount,
            after: None,
            evidence: id.into(),
            note: String::new(),
        }
    }

    #[test]
    fn exact() {
        assert_eq!(cents("-0.01"), Some(-1));
        assert_eq!(cents("1.234"), None);
        assert_eq!(cents("92233720368547758.08"), None);
    }

    #[test]
    fn exhaustive() {
        for b in 0..16 {
            for l in 0..=b {
                for u in l..=b {
                    for p in 0..=b {
                        let mut paid = vec![];
                        let mut left = vec![];
                        for source in l..=u {
                            for x in 0..=p {
                                if x <= source && p - x <= b - source {
                                    paid.push(x);
                                    left.push(source - x)
                                }
                            }
                        }
                        let span =
                            |v: Vec<i64>| (*v.iter().min().unwrap(), *v.iter().max().unwrap());
                        assert_eq!(bounds(b, p, l, u), Some((span(paid), span(left))));
                    }
                }
            }
        }
    }

    /// P2 红线测试：同日同秒同额两笔真实付款绝不会被压成一笔，也不得以文件顺序抢占配对。
    #[test]
    fn double_real_payments_never_compressed_or_auto_grabbed() {
        let a1 = mk_row(
            "batchA:2",
            "A",
            "A",
            "B",
            "CNY",
            "2025-06-01 10:00:00",
            10_000_000,
        );
        let a2 = mk_row(
            "batchA:3",
            "A",
            "A",
            "B",
            "CNY",
            "2025-06-01 10:00:00",
            10_000_000,
        );
        let cfg = MatchConfig::default();

        // 单方 A 侧：两笔同批真实付款必须保持 2 笔 20 万，零候选、零 pending
        let only_a = vec![a1.clone(), a2.clone()];
        assert!(find_candidates(&only_a, &[], cfg).is_empty());
        let es_a = resolve_events(&only_a, &[], cfg);
        assert_eq!(es_a.len(), 2);
        assert!(es_a.iter().all(|e| !e.pending));
        assert_eq!(total(&es_a), 20_000_000);

        // 补入 B 侧对应两笔 10 万收款 -> 2×2 四组候选并列，全部 pending，绝不报成 40 万或抢占 (a1,b1)
        let b1 = mk_row(
            "batchB:2",
            "B",
            "A",
            "B",
            "CNY",
            "2025-06-01 10:00:00",
            10_000_000,
        );
        let b2 = mk_row(
            "batchB:3",
            "B",
            "A",
            "B",
            "CNY",
            "2025-06-01 10:00:00",
            10_000_000,
        );
        let both = vec![a1.clone(), a2.clone(), b1.clone(), b2.clone()];
        let cands = find_candidates(&both, &[], cfg);
        assert_eq!(cands.len(), 4);
        let es_both = resolve_events(&both, &[], cfg);
        assert!(es_both.iter().all(|e| e.pending));
        assert!(project(&es_both).is_empty());

        // 人工任选交叉配对 (a1, b2)（非文件顺序）并保留理由 -> 剩余 (a2, b1) 仍待核
        let d1 = Decision {
            a: a1.id.clone(),
            b: b2.id.clone(),
            kind: ReviewKind::Confirmed,
            reason: "回单号交叉一致".into(),
        };
        let rem = find_candidates(&both, &[d1.clone()], cfg);
        assert_eq!(rem.len(), 1);
        assert_eq!(
            (rem[0].a.as_str(), rem[0].b.as_str()),
            ("batchA:3", "batchB:2")
        );

        // 确认第二对 (a2, b1) -> 4 条观察合并为 2 笔事件、1 条边 20 万
        let d2 = Decision {
            a: a2.id.clone(),
            b: b1.id.clone(),
            kind: ReviewKind::Confirmed,
            reason: "第二笔回单一致".into(),
        };
        let es_done = resolve_events(&both, &[d1.clone(), d2], cfg);
        assert_eq!(es_done.len(), 2);
        assert!(es_done.iter().all(|e| !e.pending && e.refs.len() == 2));
        let edges = project(&es_done);
        let ab = &edges[&("A".into(), "B".into())];
        assert_eq!((ab.len(), total(ab)), (2, 20_000_000));

        // 撤销全部决定 -> 恢复 4 组候选与全部 pending
        assert_eq!(find_candidates(&both, &[], cfg).len(), 4);
    }

    #[test]
    fn same_side_cross_batch_duplicate_confirm_distinct_and_undo() {
        let r1 = mk_row(
            "batch1:2",
            "A",
            "A",
            "B",
            "CNY",
            "2025-06-02 10:00:00",
            60_000_000,
        );
        let r2 = mk_row(
            "batch2:2",
            "A",
            "A",
            "B",
            "CNY",
            "2025-06-02 10:00:00",
            60_000_000,
        );
        let rows = vec![r1.clone(), r2.clone()];
        let cfg = MatchConfig::default();

        // 跨批次同方重报被检出并挂起，防止重复计为 120 万
        let cands = find_candidates(&rows, &[], cfg);
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].kind, CandidateKind::SameSideDuplicate);
        assert!(resolve_events(&rows, &[], cfg).iter().all(|e| e.pending));

        // 确认为同一笔重报 -> 合并为 1 笔 60 万，保留 2 批原行
        let confirm = Decision {
            a: r1.id.clone(),
            b: r2.id.clone(),
            kind: ReviewKind::Confirmed,
            reason: "跨期重叠导出同笔重报".into(),
        };
        let es_conf = resolve_events(&rows, &[confirm], cfg);
        assert_eq!(es_conf.len(), 1);
        assert_eq!(es_conf[0].refs.len(), 2);
        assert_eq!(total(&es_conf), 60_000_000);

        // 改为标为不同笔 -> 解除挂起，计为 2 笔 120 万
        let distinct = Decision {
            a: r1.id.clone(),
            b: r2.id.clone(),
            kind: ReviewKind::Distinct,
            reason: "核对银行回单确为两笔独立付款".into(),
        };
        assert!(find_candidates(&rows, &[distinct.clone()], cfg).is_empty());
        let es_dist = resolve_events(&rows, &[distinct], cfg);
        assert_eq!(es_dist.len(), 2);
        assert!(es_dist.iter().all(|e| !e.pending));
        assert_eq!(total(&es_dist), 120_000_000);
    }

    #[test]
    fn candidate_index_filters_by_currency_and_date_range() {
        let a = mk_row(
            "b1:2",
            "A",
            "A",
            "B",
            "CNY",
            "2025-06-01 23:55:00",
            50_000_000,
        );
        let b_next = mk_row(
            "b2:2",
            "B",
            "A",
            "B",
            "CNY",
            "2025-06-02 00:05:00",
            50_000_000,
        );
        let b_far = mk_row(
            "b3:2",
            "B",
            "A",
            "B",
            "CNY",
            "2025-06-04 10:00:00",
            50_000_000,
        );
        let b_usd = mk_row(
            "b4:2",
            "B",
            "A",
            "B",
            "USD",
            "2025-06-01 23:55:00",
            50_000_000,
        );
        let rows = vec![a, b_next, b_far, b_usd];

        let cands = find_candidates(&rows, &[], MatchConfig::default());
        assert_eq!(cands.len(), 1);
        assert_eq!(
            (cands[0].a.as_str(), cands[0].b.as_str(), cands[0].day_gap),
            ("b1:2", "b2:2", 1)
        );
    }
}
