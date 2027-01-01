//! P4.5 专业浅色审计工作台 Slint 界面定义（高保真交互原型）。

slint::slint! {
    export struct GraphNodeItem {
        id: string,
        label: string,
        sub-badge: string,
        px: int,
        py: int,
        pw: int,
        ph: int,
        // 0=已核机构, 1=已核自然人, 2=对手账户·身份待核
        identity-kind: int,
        has-own-ledger: bool,
        pinned: bool,
        selected: bool,
    }

    export struct GraphEdgeItem {
        src: string,
        dst: string,
        event-id: string,
        label: string,
        px: int,
        py: int,
        pw: int,
        ph: int,
        selected: bool,
        expanded-sub: bool,
        missing-end: bool,
    }

    export struct TableRowItem {
        event-id: string,
        time-text: string,
        src-text: string,
        dst-text: string,
        amount-text: string,
        dir-text: string,
        identity-text: string,
        // 0=已核, 1=待核
        identity-warn: bool,
        ledger-text: string,
        ledger-missing: bool,
        bounds-text: string,
        source-text: string,
        summary-text: string,
        selected: bool,
        context-neighbor: bool,
        is-noise: bool,
    }

    export struct CommonMatrixItem {
        cp-id: string,
        cp-label: string,
        identity-badge: string,
        identity-verified: bool,
        ledger-badge: string,
        ledger-missing: bool,
        col-a-text: string,
        col-b-text: string,
        col-f-text: string,
        total-text: string,
        added-followup: bool,
    }

    export struct RankingRowItem {
        entity-id: string,
        entity-label: string,
        identity-badge: string,
        identity-verified: bool,
        ledger-badge: string,
        ledger-missing: bool,
        in-text: string,
        out-text: string,
        date-span: string,
        concentration-text: string,
        selected: bool,
    }

    export struct AuditRecordItem {
        id: string,
        timestamp: string,
        scope-tag: string,
        // 0=软件建议 1=人工判断 2=资料/身份变化 3=重跑结果
        kind-code: int,
        kind-tag: string,
        category-tag: string,
        title: string,
        body: string,
        status: string,
        suspended-note: string,
    }

    component PillBtn inherits Rectangle {
        in property <string> text;
        in property <bool> active: false;
        in property <bool> dark-bg: false;
        in property <bool> accent-warn: false;
        in property <length> font-sz: 11.5px;
        in property <length> pad-h: 9px;
        callback clicked();

        height: 25px;
        border-radius: 5px;
        background: root.active
            ? (root.dark-bg ? #1d5b8a : #1d5b8a)
            : (root.accent-warn
                ? (ta.has-hover ? #fde7c7 : #fef3e2)
                : (root.dark-bg
                    ? (ta.has-hover ? #27435f : #1f364d)
                    : (ta.has-hover ? #e9eff5 : #f3f6fa)));
        border-width: root.active ? 0px : 1px;
        border-color: root.dark-bg ? #314f6c : (root.accent-warn ? #e9b977 : #d6dfe8);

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
                    : (root.accent-warn
                        ? #9a4709
                        : (root.dark-bg ? #d6e4f0 : #2c4157));
            }
        }
        ta := TouchArea {
            mouse-cursor: pointer;
            clicked => { root.clicked(); }
        }
    }

    component NavItem inherits Rectangle {
        in property <string> icon-text;
        in property <string> label;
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

        ta := TouchArea {
            mouse-cursor: pointer;
            clicked => { root.clicked(); }
        }
    }

    export component WorkbenchWindow inherits Window {
        title: "审钱钱 · 资金分析工作台（模拟数据原型）";
        preferred-width: 1360px;
        preferred-height: 860px;
        min-width: 820px;
        min-height: 600px;
        background: #f3f5f8;

        // 全局键盘快捷键：Esc 退出窗口全屏 / 还原分栏与侧栏
        FocusScope {
            x: 0px; y: 0px; width: 0px; height: 0px;
            key-pressed(ev) => {
                if (ev.text == Key.Escape) {
                    root.ui-action("escape_restore");
                    accept
                } else {
                    reject
                }
            }
        }

        // 顶栏与导航状态
        in property <string> project-name: "2025 涉农补贴专项 [模拟]";
        in property <string> task-name: "联合社A·100万到账穿透 [模拟]";
        // 0=资金往来分析 1=资金穿透分析
        in property <int> analysis-mode: 0;
        // 0=分析工作台 1=项目概览 2=流水管理 3=人员信息库 4=疑点与补查 5=穿透任务
        in property <int> nav-page: 0;
        // 0=展开(172px) 1=图标(52px) 2=隐藏(0px)
        in property <int> left-nav-mode: 0;
        in property <bool> right-drawer-open: true;
        // 0=详情 1=穿透审计记录
        in property <int> right-drawer-tab: 0;

        // 资金往来分析五视图与方案 C 参数
        // 0=全局关系 1=主体聚焦 2=共同对手 3=往来排行 4=时间演变
        in property <int> interaction-view: 0;
        // 0=方案C默认(≥2方外部) 1=全部外部 2=仅已取流水主体
        in property <int> external-scope: 0;
        in property <bool> principal-view: false;
        in property <int> bubble-metric: 0;
        in property <int> edge-width-metric: 0;
        in property <string> focus-subject-id: "A";
        in property <int> timeline-granularity: 0;
        in property <int> timeline-period-idx: 0;
        in property <string> plan-c-hint: "";
        in property <bool> can-expand-selected-edge: false;
        in property <bool> selected-edge-expanded: false;

        // 共同对手与排行状态
        in property <bool> common-sel-a: true;
        in property <bool> common-sel-b: true;
        in property <bool> common-sel-f: false;
        in property <int> common-direction: 0;
        in property <bool> common-require-all: true;
        in property <[CommonMatrixItem]> common-rows;
        in property <int> rank-sort-by: 0;
        in property <[RankingRowItem]> ranking-rows;

        // 身份核实模拟阶段：0=初始待核 1=补卡甲流水(缺证) 2=核证确认两卡 3=撤销卡乙归属
        in property <int> identity-stage: 0;
        in property <string> identity-stage-label: "初始：对手账户·身份待核（流水缺失）";

        // 中央分栏与全屏状态
        // 0=上下 1=左右 2=画布全屏 3=流水全屏
        in property <int> split-mode: 0;
        in property <bool> window-fullscreen: false;
        in property <float> split-ratio: 0.54;
        in property <bool> hide-suggestion-in-fullscreen: false;

        // 画布状态
        in property <image> canvas-image;
        in property <[GraphNodeItem]> graph-nodes;
        in property <[GraphEdgeItem]> graph-edges;
        in property <string> zoom-label: "100%";
        in property <string> canvas-summary-line: "";

        // 表格状态（独立字号、列宽、滚动位置；隐藏技术事件ID，优先展示时间/付款方/收款方/发生额）
        in property <int> table-tab: 0;
        in property <int> table-font-size: 12;
        in property <[TableRowItem]> table-rows;
        in property <int> col-w0: 122;
        in property <int> col-w1: 104;
        in property <int> col-w2: 106;
        in property <int> col-w3: 98;
        in property <int> col-w4: 76;
        in property <int> col-w5: 72;
        in property <int> col-w6: 48;
        in property <int> col-w7: 84;
        in property <int> col-w8: 140;
        in property <int> col-w9: 160;
        in-out property <length> table-scroll-x: 0px;
        in-out property <length> table-scroll-y: 0px;
        in property <bool> context-return-active: false;
        in property <string> context-return-label: "";

        // 右栏详情与穿透审计记录
        in property <bool> detail-pinned: false;
        in property <string> detail-title: "";
        in property <string> detail-identity-badge: "";
        in property <bool> detail-identity-verified: false;
        in property <string> detail-ledger-badge: "";
        in property <bool> detail-ledger-missing: true;
        in property <string> detail-body: "";
        in property <bool> record-selected-only: false;
        in property <int> record-count: 0;
        in property <[AuditRecordItem]> audit-records;

        // 底部单行「下一步建议」
        in property <int> pending-suggestion-count: 3;
        in property <string> suggestion-counter: "1/3";
        in property <string> suggestion-category: "核实身份";
        in property <string> suggestion-text: "";

        // 回调接口
        callback ui-action(string);
        callback canvas-pointer(string, float, float);
        callback canvas-scroll(float, float, float);
        callback canvas-resized(int, int);
        callback splitter-drag(string, float, float);
        callback splitter-reset();
        callback select-table-row(string);
        callback col-resize(int, float);
        callback table-scroll-sync(float, float);
        callback common-row-action(string, string);
        callback rank-row-clicked(string);
        callback record-action(string, string);

        // 响应式窄窗与左右分栏自适应（< 1080px 自动缩左栏；左右分栏优先收紧右栏给中央更多空间）
        property <bool> is-narrow: root.width < 1080px;
        property <int> eff-nav-mode: (root.is-narrow && root.left-nav-mode == 0) ? 1 : root.left-nav-mode;
        property <length> nav-w: root.eff-nav-mode == 0 ? 168px : (root.eff-nav-mode == 1 ? 50px : 0px);
        property <length> right-w: root.right-drawer-open
            ? (root.is-narrow ? 280px : (root.split-mode == 1 ? 296px : 332px))
            : 0px;
        property <bool> show-suggestion-bar: !(root.hide-suggestion-in-fullscreen && (root.split-mode == 2 || root.split-mode == 3));
        property <length> suggestion-h: root.show-suggestion-bar ? 38px : 0px;
        property <length> main-w: max(320px, root.width - root.nav-w - root.right-w);
        property <length> main-h: max(260px, root.height - 44px);
        property <length> center-h: max(220px, root.main-h - root.suggestion-h);

        // 计算画布与表格区域尺寸
        property <bool> show-canvas: root.split-mode != 3;
        property <bool> show-table: root.split-mode != 2;
        property <bool> is-lr: root.split-mode == 1;
        property <length> splitter-sz: (root.show-canvas && root.show-table) ? 8px : 0px;
        property <length> canvas-pane-w: root.show-canvas
            ? (root.is-lr ? max(240px, (root.main-w - root.splitter-sz) * root.split-ratio) : root.main-w)
            : 0px;
        property <length> canvas-pane-h: root.show-canvas
            ? (root.is-lr ? root.center-h : (root.show-table ? max(160px, (root.center-h - root.splitter-sz) * root.split-ratio) : root.center-h))
            : 0px;
        property <length> table-pane-w: root.show-table
            ? (root.is-lr ? max(220px, root.main-w - root.canvas-pane-w - root.splitter-sz) : root.main-w)
            : 0px;
        property <length> table-pane-h: root.show-table
            ? (root.is-lr ? root.center-h : (root.show-canvas ? max(150px, root.center-h - root.canvas-pane-h - root.splitter-sz) : root.center-h))
            : 0px;

        // 计算画布内部图形区精确像素尺寸（已扣除 64px 顶栏 + 22px 底部图例栏），供 Rust 离屏栅格化零裁切匹配
        property <length> graph-surface-w: max(200px, root.canvas-pane-w - (root.is-lr ? 6px : 12px));
        property <length> graph-surface-h: max(100px, root.canvas-pane-h - (root.is-lr ? 12px : (root.show-table ? 6px : 12px)) - 86px);
        out property <int> current-graph-w: round(root.graph-surface-w / 1px);
        out property <int> current-graph-h: round(root.graph-surface-h / 1px);
        property <int> table-total-w: root.col-w0 + root.col-w1 + root.col-w2 + root.col-w3 + root.col-w4 + root.col-w5 + root.col-w6 + root.col-w7 + root.col-w8 + root.col-w9 + 20;

        changed current-graph-w => { root.canvas-resized(root.current-graph-w, root.current-graph-h); }
        changed current-graph-h => { root.canvas-resized(root.current-graph-w, root.current-graph-h); }

        // ==================== 1. 顶栏（项目 / 任务 / 分析模式 / 布局） ====================
        Rectangle {
            x: 0px; y: 0px; width: 100%; height: 44px;
            background: #162a3e;

            HorizontalLayout {
                padding-left: 12px;
                padding-right: 12px;
                spacing: 8px;
                alignment: space-between;

                // 左侧：品牌 + 模拟标识 + 项目/任务
                HorizontalLayout {
                    spacing: 8px;
                    alignment: start;

                    PillBtn {
                        y: 9px;
                        text: root.eff-nav-mode == 2 ? "☰" : (root.eff-nav-mode == 1 ? "▸" : "◂");
                        dark-bg: true;
                        pad-h: 7px;
                        clicked => { root.ui-action("cycle_left_nav"); }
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
                        background: #27445f;
                        HorizontalLayout {
                            padding-left: 7px;
                            padding-right: 7px;
                            Text {
                                text: "交互原型 · 模拟";
                                color: #9cd2f2;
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
                                text: root.analysis-mode == 0 ? root.project-name : root.task-name;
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
                        clicked => { root.ui-action("mode_interaction"); }
                    }
                    PillBtn {
                        text: "资金穿透分析";
                        dark-bg: true;
                        active: root.nav-page == 0 && root.analysis-mode == 1;
                        clicked => { root.ui-action("mode_tracing"); }
                    }
                }

                // 右侧：分栏/全屏/还原 + 右栏开关
                HorizontalLayout {
                    y: 9px;
                    spacing: 4px;
                    PillBtn {
                        text: "上下";
                        dark-bg: true;
                        pad-h: 7px;
                        active: root.split-mode == 0;
                        clicked => { root.ui-action("layout_tb"); }
                    }
                    PillBtn {
                        text: "左右";
                        dark-bg: true;
                        pad-h: 7px;
                        active: root.split-mode == 1;
                        clicked => { root.ui-action("layout_lr"); }
                    }
                    PillBtn {
                        text: "画布全屏";
                        dark-bg: true;
                        pad-h: 7px;
                        active: root.split-mode == 2;
                        clicked => { root.ui-action("layout_canvas_full"); }
                    }
                    PillBtn {
                        text: "流水全屏";
                        dark-bg: true;
                        pad-h: 7px;
                        active: root.split-mode == 3;
                        clicked => { root.ui-action("layout_table_full"); }
                    }
                    if root.split-mode == 2 || root.split-mode == 3 : PillBtn {
                        text: "还原(Esc)";
                        dark-bg: true;
                        pad-h: 7px;
                        clicked => { root.ui-action("layout_restore"); }
                    }
                    PillBtn {
                        text: root.window-fullscreen ? "退窗口全屏" : "窗口全屏";
                        dark-bg: true;
                        pad-h: 7px;
                        active: root.window-fullscreen;
                        clicked => { root.ui-action("window_fullscreen_toggle"); }
                    }
                    PillBtn {
                        text: root.right-drawer-open ? "收右栏" : "展右栏";
                        dark-bg: true;
                        pad-h: 7px;
                        clicked => { root.ui-action("toggle_right_drawer"); }
                    }
                }
            }
        }

        // ==================== 2. 左侧导航栏（可展开 / 图标 / 隐藏） ====================
        if root.nav-w > 0px : Rectangle {
            x: 0px; y: 44px; width: root.nav-w; height: root.main-h;
            background: #f8fafc;

            // 右侧分隔线
            Rectangle { x: parent.width - 1px; y: 0px; width: 1px; height: 100%; background: #dce3ec; }

            VerticalLayout {
                padding: root.eff-nav-mode == 1 ? 6px : 10px;
                spacing: 4px;
                alignment: start;

                if root.eff-nav-mode == 0 : Text {
                    text: "分析工作区";
                    font-size: 10.5px;
                    font-weight: 600;
                    color: #6b7d90;
                }
                NavItem {
                    icon-text: "网";
                    label: "资金往来分析";
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 0 && root.analysis-mode == 0;
                    clicked => { root.ui-action("mode_interaction"); }
                }
                NavItem {
                    icon-text: "穿";
                    label: "资金穿透分析";
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 0 && root.analysis-mode == 1;
                    clicked => { root.ui-action("mode_tracing"); }
                }
                NavItem {
                    icon-text: "疑";
                    label: "疑点与补查";
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 4;
                    clicked => { root.ui-action("nav_followups"); }
                }
                NavItem {
                    icon-text: "任";
                    label: "穿透任务";
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 5;
                    clicked => { root.ui-action("nav_tasks"); }
                }

                Rectangle { height: 1px; background: #e2e8f0; }

                if root.eff-nav-mode == 0 : Text {
                    text: "项目与资料管理";
                    font-size: 10.5px;
                    font-weight: 600;
                    color: #6b7d90;
                }
                NavItem {
                    icon-text: "项";
                    label: "项目概览";
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 1;
                    clicked => { root.ui-action("nav_projects"); }
                }
                NavItem {
                    icon-text: "流";
                    label: "流水管理";
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 2;
                    clicked => { root.ui-action("nav_ledgers"); }
                }
                NavItem {
                    icon-text: "人";
                    label: "人员信息库";
                    compact: root.eff-nav-mode == 1;
                    active: root.nav-page == 3;
                    clicked => { root.ui-action("nav_personnel"); }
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
                        Text {
                            text: "模拟数据演示";
                            font-size: 10.5px;
                            font-weight: 700;
                            color: #24405c;
                        }
                        Text {
                            text: "当前展示合成审计样例，未接入真实业务账簿。";
                            font-size: 10px;
                            color: #546a80;
                            wrap: word-wrap;
                        }
                    }
                }
            }
        }

        // ==================== 3. 中央工作区（分析分栏 OR 管理子页） ====================
        Rectangle {
            x: root.nav-w;
            y: 44px;
            width: root.main-w;
            height: root.main-h;
            background: #f3f5f8;

            // --- 3A. 分析工作台（中央只放画布 + 分隔线 + 表格 + 底部单行建议） ---
            if root.nav-page == 0 : Rectangle {
                x: 0px; y: 0px; width: 100%; height: 100%;

                // [3A-1] 画布区
                if root.show-canvas : Rectangle {
                    x: 6px;
                    y: 6px;
                    width: max(200px, root.canvas-pane-w - (root.is-lr ? 6px : 12px));
                    height: max(140px, root.canvas-pane-h - (root.is-lr ? 12px : (root.show-table ? 6px : 12px)));
                    background: #ffffff;
                    border-radius: 8px;
                    border-width: 1px;
                    border-color: #dce3ec;
                    clip: true;

                    // 画布一级工具栏（五视图切换 / 独立缩放 / 全屏）
                    Rectangle {
                        x: 0px; y: 0px; width: 100%; height: 34px;
                        background: #f8fafc;
                        Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #e5ebf2; }

                        HorizontalLayout {
                            padding-left: 8px;
                            padding-right: 8px;
                            spacing: 6px;
                            alignment: space-between;

                            if root.analysis-mode == 0 : HorizontalLayout {
                                y: 4px;
                                spacing: 4px;
                                PillBtn { text: "全局关系"; pad-h: 8px; active: root.interaction-view == 0; clicked => { root.ui-action("view_global"); } }
                                PillBtn { text: "主体聚焦"; pad-h: 8px; active: root.interaction-view == 1; clicked => { root.ui-action("view_focus"); } }
                                PillBtn { text: "共同对手"; pad-h: 8px; active: root.interaction-view == 2; clicked => { root.ui-action("view_common"); } }
                                PillBtn { text: "往来排行"; pad-h: 8px; active: root.interaction-view == 3; clicked => { root.ui-action("view_ranking"); } }
                                PillBtn { text: "时间演变"; pad-h: 8px; active: root.interaction-view == 4; clicked => { root.ui-action("view_timeline"); } }
                            }

                            if root.analysis-mode == 1 : HorizontalLayout {
                                spacing: 8px;
                                Text {
                                    text: "穿透任务：联合社A 100万到账（3跳 · 仅已证时序）";
                                    font-size: 12px;
                                    font-weight: 600;
                                    color: #1c3d5a;
                                    vertical-alignment: center;
                                }
                                Rectangle {
                                    y: 7px; height: 20px; border-radius: 4px; background: #eef2f6;
                                    HorizontalLayout {
                                        padding-left: 6px; padding-right: 6px;
                                        Text { text: "本金区间：待核算"; font-size: 10.5px; color: #475467; vertical-alignment: center; }
                                    }
                                }
                            }

                            // 独立画布缩放与全屏控制
                            HorizontalLayout {
                                y: 4px;
                                spacing: 4px;
                                if root.interaction-view != 2 && root.interaction-view != 3 : HorizontalLayout {
                                    spacing: 3px;
                                    PillBtn { text: "−"; pad-h: 6px; clicked => { root.ui-action("canvas_zoom_out"); } }
                                    PillBtn { text: root.zoom-label; pad-h: 6px; clicked => { root.ui-action("canvas_zoom_reset"); } }
                                    PillBtn { text: "+"; pad-h: 6px; clicked => { root.ui-action("canvas_zoom_in"); } }
                                    PillBtn { text: "适配"; pad-h: 6px; clicked => { root.ui-action("canvas_fit"); } }
                                }
                                PillBtn {
                                    text: root.split-mode == 2 ? "还原" : "全屏";
                                    pad-h: 7px;
                                    clicked => { root.ui-action(root.split-mode == 2 ? "layout_restore" : "layout_canvas_full"); }
                                }
                            }
                        }
                    }

                    // 画布二级参数条（方案C/主体视图/气泡/线宽/按笔展开 OR 聚焦选择 OR 时间轴）
                    Rectangle {
                        x: 0px; y: 34px; width: 100%; height: 30px;
                        background: #ffffff;
                        Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #edf1f6; }

                        if root.analysis-mode == 0 && root.interaction-view == 0 : HorizontalLayout {
                            padding-left: 8px; padding-right: 8px; spacing: 5px; alignment: space-between;
                            HorizontalLayout {
                                y: 2px; spacing: 4px;
                                PillBtn { text: "重点外部(≥2方)"; font-sz: 10.5px; pad-h: 6px; active: root.external-scope == 0; clicked => { root.ui-action("scope_planc"); } }
                                PillBtn { text: "全部外部"; font-sz: 10.5px; pad-h: 6px; active: root.external-scope == 1; clicked => { root.ui-action("scope_all"); } }
                                PillBtn { text: "仅已取"; font-sz: 10.5px; pad-h: 6px; active: root.external-scope == 2; clicked => { root.ui-action("scope_own"); } }
                                PillBtn { text: root.principal-view ? "主体视图" : "账户视图"; font-sz: 10.5px; pad-h: 6px; active: root.principal-view; clicked => { root.ui-action("toggle_principal_view"); } }
                                PillBtn {
                                    text: root.bubble-metric == 0 ? "气泡:额" : (root.bubble-metric == 1 ? "气泡:笔" : (root.bubble-metric == 2 ? "气泡:对" : "气泡:均"));
                                    font-sz: 10.5px; pad-h: 6px;
                                    clicked => { root.ui-action("cycle_bubble_metric"); }
                                }
                                PillBtn {
                                    text: root.edge-width-metric == 0 ? "线宽:等宽" : (root.edge-width-metric == 1 ? "线宽:额" : "线宽:笔");
                                    font-sz: 10.5px; pad-h: 6px;
                                    clicked => { root.ui-action("cycle_edge_width"); }
                                }
                                if root.can-expand-selected-edge : PillBtn {
                                    text: root.selected-edge-expanded ? "收起汇总边" : "按笔展开";
                                    font-sz: 10.5px; pad-h: 7px;
                                    accent-warn: true;
                                    clicked => { root.ui-action("toggle_expand_edge"); }
                                }
                            }
                            if !root.is-narrow : Text {
                                text: root.plan-c-hint;
                                font-size: 10.5px;
                                color: #64748b;
                                vertical-alignment: center;
                                overflow: elide;
                            }
                        }

                        if root.analysis-mode == 0 && root.interaction-view == 1 : HorizontalLayout {
                            padding-left: 8px; padding-right: 8px; spacing: 6px; alignment: space-between;
                            HorizontalLayout {
                                y: 2px; spacing: 4px;
                                Text { text: "聚焦中心："; font-size: 11px; color: #475569; vertical-alignment: center; }
                                PillBtn { text: "宏远联合社(A)"; font-sz: 10.5px; active: root.focus-subject-id == "A"; clicked => { root.ui-action("focus_A"); } }
                                PillBtn { text: "城建工程公司(B)"; font-sz: 10.5px; active: root.focus-subject-id == "B"; clicked => { root.ui-action("focus_B"); } }
                                PillBtn { text: "区财政专户(F)"; font-sz: 10.5px; active: root.focus-subject-id == "F"; clicked => { root.ui-action("focus_F"); } }
                            }
                            Text {
                                text: "聚焦展开仅与中心有关的外部对手（如聚焦 A 展开「张某·卡乙」50万）";
                                font-size: 10.5px; color: #64748b; vertical-alignment: center; overflow: elide;
                            }
                        }

                        if root.analysis-mode == 0 && root.interaction-view == 2 : HorizontalLayout {
                            padding-left: 8px; padding-right: 8px; spacing: 4px; alignment: start;
                            HorizontalLayout {
                                y: 2px; spacing: 4px;
                                PillBtn { text: root.common-sel-a ? "✓ A" : "A"; font-sz: 10.5px; pad-h: 6px; active: root.common-sel-a; clicked => { root.ui-action("common_toggle_A"); } }
                                PillBtn { text: root.common-sel-b ? "✓ B" : "B"; font-sz: 10.5px; pad-h: 6px; active: root.common-sel-b; clicked => { root.ui-action("common_toggle_B"); } }
                                PillBtn { text: root.common-sel-f ? "✓ F" : "F"; font-sz: 10.5px; pad-h: 6px; active: root.common-sel-f; clicked => { root.ui-action("common_toggle_F"); } }
                                PillBtn {
                                    text: root.common-direction == 0 ? "共同收款" : (root.common-direction == 1 ? "共同付款" : "任意方向");
                                    font-sz: 10.5px; pad-h: 6px;
                                    clicked => { root.ui-action("common_cycle_dir"); }
                                }
                                PillBtn {
                                    text: root.common-require-all ? "全部命中" : "至少2方";
                                    font-sz: 10.5px; pad-h: 6px;
                                    clicked => { root.ui-action("common_toggle_all"); }
                                }
                                PillBtn { text: root.principal-view ? "主体汇总" : "按账户"; font-sz: 10.5px; pad-h: 6px; active: root.principal-view; clicked => { root.ui-action("toggle_principal_view"); } }
                            }
                        }

                        if root.analysis-mode == 0 && root.interaction-view == 3 : HorizontalLayout {
                            padding-left: 8px; padding-right: 8px; spacing: 4px; alignment: space-between;
                            HorizontalLayout {
                                y: 2px; spacing: 4px;
                                Text { text: "排序："; font-size: 11px; color: #475569; vertical-alignment: center; }
                                PillBtn { text: "总往来额"; font-sz: 10.5px; active: root.rank-sort-by == 0; clicked => { root.ui-action("rank_sort_total"); } }
                                PillBtn { text: "付款额"; font-sz: 10.5px; active: root.rank-sort-by == 1; clicked => { root.ui-action("rank_sort_out"); } }
                                PillBtn { text: "收款额"; font-sz: 10.5px; active: root.rank-sort-by == 2; clicked => { root.ui-action("rank_sort_in"); } }
                                PillBtn { text: "笔数"; font-sz: 10.5px; active: root.rank-sort-by == 3; clicked => { root.ui-action("rank_sort_cnt"); } }
                                PillBtn { text: "活跃月"; font-sz: 10.5px; active: root.rank-sort-by == 4; clicked => { root.ui-action("rank_sort_months"); } }
                            }
                            Text { text: "集中度分母为本方项目全量支出，缺本方账簿标不可计算"; font-size: 10.5px; color: #64748b; vertical-alignment: center; overflow: elide; }
                        }

                        if root.analysis-mode == 0 && root.interaction-view == 4 : HorizontalLayout {
                            padding-left: 8px; padding-right: 8px; spacing: 5px; alignment: space-between;
                            HorizontalLayout {
                                y: 2px; spacing: 4px;
                                PillBtn { text: "按月"; font-sz: 10.5px; active: root.timeline-granularity == 0; clicked => { root.ui-action("tl_gran_month"); } }
                                PillBtn { text: "按季"; font-sz: 10.5px; active: root.timeline-granularity == 1; clicked => { root.ui-action("tl_gran_quarter"); } }
                                PillBtn { text: "按年"; font-sz: 10.5px; active: root.timeline-granularity == 2; clicked => { root.ui-action("tl_gran_year"); } }
                                Rectangle { width: 1px; height: 18px; y: 3px; background: #dce3ec; }
                                PillBtn { text: "全部期间"; font-sz: 10.5px; active: root.timeline-period-idx == 0; clicked => { root.ui-action("tl_p0"); } }
                                PillBtn { text: "2025-05"; font-sz: 10.5px; active: root.timeline-period-idx == 1; clicked => { root.ui-action("tl_p1"); } }
                                PillBtn { text: "2025-06"; font-sz: 10.5px; active: root.timeline-period-idx == 2; clicked => { root.ui-action("tl_p2"); } }
                            }
                            Text { text: "切换时间窗口严格保持已固定节点位置"; font-size: 10.5px; color: #64748b; vertical-alignment: center; overflow: elide; }
                        }

                        if root.analysis-mode == 1 : HorizontalLayout {
                            padding-left: 8px; padding-right: 8px; spacing: 6px; alignment: space-between;
                            HorizontalLayout {
                                y: 2px; spacing: 4px;
                                if root.can-expand-selected-edge : PillBtn {
                                    text: root.selected-edge-expanded ? "收起汇总边" : "按笔展开";
                                    font-sz: 10.5px;
                                    accent-warn: true;
                                    clicked => { root.ui-action("toggle_expand_edge"); }
                                }
                                PillBtn { text: root.principal-view ? "主体视图" : "账户视图"; font-sz: 10.5px; active: root.principal-view; clicked => { root.ui-action("toggle_principal_view"); } }
                            }
                            Text { text: root.canvas-summary-line; font-size: 10.5px; color: #475569; vertical-alignment: center; overflow: elide; }
                        }
                    }

                    // 画布内容主体：A) 图形画布（上方净画布区 + 底部独立 22px 图例栏，物理隔离绝不遮挡边标签）
                    if root.analysis-mode == 1 || (root.interaction-view != 2 && root.interaction-view != 3) : Rectangle {
                        x: 0px;
                        y: 64px;
                        width: 100%;
                        height: max(80px, parent.height - 64px - 22px);
                        background: #f9fbfd;
                        clip: true;

                        Image {
                            x: 0px; y: 0px;
                            width: 100%; height: 100%;
                            source: root.canvas-image;
                            image-fit: fill;
                        }

                        // 节点卡片层
                        for n in root.graph-nodes : Rectangle {
                            x: n.px * 1px;
                            y: n.py * 1px;
                            width: n.pw * 1px;
                            height: n.ph * 1px;
                            border-radius: 7px;
                            background: n.selected ? #edf5fc : #ffffff;
                            border-width: n.selected ? 2px : 1.4px;
                            border-color: n.selected
                                ? #1d5b8a
                                : (n.identity-kind == 0 ? #356791 : (n.identity-kind == 1 ? #1b7a53 : #c87b1f));
                            drop-shadow-blur: 4px;
                            drop-shadow-color: #162a3e14;
                            drop-shadow-offset-y: 1px;

                            // 左侧身份色条（严格区分：钢蓝=已核机构，翡翠绿=已核自然人，暖琥珀=对手账户·身份待核）
                            Rectangle {
                                x: 0px; y: 0px; width: 4px; height: 100%;
                                border-top-left-radius: 7px;
                                border-bottom-left-radius: 7px;
                                background: n.identity-kind == 0 ? #1d5b8a : (n.identity-kind == 1 ? #157347 : #c26d0e);
                            }

                            // 缺流水独立角标（与身份状态分离！）
                            if !n.has-own-ledger : Rectangle {
                                x: parent.width - 12px;
                                y: 5px;
                                width: 7px;
                                height: 7px;
                                border-radius: 4px;
                                background: #c0392b;
                            }

                            VerticalLayout {
                                padding-left: 9px;
                                padding-right: 12px;
                                padding-top: 5px;
                                padding-bottom: 4px;
                                spacing: 2px;
                                alignment: center;

                                Text {
                                    text: n.pinned ? ("📌 " + n.label) : n.label;
                                    font-size: 11.5px;
                                    font-weight: 700;
                                    color: #162a3e;
                                    overflow: elide;
                                }
                                Text {
                                    text: n.sub-badge;
                                    font-size: 9.5px;
                                    font-weight: 500;
                                    color: n.identity-kind == 2 ? #9a4709 : (n.has-own-ledger ? #157347 : #b42318);
                                    overflow: elide;
                                }
                            }
                        }

                        // 边金额与日期标签层（顶层渲染，命中与绘制严格逆序一致）
                        for e in root.graph-edges : Rectangle {
                            x: e.px * 1px;
                            y: e.py * 1px;
                            width: e.pw * 1px;
                            height: e.ph * 1px;
                            border-radius: 10px;
                            background: e.selected ? #1d5b8a : (e.expanded-sub ? #fef9ee : #ffffff);
                            border-width: 1px;
                            border-color: e.selected ? #144366 : (e.missing-end ? #d99b4e : #c8d4e0);

                            Text {
                                width: 100%;
                                height: 100%;
                                text: e.label;
                                font-size: 10.5px;
                                font-weight: e.selected ? 700 : 600;
                                color: e.selected ? #ffffff : (e.missing-end ? #8a4308 : #1e3a56);
                                horizontal-alignment: center;
                                vertical-alignment: center;
                                overflow: elide;
                            }
                        }

                        // 画布交互层（独立指针处理，与分隔线完全隔离）
                        canvas-ta := TouchArea {
                            x: 0px; y: 0px; width: 100%; height: 100%;
                            pointer-event(ev) => {
                                if (ev.kind == PointerEventKind.down && ev.button == PointerEventButton.left) {
                                    root.canvas-pointer("down", self.mouse-x / 1px, self.mouse-y / 1px);
                                } else if (ev.kind == PointerEventKind.up && ev.button == PointerEventButton.left) {
                                    root.canvas-pointer("up", self.mouse-x / 1px, self.mouse-y / 1px);
                                } else if (ev.kind == PointerEventKind.move && self.pressed) {
                                    root.canvas-pointer("move", self.mouse-x / 1px, self.mouse-y / 1px);
                                }
                            }
                            scroll-event(ev) => {
                                root.canvas-scroll(ev.delta-y / 1px, self.mouse-x / 1px, self.mouse-y / 1px);
                                accept
                            }
                        }
                    }

                    // 独立底部图例与降噪条（位于图形画布正下方，绝不覆盖任何节点或边标签）
                    if root.analysis-mode == 1 || (root.interaction-view != 2 && root.interaction-view != 3) : Rectangle {
                        x: 0px;
                        y: parent.height - 22px;
                        width: 100%;
                        height: 22px;
                        background: #f8fafc;
                        Rectangle { x: 0px; y: 0px; width: 100%; height: 1px; background: #e5ebf2; }
                        HorizontalLayout {
                            padding-left: 10px;
                            padding-right: 10px;
                            spacing: 10px;
                            alignment: space-between;
                            HorizontalLayout {
                                spacing: 10px;
                                Text { text: "▎已核机构"; font-size: 10px; color: #1d5b8a; vertical-alignment: center; }
                                Text { text: "▎已核自然人"; font-size: 10px; color: #157347; vertical-alignment: center; }
                                Text { text: "▎身份待核"; font-size: 10px; color: #b45309; vertical-alignment: center; }
                                Text { text: "● 流水缺失"; font-size: 10px; color: #c0392b; vertical-alignment: center; }
                            }
                            if !root.is-narrow : Text { text: "已降噪 2 笔结息/手续费(42.43元)"; font-size: 10px; color: #64748b; vertical-alignment: center; }
                        }
                    }

                    // 画布内容主体：B) 共同对手矩阵视图（列宽适配左右分栏，金额与操作按钮首屏完整可见）
                    if root.analysis-mode == 0 && root.interaction-view == 2 : Flickable {
                        x: 0px; y: 64px; width: 100%; height: max(80px, parent.height - 64px);
                        viewport-width: max(self.width, 508px);
                        viewport-height: max(self.height, 92px + root.common-rows.length * 44px);

                        VerticalLayout {
                            padding: 6px;
                            spacing: 5px;

                            Rectangle {
                                height: 26px;
                                border-radius: 5px;
                                background: #eef4fa;
                                HorizontalLayout {
                                    padding-left: 8px; padding-right: 8px;
                                    Text {
                                        text: "共同对手矩阵（关联多方不证明违规；未核按账号展示，已核可切主体）";
                                        font-size: 10.5px; color: #244766; vertical-alignment: center; overflow: elide;
                                    }
                                }
                            }

                            // 矩阵表头
                            Rectangle {
                                height: 26px;
                                background: #f8fafc;
                                border-width: 1px;
                                border-color: #dce3ec;
                                border-radius: 4px;
                                HorizontalLayout {
                                    padding-left: 6px; padding-right: 6px; spacing: 4px;
                                    Text { text: "共同对手"; width: 88px; font-size: 10.5px; font-weight: 700; color: #334e68; vertical-alignment: center; }
                                    Text { text: "身份/流水"; width: 96px; font-size: 10.5px; font-weight: 700; color: #334e68; vertical-alignment: center; }
                                    Text { text: "A 联合社"; width: 64px; font-size: 10.5px; font-weight: 700; color: #334e68; vertical-alignment: center; }
                                    Text { text: "B 城建"; width: 60px; font-size: 10.5px; font-weight: 700; color: #334e68; vertical-alignment: center; }
                                    Text { text: "合计"; width: 78px; font-size: 10.5px; font-weight: 700; color: #334e68; vertical-alignment: center; }
                                    Text { text: "操作"; horizontal-stretch: 1; font-size: 10.5px; font-weight: 700; color: #334e68; vertical-alignment: center; }
                                }
                            }

                            for r in root.common-rows : Rectangle {
                                height: 40px;
                                background: #ffffff;
                                border-width: 1px;
                                border-color: #e2e8f0;
                                border-radius: 5px;

                                HorizontalLayout {
                                    padding-left: 6px; padding-right: 6px; spacing: 4px;
                                    Text { text: r.cp-label; width: 88px; font-size: 11px; font-weight: 600; color: #162a3e; vertical-alignment: center; overflow: elide; }
                                    HorizontalLayout {
                                        width: 96px; y: 9px; spacing: 2px;
                                        Rectangle {
                                            horizontal-stretch: 1; height: 22px; border-radius: 4px;
                                            background: r.identity-verified ? #e8f5ee : #fef3e2;
                                            Text {
                                                width: 100%; height: 100%;
                                                text: r.identity-badge;
                                                font-size: 9px; font-weight: 600;
                                                color: r.identity-verified ? #157347 : #9a4709;
                                                horizontal-alignment: center; vertical-alignment: center;
                                            }
                                        }
                                        Rectangle {
                                            horizontal-stretch: 1; height: 22px; border-radius: 4px;
                                            background: r.ledger-missing ? #feeceb : #e8f5ee;
                                            Text {
                                                width: 100%; height: 100%;
                                                text: r.ledger-badge;
                                                font-size: 9px; font-weight: 600;
                                                color: r.ledger-missing ? #b42318 : #157347;
                                                horizontal-alignment: center; vertical-alignment: center;
                                            }
                                        }
                                    }
                                    Text { text: r.col-a-text; width: 64px; font-size: 10px; color: #1e3a56; vertical-alignment: center; overflow: elide; }
                                    Text { text: r.col-b-text; width: 60px; font-size: 10px; color: #1e3a56; vertical-alignment: center; overflow: elide; }
                                    Text { text: r.total-text; width: 78px; font-size: 10.5px; font-weight: 700; color: #162a3e; vertical-alignment: center; overflow: elide; }
                                    HorizontalLayout {
                                        y: 7px; spacing: 3px; horizontal-stretch: 1;
                                        PillBtn {
                                            text: "定位";
                                            font-sz: 9.5px; pad-h: 5px;
                                            clicked => { root.common-row-action("locate", r.cp-id); }
                                        }
                                        PillBtn {
                                            text: r.added-followup ? "已补查" : "加补查";
                                            font-sz: 9.5px; pad-h: 5px;
                                            active: r.added-followup;
                                            accent-warn: !r.added-followup;
                                            clicked => { root.common-row-action("followup", r.cp-id); }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // 画布内容主体：C) 往来排行视图
                    if root.analysis-mode == 0 && root.interaction-view == 3 : Flickable {
                        x: 0px; y: 64px; width: 100%; height: max(80px, parent.height - 64px);
                        viewport-width: max(self.width, 760px);
                        viewport-height: max(self.height, 64px + root.ranking-rows.length * 36px);

                        VerticalLayout {
                            padding: 10px;
                            spacing: 4px;

                            Rectangle {
                                height: 28px; background: #f8fafc; border-width: 1px; border-color: #dce3ec; border-radius: 4px;
                                HorizontalLayout {
                                    padding-left: 8px; padding-right: 8px; spacing: 6px;
                                    Text { text: "主体 / 对手账户"; width: 136px; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; }
                                    Text { text: "身份状态"; width: 84px; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; }
                                    Text { text: "收入(笔/额)"; width: 120px; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; }
                                    Text { text: "支出(笔/额)"; width: 120px; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; }
                                    Text { text: "起止日期 · 活跃月"; width: 146px; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; }
                                    Text { text: "集中度（注明分母与账簿范围）"; horizontal-stretch: 1; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; }
                                }
                            }

                            for r in root.ranking-rows : Rectangle {
                                height: 32px;
                                background: r.selected ? #e8f2fc : #ffffff;
                                border-width: 1px;
                                border-color: r.selected ? #1d5b8a : #e5ebf2;
                                border-radius: 4px;

                                HorizontalLayout {
                                    padding-left: 8px; padding-right: 8px; spacing: 6px;
                                    Text { text: r.entity-label; width: 136px; font-size: 11.5px; font-weight: 600; color: #162a3e; vertical-alignment: center; overflow: elide; }
                                    Text { text: r.identity-badge; width: 84px; font-size: 10.5px; color: r.identity-verified ? #157347 : #9a4709; vertical-alignment: center; }
                                    Text { text: r.in-text; width: 120px; font-size: 11px; color: #157347; vertical-alignment: center; }
                                    Text { text: r.out-text; width: 120px; font-size: 11px; color: #b42318; vertical-alignment: center; }
                                    Text { text: r.date-span; width: 146px; font-size: 10.5px; color: #475569; vertical-alignment: center; }
                                    Text { text: r.concentration-text; horizontal-stretch: 1; font-size: 10.5px; color: #334e68; vertical-alignment: center; overflow: elide; }
                                }
                                TouchArea {
                                    mouse-cursor: pointer;
                                    clicked => { root.rank-row-clicked(r.entity-id); }
                                }
                            }
                        }
                    }
                }

                // [3A-2] 可拖动分隔线（与画布完全独立，绝不误触发节点拖动；双击复位）
                if root.show-canvas && root.show-table : Rectangle {
                    x: root.is-lr ? root.canvas-pane-w : 6px;
                    y: root.is-lr ? 6px : root.canvas-pane-h;
                    width: root.is-lr ? root.splitter-sz : (root.main-w - 12px);
                    height: root.is-lr ? (root.center-h - 12px) : root.splitter-sz;
                    background: split-ta.has-hover || split-ta.pressed ? #d8e6f3 : transparent;
                    border-radius: 3px;

                    // 中央抓手线条
                    Rectangle {
                        x: root.is-lr ? 3px : (parent.width - 42px) / 2;
                        y: root.is-lr ? (parent.height - 42px) / 2 : 3px;
                        width: root.is-lr ? 2px : 42px;
                        height: root.is-lr ? 42px : 2px;
                        border-radius: 1px;
                        background: split-ta.has-hover || split-ta.pressed ? #1d5b8a : #b8c6d6;
                    }

                    split-ta := TouchArea {
                        mouse-cursor: root.is-lr ? MouseCursor.col-resize : MouseCursor.row-resize;
                        property <length> drag-start-pos: 0px;
                        pointer-event(ev) => {
                            if (ev.kind == PointerEventKind.down && ev.button == PointerEventButton.left) {
                                self.drag-start-pos = root.is-lr ? self.mouse-x : self.mouse-y;
                                root.splitter-drag("down", 0.0, (root.is-lr ? root.main-w : root.center-h) / 1px);
                            } else if (ev.kind == PointerEventKind.move && self.pressed) {
                                root.splitter-drag(
                                    "move",
                                    ((root.is-lr ? self.mouse-x : self.mouse-y) - self.drag-start-pos) / 1px,
                                    (root.is-lr ? root.main-w : root.center-h) / 1px
                                );
                            } else if (ev.kind == PointerEventKind.up && ev.button == PointerEventButton.left) {
                                root.splitter-drag("up", 0.0, (root.is-lr ? root.main-w : root.center-h) / 1px);
                            }
                        }
                    }
                }

                // [3A-3] 流水表格区（独立字号、可调列宽、横纵滚动、上下文定位返回）
                if root.show-table : Rectangle {
                    x: root.is-lr ? (root.canvas-pane-w + root.splitter-sz) : 6px;
                    y: root.is-lr ? 6px : (root.show-canvas ? root.canvas-pane-h + root.splitter-sz : 6px);
                    width: max(200px, root.table-pane-w - (root.is-lr ? 6px : 12px));
                    height: max(120px, root.table-pane-h - (root.is-lr ? 12px : (root.show-canvas ? 6px : 12px)));
                    background: #ffffff;
                    border-radius: 8px;
                    border-width: 1px;
                    border-color: #dce3ec;
                    clip: true;

                    // 表格顶条（视图标签 + 独立字号 + 重置列宽 + 全屏）
                    Rectangle {
                        x: 0px; y: 0px; width: 100%; height: 34px;
                        background: #f8fafc;
                        Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #e5ebf2; }

                        HorizontalLayout {
                            padding-left: 8px; padding-right: 8px; spacing: 4px; alignment: space-between;
                            HorizontalLayout {
                                y: 4px; spacing: 3px;
                                PillBtn { text: root.table-pane-w < 540px ? "完整" : "完整流水"; font-sz: 10.5px; pad-h: 6px; active: root.table-tab == 0; clicked => { root.ui-action("tab_full"); } }
                                PillBtn { text: root.table-pane-w < 540px ? "任务" : "任务命中"; font-sz: 10.5px; pad-h: 6px; active: root.table-tab == 1; clicked => { root.ui-action("tab_task"); } }
                                PillBtn { text: root.table-pane-w < 540px ? "往来" : "双方往来"; font-sz: 10.5px; pad-h: 6px; active: root.table-tab == 2; clicked => { root.ui-action("tab_pair"); } }
                                PillBtn { text: root.table-pane-w < 540px ? "原证" : "原始证据"; font-sz: 10.5px; pad-h: 6px; active: root.table-tab == 3; clicked => { root.ui-action("tab_raw"); } }
                                PillBtn { text: root.table-pane-w < 540px ? "去向" : "资金去向"; font-sz: 10.5px; pad-h: 6px; active: root.table-tab == 4; clicked => { root.ui-action("tab_p5"); } }
                            }
                            HorizontalLayout {
                                y: 4px; spacing: 3px;
                                PillBtn { text: "A-"; font-sz: 10px; pad-h: 5px; clicked => { root.ui-action("table_font_down"); } }
                                Text { height: 25px; text: root.table-font-size + "px"; font-size: 10.5px; color: #475569; vertical-alignment: center; }
                                PillBtn { text: "A+"; font-sz: 10px; pad-h: 5px; clicked => { root.ui-action("table_font_up"); } }
                                if root.table-pane-w >= 540px : PillBtn { text: "重置列宽"; font-sz: 10px; pad-h: 5px; clicked => { root.ui-action("table_reset_cols"); } }
                                PillBtn {
                                    text: root.split-mode == 3 ? "还原" : "全屏";
                                    font-sz: 10px; pad-h: 6px;
                                    clicked => { root.ui-action(root.split-mode == 3 ? "layout_restore" : "layout_table_full"); }
                                }
                            }
                        }
                    }

                    // 从建议/边跳转至「完整流水前后文」时的返回横幅
                    if root.context-return-active : Rectangle {
                        x: 0px; y: 34px; width: 100%; height: 28px;
                        background: #eaf2f8;
                        Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #c5daec; }
                        HorizontalLayout {
                            padding-left: 10px; padding-right: 10px; alignment: space-between;
                            Text {
                                text: "已定位至完整流水前后文：" + root.context-return-label + "（未扩大项目授权）";
                                font-size: 11px; font-weight: 600; color: #164970; vertical-alignment: center; overflow: elide;
                            }
                            PillBtn {
                                y: 2px;
                                text: "← 返回原画布与筛选";
                                font-sz: 10.5px; active: true;
                                clicked => { root.ui-action("return_context"); }
                            }
                        }
                    }

                    // 可横纵滚动的数据表格（列头带独立拖拽调宽把手）
                    table-flick := Flickable {
                        x: 0px;
                        y: root.context-return-active ? 62px : 34px;
                        width: 100%;
                        height: max(60px, parent.height - (root.context-return-active ? 62px : 34px));
                        viewport-width: max(self.width, root.table-total-w * 1px);
                        viewport-height: max(self.height, 34px + root.table-rows.length * (root.table-font-size + 18) * 1px);
                        viewport-x <=> root.table-scroll-x;
                        viewport-y <=> root.table-scroll-y;
                        flicked => {
                            root.table-scroll-sync(-self.viewport-x / 1px, -self.viewport-y / 1px);
                        }

                        VerticalLayout {
                            x: 0px; y: 0px;
                            width: parent.viewport-width;
                            spacing: 0px;

                            // 表头行 + 列宽拖拽柄（隐藏内部技术ID，前 4 列：时间/付款方/收款方/发生额在左右分栏与窄窗首屏完整可见）
                            Rectangle {
                                height: 28px;
                                background: #f4f7fa;
                                Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #dce3ec; }
                                HorizontalLayout {
                                    padding-left: 8px;
                                    spacing: 0px;
                                    Rectangle { width: root.col-w0 * 1px; Text { x: 2px; width: parent.width - 8px; height: 100%; text: "交易时间"; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; } Rectangle { x: parent.width - 1px; width: 1px; height: 100%; background: #dce3ec; } TouchArea { x: parent.width - 5px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize; property <length> sx: 0px; pointer-event(ev) => { if (ev.kind == PointerEventKind.down) { self.sx = self.mouse-x; } else if (ev.kind == PointerEventKind.move && self.pressed) { root.col-resize(0, (self.mouse-x - self.sx) / 1px); } } } }
                                    Rectangle { width: root.col-w1 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: "付款方"; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; } Rectangle { x: parent.width - 1px; width: 1px; height: 100%; background: #dce3ec; } TouchArea { x: parent.width - 5px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize; property <length> sx: 0px; pointer-event(ev) => { if (ev.kind == PointerEventKind.down) { self.sx = self.mouse-x; } else if (ev.kind == PointerEventKind.move && self.pressed) { root.col-resize(1, (self.mouse-x - self.sx) / 1px); } } } }
                                    Rectangle { width: root.col-w2 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: "收款方"; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; } Rectangle { x: parent.width - 1px; width: 1px; height: 100%; background: #dce3ec; } TouchArea { x: parent.width - 5px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize; property <length> sx: 0px; pointer-event(ev) => { if (ev.kind == PointerEventKind.down) { self.sx = self.mouse-x; } else if (ev.kind == PointerEventKind.move && self.pressed) { root.col-resize(2, (self.mouse-x - self.sx) / 1px); } } } }
                                    Rectangle { width: root.col-w3 * 1px; Text { x: 4px; width: parent.width - 12px; height: 100%; text: "发生额(CNY)"; font-size: 11px; font-weight: 700; color: #334e68; horizontal-alignment: right; vertical-alignment: center; } Rectangle { x: parent.width - 1px; width: 1px; height: 100%; background: #dce3ec; } TouchArea { x: parent.width - 5px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize; property <length> sx: 0px; pointer-event(ev) => { if (ev.kind == PointerEventKind.down) { self.sx = self.mouse-x; } else if (ev.kind == PointerEventKind.move && self.pressed) { root.col-resize(3, (self.mouse-x - self.sx) / 1px); } } } }
                                    Rectangle { width: root.col-w4 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: "身份状态"; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; } Rectangle { x: parent.width - 1px; width: 1px; height: 100%; background: #dce3ec; } TouchArea { x: parent.width - 5px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize; property <length> sx: 0px; pointer-event(ev) => { if (ev.kind == PointerEventKind.down) { self.sx = self.mouse-x; } else if (ev.kind == PointerEventKind.move && self.pressed) { root.col-resize(4, (self.mouse-x - self.sx) / 1px); } } } }
                                    Rectangle { width: root.col-w5 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: "流水覆盖"; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; } Rectangle { x: parent.width - 1px; width: 1px; height: 100%; background: #dce3ec; } TouchArea { x: parent.width - 5px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize; property <length> sx: 0px; pointer-event(ev) => { if (ev.kind == PointerEventKind.down) { self.sx = self.mouse-x; } else if (ev.kind == PointerEventKind.move && self.pressed) { root.col-resize(5, (self.mouse-x - self.sx) / 1px); } } } }
                                    Rectangle { width: root.col-w6 * 1px; Text { x: 4px; width: parent.width - 8px; height: 100%; text: "证据"; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; } Rectangle { x: parent.width - 1px; width: 1px; height: 100%; background: #dce3ec; } TouchArea { x: parent.width - 5px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize; property <length> sx: 0px; pointer-event(ev) => { if (ev.kind == PointerEventKind.down) { self.sx = self.mouse-x; } else if (ev.kind == PointerEventKind.move && self.pressed) { root.col-resize(6, (self.mouse-x - self.sx) / 1px); } } } }
                                    Rectangle { width: root.col-w7 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: "归属区间"; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; } Rectangle { x: parent.width - 1px; width: 1px; height: 100%; background: #dce3ec; } TouchArea { x: parent.width - 5px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize; property <length> sx: 0px; pointer-event(ev) => { if (ev.kind == PointerEventKind.down) { self.sx = self.mouse-x; } else if (ev.kind == PointerEventKind.move && self.pressed) { root.col-resize(7, (self.mouse-x - self.sx) / 1px); } } } }
                                    Rectangle { width: root.col-w8 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: "来源定位"; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; } Rectangle { x: parent.width - 1px; width: 1px; height: 100%; background: #dce3ec; } TouchArea { x: parent.width - 5px; width: 6px; height: 100%; mouse-cursor: MouseCursor.col-resize; property <length> sx: 0px; pointer-event(ev) => { if (ev.kind == PointerEventKind.down) { self.sx = self.mouse-x; } else if (ev.kind == PointerEventKind.move && self.pressed) { root.col-resize(8, (self.mouse-x - self.sx) / 1px); } } } }
                                    Rectangle { width: root.col-w9 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: "摘要"; font-size: 11px; font-weight: 700; color: #334e68; vertical-alignment: center; } }
                                }
                            }

                            // 数据行
                            for row[idx] in root.table-rows : Rectangle {
                                height: (root.table-font-size + 18) * 1px;
                                background: row.selected
                                    ? #e4f0fb
                                    : (row.context-neighbor
                                        ? #f5f9fe
                                        : (row.is-noise ? #fafaf9 : (mod(idx, 2) == 0 ? #ffffff : #fafcfe)));
                                Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #eef2f6; }
                                if row.selected : Rectangle { x: 0px; y: 0px; width: 3px; height: 100%; background: #1d5b8a; }

                                HorizontalLayout {
                                    padding-left: 8px;
                                    spacing: 0px;
                                    Rectangle { width: root.col-w0 * 1px; Text { x: 2px; width: parent.width - 8px; height: 100%; text: row.time-text; font-size: (root.table-font-size - 0.5) * 1px; font-weight: row.selected ? 700 : 500; color: #334e68; vertical-alignment: center; overflow: elide; } }
                                    Rectangle { width: root.col-w1 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: row.src-text; font-size: root.table-font-size * 1px; color: #162a3e; vertical-alignment: center; overflow: elide; } }
                                    Rectangle { width: root.col-w2 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: row.dst-text; font-size: root.table-font-size * 1px; font-weight: 600; color: #162a3e; vertical-alignment: center; overflow: elide; } }
                                    Rectangle { width: root.col-w3 * 1px; Text { x: 4px; width: parent.width - 12px; height: 100%; text: row.amount-text; font-size: root.table-font-size * 1px; font-weight: 700; color: #162a3e; horizontal-alignment: right; vertical-alignment: center; overflow: elide; } }
                                    Rectangle { width: root.col-w4 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: row.identity-text; font-size: (root.table-font-size - 1) * 1px; font-weight: 600; color: row.identity-warn ? #9a4709 : #157347; vertical-alignment: center; overflow: elide; } }
                                    Rectangle { width: root.col-w5 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: row.ledger-text; font-size: (root.table-font-size - 1) * 1px; font-weight: 600; color: row.ledger-missing ? #b42318 : #157347; vertical-alignment: center; overflow: elide; } }
                                    Rectangle { width: root.col-w6 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: row.dir-text; font-size: (root.table-font-size - 1) * 1px; color: #475569; vertical-alignment: center; overflow: elide; } }
                                    Rectangle { width: root.col-w7 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: row.bounds-text; font-size: (root.table-font-size - 1) * 1px; color: #64748b; vertical-alignment: center; overflow: elide; } }
                                    Rectangle { width: root.col-w8 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: row.source-text; font-size: (root.table-font-size - 1) * 1px; color: #475569; vertical-alignment: center; overflow: elide; } }
                                    Rectangle { width: root.col-w9 * 1px; Text { x: 6px; width: parent.width - 10px; height: 100%; text: row.summary-text; font-size: (root.table-font-size - 1) * 1px; color: #334e68; vertical-alignment: center; overflow: elide; } }
                                }

                                TouchArea {
                                    mouse-cursor: pointer;
                                    clicked => { root.select-table-row(row.event-id); }
                                }
                            }
                        }
                    }
                }

                // [3A-4] 工作区底部单行「下一步建议」条（右栏收起仍可见，最大化时可隐藏）
                if root.show-suggestion-bar : Rectangle {
                    x: 0px;
                    y: root.center-h;
                    width: 100%;
                    height: 38px;
                    background: #fffcf5;
                    Rectangle { x: 0px; y: 0px; width: 100%; height: 1px; background: #e8d5b3; }

                    HorizontalLayout {
                        padding-left: 10px;
                        padding-right: 10px;
                        spacing: 7px;
                        alignment: space-between;

                        HorizontalLayout {
                            spacing: 6px;
                            horizontal-stretch: 1;

                            Rectangle {
                                y: 8px; height: 22px; border-radius: 4px; background: #fef0d5; border-width: 1px; border-color: #ebc281;
                                HorizontalLayout {
                                    padding-left: 7px; padding-right: 7px;
                                    Text {
                                        text: "下一步建议 · 待核 " + root.pending-suggestion-count + " 条";
                                        font-size: 10.5px; font-weight: 700; color: #9a4709; vertical-alignment: center;
                                    }
                                }
                            }

                            Rectangle {
                                y: 8px; height: 22px; border-radius: 4px; background: #e7f0f8;
                                HorizontalLayout {
                                    padding-left: 6px; padding-right: 6px;
                                    Text { text: root.suggestion-category; font-size: 10.5px; font-weight: 600; color: #1d5b8a; vertical-alignment: center; }
                                }
                            }

                            Text {
                                text: root.suggestion-text;
                                font-size: 11.5px;
                                font-weight: 500;
                                color: #3a2b17;
                                vertical-alignment: center;
                                overflow: elide;
                                horizontal-stretch: 1;
                            }
                        }

                        HorizontalLayout {
                            y: 6px;
                            spacing: 4px;
                            PillBtn { text: "‹"; pad-h: 6px; clicked => { root.ui-action("sug_prev"); } }
                            Text { height: 25px; text: root.suggestion-counter; font-size: 11px; color: #6b5333; vertical-alignment: center; }
                            PillBtn { text: "›"; pad-h: 6px; clicked => { root.ui-action("sug_next"); } }
                            PillBtn { text: "查看依据"; active: true; pad-h: 8px; clicked => { root.ui-action("sug_view_basis"); } }
                            PillBtn { text: "查前后流水"; accent-warn: true; pad-h: 8px; clicked => { root.ui-action("sug_locate_context"); } }
                            if root.split-mode == 2 || root.split-mode == 3 : PillBtn {
                                text: "隐建议";
                                pad-h: 6px;
                                clicked => { root.ui-action("toggle_hide_sug_full"); }
                            }
                        }
                    }
                }
            }

            // --- 3B. 管理子页（项目概览 / 流水管理 / 人员信息库 / 疑点 / 任务；返回恢复分析现场） ---
            if root.nav-page != 0 : Flickable {
                x: 0px; y: 0px; width: 100%; height: 100%;
                viewport-width: self.width;
                viewport-height: max(self.height, 680px);

                VerticalLayout {
                    padding: 16px;
                    spacing: 12px;

                    // 顶部返回分析现场条
                    Rectangle {
                        height: 44px;
                        border-radius: 8px;
                        background: #ffffff;
                        border-width: 1px;
                        border-color: #dce3ec;
                        HorizontalLayout {
                            padding-left: 14px; padding-right: 12px; alignment: space-between;
                            Text {
                                text: root.nav-page == 1 ? "项目概览（模拟数据）"
                                    : (root.nav-page == 2 ? "流水管理（模拟数据）"
                                    : (root.nav-page == 3 ? "人员信息库与身份核实（模拟演练）"
                                    : (root.nav-page == 4 ? "疑点与补查清单（模拟数据）" : "穿透任务管理（模拟数据）")));
                                font-size: 14px; font-weight: 700; color: #162a3e; vertical-alignment: center;
                            }
                            PillBtn {
                                y: 9px;
                                text: "← 返回分析工作台（恢复原现场）";
                                active: true;
                                clicked => { root.ui-action("return_analysis"); }
                            }
                        }
                    }

                    // 人员信息库：内嵌完整的身份核实前后演示面板
                    if root.nav-page == 3 : Rectangle {
                        border-radius: 8px;
                        background: #ffffff;
                        border-width: 1px;
                        border-color: #dce3ec;
                        VerticalLayout {
                            padding: 14px;
                            spacing: 10px;
                            Text { text: "身份核实前后变化模拟（严格区分「已补流水」与「已核实身份」，证件仅加密存库并全程脱敏）"; font-size: 12.5px; font-weight: 700; color: #162a3e; }
                            Text { text: "当前模拟阶段：" + root.identity-stage-label; font-size: 12px; font-weight: 600; color: #1d5b8a; }
                            HorizontalLayout {
                                spacing: 8px;
                                PillBtn { text: "0. 初始（身份待核+缺流水）"; active: root.identity-stage == 0; clicked => { root.ui-action("id_stage_0"); } }
                                PillBtn { text: "① 补卡甲流水（缺证仍待核·70万）"; active: root.identity-stage == 1; clicked => { root.ui-action("id_stage_1"); } }
                                PillBtn { text: "② 证件核实确认两卡（主体120万）"; active: root.identity-stage == 2; clicked => { root.ui-action("id_stage_2"); } }
                                PillBtn { text: "③ 撤销卡乙归属（恢复分列）"; active: root.identity-stage == 3; clicked => { root.ui-action("id_stage_3"); } }
                            }
                            Rectangle { height: 1px; background: #e5ebf2; }
                            Text {
                                text: "四级台账预览（仅合成模拟）：\n"
                                    + "• 已核实机构｜某区财政局（1133**********0001） → 区财政专户 6200010000000001 [流水完整]\n"
                                    + "• 已核实机构｜宏远农业联合社（9133**********881X） → 6200020000000002（已确认卡：A-卡1 …1001、A-卡2 …1002）[流水完整]\n"
                                    + "• 已核实机构｜城建工程有限公司（9133**********992K） → 6200030000000003 [流水完整]\n"
                                    + "• 对手线索｜张某·卡甲（6222021900008801）与 张某·卡乙（6228481900009902）：未核证件前同名不同卡严禁合并；确认后主体视图合计 4 笔 120.00 万元，账户视图仍分列。\n"
                                    + "• 对手线索｜绿源建材商行(C)（6200040000000004）：对手账户 · 身份待核 | 本方流水缺失。";
                                font-size: 12px;
                                color: #334e68;
                                wrap: word-wrap;
                            }
                        }
                    }

                    // 流水管理 / 项目 / 疑点 / 任务说明卡片
                    if root.nav-page != 3 : Rectangle {
                        border-radius: 8px;
                        background: #ffffff;
                        border-width: 1px;
                        border-color: #dce3ec;
                        VerticalLayout {
                            padding: 14px;
                            spacing: 8px;
                            Text {
                                text: root.nav-page == 2
                                    ? "当前项目已引用批次（模拟预览 · 解除引用与物理删除严格分开）"
                                    : "当前工作区状态（模拟预览 · 返回分析工作台将严格恢复原画布选中、固定点、视口与表格滚动位置）";
                                font-size: 12.5px; font-weight: 700; color: #162a3e;
                            }
                            Text {
                                text: root.nav-page == 2
                                    ? ("• F_财政专户_202505_06.xlsx | 本方：区财政专户 | 2025-05-01~06-30 | 2行有效/0隔离 | 余额钩稽通过 | 本项目自导\n"
                                        + "• A_宏远联合社_双卡流水.xlsx | 本方：宏远联合社(A) | 2025-05-01~06-30 | 8行有效(含1行缺时+1行结息) | 余额钩稽通过 | 本项目自导\n"
                                        + "• B_城建工程_对公流水.xlsx | 本方：城建工程公司(B) | 2025-05-01~06-30 | 7行有效(含1行手续费) | 余额钩稽通过 | 引用自 2025 专项")
                                    : ("• 当前项目：2025 涉农补贴专项 [模拟]（项目间严格隔离）\n"
                                        + "• 当前穿透任务：联合社A 100万到账穿透（3 跳 · 本金区间待后续核算）\n"
                                        + "• 待核补查建议：返回分析工作台即可查看底部建议与右侧穿透审计记录。");
                                font-size: 12px;
                                color: #334e68;
                                wrap: word-wrap;
                            }
                        }
                    }
                }
            }
        }

        // ==================== 4. 右侧抽屉（可收起；分「详情」「穿透审计记录」） ====================
        if root.right-drawer-open : Rectangle {
            x: root.width - root.right-w;
            y: 44px;
            width: root.right-w;
            height: root.main-h;
            background: #ffffff;
            clip: true;

            Rectangle { x: 0px; y: 0px; width: 1px; height: 100%; background: #dce3ec; }

            // 右栏顶切换条
            Rectangle {
                x: 1px; y: 0px; width: parent.width - 1px; height: 36px;
                background: #f8fafc;
                Rectangle { x: 0px; y: parent.height - 1px; width: 100%; height: 1px; background: #e5ebf2; }

                HorizontalLayout {
                    padding-left: 8px; padding-right: 8px; spacing: 5px; alignment: space-between;
                    HorizontalLayout {
                        y: 5px; spacing: 4px;
                        PillBtn { text: "详情"; pad-h: 10px; active: root.right-drawer-tab == 0; clicked => { root.ui-action("right_tab_detail"); } }
                        PillBtn { text: "穿透审计记录 (" + root.record-count + ")"; pad-h: 8px; active: root.right-drawer-tab == 1; clicked => { root.ui-action("right_tab_records"); } }
                    }
                    HorizontalLayout {
                        y: 5px;
                        if root.right-drawer-tab == 0 : PillBtn {
                            text: root.detail-pinned ? "📌 已固定" : "固定";
                            font-sz: 10.5px; pad-h: 7px;
                            active: root.detail-pinned;
                            clicked => { root.ui-action("toggle_pin_detail"); }
                        }
                        if root.right-drawer-tab == 1 : PillBtn {
                            text: root.record-selected-only ? "仅当前对象" : "全范围";
                            font-sz: 10.5px; pad-h: 7px;
                            active: root.record-selected-only;
                            clicked => { root.ui-action("toggle_record_filter"); }
                        }
                    }
                }
            }

            // Tab 0：详情面板（始终严格分列身份状态与流水覆盖 + 一键身份核实演练）
            if root.right-drawer-tab == 0 : Flickable {
                x: 1px; y: 36px; width: parent.width - 1px; height: max(120px, parent.height - 36px);
                viewport-width: self.width;
                viewport-height: max(self.height, detail-col.preferred-height + 24px);

                detail-col := VerticalLayout {
                    padding: 10px;
                    spacing: 8px;

                    Text {
                        text: root.detail-title;
                        font-size: 13px;
                        font-weight: 700;
                        color: #162a3e;
                        wrap: word-wrap;
                    }

                    // 身份状态 vs 流水覆盖 独立双状态卡
                    HorizontalLayout {
                        spacing: 6px;
                        Rectangle {
                            horizontal-stretch: 1;
                            border-radius: 6px;
                            background: root.detail-identity-verified ? #e8f5ee : #fef3e2;
                            border-width: 1px;
                            border-color: root.detail-identity-verified ? #b7dfc9 : #ecc488;
                            VerticalLayout {
                                padding: 6px; spacing: 2px;
                                Text { text: "身份状态"; font-size: 9.5px; color: #546a80; }
                                Text {
                                    text: root.detail-identity-badge;
                                    font-size: 10.5px; font-weight: 700;
                                    color: root.detail-identity-verified ? #157347 : #9a4709;
                                    wrap: word-wrap;
                                }
                            }
                        }
                        Rectangle {
                            horizontal-stretch: 1;
                            border-radius: 6px;
                            background: root.detail-ledger-missing ? #feeceb : #e8f5ee;
                            border-width: 1px;
                            border-color: root.detail-ledger-missing ? #f1b7b3 : #b7dfc9;
                            VerticalLayout {
                                padding: 6px; spacing: 2px;
                                Text { text: "流水覆盖"; font-size: 9.5px; color: #546a80; }
                                Text {
                                    text: root.detail-ledger-badge;
                                    font-size: 10.5px; font-weight: 700;
                                    color: root.detail-ledger-missing ? #b42318 : #157347;
                                    wrap: word-wrap;
                                }
                            }
                        }
                    }

                    // 快捷联动按钮
                    HorizontalLayout {
                        spacing: 5px;
                        PillBtn { text: "在完整流水中定位"; font-sz: 10.5px; pad-h: 7px; clicked => { root.ui-action("detail_locate_full"); } }
                        PillBtn { text: "新建穿透任务"; font-sz: 10.5px; pad-h: 7px; clicked => { root.ui-action("mode_tracing"); } }
                    }

                    // 身份核实前后模拟卡片（随时演练核实前->补流水缺证->证件核实合并->撤销分列）
                    Rectangle {
                        border-radius: 6px;
                        background: #f6f9fc;
                        border-width: 1px;
                        border-color: #d8e3ee;
                        VerticalLayout {
                            padding: 8px;
                            spacing: 5px;
                            Text { text: "身份核实前后对照演练 [模拟]"; font-size: 11px; font-weight: 700; color: #1d4e76; }
                            Text { text: root.identity-stage-label; font-size: 10.5px; color: #475569; wrap: word-wrap; }
                            HorizontalLayout {
                                spacing: 4px;
                                PillBtn { text: "①补卡甲流水"; font-sz: 10px; pad-h: 6px; active: root.identity-stage == 1; clicked => { root.ui-action("id_stage_1"); } }
                                PillBtn { text: "②核证两卡"; font-sz: 10px; pad-h: 6px; active: root.identity-stage == 2; clicked => { root.ui-action("id_stage_2"); } }
                                PillBtn { text: "③撤销乙卡"; font-sz: 10px; pad-h: 6px; active: root.identity-stage == 3; clicked => { root.ui-action("id_stage_3"); } }
                                PillBtn { text: "重置"; font-sz: 10px; pad-h: 5px; active: root.identity-stage == 0; clicked => { root.ui-action("id_stage_0"); } }
                            }
                        }
                    }

                    // 详细证据正文
                    Rectangle {
                        border-radius: 6px;
                        background: #fafcfe;
                        border-width: 1px;
                        border-color: #e5ebf2;
                        VerticalLayout {
                            padding: 9px;
                            Text {
                                text: root.detail-body;
                                font-size: 11.5px;
                                color: #243b53;
                                wrap: word-wrap;
                            }
                        }
                    }
                }
            }

            // Tab 1：穿透审计记录（按时间追加，区分四类记录，切节点不丢失）
            if root.right-drawer-tab == 1 : Flickable {
                x: 1px; y: 36px; width: parent.width - 1px; height: max(120px, parent.height - 36px);
                viewport-width: self.width;
                viewport-height: max(self.height, rec-col.preferred-height + 24px);

                rec-col := VerticalLayout {
                    padding: 10px;
                    spacing: 8px;

                    for rec in root.audit-records : Rectangle {
                        border-radius: 7px;
                        background: #ffffff;
                        border-width: 1px;
                        border-color: #dce3ec;

                        // 左侧四类记录色条
                        Rectangle {
                            x: 0px; y: 0px; width: 4px; height: 100%;
                            border-top-left-radius: 7px;
                            border-bottom-left-radius: 7px;
                            background: rec.kind-code == 0 ? #1d5b8a
                                : (rec.kind-code == 1 ? #157347
                                : (rec.kind-code == 2 ? #7c3aed : #0e7490));
                        }

                        VerticalLayout {
                            padding-left: 11px;
                            padding-right: 9px;
                            padding-top: 8px;
                            padding-bottom: 8px;
                            spacing: 5px;

                            HorizontalLayout {
                                alignment: space-between;
                                spacing: 4px;
                                HorizontalLayout {
                                    spacing: 4px;
                                    Rectangle {
                                        height: 18px; border-radius: 3px;
                                        background: rec.kind-code == 0 ? #e7f0f8 : (rec.kind-code == 1 ? #e8f5ee : (rec.kind-code == 2 ? #f3ecfe : #e6f6f9));
                                        HorizontalLayout {
                                            padding-left: 5px; padding-right: 5px;
                                            Text {
                                                text: rec.kind-tag + " · " + rec.category-tag;
                                                font-size: 9.5px; font-weight: 700;
                                                color: rec.kind-code == 0 ? #1d5b8a : (rec.kind-code == 1 ? #157347 : (rec.kind-code == 2 ? #6d28d9 : #0e7490));
                                                vertical-alignment: center;
                                            }
                                        }
                                    }
                                    Text { text: rec.status; font-size: 10px; font-weight: 600; color: #475569; vertical-alignment: center; }
                                }
                                Text { text: rec.timestamp; font-size: 9.5px; color: #64748b; vertical-alignment: center; }
                            }

                            Text {
                                text: rec.title;
                                font-size: 11.5px;
                                font-weight: 700;
                                color: #162a3e;
                                wrap: word-wrap;
                            }

                            Text {
                                text: rec.body;
                                font-size: 11px;
                                color: #334e68;
                                wrap: word-wrap;
                            }

                            if rec.suspended-note != "" : Rectangle {
                                border-radius: 4px;
                                background: #fef3e2;
                                border-width: 1px;
                                border-color: #ecc488;
                                VerticalLayout {
                                    padding: 5px;
                                    Text { text: "⚠ 挂起复核：" + rec.suspended-note; font-size: 10px; color: #9a4709; wrap: word-wrap; }
                                }
                            }

                            HorizontalLayout {
                                spacing: 4px;
                                PillBtn { text: "定位边与行"; font-sz: 10px; pad-h: 6px; clicked => { root.record-action("locate", rec.id); } }
                                PillBtn { text: "采纳"; font-sz: 10px; pad-h: 6px; clicked => { root.record-action("accept", rec.id); } }
                                PillBtn { text: "暂缓"; font-sz: 10px; pad-h: 6px; clicked => { root.record-action("defer", rec.id); } }
                                PillBtn { text: "排除"; font-sz: 10px; pad-h: 6px; clicked => { root.record-action("exclude", rec.id); } }
                            }
                        }
                    }
                }
            }
        }
    }
}
