use calamine::{open_workbook_from_rs, Data, Reader, Xlsx};
use chrono::{NaiveDate, NaiveTime};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io::Cursor, path::Path};
use trace_core::{cents, named, yuan, Row};
pub type Res<T> = Result<T, String>;
pub const META: [&str; 13] = [
    "格式版本",
    "本方账号",
    "本方户名",
    "币种",
    "金额单位",
    "来源类型",
    "原件编号",
    "原件摘要",
    "提取版本",
    "查询起日",
    "查询止日",
    "期初余额",
    "完整性依据",
];
pub const HEAD: [&str; 14] = [
    "交易日期",
    "交易时间",
    "方向",
    "金额",
    "交易后余额",
    "对方账号",
    "对方户名",
    "银行参考号",
    "摘要",
    "原表名",
    "原行号",
    "原页码",
    "页内序号",
    "核验状态",
];
#[derive(Clone, Debug)]
pub struct Batch {
    pub hash: String,
    pub meta: String,
    pub rows: Vec<Row>,
    pub summary: BatchSummary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchSummary {
    pub hash: String,
    pub owner: String,
    pub owner_name: String,
    pub declared_period: String,
    pub actual_period: String,
    pub row_count: usize,
    pub inflow_count: usize,
    pub inflow_total: i128,
    pub outflow_count: usize,
    pub outflow_total: i128,
    pub first_balance: Option<i64>,
    pub last_balance: Option<i64>,
}

impl BatchSummary {
    pub fn format_preview(&self, duplicate_in_db: bool) -> String {
        let dup = if duplicate_in_db {
            "【提示：当前工作库已存在相同文件摘要，确认写入不会重复入库】\n"
        } else {
            ""
        };
        let bal = match (self.first_balance, self.last_balance) {
            (Some(a), Some(b)) => format!("{} 元 → {} 元", yuan(a.into()), yuan(b.into())),
            (Some(a), None) => format!("{} 元 → 未知", yuan(a.into())),
            (None, Some(b)) => format!("未知 → {} 元", yuan(b.into())),
            (None, None) => "未提供".into(),
        };
        format!(
            "{dup}【导入前预检（尚未写入数据库）】\n\
             本方账簿：{}（{}）\n\
             声明期间：{}  |  流水实际期间：{}\n\
             有效行数：{} 行  |  异常：无\n\
             收入合计：{} 笔，{} 元\n\
             支出合计：{} 笔，{} 元\n\
             首尾交易后余额：{bal}\n\
             文件摘要 (SHA-256)：{}\n\
             请核对上述信息后点击「确认写入」，或点击「取消导入」（取消无任何写入）。",
            self.owner,
            if self.owner_name.is_empty() {
                "户名未填"
            } else {
                &self.owner_name
            },
            self.declared_period,
            self.actual_period,
            self.row_count,
            self.inflow_count,
            yuan(self.inflow_total),
            self.outflow_count,
            yuan(self.outflow_total),
            self.hash,
        )
    }
}
fn cell(d: Option<&Data>) -> Res<String> {
    match d {
        None | Some(Data::Empty) => Ok(String::new()),
        Some(Data::String(s)) => Ok(s.trim().into()),
        Some(Data::Int(n)) => Ok(n.to_string()),
        Some(Data::Float(n)) if n.is_finite() && n.abs() < 1e12 => Ok(n.to_string()),
        _ => Err("单元格类型或精度异常".into()),
    }
}
fn account(d: Option<&Data>) -> Res<String> {
    if !matches!(d, None | Some(Data::String(_) | Data::Empty)) {
        return Err("账号必须存为文本".into());
    }
    cell(d)
}
fn amount(s: &str) -> Res<i64> {
    cents(s).ok_or_else(|| "金额格式错误".into())
}
fn day(s: &str) -> Res<NaiveDate> {
    if s.len() != 10 || !s.is_ascii() {
        return Err("日期格式应为 YYYY-MM-DD".into());
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| "日期错误".into())
}
pub fn read(path: &Path, legacy: bool) -> Res<Batch> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err("仅限小样文件".into());
    }
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let mut w: Xlsx<_> = open_workbook_from_rs(Cursor::new(bytes))
        .map_err(|e: calamine::XlsxError| e.to_string())?;
    let mut meta = BTreeMap::new();
    let mut balance = Some(0);
    let mut own = String::new();
    if !legacy {
        let s = w.worksheet_range("来源").map_err(|_| "缺来源表")?;
        if w.worksheet_formula("来源")
            .map_err(|_| "公式读取失败")?
            .rows()
            .flatten()
            .any(|v| !v.is_empty())
        {
            return Err("来源含公式".into());
        }
        for row in s.rows() {
            let k = cell(row.first())?;
            if k.is_empty() {
                continue;
            }
            let val = if k == "本方账号" {
                account(row.get(1))?
            } else {
                cell(row.get(1))?
            };
            if meta.insert(k, val).is_some() {
                return Err("重复来源字段".into());
            }
        }
        for k in META {
            if !meta.contains_key(k) {
                return Err(format!("缺来源字段 {k}"));
            }
        }
        if meta["格式版本"] != "1" || meta["币种"] != "CNY" || meta["金额单位"] != "元" {
            return Err("仅支持 v1 CNY 元".into());
        }
        own = meta["本方账号"].clone();
        if !named(&own) || meta["原件编号"].is_empty() {
            return Err("本方或来源不明".into());
        }
        balance = if meta["期初余额"].is_empty() {
            None
        } else {
            Some(amount(&meta["期初余额"])?)
        };
    }
    let s = w.worksheet_range("流水").map_err(|_| "缺流水表")?;
    if w.worksheet_formula("流水")
        .map_err(|_| "公式读取失败")?
        .rows()
        .flatten()
        .any(|v| !v.is_empty())
    {
        return Err("流水含公式，请提供纯值".into());
    }
    let fields = if legacy {
        vec!["日期", "本方", "对手"]
    } else {
        HEAD.to_vec()
    };
    let normalize = |k: String| {
        if legacy {
            match k.as_str() {
                "记账日" => "日期".into(),
                "账号" => "本方".into(),
                "对手账号" | "交易对方" => "对手".into(),
                "交易后余额" => "余额".into(),
                _ => k,
            }
        } else {
            k
        }
    };
    let mut headers = BTreeMap::new();
    let mut rows = vec![];
    let mut prev = String::new();
    let offset = s.start().map(|p| p.0).unwrap_or(0) as usize;
    for (j, row) in s.rows().enumerate() {
        let line = offset + j + 1;
        if headers.is_empty() {
            let names: Vec<_> = row
                .iter()
                .map(|c| cell(Some(c)).map(&normalize))
                .collect::<Res<_>>()?;
            if fields.iter().all(|h| names.iter().any(|n| n == h)) {
                for (i, k) in names.into_iter().enumerate() {
                    if !k.is_empty() && headers.insert(k, i).is_some() {
                        return Err("重复表头".into());
                    }
                }
                if legacy
                    && (!headers.contains_key("余额")
                        || !(headers.contains_key("有符号金额")
                            ^ (headers.contains_key("贷方") && headers.contains_key("借方"))))
                {
                    return Err("旧表金额列不明确".into());
                }
            } else if !legacy || j >= 15 {
                return Err("未找到唯一完整表头".into());
            }
            continue;
        }
        if row.iter().all(|d| d == &Data::Empty) {
            continue;
        }
        let col = |k: &str| headers.get(k).and_then(|i| row.get(*i));
        let f = |k: &str| cell(col(k));
        let parse = || -> Res<(String, String, String, i64, Option<i64>, String, String)> {
            let (a, b, d, t, x, ab, source, note) = if legacy {
                let x = if headers.contains_key("有符号金额") {
                    amount(&f("有符号金额")?)?
                } else {
                    let credit = f("贷方")?;
                    let debit = f("借方")?;
                    match (credit.is_empty(), debit.is_empty()) {
                        (true, false) => {
                            let v = amount(&debit)?;
                            if v <= 0 {
                                return Err("借方金额应为正".into());
                            }
                            -v
                        }
                        (false, true) => {
                            let v = amount(&credit)?;
                            if v <= 0 {
                                return Err("贷方金额应为正".into());
                            }
                            v
                        }
                        _ => return Err("借贷列冲突".into()),
                    }
                };
                (
                    account(col("本方"))?,
                    account(col("对手"))?,
                    f("日期")?,
                    String::new(),
                    x,
                    f("余额")?,
                    "旧样例".into(),
                    String::new(),
                )
            } else {
                if f("核验状态")? != "已核" {
                    return Err("未核或异常，整批暂缓".into());
                }
                let m = amount(&f("金额")?)?;
                if m <= 0 {
                    return Err("金额须为正".into());
                }
                let x = match f("方向")?.as_str() {
                    "收" => m,
                    "付" => -m,
                    _ => return Err("方向须收或付".into()),
                };
                (
                    own.clone(),
                    account(col("对方账号"))?,
                    f("交易日期")?,
                    f("交易时间")?,
                    x,
                    f("交易后余额")?,
                    if f("原页码")?.is_empty() {
                        format!("{} {} 第{}行", meta["原件编号"], f("原表名")?, f("原行号")?)
                    } else {
                        format!(
                            "{} {} {}行 PDF{}页{}笔",
                            meta["原件编号"],
                            f("原表名")?,
                            f("原行号")?,
                            f("原页码")?,
                            f("页内序号")?
                        )
                    },
                    format!(
                        "{} {} {} {}",
                        meta["本方户名"],
                        f("对方户名")?,
                        f("摘要")?,
                        f("银行参考号")?
                    ),
                )
            };
            if !named(&a) || x == 0 || x == i64::MIN {
                return Err("本方或金额无效".into());
            }
            let date = day(&d)?;
            if !legacy {
                for k in ["查询起日", "查询止日"] {
                    if !meta[k].is_empty() {
                        let bound = day(&meta[k])?;
                        if (k == "查询起日" && date < bound) || (k == "查询止日" && date > bound)
                        {
                            return Err("超出声明期间".into());
                        }
                    }
                }
            }
            let stamp = if t.is_empty() {
                d
            } else {
                if t.len() != 8 || NaiveTime::parse_from_str(&t, "%H:%M:%S").is_err() {
                    return Err("时间错误".into());
                }
                format!("{d} {t}")
            };
            let after = if ab.is_empty() {
                None
            } else {
                Some(amount(&ab)?)
            };
            Ok((a, b, stamp, x, after, source, note))
        };
        let (a, b, stamp, x, after, source, note) =
            parse().map_err(|e| format!("流水第 {line} 行：{e}"))?;
        if !own.is_empty() && a != own {
            return Err("本方变化".into());
        }
        own = a.clone();
        if stamp < prev {
            return Err(format!("第 {line} 行需核对顺序"));
        }
        prev = stamp.clone();
        if let (Some(v), Some(z)) = (balance, after) {
            if v.checked_add(x) != Some(z) {
                return Err(format!("第 {line} 行余额断点"));
            }
        }
        balance = after;
        let (src, dst) = if x > 0 {
            (b, a.clone())
        } else {
            (a.clone(), b)
        };
        rows.push(Row {
            id: format!("{hash}:{line}"),
            owner: a.clone(),
            src,
            dst,
            stamp,
            amount: x.abs(),
            after,
            evidence: format!("{a} 流水!{line} · {source}"),
            note,
        });
    }
    if rows.is_empty() {
        return Err("没有可读取的记录".into());
    }
    let mut inflow_count = 0usize;
    let mut inflow_total = 0i128;
    let mut outflow_count = 0usize;
    let mut outflow_total = 0i128;
    for r in &rows {
        if r.dst == r.owner {
            inflow_count += 1;
            inflow_total += i128::from(r.amount);
        } else {
            outflow_count += 1;
            outflow_total += i128::from(r.amount);
        }
    }
    let declared_period = {
        let start = meta.get("查询起日").map(String::as_str).unwrap_or("");
        let end = meta.get("查询止日").map(String::as_str).unwrap_or("");
        if start.is_empty() && end.is_empty() {
            "未声明".into()
        } else {
            format!(
                "{} ~ {}",
                if start.is_empty() { "未知" } else { start },
                if end.is_empty() { "未知" } else { end }
            )
        }
    };
    let actual_period = format!(
        "{} ~ {}",
        &rows.first().unwrap().stamp[..10],
        &rows.last().unwrap().stamp[..10]
    );
    let summary = BatchSummary {
        hash: hash.clone(),
        owner: own.clone(),
        owner_name: meta.get("本方户名").cloned().unwrap_or_default(),
        declared_period,
        actual_period,
        row_count: rows.len(),
        inflow_count,
        inflow_total,
        outflow_count,
        outflow_total,
        first_balance: rows.first().and_then(|r| r.after),
        last_balance: rows.last().and_then(|r| r.after),
    };
    Ok(Batch {
        hash,
        meta: format!("{meta:?}"),
        rows,
        summary,
    })
}
