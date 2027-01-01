//! P4.5 资金分析工作台独立交互原型（保留现有 `shenqianqian` 主程序不变）。
//!
//! 用法：
//!   workbench-proto                          启动交互式浅色审计工作台窗口（合成模拟数据）
//!   workbench-proto --screenshots <目录>     离屏软件渲染全套 P4.5 验收截图（PNG）
//!   workbench-proto --help                   查看说明

#[path = "../window_backend.rs"]
mod window_backend;
#[path = "../workbench/mod.rs"]
mod workbench;

use slint::{ComponentHandle, Image, ModelRc, PhysicalSize, Rgb8Pixel, SharedString};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;
use workbench::canvas::{CanvasHit, DragAction, WorkbenchCanvas};
use workbench::model::{
    format_wan, format_yuan, AnalysisMode, BubbleMetric, CommonDirection, EdgeWidthMetric,
    ExternalScope, IdentitySimStage, IdentityStatus, InteractionView, NavPage, RankSortBy,
    SelectedTarget, SplitLayoutMode, TableTab, WorkbenchModel,
};
use workbench::ui::{
    AuditRecordItem, CommonMatrixItem, GraphEdgeItem, GraphNodeItem, RankingRowItem, TableRowItem,
    WorkbenchWindow,
};

struct AppController {
    model: WorkbenchModel,
    canvas: WorkbenchCanvas,
    last_splitter_down: Option<Instant>,
    splitter_start_ratio: f32,
    col_drag_base: Option<(usize, i32)>,
    has_initial_fit: bool,
    user_adjusted_viewport: bool,
}

impl AppController {
    fn new(graph_w: i32, graph_h: i32) -> Self {
        let model = WorkbenchModel::new_synthetic();
        let mut canvas = WorkbenchCanvas::new(graph_w, graph_h);
        canvas.rebuild(&model, true);
        Self {
            model,
            canvas,
            last_splitter_down: None,
            splitter_start_ratio: 0.54,
            col_drag_base: None,
            has_initial_fit: false,
            user_adjusted_viewport: false,
        }
    }

    fn sync_all(&mut self, w: &WorkbenchWindow, rebuild_graph: bool, refit: bool) {
        if rebuild_graph {
            self.canvas.rebuild(&self.model, refit);
        }

        // 顶栏与导航
        w.set_project_name(self.model.project_name.as_str().into());
        w.set_task_name(self.model.task_name.as_str().into());
        w.set_analysis_mode(match self.model.analysis_mode {
            AnalysisMode::FundInteraction => 0,
            AnalysisMode::FundTracing => 1,
        });
        w.set_nav_page(match self.model.nav_page {
            NavPage::Analysis => 0,
            NavPage::Projects => 1,
            NavPage::Ledgers => 2,
            NavPage::Personnel => 3,
            NavPage::FollowUps => 4,
            NavPage::Tasks => 5,
        });
        w.set_left_nav_mode(self.model.left_nav_mode as i32);
        w.set_right_drawer_open(self.model.right_drawer_open);
        w.set_right_drawer_tab(self.model.right_drawer_tab as i32);

        // 五视图与方案 C 参数
        w.set_interaction_view(match self.model.interaction_view {
            InteractionView::GlobalNetwork => 0,
            InteractionView::SubjectFocus => 1,
            InteractionView::CommonCounterparties => 2,
            InteractionView::Ranking => 3,
            InteractionView::Timeline => 4,
        });
        w.set_external_scope(match self.model.external_scope {
            ExternalScope::PlanCDefault => 0,
            ExternalScope::AllExternal => 1,
            ExternalScope::OwnLedgerOnly => 2,
        });
        w.set_principal_view(self.model.principal_view);
        w.set_bubble_metric(match self.model.bubble_metric {
            BubbleMetric::TotalAmount => 0,
            BubbleMetric::TxCount => 1,
            BubbleMetric::PeerCount => 2,
            BubbleMetric::Uniform => 3,
        });
        w.set_edge_width_metric(match self.model.edge_width_metric {
            EdgeWidthMetric::UniformThin => 0,
            EdgeWidthMetric::ByAmount => 1,
            EdgeWidthMetric::ByCount => 2,
        });
        w.set_focus_subject_id(self.model.focus_subject_id.as_str().into());
        w.set_timeline_granularity(self.model.timeline_granularity as i32);
        w.set_timeline_period_idx(self.model.timeline_period_idx as i32);

        let (_, hidden_ext) = self.model.visible_nodes_default_scope();
        let hint = if hidden_ext.is_empty() {
            format!(
                "当前显示 {} 点 / {} 边（无隐藏外部节点）",
                self.canvas.nodes.len(),
                self.canvas.edges.len()
            )
        } else {
            format!(
                "已隐藏 {} 个外部对手：{}",
                hidden_ext.len(),
                hidden_ext.join("；")
            )
        };
        w.set_plan_c_hint(hint.into());

        // 选中多笔汇总边时显示「按笔展开/收起」按钮
        let (can_expand, is_expanded) = match &self.model.selected {
            SelectedTarget::Edge(s, d) => {
                let cnt = self
                    .model
                    .filtered_graph_txs()
                    .iter()
                    .filter(|t| {
                        self.model.canonical_node_id(&t.src_id) == *s
                            && self.model.canonical_node_id(&t.dst_id) == *d
                    })
                    .count();
                (
                    cnt > 1,
                    self.model.expanded_edges.contains(&(s.clone(), d.clone())),
                )
            }
            _ => (false, false),
        };
        w.set_can_expand_selected_edge(can_expand);
        w.set_selected_edge_expanded(is_expanded);

        // 共同对手矩阵
        w.set_common_sel_a(self.model.common_selected_subjects.contains("A"));
        w.set_common_sel_b(self.model.common_selected_subjects.contains("B"));
        w.set_common_sel_f(self.model.common_selected_subjects.contains("F"));
        w.set_common_direction(match self.model.common_direction {
            CommonDirection::CommonPayee => 0,
            CommonDirection::CommonPayer => 1,
            CommonDirection::AnyDirection => 2,
        });
        w.set_common_require_all(self.model.common_require_all);
        let common_items: Vec<CommonMatrixItem> = self
            .model
            .compute_common_counterparties()
            .into_iter()
            .map(|r| {
                let fmt_subj = |sid: &str| -> String {
                    r.subject_amounts
                        .iter()
                        .find(|(s, _, _)| s == sid)
                        .map(|(_, amt, cnt)| {
                            if *cnt == 0 {
                                "—".into()
                            } else {
                                format!("{} ({cnt}笔)", format_wan(*amt))
                            }
                        })
                        .unwrap_or_else(|| "—".into())
                };
                CommonMatrixItem {
                    cp_id: r.counterparty_id.into(),
                    cp_label: r.counterparty_label.into(),
                    identity_badge: r.identity_status.short_badge().into(),
                    identity_verified: r.identity_status.is_verified(),
                    ledger_badge: r.ledger_coverage.short_badge().into(),
                    ledger_missing: !r.ledger_coverage.has_own_ledger(),
                    col_a_text: fmt_subj("A").into(),
                    col_b_text: fmt_subj("B").into(),
                    col_f_text: fmt_subj("F").into(),
                    total_text: format!(
                        "{}方 {}笔 {}",
                        r.hit_subject_count,
                        r.total_count,
                        format_wan(r.total_cents)
                    )
                    .into(),
                    added_followup: r.added_to_followup,
                }
            })
            .collect();
        w.set_common_rows(ModelRc::from(common_items.as_slice()));

        // 往来排行
        w.set_rank_sort_by(match self.model.rank_sort_by {
            RankSortBy::TotalAmount => 0,
            RankSortBy::OutAmount => 1,
            RankSortBy::InAmount => 2,
            RankSortBy::TxCount => 3,
            RankSortBy::ActiveMonths => 4,
        });
        let selected_node = match &self.model.selected {
            SelectedTarget::Node(n) => Some(n.as_str()),
            _ => None,
        };
        let rank_items: Vec<RankingRowItem> = self
            .model
            .compute_ranking()
            .into_iter()
            .map(|r| RankingRowItem {
                selected: selected_node == Some(r.entity_id.as_str()),
                entity_id: r.entity_id.into(),
                entity_label: r.entity_label.into(),
                identity_badge: r.identity_status.short_badge().into(),
                identity_verified: r.identity_status.is_verified(),
                ledger_badge: r.ledger_coverage.short_badge().into(),
                ledger_missing: !r.ledger_coverage.has_own_ledger(),
                in_text: format!("{}笔 {}", r.in_count, format_wan(r.in_cents)).into(),
                out_text: format!("{}笔 {}", r.out_count, format_wan(r.out_cents)).into(),
                date_span: format!(
                    "{}~{} ({}月)",
                    &r.first_date[5..],
                    &r.last_date[5..],
                    r.active_months
                )
                .into(),
                concentration_text: r.concentration_text.into(),
            })
            .collect();
        w.set_ranking_rows(ModelRc::from(rank_items.as_slice()));

        // 身份模拟阶段
        let (stage_num, stage_label) = match self.model.identity_stage {
            IdentitySimStage::InitialUnverified => (
                0,
                "初始：卡甲(70万)/卡乙(50万)均为「对手账户·身份待核」且流水缺失",
            ),
            IdentitySimStage::Card1LedgerOnlyNoId => (
                1,
                "① 已补卡甲流水(仍70万不重计)，但缺证仍标「身份待核」，未合并卡乙",
            ),
            IdentitySimStage::VerifiedBothCards => (
                2,
                "② 证件已核且确认两卡归属张某：主体视图 4笔 120万，账户视图仍分列",
            ),
            IdentitySimStage::Card2Revoked => {
                (3, "③ 已撤销卡乙归属：恢复按账户分列，旧合并判断已挂起复核")
            }
        };
        w.set_identity_stage(stage_num);
        w.set_identity_stage_label(stage_label.into());

        // 分栏与全屏状态
        w.set_split_mode(match self.model.split_mode {
            SplitLayoutMode::TopBottom => 0,
            SplitLayoutMode::LeftRight => 1,
            SplitLayoutMode::CanvasFullscreen => 2,
            SplitLayoutMode::TableFullscreen => 3,
        });
        w.set_window_fullscreen(self.model.window_fullscreen);
        let ratio = match self.model.split_mode {
            SplitLayoutMode::LeftRight => self.model.split_ratio_lr,
            _ => self.model.split_ratio_tb,
        };
        w.set_split_ratio(ratio);
        w.set_hide_suggestion_in_fullscreen(self.model.hide_suggestion_in_fullscreen);

        // 画布图像与叠加节点/边标签
        self.paint_canvas(w);

        // 表格视图、字号、列宽、滚动位置与上下文返回横幅（10 列，隐藏内部事件 ID）
        w.set_table_tab(match self.model.table_tab {
            TableTab::FullLedger => 0,
            TableTab::TaskHits => 1,
            TableTab::Pairwise => 2,
            TableTab::RawEvidence => 3,
            TableTab::PrincipalUsageP5 => 4,
        });
        w.set_table_font_size(self.model.table_font_size);
        let cw = &self.model.col_widths;
        w.set_col_w0(cw[0]);
        w.set_col_w1(cw[1]);
        w.set_col_w2(cw[2]);
        w.set_col_w3(cw[3]);
        w.set_col_w4(cw[4]);
        w.set_col_w5(cw[5]);
        w.set_col_w6(cw[6]);
        w.set_col_w7(cw[7]);
        w.set_col_w8(cw[8]);
        w.set_col_w9(cw[9]);
        w.set_table_scroll_x(-self.model.table_scroll_x);
        w.set_table_scroll_y(-self.model.table_scroll_y);

        if let Some(ctx) = &self.model.context_return {
            w.set_context_return_active(true);
            w.set_context_return_label(ctx.label.as_str().into());
        } else {
            w.set_context_return_active(false);
            w.set_context_return_label("".into());
        }

        let visible_txs = self.model.visible_table_txs();
        let selected_idx = match &self.model.selected {
            SelectedTarget::Tx(eid) => visible_txs.iter().position(|t| t.event_id == *eid),
            _ => None,
        };
        let table_items: Vec<TableRowItem> = visible_txs
            .iter()
            .enumerate()
            .map(|(i, tx)| {
                let s_id = self.model.canonical_node_id(&tx.src_id);
                let d_id = self.model.canonical_node_id(&tx.dst_id);
                let s_info = self.model.resolved_node_info(&s_id);
                let d_info = self.model.resolved_node_info(&d_id);
                let is_sel = match &self.model.selected {
                    SelectedTarget::Tx(eid) => tx.event_id == *eid,
                    SelectedTarget::Edge(s, d) => s_id == *s && d_id == *d,
                    SelectedTarget::Node(n) => s_id == *n || d_id == *n,
                    SelectedTarget::None => false,
                };
                let is_neighbor = self.model.context_return.is_some()
                    && selected_idx.is_some_and(|si| si != i && si.abs_diff(i) <= 1);
                let bounds_text = if tx.is_noise {
                    "降噪不计".into()
                } else {
                    "待后续核算".into()
                };
                // 表格内紧凑主体名，避免窄窗/左右分栏截断关键名称
                let src_compact = if tx.src_card_tag.contains("卡") {
                    format!("{}·{}", s_info.display_name, tx.src_card_tag)
                } else {
                    s_info.display_name
                };
                TableRowItem {
                    event_id: tx.event_id.as_str().into(),
                    time_text: tx.timestamp_display().into(),
                    src_text: src_compact.into(),
                    dst_text: d_info.display_name.into(),
                    amount_text: format_yuan(tx.amount_cents).into(),
                    dir_text: format!("{}方", tx.evidence_count).into(),
                    identity_text: d_info.identity_status.short_badge().into(),
                    identity_warn: !d_info.identity_status.is_verified(),
                    ledger_text: d_info.ledger_coverage.short_badge().into(),
                    ledger_missing: !d_info.ledger_coverage.has_own_ledger(),
                    bounds_text,
                    source_text: tx.source_ref.as_str().into(),
                    summary_text: tx.summary.as_str().into(),
                    selected: is_sel,
                    context_neighbor: is_neighbor,
                    is_noise: tx.is_noise,
                }
            })
            .collect();
        w.set_table_rows(ModelRc::from(table_items.as_slice()));

        // 右栏详情与穿透审计记录
        w.set_detail_pinned(self.model.detail_pinned);
        let (title, id_badge, led_badge, body, focus_node) = self.model.format_current_detail();
        let focus_info = self.model.resolved_node_info(&focus_node);
        w.set_detail_title(title.into());
        w.set_detail_identity_badge(id_badge.into());
        w.set_detail_identity_verified(focus_info.identity_status.is_verified());
        w.set_detail_ledger_badge(led_badge.into());
        w.set_detail_ledger_missing(!focus_info.ledger_coverage.has_own_ledger());
        w.set_detail_body(body.into());

        w.set_record_selected_only(self.model.record_filter_selected_only);
        let vis_recs = self.model.visible_records();
        w.set_record_count(vis_recs.len() as i32);
        let rec_items: Vec<AuditRecordItem> = vis_recs
            .into_iter()
            .map(|r| AuditRecordItem {
                id: r.id.as_str().into(),
                timestamp: r.timestamp.as_str().into(),
                scope_tag: r.scope_tag.as_str().into(),
                kind_code: r.kind.code(),
                kind_tag: r.kind.tag().into(),
                category_tag: r.category.label().into(),
                title: r.title.as_str().into(),
                body: r.body.as_str().into(),
                status: r.status.as_str().into(),
                suspended_note: r.suspended_reason.as_deref().unwrap_or("").into(),
            })
            .collect();
        w.set_audit_records(ModelRc::from(rec_items.as_slice()));

        // 底部单行「下一步建议」
        let pending_cnt = self.model.suggestions.iter().filter(|s| s.pending).count();
        w.set_pending_suggestion_count(pending_cnt as i32);
        if !self.model.suggestions.is_empty() {
            let idx = self
                .model
                .active_suggestion_idx
                .min(self.model.suggestions.len() - 1);
            let sug = &self.model.suggestions[idx];
            w.set_suggestion_counter(
                format!("{}/{}", idx + 1, self.model.suggestions.len()).into(),
            );
            w.set_suggestion_category(sug.category.label().into());
            w.set_suggestion_text(sug.short_text.as_str().into());
        }
    }

    fn paint_canvas(&self, w: &WorkbenchWindow) {
        let img = self.canvas.rasterize(&self.model.selected, &self.model);
        w.set_canvas_image(Image::from_rgb8(img));
        w.set_zoom_label(format!("{}%", (self.canvas.viewport.zoom * 100.0).round() as i32).into());

        let total_txs = self.model.filtered_graph_txs();
        let total_cents: i64 = total_txs.iter().map(|t| t.amount_cents).sum();
        w.set_canvas_summary_line(
            format!(
                "当前视图 {} 笔 {} 元（CNY）· 已固定节点 {} 个",
                total_txs.len(),
                format_yuan(total_cents),
                self.canvas.pinned_positions.len()
            )
            .into(),
        );

        let node_items: Vec<GraphNodeItem> = self
            .canvas
            .nodes
            .iter()
            .map(|n| {
                let (cx, cy) = self.canvas.viewport.world_to_screen(n.wx, n.wy);
                let hw = n.hw * self.canvas.viewport.zoom;
                let hh = n.hh * self.canvas.viewport.zoom;
                let is_sel =
                    matches!(&self.model.selected, SelectedTarget::Node(id) if *id == n.id);
                let identity_kind = match n.identity_status {
                    IdentityStatus::VerifiedOrg => 0,
                    IdentityStatus::VerifiedPerson => 1,
                    IdentityStatus::UnverifiedCounterparty => 2,
                };
                GraphNodeItem {
                    id: n.id.as_str().into(),
                    label: n.label.as_str().into(),
                    sub_badge: n.sub_badge.as_str().into(),
                    px: (cx - hw).round() as i32,
                    py: (cy - hh).round() as i32,
                    pw: (hw * 2.0).round().max(48.0) as i32,
                    ph: (hh * 2.0).round().max(26.0) as i32,
                    identity_kind,
                    has_own_ledger: n.has_own_ledger,
                    pinned: n.pinned,
                    selected: is_sel,
                }
            })
            .collect();
        w.set_graph_nodes(ModelRc::from(node_items.as_slice()));

        let lscale = self.canvas.viewport.label_scale();
        let edge_items: Vec<GraphEdgeItem> = self
            .canvas
            .edges
            .iter()
            .map(|e| {
                let (cx, cy) = self.canvas.viewport.world_to_screen(e.label_wx, e.label_wy);
                let hw = e.label_hw * lscale;
                let hh = e.label_hh * lscale;
                let is_sel = match &self.model.selected {
                    SelectedTarget::Edge(s, d) => e.src == *s && e.dst == *d,
                    SelectedTarget::Tx(eid) => e.expanded_event_id.as_deref() == Some(eid.as_str()),
                    _ => false,
                };
                GraphEdgeItem {
                    src: e.src.as_str().into(),
                    dst: e.dst.as_str().into(),
                    event_id: e.expanded_event_id.as_deref().unwrap_or("").into(),
                    label: e.label.as_str().into(),
                    px: (cx - hw).round() as i32,
                    py: (cy - hh).round() as i32,
                    pw: (hw * 2.0).round().max(54.0) as i32,
                    ph: (hh * 2.0).round().max(18.0) as i32,
                    selected: is_sel,
                    expanded_sub: e.expanded_event_id.is_some(),
                    missing_end: e.has_missing_ledger_end,
                }
            })
            .collect();
        w.set_graph_edges(ModelRc::from(edge_items.as_slice()));
    }

    fn handle_action(&mut self, w: &WorkbenchWindow, action: &str) {
        let mut rebuild = false;
        let mut refit = false;

        match action {
            "cycle_left_nav" => {
                self.model.left_nav_mode = (self.model.left_nav_mode + 1) % 3;
            }
            "toggle_right_drawer" => {
                self.model.right_drawer_open = !self.model.right_drawer_open;
            }
            "mode_interaction" => {
                self.model.nav_page = NavPage::Analysis;
                self.model.analysis_mode = AnalysisMode::FundInteraction;
                rebuild = true;
            }
            "mode_tracing" => {
                self.model.nav_page = NavPage::Analysis;
                self.model.analysis_mode = AnalysisMode::FundTracing;
                self.model.table_tab = TableTab::TaskHits;
                rebuild = true;
            }
            "nav_projects" => self.model.nav_page = NavPage::Projects,
            "nav_ledgers" => self.model.nav_page = NavPage::Ledgers,
            "nav_personnel" => self.model.nav_page = NavPage::Personnel,
            "nav_followups" => {
                self.model.nav_page = NavPage::Analysis;
                self.model.right_drawer_open = true;
                self.model.right_drawer_tab = 1;
            }
            "nav_tasks" => self.model.nav_page = NavPage::Tasks,
            "return_analysis" => {
                // 从管理子页返回严格恢复分析现场（不重排、不重置视口与选择）
                self.model.nav_page = NavPage::Analysis;
            }

            // 分栏、真正窗口全屏与还原（严格保持选中、固定点、视口、列宽与滚动位置！）
            "layout_tb" => {
                self.model.split_mode = SplitLayoutMode::TopBottom;
                self.model.last_split_mode = SplitLayoutMode::TopBottom;
                if let Some(prev_nav) = self.model.pre_fullscreen_left_nav.take() {
                    self.model.left_nav_mode = prev_nav;
                }
                if let Some(prev_right) = self.model.pre_fullscreen_right_drawer.take() {
                    self.model.right_drawer_open = prev_right;
                }
            }
            "layout_lr" => {
                self.model.split_mode = SplitLayoutMode::LeftRight;
                self.model.last_split_mode = SplitLayoutMode::LeftRight;
                if let Some(prev_right) = self.model.pre_fullscreen_right_drawer.take() {
                    self.model.right_drawer_open = prev_right;
                }
                // 左右分栏优先收紧左导航为图标栏，保证共同对手矩阵与流水关键列同屏完整可读
                if self.model.left_nav_mode == 0 {
                    self.model.left_nav_mode = 1;
                }
            }
            "layout_canvas_full" => {
                if matches!(
                    self.model.split_mode,
                    SplitLayoutMode::TopBottom | SplitLayoutMode::LeftRight
                ) {
                    self.model.last_split_mode = self.model.split_mode;
                }
                if self.model.pre_fullscreen_left_nav.is_none() {
                    self.model.pre_fullscreen_left_nav = Some(self.model.left_nav_mode);
                    self.model.pre_fullscreen_right_drawer = Some(self.model.right_drawer_open);
                }
                self.model.left_nav_mode = 2;
                self.model.right_drawer_open = false;
                self.model.split_mode = SplitLayoutMode::CanvasFullscreen;
                self.model.window_fullscreen = true;
                w.window().set_fullscreen(true);
            }
            "layout_table_full" => {
                if matches!(
                    self.model.split_mode,
                    SplitLayoutMode::TopBottom | SplitLayoutMode::LeftRight
                ) {
                    self.model.last_split_mode = self.model.split_mode;
                }
                if self.model.pre_fullscreen_left_nav.is_none() {
                    self.model.pre_fullscreen_left_nav = Some(self.model.left_nav_mode);
                    self.model.pre_fullscreen_right_drawer = Some(self.model.right_drawer_open);
                }
                self.model.left_nav_mode = 2;
                self.model.right_drawer_open = false;
                self.model.split_mode = SplitLayoutMode::TableFullscreen;
                self.model.window_fullscreen = true;
                w.window().set_fullscreen(true);
            }
            "window_fullscreen_toggle" => {
                self.model.window_fullscreen = !self.model.window_fullscreen;
                w.window().set_fullscreen(self.model.window_fullscreen);
            }
            "layout_restore" | "escape_restore" => {
                if self.model.window_fullscreen {
                    self.model.window_fullscreen = false;
                    w.window().set_fullscreen(false);
                }
                if matches!(
                    self.model.split_mode,
                    SplitLayoutMode::CanvasFullscreen | SplitLayoutMode::TableFullscreen
                ) {
                    self.model.split_mode = self.model.last_split_mode;
                }
                if let Some(prev_nav) = self.model.pre_fullscreen_left_nav.take() {
                    self.model.left_nav_mode = prev_nav;
                }
                if let Some(prev_right) = self.model.pre_fullscreen_right_drawer.take() {
                    self.model.right_drawer_open = prev_right;
                }
                self.model.hide_suggestion_in_fullscreen = false;
            }

            // 资金往来五视图
            "view_global" => {
                self.model.interaction_view = InteractionView::GlobalNetwork;
                rebuild = true;
            }
            "view_focus" => {
                self.model.interaction_view = InteractionView::SubjectFocus;
                rebuild = true;
            }
            "view_common" => {
                self.model.interaction_view = InteractionView::CommonCounterparties;
            }
            "view_ranking" => {
                self.model.interaction_view = InteractionView::Ranking;
            }
            "view_timeline" => {
                self.model.interaction_view = InteractionView::Timeline;
                rebuild = true;
            }

            // 方案 C 控制
            "scope_planc" => {
                self.model.external_scope = ExternalScope::PlanCDefault;
                rebuild = true;
            }
            "scope_all" => {
                self.model.external_scope = ExternalScope::AllExternal;
                rebuild = true;
            }
            "scope_own" => {
                self.model.external_scope = ExternalScope::OwnLedgerOnly;
                rebuild = true;
            }
            "toggle_principal_view" => {
                self.model.principal_view = !self.model.principal_view;
                if !self.model.principal_view
                    && matches!(&self.model.selected, SelectedTarget::Node(id) if id == "P_ZHANG")
                {
                    self.model.selected = SelectedTarget::Node("K1".into());
                }
                rebuild = true;
            }
            "cycle_bubble_metric" => {
                self.model.bubble_metric = match self.model.bubble_metric {
                    BubbleMetric::TotalAmount => BubbleMetric::TxCount,
                    BubbleMetric::TxCount => BubbleMetric::PeerCount,
                    BubbleMetric::PeerCount => BubbleMetric::Uniform,
                    BubbleMetric::Uniform => BubbleMetric::TotalAmount,
                };
                rebuild = true;
            }
            "cycle_edge_width" => {
                self.model.edge_width_metric = match self.model.edge_width_metric {
                    EdgeWidthMetric::UniformThin => EdgeWidthMetric::ByAmount,
                    EdgeWidthMetric::ByAmount => EdgeWidthMetric::ByCount,
                    EdgeWidthMetric::ByCount => EdgeWidthMetric::UniformThin,
                };
                rebuild = true;
            }
            "toggle_expand_edge" => {
                if let SelectedTarget::Edge(s, d) = &self.model.selected {
                    let key = (s.clone(), d.clone());
                    if !self.model.expanded_edges.remove(&key) {
                        self.model.expanded_edges.insert(key);
                    }
                    rebuild = true;
                }
            }

            // 主体聚焦
            "focus_A" => {
                self.model.focus_subject_id = "A".into();
                rebuild = true;
            }
            "focus_B" => {
                self.model.focus_subject_id = "B".into();
                rebuild = true;
            }
            "focus_F" => {
                self.model.focus_subject_id = "F".into();
                rebuild = true;
            }

            // 共同对手筛选
            "common_toggle_A" => toggle_set(&mut self.model.common_selected_subjects, "A"),
            "common_toggle_B" => toggle_set(&mut self.model.common_selected_subjects, "B"),
            "common_toggle_F" => toggle_set(&mut self.model.common_selected_subjects, "F"),
            "common_cycle_dir" => {
                self.model.common_direction = match self.model.common_direction {
                    CommonDirection::CommonPayee => CommonDirection::CommonPayer,
                    CommonDirection::CommonPayer => CommonDirection::AnyDirection,
                    CommonDirection::AnyDirection => CommonDirection::CommonPayee,
                };
            }
            "common_toggle_all" => {
                self.model.common_require_all = !self.model.common_require_all;
            }

            // 排行排序
            "rank_sort_total" => self.model.rank_sort_by = RankSortBy::TotalAmount,
            "rank_sort_out" => self.model.rank_sort_by = RankSortBy::OutAmount,
            "rank_sort_in" => self.model.rank_sort_by = RankSortBy::InAmount,
            "rank_sort_cnt" => self.model.rank_sort_by = RankSortBy::TxCount,
            "rank_sort_months" => self.model.rank_sort_by = RankSortBy::ActiveMonths,

            // 时间演变（严格保持已固定节点坐标，不 refit）
            "tl_gran_month" => self.model.timeline_granularity = 0,
            "tl_gran_quarter" => self.model.timeline_granularity = 1,
            "tl_gran_year" => self.model.timeline_granularity = 2,
            "tl_p0" => {
                self.model.timeline_period_idx = 0;
                rebuild = true;
            }
            "tl_p1" => {
                self.model.timeline_period_idx = 1;
                rebuild = true;
            }
            "tl_p2" => {
                self.model.timeline_period_idx = 2;
                rebuild = true;
            }

            // 独立画布缩放
            "canvas_zoom_in" => {
                self.user_adjusted_viewport = true;
                let cx = self.canvas.viewport.width as f32 * 0.5;
                let cy = self.canvas.viewport.height as f32 * 0.5;
                self.canvas.viewport.zoom_at(1.2, cx, cy);
                self.canvas.resolve_labels_for_current_viewport();
            }
            "canvas_zoom_out" => {
                self.user_adjusted_viewport = true;
                let cx = self.canvas.viewport.width as f32 * 0.5;
                let cy = self.canvas.viewport.height as f32 * 0.5;
                self.canvas.viewport.zoom_at(1.0 / 1.2, cx, cy);
                self.canvas.resolve_labels_for_current_viewport();
            }
            "canvas_zoom_reset" => {
                self.user_adjusted_viewport = true;
                self.canvas.viewport.zoom = 1.0;
                self.canvas.viewport.pan_x = 0.0;
                self.canvas.viewport.pan_y = 0.0;
                self.canvas.resolve_labels_for_current_viewport();
            }
            "canvas_fit" => {
                self.user_adjusted_viewport = false;
                refit = true;
                rebuild = true;
            }

            // 独立表格标签、字号与列宽
            "tab_full" => self.model.table_tab = TableTab::FullLedger,
            "tab_task" => self.model.table_tab = TableTab::TaskHits,
            "tab_pair" => self.model.table_tab = TableTab::Pairwise,
            "tab_raw" => self.model.table_tab = TableTab::RawEvidence,
            "tab_p5" => self.model.table_tab = TableTab::PrincipalUsageP5,
            "table_font_up" => {
                self.model.table_font_size = (self.model.table_font_size + 1).min(16);
            }
            "table_font_down" => {
                self.model.table_font_size = (self.model.table_font_size - 1).max(10);
            }
            "table_reset_cols" => {
                self.model.col_widths = vec![122, 104, 106, 98, 76, 72, 48, 84, 140, 160];
            }
            "return_context" => {
                if self.model.return_from_full_ledger_context() {
                    rebuild = true;
                }
            }

            // 右栏详情与穿透审计记录
            "right_tab_detail" => self.model.right_drawer_tab = 0,
            "right_tab_records" => self.model.right_drawer_tab = 1,
            "toggle_pin_detail" => {
                if self.model.detail_pinned {
                    self.model.detail_pinned = false;
                } else {
                    let (t, _, _, b, _) = self.model.format_current_detail();
                    self.model.pinned_detail_title = t;
                    self.model.pinned_detail_body = b;
                    self.model.detail_pinned = true;
                }
            }
            "toggle_record_filter" => {
                self.model.record_filter_selected_only = !self.model.record_filter_selected_only;
            }
            "detail_locate_full" => {
                let target_eid = match &self.model.selected {
                    SelectedTarget::Tx(eid) => eid.clone(),
                    SelectedTarget::Edge(s, d) => self
                        .model
                        .txs
                        .iter()
                        .find(|t| {
                            self.model.canonical_node_id(&t.src_id) == *s
                                && self.model.canonical_node_id(&t.dst_id) == *d
                        })
                        .map(|t| t.event_id.clone())
                        .unwrap_or_else(|| "EV-003".into()),
                    SelectedTarget::Node(n) => self
                        .model
                        .txs
                        .iter()
                        .find(|t| {
                            self.model.canonical_node_id(&t.dst_id) == *n
                                || self.model.canonical_node_id(&t.src_id) == *n
                        })
                        .map(|t| t.event_id.clone())
                        .unwrap_or_else(|| "EV-003".into()),
                    SelectedTarget::None => "EV-003".into(),
                };
                self.model
                    .locate_in_full_ledger(&target_eid, "来自详情定位");
            }

            // 身份核实前后模拟阶段
            "id_stage_0" => {
                self.model
                    .set_identity_stage(IdentitySimStage::InitialUnverified);
                rebuild = true;
            }
            "id_stage_1" => {
                self.model
                    .set_identity_stage(IdentitySimStage::Card1LedgerOnlyNoId);
                rebuild = true;
            }
            "id_stage_2" => {
                self.model
                    .set_identity_stage(IdentitySimStage::VerifiedBothCards);
                rebuild = true;
            }
            "id_stage_3" => {
                self.model
                    .set_identity_stage(IdentitySimStage::Card2Revoked);
                rebuild = true;
            }

            // 底部「下一步建议」联动
            "sug_prev" => {
                if !self.model.suggestions.is_empty() {
                    self.model.active_suggestion_idx = if self.model.active_suggestion_idx == 0 {
                        self.model.suggestions.len() - 1
                    } else {
                        self.model.active_suggestion_idx - 1
                    };
                }
            }
            "sug_next" => {
                if !self.model.suggestions.is_empty() {
                    self.model.active_suggestion_idx =
                        (self.model.active_suggestion_idx + 1) % self.model.suggestions.len();
                }
            }
            "sug_view_basis" => {
                if let Some(sug) = self
                    .model
                    .suggestions
                    .get(self.model.active_suggestion_idx)
                    .cloned()
                {
                    self.model.nav_page = NavPage::Analysis;
                    self.model.right_drawer_open = true;
                    self.model.right_drawer_tab = 1;
                    let src = self.model.canonical_node_id(&sug.target_edge.0);
                    let dst = self.model.canonical_node_id(&sug.target_edge.1);
                    self.model.selected = SelectedTarget::Edge(src, dst);
                    self.model.table_tab = TableTab::Pairwise;
                }
            }
            "sug_locate_context" => {
                if let Some(sug) = self
                    .model
                    .suggestions
                    .get(self.model.active_suggestion_idx)
                    .cloned()
                {
                    let target_name = self
                        .model
                        .resolved_node_info(&sug.target_node_id)
                        .display_name;
                    let ctx_label = format!("{}·{}", sug.category.label(), target_name);
                    self.model
                        .locate_in_full_ledger(&sug.anchor_event_id, &ctx_label);
                    self.model.right_drawer_open = true;
                    self.model.right_drawer_tab = 0;
                }
            }
            "toggle_hide_sug_full" => {
                self.model.hide_suggestion_in_fullscreen =
                    !self.model.hide_suggestion_in_fullscreen;
            }
            _ => {}
        }

        self.sync_all(w, rebuild, refit);
    }

    fn handle_canvas_pointer(&mut self, w: &WorkbenchWindow, kind: &str, sx: f32, sy: f32) {
        match kind {
            "down" => match self.canvas.hit_test(sx, sy) {
                Some(CanvasHit::Node(id)) => {
                    let (wx, wy) = self.canvas.viewport.screen_to_world(sx, sy);
                    let (grab_wx, grab_wy) = self
                        .canvas
                        .nodes
                        .iter()
                        .find(|n| n.id == id)
                        .map(|n| (n.wx - wx, n.wy - wy))
                        .unwrap_or((0.0, 0.0));
                    self.canvas.drag = DragAction::Node {
                        id: id.clone(),
                        start_sx: sx,
                        start_sy: sy,
                        grab_wx,
                        grab_wy,
                        moved: false,
                    };
                    self.model.selected = SelectedTarget::Node(id);
                    self.sync_all(w, false, false);
                }
                Some(CanvasHit::Edge { src, dst, event_id }) => {
                    self.canvas.drag = DragAction::None;
                    self.model.selected = match event_id {
                        Some(eid) => SelectedTarget::Tx(eid),
                        None => SelectedTarget::Edge(src, dst),
                    };
                    self.sync_all(w, false, false);
                }
                None => {
                    self.canvas.drag = DragAction::Pan {
                        last_sx: sx,
                        last_sy: sy,
                    };
                }
            },
            "move" => match &mut self.canvas.drag {
                DragAction::Node {
                    id,
                    start_sx,
                    start_sy,
                    grab_wx,
                    grab_wy,
                    moved,
                } => {
                    if !*moved && ((sx - *start_sx).abs() > 2.5 || (sy - *start_sy).abs() > 2.5) {
                        *moved = true;
                    }
                    if *moved {
                        let node_id = id.clone();
                        let gwx = *grab_wx;
                        let gwy = *grab_wy;
                        let (wx, wy) = self.canvas.viewport.screen_to_world(sx, sy);
                        self.canvas.move_node_with_collision(
                            &self.model,
                            &node_id,
                            wx + gwx,
                            wy + gwy,
                        );
                        self.paint_canvas(w);
                    }
                }
                DragAction::Pan { last_sx, last_sy } => {
                    self.user_adjusted_viewport = true;
                    let dx = sx - *last_sx;
                    let dy = sy - *last_sy;
                    *last_sx = sx;
                    *last_sy = sy;
                    self.canvas.viewport.pan_x += dx;
                    self.canvas.viewport.pan_y += dy;
                    self.paint_canvas(w);
                }
                DragAction::None => {}
            },
            "up" => {
                self.canvas.drag = DragAction::None;
            }
            _ => {}
        }
    }

    fn handle_canvas_scroll(&mut self, w: &WorkbenchWindow, dy: f32, sx: f32, sy: f32) {
        self.user_adjusted_viewport = true;
        let factor = if dy > 0.0 { 1.12 } else { 1.0 / 1.12 };
        self.canvas.viewport.zoom_at(factor, sx, sy);
        self.canvas.resolve_labels_for_current_viewport();
        self.paint_canvas(w);
    }

    fn handle_splitter_drag(
        &mut self,
        w: &WorkbenchWindow,
        kind: &str,
        delta_px: f32,
        total_px: f32,
    ) {
        match kind {
            "down" => {
                let now = Instant::now();
                let is_double = self
                    .last_splitter_down
                    .is_some_and(|prev| now.duration_since(prev).as_millis() <= 380);
                self.last_splitter_down = Some(now);
                if is_double {
                    self.reset_splitter(w);
                    return;
                }
                self.splitter_start_ratio = match self.model.split_mode {
                    SplitLayoutMode::LeftRight => self.model.split_ratio_lr,
                    _ => self.model.split_ratio_tb,
                };
            }
            "move" => {
                if total_px > 40.0 {
                    let next = (self.splitter_start_ratio + delta_px / total_px).clamp(0.22, 0.78);
                    match self.model.split_mode {
                        SplitLayoutMode::LeftRight => self.model.split_ratio_lr = next,
                        _ => self.model.split_ratio_tb = next,
                    }
                    w.set_split_ratio(next);
                }
            }
            "up" => {
                let gw = w.get_current_graph_w();
                let gh = w.get_current_graph_h();
                self.handle_canvas_resized(w, gw, gh);
            }
            _ => {}
        }
    }

    fn reset_splitter(&mut self, w: &WorkbenchWindow) {
        match self.model.split_mode {
            SplitLayoutMode::LeftRight => {
                self.model.split_ratio_lr = 0.56;
                w.set_split_ratio(0.56);
            }
            _ => {
                self.model.split_ratio_tb = 0.54;
                w.set_split_ratio(0.54);
            }
        }
        let gw = w.get_current_graph_w();
        let gh = w.get_current_graph_h();
        self.handle_canvas_resized(w, gw, gh);
    }

    fn handle_canvas_resized(&mut self, w: &WorkbenchWindow, gw: i32, gh: i32) {
        let gw = gw.max(200);
        let gh = gh.max(100);
        let size_changed = self.canvas.viewport.width != gw || self.canvas.viewport.height != gh;
        if size_changed || !self.has_initial_fit {
            self.canvas.viewport.width = gw;
            self.canvas.viewport.height = gh;
            if !self.user_adjusted_viewport {
                self.canvas.refit_and_resolve();
            } else {
                self.canvas.resolve_labels_for_current_viewport();
            }
            self.has_initial_fit = true;
            self.paint_canvas(w);
        }
    }

    fn handle_col_resize(&mut self, w: &WorkbenchWindow, col_idx: i32, delta_px: f32) {
        let Ok(idx) = usize::try_from(col_idx) else {
            return;
        };
        if idx >= self.model.col_widths.len() {
            return;
        }
        let base = match self.col_drag_base {
            Some((bi, bw)) if bi == idx => bw,
            _ => {
                let bw = self.model.col_widths[idx];
                self.col_drag_base = Some((idx, bw));
                bw
            }
        };
        let next = (base + delta_px.round() as i32).clamp(54, 360);
        self.model.col_widths[idx] = next;
        self.sync_all(w, false, false);
    }

    fn handle_common_row_action(&mut self, w: &WorkbenchWindow, action: &str, cp_id: &str) {
        match action {
            "locate" => {
                // 定位共同对手对应的原行，并展开右栏详情
                let target_eid = self
                    .model
                    .txs
                    .iter()
                    .find(|t| self.model.canonical_node_id(&t.dst_id) == cp_id)
                    .map(|t| t.event_id.clone())
                    .unwrap_or_else(|| "EV-003".into());
                self.model
                    .locate_in_full_ledger(&target_eid, &format!("共同对手 {cp_id} 原行"));
                self.model.right_drawer_open = true;
                self.model.right_drawer_tab = 0;
            }
            "followup" => {
                self.model.add_common_counterparty_to_followup(cp_id);
                self.model.selected = SelectedTarget::Node(cp_id.to_owned());
            }
            _ => {}
        }
        self.sync_all(w, false, false);
    }

    fn handle_record_action(&mut self, w: &WorkbenchWindow, action: &str, rec_id: &str) {
        match action {
            "locate" => {
                if let Some(rec) = self.model.records.iter().find(|r| r.id == rec_id).cloned() {
                    self.model.nav_page = NavPage::Analysis;
                    if let Some((s, d)) = rec.target_edge {
                        self.model.selected = SelectedTarget::Edge(
                            self.model.canonical_node_id(&s),
                            self.model.canonical_node_id(&d),
                        );
                        self.model.table_tab = TableTab::Pairwise;
                    } else if let Some(eid) = rec.related_event_ids.first() {
                        self.model.selected = SelectedTarget::Tx(eid.clone());
                    }
                }
            }
            "accept" => self.model.act_on_record(rec_id, "已采纳（待补查）"),
            "defer" => self.model.act_on_record(rec_id, "已暂缓"),
            "exclude" => self.model.act_on_record(rec_id, "已排除（保留前次意见）"),
            _ => {}
        }
        self.sync_all(w, false, false);
    }
}

fn toggle_set(set: &mut std::collections::BTreeSet<String>, key: &str) {
    if !set.remove(key) {
        set.insert(key.to_owned());
    }
}

fn resolve_bundled_font() {
    if std::env::var_os("SLINT_DEFAULT_FONT").is_some_and(|v| !v.is_empty()) {
        return;
    }
    let candidates = [
        PathBuf::from("fonts/TraceSampleSC.ttf"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts/TraceSampleSC.ttf"),
        PathBuf::from("/usr/share/shenqianqian/fonts/TraceSampleSC.ttf"),
    ];
    if let Some(p) = candidates.into_iter().find(|p| p.exists()) {
        std::env::set_var("SLINT_DEFAULT_FONT", p);
    }
}

fn bind_callbacks(w: &WorkbenchWindow, ctrl: Rc<RefCell<AppController>>) {
    {
        let weak = w.as_weak();
        let c = Rc::clone(&ctrl);
        w.on_ui_action(move |act| {
            if let Some(w) = weak.upgrade() {
                c.borrow_mut().handle_action(&w, act.as_str());
            }
        });
    }
    {
        let weak = w.as_weak();
        let c = Rc::clone(&ctrl);
        w.on_canvas_pointer(move |kind, sx, sy| {
            if let Some(w) = weak.upgrade() {
                c.borrow_mut()
                    .handle_canvas_pointer(&w, kind.as_str(), sx, sy);
            }
        });
    }
    {
        let weak = w.as_weak();
        let c = Rc::clone(&ctrl);
        w.on_canvas_scroll(move |dy, sx, sy| {
            if let Some(w) = weak.upgrade() {
                c.borrow_mut().handle_canvas_scroll(&w, dy, sx, sy);
            }
        });
    }
    {
        let weak = w.as_weak();
        let c = Rc::clone(&ctrl);
        w.on_canvas_resized(move |gw, gh| {
            if let Some(w) = weak.upgrade() {
                c.borrow_mut().handle_canvas_resized(&w, gw, gh);
            }
        });
    }
    {
        let weak = w.as_weak();
        let c = Rc::clone(&ctrl);
        w.on_splitter_drag(move |kind, delta, total| {
            if let Some(w) = weak.upgrade() {
                c.borrow_mut()
                    .handle_splitter_drag(&w, kind.as_str(), delta, total);
            }
        });
    }
    {
        let weak = w.as_weak();
        let c = Rc::clone(&ctrl);
        w.on_splitter_reset(move || {
            if let Some(w) = weak.upgrade() {
                c.borrow_mut().reset_splitter(&w);
            }
        });
    }
    {
        let weak = w.as_weak();
        let c = Rc::clone(&ctrl);
        w.on_select_table_row(move |eid: SharedString| {
            if let Some(w) = weak.upgrade() {
                let mut st = c.borrow_mut();
                st.model.selected = SelectedTarget::Tx(eid.to_string());
                st.sync_all(&w, false, false);
            }
        });
    }
    {
        let weak = w.as_weak();
        let c = Rc::clone(&ctrl);
        w.on_col_resize(move |col_idx, delta| {
            if let Some(w) = weak.upgrade() {
                c.borrow_mut().handle_col_resize(&w, col_idx, delta);
            }
        });
    }
    {
        let c = Rc::clone(&ctrl);
        w.on_table_scroll_sync(move |sx, sy| {
            let mut st = c.borrow_mut();
            st.model.table_scroll_x = sx.max(0.0);
            st.model.table_scroll_y = sy.max(0.0);
        });
    }
    {
        let weak = w.as_weak();
        let c = Rc::clone(&ctrl);
        w.on_common_row_action(move |act, cp| {
            if let Some(w) = weak.upgrade() {
                c.borrow_mut()
                    .handle_common_row_action(&w, act.as_str(), cp.as_str());
            }
        });
    }
    {
        let weak = w.as_weak();
        let c = Rc::clone(&ctrl);
        w.on_rank_row_clicked(move |eid| {
            if let Some(w) = weak.upgrade() {
                let mut st = c.borrow_mut();
                st.model.selected = SelectedTarget::Node(eid.to_string());
                st.model.table_tab = TableTab::Pairwise;
                st.sync_all(&w, false, false);
            }
        });
    }
    {
        let weak = w.as_weak();
        let c = Rc::clone(&ctrl);
        w.on_record_action(move |act, rid| {
            if let Some(w) = weak.upgrade() {
                c.borrow_mut()
                    .handle_record_action(&w, act.as_str(), rid.as_str());
            }
        });
    }
}

/// 离屏渲染全套 P4.5 验收场景截图（PNG），100% 离线可复现。
fn generate_offscreen_screenshots(out_dir: &Path) -> Result<Vec<PathBuf>, String> {
    use slint::platform::{
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
        Platform, PlatformError, WindowAdapter,
    };

    struct OffscreenHost(Rc<MinimalSoftwareWindow>);
    impl Platform for OffscreenHost {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(self.0.clone())
        }
    }

    let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let _ = slint::platform::set_platform(Box::new(OffscreenHost(win.clone())));

    let w = WorkbenchWindow::new().map_err(|e| format!("初始化 Slint 窗口失败：{e}"))?;
    let ctrl = Rc::new(RefCell::new(AppController::new(820, 360)));
    bind_callbacks(&w, Rc::clone(&ctrl));
    w.show().map_err(|e| format!("显示离屏窗口失败：{e}"))?;

    let mut written = Vec::new();
    // 严格走与真实窗口首次启动完全一致的渲染路径：不私下额外调用 fit_nodes，由 Slint 布局尺寸回调自动触发首次适配！
    let mut capture = |name: &str, width: u32, height: u32| -> Result<(), String> {
        win.set_size(PhysicalSize::new(width, height));
        slint::platform::update_timers_and_animations();
        let mut pixels = vec![Rgb8Pixel::new(0, 0, 0); (width * height) as usize];
        win.request_redraw();
        let _ = win.draw_if_needed(|r| {
            r.render(&mut pixels, width as usize);
        });
        // 等待 Slint changed current-graph-w/h 回调驱动的重绘帧落地
        slint::platform::update_timers_and_animations();
        win.request_redraw();
        let _ = win.draw_if_needed(|r| {
            r.render(&mut pixels, width as usize);
        });
        let path = out_dir.join(name);
        workbench::write_rgb_png(&path, width, height, &pixels)?;
        written.push(path);
        Ok(())
    };

    // 1. 上下分栏 · 全局关系（真实首次启动即刻呈现，零额外 fit_nodes）
    ctrl.borrow_mut().sync_all(&w, true, false);
    capture("01_split_tb_global_plan_c.png", 1360, 860)?;

    // 2. 左右分栏 · 共同对手矩阵（左栏自动收为图标，矩阵金额与操作按钮 + 右侧流水关键列全屏可读）
    {
        let mut st = ctrl.borrow_mut();
        st.handle_action(&w, "layout_lr");
        st.handle_action(&w, "view_common");
        st.handle_common_row_action(&w, "followup", "K1");
    }
    capture("02_split_lr_common_counterparties.png", 1360, 860)?;

    // 3. 画布全屏（真正隐藏左右侧栏 + 窗口全屏）· 汇总边 A→B 按笔展开（60万+10万）+ 反向 B→A(5万)
    {
        let mut st = ctrl.borrow_mut();
        st.handle_action(&w, "view_global");
        st.handle_action(&w, "layout_canvas_full");
        st.model.selected = SelectedTarget::Edge("A".into(), "B".into());
        st.handle_action(&w, "toggle_expand_edge");
    }
    capture("03_canvas_fullscreen_expanded_edge.png", 1360, 860)?;

    // 4. 流水全屏（隐藏左右侧栏 + 窗口全屏）· 从底部建议定位至完整流水上下文 + 返回原视图横幅
    {
        let mut st = ctrl.borrow_mut();
        st.handle_action(&w, "escape_restore");
        st.handle_action(&w, "layout_tb");
        st.handle_action(&w, "sug_locate_context");
        st.handle_action(&w, "table_font_up");
        st.handle_action(&w, "layout_table_full");
    }
    capture("04_table_fullscreen_context.png", 1360, 860)?;

    // 5. 身份核实前后对照 · 阶段②证件核实确认两卡后切主体视图（张某 4笔 120万）+ 穿透审计记录
    {
        let mut st = ctrl.borrow_mut();
        st.handle_action(&w, "escape_restore");
        st.handle_action(&w, "return_context");
        st.handle_action(&w, "layout_tb");
        st.handle_action(&w, "id_stage_2");
        st.handle_action(&w, "toggle_principal_view");
        st.model.selected = SelectedTarget::Node("P_ZHANG".into());
        st.handle_action(&w, "right_tab_records");
    }
    capture("05_identity_verified_principal_view.png", 1360, 860)?;

    // 6. 窄窗自适应（960×700）：左栏自动缩为图标，张某·卡甲(70万)身份待核清晰展示，画布与表格零遮挡
    {
        let mut st = ctrl.borrow_mut();
        st.handle_action(&w, "toggle_principal_view");
        st.handle_action(&w, "id_stage_0");
        st.model.expanded_edges.clear();
        st.model.selected = SelectedTarget::Node("K1".into());
        st.handle_action(&w, "right_tab_detail");
        st.handle_action(&w, "layout_tb");
        st.sync_all(&w, true, true);
    }
    capture("06_narrow_window_960x700.png", 960, 700)?;

    Ok(written)
}

fn print_help() {
    println!(
        "审钱钱 P4.5 资金分析工作台交互原型（workbench-proto）\n\
         \n\
         用法：\n\
           workbench-proto                       启动可交互浅色审计工作台原型（合成模拟数据）\n\
           workbench-proto --screenshots <目录>  离屏生成 6 张 P4.5 验收 PNG 截图（含窄窗 960x700）\n\
           workbench-proto --help                显示本帮助"
    );
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    resolve_bundled_font();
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
                .unwrap_or_else(|| PathBuf::from("docs/p45-screenshots"));
            let files = generate_offscreen_screenshots(&dir)?;
            println!("已离屏生成 {} 张 P4.5 原型截图：", files.len());
            for f in files {
                println!("  {}", f.display());
            }
            return Ok(());
        }
        _ => {}
    }

    let _backend = window_backend::select()?;
    let w = WorkbenchWindow::new()?;
    let ctrl = Rc::new(RefCell::new(AppController::new(820, 340)));
    bind_callbacks(&w, Rc::clone(&ctrl));
    ctrl.borrow_mut().sync_all(&w, true, false);
    w.run()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::{
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
        Platform, PlatformError, WindowAdapter,
    };

    fn init_test_window() -> (
        std::sync::MutexGuard<'static, ()>,
        WorkbenchWindow,
        Rc<MinimalSoftwareWindow>,
    ) {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        thread_local! {
            static LAST: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) };
        }
        struct Host;
        impl Platform for Host {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
                let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
                LAST.with(|s| *s.borrow_mut() = Some(win.clone()));
                Ok(win)
            }
        }
        resolve_bundled_font();
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = slint::platform::set_platform(Box::new(Host));
        let w = WorkbenchWindow::new().unwrap();
        let win = LAST.with(|s| s.borrow_mut().take()).unwrap();
        (guard, w, win)
    }

    #[test]
    fn p45_split_fullscreen_restore_preserves_pin_selection_viewport_cols_and_splitter_isolation() {
        let (_g, w, win) = init_test_window();
        let mut ctrl = AppController::new(820, 360);
        ctrl.sync_all(&w, true, true);
        w.show().unwrap();
        win.set_size(PhysicalSize::new(1360, 860));

        // 1. 验证屏幕空间标签零重叠且全在画布内（不压节点、不出底边），再拖动固定节点 A
        let lscale = ctrl.canvas.viewport.label_scale();
        for e in &ctrl.canvas.edges {
            let (ex, ey) = ctrl.canvas.viewport.world_to_screen(e.label_wx, e.label_wy);
            let ehw = e.label_hw * lscale;
            let ehh = e.label_hh * lscale;
            assert!(
                ey + ehh <= ctrl.canvas.viewport.height as f32 + 1.0 && ey - ehh >= -1.0,
                "边标签「{}」不应超出画布纵界：ey={ey}, ehh={ehh}, h={}",
                e.label,
                ctrl.canvas.viewport.height
            );
            for n in &ctrl.canvas.nodes {
                let (nx, ny) = ctrl.canvas.viewport.world_to_screen(n.wx, n.wy);
                let nhw = n.hw * ctrl.canvas.viewport.zoom;
                let nhh = n.hh * ctrl.canvas.viewport.zoom;
                let overlap = (ex - nx).abs() < ehw + nhw && (ey - ny).abs() < ehh + nhh;
                assert!(
                    !overlap,
                    "屏幕空间边标签「{}」不应压住节点「{}」",
                    e.label, n.label
                );
            }
        }
        let a0 = ctrl
            .canvas
            .nodes
            .iter()
            .find(|n| n.id == "A")
            .unwrap()
            .clone();
        let b0 = ctrl
            .canvas
            .nodes
            .iter()
            .find(|n| n.id == "B")
            .unwrap()
            .clone();
        let (ax, ay) = ctrl.canvas.viewport.world_to_screen(a0.wx, a0.wy);
        ctrl.handle_canvas_pointer(&w, "down", ax + 18.0, ay);
        ctrl.handle_canvas_pointer(&w, "move", ax + 48.0, ay + 12.0);
        ctrl.handle_canvas_pointer(&w, "up", ax + 48.0, ay + 12.0);
        let a_pinned = ctrl.canvas.pinned_positions["A"];
        let b_after = ctrl.canvas.nodes.iter().find(|n| n.id == "B").unwrap();
        assert!((b_after.wx - b0.wx).abs() < 1e-4 && (b_after.wy - b0.wy).abs() < 1e-4);

        // 2. 独立缩放画布后，命中测试仍精准命中固定后的节点 A
        ctrl.handle_action(&w, "canvas_zoom_in");
        let zoom_saved = ctrl.canvas.viewport.zoom;
        let pan_x_saved = ctrl.canvas.viewport.pan_x;
        let pan_y_saved = ctrl.canvas.viewport.pan_y;
        let (ax_zoomed, ay_zoomed) = ctrl.canvas.viewport.world_to_screen(a_pinned.0, a_pinned.1);
        assert!(matches!(
            ctrl.canvas.hit_test(ax_zoomed, ay_zoomed),
            Some(CanvasHit::Node(ref id)) if id == "A"
        ));

        // 3. 拖动分隔线改变比例，绝不触发节点拖动或改变固定点；双击复位
        ctrl.handle_splitter_drag(&w, "down", 0.0, 760.0);
        ctrl.handle_splitter_drag(&w, "move", 90.0, 760.0);
        ctrl.handle_splitter_drag(&w, "up", 0.0, 760.0);
        assert!(ctrl.model.split_ratio_tb > 0.60);
        assert_eq!(ctrl.canvas.pinned_positions["A"], a_pinned);
        ctrl.reset_splitter(&w);
        assert!((ctrl.model.split_ratio_tb - 0.54).abs() < 1e-3);

        // 4. 选中一笔交易、独立调整表格字号与列宽、设置滚动位置
        ctrl.model.selected = SelectedTarget::Tx("EV-003".into());
        ctrl.handle_action(&w, "table_font_up");
        ctrl.handle_col_resize(&w, 1, 36.0);
        let col1_saved = ctrl.model.col_widths[1];
        let font_saved = ctrl.model.table_font_size;
        ctrl.model.table_scroll_x = 85.0;
        ctrl.model.table_scroll_y = 42.0;
        ctrl.sync_all(&w, false, false);

        // 5. 依次切换：左右分栏（自动收紧左栏）-> 画布全屏（真正隐藏侧栏+窗口全屏）-> Esc 还原 -> 流水全屏 -> Esc 还原 -> 管理子页 -> 返回分析现场
        ctrl.handle_action(&w, "layout_lr");
        assert_eq!(
            ctrl.model.left_nav_mode, 1,
            "左右分栏应自动收紧左栏给中央空间"
        );
        ctrl.handle_action(&w, "layout_canvas_full");
        assert!(ctrl.model.window_fullscreen);
        assert_eq!(ctrl.model.left_nav_mode, 2, "全屏应隐藏左栏");
        assert!(!ctrl.model.right_drawer_open, "全屏应隐藏右栏");
        ctrl.handle_action(&w, "escape_restore");
        assert!(!ctrl.model.window_fullscreen);
        assert_eq!(ctrl.model.split_mode, SplitLayoutMode::LeftRight);
        assert_eq!(ctrl.model.left_nav_mode, 1);
        assert!(ctrl.model.right_drawer_open);

        for act in [
            "layout_table_full",
            "escape_restore",
            "nav_ledgers",
            "return_analysis",
        ] {
            ctrl.handle_action(&w, act);
        }
        assert_eq!(ctrl.model.split_mode, SplitLayoutMode::LeftRight);
        assert!(!ctrl.model.window_fullscreen);
        assert_eq!(ctrl.model.selected, SelectedTarget::Tx("EV-003".into()));
        assert_eq!(ctrl.canvas.pinned_positions["A"], a_pinned);
        assert!((ctrl.canvas.viewport.zoom - zoom_saved).abs() < 1e-4);
        assert!((ctrl.canvas.viewport.pan_x - pan_x_saved).abs() < 1e-3);
        assert!((ctrl.canvas.viewport.pan_y - pan_y_saved).abs() < 1e-3);
        assert_eq!(ctrl.model.col_widths[1], col1_saved);
        assert_eq!(ctrl.model.table_font_size, font_saved);
        assert!((ctrl.model.table_scroll_x - 85.0).abs() < 1e-3);
        assert!((ctrl.model.table_scroll_y - 42.0).abs() < 1e-3);

        // 6. 验证面向审计用户的文案不含技术开发术语（不露 EV-、P5、方案C、v3）
        assert!(!w.get_detail_body().contains("P5"));
        assert!(!w.get_detail_body().contains("方案 C"));
        assert!(!w.get_detail_title().contains("EV-"));
        assert!(!w.get_detail_body().contains("EV-"));
    }

    #[test]
    fn p45_suggestion_to_full_ledger_context_and_common_counterparty_identity_lifecycle() {
        let (_g, w, win) = init_test_window();
        let mut ctrl = AppController::new(820, 360);
        ctrl.sync_all(&w, true, true);
        w.show().unwrap();
        win.set_size(PhysicalSize::new(1360, 860));

        // 1. 默认重点外部范围：外部仅显示 ≥2 方关联对手（K1、C），单方对手 K2（张某·卡乙 50万）默认收起；聚焦 A 展开 K2
        let (vis_default, hidden_default) = ctrl.model.visible_nodes_default_scope();
        assert!(vis_default.contains("K1"));
        assert!(!vis_default.contains("K2"));
        assert_eq!(hidden_default.len(), 1);
        ctrl.handle_action(&w, "view_focus");
        let (vis_focus_a, _) = ctrl.model.visible_nodes_default_scope();
        assert!(vis_focus_a.contains("K2"), "聚焦 A 必须展开张某·卡乙");

        // 2. 共同对手矩阵：选 A & B -> 发现 张某·卡甲（身份待核，2方 3笔 70万，A=30万 B=40万）-> 定位原行 -> 加入补查清单（重复点击不重报）
        ctrl.handle_action(&w, "view_common");
        let matrix = ctrl.model.compute_common_counterparties();
        let k1_row = matrix.iter().find(|r| r.counterparty_id == "K1").unwrap();
        assert!(!k1_row.identity_status.is_verified());
        assert_eq!(k1_row.hit_subject_count, 2);
        assert_eq!(k1_row.total_count, 3);
        assert_eq!(k1_row.total_cents, 70_000_000);

        let recs_before = ctrl.model.records.len();
        ctrl.handle_common_row_action(&w, "followup", "K1");
        assert_eq!(ctrl.model.records.len(), recs_before + 1);
        // 再次点击同对象不重复追加待办
        ctrl.handle_common_row_action(&w, "followup", "K1");
        assert_eq!(ctrl.model.records.len(), recs_before + 1);

        // 3. 建议定位 -> 查看前后流水 -> 一键返回原画布现场
        ctrl.handle_action(&w, "view_global");
        ctrl.handle_action(&w, "sug_view_basis");
        assert_eq!(ctrl.model.right_drawer_tab, 1);
        ctrl.handle_action(&w, "sug_locate_context");
        assert!(ctrl.model.context_return.is_some());
        assert_eq!(ctrl.model.table_tab, TableTab::FullLedger);
        ctrl.handle_action(&w, "return_context");
        assert!(ctrl.model.context_return.is_none());
        assert_eq!(ctrl.model.table_tab, TableTab::Pairwise);

        // 4. 身份核实前后变化：
        //    阶段① 补卡甲流水但缺证件 -> 仍为 70 万且保持「身份待核」，即使切主体视图也绝不合并卡乙！
        ctrl.handle_action(&w, "id_stage_1");
        ctrl.handle_action(&w, "toggle_principal_view");
        assert_eq!(ctrl.model.canonical_node_id("K1"), "K1");
        assert_eq!(ctrl.model.canonical_node_id("K2"), "K2");
        assert!(!ctrl
            .model
            .entity_by_id("K1")
            .unwrap()
            .identity_status
            .is_verified());
        assert!(ctrl
            .model
            .entity_by_id("K1")
            .unwrap()
            .ledger_coverage
            .has_own_ledger());

        //    阶段② 完成证件核实并确认两卡归属 -> 主体视图折叠为 P_ZHANG（4笔 120万），账户视图仍分列！
        ctrl.handle_action(&w, "id_stage_2");
        assert_eq!(ctrl.model.canonical_node_id("K1"), "P_ZHANG");
        assert_eq!(ctrl.model.canonical_node_id("K2"), "P_ZHANG");
        let p_zhang_node = ctrl
            .canvas
            .nodes
            .iter()
            .find(|n| n.id == "P_ZHANG")
            .unwrap();
        assert_eq!(p_zhang_node.tx_count, 4);
        assert_eq!(p_zhang_node.total_cents, 120_000_000);
        // 切回账户视图，两卡仍保持独立分列
        ctrl.handle_action(&w, "toggle_principal_view");
        assert_eq!(ctrl.model.canonical_node_id("K1"), "K1");
        assert_eq!(ctrl.model.canonical_node_id("K2"), "K2");

        //    阶段③ 撤销卡乙归属 -> 即使在主体视图也立刻恢复分列，并挂起旧判断
        ctrl.handle_action(&w, "toggle_principal_view");
        ctrl.handle_action(&w, "id_stage_3");
        assert_eq!(ctrl.model.canonical_node_id("K1"), "K1");
        assert_eq!(ctrl.model.canonical_node_id("K2"), "K2");
        assert!(ctrl
            .model
            .records
            .iter()
            .any(|r| r.suspended_reason.is_some()));

        // 5. 窄窗 960x700 离屏软件渲染不崩溃且正常输出像素
        win.set_size(PhysicalSize::new(960, 700));
        win.request_redraw();
        let mut pixels = vec![Rgb8Pixel::new(0, 0, 0); 960 * 700];
        assert!(win.draw_if_needed(|r| {
            r.render(&mut pixels, 960);
        }));
        assert!(pixels.iter().any(|p| p.r == 22 && p.g == 42 && p.b == 62));
    }
}
