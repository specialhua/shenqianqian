mod probe;
mod window_backend;

use slint::{Image, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
};
use trace_core::{layout, mirrors, project, total, yuan, Event};
use trace_store::{import::read, Res, Store};

slint::slint! {
import { Button, LineEdit, TextEdit, ScrollView } from "std-widgets.slint";
export struct Mark { px: int, py: int, label: string, hint: string, node: bool, caption: string }
export component Desk inherits Window {
 title: "审钱钱 (shenqianqian) · 财政资金追踪 · UOS 基线验证";
 width: 1100px; height: 720px; background:#f2f5f8;
 in property <image> links;
 in property <[Mark]> marks;
 in property <string> stats;
 in-out property <string> detail;
 in-out property <string> source: "fixtures/A.xlsx";
 callback action(string);
 Rectangle {x:0px; y:0px; width:100%; height:72px; background:#16364f;
 Text {x:24px; color:white; text:"审钱钱"; font-size:24px; font-weight:700;}
 Text {x:120px;color:#93d4ce; text:"shenqianqian · 离线资金追踪（合成数据验证）";font-size:15px;}
 Text {x:560px;color:white;text:root.stats;font-size:15px;}
 }
 HorizontalLayout {x:24px; y:88px;width:1052px;height:36px;spacing:8px;
 LineEdit {text <=> root.source;placeholder-text:"标准 XLSX 路径（可在此测试中文输入法候选框与复制路径）";}
 Button{text:"导入标准表";clicked=>{root.action("add");}}
 Button{text:"补入 B 样例";clicked=>{root.action("add_b");}}
 Button{text:"查看候选";clicked=>{root.action("review");}}
 Button{text:"确认本对";clicked=>{root.action("confirm");}}
 Button{text:"全部关系";clicked=>{root.action("all");}}
 Button{text:"环境诊断";clicked=>{root.action("probe");}}
 Button{text:"加密库自检";clicked=>{root.action("crypto");}}
 }
 Rectangle {x:24px;y:142px;width:1052px;height:338px;background:white;border-radius:10px;clip:true;
 Image {source:root.links;width:1052px;height:338px;}
 for m in root.marks : Rectangle {
 x:m.px * 1px; y:m.py * 1px; width: m.node ? 134px : 145px;height:m.node ? 60px : 34px;
 background:m.node ? #184c66 : touch.has-hover ? #bbe7de : #e0f2ef;
 border-radius:7px;
 Text {text:m.label; horizontal-alignment:center;vertical-alignment:center;overflow:elide;
 color:m.node ? white : #065955; font-size:m.node ? 18px : 14px; font-weight:600;}
 touch:=TouchArea{clicked=>{root.action("clear");root.detail=m.hint;}}
 }
 }
 Text{x:26px;y:490px;height:29px;text:"证据与核对 / P0 诊断输出 · 点击金额查看原行，文本框支持 Ctrl+A / Ctrl+C 复制";font-size:15px;color:#224861;}
 TextEdit{x:24px;y:525px;width:1052px;height:170px;text:root.detail;read-only:true;}
}
}

struct State {
    db: Store,
    pair: Option<(String, String)>,
    backend: String,
    font_info: String,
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
                if (0..1052).contains(&u) && (0..338).contains(&v) {
                    data[(v * 1052 + u) as usize] = Rgb8Pixel::new(41, 137, 132)
                }
            }
        }
    }
}

fn scene(es: &[Event]) -> (SharedPixelBuffer<Rgb8Pixel>, Vec<Mark>) {
    let mut buf = SharedPixelBuffer::new(1052, 338);
    buf.make_mut_slice().fill(Rgb8Pixel::new(255, 255, 255));
    let mut marks = vec![];
    let g = project(es);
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
            100 + (852 * x / max) as i32,
            (338 * (y + 1) / (count + 1)) as i32,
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
                line(&mut buf, (u + d, v - dir * 42), (u, v - dir * 31));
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
        marks.push(Mark {
            px: lx - 72,
            py: ly - 17,
            label: format!("{} · {}笔", yuan(total(ev)), ev.len()).into(),
            hint: trace_store::report(ev).into(),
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
            py: y - 30,
            label: account.into(),
            node: true,
            hint: format!("{account} · {desc}").into(),
            ..Default::default()
        });
    }
    (buf, marks)
}

fn update(w: &Desk, s: &mut State, action: &str) -> Res<()> {
    if action == "clear" {
        s.pair = None;
        return Ok(());
    }
    if action == "probe" {
        s.pair = None;
        let scale = w.window().scale_factor();
        w.set_detail(probe::environment_report(&s.backend, &s.font_info, Some(scale)).into());
        return Ok(());
    }
    if action == "crypto" {
        s.pair = None;
        let out = probe::default_crypto_test_path();
        let fixture_a = probe::resolve_fixture("A.xlsx");
        let report = probe::run_crypto_selftest(&out, &fixture_a)?;
        w.set_detail(report.into());
        return Ok(());
    }
    let mut message = String::new();
    if action == "add_b" {
        let b_path = probe::resolve_fixture("B.xlsx");
        w.set_source(b_path.to_string_lossy().as_ref().into());
    }
    if action == "add" || action == "add_b" {
        s.pair = None;
        let path = w.get_source();
        let b = read(Path::new(path.as_str()), false)?;
        message = if s.db.add(&b)? {
            format!("已导入 {} 条。", b.rows.len())
        } else {
            "同一文件已存在。".into()
        };
    }
    if action == "confirm" {
        let (a, b) = s.pair.take().ok_or("请先查看候选，核实后再确认")?;
        s.db.link(&a, &b)?;
        message = "已确认一对。再次查看候选，或点金额查原行。".into();
    } else {
        s.pair = None;
    }
    let es = s.db.view()?;
    let pending = es.iter().filter(|e| e.pending).count();
    if action == "review" {
        message = "没有唯一可核对的镜像对。多对多冲突需在命令行按原行 ID 核对。".into();
        let mates = |a: &Event| {
            es.iter()
                .filter(|b| b.pending && mirrors(&a.row, &b.row))
                .collect::<Vec<_>>()
        };
        for a in es.iter().filter(|e| e.pending) {
            let bs = mates(a);
            if bs.len() == 1 && mates(bs[0]).len() == 1 {
                let b = &bs[0].row;
                let a = &a.row;
                message = format!(
                    "待确认  {} → {}   {} 元   请核对两行及其原始凭据，金额和日期相同只代表候选。\n{}  {}  {}\n{}  {}  {}",
                    a.src,
                    a.dst,
                    yuan(a.amount.into()),
                    a.stamp,
                    a.evidence,
                    a.note,
                    b.stamp,
                    b.evidence,
                    b.note
                );
                s.pair = Some((a.id.clone(), b.id.clone()));
                break;
            }
        }
    }
    let g = project(&es);
    let (img, marks) = scene(&es);
    if marks.is_empty() && !g.is_empty() {
        message += " 图超过 20 节点，请在命令行查看。"
    }
    if pending > 0 && action != "review" {
        message += " 待核镜像未计入边，请点“查看候选”。"
    }
    if action == "all" || message.is_empty() {
        message = trace_store::report(&es)
    }
    w.set_stats(
        format!(
            "观察 {}   已上图 {}   关系 {}   待核 {}",
            s.db.rows()?.len(),
            g.values().map(Vec::len).sum::<usize>(),
            g.len(),
            pending
        )
        .into(),
    );
    w.set_detail(message.into());
    w.set_links(Image::from_rgb8(img));
    w.set_marks(ModelRc::from(marks.as_slice()));
    Ok(())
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
        "审钱钱 (shenqianqian) {} — 离线财政资金追踪工具（P0 UOS 基线验证）\n\
         \n\
         用法：\n\
           shenqianqian                       启动桌面窗口（合成样例演示）\n\
           shenqianqian --probe               打印系统/glibc/动态库/字体/SQLCipher 环境诊断\n\
           shenqianqian --crypto-test [路径]  运行合成加密库建库/错口令/重开自检并输出副本路径\n\
           shenqianqian --verify-copy <路径>  在第二台获准设备上校验关闭后的合成加密库副本\n\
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
    let s = Rc::new(RefCell::new(State {
        db: Store::open(":memory:", "synthetic")?,
        pair: None,
        backend: backend.to_owned(),
        font_info,
    }));
    let w = Desk::new()?;
    let fixture_a = probe::resolve_fixture("A.xlsx");
    w.set_source(fixture_a.to_string_lossy().as_ref().into());
    update(&w, &mut s.borrow_mut(), "add")?;
    let weak = w.as_weak();
    w.on_action(move |a| {
        if let Some(w) = weak.upgrade() {
            if let Err(e) = update(&w, &mut s.borrow_mut(), a.as_str()) {
                w.set_detail(SharedString::from(e.to_string()));
            }
        }
    });
    w.run()?;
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
    let mut s = State {
        db: Store::open(":memory:", "test").unwrap(),
        pair: None,
        backend: "离屏测试".into(),
        font_info,
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    for name in ["A", "B"] {
        w.set_source(root.join(format!("{name}.xlsx")).to_str().unwrap().into());
        update(&w, &mut s, "add").unwrap();
    }
    for _ in 0..2 {
        update(&w, &mut s, "review").unwrap();
        assert!(s.pair.is_some());
        update(&w, &mut s, "confirm").unwrap();
    }
    update(&w, &mut s, "all").unwrap();
    assert!(w.get_stats().contains("关系 4"));
    w.set_source("fixtures/B.xlsx".into());
    let mut pixels = vec![Rgb8Pixel::new(0, 0, 0); 1100 * 720];
    w.show().unwrap();
    win.set_size(slint::PhysicalSize::new(1100, 720));
    win.request_redraw();
    assert!(win.draw_if_needed(|r| {
        r.render(&mut pixels, 1100);
    }));
    assert!(pixels.iter().any(|p| p.r == 24 && p.g == 76 && p.b == 102));
    if let Ok(path) = std::env::var("TRACE_TEST_PPM") {
        let mut out = b"P6\n1100 720\n255\n".to_vec();
        for p in pixels {
            out.extend([p.r, p.g, p.b]);
        }
        std::fs::write(path, out).unwrap();
    }
}
