use std::{env, io, path::Path};
use trace_store::{import::read, report, Res, Store};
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
        if let Some(owner) = args.get(5).filter(|s| !s.is_empty() && *s != "-") {
            plan.owner_account = owner.clone();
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
                trace_core::yuan(r.amount.into()),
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
                    trace_core::yuan(r.amount.into()),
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
        _ => return Err("未知命令或未确认删除".into()),
    }
    Ok(())
}
