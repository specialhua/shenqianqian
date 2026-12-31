mod probe;
mod scene;
mod window_backend;
mod worker;

use scene::{CanvasLayoutState, GraphScene, HitTarget, SceneConfig, Viewport};
use slint::{Image, ModelRc, SharedString};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
};
use trace_core::{
    cents, project_three_tier, yuan, Event, GraphFilter, GraphProjection, ReviewKind,
};
use trace_store::Res;
use worker::{Command, Request, Response, ResponseBody, ResponseGuard, Snapshot, WorkerHandle};

const CANVAS_W: i32 = 1112;
const CANVAS_H: i32 = 256;
const CANVAS_H_MAX: i32 = 640;

slint::slint! {
import { Button, LineEdit, TextEdit } from "std-widgets.slint";
export struct Mark {
    px: int,
    py: int,
    pw: int,
    ph: int,
    label: string,
    node: bool,
    own-ledger: bool,
    pinned: bool,
    selected: bool,
    pending-badge: bool,
}
export component Desk inherits Window {
 title: "审钱钱 (shenqianqian) · 财政资金追踪 · 关系图与查证";
 width: 1160px; height: 780px; background:#f2f5f8;
 in property <image> links;
 in property <[Mark]> marks;
 in property <string> stats;
 in property <string> tier-stats: "全项目：0笔 0.00元  |  筛选：0笔 0.00元  |  画布已绘制：0笔 0.00元（0点/0边）";
 in property <string> mode-label: "内存演示（关闭清空）";
 in property <string> detail-title: "证据、导入预检与多候选复核 · 点击节点/金额查看原行，拖动节点固定坐标，支持 Ctrl+A / Ctrl+C 复制";
 in property <string> cand-label: "候选 0/0";
 in property <string> sheet-label: "表 0/0";
 in property <string> zoom-label: "100%";
 in property <string> hidden-label: "显全部";
 in property <bool> preview-ready: false;
 in property <bool> mapping-ready: false;
 in property <bool> mapping-reverse: false;
 in property <bool> cand-ready: false;
 in property <bool> can-undo: false;
 in property <bool> has-batch: false;
 in property <bool> delete-armed: false;
 in property <bool> can-hide-node: false;
 in property <bool> can-unpin-node: false;
 in property <bool> has-hidden-nodes: false;
 in property <bool> has-pinned-nodes: false;
 in property <bool> can-undo-move: false;
 in property <bool> canvas-maximized: false;
 in property <bool> busy: false;
 in-out property <string> detail;
 in-out property <string> db-path;
 in-out property <string> db-key;
 in-out property <string> source: "fixtures/A.xlsx";
 in-out property <string> map-owner;
 in-out property <string> map-owner-name;
 in-out property <string> map-owner-cards;
 in-out property <string> map-overrides;
 in-out property <string> review-reason;
 in-out property <string> task-name: "sample";
 in-out property <string> anchor-id;
 in-out property <string> filter-query;
 in-out property <string> filter-date-from;
 in-out property <string> filter-date-to;
 in-out property <string> filter-min-amt;
 in-out property <string> filter-max-amt;
 callback action(string);
 callback canvas-pointer(string, float, float);
 callback canvas-scroll(float, float, float);
 callback drain-responses();

 Rectangle {x:0px; y:0px; width:100%; height:46px; background:#16364f;
 Text {x:24px; y:7px; color:white; text:"审钱钱"; font-size:22px; font-weight:700;}
 Text {x:108px; y:13px; color:#93d4ce; text:root.mode-label; font-size:13px;}
 Text {x:470px; y:13px; color:white; text:root.stats; font-size:13px;}
 }

 // 第 1 行：持久加密工作库（新建 / 解锁 / 切回内存演示），口令严格遮蔽
 HorizontalLayout {x:24px; y:50px; width:1112px; height:26px; spacing:6px; visible:!root.canvas-maximized;
 LineEdit {text <=> root.db-path; placeholder-text:"加密工作库路径（如 ~/shenqianqian-work/test.db）"; horizontal-stretch:2;}
 LineEdit {text <=> root.db-key; input-type: InputType.password; placeholder-text:"库口令（遮蔽输入，错误口令不覆盖文件）"; horizontal-stretch:1;}
 Button {text:"新建加密库"; enabled:!root.busy; clicked=>{root.action("db_create");}}
 Button {text:"解锁加密库"; enabled:!root.busy; clicked=>{root.action("db_unlock");}}
 Button {text:"内存演示"; enabled:!root.busy; clicked=>{root.action("db_demo");}}
 }

 // 第 2 行：标准表 / 银行原始表（XLSX / XLS / CSV）导入前预检 / 确认 / 取消
 HorizontalLayout {x:24px; y:80px; width:1112px; height:26px; spacing:6px; visible:!root.canvas-maximized;
 LineEdit {text <=> root.source; placeholder-text:"标准 XLSX 或银行原始 XLSX / XLS / CSV 路径"; horizontal-stretch:2;}
 Button {text:"预览导入"; enabled:!root.busy; clicked=>{root.action("preview");}}
 Button {text:"预检 A"; enabled:!root.busy; clicked=>{root.action("preview_a");}}
 Button {text:"预检 B"; enabled:!root.busy; clicked=>{root.action("preview_b");}}
 Button {text:"确认写入"; enabled:!root.busy && root.preview-ready; clicked=>{root.action("commit");}}
 Button {text:"取消导入"; enabled:!root.busy && (root.preview-ready || root.mapping-ready); clicked=>{root.action("cancel");}}
 Button {text:"隔离待核"; enabled:!root.busy; clicked=>{root.action("quarantine");}}
 Button {text:"全部关系"; enabled:!root.busy; clicked=>{root.action("all");}}
 }

 // 第 3 行：P2.5 银行原始电子表格引导映射与主体身份核对（主账号/户名/关联卡号/列微调，严禁静默落库）
 HorizontalLayout {x:24px; y:110px; width:1112px; height:26px; spacing:5px; visible:!root.canvas-maximized;
 Button {text:"切表"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_next_sheet");}}
 Text {text:root.sheet-label; vertical-alignment:center; color:#224861; font-size:12px; width:48px;}
 LineEdit {text <=> root.map-owner; enabled:root.mapping-ready; placeholder-text:"主账号/卡号"; horizontal-stretch:2;}
 LineEdit {text <=> root.map-owner-name; enabled:root.mapping-ready; placeholder-text:"本方户名"; horizontal-stretch:1;}
 LineEdit {text <=> root.map-owner-cards; enabled:root.mapping-ready; placeholder-text:"关联卡号(多卡须显式填入)"; horizontal-stretch:2;}
 LineEdit {text <=> root.map-overrides; enabled:root.mapping-ready; placeholder-text:"列微调(如 dir=14)"; horizontal-stretch:1;}
 Button {text: root.mapping-reverse ? "倒序:开" : "倒序:关"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_toggle_rev");}}
 Button {text:"刷新"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_refresh");}}
 Button {text:"按映射预检"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_confirm");}}
 Button {text:"存标准表"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_export");}}
 }

 // 第 4 行：P2 多候选并列复核（任选候选、填复核理由、确认同一笔 / 标为不同笔 / 撤销）
 HorizontalLayout {x:24px; y:140px; width:1112px; height:26px; spacing:6px; visible:!root.canvas-maximized;
 Button {text:"查看候选"; enabled:!root.busy; clicked=>{root.action("review");}}
 Button {text:"上一对"; enabled:!root.busy && root.cand-ready; clicked=>{root.action("cand_prev");}}
 Button {text:"下一对"; enabled:!root.busy && root.cand-ready; clicked=>{root.action("cand_next");}}
 Text {text:root.cand-label; vertical-alignment:center; color:#224861; font-size:12px; width:68px;}
 LineEdit {text <=> root.review-reason; placeholder-text:"复核理由（可选，随复核决定持久保存）"; horizontal-stretch:2;}
 Button {text:"确认同一笔"; enabled:!root.busy && root.cand-ready; clicked=>{root.action("confirm");}}
 Button {text:"标为不同笔"; enabled:!root.busy && root.cand-ready; clicked=>{root.action("distinct");}}
 Button {text:"撤销复核"; enabled:!root.busy && root.can-undo; clicked=>{root.action("undo_review");}}
 }

 // 第 5 行：锚点任务与批次管理 + P0 诊断
 HorizontalLayout {x:24px; y:170px; width:1112px; height:26px; spacing:6px; visible:!root.canvas-maximized;
 LineEdit {text <=> root.task-name; placeholder-text:"任务名"; width:96px;}
 LineEdit {text <=> root.anchor-id; placeholder-text:"锚点行 ID（批次摘要:物理行号）"; horizontal-stretch:2;}
 Button {text:"保存锚点"; enabled:!root.busy; clicked=>{root.action("task_save");}}
 Button {text:"运行任务"; enabled:!root.busy; clicked=>{root.action("task_run");}}
 Button {text: root.delete-armed ? "确认删末批" : "删末批"; enabled:!root.busy && root.has-batch; clicked=>{root.action("delete_last");}}
 Button {text:"环境诊断"; enabled:!root.busy; clicked=>{root.action("probe");}}
 Button {text:"加密库自检"; enabled:!root.busy; clicked=>{root.action("crypto");}}
 }

 // 第 6 行：P3 / P3.1 组合筛选（关键字、起止公历日期、最小/最大金额，校验错误保留原画布）
 HorizontalLayout {x:24px; y: root.canvas-maximized ? 50px : 200px; width:1112px; height:26px; spacing:6px;
 LineEdit {text <=> root.filter-query; placeholder-text:"筛选 账号/户名/参考号/摘要（绝不用姓名连边）"; horizontal-stretch:3;}
 LineEdit {text <=> root.filter-date-from; placeholder-text:"起日 YYYY-MM-DD"; width:112px;}
 LineEdit {text <=> root.filter-date-to; placeholder-text:"止日 YYYY-MM-DD"; width:112px;}
 LineEdit {text <=> root.filter-min-amt; placeholder-text:"最小元"; width:84px;}
 LineEdit {text <=> root.filter-max-amt; placeholder-text:"最大元"; width:84px;}
 Button {text:"筛选"; enabled:!root.busy; clicked=>{root.action("filter_apply");}}
 Button {text:"清筛选"; enabled:!root.busy; clicked=>{root.action("filter_clear");}}
 }

 // 第 7 行：P3.1 节点显隐、单点/全部解固、撤销移动、主动整理布局、缩放与画布最大化/恢复
 HorizontalLayout {x:24px; y: root.canvas-maximized ? 80px : 230px; width:1112px; height:26px; spacing:6px;
 Button {text:"隐节点"; enabled:!root.busy && root.can-hide-node; clicked=>{root.action("hide_node");}}
 Button {text:root.hidden-label; enabled:!root.busy && root.has-hidden-nodes; clicked=>{root.action("show_all_nodes");}}
 Button {text:"解固此点"; enabled:!root.busy && root.can-unpin-node; clicked=>{root.action("unpin_node");}}
 Button {text:"全解固"; enabled:!root.busy && root.has-pinned-nodes; clicked=>{root.action("unpin_all");}}
 Button {text:"撤销移动"; enabled:!root.busy && root.can-undo-move; clicked=>{root.action("undo_move");}}
 Button {text:"整理布局"; enabled:!root.busy; clicked=>{root.action("tidy_layout");}}
 Rectangle {horizontal-stretch:1; background:transparent;}
 Button {text:"-"; width:30px; enabled:!root.busy; clicked=>{root.action("zoom_out");}}
 Button {text:root.zoom-label; width:58px; enabled:!root.busy; clicked=>{root.action("zoom_reset");}}
 Button {text:"+"; width:30px; enabled:!root.busy; clicked=>{root.action("zoom_in");}}
 Button {text: root.canvas-maximized ? "恢复画布" : "最大化画布"; enabled:!root.busy; clicked=>{root.action("toggle_canvas_max");}}
 }

 // P3 / P3.1 关系图画布区（支持碰撞体自由拖动、偏移保持、滚轮定点缩放、双击/单击下钻与最大化）
 Rectangle {x:24px; y: root.canvas-maximized ? 110px : 260px; width:1112px; height: root.canvas-maximized ? 640px : 256px; background:white; border-radius:8px; border-width:1px; border-color:#d5e1e8; clip:true;
 Image {source:root.links; width:100%; height:100%;}
 for m in root.marks : Rectangle {
 x:m.px * 1px; y:m.py * 1px; width:m.pw * 1px; height:m.ph * 1px;
 background: m.node
     ? (m.selected ? #b53d0c : (m.own-ledger ? #184c66 : #3d6b80))
     : (m.selected ? #ffe8db : (m.pending-badge ? #fff5d6 : #e0f2ef));
 border-width: (m.selected || m.pinned) ? 2px : 1px;
 border-color: m.selected ? #d64912 : (m.pinned ? #e2a830 : (m.node ? #10364a : #9bc9c2));
 border-radius: m.node ? 7px : 6px;
 Text {
     text:m.label;
     horizontal-alignment:center;
     vertical-alignment:center;
     overflow:elide;
     color: m.node ? white : (m.selected ? #8a2804 : #065955);
     font-size: m.node ? 14px : 12px;
     font-weight: 600;
 }
 }
 canvas-touch := TouchArea {
 width:100%; height:100%;
 pointer-event(ev) => {
     if (ev.kind == PointerEventKind.down) {
         root.canvas-pointer("down", self.mouse-x / 1px, self.mouse-y / 1px);
     } else if (ev.kind == PointerEventKind.up) {
         root.canvas-pointer("up", self.mouse-x / 1px, self.mouse-y / 1px);
     }
 }
 moved => {
     if (self.pressed) {
         root.canvas-pointer("move", self.mouse-x / 1px, self.mouse-y / 1px);
     }
 }
 scroll-event(ev) => {
     root.canvas-scroll(ev.delta-y / 1px, self.mouse-x / 1px, self.mouse-y / 1px);
     accept
 }
 }
 }

 // 三层独立统计与截断提示栏（最大化时贴底可见）
 Text {x:26px; y: root.canvas-maximized ? 754px : 520px; width:1108px; height:18px; text:root.tier-stats; font-size:12px; color:#105369; font-weight:600; overflow:elide;}
 Text {x:26px; y:540px; width:1108px; height:18px; text:root.detail-title; font-size:13px; color:#224861; overflow:elide; visible:!root.canvas-maximized;}
 TextEdit {x:24px; y:560px; width:1112px; height:210px; text:root.detail; read-only:true; visible:!root.canvas-maximized;}
}
}

#[derive(Clone, Debug)]
enum DragMode {
    None,
    Node {
        id: String,
        start_sx: f32,
        start_sy: f32,
        grab_offset_wx: f32,
        grab_offset_wy: f32,
        moved: bool,
    },
    Pan {
        last_sx: f32,
        last_sy: f32,
    },
    ClickEdge {
        target: HitTarget,
    },
}

struct UiState {
    guard: ResponseGuard,
    backend: String,
    font_info: String,
    staged_preview_seq: Option<u64>,
    staged_mapping_seq: Option<u64>,
    mapping_sheet_count: usize,
    mapping_selected_sheet: usize,
    mapping_reverse: bool,
    last_snapshot: Option<Snapshot>,
    active_task_events: Option<Vec<Event>>,
    selected_candidate: usize,
    last_batch_hash: Option<String>,
    last_batch_owner: String,
    delete_armed_hash: Option<String>,
    // P3 / P3.1 独立视图状态与投影/详情缓存（拖动仅更新几何，不重跑投影或扫描事件）
    filter: GraphFilter,
    hidden_nodes: BTreeSet<String>,
    layout_state: CanvasLayoutState,
    viewport: Viewport,
    scene_config: SceneConfig,
    projection: Option<GraphProjection>,
    scene: GraphScene,
    node_detail_cache: BTreeMap<String, String>,
    edge_detail_cache: BTreeMap<(String, String), String>,
    selected: Option<HitTarget>,
    canvas_maximized: bool,
    drag: DragMode,
}

impl UiState {
    fn new(backend: String, font_info: String) -> Self {
        Self {
            guard: ResponseGuard::default(),
            backend,
            font_info,
            staged_preview_seq: None,
            staged_mapping_seq: None,
            mapping_sheet_count: 0,
            mapping_selected_sheet: 0,
            mapping_reverse: false,
            last_snapshot: None,
            active_task_events: None,
            selected_candidate: 0,
            last_batch_hash: None,
            last_batch_owner: String::new(),
            delete_armed_hash: None,
            filter: GraphFilter::default(),
            hidden_nodes: BTreeSet::new(),
            layout_state: CanvasLayoutState::default(),
            viewport: Viewport::new(CANVAS_W, CANVAS_H),
            scene_config: SceneConfig::default(),
            projection: None,
            scene: GraphScene::default(),
            node_detail_cache: BTreeMap::new(),
            edge_detail_cache: BTreeMap::new(),
            selected: None,
            canvas_maximized: false,
            drag: DragMode::None,
        }
    }

    fn get_or_format_node_detail(&mut self, id: &str) -> Option<String> {
        if let Some(cached) = self.node_detail_cache.get(id) {
            return Some(cached.clone());
        }
        let proj = self.projection.as_ref()?;
        let text = self.scene.format_node_detail(id, proj)?;
        self.node_detail_cache.insert(id.to_owned(), text.clone());
        Some(text)
    }

    fn get_or_format_edge_detail(&mut self, src: &str, dst: &str) -> Option<String> {
        let key = (src.to_owned(), dst.to_owned());
        if let Some(cached) = self.edge_detail_cache.get(&key) {
            return Some(cached.clone());
        }
        let proj = self.projection.as_ref()?;
        let text = self.scene.format_edge_detail(src, dst, proj)?;
        self.edge_detail_cache.insert(key, text.clone());
        Some(text)
    }
}

/// 构造 Slint 叠加图元：先节点 `nodes[0..N]`、后边标签 `edges[0..M]`。
/// 绘制顺序（由底到顶）为「底层连线 → 节点 → 边标签」，与 `GraphScene::hit_test`（逆序命中）严格一致！
fn build_marks(scene: &GraphScene, vp: &Viewport, selected: Option<&HitTarget>) -> Vec<Mark> {
    let mut marks = Vec::with_capacity(scene.nodes.len() + scene.edges.len());

    for n in &scene.nodes {
        let r = n.screen_rect(vp);
        let is_selected = matches!(selected, Some(HitTarget::Node { id }) if *id == n.id);
        let label = if n.pinned {
            format!("[固] {}", n.id)
        } else {
            n.id.clone()
        };
        marks.push(Mark {
            px: r.x.round() as i32,
            py: r.y.round() as i32,
            pw: r.w.round() as i32,
            ph: r.h.round() as i32,
            label: label.into(),
            node: true,
            own_ledger: n.has_own_ledger,
            pinned: n.pinned,
            selected: is_selected,
            pending_badge: false,
        });
    }

    for e in &scene.edges {
        let r = e.screen_label_rect(vp);
        let is_selected = match selected {
            Some(HitTarget::EdgeLabel { src, dst }) | Some(HitTarget::EdgeLine { src, dst }) => {
                *src == e.src && *dst == e.dst
            }
            _ => false,
        };
        marks.push(Mark {
            px: r.x.round() as i32,
            py: r.y.round() as i32,
            pw: r.w.round() as i32,
            ph: r.h.round() as i32,
            label: e.label.clone().into(),
            node: false,
            own_ledger: false,
            pinned: false,
            selected: is_selected,
            pending_badge: e.has_pending,
        });
    }
    marks
}

fn format_tier_stats(proj: &GraphProjection, scene: &GraphScene, hidden_count: usize) -> String {
    let mut parts = vec![format!(
        "全项目：{}笔 {}元",
        proj.project_stats.confirmed_event_count,
        yuan(proj.project_stats.confirmed_total)
    )];
    if let Some(ts) = &proj.task_stats {
        parts.push(format!(
            "任务命中：{}笔 {}元",
            ts.confirmed_event_count,
            yuan(ts.confirmed_total)
        ));
    }
    parts.push(format!(
        "筛选：{}笔 {}元",
        proj.filtered_stats.confirmed_event_count,
        yuan(proj.filtered_stats.confirmed_total)
    ));
    if scene.truncation.truncated {
        parts.push(format!(
            "已绘制：{}笔 {}元（{}点/{}边）",
            scene.truncation.rendered_event_count,
            yuan(scene.truncation.rendered_amount),
            scene.truncation.rendered_nodes,
            scene.truncation.rendered_edges,
        ));
        parts.push(format!(
            "⚠未绘制：{}笔 {}元（{}点/{}边）",
            scene.truncation.omitted_event_count,
            yuan(scene.truncation.omitted_amount),
            scene.truncation.omitted_nodes,
            scene.truncation.omitted_edges,
        ));
    } else {
        parts.push(format!(
            "画布已绘制：{}笔 {}元（{}点/{}边）",
            scene.truncation.rendered_event_count,
            yuan(scene.truncation.rendered_amount),
            scene.truncation.rendered_nodes,
            scene.truncation.rendered_edges,
        ));
    }
    if !proj.unknown_counterparty_events.is_empty() {
        parts.push(format!(
            "无具名对手：{}笔(未并节点)",
            proj.unknown_counterparty_events.len()
        ));
    }
    if hidden_count > 0 {
        parts.push(format!("已隐藏节点：{hidden_count}"));
    }
    parts.join("  |  ")
}

/// 仅重绘视口图像与控件屏幕坐标（拖动/平移/缩放/撤销/选中高亮时绝不重建投影）。
fn paint_viewport(w: &Desk, ui: &UiState) {
    let img = ui.scene.rasterize(&ui.viewport, ui.selected.as_ref());
    let marks = build_marks(&ui.scene, &ui.viewport, ui.selected.as_ref());
    w.set_links(Image::from_rgb8(img));
    w.set_marks(ModelRc::from(marks.as_slice()));
    w.set_zoom_label(format!("{}%", (ui.viewport.zoom * 100.0).round() as i32).into());
    let sel_node_id = match &ui.selected {
        Some(HitTarget::Node { id }) => Some(id.as_str()),
        _ => None,
    };
    w.set_can_hide_node(sel_node_id.is_some());
    w.set_can_unpin_node(sel_node_id.is_some_and(|id| ui.layout_state.is_pinned(id)));
    w.set_has_hidden_nodes(!ui.hidden_nodes.is_empty());
    w.set_hidden_label(
        if ui.hidden_nodes.is_empty() {
            "显全部".into()
        } else {
            format!("显全部({})", ui.hidden_nodes.len())
        }
        .into(),
    );
    w.set_has_pinned_nodes(ui.layout_state.pinned_count() > 0);
    w.set_can_undo_move(ui.layout_state.can_undo());
    w.set_canvas_maximized(ui.canvas_maximized);
}

/// 重建三层投影与纯 Rust 场景（仅在数据/任务/筛选/显隐变化时调用，保持所有已固定节点坐标不变）。
fn rebuild_graph_view(w: &Desk, ui: &mut UiState, refit_viewport: bool) {
    let (batch_len, row_count, quarantined_len, cand_len, proj) = {
        let Some(snap) = ui.last_snapshot.as_ref() else {
            return;
        };
        let proj = project_three_tier(
            &snap.events,
            ui.active_task_events.as_deref(),
            &ui.filter,
            &ui.hidden_nodes,
        );
        (
            snap.batches.len(),
            snap.row_count,
            snap.quarantined.len(),
            snap.candidates.len(),
            proj,
        )
    };
    let mut scene =
        GraphScene::build_with_viewport(&proj, &mut ui.layout_state, ui.scene_config, &ui.viewport);
    if refit_viewport {
        let prev_zoom = ui.viewport.zoom;
        ui.viewport.fit_scene(&scene);
        if (ui.viewport.zoom - prev_zoom).abs() > 1e-3 {
            scene.refresh_for_viewport(&ui.viewport);
        }
    }
    w.set_stats(
        format!(
            "批次 {}  观察 {}  隔离 {}  可见边 {}  候选 {}",
            batch_len,
            row_count,
            quarantined_len,
            proj.visible_edges.len(),
            cand_len,
        )
        .into(),
    );
    w.set_tier_stats(format_tier_stats(&proj, &scene, ui.hidden_nodes.len()).into());
    ui.projection = Some(proj);
    ui.scene = scene;
    ui.node_detail_cache.clear();
    ui.edge_detail_cache.clear();
    paint_viewport(w, ui);
}

fn sync_candidate_controls(w: &Desk, ui: &mut UiState) {
    let (cand_count, dec_count) = ui
        .last_snapshot
        .as_ref()
        .map(|s| (s.candidates.len(), s.decisions.len()))
        .unwrap_or((0, 0));
    if cand_count == 0 {
        ui.selected_candidate = 0;
        w.set_cand_ready(false);
        w.set_cand_label("候选 0/0".into());
    } else {
        ui.selected_candidate = ui.selected_candidate.min(cand_count - 1);
        w.set_cand_ready(true);
        w.set_cand_label(format!("候选 {}/{cand_count}", ui.selected_candidate + 1).into());
    }
    w.set_can_undo(dec_count > 0);
}

fn render_snapshot(
    w: &Desk,
    ui: &mut UiState,
    snap: &Snapshot,
    task_events: Option<Vec<Event>>,
    refit_viewport: bool,
) {
    w.set_mode_label(format!("{} · 修订 {}", snap.mode.label(), snap.revision).into());
    ui.last_batch_hash = snap.last_batch_hash.clone();
    ui.last_batch_owner = snap
        .batches
        .last()
        .map(|b| b.owner.clone())
        .unwrap_or_default();
    w.set_has_batch(ui.last_batch_hash.is_some());

    if w.get_anchor_id().is_empty() {
        if let Some(anchor) = &snap.first_inflow_row_id {
            w.set_anchor_id(anchor.as_str().into());
        }
    }
    if let Some(first_task) = snap.tasks.first() {
        if w.get_task_name().is_empty() {
            w.set_task_name(first_task.name.as_str().into());
        }
        if let Some(anchor) = &first_task.anchor {
            w.set_anchor_id(anchor.as_str().into());
        }
    }
    ui.last_snapshot = Some(snap.clone());
    ui.active_task_events = task_events;
    rebuild_graph_view(w, ui, refit_viewport);
    sync_candidate_controls(w, ui);
}

fn apply_response(w: &Desk, ui: &mut UiState, resp: Response) {
    if !ui.guard.accept(&resp) {
        return;
    }
    w.set_busy(false);
    ui.delete_armed_hash = None;
    w.set_delete_armed(false);

    match resp.result {
        Ok(ResponseBody::Updated {
            snapshot,
            mut message,
            review_mode,
            task_events,
        }) => {
            ui.staged_preview_seq = None;
            ui.staged_mapping_seq = None;
            w.set_preview_ready(false);
            w.set_mapping_ready(false);
            w.set_sheet_label("表 0/0".into());
            let is_switch = resp.is_db_switch;
            if is_switch {
                w.set_anchor_id("".into());
                w.set_db_key("".into());
                ui.selected_candidate = 0;
                ui.hidden_nodes.clear();
                ui.layout_state.clear_all();
                ui.selected = None;
            }
            let has_task = task_events.is_some();
            // 仅在切换库或首次无固定节点时自动适配视口；已有固定节点时保持原有视野和固定坐标！
            let should_refit = is_switch || ui.layout_state.pinned_count() == 0;
            render_snapshot(w, ui, &snapshot, task_events, should_refit);
            if ui.scene.truncation.truncated {
                message.push('\n');
                message.push_str(&ui.scene.truncation.reason);
            }
            let title = if has_task {
                "任务重算结果（与 ledger run 一致；隐藏节点不改变任务输入）· 支持 Ctrl+A / Ctrl+C 复制"
            } else if review_mode {
                "多候选并列复核 · 选任意候选填理由后点「确认同一笔」「标为不同笔」或「撤销复核」"
            } else {
                "证据与操作回执 · 点击节点/金额查看原行，拖动节点固定坐标，支持 Ctrl+A / Ctrl+C 复制"
            };
            w.set_detail_title(title.into());
            w.set_detail(message.into());
        }
        Ok(ResponseBody::ImportPreviewed {
            snapshot,
            preview_seq,
            summary,
            duplicate_in_db,
            message,
        }) => {
            ui.staged_preview_seq = Some(preview_seq);
            w.set_preview_ready(true);
            render_snapshot(w, ui, &snapshot, ui.active_task_events.clone(), false);
            let dup_tag = if duplicate_in_db {
                "重复批次（确认无新增）"
            } else {
                "尚未写入"
            };
            w.set_detail_title(
                format!(
                    "导入前预检（本方 {} · 有效 {} / 隔离 {} · {dup_tag}）· 请点「确认写入」或「取消导入」",
                    summary.owner, summary.row_count, summary.quarantined_count
                )
                .into(),
            );
            w.set_detail(message.into());
        }
        Ok(ResponseBody::RawMappingAnalyzed {
            snapshot,
            mapping_seq,
            sheet_count,
            selected_sheet,
            owner_account,
            owner_name,
            owner_cards,
            reverse_order,
            has_conflicts,
            message,
        }) => {
            ui.staged_preview_seq = None;
            w.set_preview_ready(false);
            ui.staged_mapping_seq = Some(mapping_seq);
            ui.mapping_sheet_count = sheet_count;
            ui.mapping_selected_sheet = selected_sheet;
            ui.mapping_reverse = reverse_order;
            w.set_mapping_ready(true);
            w.set_mapping_reverse(reverse_order);
            w.set_sheet_label(format!("表 {}/{sheet_count}", selected_sheet + 1).into());
            w.set_map_owner(owner_account.into());
            w.set_map_owner_name(owner_name.into());
            w.set_map_owner_cards(owner_cards.into());
            render_snapshot(w, ui, &snapshot, ui.active_task_events.clone(), false);
            let conflict_hint = if has_conflicts {
                "存在列冲突，请在列微调框显式指定后点「刷新」"
            } else {
                "请核对主账号/户名/关联卡号后点「按映射预检」"
            };
            w.set_detail_title(format!("P2.5 银行原始流水引导映射 · {conflict_hint}").into());
            w.set_detail(message.into());
        }
        Ok(ResponseBody::DiagnosticText { message }) => {
            ui.staged_preview_seq = None;
            w.set_preview_ready(false);
            w.set_detail_title("诊断 / 标准表导出回执 · 支持 Ctrl+A / Ctrl+C 复制".into());
            w.set_detail(message.into());
        }
        Err(err) => {
            ui.staged_preview_seq = None;
            w.set_preview_ready(false);
            w.set_detail_title("操作拦截或全批暂缓（未发生非法写入）".into());
            w.set_detail(err.into());
        }
    }
}

fn handle_canvas_pointer(w: &Desk, ui: &mut UiState, kind: &str, sx: f32, sy: f32) {
    match kind {
        "down" => {
            ui.delete_armed_hash = None;
            w.set_delete_armed(false);
            match ui.scene.hit_test(&ui.viewport, sx, sy) {
                Some(HitTarget::Node { id }) => {
                    let (grab_offset_wx, grab_offset_wy) =
                        if let Some(node) = ui.scene.node_by_id(&id) {
                            let (click_wx, click_wy) = ui.viewport.screen_to_world(sx, sy);
                            (node.wx - click_wx, node.wy - click_wy)
                        } else {
                            (0.0, 0.0)
                        };
                    ui.selected = Some(HitTarget::Node { id: id.clone() });
                    ui.drag = DragMode::Node {
                        id,
                        start_sx: sx,
                        start_sy: sy,
                        grab_offset_wx,
                        grab_offset_wy,
                        moved: false,
                    };
                    paint_viewport(w, ui);
                }
                Some(target @ HitTarget::EdgeLabel { .. })
                | Some(target @ HitTarget::EdgeLine { .. }) => {
                    ui.selected = Some(target.clone());
                    ui.drag = DragMode::ClickEdge { target };
                    paint_viewport(w, ui);
                }
                None => {
                    ui.drag = DragMode::Pan {
                        last_sx: sx,
                        last_sy: sy,
                    };
                }
            }
        }
        "move" => match &mut ui.drag {
            DragMode::Node {
                id,
                start_sx,
                start_sy,
                grab_offset_wx,
                grab_offset_wy,
                moved,
            } => {
                let mut just_started = false;
                if !*moved && ((sx - *start_sx).abs() > 2.5 || (sy - *start_sy).abs() > 2.5) {
                    *moved = true;
                    just_started = true;
                }
                if *moved {
                    let node_id = id.clone();
                    let off_x = *grab_offset_wx;
                    let off_y = *grab_offset_wy;
                    if just_started {
                        ui.layout_state.push_undo(&ui.scene);
                    }
                    // 保留抓取偏移，仅更新被拖节点几何与连线/标签，绝不重跑投影或移动其他节点
                    let (cur_wx, cur_wy) = ui.viewport.screen_to_world(sx, sy);
                    let desired_wx = cur_wx + off_x;
                    let desired_wy = cur_wy + off_y;
                    ui.scene.move_node(
                        &node_id,
                        desired_wx,
                        desired_wy,
                        &mut ui.layout_state,
                        &ui.viewport,
                    );
                    ui.node_detail_cache.remove(&node_id);
                    paint_viewport(w, ui);
                }
            }
            DragMode::Pan { last_sx, last_sy } => {
                let dx = sx - *last_sx;
                let dy = sy - *last_sy;
                *last_sx = sx;
                *last_sy = sy;
                if dx.abs() > 0.1 || dy.abs() > 0.1 {
                    ui.viewport.pan_by(dx, dy);
                    paint_viewport(w, ui);
                }
            }
            _ => {}
        },
        "up" => {
            let drag = std::mem::replace(&mut ui.drag, DragMode::None);
            match drag {
                DragMode::Node { id, moved, .. } => {
                    if let Some(detail) = ui.get_or_format_node_detail(&id) {
                        let suffix = if moved {
                            "（已固定坐标，可点「解固此点」或「撤销移动」）"
                        } else {
                            ""
                        };
                        w.set_detail_title(
                            format!("节点收支查证 · {id}{suffix} · 可点「隐节点」仅在画布隐藏")
                                .into(),
                        );
                        w.set_detail(detail.into());
                    }
                    paint_viewport(w, ui);
                }
                DragMode::ClickEdge { target } => {
                    if let HitTarget::EdgeLabel { src, dst } | HitTarget::EdgeLine { src, dst } =
                        &target
                    {
                        if let Some(detail) = ui.get_or_format_edge_detail(src, dst) {
                            w.set_detail_title(
                                format!("有向边查证 · {src} → {dst} · 按笔展开双方原始证据").into(),
                            );
                            w.set_detail(detail.into());
                        }
                    }
                    paint_viewport(w, ui);
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn handle_canvas_scroll(w: &Desk, ui: &mut UiState, delta_y: f32, sx: f32, sy: f32) {
    if delta_y.abs() < 0.01 {
        return;
    }
    let factor = if delta_y > 0.0 { 1.12 } else { 1.0 / 1.12 };
    ui.viewport.zoom_at(factor, sx, sy);
    ui.scene.refresh_for_viewport(&ui.viewport);
    paint_viewport(w, ui);
}

fn dispatch_action(w: &Desk, ui: &mut UiState, worker: &WorkerHandle, action: &str) {
    if action == "probe" {
        ui.delete_armed_hash = None;
        w.set_delete_armed(false);
        let scale = w.window().scale_factor();
        w.set_detail_title("P0 环境诊断报告 · 支持 Ctrl+A / Ctrl+C 复制".into());
        w.set_detail(probe::environment_report(&ui.backend, &ui.font_info, Some(scale)).into());
        return;
    }
    if action == "filter_apply" {
        let min_txt = w.get_filter_min_amt().trim().to_owned();
        let min_amount = if min_txt.is_empty() {
            None
        } else {
            match cents(&min_txt) {
                Some(v) if v >= 0 => Some(v),
                _ => {
                    w.set_detail_title("筛选条件错误（已保留原画布）".into());
                    w.set_detail(
                        format!("最小金额「{min_txt}」无效，请输入非负十进制元（如 100000.00）。")
                            .into(),
                    );
                    return;
                }
            }
        };
        let max_txt = w.get_filter_max_amt().trim().to_owned();
        let max_amount = if max_txt.is_empty() {
            None
        } else {
            match cents(&max_txt) {
                Some(v) if v >= 0 => Some(v),
                _ => {
                    w.set_detail_title("筛选条件错误（已保留原画布）".into());
                    w.set_detail(
                        format!("最大金额「{max_txt}」无效，请输入非负十进制元（如 500000.00）。")
                            .into(),
                    );
                    return;
                }
            }
        };
        let cand_filter = GraphFilter {
            query: w.get_filter_query().to_string(),
            date_from: w.get_filter_date_from().to_string(),
            date_to: w.get_filter_date_to().to_string(),
            min_amount,
            max_amount,
        };
        if let Err(err) = cand_filter.validate() {
            // 校验失败严格保留原筛选、原投影与原画布，绝不清空或改写！
            w.set_detail_title("筛选条件错误（已保留原画布）".into());
            w.set_detail(format!("{err}\n当前画布与筛选状态保持不变。").into());
            return;
        }
        ui.filter = cand_filter;
        ui.selected = None;
        rebuild_graph_view(w, ui, ui.layout_state.pinned_count() == 0);
        if let Some(proj) = &ui.projection {
            let mut msg = format!(
                "已应用筛选（仅筛选视图，绝不用姓名自动连边；账簿取得状态仍取项目全量证据）：\n{}\n",
                format_tier_stats(proj, &ui.scene, ui.hidden_nodes.len())
            );
            if !proj.filtered_match_reasons.is_empty() {
                msg.push_str("\n命中事件与匹配理由：\n");
                for e in &proj.filtered_events {
                    if let Some(rs) = proj.filtered_match_reasons.get(&e.event_id()) {
                        msg.push_str(&format!(
                            "  - {} {} → {} {} 元 | 理由：{}\n",
                            e.row.stamp,
                            e.row.src,
                            e.row.dst,
                            yuan(e.row.amount.into()),
                            rs.join("；")
                        ));
                    }
                }
            }
            if ui.scene.truncation.truncated {
                msg.push('\n');
                msg.push_str(&ui.scene.truncation.reason);
            }
            w.set_detail_title("P3.1 组合筛选结果（保留匹配理由）".into());
            w.set_detail(msg.into());
        }
        return;
    }
    if action == "filter_clear" {
        w.set_filter_query("".into());
        w.set_filter_date_from("".into());
        w.set_filter_date_to("".into());
        w.set_filter_min_amt("".into());
        w.set_filter_max_amt("".into());
        ui.filter = GraphFilter::default();
        ui.selected = None;
        rebuild_graph_view(w, ui, ui.layout_state.pinned_count() == 0);
        w.set_detail_title("已清空筛选条件".into());
        if let Some(proj) = &ui.projection {
            w.set_detail(format_tier_stats(proj, &ui.scene, ui.hidden_nodes.len()).into());
        }
        return;
    }
    if action == "hide_node" {
        if let Some(HitTarget::Node { id }) = ui.selected.clone() {
            ui.hidden_nodes.insert(id.clone());
            ui.selected = None;
            rebuild_graph_view(w, ui, false);
            w.set_detail_title(format!("已在画布隐藏节点 {id}（不影响全项目与任务输入）").into());
            if let Some(proj) = &ui.projection {
                w.set_detail(
                    format!(
                        "已隐藏节点：{id}（仅从画布可见视图移除，绝不修改全项目统计、任务输入或账簿取得状态）。\n{}",
                        format_tier_stats(proj, &ui.scene, ui.hidden_nodes.len())
                    )
                    .into(),
                );
            }
        }
        return;
    }
    if action == "show_all_nodes" {
        ui.hidden_nodes.clear();
        rebuild_graph_view(w, ui, ui.layout_state.pinned_count() == 0);
        w.set_detail_title("已恢复全部隐藏节点".into());
        if let Some(proj) = &ui.projection {
            w.set_detail(format_tier_stats(proj, &ui.scene, 0).into());
        }
        return;
    }
    if action == "zoom_in" {
        let ch = ui.viewport.height as f32;
        ui.viewport.zoom_at(1.25, CANVAS_W as f32 * 0.5, ch * 0.5);
        ui.scene.refresh_for_viewport(&ui.viewport);
        paint_viewport(w, ui);
        return;
    }
    if action == "zoom_out" {
        let ch = ui.viewport.height as f32;
        ui.viewport.zoom_at(0.8, CANVAS_W as f32 * 0.5, ch * 0.5);
        ui.scene.refresh_for_viewport(&ui.viewport);
        paint_viewport(w, ui);
        return;
    }
    if action == "zoom_reset" {
        ui.viewport.fit_scene(&ui.scene);
        ui.scene.refresh_for_viewport(&ui.viewport);
        paint_viewport(w, ui);
        return;
    }
    if action == "unpin_node" {
        if let Some(HitTarget::Node { id }) = ui.selected.clone() {
            if ui.scene.unpin_single_node(&id, &mut ui.layout_state) {
                ui.node_detail_cache.remove(&id);
                if let Some(detail) = ui.get_or_format_node_detail(&id) {
                    w.set_detail_title(
                        format!("已单点解除固定：{id}（其他固定点保持不变，可撤销）").into(),
                    );
                    w.set_detail(detail.into());
                }
                paint_viewport(w, ui);
            }
        }
        return;
    }
    if action == "unpin_all" {
        if ui.layout_state.pinned_count() > 0 {
            ui.layout_state.push_undo(&ui.scene);
            ui.layout_state.unpin_all();
            if let Some(proj) = ui.projection.as_ref() {
                // 不再重复 push_undo：直接重排全部节点并适配视口
                let mut scene = GraphScene::build_with_viewport(
                    proj,
                    &mut ui.layout_state,
                    ui.scene_config,
                    &ui.viewport,
                );
                ui.viewport.fit_scene(&scene);
                scene.refresh_for_viewport(&ui.viewport);
                ui.scene = scene;
                ui.node_detail_cache.clear();
                paint_viewport(w, ui);
            }
            w.set_detail_title("已解除全部固定节点并恢复自动布局（可点「撤销移动」恢复）".into());
        }
        return;
    }
    if action == "undo_move" {
        if ui.scene.apply_undo(&mut ui.layout_state, &ui.viewport) {
            ui.node_detail_cache.clear();
            paint_viewport(w, ui);
            w.set_detail_title("已撤销最近一次节点移动/解固/整理布局".into());
        }
        return;
    }
    if action == "tidy_layout" {
        if let Some(proj) = ui.projection.as_ref() {
            let all_pinned = !ui.scene.nodes.is_empty() && ui.scene.nodes.iter().all(|n| n.pinned);
            ui.scene
                .tidy_layout(proj, &mut ui.layout_state, &ui.viewport);
            ui.viewport.fit_scene(&ui.scene);
            ui.scene.refresh_for_viewport(&ui.viewport);
            ui.node_detail_cache.clear();
            paint_viewport(w, ui);
            if all_pinned {
                w.set_detail_title("已整理连线与标签布局（全部节点均固定，坐标未动）".into());
            } else {
                w.set_detail_title(
                    "已主动整理布局（已固定节点保持原位，未固定节点按层级整理，可撤销）".into(),
                );
            }
        }
        return;
    }
    if action == "toggle_canvas_max" {
        ui.canvas_maximized = !ui.canvas_maximized;
        ui.viewport.height = if ui.canvas_maximized {
            CANVAS_H_MAX
        } else {
            CANVAS_H
        };
        ui.viewport.fit_scene(&ui.scene);
        ui.scene.refresh_for_viewport(&ui.viewport);
        paint_viewport(w, ui);
        return;
    }
    if action == "cand_prev" || action == "cand_next" {
        if let Some(snap) = ui.last_snapshot.clone() {
            if !snap.candidates.is_empty() {
                let n = snap.candidates.len();
                ui.selected_candidate = if action == "cand_prev" {
                    (ui.selected_candidate + n - 1) % n
                } else {
                    (ui.selected_candidate + 1) % n
                };
                sync_candidate_controls(w, ui);
                w.set_detail_title(
                    "多候选并列复核 · 选任意候选填理由后点「确认同一笔」「标为不同笔」或「撤销复核」"
                        .into(),
                );
                w.set_detail(snap.format_candidate_panel(ui.selected_candidate).into());
            }
        }
        return;
    }
    if action == "delete_last" {
        let Some(hash) = ui.last_batch_hash.clone() else {
            w.set_detail("当前工作库没有可删除的批次。".into());
            return;
        };
        if ui.delete_armed_hash.as_deref() != Some(hash.as_str()) {
            ui.delete_armed_hash = Some(hash.clone());
            w.set_delete_armed(true);
            w.set_detail_title("删除本机批次二次确认（尚未删除）".into());
            w.set_detail(
                format!(
                    "即将删除本机最新批次：\n  本方：{}\n  批次摘要：{hash}\n\
                     将连带删除该批次观察、隔离待核行、相关复核决定与运行摘要。\n\
                     若确认删除，请再次点击「确认删末批」；点击其他任意按钮可取消。",
                    ui.last_batch_owner
                )
                .into(),
            );
            return;
        }
        ui.delete_armed_hash = None;
        w.set_delete_armed(false);
        send_cmd(w, ui, worker, Command::DeleteBatch { hash }, true);
        return;
    }

    ui.delete_armed_hash = None;
    w.set_delete_armed(false);

    match action {
        "db_demo" => {
            let fixture_a = probe::resolve_fixture("A.xlsx");
            w.set_source(fixture_a.to_string_lossy().as_ref().into());
            send_cmd(
                w,
                ui,
                worker,
                Command::OpenMemoryDemo {
                    auto_load_a: true,
                    fixture_a,
                },
                false,
            );
        }
        "db_create" => {
            let path = PathBuf::from(w.get_db_path().trim());
            let key = w.get_db_key().to_string();
            send_cmd(
                w,
                ui,
                worker,
                Command::CreateEncryptedDb { path, key },
                false,
            );
        }
        "db_unlock" => {
            let path = PathBuf::from(w.get_db_path().trim());
            let key = w.get_db_key().to_string();
            send_cmd(
                w,
                ui,
                worker,
                Command::UnlockEncryptedDb { path, key },
                false,
            );
        }
        "preview_a" => {
            let path = probe::resolve_fixture("A.xlsx");
            w.set_source(path.to_string_lossy().as_ref().into());
            send_cmd(w, ui, worker, Command::PreviewImport { path }, true);
        }
        "preview_b" => {
            let path = probe::resolve_fixture("B.xlsx");
            w.set_source(path.to_string_lossy().as_ref().into());
            send_cmd(w, ui, worker, Command::PreviewImport { path }, true);
        }
        "preview" => {
            w.set_map_overrides("".into());
            let path = PathBuf::from(w.get_source().trim());
            send_cmd(w, ui, worker, Command::PreviewImport { path }, true);
        }
        "map_next_sheet" | "map_toggle_rev" | "map_refresh" => {
            let Some(mapping_seq) = ui.staged_mapping_seq else {
                w.set_detail("当前没有待调整的原始表映射，请先预览银行原始表或 CSV。".into());
                return;
            };
            let next_sheet = if action == "map_next_sheet" && ui.mapping_sheet_count > 0 {
                (ui.mapping_selected_sheet + 1) % ui.mapping_sheet_count
            } else {
                ui.mapping_selected_sheet
            };
            let rev = if action == "map_toggle_rev" {
                !ui.mapping_reverse
            } else {
                ui.mapping_reverse
            };
            let owner_account = w.get_map_owner().to_string();
            let owner_name = w.get_map_owner_name().to_string();
            let owner_cards = w.get_map_owner_cards().to_string();
            let override_spec = w.get_map_overrides().to_string();
            send_cmd(
                w,
                ui,
                worker,
                Command::UpdateRawMapping {
                    mapping_seq,
                    sheet_index: next_sheet,
                    owner_account,
                    owner_name,
                    owner_cards,
                    reverse_order: rev,
                    override_spec,
                },
                true,
            );
        }
        "map_confirm" => {
            let Some(mapping_seq) = ui.staged_mapping_seq else {
                w.set_detail("当前没有待确认的原始表映射。".into());
                return;
            };
            send_cmd(
                w,
                ui,
                worker,
                Command::ConfirmRawMapping {
                    mapping_seq,
                    owner_account: w.get_map_owner().to_string(),
                    owner_name: w.get_map_owner_name().to_string(),
                    owner_cards: w.get_map_owner_cards().to_string(),
                    reverse_order: ui.mapping_reverse,
                    override_spec: w.get_map_overrides().to_string(),
                },
                true,
            );
        }
        "map_export" => {
            let Some(mapping_seq) = ui.staged_mapping_seq else {
                w.set_detail("当前没有可导出的原始表映射。".into());
                return;
            };
            let src = PathBuf::from(w.get_source().trim());
            let stem = src
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("exported");
            let out_path = src
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.join(format!("{stem}.standard.xlsx")))
                .unwrap_or_else(|| PathBuf::from(format!("{stem}.standard.xlsx")));
            send_cmd(
                w,
                ui,
                worker,
                Command::ExportStandardXlsx {
                    mapping_seq,
                    out_path,
                    owner_account: w.get_map_owner().to_string(),
                    owner_name: w.get_map_owner_name().to_string(),
                    owner_cards: w.get_map_owner_cards().to_string(),
                    reverse_order: ui.mapping_reverse,
                    override_spec: w.get_map_overrides().to_string(),
                },
                true,
            );
        }
        "commit" => {
            let Some(preview_seq) = ui.staged_preview_seq else {
                w.set_detail("请先点击「预览导入」核对摘要后再确认写入。".into());
                return;
            };
            send_cmd(w, ui, worker, Command::CommitImport { preview_seq }, true);
        }
        "cancel" => {
            send_cmd(w, ui, worker, Command::CancelImport, true);
        }
        "quarantine" => {
            send_cmd(w, ui, worker, Command::ShowQuarantine, true);
        }
        "review" => {
            send_cmd(w, ui, worker, Command::ReviewCandidates, true);
        }
        "confirm" | "distinct" => {
            let Some(cand) = ui
                .last_snapshot
                .as_ref()
                .and_then(|s| s.candidates.get(ui.selected_candidate))
                .cloned()
            else {
                w.set_detail("当前没有可复核的候选对，请先点击「查看候选」。".into());
                return;
            };
            let kind = if action == "confirm" {
                ReviewKind::Confirmed
            } else {
                ReviewKind::Distinct
            };
            let reason = w.get_review_reason().to_string();
            send_cmd(
                w,
                ui,
                worker,
                Command::DecideCandidate {
                    a: cand.a,
                    b: cand.b,
                    kind,
                    reason,
                },
                true,
            );
        }
        "undo_review" => {
            let Some(last_dec) = ui
                .last_snapshot
                .as_ref()
                .and_then(|s| s.decisions.last())
                .cloned()
            else {
                w.set_detail("当前没有可撤销的复核决定。".into());
                return;
            };
            send_cmd(
                w,
                ui,
                worker,
                Command::UndoDecision {
                    a: last_dec.a,
                    b: last_dec.b,
                },
                true,
            );
        }
        "task_save" => {
            let name = w.get_task_name().to_string();
            let anchor = w.get_anchor_id().to_string();
            send_cmd(
                w,
                ui,
                worker,
                Command::SaveTask {
                    name,
                    anchor,
                    hops: 3,
                },
                true,
            );
        }
        "task_run" => {
            let name = w.get_task_name().to_string();
            send_cmd(w, ui, worker, Command::RunTask { name }, true);
        }
        "all" => {
            send_cmd(w, ui, worker, Command::ShowAll, true);
        }
        "crypto" => {
            let out_path = probe::default_crypto_test_path();
            let fixture_a = probe::resolve_fixture("A.xlsx");
            send_cmd(
                w,
                ui,
                worker,
                Command::RunCryptoSelfTest {
                    out_path,
                    fixture_a,
                },
                false,
            );
        }
        _ => {}
    }
}

fn send_cmd(w: &Desk, ui: &mut UiState, worker: &WorkerHandle, cmd: Command, bind_context: bool) {
    let seq = ui.guard.next_request_seq();
    let (expected_db_id, expected_revision) = if bind_context && !ui.guard.active_db_id.is_empty() {
        (
            Some(ui.guard.active_db_id.clone()),
            Some(ui.guard.active_revision),
        )
    } else {
        (None, None)
    };
    w.set_busy(true);
    if let Err(err) = worker.send(Request {
        seq,
        expected_db_id,
        expected_revision,
        cmd,
    }) {
        w.set_busy(false);
        w.set_detail(SharedString::from(err));
    }
}

fn default_work_db_path() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home)
            .join("shenqianqian-work")
            .join("test-vault.db");
    }
    std::env::temp_dir().join("shenqianqian-test-vault.db")
}

fn demo_font() -> String {
    if let Some(existing) = std::env::var_os("SLINT_DEFAULT_FONT").filter(|v| !v.is_empty()) {
        return format!("SLINT_DEFAULT_FONT={}", PathBuf::from(existing).display());
    }
    if let Some(path) = probe::resolve_font_path() {
        std::env::set_var("SLINT_DEFAULT_FONT", &path);
        return format!("随包字体 {}", path.display());
    }
    "未找到随包字体，回退系统字体".into()
}

fn print_help() {
    println!(
        "审钱钱 (shenqianqian) {} — 离线财政资金追踪工具\n\
         \n\
         用法：\n\
           shenqianqian                       启动桌面窗口（默认内存演示，可显式新建/解锁加密工作库）\n\
           shenqianqian --probe               打印系统/glibc/动态库/字体/SQLCipher 环境诊断\n\
           shenqianqian --crypto-test [路径]  运行合成加密库建库/错口令/重开自检并输出副本路径\n\
           shenqianqian --verify-copy <路径>  只读隔离校验关闭后的合成加密库副本\n\
           shenqianqian --help                显示本帮助",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() -> Res<()> {
    let font_info = demo_font();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--help" | "-h") => {
            print_help();
            return Ok(());
        }
        Some("--probe") => {
            println!(
                "{}",
                probe::environment_report("无界面 (--probe)", &font_info, None)
            );
            return Ok(());
        }
        Some("--crypto-test") => {
            let out = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(probe::default_crypto_test_path);
            let fixture_a = probe::resolve_fixture("A.xlsx");
            let report = probe::run_crypto_selftest(&out, &fixture_a)?;
            println!("{report}");
            return Ok(());
        }
        Some("--verify-copy") => {
            let target = args
                .get(1)
                .ok_or("请提供合成加密库副本路径：shenqianqian --verify-copy <路径>")?;
            let report = probe::verify_encrypted_copy(Path::new(target))?;
            println!("{report}");
            return Ok(());
        }
        _ => {}
    }

    let backend = window_backend::select()?;
    let w = Desk::new()?;
    let fixture_a = probe::resolve_fixture("A.xlsx");
    w.set_source(fixture_a.to_string_lossy().as_ref().into());
    w.set_db_path(default_work_db_path().to_string_lossy().as_ref().into());

    let ui = Rc::new(RefCell::new(UiState::new(backend.to_owned(), font_info)));
    let (resp_tx, resp_rx) = std::sync::mpsc::channel::<Response>();
    let resp_rx = Rc::new(RefCell::new(resp_rx));

    {
        let weak_d = w.as_weak();
        let ui_d = Rc::clone(&ui);
        let rx_d = Rc::clone(&resp_rx);
        w.on_drain_responses(move || {
            if let Some(w) = weak_d.upgrade() {
                let mut state = ui_d.borrow_mut();
                while let Ok(resp) = rx_d.borrow().try_recv() {
                    apply_response(&w, &mut state, resp);
                }
            }
        });
    }

    let weak_cb = w.as_weak();
    let worker = Rc::new(RefCell::new(WorkerHandle::spawn(move |resp| {
        let _ = resp_tx.send(resp);
        let weak_inner = weak_cb.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = weak_inner.upgrade() {
                w.invoke_drain_responses();
            }
        });
    })));

    dispatch_action(&w, &mut ui.borrow_mut(), &worker.borrow(), "db_demo");

    {
        let weak_act = w.as_weak();
        let ui_act = Rc::clone(&ui);
        let worker_act = Rc::clone(&worker);
        w.on_action(move |a| {
            if let Some(w) = weak_act.upgrade() {
                dispatch_action(
                    &w,
                    &mut ui_act.borrow_mut(),
                    &worker_act.borrow(),
                    a.as_str(),
                );
            }
        });
    }
    {
        let weak_ptr = w.as_weak();
        let ui_ptr = Rc::clone(&ui);
        w.on_canvas_pointer(move |kind, sx, sy| {
            if let Some(w) = weak_ptr.upgrade() {
                handle_canvas_pointer(&w, &mut ui_ptr.borrow_mut(), kind.as_str(), sx, sy);
            }
        });
    }
    {
        let weak_scr = w.as_weak();
        let ui_scr = Rc::clone(&ui);
        w.on_canvas_scroll(move |dy, sx, sy| {
            if let Some(w) = weak_scr.upgrade() {
                handle_canvas_scroll(&w, &mut ui_scr.borrow_mut(), dy, sx, sy);
            }
        });
    }

    w.run()?;
    worker.borrow_mut().shutdown();
    Ok(())
}

#[test]
fn desk_flow() {
    let font_info = demo_font();
    use slint::{
        platform::{
            software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
            Platform, PlatformError, WindowAdapter,
        },
        Model, Rgb8Pixel,
    };
    struct Host(Rc<MinimalSoftwareWindow>);
    impl Platform for Host {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(self.0.clone())
        }
    }
    let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Host(win.clone()))).unwrap();
    let w = Desk::new().unwrap();
    let mut ui = UiState::new("离屏测试".into(), font_info);
    let (tx, rx) = std::sync::mpsc::channel::<Response>();
    let mut worker = WorkerHandle::spawn(move |resp| {
        let _ = tx.send(resp);
    });

    let step = |w: &Desk, ui: &mut UiState, worker: &WorkerHandle, action: &str| {
        dispatch_action(w, ui, worker, action);
        let resp = rx.recv().unwrap();
        apply_response(w, ui, resp);
    };

    // 1. 内存演示加载 A
    step(&w, &mut ui, &worker, "db_demo");
    assert!(w.get_stats().contains("观察 4"));
    assert!(w.get_stats().contains("可见边 3"));

    // P3.1 验证 1：偏心抓取偏移（偏心 +30 拖 +10 必须只走 +10），且仅动被拖节点，其余节点不动；固定节点可再次自由拖动
    let a_before = ui.scene.node_by_id("A").unwrap().clone();
    let b_before = ui.scene.node_by_id("B").unwrap().clone();
    let c_before = ui.scene.node_by_id("C").unwrap().clone();
    let (a_sx, a_sy) = ui.viewport.world_to_screen(a_before.wx, a_before.wy);
    let zoom_before = ui.viewport.zoom;
    // 在节点 A 中心偏右 30px 处按下，向右拖动 10px
    handle_canvas_pointer(&w, &mut ui, "down", a_sx + 30.0, a_sy);
    handle_canvas_pointer(&w, &mut ui, "move", a_sx + 40.0, a_sy);
    handle_canvas_pointer(&w, &mut ui, "up", a_sx + 40.0, a_sy);
    assert!(w.get_has_pinned_nodes());
    assert!(w.get_can_undo_move());
    assert!(w.get_can_unpin_node());
    let a_after_10 = ui.scene.node_by_id("A").unwrap().clone();
    let expected_dx_world = 10.0 / zoom_before;
    assert!(
        ((a_after_10.wx - a_before.wx) - expected_dx_world).abs() < 0.05,
        "偏心30拖10位移错误：actual_dx={}, expected={expected_dx_world}",
        a_after_10.wx - a_before.wx
    );
    assert!((a_after_10.wy - a_before.wy).abs() < 0.05);
    // 其余节点分毫未动
    assert!((ui.scene.node_by_id("B").unwrap().wx - b_before.wx).abs() < 1e-4);
    assert!((ui.scene.node_by_id("C").unwrap().wx - c_before.wx).abs() < 1e-4);

    // P3.1 验证 2：把已固定节点 A 拖到节点 B 中心上 -> B 保持不动，A 自动就近避让且松手零重叠
    let (a2_sx, a2_sy) = ui.viewport.world_to_screen(a_after_10.wx, a_after_10.wy);
    let (b_sx, b_sy) = ui.viewport.world_to_screen(b_before.wx, b_before.wy);
    handle_canvas_pointer(&w, &mut ui, "down", a2_sx, a2_sy);
    handle_canvas_pointer(&w, &mut ui, "move", b_sx, b_sy);
    handle_canvas_pointer(&w, &mut ui, "up", b_sx, b_sy);
    let a_collided = ui.scene.node_by_id("A").unwrap().clone();
    let b_still = ui.scene.node_by_id("B").unwrap().clone();
    assert!((b_still.wx - b_before.wx).abs() < 1e-4 && (b_still.wy - b_before.wy).abs() < 1e-4);
    assert!(
        !a_collided
            .screen_rect(&ui.viewport)
            .overlaps(&b_still.screen_rect(&ui.viewport), 1.0),
        "拖到他点松手后不得重叠"
    );

    // P3.1 验证 3：撤销移动 -> A 回到偏心+10后的坐标；单点解除固定 -> A 解固且可撤销恢复
    dispatch_action(&w, &mut ui, &worker, "undo_move");
    let a_undone = ui.scene.node_by_id("A").unwrap().clone();
    assert!((a_undone.wx - a_after_10.wx).abs() < 0.05 && a_undone.pinned);
    dispatch_action(&w, &mut ui, &worker, "unpin_node");
    assert!(!ui.scene.node_by_id("A").unwrap().pinned);
    assert!(!w.get_can_unpin_node());
    dispatch_action(&w, &mut ui, &worker, "undo_move");
    assert!(ui.scene.node_by_id("A").unwrap().pinned);
    let pinned_a = ui.layout_state.pinned_positions["A"];

    // 2. 预检 B -> 取消导入（验证无写入）
    step(&w, &mut ui, &worker, "preview_b");
    assert!(w.get_preview_ready());
    assert!(w.get_detail().contains("本方账簿：B"));
    step(&w, &mut ui, &worker, "cancel");
    assert!(!w.get_preview_ready());
    assert!(w.get_stats().contains("观察 4"));

    // 3. 预检 B -> 确认写入 -> 浏览多候选 -> 切换选中第 2 组 -> 填理由确认 -> 撤销 -> 确认全部两对
    step(&w, &mut ui, &worker, "preview_b");
    step(&w, &mut ui, &worker, "commit");
    assert!(w.get_stats().contains("观察 7"));
    assert!(w.get_stats().contains("候选 2"));

    step(&w, &mut ui, &worker, "review");
    assert!(w.get_cand_ready());
    assert_eq!(w.get_cand_label().as_str(), "候选 1/2");
    dispatch_action(&w, &mut ui, &worker, "cand_next");
    assert_eq!(w.get_cand_label().as_str(), "候选 2/2");

    w.set_review_reason("核对回单一致".into());
    step(&w, &mut ui, &worker, "confirm");
    assert!(w.get_can_undo());
    // 确认 1 对后，另一对仍在待核区，画布边上应带 (+待核) 提示
    let marks = w.get_marks();
    let has_pending_badge = (0..marks.row_count()).any(|i| {
        marks
            .row_data(i)
            .is_some_and(|m| m.label.contains("(+待核)"))
    });
    assert!(has_pending_badge);

    // 撤销刚才的确认，恢复 2 组候选
    step(&w, &mut ui, &worker, "undo_review");
    assert!(w.get_stats().contains("候选 2"));

    // 正式确认两对并查看全部关系
    for _ in 0..2 {
        step(&w, &mut ui, &worker, "confirm");
    }
    step(&w, &mut ui, &worker, "all");
    assert!(w.get_stats().contains("可见边 4"));

    // P3 验证：补入 B 并确认后，先前拖动的节点 A 固定坐标依然分毫不差保持！
    let a_after_b = ui.scene.node_by_id("A").unwrap();
    assert!(a_after_b.pinned);
    assert!((a_after_b.wx - pinned_a.0).abs() < 1e-4);
    assert!((a_after_b.wy - pinned_a.1).abs() < 1e-4);

    // P3.1 验证 4：主动整理布局 -> A 固定坐标仍保持不动，未固定点整齐无重叠，且边标签含多笔日期范围
    dispatch_action(&w, &mut ui, &worker, "tidy_layout");
    let a_after_tidy = ui.scene.node_by_id("A").unwrap();
    assert!(
        (a_after_tidy.wx - pinned_a.0).abs() < 1e-4 && (a_after_tidy.wy - pinned_a.1).abs() < 1e-4
    );

    // P3 验证：缩放至 125% 后点击 A → B 标签（含多笔日期范围），精准命中并展开两笔合计 70 万与 4 行双方证据
    dispatch_action(&w, &mut ui, &worker, "zoom_in");
    let ab_edge = ui.scene.edge_by_key("A", "B").unwrap().clone();
    assert!(
        ab_edge.label.contains("2025-06-02~06-04") || ab_edge.label.contains("06-02~06-04"),
        "A->B 边标签应展示日期范围：{}",
        ab_edge.label
    );
    let (ab_sx, ab_sy) = ui
        .viewport
        .world_to_screen(ab_edge.label_cx, ab_edge.label_cy);
    handle_canvas_pointer(&w, &mut ui, "down", ab_sx, ab_sy);
    handle_canvas_pointer(&w, &mut ui, "up", ab_sx, ab_sy);
    let edge_detail = w.get_detail();
    assert!(edge_detail.contains("700000.00 元"));
    assert!(edge_detail.contains("2 笔"));
    assert!(edge_detail.contains("共 4 条证据行"));

    // P3 验证：保存并运行任务后隐藏节点 C，全项目与任务命中统计均不变，仅画布已绘制统计减少；点「显全部」恢复
    step(&w, &mut ui, &worker, "task_save");
    step(&w, &mut ui, &worker, "task_run");
    assert!(w.get_tier_stats().contains("任务命中：5笔 2650000.00元"));
    let c_node = ui.scene.node_by_id("C").unwrap().clone();
    let (c_sx, c_sy) = ui.viewport.world_to_screen(c_node.wx, c_node.wy);
    handle_canvas_pointer(&w, &mut ui, "down", c_sx, c_sy);
    handle_canvas_pointer(&w, &mut ui, "up", c_sx, c_sy);
    dispatch_action(&w, &mut ui, &worker, "hide_node");
    assert!(w.get_has_hidden_nodes());
    let tier_after_hide = w.get_tier_stats();
    assert!(tier_after_hide.contains("全项目：5笔 2650000.00元"));
    assert!(tier_after_hide.contains("任务命中：5笔 2650000.00元"));
    assert!(tier_after_hide.contains("画布已绘制：3笔 1700000.00元"));
    dispatch_action(&w, &mut ui, &worker, "show_all_nodes");
    assert!(!w.get_has_hidden_nodes());
    assert!(w.get_tier_stats().contains("画布已绘制：5笔 2650000.00元"));

    // P3.1 验证 5：严格公历与起止日期校验失败时严格保留原画布；最大金额筛选正常生效
    let tier_before_err = w.get_tier_stats().to_string();
    let edges_before_err = ui.scene.edges.len();
    w.set_filter_date_from("2025-02-30".into());
    dispatch_action(&w, &mut ui, &worker, "filter_apply");
    assert!(w.get_detail_title().contains("已保留原画布"));
    assert_eq!(w.get_tier_stats().as_str(), tier_before_err.as_str());
    assert_eq!(ui.scene.edges.len(), edges_before_err);

    w.set_filter_date_from("2025-06-10".into());
    w.set_filter_date_to("2025-06-01".into());
    dispatch_action(&w, &mut ui, &worker, "filter_apply");
    assert!(w.get_detail().contains("不能晚于"));
    assert_eq!(w.get_tier_stats().as_str(), tier_before_err.as_str());

    // 合法最小 + 最大金额区间筛选：60万~65万仅命中 2 笔合计 125万，保留双边匹配理由
    w.set_filter_date_from("".into());
    w.set_filter_date_to("".into());
    w.set_filter_min_amt("600000.00".into());
    w.set_filter_max_amt("650000.00".into());
    dispatch_action(&w, &mut ui, &worker, "filter_apply");
    assert!(w.get_tier_stats().contains("筛选：2笔 1250000.00元"));
    assert!(w.get_detail().contains("金额≥600000.00元"));
    assert!(w.get_detail().contains("金额≤650000.00元"));
    dispatch_action(&w, &mut ui, &worker, "filter_clear");
    assert!(w.get_tier_stats().contains("筛选：5笔 2650000.00元"));

    // P3.1 验证 6：画布最大化与恢复（高度切换 256 ↔ 640，离屏渲染正常）
    dispatch_action(&w, &mut ui, &worker, "toggle_canvas_max");
    assert!(w.get_canvas_maximized());
    assert_eq!(ui.viewport.height, CANVAS_H_MAX);
    w.show().unwrap();
    win.set_size(slint::PhysicalSize::new(1160, 780));
    win.request_redraw();
    let mut pixels = vec![Rgb8Pixel::new(0, 0, 0); 1160 * 780];
    assert!(win.draw_if_needed(|r| {
        r.render(&mut pixels, 1160);
    }));
    dispatch_action(&w, &mut ui, &worker, "toggle_canvas_max");
    assert!(!w.get_canvas_maximized());
    assert_eq!(ui.viewport.height, CANVAS_H);

    // 复位视口并执行完整离屏软件渲染验证
    dispatch_action(&w, &mut ui, &worker, "zoom_reset");
    win.request_redraw();
    assert!(win.draw_if_needed(|r| {
        r.render(&mut pixels, 1160);
    }));
    assert!(pixels.iter().any(|p| p.r == 24 && p.g == 76 && p.b == 102));
    if let Ok(path) = std::env::var("TRACE_TEST_PPM") {
        let mut out = b"P6\n1160 780\n255\n".to_vec();
        for p in pixels {
            out.extend([p.r, p.g, p.b]);
        }
        std::fs::write(path, out).unwrap();
    }
    worker.shutdown();
}

#[test]
fn p31_tier_stats_and_own_ledger_consistency_under_truncation_and_filter() {
    use trace_core::{resolve_events, MatchConfig, Row, RowMeta};

    // 1. 42 点 41 条各 1 元星形 -> 状态栏必须准确展示已绘制 39 笔 39.00 元与未绘制 2 笔 2.00 元，项目/任务/筛选不变
    let mut star_rows = Vec::new();
    for i in 1..=41usize {
        star_rows.push(Row {
            id: format!("s:{i}"),
            owner: "HUB".into(),
            src: "HUB".into(),
            dst: format!("L{:02}", i),
            currency: "CNY".into(),
            stamp: "2025-06-01 10:00:00".into(),
            amount: 100,
            after: None,
            orig_seq: i as i64,
            ledger_seq: None,
            meta: RowMeta::default(),
            evidence: format!("HUB!{i}"),
            note: String::new(),
        });
    }
    let star_evs = resolve_events(&star_rows, &[], MatchConfig::default());
    let star_proj = project_three_tier(
        &star_evs,
        Some(&star_evs),
        &GraphFilter::default(),
        &BTreeSet::new(),
    );
    let mut ls = CanvasLayoutState::default();
    let star_scene = GraphScene::build(&star_proj, &mut ls, SceneConfig::default());
    let bar = format_tier_stats(&star_proj, &star_scene, 0);
    assert!(bar.contains("全项目：41笔 41.00元"), "{bar}");
    assert!(bar.contains("任务命中：41笔 41.00元"), "{bar}");
    assert!(bar.contains("筛选：41笔 41.00元"), "{bar}");
    assert!(bar.contains("已绘制：39笔 39.00元（40点/39边）"), "{bar}");
    assert!(bar.contains("未绘制：2笔 2.00元（2点/2边）"), "{bar}");

    // 2. 甲付乙 100、乙付丙 50，筛最小 100 -> 场景节点与 Slint Mark 中乙的 own_ledger 仍为 true
    let ledger_rows = vec![
        Row {
            id: "j:2".into(),
            owner: "甲".into(),
            src: "甲".into(),
            dst: "乙".into(),
            currency: "CNY".into(),
            stamp: "2025-06-01 10:00:00".into(),
            amount: 10_000,
            after: None,
            orig_seq: 1,
            ledger_seq: None,
            meta: RowMeta::default(),
            evidence: "甲!2".into(),
            note: String::new(),
        },
        Row {
            id: "y:2".into(),
            owner: "乙".into(),
            src: "乙".into(),
            dst: "丙".into(),
            currency: "CNY".into(),
            stamp: "2025-06-02 10:00:00".into(),
            amount: 5_000,
            after: None,
            orig_seq: 1,
            ledger_seq: None,
            meta: RowMeta::default(),
            evidence: "乙!2".into(),
            note: String::new(),
        },
    ];
    let l_evs = resolve_events(&ledger_rows, &[], MatchConfig::default());
    let filt = GraphFilter {
        min_amount: Some(10_000),
        ..GraphFilter::default()
    };
    let l_proj = project_three_tier(&l_evs, None, &filt, &BTreeSet::new());
    let mut ls2 = CanvasLayoutState::default();
    let vp = Viewport::new(CANVAS_W, CANVAS_H);
    let l_scene = GraphScene::build_with_viewport(&l_proj, &mut ls2, SceneConfig::default(), &vp);
    assert!(l_scene.node_by_id("乙").unwrap().has_own_ledger);
    let marks = build_marks(&l_scene, &vp, None);
    let yi_mark = marks.iter().find(|m| m.node && m.label == "乙").unwrap();
    assert!(yi_mark.own_ledger, "筛选后乙节点 own_ledger 标记不应退化");
}
