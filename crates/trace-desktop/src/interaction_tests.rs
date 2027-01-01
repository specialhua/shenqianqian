//! P4.7 只在测试目标链接的正式窗口回归，所有数据均为内存合成。
use super::*;
use slint::{Model, Rgb8Pixel};
use trace_core::{resolve_events, MatchConfig, RowMeta};

fn fixture(w: &Desk, ui: &mut UiState, num: usize, n: usize) {
    let rows: Vec<_> = (0..num)
        .map(|i| Row {
            id: format!("s:{i:08}"),
            owner: "HUB".into(),
            src: "HUB".into(),
            dst: format!("L{:02}", i % n),
            currency: "CNY".into(),
            stamp: "2025-06-01 10:00:00".into(),
            amount: 100 + i as i64,
            after: None,
            orig_seq: i as i64,
            ledger_seq: None,
            meta: RowMeta::default(),
            evidence: format!("HUB!{i}"),
            note: String::new(),
        })
        .collect();
    let s = Rc::make_mut(ui.last_snapshot.as_mut().unwrap());
    s.events = resolve_events(&rows, &[], MatchConfig::default());
    s.rows = rows;
    s.row_count = num;
    ui.event_index = index_events(s);
    ui.layout_state = CanvasLayoutState::default();
    ui.selected = None;
    ui.drag = DragMode::None;
    rebuild_graph_view(w, ui, true);
}
fn open_demo(w: &Desk) -> UiState {
    let mut ui = UiState::new_with_prefs("离屏".into(), demo_font(), WorkbenchPrefs::default());
    let (tx, rx) = std::sync::mpsc::channel::<Response>();
    let mut worker = WorkerHandle::spawn(move |r| {
        let _ = tx.send(r);
    });
    dispatch_action(w, &mut ui, &worker, "db_demo");
    apply_response(w, &mut ui, rx.recv().unwrap());
    worker.shutdown();
    ui
}

#[test]
fn p471_table_selection_paging_and_drag() {
    let (_guard, w, _win) = init_test_slint_desk();
    let mut ui = open_demo(&w);
    fixture(&w, &mut ui, 111, 2);
    let rows = w.get_table_rows();
    assert_eq!(rows.row_count(), 111);
    let last = rows.row_data(110).unwrap();
    assert_eq!(last.amount_text, "2.10");
    w.set_table_scroll_y(-960.);
    handle_select_table_row(&w, &mut ui, &last.event_id);
    assert_eq!(w.get_selected_event(), last.event_id);
    assert_eq!(w.get_table_scroll_y(), -960.);
    assert!(rows == w.get_table_rows(), "选中行不能替换整个模型");
    assert!(w.get_detail().contains("56 笔"));
    assert!(!w.get_detail().contains("第 2 笔"));
    show_edge_page(&w, &ui, "HUB", "L00", 0, false);
    assert_eq!(w.get_evidence_pages(), 6);
    assert!(w.get_detail().contains("第 10 笔"));
    assert!(!w.get_detail().contains("第 11 笔"));
    show_edge_page(&w, &ui, "HUB", "L00", 5, true);
    assert!(w.get_detail().contains("第 56 笔"));
    assert!(!w.get_detail().contains("第 50 笔"));
    assert!(w.get_detail().contains("86.80 元"));
    let pt = ui.scene.node_by_id("L00").unwrap();
    let (x, y) = ui.viewport.world_to_screen(pt.wx, pt.wy);
    let other = ui.scene.edge_by_key("HUB", "L01").unwrap().points.clone();
    handle_canvas_pointer(&w, &mut ui, "down", x, y);
    handle_canvas_pointer(&w, &mut ui, "move", x + 12., y + 10.);
    assert_eq!(other, ui.scene.edge_by_key("HUB", "L01").unwrap().points);
    handle_canvas_pointer(&w, &mut ui, "up", x + 12., y + 10.);
    assert!(ui.layout_state.is_pinned("L00"));
    assert_eq!(w.get_evidence_pages(), 1);
    handle_canvas_scroll(&w, &mut ui, 1., x, y);
    assert!(ui.zoom_pending);
    settle_zoom(&w, &mut ui);
    assert!(!ui.zoom_pending);
    let mut fresh = ui.scene.clone();
    fresh.reroute_geometry(&ui.viewport);
    assert_eq!(
        fresh.rasterize(&ui.viewport, None).as_bytes(),
        ui.static_lines.borrow().as_ref().unwrap().as_bytes()
    );
}

#[test]
fn p471_virtual_scroll_dispatches_visible_row_and_paginates_nodes() {
    use slint::platform::{PointerEventButton, WindowEvent};
    let (_guard, w, win) = init_test_slint_desk();
    let mut ui = open_demo(&w);
    fixture(&w, &mut ui, 1000, 50);
    show_node_page(&w, &mut ui, "HUB", 0, "测试", true);
    assert_eq!(w.get_evidence_pages(), 5);
    assert!(w.get_detail().contains("截断未绘制流出"));
    show_node_page(&w, &mut ui, "HUB", 4, "测试", true);
    assert!(w.get_detail().contains("因画布截断未绘制"));
    w.show().unwrap();
    win.set_size(slint::PhysicalSize::new(1360, 860));
    w.set_split_mode(3);
    let mut buf = vec![Rgb8Pixel::new(0, 0, 0); 1360 * 860];
    let mut draw = || {
        win.request_redraw();
        win.draw_if_needed(|r| {
            r.render(&mut buf, 1360);
        });
    };
    let seen = Rc::new(RefCell::new(String::new()));
    let value = seen.clone();
    w.on_select_table_row(move |id| *value.borrow_mut() = id.to_string());
    draw();
    // 表格独占，点击第一行中部。滚动 500 行后应命中新事件。
    for idx in [0usize, 500, 120] {
        w.set_table_scroll_y(-(idx as f32) * 30.);
        draw();
        let position = slint::LogicalPosition::new(260., 129.);
        let button = PointerEventButton::Left;
        w.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        w.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        assert_eq!(
            seen.borrow().as_str(),
            w.get_table_rows().row_data(idx).unwrap().event_id.as_str()
        );
    }
}

fn measure(mut f: impl FnMut()) -> (f64, f64) {
    let mut samples = Vec::new();
    for _ in 0..21 {
        let t = std::time::Instant::now();
        f();
        samples.push(t.elapsed().as_secs_f64() * 1000.);
    }
    samples.sort_by(f64::total_cmp);
    (samples[10], samples[19])
}

#[test]
#[ignore = "仅手动运行 Release 离屏性能对照"]
fn perf47() {
    let (_guard, w, win) = init_test_slint_desk();
    let mut ui = open_demo(&w);
    w.show().unwrap();
    win.set_size(slint::PhysicalSize::new(1360, 860));
    if std::env::var_os("SQQ_REUSE_BUFFER").is_some() {
        win.request_redraw();
        win.draw_if_needed(|r| {
            r.set_repaint_buffer_type(
                slint::platform::software_renderer::RepaintBufferType::ReusedBuffer,
            )
        });
    }
    let mut buf = vec![Rgb8Pixel::new(0, 0, 0); 1360 * 860];
    let mut draw = || {
        win.request_redraw();
        win.draw_if_needed(|r| {
            r.render(&mut buf, 1360);
        });
    };
    draw();
    handle_canvas_resized(
        &w,
        &mut ui,
        w.get_current_graph_w(),
        w.get_current_graph_h(),
    );
    for (num, n) in [
        (100, 5),
        (100, 39),
        (1000, 39),
        (5000, 39),
        (5000, 5),
        (10000, 300),
    ] {
        fixture(&w, &mut ui, num, n);
        draw();
        draw();
        let node = ui.scene.node_by_id("HUB").unwrap();
        let (x, y) = ui.viewport.world_to_screen(node.wx, node.wy);
        assert!(matches!(
            ui.scene.hit_test(&ui.viewport, x, y),
            Some(HitTarget::Node { .. })
        ));
        let (a, b) = ui
            .scene
            .edges
            .iter()
            .map(|e| ui.viewport.world_to_screen(e.label_cx, e.label_cy))
            .find(|(a, b)| {
                *a > 0.
                    && *b > 0.
                    && *a < ui.viewport.width as f32
                    && *b < ui.viewport.height as f32
                    && matches!(
                        ui.scene.hit_test(&ui.viewport, *a, *b),
                        Some(HitTarget::EdgeLabel { .. })
                    )
            })
            .unwrap();
        let click = |ui: &mut UiState, x, y| {
            handle_canvas_pointer(&w, ui, "down", x, y);
            handle_canvas_pointer(&w, ui, "up", x, y);
        };
        let edge = measure(|| {
            click(&mut ui, a, b);
            draw();
        });
        let hub = measure(|| {
            click(&mut ui, x, y);
            draw();
        });
        let mut k = 1.;
        let zoom = measure(|| {
            handle_canvas_scroll(&w, &mut ui, k, x, y);
            k = -k;
            draw();
        });
        settle_zoom(&w, &mut ui);
        handle_canvas_pointer(&w, &mut ui, "down", x, y);
        let drag = measure(|| {
            handle_canvas_pointer(&w, &mut ui, "move", x + 8. * k, y);
            k = -k;
            draw();
        });
        handle_canvas_pointer(&w, &mut ui, "up", x, y);
        assert!(ui.layout_state.is_pinned("HUB"));
        let mut idx = 0;
        let rowclick = measure(|| {
            let row = w.get_table_rows().row_data(idx % 5).unwrap();
            idx += 1;
            handle_select_table_row(&w, &mut ui, &row.event_id);
            draw();
        });
        println!("events={num} peers={n} edges={} ms (median,p95) edge {edge:.2?} node {hub:.2?} zoom {zoom:.2?} drag {drag:.2?} row {rowclick:.2?}",ui.scene.edges.len());
    }
}
