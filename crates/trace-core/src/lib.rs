//! All amounts are CNY fen (or minor units of `currency`). Observations survive a two-sided
//! or same-side duplicate resolution. Never auto-merge ambiguous candidates by file order.
//!
//! P2.6 增强：
//! - 同方重报（Layer 1）与双方镜像（Layer 2）分层，单笔事件支持 1/2/3/4+ 条证据，
//!   同时以 `(owner, batch_id)` 互斥严守“同批真实双笔绝不压缩”红线；
//! - 候选桶按 `(币种, 付款方, 收款方, 金额)` 分桶并在桶内按日期滑窗扫描；
//! - `forward` 按 `src` 建立日期有序索引并用二分定位，消除 O(E^2) 全表扫描；
//! - `Row` 明确区分原序 (`orig_seq`)、时间 (`stamp`)、账面序 (`ledger_seq`) 与结构化来源/卡号/参考号/扩展字段 (`meta`)。

pub mod diff;
pub mod graph;
pub mod identity;
pub use diff::{
    compute_run_diff, EdgeDiffEntry, EventEvidenceChange, RunEventSnapshot, RunSnapshot,
    TaskRunDiff,
};
pub use graph::{
    compute_set_stats, format_edge_detail, format_node_detail, format_node_detail_with_rendered,
    parse_valid_iso_date, project_three_tier, project_three_tier_with_identity, CardFilter,
    DirectedEdge, GraphFilter, GraphProjection, SetStats,
};
pub use identity::{
    classify_unlinkable_account, mask_id_number, resolve_counterparty_clues,
    resolve_counterparty_clues_from_events, validate_complete_id_number, ConfirmedAccountIdentity,
    ConfirmedCardBinding, CounterpartyClue, CounterpartyClueStatus, IdentityContext,
};

use petgraph::graphmap::DiGraphMap;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowMeta {
    pub source_id: String,
    pub orig_sheet: String,
    pub orig_row: Option<i64>,
    pub orig_page: String,
    pub page_seq: String,
    pub verify_status: String,
    pub self_card: String,
    pub counter_name: String,
    pub counter_bank: String,
    pub bank_ref: String,
    pub summary: String,
    pub extra_fields: BTreeMap<String, String>,
}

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
    /// 原表/原文件中的顺序编号（1-based），绝不因余额链重排而丢失。
    pub orig_seq: i64,
    /// 经余额链唯一闭环或顺序校验确认的账面入账序（1-based）；未闭环/存在隔离断口时为 None。
    pub ledger_seq: Option<i64>,
    /// 结构化来源、卡号、参考号与扩展线索字段。
    pub meta: RowMeta,
    pub evidence: String,
    pub note: String,
}

impl Row {
    pub fn batch_id(&self) -> &str {
        self.id.split_once(':').map(|(b, _)| b).unwrap_or(&self.id)
    }
}

/// 零依赖、确定性的 `BTreeMap<String, String>` JSON 对象编码器（用于 SQLite 结构化扩展字段存储）。
pub fn encode_string_map_json(map: &BTreeMap<String, String>) -> String {
    fn escape_json_str(s: &str, out: &mut String) {
        out.push('"');
        for ch in s.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    out.push_str(&format!("\\u{:04x}", c as u32));
                }
                c => out.push(c),
            }
        }
        out.push('"');
    }
    let mut out = String::from("{");
    for (idx, (k, v)) in map.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        escape_json_str(k, &mut out);
        out.push(':');
        escape_json_str(v, &mut out);
    }
    out.push('}');
    out
}

/// 零依赖的 JSON 对象（字符串键值）解码器，与 `encode_string_map_json` 严格互逆。
pub fn decode_string_map_json(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let bytes = raw.as_bytes();
    let mut pos = 0usize;
    let skip_ws = |p: &mut usize| {
        while *p < bytes.len() && bytes[*p].is_ascii_whitespace() {
            *p += 1;
        }
    };
    let parse_str = |p: &mut usize| -> Result<String, String> {
        skip_ws(p);
        if bytes.get(*p) != Some(&b'"') {
            return Err("JSON 字符串缺少起始引号".into());
        }
        *p += 1;
        let mut s = String::new();
        while *p < bytes.len() {
            let b = bytes[*p];
            if b == b'"' {
                *p += 1;
                return Ok(s);
            }
            if b == b'\\' {
                *p += 1;
                let esc = *bytes.get(*p).ok_or("JSON 转义意外结束")?;
                *p += 1;
                match esc {
                    b'"' => s.push('"'),
                    b'\\' => s.push('\\'),
                    b'/' => s.push('/'),
                    b'n' => s.push('\n'),
                    b'r' => s.push('\r'),
                    b't' => s.push('\t'),
                    b'b' => s.push('\u{0008}'),
                    b'f' => s.push('\u{000C}'),
                    b'u' => {
                        let hex = raw.get(*p..*p + 4).ok_or("JSON \\u 转义长度不足")?;
                        let code = u32::from_str_radix(hex, 16).map_err(|_| "JSON \\u 编码无效")?;
                        let ch = char::from_u32(code).ok_or("JSON Unicode 码点无效")?;
                        s.push(ch);
                        *p += 4;
                    }
                    _ => return Err("不支持的 JSON 转义字符".into()),
                }
            } else {
                let ch = raw[*p..].chars().next().ok_or("JSON UTF-8 字符无效")?;
                s.push(ch);
                *p += ch.len_utf8();
            }
        }
        Err("JSON 字符串未闭合".into())
    };

    skip_ws(&mut pos);
    if pos >= bytes.len() {
        return Ok(BTreeMap::new());
    }
    if bytes.get(pos) != Some(&b'{') {
        return Err("扩展字段 JSON 必须为对象".into());
    }
    pos += 1;
    let mut map = BTreeMap::new();
    skip_ws(&mut pos);
    if bytes.get(pos) == Some(&b'}') {
        return Ok(map);
    }
    loop {
        let k = parse_str(&mut pos)?;
        skip_ws(&mut pos);
        if bytes.get(pos) != Some(&b':') {
            return Err("JSON 对象缺少冒号".into());
        }
        pos += 1;
        let v = parse_str(&mut pos)?;
        map.insert(k, v);
        skip_ws(&mut pos);
        match bytes.get(pos) {
            Some(&b',') => {
                pos += 1;
            }
            Some(&b'}') => {
                pos += 1;
                skip_ws(&mut pos);
                if pos != bytes.len() {
                    return Err("JSON 对象后存在多余字符".into());
                }
                break;
            }
            _ => return Err("JSON 对象缺少逗号或闭合括号".into()),
        }
    }
    Ok(map)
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

/// 判定两条观察是否构成合法的双方镜像候选或同方跨批重报候选（默认不启用跨卡身份归一）。
/// 红线：同一批次/文件内的两笔真实同额付款绝不会被识别为同方重报！
pub fn classify_pair(a: &Row, b: &Row, cfg: MatchConfig) -> Option<(CandidateKind, i64)> {
    classify_pair_with_identity(a, b, cfg, &IdentityContext::default())
}

/// 在已人工确认的身份上下文（`IdentityContext`）下判定双方镜像或同方重报候选：
/// - 仅在卡-账归属已人工确认且交易日期落于有效期 `[valid_from, valid_to]` 内时跨卡/主账号召回；
/// - 绝不修改原行 `owner / src / dst / self_card`，绝不自动合并，仍须人工复核；
/// - 红线：同一批次/文件内的两笔真实同额付款绝不会被识别为同方重报！
pub fn classify_pair_with_identity(
    a: &Row,
    b: &Row,
    cfg: MatchConfig,
    id_ctx: &IdentityContext,
) -> Option<(CandidateKind, i64)> {
    if a.id == b.id
        || a.currency != b.currency
        || a.amount != b.amount
        || !named(&a.src)
        || !named(&a.dst)
        || !named(&b.src)
        || !named(&b.dst)
    {
        return None;
    }
    let src_a = id_ctx.canonical_account_on_date(&a.src, &a.stamp);
    let dst_a = id_ctx.canonical_account_on_date(&a.dst, &a.stamp);
    let src_b = id_ctx.canonical_account_on_date(&b.src, &b.stamp);
    let dst_b = id_ctx.canonical_account_on_date(&b.dst, &b.stamp);
    if src_a != src_b || dst_a != dst_b {
        return None;
    }

    let da = parse_day_number(&a.stamp)?;
    let db = parse_day_number(&b.stamp)?;
    let day_gap = (da - db).abs();

    let owner_a = id_ctx.canonical_account_on_date(&a.owner, &a.stamp);
    let owner_b = id_ctx.canonical_account_on_date(&b.owner, &b.stamp);

    if owner_a != owner_b {
        let opposite_sides =
            (owner_a == src_a && owner_b == dst_b) || (owner_a == dst_a && owner_b == src_b);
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
    /// 持久化稳定事件 ID（P4：跨补录、重跑与重启保持同一笔交易身份；纯内存态回退到 `event_id()`）。
    pub stable_id: String,
    pub row: Row,
    pub refs: Vec<Row>,
    pub pending: bool,
}

impl Event {
    /// 基于观察 ID 集合的确定性标识，供三层投影按事件去重计一次。
    pub fn event_id(&self) -> String {
        let mut ids: Vec<&str> = self.refs.iter().map(|r| r.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            self.row.id.clone()
        } else {
            ids.join("|")
        }
    }

    /// 跨版本/跨补录稳定事件 ID（优先返回持久化 `stable_id`，为空时回退 `event_id()`）。
    pub fn stable_event_id(&self) -> String {
        if !self.stable_id.trim().is_empty() {
            self.stable_id.clone()
        } else {
            self.event_id()
        }
    }
}

fn canonical_candidate_order<'a>(
    x: &'a Row,
    y: &'a Row,
    kind: CandidateKind,
    id_ctx: &IdentityContext,
) -> (&'a Row, &'a Row) {
    match kind {
        CandidateKind::TwoSidedMirror => {
            if id_ctx.canonical_account_on_date(&x.owner, &x.stamp)
                == id_ctx.canonical_account_on_date(&x.src, &x.stamp)
            {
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

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            if ra < rb {
                self.parent[rb] = ra;
            } else {
                self.parent[ra] = rb;
            }
        }
    }
}

struct EventGroup<'a> {
    payer_rows: Vec<&'a Row>,
    payee_rows: Vec<&'a Row>,
    all_rows: Vec<&'a Row>,
    min_day: Option<i64>,
    max_day: Option<i64>,
}

impl<'a> EventGroup<'a> {
    fn from_rows(mut rows: Vec<&'a Row>, id_ctx: &IdentityContext) -> Self {
        rows.sort_by(|x, y| {
            let side_x = if id_ctx.canonical_account_on_date(&x.owner, &x.stamp)
                == id_ctx.canonical_account_on_date(&x.src, &x.stamp)
            {
                0u8
            } else {
                1u8
            };
            let side_y = if id_ctx.canonical_account_on_date(&y.owner, &y.stamp)
                == id_ctx.canonical_account_on_date(&y.src, &y.stamp)
            {
                0u8
            } else {
                1u8
            };
            (side_x, &x.stamp, &x.id).cmp(&(side_y, &y.stamp, &y.id))
        });
        let mut payer_rows = Vec::new();
        let mut payee_rows = Vec::new();
        let mut min_day: Option<i64> = None;
        let mut max_day: Option<i64> = None;
        for &r in &rows {
            let c_owner = id_ctx.canonical_account_on_date(&r.owner, &r.stamp);
            let c_src = id_ctx.canonical_account_on_date(&r.src, &r.stamp);
            let c_dst = id_ctx.canonical_account_on_date(&r.dst, &r.stamp);
            if c_owner == c_src {
                payer_rows.push(r);
            } else if c_owner == c_dst {
                payee_rows.push(r);
            }
            if let Some(d) = parse_day_number(&r.stamp) {
                min_day = Some(min_day.map_or(d, |cur| cur.min(d)));
                max_day = Some(max_day.map_or(d, |cur| cur.max(d)));
            }
        }
        Self {
            payer_rows,
            payee_rows,
            all_rows: rows,
            min_day,
            max_day,
        }
    }

    fn is_two_sided(&self) -> bool {
        !self.payer_rows.is_empty() && !self.payee_rows.is_empty()
    }

    fn rep(&self) -> &'a Row {
        self.all_rows[0]
    }
}

/// 检验两组观察是否满足“同方重报 / 双方镜像”分层合并条件：
/// 1. 绝不允许合并包含相同 `(canonical_owner, batch_id)` 的两组（保护同批真实双笔付款不被压缩）；
/// 2. 绝不允许合并存在 `Distinct` 决定的任意两端；
/// 3. 组间所有跨组行对必须均满足 `classify_pair_with_identity`；
/// 4. 分层：若两组存在同侧重叠（双方均有付方行或均有收方行），则归为 `SameSideDuplicate` 层；
///    否则（一组仅付方、一组仅收方）归为 `TwoSidedMirror` 层。
fn classify_group_merge<'a>(
    g1: &EventGroup<'a>,
    g2: &EventGroup<'a>,
    distinct_pairs: &BTreeSet<(&str, &str)>,
    cfg: MatchConfig,
    id_ctx: &IdentityContext,
) -> Option<(&'a Row, &'a Row, CandidateKind, i64)> {
    for &u in &g1.all_rows {
        let cu = id_ctx.canonical_account_on_date(&u.owner, &u.stamp);
        for &v in &g2.all_rows {
            if distinct_pairs.contains(&pair_key(&u.id, &v.id)) {
                return None;
            }
            let cv = id_ctx.canonical_account_on_date(&v.owner, &v.stamp);
            if cu == cv && u.batch_id() == v.batch_id() {
                return None;
            }
            classify_pair_with_identity(u, v, cfg, id_ctx)?;
        }
    }

    let both_payer = !g1.payer_rows.is_empty() && !g2.payer_rows.is_empty();
    let both_payee = !g1.payee_rows.is_empty() && !g2.payee_rows.is_empty();

    if both_payer || both_payee {
        let (x, y) = if both_payer {
            (g1.payer_rows[0], g2.payer_rows[0])
        } else {
            (g1.payee_rows[0], g2.payee_rows[0])
        };
        let (_, gap) = classify_pair_with_identity(x, y, cfg, id_ctx)?;
        let (first, second) =
            canonical_candidate_order(x, y, CandidateKind::SameSideDuplicate, id_ctx);
        Some((first, second, CandidateKind::SameSideDuplicate, gap))
    } else if !g1.payer_rows.is_empty() && !g2.payee_rows.is_empty() {
        let (x, y) = (g1.payer_rows[0], g2.payee_rows[0]);
        let (_, gap) = classify_pair_with_identity(x, y, cfg, id_ctx)?;
        Some((x, y, CandidateKind::TwoSidedMirror, gap))
    } else if !g2.payer_rows.is_empty() && !g1.payee_rows.is_empty() {
        let (x, y) = (g2.payer_rows[0], g1.payee_rows[0]);
        let (_, gap) = classify_pair_with_identity(x, y, cfg, id_ctx)?;
        Some((x, y, CandidateKind::TwoSidedMirror, gap))
    } else {
        None
    }
}

fn build_groups<'a>(
    rows: &'a [Row],
    decisions: &'a [Decision],
    cfg: MatchConfig,
    id_ctx: &IdentityContext,
) -> (Vec<EventGroup<'a>>, BTreeSet<(&'a str, &'a str)>) {
    let idx_by_id: BTreeMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (r.id.as_str(), i))
        .collect();
    let mut distinct_pairs: BTreeSet<(&'a str, &'a str)> = BTreeSet::new();
    for d in decisions {
        if d.kind == ReviewKind::Distinct {
            distinct_pairs.insert(pair_key(d.a.as_str(), d.b.as_str()));
        }
    }

    let mut uf = UnionFind::new(rows.len());
    let mut members: Vec<Vec<usize>> = (0..rows.len()).map(|i| vec![i]).collect();

    for d in decisions {
        if d.kind != ReviewKind::Confirmed {
            continue;
        }
        let (Some(&ia), Some(&ib)) = (idx_by_id.get(d.a.as_str()), idx_by_id.get(d.b.as_str()))
        else {
            continue;
        };
        let ra = uf.find(ia);
        let rb = uf.find(ib);
        if ra == rb {
            continue;
        }
        let ok = members[ra].iter().all(|&u| {
            let ru = &rows[u];
            let cu = id_ctx.canonical_account_on_date(&ru.owner, &ru.stamp);
            members[rb].iter().all(|&v| {
                let rv = &rows[v];
                let cv = id_ctx.canonical_account_on_date(&rv.owner, &rv.stamp);
                !distinct_pairs.contains(&pair_key(&ru.id, &rv.id))
                    && !(cu == cv && ru.batch_id() == rv.batch_id())
                    && classify_pair_with_identity(ru, rv, cfg, id_ctx).is_some()
            })
        });
        if ok {
            uf.union(ra, rb);
            let new_root = uf.find(ra);
            let old_root = if new_root == ra { rb } else { ra };
            let moved = std::mem::take(&mut members[old_root]);
            members[new_root].extend(moved);
        }
    }

    let mut grouped: BTreeMap<usize, Vec<&'a Row>> = BTreeMap::new();
    for (i, r) in rows.iter().enumerate() {
        grouped.entry(uf.find(i)).or_default().push(r);
    }
    let groups: Vec<EventGroup<'a>> = grouped
        .into_values()
        .map(|rs| EventGroup::from_rows(rs, id_ctx))
        .collect();
    (groups, distinct_pairs)
}

/// 校验在当前已确认状态上，是否允许新增一条 `Confirmed` 决定将 `a` 与 `b` 合并为同一事件。
pub fn validate_confirm_decision(
    rows: &[Row],
    decisions: &[Decision],
    a: &str,
    b: &str,
    cfg: MatchConfig,
) -> Result<CandidateKind, String> {
    validate_confirm_decision_with_identity(rows, decisions, a, b, cfg, &IdentityContext::default())
}

pub fn validate_confirm_decision_with_identity(
    rows: &[Row],
    decisions: &[Decision],
    a: &str,
    b: &str,
    cfg: MatchConfig,
    id_ctx: &IdentityContext,
) -> Result<CandidateKind, String> {
    let ra = rows
        .iter()
        .find(|r| r.id == a)
        .ok_or_else(|| "观察不存在".to_owned())?;
    let rb = rows
        .iter()
        .find(|r| r.id == b)
        .ok_or_else(|| "观察不存在".to_owned())?;
    if classify_pair_with_identity(ra, rb, cfg, id_ctx).is_none() {
        return Err("不符合镜像或同方重报候选条件".into());
    }
    let target_key = pair_key(a, b);
    let filtered: Vec<Decision> = decisions
        .iter()
        .filter(|d| !(pair_key(&d.a, &d.b) == target_key && d.kind == ReviewKind::Distinct))
        .cloned()
        .collect();
    let (groups, distinct_pairs) = build_groups(rows, &filtered, cfg, id_ctx);
    let ga_idx = groups
        .iter()
        .position(|g| g.all_rows.iter().any(|r| r.id == a))
        .ok_or_else(|| "观察不存在".to_owned())?;
    let gb_idx = groups
        .iter()
        .position(|g| g.all_rows.iter().any(|r| r.id == b))
        .ok_or_else(|| "观察不存在".to_owned())?;
    if ga_idx == gb_idx {
        return Err("两条观察已归属同一事件，无需重复确认".into());
    }
    let ga = &groups[ga_idx];
    let gb = &groups[gb_idx];
    for &u in &ga.all_rows {
        let cu = id_ctx.canonical_account_on_date(&u.owner, &u.stamp);
        for &v in &gb.all_rows {
            let cv = id_ctx.canonical_account_on_date(&v.owner, &v.stamp);
            if cu == cv && u.batch_id() == v.batch_id() {
                return Err("合并将导致同批次同方两笔真实交易被压成一笔，已按审计红线拒绝".into());
            }
            if distinct_pairs.contains(&pair_key(&u.id, &v.id)) {
                return Err("所在事件组内存在已标为不同笔的观察，请先撤销对应不同笔决定".into());
            }
        }
    }
    let (_, _, kind, _) = classify_group_merge(ga, gb, &distinct_pairs, cfg, id_ctx)
        .ok_or_else(|| "所在事件组跨组日期/金额/币种不满足合并条件".to_owned())?;
    Ok(kind)
}

pub fn find_candidates(rows: &[Row], decisions: &[Decision], cfg: MatchConfig) -> Vec<Candidate> {
    find_candidates_with_identity(rows, decisions, cfg, &IdentityContext::default())
}

/// 按 `(币种, 规范付款方, 规范收款方, 金额)` 分桶并对事件组按日期排序滑窗扫描，
/// 支持已确认卡-账归属的跨卡/主账号候选召回，绝不自动合并或按文件顺序抢占。
pub fn find_candidates_with_identity(
    rows: &[Row],
    decisions: &[Decision],
    cfg: MatchConfig,
    id_ctx: &IdentityContext,
) -> Vec<Candidate> {
    let (groups, distinct_pairs) = build_groups(rows, decisions, cfg, id_ctx);
    let max_gap = cfg.mirror_max_day_gap.max(cfg.same_side_max_day_gap).max(0);

    let mut buckets: BTreeMap<(String, String, String, i64), Vec<usize>> = BTreeMap::new();
    for (g_idx, g) in groups.iter().enumerate() {
        let rep = g.rep();
        if !named(&rep.src) || !named(&rep.dst) || g.min_day.is_none() || g.max_day.is_none() {
            continue;
        }
        let canon_src = id_ctx.canonical_account_on_date(&rep.src, &rep.stamp);
        let canon_dst = id_ctx.canonical_account_on_date(&rep.dst, &rep.stamp);
        buckets
            .entry((rep.currency.clone(), canon_src, canon_dst, rep.amount))
            .or_default()
            .push(g_idx);
    }

    let mut out = Vec::new();
    for mut g_indices in buckets.into_values() {
        if g_indices.len() < 2 {
            continue;
        }
        g_indices.sort_by(|&a, &b| {
            let ga = &groups[a];
            let gb = &groups[b];
            (ga.min_day, &ga.rep().id).cmp(&(gb.min_day, &gb.rep().id))
        });

        for i in 0..g_indices.len() {
            let gi = &groups[g_indices[i]];
            let gi_max_day = gi.max_day.unwrap();
            for &idx_j in &g_indices[(i + 1)..] {
                let gj = &groups[idx_j];
                let gj_min_day = gj.min_day.unwrap();
                if gj_min_day > gi_max_day + max_gap {
                    break;
                }
                if let Some((first, second, kind, day_gap)) =
                    classify_group_merge(gi, gj, &distinct_pairs, cfg, id_ctx)
                {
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
    resolve_events_with_identity(rows, decisions, cfg, &IdentityContext::default())
}

pub fn resolve_events_with_identity(
    rows: &[Row],
    decisions: &[Decision],
    cfg: MatchConfig,
    id_ctx: &IdentityContext,
) -> Vec<Event> {
    let (groups, _) = build_groups(rows, decisions, cfg, id_ctx);
    let active_candidates = find_candidates_with_identity(rows, decisions, cfg, id_ctx);

    let mut group_of_row: BTreeMap<&str, usize> = BTreeMap::new();
    for (g_idx, g) in groups.iter().enumerate() {
        for r in &g.all_rows {
            group_of_row.insert(r.id.as_str(), g_idx);
        }
    }

    let mut pending_groups: BTreeSet<usize> = BTreeSet::new();
    for c in &active_candidates {
        let (Some(&ga), Some(&gb)) = (
            group_of_row.get(c.a.as_str()),
            group_of_row.get(c.b.as_str()),
        ) else {
            continue;
        };
        if c.kind == CandidateKind::SameSideDuplicate {
            let a_two = groups[ga].is_two_sided();
            let b_two = groups[gb].is_two_sided();
            match (a_two, b_two) {
                (true, false) => {
                    pending_groups.insert(gb);
                    continue;
                }
                (false, true) => {
                    pending_groups.insert(ga);
                    continue;
                }
                _ => {}
            }
        }
        pending_groups.insert(ga);
        pending_groups.insert(gb);
    }

    let mut out = Vec::with_capacity(groups.len());
    for (g_idx, g) in groups.into_iter().enumerate() {
        let pending = pending_groups.contains(&g_idx);
        let refs: Vec<Row> = g.all_rows.into_iter().cloned().collect();
        let row = refs[0].clone();
        let mut ev = Event {
            stable_id: String::new(),
            row,
            refs,
            pending,
        };
        ev.stable_id = ev.event_id();
        out.push(ev);
    }
    out.sort_by(|a, b| (&a.row.stamp, &a.row.id).cmp(&(&b.row.stamp, &b.row.id)));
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

fn strictly_after(later: &str, earlier: &str) -> bool {
    let (Some(ld), Some(ed)) = (later.get(..10), earlier.get(..10)) else {
        return false;
    };
    ld > ed || (later.len() == 19 && earlier.len() == 19 && later > earlier)
}

// Query relation candidates only. Never add path amounts to claim attribution.
// 按付款方 `src` 建立日期升序索引 + 二分定位，避免每跳 O(E) 全量扫描。
pub fn forward(es: &[Event], anchor: &str, hops: usize) -> Result<Vec<Event>, String> {
    forward_with_identity(es, anchor, hops, &IdentityContext::default())
}

pub fn forward_with_identity(
    es: &[Event],
    anchor: &str,
    hops: usize,
    id_ctx: &IdentityContext,
) -> Result<Vec<Event>, String> {
    let start_idx = es
        .iter()
        .position(|e| e.refs.iter().any(|r| r.id == anchor))
        .ok_or("锚点已失效")?;

    // 预建非待核付方支出索引：canonical_src -> Vec<(day_prefix, stamp, event_idx)>（按日期升序）
    let mut outgoing_by_src: BTreeMap<String, Vec<(&str, &str, usize)>> = BTreeMap::new();
    for (j, ev) in es.iter().enumerate() {
        if ev.pending {
            continue;
        }
        if let Some(out_row) = ev.refs.iter().find(|r| {
            id_ctx.canonical_account_on_date(&r.owner, &r.stamp)
                == id_ctx.canonical_account_on_date(&r.src, &r.stamp)
        }) {
            if let Some(day) = out_row.stamp.get(..10) {
                let c_src = id_ctx.canonical_account_on_date(&out_row.src, &out_row.stamp);
                outgoing_by_src
                    .entry(c_src)
                    .or_default()
                    .push((day, out_row.stamp.as_str(), j));
            }
        }
    }
    for list in outgoing_by_src.values_mut() {
        list.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
    }

    let mut todo = VecDeque::from([(start_idx, 0usize)]);
    let mut seen = BTreeSet::new();
    while let Some((a, depth)) = todo.pop_front() {
        if !seen.insert(a) || depth >= hops {
            continue;
        }
        let e = &es[a];
        if e.pending || !named(&e.row.dst) {
            continue;
        }
        let incoming_rows: Vec<&Row> = e
            .refs
            .iter()
            .filter(|r| {
                id_ctx.canonical_account_on_date(&r.owner, &r.stamp)
                    == id_ctx.canonical_account_on_date(&r.dst, &r.stamp)
            })
            .collect();
        if incoming_rows.is_empty() {
            continue;
        }
        let c_dst = id_ctx.canonical_account_on_date(&e.row.dst, &e.row.stamp);
        let Some(cands) = outgoing_by_src.get(&c_dst) else {
            continue;
        };
        let Some(min_inc_day) = incoming_rows.iter().filter_map(|r| r.stamp.get(..10)).min() else {
            continue;
        };
        let pos = cands.partition_point(|&(d, _, _)| d < min_inc_day);
        for &(_, out_stamp, j) in &cands[pos..] {
            if seen.contains(&j) {
                continue;
            }
            if incoming_rows
                .iter()
                .any(|inc| strictly_after(out_stamp, &inc.stamp))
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
            orig_seq: 0,
            ledger_seq: None,
            meta: RowMeta::default(),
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
    fn json_map_roundtrip_handles_unicode_and_escapes() {
        let mut m = BTreeMap::new();
        m.insert("交易渠道".into(), "网银\"直连\"\n测试\\路径".into());
        m.insert("IP地址".into(), "10.0.0.1".into());
        let encoded = encode_string_map_json(&m);
        let decoded = decode_string_map_json(&encoded).unwrap();
        assert_eq!(decoded, m);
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
        // 红线反例：已确认 (a1, b2) 后，试图把同批的 a2 也并入 b2 必须被明确拒绝
        assert!(validate_confirm_decision(&both, &[d1.clone()], &a2.id, &b2.id, cfg).is_err());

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

    /// P2.6 ① 核心回归：同方重报与双方镜像分层，一事件可多证据（3证据/4证据/正反序确认/撤销/真实双笔反例）。
    #[test]
    fn layered_multi_evidence_three_and_four_refs_both_orders_and_undo() {
        let a1 = mk_row("bA1:2", "A", "A", "B", "CNY", "2025-06-02 10:00:00", 10_000);
        let a2 = mk_row("bA2:2", "A", "A", "B", "CNY", "2025-06-02 10:00:00", 10_000);
        let b1 = mk_row("bB1:2", "B", "A", "B", "CNY", "2025-06-02 10:00:00", 10_000);
        let b2 = mk_row("bB2:2", "B", "A", "B", "CNY", "2025-06-02 10:00:00", 10_000);
        let cfg = MatchConfig::default();

        // === 1. 三证据正序：先确认 A1+B1 双方镜像 -> 保留确定边 100 元 1 笔，仅额外单条 A2 待核（不消失也不变 200）；再确认 A1+A2 -> 3 证据只计 100 ===
        let three = vec![a1.clone(), a2.clone(), b1.clone()];
        let d_ab = Decision {
            a: a1.id.clone(),
            b: b1.id.clone(),
            kind: ReviewKind::Confirmed,
            reason: "先核双边镜像".into(),
        };
        let cands_after_ab = find_candidates(&three, &[d_ab.clone()], cfg);
        assert_eq!(cands_after_ab.len(), 1);
        assert_eq!(cands_after_ab[0].kind, CandidateKind::SameSideDuplicate);
        assert_eq!(
            (cands_after_ab[0].a.as_str(), cands_after_ab[0].b.as_str()),
            ("bA1:2", "bA2:2")
        );
        let es_after_ab = resolve_events(&three, &[d_ab.clone()], cfg);
        let ev_ab = es_after_ab
            .iter()
            .find(|e| e.refs.iter().any(|r| r.id == a1.id))
            .unwrap();
        let ev_a2 = es_after_ab
            .iter()
            .find(|e| e.refs.iter().any(|r| r.id == a2.id))
            .unwrap();
        assert!(
            !ev_ab.pending && ev_ab.refs.len() == 2,
            "A+B 已确认镜像后必须保持确定状态，不能整条边消失"
        );
        assert!(
            ev_a2.pending && ev_a2.refs.len() == 1,
            "确认 A+B 后额外单条 A2 必须仍处于待核状态，严禁计成 200"
        );
        let g_after_ab = project(&es_after_ab);
        let ab_edge = &g_after_ab[&("A".into(), "B".into())];
        assert_eq!((ab_edge.len(), total(ab_edge)), (1, 10_000));

        // 校验 A2 先导入 vs A2 后补完全一致（事件数量、pending 分布与投影边逐项一致）
        let three_late_a2 = vec![a1.clone(), b1.clone(), a2.clone()];
        let es_late_a2 = resolve_events(&three_late_a2, &[d_ab.clone()], cfg);
        let g_late_a2 = project(&es_late_a2);
        assert_eq!(
            (
                g_late_a2[&("A".into(), "B".into())].len(),
                total(&g_late_a2[&("A".into(), "B".into())])
            ),
            (1, 10_000)
        );
        assert!(
            es_late_a2
                .iter()
                .find(|e| e.refs.iter().any(|r| r.id == a2.id))
                .unwrap()
                .pending
        );

        let d_aa = Decision {
            a: a1.id.clone(),
            b: a2.id.clone(),
            kind: ReviewKind::Confirmed,
            reason: "再核同方跨批重报".into(),
        };
        assert_eq!(
            validate_confirm_decision(&three, &[d_ab.clone()], &a1.id, &a2.id, cfg).unwrap(),
            CandidateKind::SameSideDuplicate
        );
        let es_3 = resolve_events(&three, &[d_ab.clone(), d_aa.clone()], cfg);
        assert!(find_candidates(&three, &[d_ab.clone(), d_aa.clone()], cfg).is_empty());
        assert_eq!(es_3.len(), 1);
        assert!(!es_3[0].pending);
        assert_eq!(es_3[0].refs.len(), 3);
        assert_eq!(total(&es_3), 10_000);
        let g3 = project(&es_3);
        assert_eq!(total(&g3[&("A".into(), "B".into())]), 10_000);

        // === 2. 三证据反序：先确认 A1+A2 同方重报而尚未确认镜像 -> 双方保守待核，再确认 A1+B1 -> 3 证据只计 100 ===
        let cands_rev = find_candidates(&three, &[d_aa.clone()], cfg);
        assert_eq!(cands_rev.len(), 1);
        assert_eq!(cands_rev[0].kind, CandidateKind::TwoSidedMirror);
        assert_eq!(
            (cands_rev[0].a.as_str(), cands_rev[0].b.as_str()),
            ("bA1:2", "bB1:2")
        );
        let es_rev_pending = resolve_events(&three, &[d_aa.clone()], cfg);
        assert!(es_rev_pending.iter().all(|e| e.pending));
        assert!(project(&es_rev_pending).is_empty());
        let es_rev_done = resolve_events(&three, &[d_aa.clone(), d_ab.clone()], cfg);
        assert_eq!(es_rev_done.len(), 1);
        assert_eq!(es_rev_done[0].refs.len(), 3);
        assert_eq!(total(&es_rev_done), 10_000);

        // 撤销 d_ab（保留 d_aa）-> 恢复 1 组 TwoSidedMirror 候选，两者待核
        let cands_undo = find_candidates(&three, &[d_aa.clone()], cfg);
        assert_eq!(cands_undo.len(), 1);
        assert_eq!(cands_undo[0].kind, CandidateKind::TwoSidedMirror);

        // === 3. 四证据：A1+A2+B1+B2 跨批双向重报 -> 全部合并为 1 事件 4 证据只计 100 ===
        let four = vec![a1.clone(), a2.clone(), b1.clone(), b2.clone()];
        let d_bb = Decision {
            a: b1.id.clone(),
            b: b2.id.clone(),
            kind: ReviewKind::Confirmed,
            reason: "B侧跨批重报".into(),
        };
        let ds_4 = vec![d_ab.clone(), d_aa.clone(), d_bb.clone()];
        assert!(find_candidates(&four, &ds_4, cfg).is_empty());
        let es_4 = resolve_events(&four, &ds_4, cfg);
        assert_eq!(es_4.len(), 1);
        assert!(!es_4[0].pending);
        assert_eq!(es_4[0].refs.len(), 4);
        assert_eq!(total(&es_4), 10_000);

        // 标为不同笔反例：A1+B1 确认，且明确将 A1 与 A2 标为不同笔 -> A2 不再并入，计 2 事件 200
        let d_aa_dist = Decision {
            a: a1.id.clone(),
            b: a2.id.clone(),
            kind: ReviewKind::Distinct,
            reason: "核对回单确属两笔独立交易".into(),
        };
        let es_dist = resolve_events(&three, &[d_ab.clone(), d_aa_dist], cfg);
        assert_eq!(es_dist.len(), 2);
        assert!(es_dist.iter().all(|e| !e.pending));
        assert_eq!(total(&es_dist), 20_000);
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

    /// P2.6 ⑦ 合成规模测试：同桶 6,000 行跨 1,500 天滑窗候选检索 + 6,000 事件索引 forward 时序追踪。
    #[test]
    fn synthetic_scale_candidate_window_and_indexed_forward() {
        let base_day = 2020_i64;
        // 构造 6,000 行落入同一个 (CNY, A, B, 10000) 热桶，但分布在不同日期（每 3 天一对 A+B）
        let mut rows = Vec::with_capacity(6_000);
        for k in 0..3_000usize {
            let year = base_day + (k / 300) as i64;
            let month = ((k % 300) / 28) + 1;
            let day = (k % 28) + 1;
            let stamp = format!("{year:04}-{month:02}-{day:02} 10:00:00");
            rows.push(mk_row(
                &format!("bA:{k}"),
                "A",
                "A",
                "B",
                "CNY",
                &stamp,
                10_000,
            ));
            rows.push(mk_row(
                &format!("bB:{k}"),
                "B",
                "A",
                "B",
                "CNY",
                &stamp,
                10_000,
            ));
        }
        let t0 = std::time::Instant::now();
        let cands = find_candidates(
            &rows,
            &[],
            MatchConfig {
                mirror_max_day_gap: 0,
                same_side_max_day_gap: 0,
            },
        );
        let elapsed_cands = t0.elapsed();
        assert_eq!(cands.len(), 3_000);
        assert!(
            elapsed_cands.as_secs() < 5,
            "滑窗候选检索耗时过长：{elapsed_cands:?}"
        );

        // 构造 6,000 条事件的合成图：1 条 4 跳真实链路 + 5,996 条无关/早于入账时间的干扰事件
        let mut events = Vec::with_capacity(6_000);
        let anchor_row = mk_row("b0:1", "A", "F", "A", "CNY", "2025-06-10 10:00:00", 100_000);
        events.push(Event {
            stable_id: "b0:1".into(),
            row: anchor_row.clone(),
            refs: vec![anchor_row],
            pending: false,
        });
        let hop1_p = mk_row("b1:1", "A", "A", "B", "CNY", "2025-06-11 10:00:00", 80_000);
        let hop1_r = mk_row("b2:1", "B", "A", "B", "CNY", "2025-06-11 10:00:00", 80_000);
        events.push(Event {
            stable_id: "b1:1|b2:1".into(),
            row: hop1_p.clone(),
            refs: vec![hop1_p, hop1_r],
            pending: false,
        });
        let hop2_p = mk_row("b2:2", "B", "B", "C", "CNY", "2025-06-12 10:00:00", 70_000);
        let hop2_r = mk_row("b3:1", "C", "B", "C", "CNY", "2025-06-12 10:00:00", 70_000);
        events.push(Event {
            stable_id: "b2:2|b3:1".into(),
            row: hop2_p.clone(),
            refs: vec![hop2_p, hop2_r],
            pending: false,
        });
        let hop3_p = mk_row("b3:2", "C", "C", "D", "CNY", "2025-06-13 10:00:00", 60_000);
        events.push(Event {
            stable_id: "b3:2".into(),
            row: hop3_p.clone(),
            refs: vec![hop3_p],
            pending: false,
        });
        // 大量早于入账时间的 A/B/C 支出干扰项 + 其他账户干扰项
        for i in 0..5_996usize {
            let (src, dst, stamp) = match i % 3 {
                0 => ("A", "X1", "2025-06-09 09:00:00"), // 早于 F->A，绝不可命中
                1 => ("B", "X2", "2025-06-11 09:59:59"), // 早于 A->B 1 秒，绝不可命中
                _ => ("Z_OTHER", "Z_DST", "2025-06-20 10:00:00"),
            };
            let r = mk_row(&format!("noise:{i}"), src, src, dst, "CNY", stamp, 500);
            events.push(Event {
                stable_id: r.id.clone(),
                row: r.clone(),
                refs: vec![r],
                pending: false,
            });
        }
        let t1 = std::time::Instant::now();
        let reached = forward(&events, "b0:1", 4).unwrap();
        let elapsed_fwd = t1.elapsed();
        assert_eq!(reached.len(), 4);
        assert!(
            elapsed_fwd.as_secs() < 5,
            "索引 forward 追踪耗时过长：{elapsed_fwd:?}"
        );
    }

    /// P4 核心测试 1：已确认且在有效期内的卡-账关系才能召回跨卡/主账号镜像候选，超期或未确认绝不召回，且不修改原行。
    #[test]
    fn p4_confirmed_card_validity_recalls_cross_card_mirror_and_respects_expiry() {
        // A 付给 B 的卡号 622848_B，B 流水以主账号 ACC_B 入账
        let a_valid = mk_row(
            "bA:2",
            "ACC_A",
            "ACC_A",
            "622848_B",
            "CNY",
            "2025-06-02 10:00:00",
            50_000,
        );
        let b_valid = mk_row(
            "bB:2",
            "ACC_B",
            "ACC_A",
            "ACC_B",
            "CNY",
            "2025-06-02 10:00:00",
            50_000,
        );
        // 超出卡有效期（卡有效期至 2025-06-30，本笔在 2025-07-05）
        let a_expired = mk_row(
            "bA:3",
            "ACC_A",
            "ACC_A",
            "622848_B",
            "CNY",
            "2025-07-05 10:00:00",
            60_000,
        );
        let b_expired = mk_row(
            "bB:3",
            "ACC_B",
            "ACC_A",
            "ACC_B",
            "CNY",
            "2025-07-05 10:00:00",
            60_000,
        );
        let rows = vec![
            a_valid.clone(),
            b_valid.clone(),
            a_expired.clone(),
            b_expired.clone(),
        ];
        let cfg = MatchConfig::default();

        // 1. 未确认卡-账关系时：零召回
        assert!(find_candidates(&rows, &[], cfg).is_empty());

        // 2. 人工确认 622848_B 属于 ACC_B，有效期 2025-01-01 ~ 2025-06-30
        let id_ctx = IdentityContext::from_confirmed(
            vec![ConfirmedAccountIdentity {
                account_id: "acct_b".into(),
                ledger_key: "ACC_B".into(),
                master_account: Some("ACC_B".into()),
                principal_id: Some("p_b".into()),
                principal_name: Some("李四".into()),
                principal_verified: true,
            }],
            vec![ConfirmedCardBinding {
                account_id: "acct_b".into(),
                card_no: "622848_B".into(),
                valid_from: "2025-01-01".into(),
                valid_to: "2025-06-30".into(),
            }],
        );
        let cands = find_candidates_with_identity(&rows, &[], cfg, &id_ctx);
        // 仅召回有效期内的一对，越期一对绝不召回，且绝不自动合并（仍须人工确认）
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].a, "bA:2");
        assert_eq!(cands[0].b, "bB:2");
        assert_eq!(cands[0].kind, CandidateKind::TwoSidedMirror);
        // 原行 dst / owner 丝毫未变
        assert_eq!(rows[0].dst, "622848_B");
        assert_eq!(rows[1].owner, "ACC_B");
    }

    /// P4 核心测试 2：任务运行真实差异计算（补 B 确认后新增 B->C 65万、两处证据增加、A->B 2笔 70万不变）。
    #[test]
    fn p4_compute_run_diff_exact_ab_70w_unchanged_two_evidence_and_bc_65w_added() {
        let snap1 = RunSnapshot {
            run_id: 1,
            revision: 1,
            rule_version: "v1.2-p4".into(),
            scope_batches: vec!["hashA".into()],
            known_accounts: vec!["A".into()],
            missing_counterparties: vec!["B".into(), "C".into()],
            events: vec![
                RunEventSnapshot {
                    stable_event_id: "evt_fa".into(),
                    src: "F".into(),
                    dst: "A".into(),
                    currency: "CNY".into(),
                    amount: 100_000_000,
                    stamp: "2025-06-01 10:00:00".into(),
                    pending: false,
                    obs_ids: vec!["hashA:2".into()],
                },
                RunEventSnapshot {
                    stable_event_id: "evt_ab1".into(),
                    src: "A".into(),
                    dst: "B".into(),
                    currency: "CNY".into(),
                    amount: 60_000_000,
                    stamp: "2025-06-02 10:00:00".into(),
                    pending: false,
                    obs_ids: vec!["hashA:3".into()],
                },
                RunEventSnapshot {
                    stable_event_id: "evt_ac".into(),
                    src: "A".into(),
                    dst: "C".into(),
                    currency: "CNY".into(),
                    amount: 30_000_000,
                    stamp: "2025-06-03 10:00:00".into(),
                    pending: false,
                    obs_ids: vec!["hashA:4".into()],
                },
                RunEventSnapshot {
                    stable_event_id: "evt_ab2".into(),
                    src: "A".into(),
                    dst: "B".into(),
                    currency: "CNY".into(),
                    amount: 10_000_000,
                    stamp: "2025-06-04 10:00:00".into(),
                    pending: false,
                    obs_ids: vec!["hashA:5".into()],
                },
            ],
        };
        let snap2 = RunSnapshot {
            run_id: 2,
            revision: 4,
            rule_version: "v1.2-p4".into(),
            scope_batches: vec!["hashA".into(), "hashB".into()],
            known_accounts: vec!["A".into(), "B".into()],
            missing_counterparties: vec!["C".into()],
            events: vec![
                snap1.events[0].clone(),
                RunEventSnapshot {
                    obs_ids: vec!["hashA:3".into(), "hashB:2".into()],
                    ..snap1.events[1].clone()
                },
                snap1.events[2].clone(),
                RunEventSnapshot {
                    obs_ids: vec!["hashA:5".into(), "hashB:3".into()],
                    ..snap1.events[3].clone()
                },
                RunEventSnapshot {
                    stable_event_id: "evt_bc".into(),
                    src: "B".into(),
                    dst: "C".into(),
                    currency: "CNY".into(),
                    amount: 65_000_000,
                    stamp: "2025-06-05 10:00:00".into(),
                    pending: false,
                    obs_ids: vec!["hashB:4".into()],
                },
            ],
        };

        let diff = compute_run_diff(Some(&snap1), &snap2);
        assert_eq!(diff.added_edges.len(), 1);
        assert_eq!(diff.added_edges[0].src, "B");
        assert_eq!(diff.added_edges[0].dst, "C");
        assert_eq!(diff.added_edges[0].curr_amount, 65_000_000);
        assert_eq!(diff.evidence_increased.len(), 2);
        let ab = diff
            .unchanged_amount_edges
            .iter()
            .find(|e| e.src == "A" && e.dst == "B")
            .expect("A->B unchanged");
        assert_eq!(ab.prev_count, 2);
        assert_eq!(ab.curr_count, 2);
        assert_eq!(ab.prev_amount, 70_000_000);
        assert_eq!(ab.curr_amount, 70_000_000);
        assert_eq!(ab.prev_evidence, 2);
        assert_eq!(ab.curr_evidence, 4);
        assert_eq!(diff.filled_counterparties, vec!["B".to_owned()]);
        assert_eq!(diff.remaining_missing_counterparties, vec!["C".to_owned()]);
        let txt = diff.format_report();
        assert!(txt.contains("新增 B → C  650000.00 元"), "{txt}");
        assert!(txt.contains("证据增加（2 处）"), "{txt}");
        assert!(txt.contains("A → B  2 笔 700000.00 元不变"), "{txt}");
    }
}
