//! P3 / P3.1 纯 Rust 关系图场景引擎：
//! - 节点像碰撞体一样自动避让（支持任意节点含固定节点自由拖动、保留抓取偏移、仅动被拖节点、松手零重叠）；
//! - 连线绕开无关节点，尽量减少交叉与重合；双向边严格沿各自右侧法线分离，绝不净额抵消；
//! - 边标签展示「金额 / 笔数 / 时间（多笔日期范围）」并按缩放与拥挤度分级简化，避开节点、其他标签与无关连线；
//! - 35%~250% 缩放全程按实际屏幕矩形处理，命中顺序与绘制顺序严格一致（后绘先中）；
//! - 拖动仅做几何重排与视口重绘（缓存投影、不扫描事件、不格式化详情），支持万笔 40 点流畅拖动；
//! - 支持单点解除固定、撤销移动、主动整理布局（保留固定点）；
//! - 截断统计严格区分「已绘制」与「未绘制」的点数、边数、笔数与金额，与节点详情口径一致。

use slint::{Rgb8Pixel, SharedPixelBuffer};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use trace_core::{layout, yuan, DirectedEdge, GraphProjection};

pub const NODE_W: f32 = 134.0;
pub const NODE_H: f32 = 50.0;
pub const MIN_NODE_SCREEN_W: f32 = 48.0;
pub const MIN_NODE_SCREEN_H: f32 = 24.0;
pub const NODE_COLLIDER_SCREEN_PAD: f32 = 6.0;
pub const NODE_COLLIDER_WORLD_PAD: f32 = 6.0;
pub const LAYER_SPACING_X: f32 = 290.0;
pub const SLOT_SPACING_Y: f32 = 124.0;
pub const DEFAULT_MAX_NODES: usize = 40;
pub const DEFAULT_MAX_EDGES: usize = 120;
const MAX_UNDO_HISTORY: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub pan_x: f32,
    pub pan_y: f32,
    pub zoom: f32,
    pub width: i32,
    pub height: i32,
}

impl Viewport {
    pub fn new(width: i32, height: i32) -> Self {
        Self {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: 1.0,
            width,
            height,
        }
    }

    pub fn world_to_screen(&self, wx: f32, wy: f32) -> (f32, f32) {
        (wx * self.zoom + self.pan_x, wy * self.zoom + self.pan_y)
    }

    pub fn screen_to_world(&self, sx: f32, sy: f32) -> (f32, f32) {
        ((sx - self.pan_x) / self.zoom, (sy - self.pan_y) / self.zoom)
    }

    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        self.pan_x += dx;
        self.pan_y += dy;
    }

    /// 围绕指定屏幕坐标（如画布中心或指针位置）缩放，保持焦点世界坐标稳定。
    pub fn zoom_at(&mut self, factor: f32, screen_cx: f32, screen_cy: f32) {
        let (wx, wy) = self.screen_to_world(screen_cx, screen_cy);
        self.zoom = (self.zoom * factor).clamp(0.35, 2.50);
        self.pan_x = screen_cx - wx * self.zoom;
        self.pan_y = screen_cy - wy * self.zoom;
    }

    /// 当前缩放下单个节点在世界坐标系中的实际碰撞占用宽高（严格对应屏幕矩形）。
    pub fn effective_node_world_size(&self, base_w: f32, base_h: f32) -> (f32, f32) {
        let z = self.zoom.max(0.1);
        let sw = (base_w * z).max(MIN_NODE_SCREEN_W);
        let sh = (base_h * z).max(MIN_NODE_SCREEN_H);
        (sw / z, sh / z)
    }

    /// 自动居中并适配全部可见节点、连线与屏幕固定像素宽度的边标签（单屏以内保持 1.0 清晰度，超宽时自动缩小，确保零裁切）。
    pub fn fit_scene(&mut self, scene: &GraphScene) {
        if scene.nodes.is_empty() {
            self.zoom = 1.0;
            self.pan_x = 0.0;
            self.pan_y = 0.0;
            return;
        }
        let pad = 24.0_f32;
        let avail_w = (self.width as f32 - pad * 2.0).max(80.0);
        let avail_h = (self.height as f32 - pad * 2.0).max(80.0);

        // 先按节点与连线折点求初值缩放，再迭代两次纳入固定屏幕宽度的边标签与最小节点屏幕尺寸，
        // 避免缩放降低后固定像素宽的边标签从右侧或底部溢出画布。
        let mut z = 1.0_f32;
        for _ in 0..3 {
            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;

            for n in &scene.nodes {
                let sw = (n.w * z).max(MIN_NODE_SCREEN_W) / z;
                let sh = (n.h * z).max(MIN_NODE_SCREEN_H) / z;
                min_x = min_x.min(n.wx - sw * 0.5);
                max_x = max_x.max(n.wx + sw * 0.5);
                min_y = min_y.min(n.wy - sh * 0.5);
                max_y = max_y.max(n.wy + sh * 0.5);
            }
            for e in &scene.edges {
                let hw = e.screen_label_w * 0.5 / z;
                let hh = e.screen_label_h * 0.5 / z;
                min_x = min_x.min(e.label_cx - hw);
                max_x = max_x.max(e.label_cx + hw);
                min_y = min_y.min(e.label_cy - hh);
                max_y = max_y.max(e.label_cy + hh);
                for &(px, py) in &e.points {
                    min_x = min_x.min(px);
                    max_x = max_x.max(px);
                    min_y = min_y.min(py);
                    max_y = max_y.max(py);
                }
            }

            let span_x = (max_x - min_x).max(1.0);
            let span_y = (max_y - min_y).max(1.0);
            let next_z = (avail_w / span_x).min(avail_h / span_y).clamp(0.35, 1.0);
            let cx = (min_x + max_x) * 0.5;
            let cy = (min_y + max_y) * 0.5;
            self.zoom = next_z;
            self.pan_x = self.width as f32 * 0.5 - cx * next_z;
            self.pan_y = self.height as f32 * 0.5 - cy * next_z;
            if (next_z - z).abs() < 1e-3 {
                break;
            }
            z = next_z;
        }
    }
}

#[derive(Clone, Debug)]
pub struct LayoutUndoEntry {
    pub pinned_positions: BTreeMap<String, (f32, f32)>,
    pub node_positions: BTreeMap<String, (f32, f32)>,
}

#[derive(Clone, Debug, Default)]
pub struct CanvasLayoutState {
    /// 人工拖动固定的节点世界坐标（按稳定账户 ID 保存，补入新批次后保持不变）
    pub pinned_positions: BTreeMap<String, (f32, f32)>,
    /// 最近一次自动布局坐标缓存（平滑增量）
    pub auto_positions: BTreeMap<String, (f32, f32)>,
    /// 布局/拖动撤销栈（支持撤销拖动、撤销解固、撤销整理布局）
    undo_stack: Vec<LayoutUndoEntry>,
}

impl CanvasLayoutState {
    pub fn pin_node(&mut self, account_id: &str, wx: f32, wy: f32) {
        self.pinned_positions
            .insert(account_id.to_owned(), (wx, wy));
    }

    pub fn unpin_node(&mut self, account_id: &str) -> bool {
        self.pinned_positions.remove(account_id).is_some()
    }

    pub fn unpin_all(&mut self) {
        self.pinned_positions.clear();
        self.auto_positions.clear();
    }

    pub fn clear_all(&mut self) {
        self.pinned_positions.clear();
        self.auto_positions.clear();
        self.undo_stack.clear();
    }

    pub fn is_pinned(&self, account_id: &str) -> bool {
        self.pinned_positions.contains_key(account_id)
    }

    pub fn pinned_count(&self) -> usize {
        self.pinned_positions.len()
    }

    pub fn push_undo(&mut self, scene: &GraphScene) {
        let entry = LayoutUndoEntry {
            pinned_positions: self.pinned_positions.clone(),
            node_positions: scene
                .nodes
                .iter()
                .map(|n| (n.id.clone(), (n.wx, n.wy)))
                .collect(),
        };
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(entry);
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn pop_undo(&mut self) -> Option<LayoutUndoEntry> {
        self.undo_stack.pop()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneConfig {
    pub max_nodes: usize,
    pub max_edges: usize,
}

impl Default for SceneConfig {
    fn default() -> Self {
        Self {
            max_nodes: DEFAULT_MAX_NODES,
            max_edges: DEFAULT_MAX_EDGES,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeRouteKind {
    Forward,
    BidirectionalSplit,
    BackEdge,
    SelfLoop,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn from_center(cx: f32, cy: f32, w: f32, h: f32) -> Self {
        Self {
            x: cx - w * 0.5,
            y: cy - h * 0.5,
            w,
            h,
        }
    }

    pub fn from_points(pts: &[(f32, f32)]) -> Self {
        if pts.is_empty() {
            return Self {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            };
        }
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &(x, y) in pts {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        Self {
            x: min_x,
            y: min_y,
            w: (max_x - min_x).max(0.0),
            h: (max_y - min_y).max(0.0),
        }
    }

    pub fn inflate(&self, pad: f32) -> Self {
        Self {
            x: self.x - pad,
            y: self.y - pad,
            w: self.w + pad * 2.0,
            h: self.h + pad * 2.0,
        }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn overlaps(&self, other: &Rect, pad: f32) -> bool {
        self.x - pad < other.x + other.w
            && self.x + self.w + pad > other.x
            && self.y - pad < other.y + other.h
            && self.y + self.h + pad > other.y
    }
}

#[derive(Clone, Debug)]
pub struct SceneNode {
    pub label: String,
    pub id: String,
    pub wx: f32,
    pub wy: f32,
    pub w: f32,
    pub h: f32,
    pub pinned: bool,
    /// 项目全量证据中是否已取得本方账簿（不随筛选/任务/隐藏变化）
    pub has_own_ledger: bool,
}

impl SceneNode {
    #[cfg(test)]
    pub fn world_rect(&self) -> Rect {
        Rect::from_center(self.wx, self.wy, self.w, self.h)
    }

    /// 当前缩放下该节点在世界坐标中的实际碰撞体矩形（严格对应 `screen_rect`）。
    pub fn effective_world_rect(&self, vp: &Viewport) -> Rect {
        let (ew, eh) = vp.effective_node_world_size(self.w, self.h);
        Rect::from_center(self.wx, self.wy, ew, eh)
    }

    pub fn screen_rect(&self, vp: &Viewport) -> Rect {
        let (sx, sy) = vp.world_to_screen(self.wx, self.wy);
        Rect::from_center(
            sx,
            sy,
            (self.w * vp.zoom).max(MIN_NODE_SCREEN_W),
            (self.h * vp.zoom).max(MIN_NODE_SCREEN_H),
        )
    }
}

#[derive(Clone, Debug)]
pub struct SceneEdge {
    pub src: String,
    pub dst: String,
    pub route_kind: EdgeRouteKind,
    pub points: Vec<(f32, f32)>,
    pub anchor_mid: (f32, f32),
    pub arrow_tip: (f32, f32),
    pub arrow_dir: (f32, f32),
    /// 三级标签文案（0=全量含YYYY-MM-DD，1=精简含MM-DD，2=紧凑金额+笔数）
    pub label_full: String,
    pub label_medium: String,
    pub label_compact: String,
    /// 当前生效标签与分级（0 / 1 / 2）
    pub label: String,
    pub label_tier: u8,
    pub label_cx: f32,
    pub label_cy: f32,
    pub screen_label_w: f32,
    pub screen_label_h: f32,
    pub has_pending: bool,
}

impl SceneEdge {
    pub fn screen_label_rect(&self, vp: &Viewport) -> Rect {
        let (sx, sy) = vp.world_to_screen(self.label_cx, self.label_cy);
        Rect::from_center(sx, sy, self.screen_label_w, self.screen_label_h)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SceneTruncation {
    pub truncated: bool,
    pub total_nodes: usize,
    pub rendered_nodes: usize,
    pub omitted_nodes: usize,
    pub total_edges: usize,
    pub rendered_edges: usize,
    pub omitted_edges: usize,
    /// 画布实际已绘制事件笔数与金额合计（分）
    pub rendered_event_count: usize,
    pub rendered_amount: i128,
    /// 因画布超限截断而未绘制的事件笔数与金额合计（分）
    pub omitted_event_count: usize,
    pub omitted_amount: i128,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HitTarget {
    EdgeLabel { src: String, dst: String },
    Node { id: String },
    EdgeLine { src: String, dst: String },
}

#[derive(Clone, Debug, Default)]
pub struct GraphScene {
    pub nodes: Vec<SceneNode>,
    pub edges: Vec<SceneEdge>,
    pub truncation: SceneTruncation,
}

fn format_edge_label_tiers(edge: &DirectedEdge) -> (String, String, String) {
    let amt = yuan(edge.amount());
    let cnt = edge.count();
    let suffix = if edge.pending_count > 0 {
        " (+待核)"
    } else {
        ""
    };
    let (date_full, date_short) = match edge.date_range() {
        Some((d1, d2)) if d1 == d2 => {
            let short = d1.get(5..10).unwrap_or(&d1).to_owned();
            (d1, short)
        }
        Some((d1, d2)) => {
            let same_year = d1.len() >= 10 && d2.len() >= 10 && d1[..4] == d2[..4];
            if same_year {
                let full = format!("{d1}~{}", &d2[5..10]);
                let short = format!("{}~{}", &d1[5..10], &d2[5..10]);
                (full, short)
            } else {
                let full = format!("{d1}~{d2}");
                let s1 = d1.get(2..10).unwrap_or(&d1);
                let s2 = d2.get(2..10).unwrap_or(&d2);
                (full, format!("{s1}~{s2}"))
            }
        }
        None => (String::new(), String::new()),
    };

    let label_full = if date_full.is_empty() {
        format!("{amt}元 · {cnt}笔{suffix}")
    } else {
        format!("{amt}元 · {cnt}笔 · {date_full}{suffix}")
    };
    let label_medium = if date_short.is_empty() {
        format!("{amt} · {cnt}笔{suffix}")
    } else {
        format!("{amt} · {cnt}笔 · {date_short}{suffix}")
    };
    let label_compact = format!("{amt} · {cnt}笔{suffix}");
    (label_full, label_medium, label_compact)
}

fn approx_label_screen_size(text: &str, zoom: f32) -> (f32, f32) {
    let mut px = 14.0_f32;
    for ch in text.chars() {
        px += if ch.is_ascii() { 6.8 } else { 12.2 };
    }
    let scale = zoom.clamp(0.85, 1.12);
    let sw = (px * scale).clamp(64.0, 290.0);
    let sh = if zoom < 0.65 { 21.0 } else { 24.0 };
    (sw, sh)
}

fn clip_ray_to_box(
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
    tx: f32,
    ty: f32,
    margin: f32,
) -> (f32, f32) {
    let dx = tx - cx;
    let dy = ty - cy;
    let ew = hw + margin;
    let eh = hh + margin;
    if dx.abs() < 1e-4 && dy.abs() < 1e-4 {
        return (cx + ew, cy);
    }
    let sx = if dx.abs() > 1e-4 {
        ew / dx.abs()
    } else {
        f32::INFINITY
    };
    let sy = if dy.abs() > 1e-4 {
        eh / dy.abs()
    } else {
        f32::INFINITY
    };
    let t = sx.min(sy).min(1.0);
    (cx + dx * t, cy + dy * t)
}

fn segment_intersects_rect(a: (f32, f32), b: (f32, f32), r: &Rect) -> bool {
    let mut t0 = 0.0_f32;
    let mut t1 = 1.0_f32;
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let checks = [
        (-dx, a.0 - r.x),
        (dx, r.x + r.w - a.0),
        (-dy, a.1 - r.y),
        (dy, r.y + r.h - a.1),
    ];
    for (p, q) in checks {
        if p.abs() < 1e-6 {
            if q < 0.0 {
                return false;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                if t > t1 {
                    return false;
                }
                if t > t0 {
                    t0 = t;
                }
            } else {
                if t < t0 {
                    return false;
                }
                if t < t1 {
                    t1 = t;
                }
            }
        }
    }
    t0 <= t1
}

fn polyline_intersects_rect(pts: &[(f32, f32)], r: &Rect) -> bool {
    pts.windows(2)
        .any(|seg| segment_intersects_rect(seg[0], seg[1], r))
}

fn orient(a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

fn points_close(a: (f32, f32), b: (f32, f32), eps: f32) -> bool {
    (a.0 - b.0).abs() <= eps && (a.1 - b.1).abs() <= eps
}

fn segments_properly_cross(a: (f32, f32), b: (f32, f32), c: (f32, f32), d: (f32, f32)) -> bool {
    if points_close(a, c, 2.0)
        || points_close(a, d, 2.0)
        || points_close(b, c, 2.0)
        || points_close(b, d, 2.0)
    {
        return false;
    }
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    ((o1 > 1e-3 && o2 < -1e-3) || (o1 < -1e-3 && o2 > 1e-3))
        && ((o3 > 1e-3 && o4 < -1e-3) || (o3 < -1e-3 && o4 > 1e-3))
}

fn sample_quad_bezier(
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    steps: usize,
) -> Vec<(f32, f32)> {
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let mt = 1.0 - t;
        let x = mt * mt * p0.0 + 2.0 * mt * t * p1.0 + t * t * p2.0;
        let y = mt * mt * p0.1 + 2.0 * mt * t * p1.1 + t * t * p2.1;
        pts.push((x, y));
    }
    pts
}

fn sample_cubic_corridor(
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    steps: usize,
) -> Vec<(f32, f32)> {
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let mt = 1.0 - t;
        let x = mt * mt * mt * p0.0
            + 3.0 * mt * mt * t * p1.0
            + 3.0 * mt * t * t * p2.0
            + t * t * t * p3.0;
        let y = mt * mt * mt * p0.1
            + 3.0 * mt * mt * t * p1.1
            + 3.0 * mt * t * t * p2.1
            + t * t * t * p3.1;
        pts.push((x, y));
    }
    pts
}

fn point_to_segment_dist(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let vx = b.0 - a.0;
    let vy = b.1 - a.1;
    let len2 = vx * vx + vy * vy;
    if len2 < 1e-6 {
        return ((px - a.0).powi(2) + (py - a.1).powi(2)).sqrt();
    }
    let t = (((px - a.0) * vx + (py - a.1) * vy) / len2).clamp(0.0, 1.0);
    let qx = a.0 + t * vx;
    let qy = a.1 + t * vy;
    ((px - qx).powi(2) + (py - qy).powi(2)).sqrt()
}

fn polyline_length(pts: &[(f32, f32)]) -> f32 {
    pts.windows(2)
        .map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt())
        .sum()
}

fn polyline_point_at_fraction(pts: &[(f32, f32)], frac: f32) -> ((f32, f32), (f32, f32)) {
    if pts.is_empty() {
        return ((0.0, 0.0), (1.0, 0.0));
    }
    if pts.len() == 1 {
        return (pts[0], (1.0, 0.0));
    }
    let mut total_len = 0.0_f32;
    let mut seg_lens = Vec::with_capacity(pts.len() - 1);
    for w in pts.windows(2) {
        let l = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
        seg_lens.push(l);
        total_len += l;
    }
    if total_len < 1e-5 {
        return (pts[pts.len() / 2], (1.0, 0.0));
    }
    let target = total_len * frac.clamp(0.0, 1.0);
    let mut acc = 0.0_f32;
    for (i, &l) in seg_lens.iter().enumerate() {
        if (acc + l >= target || i + 1 == seg_lens.len()) && l > 1e-5 {
            let t = ((target - acc) / l).clamp(0.0, 1.0);
            let a = pts[i];
            let b = pts[i + 1];
            let pt = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
            let dir = ((b.0 - a.0) / l, (b.1 - a.1) / l);
            return (pt, dir);
        }
        acc += l;
    }
    (pts[pts.len() / 2], (1.0, 0.0))
}

fn polyline_midpoint(pts: &[(f32, f32)]) -> (f32, f32) {
    polyline_point_at_fraction(pts, 0.5).0
}

fn coarse_segments(pts: &[(f32, f32)]) -> Vec<((f32, f32), (f32, f32))> {
    if pts.len() <= 2 {
        return pts.windows(2).map(|w| (w[0], w[1])).collect();
    }
    let step = (pts.len() - 1).div_ceil(4).max(1);
    let mut out = Vec::with_capacity(5);
    let mut idx = 0usize;
    while idx < pts.len() - 1 {
        let next = (idx + step).min(pts.len() - 1);
        out.push((pts[idx], pts[next]));
        idx = next;
    }
    out
}

/// 碰撞体避让求解：仅移动目标节点至离 `(desired_wx, desired_wy)` 最近且与全部 `others` 零重叠的位置。
/// 若原目标位置无重叠，原样返回 `(desired_wx, desired_wy)`（保证偏心抓取拖动零漂移）。
fn resolve_node_collider(
    desired_wx: f32,
    desired_wy: f32,
    others: &[Rect],
    vp: &Viewport,
) -> (f32, f32) {
    let (ew, eh) = vp.effective_node_world_size(NODE_W, NODE_H);
    let pad = (NODE_COLLIDER_SCREEN_PAD / vp.zoom.max(0.1)).max(NODE_COLLIDER_WORLD_PAD);

    let is_free = |cx: f32, cy: f32| -> bool {
        let cand = Rect::from_center(cx, cy, ew, eh);
        !others.iter().any(|o| cand.overlaps(o, pad))
    };

    if is_free(desired_wx, desired_wy) {
        return (desired_wx, desired_wy);
    }

    let mut best: Option<(f32, f32, f32)> = None;
    let try_update = |best: &mut Option<(f32, f32, f32)>, cx: f32, cy: f32| {
        if is_free(cx, cy) {
            let d2 = (cx - desired_wx).powi(2) + (cy - desired_wy).powi(2);
            if best.is_none_or(|(_, _, bd2)| d2 < bd2) {
                *best = Some((cx, cy, d2));
            }
        }
    };

    let cand_rect = Rect::from_center(desired_wx, desired_wy, ew, eh);
    let eps = 0.75_f32;
    // 1. 优先测试贴边就近推出（上下左右及四角）
    for o in others {
        if !cand_rect.overlaps(o, pad + ew.max(eh)) {
            continue;
        }
        let left_x = o.x - pad - ew * 0.5 - eps;
        let right_x = o.x + o.w + pad + ew * 0.5 + eps;
        let top_y = o.y - pad - eh * 0.5 - eps;
        let bot_y = o.y + o.h + pad + eh * 0.5 + eps;

        try_update(&mut best, left_x, desired_wy);
        try_update(&mut best, right_x, desired_wy);
        try_update(&mut best, desired_wx, top_y);
        try_update(&mut best, desired_wx, bot_y);
        try_update(&mut best, left_x, top_y);
        try_update(&mut best, right_x, top_y);
        try_update(&mut best, left_x, bot_y);
        try_update(&mut best, right_x, bot_y);
    }

    // 2. 多环径向兜底搜索，确保在密集 40 节点簇中也能找到最近无重叠空位
    let step_x = (ew + pad) * 0.35;
    let step_y = (eh + pad) * 0.45;
    const ANGLES: usize = 24;
    for ring in 1..=28 {
        let r = ring as f32;
        for a in 0..ANGLES {
            let theta = (a as f32) * std::f32::consts::TAU / (ANGLES as f32);
            let cx = desired_wx + theta.cos() * step_x * r;
            let cy = desired_wy + theta.sin() * step_y * r;
            try_update(&mut best, cx, cy);
        }
        if let Some((_, _, bd2)) = best {
            let min_next_r = (r + 1.0) * step_y.min(step_x);
            if bd2 <= min_next_r * min_next_r {
                break;
            }
        }
    }

    best.map(|(x, y, _)| (x, y))
        .unwrap_or((desired_wx + ew + pad * 2.0, desired_wy))
}

struct PlacedRoute {
    bbox: Rect,
    segs: Vec<((f32, f32), (f32, f32))>,
    mid: (f32, f32),
}

fn score_candidate_route(
    pts: &[(f32, f32)],
    unrelated_nodes: &[&Rect],
    placed: &[PlacedRoute],
    overlap_tol: f32,
) -> (usize, usize, usize, i32) {
    let mut node_hits = 0usize;
    let cand_bbox = Rect::from_points(pts);
    for &nr in unrelated_nodes {
        if cand_bbox.overlaps(nr, 1.0) && polyline_intersects_rect(pts, nr) {
            node_hits += 1;
        }
    }

    let cand_segs = coarse_segments(pts);
    let cand_mid = polyline_midpoint(pts);
    let mut near_overlaps = 0usize;
    let mut crossings = 0usize;

    for pr in placed {
        if !cand_bbox.overlaps(&pr.bbox, overlap_tol) {
            continue;
        }
        // 中点过近判为重合风险
        let mid_d = ((cand_mid.0 - pr.mid.0).powi(2) + (cand_mid.1 - pr.mid.1).powi(2)).sqrt();
        if mid_d < overlap_tol {
            near_overlaps += 2;
        }
        let mut hit_cross = false;
        let mut hit_near = false;
        for &(a, b) in &cand_segs {
            for &(c, d) in &pr.segs {
                if !hit_cross && segments_properly_cross(a, b, c, d) {
                    hit_cross = true;
                }
                if !hit_near {
                    let mid_ab = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
                    if point_to_segment_dist(mid_ab.0, mid_ab.1, c, d) < overlap_tol * 0.65 {
                        hit_near = true;
                    }
                }
            }
        }
        if hit_cross {
            crossings += 1;
        }
        if hit_near {
            near_overlaps += 1;
        }
    }

    let len_q = (polyline_length(pts) * 0.25).round() as i32;
    (node_hits, near_overlaps, crossings, len_q)
}

fn route_edges_geometry(nodes: &[SceneNode], edges: &mut [SceneEdge], vp: &Viewport) {
    let (ew, eh) = vp.effective_node_world_size(NODE_W, NODE_H);
    let obs_pad = (8.0 / vp.zoom.max(0.1)).max(8.0);
    let overlap_tol = (14.0 / vp.zoom.max(0.1)).max(14.0);

    let coords: BTreeMap<&str, (f32, f32)> = nodes
        .iter()
        .map(|n| (n.id.as_str(), (n.wx, n.wy)))
        .collect();
    let obs_rects: Vec<(&str, Rect)> = nodes
        .iter()
        .map(|n| (n.id.as_str(), n.effective_world_rect(vp).inflate(obs_pad)))
        .collect();
    let edge_keys: BTreeSet<(String, String)> = edges
        .iter()
        .map(|e| (e.src.clone(), e.dst.clone()))
        .collect();

    let mut placed_routes: Vec<PlacedRoute> = Vec::with_capacity(edges.len());

    for edge in edges.iter_mut() {
        let Some(&(x1, y1)) = coords.get(edge.src.as_str()) else {
            continue;
        };
        let Some(&(x2, y2)) = coords.get(edge.dst.as_str()) else {
            continue;
        };

        let unrelated: Vec<&Rect> = obs_rects
            .iter()
            .filter(|(nid, _)| *nid != edge.src.as_str() && *nid != edge.dst.as_str())
            .map(|(_, r)| r)
            .collect();

        let has_reverse =
            edge.src != edge.dst && edge_keys.contains(&(edge.dst.clone(), edge.src.clone()));

        let mut candidates: Vec<(EdgeRouteKind, Vec<(f32, f32)>)> = Vec::new();
        let hw = ew * 0.5;
        let hh = eh * 0.5;

        if edge.src == edge.dst {
            let loop_off = hh.max(32.0) + 38.0;
            let span = hw.min(44.0);
            // 上/下/右/左四方向自环候选
            candidates.push((
                EdgeRouteKind::SelfLoop,
                vec![
                    (x1 - span * 0.55, y1 - hh),
                    (x1 - span, y1 - loop_off),
                    (x1 + span, y1 - loop_off),
                    (x1 + span * 0.55, y1 - hh),
                ],
            ));
            candidates.push((
                EdgeRouteKind::SelfLoop,
                vec![
                    (x1 - span * 0.55, y1 + hh),
                    (x1 - span, y1 + loop_off),
                    (x1 + span, y1 + loop_off),
                    (x1 + span * 0.55, y1 + hh),
                ],
            ));
        } else if has_reverse {
            // 双向对开边：严格沿各自右侧法线分离，绝不合并或抵消，同时支持抬高弧度绕开无关节点
            let dx = x2 - x1;
            let dy = y2 - y1;
            let len = (dx * dx + dy * dy).sqrt().max(1.0);
            let nx = -dy / len;
            let ny = dx / len;
            let anchor_off = (12.0 / vp.zoom.max(0.5)).clamp(10.0, hh * 0.55);
            let base_bow = (len * 0.17).clamp(34.0, 62.0).max(eh * 0.72);
            for mult in [1.0_f32, 1.55, 2.2, 3.0, 3.9] {
                let bow = base_bow * mult;
                let ctrl = ((x1 + x2) * 0.5 + nx * bow, (y1 + y2) * 0.5 + ny * bow);
                let start = clip_ray_to_box(
                    x1 + nx * anchor_off,
                    y1 + ny * anchor_off,
                    hw,
                    hh,
                    ctrl.0,
                    ctrl.1,
                    2.0,
                );
                let end = clip_ray_to_box(
                    x2 + nx * anchor_off,
                    y2 + ny * anchor_off,
                    hw,
                    hh,
                    ctrl.0,
                    ctrl.1,
                    4.0,
                );
                candidates.push((
                    EdgeRouteKind::BidirectionalSplit,
                    sample_quad_bezier(start, ctrl, end, 10),
                ));
            }
            // 三次弧走廊保底（仍严格在右手法线侧）
            let wide_bow = base_bow * 2.8 + eh;
            let p1 = (
                x1 + dx * 0.25 + nx * wide_bow,
                y1 + dy * 0.25 + ny * wide_bow,
            );
            let p2 = (
                x1 + dx * 0.75 + nx * wide_bow,
                y1 + dy * 0.75 + ny * wide_bow,
            );
            let start = clip_ray_to_box(
                x1 + nx * anchor_off,
                y1 + ny * anchor_off,
                hw,
                hh,
                p1.0,
                p1.1,
                2.0,
            );
            let end = clip_ray_to_box(
                x2 + nx * anchor_off,
                y2 + ny * anchor_off,
                hw,
                hh,
                p2.0,
                p2.1,
                4.0,
            );
            candidates.push((
                EdgeRouteKind::BidirectionalSplit,
                sample_cubic_corridor(start, p1, p2, end, 12),
            ));
        } else {
            let dx = x2 - x1;
            let dy = y2 - y1;
            let len = (dx * dx + dy * dy).sqrt().max(1.0);
            let nx = -dy / len;
            let ny = dx / len;
            let is_backward = x2 < x1 - 12.0;

            if !is_backward {
                let start = clip_ray_to_box(x1, y1, hw, hh, x2, y2, 2.0);
                let end = clip_ray_to_box(x2, y2, hw, hh, x1, y1, 4.0);
                candidates.push((EdgeRouteKind::Forward, vec![start, end]));
            }

            // 计算水平区间内所有节点的上下包络，生成上方/下方绕行走廊
            let min_x = x1.min(x2) - hw;
            let max_x = x1.max(x2) + hw;
            let mut band_min_y = y1.min(y2) - hh;
            let mut band_max_y = y1.max(y2) + hh;
            for n in nodes {
                if n.wx >= min_x && n.wx <= max_x {
                    band_min_y = band_min_y.min(n.wy - hh);
                    band_max_y = band_max_y.max(n.wy + hh);
                }
            }
            let route_kind = if is_backward {
                EdgeRouteKind::BackEdge
            } else {
                EdgeRouteKind::Forward
            };

            for step in [1.0_f32, 1.85, 2.8, 3.9] {
                let off = (eh * 0.85 + 22.0) * step;
                // 上走廊（平滑三次走廊，保证长回流边平顺越过全部中间节点）
                let top_y = band_min_y - off;
                let s_top = clip_ray_to_box(x1, y1, hw, hh, x1 + dx * 0.18, top_y, 2.0);
                let e_top = clip_ray_to_box(x2, y2, hw, hh, x2 - dx * 0.18, top_y, 4.0);
                candidates.push((
                    if is_backward {
                        EdgeRouteKind::BackEdge
                    } else {
                        route_kind
                    },
                    sample_cubic_corridor(
                        s_top,
                        (x1 + dx * 0.18, top_y),
                        (x2 - dx * 0.18, top_y),
                        e_top,
                        12,
                    ),
                ));
                // 下走廊
                let bot_y = band_max_y + off;
                let s_bot = clip_ray_to_box(x1, y1, hw, hh, x1 + dx * 0.18, bot_y, 2.0);
                let e_bot = clip_ray_to_box(x2, y2, hw, hh, x2 - dx * 0.18, bot_y, 4.0);
                candidates.push((
                    if is_backward {
                        EdgeRouteKind::BackEdge
                    } else {
                        route_kind
                    },
                    sample_cubic_corridor(
                        s_bot,
                        (x1 + dx * 0.18, bot_y),
                        (x2 - dx * 0.18, bot_y),
                        e_bot,
                        12,
                    ),
                ));
            }

            // 弦法线两侧弧线（兼顾斜向/垂向连线绕避）
            for mag in [52.0_f32, 98.0, 152.0, 215.0] {
                for sign in [1.0_f32, -1.0] {
                    let ctrl = (
                        (x1 + x2) * 0.5 + nx * mag * sign,
                        (y1 + y2) * 0.5 + ny * mag * sign,
                    );
                    let start = clip_ray_to_box(x1, y1, hw, hh, ctrl.0, ctrl.1, 2.0);
                    let end = clip_ray_to_box(x2, y2, hw, hh, ctrl.0, ctrl.1, 4.0);
                    candidates.push((route_kind, sample_quad_bezier(start, ctrl, end, 10)));
                }
            }
        }

        // 评估并择优：0 穿无关节点 > 少重合 > 少交叉 > 短路径
        let mut chosen_kind = EdgeRouteKind::Forward;
        let mut chosen_pts = Vec::new();
        let mut best_score = (usize::MAX, usize::MAX, usize::MAX, i32::MAX);
        for (rk, pts) in candidates {
            let sc = score_candidate_route(&pts, &unrelated, &placed_routes, overlap_tol);
            if sc < best_score {
                best_score = sc;
                chosen_kind = rk;
                chosen_pts = pts;
                if sc.0 == 0 && sc.1 == 0 && sc.2 == 0 {
                    break;
                }
            }
        }

        let arrow_tip = *chosen_pts.last().unwrap_or(&(x2, y2));
        let prev_pt = if chosen_pts.len() >= 2 {
            chosen_pts[chosen_pts.len() - 2]
        } else {
            (x1, y1)
        };
        let adx = arrow_tip.0 - prev_pt.0;
        let ady = arrow_tip.1 - prev_pt.1;
        let alen = (adx * adx + ady * ady).sqrt().max(1e-4);
        let mid = polyline_midpoint(&chosen_pts);

        placed_routes.push(PlacedRoute {
            bbox: Rect::from_points(&chosen_pts),
            segs: coarse_segments(&chosen_pts),
            mid,
        });

        edge.route_kind = chosen_kind;
        edge.points = chosen_pts;
        edge.anchor_mid = mid;
        edge.arrow_tip = arrow_tip;
        edge.arrow_dir = (adx / alen, ady / alen);
    }
}

/// 屏幕空间标签分级与碰撞避让：在 35%~250% 任意缩放下按实际屏幕矩形避开所有节点、其他标签和无关连线。
fn resolve_labels_for_viewport(nodes: &[SceneNode], edges: &mut [SceneEdge], vp: &Viewport) {
    let node_screen_rects: Vec<Rect> = nodes.iter().map(|n| n.screen_rect(vp)).collect();
    let edge_screen_pts: Vec<Vec<(f32, f32)>> = edges
        .iter()
        .map(|e| {
            e.points
                .iter()
                .map(|&(wx, wy)| vp.world_to_screen(wx, wy))
                .collect()
        })
        .collect();
    let edge_screen_bboxes: Vec<Rect> = edge_screen_pts
        .iter()
        .map(|pts| Rect::from_points(pts))
        .collect();

    let preferred_tier: u8 = if vp.zoom >= 0.85 && edges.len() <= 16 {
        0
    } else if vp.zoom >= 0.55 && edges.len() <= 35 {
        1
    } else {
        2
    };

    let mut placed_labels: Vec<Rect> = Vec::with_capacity(edges.len());

    for idx in 0..edges.len() {
        let own_pts = &edge_screen_pts[idx];
        let (mid_s, mid_dir) = polyline_point_at_fraction(own_pts, 0.5);
        let n_x = -mid_dir.1;
        let n_y = mid_dir.0;

        let tiers: [(u8, &str); 3] = [
            (0, edges[idx].label_full.as_str()),
            (1, edges[idx].label_medium.as_str()),
            (2, edges[idx].label_compact.as_str()),
        ];

        // 构造候选屏幕中心（先沿本边若干分位与法线偏移，再螺旋扩圈）
        let mut base_centers: Vec<(f32, f32)> = Vec::with_capacity(96);
        for frac in [0.50_f32, 0.40, 0.60, 0.32, 0.68, 0.24, 0.76] {
            let (pt, dir) = polyline_point_at_fraction(own_pts, frac);
            let pnx = -dir.1;
            let pny = dir.0;
            base_centers.push(pt);
            base_centers.push((pt.0 + pnx * 18.0, pt.1 + pny * 18.0));
            base_centers.push((pt.0 - pnx * 18.0, pt.1 - pny * 18.0));
        }
        base_centers.push((mid_s.0 + n_x * 32.0, mid_s.1 + n_y * 32.0));
        base_centers.push((mid_s.0 - n_x * 32.0, mid_s.1 - n_y * 32.0));

        let mut best_overall: Option<((usize, usize, usize, u8, i32), u8, f32, f32, f32, f32)> =
            None;

        for &(tier, text) in &tiers[preferred_tier as usize..] {
            let (sw, sh) = approx_label_screen_size(text, vp.zoom);
            let mut found_perfect = false;

            let eval = |cx: f32, cy: f32| -> (usize, usize, usize, u8, i32) {
                let cand = Rect::from_center(cx, cy, sw, sh);
                let node_hits = node_screen_rects
                    .iter()
                    .filter(|nr| cand.overlaps(nr, 4.0))
                    .count();
                let label_hits = placed_labels
                    .iter()
                    .filter(|pr| cand.overlaps(pr, 4.0))
                    .count();
                let mut edge_hits = 0usize;
                if node_hits == 0 && label_hits == 0 {
                    let inflated = cand.inflate(2.0);
                    for (j, j_pts) in edge_screen_pts.iter().enumerate() {
                        if j == idx {
                            continue;
                        }
                        if edge_screen_bboxes[j].overlaps(&inflated, 1.0)
                            && polyline_intersects_rect(j_pts, &inflated)
                        {
                            edge_hits += 1;
                        }
                    }
                }
                let dist_q =
                    (((cx - mid_s.0).powi(2) + (cy - mid_s.1).powi(2)).sqrt() * 0.5).round() as i32;
                (node_hits, label_hits, edge_hits, tier, dist_q)
            };

            // 1. 沿本边及法线候选
            for &(cx, cy) in &base_centers {
                let sc = eval(cx, cy);
                if best_overall.is_none_or(|(bsc, ..)| sc < bsc) {
                    best_overall = Some((sc, tier, cx, cy, sw, sh));
                }
                if sc.0 == 0 && sc.1 == 0 && sc.2 == 0 && sc.4 <= 18 {
                    found_perfect = true;
                    break;
                }
            }

            // 2. 若仍有碰撞或遮挡无关边，做多环螺旋搜索
            if !found_perfect {
                for ring in 1..=14 {
                    let dy_step = ring as f32 * (sh + 4.0);
                    let dx_step = ring as f32 * (sw * 0.34).max(26.0);
                    let ring_pts = [
                        (mid_s.0, mid_s.1 - dy_step),
                        (mid_s.0, mid_s.1 + dy_step),
                        (mid_s.0 + dx_step * 0.5, mid_s.1 - dy_step),
                        (mid_s.0 - dx_step * 0.5, mid_s.1 - dy_step),
                        (mid_s.0 + dx_step * 0.5, mid_s.1 + dy_step),
                        (mid_s.0 - dx_step * 0.5, mid_s.1 + dy_step),
                        (mid_s.0 + dx_step, mid_s.1),
                        (mid_s.0 - dx_step, mid_s.1),
                        (mid_s.0 + dx_step, mid_s.1 - dy_step * 0.7),
                        (mid_s.0 - dx_step, mid_s.1 - dy_step * 0.7),
                        (mid_s.0 + dx_step, mid_s.1 + dy_step * 0.7),
                        (mid_s.0 - dx_step, mid_s.1 + dy_step * 0.7),
                    ];
                    let mut ring_clean = false;
                    for (cx, cy) in ring_pts {
                        let sc = eval(cx, cy);
                        if best_overall.is_none_or(|(bsc, ..)| sc < bsc) {
                            best_overall = Some((sc, tier, cx, cy, sw, sh));
                        }
                        if sc.0 == 0 && sc.1 == 0 && sc.2 == 0 {
                            ring_clean = true;
                        }
                    }
                    if ring_clean {
                        found_perfect = true;
                        break;
                    }
                }
            }

            // 当前分级已零碰撞零遮挡，无需继续简化
            if found_perfect
                && best_overall
                    .is_some_and(|(sc, t, ..)| t == tier && sc.0 == 0 && sc.1 == 0 && sc.2 == 0)
            {
                break;
            }
        }

        if let Some((_, tier, cx, cy, sw, sh)) = best_overall {
            let text = match tier {
                0 => edges[idx].label_full.clone(),
                1 => edges[idx].label_medium.clone(),
                _ => edges[idx].label_compact.clone(),
            };
            let (wx, wy) = vp.screen_to_world(cx, cy);
            edges[idx].label = text;
            edges[idx].label_tier = tier;
            edges[idx].screen_label_w = sw;
            edges[idx].screen_label_h = sh;
            edges[idx].label_cx = wx;
            edges[idx].label_cy = wy;
            placed_labels.push(Rect::from_center(cx, cy, sw, sh));
        }
    }
}

/// 按 BFS 层级 + 同层重心排序计算未固定节点的整齐坐标，严格保持已固定节点不动且两两零重叠。
fn compute_layered_positions(
    selected_nodes: &BTreeSet<String>,
    selected_edges: &[(&str, &str)],
    root_account: &str,
    layout_state: &mut CanvasLayoutState,
    vp: &Viewport,
) -> BTreeMap<String, (f32, f32)> {
    let mut core_edges: trace_core::Edges = BTreeMap::new();
    for &(src, dst) in selected_edges {
        core_edges
            .entry((src.to_owned(), dst.to_owned()))
            .or_default();
    }
    let bfs_grid = layout(&core_edges, root_account);
    let max_layer = bfs_grid.values().map(|p| p.0).max().unwrap_or(0);

    // 建立邻接表用于同层重心排序，减少交叉
    let mut neighbors: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for &(src, dst) in selected_edges {
        neighbors.entry(src).or_default().push(dst);
        neighbors.entry(dst).or_default().push(src);
    }

    let mut by_layer: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for id in selected_nodes {
        let layer = bfs_grid.get(id).map(|p| p.0).unwrap_or(max_layer + 1);
        by_layer.entry(layer).or_default().push(id.clone());
    }

    let mut placed_coords: BTreeMap<String, (f32, f32)> = BTreeMap::new();
    let mut occupied_rects: Vec<Rect> = Vec::with_capacity(selected_nodes.len());

    // 1. 先放入全部人工固定节点（坐标分毫不差保持）
    for id in selected_nodes {
        if let Some(&(px, py)) = layout_state.pinned_positions.get(id) {
            placed_coords.insert(id.clone(), (px, py));
            let (ew, eh) = vp.effective_node_world_size(NODE_W, NODE_H);
            occupied_rects.push(Rect::from_center(px, py, ew, eh));
        }
    }

    // 2. 逐层放置未固定节点：按相邻已放置节点的平均 Y 排序以减少连线交叉，再经碰撞体求解保证零重叠
    let (ew, eh) = vp.effective_node_world_size(NODE_W, NODE_H);
    let layer_step_x = LAYER_SPACING_X.max(ew + 90.0);
    let slot_step_y = SLOT_SPACING_Y.max(eh + 56.0);

    for (layer, mut ids) in by_layer {
        ids.sort_by(|a, b| {
            let bary = |nid: &str| -> f32 {
                let mut sum = 0.0_f32;
                let mut cnt = 0usize;
                if let Some(nbs) = neighbors.get(nid) {
                    for &nb in nbs {
                        if let Some(&(_, ny)) = placed_coords.get(nb) {
                            sum += ny;
                            cnt += 1;
                        }
                    }
                }
                if cnt > 0 {
                    sum / cnt as f32
                } else {
                    bfs_grid
                        .get(nid)
                        .map(|p| p.1 as f32 * slot_step_y)
                        .unwrap_or(0.0)
                }
            };
            bary(a)
                .partial_cmp(&bary(b))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.cmp(b))
        });

        let count = ids.len();
        for (slot, id) in ids.into_iter().enumerate() {
            if placed_coords.contains_key(&id) {
                continue;
            }
            let desired_x = 120.0 + layer as f32 * layer_step_x;
            let y_offset = (slot as f32 - (count as f32 - 1.0) * 0.5) * slot_step_y;
            let desired_y = 160.0 + y_offset;
            let (wx, wy) = resolve_node_collider(desired_x, desired_y, &occupied_rects, vp);
            placed_coords.insert(id.clone(), (wx, wy));
            layout_state.auto_positions.insert(id, (wx, wy));
            occupied_rects.push(Rect::from_center(wx, wy, ew, eh));
        }
    }

    placed_coords
}

impl GraphScene {
    #[cfg(test)]
    pub fn build(
        proj: &GraphProjection,
        layout_state: &mut CanvasLayoutState,
        cfg: SceneConfig,
    ) -> Self {
        Self::build_with_viewport(proj, layout_state, cfg, &Viewport::new(1112, 256))
    }

    pub fn build_with_viewport(
        proj: &GraphProjection,
        layout_state: &mut CanvasLayoutState,
        cfg: SceneConfig,
        vp: &Viewport,
    ) -> Self {
        let total_nodes = proj.visible_nodes.len();
        let total_edges = proj.visible_edges.len();
        if total_nodes == 0 {
            return Self::default();
        }

        // 计算每个节点的度数与发生额，超限时按固定点 > 起点 > 度数 > 发生额确定性优先保留
        let mut degree: BTreeMap<&str, usize> = BTreeMap::new();
        let mut turnover: BTreeMap<&str, i128> = BTreeMap::new();
        for edge in proj.visible_edges.values() {
            *degree.entry(edge.src.as_str()).or_insert(0) += 1;
            *degree.entry(edge.dst.as_str()).or_insert(0) += 1;
            *turnover.entry(edge.src.as_str()).or_insert(0) += edge.amount();
            *turnover.entry(edge.dst.as_str()).or_insert(0) += edge.amount();
        }
        let root_account = proj
            .visible_events
            .iter()
            .find(|e| !e.pending && trace_core::named(&e.row.src))
            .map(|e| e.row.src.as_str())
            .unwrap_or("");

        let mut ranked_nodes: Vec<String> = proj.visible_nodes.iter().cloned().collect();
        ranked_nodes.sort_by_key(|id| {
            (
                !layout_state.is_pinned(id),
                id.as_str() != root_account,
                Reverse(degree.get(id.as_str()).copied().unwrap_or(0)),
                Reverse(turnover.get(id.as_str()).copied().unwrap_or(0)),
                id.clone(),
            )
        });

        let selected_node_set: BTreeSet<String> =
            ranked_nodes.into_iter().take(cfg.max_nodes).collect();

        let mut candidate_edges: Vec<&DirectedEdge> = proj
            .visible_edges
            .values()
            .filter(|e| selected_node_set.contains(&e.src) && selected_node_set.contains(&e.dst))
            .collect();
        candidate_edges.sort_by(|a, b| {
            b.amount()
                .cmp(&a.amount())
                .then(a.src.cmp(&b.src))
                .then(a.dst.cmp(&b.dst))
        });
        let selected_edges: Vec<&DirectedEdge> =
            candidate_edges.into_iter().take(cfg.max_edges).collect();

        let selected_edge_keys: BTreeSet<(String, String)> = selected_edges
            .iter()
            .map(|e| (e.src.clone(), e.dst.clone()))
            .collect();

        // 精确统计画布实际已绘制 vs 因截断未绘制的事件笔数与金额（保证 rendered + omitted == visible_stats）
        let mut rendered_event_count = 0usize;
        let mut rendered_amount = 0i128;
        let mut omitted_event_count = 0usize;
        let mut omitted_amount = 0i128;
        for ev in &proj.visible_events {
            if ev.pending {
                continue;
            }
            let is_drawn = if trace_core::named(&ev.row.src) && trace_core::named(&ev.row.dst) {
                selected_edge_keys.contains(&(ev.row.src.clone(), ev.row.dst.clone()))
            } else {
                selected_node_set.contains(&ev.row.owner)
            };
            if is_drawn {
                rendered_event_count += 1;
                rendered_amount += i128::from(ev.row.amount);
            } else {
                omitted_event_count += 1;
                omitted_amount += i128::from(ev.row.amount);
            }
        }

        let rendered_nodes_count = selected_node_set.len();
        let rendered_edges_count = selected_edges.len();
        let omitted_nodes = total_nodes.saturating_sub(rendered_nodes_count);
        let omitted_edges = total_edges.saturating_sub(rendered_edges_count);
        let truncated = omitted_nodes > 0 || omitted_edges > 0;
        let reason = if truncated {
            format!(
                "画布已截断（单屏上限 {} 点 / {} 边）：已绘制 {rendered_nodes_count} 点 / {rendered_edges_count} 边（{rendered_event_count} 笔，{} 元），未绘制 {omitted_nodes} 点 / {omitted_edges} 边（{omitted_event_count} 笔，{} 元）；全项目/任务/筛选统计不变，请用筛选或隐藏节点聚焦",
                cfg.max_nodes,
                cfg.max_edges,
                yuan(rendered_amount),
                yuan(omitted_amount),
            )
        } else {
            String::new()
        };
        let truncation = SceneTruncation {
            truncated,
            total_nodes,
            rendered_nodes: rendered_nodes_count,
            omitted_nodes,
            total_edges,
            rendered_edges: rendered_edges_count,
            omitted_edges,
            rendered_event_count,
            rendered_amount,
            omitted_event_count,
            omitted_amount,
            reason,
        };

        let edge_pairs: Vec<(&str, &str)> = selected_edges
            .iter()
            .map(|e| (e.src.as_str(), e.dst.as_str()))
            .collect();
        let placed_coords = compute_layered_positions(
            &selected_node_set,
            &edge_pairs,
            root_account,
            layout_state,
            vp,
        );

        let mut nodes: Vec<SceneNode> = Vec::with_capacity(selected_node_set.len());
        for id in &selected_node_set {
            let (wx, wy) = placed_coords[id];
            nodes.push(SceneNode {
                label: proj.label(id).to_owned(),
                id: id.clone(),
                wx,
                wy,
                w: NODE_W,
                h: NODE_H,
                pinned: layout_state.is_pinned(id),
                // 账簿取得状态严格取项目全量证据，不随筛选/任务/隐藏变化！
                has_own_ledger: proj.project_own_ledger_accounts.contains(id),
            });
        }

        let mut scene_edges: Vec<SceneEdge> = Vec::with_capacity(selected_edges.len());
        for edge in selected_edges {
            let (label_full, label_medium, label_compact) = format_edge_label_tiers(edge);
            let (sw, sh) = approx_label_screen_size(&label_full, vp.zoom);
            scene_edges.push(SceneEdge {
                src: edge.src.clone(),
                dst: edge.dst.clone(),
                route_kind: EdgeRouteKind::Forward,
                points: Vec::new(),
                anchor_mid: (0.0, 0.0),
                arrow_tip: (0.0, 0.0),
                arrow_dir: (1.0, 0.0),
                label: label_full.clone(),
                label_full,
                label_medium,
                label_compact,
                label_tier: 0,
                label_cx: 0.0,
                label_cy: 0.0,
                screen_label_w: sw,
                screen_label_h: sh,
                has_pending: edge.pending_count > 0,
            });
        }

        let mut scene = Self {
            nodes,
            edges: scene_edges,
            truncation,
        };
        scene.reroute_geometry(vp);
        scene
    }

    /// 仅更新连线路由与标签避让（绝不重跑投影、绝不扫描原始事件、绝不移动任何节点）。
    pub fn reroute_geometry(&mut self, vp: &Viewport) {
        route_edges_geometry(&self.nodes, &mut self.edges, vp);
        resolve_labels_for_viewport(&self.nodes, &mut self.edges, vp);
    }

    /// 缩放变更时按新实际屏幕矩形刷新标签分级与避让（不改变节点坐标，也不重算投影）。
    pub fn refresh_for_viewport(&mut self, vp: &Viewport) {
        route_edges_geometry(&self.nodes, &mut self.edges, vp);
        resolve_labels_for_viewport(&self.nodes, &mut self.edges, vp);
    }

    /// 拖动单个节点（含固定节点）：仅动被拖节点，其他节点保持不动；遇到其他节点时作为碰撞体就近避让，松手零重叠。
    /// 纯几何更新：不克隆 Snapshot、不扫描事件、不格式化详情。
    #[cfg(test)]
    pub fn move_node(
        &mut self,
        id: &str,
        x: f32,
        y: f32,
        state: &mut CanvasLayoutState,
        vp: &Viewport,
    ) -> bool {
        if !self.preview_move(id, x, y, state, vp) {
            return false;
        }
        self.reroute_geometry(vp);
        true
    }

    /// 拖动只移动相邻边。鼠标释放后统一恢复精确避让。
    pub fn preview_move(
        &mut self,
        id: &str,
        desired_wx: f32,
        desired_wy: f32,
        layout_state: &mut CanvasLayoutState,
        vp: &Viewport,
    ) -> bool {
        let Some(target_idx) = self.nodes.iter().position(|n| n.id == id) else {
            return false;
        };
        let others: Vec<Rect> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != target_idx)
            .map(|(_, n)| n.effective_world_rect(vp))
            .collect();
        let (rx, ry) = resolve_node_collider(desired_wx, desired_wy, &others, vp);
        let node = &mut self.nodes[target_idx];
        let delta = (rx - node.wx, ry - node.wy);
        node.wx = rx;
        node.wy = ry;
        node.pinned = true;
        layout_state.pin_node(id, rx, ry);
        let (ew, eh) = vp.effective_node_world_size(NODE_W, NODE_H);
        for edge in &mut self.edges {
            if edge.src != id && edge.dst != id {
                continue;
            }
            if edge.src == edge.dst {
                for p in &mut edge.points {
                    p.0 += delta.0;
                    p.1 += delta.1;
                }
            } else {
                let Some(src) = self.nodes.iter().find(|n| n.id == edge.src) else {
                    continue;
                };
                let Some(dst) = self.nodes.iter().find(|n| n.id == edge.dst) else {
                    continue;
                };
                let start = clip_ray_to_box(src.wx, src.wy, ew * 0.5, eh * 0.5, dst.wx, dst.wy, 1.);
                let end = clip_ray_to_box(dst.wx, dst.wy, ew * 0.5, eh * 0.5, src.wx, src.wy, 1.);
                edge.points.clear();
                edge.points.extend([start, end]);
                let len = (end.0 - start.0).hypot(end.1 - start.1).max(0.001);
                edge.arrow_dir = ((end.0 - start.0) / len, (end.1 - start.1) / len);
            }
            edge.arrow_tip = *edge.points.last().unwrap();
            edge.anchor_mid = polyline_midpoint(&edge.points);
            (edge.label_cx, edge.label_cy) = edge.anchor_mid;
        }
        true
    }

    /// 单点解除固定（仅解除选中节点固定标志，保留其他固定点并支持撤销）。
    pub fn unpin_single_node(&mut self, id: &str, layout_state: &mut CanvasLayoutState) -> bool {
        let Some(idx) = self.nodes.iter().position(|n| n.id == id) else {
            return false;
        };
        if !self.nodes[idx].pinned {
            return false;
        }
        layout_state.push_undo(self);
        layout_state.unpin_node(id);
        self.nodes[idx].pinned = false;
        true
    }

    /// 撤销最近一次移动 / 解固 / 整理布局（纯几何恢复，零投影重算）。
    pub fn apply_undo(&mut self, layout_state: &mut CanvasLayoutState, vp: &Viewport) -> bool {
        let Some(entry) = layout_state.pop_undo() else {
            return false;
        };
        layout_state.pinned_positions = entry.pinned_positions;
        for n in &mut self.nodes {
            if let Some(&(wx, wy)) = entry.node_positions.get(&n.id) {
                n.wx = wx;
                n.wy = wy;
            }
            n.pinned = layout_state.is_pinned(&n.id);
        }
        self.reroute_geometry(vp);
        true
    }

    /// 主动整理布局：严格保留已固定节点坐标不动，为全部未固定节点按层级与重心重排以减少交叉并消除重叠，可撤销。
    pub fn tidy_layout(
        &mut self,
        proj: &GraphProjection,
        layout_state: &mut CanvasLayoutState,
        vp: &Viewport,
    ) {
        if self.nodes.is_empty() {
            return;
        }
        layout_state.push_undo(self);
        layout_state.auto_positions.clear();

        let selected_node_set: BTreeSet<String> = self.nodes.iter().map(|n| n.id.clone()).collect();
        let edge_pairs: Vec<(&str, &str)> = self
            .edges
            .iter()
            .map(|e| (e.src.as_str(), e.dst.as_str()))
            .collect();
        let root_account = proj
            .visible_events
            .iter()
            .find(|e| !e.pending && trace_core::named(&e.row.src))
            .map(|e| e.row.src.as_str())
            .unwrap_or("");
        let coords = compute_layered_positions(
            &selected_node_set,
            &edge_pairs,
            root_account,
            layout_state,
            vp,
        );
        for n in &mut self.nodes {
            if let Some(&(wx, wy)) = coords.get(&n.id) {
                n.wx = wx;
                n.wy = wy;
            }
            n.pinned = layout_state.is_pinned(&n.id);
        }
        self.reroute_geometry(vp);
    }

    pub fn rendered_edge_keys(&self) -> BTreeSet<(String, String)> {
        self.edges
            .iter()
            .map(|e| (e.src.clone(), e.dst.clone()))
            .collect()
    }

    /// 按需格式化节点详情（仅在点击节点时调用，与画布已绘制/未绘制口径严格一致）。
    #[cfg(test)]
    pub fn format_node_detail(&self, id: &str, proj: &GraphProjection) -> Option<String> {
        let node = self.node_by_id(id)?;
        let rendered = self.rendered_edge_keys();
        Some(trace_core::format_node_detail_with_rendered(
            id,
            proj,
            node.pinned,
            Some(&rendered),
        ))
    }

    /// 缩放感知命中检测（35%~250% 按实际屏幕矩形），与绘制顺序严格逆序一致：
    /// 绘制顺序为「底层连线 → nodes[0..N] → edge labels[0..M]」，
    /// 故命中顺序严格为「edge labels 逆序 → nodes 逆序 → 连线（8px 容差）」。
    pub fn hit_test(&self, vp: &Viewport, sx: f32, sy: f32) -> Option<HitTarget> {
        for e in self.edges.iter().rev() {
            if e.screen_label_rect(vp).contains(sx, sy) {
                return Some(HitTarget::EdgeLabel {
                    src: e.src.clone(),
                    dst: e.dst.clone(),
                });
            }
        }
        for n in self.nodes.iter().rev() {
            if n.screen_rect(vp).contains(sx, sy) {
                return Some(HitTarget::Node { id: n.id.clone() });
            }
        }
        let mut best_line: Option<(f32, &SceneEdge)> = None;
        for e in self.edges.iter().rev() {
            for seg in e.points.windows(2) {
                let a = vp.world_to_screen(seg[0].0, seg[0].1);
                let b = vp.world_to_screen(seg[1].0, seg[1].1);
                let d = point_to_segment_dist(sx, sy, a, b);
                if d <= 8.0 && best_line.is_none_or(|(bd, _)| d < bd) {
                    best_line = Some((d, e));
                }
            }
        }
        best_line.map(|(_, e)| HitTarget::EdgeLine {
            src: e.src.clone(),
            dst: e.dst.clone(),
        })
    }

    pub fn node_by_id(&self, id: &str) -> Option<&SceneNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn edge_by_key(&self, src: &str, dst: &str) -> Option<&SceneEdge> {
        self.edges.iter().find(|e| e.src == src && e.dst == dst)
    }

    /// 纯 CPU 栅格化全部连线、方向箭头与避让引导线（先裁剪视口外线段，保证平移与拖动帧时低开销）。
    #[cfg(test)]
    pub fn rasterize(
        &self,
        vp: &Viewport,
        selected: Option<&HitTarget>,
    ) -> SharedPixelBuffer<Rgb8Pixel> {
        let mut buf = self.static_layer(vp, None);
        if let Some(HitTarget::EdgeLine { src, dst } | HitTarget::EdgeLabel { src, dst }) = selected
        {
            self.draw_edges(vp, &mut buf, |e| e.src == *src && e.dst == *dst, true);
        }
        buf
    }

    pub fn static_layer(
        &self,
        vp: &Viewport,
        exclude: Option<&str>,
    ) -> SharedPixelBuffer<Rgb8Pixel> {
        let w = vp.width.max(1);
        let h = vp.height.max(1);
        let mut buf = SharedPixelBuffer::new(w as u32, h as u32);
        let data = buf.make_mut_slice();
        data.fill(Rgb8Pixel::new(255, 255, 255));

        self.draw_edges(
            vp,
            &mut buf,
            |e| exclude.is_none_or(|id| e.src != id && e.dst != id),
            false,
        );
        buf
    }

    pub fn draw_edges(
        &self,
        vp: &Viewport,
        buf: &mut SharedPixelBuffer<Rgb8Pixel>,
        include: impl Fn(&SceneEdge) -> bool,
        is_selected: bool,
    ) {
        let w = buf.width() as i32;
        let h = buf.height() as i32;
        let data = buf.make_mut_slice();
        let clip_margin = 20.0_f32;
        let wf = w as f32;
        let hf = h as f32;

        for e in self.edges.iter().filter(|e| include(e)) {
            let color = if is_selected {
                Rgb8Pixel::new(214, 73, 18)
            } else {
                match e.route_kind {
                    EdgeRouteKind::BackEdge | EdgeRouteKind::SelfLoop => {
                        Rgb8Pixel::new(178, 96, 28)
                    }
                    EdgeRouteKind::BidirectionalSplit => Rgb8Pixel::new(28, 118, 138),
                    EdgeRouteKind::Forward => Rgb8Pixel::new(41, 137, 132),
                }
            };
            let radius = if is_selected { 2 } else { 1 };

            for seg in e.points.windows(2) {
                let a = vp.world_to_screen(seg[0].0, seg[0].1);
                let b = vp.world_to_screen(seg[1].0, seg[1].1);
                if a.0.max(b.0) < -clip_margin
                    || a.0.min(b.0) > wf + clip_margin
                    || a.1.max(b.1) < -clip_margin
                    || a.1.min(b.1) > hf + clip_margin
                {
                    continue;
                }
                draw_segment(data, w, h, a, b, radius, color);
            }

            let tip = vp.world_to_screen(e.arrow_tip.0, e.arrow_tip.1);
            if tip.0 >= -clip_margin
                && tip.0 <= wf + clip_margin
                && tip.1 >= -clip_margin
                && tip.1 <= hf + clip_margin
            {
                let (dx, dy) = e.arrow_dir;
                let nx = -dy;
                let ny = dx;
                let head_len = (11.0 * vp.zoom).clamp(7.0, 15.0);
                let head_half = (5.5 * vp.zoom).clamp(3.5, 8.0);
                let wing1 = (
                    tip.0 - dx * head_len + nx * head_half,
                    tip.1 - dy * head_len + ny * head_half,
                );
                let wing2 = (
                    tip.0 - dx * head_len - nx * head_half,
                    tip.1 - dy * head_len - ny * head_half,
                );
                draw_segment(data, w, h, tip, wing1, radius, color);
                draw_segment(data, w, h, tip, wing2, radius, color);
                draw_segment(data, w, h, wing1, wing2, 1, color);
            }

            let mid_s = vp.world_to_screen(e.anchor_mid.0, e.anchor_mid.1);
            let lbl_s = vp.world_to_screen(e.label_cx, e.label_cy);
            let dist = ((mid_s.0 - lbl_s.0).powi(2) + (mid_s.1 - lbl_s.1).powi(2)).sqrt();
            if dist > 20.0 {
                draw_segment(data, w, h, mid_s, lbl_s, 0, Rgb8Pixel::new(190, 208, 214));
            }
        }
    }
}

fn draw_segment(
    data: &mut [Rgb8Pixel],
    w: i32,
    h: i32,
    a: (f32, f32),
    b: (f32, f32),
    radius: i32,
    color: Rgb8Pixel,
) {
    let x0 = a.0.round() as i32;
    let y0 = a.1.round() as i32;
    let x1 = b.0.round() as i32;
    let y1 = b.1.round() as i32;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let steps = dx.abs().max(dy.abs()).max(1);
    for i in 0..=steps {
        let x = x0 + dx * i / steps;
        let y = y0 + dy * i / steps;
        if x < -radius || x >= w + radius || y < -radius || y >= h + radius {
            continue;
        }
        for oy in -radius..=radius {
            let py = y + oy;
            if py < 0 || py >= h {
                continue;
            }
            let row_off = (py * w) as usize;
            for ox in -radius..=radius {
                let px = x + ox;
                if px >= 0 && px < w {
                    data[row_off + px as usize] = color;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trace_core::{
        project_three_tier, resolve_events, Decision, GraphFilter, MatchConfig, ReviewKind, Row,
        RowMeta,
    };

    fn mk_row(id: &str, owner: &str, src: &str, dst: &str, stamp: &str, amount: i64) -> Row {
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
            meta: RowMeta::default(),
            evidence: format!("{owner} 流水!{id}"),
            note: String::new(),
        }
    }

    /// P3 纯 Rust 场景测试 1：双向边 A→B 与 B→A 必须分两条独立弧线与箭头，含金额/笔数/日期范围且标签零重叠。
    #[test]
    fn p3_bidirectional_edges_split_into_two_arrows_with_collision_free_labels() {
        let rows = vec![
            mk_row("bA:2", "A", "A", "B", "2025-06-02 10:00:00", 60_000_000),
            mk_row("bA:3", "A", "A", "B", "2025-06-04 10:00:00", 10_000_000),
            mk_row("bB:2", "B", "B", "A", "2025-06-06 10:00:00", 20_000_000),
        ];
        let events = resolve_events(&rows, &[], MatchConfig::default());
        let proj = project_three_tier(&events, None, &GraphFilter::default(), &BTreeSet::new());
        let mut layout_state = CanvasLayoutState::default();
        let vp = Viewport::new(1112, 256);
        let scene =
            GraphScene::build_with_viewport(&proj, &mut layout_state, SceneConfig::default(), &vp);

        assert_eq!(scene.edges.len(), 2);
        let ab = scene.edge_by_key("A", "B").unwrap();
        let ba = scene.edge_by_key("B", "A").unwrap();
        assert_eq!(ab.route_kind, EdgeRouteKind::BidirectionalSplit);
        assert_eq!(ba.route_kind, EdgeRouteKind::BidirectionalSplit);
        // 含金额、笔数及多笔日期范围
        assert!(ab.label.contains("700000.00") && ab.label.contains("2笔"));
        assert!(
            ab.label.contains("2025-06-02~06-04"),
            "缺少多笔日期范围：{}",
            ab.label
        );
        assert!(
            ba.label.contains("200000.00")
                && ba.label.contains("1笔")
                && ba.label.contains("2025-06-06")
        );
        let mid_dist = ((ab.anchor_mid.0 - ba.anchor_mid.0).powi(2)
            + (ab.anchor_mid.1 - ba.anchor_mid.1).powi(2))
        .sqrt();
        assert!(mid_dist > 30.0, "双向边中点未分离：{mid_dist}");
        assert!(
            ab.arrow_dir.0 * ba.arrow_dir.0 + ab.arrow_dir.1 * ba.arrow_dir.1 < -0.5,
            "双向箭头方向应相反"
        );
        assert!(!ab
            .screen_label_rect(&vp)
            .overlaps(&ba.screen_label_rect(&vp), 1.0));
        for n in &scene.nodes {
            assert!(!ab.screen_label_rect(&vp).overlaps(&n.screen_rect(&vp), 1.0));
            assert!(!ba.screen_label_rect(&vp).overlaps(&n.screen_rect(&vp), 1.0));
        }
    }

    /// P3 纯 Rust 场景测试 2：回流边（C → F）绕行避开中间节点，且所有标签无碰撞。
    #[test]
    fn p3_back_edge_routes_around_intermediate_nodes_without_label_collisions() {
        let rows = vec![
            mk_row("b1:1", "F", "F", "A", "2025-06-01 10:00:00", 100_000_000),
            mk_row("b2:1", "A", "A", "B", "2025-06-02 10:00:00", 70_000_000),
            mk_row("b3:1", "B", "B", "C", "2025-06-03 10:00:00", 65_000_000),
            mk_row("b4:1", "C", "C", "F", "2025-06-04 10:00:00", 15_000_000),
            mk_row("b4:2", "C", "C", "A", "2025-06-05 10:00:00", 10_000_000),
        ];
        let events = resolve_events(&rows, &[], MatchConfig::default());
        let proj = project_three_tier(&events, None, &GraphFilter::default(), &BTreeSet::new());
        let mut layout_state = CanvasLayoutState::default();
        let vp = Viewport::new(1112, 256);
        let scene =
            GraphScene::build_with_viewport(&proj, &mut layout_state, SceneConfig::default(), &vp);

        let cf = scene.edge_by_key("C", "F").unwrap();
        let ca = scene.edge_by_key("C", "A").unwrap();
        assert_eq!(cf.route_kind, EdgeRouteKind::BackEdge);
        assert_eq!(ca.route_kind, EdgeRouteKind::BackEdge);
        // 回流边不得穿过无关节点 A、B
        for n in &scene.nodes {
            if n.id != "C" && n.id != "F" {
                assert!(
                    !polyline_intersects_rect(&cf.points, &n.world_rect()),
                    "回流边 C->F 穿过了无关节点 {}",
                    n.id
                );
            }
        }
        // 任意边标签之间零碰撞且不遮挡节点
        for i in 0..scene.edges.len() {
            let ri = scene.edges[i].screen_label_rect(&vp);
            for j in (i + 1)..scene.edges.len() {
                assert!(
                    !ri.overlaps(&scene.edges[j].screen_label_rect(&vp), 1.0),
                    "边标签发生碰撞：{} vs {}",
                    scene.edges[i].label,
                    scene.edges[j].label
                );
            }
            for n in &scene.nodes {
                assert!(
                    !ri.overlaps(&n.screen_rect(&vp), 1.0),
                    "边标签遮挡节点：{} vs {}",
                    scene.edges[i].label,
                    n.id
                );
            }
        }
    }

    /// P3 纯 Rust 场景测试 3：拖动固定节点坐标后补入 B，原有固定坐标分毫不差保持。
    #[test]
    fn p3_pinned_node_coordinates_survive_importing_b() {
        let a_rows = vec![
            mk_row("bA:2", "A", "F", "A", "2025-06-01 10:00:00", 100_000_000),
            mk_row("bA:3", "A", "A", "B", "2025-06-02 10:00:00", 60_000_000),
            mk_row("bA:4", "A", "A", "C", "2025-06-03 10:00:00", 30_000_000),
            mk_row("bA:5", "A", "A", "B", "2025-06-04 10:00:00", 10_000_000),
        ];
        let es_a = resolve_events(&a_rows, &[], MatchConfig::default());
        let proj_a = project_three_tier(&es_a, None, &GraphFilter::default(), &BTreeSet::new());
        let mut layout_state = CanvasLayoutState::default();
        let _scene_a = GraphScene::build(&proj_a, &mut layout_state, SceneConfig::default());

        layout_state.pin_node("A", 321.5, 95.25);
        layout_state.pin_node("B", 612.0, 210.75);

        let mut all_rows = a_rows.clone();
        all_rows.push(mk_row(
            "bB:2",
            "B",
            "A",
            "B",
            "2025-06-02 10:00:00",
            60_000_000,
        ));
        all_rows.push(mk_row(
            "bB:3",
            "B",
            "A",
            "B",
            "2025-06-04 10:00:00",
            10_000_000,
        ));
        all_rows.push(mk_row(
            "bB:4",
            "B",
            "B",
            "D",
            "2025-06-05 10:00:00",
            65_000_000,
        ));
        let decs = vec![
            Decision {
                a: "bA:3".into(),
                b: "bB:2".into(),
                kind: ReviewKind::Confirmed,
                reason: String::new(),
            },
            Decision {
                a: "bA:5".into(),
                b: "bB:3".into(),
                kind: ReviewKind::Confirmed,
                reason: String::new(),
            },
        ];
        let es_ab = resolve_events(&all_rows, &decs, MatchConfig::default());
        let proj_ab = project_three_tier(&es_ab, None, &GraphFilter::default(), &BTreeSet::new());
        let scene_ab = GraphScene::build(&proj_ab, &mut layout_state, SceneConfig::default());

        let na = scene_ab.node_by_id("A").unwrap();
        let nb = scene_ab.node_by_id("B").unwrap();
        let nd = scene_ab.node_by_id("D").unwrap();
        assert!(na.pinned && (na.wx - 321.5).abs() < 1e-4 && (na.wy - 95.25).abs() < 1e-4);
        assert!(nb.pinned && (nb.wx - 612.0).abs() < 1e-4 && (nb.wy - 210.75).abs() < 1e-4);
        assert!(!nd.pinned);
        assert!(!nd.world_rect().overlaps(&na.world_rect(), 1.0));
        assert!(!nd.world_rect().overlaps(&nb.world_rect(), 1.0));
    }

    /// P3 / P3.1 测试 4：35%~250% 全范围缩放下按实际屏幕矩形避让、命中精准且与绘制顺序一致。
    #[test]
    fn p3_zoom_and_pan_hit_testing_stays_exact() {
        let rows = vec![
            mk_row("bA:2", "A", "A", "B", "2025-06-02 10:00:00", 70_000_000),
            mk_row("bB:2", "B", "B", "A", "2025-06-03 10:00:00", 20_000_000),
        ];
        let es = resolve_events(&rows, &[], MatchConfig::default());
        let proj = project_three_tier(&es, None, &GraphFilter::default(), &BTreeSet::new());
        let mut layout_state = CanvasLayoutState::default();
        let mut scene = GraphScene::build(&proj, &mut layout_state, SceneConfig::default());

        for &z in &[0.35_f32, 0.5, 1.0, 1.25, 1.5, 2.0, 2.5] {
            let mut vp = Viewport::new(1112, 256);
            vp.fit_scene(&scene);
            vp.zoom_at(z / vp.zoom, 556.0, 128.0);
            vp.pan_by(42.0, -18.0);
            scene.refresh_for_viewport(&vp);

            // 35%~250% 任意缩放下，标签与节点、标签与标签在屏幕空间零重叠
            let ab = scene.edge_by_key("A", "B").unwrap();
            let ba = scene.edge_by_key("B", "A").unwrap();
            assert!(
                !ab.screen_label_rect(&vp)
                    .overlaps(&ba.screen_label_rect(&vp), 1.0),
                "zoom={z} 双向标签在屏幕空间重叠"
            );
            for n in &scene.nodes {
                assert!(
                    !ab.screen_label_rect(&vp).overlaps(&n.screen_rect(&vp), 1.0),
                    "zoom={z} A->B 标签遮挡节点 {}",
                    n.id
                );
                assert!(
                    !ba.screen_label_rect(&vp).overlaps(&n.screen_rect(&vp), 1.0),
                    "zoom={z} B->A 标签遮挡节点 {}",
                    n.id
                );
            }
            // 低缩放(35%)应自动简化标签，高缩放(100%~250%)展示含日期完整标签
            if z <= 0.45 {
                assert_eq!(ab.label_tier, 2, "zoom={z} 应启用紧凑标签");
            } else if z >= 1.0 {
                assert_eq!(ab.label_tier, 0, "zoom={z} 应启用含日期完整标签");
                assert!(ab.label.contains("2025-06-02"));
            }

            // 命中节点 A 与 B
            for nid in ["A", "B"] {
                let n = scene.node_by_id(nid).unwrap();
                let (sx, sy) = vp.world_to_screen(n.wx, n.wy);
                assert_eq!(
                    scene.hit_test(&vp, sx, sy),
                    Some(HitTarget::Node { id: nid.into() }),
                    "zoom={z} 未命中节点 {nid}"
                );
            }
            // 命中两条反向边的标签（互不串台），且命中弧线本身（EdgeLine）
            for (src, dst) in [("A", "B"), ("B", "A")] {
                let e = scene.edge_by_key(src, dst).unwrap();
                let (sx, sy) = vp.world_to_screen(e.label_cx, e.label_cy);
                assert_eq!(
                    scene.hit_test(&vp, sx, sy),
                    Some(HitTarget::EdgeLabel {
                        src: src.into(),
                        dst: dst.into()
                    }),
                    "zoom={z} 未命中边标签 {src}->{dst}"
                );
                if let Some(&(px, py)) = e.points.iter().find(|&&(px, py)| {
                    let (psx, psy) = vp.world_to_screen(px, py);
                    !scene
                        .nodes
                        .iter()
                        .any(|n| n.screen_rect(&vp).contains(psx, psy))
                        && !scene
                            .edges
                            .iter()
                            .any(|ed| ed.screen_label_rect(&vp).contains(psx, psy))
                }) {
                    let (lsx, lsy) = vp.world_to_screen(px, py);
                    assert_eq!(
                        scene.hit_test(&vp, lsx, lsy),
                        Some(HitTarget::EdgeLine {
                            src: src.into(),
                            dst: dst.into()
                        }),
                        "zoom={z} 未命中弧线 {src}->{dst}"
                    );
                }
            }
        }
    }

    /// P3.1 测试 5：42 点 41 条各 1 元星形截断为 40 点 39 条 39 元，已绘制/未绘制笔数与金额精确，节点详情口径一致。
    #[test]
    fn p31_star_42_nodes_truncation_drawn_and_omitted_stats_and_node_detail_match() {
        let mut rows = Vec::new();
        for i in 1..=41usize {
            rows.push(mk_row(
                &format!("b:{i}"),
                "HUB",
                "HUB",
                &format!("L{:02}", i),
                "2025-06-01 10:00:00",
                100, // 1.00 元
            ));
        }
        let es = resolve_events(&rows, &[], MatchConfig::default());
        let proj = project_three_tier(&es, Some(&es), &GraphFilter::default(), &BTreeSet::new());
        let mut ls = CanvasLayoutState::default();
        let scene = GraphScene::build(&proj, &mut ls, SceneConfig::default());

        // 项目 / 任务 / 筛选均不变（41 笔 41.00 元）
        assert_eq!(proj.project_stats.confirmed_event_count, 41);
        assert_eq!(proj.project_stats.confirmed_total, 4_100);
        assert_eq!(proj.task_stats.as_ref().unwrap().confirmed_total, 4_100);
        assert_eq!(proj.filtered_stats.confirmed_total, 4_100);

        // 截断后实际绘制 40 点 39 边 39 笔 39.00 元，未绘制 2 点 2 边 2 笔 2.00 元
        assert!(scene.truncation.truncated);
        assert_eq!(scene.truncation.rendered_nodes, 40);
        assert_eq!(scene.truncation.rendered_edges, 39);
        assert_eq!(scene.truncation.rendered_event_count, 39);
        assert_eq!(scene.truncation.rendered_amount, 3_900);
        assert_eq!(scene.truncation.omitted_nodes, 2);
        assert_eq!(scene.truncation.omitted_edges, 2);
        assert_eq!(scene.truncation.omitted_event_count, 2);
        assert_eq!(scene.truncation.omitted_amount, 200);
        assert!(scene.truncation.reason.contains("39 笔，39.00 元"));
        assert!(scene.truncation.reason.contains("2 笔，2.00 元"));

        // 节点详情与画布截断统计完全一致
        let hub_detail = scene.format_node_detail("HUB", &proj).unwrap();
        assert!(
            hub_detail.contains("画布已绘制流出：39 笔，39.00 元"),
            "{hub_detail}"
        );
        assert!(
            hub_detail.contains("截断未绘制流出：2 笔，2.00 元"),
            "{hub_detail}"
        );
        assert!(hub_detail.contains("已取得本方账簿"), "{hub_detail}");
    }

    /// P3.1 测试 6：节点碰撞体避让（仅动被拖节点，其他点不动，拖到他点上自动就近避让且松手不重叠）+ 线绕无关节点 + 单点解固 + 撤销 + 整理布局。
    #[test]
    fn p31_node_collider_edge_detour_single_unpin_undo_and_tidy() {
        let rows = vec![
            mk_row("b1:1", "A", "A", "B", "2025-06-01 10:00:00", 50_000),
            mk_row("b2:1", "B", "B", "C", "2025-06-02 10:00:00", 30_000),
            mk_row("b3:1", "A", "A", "D", "2025-06-03 10:00:00", 20_000),
        ];
        let es = resolve_events(&rows, &[], MatchConfig::default());
        let proj = project_three_tier(&es, None, &GraphFilter::default(), &BTreeSet::new());
        let mut ls = CanvasLayoutState::default();
        let vp = Viewport::new(1112, 256);
        let mut scene =
            GraphScene::build_with_viewport(&proj, &mut ls, SceneConfig::default(), &vp);

        let a_orig = {
            let n = scene.node_by_id("A").unwrap();
            (n.wx, n.wy)
        };
        let b_orig = {
            let n = scene.node_by_id("B").unwrap();
            (n.wx, n.wy)
        };
        let c_orig = {
            let n = scene.node_by_id("C").unwrap();
            (n.wx, n.wy)
        };

        // 1. 尝试把 A 直接拖到 B 的中心：A 必须自动避让到 B 旁边且松手零重叠；B、C 丝毫不动！
        ls.push_undo(&scene);
        scene.move_node("A", b_orig.0, b_orig.1, &mut ls, &vp);
        let a_after = scene.node_by_id("A").unwrap();
        let b_after = scene.node_by_id("B").unwrap();
        let c_after = scene.node_by_id("C").unwrap();
        assert!((b_after.wx - b_orig.0).abs() < 1e-4 && (b_after.wy - b_orig.1).abs() < 1e-4);
        assert!((c_after.wx - c_orig.0).abs() < 1e-4 && (c_after.wy - c_orig.1).abs() < 1e-4);
        assert!(
            !a_after
                .screen_rect(&vp)
                .overlaps(&b_after.screen_rect(&vp), 1.0),
            "松手后 A 与 B 仍重叠"
        );
        assert!(a_after.pinned);

        // 2. 把无关节点 D 拖到 A→B 连线中点上：A→B 必须自动绕开 D，不穿过 D 的矩形！
        let ab_mid = {
            let na = scene.node_by_id("A").unwrap();
            let nb = scene.node_by_id("B").unwrap();
            ((na.wx + nb.wx) * 0.5, (na.wy + nb.wy) * 0.5)
        };
        ls.push_undo(&scene);
        scene.move_node("D", ab_mid.0, ab_mid.1, &mut ls, &vp);
        let d_rect = scene.node_by_id("D").unwrap().world_rect();
        let ab_edge = scene.edge_by_key("A", "B").unwrap();
        assert!(
            !polyline_intersects_rect(&ab_edge.points, &d_rect),
            "A->B 连线未绕开无关节点 D"
        );

        // 3. 撤销一次移动：D 恢复原位，A 仍固定
        assert!(scene.apply_undo(&mut ls, &vp));
        assert!(!scene.node_by_id("D").unwrap().pinned);
        assert!(scene.node_by_id("A").unwrap().pinned);

        // 4. 单点解除固定 A（仅 A 解固，不误伤其他固定点）
        ls.pin_node("C", c_orig.0, c_orig.1);
        scene.nodes.iter_mut().find(|n| n.id == "C").unwrap().pinned = true;
        assert!(scene.unpin_single_node("A", &mut ls));
        assert!(!scene.node_by_id("A").unwrap().pinned);
        assert!(scene.node_by_id("C").unwrap().pinned);

        // 5. 主动整理布局：C 固定坐标分毫不差保持，未固定节点整理整齐且全图零重叠
        scene.tidy_layout(&proj, &mut ls, &vp);
        let c_tidy = scene.node_by_id("C").unwrap();
        assert!((c_tidy.wx - c_orig.0).abs() < 1e-4 && (c_tidy.wy - c_orig.1).abs() < 1e-4);
        for i in 0..scene.nodes.len() {
            for j in (i + 1)..scene.nodes.len() {
                assert!(
                    !scene.nodes[i]
                        .screen_rect(&vp)
                        .overlaps(&scene.nodes[j].screen_rect(&vp), 1.0),
                    "整理布局后节点仍重叠"
                );
            }
        }

        // 6. 连续撤销回到最初始 A 坐标
        assert!(scene.apply_undo(&mut ls, &vp)); // 撤销 tidy
        assert!(scene.apply_undo(&mut ls, &vp)); // 撤销单点解固
        assert!(scene.apply_undo(&mut ls, &vp)); // 撤销第一次拖 A
        let a_restored = scene.node_by_id("A").unwrap();
        assert!((a_restored.wx - a_orig.0).abs() < 1e-4 && (a_restored.wy - a_orig.1).abs() < 1e-4);
    }

    /// P3.1 测试 7：1 万笔事件、40 节点场景下，连续 20 次拖动仅更新几何（不克隆事件/不重跑投影/不格式化详情），单次耗时显著优于 151ms。
    #[test]
    fn p31_10k_events_40_nodes_drag_geometry_only_is_fast() {
        let mut rows = Vec::with_capacity(10_000);
        for i in 0..10_000usize {
            let s = i % 40;
            let d = (i + 1 + (i / 40) % 3) % 40;
            let src = format!("ACC{:02}", s);
            let dst = format!("ACC{:02}", if d == s { (s + 1) % 40 } else { d });
            rows.push(mk_row(
                &format!("b:{i}"),
                &src,
                &src,
                &dst,
                "2025-06-01 10:00:00",
                10_000 + (i as i64 % 500),
            ));
        }
        let es = resolve_events(&rows, &[], MatchConfig::default());
        let proj = project_three_tier(&es, None, &GraphFilter::default(), &BTreeSet::new());
        assert_eq!(proj.visible_nodes.len(), 40);

        let mut ls = CanvasLayoutState::default();
        let mut vp = Viewport::new(1112, 256);
        let mut scene =
            GraphScene::build_with_viewport(&proj, &mut ls, SceneConfig::default(), &vp);
        vp.fit_scene(&scene);
        scene.refresh_for_viewport(&vp);

        let start_pos = {
            let n = scene.node_by_id("ACC00").unwrap();
            (n.wx, n.wy)
        };
        let t0 = std::time::Instant::now();
        for step in 1..=20 {
            let dx = step as f32 * 4.0;
            let dy = (step % 5) as f32 * 2.0;
            assert!(scene.move_node("ACC00", start_pos.0 + dx, start_pos.1 + dy, &mut ls, &vp));
            let buf = scene.rasterize(&vp, None);
            assert_eq!(buf.width(), 1112);
        }
        let avg_ms = t0.elapsed().as_secs_f64() * 1000.0 / 20.0;
        assert!(
            avg_ms < 45.0,
            "1万笔40点拖动单帧耗时过高：{avg_ms:.2} ms（原基线 151ms）"
        );
    }

    /// P3.1 测试 8：命中顺序必须与绘制顺序严格一致（后绘的边标签优先于节点，后绘节点优先于先绘节点）。
    #[test]
    fn p31_hit_order_matches_draw_order_strictly() {
        let rows = vec![mk_row("b1:1", "A", "A", "B", "2025-06-01 10:00:00", 50_000)];
        let es = resolve_events(&rows, &[], MatchConfig::default());
        let proj = project_three_tier(&es, None, &GraphFilter::default(), &BTreeSet::new());
        let mut ls = CanvasLayoutState::default();
        let vp = Viewport::new(1112, 256);
        let mut scene =
            GraphScene::build_with_viewport(&proj, &mut ls, SceneConfig::default(), &vp);

        // 构造极端重叠测试：把边标签与节点故意摆到同一屏幕点，验证后绘的边标签（顶层）优先命中
        let (ax, ay) = (scene.nodes[0].wx, scene.nodes[0].wy);
        scene.edges[0].label_cx = ax;
        scene.edges[0].label_cy = ay;
        let (sx, sy) = vp.world_to_screen(ax, ay);
        assert_eq!(
            scene.hit_test(&vp, sx, sy),
            Some(HitTarget::EdgeLabel {
                src: "A".into(),
                dst: "B".into()
            })
        );

        // 移开边标签，把两个节点摆到同一点：nodes[1] 后绘在顶层，必须优先命中 nodes[1]
        scene.edges[0].label_cx = ax + 400.0;
        scene.nodes[1].wx = ax;
        scene.nodes[1].wy = ay;
        let top_node_id = scene.nodes[1].id.clone();
        assert_eq!(
            scene.hit_test(&vp, sx, sy),
            Some(HitTarget::Node { id: top_node_id })
        );
    }

    /// P3.1 测试 9：边标签在 35%~250% 全缩放下必须避开无关连线、节点与其他标签，且支持分级简化。
    #[test]
    fn p31_edge_labels_avoid_unrelated_edges_and_tier_simplify_across_zooms() {
        let rows = vec![
            mk_row("b1:1", "A", "A", "D", "2025-06-01 10:00:00", 50_000),
            mk_row("b1:2", "A", "A", "D", "2025-06-05 10:00:00", 25_000),
            mk_row("b2:1", "B", "B", "C", "2025-06-02 10:00:00", 40_000),
        ];
        let es = resolve_events(&rows, &[], MatchConfig::default());
        let proj = project_three_tier(&es, None, &GraphFilter::default(), &BTreeSet::new());
        let mut ls = CanvasLayoutState::default();
        // 故意布置为 X 形交叉，强迫两条边中心相交
        ls.pin_node("A", 140.0, 70.0);
        ls.pin_node("B", 140.0, 220.0);
        ls.pin_node("C", 460.0, 70.0);
        ls.pin_node("D", 460.0, 220.0);
        let mut scene = GraphScene::build(&proj, &mut ls, SceneConfig::default());

        for &z in &[0.35_f32, 0.70, 1.0, 1.5, 2.5] {
            let mut vp = Viewport::new(1112, 256);
            vp.fit_scene(&scene);
            vp.zoom_at(z / vp.zoom, 556.0, 128.0);
            scene.refresh_for_viewport(&vp);

            for i in 0..scene.edges.len() {
                let ri = scene.edges[i].screen_label_rect(&vp);
                for n in &scene.nodes {
                    assert!(
                        !ri.overlaps(&n.screen_rect(&vp), 1.0),
                        "zoom={z} 标签 {} 遮挡节点 {}",
                        scene.edges[i].label,
                        n.id
                    );
                }
                for j in 0..scene.edges.len() {
                    if i == j {
                        continue;
                    }
                    assert!(
                        !ri.overlaps(&scene.edges[j].screen_label_rect(&vp), 1.0),
                        "zoom={z} 标签互相重叠"
                    );
                    let other_pts: Vec<(f32, f32)> = scene.edges[j]
                        .points
                        .iter()
                        .map(|&(wx, wy)| vp.world_to_screen(wx, wy))
                        .collect();
                    assert!(
                        !polyline_intersects_rect(&other_pts, &ri),
                        "zoom={z} 标签 {} 压住无关连线 {}->{}",
                        scene.edges[i].label,
                        scene.edges[j].src,
                        scene.edges[j].dst
                    );
                }
            }
        }
    }

    /// P3 纯 Rust 场景测试 5（保留回归）：100 节点截断与放开上限平移栅格化。
    #[test]
    fn p3_truncation_reports_reason_and_omitted_counts_and_100_node_pan_renders() {
        let mut rows = Vec::new();
        for i in 0..100usize {
            let src = format!("ACCT-{:03}", i);
            let dst = format!("ACCT-{:03}", (i + 1) % 100);
            rows.push(mk_row(
                &format!("b:{i}"),
                &src,
                &src,
                &dst,
                "2025-06-01 10:00:00",
                (i as i64 + 1) * 100_00,
            ));
        }
        let es = resolve_events(&rows, &[], MatchConfig::default());
        let proj = project_three_tier(&es, None, &GraphFilter::default(), &BTreeSet::new());

        let mut ls_trunc = CanvasLayoutState::default();
        let scene_trunc = GraphScene::build(&proj, &mut ls_trunc, SceneConfig::default());
        assert!(scene_trunc.truncation.truncated);
        assert_eq!(scene_trunc.truncation.total_nodes, 100);
        assert_eq!(scene_trunc.truncation.rendered_nodes, DEFAULT_MAX_NODES);
        assert_eq!(scene_trunc.truncation.omitted_nodes, 60);
        assert!(scene_trunc.truncation.reason.contains("未绘制 60 点"));
        assert!(!scene_trunc.nodes.is_empty());

        let mut ls_100 = CanvasLayoutState::default();
        let scene_100 = GraphScene::build(
            &proj,
            &mut ls_100,
            SceneConfig {
                max_nodes: 120,
                max_edges: 200,
            },
        );
        assert!(!scene_100.truncation.truncated);
        assert_eq!(scene_100.nodes.len(), 100);
        let mut vp = Viewport::new(1112, 256);
        vp.fit_scene(&scene_100);
        let t0 = std::time::Instant::now();
        for _ in 0..10 {
            vp.pan_by(12.0, -5.0);
            let buf = scene_100.rasterize(&vp, None);
            assert_eq!(buf.width(), 1112);
        }
        assert!(t0.elapsed().as_secs() < 5);
    }
}
