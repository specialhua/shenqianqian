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
    cents, project_three_tier_with_identity, yuan, CardFilter, Event, GraphFilter, GraphProjection,
    ReviewKind,
};
use trace_store::{Res, TaskCanvasState, DEFAULT_PROJECT_ID};
use worker::{
    Command, ImportIdentityDecision, Request, Response, ResponseBody, ResponseGuard, Snapshot,
    WorkerHandle,
};

const CANVAS_W: i32 = 1112;
const CANVAS_H: i32 = 256;
const CANVAS_H_MAX: i32 = 680;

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
 title: "审钱钱 (shenqianqian) · 财政资金追踪 · 跨年项目、人员库与关系图查证";
 width: 1160px; height: 836px; background:#f2f5f8;
 in property <image> links;
 in property <[Mark]> marks;
 in property <string> stats;
 in property <string> tier-stats: "全项目：0笔 0.00元  |  筛选：0笔 0.00元  |  画布已绘制：0笔 0.00元（0点/0边）";
 in property <string> mode-label: "内存演示（关闭清空）";
 in property <string> detail-title: "证据、导入预检、人员库与任务差异 · 点击节点/金额查看原行，拖动节点固定坐标";
 in property <string> cand-label: "候选 0/0";
 in property <string> sheet-label: "表 0/0";
 in property <string> zoom-label: "100%";
 in property <string> hidden-label: "显全部";
 in property <bool> preview-ready: false;
 in property <bool> import-merge-ready: false;
 in property <bool> ref-preview-ready: false;
 in property <bool> mapping-ready: false;
 in property <bool> mapping-reverse: false;
 in property <bool> cand-ready: false;
 in property <bool> can-undo: false;
 in property <bool> has-batch: false;
 in property <bool> delete-armed: false;
 in property <bool> unlink-armed: false;
 in property <bool> pending-merge-ready: false;
 in property <bool> prin-is-org: false;
 in property <bool> blank-card-only: false;
 in property <bool> fold-by-principal: false;
 in property <bool> task-needs-refresh: false;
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
 in-out property <string> project-id: "default";
 in-out property <string> ref-purpose;
 in-out property <string> prin-name;
 in-out property <string> prin-id-num;
 in-out property <string> prin-extra;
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

 Rectangle {x:0px; y:0px; width:100%; height:44px; background:#16364f;
 Text {x:24px; y:7px; color:white; text:"审钱钱"; font-size:21px; font-weight:700;}
 Text {x:102px; y:13px; color:#93d4ce; text:root.mode-label; font-size:12px;}
 Text {x:520px; y:13px; color:white; text:root.stats; font-size:12px;}
 }

 // 第 1 行：持久加密工作库（新建 / 解锁 / 切回内存演示），口令严格遮蔽
 HorizontalLayout {x:24px; y:48px; width:1112px; height:24px; spacing:5px; visible:!root.canvas-maximized;
 LineEdit {text <=> root.db-path; placeholder-text:"加密工作库路径（如 ~/shenqianqian-work/test.db）"; horizontal-stretch:2;}
 LineEdit {text <=> root.db-key; input-type: InputType.password; placeholder-text:"库口令（遮蔽输入，错误口令不覆盖文件）"; horizontal-stretch:1;}
 Button {text:"新建加密库"; enabled:!root.busy; clicked=>{root.action("db_create");}}
 Button {text:"解锁加密库"; enabled:!root.busy; clicked=>{root.action("db_unlock");}}
 Button {text:"内存演示"; enabled:!root.busy; clicked=>{root.action("db_demo");}}
 }

 // 第 2 行：P4 跨年项目隔离、显式引用历史批次（先预检来源/期间/用途再确认）与解除引用（与物理删除严格分开）
 HorizontalLayout {x:24px; y:76px; width:1112px; height:24px; spacing:5px; visible:!root.canvas-maximized;
 LineEdit {text <=> root.project-id; placeholder-text:"项目ID(如 p2026)"; width:112px;}
 Button {text:"切项目"; enabled:!root.busy; clicked=>{root.action("project_switch");}}
 Button {text:"建项目"; enabled:!root.busy; clicked=>{root.action("project_create");}}
 Button {text:"项目清单"; enabled:!root.busy; clicked=>{root.action("project_list");}}
 LineEdit {text <=> root.ref-purpose; placeholder-text:"必填：唯一批次前缀|引用目的（严禁空前缀或歧义前缀）"; horizontal-stretch:2;}
 Button {text:"预检引用"; enabled:!root.busy; clicked=>{root.action("ref_preview");}}
 Button {text:"确认引用"; enabled:!root.busy && root.ref-preview-ready; clicked=>{root.action("ref_confirm");}}
 Button {text: root.unlink-armed ? "确认解除引用" : "解除末批引用"; enabled:!root.busy && root.has-batch; clicked=>{root.action("unlink_last");}}
 }

 // 第 3 行：P4 四级人员库（自然人/机构、证件仅加密保存与脱敏展示、同证人工确认/拒绝归并、账号卡/人解绑撤销）
 HorizontalLayout {x:24px; y:104px; width:1112px; height:24px; spacing:5px; visible:!root.canvas-maximized;
 Button {text: root.prin-is-org ? "机构" : "自然人"; width:56px; enabled:!root.busy; clicked=>{root.action("toggle_prin_kind");}}
 LineEdit {text <=> root.prin-name; placeholder-text:"姓名/机构名"; width:108px;}
 LineEdit {text <=> root.prin-id-num; input-type: InputType.password; placeholder-text:"证件/信用码(遮蔽)"; width:136px;}
 LineEdit {text <=> root.prin-extra; placeholder-text:"银行,账簿,主号 / 补主号:账ID=主号 / 确认卡:卡ID / 撤销卡:卡ID / 解绑人:账ID"; horizontal-stretch:2;}
 Button {text:"登记"; enabled:!root.busy; clicked=>{root.action("prin_register");}}
 Button {text:"确认归并"; enabled:!root.busy && root.pending-merge-ready; clicked=>{root.action("prin_confirm_merge");}}
 Button {text:"拒归并"; enabled:!root.busy && root.pending-merge-ready; clicked=>{root.action("prin_reject_merge");}}
 Button {text:"人账卡"; enabled:!root.busy; clicked=>{root.action("acct_card_op");}}
 Button {text:"人员库"; enabled:!root.busy; clicked=>{root.action("prin_show");}}
 }

 // 第 4 行：标准表 / 银行原始表（XLSX / XLS / CSV）导入前预检 / 确认（含开户页同证件归并/拒绝确认） / 取消
 HorizontalLayout {x:24px; y:132px; width:1112px; height:24px; spacing:5px; visible:!root.canvas-maximized;
 LineEdit {text <=> root.source; placeholder-text:"标准 XLSX 或银行原始 XLSX / XLS / CSV 路径"; horizontal-stretch:2;}
 Button {text:"预览导入"; enabled:!root.busy; clicked=>{root.action("preview");}}
 Button {text:"预检 A"; enabled:!root.busy; clicked=>{root.action("preview_a");}}
 Button {text:"预检 B"; enabled:!root.busy; clicked=>{root.action("preview_b");}}
 Button {text:"确认写入"; enabled:!root.busy && root.preview-ready && !root.import-merge-ready; clicked=>{root.action("commit");}}
 Button {text:"写入并归并"; enabled:!root.busy && root.preview-ready && root.import-merge-ready; clicked=>{root.action("commit_merge");}}
 Button {text:"写入(拒归并)"; enabled:!root.busy && root.preview-ready && root.import-merge-ready; clicked=>{root.action("commit_reject_merge");}}
 Button {text:"取消导入"; enabled:!root.busy && (root.preview-ready || root.mapping-ready); clicked=>{root.action("cancel");}}
 Button {text:"隔离待核"; enabled:!root.busy; clicked=>{root.action("quarantine");}}
 Button {text:"全部关系"; enabled:!root.busy; clicked=>{root.action("all");}}
 }

 // 第 5 行：P2.5 银行原始电子表格引导映射与主体身份核对
 HorizontalLayout {x:24px; y:160px; width:1112px; height:24px; spacing:5px; visible:!root.canvas-maximized;
 Button {text:"切表"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_next_sheet");}}
 Text {text:root.sheet-label; vertical-alignment:center; color:#224861; font-size:12px; width:46px;}
 LineEdit {text <=> root.map-owner; enabled:root.mapping-ready; placeholder-text:"主账号/卡号"; horizontal-stretch:2;}
 LineEdit {text <=> root.map-owner-name; enabled:root.mapping-ready; placeholder-text:"本方户名"; horizontal-stretch:1;}
 LineEdit {text <=> root.map-owner-cards; enabled:root.mapping-ready; placeholder-text:"关联卡号(多卡须显式填入)"; horizontal-stretch:2;}
 LineEdit {text <=> root.map-overrides; enabled:root.mapping-ready; placeholder-text:"列微调(如 dir=14)"; horizontal-stretch:1;}
 Button {text: root.mapping-reverse ? "倒序:开" : "倒序:关"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_toggle_rev");}}
 Button {text:"刷新"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_refresh");}}
 Button {text:"按映射预检"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_confirm");}}
 Button {text:"存标准表"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_export");}}
 }

 // 第 6 行：P2 多候选并列复核
 HorizontalLayout {x:24px; y:188px; width:1112px; height:24px; spacing:5px; visible:!root.canvas-maximized;
 Button {text:"查看候选"; enabled:!root.busy; clicked=>{root.action("review");}}
 Button {text:"上一对"; enabled:!root.busy && root.cand-ready; clicked=>{root.action("cand_prev");}}
 Button {text:"下一对"; enabled:!root.busy && root.cand-ready; clicked=>{root.action("cand_next");}}
 Text {text:root.cand-label; vertical-alignment:center; color:#224861; font-size:12px; width:64px;}
 LineEdit {text <=> root.review-reason; placeholder-text:"复核理由（可选，随复核决定持久保存）"; horizontal-stretch:2;}
 Button {text:"确认同一笔"; enabled:!root.busy && root.cand-ready; clicked=>{root.action("confirm");}}
 Button {text:"标为不同笔"; enabled:!root.busy && root.cand-ready; clicked=>{root.action("distinct");}}
 Button {text:"撤销复核"; enabled:!root.busy && root.can-undo; clicked=>{root.action("undo_review");}}
 }

 // 第 7 行：P4 持久任务（固定范围/影响预检/重跑差异/单任务画布保存）+ 物理删除 + P0 诊断
 HorizontalLayout {x:24px; y:216px; width:1112px; height:24px; spacing:5px; visible:!root.canvas-maximized;
 LineEdit {text <=> root.task-name; placeholder-text:"任务名"; width:84px;}
 LineEdit {text <=> root.anchor-id; placeholder-text:"锚点行 ID（批次摘要:物理行号）"; horizontal-stretch:2;}
 Button {text:"保存锚点"; enabled:!root.busy; clicked=>{root.action("task_save");}}
 Button {text: root.task-needs-refresh ? "影响预检*" : "影响预检"; enabled:!root.busy; clicked=>{root.action("task_impact");}}
 Button {text:"运行任务"; enabled:!root.busy; clicked=>{root.action("task_run");}}
 Button {text:"存画布"; enabled:!root.busy; clicked=>{root.action("canvas_save");}}
 Button {text: root.delete-armed ? "确认物理删末批" : "删末批"; enabled:!root.busy && root.has-batch; clicked=>{root.action("delete_last");}}
 Button {text:"环境诊断"; enabled:!root.busy; clicked=>{root.action("probe");}}
 Button {text:"加密库自检"; enabled:!root.busy; clicked=>{root.action("crypto");}}
 }

 // 第 8 行：P3.1 / P4 组合筛选（含无卡账户级单筛与按已确认人员折叠视图）
 HorizontalLayout {x:24px; y: root.canvas-maximized ? 48px : 244px; width:1112px; height:24px; spacing:5px;
 LineEdit {text <=> root.filter-query; placeholder-text:"筛选 账号/户名/参考号/摘要（绝不用姓名连边）"; horizontal-stretch:3;}
 LineEdit {text <=> root.filter-date-from; placeholder-text:"起日 YYYY-MM-DD"; width:104px;}
 LineEdit {text <=> root.filter-date-to; placeholder-text:"止日 YYYY-MM-DD"; width:104px;}
 LineEdit {text <=> root.filter-min-amt; placeholder-text:"最小元"; width:72px;}
 LineEdit {text <=> root.filter-max-amt; placeholder-text:"最大元"; width:72px;}
 Button {text:"筛选"; enabled:!root.busy; clicked=>{root.action("filter_apply");}}
 Button {text:"清筛选"; enabled:!root.busy; clicked=>{root.action("filter_clear");}}
 Button {text: root.blank-card-only ? "空卡筛:开" : "空卡筛:关"; enabled:!root.busy; clicked=>{root.action("toggle_blank_card");}}
 Button {text: root.fold-by-principal ? "按人折叠:开" : "按人折叠:关"; enabled:!root.busy; clicked=>{root.action("toggle_fold_principal");}}
 }

 // 第 9 行：P3.1 节点显隐、单点/全部解固、撤销移动、主动整理布局、缩放与画布最大化/恢复
 HorizontalLayout {x:24px; y: root.canvas-maximized ? 76px : 272px; width:1112px; height:24px; spacing:5px;
 Button {text:"隐节点"; enabled:!root.busy && root.can-hide-node; clicked=>{root.action("hide_node");}}
 Button {text:root.hidden-label; enabled:!root.busy && root.has-hidden-nodes; clicked=>{root.action("show_all_nodes");}}
 Button {text:"解固此点"; enabled:!root.busy && root.can-unpin-node; clicked=>{root.action("unpin_node");}}
 Button {text:"全解固"; enabled:!root.busy && root.has-pinned-nodes; clicked=>{root.action("unpin_all");}}
 Button {text:"撤销移动"; enabled:!root.busy && root.can-undo-move; clicked=>{root.action("undo_move");}}
 Button {text:"整理布局"; enabled:!root.busy; clicked=>{root.action("tidy_layout");}}
 Rectangle {horizontal-stretch:1; background:transparent;}
 Button {text:"-"; width:28px; enabled:!root.busy; clicked=>{root.action("zoom_out");}}
 Button {text:root.zoom-label; width:54px; enabled:!root.busy; clicked=>{root.action("zoom_reset");}}
 Button {text:"+"; width:28px; enabled:!root.busy; clicked=>{root.action("zoom_in");}}
 Button {text: root.canvas-maximized ? "恢复画布" : "最大化画布"; enabled:!root.busy; clicked=>{root.action("toggle_canvas_max");}}
 }

 // 关系图画布区（支持碰撞体自由拖动、偏移保持、滚轮定点缩放、单击下钻与单任务画布持久化）
 Rectangle {x:24px; y: root.canvas-maximized ? 104px : 300px; width:1112px; height: root.canvas-maximized ? 680px : 256px; background:white; border-radius:8px; border-width:1px; border-color:#d5e1e8; clip:true;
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
 Text {x:26px; y: root.canvas-maximized ? 790px : 560px; width:1108px; height:18px; text:root.tier-stats; font-size:12px; color:#105369; font-weight:600; overflow:elide;}
 Text {x:26px; y:580px; width:1108px; height:18px; text:root.detail-title; font-size:13px; color:#224861; overflow:elide; visible:!root.canvas-maximized;}
 TextEdit {x:24px; y:600px; width:1112px; height:226px; text:root.detail; read-only:true; visible:!root.canvas-maximized;}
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
    staged_import_merge_principal_id: Option<String>,
    staged_ref_seq: Option<u64>,
    staged_mapping_seq: Option<u64>,
    mapping_sheet_count: usize,
    mapping_selected_sheet: usize,
    mapping_reverse: bool,
    last_snapshot: Option<Snapshot>,
    active_task_events: Option<Vec<Event>>,
    active_task_name: String,
    selected_candidate: usize,
    last_batch_hash: Option<String>,
    last_batch_owner: String,
    delete_armed_hash: Option<String>,
    unlink_armed_hash: Option<String>,
    pending_merge_principal_id: Option<String>,
    prin_is_org: bool,
    // P3 / P3.1 / P4 独立视图状态与投影/详情缓存（拖动仅更新几何，不重跑投影或扫描事件）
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
            staged_import_merge_principal_id: None,
            staged_ref_seq: None,
            staged_mapping_seq: None,
            mapping_sheet_count: 0,
            mapping_selected_sheet: 0,
            mapping_reverse: false,
            last_snapshot: None,
            active_task_events: None,
            active_task_name: String::new(),
            selected_candidate: 0,
            last_batch_hash: None,
            last_batch_owner: String::new(),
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
            node_detail_cache: BTreeMap::new(),
            edge_detail_cache: BTreeMap::new(),
            selected: None,
            canvas_maximized: false,
            drag: DragMode::None,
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
            selected_events: Vec::new(),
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
    w.set_blank_card_only(ui.filter.card_filter == CardFilter::BlankCardOnly);
    w.set_fold_by_principal(ui.filter.fold_by_principal);
}

/// 重建三层投影与纯 Rust 场景（仅在数据/任务/筛选/显隐变化时调用，保持所有已固定节点坐标不变）。
fn rebuild_graph_view(w: &Desk, ui: &mut UiState, refit_viewport: bool) {
    let (batch_len, row_count, quarantined_len, cand_len, proj) = {
        let Some(snap) = ui.last_snapshot.as_ref() else {
            return;
        };
        let proj = project_three_tier_with_identity(
            &snap.events,
            ui.active_task_events.as_deref(),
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

fn clear_project_ui_state(w: &Desk, ui: &mut UiState, had_prev_snapshot: bool, is_db_switch: bool) {
    w.set_anchor_id("".into());
    if had_prev_snapshot {
        w.set_task_name("".into());
    }
    if is_db_switch {
        w.set_db_key("".into());
    }
    // 清除上一项目的筛选、人员输入、跨项目引用、复核理由、映射框与画布交互残留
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

    w.set_ref_purpose("".into());
    w.set_review_reason("".into());
    w.set_map_owner("".into());
    w.set_map_owner_name("".into());
    w.set_map_owner_cards("".into());
    w.set_map_overrides("".into());

    ui.selected_candidate = 0;
    ui.hidden_nodes.clear();
    ui.layout_state.clear_all();
    ui.selected = None;
    ui.drag = DragMode::None;
    ui.node_detail_cache.clear();
    ui.edge_detail_cache.clear();
    ui.active_task_name.clear();
    ui.active_task_events = None;
}

fn render_snapshot(
    w: &Desk,
    ui: &mut UiState,
    snap: &Snapshot,
    task_events: Option<Vec<Event>>,
    refit_viewport: bool,
) {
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

    // 显示当前激活任务或所选任务的真实锚点，而非总是覆盖为首个任务的锚点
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
        w.set_anchor_id(matched_task.anchor.as_deref().unwrap_or("").into());
    } else if w.get_anchor_id().trim().is_empty() {
        if let Some(anchor) = &snap.first_inflow_row_id {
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
    // DiagnosticText 可能来自删除/解除引用影响预估，此时保留 armed 状态以支持二次点击确认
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
            // 保持 active_task_name 与当前视图投影（任务 vs 全部关系）严格一致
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

            let mut cleared_for_task_switch = false;
            let has_restored = if let Some(ref canvas) = restored_canvas {
                ui.apply_restored_canvas(canvas);
                true
            } else {
                // 同项目任务切换且目标无已存画布时，清空上一任务/已存项目画布的固定点、隐藏点与撤销栈；
                // 保留「首次在无已存画布的项目视图中拖动节点后保存并首跑任务」的操作习惯。
                if task_changed
                    && (!prev_task_name.is_empty() || snapshot.saved_project_canvas.is_some())
                {
                    ui.layout_state.clear_all();
                    ui.hidden_nodes.clear();
                    ui.selected = None;
                    ui.drag = DragMode::None;
                    ui.filter.fold_by_principal = false;
                    cleared_for_task_switch = true;
                }
                false
            };
            let has_task = task_events.is_some();
            // 若恢复了持久化的单任务/项目画布，则严格保持保存的缩放、平移、隐藏点与固定坐标，不覆盖视口！
            let should_refit = !has_restored
                && (is_switch || cleared_for_task_switch || ui.layout_state.pinned_count() == 0);
            render_snapshot(w, ui, &snapshot, task_events, should_refit);
            if let Some(diff) = run_diff {
                message = format!("{}\n{message}", diff.format_report());
            }
            if ui.scene.truncation.truncated {
                message.push('\n');
                message.push_str(&ui.scene.truncation.reason);
            }
            let title = if has_task {
                "P4 任务重跑与真实差异（保留历史快照与稳定事件 ID；单任务画布可持久化）"
            } else if review_mode {
                "多候选并列复核 · 选任意候选填理由后点「确认同一笔」「标为不同笔」或「撤销复核」"
            } else if pending_merge_principal_id.is_some() {
                "人员库同证件号人工确认 · 绝不静默合并，请核对后点「确认归并」"
            } else {
                "证据、项目与人员库回执 · 点击节点/金额查看原行，拖动节点固定坐标"
            };
            w.set_detail_title(title.into());
            w.set_detail(message.into());
        }
        Ok(ResponseBody::CanvasSaved { snapshot, message }) => {
            // 同任务或项目视图保存画布：仅刷新元数据与修订号，严格保持当前任务投影、隐藏点、固定点与视口不变！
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
            ui.last_snapshot = Some(snapshot);
            sync_candidate_controls(w, ui);
            w.set_detail_title("画布视图已持久化（保持当前任务投影与视口不变）".into());
            w.set_detail(message.into());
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
            render_snapshot(w, ui, &snapshot, ui.active_task_events.clone(), false);
            let dup_tag = if duplicate_in_db {
                "重复批次（确认无新增）"
            } else {
                "尚未写入"
            };
            let title = if let Some((_, pname)) = same_id_principal {
                format!(
                    "开户页同证件命中已有主体「{pname}」· 请人工显式点「写入并归并」或「写入(拒归并)」"
                )
            } else {
                format!(
                    "导入前预检（本方 {} · 有效 {} / 隔离 {} · {dup_tag}）· 请点「确认写入」或「取消导入」",
                    summary.owner, summary.row_count, summary.quarantined_count
                )
            };
            w.set_detail_title(title.into());
            w.set_detail(message.into());
        }
        Ok(ResponseBody::ReferencePreviewed { ref_seq, message }) => {
            ui.staged_ref_seq = Some(ref_seq);
            w.set_ref_preview_ready(true);
            w.set_detail_title(
                "历史批次引用预检（尚未写入）· 请核对来源项目、期间与用途后点「确认引用」".into(),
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
            card_filter: ui.filter.card_filter.clone(),
            fold_by_principal: ui.filter.fold_by_principal,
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
    if action == "toggle_blank_card" {
        ui.filter.card_filter = if ui.filter.card_filter == CardFilter::BlankCardOnly {
            CardFilter::All
        } else {
            CardFilter::BlankCardOnly
        };
        ui.selected = None;
        rebuild_graph_view(w, ui, ui.layout_state.pinned_count() == 0);
        w.set_detail_title(
            if ui.filter.card_filter == CardFilter::BlankCardOnly {
                "P4 空卡号/无卡账户级流水单筛：已开启（避免结息/计息等账户级流水漏看）"
            } else {
                "P4 空卡号单筛：已关闭（显示全部卡号与无卡流水）"
            }
            .into(),
        );
        if let Some(proj) = &ui.projection {
            w.set_detail(format_tier_stats(proj, &ui.scene, ui.hidden_nodes.len()).into());
        }
        return;
    }
    if action == "toggle_fold_principal" {
        ui.filter.fold_by_principal = !ui.filter.fold_by_principal;
        ui.selected = None;
        rebuild_graph_view(w, ui, true);
        w.set_detail_title(
            if ui.filter.fold_by_principal {
                "P4 按已确认主体折叠视图：已开启（仅改变视图，绝不修改任何原行观察）"
            } else {
                "P4 按已确认主体折叠视图：已关闭（恢复独立账户视图）"
            }
            .into(),
        );
        if let Some(proj) = &ui.projection {
            w.set_detail(format_tier_stats(proj, &ui.scene, ui.hidden_nodes.len()).into());
        }
        return;
    }
    if action == "toggle_prin_kind" {
        ui.prin_is_org = !ui.prin_is_org;
        w.set_prin_is_org(ui.prin_is_org);
        return;
    }
    if action == "project_list" {
        send_cmd(w, ui, worker, Command::ListReferenceCatalog, true);
        return;
    }
    if action == "unlink_last" {
        let Some(hash) = ui.last_batch_hash.clone() else {
            w.set_detail("当前项目没有已引用的批次可解除。".into());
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
    if action == "delete_last" {
        let Some(hash) = ui.last_batch_hash.clone() else {
            w.set_detail("当前工作库没有可删除的批次。".into());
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
            let pid = w.get_project_id().trim().to_owned();
            if pid.is_empty() {
                w.set_detail("请在项目框输入新项目 ID（如 p2026）。".into());
                return;
            }
            let name = format!("项目-{pid}");
            send_cmd(
                w,
                ui,
                worker,
                Command::CreateProject {
                    id: pid,
                    name,
                    fiscal_year: None,
                    description: "跨年独立项目".into(),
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
                w.set_detail(
                    "必须按「唯一批次前缀|引用目的」格式填写（严禁空前缀默认选取最新批次或无用途引用），请先点「项目清单」查看最小目录。"
                        .into(),
                );
                return;
            };
            let prefix = prefix.trim().to_owned();
            let purpose = purpose.trim().to_owned();
            if prefix.is_empty() || purpose.is_empty() {
                w.set_detail("批次前缀与引用目的均不能为空。".into());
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
        "ref_confirm" => {
            let Some(ref_seq) = ui.staged_ref_seq else {
                w.set_detail("请先填写「唯一批次前缀|引用目的」并点「预检引用」核对来源与期间后再点「确认引用」。".into());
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
            let id_type = if id_raw.is_empty() {
                String::new()
            } else if ui.prin_is_org {
                "统一社会信用代码".into()
            } else {
                "身份证".into()
            };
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
                    notes: String::new(),
                    confirm_merge_principal_id: None,
                },
                true,
            );
        }
        "prin_confirm_merge" => {
            let Some(existing_id) = ui.pending_merge_principal_id.clone() else {
                w.set_detail("当前没有待确认的同证件归并提示。".into());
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
            // 默认格式：银行,账簿标识[,主账号[,人员ID]]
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
            } else {
                w.set_detail(
                    "请输入操作格式：\n\
                     - 登记账户：银行名,账簿标识[,主账号[,人员ID]]\n\
                     - 补主账号：补主号:账户ID=主账号\n\
                     - 绑定卡号：绑卡:账户ID,卡号[,起日,止日]\n\
                     - 确认卡号：确认卡:卡ID\n\
                     - 撤销卡号：撤销卡:卡ID"
                        .into(),
                );
            }
        }
        "task_impact" => {
            let name = w.get_task_name().to_string();
            send_cmd(w, ui, worker, Command::CheckTaskImpact { name }, true);
        }
        "canvas_save" => {
            // 仅保存当前激活视角对应的画布：任务视图存该任务名，全部关系视图存项目默认画布（""），绝不误写旧任务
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
        "commit_merge" => {
            let (Some(preview_seq), Some(pid)) = (
                ui.staged_preview_seq,
                ui.staged_import_merge_principal_id.clone(),
            ) else {
                w.set_detail("当前没有待归并确认的导入预检。".into());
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
                w.set_detail("当前没有待处理的导入预检。".into());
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
    win.set_size(slint::PhysicalSize::new(1160, 836));
    win.request_redraw();
    let mut pixels = vec![Rgb8Pixel::new(0, 0, 0); 1160 * 836];
    assert!(win.draw_if_needed(|r| {
        r.render(&mut pixels, 1160);
    }));
    dispatch_action(&w, &mut ui, &worker, "toggle_canvas_max");
    assert!(!w.get_canvas_maximized());
    assert_eq!(ui.viewport.height, CANVAS_H);

    // P4 UI 验证：保存任务画布 -> 切新项目验证隔离 -> 切回重跑恢复画布固定点/缩放平移并仍可自由拖动 -> 人员登记脱敏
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

    // 恢复后的固定节点仍可自由拖动
    let (ra_sx, ra_sy) = ui.viewport.world_to_screen(restored_a.wx, restored_a.wy);
    handle_canvas_pointer(&w, &mut ui, "down", ra_sx, ra_sy);
    handle_canvas_pointer(&w, &mut ui, "move", ra_sx + 15.0, ra_sy);
    handle_canvas_pointer(&w, &mut ui, "up", ra_sx + 15.0, ra_sy);
    assert!((ui.scene.node_by_id("A").unwrap().wx - restored_a.wx).abs() > 5.0);

    // 人员登记遮蔽输入清空 + 脱敏显示 + 同证件号强提示人工归并（不重新填证件框直接点「确认归并」，绝不新建重复主体！）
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
    // 关键回归：此时 prin-id-num 已为空，直接点「确认归并」必须归入原主体且总数仍为 1！
    step(&w, &mut ui, &worker, "prin_confirm_merge");
    assert!(!w.get_pending_merge_ready());
    assert!(w.get_detail().contains("已人工确认归并"));
    assert_eq!(ui.last_snapshot.as_ref().unwrap().principals.len(), 1);

    // 切换机构类型登记 + 拒绝归并 + 账户-人员关系撤销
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

    // 登记账户并撤销人员-账户关系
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

    // 复位视口并执行完整离屏软件渲染验证
    dispatch_action(&w, &mut ui, &worker, "zoom_reset");
    win.request_redraw();
    assert!(win.draw_if_needed(|r| {
        r.render(&mut pixels, 1160);
    }));
    assert!(pixels.iter().any(|p| p.r == 24 && p.g == 76 && p.b == 102));
    if let Ok(path) = std::env::var("TRACE_TEST_PPM") {
        let mut out = b"P6\n1160 836\n255\n".to_vec();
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

#[test]
fn p4_dual_task_canvas_isolation_and_reopen_slint() {
    let font_info = demo_font();
    let (_slint_guard, w, _win) = init_test_slint_desk();
    let mut ui = UiState::new("离屏双任务隔离测试".into(), font_info);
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

    // 1. 新建持久加密库，导入 A + B 并确认两对镜像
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

    // 选取两个不同任务的真实锚点：t1 = A 到账 (G->A)，t2 = B 到账 (A->B)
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

    // 2. 在同一项目下分别保存任务 t1 与 t2；保存 t2 后锚点框必须显示 t2 的真实锚点而非 t1
    w.set_task_name("t1".into());
    w.set_anchor_id(anchor_t1.as_str().into());
    step(&w, &mut ui, &worker, "task_save");
    assert_eq!(w.get_anchor_id().as_str(), anchor_t1.as_str());

    w.set_task_name("t2".into());
    w.set_anchor_id(anchor_t2.as_str().into());
    step(&w, &mut ui, &worker, "task_save");
    assert_eq!(w.get_anchor_id().as_str(), anchor_t2.as_str());

    // 3. 运行 t1：拖动固定 A（产生撤销栈）、隐藏 C、缩放平移 -> 存画布后不丢任务投影、视口与隐藏/固定状态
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
    // 关键验证：同任务保存画布不得退出任务投影，也不得覆盖视口与固定/隐藏点！
    assert_eq!(ui.active_task_name, "t1");
    assert_eq!(
        ui.active_task_events.as_ref().map(Vec::len),
        Some(t1_event_count)
    );
    assert_eq!(w.get_tier_stats().as_str(), t1_tier_stats.as_str());
    assert!((ui.viewport.zoom - t1_zoom).abs() < 1e-4);
    assert!((ui.viewport.pan_x - t1_pan_x).abs() < 1e-3);
    assert!((ui.viewport.pan_y - t1_pan_y).abs() < 1e-3);
    assert!(ui.layout_state.is_pinned("A"));
    assert!(ui.hidden_nodes.contains("C"));

    // 4. 切换到同项目另一无已存画布的任务 t2：必须清空 t1 的固定点、隐藏点与撤销栈，且显示 t2 真实锚点！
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

    // 5. 切回 t1：必须精准恢复 t1 的已存画布与锚点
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

    // 6. 在 t1 视图下点击「全部关系」再拖动固定 B 并点「存画布」：
    //    必须清空 active_task_name，仅保存项目默认画布，绝不覆盖旧任务 t1！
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
    // 此时 task-name 输入框仍是 "t1"，点存画布绝不能写进 t1！
    assert_eq!(w.get_task_name().as_str(), "t1");
    step(&w, &mut ui, &worker, "canvas_save");
    assert!(w.get_detail().contains("项目默认画布"));
    assert!(ui.active_task_name.is_empty());
    assert!(ui.active_task_events.is_none());
    assert!(ui.layout_state.is_pinned("B"));

    // 再次切到 t2（无已存画布）：也不得继承项目默认画布里固定住的 B！
    w.set_task_name("t2".into());
    step(&w, &mut ui, &worker, "task_run");
    assert_eq!(ui.layout_state.pinned_count(), 0);
    assert!(ui.hidden_nodes.is_empty());
    assert!(!ui.layout_state.can_undo());

    // 7. 模拟退出后重新解锁加密库：默认恢复项目画布，运行 t1 恢复 t1 画布，运行 t2 保持干净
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

    // 8. 切项目必须清掉上项目筛选、人员输入、引用、复核理由和任务名等所有残留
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
