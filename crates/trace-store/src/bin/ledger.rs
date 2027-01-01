use std::collections::{BTreeMap, BTreeSet};
use std::{env, io, path::Path};
use trace_core::{project_three_tier_with_identity, yuan, CardFilter, GraphFilter, ReviewKind};
use trace_store::import::read;
use trace_store::{report, IdentityMatchHint, Res, Store, TaskCanvasState};

fn opt_dash<'a>(args: &'a [String], idx: usize) -> Option<&'a str> {
    args.get(idx)
        .map(String::as_str)
        .filter(|s| !s.is_empty() && *s != "-")
}

fn parse_pinned_spec(spec: &str) -> BTreeMap<String, (f32, f32)> {
    let mut map = BTreeMap::new();
    for item in spec.split(';') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        if let Some((acct, coords)) = item.split_once('=') {
            if let Some((xs, ys)) = coords.split_once(',') {
                if let (Ok(x), Ok(y)) = (xs.trim().parse::<f32>(), ys.trim().parse::<f32>()) {
                    map.insert(acct.trim().to_owned(), (x, y));
                }
            }
        }
    }
    map
}

fn main() -> Res<()> {
    let args: Vec<_> = env::args().collect();
    let arg = |i: usize| {
        args.get(i)
            .map(|s| s.as_str())
            .ok_or("参数不完整，请查阅 README")
    };
    let path = arg(1)?;
    let cmd = arg(2)?;
    if cmd == "inspect-raw" {
        let sheet_opt = args
            .get(4)
            .and_then(|s| s.parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1));
        let analysis = trace_importer::analyze_file(Path::new(arg(3)?), sheet_opt)?;
        if analysis.is_standard_contract {
            println!("检测到审钱钱标准合同 v1 工作簿，可直接执行 preview / add。");
        } else {
            let plan = analysis.default_plan();
            print!("{}", analysis.format_report(&plan));
        }
        return Ok(());
    }
    if cmd == "convert" {
        let src = Path::new(arg(3)?);
        let dst = Path::new(arg(4)?);
        let analysis = trace_importer::analyze_file(src, None)?;
        let mut plan = analysis.default_plan();
        if let Some(owner) = opt_dash(&args, 5) {
            plan.owner_account = owner.to_owned();
        }
        if let Some(spec) = args.get(6).filter(|s| !s.is_empty()) {
            plan.column_overrides =
                trace_importer::parse_override_spec(spec, analysis.headers.len())?;
        }
        let std_wb = trace_importer::materialize(&analysis, &plan)?;
        std_wb.export_standard_xlsx(dst)?;
        println!(
            "已导出标准合同 v1：{}（有效/待核共 {} 行，原件摘要 {}）",
            dst.display(),
            std_wb.rows.len(),
            &std_wb.original_hash[..12]
        );
        return Ok(());
    }
    if cmd == "preview" {
        let b = read(
            Path::new(arg(3)?),
            args.get(4).is_some_and(|s| s == "legacy"),
        )?;
        println!("{}  {} 行\n{}", b.hash, b.rows.len(), b.meta);
        for r in b.rows {
            println!(
                "{} {} → {} {} {}",
                r.stamp,
                r.src,
                r.dst,
                yuan(r.amount.into()),
                r.evidence
            )
        }
        return Ok(());
    }
    if std::io::IsTerminal::is_terminal(&io::stdin()) {
        return Err("请用标准输入管道传入口令，不在终端回显。见 README".into());
    }
    let mut key = String::new();
    io::stdin().read_line(&mut key)?;
    let mut db = Store::open(path, key.trim_end_matches(['\r', '\n']))?;
    match cmd {
        // ---- 既有单项目（default）向后兼容命令 ----
        "add" => {
            let b = read(
                Path::new(arg(3)?),
                args.get(4).is_some_and(|s| s == "legacy"),
            )?;
            println!(
                "{} {}",
                if db.add(&b)? {
                    "导入成功"
                } else {
                    "相同文件已存在"
                },
                b.hash
            );
        }
        "rows" => {
            for r in db.rows()? {
                println!(
                    "{}  {}  {} → {}  {}  {}",
                    r.id,
                    r.stamp,
                    r.src,
                    r.dst,
                    yuan(r.amount.into()),
                    r.evidence
                )
            }
        }
        "pair" => db.link(arg(3)?, arg(4)?)?,
        "undo" => db.unlink(arg(3)?)?,
        "task" => db.task(arg(3)?, arg(4)?, arg(5)?.parse()?)?,
        "run" => {
            let (r, p) = db.run(arg(3)?)?;
            println!("前次修订 {p:?} · 时序候选\n{}", report(&r))
        }
        "show" => print!("{}", report(&db.view()?)),
        "delete" if arg(4)? == "CONFIRM" => db.delete(arg(3)?)?,
        "delete-impact" => {
            let imp = db.preview_delete_batch(arg(3)?)?;
            print!("{}", imp.summary);
        }

        // ---- P4 跨年多项目与显式批次引用命令 ----
        "projects" => {
            for p in db.projects()? {
                let yr = p
                    .fiscal_year
                    .map(|y| format!("{y}年"))
                    .unwrap_or_else(|| "不限年份".into());
                println!(
                    "{}  {}  [{}]  批次:{}  修订:{}  {}",
                    p.id, p.name, yr, p.batch_count, p.revision, p.description
                );
            }
        }
        "project-create" => {
            let pid = arg(3)?;
            let pname = arg(4)?;
            let year = opt_dash(&args, 5).and_then(|s| s.parse::<i64>().ok());
            let desc = opt_dash(&args, 6).unwrap_or("");
            let p = db.create_project(pid, pname, year, desc)?;
            println!("已创建项目 {}（{}，UID={}）", p.id, p.name, p.uid);
        }
        "project-add" => {
            let pid = arg(3)?;
            let b = read(
                Path::new(arg(4)?),
                args.get(5).is_some_and(|s| s == "legacy"),
            )?;
            let added = db.add_to_project(pid, &b, "命令行导入", None)?;
            println!(
                "{} {} (项目={pid})",
                if added {
                    "导入成功"
                } else {
                    "相同批次已在本项目"
                },
                b.hash
            );
        }
        "project-batches" => {
            for r in db.project_batch_refs(arg(3)?)? {
                println!(
                    "{}  本方:{}  {}行  来源项目:{}  取得:{}  目的:{}",
                    r.batch_hash,
                    r.owner,
                    r.row_count,
                    r.source_project_id,
                    r.acquired_at,
                    r.purpose
                );
            }
        }
        "project-ref-catalog" => {
            let target = arg(3)?;
            for e in db.list_referenceable_batches(target)? {
                let tag = if e.already_in_target_project {
                    "[已在本项目]"
                } else {
                    "[可引用]"
                };
                println!(
                    "{}  {tag}  本方:{}  期间:{}  {}行  原属项目:{}  取得:{}",
                    e.batch_hash,
                    e.owner,
                    if e.period_summary.is_empty() {
                        "-"
                    } else {
                        &e.period_summary
                    },
                    e.row_count,
                    e.origin_project_id,
                    e.acquired_at
                );
            }
        }
        "project-ref-preview" => {
            let (_, prompt) = db.preview_reference_batch(arg(3)?, arg(4)?, arg(5)?)?;
            print!("{prompt}");
        }
        "project-ref" => {
            let r = db.reference_batch_into_project(arg(3)?, arg(4)?, arg(5)?, None)?;
            println!(
                "项目 {} 已引用批次 {}（原属项目 {}，取得时间 {}，引用目的：{}）",
                r.project_id, r.batch_hash, r.source_project_id, r.acquired_at, r.purpose
            );
        }
        "project-unlink" => {
            let pid = arg(3)?;
            let bhash = arg(4)?;
            if args.get(5).map(String::as_str) == Some("CONFIRM") {
                db.unlink_batch_from_project(pid, bhash, None)?;
                println!(
                    "已从项目 {pid} 解除批次 {bhash} 的引用（本机批次数据仍保留供其他项目使用）"
                );
            } else {
                let imp = db.preview_unlink_batch(pid, bhash)?;
                print!("{}", imp.summary);
                println!("如需执行，请追加 CONFIRM 参数。");
            }
        }
        "project-rows" => {
            let pid = arg(3)?;
            let cf = match args.get(4).map(String::as_str) {
                Some("blank") => CardFilter::BlankCardOnly,
                Some(s) if s.starts_with("card:") => CardFilter::Card(s[5..].to_owned()),
                _ => CardFilter::All,
            };
            for r in db.rows_in_project_filtered(pid, &cf)? {
                let card_tag = if r.meta.self_card.is_empty() {
                    "[空卡号]"
                } else {
                    r.meta.self_card.as_str()
                };
                println!(
                    "{}  {}  {} → {}  {}  卡:{}  {}",
                    r.id,
                    r.stamp,
                    r.src,
                    r.dst,
                    yuan(r.amount.into()),
                    card_tag,
                    r.evidence
                );
            }
        }
        "project-show" => {
            let pid = arg(3)?;
            let fold = args.get(4).is_some_and(|s| s == "fold");
            let evs = db.view_in_project(pid)?;
            if fold {
                let id_ctx = db.identity_context_in_project(pid)?;
                let filt = GraphFilter {
                    fold_by_principal: true,
                    ..GraphFilter::default()
                };
                let proj =
                    project_three_tier_with_identity(&evs, None, &filt, &BTreeSet::new(), &id_ctx);
                println!("【项目 {pid} 按已确认主体折叠视图（原行未篡改）】");
                for ((a, b), edge) in &proj.visible_edges {
                    println!(
                        "{} → {}  {} 元  {} 笔",
                        proj.label(a),
                        proj.label(b),
                        yuan(edge.amount()),
                        edge.count()
                    );
                }
            } else {
                print!("{}", report(&evs));
            }
        }
        "project-pair" => {
            let pid = arg(3)?;
            let reason = opt_dash(&args, 6).unwrap_or("");
            db.decide_in_project(pid, arg(4)?, arg(5)?, ReviewKind::Confirmed, reason, None)?;
            println!("项目 {pid} 已确认同一笔");
        }
        "project-task" => {
            let t =
                db.save_task_in_project(arg(3)?, arg(4)?, arg(5)?, arg(6)?.parse()?, None, None)?;
            println!(
                "已保存任务 {}/{}（规则版本 {}，固定批次 {} 个，待补对手：{}）",
                t.project_id,
                t.name,
                t.rule_version,
                t.scope_batches.len(),
                t.missing_counterparties.join("、")
            );
        }
        "project-impact" => {
            let imp = db.task_impact_in_project(arg(3)?, arg(4)?)?;
            print!("{}", imp.summary);
        }
        "project-run" => {
            let res = db.run_task_in_project(arg(3)?, arg(4)?, None)?;
            print!("{}", res.diff.format_report());
            println!("\n{}", report(&res.events));
        }
        "project-runs" => {
            for r in db.task_runs_in_project(arg(3)?, arg(4)?)? {
                println!(
                    "运行#{}  修订:{}  状态:{}  事件:{}  总额:{}元  规则:{}",
                    r.run_id,
                    r.revision,
                    r.status,
                    r.event_count,
                    yuan(r.total_amount),
                    r.rule_version
                );
            }
        }

        // ---- P4 四级人员库（人-账-卡）命令（严禁命令行明文参数传证件号，须 --id-stdin 从标准输入第二行传入且输出全程脱敏） ----
        "principal-add" => {
            let pid = arg(3)?;
            let name = arg(4)?;
            let kind = arg(5)?;
            let id_type = opt_dash(&args, 6).unwrap_or("");
            let id_flag = opt_dash(&args, 7);
            let id_num = match id_flag {
                None => String::new(),
                Some("--id-stdin") => {
                    let mut line = String::new();
                    io::stdin().read_line(&mut line)?;
                    line.trim_end_matches(['\r', '\n']).to_owned()
                }
                Some(_) => {
                    return Err(
                        "安全红线：禁止通过命令行明文参数传递完整证件号，请使用 --id-stdin 从标准输入第二行传入"
                            .into(),
                    );
                }
            };
            let merge_id = opt_dash(&args, 8);
            match db
                .register_principal(pid, name, kind, id_type, &id_num, "", "", merge_id, None)?
            {
                IdentityMatchHint::Created(p) => {
                    println!(
                        "已登记人员 {}（{}，类型：{}，证件：{}）",
                        p.id, p.name, p.kind, p.id_number_masked
                    );
                }
                IdentityMatchHint::MergedConfirmed(p) => {
                    println!(
                        "已人工确认归并至已有人员 {}（{}，类型：{}，证件：{}）",
                        p.id, p.name, p.kind, p.id_number_masked
                    );
                }
                IdentityMatchHint::SameIdNumberRequiresConfirm { prompt, .. } => {
                    println!("需要人工确认：{prompt}");
                }
                IdentityMatchHint::CreatedWithSameNameWarning {
                    created, warning, ..
                } => {
                    println!("已登记独立人员 {}：{warning}", created.id);
                }
            }
        }
        "principals" => {
            print!("{}", db.format_personnel_report(arg(3)?)?);
        }
        "account-add" => {
            let a = db.register_account(
                arg(3)?,
                arg(4)?,
                arg(5)?,
                arg(6)?,
                opt_dash(&args, 7),
                opt_dash(&args, 8),
                opt_dash(&args, 9).unwrap_or("命令行登记"),
                true,
                None,
            )?;
            println!(
                "已登记账户 {}（{}，账簿={}，主账号={:?}）",
                a.id, a.bank_name, a.ledger_key, a.master_account
            );
        }
        "account-unlink-principal" => {
            db.unlink_account_from_principal(arg(3)?, arg(4)?, arg(5)?, None)?;
            println!(
                "已撤销账户 {} 的人员/机构归属关系（原行 obs 未改）",
                arg(4)?
            );
        }
        "account-backfill" => {
            let a = db.backfill_master_account(
                arg(3)?,
                arg(4)?,
                arg(5)?,
                arg(6)?,
                opt_dash(&args, 7).unwrap_or(""),
                opt_dash(&args, 8).unwrap_or(""),
                None,
            )?;
            println!(
                "已补全账户 {} 主账号 {:?}（原卡账簿 {} 保留，obs 原行零修改）",
                a.id, a.master_account, a.ledger_key
            );
        }
        "card-bind" => {
            let c = db.bind_card(
                arg(3)?,
                arg(4)?,
                arg(5)?,
                opt_dash(&args, 7).unwrap_or(""),
                opt_dash(&args, 8).unwrap_or(""),
                arg(6)?,
                None,
            )?;
            println!(
                "已登记待确认卡绑定 {}（卡号 {}，状态 {}）",
                c.id, c.card_no, c.status
            );
        }
        "card-confirm" => {
            db.confirm_card(arg(3)?, arg(4)?, None)?;
            println!("已人工确认卡-账归属 {}", arg(4)?);
        }
        "card-revoke" => {
            db.revoke_card(arg(3)?, arg(4)?, arg(5)?, None)?;
            println!("已撤销卡-账归属 {}", arg(4)?);
        }

        // ---- P4 单任务画布持久化命令 ----
        "canvas-save" => {
            let pid = arg(3)?;
            let tname = arg(4)?;
            let zoom: f32 = arg(5)?.parse()?;
            let pan_x: f32 = arg(6)?.parse()?;
            let pan_y: f32 = arg(7)?.parse()?;
            let pinned_positions = opt_dash(&args, 8)
                .map(parse_pinned_spec)
                .unwrap_or_default();
            let hidden_nodes: BTreeSet<String> = opt_dash(&args, 9)
                .map(|s| {
                    s.split(',')
                        .map(str::trim)
                        .filter(|x| !x.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let fold = args.get(10).is_some_and(|s| s == "fold");
            let state = TaskCanvasState {
                project_id: pid.to_owned(),
                task_name: tname.to_owned(),
                pinned_positions,
                hidden_nodes,
                zoom,
                pan_x,
                pan_y,
                fold_by_principal: fold,
                selected_events: Vec::new(),
            };
            db.save_canvas(pid, tname, &state, None)?;
            println!("已保存画布 {pid}/{tname}");
        }
        "canvas-show" => {
            let pid = arg(3)?;
            let tname = arg(4)?;
            match db.load_canvas(pid, tname)? {
                Some(c) => {
                    println!(
                        "画布 {pid}/{tname}  zoom={:.2}  pan=({:.1},{:.1})  固定点={}  隐藏点={}  按人折叠={}",
                        c.zoom,
                        c.pan_x,
                        c.pan_y,
                        c.pinned_positions.len(),
                        c.hidden_nodes.len(),
                        c.fold_by_principal
                    );
                }
                None => println!("画布 {pid}/{tname} 尚未保存"),
            }
        }

        _ => return Err("未知命令或未确认删除".into()),
    }
    Ok(())
}
