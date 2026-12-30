//! P2 识别质量与隔离待核测试集：
//! 覆盖调列、重复列、19位账号（文本前导零 vs 数值失真）、文本科学计数、同日缺时、公式、余额断点、未核 OCR。
//! 全部使用合成数据与独立预期断言，绝不向解析器提供预置答案。

use rust_xlsxwriter::Workbook;
use std::path::PathBuf;
use trace_store::import::{inspect, ImportOutcome, IssueSeverity, HEAD, META};

fn temp_xlsx(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "sqq-p2-{tag}-{}-{}.xlsx",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn write_meta(w: &mut Workbook, owner: &str, open_bal: &str) {
    let s = w.add_worksheet();
    s.set_name("来源").unwrap();
    let vals = [
        "1",
        owner,
        "合成测试户",
        "CNY",
        "元",
        "扫描PDF",
        "DOC-P2",
        "fake-sha",
        "ocr-v1",
        "2025-06-01",
        "2025-06-30",
        open_bal,
        "合成测试",
    ];
    for (i, k) in META.iter().enumerate() {
        s.write_string(i as u32, 0, *k).unwrap();
        s.write_string(i as u32, 1, vals[i]).unwrap();
    }
}

#[test]
fn reordered_columns_and_19_digit_leading_zero_text_account_succeed() {
    let path = temp_xlsx("reordered-19digit");
    let mut w = Workbook::new();
    let own = "0012345678901234567"; // 19 位带前导零文本账号
    let other = "0098765432109876543"; // 19 位带前导零对手账号
    write_meta(&mut w, own, "0");

    // 故意打乱 14 列顺序
    let shuffled = [
        "核验状态",
        "摘要",
        "对方账号",
        "金额",
        "方向",
        "交易日期",
        "交易后余额",
        "交易时间",
        "对方户名",
        "银行参考号",
        "原表名",
        "原行号",
        "原页码",
        "页内序号",
    ];
    assert_eq!(shuffled.len(), HEAD.len());
    let s = w.add_worksheet();
    s.set_name("流水").unwrap();
    for (c, h) in shuffled.iter().enumerate() {
        s.write_string(0, c as u16, *h).unwrap();
    }
    let row = [
        "已核",
        "测试调列与19位前导零",
        other,
        "100000.00",
        "收",
        "2025-06-01",
        "100000.00",
        "09:15:30",
        "对手户",
        "REF-1",
        "表1",
        "2",
        "1",
        "1",
    ];
    for (c, v) in row.iter().enumerate() {
        s.write_string(1, c as u16, *v).unwrap();
    }
    w.save(&path).unwrap();

    let ImportOutcome::Ready(batch) = inspect(&path, false) else {
        panic!("调列 + 19 位前导零文本账号应正常通过");
    };
    assert_eq!(batch.rows.len(), 1);
    assert!(batch.quarantined.is_empty());
    assert_eq!(batch.rows[0].owner, own);
    assert_eq!(batch.rows[0].src, other);
    assert_eq!(batch.rows[0].dst, own);
    assert_eq!(batch.rows[0].amount, 10_000_000);

    let _ = std::fs::remove_file(&path);
}

#[test]
fn duplicate_header_triggers_batch_hold_with_exact_location() {
    let path = temp_xlsx("dup-header");
    let mut w = Workbook::new();
    write_meta(&mut w, "A", "0");
    let s = w.add_worksheet();
    s.set_name("流水").unwrap();
    for (c, h) in HEAD.iter().enumerate() {
        s.write_string(0, c as u16, *h).unwrap();
    }
    // 第 15 列重复写一个「金额」
    s.write_string(0, HEAD.len() as u16, "金额").unwrap();
    w.save(&path).unwrap();

    let ImportOutcome::Held { issues, .. } = inspect(&path, false) else {
        panic!("重复列必须触发全批暂缓");
    };
    let dup = issues
        .iter()
        .find(|i| i.code == "DUPLICATE_HEADER")
        .expect("应报告 DUPLICATE_HEADER");
    assert_eq!(dup.sheet, "流水");
    assert_eq!(dup.row, 1);
    assert_eq!(dup.col, "金额");
    assert_eq!(dup.severity, IssueSeverity::BatchHold);

    let _ = std::fs::remove_file(&path);
}

#[test]
fn numeric_19_digit_account_and_scientific_notation_are_rejected_or_quarantined() {
    // 1. 来源表本方账号写成数值型 19 位卡号 -> 全批暂缓（NUMERIC_LONG_ACCOUNT）
    let path_own = temp_xlsx("num-own-19");
    {
        let mut w = Workbook::new();
        let s = w.add_worksheet();
        s.set_name("来源").unwrap();
        let vals = [
            "1",
            "PLACEHOLDER",
            "测试",
            "CNY",
            "元",
            "银行表格",
            "D1",
            "",
            "1",
            "2025-06-01",
            "2025-06-30",
            "0",
            "",
        ];
        for (i, k) in META.iter().enumerate() {
            s.write_string(i as u32, 0, *k).unwrap();
            if *k == "本方账号" {
                s.write_number(i as u32, 1, 6222021234567890123.0).unwrap();
            } else {
                s.write_string(i as u32, 1, vals[i]).unwrap();
            }
        }
        let s2 = w.add_worksheet();
        s2.set_name("流水").unwrap();
        for (c, h) in HEAD.iter().enumerate() {
            s2.write_string(0, c as u16, *h).unwrap();
        }
        w.save(&path_own).unwrap();
    }
    let ImportOutcome::Held { issues, .. } = inspect(&path_own, false) else {
        panic!("本方数值型长账号必须全批暂缓");
    };
    let hit = issues
        .iter()
        .find(|i| i.code == "NUMERIC_LONG_ACCOUNT")
        .expect("应报告 NUMERIC_LONG_ACCOUNT");
    assert_eq!(hit.sheet, "来源");
    assert_eq!(hit.row, 2);
    assert_eq!(hit.col, "本方账号");
    let _ = std::fs::remove_file(&path_own);

    // 2. 流水表内：第 2 行正常，第 3 行对方账号为数值型 19 位长卡号，第 4 行对方账号为文本科学计数法 -> 逐行隔离待核
    let path_rows = temp_xlsx("row-sci-num");
    {
        let mut w = Workbook::new();
        write_meta(&mut w, "A", "0");
        let s = w.add_worksheet();
        s.set_name("流水").unwrap();
        for (c, h) in HEAD.iter().enumerate() {
            s.write_string(0, c as u16, *h).unwrap();
        }
        let write_row = |s: &mut rust_xlsxwriter::Worksheet,
                         r: u32,
                         other: Option<&str>,
                         num: Option<f64>,
                         amt: &str,
                         bal: &str| {
            let cells = [
                "2025-06-01",
                "10:00:00",
                "收",
                amt,
                bal,
                other.unwrap_or(""),
                "对手",
                "",
                "测试",
                "原表",
                &(r + 1).to_string(),
                "",
                "",
                "已核",
            ];
            for (c, v) in cells.iter().enumerate() {
                if c == 5 {
                    if let Some(n) = num {
                        s.write_number(r, c as u16, n).unwrap();
                        continue;
                    }
                }
                s.write_string(r, c as u16, *v).unwrap();
            }
        };
        write_row(s, 1, Some("F"), None, "100", "100");
        write_row(s, 2, None, Some(6222021234567890123.0), "200", "300");
        write_row(s, 3, Some("6.22202E+18"), None, "300", "600");
        w.save(&path_rows).unwrap();
    }

    let ImportOutcome::Ready(batch) = inspect(&path_rows, false) else {
        panic!("行级账号失真应逐行隔离待核，而非静默丢弃");
    };
    assert_eq!(batch.rows.len(), 1);
    assert_eq!(batch.quarantined.len(), 2);
    assert!(batch.summary.balance_chain_unverified);

    let q_num = &batch.quarantined[0];
    assert_eq!(
        (
            q_num.sheet.as_str(),
            q_num.line,
            q_num.col.as_str(),
            q_num.code.as_str()
        ),
        ("流水", 3, "对方账号", "NUMERIC_LONG_ACCOUNT")
    );
    let q_sci = &batch.quarantined[1];
    assert_eq!(
        (
            q_sci.sheet.as_str(),
            q_sci.line,
            q_sci.col.as_str(),
            q_sci.code.as_str()
        ),
        ("流水", 4, "对方账号", "SCIENTIFIC_NOTATION")
    );
    assert_eq!(q_sci.raw_value, "6.22202E+18");
    let _ = std::fs::remove_file(&path_rows);
}

#[test]
fn same_day_missing_time_preserves_date_precision_without_zero_padding() {
    let path = temp_xlsx("missing-time");
    let mut w = Workbook::new();
    write_meta(&mut w, "A", "0");
    let s = w.add_worksheet();
    s.set_name("流水").unwrap();
    for (c, h) in HEAD.iter().enumerate() {
        s.write_string(0, c as u16, *h).unwrap();
    }
    // 同日：第 2 行有时间 14:00:00，第 3 行缺时间（禁止补 00:00:00 也不能误报倒序），第 4 行有时间 15:00:00
    let data = [
        ("2025-06-02", "14:00:00", "收", "100", "100", "F"),
        ("2025-06-02", "", "付", "30", "70", "B"),
        ("2025-06-02", "15:00:00", "付", "20", "50", "C"),
    ];
    for (idx, (d, t, dir, amt, bal, other)) in data.iter().enumerate() {
        let r = (idx + 1) as u32;
        let vals = [
            *d,
            *t,
            *dir,
            *amt,
            *bal,
            *other,
            "",
            "",
            "缺时测试",
            "表1",
            &(r + 1).to_string(),
            "",
            "",
            "已核",
        ];
        for (c, v) in vals.iter().enumerate() {
            s.write_string(r, c as u16, *v).unwrap();
        }
    }
    w.save(&path).unwrap();

    let ImportOutcome::Ready(batch) = inspect(&path, false) else {
        panic!("同日缺时应保留日期精度并正常读入");
    };
    assert_eq!(batch.rows.len(), 3);
    assert_eq!(batch.rows[0].stamp, "2025-06-02 14:00:00");
    assert_eq!(batch.rows[1].stamp, "2025-06-02");
    assert!(!batch.rows[1].stamp.contains("00:00:00"));
    assert_eq!(batch.rows[2].stamp, "2025-06-02 15:00:00");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn formula_cell_triggers_batch_hold_with_cell_location() {
    let path = temp_xlsx("formula");
    let mut w = Workbook::new();
    write_meta(&mut w, "A", "0");
    let s = w.add_worksheet();
    s.set_name("流水").unwrap();
    for (c, h) in HEAD.iter().enumerate() {
        s.write_string(0, c as u16, *h).unwrap();
    }
    let vals = [
        "2025-06-01",
        "10:00:00",
        "收",
        "100",
        "",
        "F",
        "",
        "",
        "",
        "原表",
        "2",
        "",
        "",
        "已核",
    ];
    for (c, v) in vals.iter().enumerate() {
        if c == 4 {
            s.write_formula(1, c as u16, "=D2+0").unwrap();
        } else {
            s.write_string(1, c as u16, *v).unwrap();
        }
    }
    w.save(&path).unwrap();

    let ImportOutcome::Held { issues, .. } = inspect(&path, false) else {
        panic!("含公式单元格必须触发全批暂缓");
    };
    let hit = issues
        .iter()
        .find(|i| i.code == "FORMULA_CELL")
        .expect("应报告 FORMULA_CELL");
    assert_eq!(hit.sheet, "流水");
    assert_eq!(hit.row, 2);
    assert_eq!(hit.col, "交易后余额");
    assert!(hit.raw_value.contains("D2+0"));
    assert_eq!(hit.severity, IssueSeverity::BatchHold);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn balance_break_reports_prev_expected_actual_and_diff() {
    let path = temp_xlsx("balance-break");
    let mut w = Workbook::new();
    write_meta(&mut w, "A", "100");
    let s = w.add_worksheet();
    s.set_name("流水").unwrap();
    for (c, h) in HEAD.iter().enumerate() {
        s.write_string(0, c as u16, *h).unwrap();
    }
    // 期初 100，付 40，预期 60，故意写实值 55（差额 -5）
    let vals = [
        "2025-06-01",
        "10:00:00",
        "付",
        "40",
        "55",
        "B",
        "",
        "",
        "断点",
        "原表",
        "2",
        "",
        "",
        "已核",
    ];
    for (c, v) in vals.iter().enumerate() {
        s.write_string(1, c as u16, *v).unwrap();
    }
    w.save(&path).unwrap();

    let ImportOutcome::Held { issues, .. } = inspect(&path, false) else {
        panic!("余额断点必须触发全批暂缓");
    };
    let hit = issues
        .iter()
        .find(|i| i.code == "BALANCE_BREAK")
        .expect("应报告 BALANCE_BREAK");
    assert_eq!(hit.sheet, "流水");
    assert_eq!(hit.row, 2);
    assert_eq!(hit.col, "交易后余额");
    assert_eq!(hit.raw_value, "55.00");
    assert!(hit.detail.contains("前值=100.00"));
    assert!(hit.detail.contains("预期=60.00"));
    assert!(hit.detail.contains("实值=55.00"));
    assert!(hit.detail.contains("差额=-5.00"));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn unverified_ocr_rows_are_quarantined_separately_from_verified_rows() {
    let path = temp_xlsx("unverified-ocr");
    let mut w = Workbook::new();
    write_meta(&mut w, "A", "0");
    let s = w.add_worksheet();
    s.set_name("流水").unwrap();
    for (c, h) in HEAD.iter().enumerate() {
        s.write_string(0, c as u16, *h).unwrap();
    }
    let rows = [
        (
            "2025-06-01",
            "10:00:00",
            "收",
            "100",
            "100",
            "F",
            "1",
            "1",
            "已核",
        ),
        (
            "2025-06-02",
            "11:00:00",
            "付",
            "60",
            "40",
            "B",
            "1",
            "2",
            "未核",
        ),
        (
            "2025-06-03",
            "12:00:00",
            "付",
            "10",
            "30",
            "C",
            "2",
            "1",
            "已核",
        ),
    ];
    for (idx, (d, t, dir, amt, bal, other, pg, seq, st)) in rows.iter().enumerate() {
        let r = (idx + 1) as u32;
        let vals = [
            *d,
            *t,
            *dir,
            *amt,
            *bal,
            *other,
            "",
            "",
            "OCR测试",
            "PDF",
            &(r + 1).to_string(),
            *pg,
            *seq,
            *st,
        ];
        for (c, v) in vals.iter().enumerate() {
            s.write_string(r, c as u16, *v).unwrap();
        }
    }
    w.save(&path).unwrap();

    let ImportOutcome::Ready(batch) = inspect(&path, false) else {
        panic!("未核 OCR 行应逐行隔离待核，不阻断同批已核行");
    };
    assert_eq!(batch.rows.len(), 2);
    assert_eq!(batch.quarantined.len(), 1);
    assert!(batch.summary.balance_chain_unverified);
    let q = &batch.quarantined[0];
    assert_eq!(q.sheet, "流水");
    assert_eq!(q.line, 3);
    assert_eq!(q.col, "核验状态");
    assert_eq!(q.code, "UNVERIFIED_OCR");
    assert_eq!(q.raw_value, "未核");
    assert_eq!(batch.issues[0].severity, IssueSeverity::RowQuarantine);

    // 验证隔离行持久化与删除批次级联清理
    let db_path = temp_xlsx("quarantine-db");
    {
        let mut db = trace_store::Store::create_new(db_path.to_str().unwrap(), "p2-key").unwrap();
        assert!(db.add(&batch).unwrap());
        assert_eq!(db.rows().unwrap().len(), 2);
        assert_eq!(db.quarantined().unwrap().len(), 1);
    }
    {
        let mut db =
            trace_store::Store::open_existing(db_path.to_str().unwrap(), "p2-key").unwrap();
        let qs = db.quarantined().unwrap();
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].code, "UNVERIFIED_OCR");
        db.delete(&batch.hash).unwrap();
        assert!(db.quarantined().unwrap().is_empty());
    }
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn multi_candidate_decisions_with_reason_distinct_and_undo_persist() {
    let path_a = temp_xlsx("mc-a");
    let path_b = temp_xlsx("mc-b");
    let db_path = temp_xlsx("mc-db");

    // 构造 A 同日两笔各 10 万给 B，B 同日两笔各 10 万收 A -> 2×2 四组候选并列
    let write_two =
        |path: &PathBuf, owner: &str, dir: &str, other: &str, bal1: &str, bal2: &str| {
            let mut w = Workbook::new();
            write_meta(&mut w, owner, if dir == "付" { "200000" } else { "0" });
            let s = w.add_worksheet();
            s.set_name("流水").unwrap();
            for (c, h) in HEAD.iter().enumerate() {
                s.write_string(0, c as u16, *h).unwrap();
            }
            for (idx, bal) in [bal1, bal2].iter().enumerate() {
                let r = (idx + 1) as u32;
                let vals = [
                    "2025-06-01",
                    "10:00:00",
                    dir,
                    "100000",
                    *bal,
                    other,
                    "",
                    &format!("REF-{owner}-{r}"),
                    "同日同额两笔",
                    "表1",
                    &(r + 1).to_string(),
                    "",
                    "",
                    "已核",
                ];
                for (c, v) in vals.iter().enumerate() {
                    s.write_string(r, c as u16, *v).unwrap();
                }
            }
            w.save(path).unwrap();
        };
    write_two(&path_a, "A", "付", "B", "100000", "0");
    write_two(&path_b, "B", "收", "A", "100000", "200000");

    let ba = trace_store::import::read(&path_a, false).unwrap();
    let bb = trace_store::import::read(&path_b, false).unwrap();
    {
        let mut db = trace_store::Store::create_new(db_path.to_str().unwrap(), "p2-key").unwrap();
        db.add(&ba).unwrap();
        db.add(&bb).unwrap();
        // 四组候选并列，绝不抢占
        let cands = db.candidates().unwrap();
        assert_eq!(cands.len(), 4);
        assert!(db.view().unwrap().iter().all(|e| e.pending));

        // 任选第 2 组候选（交叉配对）确认并保存理由
        let chosen = cands[1].clone();
        db.decide(
            &chosen.a,
            &chosen.b,
            trace_core::ReviewKind::Confirmed,
            "核对银行回单一致",
        )
        .unwrap();
        assert_eq!(db.candidates().unwrap().len(), 1);

        // 把剩余那组标为不同笔并保存理由 -> 无未决候选
        let rem = db.candidates().unwrap()[0].clone();
        db.decide(
            &rem.a,
            &rem.b,
            trace_core::ReviewKind::Distinct,
            "凭证号不匹配属不同笔",
        )
        .unwrap();
        assert!(db.candidates().unwrap().is_empty());
        assert_eq!(db.decisions().unwrap().len(), 2);
    }

    // 重开后验证复核理由持久化，以及撤销功能恢复未决
    {
        let mut db =
            trace_store::Store::open_existing(db_path.to_str().unwrap(), "p2-key").unwrap();
        let ds = db.decisions().unwrap();
        assert_eq!(ds.len(), 2);
        assert!(
            ds.iter()
                .any(|d| d.reason == "核对银行回单一致"
                    && d.kind == trace_core::ReviewKind::Confirmed)
        );
        assert!(ds
            .iter()
            .any(|d| d.reason == "凭证号不匹配属不同笔"
                && d.kind == trace_core::ReviewKind::Distinct));

        // 撤销全部决定 -> 恢复 4 组候选
        for d in ds {
            db.undo_decision(&d.a, &d.b).unwrap();
        }
        assert_eq!(db.candidates().unwrap().len(), 4);
    }

    let _ = std::fs::remove_file(&path_a);
    let _ = std::fs::remove_file(&path_b);
    let _ = std::fs::remove_file(&db_path);
}
