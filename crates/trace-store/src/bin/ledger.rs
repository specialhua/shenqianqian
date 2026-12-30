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
