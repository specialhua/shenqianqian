mod desk_ui;
mod png_util;
mod prefs;
mod probe;
mod scene;
mod window_backend;
mod worker;

use desk_ui::{
    AccountItem, BatchItem, CardItem, CatalogBatchItem, CounterpartyClueItem, Desk,
    HistoryEntryItem, LedgerRowItem, Mark, PrincipalItem, ProjectItem, RecentDbItem, TaskListItem,
};
use prefs::{WorkbenchPrefs, DEFAULT_COL_WIDTHS};
use scene::{CanvasLayoutState, GraphScene, HitTarget, SceneConfig, Viewport};
use slint::{ComponentHandle, Image, ModelRc, SharedString};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
};
use trace_core::{
    cents, project_three_tier_with_identity, resolve_counterparty_clues_from_events, yuan,
    CardFilter, CounterpartyClueStatus, Event, GraphFilter, GraphProjection, ReviewKind, Row,
};
use trace_store::{LocalBatchCatalogEntry, Res, TaskCanvasState, DEFAULT_PROJECT_ID};
use worker::{
    Command, DbMode, ImportIdentityDecision, Request, Response, ResponseBody, ResponseGuard,
    Snapshot, WorkerHandle,
};

const CANVAS_W: i32 = 1112;
const CANVAS_H: i32 = 256;
const CANVAS_H_MAX: i32 = 680;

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

#[derive(Clone, Debug, Default)]
struct SplitterDragState {
    active: bool,
    start_pos: f32,
    start_ratio: f32,
}

#[derive(Clone, Debug)]
struct LocalHistoryEntry {
    timestamp: String,
    tag: String,
    title: String,
    detail: String,
    kind_code: i32,
}

struct UiState {
    guard: ResponseGuard,
    backend: String,
    font_info: String,
    prefs: WorkbenchPrefs,
    // 导入 / 引用 / 映射暂存态
    staged_preview_seq: Option<u64>,
    staged_import_merge_principal_id: Option<String>,
    staged_ref_seq: Option<u64>,
    staged_mapping_seq: Option<u64>,
    mapping_sheet_count: usize,
    mapping_selected_sheet: usize,
    mapping_reverse: bool,
    // 真实项目快照与任务上下文
    last_snapshot: Option<Rc<Snapshot>>,
    event_index: BTreeMap<String, usize>,
    active_task_events: Option<Rc<Vec<Event>>>,
    active_task_name: String,
    selected_candidate: usize,
    last_batch_hash: Option<String>,
    last_batch_owner: String,
    selected_batch_hash: Option<String>,
    catalog_entries: Vec<LocalBatchCatalogEntry>,
    checked_catalog_hash: Option<String>,
    selected_principal_id: Option<String>,
    selected_account_id: Option<String>,
    selected_card_id: Option<String>,
    delete_armed_hash: Option<String>,
    unlink_armed_hash: Option<String>,
    pending_merge_principal_id: Option<String>,
    prin_is_org: bool,
    // P3 / P3.1 / P4 独立视图状态与投影/详情缓存
    filter: GraphFilter,
    hidden_nodes: BTreeSet<String>,
    layout_state: CanvasLayoutState,
    viewport: Viewport,
    scene_config: SceneConfig,
    projection: Option<Rc<GraphProjection>>,
    scene: GraphScene,
    static_lines: RefCell<Option<slint::SharedPixelBuffer<slint::Rgb8Pixel>>>,
    zoom_pending: bool,
    node_detail_cache: BTreeMap<String, (String, usize)>,
    selected: Option<HitTarget>,
    drag: DragMode,
    // P4.5 正式工作台分栏、全屏、表格与抽屉状态
    analysis_mode: i32,
    nav_page: i32,
    left_nav_mode: i32,
    right_drawer_open: bool,
    right_drawer_tab: i32,
    detail_pinned: bool,
    split_mode: i32,
    last_split_mode: i32,
    split_ratio: f32,
    window_fullscreen: bool,
    pre_fullscreen_nav_mode: Option<i32>,
    pre_fullscreen_right_open: Option<bool>,
    pre_fullscreen_split_mode: Option<i32>,
    hide_suggestion_in_fullscreen: bool,
    filter_bar_open: bool,
    canvas_maximized: bool,
    splitter_drag: SplitterDragState,
    user_adjusted_viewport: bool,
    has_initial_fit: bool,
    table_tab: i32,
    table_font_size: i32,
    col_widths: [i32; 7],
    table_scroll_x: f32,
    table_scroll_y: f32,
    selected_table_event_id: Option<String>,
    receipt_history: Vec<LocalHistoryEntry>,
}

impl UiState {
    fn new(backend: String, font_info: String) -> Self {
        Self::new_with_prefs(backend, font_info, WorkbenchPrefs::load())
    }

    fn new_with_prefs(backend: String, font_info: String, prefs: WorkbenchPrefs) -> Self {
        let split_mode = if prefs.split_mode == 1 { 1 } else { 0 };
        Self {
            guard: ResponseGuard::default(),
            backend,
            font_info,
            staged_preview_seq: None,
            staged_import_merge_principal_id: None,
            staged_ref_seq: None,
            staged_mapping_seq: None,
            mapping_sheet_count: 0,
            mapping_selected_sheet: 0,
            mapping_reverse: false,
            last_snapshot: None,
            event_index: BTreeMap::new(),
            active_task_events: None,
            active_task_name: String::new(),
            selected_candidate: 0,
            last_batch_hash: None,
            last_batch_owner: String::new(),
            selected_batch_hash: None,
            catalog_entries: Vec::new(),
            checked_catalog_hash: None,
            selected_principal_id: None,
            selected_account_id: None,
            selected_card_id: None,
            delete_armed_hash: None,
            unlink_armed_hash: None,
            pending_merge_principal_id: None,
            prin_is_org: false,
            filter: GraphFilter::default(),
            hidden_nodes: BTreeSet::new(),
            layout_state: CanvasLayoutState::default(),
            viewport: Viewport::new(CANVAS_W, CANVAS_H),
            scene_config: SceneConfig::default(),
            projection: None,
            scene: GraphScene::default(),
            static_lines: RefCell::default(),
            zoom_pending: false,
            node_detail_cache: BTreeMap::new(),
            selected: None,
            drag: DragMode::None,
            analysis_mode: 0,
            nav_page: 0,
            left_nav_mode: prefs.left_nav_mode,
            right_drawer_open: prefs.right_drawer_open,
            right_drawer_tab: 0,
            detail_pinned: false,
            split_mode,
            last_split_mode: split_mode,
            split_ratio: prefs.split_ratio,
            window_fullscreen: false,
            pre_fullscreen_nav_mode: None,
            pre_fullscreen_right_open: None,
            pre_fullscreen_split_mode: None,
            hide_suggestion_in_fullscreen: false,
            filter_bar_open: false,
            canvas_maximized: false,
            splitter_drag: SplitterDragState::default(),
            user_adjusted_viewport: false,
            has_initial_fit: false,
            table_tab: 0,
            table_font_size: prefs.table_font_size,
            col_widths: prefs.col_widths,
            table_scroll_x: 0.0,
            table_scroll_y: 0.0,
            selected_table_event_id: None,
            receipt_history: Vec::new(),
            prefs,
        }
    }

    fn save_prefs(&mut self) {
        self.prefs.split_mode = if self.last_split_mode == 1 { 1 } else { 0 };
        self.prefs.split_ratio = self.split_ratio;
        self.prefs.left_nav_mode = self.left_nav_mode;
        self.prefs.right_drawer_open = self.right_drawer_open;
        self.prefs.table_font_size = self.table_font_size;
        self.prefs.col_widths = self.col_widths;
        self.prefs.save();
    }

    fn push_receipt(&mut self, tag: &str, title: &str, detail: &str, kind_code: i32) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() % 86_400)
            .unwrap_or(0);
        let ts = format!(
            "{:02}:{:02}:{:02}",
            secs / 3600,
            (secs % 3600) / 60,
            secs % 60
        );
        self.receipt_history.insert(
            0,
            LocalHistoryEntry {
                timestamp: ts,
                tag: tag.to_owned(),
                title: title.to_owned(),
                detail: detail.lines().take(3).collect::<Vec<_>>().join(" / "),
                kind_code,
            },
        );
        if self.receipt_history.len() > 40 {
            self.receipt_history.truncate(40);
        }
    }

    fn export_canvas_state(&self) -> TaskCanvasState {
        let project_id = self
            .last_snapshot
            .as_ref()
            .map(|s| s.active_project_id.clone())
            .unwrap_or_else(|| DEFAULT_PROJECT_ID.to_owned());
        TaskCanvasState {
            project_id,
            task_name: self.active_task_name.clone(),
            pinned_positions: self.layout_state.pinned_positions.clone(),
            hidden_nodes: self.hidden_nodes.clone(),
            zoom: self.viewport.zoom,
            pan_x: self.viewport.pan_x,
            pan_y: self.viewport.pan_y,
            fold_by_principal: self.filter.fold_by_principal,
            selected_events: self.selected_table_event_id.iter().cloned().collect(),
        }
    }

    fn apply_restored_canvas(&mut self, canvas: &TaskCanvasState) {
        self.layout_state.clear_all();
        self.layout_state.pinned_positions = canvas.pinned_positions.clone();
        self.hidden_nodes = canvas.hidden_nodes.clone();
        self.viewport.zoom = canvas.zoom.clamp(0.35, 2.50);
        self.viewport.pan_x = canvas.pan_x;
        self.viewport.pan_y = canvas.pan_y;
        self.filter.fold_by_principal = canvas.fold_by_principal;
        self.selected = None;
        self.drag = DragMode::None;
        self.user_adjusted_viewport = true;
        self.has_initial_fit = true;
    }

    fn node_page(&mut self, id: &str, page: usize) -> Option<(String, usize)> {
        if page == 0 {
            if let Some(cached) = self.node_detail_cache.get(id) {
                return Some(cached.clone());
            }
        }
        let first = page * EVIDENCE_PAGE_SIZE;
        let (text, total) = trace_core::graph::format_node_page(
            id,
            self.projection.as_ref()?,
            self.scene.node_by_id(id)?.pinned,
            Some(&self.scene.rendered_edge_keys()),
            first..first + EVIDENCE_PAGE_SIZE,
        );
        let detail = (text, total.div_ceil(EVIDENCE_PAGE_SIZE));
        if page == 0 {
            self.node_detail_cache.insert(id.to_owned(), detail.clone());
        }
        Some(detail)
    }
}

fn show_node_page(w: &Desk, ui: &mut UiState, id: &str, page: usize, title: &str, force: bool) {
    if ui.detail_pinned && !force {
        return;
    }
    if let Some((text, pages)) = ui.node_page(id, page) {
        set_detail_panel(w, ui, title, &text, true);
        w.set_evidence_from(id.into());
        w.set_evidence_to("".into());
        w.set_evidence_pages(pages as i32);
        w.set_evidence_page(page as i32);
    }
}

const EVIDENCE_PAGE_SIZE: usize = 10;
fn show_edge_page(w: &Desk, ui: &UiState, src: &str, dst: &str, page: usize, turning: bool) {
    if ui.detail_pinned && !turning {
        return;
    }
    let Some(p) = ui.projection.as_ref() else {
        return;
    };
    let Some(edge) = p.visible_edges.get(&(src.to_owned(), dst.to_owned())) else {
        return;
    };
    let pages = edge.count().div_ceil(EVIDENCE_PAGE_SIZE);
    if page >= pages {
        return;
    }
    let first = page * EVIDENCE_PAGE_SIZE;
    let from = p.label(src);
    let to = p.label(dst);
    let text = trace_core::graph::format_edge_page(
        edge,
        &p.filtered_match_reasons,
        first..first + EVIDENCE_PAGE_SIZE,
        from,
        to,
    );
    w.set_detail_identity_badge("".into());
    w.set_detail_ledger_badge("".into());
    set_detail_panel(w, ui, &format!("有向边查证 · {from} → {to}"), &text, true);
    w.set_evidence_from(src.into());
    w.set_evidence_to(dst.into());
    w.set_evidence_pages(pages as i32);
    w.set_evidence_page(page as i32);
}

fn sync_workbench_chrome(w: &Desk, ui: &UiState) {
    w.set_analysis_mode(ui.analysis_mode);
    w.set_nav_page(ui.nav_page);
    w.set_left_nav_mode(ui.left_nav_mode);
    w.set_right_drawer_open(ui.right_drawer_open);
    w.set_right_drawer_tab(ui.right_drawer_tab);
    w.set_detail_pinned(ui.detail_pinned);
    w.set_split_mode(ui.split_mode);
    w.set_split_ratio(ui.split_ratio);
    w.set_window_fullscreen(ui.window_fullscreen);
    w.set_hide_suggestion_in_fullscreen(ui.hide_suggestion_in_fullscreen);
    w.set_filter_bar_open(ui.filter_bar_open);
    w.set_canvas_maximized(ui.canvas_maximized);
    w.set_table_tab(ui.table_tab);
    w.set_table_font_size(ui.table_font_size);
    w.set_col_w0(ui.col_widths[0]);
    w.set_col_w1(ui.col_widths[1]);
    w.set_col_w2(ui.col_widths[2]);
    w.set_col_w3(ui.col_widths[3]);
    w.set_col_w4(ui.col_widths[4]);
    w.set_col_w5(ui.col_widths[5]);
    w.set_col_w6(ui.col_widths[6]);
    let recents: Vec<RecentDbItem> = ui
        .prefs
        .recent_dbs
        .iter()
        .map(|p| {
            let name = Path::new(p)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.clone());
            RecentDbItem {
                path: p.as_str().into(),
                name: name.into(),
            }
        })
        .collect();
    w.set_recent_dbs(ModelRc::from(recents.as_slice()));
}

/// 构造 Slint 叠加图元：先节点 `nodes[0..N]`、后边标签 `edges[0..M]`。
/// 绘制顺序（由底到顶）为「底层连线 → 节点 → 边标签」，与 `GraphScene::hit_test`（逆序命中）严格一致！
fn build_marks(scene: &GraphScene, vp: &Viewport, selected: Option<&HitTarget>) -> Vec<Mark> {
    let mut marks = Vec::with_capacity(scene.nodes.len() + scene.edges.len());

    for n in &scene.nodes {
        let r = n.screen_rect(vp);
        if outside_view(&r, vp) {
            continue;
        }
        let is_selected = matches!(selected, Some(HitTarget::Node { id }) if *id == n.id);
        let label = if n.pinned {
            format!("[固] {}", n.label)
        } else {
            n.label.clone()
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
        if outside_view(&r, vp) {
            continue;
        }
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
fn outside_view(r: &scene::Rect, vp: &Viewport) -> bool {
    r.x + r.w < 0. || r.y + r.h < 0. || r.x > vp.width as f32 || r.y > vp.height as f32
}

fn paint_viewport(w: &Desk, ui: &UiState) {
    // 新投影、平移、缩放、改尺寸和最终路由均重建底图，纯选择不使其失效。
    *ui.static_lines.borrow_mut() = None;
    paint_overlay(w, ui, None);
}

fn paint_overlay(w: &Desk, ui: &UiState, dragging: Option<&str>) {
    use slint::Model;
    let mut cache = ui.static_lines.borrow_mut();
    let mut img = cache
        .get_or_insert_with(|| ui.scene.static_layer(&ui.viewport, dragging))
        .clone();
    if let Some(id) = dragging {
        ui.scene.draw_edges(
            &ui.viewport,
            &mut img,
            |e| e.src == id || e.dst == id,
            false,
        );
    } else if let Some(HitTarget::EdgeLabel { src, dst } | HitTarget::EdgeLine { src, dst }) =
        &ui.selected
    {
        ui.scene.draw_edges(
            &ui.viewport,
            &mut img,
            |e| e.src == *src && e.dst == *dst,
            true,
        );
    }
    w.set_links(Image::from_rgb8(img));
    drop(cache);
    let marks = build_marks(&ui.scene, &ui.viewport, ui.selected.as_ref());
    let model = w.get_marks();
    if model.row_count() != marks.len() {
        w.set_marks(ModelRc::new(slint::VecModel::from(marks)));
    } else {
        for (idx, m) in marks.into_iter().enumerate() {
            if model.row_data(idx).as_ref() != Some(&m) {
                model.set_row_data(idx, m);
            }
        }
    }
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
    w.set_blank_card_only(ui.filter.card_filter == CardFilter::BlankCardOnly);
    w.set_fold_by_principal(ui.filter.fold_by_principal);
}

fn event_to_ledger_row(ev: &Event) -> LedgerRowItem {
    let eid = ev.stable_event_id();
    let status_text = if ev.pending {
        "待核复核".to_owned()
    } else if ev.refs.len() > 1 {
        format!("双边已核({}证)", ev.refs.len())
    } else {
        "单方观察".to_owned()
    };
    let owners: Vec<&str> = {
        let mut s: Vec<&str> = ev.refs.iter().map(|r| r.owner.as_str()).collect();
        s.sort_unstable();
        s.dedup();
        s
    };
    let summary_text = if !ev.row.meta.summary.trim().is_empty() {
        format!("{} · {}", ev.row.meta.summary.trim(), ev.row.evidence)
    } else if !ev.row.note.trim().is_empty() {
        format!("{} · {}", ev.row.note.trim(), ev.row.evidence)
    } else {
        ev.row.evidence.clone()
    };
    LedgerRowItem {
        event_id: eid.into(),
        row_id: ev.row.id.as_str().into(),
        time_text: ev.row.stamp.as_str().into(),
        src_text: ev.row.src.as_str().into(),
        dst_text: ev.row.dst.as_str().into(),
        amount_text: yuan(ev.row.amount.into()).into(),
        status_text: status_text.into(),
        pending: ev.pending,
        owner_text: owners.join("/").into(),
        summary_text: summary_text.into(),
    }
}

/// 按当前表格页签从真实 `Snapshot` 与 `GraphProjection` 刷新表格数据（按稳定事件 ID 同步选中）。
fn index_events(s: &Snapshot) -> BTreeMap<String, usize> {
    s.events
        .iter()
        .enumerate()
        .map(|(i, e)| (e.stable_event_id(), i))
        .collect()
}

// 每次切换数据源时替换只读模型。滚动只格式化当前可见行，选中态由窗口单独维护。
enum LedgerModel {
    Project(Rc<Snapshot>),
    Filtered(Rc<GraphProjection>),
    Task(Rc<Vec<Event>>),
    Candidates(Rc<Snapshot>, BTreeMap<String, usize>),
}
impl slint::Model for LedgerModel {
    type Data = LedgerRowItem;
    fn row_count(&self) -> usize {
        match self {
            Self::Project(s) => s.events.len(),
            Self::Filtered(p) => p.filtered_events.len(),
            Self::Task(t) => t.len(),
            Self::Candidates(s, _) => s.candidates.len(),
        }
    }
    fn row_data(&self, idx: usize) -> Option<Self::Data> {
        let ev = match self {
            Self::Project(s) => s.events.get(idx)?,
            Self::Filtered(p) => p.filtered_events.get(idx)?,
            Self::Task(t) => t.get(idx)?,
            Self::Candidates(s, by_id) => {
                let c = s.candidates.get(idx)?;
                let a = s.rows.get(*by_id.get(&c.a)?)?;
                let b = s.rows.get(*by_id.get(&c.b)?)?;
                let cid = format!("cand:{idx}");
                return Some(LedgerRowItem {
                    event_id: cid.into(),
                    row_id: a.id.as_str().into(),
                    time_text: a.stamp.as_str().into(),
                    src_text: a.src.as_str().into(),
                    dst_text: a.dst.as_str().into(),
                    amount_text: yuan(a.amount.into()).into(),
                    status_text: format!("待核·{}", c.kind.label()).into(),
                    pending: true,
                    owner_text: format!("{}/{}", a.owner, b.owner).into(),
                    summary_text: format!("{} ↔ {}", a.evidence, b.evidence).into(),
                });
            }
        };
        Some(event_to_ledger_row(ev))
    }
    fn model_tracker(&self) -> &dyn slint::ModelTracker {
        &()
    }
}

fn rebuild_table_rows(w: &Desk, ui: &UiState) {
    let model = ui
        .last_snapshot
        .as_ref()
        .and_then(|snap| match ui.table_tab {
            1 => ui.projection.clone().map(LedgerModel::Filtered),
            2 => ui.active_task_events.clone().map(LedgerModel::Task),
            3 => Some(LedgerModel::Candidates(
                snap.clone(),
                snap.rows
                    .iter()
                    .enumerate()
                    .map(|(i, r)| (r.id.clone(), i))
                    .collect(),
            )),
            _ => Some(LedgerModel::Project(snap.clone())),
        });
    w.set_selected_event(
        ui.selected_table_event_id
            .as_deref()
            .unwrap_or_default()
            .into(),
    );
    w.set_table_rows(model.map(ModelRc::new).unwrap_or_default());
}

fn identity_action_label(action: &str) -> &'static str {
    match action {
        "verify_principal" => "主体身份核实",
        "revoke_principal" => "撤销主体身份",
        "verify_account" => "账户归属核实",
        "revoke_account" => "撤销账户归属",
        "unlink_account" => "解除人员关联",
        "revoke_card" => "撤销卡归属",
        _ => "身份留痕",
    }
}

fn format_row_anchor_summary(rows: &[Row], anchor_id: &str) -> String {
    let trimmed = anchor_id.trim();
    if trimmed.is_empty() {
        return "未选择入账（在流水表中点击任意入账行自动选为起点）".into();
    }
    if let Some(r) = rows.iter().find(|r| r.id == trimmed) {
        format!(
            "已选起点：{} · {} → {} · {} 元",
            r.stamp,
            r.src,
            r.dst,
            yuan(r.amount.into())
        )
    } else {
        "当前起点对应观察不在本项目已引用批次中".into()
    }
}

fn rebuild_history_entries(w: &Desk, ui: &UiState) {
    let mut items: Vec<HistoryEntryItem> = Vec::new();
    if let Some(snap) = ui.last_snapshot.as_ref() {
        // 1. 优先置顶挂起待复核的人工判断，绝不静默沿用失去依据的结论
        for s in &snap.suspended_decisions {
            items.push(HistoryEntryItem {
                timestamp: "已挂起".into(),
                tag: "判断挂起待复核".into(),
                title: "已挂起一条复核判断，待重新核查".into(),
                detail: s.suspended_reason.as_str().into(),
                kind_code: 3,
            });
        }
        // 2. 身份核实与撤销留痕（全中文清晰标签）
        for ih in snap.identity_history.iter().rev().take(25) {
            items.push(HistoryEntryItem {
                timestamp: ih.created_at.get(11..19).unwrap_or(&ih.created_at).into(),
                tag: identity_action_label(&ih.action).into(),
                title: ih.detail.as_str().into(),
                detail: if ih.basis.is_empty() {
                    format!("修订 {}", ih.revision).into()
                } else {
                    format!("依据：{}（修订 {}）", ih.basis, ih.revision).into()
                },
                kind_code: 2,
            });
        }
    }
    for h in ui.receipt_history.iter().take(12) {
        items.push(HistoryEntryItem {
            timestamp: h.timestamp.as_str().into(),
            tag: h.tag.as_str().into(),
            title: h.title.as_str().into(),
            detail: h.detail.as_str().into(),
            kind_code: h.kind_code,
        });
    }
    if let Some(snap) = ui.last_snapshot.as_ref() {
        for d in snap.decisions.iter().rev().take(15) {
            let tag = match d.kind {
                ReviewKind::Confirmed => "复核·确认同笔",
                ReviewKind::Distinct => "复核·不同笔",
            };
            let pair_summary = match (
                snap.rows.iter().find(|r| r.id == d.a),
                snap.rows.iter().find(|r| r.id == d.b),
            ) {
                (Some(ra), Some(rb)) => format!(
                    "{} {} → {} {} 元（{} ↔ {}）",
                    ra.stamp.get(..10).unwrap_or(&ra.stamp),
                    ra.src,
                    ra.dst,
                    yuan(ra.amount.into()),
                    ra.owner,
                    rb.owner
                ),
                _ => "已复核交易对".into(),
            };
            items.push(HistoryEntryItem {
                timestamp: "已持久".into(),
                tag: tag.into(),
                title: pair_summary.into(),
                detail: if d.reason.is_empty() {
                    "未填理由".into()
                } else {
                    d.reason.as_str().into()
                },
                kind_code: 1,
            });
        }
    }
    w.set_history_entries(ModelRc::from(items.as_slice()));
}

fn sync_suggestion_bar(w: &Desk, ui: &UiState) {
    let Some(snap) = ui.last_snapshot.as_ref() else {
        w.set_pending_badge_count(0);
        w.set_suggestion_tag("就绪".into());
        w.set_suggestion_text("请在左栏新建/解锁加密工作库或导入银行流水。".into());
        w.set_suggestion_action_label("流水管理".into());
        w.set_nav_pending_badge("".into());
        w.set_nav_task_badge("".into());
        return;
    };
    let cand_n = snap.candidates.len();
    let quar_n = snap.quarantined.len();
    let refresh_n = snap.tasks.iter().filter(|t| t.needs_refresh).count();
    let total_alerts = cand_n + quar_n + refresh_n;
    w.set_pending_badge_count(total_alerts as i32);
    w.set_nav_pending_badge(if cand_n + quar_n > 0 {
        format!("{}", cand_n + quar_n).into()
    } else {
        "".into()
    });
    w.set_nav_task_badge(if refresh_n > 0 {
        format!("{refresh_n}!").into()
    } else {
        "".into()
    });

    if cand_n > 0 {
        w.set_suggestion_tag(format!("待核候选 {cand_n}").into());
        w.set_suggestion_text(
            format!("发现 {cand_n} 组镜像/同方重报候选尚未复核（待核期间暂不计入确定边总额）。")
                .into(),
        );
        w.set_suggestion_action_label("前往复核".into());
    } else if quar_n > 0 {
        w.set_suggestion_tag(format!("隔离待核 {quar_n}").into());
        w.set_suggestion_text(
            format!("有 {quar_n} 条导入异常行位于隔离待核区，未计入确定统计。").into(),
        );
        w.set_suggestion_action_label("查看隔离".into());
    } else if refresh_n > 0 {
        w.set_suggestion_tag(format!("任务待刷新 {refresh_n}").into());
        w.set_suggestion_text(
            "项目批次已更新，请预检任务影响后由人工确认重跑并查看实算差异。".into(),
        );
        w.set_suggestion_action_label("任务预检".into());
    } else if let Some(proj) = ui.projection.as_ref() {
        let missing_nodes: Vec<&str> = ui
            .scene
            .nodes
            .iter()
            .filter(|n| !n.has_own_ledger)
            .map(|n| n.id.as_str())
            .collect();
        if !missing_nodes.is_empty() {
            w.set_suggestion_tag("待补账簿".into());
            w.set_suggestion_text(
                format!(
                    "当前可见图中有 {} 个对手尚未取得本方账簿（{}），可点击节点查看单方收支证据。",
                    missing_nodes.len(),
                    missing_nodes
                        .iter()
                        .take(4)
                        .copied()
                        .collect::<Vec<_>>()
                        .join("、")
                )
                .into(),
            );
            w.set_suggestion_action_label("流水管理".into());
        } else {
            w.set_suggestion_tag("核对正常".into());
            w.set_suggestion_text(
                format!(
                    "当前项目已确认 {} 笔（{} 元），点击任意节点、边或流水行查看原始依据。",
                    proj.project_stats.confirmed_event_count,
                    yuan(proj.project_stats.confirmed_total)
                )
                .into(),
            );
            w.set_suggestion_action_label("查看详情".into());
        }
    }
}

fn sync_management_lists(w: &Desk, ui: &mut UiState) {
    let Some(snap) = ui.last_snapshot.clone() else {
        return;
    };
    let active_proj_name = snap
        .projects
        .iter()
        .find(|p| p.id == snap.active_project_id)
        .map(|p| format!("{} ({})", p.name, p.id))
        .unwrap_or_else(|| snap.active_project_id.clone());
    w.set_active_project_label(active_proj_name.into());
    w.set_active_task_label(if ui.active_task_name.is_empty() {
        "全部关系（项目视图）".into()
    } else {
        format!("穿透任务：{}", ui.active_task_name).into()
    });

    // 1. 项目列表
    let projs: Vec<ProjectItem> = snap
        .projects
        .iter()
        .map(|p| ProjectItem {
            id: p.id.as_str().into(),
            name: p.name.as_str().into(),
            year_text: p
                .fiscal_year
                .map(|y| format!("{y}年度"))
                .unwrap_or_else(|| "跨年/未分年".into())
                .into(),
            batch_count: p.batch_count as i32,
            revision: p.revision as i32,
            description: p.description.as_str().into(),
            active: p.id == snap.active_project_id,
        })
        .collect();
    w.set_project_list(ModelRc::from(projs.as_slice()));

    // 2. 当前项目批次列表
    if ui
        .selected_batch_hash
        .as_deref()
        .is_none_or(|h| !snap.batches.iter().any(|b| b.hash == h))
    {
        ui.selected_batch_hash = snap.batches.last().map(|b| b.hash.clone());
    }
    let sel_bh = ui.selected_batch_hash.as_deref();
    let batches: Vec<BatchItem> = snap
        .batches
        .iter()
        .map(|b| {
            let short = &b.hash[..b.hash.len().min(10)];
            let quality = if !b.quality_summary.trim().is_empty() {
                b.quality_summary.clone()
            } else if b.reconciled_summary.trim().is_empty() {
                "有效通过".to_owned()
            } else {
                b.reconciled_summary.clone()
            };
            let filename = if !b.source_filename.trim().is_empty() {
                b.source_filename.clone()
            } else {
                b.sheet_name.clone()
            };
            let period = if !b.period_summary.trim().is_empty() {
                b.period_summary.clone()
            } else if b.acquired_at.len() >= 10 {
                b.acquired_at[..10].to_owned()
            } else {
                "已记录".to_owned()
            };
            BatchItem {
                hash: b.hash.as_str().into(),
                short_hash: short.into(),
                owner: b.owner.as_str().into(),
                filename: filename.into(),
                period: period.into(),
                row_count: b.row_count as i32,
                quality: quality.into(),
                origin_project: b.origin_project_id.as_str().into(),
                purpose: b.mapping_version.as_str().into(),
                selected: sel_bh == Some(b.hash.as_str()),
            }
        })
        .collect();
    w.set_batch_list(ModelRc::from(batches.as_slice()));
    w.set_selected_batch_short(
        sel_bh
            .and_then(|h| snap.batches.iter().find(|b| b.hash == h))
            .map(|b| format!("{} ({})", b.owner, &b.hash[..b.hash.len().min(8)]))
            .unwrap_or_else(|| "未选择".into())
            .into(),
    );

    // 3. 按需历史目录列表
    let checked_h = ui.checked_catalog_hash.as_deref();
    let catalog: Vec<CatalogBatchItem> = ui
        .catalog_entries
        .iter()
        .map(|c| CatalogBatchItem {
            hash: c.batch_hash.as_str().into(),
            short_hash: c.batch_hash[..c.batch_hash.len().min(10)].into(),
            owner: c.owner.as_str().into(),
            period: if c.period_summary.is_empty() {
                "未记录".into()
            } else {
                c.period_summary.as_str().into()
            },
            row_count: c.row_count as i32,
            sheet_name: c.sheet_name.as_str().into(),
            origin_project: c.origin_project_id.as_str().into(),
            acquired_at: c.acquired_at.get(..10).unwrap_or(&c.acquired_at).into(),
            already_in_project: c.already_in_target_project,
            checked: checked_h == Some(c.batch_hash.as_str()),
        })
        .collect();
    w.set_catalog_list(ModelRc::from(catalog.as_slice()));

    // 4. 人员/账户/卡列表
    if ui
        .selected_principal_id
        .as_deref()
        .is_none_or(|id| !snap.principals.iter().any(|p| p.id == id))
    {
        ui.selected_principal_id = snap.principals.first().map(|p| p.id.clone());
    }
    let sel_pid = ui.selected_principal_id.as_deref();
    let prin_items: Vec<PrincipalItem> = snap
        .principals
        .iter()
        .map(|p| {
            let accts: Vec<_> = snap
                .accounts
                .iter()
                .filter(|a| a.principal_id.as_deref() == Some(p.id.as_str()))
                .collect();
            let batch_cnt: usize = accts.iter().map(|a| a.batch_count).sum();
            let row_cnt: usize = accts.iter().map(|a| a.row_count).sum();
            let id_status_zh = match p.identity_status.as_str() {
                "verified" => "已核实身份",
                "revoked" => "核实已撤销",
                _ => {
                    if p.has_id_number {
                        "已录证·待核实"
                    } else {
                        "身份待核(缺证)"
                    }
                }
            };
            PrincipalItem {
                id: p.id.as_str().into(),
                name: p.name.as_str().into(),
                kind_label: if p.kind == "org" {
                    "机构"
                } else {
                    "自然人"
                }
                .into(),
                id_type: if p.id_type.is_empty() {
                    "未录证件".into()
                } else {
                    p.id_type.as_str().into()
                },
                id_masked: if p.id_number_masked.is_empty() {
                    "无".into()
                } else {
                    p.id_number_masked.as_str().into()
                },
                identity_status: id_status_zh.into(),
                identity_verified: p.identity_status == "verified",
                identity_basis: p.identity_basis.as_str().into(),
                account_count: accts.len() as i32,
                batch_count: batch_cnt as i32,
                row_count: row_cnt as i32,
                selected: sel_pid == Some(p.id.as_str()),
            }
        })
        .collect();
    w.set_principal_list(ModelRc::from(prin_items.as_slice()));
    w.set_selected_principal_label(
        sel_pid
            .and_then(|id| snap.principals.iter().find(|p| p.id == id))
            .map(|p| format!("{} ({})", p.name, p.id_number_masked))
            .unwrap_or_else(|| "未选择人员/机构".into())
            .into(),
    );

    if ui
        .selected_account_id
        .as_deref()
        .is_none_or(|id| !snap.accounts.iter().any(|a| a.id == id))
    {
        ui.selected_account_id = snap.accounts.first().map(|a| a.id.clone());
    }
    let sel_aid = ui.selected_account_id.as_deref();
    let prin_name_by_id: BTreeMap<&str, &str> = snap
        .principals
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect();
    let acct_items: Vec<AccountItem> = snap
        .accounts
        .iter()
        .map(|a| {
            let pname = a
                .principal_id
                .as_deref()
                .and_then(|pid| prin_name_by_id.get(pid).copied())
                .unwrap_or("未归属");
            let acct_id_status = match a.identity_status.as_str() {
                "verified" => "归属已核实",
                "revoked" => "归属已撤销",
                _ => "身份待核",
            };
            AccountItem {
                id: a.id.as_str().into(),
                ledger_key: a.ledger_key.as_str().into(),
                master_account: a.master_account.as_deref().unwrap_or("").into(),
                bank_name: if a.bank_name.is_empty() {
                    "未填开户行".into()
                } else {
                    a.bank_name.as_str().into()
                },
                account_name: a.account_name.as_str().into(),
                principal_id: a.principal_id.as_deref().unwrap_or("").into(),
                principal_name: pname.into(),
                identity_status: acct_id_status.into(),
                identity_verified: a.identity_status == "verified",
                ledger_status: if a.row_count > 0 {
                    format!("已取流水({}行)", a.row_count)
                } else {
                    "流水缺失".into()
                }
                .into(),
                has_own_ledger: a.row_count > 0,
                batch_count: a.batch_count as i32,
                row_count: a.row_count as i32,
                blank_card_rows: a.blank_card_row_count as i32,
                selected: sel_aid == Some(a.id.as_str()),
            }
        })
        .collect();
    w.set_account_list(ModelRc::from(acct_items.as_slice()));
    w.set_selected_account_label(
        sel_aid
            .and_then(|id| snap.accounts.iter().find(|a| a.id == id))
            .map(|a| format!("{} · {}", a.bank_name, a.ledger_key))
            .unwrap_or_else(|| "未选择账户".into())
            .into(),
    );

    if ui
        .selected_card_id
        .as_deref()
        .is_none_or(|id| !snap.account_cards.iter().any(|c| c.id == id))
    {
        ui.selected_card_id = snap.account_cards.first().map(|c| c.id.clone());
    }
    let sel_cid = ui.selected_card_id.as_deref();
    let card_items: Vec<CardItem> = snap
        .account_cards
        .iter()
        .map(|c| {
            let valid_span = match (c.valid_from.is_empty(), c.valid_to.is_empty()) {
                (true, true) => "长期有效".into(),
                (false, true) => format!("{} 起", c.valid_from),
                (true, false) => format!("至 {}", c.valid_to),
                (false, false) => format!("{} ~ {}", c.valid_from, c.valid_to),
            };
            let status_label = match c.status.as_str() {
                "confirmed" => "已确认",
                "revoked" => "已撤销",
                _ => "待确认",
            };
            CardItem {
                id: c.id.as_str().into(),
                account_id: c.account_id.as_str().into(),
                card_no: c.card_no.as_str().into(),
                valid_span: valid_span.into(),
                status: c.status.as_str().into(),
                status_label: status_label.into(),
                source_basis: c.source_basis.as_str().into(),
                selected: sel_cid == Some(c.id.as_str()),
            }
        })
        .collect();
    w.set_card_list(ModelRc::from(card_items.as_slice()));
    w.set_selected_card_label(
        sel_cid
            .and_then(|id| snap.account_cards.iter().find(|c| c.id == id))
            .map(|c| c.card_no.clone())
            .unwrap_or_else(|| "未选择卡号".into())
            .into(),
    );

    // 4.5 可重算对手账户线索（P4.6 强身份规则：事件去重、待决单列、逐笔交易日核验；
    //     将重复的「缺对手户名/掩码」不可自动串联行折叠为单行摘要提示，避免刷屏！）
    let clues =
        resolve_counterparty_clues_from_events(&snap.events, &snap.rows, &snap.identity_ctx);
    let mut unlinkable_cnt = 0usize;
    let mut unlinkable_amt: i128 = 0;
    let mut clue_items: Vec<CounterpartyClueItem> = Vec::new();
    for cl in &clues {
        if matches!(cl.status, CounterpartyClueStatus::Unlinkable(_)) {
            unlinkable_cnt += cl.tx_count + cl.pending_tx_count;
            unlinkable_amt += cl.total_amount + cl.pending_amount;
            continue;
        }
        let (id_status, has_conflict, conflict_note) = match &cl.status {
            CounterpartyClueStatus::VerifiedPrincipal => (
                format!(
                    "已核实主体：{}",
                    cl.principal_name.as_deref().unwrap_or("已核")
                ),
                false,
                String::new(),
            ),
            CounterpartyClueStatus::UnverifiedAccount => {
                ("对手账户·身份待核".to_owned(), false, String::new())
            }
            CounterpartyClueStatus::ConflictPending(msg) => {
                ("冲突待核".to_owned(), true, msg.clone())
            }
            CounterpartyClueStatus::Unlinkable(msg) => {
                ("不可自动串联".to_owned(), true, msg.clone())
            }
        };
        let pending_text = if cl.pending_tx_count > 0 {
            format!("待核{}笔({})", cl.pending_tx_count, yuan(cl.pending_amount))
        } else {
            String::new()
        };
        clue_items.push(CounterpartyClueItem {
            clue_key: cl.clue_key.as_str().into(),
            account_no: cl.account_no.as_str().into(),
            account_name: if cl.account_name.is_empty() {
                "(缺户名)".into()
            } else {
                cl.account_name.as_str().into()
            },
            bank_name: cl.bank_name.as_str().into(),
            party_summary: cl.party_summary().into(),
            direction_label: cl.direction_label().into(),
            tx_count: cl.tx_count as i32,
            total_text: format!("{} 元", yuan(cl.total_amount)).into(),
            pending_text: pending_text.into(),
            identity_status: id_status.into(),
            identity_verified: cl.identity_verified,
            ledger_status: if cl.has_own_ledger {
                "已取本方流水"
            } else {
                "本方流水缺失"
            }
            .into(),
            has_conflict,
            conflict_note: conflict_note.into(),
            selected: false,
        });
    }
    w.set_clue_list(ModelRc::from(clue_items.as_slice()));
    w.set_unlinkable_clue_summary(if unlinkable_cnt > 0 {
        format!(
            "另有 {unlinkable_cnt} 笔往来（合计 {} 元）因缺对手户名或掩码/尾号未自动串联，请在流水表逐笔核查。",
            yuan(unlinkable_amt)
        )
        .into()
    } else {
        "".into()
    });

    // 5. 任务列表（展示人类可读的入账起点摘要，而非截断哈希 ID）
    let task_items: Vec<TaskListItem> = snap
        .tasks
        .iter()
        .map(|t| {
            let anchor_display = match t.anchor.as_deref() {
                Some(aid) => snap
                    .rows
                    .iter()
                    .find(|r| r.id == aid)
                    .map(|r| {
                        format!(
                            "{} {}→{} {}元",
                            r.stamp.get(..10).unwrap_or(&r.stamp),
                            r.src,
                            r.dst,
                            yuan(r.amount.into())
                        )
                    })
                    .unwrap_or_else(|| "起点记录已不在本项目".into()),
                None => "起点已失效".into(),
            };
            TaskListItem {
                name: t.name.as_str().into(),
                anchor_display: anchor_display.into(),
                anchor_valid: t.anchor_status == "valid",
                hops: t.hops as i32,
                needs_refresh: t.needs_refresh,
                impact_note: t.impact_note.as_str().into(),
                missing_text: if t.missing_counterparties.is_empty() {
                    "无待补".into()
                } else {
                    t.missing_counterparties.join("、").into()
                },
                active: ui.active_task_name == t.name,
            }
        })
        .collect();
    w.set_task_list(ModelRc::from(task_items.as_slice()));
}

/// 重建三层投影与纯 Rust 场景（仅在数据/任务/筛选/显隐变化时调用，保持所有已固定节点坐标不变）。
fn rebuild_graph_view(w: &Desk, ui: &mut UiState, refit_viewport: bool) {
    let (batch_len, row_count, quarantined_len, cand_len, proj) = {
        let Some(snap) = ui.last_snapshot.as_ref() else {
            return;
        };
        let proj = project_three_tier_with_identity(
            &snap.events,
            ui.active_task_events.as_deref().map(Vec::as_slice),
            &ui.filter,
            &ui.hidden_nodes,
            &snap.identity_ctx,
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
        ui.has_initial_fit = true;
        if (ui.viewport.zoom - prev_zoom).abs() > 1e-3 {
            scene.refresh_for_viewport(&ui.viewport);
        }
    }
    w.set_stats(
        format!(
            "批次 {}  观察 {}  隔离 {}  可见边 {}  候选 {}  人/账/卡 {}/{}/{}",
            batch_len,
            row_count,
            quarantined_len,
            proj.visible_edges.len(),
            cand_len,
            ui.last_snapshot.as_ref().map_or(0, |s| s.principals.len()),
            ui.last_snapshot.as_ref().map_or(0, |s| s.accounts.len()),
            ui.last_snapshot
                .as_ref()
                .map_or(0, |s| s.account_cards.len()),
        )
        .into(),
    );
    w.set_tier_stats(format_tier_stats(&proj, &scene, ui.hidden_nodes.len()).into());
    ui.projection = Some(Rc::new(proj));
    w.set_evidence_pages(0);
    ui.scene = scene;
    ui.zoom_pending = false;
    ui.drag = DragMode::None;
    ui.node_detail_cache.clear();
    paint_viewport(w, ui);
    rebuild_table_rows(w, ui);
    sync_suggestion_bar(w, ui);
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

fn clear_project_ui_state(w: &Desk, ui: &mut UiState, had_prev_snapshot: bool, is_db_switch: bool) {
    w.set_anchor_id("".into());
    if had_prev_snapshot {
        w.set_task_name("".into());
    }
    if is_db_switch {
        w.set_db_key("".into());
    }
    ui.filter = GraphFilter::default();
    w.set_filter_query("".into());
    w.set_filter_date_from("".into());
    w.set_filter_date_to("".into());
    w.set_filter_min_amt("".into());
    w.set_filter_max_amt("".into());
    w.set_blank_card_only(false);
    w.set_fold_by_principal(false);

    ui.prin_is_org = false;
    w.set_prin_is_org(false);
    w.set_prin_name("".into());
    w.set_prin_id_num("".into());
    w.set_prin_extra("".into());
    w.set_prin_basis("".into());
    w.set_acct_bank_input("".into());
    w.set_acct_key_input("".into());
    w.set_acct_master_input("".into());
    w.set_card_no_input("".into());
    w.set_card_valid_from("".into());
    w.set_card_valid_to("".into());
    w.set_identity_revoke_reason("".into());

    w.set_ref_purpose("".into());
    w.set_review_reason("".into());
    w.set_map_owner("".into());
    w.set_map_owner_name("".into());
    w.set_map_owner_cards("".into());
    w.set_map_overrides("".into());

    ui.selected_candidate = 0;
    ui.selected_batch_hash = None;
    ui.checked_catalog_hash = None;
    ui.catalog_entries.clear();
    ui.selected_principal_id = None;
    ui.selected_account_id = None;
    ui.selected_card_id = None;
    ui.hidden_nodes.clear();
    ui.layout_state.clear_all();
    ui.selected = None;
    ui.selected_table_event_id = None;
    ui.drag = DragMode::None;
    ui.detail_pinned = false;
    w.set_detail_pinned(false);
    w.set_detail_identity_badge("".into());
    w.set_detail_ledger_badge("".into());
    ui.node_detail_cache.clear();
    ui.active_task_name.clear();
    ui.active_task_events = None;
    ui.user_adjusted_viewport = false;
    ui.has_initial_fit = false;
}

fn render_snapshot(
    w: &Desk,
    ui: &mut UiState,
    snap: Snapshot,
    task_events: Option<Rc<Vec<Event>>>,
    refit_viewport: bool,
) {
    w.set_is_persistent_db(matches!(snap.mode, DbMode::Persistent(_)));
    if let DbMode::Persistent(ref p) = snap.mode {
        ui.prefs.push_recent_db(&p.to_string_lossy());
        ui.save_prefs();
    }
    w.set_mode_label(
        format!(
            "{} · 项目 {} · 修订 {}",
            snap.mode.label(),
            snap.active_project_id,
            snap.revision
        )
        .into(),
    );
    w.set_project_id(snap.active_project_id.as_str().into());
    ui.last_batch_hash = snap.last_batch_hash.clone();
    ui.last_batch_owner = snap
        .batches
        .last()
        .map(|b| b.owner.clone())
        .unwrap_or_default();
    w.set_has_batch(ui.last_batch_hash.is_some());
    w.set_task_needs_refresh(snap.tasks.iter().any(|t| t.needs_refresh));

    if !ui.active_task_name.is_empty() {
        w.set_task_name(ui.active_task_name.as_str().into());
    } else if w.get_task_name().trim().is_empty() {
        if let Some(first_task) = snap.tasks.first() {
            w.set_task_name(first_task.name.as_str().into());
        }
    }
    let target_task_name = if !ui.active_task_name.is_empty() {
        ui.active_task_name.clone()
    } else {
        w.get_task_name().trim().to_owned()
    };
    if let Some(matched_task) = snap.tasks.iter().find(|t| t.name == target_task_name) {
        let aid = matched_task.anchor.as_deref().unwrap_or("");
        w.set_anchor_id(aid.into());
        w.set_anchor_summary(format_row_anchor_summary(&snap.rows, aid).into());
    } else if w.get_anchor_id().trim().is_empty() {
        if let Some(anchor) = &snap.first_inflow_row_id {
            w.set_anchor_id(anchor.as_str().into());
            w.set_anchor_summary(format_row_anchor_summary(&snap.rows, anchor).into());
        } else {
            w.set_anchor_summary(format_row_anchor_summary(&snap.rows, "").into());
        }
    } else {
        let cur = w.get_anchor_id().to_string();
        w.set_anchor_summary(format_row_anchor_summary(&snap.rows, &cur).into());
    }
    ui.event_index = index_events(&snap);
    ui.last_snapshot = Some(Rc::new(snap));
    ui.active_task_events = task_events;
    sync_management_lists(w, ui);
    rebuild_graph_view(w, ui, refit_viewport);
    sync_candidate_controls(w, ui);
    rebuild_history_entries(w, ui);
    sync_workbench_chrome(w, ui);
}

fn set_detail_panel(w: &Desk, ui: &UiState, title: &str, body: &str, force: bool) {
    if ui.detail_pinned && !force {
        return;
    }
    w.set_evidence_pages(0);
    w.set_detail_title(title.into());
    w.set_detail(body.into());
}

fn apply_response(w: &Desk, ui: &mut UiState, resp: Response) {
    if !ui.guard.accept(&resp) {
        return;
    }
    w.set_busy(false);
    if !matches!(resp.result, Ok(ResponseBody::DiagnosticText { .. })) {
        ui.delete_armed_hash = None;
        w.set_delete_armed(false);
        ui.unlink_armed_hash = None;
        w.set_unlink_armed(false);
    }

    match resp.result {
        Ok(ResponseBody::Updated {
            snapshot,
            mut message,
            review_mode,
            task_events,
            active_task_name,
            run_diff,
            restored_canvas,
            pending_merge_principal_id,
        }) => {
            ui.staged_preview_seq = None;
            ui.staged_import_merge_principal_id = None;
            ui.staged_ref_seq = None;
            ui.staged_mapping_seq = None;
            w.set_preview_ready(false);
            w.set_import_merge_ready(false);
            w.set_ref_preview_ready(false);
            w.set_mapping_ready(false);
            w.set_sheet_label("表 0/0".into());
            ui.pending_merge_principal_id = pending_merge_principal_id.clone();
            w.set_pending_merge_ready(pending_merge_principal_id.is_some());
            let prev_proj = ui
                .last_snapshot
                .as_ref()
                .map(|s| s.active_project_id.clone());
            let had_prev_snapshot = prev_proj.is_some();
            let project_changed = prev_proj.as_deref() != Some(snapshot.active_project_id.as_str());
            let is_switch = resp.is_db_switch || project_changed;
            let prev_task_name = ui.active_task_name.clone();
            if is_switch {
                clear_project_ui_state(w, ui, had_prev_snapshot, resp.is_db_switch);
            }
            let next_task_name = match active_task_name {
                Some(tname) => tname,
                None => {
                    if task_events.is_some() {
                        ui.active_task_name.clone()
                    } else {
                        String::new()
                    }
                }
            };
            let task_changed = !is_switch && next_task_name != prev_task_name;
            ui.active_task_name = next_task_name;
            if task_events.is_some() {
                ui.analysis_mode = 1;
            }

            let mut cleared_for_task_switch = false;
            let has_restored = if let Some(ref canvas) = restored_canvas {
                ui.apply_restored_canvas(canvas);
                true
            } else {
                if task_changed
                    && (!prev_task_name.is_empty() || snapshot.saved_project_canvas.is_some())
                {
                    ui.layout_state.clear_all();
                    ui.hidden_nodes.clear();
                    ui.selected = None;
                    ui.drag = DragMode::None;
                    ui.filter.fold_by_principal = false;
                    ui.user_adjusted_viewport = false;
                    cleared_for_task_switch = true;
                }
                false
            };
            let has_task = task_events.is_some();
            let should_refit = !has_restored
                && (is_switch || cleared_for_task_switch || ui.layout_state.pinned_count() == 0);
            render_snapshot(w, ui, snapshot, task_events.map(Rc::new), should_refit);
            if let Some(diff) = run_diff {
                message = format!("{}\n{message}", diff.format_report());
            }
            if ui.scene.truncation.truncated {
                message.push('\n');
                message.push_str(&ui.scene.truncation.reason);
            }
            let title = if has_task {
                "任务重跑与差异对比"
            } else if review_mode {
                "多候选并列复核"
            } else if pending_merge_principal_id.is_some() {
                "同证件号人工确认"
            } else {
                "操作结果与下一步提示"
            };
            // 若该操作已写入结构化身份留痕，则不在右侧时间线重复刷一条通用回执；其他操作记录简明一行
            let is_identity_logged = message.starts_with("已完成主体")
                || message.starts_with("已完成账户")
                || message.starts_with("已撤销该主体")
                || message.starts_with("已撤销该账户")
                || message.starts_with("已解除该账户")
                || message.starts_with("已撤销该卡");
            if !is_identity_logged {
                let first_line = message.lines().next().unwrap_or("").trim();
                if !first_line.is_empty() {
                    ui.push_receipt(
                        if has_task {
                            "任务运行"
                        } else {
                            "操作回执"
                        },
                        first_line,
                        message.lines().nth(1).unwrap_or(""),
                        if pending_merge_principal_id.is_some() {
                            3
                        } else {
                            0
                        },
                    );
                }
            }
            rebuild_history_entries(w, ui);
            w.set_detail_identity_badge("".into());
            w.set_detail_ledger_badge("".into());
            set_detail_panel(w, ui, title, &message, true);
        }
        Ok(ResponseBody::CanvasSaved { snapshot, message }) => {
            w.set_mode_label(
                format!(
                    "{} · 项目 {} · 修订 {}",
                    snapshot.mode.label(),
                    snapshot.active_project_id,
                    snapshot.revision
                )
                .into(),
            );
            w.set_task_needs_refresh(snapshot.tasks.iter().any(|t| t.needs_refresh));
            ui.event_index = index_events(&snapshot);
            ui.last_snapshot = Some(Rc::new(snapshot));
            sync_candidate_controls(w, ui);
            ui.push_receipt("画布保存", "画布视图已持久化", &message, 0);
            rebuild_history_entries(w, ui);
            set_detail_panel(
                w,
                ui,
                "画布视图已持久化（保持当前任务投影与视口不变）",
                &message,
                true,
            );
        }
        Ok(ResponseBody::ImportPreviewed {
            snapshot,
            preview_seq,
            summary,
            duplicate_in_db,
            same_id_principal,
            message,
        }) => {
            ui.staged_preview_seq = Some(preview_seq);
            ui.staged_import_merge_principal_id =
                same_id_principal.as_ref().map(|(id, _)| id.clone());
            w.set_preview_ready(true);
            w.set_import_merge_ready(same_id_principal.is_some());
            render_snapshot(w, ui, snapshot, ui.active_task_events.clone(), false);
            let dup_tag = if duplicate_in_db {
                "重复批次（确认无新增）"
            } else {
                "尚未写入"
            };
            let title = if let Some((_, pname)) = same_id_principal {
                format!(
                    "开户页同证件命中已有主体「{pname}」· 请人工点「写入并归并」或「写入(拒归并)」"
                )
            } else {
                format!(
                    "导入前预检（本方 {} · 有效 {} / 隔离 {} · {dup_tag}）",
                    summary.owner, summary.row_count, summary.quarantined_count
                )
            };
            set_detail_panel(w, ui, &title, &message, true);
        }
        Ok(ResponseBody::ReferencePreviewed { ref_seq, message }) => {
            ui.staged_ref_seq = Some(ref_seq);
            w.set_ref_preview_ready(true);
            set_detail_panel(
                w,
                ui,
                "历史批次引用预检（尚未写入）· 请核对来源项目、期间与用途",
                &message,
                true,
            );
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
            render_snapshot(w, ui, snapshot, ui.active_task_events.clone(), false);
            let conflict_hint = if has_conflicts {
                "存在列冲突，请在列微调框显式指定后点「刷新」"
            } else {
                "请核对主账号/户名/关联卡号后点「按映射预检」"
            };
            set_detail_panel(
                w,
                ui,
                &format!("银行原始流水引导映射 · {conflict_hint}"),
                &message,
                true,
            );
        }
        Ok(ResponseBody::CatalogLoaded { entries, message }) => {
            ui.staged_preview_seq = None;
            w.set_preview_ready(false);
            ui.catalog_entries = entries;
            if ui.checked_catalog_hash.as_deref().is_none_or(|h| {
                !ui.catalog_entries
                    .iter()
                    .any(|e| e.batch_hash == h && !e.already_in_target_project)
            }) {
                ui.checked_catalog_hash = ui
                    .catalog_entries
                    .iter()
                    .find(|e| !e.already_in_target_project)
                    .map(|e| e.batch_hash.clone());
            }
            sync_management_lists(w, ui);
            set_detail_panel(
                w,
                ui,
                "已按需加载可引用历史批次最小目录（勾选后填用途再点「预检选中引用」）",
                &message,
                true,
            );
        }
        Ok(ResponseBody::DiagnosticText { message }) => {
            ui.staged_preview_seq = None;
            w.set_preview_ready(false);
            set_detail_panel(
                w,
                ui,
                "诊断与回执详情 · 支持 Ctrl+A / Ctrl+C 复制",
                &message,
                true,
            );
        }
        Err(err) => {
            ui.staged_preview_seq = None;
            w.set_preview_ready(false);
            ui.push_receipt("操作拦截", "拦截或全批暂缓", &err, 3);
            rebuild_history_entries(w, ui);
            set_detail_panel(w, ui, "操作拦截或全批暂缓（未发生非法写入）", &err, true);
        }
    }
}

fn handle_canvas_resized(w: &Desk, ui: &mut UiState, new_w: i32, new_h: i32) {
    let cw = new_w.max(200);
    let ch = new_h.max(120);
    if ui.viewport.width == cw && ui.viewport.height == ch {
        return;
    }
    ui.viewport.width = cw;
    ui.viewport.height = ch;
    if !ui.scene.nodes.is_empty() {
        if !ui.user_adjusted_viewport {
            ui.viewport.fit_scene(&ui.scene);
            ui.scene.refresh_for_viewport(&ui.viewport);
            ui.viewport.fit_scene(&ui.scene);
            ui.scene.refresh_for_viewport(&ui.viewport);
            ui.has_initial_fit = true;
        } else {
            ui.scene.refresh_for_viewport(&ui.viewport);
        }
        paint_viewport(w, ui);
    }
}

fn handle_splitter_drag(w: &Desk, ui: &mut UiState, kind: &str, mx: f32, my: f32) {
    // 分隔线拖动严格与画布拖动隔离，绝不触发任何节点移动或画布平移
    let is_lr = ui.split_mode == 1;
    let cur = if is_lr { mx } else { my };
    match kind {
        "down" => {
            ui.splitter_drag = SplitterDragState {
                active: true,
                start_pos: cur,
                start_ratio: ui.split_ratio,
            };
        }
        "move" => {
            if !ui.splitter_drag.active {
                return;
            }
            let total_px = if is_lr {
                (w.get_current_graph_w().max(320) as f32 / ui.split_ratio.max(0.25)).max(520.0)
            } else {
                (w.get_current_graph_h().max(180) as f32 / ui.split_ratio.max(0.25)).max(440.0)
            };
            let delta_ratio = (cur - ui.splitter_drag.start_pos) / total_px;
            ui.split_ratio = (ui.splitter_drag.start_ratio + delta_ratio).clamp(0.25, 0.75);
            w.set_split_ratio(ui.split_ratio);
        }
        "up" => {
            if ui.splitter_drag.active {
                ui.splitter_drag.active = false;
                ui.save_prefs();
            }
        }
        _ => {}
    }
}

fn handle_splitter_reset(w: &Desk, ui: &mut UiState) {
    ui.split_ratio = 0.54;
    w.set_split_ratio(ui.split_ratio);
    ui.save_prefs();
}

fn handle_col_resize(w: &Desk, ui: &mut UiState, col_idx: i32, delta_px: f32) {
    if !(0..7).contains(&col_idx) || delta_px.abs() < 0.5 {
        return;
    }
    let idx = col_idx as usize;
    let next = (ui.col_widths[idx] as f32 + delta_px).round() as i32;
    ui.col_widths[idx] = next.clamp(56, 420);
    sync_workbench_chrome(w, ui);
    ui.save_prefs();
}

fn handle_select_table_row(w: &Desk, ui: &mut UiState, event_id: &str) {
    ui.selected_table_event_id = Some(event_id.to_owned());
    w.set_selected_event(event_id.into());

    let Some(snap) = ui.last_snapshot.clone() else {
        return;
    };
    if let Some(rest) = event_id.strip_prefix("cand:") {
        if let Ok(idx) = rest.parse::<usize>() {
            ui.selected_candidate = idx.min(snap.candidates.len().saturating_sub(1));
            sync_candidate_controls(w, ui);
            let txt = snap.format_candidate_panel(ui.selected_candidate);
            set_detail_panel(
                w,
                ui,
                "待核候选详情 · 可在左栏「待核与隔离」处置",
                &txt,
                false,
            );
        }
        return;
    }
    let Some(ev) = ui
        .event_index
        .get(event_id)
        .and_then(|i| snap.events.get(*i))
    else {
        return;
    };
    let edge_key = ui
        .projection
        .as_ref()
        .and_then(|p| p.event_edges.get(event_id));
    ui.selected = edge_key
        .filter(|(src, dst)| ui.scene.edge_by_key(src, dst).is_some())
        .map(|(src, dst)| HitTarget::EdgeLine {
            src: src.clone(),
            dst: dst.clone(),
        });
    paint_overlay(w, ui, None);
    w.set_anchor_id(ev.row.id.as_str().into());
    w.set_anchor_summary(
        format_row_anchor_summary(std::slice::from_ref(&ev.row), &ev.row.id).into(),
    );
    let mut detail = format!(
        "交易时间：{}\n付款方：{}  →  收款方：{}\n发生额：{} 元（{}）\n状态：{}\n观察行数：{}\n\n原始证据行：\n",
        ev.row.stamp,
        ev.row.src,
        ev.row.dst,
        yuan(ev.row.amount.into()),
        ev.row.currency,
        if ev.pending { "待核复核" } else if ev.refs.len() > 1 { "双边已核" } else { "单方观察" },
        ev.refs.len()
    );
    for (i, r) in ev.refs.iter().enumerate() {
        detail.push_str(&format!(
            "  {}. [本方 {}] {} | 金额 {} 元 | 余额 {} | 来源：{}\n     摘要：{}\n",
            i + 1,
            r.owner,
            r.stamp,
            yuan(r.amount.into()),
            r.after
                .map(|b| yuan(b.into()))
                .unwrap_or_else(|| "无".into()),
            r.evidence,
            if r.meta.summary.is_empty() {
                r.note.as_str()
            } else {
                r.meta.summary.as_str()
            }
        ));
    }
    if let Some(edge) = ui
        .projection
        .as_ref()
        .and_then(|p| p.visible_edges.get(edge_key?))
    {
        detail.push_str(&format!(
            "\n同向汇总：{} 笔，{} 元。点击画布连线可逐页核对。",
            edge.count(),
            yuan(edge.amount())
        ));
    }
    set_detail_panel(
        w,
        ui,
        &format!(
            "流水事件查证 · {} → {} ({} 元)",
            ev.row.src,
            ev.row.dst,
            yuan(ev.row.amount.into())
        ),
        &detail,
        false,
    );
}

fn handle_canvas_pointer(w: &Desk, ui: &mut UiState, kind: &str, sx: f32, sy: f32) {
    match kind {
        "down" => {
            settle_zoom(w, ui);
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
                    paint_overlay(w, ui, None);
                }
                Some(target @ HitTarget::EdgeLabel { .. })
                | Some(target @ HitTarget::EdgeLine { .. }) => {
                    ui.selected = Some(target.clone());
                    ui.drag = DragMode::ClickEdge { target };
                    paint_overlay(w, ui, None);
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
                        *ui.static_lines.borrow_mut() = None;
                    }
                    let (cur_wx, cur_wy) = ui.viewport.screen_to_world(sx, sy);
                    let desired_wx = cur_wx + off_x;
                    let desired_wy = cur_wy + off_y;
                    ui.scene.preview_move(
                        &node_id,
                        desired_wx,
                        desired_wy,
                        &mut ui.layout_state,
                        &ui.viewport,
                    );
                    ui.node_detail_cache.remove(&node_id);
                    paint_overlay(w, ui, Some(&node_id));
                }
            }
            DragMode::Pan { last_sx, last_sy } => {
                let dx = sx - *last_sx;
                let dy = sy - *last_sy;
                *last_sx = sx;
                *last_sy = sy;
                if dx.abs() > 0.1 || dy.abs() > 0.1 {
                    ui.viewport.pan_by(dx, dy);
                    ui.user_adjusted_viewport = true;
                    paint_viewport(w, ui);
                }
            }
            _ => {}
        },
        "up" => {
            let drag = std::mem::replace(&mut ui.drag, DragMode::None);
            match drag {
                DragMode::Node { id, moved, .. } => {
                    if moved {
                        ui.scene.reroute_geometry(&ui.viewport);
                        paint_viewport(w, ui);
                    }
                    if ui.scene.node_by_id(&id).is_some() {
                        let own = ui.scene.node_by_id(&id).is_some_and(|n| n.has_own_ledger);
                        if !ui.detail_pinned {
                            w.set_detail_ledger_badge(
                                if own {
                                    "已取本方账簿"
                                } else {
                                    "本方账簿缺失"
                                }
                                .into(),
                            );
                            w.set_detail_ledger_missing(!own);
                            let verified_label = ui.last_snapshot.as_ref().and_then(|s| {
                                if id.starts_with("@principal:") {
                                    ui.projection
                                        .as_ref()
                                        .map(|p| format!("已核实主体：{}", p.label(&id)))
                                } else {
                                    s.accounts
                                        .iter()
                                        .find(|a| {
                                            a.ledger_key == id
                                                || a.master_account.as_deref() == Some(id.as_str())
                                        })
                                        .filter(|a| a.identity_status == "verified")
                                        .and_then(|a| {
                                            let pid = a.principal_id.as_deref()?;
                                            let p = s.principals.iter().find(|p| p.id == pid)?;
                                            Some(format!("已核实主体：{}", p.name))
                                        })
                                }
                            });
                            if let Some(vl) = verified_label {
                                w.set_detail_identity_badge(vl.into());
                                w.set_detail_identity_verified(true);
                            } else {
                                w.set_detail_identity_badge("对手账户·身份待核".into());
                                w.set_detail_identity_verified(false);
                            }
                        }
                        let suffix = if moved {
                            "（已固定坐标，可点「解固」或「撤销移动」）"
                        } else {
                            ""
                        };
                        let title = format!(
                            "节点收支查证 · {}{suffix}",
                            ui.scene.node_by_id(&id).map_or("账户", |n| &n.label)
                        );
                        show_node_page(w, ui, &id, 0, &title, false);
                    }
                }
                DragMode::ClickEdge { target } => {
                    if let HitTarget::EdgeLabel { src, dst } | HitTarget::EdgeLine { src, dst } =
                        &target
                    {
                        show_edge_page(w, ui, src, dst, 0, false);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

fn settle_zoom(w: &Desk, ui: &mut UiState) {
    if std::mem::take(&mut ui.zoom_pending) {
        ui.scene.refresh_for_viewport(&ui.viewport);
        paint_viewport(w, ui);
    }
}

fn handle_canvas_scroll(w: &Desk, ui: &mut UiState, delta_y: f32, sx: f32, sy: f32) {
    if delta_y.abs() < 0.01 || !matches!(ui.drag, DragMode::None) {
        return;
    }
    let factor = if delta_y > 0.0 { 1.12 } else { 1.0 / 1.12 };
    ui.viewport.zoom_at(factor, sx, sy);
    ui.user_adjusted_viewport = true;
    ui.zoom_pending = true;
    paint_viewport(w, ui);
}

fn pick_native_file(title: &str) -> Result<Option<PathBuf>, String> {
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "POSIX path of (choose file with prompt \"{}\")",
            title.replace('"', "\\\"")
        );
        let out = std::process::Command::new("osascript")
            .args(["-e", &script])
            .output()
            .map_err(|e| format!("无法调用系统文件选择器：{e}"))?;
        if !out.status.success() {
            return Ok(None);
        }
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if s.is_empty() {
            Ok(None)
        } else {
            Ok(Some(PathBuf::from(s)))
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Ok(out) = std::process::Command::new("zenity")
            .args(["--file-selection", "--title", title])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !s.is_empty() {
                    return Ok(Some(PathBuf::from(s)));
                }
            }
            return Ok(None);
        }
        if let Ok(out) = std::process::Command::new("kdialog")
            .args(["--getopenfilename", ".", "--title", title])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !s.is_empty() {
                    return Ok(Some(PathBuf::from(s)));
                }
            }
            return Ok(None);
        }
        Err(
            "当前环境未检测到图形文件选择对话框（zenity/kdialog），请直接在路径框输入文件路径。"
                .into(),
        )
    }
}

fn apply_layout_mode(w: &Desk, ui: &mut UiState, mode: i32) {
    ui.nav_page = 0;
    if mode == 0 || mode == 1 {
        ui.last_split_mode = mode;
        if mode == 1 && ui.left_nav_mode == 0 {
            // 左右分栏自动将左栏收为图标条，优先保证画布和流水表关键列可读
            ui.left_nav_mode = 1;
        }
        ui.canvas_maximized = false;
    } else if mode == 2 {
        ui.canvas_maximized = true;
    } else if mode == 3 {
        ui.canvas_maximized = false;
    }
    ui.split_mode = mode;
    sync_workbench_chrome(w, ui);
    ui.save_prefs();
}

fn handle_item_action(w: &Desk, ui: &mut UiState, worker: &WorkerHandle, kind: &str, key: &str) {
    match kind {
        "select_recent_db" => {
            w.set_db_path(key.into());
            set_detail_panel(
                w,
                ui,
                "已选中最近工作库（口令未保存，请手动输入口令后点「解锁打开」）",
                &format!(
                    "工作库路径：{key}\n出于安全规范，软件绝不保存库口令，请手动输入口令解锁。"
                ),
                true,
            );
        }
        "switch_project" => {
            w.set_project_id(key.into());
            send_cmd(
                w,
                ui,
                worker,
                Command::SwitchProject {
                    project_id: key.to_owned(),
                },
                true,
            );
        }
        "select_batch" => {
            ui.selected_batch_hash = Some(key.to_owned());
            ui.unlink_armed_hash = None;
            ui.delete_armed_hash = None;
            w.set_unlink_armed(false);
            w.set_delete_armed(false);
            sync_management_lists(w, ui);
        }
        "batch_detail" => {
            ui.selected_batch_hash = Some(key.to_owned());
            sync_management_lists(w, ui);
            if let Some(b) = ui
                .last_snapshot
                .as_ref()
                .and_then(|s| s.batches.iter().find(|x| x.hash == key))
                .cloned()
            {
                let info = format!(
                    "批次技术来源详情\n本方账簿：{}\n工作表：{}\n观察行数：{}\n原始来源项目：{}\n取得时间：{}\n映射版本：{}\n规则版本：{}\n规则摘要：{}\n余额校验：{}\n解析批次摘要：{}\n原件文件摘要：{}",
                    b.owner,
                    b.sheet_name,
                    b.row_count,
                    b.origin_project_id,
                    b.acquired_at,
                    b.mapping_version,
                    b.rules_version,
                    b.rules_digest,
                    b.reconciled_summary,
                    b.hash,
                    b.source_hash
                );
                set_detail_panel(w, ui, &format!("批次来源详情 · {}", b.owner), &info, true);
            }
        }
        "toggle_catalog_batch" => {
            if ui.checked_catalog_hash.as_deref() == Some(key) {
                ui.checked_catalog_hash = None;
            } else {
                ui.checked_catalog_hash = Some(key.to_owned());
            }
            sync_management_lists(w, ui);
        }
        "select_principal" => {
            ui.selected_principal_id = Some(key.to_owned());
            sync_management_lists(w, ui);
        }
        "select_account" => {
            ui.selected_account_id = Some(key.to_owned());
            sync_management_lists(w, ui);
        }
        "select_card" => {
            ui.selected_card_id = Some(key.to_owned());
            sync_management_lists(w, ui);
        }
        "clue_fill_account" => {
            if let Some(snap) = ui.last_snapshot.as_ref() {
                let clues = resolve_counterparty_clues_from_events(
                    &snap.events,
                    &snap.rows,
                    &snap.identity_ctx,
                );
                if let Some(cl) = clues.into_iter().find(|c| c.clue_key == key) {
                    w.set_acct_key_input(cl.account_no.as_str().into());
                    w.set_acct_bank_input(cl.bank_name.as_str().into());
                    if !cl.account_name.is_empty() && !cl.account_name.contains('/') {
                        w.set_prin_name(cl.account_name.as_str().into());
                    }
                    let mut info = format!(
                        "【对手账户线索与原始依据】\n账号/卡号：{}\n户名：{}\n开户行：{}\n往来方向：{}\n本方关联：{}\n确定统计：{} 笔 {} 元（本方付 {} 笔 {} 元 / 本方收 {} 笔 {} 元）\n待核单列：{} 笔 {} 元\n期间：{} ~ {}\n身份状态：{}\n流水覆盖：{}\n\n关联原始观察行：\n",
                        cl.account_no,
                        cl.account_name,
                        cl.bank_name,
                        cl.direction_label(),
                        cl.party_summary(),
                        cl.tx_count,
                        yuan(cl.total_amount),
                        cl.our_out_tx_count,
                        yuan(cl.our_out_amount),
                        cl.our_in_tx_count,
                        yuan(cl.our_in_amount),
                        cl.pending_tx_count,
                        yuan(cl.pending_amount),
                        cl.first_date,
                        cl.last_date,
                        if cl.identity_verified { "已核实主体" } else { "对手账户·身份待核" },
                        if cl.has_own_ledger { "已取本方流水" } else { "本方流水缺失" }
                    );
                    for oid in &cl.obs_ids {
                        if let Some(r) = snap.rows.iter().find(|r| &r.id == oid) {
                            info.push_str(&format!(
                                "  - {} | {} → {} | {} 元 | 来源：{}\n",
                                r.stamp,
                                r.src,
                                r.dst,
                                yuan(r.amount.into()),
                                r.evidence
                            ));
                        }
                    }
                    w.set_detail_identity_badge(
                        if cl.identity_verified {
                            format!(
                                "已核实主体：{}",
                                cl.principal_name.as_deref().unwrap_or("已核")
                            )
                        } else {
                            "对手账户·身份待核".into()
                        }
                        .into(),
                    );
                    w.set_detail_identity_verified(cl.identity_verified);
                    w.set_detail_ledger_badge(
                        if cl.has_own_ledger {
                            "已取本方流水"
                        } else {
                            "本方流水缺失"
                        }
                        .into(),
                    );
                    w.set_detail_ledger_missing(!cl.has_own_ledger);
                    set_detail_panel(
                        w,
                        ui,
                        &format!("对手账户线索 · {}", cl.account_no),
                        &info,
                        true,
                    );
                }
            }
        }
        "task_impact_named" => {
            w.set_task_name(key.into());
            send_cmd(
                w,
                ui,
                worker,
                Command::CheckTaskImpact {
                    name: key.to_owned(),
                },
                true,
            );
        }
        "task_run_named" => {
            w.set_task_name(key.into());
            ui.nav_page = 0;
            ui.analysis_mode = 1;
            sync_workbench_chrome(w, ui);
            send_cmd(
                w,
                ui,
                worker,
                Command::RunTask {
                    name: key.to_owned(),
                },
                true,
            );
        }
        _ => {}
    }
}

fn dispatch_action(w: &Desk, ui: &mut UiState, worker: &WorkerHandle, action: &str) {
    // ==================== P4.5 工作台布局、导航、全屏与表格交互 ====================
    match action {
        "evidence_prev" | "evidence_next" => {
            let page = w.get_evidence_page() + if action == "evidence_next" { 1 } else { -1 };
            if page >= 0 && page < w.get_evidence_pages() {
                if w.get_evidence_to().is_empty() {
                    show_node_page(
                        w,
                        ui,
                        &w.get_evidence_from(),
                        page as usize,
                        &w.get_detail_title(),
                        true,
                    );
                    return;
                }
                show_edge_page(
                    w,
                    ui,
                    &w.get_evidence_from(),
                    &w.get_evidence_to(),
                    page as usize,
                    true,
                );
            }
            return;
        }
        "cycle_left_nav" => {
            ui.left_nav_mode = (ui.left_nav_mode + 1) % 3;
            sync_workbench_chrome(w, ui);
            ui.save_prefs();
            return;
        }
        "toggle_right_drawer" => {
            ui.right_drawer_open = !ui.right_drawer_open;
            sync_workbench_chrome(w, ui);
            ui.save_prefs();
            return;
        }
        "drawer_detail" => {
            ui.right_drawer_tab = 0;
            ui.right_drawer_open = true;
            sync_workbench_chrome(w, ui);
            return;
        }
        "drawer_history" => {
            ui.right_drawer_tab = 1;
            ui.right_drawer_open = true;
            rebuild_history_entries(w, ui);
            sync_workbench_chrome(w, ui);
            return;
        }
        "toggle_detail_pin" => {
            ui.detail_pinned = !ui.detail_pinned;
            w.set_detail_pinned(ui.detail_pinned);
            return;
        }
        "toggle_filter_bar" => {
            ui.filter_bar_open = !ui.filter_bar_open;
            w.set_filter_bar_open(ui.filter_bar_open);
            return;
        }
        "toggle_hide_suggestion" => {
            ui.hide_suggestion_in_fullscreen = !ui.hide_suggestion_in_fullscreen;
            w.set_hide_suggestion_in_fullscreen(ui.hide_suggestion_in_fullscreen);
            return;
        }
        "mode_interaction" => {
            ui.nav_page = 0;
            ui.analysis_mode = 0;
            sync_workbench_chrome(w, ui);
            paint_viewport(w, ui);
            return;
        }
        "mode_tracing" => {
            ui.nav_page = 0;
            ui.analysis_mode = 1;
            sync_workbench_chrome(w, ui);
            paint_viewport(w, ui);
            return;
        }
        "back_to_analysis" => {
            // 返回分析工作台：严格保留原选中的节点/边/表格行、固定点、视口缩放平移、筛选与分栏比例！
            ui.nav_page = 0;
            sync_workbench_chrome(w, ui);
            paint_viewport(w, ui);
            return;
        }
        "nav_projects" => {
            ui.nav_page = 1;
            sync_workbench_chrome(w, ui);
            return;
        }
        "nav_ledgers" => {
            ui.nav_page = 2;
            sync_workbench_chrome(w, ui);
            return;
        }
        "nav_personnel" => {
            ui.nav_page = 3;
            sync_workbench_chrome(w, ui);
            return;
        }
        "nav_review" => {
            ui.nav_page = 4;
            sync_workbench_chrome(w, ui);
            return;
        }
        "nav_tasks" => {
            ui.nav_page = 5;
            sync_workbench_chrome(w, ui);
            return;
        }
        "layout_tb" => {
            apply_layout_mode(w, ui, 0);
            return;
        }
        "layout_lr" => {
            apply_layout_mode(w, ui, 1);
            return;
        }
        "layout_canvas_full" => {
            apply_layout_mode(w, ui, 2);
            return;
        }
        "layout_table_full" => {
            apply_layout_mode(w, ui, 3);
            return;
        }
        "layout_restore" => {
            let back = if ui.last_split_mode == 1 { 1 } else { 0 };
            ui.split_mode = back;
            ui.canvas_maximized = false;
            ui.hide_suggestion_in_fullscreen = false;
            if let Some(prev_nav) = ui.pre_fullscreen_nav_mode.take() {
                ui.left_nav_mode = prev_nav;
            }
            if let Some(prev_right) = ui.pre_fullscreen_right_open.take() {
                ui.right_drawer_open = prev_right;
            }
            sync_workbench_chrome(w, ui);
            return;
        }
        "window_fullscreen_toggle" => {
            if !ui.window_fullscreen {
                ui.pre_fullscreen_nav_mode = Some(ui.left_nav_mode);
                ui.pre_fullscreen_right_open = Some(ui.right_drawer_open);
                ui.pre_fullscreen_split_mode = Some(ui.split_mode);
                ui.window_fullscreen = true;
                ui.left_nav_mode = 2;
                ui.right_drawer_open = false;
                w.window().set_fullscreen(true);
            } else {
                ui.window_fullscreen = false;
                w.window().set_fullscreen(false);
                if let Some(prev_nav) = ui.pre_fullscreen_nav_mode.take() {
                    ui.left_nav_mode = prev_nav;
                }
                if let Some(prev_right) = ui.pre_fullscreen_right_open.take() {
                    ui.right_drawer_open = prev_right;
                }
                if let Some(prev_split) = ui.pre_fullscreen_split_mode.take() {
                    ui.split_mode = prev_split;
                    ui.canvas_maximized = prev_split == 2;
                }
            }
            sync_workbench_chrome(w, ui);
            return;
        }
        "escape_restore" => {
            if ui.window_fullscreen {
                ui.window_fullscreen = false;
                w.window().set_fullscreen(false);
                if let Some(prev_nav) = ui.pre_fullscreen_nav_mode.take() {
                    ui.left_nav_mode = prev_nav;
                }
                if let Some(prev_right) = ui.pre_fullscreen_right_open.take() {
                    ui.right_drawer_open = prev_right;
                }
                if let Some(prev_split) = ui.pre_fullscreen_split_mode.take() {
                    ui.split_mode = prev_split;
                    ui.canvas_maximized = prev_split == 2;
                }
                sync_workbench_chrome(w, ui);
                return;
            }
            if ui.split_mode == 2 || ui.split_mode == 3 {
                let back = if ui.last_split_mode == 1 { 1 } else { 0 };
                ui.split_mode = back;
                ui.canvas_maximized = false;
                ui.hide_suggestion_in_fullscreen = false;
                sync_workbench_chrome(w, ui);
                return;
            }
            return;
        }
        "tab_all" => {
            ui.table_tab = 0;
            w.set_table_scroll_y(0.0);
            w.set_table_tab(0);
            rebuild_table_rows(w, ui);
            return;
        }
        "tab_filtered" => {
            ui.table_tab = 1;
            w.set_table_scroll_y(0.0);
            w.set_table_tab(1);
            rebuild_table_rows(w, ui);
            return;
        }
        "tab_task" => {
            ui.table_tab = 2;
            w.set_table_scroll_y(0.0);
            w.set_table_tab(2);
            rebuild_table_rows(w, ui);
            return;
        }
        "tab_candidates" => {
            ui.table_tab = 3;
            w.set_table_scroll_y(0.0);
            w.set_table_tab(3);
            rebuild_table_rows(w, ui);
            return;
        }
        "table_font_inc" => {
            ui.table_font_size = (ui.table_font_size + 1).clamp(10, 18);
            w.set_table_font_size(ui.table_font_size);
            ui.save_prefs();
            return;
        }
        "table_font_dec" => {
            ui.table_font_size = (ui.table_font_size - 1).clamp(10, 18);
            w.set_table_font_size(ui.table_font_size);
            ui.save_prefs();
            return;
        }
        "table_reset_cols" => {
            ui.col_widths = DEFAULT_COL_WIDTHS;
            sync_workbench_chrome(w, ui);
            ui.save_prefs();
            return;
        }
        "suggestion_open" => {
            if let Some(snap) = ui.last_snapshot.as_ref() {
                if !snap.candidates.is_empty() {
                    ui.nav_page = 4;
                    ui.right_drawer_open = true;
                    ui.right_drawer_tab = 0;
                    sync_workbench_chrome(w, ui);
                    send_cmd(w, ui, worker, Command::ReviewCandidates, true);
                    return;
                }
                if !snap.quarantined.is_empty() {
                    ui.nav_page = 4;
                    ui.right_drawer_open = true;
                    ui.right_drawer_tab = 0;
                    sync_workbench_chrome(w, ui);
                    send_cmd(w, ui, worker, Command::ShowQuarantine, true);
                    return;
                }
                if snap.tasks.iter().any(|t| t.needs_refresh) {
                    ui.nav_page = 5;
                    sync_workbench_chrome(w, ui);
                    return;
                }
            }
            ui.right_drawer_open = true;
            ui.right_drawer_tab = 0;
            sync_workbench_chrome(w, ui);
            return;
        }
        "pick_db_file" => {
            match pick_native_file("选择或定位加密工作库 (.db)") {
                Ok(Some(p)) => w.set_db_path(p.to_string_lossy().as_ref().into()),
                Ok(None) => {}
                Err(msg) => set_detail_panel(w, ui, "文件选择提示", &msg, true),
            }
            return;
        }
        "pick_source_file" => {
            match pick_native_file("选择银行流水文件 (.xlsx / .xls / .csv)") {
                Ok(Some(p)) => w.set_source(p.to_string_lossy().as_ref().into()),
                Ok(None) => {}
                Err(msg) => set_detail_panel(w, ui, "文件选择提示", &msg, true),
            }
            return;
        }
        _ => {}
    }

    // ==================== 原有 P0 - P4 全部业务动作（完整保留兼容） ====================
    if action == "probe" {
        ui.delete_armed_hash = None;
        w.set_delete_armed(false);
        let scale = w.window().scale_factor();
        set_detail_panel(
            w,
            ui,
            "P0 环境诊断报告 · 支持 Ctrl+A / Ctrl+C 复制",
            &probe::environment_report(&ui.backend, &ui.font_info, Some(scale)),
            true,
        );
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
                    set_detail_panel(
                        w,
                        ui,
                        "筛选条件错误（已保留原画布）",
                        &format!("最小金额「{min_txt}」无效，请输入非负十进制元（如 100000.00）。"),
                        true,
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
                    set_detail_panel(
                        w,
                        ui,
                        "筛选条件错误（已保留原画布）",
                        &format!("最大金额「{max_txt}」无效，请输入非负十进制元（如 500000.00）。"),
                        true,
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
            card_filter: ui.filter.card_filter.clone(),
            fold_by_principal: ui.filter.fold_by_principal,
        };
        if let Err(err) = cand_filter.validate() {
            set_detail_panel(
                w,
                ui,
                "筛选条件错误（已保留原画布）",
                &format!("{err}\n当前画布与筛选状态保持不变。"),
                true,
            );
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
            set_detail_panel(w, ui, "组合筛选结果（保留匹配理由）", &msg, true);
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
        let msg = ui
            .projection
            .as_ref()
            .map(|p| format_tier_stats(p, &ui.scene, ui.hidden_nodes.len()))
            .unwrap_or_default();
        set_detail_panel(w, ui, "已清空筛选条件", &msg, true);
        return;
    }
    if action == "hide_node" {
        if let Some(HitTarget::Node { id }) = ui.selected.clone() {
            let id_label = ui
                .scene
                .node_by_id(&id)
                .map(|n| n.label.clone())
                .unwrap_or_default();
            ui.hidden_nodes.insert(id.clone());
            ui.selected = None;
            rebuild_graph_view(w, ui, false);
            let stats = ui
                .projection
                .as_ref()
                .map(|p| format_tier_stats(p, &ui.scene, ui.hidden_nodes.len()))
                .unwrap_or_default();
            set_detail_panel(
                w,
                ui,
                &format!("已在画布隐藏节点 {id_label}（不影响全项目与任务输入）"),
                &format!(
                    "已隐藏节点：{id_label}（仅从画布可见视图移除，绝不修改全项目统计、任务输入或账簿取得状态）。\n{stats}"
                ),
                true,
            );
        }
        return;
    }
    if action == "show_all_nodes" {
        ui.hidden_nodes.clear();
        rebuild_graph_view(w, ui, ui.layout_state.pinned_count() == 0);
        let stats = ui
            .projection
            .as_ref()
            .map(|p| format_tier_stats(p, &ui.scene, 0))
            .unwrap_or_default();
        set_detail_panel(w, ui, "已恢复全部隐藏节点", &stats, true);
        return;
    }
    if action == "zoom_in" {
        let cw = ui.viewport.width as f32;
        let ch = ui.viewport.height as f32;
        ui.viewport.zoom_at(1.25, cw * 0.5, ch * 0.5);
        ui.user_adjusted_viewport = true;
        ui.scene.refresh_for_viewport(&ui.viewport);
        paint_viewport(w, ui);
        return;
    }
    if action == "zoom_out" {
        let cw = ui.viewport.width as f32;
        let ch = ui.viewport.height as f32;
        ui.viewport.zoom_at(0.8, cw * 0.5, ch * 0.5);
        ui.user_adjusted_viewport = true;
        ui.scene.refresh_for_viewport(&ui.viewport);
        paint_viewport(w, ui);
        return;
    }
    if action == "zoom_reset" || action == "canvas_fit" {
        ui.viewport.fit_scene(&ui.scene);
        ui.scene.refresh_for_viewport(&ui.viewport);
        ui.viewport.fit_scene(&ui.scene);
        ui.scene.refresh_for_viewport(&ui.viewport);
        ui.user_adjusted_viewport = false;
        ui.has_initial_fit = true;
        paint_viewport(w, ui);
        return;
    }
    if action == "unpin_node" {
        if let Some(HitTarget::Node { id }) = ui.selected.clone() {
            if ui.scene.unpin_single_node(&id, &mut ui.layout_state) {
                ui.node_detail_cache.remove(&id);
                let title = format!(
                    "已单点解除固定：{}（其他固定点保持不变，可撤销）",
                    ui.scene.node_by_id(&id).map_or("账户", |n| &n.label)
                );
                show_node_page(w, ui, &id, 0, &title, true);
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
            set_detail_panel(
                w,
                ui,
                "已解除全部固定节点并恢复自动布局（可点「撤销移动」恢复）",
                &w.get_detail(),
                true,
            );
        }
        return;
    }
    if action == "undo_move" {
        if ui.scene.apply_undo(&mut ui.layout_state, &ui.viewport) {
            ui.node_detail_cache.clear();
            paint_viewport(w, ui);
            set_detail_panel(
                w,
                ui,
                "已撤销最近一次节点移动/解固/整理布局",
                &w.get_detail(),
                true,
            );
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
            let title = if all_pinned {
                "已整理连线与标签布局（全部节点均固定，坐标未动）"
            } else {
                "已主动整理布局（已固定节点保持原位，未固定节点按层级整理，可撤销）"
            };
            set_detail_panel(w, ui, title, &w.get_detail(), true);
        }
        return;
    }
    if action == "toggle_canvas_max" {
        ui.canvas_maximized = !ui.canvas_maximized;
        ui.split_mode = if ui.canvas_maximized {
            2
        } else {
            ui.last_split_mode
        };
        ui.viewport.height = if ui.canvas_maximized {
            CANVAS_H_MAX
        } else {
            CANVAS_H
        };
        ui.viewport.fit_scene(&ui.scene);
        ui.scene.refresh_for_viewport(&ui.viewport);
        sync_workbench_chrome(w, ui);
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
                set_detail_panel(
                    w,
                    ui,
                    "多候选并列复核 · 选任意候选填理由后点「确认同一笔」「标为不同笔」或「撤销复核」",
                    &snap.format_candidate_panel(ui.selected_candidate),
                    true,
                );
            }
        }
        return;
    }
    if action == "toggle_blank_card" {
        ui.filter.card_filter = if ui.filter.card_filter == CardFilter::BlankCardOnly {
            CardFilter::All
        } else {
            CardFilter::BlankCardOnly
        };
        ui.selected = None;
        rebuild_graph_view(w, ui, ui.layout_state.pinned_count() == 0);
        let title = if ui.filter.card_filter == CardFilter::BlankCardOnly {
            "空卡号/无卡账户级流水单筛：已开启（避免结息/计息等账户级流水漏看）"
        } else {
            "空卡号单筛：已关闭（显示全部卡号与无卡流水）"
        };
        let stats = ui
            .projection
            .as_ref()
            .map(|p| format_tier_stats(p, &ui.scene, ui.hidden_nodes.len()))
            .unwrap_or_default();
        set_detail_panel(w, ui, title, &stats, true);
        return;
    }
    if action == "toggle_fold_principal" {
        ui.filter.fold_by_principal = !ui.filter.fold_by_principal;
        ui.selected = None;
        rebuild_graph_view(w, ui, true);
        let title = if ui.filter.fold_by_principal {
            "按已核实主体折叠视图：已开启（仅改变视图，绝不修改任何原行观察）"
        } else {
            "按已核实主体折叠视图：已关闭（恢复独立账户视图）"
        };
        let stats = ui
            .projection
            .as_ref()
            .map(|p| format_tier_stats(p, &ui.scene, ui.hidden_nodes.len()))
            .unwrap_or_default();
        set_detail_panel(w, ui, title, &stats, true);
        return;
    }
    if action == "toggle_prin_kind" {
        ui.prin_is_org = !ui.prin_is_org;
        w.set_prin_is_org(ui.prin_is_org);
        w.set_prin_id_type(if ui.prin_is_org {
            "统一社会信用代码".into()
        } else {
            "身份证".into()
        });
        return;
    }
    if action == "project_list" {
        send_cmd(w, ui, worker, Command::ListReferenceCatalog, true);
        return;
    }
    if action == "unlink_last" || action == "unlink_selected" {
        let hash_opt = if action == "unlink_selected" {
            ui.selected_batch_hash
                .clone()
                .or_else(|| ui.last_batch_hash.clone())
        } else {
            ui.last_batch_hash.clone()
        };
        let Some(hash) = hash_opt else {
            set_detail_panel(w, ui, "提示", "当前项目没有已引用的批次可解除。", true);
            return;
        };
        if ui.unlink_armed_hash.as_deref() != Some(hash.as_str()) {
            ui.unlink_armed_hash = Some(hash.clone());
            w.set_unlink_armed(true);
            send_cmd(
                w,
                ui,
                worker,
                Command::PreviewUnlinkBatch { batch_hash: hash },
                true,
            );
            return;
        }
        ui.unlink_armed_hash = None;
        w.set_unlink_armed(false);
        send_cmd(
            w,
            ui,
            worker,
            Command::UnlinkBatch { batch_hash: hash },
            true,
        );
        return;
    }
    if action == "delete_last" || action == "delete_selected" {
        let hash_opt = if action == "delete_selected" {
            ui.selected_batch_hash
                .clone()
                .or_else(|| ui.last_batch_hash.clone())
        } else {
            ui.last_batch_hash.clone()
        };
        let Some(hash) = hash_opt else {
            set_detail_panel(w, ui, "提示", "当前工作库没有可删除的批次。", true);
            return;
        };
        if ui.delete_armed_hash.as_deref() != Some(hash.as_str()) {
            ui.delete_armed_hash = Some(hash.clone());
            w.set_delete_armed(true);
            send_cmd(w, ui, worker, Command::PreviewDeleteBatch { hash }, true);
            return;
        }
        ui.delete_armed_hash = None;
        w.set_delete_armed(false);
        send_cmd(w, ui, worker, Command::DeleteBatch { hash }, true);
        return;
    }

    ui.delete_armed_hash = None;
    w.set_delete_armed(false);
    ui.unlink_armed_hash = None;
    w.set_unlink_armed(false);

    match action {
        "project_create" => {
            let mut pid = w.get_project_id().trim().to_owned();
            let raw_name = w.get_new_project_name().trim().to_owned();
            if pid.is_empty() && !raw_name.is_empty() {
                let ts = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let mut cand = format!("p{ts}");
                let mut idx = 2u32;
                while ui
                    .last_snapshot
                    .as_ref()
                    .is_some_and(|s| s.projects.iter().any(|p| p.id == cand))
                {
                    cand = format!("p{ts}_{idx}");
                    idx += 1;
                }
                pid = cand;
            }
            if pid.is_empty() {
                set_detail_panel(
                    w,
                    ui,
                    "新建项目",
                    "请填写项目名称或项目标识（如 p2026）。",
                    true,
                );
                return;
            }
            let name = if raw_name.is_empty() {
                format!("项目-{pid}")
            } else {
                raw_name
            };
            let year = w.get_new_project_year().trim().parse::<i64>().ok();
            let desc = {
                let d = w.get_new_project_desc().trim().to_owned();
                if d.is_empty() {
                    "跨年独立项目".into()
                } else {
                    d
                }
            };
            w.set_new_project_name("".into());
            w.set_new_project_year("".into());
            w.set_new_project_desc("".into());
            send_cmd(
                w,
                ui,
                worker,
                Command::CreateProject {
                    id: pid,
                    name,
                    fiscal_year: year,
                    description: desc,
                },
                true,
            );
        }
        "project_switch" => {
            let pid = w.get_project_id().trim().to_owned();
            send_cmd(
                w,
                ui,
                worker,
                Command::SwitchProject { project_id: pid },
                true,
            );
        }
        "ref_preview" => {
            let raw = w.get_ref_purpose().trim().to_owned();
            let Some((prefix, purpose)) = raw.split_once('|') else {
                set_detail_panel(
                    w,
                    ui,
                    "跨年引用指引",
                    "请先点击「刷新可引用历史目录」，勾选左侧历史批次、填写引用目的后点击「预检选中引用」。",
                    true,
                );
                return;
            };
            let prefix = prefix.trim().to_owned();
            let purpose = purpose.trim().to_owned();
            if prefix.is_empty() || purpose.is_empty() {
                set_detail_panel(
                    w,
                    ui,
                    "跨年引用格式提示",
                    "批次前缀与引用目的均不能为空。",
                    true,
                );
                return;
            }
            send_cmd(
                w,
                ui,
                worker,
                Command::PreviewReferenceBatch {
                    batch_query: prefix,
                    purpose,
                },
                true,
            );
        }
        "ref_preview_checked" => {
            let Some(hash) = ui.checked_catalog_hash.clone() else {
                set_detail_panel(
                    w,
                    ui,
                    "跨年引用提示",
                    "请先点击「刷新可引用历史目录」并勾选一条尚未引入的历史批次。",
                    true,
                );
                return;
            };
            let purpose = w.get_ref_purpose().trim().to_owned();
            if purpose.is_empty() {
                set_detail_panel(w, ui, "跨年引用提示", "请先填写本次跨年引用目的。", true);
                return;
            }
            send_cmd(
                w,
                ui,
                worker,
                Command::PreviewReferenceBatch {
                    batch_query: hash,
                    purpose,
                },
                true,
            );
        }
        "ref_confirm" => {
            let Some(ref_seq) = ui.staged_ref_seq else {
                set_detail_panel(
                    w,
                    ui,
                    "跨年引用提示",
                    "请先预检引用核对来源项目、期间与用途后再点「确认引用」。",
                    true,
                );
                return;
            };
            send_cmd(
                w,
                ui,
                worker,
                Command::ConfirmReferenceBatch { ref_seq },
                true,
            );
        }
        "prin_show" => {
            send_cmd(w, ui, worker, Command::ShowPersonnel, true);
        }
        "prin_register" => {
            let name = w.get_prin_name().trim().to_owned();
            let id_raw = w.get_prin_id_num().trim().to_owned();
            let kind = if ui.prin_is_org { "org" } else { "person" };
            let id_type_in = w.get_prin_id_type().trim().to_owned();
            let id_type = if id_raw.is_empty() {
                String::new()
            } else if !id_type_in.is_empty() {
                id_type_in
            } else if ui.prin_is_org {
                "统一社会信用代码".into()
            } else {
                "身份证".into()
            };
            let notes = w.get_prin_basis().trim().to_owned();
            w.set_prin_id_num("".into());
            send_cmd(
                w,
                ui,
                worker,
                Command::RegisterPrincipal {
                    name,
                    kind: kind.into(),
                    id_type,
                    id_number_raw: id_raw,
                    phone_masked: String::new(),
                    notes,
                    confirm_merge_principal_id: None,
                },
                true,
            );
        }
        "prin_confirm_merge" => {
            let Some(existing_id) = ui.pending_merge_principal_id.clone() else {
                set_detail_panel(w, ui, "提示", "当前没有待确认的同证件归并提示。", true);
                return;
            };
            w.set_prin_id_num("".into());
            send_cmd(
                w,
                ui,
                worker,
                Command::ConfirmPrincipalMerge {
                    existing_principal_id: existing_id,
                },
                true,
            );
        }
        "prin_reject_merge" => {
            w.set_prin_id_num("".into());
            send_cmd(w, ui, worker, Command::RejectPrincipalMerge, true);
        }
        "register_account_form" => {
            let bank_name = w.get_acct_bank_input().trim().to_owned();
            let ledger_key = w.get_acct_key_input().trim().to_owned();
            let master_raw = w.get_acct_master_input().trim().to_owned();
            let master_account = if master_raw.is_empty() {
                None
            } else {
                Some(master_raw)
            };
            let source_basis = {
                let b = w.get_prin_basis().trim().to_owned();
                if b.is_empty() {
                    "人员库界面人工登记".into()
                } else {
                    b
                }
            };
            send_cmd(
                w,
                ui,
                worker,
                Command::RegisterAccount {
                    ledger_key,
                    bank_name,
                    account_name: w.get_prin_name().trim().to_owned(),
                    master_account,
                    principal_id: ui.selected_principal_id.clone(),
                    source_basis,
                },
                true,
            );
        }
        "backfill_selected_account" => {
            let Some(account_id) = ui.selected_account_id.clone() else {
                set_detail_panel(w, ui, "提示", "请先在账户列表中选中一个账户。", true);
                return;
            };
            let master_account = w.get_acct_master_input().trim().to_owned();
            let source_basis = {
                let b = w.get_prin_basis().trim().to_owned();
                if b.is_empty() {
                    "界面补全主账号".into()
                } else {
                    b
                }
            };
            send_cmd(
                w,
                ui,
                worker,
                Command::BackfillMasterAccount {
                    account_id,
                    master_account,
                    source_basis,
                    valid_from: w.get_card_valid_from().trim().to_owned(),
                    valid_to: w.get_card_valid_to().trim().to_owned(),
                },
                true,
            );
        }
        "verify_selected_principal" => {
            let Some(principal_id) = ui.selected_principal_id.clone() else {
                set_detail_panel(w, ui, "提示", "请先在人员列表中选中要核实的主体。", true);
                return;
            };
            let id_type = w.get_prin_id_type().trim().to_owned();
            let id_number_raw = w.get_prin_id_num().trim().to_owned();
            let basis = w.get_prin_basis().trim().to_owned();
            w.set_prin_id_num("".into());
            send_cmd(
                w,
                ui,
                worker,
                Command::VerifyPrincipalIdentity {
                    principal_id,
                    id_type,
                    id_number_raw,
                    basis,
                },
                true,
            );
        }
        "revoke_selected_principal" => {
            let Some(principal_id) = ui.selected_principal_id.clone() else {
                set_detail_panel(
                    w,
                    ui,
                    "提示",
                    "请先在人员列表中选中要撤销核实的主体。",
                    true,
                );
                return;
            };
            let reason = w.get_identity_revoke_reason().trim().to_owned();
            send_cmd(
                w,
                ui,
                worker,
                Command::RevokePrincipalIdentity {
                    principal_id,
                    reason,
                },
                true,
            );
        }
        "link_selected_account" => {
            let (Some(account_id), Some(principal_id)) = (
                ui.selected_account_id.clone(),
                ui.selected_principal_id.clone(),
            ) else {
                set_detail_panel(w, ui, "提示", "请先分别选中一个人员/机构和一个账户。", true);
                return;
            };
            let source_basis = {
                let b = w.get_prin_basis().trim().to_owned();
                if b.is_empty() {
                    "界面人工挂接".into()
                } else {
                    b
                }
            };
            send_cmd(
                w,
                ui,
                worker,
                Command::LinkAccountToPrincipal {
                    account_id,
                    principal_id,
                    source_basis,
                },
                true,
            );
        }
        "verify_selected_account" => {
            let (Some(account_id), Some(principal_id)) = (
                ui.selected_account_id.clone(),
                ui.selected_principal_id.clone(),
            ) else {
                set_detail_panel(w, ui, "提示", "请先分别选中一个已核主体和一个账户。", true);
                return;
            };
            let basis = w.get_prin_basis().trim().to_owned();
            send_cmd(
                w,
                ui,
                worker,
                Command::VerifyAccountIdentity {
                    account_id,
                    principal_id,
                    basis,
                },
                true,
            );
        }
        "unlink_selected_account" => {
            let Some(account_id) = ui.selected_account_id.clone() else {
                set_detail_panel(w, ui, "提示", "请先在账户列表中选中一个账户。", true);
                return;
            };
            let reason = {
                let r = w.get_identity_revoke_reason().trim().to_owned();
                if r.is_empty() {
                    "界面撤销账户归属".into()
                } else {
                    r
                }
            };
            let is_verified = ui
                .last_snapshot
                .as_ref()
                .and_then(|s| s.accounts.iter().find(|a| a.id == account_id))
                .is_some_and(|a| a.identity_status == "verified");
            if is_verified {
                send_cmd(
                    w,
                    ui,
                    worker,
                    Command::RevokeAccountIdentity { account_id, reason },
                    true,
                );
            } else {
                send_cmd(
                    w,
                    ui,
                    worker,
                    Command::UnlinkAccountFromPrincipal { account_id, reason },
                    true,
                );
            }
        }
        "bind_card_form" => {
            let Some(account_id) = ui.selected_account_id.clone() else {
                set_detail_panel(w, ui, "提示", "请先在账户列表中选中一个账户。", true);
                return;
            };
            let card_no = w.get_card_no_input().trim().to_owned();
            let source_basis = {
                let b = w.get_prin_basis().trim().to_owned();
                if b.is_empty() {
                    "界面登记卡账关系".into()
                } else {
                    b
                }
            };
            send_cmd(
                w,
                ui,
                worker,
                Command::BindCard {
                    account_id,
                    card_no,
                    valid_from: w.get_card_valid_from().trim().to_owned(),
                    valid_to: w.get_card_valid_to().trim().to_owned(),
                    source_basis,
                },
                true,
            );
        }
        "confirm_selected_card" => {
            let Some(card_id) = ui.selected_card_id.clone() else {
                set_detail_panel(w, ui, "提示", "请先在卡号列表中选中一张卡。", true);
                return;
            };
            send_cmd(w, ui, worker, Command::ConfirmCard { card_id }, true);
        }
        "revoke_selected_card" => {
            let Some(card_id) = ui.selected_card_id.clone() else {
                set_detail_panel(w, ui, "提示", "请先在卡号列表中选中一张卡。", true);
                return;
            };
            let reason = {
                let r = w.get_identity_revoke_reason().trim().to_owned();
                if r.is_empty() {
                    "界面人工撤销".into()
                } else {
                    r
                }
            };
            send_cmd(w, ui, worker, Command::RevokeCard { card_id, reason }, true);
        }
        "acct_card_op" => {
            let spec = w.get_prin_extra().trim().to_owned();
            if let Some(rest) = spec.strip_prefix("解绑人:") {
                let (aid, reason) = match rest.split_once(',') {
                    Some((a, r)) => (a.trim().to_owned(), r.trim().to_owned()),
                    None => (rest.trim().to_owned(), "界面撤销人员-账户关系".into()),
                };
                send_cmd(
                    w,
                    ui,
                    worker,
                    Command::UnlinkAccountFromPrincipal {
                        account_id: aid,
                        reason,
                    },
                    true,
                );
                return;
            }
            if let Some(rest) = spec.strip_prefix("补主号:") {
                if let Some((aid, master)) = rest.split_once('=') {
                    send_cmd(
                        w,
                        ui,
                        worker,
                        Command::BackfillMasterAccount {
                            account_id: aid.trim().to_owned(),
                            master_account: master.trim().to_owned(),
                            source_basis: "界面补全主账号".into(),
                            valid_from: String::new(),
                            valid_to: String::new(),
                        },
                        true,
                    );
                    return;
                }
            }
            if let Some(cid) = spec.strip_prefix("确认卡:") {
                send_cmd(
                    w,
                    ui,
                    worker,
                    Command::ConfirmCard {
                        card_id: cid.trim().to_owned(),
                    },
                    true,
                );
                return;
            }
            if let Some(cid) = spec.strip_prefix("撤销卡:") {
                send_cmd(
                    w,
                    ui,
                    worker,
                    Command::RevokeCard {
                        card_id: cid.trim().to_owned(),
                        reason: "界面人工撤销".into(),
                    },
                    true,
                );
                return;
            }
            if let Some(rest) = spec.strip_prefix("绑卡:") {
                let parts: Vec<&str> = rest.split(',').map(str::trim).collect();
                if parts.len() >= 2 {
                    send_cmd(
                        w,
                        ui,
                        worker,
                        Command::BindCard {
                            account_id: parts[0].to_owned(),
                            card_no: parts[1].to_owned(),
                            valid_from: parts.get(2).copied().unwrap_or("").to_owned(),
                            valid_to: parts.get(3).copied().unwrap_or("").to_owned(),
                            source_basis: "界面登记卡账关系".into(),
                        },
                        true,
                    );
                    return;
                }
            }
            let parts: Vec<&str> = spec.split(',').map(str::trim).collect();
            if parts.len() >= 2 {
                let default_prin = ui
                    .last_snapshot
                    .as_ref()
                    .and_then(|s| s.principals.last())
                    .map(|p| p.id.clone());
                let master_opt = parts
                    .get(2)
                    .copied()
                    .filter(|s| !s.is_empty() && *s != "-")
                    .map(str::to_owned);
                let prin_opt = parts
                    .get(3)
                    .copied()
                    .filter(|s| !s.is_empty() && *s != "-")
                    .map(str::to_owned)
                    .or(default_prin);
                send_cmd(
                    w,
                    ui,
                    worker,
                    Command::RegisterAccount {
                        ledger_key: parts[1].to_owned(),
                        bank_name: parts[0].to_owned(),
                        account_name: w.get_prin_name().trim().to_owned(),
                        master_account: master_opt,
                        principal_id: prin_opt,
                        source_basis: "界面人工登记".into(),
                    },
                    true,
                );
            }
        }
        "task_impact" => {
            let name = w.get_task_name().to_string();
            send_cmd(w, ui, worker, Command::CheckTaskImpact { name }, true);
        }
        "canvas_save" => {
            let task_name = ui.active_task_name.clone();
            let mut canvas = ui.export_canvas_state();
            canvas.task_name = task_name.clone();
            send_cmd(
                w,
                ui,
                worker,
                Command::SaveCanvas { task_name, canvas },
                true,
            );
        }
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
                set_detail_panel(
                    w,
                    ui,
                    "提示",
                    "当前没有待调整的原始表映射，请先预览银行原始表或 CSV。",
                    true,
                );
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
            send_cmd(
                w,
                ui,
                worker,
                Command::UpdateRawMapping {
                    mapping_seq,
                    sheet_index: next_sheet,
                    owner_account: w.get_map_owner().to_string(),
                    owner_name: w.get_map_owner_name().to_string(),
                    owner_cards: w.get_map_owner_cards().to_string(),
                    reverse_order: rev,
                    override_spec: w.get_map_overrides().to_string(),
                },
                true,
            );
        }
        "map_confirm" => {
            let Some(mapping_seq) = ui.staged_mapping_seq else {
                set_detail_panel(w, ui, "提示", "当前没有待确认的原始表映射。", true);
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
                set_detail_panel(w, ui, "提示", "当前没有可导出的原始表映射。", true);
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
                set_detail_panel(
                    w,
                    ui,
                    "提示",
                    "请先点击「预览导入」核对摘要后再确认写入。",
                    true,
                );
                return;
            };
            send_cmd(w, ui, worker, Command::CommitImport { preview_seq }, true);
        }
        "commit_merge" => {
            let (Some(preview_seq), Some(pid)) = (
                ui.staged_preview_seq,
                ui.staged_import_merge_principal_id.clone(),
            ) else {
                set_detail_panel(w, ui, "提示", "当前没有待归并确认的导入预检。", true);
                return;
            };
            send_cmd(
                w,
                ui,
                worker,
                Command::CommitImportWithIdentity {
                    preview_seq,
                    decision: ImportIdentityDecision::ConfirmMergePrincipal(pid),
                },
                true,
            );
        }
        "commit_reject_merge" => {
            let Some(preview_seq) = ui.staged_preview_seq else {
                set_detail_panel(w, ui, "提示", "当前没有待处理的导入预检。", true);
                return;
            };
            send_cmd(
                w,
                ui,
                worker,
                Command::CommitImportWithIdentity {
                    preview_seq,
                    decision: ImportIdentityDecision::RejectMerge,
                },
                true,
            );
        }
        "cancel" => {
            if ui.staged_ref_seq.is_some() {
                send_cmd(w, ui, worker, Command::CancelReferenceBatch, true);
            } else {
                send_cmd(w, ui, worker, Command::CancelImport, true);
            }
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
                set_detail_panel(
                    w,
                    ui,
                    "提示",
                    "当前没有可复核的候选对，请先点击「刷新候选」。",
                    true,
                );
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
                set_detail_panel(w, ui, "提示", "当前没有可撤销的复核决定。", true);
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
            ui.nav_page = 0;
            ui.analysis_mode = 1;
            sync_workbench_chrome(w, ui);
            send_cmd(w, ui, worker, Command::RunTask { name }, true);
        }
        "all" => {
            ui.nav_page = 0;
            ui.analysis_mode = 0;
            sync_workbench_chrome(w, ui);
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
        "审钱钱 (shenqianqian) {} — 离线财政资金追踪工作台\n\
         \n\
         用法：\n\
           shenqianqian                       启动正式分栏工作台窗口（默认内存演示，可显式新建/解锁加密工作库）\n\
           shenqianqian --screenshots <目录>  离屏生成正式主窗口合成样例验收 PNG 截图\n\
           shenqianqian --probe               打印系统/glibc/动态库/字体/SQLCipher 环境诊断\n\
           shenqianqian --crypto-test [路径]  运行合成加密库建库/错口令/重开自检并输出副本路径\n\
           shenqianqian --verify-copy <路径>  只读隔离校验关闭后的合成加密库副本\n\
           shenqianqian --help                显示本帮助",
        env!("CARGO_PKG_VERSION")
    );
}

fn render_formal_screenshots(out_dir: &Path) -> Res<()> {
    use slint::platform::{
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
        Platform, PlatformError, WindowAdapter,
    };
    use slint::Rgb8Pixel;

    thread_local! {
        static SHOT_WIN: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
    }
    struct ShotHost;
    impl Platform for ShotHost {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            SHOT_WIN.with(|slot| *slot.borrow_mut() = Some(win.clone()));
            Ok(win)
        }
    }
    let _ = slint::platform::set_platform(Box::new(ShotHost));

    let font_info = demo_font();
    let w = Desk::new()?;
    let win = SHOT_WIN
        .with(|slot| slot.borrow_mut().take())
        .ok_or("创建离屏渲染窗口失败")?;
    let ui = Rc::new(RefCell::new(UiState::new_with_prefs(
        "离屏验收截图".into(),
        font_info,
        WorkbenchPrefs::default(),
    )));
    let (tx, rx) = std::sync::mpsc::channel::<Response>();
    let mut worker = WorkerHandle::spawn(move |resp| {
        let _ = tx.send(resp);
    });

    {
        let weak_r = w.as_weak();
        let ui_r = Rc::clone(&ui);
        w.on_canvas_resized(move |cw, ch| {
            if let Some(w) = weak_r.upgrade() {
                handle_canvas_resized(&w, &mut ui_r.borrow_mut(), cw, ch);
            }
        });
    }

    let step = |w: &Desk, ui: &Rc<RefCell<UiState>>, worker: &WorkerHandle, action: &str| {
        dispatch_action(w, &mut ui.borrow_mut(), worker, action);
        let resp = rx.recv().unwrap();
        apply_response(w, &mut ui.borrow_mut(), resp);
    };

    let render_to = |name: &str, width: u32, height: u32| -> Res<()> {
        win.set_size(slint::PhysicalSize::new(width, height));
        let mut buf = vec![Rgb8Pixel::new(0, 0, 0); (width * height) as usize];
        // 先跑一帧让 Slint 触发布局与 canvas-resized 回调，再渲染最终画面
        win.request_redraw();
        let _ = win.draw_if_needed(|r| {
            r.render(&mut buf, width as usize);
        });
        {
            let cw = w.get_current_graph_w();
            let ch = w.get_current_graph_h();
            handle_canvas_resized(&w, &mut ui.borrow_mut(), cw, ch);
        }
        win.request_redraw();
        let _ = win.draw_if_needed(|r| {
            r.render(&mut buf, width as usize);
        });
        let p = out_dir.join(name);
        png_util::write_rgb_png(&p, width, height, &buf)
            .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
        println!("已生成正式窗口截图：{}", p.display());
        Ok(())
    };

    w.show()?;
    sync_workbench_chrome(&w, &ui.borrow());

    // 加载合成样例 A + B 并确认两对镜像，形成真实的 5 笔 / 4 条有向边 / 265 万场景
    step(&w, &ui, &worker, "db_demo");
    step(&w, &ui, &worker, "preview_b");
    step(&w, &ui, &worker, "commit");
    step(&w, &ui, &worker, "review");
    for _ in 0..2 {
        step(&w, &ui, &worker, "confirm");
    }
    step(&w, &ui, &worker, "all");

    // 01: 上下分栏默认真实主窗口（选中 A -> B 展开 70万 4 条原始证据）
    {
        let ab_eid = ui
            .borrow()
            .last_snapshot
            .as_ref()
            .and_then(|s| {
                s.events
                    .iter()
                    .find(|e| e.row.src == "A" && e.row.dst == "B")
            })
            .map(|e| e.stable_event_id())
            .unwrap_or_default();
        if !ab_eid.is_empty() {
            handle_select_table_row(&w, &mut ui.borrow_mut(), &ab_eid);
        }
    }
    render_to("01_formal_tb_split.png", 1360, 860)?;

    // 02: 左右分栏（左栏自动收图标条，画布 + 真实流水表 + 右侧详情三区完整可读）
    dispatch_action(&w, &mut ui.borrow_mut(), &worker, "layout_lr");
    render_to("02_formal_lr_split.png", 1360, 860)?;

    // 03: 画布全屏（独占中央区域 + 底部三层统计）
    dispatch_action(&w, &mut ui.borrow_mut(), &worker, "layout_canvas_full");
    render_to("03_formal_canvas_fullscreen.png", 1360, 860)?;

    // 04: 流水全屏（调大字号，独立列宽清晰浏览全部事件）
    dispatch_action(&w, &mut ui.borrow_mut(), &worker, "layout_table_full");
    dispatch_action(&w, &mut ui.borrow_mut(), &worker, "table_font_inc");
    render_to("04_formal_table_fullscreen.png", 1360, 860)?;

    // 05: 窄窗 960x700 还原上下分栏（自适应收窄侧栏，画布与表格均可读）
    dispatch_action(&w, &mut ui.borrow_mut(), &worker, "layout_tb");
    dispatch_action(&w, &mut ui.borrow_mut(), &worker, "table_font_dec");
    {
        let mut st = ui.borrow_mut();
        st.user_adjusted_viewport = false;
        st.has_initial_fit = false;
    }
    render_to("05_formal_narrow_960x700.png", 960, 700)?;

    // 06: P4.6 流水管理页（显示原文件名/期间/质量/来源、按需可引用历史目录勾选、解除引用与物理删除分开）
    dispatch_action(&w, &mut ui.borrow_mut(), &worker, "nav_ledgers");
    step(&w, &ui, &worker, "project_list");
    render_to("06_p46_ledgers_management.png", 1360, 860)?;

    // 07: P4.6 人员信息库与身份核实页（展示已核实主体 vs 待核主体、账户-卡号树、对手账户线索及核实留痕）
    dispatch_action(&w, &mut ui.borrow_mut(), &worker, "nav_personnel");
    w.set_prin_name("宏远联合社(A)".into());
    dispatch_action(&w, &mut ui.borrow_mut(), &worker, "toggle_prin_kind");
    w.set_prin_id_num("91110000MA0000001A".into());
    w.set_prin_basis("工商底档+农行开户资料".into());
    step(&w, &ui, &worker, "prin_register");
    step(&w, &ui, &worker, "verify_selected_principal");
    w.set_acct_bank_input("农业银行".into());
    w.set_acct_key_input("A".into());
    w.set_acct_master_input("A".into());
    step(&w, &ui, &worker, "register_account_form");
    step(&w, &ui, &worker, "verify_selected_account");
    dispatch_action(&w, &mut ui.borrow_mut(), &worker, "drawer_history");
    render_to("07_p46_personnel_identity.png", 1360, 860)?;

    worker.shutdown();
    Ok(())
}

fn main() -> Res<()> {
    let font_info = demo_font();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--help" | "-h") => {
            print_help();
            return Ok(());
        }
        Some("--screenshots") => {
            let dir = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("docs/p45-formal-screenshots"));
            return render_formal_screenshots(&dir);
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
    sync_workbench_chrome(&w, &ui.borrow());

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
        let weak_item = w.as_weak();
        let ui_item = Rc::clone(&ui);
        let worker_item = Rc::clone(&worker);
        w.on_item_action(move |kind, key| {
            if let Some(w) = weak_item.upgrade() {
                handle_item_action(
                    &w,
                    &mut ui_item.borrow_mut(),
                    &worker_item.borrow(),
                    kind.as_str(),
                    key.as_str(),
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
        let settle = slint::Timer::default();
        w.on_canvas_scroll(move |dy, sx, sy| {
            if let Some(w) = weak_scr.upgrade() {
                handle_canvas_scroll(&w, &mut ui_scr.borrow_mut(), dy, sx, sy);
                let weak = weak_scr.clone();
                let state = Rc::clone(&ui_scr);
                settle.start(
                    slint::TimerMode::SingleShot,
                    std::time::Duration::from_millis(90),
                    move || {
                        if let Some(w) = weak.upgrade() {
                            settle_zoom(&w, &mut state.borrow_mut());
                        }
                    },
                );
            }
        });
    }
    {
        let weak_rsz = w.as_weak();
        let ui_rsz = Rc::clone(&ui);
        w.on_canvas_resized(move |cw, ch| {
            if let Some(w) = weak_rsz.upgrade() {
                handle_canvas_resized(&w, &mut ui_rsz.borrow_mut(), cw, ch);
            }
        });
    }
    {
        let weak_sp = w.as_weak();
        let ui_sp = Rc::clone(&ui);
        w.on_splitter_drag(move |kind, mx, my| {
            if let Some(w) = weak_sp.upgrade() {
                handle_splitter_drag(&w, &mut ui_sp.borrow_mut(), kind.as_str(), mx, my);
            }
        });
    }
    {
        let weak_sr = w.as_weak();
        let ui_sr = Rc::clone(&ui);
        w.on_splitter_reset(move || {
            if let Some(w) = weak_sr.upgrade() {
                handle_splitter_reset(&w, &mut ui_sr.borrow_mut());
            }
        });
    }
    {
        let weak_tr = w.as_weak();
        let ui_tr = Rc::clone(&ui);
        w.on_select_table_row(move |eid| {
            if let Some(w) = weak_tr.upgrade() {
                handle_select_table_row(&w, &mut ui_tr.borrow_mut(), eid.as_str());
            }
        });
    }
    {
        let weak_cr = w.as_weak();
        let ui_cr = Rc::clone(&ui);
        w.on_col_resize(move |idx, delta| {
            if let Some(w) = weak_cr.upgrade() {
                handle_col_resize(&w, &mut ui_cr.borrow_mut(), idx, delta);
            }
        });
    }
    {
        let ui_ts = Rc::clone(&ui);
        w.on_table_scroll_sync(move |sx, sy| {
            let mut st = ui_ts.borrow_mut();
            st.table_scroll_x = sx;
            st.table_scroll_y = sy;
        });
    }

    w.run()?;
    worker.borrow_mut().shutdown();
    Ok(())
}

#[cfg(test)]
fn init_test_slint_desk() -> (
    std::sync::MutexGuard<'static, ()>,
    Desk,
    Rc<slint::platform::software_renderer::MinimalSoftwareWindow>,
) {
    use slint::platform::{
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
        Platform, PlatformError, WindowAdapter,
    };
    static SLINT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    thread_local! {
        static LAST_WIN: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
    }
    struct TestHost;
    impl Platform for TestHost {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            LAST_WIN.with(|slot| *slot.borrow_mut() = Some(win.clone()));
            Ok(win)
        }
    }
    let guard = SLINT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = slint::platform::set_platform(Box::new(TestHost));
    let w = Desk::new().unwrap();
    let win = LAST_WIN
        .with(|slot| slot.borrow_mut().take())
        .expect("MinimalSoftwareWindow created by TestHost");
    (guard, w, win)
}

#[test]
fn desk_flow() {
    let font_info = demo_font();
    use slint::{Model, Rgb8Pixel};
    let (_slint_guard, w, win) = init_test_slint_desk();
    let mut ui = UiState::new_with_prefs("离屏测试".into(), font_info, WorkbenchPrefs::default());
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
    let marks = w.get_marks();
    let has_pending_badge = (0..marks.row_count()).any(|i| {
        marks
            .row_data(i)
            .is_some_and(|m| m.label.contains("(+待核)"))
    });
    assert!(has_pending_badge);

    step(&w, &mut ui, &worker, "undo_review");
    assert!(w.get_stats().contains("候选 2"));

    for _ in 0..2 {
        step(&w, &mut ui, &worker, "confirm");
    }
    step(&w, &mut ui, &worker, "all");
    assert!(w.get_stats().contains("可见边 4"));

    let a_after_b = ui.scene.node_by_id("A").unwrap();
    assert!(a_after_b.pinned);
    assert!((a_after_b.wx - pinned_a.0).abs() < 1e-4);
    assert!((a_after_b.wy - pinned_a.1).abs() < 1e-4);

    dispatch_action(&w, &mut ui, &worker, "tidy_layout");
    let a_after_tidy = ui.scene.node_by_id("A").unwrap();
    assert!(
        (a_after_tidy.wx - pinned_a.0).abs() < 1e-4 && (a_after_tidy.wy - pinned_a.1).abs() < 1e-4
    );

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

    dispatch_action(&w, &mut ui, &worker, "toggle_canvas_max");
    assert!(w.get_canvas_maximized());
    assert_eq!(ui.viewport.height, CANVAS_H_MAX);
    w.show().unwrap();
    win.set_size(slint::PhysicalSize::new(1360, 860));
    win.request_redraw();
    let mut pixels = vec![Rgb8Pixel::new(0, 0, 0); 1360 * 860];
    assert!(win.draw_if_needed(|r| {
        r.render(&mut pixels, 1360);
    }));
    dispatch_action(&w, &mut ui, &worker, "toggle_canvas_max");
    assert!(!w.get_canvas_maximized());
    assert_eq!(ui.viewport.height, CANVAS_H);

    let saved_a = ui.scene.node_by_id("A").unwrap().clone();
    let saved_zoom = ui.viewport.zoom;
    let saved_pan_x = ui.viewport.pan_x;
    let saved_pan_y = ui.viewport.pan_y;
    step(&w, &mut ui, &worker, "canvas_save");
    assert!(w.get_detail().contains("已保存"));

    w.set_project_id("p_ui_2026".into());
    step(&w, &mut ui, &worker, "project_create");
    assert!(w.get_stats().contains("观察 0"));

    w.set_project_id("default".into());
    step(&w, &mut ui, &worker, "project_switch");
    assert!(w.get_stats().contains("观察 7"));
    step(&w, &mut ui, &worker, "task_run");
    let restored_a = ui.scene.node_by_id("A").unwrap().clone();
    assert!(restored_a.pinned);
    assert!((restored_a.wx - saved_a.wx).abs() < 0.1);
    assert!((restored_a.wy - saved_a.wy).abs() < 0.1);
    assert!((ui.viewport.zoom - saved_zoom).abs() < 1e-2);
    assert!((ui.viewport.pan_x - saved_pan_x).abs() < 0.5);
    assert!((ui.viewport.pan_y - saved_pan_y).abs() < 0.5);

    let (ra_sx, ra_sy) = ui.viewport.world_to_screen(restored_a.wx, restored_a.wy);
    handle_canvas_pointer(&w, &mut ui, "down", ra_sx, ra_sy);
    handle_canvas_pointer(&w, &mut ui, "move", ra_sx + 15.0, ra_sy);
    handle_canvas_pointer(&w, &mut ui, "up", ra_sx + 15.0, ra_sy);
    assert!((ui.scene.node_by_id("A").unwrap().wx - restored_a.wx).abs() > 5.0);

    let raw_id_ui = "110101199204047890";
    w.set_prin_name("测试人员甲".into());
    w.set_prin_id_num(raw_id_ui.into());
    step(&w, &mut ui, &worker, "prin_register");
    assert!(w.get_prin_id_num().is_empty());
    assert!(!w.get_detail().contains(raw_id_ui));
    assert!(w.get_detail().contains("1101**********7890"));
    assert_eq!(ui.last_snapshot.as_ref().unwrap().principals.len(), 1);
    w.set_prin_id_num(raw_id_ui.into());
    step(&w, &mut ui, &worker, "prin_register");
    assert!(w.get_pending_merge_ready());
    assert!(w.get_prin_id_num().is_empty());
    assert!(!w.get_detail().contains(raw_id_ui));
    step(&w, &mut ui, &worker, "prin_confirm_merge");
    assert!(!w.get_pending_merge_ready());
    assert!(w.get_detail().contains("已人工确认归并"));
    assert_eq!(ui.last_snapshot.as_ref().unwrap().principals.len(), 1);

    dispatch_action(&w, &mut ui, &worker, "toggle_prin_kind");
    assert!(w.get_prin_is_org());
    let org_code = "91110000MA0012345X";
    w.set_prin_name("合成建工有限公司".into());
    w.set_prin_id_num(org_code.into());
    step(&w, &mut ui, &worker, "prin_register");
    assert!(!w.get_detail().contains(org_code));
    assert!(w.get_detail().contains("机构"));
    assert_eq!(ui.last_snapshot.as_ref().unwrap().principals.len(), 2);
    w.set_prin_id_num(org_code.into());
    step(&w, &mut ui, &worker, "prin_register");
    assert!(w.get_pending_merge_ready());
    step(&w, &mut ui, &worker, "prin_reject_merge");
    assert!(!w.get_pending_merge_ready());
    assert_eq!(ui.last_snapshot.as_ref().unwrap().principals.len(), 2);

    w.set_prin_extra("工行,A,A".into());
    step(&w, &mut ui, &worker, "acct_card_op");
    let acct_id_ui = ui.last_snapshot.as_ref().unwrap().accounts[0].id.clone();
    assert!(ui.last_snapshot.as_ref().unwrap().accounts[0]
        .principal_id
        .is_some());
    w.set_prin_extra(format!("解绑人:{acct_id_ui},测试撤销").into());
    step(&w, &mut ui, &worker, "acct_card_op");
    assert!(ui.last_snapshot.as_ref().unwrap().accounts[0]
        .principal_id
        .is_none());

    dispatch_action(&w, &mut ui, &worker, "zoom_reset");
    win.request_redraw();
    assert!(win.draw_if_needed(|r| {
        r.render(&mut pixels, 1360);
    }));
    assert!(pixels.iter().any(|p| p.r == 24 && p.g == 76 && p.b == 102));
    if let Ok(path) = std::env::var("TRACE_TEST_PPM") {
        let mut out = b"P6\n1360 860\n255\n".to_vec();
        for p in pixels {
            out.extend([p.r, p.g, p.b]);
        }
        std::fs::write(path, out).unwrap();
    }
    worker.shutdown();
}

#[test]
fn p31_tier_stats_and_own_ledger_consistency_under_truncation_and_filter() {
    use trace_core::{project_three_tier, resolve_events, MatchConfig, Row, RowMeta};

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

#[test]
fn p4_dual_task_canvas_isolation_and_reopen_slint() {
    let font_info = demo_font();
    let (_slint_guard, w, _win) = init_test_slint_desk();
    let mut ui = UiState::new_with_prefs(
        "离屏双任务隔离测试".into(),
        font_info,
        WorkbenchPrefs::default(),
    );
    let (tx, rx) = std::sync::mpsc::channel::<Response>();
    let mut worker = WorkerHandle::spawn(move |resp| {
        let _ = tx.send(resp);
    });

    let step = |w: &Desk, ui: &mut UiState, worker: &WorkerHandle, action: &str| {
        dispatch_action(w, ui, worker, action);
        let resp = rx.recv().unwrap();
        apply_response(w, ui, resp);
    };

    let db_path = std::env::temp_dir().join(format!(
        "shenqianqian-p4-dual-task-slint-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&db_path);
    let key = "p4-dual-task-key";

    w.set_db_path(db_path.to_string_lossy().as_ref().into());
    w.set_db_key(key.into());
    step(&w, &mut ui, &worker, "db_create");
    assert!(w.get_stats().contains("观察 0"));

    step(&w, &mut ui, &worker, "preview_a");
    step(&w, &mut ui, &worker, "commit");
    step(&w, &mut ui, &worker, "preview_b");
    step(&w, &mut ui, &worker, "commit");
    step(&w, &mut ui, &worker, "review");
    for _ in 0..2 {
        step(&w, &mut ui, &worker, "confirm");
    }
    step(&w, &mut ui, &worker, "all");

    let snap = ui.last_snapshot.as_ref().unwrap();
    let anchor_t1 = snap
        .rows
        .iter()
        .find(|r| r.owner == "A" && r.dst == "A")
        .expect("A inflow anchor")
        .id
        .clone();
    let anchor_t2 = snap
        .rows
        .iter()
        .find(|r| r.owner == "B" && r.dst == "B")
        .expect("B inflow anchor")
        .id
        .clone();
    assert_ne!(anchor_t1, anchor_t2);

    w.set_task_name("t1".into());
    w.set_anchor_id(anchor_t1.as_str().into());
    step(&w, &mut ui, &worker, "task_save");
    assert_eq!(w.get_anchor_id().as_str(), anchor_t1.as_str());

    w.set_task_name("t2".into());
    w.set_anchor_id(anchor_t2.as_str().into());
    step(&w, &mut ui, &worker, "task_save");
    assert_eq!(w.get_anchor_id().as_str(), anchor_t2.as_str());

    w.set_task_name("t1".into());
    step(&w, &mut ui, &worker, "task_run");
    assert_eq!(ui.active_task_name, "t1");
    assert_eq!(w.get_anchor_id().as_str(), anchor_t1.as_str());
    let t1_event_count = ui.active_task_events.as_ref().expect("t1 events").len();
    assert!(t1_event_count >= 4);

    let a_t1 = ui.scene.node_by_id("A").unwrap().clone();
    let (a_sx, a_sy) = ui.viewport.world_to_screen(a_t1.wx, a_t1.wy);
    handle_canvas_pointer(&w, &mut ui, "down", a_sx, a_sy);
    handle_canvas_pointer(&w, &mut ui, "move", a_sx + 45.0, a_sy + 20.0);
    handle_canvas_pointer(&w, &mut ui, "up", a_sx + 45.0, a_sy + 20.0);
    assert!(ui.layout_state.is_pinned("A"));
    assert!(w.get_can_undo_move());

    let c_t1 = ui.scene.node_by_id("C").unwrap().clone();
    let (c_sx, c_sy) = ui.viewport.world_to_screen(c_t1.wx, c_t1.wy);
    handle_canvas_pointer(&w, &mut ui, "down", c_sx, c_sy);
    handle_canvas_pointer(&w, &mut ui, "up", c_sx, c_sy);
    dispatch_action(&w, &mut ui, &worker, "hide_node");
    assert!(ui.hidden_nodes.contains("C"));

    dispatch_action(&w, &mut ui, &worker, "zoom_in");
    ui.viewport.pan_x += 32.0;
    ui.viewport.pan_y -= 18.0;
    paint_viewport(&w, &ui);

    let t1_pinned_a = ui.layout_state.pinned_positions["A"];
    let t1_zoom = ui.viewport.zoom;
    let t1_pan_x = ui.viewport.pan_x;
    let t1_pan_y = ui.viewport.pan_y;
    let t1_tier_stats = w.get_tier_stats().to_string();
    assert!(t1_tier_stats.contains("任务命中："));

    step(&w, &mut ui, &worker, "canvas_save");
    assert!(w.get_detail().contains("任务「t1」画布"));
    assert_eq!(ui.active_task_name, "t1");
    assert_eq!(
        ui.active_task_events.as_ref().map(|v| v.len()),
        Some(t1_event_count)
    );
    assert_eq!(w.get_tier_stats().as_str(), t1_tier_stats.as_str());
    assert!((ui.viewport.zoom - t1_zoom).abs() < 1e-4);
    assert!((ui.viewport.pan_x - t1_pan_x).abs() < 1e-3);
    assert!((ui.viewport.pan_y - t1_pan_y).abs() < 1e-3);
    assert!(ui.layout_state.is_pinned("A"));
    assert!(ui.hidden_nodes.contains("C"));

    w.set_task_name("t2".into());
    step(&w, &mut ui, &worker, "task_run");
    assert_eq!(ui.active_task_name, "t2");
    assert_eq!(w.get_task_name().as_str(), "t2");
    assert_eq!(w.get_anchor_id().as_str(), anchor_t2.as_str());
    assert_eq!(ui.layout_state.pinned_count(), 0);
    assert!(!w.get_has_pinned_nodes());
    assert!(ui.hidden_nodes.is_empty());
    assert!(!w.get_has_hidden_nodes());
    assert!(!ui.layout_state.can_undo());
    assert!(!w.get_can_undo_move());
    let t2_event_count = ui.active_task_events.as_ref().expect("t2 events").len();
    assert!(
        t2_event_count < t1_event_count,
        "t2 应仅命中从 B 到账起算的子图：{t2_event_count} vs {t1_event_count}"
    );

    w.set_task_name("t1".into());
    step(&w, &mut ui, &worker, "task_run");
    assert_eq!(ui.active_task_name, "t1");
    assert_eq!(w.get_anchor_id().as_str(), anchor_t1.as_str());
    assert!(ui.layout_state.is_pinned("A"));
    assert!((ui.layout_state.pinned_positions["A"].0 - t1_pinned_a.0).abs() < 0.1);
    assert!((ui.layout_state.pinned_positions["A"].1 - t1_pinned_a.1).abs() < 0.1);
    assert!(ui.hidden_nodes.contains("C"));
    assert!((ui.viewport.zoom - t1_zoom).abs() < 1e-2);
    assert!((ui.viewport.pan_x - t1_pan_x).abs() < 0.5);
    assert!((ui.viewport.pan_y - t1_pan_y).abs() < 0.5);

    step(&w, &mut ui, &worker, "all");
    assert!(ui.active_task_name.is_empty());
    assert!(ui.active_task_events.is_none());
    assert_eq!(ui.layout_state.pinned_count(), 0);
    assert!(ui.hidden_nodes.is_empty());
    assert!(!ui.layout_state.can_undo());

    let b_proj = ui.scene.node_by_id("B").unwrap().clone();
    let (b_sx, b_sy) = ui.viewport.world_to_screen(b_proj.wx, b_proj.wy);
    handle_canvas_pointer(&w, &mut ui, "down", b_sx, b_sy);
    handle_canvas_pointer(&w, &mut ui, "move", b_sx - 30.0, b_sy + 25.0);
    handle_canvas_pointer(&w, &mut ui, "up", b_sx - 30.0, b_sy + 25.0);
    let proj_pinned_b = ui.layout_state.pinned_positions["B"];
    assert_eq!(w.get_task_name().as_str(), "t1");
    step(&w, &mut ui, &worker, "canvas_save");
    assert!(w.get_detail().contains("项目默认画布"));
    assert!(ui.active_task_name.is_empty());
    assert!(ui.active_task_events.is_none());
    assert!(ui.layout_state.is_pinned("B"));

    w.set_task_name("t2".into());
    step(&w, &mut ui, &worker, "task_run");
    assert_eq!(ui.layout_state.pinned_count(), 0);
    assert!(ui.hidden_nodes.is_empty());
    assert!(!ui.layout_state.can_undo());

    w.set_db_path(db_path.to_string_lossy().as_ref().into());
    w.set_db_key(key.into());
    step(&w, &mut ui, &worker, "db_unlock");
    assert!(ui.active_task_name.is_empty());
    assert!(ui.layout_state.is_pinned("B"));
    assert!(!ui.layout_state.is_pinned("A"));
    assert!((ui.layout_state.pinned_positions["B"].0 - proj_pinned_b.0).abs() < 0.1);

    w.set_task_name("t1".into());
    step(&w, &mut ui, &worker, "task_run");
    assert_eq!(w.get_anchor_id().as_str(), anchor_t1.as_str());
    assert!(ui.layout_state.is_pinned("A"));
    assert!(!ui.layout_state.is_pinned("B"));
    assert!(ui.hidden_nodes.contains("C"));
    assert!((ui.layout_state.pinned_positions["A"].0 - t1_pinned_a.0).abs() < 0.1);
    assert!((ui.viewport.zoom - t1_zoom).abs() < 1e-2);

    w.set_task_name("t2".into());
    step(&w, &mut ui, &worker, "task_run");
    assert_eq!(w.get_anchor_id().as_str(), anchor_t2.as_str());
    assert_eq!(ui.layout_state.pinned_count(), 0);
    assert!(ui.hidden_nodes.is_empty());
    assert!(!ui.layout_state.can_undo());

    w.set_filter_query("A".into());
    w.set_filter_date_from("2025-06-01".into());
    w.set_filter_date_to("2025-06-30".into());
    w.set_filter_min_amt("100.00".into());
    w.set_filter_max_amt("900000.00".into());
    dispatch_action(&w, &mut ui, &worker, "filter_apply");
    dispatch_action(&w, &mut ui, &worker, "toggle_blank_card");
    dispatch_action(&w, &mut ui, &worker, "toggle_fold_principal");
    dispatch_action(&w, &mut ui, &worker, "toggle_prin_kind");
    w.set_prin_name("上项目人员".into());
    w.set_prin_id_num("110101199001019999".into());
    w.set_prin_extra("工行,A,A".into());
    w.set_ref_purpose("deadbeef|旧引用".into());
    w.set_review_reason("旧复核理由".into());

    w.set_project_id("p_clean_2026".into());
    step(&w, &mut ui, &worker, "project_create");
    assert!(w.get_filter_query().is_empty());
    assert!(w.get_filter_date_from().is_empty());
    assert!(w.get_filter_date_to().is_empty());
    assert!(w.get_filter_min_amt().is_empty());
    assert!(w.get_filter_max_amt().is_empty());
    assert!(!w.get_blank_card_only());
    assert!(!w.get_fold_by_principal());
    assert_eq!(ui.filter, GraphFilter::default());
    assert!(w.get_prin_name().is_empty());
    assert!(w.get_prin_id_num().is_empty());
    assert!(w.get_prin_extra().is_empty());
    assert!(!w.get_prin_is_org());
    assert!(!ui.prin_is_org);
    assert!(w.get_ref_purpose().is_empty());
    assert!(w.get_review_reason().is_empty());
    assert!(w.get_task_name().is_empty());
    assert!(w.get_anchor_id().is_empty());
    assert!(ui.active_task_name.is_empty());
    assert!(ui.active_task_events.is_none());
    assert_eq!(ui.layout_state.pinned_count(), 0);
    assert!(!ui.layout_state.can_undo());
    assert!(ui.hidden_nodes.is_empty());

    worker.shutdown();
    let _ = std::fs::remove_file(&db_path);
}

/// P4.5 第二步独立验收：正式主窗口接入真实 worker/project/scene/表格，验证：
/// 1. 零模拟标识污染；
/// 2. 拖动并固定节点 + 选中真实交易行 + 调整列宽与独立字号 + 缩放；
/// 3. 依次切换上下/左右/画布全屏/流水全屏/Esc还原/窗口全屏/管理页返回：选中对象、固定坐标、视口、列宽均严格保持；
/// 4. 分隔线拖动绝不触发节点拖动，缩放后点击命中准确；
/// 5. 本机布局偏好跨重启持久化且不含口令或证据。
#[test]
fn p45_formal_workbench_split_fullscreen_prefs_and_context_preservation() {
    use slint::Model;

    let prefs_file = std::env::temp_dir().join(format!(
        "shenqianqian-p45-prefs-{}-{}.ini",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&prefs_file);
    std::env::set_var("SHENQIANQIAN_PREFS_PATH", &prefs_file);

    let font_info = demo_font();
    let (_slint_guard, w, _win) = init_test_slint_desk();
    let mut ui = UiState::new("离屏P4.5正式验收".into(), font_info);
    sync_workbench_chrome(&w, &ui);
    let (tx, rx) = std::sync::mpsc::channel::<Response>();
    let mut worker = WorkerHandle::spawn(move |resp| {
        let _ = tx.send(resp);
    });

    let step = |w: &Desk, ui: &mut UiState, worker: &WorkerHandle, action: &str| {
        dispatch_action(w, ui, worker, action);
        let resp = rx.recv().unwrap();
        apply_response(w, ui, resp);
    };

    step(&w, &mut ui, &worker, "db_demo");
    assert!(!w.get_mode_label().contains("模拟"));
    assert!(w.get_table_rows().row_count() == 4);

    // 1. 拖动并固定节点 A，并主动缩放画布
    let a0 = ui.scene.node_by_id("A").unwrap().clone();
    let (a_sx, a_sy) = ui.viewport.world_to_screen(a0.wx, a0.wy);
    handle_canvas_pointer(&w, &mut ui, "down", a_sx, a_sy);
    handle_canvas_pointer(&w, &mut ui, "move", a_sx + 38.0, a_sy - 16.0);
    handle_canvas_pointer(&w, &mut ui, "up", a_sx + 38.0, a_sy - 16.0);
    let pinned_a = ui.layout_state.pinned_positions["A"];
    dispatch_action(&w, &mut ui, &worker, "zoom_in");
    let saved_zoom = ui.viewport.zoom;
    let saved_pan_x = ui.viewport.pan_x;
    let saved_pan_y = ui.viewport.pan_y;

    // 2. 选中真实表格中的 A->B 60万交易行，并调整列宽和表格字号
    let target_eid = ui
        .last_snapshot
        .as_ref()
        .unwrap()
        .events
        .iter()
        .find(|e| e.row.src == "A" && e.row.dst == "B")
        .unwrap()
        .stable_event_id();
    handle_select_table_row(&w, &mut ui, &target_eid);
    assert_eq!(
        ui.selected_table_event_id.as_deref(),
        Some(target_eid.as_str())
    );
    assert!(w.get_detail().contains("700000.00 元"));

    let orig_w0 = ui.col_widths[0];
    handle_col_resize(&w, &mut ui, 0, 28.0);
    assert_eq!(ui.col_widths[0], orig_w0 + 28);
    dispatch_action(&w, &mut ui, &worker, "table_font_inc");
    assert_eq!(ui.table_font_size, 13);

    // 3. 分隔线拖动：改变分栏比例，且节点 A 的固定坐标分毫不差（绝不触发节点拖动！）
    handle_splitter_drag(&w, &mut ui, "down", 0.0, 200.0);
    handle_splitter_drag(&w, &mut ui, "move", 0.0, 260.0);
    handle_splitter_drag(&w, &mut ui, "up", 0.0, 260.0);
    assert!((ui.split_ratio - 0.54).abs() > 0.02);
    assert!((ui.layout_state.pinned_positions["A"].0 - pinned_a.0).abs() < 1e-4);
    assert!((ui.layout_state.pinned_positions["A"].1 - pinned_a.1).abs() < 1e-4);
    handle_splitter_reset(&w, &mut ui);
    assert!((ui.split_ratio - 0.54).abs() < 1e-4);

    // 4. 依次切换左右 -> 画布全屏 -> 流水全屏 -> Esc 还原 -> 窗口全屏 -> Esc 退出 -> 管理页返回
    dispatch_action(&w, &mut ui, &worker, "layout_lr");
    handle_canvas_resized(&w, &mut ui, 540, 680);
    assert_eq!(w.get_split_mode(), 1);
    assert_eq!(ui.left_nav_mode, 1);

    dispatch_action(&w, &mut ui, &worker, "layout_canvas_full");
    handle_canvas_resized(&w, &mut ui, 980, 720);
    assert_eq!(w.get_split_mode(), 2);

    dispatch_action(&w, &mut ui, &worker, "layout_table_full");
    assert_eq!(w.get_split_mode(), 3);

    dispatch_action(&w, &mut ui, &worker, "escape_restore");
    assert_eq!(w.get_split_mode(), 1, "Esc 应回到上次常规分栏模式（左右）");

    dispatch_action(&w, &mut ui, &worker, "window_fullscreen_toggle");
    assert!(w.get_window_fullscreen());
    assert_eq!(w.get_left_nav_mode(), 2);
    assert!(!w.get_right_drawer_open());
    dispatch_action(&w, &mut ui, &worker, "escape_restore");
    assert!(!w.get_window_fullscreen());
    assert!(w.get_right_drawer_open());

    dispatch_action(&w, &mut ui, &worker, "nav_ledgers");
    assert_eq!(w.get_nav_page(), 2);
    dispatch_action(&w, &mut ui, &worker, "back_to_analysis");
    assert_eq!(w.get_nav_page(), 0);

    // 关键断言：经过全套布局/全屏/管理页切换后，选中行、固定点、视口缩放平移与列宽均完整保留！
    assert_eq!(
        ui.selected_table_event_id.as_deref(),
        Some(target_eid.as_str())
    );
    assert!((ui.layout_state.pinned_positions["A"].0 - pinned_a.0).abs() < 1e-4);
    assert!((ui.layout_state.pinned_positions["A"].1 - pinned_a.1).abs() < 1e-4);
    assert!((ui.viewport.zoom - saved_zoom).abs() < 1e-4);
    assert!((ui.viewport.pan_x - saved_pan_x).abs() < 1e-3);
    assert!((ui.viewport.pan_y - saved_pan_y).abs() < 1e-3);
    assert_eq!(ui.col_widths[0], orig_w0 + 28);

    // 缩放后命中测试准确
    let a_now = ui.scene.node_by_id("A").unwrap().clone();
    let (hit_x, hit_y) = ui.viewport.world_to_screen(a_now.wx, a_now.wy);
    assert_eq!(
        ui.scene.hit_test(&ui.viewport, hit_x, hit_y),
        Some(HitTarget::Node { id: "A".into() })
    );

    // 5. 本机偏好跨重启持久化（绝不保存口令或流水证据）
    let reloaded = WorkbenchPrefs::load();
    assert_eq!(reloaded.split_mode, 1);
    assert_eq!(reloaded.table_font_size, 13);
    assert_eq!(reloaded.col_widths[0], orig_w0 + 28);
    let raw_prefs = std::fs::read_to_string(&prefs_file).unwrap();
    assert!(!raw_prefs.contains("700000"));
    assert!(!raw_prefs.contains("db_key="));
    assert!(!raw_prefs.contains("password="));

    worker.shutdown();
    std::env::remove_var("SHENQIANQIAN_PREFS_PATH");
    let _ = std::fs::remove_file(&prefs_file);
}

/// P4.6 独立 UI 验收测试：全程无需手输任何内部 ID（prin-/acct-/card-/batch_hash 前缀），
/// 验证：新建项目、导入 A、余额断点 bad.xlsx 拦截且取消无写入、点击选择人员/账户/卡核实身份、
/// 仅核实后才允许主体折叠、撤销核实后恢复分列并留痕、跨项目严格隔离、按需目录勾选引用与解除引用。
#[test]
fn p46_management_no_internal_ids_and_strong_identity_ui_flow() {
    use slint::Model;

    let db_path = std::env::temp_dir().join(format!(
        "shenqianqian-p46-ui-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&db_path);
    let key = "p46-ui-synthetic-key";

    let font_info = demo_font();
    let (_slint_guard, w, _win) = init_test_slint_desk();
    let mut ui =
        UiState::new_with_prefs("离屏P4.6验收".into(), font_info, WorkbenchPrefs::default());
    sync_workbench_chrome(&w, &ui);
    let (tx, rx) = std::sync::mpsc::channel::<Response>();
    let mut worker = WorkerHandle::spawn(move |resp| {
        let _ = tx.send(resp);
    });

    let step = |w: &Desk, ui: &mut UiState, worker: &WorkerHandle, action: &str| {
        dispatch_action(w, ui, worker, action);
        let resp = rx.recv().unwrap();
        apply_response(w, ui, resp);
    };
    let step_item = |w: &Desk, ui: &mut UiState, worker: &WorkerHandle, kind: &str, k: &str| {
        handle_item_action(w, ui, worker, kind, k);
        let resp = rx.recv().unwrap();
        apply_response(w, ui, resp);
    };

    // 1. 新建加密库（不自动灌入 A）
    w.set_db_path(db_path.to_string_lossy().as_ref().into());
    w.set_db_key(key.into());
    step(&w, &mut ui, &worker, "db_create");
    assert!(w.get_is_persistent_db());
    assert!(w.get_stats().contains("观察 0"));

    // 2. 在项目管理页仅填可读名称新建项目（不手输内部 ID，自动生成 ID）
    dispatch_action(&w, &mut ui, &worker, "nav_projects");
    w.set_project_id("".into());
    w.set_new_project_name("2025涉农补贴专项".into());
    w.set_new_project_year("2025".into());
    w.set_new_project_desc("P4.6免ID验收项目".into());
    step(&w, &mut ui, &worker, "project_create");
    let proj_a_id = ui.last_snapshot.as_ref().unwrap().active_project_id.clone();
    assert_ne!(proj_a_id, DEFAULT_PROJECT_ID);
    assert!(w.get_active_project_label().contains("2025涉农补贴专项"));

    // 3. 在流水管理页导入 A，检查 bad.xlsx 余额异常被拦截且取消无写入
    dispatch_action(&w, &mut ui, &worker, "nav_ledgers");
    step(&w, &mut ui, &worker, "preview_a");
    assert!(w.get_preview_ready());
    step(&w, &mut ui, &worker, "commit");
    assert_eq!(w.get_batch_list().row_count(), 1);
    assert_eq!(
        w.get_batch_list().row_data(0).unwrap().filename.as_str(),
        "A.xlsx",
        "新导入批次必须直接显示原文件名"
    );
    assert!(
        w.get_anchor_summary().contains("1000000.00 元"),
        "应展示人类可读入账起点摘要而非内部哈希：{}",
        w.get_anchor_summary()
    );
    assert!(w.get_stats().contains("观察 4"));

    let bad_path = probe::resolve_fixture("bad.xlsx");
    w.set_source(bad_path.to_string_lossy().as_ref().into());
    step(&w, &mut ui, &worker, "preview");
    assert!(!w.get_preview_ready(), "bad.xlsx 余额断点必须整批拦截");
    assert!(w.get_detail().contains("余额断点") || w.get_detail().contains("BALANCE_BREAK"));
    assert!(w.get_stats().contains("观察 4"));

    // 4. 在人员信息库：登记主体与账户（纯表单 + 点选，零内部 ID 输入），验证强身份核实前后折叠与撤销
    dispatch_action(&w, &mut ui, &worker, "nav_personnel");
    w.set_prin_name("宏远联合社".into());
    dispatch_action(&w, &mut ui, &worker, "toggle_prin_kind"); // 机构
    w.set_prin_id_num("91110000MA0099999X".into());
    w.set_prin_basis("工商执照与开户回单".into());
    step(&w, &mut ui, &worker, "prin_register");
    assert_eq!(w.get_principal_list().row_count(), 1);
    assert!(
        !w.get_principal_list()
            .row_data(0)
            .unwrap()
            .identity_verified
    );

    w.set_acct_bank_input("农业银行".into());
    w.set_acct_key_input("A".into());
    w.set_acct_master_input("A".into());
    step(&w, &mut ui, &worker, "register_account_form");
    assert_eq!(w.get_account_list().row_count(), 1);
    assert!(!w.get_account_list().row_data(0).unwrap().identity_verified);

    let folded_key =
        trace_core::graph::principal_node_key(&ui.last_snapshot.as_ref().unwrap().principals[0].id);
    // 未核实身份前按主体折叠不得折成「宏远联合社[主体]」
    dispatch_action(&w, &mut ui, &worker, "toggle_fold_principal");
    assert!(ui.scene.node_by_id(&folded_key).is_none());

    // 点击「人工核实身份」与「核实账户归属」（自动作用于当前选中行，零内部 ID 输入！）
    step(&w, &mut ui, &worker, "verify_selected_principal");
    assert!(
        w.get_principal_list()
            .row_data(0)
            .unwrap()
            .identity_verified
    );
    step(&w, &mut ui, &worker, "verify_selected_account");
    assert!(w.get_account_list().row_data(0).unwrap().identity_verified);
    assert!(
        ui.scene.node_by_id(&folded_key).is_some(),
        "核实身份与账户归属后主体折叠生效"
    );

    // 撤销账户归属核实 -> 恢复分列且写入身份留痕
    w.set_identity_revoke_reason("核实底档变更".into());
    step(&w, &mut ui, &worker, "unlink_selected_account");
    assert!(ui.scene.node_by_id(&folded_key).is_none());
    assert!(ui.scene.node_by_id("A").is_some());
    assert!(!ui
        .last_snapshot
        .as_ref()
        .unwrap()
        .identity_history
        .is_empty());

    // 5. 新建第二个项目 -> 严禁串用首项目任何流水或人员 -> 按需拉目录勾选引用 -> 解除引用（首项目不受影响）
    dispatch_action(&w, &mut ui, &worker, "nav_projects");
    w.set_project_id("".into());
    w.set_new_project_name("2026延伸核查".into());
    w.set_new_project_year("2026".into());
    step(&w, &mut ui, &worker, "project_create");
    assert!(w.get_stats().contains("观察 0"));
    assert_eq!(w.get_principal_list().row_count(), 0);
    assert_eq!(w.get_batch_list().row_count(), 0);

    dispatch_action(&w, &mut ui, &worker, "nav_ledgers");
    step(&w, &mut ui, &worker, "project_list");
    assert_eq!(w.get_catalog_list().row_count(), 1);
    assert!(w.get_catalog_list().row_data(0).unwrap().checked);

    w.set_ref_purpose("2026延伸核查历史流向".into());
    step(&w, &mut ui, &worker, "ref_preview_checked");
    assert!(w.get_ref_preview_ready());
    step(&w, &mut ui, &worker, "ref_confirm");
    assert_eq!(w.get_batch_list().row_count(), 1);
    assert!(w.get_stats().contains("观察 4"));

    // 两次点击「解除引用」（第一次预检影响，第二次确认解除）
    step(&w, &mut ui, &worker, "unlink_selected");
    assert!(w.get_unlink_armed());
    step(&w, &mut ui, &worker, "unlink_selected");
    assert_eq!(w.get_batch_list().row_count(), 0);
    assert!(w.get_stats().contains("观察 0"));

    // 通过项目列表点击切换回首项目（不手输项目 ID），验证首项目数据毫发无损！
    step_item(&w, &mut ui, &worker, "switch_project", &proj_a_id);
    assert_eq!(w.get_batch_list().row_count(), 1);
    assert!(w.get_stats().contains("观察 4"));
    assert_eq!(w.get_principal_list().row_count(), 1);

    worker.shutdown();
    let _ = std::fs::remove_file(&db_path);
}

#[cfg(test)]
mod interaction_tests;
