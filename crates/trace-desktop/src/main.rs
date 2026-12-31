mod probe;
mod window_backend;
mod worker;

use slint::{Image, Model, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    path::{Path, PathBuf},
    rc::Rc,
};
use trace_core::{layout, project, total, yuan, Event, ReviewKind};
use trace_store::Res;
use worker::{Command, Request, Response, ResponseBody, ResponseGuard, Snapshot, WorkerHandle};

const CANVAS_W: i32 = 1112;
const CANVAS_H: i32 = 258;

slint::slint! {
import { Button, LineEdit, TextEdit } from "std-widgets.slint";
export struct Mark { px: int, py: int, label: string, hint: string, node: bool, caption: string }
export component Desk inherits Window {
 title: "审钱钱 (shenqianqian) · 财政资金追踪 · 引导导入与质量复核";
 width: 1160px; height: 780px; background:#f2f5f8;
 in property <image> links;
 in property <[Mark]> marks;
 in property <string> stats;
 in property <string> mode-label: "内存演示（关闭清空）";
 in property <string> detail-title: "证据、导入预检与多候选复核 · 点击金额查看原行，支持 Ctrl+A / Ctrl+C 复制";
 in property <string> cand-label: "候选 0/0";
 in property <string> sheet-label: "表 0/0";
 in property <bool> preview-ready: false;
 in property <bool> mapping-ready: false;
 in property <bool> mapping-reverse: false;
 in property <bool> cand-ready: false;
 in property <bool> can-undo: false;
 in property <bool> has-batch: false;
 in property <bool> delete-armed: false;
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
 callback action(string);
 callback drain-responses();

 Rectangle {x:0px; y:0px; width:100%; height:56px; background:#16364f;
 Text {x:24px; y:11px; color:white; text:"审钱钱"; font-size:23px; font-weight:700;}
 Text {x:112px; y:17px; color:#93d4ce; text:root.mode-label; font-size:13px;}
 Text {x:510px; y:17px; color:white; text:root.stats; font-size:14px;}
 }

 // 第 1 行：持久加密工作库（新建 / 解锁 / 切回内存演示），口令严格遮蔽
 HorizontalLayout {x:24px; y:62px; width:1112px; height:30px; spacing:8px;
 LineEdit {text <=> root.db-path; placeholder-text:"加密工作库路径（如 ~/shenqianqian-work/test.db）"; horizontal-stretch:2;}
 LineEdit {text <=> root.db-key; input-type: InputType.password; placeholder-text:"库口令（遮蔽输入，错误口令不覆盖文件）"; horizontal-stretch:1;}
 Button {text:"新建加密库"; enabled:!root.busy; clicked=>{root.action("db_create");}}
 Button {text:"解锁加密库"; enabled:!root.busy; clicked=>{root.action("db_unlock");}}
 Button {text:"内存演示"; enabled:!root.busy; clicked=>{root.action("db_demo");}}
 }

 // 第 2 行：标准表 / 银行原始表（XLSX / XLS / CSV）导入前预检 / 确认 / 取消
 HorizontalLayout {x:24px; y:98px; width:1112px; height:30px; spacing:8px;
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
 HorizontalLayout {x:24px; y:134px; width:1112px; height:30px; spacing:5px;
 Button {text:"切表"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_next_sheet");}}
 Text {text:root.sheet-label; vertical-alignment:center; color:#224861; font-size:12px; width:50px;}
 LineEdit {text <=> root.map-owner; enabled:root.mapping-ready; placeholder-text:"主账号/卡号"; horizontal-stretch:2;}
 LineEdit {text <=> root.map-owner-name; enabled:root.mapping-ready; placeholder-text:"本方户名"; horizontal-stretch:1;}
 LineEdit {text <=> root.map-owner-cards; enabled:root.mapping-ready; placeholder-text:"关联卡号(逗号分隔)"; horizontal-stretch:2;}
 LineEdit {text <=> root.map-overrides; enabled:root.mapping-ready; placeholder-text:"列微调(如 dir=14)"; horizontal-stretch:1;}
 Button {text: root.mapping-reverse ? "倒序:开" : "倒序:关"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_toggle_rev");}}
 Button {text:"刷新"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_refresh");}}
 Button {text:"按映射预检"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_confirm");}}
 Button {text:"存标准表"; enabled:!root.busy && root.mapping-ready; clicked=>{root.action("map_export");}}
 }

 // 第 4 行：P2 多候选并列复核（任选候选、填复核理由、确认同一笔 / 标为不同笔 / 撤销）
 HorizontalLayout {x:24px; y:170px; width:1112px; height:30px; spacing:8px;
 Button {text:"查看候选"; enabled:!root.busy; clicked=>{root.action("review");}}
 Button {text:"上一对"; enabled:!root.busy && root.cand-ready; clicked=>{root.action("cand_prev");}}
 Button {text:"下一对"; enabled:!root.busy && root.cand-ready; clicked=>{root.action("cand_next");}}
 Text {text:root.cand-label; vertical-alignment:center; color:#224861; font-size:13px; width:76px;}
 LineEdit {text <=> root.review-reason; placeholder-text:"复核理由（可选，随复核决定持久保存）"; horizontal-stretch:2;}
 Button {text:"确认同一笔"; enabled:!root.busy && root.cand-ready; clicked=>{root.action("confirm");}}
 Button {text:"标为不同笔"; enabled:!root.busy && root.cand-ready; clicked=>{root.action("distinct");}}
 Button {text:"撤销复核"; enabled:!root.busy && root.can-undo; clicked=>{root.action("undo_review");}}
 }

 // 第 5 行：锚点任务与批次管理 + P0 诊断
 HorizontalLayout {x:24px; y:206px; width:1112px; height:30px; spacing:8px;
 LineEdit {text <=> root.task-name; placeholder-text:"任务名"; width:100px;}
 LineEdit {text <=> root.anchor-id; placeholder-text:"锚点行 ID（批次摘要:物理行号）"; horizontal-stretch:2;}
 Button {text:"保存锚点"; enabled:!root.busy; clicked=>{root.action("task_save");}}
 Button {text:"运行任务"; enabled:!root.busy; clicked=>{root.action("task_run");}}
 Button {text: root.delete-armed ? "确认删末批" : "删末批"; enabled:!root.busy && root.has-batch; clicked=>{root.action("delete_last");}}
 Button {text:"环境诊断"; enabled:!root.busy; clicked=>{root.action("probe");}}
 Button {text:"加密库自检"; enabled:!root.busy; clicked=>{root.action("crypto");}}
 }

 // 画布区
 Rectangle {x:24px; y:244px; width:1112px; height:258px; background:white; border-radius:10px; clip:true;
 Image {source:root.links; width:1112px; height:258px;}
 for m in root.marks : Rectangle {
 x:m.px * 1px; y:m.py * 1px; width: m.node ? 134px : 168px; height:m.node ? 54px : 32px;
 background:m.node ? #184c66 : touch.has-hover ? #bbe7de : #e0f2ef;
 border-radius:7px;
 Text {text:m.label; horizontal-alignment:center; vertical-alignment:center; overflow:elide;
 color:m.node ? white : #065955; font-size:m.node ? 16px : 12px; font-weight:600;}
 touch:=TouchArea{clicked=>{root.action("clear"); root.detail=m.hint;}}
 }
 }

 Text {x:26px; y:508px; height:24px; text:root.detail-title; font-size:14px; color:#224861;}
 TextEdit {x:24px; y:534px; width:1112px; height:230px; text:root.detail; read-only:true;}
}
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
    selected_candidate: usize,
    last_batch_hash: Option<String>,
    last_batch_owner: String,
    delete_armed_hash: Option<String>,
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
            selected_candidate: 0,
            last_batch_hash: None,
            last_batch_owner: String::new(),
            delete_armed_hash: None,
        }
    }
}

fn line(p: &mut SharedPixelBuffer<Rgb8Pixel>, a: (i32, i32), b: (i32, i32)) {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let n = dx.abs().max(dy.abs()).max(1);
    let data = p.make_mut_slice();
    for i in 0..=n {
        let x = a.0 + i * dx / n;
        let y = a.1 + i * dy / n;
        for v in y - 1..=y + 1 {
            for u in x - 1..=x + 1 {
                if (0..CANVAS_W).contains(&u) && (0..CANVAS_H).contains(&v) {
                    data[(v * CANVAS_W + u) as usize] = Rgb8Pixel::new(41, 137, 132)
                }
            }
        }
    }
}

fn scene(es: &[Event]) -> (SharedPixelBuffer<Rgb8Pixel>, Vec<Mark>) {
    let mut buf = SharedPixelBuffer::new(CANVAS_W as u32, CANVAS_H as u32);
    buf.make_mut_slice().fill(Rgb8Pixel::new(255, 255, 255));
    let mut marks = vec![];
    let g = project(es);
    let pending_edges: BTreeSet<(String, String)> = es
        .iter()
        .filter(|e| e.pending)
        .map(|e| (e.row.src.clone(), e.row.dst.clone()))
        .collect();
    let root = es
        .iter()
        .find(|e| !e.pending)
        .map(|e| e.row.src.as_str())
        .unwrap_or("");
    let pos = layout(&g, root);
    let max = pos.values().map(|p| p.0).max().unwrap_or(0).max(1);
    let xy = |s: &str| {
        let (x, y) = pos[s];
        let count = pos.values().filter(|t| t.0 == x).count();
        (
            104 + ((CANVAS_W as usize - 208) * x / max) as i32,
            (CANVAS_H as usize * (y + 1) / (count + 1)) as i32,
        )
    };
    if pos.len() > 20 {
        return (buf, marks);
    }
    for ((s, t), ev) in &g {
        let (x, y) = xy(s);
        let (u, v) = xy(t);
        let (lx, ly) = if x == u {
            let xx = x;
            line(&mut buf, (xx, y), (xx, v));
            for d in [-6, 6] {
                let dir = (v - y).signum();
                line(&mut buf, (u + d, v - dir * 38), (u, v - dir * 28));
            }
            (xx, (y + v) / 2)
        } else {
            let sign = (u - x).signum();
            let ex = u - sign * 68;
            let ey = y + (v - y) * (ex - x) / (u - x);
            line(&mut buf, (x, y), (ex, ey));
            for d in [-6, 6] {
                line(
                    &mut buf,
                    (ex - sign * 11, ey + d - (v - y) * 11 / (u - x).abs()),
                    (ex, ey),
                );
            }
            ((x + u) / 2, (y + v) / 2)
        };
        let suffix = if pending_edges.contains(&(s.clone(), t.clone())) {
            " (+待核)"
        } else {
            ""
        };
        let mut hint = trace_store::report(ev);
        if !suffix.is_empty() {
            hint.push_str("\n提示：该方向另有待核镜像/重报候选未计入边总额，请点「查看候选」。");
        }
        marks.push(Mark {
            px: lx - 84,
            py: ly - 16,
            label: format!("{} · {}笔{suffix}", yuan(total(ev)), ev.len()).into(),
            hint: hint.into(),
            ..Default::default()
        });
    }
    for account in pos.keys() {
        let (x, y) = xy(account);
        let own = es.iter().flat_map(|e| &e.refs).any(|r| &r.owner == account);
        let desc = if own {
            "已见本方记录，期间仍需核对"
        } else {
            "仅见交易对手，待核实本方流水"
        };
        marks.push(Mark {
            px: x - 67,
            py: y - 27,
            label: account.into(),
            node: true,
            hint: format!("{account} · {desc}").into(),
            ..Default::default()
        });
    }
    (buf, marks)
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

fn render_snapshot(w: &Desk, ui: &mut UiState, snap: &Snapshot, display_events: &[Event]) {
    let g = project(display_events);
    let (img, marks) = scene(display_events);
    w.set_mode_label(format!("{} · 修订 {}", snap.mode.label(), snap.revision).into());
    w.set_stats(
        format!(
            "批次 {}  观察 {}  隔离 {}  已上图 {}  关系 {}  候选 {}",
            snap.batches.len(),
            snap.row_count,
            snap.quarantined.len(),
            g.values().map(Vec::len).sum::<usize>(),
            g.len(),
            snap.candidates.len(),
        )
        .into(),
    );
    w.set_links(Image::from_rgb8(img));
    w.set_marks(ModelRc::from(marks.as_slice()));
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
            let shown = task_events.as_deref().unwrap_or(&snapshot.events);
            if resp.is_db_switch {
                w.set_anchor_id("".into());
                w.set_db_key("".into());
                ui.selected_candidate = 0;
            }
            render_snapshot(w, ui, &snapshot, shown);
            let g = project(shown);
            if w.get_marks().row_count() == 0 && !g.is_empty() {
                message += "\n图超过 20 节点，请在命令行查看。";
            }
            let title = if task_events.is_some() {
                "任务重算结果（与 ledger run 一致）· 支持 Ctrl+A / Ctrl+C 复制"
            } else if review_mode {
                "多候选并列复核 · 选任意候选填理由后点「确认同一笔」「标为不同笔」或「撤销复核」"
            } else {
                "证据与操作回执 · 点击金额查看原行，支持 Ctrl+A / Ctrl+C 复制"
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
            render_snapshot(w, ui, &snapshot, &snapshot.events);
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
            render_snapshot(w, ui, &snapshot, &snapshot.events);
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

fn dispatch_action(w: &Desk, ui: &mut UiState, worker: &WorkerHandle, action: &str) {
    if action == "clear" {
        ui.delete_armed_hash = None;
        w.set_delete_armed(false);
        w.set_detail_title("画布节点/边证据下钻 · 金额为交易发生额（元）".into());
        return;
    }
    if action == "probe" {
        ui.delete_armed_hash = None;
        w.set_delete_armed(false);
        let scale = w.window().scale_factor();
        w.set_detail_title("P0 环境诊断报告 · 支持 Ctrl+A / Ctrl+C 复制".into());
        w.set_detail(probe::environment_report(&ui.backend, &ui.font_info, Some(scale)).into());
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

    w.run()?;
    worker.borrow_mut().shutdown();
    Ok(())
}

#[test]
fn desk_flow() {
    let font_info = demo_font();
    use slint::platform::{
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
        Platform, PlatformError, WindowAdapter,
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
    assert!(w.get_stats().contains("关系 3"));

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
    assert!(w.get_stats().contains("关系 4"));

    let mut pixels = vec![Rgb8Pixel::new(0, 0, 0); 1160 * 780];
    w.show().unwrap();
    win.set_size(slint::PhysicalSize::new(1160, 780));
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
