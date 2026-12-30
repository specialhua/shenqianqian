//! All amounts are CNY fen. Observations survive a two-sided match.
use petgraph::graphmap::DiGraphMap;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
#[derive(Clone, Debug)]
pub struct Row {
    pub id: String,
    pub owner: String,
    pub src: String,
    pub dst: String,
    pub stamp: String,
    pub amount: i64,
    pub after: Option<i64>,
    pub evidence: String,
    pub note: String,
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
pub fn mirrors(a: &Row, b: &Row) -> bool {
    a.owner != b.owner
        && a.src == b.src
        && a.dst == b.dst
        && a.amount == b.amount
        && named(&a.src)
        && named(&a.dst)
        && a.stamp.get(..10) == b.stamp.get(..10)
}
#[derive(Clone, Debug)]
pub struct Event {
    pub row: Row,
    pub refs: Vec<Row>,
    pub pending: bool,
}
pub fn events(rows: &[Row], links: &[(String, String)]) -> Vec<Event> {
    let by_id: BTreeMap<_, _> = rows.iter().map(|r| (&r.id, r)).collect();
    let mut used = BTreeSet::new();
    let mut out = vec![];
    for (a, b) in links {
        if let (Some(x), Some(y)) = (by_id.get(a), by_id.get(b)) {
            if mirrors(x, y) && !used.contains(a) && !used.contains(b) {
                used.insert(a);
                used.insert(b);
                let (p, q) = if x.owner == x.src { (*x, *y) } else { (*y, *x) };
                out.push(Event {
                    row: p.clone(),
                    refs: vec![p.clone(), q.clone()],
                    pending: false,
                });
            }
        }
    }
    let rest: Vec<_> = rows.iter().filter(|r| !used.contains(&r.id)).collect();
    for r in &rest {
        let pending = rest.iter().any(|o| mirrors(r, o));
        out.push(Event {
            row: (*r).clone(),
            refs: vec![(*r).clone()],
            pending,
        });
    }
    out.sort_by_key(|e| (e.row.stamp.clone(), e.row.id.clone()));
    out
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
}
