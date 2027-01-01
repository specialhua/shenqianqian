//! 审钱钱 (`shenqianqian`) 正式主窗口 Slint 界面定义（P4.5 正式分栏工作台 + P4.6 管理页面承载）。
//! - 全部绑定真实 worker / project / scene / 流水事件 / 复核与任务状态，零模拟数据污染；
//! - 中央分析工作区仅保留「关系图画布 + 可拖动分隔线 + 真实流水表 + 底部单行提示栏」；
//! - 左右侧栏均可收折，管理子页（项目/工作库、流水管理、人员信息库、待核隔离、穿透任务）返回后完整恢复分析现场；
//! - 支持上下/左右分栏、画布全屏、流水全屏、真正 OS 窗口全屏与 Esc 还原。

slint::slint! {
    import { Button, LineEdit, TextEdit, ScrollView } from "std-widgets.slint";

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

    export struct LedgerRowItem {
        event-id: string,
        row-id: string,
        time-text: string,
        src-text: string,
        dst-text: string,
        amount-text: string,
        status-text: string,
        pending: bool,
        owner-text: string,
        summary-text: string,
    }

    export struct HistoryEntryItem {
        timestamp: string,
        tag: string,
        title: string,
        detail: string,
        // 0=正常回执 1=复核决定 2=身份变更 3=提醒/挂起
        kind-code: int,
    }

    export struct ProjectItem {
        id: string,
        name: string,
        year-text: string,
        batch-count: int,
        revision: int,
        description: string,
        active: bool,
    }

    export struct BatchItem {
        hash: string,
        short-hash: string,
        owner: string,
        filename: string,
        period: string,
        row-count: int,
        quality: string,
        origin-project: string,
        purpose: string,
        selected: bool,
    }

    export struct CatalogBatchItem {
        hash: string,
        short-hash: string,
        owner: string,
        period: string,
        row-count: int,
        sheet-name: string,
        origin-project: string,
        acquired-at: string,
        already-in-project: bool,
        checked: bool,
    }

    export struct PrincipalItem {
        id: string,
        name: string,
        kind-label: string,
        id-type: string,
        id-masked: string,
        identity-status: string,
        identity-verified: bool,
        identity-basis: string,
        account-count: int,
        batch-count: int,
        row-count: int,
        selected: bool,
    }

    export struct AccountItem {
        id: string,
        ledger-key: string,
        master-account: string,
        bank-name: string,
        account-name: string,
        principal-id: string,
        principal-name: string,
        identity-status: string,
        identity-verified: bool,
        ledger-status: string,
        has-own-ledger: bool,
        batch-count: int,
        row-count: int,
        blank-card-rows: int,
        selected: bool,
    }

    export struct CardItem {
        id: string,
        account-id: string,
        card-no: string,
        valid-span: string,
        status: string,
        status-label: string,
        source-basis: string,
        selected: bool,
    }

    export struct CounterpartyClueItem {
        clue-key: string,
        account-no: string,
        account-name: string,
        bank-name: string,
        party-summary: string,
        direction-label: string,
        tx-count: int,
        total-text: string,
        pending-text: string,
        identity-status: string,
        identity-verified: bool,
        ledger-status: string,
        has-conflict: bool,
        conflict-note: string,
        selected: bool,
    }

    export struct TaskListItem {
        name: string,
        anchor-display: string,
        anchor-valid: bool,
        hops: int,
        needs-refresh: bool,
        impact-note: string,
        missing-text: string,
        active: bool,
    }

    export struct RecentDbItem {
        path: string,
        name: string,
    }

    component PillBtn inherits Rectangle {
        in property <string> text;
        in property <bool> active: false;
        in property <bool> dark-bg: false;
        in property <bool> accent-warn: false;
        in property <bool> accent-danger: false;
        in property <bool> enabled: true;
        in property <length> font-sz: 11.5px;
        in property <length> pad-h: 8px;
        callback clicked();

        height: 25px;
        border-radius: 5px;
        opacity: root.enabled ? 1.0 : 0.48;
        background: root.active
            ? #1d5b8a
            : (root.accent-danger
                ? (ta.has-hover ? #fbd5d5 : #fee8e8)
                : (root.accent-warn
                    ? (ta.has-hover ? #fde7c7 : #fef3e2)
                    : (root.dark-bg
                        ? (ta.has-hover ? #27445f : #1f364d)
                        : (ta.has-hover ? #e9eff5 : #f3f6fa))));
        border-width: root.active ? 0px : 1px;
        border-color: root.dark-bg
            ? #314f6c
            : (root.accent-danger ? #f1a9a9 : (root.accent-warn ? #e9b977 : #d6dfe8));

        HorizontalLayout {
            padding-left: root.pad-h;
            padding-right: root.pad-h;
            alignment: center;
            Text {
                text: root.text;
                font-size: root.font-sz;
                font-weight: root.active ? 600 : 500;
                vertical-alignment: center;
                color: root.active
                    ? #ffffff
                    : (root.accent-danger
                        ? #991b1b
                        : (root.accent-warn
                            ? #9a4709
                            : (root.dark-bg ? #d6e4f0 : #2c4157)));
            }
        }
        ta := TouchArea {
            enabled: root.enabled;
            mouse-cursor: root.enabled ? pointer : default;
            clicked => { root.clicked(); }
        }
    }

    component NavItem inherits Rectangle {
        in property <string> icon-text;
        in property <string> label;
        in property <string> badge-text: "";
        in property <bool> active: false;
        in property <bool> compact: false;
        callback clicked();

        height: 34px;
        border-radius: 6px;
        background: root.active ? #e7f0f8 : (ta.has-hover ? #eef3f8 : transparent);

        Rectangle {
            x: 0px;
            y: 6px;
            width: 3px;
            height: parent.height - 12px;
            border-radius: 2px;
            background: root.active ? #1d5b8a : transparent;
        }

        HorizontalLayout {
            padding-left: root.compact ? 0px : 10px;
            padding-right: root.compact ? 0px : 8px;
            spacing: 8px;
            alignment: root.compact ? center : space-between;

            HorizontalLayout {
                spacing: 8px;
                alignment: root.compact ? center : start;

                Rectangle {
                    width: 24px;
                    height: 22px;
                    y: (parent.height - self.height) / 2;
                    border-radius: 4px;
                    background: root.active ? #1d5b8a : #e5ecf3;
                    Text {
                        width: 100%;
                        height: 100%;
                        text: root.icon-text;
                        font-size: 11px;
                        font-weight: 700;
                        color: root.active ? #ffffff : #334e68;
                        horizontal-alignment: center;
                        vertical-alignment: center;
                    }
                }

                if !root.compact : Text {
                    text: root.label;
                    font-size: 12.5px;
                    font-weight: root.active ? 600 : 500;
                    color: root.active ? #153e5e : #334e68;
                    vertical-alignment: center;
                    overflow: elide;
                }
            }

            if !root.compact && root.badge-text != "" : Rectangle {
                y: 8px;
                height: 18px;
                border-radius: 9px;
                background: #fde7c7;
                HorizontalLayout {
                    padding-left: 6px;
                    padding-right: 6px;
                    Text {
                        text: root.badge-text;
                        font-size: 10px;
                        font-weight: 700;
                        color: #9a4709;
                        vertical-alignment: center;
                    }
                }
            }
        }

        ta := TouchArea {
            mouse-cursor: pointer;
            clicked => { root.clicked(); }
        }
    }

    export component Desk inherits Window {
        title: "审钱钱 (shenqianqian) · 财政资金追踪工作台";
        preferred-width: 1360px;
        preferred-height: 860px;
        min-width: 860px;
        min-height: 620px;
        background: #f3f5f8;

        // 全局 Esc 快捷键：退出窗口全屏 / 还原画布或流水全屏与侧栏
        FocusScope {
            x: 0px; y: 0px; width: 0px; height: 0px;
            key-pressed(ev) => {
                if (ev.text == Key.Escape) {
                    root.action("escape_restore");
                    accept
                } else {
                    reject
                }
            }
        }

        // ==================== 兼容既有核心属性 ====================
        in property <image> links;
        in property <[Mark]> marks;
        in property <string> stats: "";
        in property <string> tier-stats: "全项目：0笔 0.00元  |  筛选：0笔 0.00元  |  画布已绘制：0笔 0.00元（0点/0边）";
        in property <string> mode-label: "内存演示（关闭清空）";
        in property <bool> is-persistent-db: false;
        in property <string> detail-title: "证据与核查详情 · 点击节点、金额或流水行查看原始依据";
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
        in-out property <string> new-project-name: "";
        in-out property <string> new-project-year: "";
        in-out property <string> new-project-desc: "";
        in-out property <string> ref-purpose;
        in-out property <string> prin-name;
        in-out property <string> prin-id-num;
        in-out property <string> prin-extra;
        in-out property <string> prin-id-type: "身份证";
        in-out property <string> prin-basis: "";
        in-out property <string> acct-bank-input: "";
        in-out property <string> acct-key-input: "";
        in-out property <string> acct-master-input: "";
        in-out property <string> card-no-input: "";
        in-out property <string> card-valid-from: "";
        in-out property <string> card-valid-to: "";
        in-out property <string> identity-revoke-reason: "";
        in-out property <string> source: "fixtures/A.xlsx";
        in-out property <string> map-owner;
        in-out property <string> map-owner-name;
        in-out property <string> map-owner-cards;
        in-out property <string> map-overrides;
        in-out property <string> review-reason;
        in-out property <string> task-name: "sample";
        in-out property <string> anchor-id;
        in property <string> anchor-summary: "未选择入账（在流水表中点击任意一笔入账自动填充）";
        in property <string> unlinkable-clue-summary: "";
        in-out property <string> filter-query;
        in-out property <string> filter-date-from;
        in-out property <string> filter-date-to;
        in-out property <string> filter-min-amt;
        in-out property <string> filter-max-amt;

        // ==================== P4.5 正式工作台布局与表格属性 ====================
        in property <string> active-project-label: "默认项目 (default)";
        in property <string> active-task-label: "全部关系（项目视图）";
        // 0=资金往来分析 1=资金穿透分析
        in property <int> analysis-mode: 0;
        // 0=分析工作台 1=项目与工作库 2=流水管理 3=人员信息库 4=待核与隔离 5=穿透任务
        in property <int> nav-page: 0;
        // 0=展开 1=图标 2=隐藏
        in property <int> left-nav-mode: 0;
        in property <bool> right-drawer-open: true;
        // 0=详情 1=记录与回执
        in property <int> right-drawer-tab: 0;
        in property <bool> detail-pinned: false;
        in property <string> detail-identity-badge: "";
        in property <bool> detail-identity-verified: false;
        in property <string> detail-ledger-badge: "";
        in property <bool> detail-ledger-missing: false;

        // 0=上下 1=左右 2=画布全屏 3=流水全屏
        in property <int> split-mode: 0;
        in property <float> split-ratio: 0.54;
        in property <bool> window-fullscreen: false;
        in property <bool> hide-suggestion-in-fullscreen: false;
        in property <bool> filter-bar-open: false;

        // 流水表格（真实事件/观察投影，独立字号与列宽）
        // 0=全部事件 1=当前筛选 2=任务命中 3=待核候选
        in property <int> table-tab: 0;
        in property <int> table-font-size: 12;
        in property <[LedgerRowItem]> table-rows;
        in property <string> selected-event;
        in-out property <int> evidence-page: 0;
        in-out property <int> evidence-pages: 0;
        in-out property <string> evidence-from;
        in-out property <string> evidence-to;
        in property <int> col-w0: 126;
        in property <int> col-w1: 78;
        in property <int> col-w2: 78;
        in property <int> col-w3: 98;
        in property <int> col-w4: 86;
        in property <int> col-w5: 76;
        in property <int> col-w6: 184;
        in-out property <length> table-scroll-x: 0px;
        in-out property <length> table-scroll-y: 0px;

        // 底部单行提示与右栏历史记录
        in property <int> pending-badge-count: 0;
        in property <string> suggestion-tag: "工作台就绪";
        in property <string> suggestion-text: "可点击节点、边或流水行核对原始依据，或从左栏管理项目、流水与人员库。";
        in property <string> suggestion-action-label: "查看详情";
        in property <[HistoryEntryItem]> history-entries;

        // P4.6 管理页结构化数据模型（无需手输内部 ID）
        in property <[RecentDbItem]> recent-dbs;
        in property <[ProjectItem]> project-list;
        in property <[BatchItem]> batch-list;
        in property <[CatalogBatchItem]> catalog-list;
        in property <[PrincipalItem]> principal-list;
        in property <[AccountItem]> account-list;
        in property <[CardItem]> card-list;
        in property <[CounterpartyClueItem]> clue-list;
        in property <[TaskListItem]> task-list;
        in property <string> selected-batch-short: "未选择";
        in property <string> selected-principal-label: "未选择人员/机构";
        in property <string> selected-account-label: "未选择账户";
        in property <string> selected-card-label: "未选择卡号";
        in property <string> nav-pending-badge: "";
        in property <string> nav-task-badge: "";

        // ==================== 回调 ====================
        callback action(string);
        callback canvas-pointer(string, float, float);
        callback canvas-scroll(float, float, float);
        callback canvas-resized(int, int);
        callback splitter-drag(string, float, float);
        callback splitter-reset();
        callback select-table-row(string);
        callback col-resize(int, float);
        callback table-scroll-sync(float, float);
        callback item-action(string, string);
        callback drain-responses();

        // ==================== 响应式几何计算 ====================
        property <bool> is-narrow: root.width < 1080px;
        property <int> eff-nav-mode: (root.is-narrow && root.left-nav-mode == 0) ? 1 : root.left-nav-mode;
        property <length> nav-w: root.eff-nav-mode == 0 ? 168px : (root.eff-nav-mode == 1 ? 50px : 0px);
        property <length> right-w: root.right-drawer-open
            ? (root.is-narrow ? 286px : (root.split-mode == 1 ? 304px : 344px))
            : 0px;
        property <bool> show-suggestion-bar: !(root.hide-suggestion-in-fullscreen && (root.split-mode == 2 || root.split-mode == 3));
        property <length> suggestion-h: (root.nav-page == 0 && root.show-suggestion-bar) ? 36px : 0px;
        property <length> main-w: max(360px, root.width - root.nav-w - root.right-w);
        property <length> main-h: max(280px, root.height - 44px);
        property <length> center-h: max(220px, root.main-h - root.suggestion-h);

        property <bool> show-canvas: root.split-mode != 3;
        property <bool> show-table: root.split-mode != 2;
        property <bool> is-lr: root.split-mode == 1;
        property <length> splitter-sz: (root.show-canvas && root.show-table) ? 8px : 0px;

        property <length> canvas-pane-w: root.show-canvas
            ? (root.is-lr ? max(240px, (root.main-w - root.splitter-sz) * root.split-ratio) : root.main-w)
            : 0px;
        property <length> canvas-pane-h: root.show-canvas
            ? (root.is-lr ? root.center-h : (root.show-table ? max(180px, (root.center-h - root.splitter-sz) * root.split-ratio) : root.center-h))
            : 0px;
        property <length> table-pane-w: root.show-table
            ? (root.is-lr ? max(220px, root.main-w - root.canvas-pane-w - root.splitter-sz) : root.main-w)
            : 0px;
        property <length> table-pane-h: root.show-table
            ? (root.is-lr ? root.center-h : (root.show-canvas ? max(150px, root.center-h - root.canvas-pane-h - root.splitter-sz) : root.center-h))
            : 0px;

        property <length> canvas-chrome-h: (root.filter-bar-open ? 68px : 34px) + 26px;
        property <length> graph-surface-w: max(200px, root.canvas-pane-w - (root.is-lr ? 6px : 12px));
        property <length> graph-surface-h: max(120px, root.canvas-pane-h - (root.is-lr ? 12px : (root.show-table ? 6px : 12px)) - root.canvas-chrome-h);
        out property <int> current-graph-w: round(root.graph-surface-w / 1px);
        out property <int> current-graph-h: round(root.graph-surface-h / 1px);
        property <int> table-total-w: root.col-w0 + root.col-w1 + root.col-w2 + root.col-w3 + root.col-w4 + root.col-w5 + root.col-w6 + 24;

        changed current-graph-w => { root.canvas-resized(root.current-graph-w, root.current-graph-h); }
        changed current-graph-h => { root.canvas-resized(root.current-graph-w, root.current-graph-h); }

        // ==================== 1. 顶栏（工作库模式 / 项目 / 任务 / 分析模式 / 布局） ====================
        Rectangle {
            x: 0px; y: 0px; width: 100%; height: 44px;
            background: #162a3e;

            HorizontalLayout {
                padding-left: 10px;
                padding-right: 10px;
                spacing: 8px;
                alignment: space-between;

                // 左侧：收折左栏 + 品牌 + 真实模式标识 + 当前项目
                HorizontalLayout {
                    spacing: 8px;
                    alignment: start;

                    PillBtn {
                        y: 9px;
                        text: root.eff-nav-mode == 2 ? "☰" : (root.eff-nav-mode == 1 ? "▸" : "◂");
                        dark-bg: true;
                        pad-h: 7px;
                        clicked => { root.action("cycle_left_nav"); }
                    }

                    Text {
                        text: "审钱钱";
                        color: #ffffff;
                        font-size: 16px;
                        font-weight: 700;
                        vertical-alignment: center;
                    }

                    Rectangle {
                        y: 11px;
                        height: 22px;
                        border-radius: 4px;
                        background: root.is-persistent-db ? #1b4b43 : #4d3a1f;
                        HorizontalLayout {
                            padding-left: 7px;
                            padding-right: 7px;
                            Text {
                                text: root.mode-label;
                                color: root.is-persistent-db ? #a7f3d0 : #fde68a;
                                font-size: 10.5px;
                                font-weight: 600;
                                vertical-alignment: center;
                            }
                        }
                    }

                    if !root.is-narrow : Rectangle {
                        y: 10px;
                        height: 24px;
                        border-radius: 4px;
                        background: #1e3750;
                        border-width: 1px;
                        border-color: #2f4d6b;
                        HorizontalLayout {
                            padding-left: 8px;
                            padding-right: 8px;
                            spacing: 6px;
                            Text {
                                text: root.analysis-mode == 0 ? root.active-project-label : root.active-task-label;
                                color: #e2edf7;
                                font-size: 11.5px;
                                vertical-alignment: center;
                            }
                        }
                    }
                }

                // 中间：平级双分析模式
                HorizontalLayout {
                    y: 9px;
                    spacing: 4px;
                    PillBtn {
                        text: "资金往来分析";
                        dark-bg: true;
                        active: root.nav-page == 0 && root.analysis-mode == 0;
                        clicked => { root.action("mode_interaction"); }
                    }
                    PillBtn {
                        text: "资金穿透分析";
                        dark-bg: true;
                        active: root.nav-page == 0 && root.analysis-mode == 1;
                        clicked => { root.action("mode_tracing"); }
                    }
                }

                // 右侧：分栏 / 全屏 / 窗口全屏 / 右栏
                HorizontalLayout {
                    y: 9px;
                    spacing: 4px;
                    PillBtn { text: "上下"; dark-bg: true; pad-h: 7px; active: root.nav-page == 0 && root.split-mode == 0; clicked => { root.action("layout_tb"); } }
                    PillBtn { text: "左右"; dark-bg: true; pad-h: 7px; active: root.nav-page == 0 && root.split-mode == 1; clicked => { root.action("layout_lr"); } }
                    PillBtn { text: "画布全屏"; dark-bg: true; pad-h: 7px; active: root.nav-page == 0 && root.split-mode == 2; clicked => { root.action("layout_canvas_full"); } }
                    PillBtn { text: "流水全屏"; dark-bg: true; pad-h: 7px; active: root.nav-page == 0 && root.split-mode == 3; clicked => { root.action("layout_table_full"); } }
                    if root.split-mode == 2 || root.split-mode == 3 : PillBtn {
                        text: "还原(Esc)";
                        dark-bg: true;
                        pad-h: 7px;
                        clicked => { root.action("layout_restore"); }
                    }
                    PillBtn {
                        text: root.window-fullscreen ? "退窗口全屏" : "窗口全屏";
                        dark-bg: true;
                        pad-h: 7px;
                        active: root.window-fullscreen;
                        clicked => { root.action("window_fullscreen_toggle"); }
                    }
                    PillBtn {
                        text: root.right-drawer-open ? "收右栏" : "展右栏";
                        dark-bg: true;
                        pad-h: 7px;
                        clicked => { root.action("toggle_right_drawer"); }
                    }
                }
            }
        }

        // ==================== 2. 左侧导航栏（可展开 / 图标 / 隐藏） ====================
        if root.nav-w > 0px : Rectangle {
            x: 0px; y: 44px; width: root.nav-w; height: root.main-h;
            background: #f8fafc;
            Rectangle { x: parent.width - 1px; y: 0px; width: 1px; height: 100%; background: #dce3ec; }

            VerticalLayout {
                padding: root.eff-nav-mode == 1 ? 6px : 10px;
                spacing: 4px;
                alignment: start;

                if root.eff-nav-mode == 0 : Text { text: "资金分析"; font-size: 10.5px; font-weight: 600; color: #6b7d90; }
                NavItem {
                    icon-text: "网"; label: "资金往来分析";
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 0 && root.analysis-mode == 0;
                    clicked => { root.action("mode_interaction"); }
                }
                NavItem {
                    icon-text: "穿"; label: "资金穿透分析";
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 0 && root.analysis-mode == 1;
                    clicked => { root.action("mode_tracing"); }
                }
                NavItem {
                    icon-text: "核"; label: "待核与隔离";
                    badge-text: root.nav-pending-badge;
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 4;
                    clicked => { root.action("nav_review"); }
                }
                NavItem {
                    icon-text: "任"; label: "穿透任务";
                    badge-text: root.nav-task-badge;
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 5;
                    clicked => { root.action("nav_tasks"); }
                }

                Rectangle { height: 1px; background: #e2e8f0; }

                if root.eff-nav-mode == 0 : Text { text: "项目与资料管理"; font-size: 10.5px; font-weight: 600; color: #6b7d90; }
                NavItem {
                    icon-text: "项"; label: "项目与工作库";
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 1;
                    clicked => { root.action("nav_projects"); }
                }
                NavItem {
                    icon-text: "流"; label: "流水管理";
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 2;
                    clicked => { root.action("nav_ledgers"); }
                }
                NavItem {
                    icon-text: "人"; label: "人员信息库";
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 3;
                    clicked => { root.action("nav_personnel"); }
                }

                Rectangle { vertical-stretch: 1; background: transparent; }

                if root.eff-nav-mode == 0 : Rectangle {
                    border-radius: 6px;
                    background: #eef3f8;
                    border-width: 1px;
                    border-color: #d9e3ee;
                    VerticalLayout {
                        padding: 8px;
                        spacing: 3px;
                        Text { text: "当前项目摘要"; font-size: 10.5px; font-weight: 700; color: #24405c; }
                        Text { text: root.stats; font-size: 10px; color: #475d74; wrap: word-wrap; }
                    }
                }
            }
        }

        // ==================== 3. 中央工作区 ====================
        Rectangle {
            x: root.nav-w;
            y: 44px;
            width: root.main-w;
            height: root.main-h;
            background: #f3f5f8;

            // --- 3A. 主分析工作台（画布 + 分隔线 + 真实流水表 + 底部单行提示） ---
            if root.nav-page == 0 : Rectangle {
                x: 0px; y: 0px; width: 100%; height: 100%;

                // [3A-1] 画布区
                if root.show-canvas : Rectangle {
                    x: 6px;
                    y: 6px;
                    width: max(200px, root.canvas-pane-w - (root.is-lr ? 6px : 12px));
                    height: max(160px, root.canvas-pane-h - (root.is-lr ? 12px : (root.show-table ? 6px : 12px)));
                    background: #ffffff;
                    border-radius: 8px;
                    border-width: 1px;
                    border-color: #dce3ec;
                    clip: true;

                    // 画布工具栏（筛选开关 / 节点与布局操作 / 独立缩放 / 全屏）
                    Rectangle {
                        x: 0px; y: 0px; width: 100%; height: 34px;
                        background: #f8fafc;
                        Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #e5ebf2; }

                        HorizontalLayout {
                            padding-left: 8px;
                            padding-right: 8px;
                            spacing: 4px;
                            alignment: space-between;

                            HorizontalLayout {
                                y: 4px;
                                spacing: 4px;
                                PillBtn {
                                    text: root.filter-bar-open ? "收筛选" : "筛选";
                                    font-sz: 11px; pad-h: 7px;
                                    active: root.filter-bar-open;
                                    clicked => { root.action("toggle_filter_bar"); }
                                }
                                PillBtn {
                                    text: root.fold-by-principal ? "按主体折叠:开" : "按主体折叠";
                                    font-sz: 11px; pad-h: 7px;
                                    active: root.fold-by-principal;
                                    enabled: !root.busy;
                                    clicked => { root.action("toggle_fold_principal"); }
                                }
                                PillBtn {
                                    text: root.blank-card-only ? "空卡筛:开" : "空卡筛";
                                    font-sz: 11px; pad-h: 7px;
                                    active: root.blank-card-only;
                                    enabled: !root.busy;
                                    clicked => { root.action("toggle_blank_card"); }
                                }
                                PillBtn { text: "隐节点"; font-sz: 11px; pad-h: 6px; enabled: !root.busy && root.can-hide-node; clicked => { root.action("hide_node"); } }
                                if root.has-hidden-nodes : PillBtn { text: root.hidden-label; font-sz: 11px; pad-h: 6px; accent-warn: true; enabled: !root.busy; clicked => { root.action("show_all_nodes"); } }
                                PillBtn { text: "解固"; font-sz: 11px; pad-h: 6px; enabled: !root.busy && root.can-unpin-node; clicked => { root.action("unpin_node"); } }
                                if root.has-pinned-nodes : PillBtn { text: "全解固"; font-sz: 11px; pad-h: 6px; enabled: !root.busy; clicked => { root.action("unpin_all"); } }
                                PillBtn { text: "撤销移动"; font-sz: 11px; pad-h: 6px; enabled: !root.busy && root.can-undo-move; clicked => { root.action("undo_move"); } }
                                PillBtn { text: "整理"; font-sz: 11px; pad-h: 6px; enabled: !root.busy; clicked => { root.action("tidy_layout"); } }
                                PillBtn { text: "存画布"; font-sz: 11px; pad-h: 6px; enabled: !root.busy; clicked => { root.action("canvas_save"); } }
                            }

                            HorizontalLayout {
                                y: 4px;
                                spacing: 3px;
                                PillBtn { text: "−"; font-sz: 11px; pad-h: 6px; enabled: !root.busy; clicked => { root.action("zoom_out"); } }
                                PillBtn { text: root.zoom-label; font-sz: 11px; pad-h: 6px; enabled: !root.busy; clicked => { root.action("zoom_reset"); } }
                                PillBtn { text: "+"; font-sz: 11px; pad-h: 6px; enabled: !root.busy; clicked => { root.action("zoom_in"); } }
                                PillBtn { text: "适配"; font-sz: 11px; pad-h: 6px; enabled: !root.busy; clicked => { root.action("canvas_fit"); } }
                                PillBtn {
                                    text: root.split-mode == 2 ? "还原" : "全屏";
                                    font-sz: 11px; pad-h: 7px;
                                    clicked => { root.action(root.split-mode == 2 ? "layout_restore" : "layout_canvas_full"); }
                                }
                            }
                        }
                    }

                    // 可折叠组合筛选条
                    if root.filter-bar-open : Rectangle {
                        x: 0px; y: 34px; width: 100%; height: 34px;
                        background: #ffffff;
                        Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #edf1f6; }
                        HorizontalLayout {
                            padding-left: 8px; padding-right: 8px; padding-top: 4px; padding-bottom: 4px; spacing: 5px;
                            LineEdit { text <=> root.filter-query; placeholder-text: "关键词(账号/户名/参考号/摘要)"; horizontal-stretch: 2; }
                            LineEdit { text <=> root.filter-date-from; placeholder-text: "起日 YYYY-MM-DD"; width: 108px; }
                            LineEdit { text <=> root.filter-date-to; placeholder-text: "止日 YYYY-MM-DD"; width: 108px; }
                            LineEdit { text <=> root.filter-min-amt; placeholder-text: "最小元"; width: 76px; }
                            LineEdit { text <=> root.filter-max-amt; placeholder-text: "最大元"; width: 76px; }
                            PillBtn { text: "应用筛选"; active: true; enabled: !root.busy; clicked => { root.action("filter_apply"); } }
                            PillBtn { text: "清空"; enabled: !root.busy; clicked => { root.action("filter_clear"); } }
                        }
                    }

                    // 真实 GraphScene 关系图区域（严格隔离于分隔线，保留碰撞体拖动与精确命中）
                    Rectangle {
                        x: 0px;
                        y: root.filter-bar-open ? 68px : 34px;
                        width: 100%;
                        height: max(120px, parent.height - root.canvas-chrome-h);
                        background: #fbfcfd;
                        clip: true;

                        Image { source: root.links; width: 100%; height: 100%; }

                        for m in root.marks : Rectangle {
                            x: m.px * 1px;
                            y: m.py * 1px;
                            width: m.pw * 1px;
                            height: m.ph * 1px;
                            background: m.node
                                ? (m.selected ? #b53d0c : (m.own-ledger ? #184c66 : #526e84))
                                : (m.selected ? #ffe8db : (m.pending-badge ? #fef3c7 : #e6f4f1));
                            border-width: (m.selected || m.pinned) ? 2px : 1px;
                            border-color: m.selected ? #d64912 : (m.pinned ? #d99326 : (m.node ? #133f60 : #93c5bd));
                            border-radius: m.node ? 8px : 6px;

                            Text {
                                width: parent.width - 6px;
                                x: 3px;
                                height: 100%;
                                text: m.label;
                                horizontal-alignment: center;
                                vertical-alignment: center;
                                overflow: elide;
                                color: m.node ? #ffffff : (m.selected ? #8a2804 : (m.pending-badge ? #92400f : #0f5650));
                                font-size: m.node ? 13px : 11.5px;
                                font-weight: 600;
                            }
                        }

                        canvas-touch := TouchArea {
                            width: 100%;
                            height: 100%;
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

                    // 独立底部三层统计与图例栏（26px，绝不遮挡任何节点或连线标签）
                    Rectangle {
                        x: 0px;
                        y: parent.height - 26px;
                        width: 100%;
                        height: 26px;
                        background: #f8fafc;
                        Rectangle { x: 0px; y: 0px; width: 100%; height: 1px; background: #e5ebf2; }
                        HorizontalLayout {
                            padding-left: 10px;
                            padding-right: 10px;
                            spacing: 10px;
                            alignment: space-between;
                            Text {
                                text: root.tier-stats;
                                font-size: 11px;
                                font-weight: 600;
                                color: #1d4d6b;
                                vertical-alignment: center;
                                overflow: elide;
                            }
                            if !root.is-narrow : Text {
                                text: "深蓝=已取账簿 · 灰蓝=缺账簿 · 金框=固定 · 滚轮缩放";
                                font-size: 10.5px;
                                color: #64748b;
                                vertical-alignment: center;
                            }
                        }
                    }
                }

                // [3A-2] 独立可拖动分隔线（双击复位，绝不穿透触发节点拖动）
                if root.show-canvas && root.show-table : Rectangle {
                    x: root.is-lr ? root.canvas-pane-w : 6px;
                    y: root.is-lr ? 6px : root.canvas-pane-h;
                    width: root.is-lr ? root.splitter-sz : max(200px, root.main-w - 12px);
                    height: root.is-lr ? max(120px, root.center-h - 12px) : root.splitter-sz;
                    background: split-ta.has-hover || split-ta.pressed ? #cbd8e6 : transparent;

                    Rectangle {
                        x: root.is-lr ? 3px : (parent.width - 42px) / 2;
                        y: root.is-lr ? (parent.height - 42px) / 2 : 3px;
                        width: root.is-lr ? 2px : 42px;
                        height: root.is-lr ? 42px : 2px;
                        border-radius: 1px;
                        background: split-ta.has-hover || split-ta.pressed ? #1d5b8a : #b8c7d8;
                    }

                    split-ta := TouchArea {
                        width: 100%;
                        height: 100%;
                        mouse-cursor: root.is-lr ? MouseCursor.col-resize : MouseCursor.row-resize;
                        pointer-event(ev) => {
                            if (ev.kind == PointerEventKind.down) {
                                root.splitter-drag("down", self.mouse-x / 1px, self.mouse-y / 1px);
                            } else if (ev.kind == PointerEventKind.up) {
                                root.splitter-drag("up", self.mouse-x / 1px, self.mouse-y / 1px);
                            }
                        }
                        moved => {
                            if (self.pressed) {
                                root.splitter-drag("move", self.mouse-x / 1px, self.mouse-y / 1px);
                            }
                        }
                        double-clicked => {
                            root.splitter-reset();
                        }
                    }
                }

                // [3A-3] 真实流水与事件表格区（独立字号、独立列宽拖动、横纵滚动）
                if root.show-table : Rectangle {
                    x: root.is-lr ? (root.canvas-pane-w + root.splitter-sz) : 6px;
                    y: root.is-lr ? 6px : (root.show-canvas ? (root.canvas-pane-h + root.splitter-sz) : 6px);
                    width: max(220px, root.table-pane-w - (root.is-lr ? 6px : 12px));
                    height: max(140px, root.table-pane-h - (root.is-lr ? 12px : (root.show-canvas ? 6px : 12px)));
                    background: #ffffff;
                    border-radius: 8px;
                    border-width: 1px;
                    border-color: #dce3ec;
                    clip: true;

                    // 表格顶栏（页签 / 独立字号 / 重置列宽 / 全屏）
                    Rectangle {
                        x: 0px; y: 0px; width: 100%; height: 34px;
                        background: #f8fafc;
                        Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #e5ebf2; }

                        HorizontalLayout {
                            padding-left: 8px; padding-right: 8px; spacing: 4px; alignment: space-between;
                            HorizontalLayout {
                                y: 4px; spacing: 4px;
                                PillBtn { text: "全部事件"; font-sz: 11px; pad-h: 7px; active: root.table-tab == 0; clicked => { root.action("tab_all"); } }
                                PillBtn { text: "当前筛选"; font-sz: 11px; pad-h: 7px; active: root.table-tab == 1; clicked => { root.action("tab_filtered"); } }
                                PillBtn { text: "任务命中"; font-sz: 11px; pad-h: 7px; active: root.table-tab == 2; clicked => { root.action("tab_task"); } }
                                PillBtn { text: "待核候选"; font-sz: 11px; pad-h: 7px; active: root.table-tab == 3; clicked => { root.action("tab_candidates"); } }
                            }
                            HorizontalLayout {
                                y: 4px; spacing: 3px;
                                PillBtn { text: "A-"; font-sz: 11px; pad-h: 6px; clicked => { root.action("table_font_dec"); } }
                                Text { text: root.table-font-size + "px"; font-size: 10.5px; color: #475569; vertical-alignment: center; }
                                PillBtn { text: "A+"; font-sz: 11px; pad-h: 6px; clicked => { root.action("table_font_inc"); } }
                                PillBtn { text: "重置列宽"; font-sz: 11px; pad-h: 6px; clicked => { root.action("table_reset_cols"); } }
                                PillBtn {
                                    text: root.split-mode == 3 ? "还原" : "全屏";
                                    font-sz: 11px; pad-h: 7px;
                                    clicked => { root.action(root.split-mode == 3 ? "layout_restore" : "layout_table_full"); }
                                }
                            }
                        }
                    }

                    // 可横纵滚动真实表格主体
                    ledger-viewport := Flickable {
                        x: 0px;
                        y: 34px;
                        width: 100%;
                        height: max(80px, parent.height - 34px);
                        // 固定 30px 行高。仅实例化可见行及上下缓冲，保留表头和横向列宽拖动。
                        property <int> first-row: max(0, min(root.table-rows.length, floor(-self.viewport-y / 30px) - 2));
                        property <int> window-size: min(root.table-rows.length - self.first-row, ceil(self.height / 30px) + 4);
                        viewport-width: max(self.width, root.table-total-w * 1px);
                        viewport-height: max(self.height, (32 + root.table-rows.length * 30 + 16) * 1px);
                        viewport-x <=> root.table-scroll-x;
                        viewport-y <=> root.table-scroll-y;
                        flicked => { root.table-scroll-sync(self.viewport-x / 1px, self.viewport-y / 1px); }

                        // 表头行（7 列，每列右侧带独立拖动调宽手柄）
                        Rectangle {
                            x: 0px; y: 0px;
                            width: max(parent.width, root.table-total-w * 1px);
                            height: 30px;
                            background: #f1f5f9;
                            Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #dce3ec; }

                            HorizontalLayout {
                                padding-left: 8px; padding-right: 8px; spacing: 0px;
                                // Col 0: 交易时间
                                Rectangle {
                                    width: root.col-w0 * 1px; height: 100%;
                                    Text { x: 4px; width: parent.width - 10px; height: 100%; text: "交易时间"; font-size: 11.5px; font-weight: 700; color: #334e68; vertical-alignment: center; overflow: elide; }
                                    TouchArea {
                                        x: parent.width - 6px; y: 0px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize;
                                        moved => { if (self.pressed) { root.col-resize(0, (self.mouse-x - self.pressed-x) / 1px); } }
                                    }
                                }
                                // Col 1: 付款方
                                Rectangle {
                                    width: root.col-w1 * 1px; height: 100%;
                                    Text { x: 4px; width: parent.width - 10px; height: 100%; text: "付款方"; font-size: 11.5px; font-weight: 700; color: #334e68; vertical-alignment: center; overflow: elide; }
                                    TouchArea {
                                        x: parent.width - 6px; y: 0px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize;
                                        moved => { if (self.pressed) { root.col-resize(1, (self.mouse-x - self.pressed-x) / 1px); } }
                                    }
                                }
                                // Col 2: 收款方
                                Rectangle {
                                    width: root.col-w2 * 1px; height: 100%;
                                    Text { x: 4px; width: parent.width - 10px; height: 100%; text: "收款方"; font-size: 11.5px; font-weight: 700; color: #334e68; vertical-alignment: center; overflow: elide; }
                                    TouchArea {
                                        x: parent.width - 6px; y: 0px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize;
                                        moved => { if (self.pressed) { root.col-resize(2, (self.mouse-x - self.pressed-x) / 1px); } }
                                    }
                                }
                                // Col 3: 发生额(CNY)
                                Rectangle {
                                    width: root.col-w3 * 1px; height: 100%;
                                    Text { x: 4px; width: parent.width - 10px; height: 100%; text: "发生额(元)"; font-size: 11.5px; font-weight: 700; color: #334e68; horizontal-alignment: right; vertical-alignment: center; overflow: elide; }
                                    TouchArea {
                                        x: parent.width - 6px; y: 0px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize;
                                        moved => { if (self.pressed) { root.col-resize(3, (self.mouse-x - self.pressed-x) / 1px); } }
                                    }
                                }
                                // Col 4: 证据状态
                                Rectangle {
                                    width: root.col-w4 * 1px; height: 100%;
                                    Text { x: 6px; width: parent.width - 12px; height: 100%; text: "证据状态"; font-size: 11.5px; font-weight: 700; color: #334e68; vertical-alignment: center; overflow: elide; }
                                    TouchArea {
                                        x: parent.width - 6px; y: 0px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize;
                                        moved => { if (self.pressed) { root.col-resize(4, (self.mouse-x - self.pressed-x) / 1px); } }
                                    }
                                }
                                // Col 5: 本方账簿
                                Rectangle {
                                    width: root.col-w5 * 1px; height: 100%;
                                    Text { x: 4px; width: parent.width - 10px; height: 100%; text: "本方账簿"; font-size: 11.5px; font-weight: 700; color: #334e68; vertical-alignment: center; overflow: elide; }
                                    TouchArea {
                                        x: parent.width - 6px; y: 0px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize;
                                        moved => { if (self.pressed) { root.col-resize(5, (self.mouse-x - self.pressed-x) / 1px); } }
                                    }
                                }
                                // Col 6: 摘要/来源
                                Rectangle {
                                    width: root.col-w6 * 1px; height: 100%;
                                    Text { x: 4px; width: parent.width - 10px; height: 100%; text: "摘要与来源"; font-size: 11.5px; font-weight: 700; color: #334e68; vertical-alignment: center; overflow: elide; }
                                    TouchArea {
                                        x: parent.width - 6px; y: 0px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize;
                                        moved => { if (self.pressed) { root.col-resize(6, (self.mouse-x - self.pressed-x) / 1px); } }
                                    }
                                }
                            }
                        }

                        // 数据行
                        for slot in ledger-viewport.window-size : Rectangle {
                            property <int> idx: ledger-viewport.first-row + slot;
                            property <LedgerRowItem> entry-data: root.table-rows[idx];
                            property <bool> highlighted: entry-data.event-id == root.selected-event;
                            x: 0px;
                            y: (30 + idx * 30) * 1px;
                            width: max(parent.width, root.table-total-w * 1px);
                            height: 30px;
                            background: highlighted
                                ? #e2effa
                                : (entry-data.pending ? #fffbeb : (Math.mod(idx, 2) == 0 ? #ffffff : #f9fbfd));
                            Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #edf1f6; }

                            HorizontalLayout {
                                padding-left: 8px; padding-right: 8px; spacing: 0px;
                                Text { width: root.col-w0 * 1px; text: entry-data.time-text; font-size: root.table-font-size * 1px; color: #334155; vertical-alignment: center; overflow: elide; }
                                Text { width: root.col-w1 * 1px; text: entry-data.src-text; font-size: root.table-font-size * 1px; font-weight: highlighted ? 700 : 500; color: #1e293b; vertical-alignment: center; overflow: elide; }
                                Text { width: root.col-w2 * 1px; text: entry-data.dst-text; font-size: root.table-font-size * 1px; font-weight: highlighted ? 700 : 500; color: #1e293b; vertical-alignment: center; overflow: elide; }
                                Text { width: root.col-w3 * 1px; text: entry-data.amount-text; font-size: root.table-font-size * 1px; font-weight: 700; color: #0f4c5c; horizontal-alignment: right; vertical-alignment: center; overflow: elide; }
                                Text { width: root.col-w4 * 1px; text: "  " + entry-data.status-text; font-size: (root.table-font-size - 1) * 1px; font-weight: 600; color: entry-data.pending ? #b45309 : #0f766e; vertical-alignment: center; overflow: elide; }
                                Text { width: root.col-w5 * 1px; text: entry-data.owner-text; font-size: root.table-font-size * 1px; color: #475569; vertical-alignment: center; overflow: elide; }
                                Text { width: root.col-w6 * 1px; text: entry-data.summary-text; font-size: (root.table-font-size - 0.5) * 1px; color: #475569; vertical-alignment: center; overflow: elide; }
                            }

                            TouchArea {
                                width: 100%; height: 100%;
                                mouse-cursor: pointer;
                                clicked => { root.select-table-row(entry-data.event-id); }
                            }
                        }

                        if root.table-rows.length == 0 : Text {
                            x: 16px; y: 48px;
                            text: "当前视图暂无流水记录，请在左栏「流水管理」导入账簿或调整筛选条件。";
                            font-size: 12.5px;
                            color: #64748b;
                        }
                    }
                }

                // [3A-4] 底部单行提示/待核建议栏（全屏时可隐藏）
                if root.show-suggestion-bar : Rectangle {
                    x: 6px;
                    y: root.center-h;
                    width: max(200px, root.main-w - 12px);
                    height: 30px;
                    border-radius: 6px;
                    background: root.pending-badge-count > 0 ? #fff7ed : #eef4fa;
                    border-width: 1px;
                    border-color: root.pending-badge-count > 0 ? #f3c489 : #d2e0ee;

                    HorizontalLayout {
                        padding-left: 10px; padding-right: 8px; spacing: 8px; alignment: space-between;
                        HorizontalLayout {
                            spacing: 8px;
                            Rectangle {
                                y: 5px; height: 20px; border-radius: 4px;
                                background: root.pending-badge-count > 0 ? #d97706 : #1d5b8a;
                                HorizontalLayout {
                                    padding-left: 6px; padding-right: 6px;
                                    Text { text: root.suggestion-tag; font-size: 10.5px; font-weight: 700; color: #ffffff; vertical-alignment: center; }
                                }
                            }
                            Text {
                                text: root.suggestion-text;
                                font-size: 11.5px;
                                color: #1e3a5f;
                                vertical-alignment: center;
                                overflow: elide;
                            }
                        }
                        HorizontalLayout {
                            y: 2px; spacing: 4px;
                            PillBtn {
                                text: root.suggestion-action-label;
                                font-sz: 10.5px; pad-h: 7px;
                                accent-warn: root.pending-badge-count > 0;
                                clicked => { root.action("suggestion_open"); }
                            }
                            if root.split-mode == 2 || root.split-mode == 3 : PillBtn {
                                text: "隐藏栏";
                                font-sz: 10.5px; pad-h: 6px;
                                clicked => { root.action("toggle_hide_suggestion"); }
                            }
                        }
                    }
                }
            }

            // --- 3B. 管理子页 1：项目与加密工作库（支持最近库、文件选择、项目切换与新建、P0诊断） ---
            if root.nav-page == 1 : ScrollView {
                width: 100%; height: 100%;
                VerticalLayout {
                    padding: 14px; spacing: 12px; alignment: start;
                    HorizontalLayout {
                        alignment: space-between;
                        Text { text: "项目与加密工作库管理"; font-size: 16px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                        PillBtn { text: "← 返回分析工作台（恢复现场）"; active: true; clicked => { root.action("back_to_analysis"); } }
                    }

                    // 加密工作库卡片
                    Rectangle {
                        background: #ffffff; border-radius: 8px; border-width: 1px; border-color: #dce3ec;
                        VerticalLayout {
                            padding: 12px; spacing: 8px;
                            Text { text: "1. 本地 SQLCipher 加密工作库（口令遮蔽，错误口令绝不覆盖文件）"; font-size: 13px; font-weight: 700; color: #1d3f5e; }
                            HorizontalLayout {
                                spacing: 6px;
                                LineEdit { text <=> root.db-path; placeholder-text: "加密工作库路径（可点右侧选择文件）"; horizontal-stretch: 3; }
                                PillBtn { text: "选择文件"; enabled: !root.busy; clicked => { root.action("pick_db_file"); } }
                                LineEdit { text <=> root.db-key; input-type: InputType.password; placeholder-text: "库口令（遮蔽）"; horizontal-stretch: 2; }
                                PillBtn { text: "新建加密库"; active: true; enabled: !root.busy; clicked => { root.action("db_create"); } }
                                PillBtn { text: "解锁打开"; enabled: !root.busy; clicked => { root.action("db_unlock"); } }
                                PillBtn { text: "内存演示"; enabled: !root.busy; clicked => { root.action("db_demo"); } }
                            }
                            if root.recent-dbs.length > 0 : HorizontalLayout {
                                spacing: 6px; alignment: start;
                                Text { text: "最近工作库："; font-size: 11.5px; color: #64748b; vertical-alignment: center; }
                                for rdb in root.recent-dbs : PillBtn {
                                    text: rdb.name;
                                    font-sz: 11px;
                                    clicked => { root.item-action("select_recent_db", rdb.path); }
                                }
                            }
                            HorizontalLayout {
                                spacing: 6px; alignment: start;
                                PillBtn { text: "环境诊断(P0)"; enabled: !root.busy; clicked => { root.action("probe"); } }
                                PillBtn { text: "加密库自检"; enabled: !root.busy; clicked => { root.action("crypto"); } }
                            }
                        }
                    }

                    // 跨年项目列表与新建卡片
                    Rectangle {
                        background: #ffffff; border-radius: 8px; border-width: 1px; border-color: #dce3ec;
                        VerticalLayout {
                            padding: 12px; spacing: 8px;
                            Text { text: "2. 跨年独立项目（SQL 查询层硬隔离，点击即可切换，无需手输内部 ID）"; font-size: 13px; font-weight: 700; color: #1d3f5e; }
                            HorizontalLayout {
                                spacing: 6px;
                                LineEdit { text <=> root.project-id; placeholder-text: "新项目标识(如 p2026，可留空自动生成)"; width: 170px; }
                                LineEdit { text <=> root.new-project-name; placeholder-text: "项目名称（如 2026涉农专项）"; horizontal-stretch: 2; }
                                LineEdit { text <=> root.new-project-year; placeholder-text: "年度(如 2026)"; width: 96px; }
                                LineEdit { text <=> root.new-project-desc; placeholder-text: "项目说明"; horizontal-stretch: 2; }
                                PillBtn { text: "新建并进入项目"; active: true; enabled: !root.busy; clicked => { root.action("project_create"); } }
                            }
                            for pr in root.project-list : Rectangle {
                                height: 40px; border-radius: 6px;
                                background: pr.active ? #e7f0f8 : #f8fafc;
                                border-width: 1px; border-color: pr.active ? #1d5b8a : #e2e8f0;
                                HorizontalLayout {
                                    padding-left: 10px; padding-right: 10px; spacing: 10px; alignment: space-between;
                                    HorizontalLayout {
                                        spacing: 10px;
                                        Text { text: pr.name; font-size: 12.5px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                                        Text { text: pr.year-text; font-size: 11px; color: #475569; vertical-alignment: center; }
                                        Text { text: "批次 " + pr.batch-count + "  |  修订 " + pr.revision; font-size: 11px; color: #334e68; vertical-alignment: center; }
                                        Text { text: pr.description; font-size: 11px; color: #64748b; vertical-alignment: center; overflow: elide; }
                                    }
                                    PillBtn {
                                        y: 7px;
                                        text: pr.active ? "当前项目" : "切换进入";
                                        active: pr.active;
                                        enabled: !root.busy && !pr.active;
                                        clicked => { root.item-action("switch_project", pr.id); }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // --- 3C. 管理子页 2：流水管理（文件选择器导入、引导映射、本机批次、跨年勾选引用、解除引用 vs 物理删除） ---
            if root.nav-page == 2 : ScrollView {
                width: 100%; height: 100%;
                VerticalLayout {
                    padding: 14px; spacing: 12px; alignment: start;
                    HorizontalLayout {
                        alignment: space-between;
                        Text { text: "流水与批次管理 · " + root.active-project-label; font-size: 16px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                        PillBtn { text: "← 返回分析工作台（恢复现场）"; active: true; clicked => { root.action("back_to_analysis"); } }
                    }

                    // 导入与引导映射卡片
                    Rectangle {
                        background: #ffffff; border-radius: 8px; border-width: 1px; border-color: #dce3ec;
                        VerticalLayout {
                            padding: 12px; spacing: 8px;
                            Text { text: "1. 导入标准合同 XLSX 或银行原始电子流水（XLSX / XLS / CSV）"; font-size: 13px; font-weight: 700; color: #1d3f5e; }
                            HorizontalLayout {
                                spacing: 6px;
                                LineEdit { text <=> root.source; placeholder-text: "选择或输入流水文件路径"; horizontal-stretch: 3; }
                                PillBtn { text: "选择文件"; enabled: !root.busy; clicked => { root.action("pick_source_file"); } }
                                PillBtn { text: "预览导入"; active: true; enabled: !root.busy; clicked => { root.action("preview"); } }
                                PillBtn { text: "样例 A"; enabled: !root.busy; clicked => { root.action("preview_a"); } }
                                PillBtn { text: "样例 B"; enabled: !root.busy; clicked => { root.action("preview_b"); } }
                                PillBtn { text: "确认写入"; active: root.preview-ready && !root.import-merge-ready; enabled: !root.busy && root.preview-ready && !root.import-merge-ready; clicked => { root.action("commit"); } }
                                if root.import-merge-ready : PillBtn { text: "写入并归并"; active: true; enabled: !root.busy; clicked => { root.action("commit_merge"); } }
                                if root.import-merge-ready : PillBtn { text: "写入(拒归并)"; accent-warn: true; enabled: !root.busy; clicked => { root.action("commit_reject_merge"); } }
                                if root.preview-ready || root.mapping-ready : PillBtn { text: "取消"; enabled: !root.busy; clicked => { root.action("cancel"); } }
                            }
                            if root.mapping-ready : Rectangle {
                                background: #f8fafc; border-radius: 6px; border-width: 1px; border-color: #dce3ec;
                                VerticalLayout {
                                    padding: 8px; spacing: 6px;
                                    Text { text: "原始银行表引导映射与主体核对（" + root.sheet-label + "）"; font-size: 11.5px; font-weight: 700; color: #1d4d6b; }
                                    HorizontalLayout {
                                        spacing: 5px;
                                        PillBtn { text: "切表"; enabled: !root.busy; clicked => { root.action("map_next_sheet"); } }
                                        LineEdit { text <=> root.map-owner; placeholder-text: "主账号/卡号"; horizontal-stretch: 2; }
                                        LineEdit { text <=> root.map-owner-name; placeholder-text: "本方户名"; horizontal-stretch: 1; }
                                        LineEdit { text <=> root.map-owner-cards; placeholder-text: "关联卡号(多卡显式确认)"; horizontal-stretch: 2; }
                                        LineEdit { text <=> root.map-overrides; placeholder-text: "列微调(如 dir=14)"; horizontal-stretch: 1; }
                                        PillBtn { text: root.mapping-reverse ? "倒序:开" : "倒序:关"; enabled: !root.busy; clicked => { root.action("map_toggle_rev"); } }
                                        PillBtn { text: "刷新"; enabled: !root.busy; clicked => { root.action("map_refresh"); } }
                                        PillBtn { text: "按映射预检"; active: true; enabled: !root.busy; clicked => { root.action("map_confirm"); } }
                                        PillBtn { text: "存标准表"; enabled: !root.busy; clicked => { root.action("map_export"); } }
                                    }
                                }
                            }
                        }
                    }

                    // 当前项目已引用批次卡片
                    Rectangle {
                        background: #ffffff; border-radius: 8px; border-width: 1px; border-color: #dce3ec;
                        VerticalLayout {
                            padding: 12px; spacing: 8px;
                            HorizontalLayout {
                                alignment: space-between;
                                Text { text: "2. 当前项目已引用流水（解除引用与物理删除分开，操作前显示影响）"; font-size: 13px; font-weight: 700; color: #1d3f5e; vertical-alignment: center; }
                                HorizontalLayout {
                                    spacing: 6px;
                                    Text { text: "选中：" + root.selected-batch-short; font-size: 11px; color: #475569; vertical-alignment: center; }
                                    PillBtn { text: root.unlink-armed ? "确认解除引用" : "解除引用"; accent-warn: true; enabled: !root.busy && root.has-batch; clicked => { root.action("unlink_selected"); } }
                                    PillBtn { text: root.delete-armed ? "确认物理删除" : "物理删除本机批次"; accent-danger: true; enabled: !root.busy && root.has-batch; clicked => { root.action("delete_selected"); } }
                                }
                            }
                            for b in root.batch-list : Rectangle {
                                height: 42px; border-radius: 6px;
                                background: b.selected ? #e7f0f8 : #f8fafc;
                                border-width: 1px; border-color: b.selected ? #1d5b8a : #e2e8f0;
                                HorizontalLayout {
                                    padding-left: 10px; padding-right: 10px; spacing: 10px; alignment: space-between;
                                    HorizontalLayout {
                                        spacing: 10px;
                                        Text { text: b.owner; font-size: 12.5px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                                        Text { text: b.filename; font-size: 11.5px; color: #334e68; vertical-alignment: center; }
                                        Text { text: b.period; font-size: 11px; color: #475569; vertical-alignment: center; }
                                        Text { text: b.row-count + " 行"; font-size: 11px; font-weight: 600; color: #0f4c5c; vertical-alignment: center; }
                                        Text { text: b.quality; font-size: 11px; color: #0f766e; vertical-alignment: center; }
                                        Text { text: "来源:" + b.origin-project; font-size: 11px; color: #64748b; vertical-alignment: center; }
                                    }
                                    HorizontalLayout {
                                        y: 8px; spacing: 4px;
                                        PillBtn { text: "来源详情"; font-sz: 10.5px; clicked => { root.item-action("batch_detail", b.hash); } }
                                        PillBtn { text: b.selected ? "已选中" : "选中"; font-sz: 10.5px; active: b.selected; clicked => { root.item-action("select_batch", b.hash); } }
                                    }
                                }
                            }
                            if root.batch-list.length == 0 : Text { text: "当前项目尚未导入或引用任何流水批次。"; font-size: 12px; color: #64748b; }
                        }
                    }

                    // 跨年显式引用历史批次（按需拉取最小目录 + 勾选 + 填用途，无需手输摘要前缀）
                    Rectangle {
                        background: #ffffff; border-radius: 8px; border-width: 1px; border-color: #dce3ec;
                        VerticalLayout {
                            padding: 12px; spacing: 8px;
                            HorizontalLayout {
                                alignment: space-between;
                                Text { text: "3. 跨年引用本机历史批次（按需拉取最小目录，绝不静默加载无关项目）"; font-size: 13px; font-weight: 700; color: #1d3f5e; vertical-alignment: center; }
                                PillBtn { text: "刷新可引用历史目录"; enabled: !root.busy; clicked => { root.action("project_list"); } }
                            }
                            HorizontalLayout {
                                spacing: 6px;
                                LineEdit { text <=> root.ref-purpose; placeholder-text: "填写本次跨年引用目的（勾选下方历史批次后点预检引用）"; horizontal-stretch: 3; }
                                PillBtn { text: "预检选中引用"; enabled: !root.busy; clicked => { root.action("ref_preview_checked"); } }
                                PillBtn { text: "确认引用"; active: root.ref-preview-ready; enabled: !root.busy && root.ref-preview-ready; clicked => { root.action("ref_confirm"); } }
                            }
                            for c in root.catalog-list : Rectangle {
                                height: 38px; border-radius: 6px;
                                background: c.checked ? #e7f0f8 : #f8fafc;
                                border-width: 1px; border-color: c.checked ? #1d5b8a : #e2e8f0;
                                HorizontalLayout {
                                    padding-left: 10px; padding-right: 10px; spacing: 8px; alignment: space-between;
                                    HorizontalLayout {
                                        spacing: 10px;
                                        Text { text: c.owner; font-size: 12px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                                        Text { text: "表:" + c.sheet-name + " · " + c.row-count + "行"; font-size: 11px; color: #334e68; vertical-alignment: center; }
                                        Text { text: "期间:" + c.period; font-size: 11px; color: #475569; vertical-alignment: center; }
                                        Text { text: "原属:" + c.origin-project + " · 取得:" + c.acquired-at; font-size: 11px; color: #64748b; vertical-alignment: center; }
                                    }
                                    PillBtn {
                                        y: 6px;
                                        text: c.already-in-project ? "已在当前项目" : (c.checked ? "✓ 已勾选" : "勾选引用");
                                        active: c.checked;
                                        enabled: !c.already-in-project && !root.busy;
                                        clicked => { root.item-action("toggle_catalog_batch", c.hash); }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // --- 3D. 管理子页 3：人员信息库与身份核实（P4.6 强身份规则，可视化点选，无需手输内部 ID） ---
            if root.nav-page == 3 : ScrollView {
                width: 100%; height: 100%;
                VerticalLayout {
                    padding: 14px; spacing: 12px; alignment: start;
                    HorizontalLayout {
                        alignment: space-between;
                        Text { text: "人员信息库与身份核实 · " + root.active-project-label; font-size: 16px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                        HorizontalLayout {
                            spacing: 6px;
                            PillBtn { text: "导出脱敏人员报告"; enabled: !root.busy; clicked => { root.action("prin_show"); } }
                            PillBtn { text: "← 返回分析工作台（恢复现场）"; active: true; clicked => { root.action("back_to_analysis"); } }
                        }
                    }

                    // 1. 登记与核实人员/机构
                    Rectangle {
                        background: #ffffff; border-radius: 8px; border-width: 1px; border-color: #dce3ec;
                        VerticalLayout {
                            padding: 12px; spacing: 8px;
                            Text { text: "1. 人员/机构登记与独立证件核实（证件加密存储且全程脱敏；仅同名绝不自动合并）"; font-size: 13px; font-weight: 700; color: #1d3f5e; }
                            HorizontalLayout {
                                spacing: 6px;
                                PillBtn { text: root.prin-is-org ? "机构" : "自然人"; enabled: !root.busy; clicked => { root.action("toggle_prin_kind"); } }
                                LineEdit { text <=> root.prin-name; placeholder-text: "姓名 / 机构全称"; width: 132px; }
                                LineEdit { text <=> root.prin-id-type; placeholder-text: "证件类型"; width: 108px; }
                                LineEdit { text <=> root.prin-id-num; input-type: InputType.password; placeholder-text: "完整证件号/信用码(遮蔽)"; horizontal-stretch: 2; }
                                LineEdit { text <=> root.prin-basis; placeholder-text: "核实来源依据（如 开户资料/工商底档）"; horizontal-stretch: 2; }
                                PillBtn { text: "登记主体"; active: true; enabled: !root.busy; clicked => { root.action("prin_register"); } }
                                if root.pending-merge-ready : PillBtn { text: "确认同证归并"; active: true; enabled: !root.busy; clicked => { root.action("prin_confirm_merge"); } }
                                if root.pending-merge-ready : PillBtn { text: "拒绝归并"; accent-warn: true; enabled: !root.busy; clicked => { root.action("prin_reject_merge"); } }
                            }
                            HorizontalLayout {
                                spacing: 6px; alignment: space-between;
                                Text { text: "当前选中主体：" + root.selected-principal-label; font-size: 11.5px; font-weight: 600; color: #1d4d6b; vertical-alignment: center; }
                                HorizontalLayout {
                                    spacing: 6px;
                                    LineEdit { text <=> root.identity-revoke-reason; placeholder-text: "撤销理由（撤销身份或归属时填写）"; width: 210px; }
                                    PillBtn { text: "人工核实身份"; active: true; enabled: !root.busy; clicked => { root.action("verify_selected_principal"); } }
                                    PillBtn { text: "撤销身份核实"; accent-danger: true; enabled: !root.busy; clicked => { root.action("revoke_selected_principal"); } }
                                }
                            }
                            for p in root.principal-list : Rectangle {
                                height: 40px; border-radius: 6px;
                                background: p.selected ? #e7f0f8 : #f8fafc;
                                border-width: 1px; border-color: p.selected ? #1d5b8a : #e2e8f0;
                                HorizontalLayout {
                                    padding-left: 10px; padding-right: 10px; spacing: 8px; alignment: space-between;
                                    HorizontalLayout {
                                        spacing: 10px;
                                        Text { text: p.name + " (" + p.kind-label + ")"; font-size: 12.5px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                                        Text { text: p.id-type + " " + p.id-masked; font-size: 11.5px; color: #334e68; vertical-alignment: center; }
                                        Rectangle {
                                            y: 10px; height: 20px; border-radius: 4px;
                                            background: p.identity-verified ? #dcfce7 : #fef3c7;
                                            HorizontalLayout {
                                                padding-left: 6px; padding-right: 6px;
                                                Text { text: p.identity-status; font-size: 10.5px; font-weight: 700; color: p.identity-verified ? #166534 : #92400f; vertical-alignment: center; }
                                            }
                                        }
                                        Text { text: "账户 " + p.account-count + " · 批次 " + p.batch-count + " · " + p.row-count + "行"; font-size: 11px; color: #475569; vertical-alignment: center; }
                                    }
                                    PillBtn { y: 7px; text: p.selected ? "已选中" : "选中"; font-sz: 10.5px; active: p.selected; clicked => { root.item-action("select_principal", p.id); } }
                                }
                            }
                        }
                    }

                    // 2. 账户与 1账号N卡号 树形操作（完全免手输 ID）
                    Rectangle {
                        background: #ffffff; border-radius: 8px; border-width: 1px; border-color: #dce3ec;
                        VerticalLayout {
                            padding: 12px; spacing: 8px;
                            Text { text: "2. 账户与卡号归属（先选中主体/账户/卡号再点按钮，原始观察行永不篡改）"; font-size: 13px; font-weight: 700; color: #1d3f5e; }
                            HorizontalLayout {
                                spacing: 6px;
                                LineEdit { text <=> root.acct-bank-input; placeholder-text: "开户行"; width: 120px; }
                                LineEdit { text <=> root.acct-key-input; placeholder-text: "账簿标识(账号或仅卡号)"; horizontal-stretch: 2; }
                                LineEdit { text <=> root.acct-master-input; placeholder-text: "主账号(补主号时填)"; horizontal-stretch: 2; }
                                PillBtn { text: "登记账户"; enabled: !root.busy; clicked => { root.action("register_account_form"); } }
                                PillBtn { text: "归入选中主体"; enabled: !root.busy; clicked => { root.action("link_selected_account"); } }
                                PillBtn { text: "核实账户归属"; active: true; enabled: !root.busy; clicked => { root.action("verify_selected_account"); } }
                                PillBtn { text: "补主账号"; enabled: !root.busy; clicked => { root.action("backfill_selected_account"); } }
                                PillBtn { text: "撤销归属"; accent-warn: true; enabled: !root.busy; clicked => { root.action("unlink_selected_account"); } }
                            }
                            for a in root.account-list : Rectangle {
                                height: 40px; border-radius: 6px;
                                background: a.selected ? #e7f0f8 : #f8fafc;
                                border-width: 1px; border-color: a.selected ? #1d5b8a : #e2e8f0;
                                HorizontalLayout {
                                    padding-left: 10px; padding-right: 10px; spacing: 8px; alignment: space-between;
                                    HorizontalLayout {
                                        spacing: 8px;
                                        Text { text: a.bank-name + " · " + a.ledger-key; font-size: 12px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                                        if a.master-account != "" : Text { text: "主号:" + a.master-account; font-size: 11px; color: #334e68; vertical-alignment: center; }
                                        Text { text: "归属:" + a.principal-name; font-size: 11px; color: #1d4d6b; vertical-alignment: center; }
                                        Rectangle {
                                            y: 10px; height: 20px; border-radius: 4px;
                                            background: a.identity-verified ? #dcfce7 : #fef3c7;
                                            HorizontalLayout {
                                                padding-left: 5px; padding-right: 5px;
                                                Text { text: a.identity-status; font-size: 10px; font-weight: 700; color: a.identity-verified ? #166534 : #92400f; vertical-alignment: center; }
                                            }
                                        }
                                        Rectangle {
                                            y: 10px; height: 20px; border-radius: 4px;
                                            background: a.has-own-ledger ? #e0f2fe : #f1f5f9;
                                            HorizontalLayout {
                                                padding-left: 5px; padding-right: 5px;
                                                Text { text: a.ledger-status; font-size: 10px; font-weight: 600; color: a.has-own-ledger ? #075985 : #64748b; vertical-alignment: center; }
                                            }
                                        }
                                    }
                                    PillBtn { y: 7px; text: a.selected ? "已选中" : "选中"; font-sz: 10.5px; active: a.selected; clicked => { root.item-action("select_account", a.id); } }
                                }
                            }
                            HorizontalLayout {
                                spacing: 6px;
                                LineEdit { text <=> root.card-no-input; placeholder-text: "绑定卡号(给选中账户)"; horizontal-stretch: 2; }
                                LineEdit { text <=> root.card-valid-from; placeholder-text: "有效起日 YYYY-MM-DD"; width: 132px; }
                                LineEdit { text <=> root.card-valid-to; placeholder-text: "有效止日 YYYY-MM-DD"; width: 132px; }
                                PillBtn { text: "绑定卡号"; enabled: !root.busy; clicked => { root.action("bind_card_form"); } }
                                PillBtn { text: "确认选中卡"; active: true; enabled: !root.busy; clicked => { root.action("confirm_selected_card"); } }
                                PillBtn { text: "撤销选中卡"; accent-danger: true; enabled: !root.busy; clicked => { root.action("revoke_selected_card"); } }
                            }
                            for c in root.card-list : Rectangle {
                                height: 34px; border-radius: 5px;
                                background: c.selected ? #e7f0f8 : #f8fafc;
                                border-width: 1px; border-color: c.selected ? #1d5b8a : #e2e8f0;
                                HorizontalLayout {
                                    padding-left: 10px; padding-right: 10px; spacing: 8px; alignment: space-between;
                                    HorizontalLayout {
                                        spacing: 10px;
                                        Text { text: "卡号 " + c.card-no; font-size: 11.5px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                                        Text { text: "有效期 " + c.valid-span; font-size: 11px; color: #475569; vertical-alignment: center; }
                                        Text { text: c.status-label; font-size: 11px; font-weight: 700; color: c.status == "confirmed" ? #166534 : (c.status == "revoked" ? #991b1b : #92400f); vertical-alignment: center; }
                                        Text { text: c.source-basis; font-size: 10.5px; color: #64748b; vertical-alignment: center; overflow: elide; }
                                    }
                                    PillBtn { y: 4px; text: c.selected ? "已选中" : "选中"; font-sz: 10.5px; active: c.selected; clicked => { root.item-action("select_card", c.id); } }
                                }
                            }
                        }
                    }

                    // 3. 项目内可重算对手账户线索（P4.6 身份前置规则：同名不同卡分列、冲突待核、不凭显示文本分组）
                    Rectangle {
                        background: #ffffff; border-radius: 8px; border-width: 1px; border-color: #dce3ec;
                        VerticalLayout {
                            padding: 12px; spacing: 8px;
                            Text { text: "3. 对手账户线索（按完整号码与一致户名可重算汇总；同名不同卡分列；身份与流水覆盖分开展示）"; font-size: 13px; font-weight: 700; color: #1d3f5e; }
                            for cl in root.clue-list : Rectangle {
                                height: 40px; border-radius: 6px;
                                background: cl.selected ? #e7f0f8 : (cl.has-conflict ? #fef2f2 : #f8fafc);
                                border-width: 1px; border-color: cl.selected ? #1d5b8a : (cl.has-conflict ? #fca5a5 : #e2e8f0);
                                HorizontalLayout {
                                    padding-left: 10px; padding-right: 10px; spacing: 8px; alignment: space-between;
                                    HorizontalLayout {
                                        spacing: 8px;
                                        Text { text: cl.account-name + " · " + cl.account-no; font-size: 12px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                                        Text { text: cl.direction-label + " · " + cl.party-summary + " · " + cl.tx-count + "笔 · " + cl.total-text; font-size: 11px; font-weight: 600; color: #0f4c5c; vertical-alignment: center; }
                                        if cl.pending-text != "" : Text { text: cl.pending-text; font-size: 10.5px; font-weight: 700; color: #b45309; vertical-alignment: center; }
                                        Rectangle {
                                            y: 10px; height: 20px; border-radius: 4px;
                                            background: cl.identity-verified ? #dcfce7 : #fef3c7;
                                            HorizontalLayout {
                                                padding-left: 5px; padding-right: 5px;
                                                Text { text: cl.identity-status; font-size: 10px; font-weight: 700; color: cl.identity-verified ? #166534 : #92400f; vertical-alignment: center; }
                                            }
                                        }
                                        Text { text: cl.ledger-status; font-size: 10.5px; color: #475569; vertical-alignment: center; }
                                        if cl.has-conflict : Text { text: "⚠ " + cl.conflict-note; font-size: 10.5px; font-weight: 700; color: #b91c1c; vertical-alignment: center; }
                                    }
                                    PillBtn { y: 7px; text: "建账/查看"; font-sz: 10.5px; clicked => { root.item-action("clue_fill_account", cl.clue-key); } }
                                }
                            }
                            if root.unlinkable-clue-summary != "" : Rectangle {
                                border-radius: 5px;
                                background: #fffbeb;
                                border-width: 1px;
                                border-color: #fde68a;
                                HorizontalLayout {
                                    padding: 8px;
                                    Text { text: root.unlinkable-clue-summary; font-size: 11px; color: #92400f; wrap: word-wrap; }
                                }
                            }
                            if root.clue-list.length == 0 && root.unlinkable-clue-summary == "" : Text { text: "当前项目暂无外部对手账户线索。"; font-size: 12px; color: #64748b; }
                        }
                    }
                }
            }

            // --- 3E. 管理子页 4：待核候选与隔离区 ---
            if root.nav-page == 4 : ScrollView {
                width: 100%; height: 100%;
                VerticalLayout {
                    padding: 14px; spacing: 12px; alignment: start;
                    HorizontalLayout {
                        alignment: space-between;
                        Text { text: "待核多候选复核与隔离区"; font-size: 16px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                        PillBtn { text: "← 返回分析工作台（恢复现场）"; active: true; clicked => { root.action("back_to_analysis"); } }
                    }
                    Rectangle {
                        background: #ffffff; border-radius: 8px; border-width: 1px; border-color: #dce3ec;
                        VerticalLayout {
                            padding: 12px; spacing: 8px;
                            Text { text: "多候选并列复核（绝不按文件顺序抢占配对；可任选候选、填理由确认或撤销）"; font-size: 13px; font-weight: 700; color: #1d3f5e; }
                            HorizontalLayout {
                                spacing: 6px;
                                PillBtn { text: "刷新候选"; enabled: !root.busy; clicked => { root.action("review"); } }
                                PillBtn { text: "上一对"; enabled: !root.busy && root.cand-ready; clicked => { root.action("cand_prev"); } }
                                PillBtn { text: "下一对"; enabled: !root.busy && root.cand-ready; clicked => { root.action("cand_next"); } }
                                Text { text: root.cand-label; font-size: 12px; font-weight: 700; color: #1d4d6b; vertical-alignment: center; }
                                LineEdit { text <=> root.review-reason; placeholder-text: "复核理由（可选，持久留痕）"; horizontal-stretch: 2; }
                                PillBtn { text: "确认同一笔"; active: true; enabled: !root.busy && root.cand-ready; clicked => { root.action("confirm"); } }
                                PillBtn { text: "标为不同笔"; accent-warn: true; enabled: !root.busy && root.cand-ready; clicked => { root.action("distinct"); } }
                                PillBtn { text: "撤销最近复核"; enabled: !root.busy && root.can-undo; clicked => { root.action("undo_review"); } }
                                PillBtn { text: "查看隔离待核"; enabled: !root.busy; clicked => { root.action("quarantine"); } }
                            }
                        }
                    }
                }
            }

            // --- 3F. 管理子页 5：穿透任务管理 ---
            if root.nav-page == 5 : ScrollView {
                width: 100%; height: 100%;
                VerticalLayout {
                    padding: 14px; spacing: 12px; alignment: start;
                    HorizontalLayout {
                        alignment: space-between;
                        Text { text: "穿透任务与运行差异 · " + root.active-project-label; font-size: 16px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                        HorizontalLayout {
                            spacing: 6px;
                            PillBtn { text: "切回项目全部关系"; enabled: !root.busy; clicked => { root.action("all"); } }
                            PillBtn { text: "← 返回分析工作台（恢复现场）"; active: true; clicked => { root.action("back_to_analysis"); } }
                        }
                    }
                    Rectangle {
                        background: #ffffff; border-radius: 8px; border-width: 1px; border-color: #dce3ec;
                        VerticalLayout {
                            padding: 12px; spacing: 8px;
                            Text { text: "新建或重跑穿透任务（在分析工作台流水表中点击任意入账行自动选为起点，无需读懂内部编号）"; font-size: 13px; font-weight: 700; color: #1d3f5e; }
                            HorizontalLayout {
                                spacing: 6px;
                                LineEdit { text <=> root.task-name; placeholder-text: "任务名称"; width: 140px; }
                                Rectangle {
                                    horizontal-stretch: 2;
                                    height: 28px;
                                    border-radius: 5px;
                                    background: #f8fafc;
                                    border-width: 1px;
                                    border-color: #dce3ec;
                                    HorizontalLayout {
                                        padding-left: 8px; padding-right: 8px;
                                        Text { text: root.anchor-summary; font-size: 11.5px; color: #1e3a5f; vertical-alignment: center; overflow: elide; }
                                    }
                                }
                                PillBtn { text: "保存任务"; active: true; enabled: !root.busy; clicked => { root.action("task_save"); } }
                                PillBtn { text: root.task-needs-refresh ? "影响预检*" : "影响预检"; accent-warn: root.task-needs-refresh; enabled: !root.busy; clicked => { root.action("task_impact"); } }
                                PillBtn { text: "运行并进入画布"; enabled: !root.busy; clicked => { root.action("task_run"); } }
                            }
                            for t in root.task-list : Rectangle {
                                height: 42px; border-radius: 6px;
                                background: t.active ? #e7f0f8 : #f8fafc;
                                border-width: 1px; border-color: t.active ? #1d5b8a : #e2e8f0;
                                HorizontalLayout {
                                    padding-left: 10px; padding-right: 10px; spacing: 8px; alignment: space-between;
                                    HorizontalLayout {
                                        spacing: 10px;
                                        Text { text: t.name; font-size: 12.5px; font-weight: 700; color: #162a3e; vertical-alignment: center; }
                                        Text { text: "锚点:" + t.anchor-display; font-size: 11px; color: t.anchor-valid ? #334e68 : #b91c1c; vertical-alignment: center; }
                                        Text { text: "待补:" + t.missing-text; font-size: 11px; color: #64748b; vertical-alignment: center; overflow: elide; }
                                        if t.needs-refresh : Text { text: "⚠ 待刷新"; font-size: 11px; font-weight: 700; color: #b45309; vertical-alignment: center; }
                                    }
                                    HorizontalLayout {
                                        y: 8px; spacing: 4px;
                                        PillBtn { text: "预检影响"; font-sz: 10.5px; clicked => { root.item-action("task_impact_named", t.name); } }
                                        PillBtn { text: "运行查看"; font-sz: 10.5px; active: t.active; clicked => { root.item-action("task_run_named", t.name); } }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // ==================== 4. 右侧抽屉（详情 / 记录与回执，可收起与固定） ====================
        if root.right-w > 0px : Rectangle {
            x: root.width - root.right-w;
            y: 44px;
            width: root.right-w;
            height: root.main-h;
            background: #ffffff;
            Rectangle { x: 0px; y: 0px; width: 1px; height: 100%; background: #dce3ec; }

            // 抽屉顶栏
            Rectangle {
                x: 0px; y: 0px; width: 100%; height: 36px;
                background: #f8fafc;
                Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #e5ebf2; }
                HorizontalLayout {
                    padding-left: 8px; padding-right: 8px; spacing: 4px; alignment: space-between;
                    HorizontalLayout {
                        y: 5px; spacing: 4px;
                        PillBtn { text: "详情与依据"; font-sz: 11px; active: root.right-drawer-tab == 0; clicked => { root.action("drawer_detail"); } }
                        PillBtn { text: "记录与回执"; font-sz: 11px; active: root.right-drawer-tab == 1; clicked => { root.action("drawer_history"); } }
                    }
                    if root.right-drawer-tab == 0 : PillBtn {
                        y: 5px;
                        text: root.detail-pinned ? "已固定" : "固定";
                        font-sz: 10.5px; pad-h: 7px;
                        active: root.detail-pinned;
                        clicked => { root.action("toggle_detail_pin"); }
                    }
                }
            }

            // Tab 0: 详情与原始依据
            if root.right-drawer-tab == 0 : VerticalLayout {
                x: 0px; y: 36px; width: 100%; height: max(120px, parent.height - 36px);
                padding: 10px; spacing: 8px;

                Text {
                    text: root.detail-title;
                    font-size: 12.5px;
                    font-weight: 700;
                    color: #162a3e;
                    wrap: word-wrap;
                }

                // 身份核实状态 vs 流水覆盖状态分离展示卡片（有内容时显示）
                if root.detail-identity-badge != "" || root.detail-ledger-badge != "" : HorizontalLayout {
                    spacing: 6px;
                    if root.detail-identity-badge != "" : Rectangle {
                        horizontal-stretch: 1;
                        border-radius: 5px;
                        background: root.detail-identity-verified ? #ecfdf5 : #fffbeb;
                        border-width: 1px;
                        border-color: root.detail-identity-verified ? #a7f3d0 : #fde68a;
                        VerticalLayout {
                            padding: 6px; spacing: 2px;
                            Text { text: "身份核实"; font-size: 9.5px; color: #64748b; }
                            Text { text: root.detail-identity-badge; font-size: 11px; font-weight: 700; color: root.detail-identity-verified ? #065f46 : #92400f; overflow: elide; }
                        }
                    }
                    if root.detail-ledger-badge != "" : Rectangle {
                        horizontal-stretch: 1;
                        border-radius: 5px;
                        background: root.detail-ledger-missing ? #f8fafc : #eff6ff;
                        border-width: 1px;
                        border-color: root.detail-ledger-missing ? #cbd5e1 : #bfdbfe;
                        VerticalLayout {
                            padding: 6px; spacing: 2px;
                            Text { text: "流水覆盖"; font-size: 9.5px; color: #64748b; }
                            Text { text: root.detail-ledger-badge; font-size: 11px; font-weight: 700; color: root.detail-ledger-missing ? #475569 : #1d4ed8; overflow: elide; }
                        }
                    }
                }

                if root.evidence-pages > 1 : HorizontalLayout {
                    spacing: 4px;
                    PillBtn { text: "上一页"; enabled: root.evidence-page > 0; clicked => { root.action("evidence_prev"); } }
                    Text { text: (root.evidence-page + 1) + " / " + root.evidence-pages; color: #334155; font-size: 12px; horizontal-alignment: center; vertical-alignment: center; }
                    PillBtn { text: "下一页"; enabled: root.evidence-page + 1 < root.evidence-pages; clicked => { root.action("evidence_next"); } }
                }
                TextEdit {
                    vertical-stretch: 1;
                    text: root.detail;
                    read-only: true;
                    font-size: 11.5px;
                }
            }

            // Tab 1: 复核与操作记录
            if root.right-drawer-tab == 1 : ScrollView {
                x: 0px; y: 36px; width: 100%; height: max(120px, parent.height - 36px);
                VerticalLayout {
                    padding: 10px; spacing: 8px; alignment: start;
                    for h in root.history-entries : Rectangle {
                        border-radius: 6px;
                        background: h.kind-code == 3 ? #fffbeb : #f8fafc;
                        border-width: 1px;
                        border-color: h.kind-code == 3 ? #f5c987 : #e2e8f0;
                        VerticalLayout {
                            padding: 8px; spacing: 3px;
                            HorizontalLayout {
                                alignment: space-between;
                                Text { text: h.tag; font-size: 10.5px; font-weight: 700; color: h.kind-code == 3 ? #b45309 : #1d5b8a; }
                                Text { text: h.timestamp; font-size: 10px; color: #64748b; }
                            }
                            Text { text: h.title; font-size: 11.5px; font-weight: 700; color: #1e293b; wrap: word-wrap; }
                            Text { text: h.detail; font-size: 11px; color: #475569; wrap: word-wrap; }
                        }
                    }
                    if root.history-entries.length == 0 : Text {
                        text: "当前项目暂无已保存的复核或身份留痕记录。";
                        font-size: 12px;
                        color: #64748b;
                        wrap: word-wrap;
                    }
                }
            }
        }
    }
}
