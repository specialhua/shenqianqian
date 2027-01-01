//! P4.5 合成模拟数据与交互工作台状态模型。
//!
//! 明确标注为「模拟数据」，未接入的 P5 规则/本金区间均显示「未计算（P5 接入）」，
//! 绝不显示为零或「无疑点」。同时完整覆盖 `docs/P4-workbench.md` 方案 C 五视图、
//! 共同对手矩阵、身份核实前后对照与穿透审计记录闭环。

use std::collections::{BTreeMap, BTreeSet};

/// 顶栏平级分析模式：项目「资金往来分析」vs 任务「资金穿透分析」
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnalysisMode {
    FundInteraction,
    FundTracing,
}

/// 左侧导航当前激活页面
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavPage {
    Analysis,
    Projects,
    Ledgers,
    Personnel,
    FollowUps,
    Tasks,
}

/// 资金往来分析五视图（P4.5 补充）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractionView {
    GlobalNetwork,
    SubjectFocus,
    CommonCounterparties,
    Ranking,
    Timeline,
}

/// 方案 C 外部对手可见范围
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalScope {
    /// 方案 C 默认：全部已取流水主体 + 与 ≥2 个不同已取主体往来的外部对手
    PlanCDefault,
    /// 展开全部外部对手
    AllExternal,
    /// 仅已取得本方流水的主体
    OwnLedgerOnly,
}

/// 气泡尺寸口径
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BubbleMetric {
    TotalAmount,
    TxCount,
    PeerCount,
    Uniform,
}

/// 连线宽度口径
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeWidthMetric {
    UniformThin,
    ByAmount,
    ByCount,
}

/// 中央画布/表格分栏模式
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitLayoutMode {
    TopBottom,
    LeftRight,
    CanvasFullscreen,
    TableFullscreen,
}

/// 表格视图标签页
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableTab {
    FullLedger,
    TaskHits,
    Pairwise,
    RawEvidence,
    PrincipalUsageP5,
}

/// 共同对手方向筛选
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommonDirection {
    CommonPayee,
    CommonPayer,
    AnyDirection,
}

/// 身份核实模拟阶段（严格区分资料补齐与证件身份核实，支持随时撤销）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentitySimStage {
    /// 初始：卡甲/卡乙均「对手账户·身份待核」且流水缺失
    InitialUnverified,
    /// 阶段 1：补齐卡甲本方流水（仍为 70 万不重复计数），但缺证件仍标「身份待核」，不与卡乙合并
    Card1LedgerOnlyNoId,
    /// 阶段 2：完成证件核实并确认卡甲+卡乙归属同一自然人「张某」（主体视图 4 笔 120 万，账户视图仍分列）
    VerifiedBothCards,
    /// 阶段 3：撤销卡乙归属（恢复分列、原判断挂起复核、原始流水不变）
    Card2Revoked,
}

/// 实体身份状态（与流水覆盖状态严格分离）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityStatus {
    VerifiedOrg,
    VerifiedPerson,
    UnverifiedCounterparty,
}

impl IdentityStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::VerifiedOrg => "已核实主体 · 机构",
            Self::VerifiedPerson => "已核实主体 · 自然人",
            Self::UnverifiedCounterparty => "对手账户 · 身份待核",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            Self::VerifiedOrg => "已核实机构",
            Self::VerifiedPerson => "已核实自然人",
            Self::UnverifiedCounterparty => "身份待核",
        }
    }

    pub fn is_verified(self) -> bool {
        !matches!(self, Self::UnverifiedCounterparty)
    }
}

/// 流水覆盖状态（与身份状态严格分离）
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedgerCoverage {
    CompleteOwnLedger,
    PartialOrUncertain,
    MissingLedger,
}

impl LedgerCoverage {
    pub fn label(self) -> &'static str {
        match self {
            Self::CompleteOwnLedger => "已取得完整本方流水",
            Self::PartialOrUncertain => "已取得但覆盖不详",
            Self::MissingLedger => "本方流水缺失（待补查）",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            Self::CompleteOwnLedger => "流水完整",
            Self::PartialOrUncertain => "覆盖待核",
            Self::MissingLedger => "流水缺失",
        }
    }

    pub fn has_own_ledger(self) -> bool {
        !matches!(self, Self::MissingLedger)
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct AccountEntity {
    pub id: String,
    pub display_name: String,
    pub account_no: String,
    pub bank_name: String,
    pub cards: Vec<String>,
    pub identity_status: IdentityStatus,
    pub verified_principal_id: Option<String>,
    pub verified_principal_name: Option<String>,
    pub id_masked: String,
    pub identity_basis: String,
    pub ledger_coverage: LedgerCoverage,
    pub ledger_period: String,
    pub is_own_subject: bool,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct SyntheticTx {
    pub event_id: String,
    pub date: String,
    pub time_opt: Option<String>,
    pub src_id: String,
    pub src_card_tag: String,
    pub dst_id: String,
    pub amount_cents: i64,
    pub currency: String,
    pub direction_label: String,
    pub evidence_count: usize,
    pub source_ref: String,
    pub summary: String,
    pub in_tracing_task: bool,
    pub is_noise: bool,
    pub noise_reason: String,
    /// 模拟记录对应的原始证据行明细
    pub raw_lines: Vec<String>,
}

impl SyntheticTx {
    pub fn timestamp_display(&self) -> String {
        match &self.time_opt {
            Some(t) => format!("{} {t}", self.date),
            None => format!("{}（仅日期）", self.date),
        }
    }

    pub fn month_key(&self) -> &str {
        &self.date[..7]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditRecordKind {
    SoftwareSuggestion,
    ManualJudgment,
    DataOrIdentityChange,
    RerunResult,
}

impl AuditRecordKind {
    pub fn tag(self) -> &'static str {
        match self {
            Self::SoftwareSuggestion => "软件建议",
            Self::ManualJudgment => "人工判断",
            Self::DataOrIdentityChange => "资料/身份变化",
            Self::RerunResult => "重跑结果",
        }
    }

    pub fn code(self) -> i32 {
        match self {
            Self::SoftwareSuggestion => 0,
            Self::ManualJudgment => 1,
            Self::DataOrIdentityChange => 2,
            Self::RerunResult => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuggestionCategory {
    VerifyIdentity,
    FetchAccountLedger,
    VerifyPeriod,
}

impl SuggestionCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::VerifyIdentity => "核实身份",
            Self::FetchAccountLedger => "补账户流水",
            Self::VerifyPeriod => "核实期间",
        }
    }
}

#[derive(Clone, Debug)]
pub struct AuditRecord {
    pub id: String,
    pub timestamp: String,
    pub scope_tag: String,
    pub kind: AuditRecordKind,
    pub category: SuggestionCategory,
    pub target_node_id: String,
    pub target_edge: Option<(String, String)>,
    pub related_event_ids: Vec<String>,
    pub title: String,
    pub body: String,
    pub status: String,
    pub suspended_reason: Option<String>,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct NextSuggestion {
    pub id: String,
    pub dedup_key: String,
    pub category: SuggestionCategory,
    pub target_node_id: String,
    pub target_edge: (String, String),
    pub related_event_ids: Vec<String>,
    pub anchor_event_id: String,
    pub short_text: String,
    pub detail_basis: String,
    pub pending: bool,
}

#[derive(Clone, Debug)]
pub struct CommonMatrixRow {
    pub counterparty_id: String,
    pub counterparty_label: String,
    pub identity_status: IdentityStatus,
    pub ledger_coverage: LedgerCoverage,
    pub subject_amounts: Vec<(String, i64, usize)>,
    pub hit_subject_count: usize,
    pub total_cents: i64,
    pub total_count: usize,
    pub related_event_ids: Vec<String>,
    pub added_to_followup: bool,
}

#[derive(Clone, Debug)]
pub struct RankingRow {
    pub entity_id: String,
    pub entity_label: String,
    pub identity_status: IdentityStatus,
    pub ledger_coverage: LedgerCoverage,
    pub in_cents: i64,
    pub in_count: usize,
    pub out_cents: i64,
    pub out_count: usize,
    pub total_cents: i64,
    pub total_count: usize,
    pub first_date: String,
    pub last_date: String,
    pub active_months: usize,
    pub concentration_text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RankSortBy {
    TotalAmount,
    OutAmount,
    InAmount,
    TxCount,
    ActiveMonths,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SelectedTarget {
    None,
    Node(String),
    Edge(String, String),
    Tx(String),
}

/// 临时进入「完整流水查看前后文」前保存的返回现场
#[derive(Clone, Debug)]
pub struct ContextReturnSnapshot {
    pub prev_table_tab: TableTab,
    pub prev_layout_mode: SplitLayoutMode,
    pub prev_selected: SelectedTarget,
    pub prev_interaction_view: InteractionView,
    pub label: String,
}

pub fn format_yuan(cents: i64) -> String {
    let neg = cents < 0;
    let abs = cents.unsigned_abs();
    let yuan = abs / 100;
    let fen = abs % 100;
    let s = yuan.to_string();
    let mut grouped = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    if neg {
        format!("-{grouped}.{fen:02}")
    } else {
        format!("{grouped}.{fen:02}")
    }
}

pub fn format_wan(cents: i64) -> String {
    let wan = cents as f64 / 1_000_000.0;
    if (wan - wan.round()).abs() < 0.005 {
        format!("{}万", wan.round() as i64)
    } else {
        format!("{wan:.2}万")
    }
}

/// P4.5 交互工作台完整业务状态
pub struct WorkbenchModel {
    pub project_name: String,
    pub task_name: String,
    pub analysis_mode: AnalysisMode,
    pub nav_page: NavPage,
    pub interaction_view: InteractionView,
    pub external_scope: ExternalScope,
    pub principal_view: bool,
    pub bubble_metric: BubbleMetric,
    pub edge_width_metric: EdgeWidthMetric,
    pub focus_subject_id: String,
    pub timeline_granularity: u8,   // 0=月 1=季 2=年
    pub timeline_period_idx: usize, // 0=全部 1=2025-05 2=2025-06

    // 共同对手筛选状态
    pub common_selected_subjects: BTreeSet<String>,
    pub common_direction: CommonDirection,
    pub common_require_all: bool,

    // 排行排序
    pub rank_sort_by: RankSortBy,

    // 身份核实模拟阶段
    pub identity_stage: IdentitySimStage,

    // 布局与偏好（本机会话保持，含窗口全屏与侧栏恢复现场）
    pub split_mode: SplitLayoutMode,
    pub last_split_mode: SplitLayoutMode,
    pub window_fullscreen: bool,
    pub pre_fullscreen_left_nav: Option<u8>,
    pub pre_fullscreen_right_drawer: Option<bool>,
    pub split_ratio_tb: f32,
    pub split_ratio_lr: f32,
    pub left_nav_mode: u8, // 0=展开 1=图标 2=隐藏
    pub right_drawer_open: bool,
    pub right_drawer_tab: u8, // 0=详情 1=穿透审计记录
    pub detail_pinned: bool,
    pub pinned_detail_title: String,
    pub pinned_detail_body: String,
    pub record_filter_selected_only: bool,
    pub hide_suggestion_in_fullscreen: bool,

    // 表格独立字号、列宽与滚动位置
    pub table_tab: TableTab,
    pub table_font_size: i32,
    pub col_widths: Vec<i32>,
    pub table_scroll_x: f32,
    pub table_scroll_y: f32,

    // 选中状态与展开边集合
    pub selected: SelectedTarget,
    pub expanded_edges: BTreeSet<(String, String)>,
    pub context_return: Option<ContextReturnSnapshot>,

    // 合成数据与记录
    pub entities: Vec<AccountEntity>,
    pub txs: Vec<SyntheticTx>,
    pub suggestions: Vec<NextSuggestion>,
    pub active_suggestion_idx: usize,
    pub records: Vec<AuditRecord>,
    pub followup_dedup_keys: BTreeSet<String>,
}

impl WorkbenchModel {
    pub fn new_synthetic() -> Self {
        let mut common_selected = BTreeSet::new();
        common_selected.insert("A".into());
        common_selected.insert("B".into());

        let mut m = Self {
            project_name: "2025 涉农补贴专项 [模拟]".into(),
            task_name: "联合社A·100万到账穿透 [模拟]".into(),
            analysis_mode: AnalysisMode::FundInteraction,
            nav_page: NavPage::Analysis,
            interaction_view: InteractionView::GlobalNetwork,
            external_scope: ExternalScope::PlanCDefault,
            principal_view: false,
            bubble_metric: BubbleMetric::TotalAmount,
            edge_width_metric: EdgeWidthMetric::UniformThin,
            focus_subject_id: "A".into(),
            timeline_granularity: 0,
            timeline_period_idx: 0,
            common_selected_subjects: common_selected,
            common_direction: CommonDirection::CommonPayee,
            common_require_all: true,
            rank_sort_by: RankSortBy::TotalAmount,
            identity_stage: IdentitySimStage::InitialUnverified,
            split_mode: SplitLayoutMode::TopBottom,
            last_split_mode: SplitLayoutMode::TopBottom,
            window_fullscreen: false,
            pre_fullscreen_left_nav: None,
            pre_fullscreen_right_drawer: None,
            split_ratio_tb: 0.54,
            split_ratio_lr: 0.52,
            left_nav_mode: 0,
            right_drawer_open: true,
            right_drawer_tab: 0,
            detail_pinned: false,
            pinned_detail_title: String::new(),
            pinned_detail_body: String::new(),
            record_filter_selected_only: false,
            hide_suggestion_in_fullscreen: false,
            table_tab: TableTab::FullLedger,
            table_font_size: 12,
            // 面向审计用户的 10 列（隐藏内部事件ID，前 4 列：时间/付款方/收款方/发生额在左右分栏与窄窗均首屏完整可读）
            col_widths: vec![122, 104, 106, 98, 76, 72, 48, 84, 140, 160],
            table_scroll_x: 0.0,
            table_scroll_y: 0.0,
            selected: SelectedTarget::None,
            expanded_edges: BTreeSet::new(),
            context_return: None,
            entities: build_initial_entities(),
            txs: build_initial_txs(),
            suggestions: Vec::new(),
            active_suggestion_idx: 0,
            records: Vec::new(),
            followup_dedup_keys: BTreeSet::new(),
        };
        m.rebuild_initial_suggestions_and_records();
        m
    }

    fn rebuild_initial_suggestions_and_records(&mut self) {
        self.suggestions = vec![
            NextSuggestion {
                id: "SUG-01".into(),
                dedup_key: "proj:common:K1:2025-05".into(),
                category: SuggestionCategory::VerifyIdentity,
                target_node_id: "K1".into(),
                target_edge: ("A".into(), "K1".into()),
                related_event_ids: vec!["EV-003".into(), "EV-004".into(), "EV-006".into()],
                anchor_event_id: "EV-003".into(),
                short_text: "共同对手「张某·卡甲」身份待核且缺流水：A(30万·2笔)与B(40万·1笔)两方共付 70.00 万元，建议先核实身份并补查本方流水。".into(),
                detail_basis: "【项目级共同对手建议 · 模拟】\n\
对象：张某·卡甲（账号 6222021900008801）\n\
身份状态：对手账户 · 身份待核（尚未取得开户证件依据，绝不画作已确认自然人）\n\
流水覆盖：本方流水缺失（当前仅有付款方 A、B 单边记录）\n\
相关交易：2025-05-06 A-卡1 付 10.00万；2025-05-12 A-卡2 付 20.00万；2025-05-20 B 付 40.00万（2方 3笔 合计 70.00万元）\n\
为何值得查：两家独立已核实主体均向同一完整卡号汇款（关联多方本身不证明违规，需核实资金去向与收款人身份）\n\
补后可验证：核实三笔收款到账情况、是否存在共同幕后控制或继续流转；注意另有同名「张某·卡乙」需独立核实证件后方可判断是否同一人。".into(),
                pending: true,
            },
            NextSuggestion {
                id: "SUG-02".into(),
                dedup_key: "task:gap:C:2025-06".into(),
                category: SuggestionCategory::FetchAccountLedger,
                target_node_id: "C".into(),
                target_edge: ("B".into(), "C".into()),
                related_event_ids: vec!["EV-009".into(), "EV-010".into()],
                anchor_event_id: "EV-010".into(),
                short_text: "建议补查「绿源建材商行(C)」账户流水并核实身份：6月3日 A 付 30 万、6月5日 B 付 65 万，当前缺 C 本方流水。".into(),
                detail_basis: "【穿透任务缺口建议 · 模拟】\n\
对象：绿源建材商行（账号 6200040000000004）\n\
身份状态：对手账户 · 身份待核\n\
流水覆盖：本方流水缺失\n\
相关交易：2025-06-03 A → C 30.00万；2025-06-05 B → C 65.00万\n\
缺什么：2025-06-01 起 C 账户完整明细及开户信息\n\
可归属区间：待后续核算（当前不推断财政本金占比）。".into(),
                pending: true,
            },
            NextSuggestion {
                id: "SUG-03".into(),
                dedup_key: "task:time:K2".into(),
                category: SuggestionCategory::VerifyPeriod,
                target_node_id: "K2".into(),
                target_edge: ("A".into(), "K2".into()),
                related_event_ids: vec!["EV-005".into()],
                anchor_event_id: "EV-005".into(),
                short_text: "「A → 张某·卡乙」50.00 万元（2025-05-18）缺少时分秒精度，且同名不同卡未核证件，建议核实原件时间与主体归属。".into(),
                detail_basis: "【时序与身份核查提示 · 模拟】\n\
交易：2025-05-18（仅日期精度，系统不补零点参与排序）\n\
对象：张某·卡乙（账号 6228481900009902，对手账户 · 身份待核）\n\
提示：与「张某·卡甲」仅姓名相同、卡号不同且均缺证件依据，严禁自动合并。".into(),
                pending: true,
            },
        ];

        self.records = vec![
            AuditRecord {
                id: "REC-001".into(),
                timestamp: "2025-06-10 09:00".into(),
                scope_tag: "项目 · 资金往来分析".into(),
                kind: AuditRecordKind::SoftwareSuggestion,
                category: SuggestionCategory::VerifyIdentity,
                target_node_id: "K1".into(),
                target_edge: Some(("A".into(), "K1".into())),
                related_event_ids: vec!["EV-003".into(), "EV-004".into(), "EV-006".into()],
                title: "发现共同收款账户：张某·卡甲（2方 3笔 70.00万）".into(),
                body: "已核主体 A（两卡共 30 万）与 B（40 万）均向 6222021900008801 付款。当前身份待核、本方流水缺失，建议核实持有人身份并补查流水。".into(),
                status: "待处理".into(),
                suspended_reason: None,
            },
            AuditRecord {
                id: "REC-002".into(),
                timestamp: "2025-06-10 09:15".into(),
                scope_tag: "任务 · 联合社A·100万到账穿透".into(),
                kind: AuditRecordKind::RerunResult,
                category: SuggestionCategory::FetchAccountLedger,
                target_node_id: "B".into(),
                target_edge: Some(("A".into(), "B".into())),
                related_event_ids: vec!["EV-007".into(), "EV-008".into(), "EV-010".into()],
                title: "补录 B 流水后重跑：新增 B→C 65.00万，A→B 仍为 70.00万".into(),
                body: "A→B 两笔新增 B 侧收款证据（合计 4 行双方证据，发生额保持 70.00 万元不变）；新增可达去向 B→C 65.00 万元，C 账簿仍缺失。".into(),
                status: "已记录".into(),
                suspended_reason: None,
            },
            AuditRecord {
                id: "REC-003".into(),
                timestamp: "2025-06-10 09:22".into(),
                scope_tag: "任务 · 联合社A·100万到账穿透".into(),
                kind: AuditRecordKind::ManualJudgment,
                category: SuggestionCategory::FetchAccountLedger,
                target_node_id: "C".into(),
                target_edge: Some(("B".into(), "C".into())),
                related_event_ids: vec!["EV-009".into(), "EV-010".into()],
                title: "人工意见：采纳补查绿源建材商行(C) 6月流水".into(),
                body: "核对 A→C 30万与 B→C 65万摘要均为采购/建材款，已登记待补查清单（仅本地记录，不自动调取资料）。".into(),
                status: "已采纳（待补查）".into(),
                suspended_reason: None,
            },
        ];
    }

    /// 根据当前身份核实阶段与「账户视图/主体视图」开关，解析节点的展示 ID
    pub fn canonical_node_id(&self, raw_account_id: &str) -> String {
        if self.principal_view
            && self.identity_stage == IdentitySimStage::VerifiedBothCards
            && (raw_account_id == "K1" || raw_account_id == "K2")
        {
            return "P_ZHANG".into();
        }
        raw_account_id.to_owned()
    }

    pub fn entity_by_id(&self, id: &str) -> Option<&AccountEntity> {
        self.entities.iter().find(|e| e.id == id)
    }

    /// 供画布与视图读取的节点（已处理主体视图折叠逻辑，绝不在未核实身份时合并！）
    pub fn resolved_node_info(&self, node_id: &str) -> AccountEntity {
        if node_id == "P_ZHANG" {
            return AccountEntity {
                id: "P_ZHANG".into(),
                display_name: "张某（已核实自然人·2卡）".into(),
                account_no: "卡甲 6222…8801 + 卡乙 6228…9902".into(),
                bank_name: "工行 / 农行（两卡均已确认归属）".into(),
                cards: vec!["6222021900008801".into(), "6228481900009902".into()],
                identity_status: IdentityStatus::VerifiedPerson,
                verified_principal_id: Some("P_ZHANG".into()),
                verified_principal_name: Some("张某".into()),
                id_masked: "3301**********2418".into(),
                identity_basis: "已核对身份证与两家银行开户资料，人工确认卡甲、卡乙均归属张某"
                    .into(),
                ledger_coverage: LedgerCoverage::CompleteOwnLedger,
                ledger_period: "2025-05-01 ~ 2025-06-30（两卡完整）".into(),
                is_own_subject: false,
            };
        }
        self.entity_by_id(node_id)
            .cloned()
            .unwrap_or_else(|| AccountEntity {
                id: node_id.to_owned(),
                display_name: node_id.to_owned(),
                account_no: String::new(),
                bank_name: String::new(),
                cards: Vec::new(),
                identity_status: IdentityStatus::UnverifiedCounterparty,
                verified_principal_id: None,
                verified_principal_name: None,
                id_masked: "未登记".into(),
                identity_basis: "无".into(),
                ledger_coverage: LedgerCoverage::MissingLedger,
                ledger_period: "无".into(),
                is_own_subject: false,
            })
    }

    /// 切换身份核实模拟阶段（完整演示 P4.5 核实前后变化：缺证不合并 -> 确认两卡后主体视图 4 笔 120 万 -> 撤销恢复分列）
    pub fn set_identity_stage(&mut self, stage: IdentitySimStage) {
        if self.identity_stage == stage {
            return;
        }
        self.identity_stage = stage;
        if stage != IdentitySimStage::VerifiedBothCards
            && matches!(&self.selected, SelectedTarget::Node(id) if id == "P_ZHANG")
        {
            self.selected = SelectedTarget::Node("K1".into());
        }
        for e in &mut self.entities {
            if e.id == "K1" {
                match stage {
                    IdentitySimStage::InitialUnverified => {
                        e.identity_status = IdentityStatus::UnverifiedCounterparty;
                        e.verified_principal_id = None;
                        e.verified_principal_name = None;
                        e.id_masked = "未取得证件".into();
                        e.identity_basis =
                            "仅有付款方 A、B 流水记录的收款户名与卡号，未核实持有人身份".into();
                        e.ledger_coverage = LedgerCoverage::MissingLedger;
                        e.ledger_period = "缺失（待补查）".into();
                    }
                    IdentitySimStage::Card1LedgerOnlyNoId => {
                        e.identity_status = IdentityStatus::UnverifiedCounterparty;
                        e.verified_principal_id = None;
                        e.verified_principal_name = None;
                        e.id_masked = "未取得证件".into();
                        e.identity_basis = "已补齐卡甲流水但缺少开户证件核验，按规则仍为「身份待核」，严禁仅凭同名合并卡乙".into();
                        e.ledger_coverage = LedgerCoverage::CompleteOwnLedger;
                        e.ledger_period =
                            "2025-05-01 ~ 2025-06-30（已核三笔收款仍为 70 万）".into();
                    }
                    IdentitySimStage::VerifiedBothCards => {
                        e.identity_status = IdentityStatus::VerifiedPerson;
                        e.verified_principal_id = Some("P_ZHANG".into());
                        e.verified_principal_name = Some("张某".into());
                        e.id_masked = "3301**********2418".into();
                        e.identity_basis =
                            "开户证件核验一致，人工确认卡甲归属自然人「张某」".into();
                        e.ledger_coverage = LedgerCoverage::CompleteOwnLedger;
                        e.ledger_period = "2025-05-01 ~ 2025-06-30".into();
                    }
                    IdentitySimStage::Card2Revoked => {
                        e.identity_status = IdentityStatus::VerifiedPerson;
                        e.verified_principal_id = Some("P_ZHANG".into());
                        e.verified_principal_name = Some("张某".into());
                        e.id_masked = "3301**********2418".into();
                        e.identity_basis =
                            "卡甲归属仍有效；卡乙归属已人工撤销，恢复按账户分列".into();
                        e.ledger_coverage = LedgerCoverage::CompleteOwnLedger;
                        e.ledger_period = "2025-05-01 ~ 2025-06-30".into();
                    }
                }
            } else if e.id == "K2" {
                match stage {
                    IdentitySimStage::InitialUnverified | IdentitySimStage::Card1LedgerOnlyNoId => {
                        e.identity_status = IdentityStatus::UnverifiedCounterparty;
                        e.verified_principal_id = None;
                        e.verified_principal_name = None;
                        e.id_masked = "未取得证件".into();
                        e.identity_basis =
                            "仅与张某·卡甲同名、卡号不同，未取得证件前严禁自动归并".into();
                        e.ledger_coverage = LedgerCoverage::MissingLedger;
                        e.ledger_period = "缺失（待补查）".into();
                    }
                    IdentitySimStage::VerifiedBothCards => {
                        e.identity_status = IdentityStatus::VerifiedPerson;
                        e.verified_principal_id = Some("P_ZHANG".into());
                        e.verified_principal_name = Some("张某".into());
                        e.id_masked = "3301**********2418".into();
                        e.identity_basis = "证件类型与完整号码与卡甲一致，人工确认卡乙归属「张某」（原始流水未改动）".into();
                        e.ledger_coverage = LedgerCoverage::CompleteOwnLedger;
                        e.ledger_period = "2025-05-01 ~ 2025-06-30".into();
                    }
                    IdentitySimStage::Card2Revoked => {
                        e.identity_status = IdentityStatus::UnverifiedCounterparty;
                        e.verified_principal_id = None;
                        e.verified_principal_name = None;
                        e.id_masked = "归属已撤销".into();
                        e.identity_basis =
                            "已人工撤销卡乙归属关系（原因：待重新复核开户原件），原始流水未改动"
                                .into();
                        e.ledger_coverage = LedgerCoverage::MissingLedger;
                        e.ledger_period = "撤销归属后需重新核实".into();
                    }
                }
            }
        }

        // 更新三笔 K1 交易的双边证据数（补流水后仍为 70 万元，仅增加收款方证据！）
        for tx in &mut self.txs {
            if tx.dst_id == "K1" {
                tx.evidence_count = match stage {
                    IdentitySimStage::InitialUnverified => 1,
                    _ => 2,
                };
            }
            if tx.dst_id == "K2" {
                tx.evidence_count = match stage {
                    IdentitySimStage::VerifiedBothCards => 2,
                    _ => 1,
                };
            }
        }

        // 同步更新建议状态 & 追加「资料/身份变化」记录（保留历史，绝不覆盖旧判断）
        let (title, body, target_node) = match stage {
            IdentitySimStage::InitialUnverified => {
                if let Some(s) = self.suggestions.iter_mut().find(|s| s.id == "SUG-01") {
                    s.pending = true;
                    s.short_text = "共同对手「张某·卡甲」身份待核且缺流水：A(30万·2笔)与B(40万·1笔)两方共付 70.00 万元，建议先核实身份并补查本方流水。".into();
                }
                (
                    "重置模拟：恢复初始未核实状态".into(),
                    "张某·卡甲（70万）与张某·卡乙（50万）恢复「对手账户·身份待核」及流水缺失状态。"
                        .into(),
                    "K1".into(),
                )
            }
            IdentitySimStage::Card1LedgerOnlyNoId => {
                if let Some(s) = self.suggestions.iter_mut().find(|s| s.id == "SUG-01") {
                    s.short_text = "「张某·卡甲」已补齐流水（仍为 70.00万，双方证据已核），但缺证件仍标「身份待核」，请核实身份，绝不自动合并卡乙。".into();
                }
                (
                    "资料变化：补齐「张某·卡甲」流水（缺证件仍为身份待核）".into(),
                    "三笔收款（10万+20万+40万）双边核对后发生额仍为 70.00 万元（不重复计数）；因缺持有人证件依据，身份状态保持「对手账户·身份待核」，且未合并同名「张某·卡乙」。".into(),
                    "K1".into(),
                )
            }
            IdentitySimStage::VerifiedBothCards => {
                if let Some(s) = self.suggestions.iter_mut().find(|s| s.id == "SUG-01") {
                    s.pending = false;
                    s.short_text = "「张某」身份与两卡归属已人工确认（主体视图 4 笔 120.00 万；账户视图仍分列卡甲 70 万与卡乙 50 万）。".into();
                }
                (
                    "身份核实确认：张某（身份证 3301**********2418）名下卡甲+卡乙归属已确认".into(),
                    "证件核验一致并经人工确认。主体视图合并显示 4 笔 120.00 万元；切回账户视图仍保持卡甲（3 笔 70 万）与卡乙（1 笔 50 万）独立分列，原始流水零修改。".into(),
                    "P_ZHANG".into(),
                )
            }
            IdentitySimStage::Card2Revoked => {
                // 撤销后挂起旧判断并恢复分列！
                for r in &mut self.records {
                    if r.target_node_id == "P_ZHANG" && r.suspended_reason.is_none() {
                        r.suspended_reason =
                            Some("已撤销卡乙归属，旧合并依据失效，已挂起复核".into());
                    }
                }
                if let Some(s) = self.suggestions.iter_mut().find(|s| s.id == "SUG-01") {
                    s.pending = true;
                    s.short_text =
                        "已撤销「张某·卡乙」归属：两卡恢复分列，相关合并判断已挂起复核。".into();
                }
                (
                    "撤销核实：已撤销「张某·卡乙」归属关系，恢复按账户分列".into(),
                    "卡乙恢复为「对手账户·身份待核」，旧合并依据已标记挂起复核，原始流水保持不变。"
                        .into(),
                    "K2".into(),
                )
            }
        };

        let next_id = format!("REC-{:03}", self.records.len() + 1);
        self.records.insert(
            0,
            AuditRecord {
                id: next_id,
                timestamp: "2025-06-10 10:05".into(),
                scope_tag: "项目 · 人员身份核实 [模拟]".into(),
                kind: AuditRecordKind::DataOrIdentityChange,
                category: SuggestionCategory::VerifyIdentity,
                target_node_id: target_node,
                target_edge: Some(("A".into(), "K1".into())),
                related_event_ids: vec![
                    "EV-003".into(),
                    "EV-004".into(),
                    "EV-005".into(),
                    "EV-006".into(),
                ],
                title,
                body,
                status: "已留痕".into(),
                suspended_reason: None,
            },
        );
    }

    /// 获取当前时间范围和模式下的有效业务交易（排除降噪行用于图布局；表格可查全量）
    pub fn filtered_graph_txs(&self) -> Vec<&SyntheticTx> {
        self.txs
            .iter()
            .filter(|tx| !tx.is_noise)
            .filter(|tx| {
                if self.analysis_mode == AnalysisMode::FundTracing {
                    tx.in_tracing_task
                } else {
                    true
                }
            })
            .filter(|tx| {
                if self.analysis_mode == AnalysisMode::FundInteraction
                    && self.interaction_view == InteractionView::Timeline
                {
                    match self.timeline_period_idx {
                        1 => tx.month_key() == "2025-05",
                        2 => tx.month_key() == "2025-06",
                        _ => true,
                    }
                } else {
                    true
                }
            })
            .collect()
    }

    /// 计算当前可见节点集合与默认收起的外部对手说明
    pub fn visible_nodes_default_scope(&self) -> (BTreeSet<String>, Vec<String>) {
        let txs = self.filtered_graph_txs();
        if self.analysis_mode == AnalysisMode::FundTracing {
            let mut vis = BTreeSet::new();
            for tx in &txs {
                vis.insert(self.canonical_node_id(&tx.src_id));
                vis.insert(self.canonical_node_id(&tx.dst_id));
            }
            return (vis, Vec::new());
        }

        // 聚焦视图：显示中心主体及所有与其有直接往来的对手（例如聚焦 A 展开张某·卡乙！）
        if self.interaction_view == InteractionView::SubjectFocus {
            let focus = self.canonical_node_id(&self.focus_subject_id);
            let mut vis = BTreeSet::new();
            vis.insert(focus.clone());
            for tx in &txs {
                let s = self.canonical_node_id(&tx.src_id);
                let d = self.canonical_node_id(&tx.dst_id);
                if s == focus {
                    vis.insert(d);
                } else if d == focus {
                    vis.insert(s);
                }
            }
            return (vis, Vec::new());
        }

        // 1. 统计每个外部节点关联的不同「已取得本方流水主体」数量（已核同一主体多卡只计一次，如 A 的卡1+卡2 只算 A 1方）
        let own_subjects: BTreeSet<String> = self
            .entities
            .iter()
            .filter(|e| e.is_own_subject && e.ledger_coverage.has_own_ledger())
            .map(|e| self.canonical_node_id(&e.id))
            .collect();

        let mut ext_connected_subjects: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for tx in &txs {
            let s = self.canonical_node_id(&tx.src_id);
            let d = self.canonical_node_id(&tx.dst_id);
            if own_subjects.contains(&s) && !own_subjects.contains(&d) {
                ext_connected_subjects.entry(d).or_default().insert(s);
            } else if own_subjects.contains(&d) && !own_subjects.contains(&s) {
                ext_connected_subjects.entry(s).or_default().insert(d);
            }
        }

        let mut vis = own_subjects.clone();
        let mut hidden_reasons = Vec::new();
        for (ext, peers) in &ext_connected_subjects {
            let keep = match self.external_scope {
                ExternalScope::OwnLedgerOnly => false,
                ExternalScope::AllExternal => true,
                ExternalScope::PlanCDefault => peers.len() >= 2,
            };
            if keep {
                vis.insert(ext.clone());
            } else {
                let info = self.resolved_node_info(ext);
                hidden_reasons.push(format!(
                    "{}（仅与 {} 个已取主体往来，默认收起）",
                    info.display_name,
                    peers.len()
                ));
            }
        }
        (vis, hidden_reasons)
    }

    /// 计算「共同对手矩阵」
    pub fn compute_common_counterparties(&self) -> Vec<CommonMatrixRow> {
        let subjects: Vec<String> = self.common_selected_subjects.iter().cloned().collect();
        if subjects.is_empty() {
            return Vec::new();
        }
        let subject_set: BTreeSet<&str> = subjects.iter().map(String::as_str).collect();
        let mut by_cp: BTreeMap<String, BTreeMap<String, (i64, usize, Vec<String>)>> =
            BTreeMap::new();

        for tx in self.txs.iter().filter(|t| !t.is_noise) {
            let s = self.canonical_node_id(&tx.src_id);
            let d = self.canonical_node_id(&tx.dst_id);
            let s_in = subject_set.contains(s.as_str());
            let d_in = subject_set.contains(d.as_str());
            if s_in
                && !d_in
                && matches!(
                    self.common_direction,
                    CommonDirection::CommonPayee | CommonDirection::AnyDirection
                )
            {
                let entry = by_cp
                    .entry(d.clone())
                    .or_default()
                    .entry(s.clone())
                    .or_default();
                entry.0 += tx.amount_cents;
                entry.1 += 1;
                entry.2.push(tx.event_id.clone());
            }
            if d_in
                && !s_in
                && matches!(
                    self.common_direction,
                    CommonDirection::CommonPayer | CommonDirection::AnyDirection
                )
            {
                let entry = by_cp
                    .entry(s.clone())
                    .or_default()
                    .entry(d.clone())
                    .or_default();
                entry.0 += tx.amount_cents;
                entry.1 += 1;
                entry.2.push(tx.event_id.clone());
            }
        }

        let min_hits = if self.common_require_all {
            subjects.len()
        } else {
            2.min(subjects.len())
        };

        let mut rows = Vec::new();
        for (cp_id, subj_map) in by_cp {
            let hit_count = subj_map.len();
            if hit_count < min_hits {
                continue;
            }
            let info = self.resolved_node_info(&cp_id);
            let mut subject_amounts = Vec::new();
            let mut total_cents = 0i64;
            let mut total_count = 0usize;
            let mut related_event_ids = Vec::new();
            for s in &subjects {
                let (amt, cnt, evs) = subj_map.get(s).cloned().unwrap_or_default();
                subject_amounts.push((s.clone(), amt, cnt));
                total_cents += amt;
                total_count += cnt;
                related_event_ids.extend(evs);
            }
            let dedup_key = format!("common:{cp_id}");
            rows.push(CommonMatrixRow {
                counterparty_id: cp_id,
                counterparty_label: info.display_name,
                identity_status: info.identity_status,
                ledger_coverage: info.ledger_coverage,
                subject_amounts,
                hit_subject_count: hit_count,
                total_cents,
                total_count,
                related_event_ids,
                added_to_followup: self.followup_dedup_keys.contains(&dedup_key),
            });
        }
        rows.sort_by(|a, b| {
            b.hit_subject_count
                .cmp(&a.hit_subject_count)
                .then_with(|| b.total_cents.cmp(&a.total_cents))
        });
        rows
    }

    /// 计算「往来排行」（双向分列、明确分母与账簿范围，缺本方账簿显示不可计算）
    pub fn compute_ranking(&self) -> Vec<RankingRow> {
        let mut stats: BTreeMap<
            String,
            (i64, usize, i64, usize, String, String, BTreeSet<String>),
        > = BTreeMap::new();

        for tx in self.txs.iter().filter(|t| !t.is_noise) {
            let s = self.canonical_node_id(&tx.src_id);
            let d = self.canonical_node_id(&tx.dst_id);
            let m = tx.month_key().to_owned();

            let es = stats.entry(s).or_insert_with(|| {
                (
                    0,
                    0,
                    0,
                    0,
                    tx.date.clone(),
                    tx.date.clone(),
                    BTreeSet::new(),
                )
            });
            es.2 += tx.amount_cents;
            es.3 += 1;
            if tx.date < es.4 {
                es.4 = tx.date.clone();
            }
            if tx.date > es.5 {
                es.5 = tx.date.clone();
            }
            es.6.insert(m.clone());

            let ed = stats.entry(d).or_insert_with(|| {
                (
                    0,
                    0,
                    0,
                    0,
                    tx.date.clone(),
                    tx.date.clone(),
                    BTreeSet::new(),
                )
            });
            ed.0 += tx.amount_cents;
            ed.1 += 1;
            if tx.date < ed.4 {
                ed.4 = tx.date.clone();
            }
            if tx.date > ed.5 {
                ed.5 = tx.date.clone();
            }
            ed.6.insert(m);
        }

        let mut rows: Vec<RankingRow> = stats
            .into_iter()
            .map(
                |(id, (in_c, in_n, out_c, out_n, first_d, last_d, months))| {
                    let info = self.resolved_node_info(&id);
                    let concentration_text = if !info.ledger_coverage.has_own_ledger() {
                        "不可计算（缺本方账簿）".into()
                    } else if out_c == 0 {
                        "不可计算（本期支出为0）".into()
                    } else {
                        // 计算该主体最大单一去向占自身总支出的比例（分母为该主体项目全量支出，绝非画布可见额）
                        let mut by_dst: BTreeMap<String, i64> = BTreeMap::new();
                        for tx in self.txs.iter().filter(|t| !t.is_noise) {
                            if self.canonical_node_id(&tx.src_id) == id {
                                *by_dst
                                    .entry(self.canonical_node_id(&tx.dst_id))
                                    .or_default() += tx.amount_cents;
                            }
                        }
                        let max_dst = by_dst.values().copied().max().unwrap_or(0);
                        let pct = (max_dst as f64 / out_c as f64) * 100.0;
                        format!("{pct:.1}%（分母:本方全量支出 CNY）")
                    };
                    RankingRow {
                        entity_id: id,
                        entity_label: info.display_name,
                        identity_status: info.identity_status,
                        ledger_coverage: info.ledger_coverage,
                        in_cents: in_c,
                        in_count: in_n,
                        out_cents: out_c,
                        out_count: out_n,
                        total_cents: in_c + out_c,
                        total_count: in_n + out_n,
                        first_date: first_d,
                        last_date: last_d,
                        active_months: months.len(),
                        concentration_text,
                    }
                },
            )
            .collect();

        rows.sort_by(|a, b| match self.rank_sort_by {
            RankSortBy::TotalAmount => b.total_cents.cmp(&a.total_cents),
            RankSortBy::OutAmount => b.out_cents.cmp(&a.out_cents),
            RankSortBy::InAmount => b.in_cents.cmp(&a.in_cents),
            RankSortBy::TxCount => b.total_count.cmp(&a.total_count),
            RankSortBy::ActiveMonths => b
                .active_months
                .cmp(&a.active_months)
                .then_with(|| b.total_cents.cmp(&a.total_cents)),
        });
        rows
    }

    /// 获取当前表格应展示的行
    pub fn visible_table_txs(&self) -> Vec<&SyntheticTx> {
        match self.table_tab {
            TableTab::FullLedger | TableTab::RawEvidence | TableTab::PrincipalUsageP5 => {
                self.txs.iter().collect()
            }
            TableTab::TaskHits => self
                .txs
                .iter()
                .filter(|t| !t.is_noise && t.in_tracing_task)
                .collect(),
            TableTab::Pairwise => match &self.selected {
                SelectedTarget::Edge(s, d) => self
                    .txs
                    .iter()
                    .filter(|t| {
                        !t.is_noise
                            && self.canonical_node_id(&t.src_id) == *s
                            && self.canonical_node_id(&t.dst_id) == *d
                    })
                    .collect(),
                SelectedTarget::Node(n) => self
                    .txs
                    .iter()
                    .filter(|t| {
                        !t.is_noise
                            && (self.canonical_node_id(&t.src_id) == *n
                                || self.canonical_node_id(&t.dst_id) == *n)
                    })
                    .collect(),
                SelectedTarget::Tx(eid) => {
                    if let Some(target) = self.txs.iter().find(|t| t.event_id == *eid) {
                        let s = self.canonical_node_id(&target.src_id);
                        let d = self.canonical_node_id(&target.dst_id);
                        self.txs
                            .iter()
                            .filter(|t| {
                                !t.is_noise
                                    && ((self.canonical_node_id(&t.src_id) == s
                                        && self.canonical_node_id(&t.dst_id) == d)
                                        || (self.canonical_node_id(&t.src_id) == d
                                            && self.canonical_node_id(&t.dst_id) == s))
                            })
                            .collect()
                    } else {
                        self.txs.iter().filter(|t| !t.is_noise).collect()
                    }
                }
                SelectedTarget::None => self.txs.iter().filter(|t| !t.is_noise).collect(),
            },
        }
    }

    /// 从共同对手矩阵加入补查清单（自动按对象去重，不重复生成待办）
    pub fn add_common_counterparty_to_followup(&mut self, cp_id: &str) -> bool {
        let key = format!("common:{cp_id}");
        if !self.followup_dedup_keys.insert(key.clone()) {
            return false;
        }
        let info = self.resolved_node_info(cp_id);
        let matrix = self.compute_common_counterparties();
        let row_opt = matrix.into_iter().find(|r| r.counterparty_id == cp_id);
        let (amt_str, cnt, hits, evs) = match row_opt {
            Some(r) => (
                format_yuan(r.total_cents),
                r.total_count,
                r.hit_subject_count,
                r.related_event_ids,
            ),
            None => ("0.00".into(), 0, 0, Vec::new()),
        };

        let next_rec = format!("REC-{:03}", self.records.len() + 1);
        self.records.insert(
            0,
            AuditRecord {
                id: next_rec,
                timestamp: "2025-06-10 10:12".into(),
                scope_tag: "项目 · 共同对手补查".into(),
                kind: AuditRecordKind::ManualJudgment,
                category: if info.identity_status.is_verified() {
                    SuggestionCategory::FetchAccountLedger
                } else {
                    SuggestionCategory::VerifyIdentity
                },
                target_node_id: cp_id.to_owned(),
                target_edge: Some(("A".into(), cp_id.to_owned())),
                related_event_ids: evs.clone(),
                title: format!(
                    "已加入补查清单：{}（{}方 {}笔 {}元）",
                    info.display_name, hits, cnt, amt_str
                ),
                body: format!(
                    "来源：共同对手矩阵人工采纳。\n身份状态：{} | 流水覆盖：{}。\n说明：关联多方本身不证明违规，仅加入本地补查清单，不自动调取外部资料。",
                    info.identity_status.label(),
                    info.ledger_coverage.label()
                ),
                status: "已采纳（待补查）".into(),
                suspended_reason: None,
            },
        );
        self.right_drawer_open = true;
        self.right_drawer_tab = 1;
        true
    }

    /// 针对某条记录执行人工处置（采纳/暂缓/排除），追加新意见并保留前次意见
    pub fn act_on_record(&mut self, record_id: &str, verdict: &str) {
        let Some(orig) = self.records.iter().find(|r| r.id == record_id).cloned() else {
            return;
        };
        let next_id = format!("REC-{:03}", self.records.len() + 1);
        self.records.insert(
            0,
            AuditRecord {
                id: next_id,
                timestamp: "2025-06-10 10:18".into(),
                scope_tag: orig.scope_tag.clone(),
                kind: AuditRecordKind::ManualJudgment,
                category: orig.category,
                target_node_id: orig.target_node_id.clone(),
                target_edge: orig.target_edge.clone(),
                related_event_ids: orig.related_event_ids.clone(),
                title: format!("人工处置[{verdict}]：{}", orig.title),
                body: format!(
                    "承接前次记录 {}（前次状态：{}，已完整保留不覆盖）。本次意见：{verdict}。",
                    orig.id, orig.status
                ),
                status: verdict.to_owned(),
                suspended_reason: None,
            },
        );
        if let Some(s) = self
            .suggestions
            .iter_mut()
            .find(|s| s.target_node_id == orig.target_node_id)
        {
            if verdict.contains("排除") {
                s.pending = false;
            }
        }
    }

    /// 定位到完整流水上下文（临时退出视图筛选并保留返回原画布现场）
    pub fn locate_in_full_ledger(&mut self, event_id: &str, origin_label: &str) {
        if self.context_return.is_none() {
            self.context_return = Some(ContextReturnSnapshot {
                prev_table_tab: self.table_tab,
                prev_layout_mode: self.split_mode,
                prev_selected: self.selected.clone(),
                prev_interaction_view: self.interaction_view,
                label: origin_label.to_owned(),
            });
        }
        self.nav_page = NavPage::Analysis;
        self.table_tab = TableTab::FullLedger;
        self.selected = SelectedTarget::Tx(event_id.to_owned());
        if let Some(idx) = self.txs.iter().position(|t| t.event_id == event_id) {
            self.table_scroll_y = ((idx.saturating_sub(1)) as f32) * 30.0;
        }
    }

    /// 从「完整流水前后文」返回原画布与原筛选现场
    pub fn return_from_full_ledger_context(&mut self) -> bool {
        let Some(ret) = self.context_return.take() else {
            return false;
        };
        self.table_tab = ret.prev_table_tab;
        self.split_mode = ret.prev_layout_mode;
        self.selected = ret.prev_selected;
        self.interaction_view = ret.prev_interaction_view;
        true
    }

    /// 生成当前右侧「详情」的结构化文本（始终明确分离「身份状态」「流水覆盖」与「P5未计算标注」）
    pub fn format_current_detail(&self) -> (String, String, String, String, String) {
        if self.detail_pinned {
            return (
                format!("📌 [已固定] {}", self.pinned_detail_title),
                "固定详情（切选其他对象不覆盖）".into(),
                "点击「取消固定」恢复联动".into(),
                self.pinned_detail_body.clone(),
                String::new(),
            );
        }

        match &self.selected {
            SelectedTarget::Node(node_id) => {
                let info = self.resolved_node_info(node_id);
                let mut in_sum = 0i64;
                let mut in_cnt = 0usize;
                let mut out_sum = 0i64;
                let mut out_cnt = 0usize;
                let mut lines = Vec::new();
                for tx in self.txs.iter().filter(|t| !t.is_noise) {
                    let s = self.canonical_node_id(&tx.src_id);
                    let d = self.canonical_node_id(&tx.dst_id);
                    if d == *node_id {
                        in_sum += tx.amount_cents;
                        in_cnt += 1;
                        lines.push(format!(
                            "  [收] {} | {} → {} | {}元 | {}",
                            tx.timestamp_display(),
                            s,
                            d,
                            format_yuan(tx.amount_cents),
                            tx.source_ref
                        ));
                    } else if s == *node_id {
                        out_sum += tx.amount_cents;
                        out_cnt += 1;
                        lines.push(format!(
                            "  [付] {} | {} → {} | {}元 | {}",
                            tx.timestamp_display(),
                            s,
                            d,
                            format_yuan(tx.amount_cents),
                            tx.source_ref
                        ));
                    }
                }
                let body = format!(
                    "账户/卡号：{}\n开户行：{}\n证件脱敏：{}\n核实依据：{}\n流水期间：{}\n\n\
                     项目全量汇总（按事件去重，CNY）：\n\
                     · 累计收入：{} 笔  {} 元\n\
                     · 累计支出：{} 笔  {} 元\n\
                     · 财政可归属区间：待后续核算\n\n\
                     关联交易明细（{} 条）：\n{}",
                    info.account_no,
                    info.bank_name,
                    info.id_masked,
                    info.identity_basis,
                    info.ledger_period,
                    in_cnt,
                    format_yuan(in_sum),
                    out_cnt,
                    format_yuan(out_sum),
                    lines.len(),
                    lines.join("\n")
                );
                (
                    info.display_name,
                    info.identity_status.label().into(),
                    info.ledger_coverage.label().into(),
                    body,
                    node_id.clone(),
                )
            }
            SelectedTarget::Edge(src, dst) => {
                let mut total = 0i64;
                let mut matched: Vec<&SyntheticTx> = Vec::new();
                for tx in self.txs.iter().filter(|t| !t.is_noise) {
                    if self.canonical_node_id(&tx.src_id) == *src
                        && self.canonical_node_id(&tx.dst_id) == *dst
                    {
                        total += tx.amount_cents;
                        matched.push(tx);
                    }
                }
                let dst_info = self.resolved_node_info(dst);
                let expanded = self.expanded_edges.contains(&(src.clone(), dst.clone()));
                let mut detail_lines = Vec::new();
                for tx in &matched {
                    detail_lines.push(format!(
                        "• {}  {} 元（{}方证据 · {}）\n   摘要：{} | 来源：{}",
                        tx.timestamp_display(),
                        format_yuan(tx.amount_cents),
                        tx.evidence_count,
                        tx.src_card_tag,
                        tx.summary,
                        tx.source_ref
                    ));
                    for raw in &tx.raw_lines {
                        detail_lines.push(format!("     原行：{raw}"));
                    }
                }
                let body = format!(
                    "有向汇总边：{} → {}（单币种 CNY，反向另画不净额抵消）\n\
                     汇总金额：{} 元  |  有效笔数：{} 笔  |  展开状态：{}\n\
                     收款端身份：{}（{}）\n\
                     收款端流水：{}\n\
                     财政可归属区间：待后续核算\n\n\
                     按笔证据行（展开与收起不重复计数）：\n{}",
                    src,
                    dst,
                    format_yuan(total),
                    matched.len(),
                    if expanded {
                        "已按笔展开独立箭头"
                    } else {
                        "汇总展示（可点「按笔展开」）"
                    },
                    dst_info.identity_status.label(),
                    dst_info.id_masked,
                    dst_info.ledger_coverage.label(),
                    detail_lines.join("\n")
                );
                (
                    format!(
                        "汇总边 {} → {}（{}元 · {}笔）",
                        src,
                        dst,
                        format_yuan(total),
                        matched.len()
                    ),
                    dst_info.identity_status.label().into(),
                    dst_info.ledger_coverage.label().into(),
                    body,
                    dst.clone(),
                )
            }
            SelectedTarget::Tx(eid) => {
                if let Some(tx) = self.txs.iter().find(|t| t.event_id == *eid) {
                    let dst_info = self.resolved_node_info(&self.canonical_node_id(&tx.dst_id));
                    let body = format!(
                        "交易时间：{}\n\
                         付款方：{}（{}） → 收款方：{}\n\
                         发生额：{} 元（{}）  |  证据：{} 方原行\n\
                         来源定位：{}\n\
                         摘要：{}\n\
                         财政可归属区间：待后续核算\n\n\
                         原始证据行：\n  {}",
                        tx.timestamp_display(),
                        tx.src_id,
                        tx.src_card_tag,
                        dst_info.display_name,
                        format_yuan(tx.amount_cents),
                        tx.currency,
                        tx.evidence_count,
                        tx.source_ref,
                        tx.summary,
                        tx.raw_lines.join("\n  ")
                    );
                    (
                        format!(
                            "{} → {} · {} 元",
                            tx.src_id,
                            dst_info.display_name,
                            format_yuan(tx.amount_cents)
                        ),
                        dst_info.identity_status.label().into(),
                        dst_info.ledger_coverage.label().into(),
                        body,
                        self.canonical_node_id(&tx.dst_id),
                    )
                } else {
                    self.format_overview_detail()
                }
            }
            SelectedTarget::None => self.format_overview_detail(),
        }
    }

    fn format_overview_detail(&self) -> (String, String, String, String, String) {
        let (_, hidden) = self.visible_nodes_default_scope();
        let body = format!(
            "当前项目：{}\n\
             显示口径：{} · {}\n\
             默认收起外部对手：{} 个\n{}\n\
             自动降噪：已将 2 笔结息/手续费（42.43 元）移出关系布局，全量统计与原流水不变。\n\n\
             点选画布节点、金额连线或下方流水行，即可联动核对双方原行与身份/流水状态。",
            self.project_name,
            if self.principal_view {
                "主体视图（仅折叠已核主体）"
            } else {
                "账户视图（按完整账号分列）"
            },
            match self.external_scope {
                ExternalScope::PlanCDefault => "重点外部（≥2方）",
                ExternalScope::AllExternal => "全部外部对手",
                ExternalScope::OwnLedgerOnly => "仅已取流水主体",
            },
            hidden.len(),
            if hidden.is_empty() {
                "  无隐藏外部对手".into()
            } else {
                hidden
                    .iter()
                    .map(|h| format!("  · {h}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        );
        (
            "项目分析概览（模拟数据）".into(),
            "身份状态与流水覆盖分列".into(),
            "可归属区间：待后续核算".into(),
            body,
            "K1".into(),
        )
    }

    /// 过滤右侧「穿透审计记录」（支持按当前范围或当前选中对象筛选，切节点绝不丢记录）
    pub fn visible_records(&self) -> Vec<&AuditRecord> {
        if !self.record_filter_selected_only {
            return self.records.iter().collect();
        }
        let target_node = match &self.selected {
            SelectedTarget::Node(n) => Some(n.as_str()),
            SelectedTarget::Edge(_, d) => Some(d.as_str()),
            SelectedTarget::Tx(eid) => self
                .txs
                .iter()
                .find(|t| t.event_id == *eid)
                .map(|t| t.dst_id.as_str()),
            SelectedTarget::None => None,
        };
        let Some(t) = target_node else {
            return self.records.iter().collect();
        };
        self.records
            .iter()
            .filter(|r| {
                r.target_node_id == t
                    || (t == "P_ZHANG" && (r.target_node_id == "K1" || r.target_node_id == "K2"))
                    || (r.target_node_id == "P_ZHANG" && (t == "K1" || t == "K2"))
            })
            .collect()
    }
}

fn build_initial_entities() -> Vec<AccountEntity> {
    vec![
        AccountEntity {
            id: "F".into(),
            display_name: "区财政专户".into(),
            account_no: "6200010000000001".into(),
            bank_name: "国库集中支付行".into(),
            cards: vec!["6200010000000001".into()],
            identity_status: IdentityStatus::VerifiedOrg,
            verified_principal_id: Some("P_FIN".into()),
            verified_principal_name: Some("某区财政局".into()),
            id_masked: "1133**********0001".into(),
            identity_basis: "财政专户批复文件与机构信用码核验一致".into(),
            ledger_coverage: LedgerCoverage::CompleteOwnLedger,
            ledger_period: "2025-05-01 ~ 2025-06-30".into(),
            is_own_subject: true,
        },
        AccountEntity {
            id: "A".into(),
            display_name: "宏远联合社(A)".into(),
            account_no: "6200020000000002".into(),
            bank_name: "农商银行城关支行".into(),
            cards: vec!["6228000000001001".into(), "6228000000001002".into()],
            identity_status: IdentityStatus::VerifiedOrg,
            verified_principal_id: Some("P_A".into()),
            verified_principal_name: Some("宏远农业联合社".into()),
            id_masked: "9133**********881X".into(),
            identity_basis: "营业执照与银行开户资料核验一致，名下 A-卡1 / A-卡2 均已人工确认"
                .into(),
            ledger_coverage: LedgerCoverage::CompleteOwnLedger,
            ledger_period: "2025-05-01 ~ 2025-06-30（2卡完整）".into(),
            is_own_subject: true,
        },
        AccountEntity {
            id: "B".into(),
            display_name: "城建工程公司(B)".into(),
            account_no: "6200030000000003".into(),
            bank_name: "建设银行开发区支行".into(),
            cards: vec!["6227000000002001".into()],
            identity_status: IdentityStatus::VerifiedOrg,
            verified_principal_id: Some("P_B".into()),
            verified_principal_name: Some("城建工程有限公司".into()),
            id_masked: "9133**********992K".into(),
            identity_basis: "工商档案与开户许可证核验一致".into(),
            ledger_coverage: LedgerCoverage::CompleteOwnLedger,
            ledger_period: "2025-05-01 ~ 2025-06-30".into(),
            is_own_subject: true,
        },
        AccountEntity {
            id: "K1".into(),
            display_name: "张某·卡甲".into(),
            account_no: "6222021900008801".into(),
            bank_name: "工商银行高新支行（对手行记录）".into(),
            cards: vec!["6222021900008801".into()],
            identity_status: IdentityStatus::UnverifiedCounterparty,
            verified_principal_id: None,
            verified_principal_name: None,
            id_masked: "未取得证件".into(),
            identity_basis: "仅有付款方 A、B 流水记录的收款户名与卡号，未核实持有人身份".into(),
            ledger_coverage: LedgerCoverage::MissingLedger,
            ledger_period: "缺失（待补查）".into(),
            is_own_subject: false,
        },
        AccountEntity {
            id: "K2".into(),
            display_name: "张某·卡乙".into(),
            account_no: "6228481900009902".into(),
            bank_name: "农业银行城东支行（对手行记录）".into(),
            cards: vec!["6228481900009902".into()],
            identity_status: IdentityStatus::UnverifiedCounterparty,
            verified_principal_id: None,
            verified_principal_name: None,
            id_masked: "未取得证件".into(),
            identity_basis: "仅与张某·卡甲同名、卡号不同，未取得证件前严禁自动归并".into(),
            ledger_coverage: LedgerCoverage::MissingLedger,
            ledger_period: "缺失（待补查）".into(),
            is_own_subject: false,
        },
        AccountEntity {
            id: "C".into(),
            display_name: "绿源建材商行(C)".into(),
            account_no: "6200040000000004".into(),
            bank_name: "交通银行城西支行（对手行记录）".into(),
            cards: vec!["6200040000000004".into()],
            identity_status: IdentityStatus::UnverifiedCounterparty,
            verified_principal_id: None,
            verified_principal_name: None,
            id_masked: "未取得证件".into(),
            identity_basis: "仅由 A、B 付款记录观测到，尚未取得 C 开户及工商核实资料".into(),
            ledger_coverage: LedgerCoverage::MissingLedger,
            ledger_period: "缺失（待补查）".into(),
            is_own_subject: false,
        },
    ]
}

fn build_initial_txs() -> Vec<SyntheticTx> {
    vec![
        SyntheticTx {
            event_id: "EV-001".into(),
            date: "2025-05-01".into(),
            time_opt: Some("08:30:00".into()),
            src_id: "F".into(),
            src_card_tag: "专户主账".into(),
            dst_id: "A".into(),
            amount_cents: 100_000_000,
            currency: "CNY".into(),
            direction_label: "收/付双核".into(),
            evidence_count: 2,
            source_ref: "F.xlsx!第2行 · A.xlsx!第2行".into(),
            summary: "2025年涉农补贴首笔财政拨付（任务锚点）".into(),
            in_tracing_task: true,
            is_noise: false,
            noise_reason: String::new(),
            raw_lines: vec![
                "F 流水!2 | 2025-05-01 08:30:00 | 付 1,000,000.00 | 对方:宏远联合社(A)".into(),
                "A 流水!2 | 2025-05-01 08:30:00 | 收 1,000,000.00 | 对方:区财政专户(F)".into(),
            ],
        },
        SyntheticTx {
            event_id: "EV-002".into(),
            date: "2025-05-03".into(),
            time_opt: Some("10:00:00".into()),
            src_id: "F".into(),
            src_card_tag: "专户主账".into(),
            dst_id: "B".into(),
            amount_cents: 80_000_000,
            currency: "CNY".into(),
            direction_label: "收/付双核".into(),
            evidence_count: 2,
            source_ref: "F.xlsx!第3行 · B.xlsx!第2行".into(),
            summary: "基础设施专项预拨款".into(),
            in_tracing_task: false,
            is_noise: false,
            noise_reason: String::new(),
            raw_lines: vec![
                "F 流水!3 | 2025-05-03 10:00:00 | 付 800,000.00 | 对方:城建工程公司(B)".into(),
                "B 流水!2 | 2025-05-03 10:00:00 | 收 800,000.00 | 对方:区财政专户(F)".into(),
            ],
        },
        SyntheticTx {
            event_id: "EV-003".into(),
            date: "2025-05-06".into(),
            time_opt: Some("09:12:00".into()),
            src_id: "A".into(),
            src_card_tag: "A-卡1(…1001)".into(),
            dst_id: "K1".into(),
            amount_cents: 10_000_000,
            currency: "CNY".into(),
            direction_label: "付(单方)".into(),
            evidence_count: 1,
            source_ref: "A.xlsx!第3行（原表 农商行明细 第11行）".into(),
            summary: "劳务分包结算款(一)".into(),
            in_tracing_task: true,
            is_noise: false,
            noise_reason: String::new(),
            raw_lines: vec![
                "A 流水!3 | 2025-05-06 09:12:00 | A-卡1 付 100,000.00 | 对方:张某 6222021900008801"
                    .into(),
            ],
        },
        SyntheticTx {
            event_id: "EV-004".into(),
            date: "2025-05-12".into(),
            time_opt: Some("14:35:00".into()),
            src_id: "A".into(),
            src_card_tag: "A-卡2(…1002)".into(),
            dst_id: "K1".into(),
            amount_cents: 20_000_000,
            currency: "CNY".into(),
            direction_label: "付(单方)".into(),
            evidence_count: 1,
            source_ref: "A.xlsx!第4行（原表 农商行明细 第18行）".into(),
            summary: "劳务分包结算款(二)".into(),
            in_tracing_task: true,
            is_noise: false,
            noise_reason: String::new(),
            raw_lines: vec![
                "A 流水!4 | 2025-05-12 14:35:00 | A-卡2 付 200,000.00 | 对方:张某 6222021900008801"
                    .into(),
            ],
        },
        SyntheticTx {
            event_id: "EV-005".into(),
            date: "2025-05-18".into(),
            time_opt: None, // 保留日期精度，严禁补 00:00:00
            src_id: "A".into(),
            src_card_tag: "A-卡1(…1001)".into(),
            dst_id: "K2".into(),
            amount_cents: 50_000_000,
            currency: "CNY".into(),
            direction_label: "付(单方)".into(),
            evidence_count: 1,
            source_ref: "A.xlsx!第5行（缺时分秒·保留日期精度）".into(),
            summary: "农机设备租赁结算（同名不同卡）".into(),
            in_tracing_task: true,
            is_noise: false,
            noise_reason: String::new(),
            raw_lines: vec![
                "A 流水!5 | 2025-05-18(缺时) | A-卡1 付 500,000.00 | 对方:张某 6228481900009902"
                    .into(),
            ],
        },
        SyntheticTx {
            event_id: "EV-006".into(),
            date: "2025-05-20".into(),
            time_opt: Some("11:08:30".into()),
            src_id: "B".into(),
            src_card_tag: "B-主账".into(),
            dst_id: "K1".into(),
            amount_cents: 40_000_000,
            currency: "CNY".into(),
            direction_label: "付(单方)".into(),
            evidence_count: 1,
            source_ref: "B.xlsx!第3行（原表 建行明细 第9行）".into(),
            summary: "现场材料协调服务费".into(),
            in_tracing_task: false,
            is_noise: false,
            noise_reason: String::new(),
            raw_lines: vec![
                "B 流水!3 | 2025-05-20 11:08:30 | B 付 400,000.00 | 对方:张某 6222021900008801"
                    .into(),
            ],
        },
        SyntheticTx {
            event_id: "EV-007".into(),
            date: "2025-06-02".into(),
            time_opt: Some("10:00:00".into()),
            src_id: "A".into(),
            src_card_tag: "A-卡1(…1001)".into(),
            dst_id: "B".into(),
            amount_cents: 60_000_000,
            currency: "CNY".into(),
            direction_label: "收/付双核".into(),
            evidence_count: 2,
            source_ref: "A.xlsx!第6行 · B.xlsx!第4行".into(),
            summary: "工程协作进度款(一)（两笔合计70万）".into(),
            in_tracing_task: true,
            is_noise: false,
            noise_reason: String::new(),
            raw_lines: vec![
                "A 流水!6 | 2025-06-02 10:00:00 | 付 600,000.00 | 对方:城建工程公司(B)".into(),
                "B 流水!4 | 2025-06-02 10:00:00 | 收 600,000.00 | 对方:宏远联合社(A)".into(),
            ],
        },
        SyntheticTx {
            event_id: "EV-008".into(),
            date: "2025-06-04".into(),
            time_opt: Some("10:00:00".into()),
            src_id: "A".into(),
            src_card_tag: "A-卡2(…1002)".into(),
            dst_id: "B".into(),
            amount_cents: 10_000_000,
            currency: "CNY".into(),
            direction_label: "收/付双核".into(),
            evidence_count: 2,
            source_ref: "A.xlsx!第8行 · B.xlsx!第5行".into(),
            summary: "工程协作进度款(二)（双方证据共4行）".into(),
            in_tracing_task: true,
            is_noise: false,
            noise_reason: String::new(),
            raw_lines: vec![
                "A 流水!8 | 2025-06-04 10:00:00 | 付 100,000.00 | 对方:城建工程公司(B)".into(),
                "B 流水!5 | 2025-06-04 10:00:00 | 收 100,000.00 | 对方:宏远联合社(A)".into(),
            ],
        },
        SyntheticTx {
            event_id: "EV-009".into(),
            date: "2025-06-03".into(),
            time_opt: Some("16:15:00".into()),
            src_id: "A".into(),
            src_card_tag: "A-卡1(…1001)".into(),
            dst_id: "C".into(),
            amount_cents: 30_000_000,
            currency: "CNY".into(),
            direction_label: "付(单方)".into(),
            evidence_count: 1,
            source_ref: "A.xlsx!第7行".into(),
            summary: "农资及配套建材采购款".into(),
            in_tracing_task: true,
            is_noise: false,
            noise_reason: String::new(),
            raw_lines: vec![
                "A 流水!7 | 2025-06-03 16:15:00 | 付 300,000.00 | 对方:绿源建材商行(C)".into(),
            ],
        },
        SyntheticTx {
            event_id: "EV-010".into(),
            date: "2025-06-05".into(),
            time_opt: Some("15:20:00".into()),
            src_id: "B".into(),
            src_card_tag: "B-主账".into(),
            dst_id: "C".into(),
            amount_cents: 65_000_000,
            currency: "CNY".into(),
            direction_label: "付(单方)".into(),
            evidence_count: 1,
            source_ref: "B.xlsx!第6行".into(),
            summary: "主体工程建材采购结算".into(),
            in_tracing_task: true,
            is_noise: false,
            noise_reason: String::new(),
            raw_lines: vec![
                "B 流水!6 | 2025-06-05 15:20:00 | 付 650,000.00 | 对方:绿源建材商行(C)".into(),
            ],
        },
        SyntheticTx {
            event_id: "EV-011".into(),
            date: "2025-06-08".into(),
            time_opt: Some("09:40:00".into()),
            src_id: "B".into(),
            src_card_tag: "B-主账".into(),
            dst_id: "A".into(),
            amount_cents: 5_000_000,
            currency: "CNY".into(),
            direction_label: "收/付双核".into(),
            evidence_count: 2,
            source_ref: "B.xlsx!第7行 · A.xlsx!第9行".into(),
            summary: "履约保证金退回（反向单画，绝不净额抵消）".into(),
            in_tracing_task: false,
            is_noise: false,
            noise_reason: String::new(),
            raw_lines: vec![
                "B 流水!7 | 2025-06-08 09:40:00 | 付 50,000.00 | 对方:宏远联合社(A)".into(),
                "A 流水!9 | 2025-06-08 09:40:00 | 收 50,000.00 | 对方:城建工程公司(B)".into(),
            ],
        },
        SyntheticTx {
            event_id: "EV-N01".into(),
            date: "2025-06-21".into(),
            time_opt: Some("00:02:11".into()),
            src_id: "A".into(),
            src_card_tag: "无卡(账户级)".into(),
            dst_id: "A".into(),
            amount_cents: 2_743,
            currency: "CNY".into(),
            direction_label: "结息(降噪)".into(),
            evidence_count: 1,
            source_ref: "A.xlsx!第10行（空卡号结息）".into(),
            summary: "季度活期结息（默认退出关系布局，不改全量统计）".into(),
            in_tracing_task: false,
            is_noise: true,
            noise_reason: "银行结息默认降噪退出关系布局".into(),
            raw_lines: vec![
                "A 流水!10 | 2025-06-21 00:02:11 | 空卡号 收 27.43 | 摘要:季度结息".into(),
            ],
        },
        SyntheticTx {
            event_id: "EV-N02".into(),
            date: "2025-06-22".into(),
            time_opt: Some("10:01:05".into()),
            src_id: "B".into(),
            src_card_tag: "B-主账".into(),
            dst_id: "B".into(),
            amount_cents: 1_500,
            currency: "CNY".into(),
            direction_label: "手续费(降噪)".into(),
            evidence_count: 1,
            source_ref: "B.xlsx!第8行".into(),
            summary: "跨行网银汇划手续费（默认退出关系布局）".into(),
            in_tracing_task: false,
            is_noise: true,
            noise_reason: "银行手续费默认降噪退出关系布局".into(),
            raw_lines: vec!["B 流水!8 | 2025-06-22 10:01:05 | 付 15.00 | 摘要:网银手续费".into()],
        },
    ]
}
