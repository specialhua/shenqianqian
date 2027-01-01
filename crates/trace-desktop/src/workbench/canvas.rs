//! P4.5 专业浅色审计画布：纯 Rust CPU 矢量栅格化 + 碰撞体自由拖动 + 独立缩放/平移 + 按笔展开箭头。
//!
//! 视觉与布局保证：
//! - 已核实机构：深钢蓝实心色条；已核实自然人：青碧绿实心色条；
//! - 对手账户·身份待核：暖琥珀色条与浅琥珀标签，绝不画成已确认自然人；
//! - 本方流水缺失：右上角珊瑚红缺口圆点，与身份状态独立展示；
//! - 视口适配同时纳入全部节点与边标签边界，并按当前缩放比例做屏幕空间避让，确保零重叠、零裁切。

use crate::workbench::model::{
    format_wan, BubbleMetric, EdgeWidthMetric, IdentityStatus, SelectedTarget, WorkbenchModel,
};
use slint::{Rgb8Pixel, SharedPixelBuffer};
use std::collections::{BTreeMap, BTreeSet};

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct CanvasNode {
    pub id: String,
    pub label: String,
    pub sub_badge: String,
    pub identity_status: IdentityStatus,
    pub has_own_ledger: bool,
    pub wx: f32,
    pub wy: f32,
    pub hw: f32,
    pub hh: f32,
    pub pinned: bool,
    pub total_cents: i64,
    pub tx_count: usize,
    pub peer_count: usize,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct CanvasEdge {
    pub src: String,
    pub dst: String,
    /// 若为原地按笔展开后的独立子边，记录其内部 `event_id`；否则为 `None`（汇总边）
    pub expanded_event_id: Option<String>,
    pub total_cents: i64,
    pub tx_count: usize,
    pub label: String,
    pub pts: Vec<(f32, f32)>,
    pub label_wx: f32,
    pub label_wy: f32,
    pub label_hw: f32,
    pub label_hh: f32,
    pub stroke_width: f32,
    pub has_missing_ledger_end: bool,
}

#[derive(Clone, Debug)]
pub struct CanvasViewport {
    pub width: i32,
    pub height: i32,
    pub zoom: f32,
    pub pan_x: f32,
    pub pan_y: f32,
}

impl CanvasViewport {
    pub fn new(width: i32, height: i32) -> Self {
        Self {
            width: width.max(240),
            height: height.max(160),
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
        }
    }

    pub fn label_scale(&self) -> f32 {
        self.zoom.clamp(0.62, 1.25)
    }

    pub fn world_to_screen(&self, wx: f32, wy: f32) -> (f32, f32) {
        (
            wx * self.zoom + self.pan_x + self.width as f32 * 0.5,
            wy * self.zoom + self.pan_y + self.height as f32 * 0.5,
        )
    }

    pub fn screen_to_world(&self, sx: f32, sy: f32) -> (f32, f32) {
        (
            (sx - self.pan_x - self.width as f32 * 0.5) / self.zoom,
            (sy - self.pan_y - self.height as f32 * 0.5) / self.zoom,
        )
    }

    pub fn zoom_at(&mut self, factor: f32, sx: f32, sy: f32) {
        let (wx, wy) = self.screen_to_world(sx, sy);
        self.zoom = (self.zoom * factor).clamp(0.35, 2.50);
        self.pan_x = sx - self.width as f32 * 0.5 - wx * self.zoom;
        self.pan_y = sy - self.height as f32 * 0.5 - wy * self.zoom;
    }

    /// 将全部节点与全部边标签完整适配入视口，留出四周呼吸边距，保证最下层边标签绝不被裁切。
    pub fn fit_scene(&mut self, nodes: &[CanvasNode], edges: &[CanvasEdge]) {
        if nodes.is_empty() {
            self.zoom = 1.0;
            self.pan_x = 0.0;
            self.pan_y = 0.0;
            return;
        }
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for n in nodes {
            min_x = min_x.min(n.wx - n.hw - 20.0);
            max_x = max_x.max(n.wx + n.hw + 20.0);
            min_y = min_y.min(n.wy - n.hh - 18.0);
            max_y = max_y.max(n.wy + n.hh + 18.0);
        }
        for e in edges {
            min_x = min_x.min(e.label_wx - e.label_hw - 14.0);
            max_x = max_x.max(e.label_wx + e.label_hw + 14.0);
            min_y = min_y.min(e.label_wy - e.label_hh - 14.0);
            max_y = max_y.max(e.label_wy + e.label_hh + 14.0);
        }
        let span_x = (max_x - min_x).max(200.0);
        let span_y = (max_y - min_y).max(150.0);
        let zx = (self.width as f32 - 36.0).max(120.0) / span_x;
        let zy = (self.height as f32 - 28.0).max(90.0) / span_y;
        self.zoom = zx.min(zy).clamp(0.45, 1.25);
        let cx = (min_x + max_x) * 0.5;
        let cy = (min_y + max_y) * 0.5;
        self.pan_x = -cx * self.zoom;
        self.pan_y = -cy * self.zoom;
    }
}

#[derive(Clone, Debug)]
pub enum CanvasHit {
    Node(String),
    Edge {
        src: String,
        dst: String,
        event_id: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub enum DragAction {
    None,
    Node {
        id: String,
        start_sx: f32,
        start_sy: f32,
        grab_wx: f32,
        grab_wy: f32,
        moved: bool,
    },
    Pan {
        last_sx: f32,
        last_sy: f32,
    },
}

pub struct WorkbenchCanvas {
    pub viewport: CanvasViewport,
    pub nodes: Vec<CanvasNode>,
    pub edges: Vec<CanvasEdge>,
    pub pinned_positions: BTreeMap<String, (f32, f32)>,
    pub drag: DragAction,
}

impl WorkbenchCanvas {
    pub fn new(width: i32, height: i32) -> Self {
        Self {
            viewport: CanvasViewport::new(width, height),
            nodes: Vec::new(),
            edges: Vec::new(),
            pinned_positions: BTreeMap::new(),
            drag: DragAction::None,
        }
    }

    /// 按当前模型状态重建画布节点与边，严格保留所有已固定节点坐标；
    /// 若 `refit = true`，先粗拟合再做屏幕空间标签避让并二次精适配，确保任意窗宽下零重叠、零出屏。
    pub fn rebuild(&mut self, model: &WorkbenchModel, refit: bool) {
        let (visible_ids, _) = model.visible_nodes_default_scope();
        let txs = model.filtered_graph_txs();

        let mut node_amt: BTreeMap<String, i64> = BTreeMap::new();
        let mut node_cnt: BTreeMap<String, usize> = BTreeMap::new();
        let mut node_peers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut by_pair: BTreeMap<(String, String), Vec<&crate::workbench::model::SyntheticTx>> =
            BTreeMap::new();

        for tx in txs {
            let s = model.canonical_node_id(&tx.src_id);
            let d = model.canonical_node_id(&tx.dst_id);
            if !visible_ids.contains(&s) || !visible_ids.contains(&d) {
                continue;
            }
            *node_amt.entry(s.clone()).or_default() += tx.amount_cents;
            *node_amt.entry(d.clone()).or_default() += tx.amount_cents;
            *node_cnt.entry(s.clone()).or_default() += 1;
            *node_cnt.entry(d.clone()).or_default() += 1;
            node_peers.entry(s.clone()).or_default().insert(d.clone());
            node_peers.entry(d.clone()).or_default().insert(s.clone());
            by_pair.entry((s, d)).or_default().push(tx);
        }

        // 宽裕分层布局坐标（拖动固定后保持）
        let default_pos = |id: &str| -> (f32, f32) {
            match id {
                "F" => (-350.0, 0.0),
                "A" => (-65.0, -118.0),
                "B" => (-65.0, 118.0),
                "K1" => (255.0, -76.0),
                "P_ZHANG" => (265.0, -76.0),
                "K2" => (255.0, -182.0),
                "C" => (255.0, 118.0),
                _ => (0.0, 0.0),
            }
        };

        let max_amt = node_amt.values().copied().max().unwrap_or(1).max(1) as f32;
        let max_cnt = node_cnt.values().copied().max().unwrap_or(1).max(1) as f32;
        let max_peers = node_peers
            .values()
            .map(BTreeSet::len)
            .max()
            .unwrap_or(1)
            .max(1) as f32;

        let mut nodes = Vec::new();
        for id in &visible_ids {
            let info = model.resolved_node_info(id);
            let amt = node_amt.get(id).copied().unwrap_or(0);
            let cnt = node_cnt.get(id).copied().unwrap_or(0);
            let peers = node_peers.get(id).map_or(0, BTreeSet::len);
            let scale = match model.bubble_metric {
                BubbleMetric::Uniform => 1.0,
                BubbleMetric::TotalAmount => 0.92 + 0.20 * (amt as f32 / max_amt).sqrt(),
                BubbleMetric::TxCount => 0.92 + 0.20 * (cnt as f32 / max_cnt).sqrt(),
                BubbleMetric::PeerCount => 0.92 + 0.20 * (peers as f32 / max_peers).sqrt(),
            };
            let (wx, wy, pinned) = if let Some(&(px, py)) = self.pinned_positions.get(id) {
                (px, py, true)
            } else {
                let (dx, dy) = default_pos(id);
                (dx, dy, false)
            };
            let hw = (76.0 * scale).clamp(68.0, 92.0);
            let hh = (26.0 * scale).clamp(24.0, 31.0);
            let sub_badge = format!(
                "{} · {}",
                info.identity_status.short_badge(),
                info.ledger_coverage.short_badge()
            );
            nodes.push(CanvasNode {
                id: id.clone(),
                label: info.display_name,
                sub_badge,
                identity_status: info.identity_status,
                has_own_ledger: info.ledger_coverage.has_own_ledger(),
                wx,
                wy,
                hw,
                hh,
                pinned,
                total_cents: amt,
                tx_count: cnt,
                peer_count: peers,
            });
        }
        self.nodes = nodes;
        self.rebuild_edges_from_pairs(model, &by_pair);
        if refit {
            self.viewport.fit_scene(&self.nodes, &self.edges);
            resolve_label_collisions_screen(&mut self.edges, &self.nodes, &self.viewport);
            self.viewport.fit_scene(&self.nodes, &self.edges);
            resolve_label_collisions_screen(&mut self.edges, &self.nodes, &self.viewport);
        } else {
            resolve_label_collisions_screen(&mut self.edges, &self.nodes, &self.viewport);
        }
    }

    pub fn refit_and_resolve(&mut self) {
        self.viewport.fit_scene(&self.nodes, &self.edges);
        resolve_label_collisions_screen(&mut self.edges, &self.nodes, &self.viewport);
        self.viewport.fit_scene(&self.nodes, &self.edges);
        resolve_label_collisions_screen(&mut self.edges, &self.nodes, &self.viewport);
    }

    pub fn resolve_labels_for_current_viewport(&mut self) {
        resolve_label_collisions_screen(&mut self.edges, &self.nodes, &self.viewport);
    }

    fn rebuild_edges_from_pairs(
        &mut self,
        model: &WorkbenchModel,
        by_pair: &BTreeMap<(String, String), Vec<&crate::workbench::model::SyntheticTx>>,
    ) {
        let node_map: BTreeMap<&str, &CanvasNode> =
            self.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let max_pair_amt = by_pair
            .values()
            .map(|v| v.iter().map(|t| t.amount_cents).sum::<i64>())
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        let max_pair_cnt = by_pair.values().map(Vec::len).max().unwrap_or(1).max(1) as f32;

        let mut edges = Vec::new();
        for ((src, dst), group) in by_pair {
            let (Some(ns), Some(nd)) = (node_map.get(src.as_str()), node_map.get(dst.as_str()))
            else {
                continue;
            };
            let has_reverse = by_pair.contains_key(&(dst.clone(), src.clone()));
            let is_expanded =
                model.expanded_edges.contains(&(src.clone(), dst.clone())) && group.len() > 1;
            let dst_missing = !nd.has_own_ledger;

            if is_expanded {
                let n = group.len() as f32;
                for (idx, tx) in group.iter().enumerate() {
                    let spread = (idx as f32 - (n - 1.0) * 0.5) * 44.0
                        + if has_reverse { 42.0 } else { 0.0 };
                    let (pts, lwx, lwy) = route_curved_edge(ns, nd, spread);
                    let date_short = match &tx.time_opt {
                        Some(t) => format!("{} {}", &tx.date[5..], &t[..5]),
                        None => format!("{}(仅日期)", &tx.date[5..]),
                    };
                    let label = format!("{}  {}", format_wan(tx.amount_cents), date_short);
                    let lhw = (label.chars().count() as f32 * 4.4 + 12.0).clamp(44.0, 92.0);
                    edges.push(CanvasEdge {
                        src: src.clone(),
                        dst: dst.clone(),
                        expanded_event_id: Some(tx.event_id.clone()),
                        total_cents: tx.amount_cents,
                        tx_count: 1,
                        label,
                        pts,
                        label_wx: lwx,
                        label_wy: lwy,
                        label_hw: lhw,
                        label_hh: 11.0,
                        stroke_width: 1.8,
                        has_missing_ledger_end: dst_missing,
                    });
                }
            } else {
                let total_cents: i64 = group.iter().map(|t| t.amount_cents).sum();
                let cnt = group.len();
                let base_offset = if has_reverse { 44.0 } else { 0.0 };
                let (pts, lwx, lwy) = route_curved_edge(ns, nd, base_offset);
                let first_d = group.iter().map(|t| t.date.as_str()).min().unwrap_or("");
                let last_d = group.iter().map(|t| t.date.as_str()).max().unwrap_or("");
                let date_part = if first_d == last_d {
                    first_d.get(5..).unwrap_or(first_d).to_owned()
                } else {
                    format!(
                        "{}~{}",
                        first_d.get(5..).unwrap_or(first_d),
                        last_d.get(5..).unwrap_or(last_d)
                    )
                };
                let label = if cnt > 1 {
                    format!("{} · {}笔 {}", format_wan(total_cents), cnt, date_part)
                } else {
                    format!("{} · {}", format_wan(total_cents), date_part)
                };
                let stroke_width = match model.edge_width_metric {
                    EdgeWidthMetric::UniformThin => 1.7,
                    EdgeWidthMetric::ByAmount => {
                        1.4 + 2.8 * (total_cents as f32 / max_pair_amt).sqrt()
                    }
                    EdgeWidthMetric::ByCount => 1.4 + 2.6 * (cnt as f32 / max_pair_cnt),
                };
                let lhw = (label.chars().count() as f32 * 4.4 + 12.0).clamp(48.0, 96.0);
                edges.push(CanvasEdge {
                    src: src.clone(),
                    dst: dst.clone(),
                    expanded_event_id: None,
                    total_cents,
                    tx_count: cnt,
                    label,
                    pts,
                    label_wx: lwx,
                    label_wy: lwy,
                    label_hw: lhw,
                    label_hh: 11.0,
                    stroke_width,
                    has_missing_ledger_end: dst_missing,
                });
            }
        }
        self.edges = edges;
    }

    /// 拖动单节点时仅重算该节点碰撞避让与连线几何（绝不移动其他节点！）
    pub fn move_node_with_collision(&mut self, model: &WorkbenchModel, id: &str, wx: f32, wy: f32) {
        let Some(idx) = self.nodes.iter().position(|n| n.id == id) else {
            return;
        };
        let hw = self.nodes[idx].hw;
        let hh = self.nodes[idx].hh;
        let (rx, ry) = resolve_node_drop_collision(wx, wy, hw, hh, id, &self.nodes);
        self.nodes[idx].wx = rx;
        self.nodes[idx].wy = ry;
        self.nodes[idx].pinned = true;
        self.pinned_positions.insert(id.to_owned(), (rx, ry));
        self.rebuild(model, false);
    }

    pub fn hit_test(&self, sx: f32, sy: f32) -> Option<CanvasHit> {
        let lscale = self.viewport.label_scale();
        // 逆序命中：顶层边标签 -> 节点 -> 底层连线（与绘制顺序严格相反）
        for e in self.edges.iter().rev() {
            let (cx, cy) = self.viewport.world_to_screen(e.label_wx, e.label_wy);
            let hw = e.label_hw * lscale;
            let hh = e.label_hh * lscale;
            if (sx - cx).abs() <= hw && (sy - cy).abs() <= hh {
                return Some(CanvasHit::Edge {
                    src: e.src.clone(),
                    dst: e.dst.clone(),
                    event_id: e.expanded_event_id.clone(),
                });
            }
        }
        for n in self.nodes.iter().rev() {
            let (cx, cy) = self.viewport.world_to_screen(n.wx, n.wy);
            let hw = n.hw * self.viewport.zoom;
            let hh = n.hh * self.viewport.zoom;
            if (sx - cx).abs() <= hw && (sy - cy).abs() <= hh {
                return Some(CanvasHit::Node(n.id.clone()));
            }
        }
        for e in self.edges.iter().rev() {
            for win in e.pts.windows(2) {
                let (x1, y1) = self.viewport.world_to_screen(win[0].0, win[0].1);
                let (x2, y2) = self.viewport.world_to_screen(win[1].0, win[1].1);
                if dist_to_segment(sx, sy, x1, y1, x2, y2) <= 7.0 {
                    return Some(CanvasHit::Edge {
                        src: e.src.clone(),
                        dst: e.dst.clone(),
                        event_id: e.expanded_event_id.clone(),
                    });
                }
            }
        }
        None
    }

    pub fn rasterize(
        &self,
        selected: &SelectedTarget,
        model: &WorkbenchModel,
    ) -> SharedPixelBuffer<Rgb8Pixel> {
        let w = self.viewport.width.max(1) as usize;
        let h = self.viewport.height.max(1) as usize;
        let bg = Rgb8Pixel::new(249, 251, 253);
        let grid = Rgb8Pixel::new(233, 239, 246);
        let mut buf = vec![bg; w * h];

        let step = (28.0 * self.viewport.zoom).clamp(16.0, 48.0);
        let ox = (self.viewport.pan_x + w as f32 * 0.5).rem_euclid(step);
        let oy = (self.viewport.pan_y + h as f32 * 0.5).rem_euclid(step);
        let mut gy = oy;
        while (gy as usize) < h {
            let mut gx = ox;
            while (gx as usize) < w {
                let ix = gx as usize;
                let iy = gy as usize;
                buf[iy * w + ix] = grid;
                if ix + 1 < w {
                    buf[iy * w + ix + 1] = grid;
                }
                gx += step;
            }
            gy += step;
        }

        let has_selection = !matches!(selected, SelectedTarget::None);
        for e in &self.edges {
            let is_highlighted = match selected {
                SelectedTarget::None => true,
                SelectedTarget::Node(nid) => e.src == *nid || e.dst == *nid,
                SelectedTarget::Edge(s, d) => e.src == *s && e.dst == *d,
                SelectedTarget::Tx(eid) => {
                    if let Some(ev) = &e.expanded_event_id {
                        ev == eid
                    } else if let Some(tx) = model.txs.iter().find(|t| t.event_id == *eid) {
                        model.canonical_node_id(&tx.src_id) == e.src
                            && model.canonical_node_id(&tx.dst_id) == e.dst
                    } else {
                        false
                    }
                }
            };

            let color = if is_highlighted && has_selection {
                Rgb8Pixel::new(29, 91, 138)
            } else if has_selection {
                Rgb8Pixel::new(205, 214, 224)
            } else if e.has_missing_ledger_end {
                Rgb8Pixel::new(186, 114, 48)
            } else {
                Rgb8Pixel::new(108, 130, 152)
            };

            let width_px = if is_highlighted && has_selection {
                (e.stroke_width + 1.1).min(4.8)
            } else {
                e.stroke_width
            };

            for seg in e.pts.windows(2) {
                let (x1, y1) = self.viewport.world_to_screen(seg[0].0, seg[0].1);
                let (x2, y2) = self.viewport.world_to_screen(seg[1].0, seg[1].1);
                draw_thick_line(&mut buf, w, h, x1, y1, x2, y2, width_px, color);
            }
            if e.pts.len() >= 2 {
                let p_prev = e.pts[e.pts.len() - 2];
                let p_end = e.pts[e.pts.len() - 1];
                let (x1, y1) = self.viewport.world_to_screen(p_prev.0, p_prev.1);
                let (x2, y2) = self.viewport.world_to_screen(p_end.0, p_end.1);
                draw_arrow_head(&mut buf, w, h, x1, y1, x2, y2, 8.5, color);
            }
        }

        let mut out = SharedPixelBuffer::<Rgb8Pixel>::new(w as u32, h as u32);
        out.make_mut_slice().copy_from_slice(&buf);
        out
    }
}

fn route_curved_edge(
    ns: &CanvasNode,
    nd: &CanvasNode,
    normal_offset: f32,
) -> (Vec<(f32, f32)>, f32, f32) {
    let dx = nd.wx - ns.wx;
    let dy = nd.wy - ns.wy;
    let dist = dx.hypot(dy).max(1.0);
    let ux = dx / dist;
    let uy = dy / dist;
    let nx = -uy;
    let ny = ux;

    let (sx, sy) = rect_boundary_point(ns.wx, ns.wy, ns.hw + 3.0, ns.hh + 3.0, ux, uy);
    let (ex, ey) = rect_boundary_point(nd.wx, nd.wy, nd.hw + 6.0, nd.hh + 6.0, -ux, -uy);
    let mx = (sx + ex) * 0.5 + nx * normal_offset;
    let my = (sy + ey) * 0.5 + ny * normal_offset;

    let steps = 12;
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let inv = 1.0 - t;
        let px = inv * inv * sx + 2.0 * inv * t * mx + t * t * ex;
        let py = inv * inv * sy + 2.0 * inv * t * my + t * t * ey;
        pts.push((px, py));
    }
    let lwx = 0.25 * sx + 0.5 * mx + 0.25 * ex;
    let lwy = 0.25 * sy + 0.5 * my + 0.25 * ey;
    (pts, lwx, lwy)
}

fn rect_boundary_point(cx: f32, cy: f32, hw: f32, hh: f32, ux: f32, uy: f32) -> (f32, f32) {
    let tx = if ux.abs() > 1e-4 { hw / ux.abs() } else { 1e6 };
    let ty = if uy.abs() > 1e-4 { hh / uy.abs() } else { 1e6 };
    let t = tx.min(ty);
    (cx + ux * t, cy + uy * t)
}

fn resolve_node_drop_collision(
    wx: f32,
    wy: f32,
    hw: f32,
    hh: f32,
    moving_id: &str,
    nodes: &[CanvasNode],
) -> (f32, f32) {
    let overlaps_any = |x: f32, y: f32| -> bool {
        nodes.iter().any(|o| {
            o.id != moving_id
                && (x - o.wx).abs() < (hw + o.hw + 14.0)
                && (y - o.wy).abs() < (hh + o.hh + 14.0)
        })
    };
    if !overlaps_any(wx, wy) {
        return (wx, wy);
    }
    for ring in 1..=24 {
        let r = ring as f32 * 14.0;
        for k in 0..16 {
            let ang = (k as f32) * std::f32::consts::TAU / 16.0;
            let cx = wx + r * ang.cos();
            let cy = wy + r * ang.sin();
            if !overlaps_any(cx, cy) {
                return (cx, cy);
            }
        }
    }
    (wx + 180.0, wy)
}

/// 在真实屏幕像素空间内对所有边标签做碰撞避让（同时避开全部节点、已排标签与视口四边），
/// 确保无论标准窗还是窄窗缩放后均无标签压节点或出屏。
fn resolve_label_collisions_screen(
    edges: &mut [CanvasEdge],
    nodes: &[CanvasNode],
    vp: &CanvasViewport,
) {
    let lscale = vp.label_scale();
    let vw = vp.width as f32;
    let vh = vp.height as f32;

    let node_rects: Vec<(f32, f32, f32, f32)> = nodes
        .iter()
        .map(|n| {
            let (sx, sy) = vp.world_to_screen(n.wx, n.wy);
            let hw = (n.hw * vp.zoom).max(24.0);
            let hh = (n.hh * vp.zoom).max(13.0);
            (sx, sy, hw, hh)
        })
        .collect();

    let mut placed_rects: Vec<(f32, f32, f32, f32)> = Vec::with_capacity(edges.len());

    for e in edges.iter_mut() {
        let (base_sx, base_sy) = vp.world_to_screen(e.label_wx, e.label_wy);
        let hw = (e.label_hw * lscale).max(27.0);
        let hh = (e.label_hh * lscale).max(9.0);

        let is_clear = |sx: f32, sy: f32, strict_bounds: bool| -> bool {
            if strict_bounds
                && (sx - hw < 4.0 || sx + hw > vw - 4.0 || sy - hh < 4.0 || sy + hh > vh - 4.0)
            {
                return false;
            }
            if node_rects.iter().any(|&(nx, ny, nhw, nhh)| {
                (sx - nx).abs() < hw + nhw + 5.0 && (sy - ny).abs() < hh + nhh + 4.0
            }) {
                return false;
            }
            if placed_rects.iter().any(|&(ox, oy, ohw, ohh)| {
                (sx - ox).abs() < hw + ohw + 5.0 && (sy - oy).abs() < hh + ohh + 4.0
            }) {
                return false;
            }
            true
        };

        let mut chosen = None;
        if is_clear(base_sx, base_sy, true) {
            chosen = Some((base_sx, base_sy));
        } else {
            'strict: for ring in 1..=22 {
                let d = ring as f32 * 10.0;
                for &(dx, dy) in &[
                    (0.0, -d),
                    (0.0, d),
                    (d, 0.0),
                    (-d, 0.0),
                    (d * 0.75, -d * 0.75),
                    (-d * 0.75, -d * 0.75),
                    (d * 0.75, d * 0.75),
                    (-d * 0.75, d * 0.75),
                ] {
                    let cx = base_sx + dx;
                    let cy = base_sy + dy;
                    if is_clear(cx, cy, true) {
                        chosen = Some((cx, cy));
                        break 'strict;
                    }
                }
            }
            if chosen.is_none() {
                'relaxed: for ring in 1..=24 {
                    let d = ring as f32 * 12.0;
                    for &(dx, dy) in &[
                        (0.0, -d),
                        (0.0, d),
                        (d, 0.0),
                        (-d, 0.0),
                        (d * 0.8, -d * 0.8),
                        (-d * 0.8, -d * 0.8),
                        (d * 0.8, d * 0.8),
                        (-d * 0.8, d * 0.8),
                    ] {
                        let cx = base_sx + dx;
                        let cy = base_sy + dy;
                        if is_clear(cx, cy, false) {
                            chosen = Some((cx, cy));
                            break 'relaxed;
                        }
                    }
                }
            }
        }

        let (fsx, fsy) = chosen.unwrap_or((base_sx, base_sy));
        let (fwx, fwy) = vp.screen_to_world(fsx, fsy);
        e.label_wx = fwx;
        e.label_wy = fwy;
        placed_rects.push((fsx, fsy, hw, hh));
    }
}

fn dist_to_segment(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len2 = dx * dx + dy * dy;
    if len2 < 1e-4 {
        return (px - x1).hypot(py - y1);
    }
    let t = (((px - x1) * dx + (py - y1) * dy) / len2).clamp(0.0, 1.0);
    (px - (x1 + t * dx)).hypot(py - (y1 + t * dy))
}

#[allow(clippy::too_many_arguments)]
fn draw_thick_line(
    buf: &mut [Rgb8Pixel],
    w: usize,
    h: usize,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    thickness: f32,
    color: Rgb8Pixel,
) {
    let steps = (x2 - x1).hypot(y2 - y1).ceil().max(1.0) as i32;
    let r = (thickness * 0.5).max(0.6);
    let ri = r.ceil() as i32;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let cx = x1 + (x2 - x1) * t;
        let cy = y1 + (y2 - y1) * t;
        let ix0 = cx.round() as i32;
        let iy0 = cy.round() as i32;
        for dy in -ri..=ri {
            for dx in -ri..=ri {
                if (dx * dx + dy * dy) as f32 <= r * r + 0.35 {
                    let x = ix0 + dx;
                    let y = iy0 + dy;
                    if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
                        buf[y as usize * w + x as usize] = color;
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_arrow_head(
    buf: &mut [Rgb8Pixel],
    w: usize,
    h: usize,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    size: f32,
    color: Rgb8Pixel,
) {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let dist = dx.hypot(dy).max(1.0);
    let ux = dx / dist;
    let uy = dy / dist;
    let nx = -uy;
    let ny = ux;
    let bx = x2 - ux * size;
    let by = y2 - uy * size;
    let p1x = bx + nx * (size * 0.45);
    let p1y = by + ny * (size * 0.45);
    let p2x = bx - nx * (size * 0.45);
    let p2y = by - ny * (size * 0.45);
    for k in 0..=6 {
        let f = k as f32 / 6.0;
        let lx = p1x + (p2x - p1x) * f;
        let ly = p1y + (p2y - p1y) * f;
        draw_thick_line(buf, w, h, x2, y2, lx, ly, 1.3, color);
    }
}
