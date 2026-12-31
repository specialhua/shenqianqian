use rust_xlsxwriter::Workbook;
use std::path::PathBuf;
use trace_importer::{analyze_file, materialize};
use trace_store::import::{inspect, inspect_standard_workbook, ImportOutcome, IssueSeverity};
use trace_store::Store;

fn tmp_path(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("sqq-p25-store-tests");
    let _ = std::fs::create_dir_all(&dir);
    dir.join(format!("{}-{name}", std::process::id()))
}

#[test]
fn raw_multisheet_xlsx_normalizes_passes_p2_check_deduplicates_and_roundtrips() {
    let raw_path = tmp_path("raw-bank.xlsx");
    let mut wb = Workbook::new();

    // Sheet1: 开户信息
    let s1 = wb.add_worksheet();
    s1.set_name("开户信息").unwrap();
    s1.write_string(0, 0, "户名").unwrap();
    s1.write_string(0, 1, "账号").unwrap();
    s1.write_string(0, 2, "身份证号").unwrap();
    s1.write_string(0, 3, "币种").unwrap();
    s1.write_string(1, 0, "合作社A").unwrap();
    s1.write_string(1, 1, "0062220210010000888").unwrap();
    s1.write_string(1, 2, "330102199001018888").unwrap();
    s1.write_string(1, 3, "人民币").unwrap();

    // Sheet2: 前置抬头 + 倒序借贷分列流水 + 尾部合计 + 1 行科学计数法隔离行
    let s2 = wb.add_worksheet();
    s2.set_name("活期明细").unwrap();
    s2.write_string(0, 0, "银行电子对账单（合成样例）").unwrap();
    s2.write_string(1, 0, "期初余额：0.00").unwrap();
    let hdr = [
        "交易日期",
        "借方发生额",
        "贷方发生额",
        "账户余额",
        "对方账号",
        "对方户名",
        "摘要",
    ];
    for (c, h) in hdr.iter().enumerate() {
        s2.write_string(2, c as u16, *h).unwrap();
    }
    // 倒序数据：6月3日 -> 6月1日
    let rows = [
        [
            "2025-06-03",
            "400000.00",
            "",
            "600000.00",
            "0020000000000000002",
            "单位B",
            "项目款",
        ],
        [
            "2025-06-01",
            "",
            "1000000.00",
            "1000000.00",
            "0010000000000000001",
            "财政F",
            "财政拨款",
        ],
    ];
    for (i, r) in rows.iter().enumerate() {
        for (c, v) in r.iter().enumerate() {
            s2.write_string(3 + i as u32, c as u16, *v).unwrap();
        }
    }
    s2.write_string(5, 0, "合计").unwrap();
    s2.write_string(5, 1, "400000.00").unwrap();
    s2.write_string(5, 2, "1000000.00").unwrap();
    wb.save(&raw_path).unwrap();

    let analysis = analyze_file(&raw_path, None).unwrap();
    assert!(!analysis.is_standard_contract);
    assert!(analysis.detected_reverse_order);
    let plan = analysis.default_plan();
    assert_eq!(plan.owner_account, "0062220210010000888");

    let std_wb = materialize(&analysis, &plan).unwrap();
    let outcome = inspect_standard_workbook(&std_wb);
    let ImportOutcome::Ready(batch) = outcome else {
        panic!("expected Ready batch");
    };
    assert_eq!(batch.rows.len(), 2);
    assert_eq!(batch.summary.owner, "0062220210010000888");
    assert_eq!(batch.summary.inflow_total, 100_000_000);
    assert_eq!(batch.summary.outflow_total, 40_000_000);
    assert!(!batch.summary.balance_chain_unverified);

    // 写入加密库并验证同文件二次导入去重
    let mut db = Store::open(":memory:", "p25-test-key").unwrap();
    assert!(db.add(&batch).unwrap());
    assert!(!db.add(&batch).unwrap());
    assert_eq!(db.rows().unwrap().len(), 2);

    // 导出为标准合同 v1 XLSX，再次经标准 P2 inspect() 校验必须全绿通过
    let exported = tmp_path("raw-bank.standard.xlsx");
    std_wb.export_standard_xlsx(&exported).unwrap();
    let ImportOutcome::Ready(re_batch) = inspect(&exported, false) else {
        panic!("exported standard xlsx must pass strict P2 inspect()");
    };
    assert_eq!(re_batch.rows.len(), 2);
    assert_eq!(re_batch.summary.inflow_total, 100_000_000);
    assert_eq!(re_batch.summary.outflow_total, 40_000_000);

    let _ = std::fs::remove_file(&raw_path);
    let _ = std::fs::remove_file(&exported);
}

#[test]
fn split_card_account_and_extra_clues_persist_into_store_notes_and_exported_xlsx() {
    let raw_path = tmp_path("split-card-clues.xlsx");
    let mut wb = Workbook::new();
    let s1 = wb.add_worksheet();
    s1.set_name("账户信息").unwrap();
    for (c, (k, v)) in [
        ("账户名称", "合成户主甲"),
        ("账号", "6228480000000009999"),
        ("借记卡主账户账号", "110000000000009999"),
        ("币种", "人民币"),
    ]
    .iter()
    .enumerate()
    {
        s1.write_string(0, c as u16, *k).unwrap();
        s1.write_string(1, c as u16, *v).unwrap();
    }
    let s2 = wb.add_worksheet();
    s2.set_name("交易明细").unwrap();
    let hdr = [
        "交易日期",
        "账号",
        "交易卡号",
        "借贷方向",
        "交易金额",
        "账户余额",
        "对方账号",
        "对方户名",
        "对方行名",
        "摘要",
        "交易渠道",
        "扩充备注",
        "商户名称",
        "IP地址",
    ];
    for (c, h) in hdr.iter().enumerate() {
        s2.write_string(0, c as u16, *h).unwrap();
    }
    let row1 = [
        "2025-06-01",
        "6228480000000009999",
        "6228480000000009999",
        "贷",
        "50000.00",
        "50000.00",
        "ACCT-F",
        "财政",
        "示例行",
        "补助",
        "网银",
        "财政专项",
        "示例商户",
        "10.1.1.1",
    ];
    for (c, v) in row1.iter().enumerate() {
        s2.write_string(1, c as u16, *v).unwrap();
    }
    wb.save(&raw_path).unwrap();

    let analysis = analyze_file(&raw_path, None).unwrap();
    let plan = analysis.default_plan();
    assert_eq!(plan.owner_account, "110000000000009999");
    assert_eq!(plan.owner_cards, "6228480000000009999");
    let std_wb = materialize(&analysis, &plan).unwrap();
    let ImportOutcome::Ready(batch) = inspect_standard_workbook(&std_wb) else {
        panic!("expected Ready batch");
    };
    assert_eq!(batch.rows.len(), 1);
    let note = &batch.rows[0].note;
    assert!(note.contains("卡号=6228480000000009999"));
    assert!(note.contains("对方行=示例行"));
    assert!(note.contains("交易渠道=网银"));
    assert!(note.contains("扩充备注=财政专项"));
    assert!(note.contains("商户名称=示例商户"));
    assert!(note.contains("IP地址=10.1.1.1"));

    let exported = tmp_path("split-card-clues.standard.xlsx");
    std_wb.export_standard_xlsx(&exported).unwrap();
    let ImportOutcome::Ready(re_batch) = inspect(&exported, false) else {
        panic!("exported standard xlsx with extra clues must pass strict P2 inspect()");
    };
    assert!(re_batch.rows[0].note.contains("扩展线索"));
    assert!(re_batch.rows[0].note.contains("商户名称=示例商户"));

    let _ = std::fs::remove_file(&raw_path);
    let _ = std::fs::remove_file(&exported);
}

#[test]
fn blank_card_interest_rows_and_red_ink_reversals_pass_balance_proof() {
    // 1. 单账号下 2 张卡号 + 1 行空卡号结息流水 + 1 笔借方冲正(-5000: 10000 -> 15000) + 1 笔贷方冲正(-2000: 15000 -> 13000)
    let csv = "\
本方账号,110000000000001234,本方户名,合成户主乙\n\
交易日期,交易卡号,借贷方向,交易金额,账户余额,对方账号,摘要\n\
2025-06-01,6228000000000001111,贷,15000.00,15000.00,ACCT-F,财政入账\n\
2025-06-02,6228000000000002222,借,5000.00,10000.00,ACCT-B,原支出\n\
2025-06-02,6228000000000002222,借,-5000.00,15000.00,ACCT-B,冲正\n\
2025-06-03,6228000000000001111,贷,-2000.00,13000.00,ACCT-F,贷方冲正\n\
2025-06-21,,贷,12.34,13012.34,,季度结息\n";
    let p = tmp_path("blank-card-and-reversal.csv");
    std::fs::write(&p, csv).unwrap();

    let analysis = analyze_file(&p, None).unwrap();
    assert_eq!(analysis.distinct_self_cards.len(), 2);
    assert_eq!(analysis.blank_self_card_rows, 1);
    assert!(analysis.requires_multi_card_confirmation);
    let mut plan = analysis.default_plan();
    assert!(!plan.confirm_multi_card_merge);
    assert!(
        plan.owner_cards.is_empty(),
        "未确认多卡默认关联卡输入必须清空，仅在报告中显示候选"
    );
    let report = analysis.format_report(&plan);
    assert!(report.contains("无卡/空卡号流水：1 行"));
    assert!(report.contains("多卡合账待确认"));
    assert!(report.contains("6228000000000001111"));
    assert!(report.contains("6228000000000002222"));

    // P2.6 ② 红线反例：多卡未获人工确认前，严禁自动合账（必须全批阻断 UNCONFIRMED_MULTI_CARD 且禁止导出）
    let sw_unconfirmed = materialize(&analysis, &plan).unwrap();
    match inspect_standard_workbook(&sw_unconfirmed) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues.iter().any(|i| i.code == "UNCONFIRMED_MULTI_CARD"));
        }
        ImportOutcome::Ready(_) => panic!("未确认多卡绝不可自动合账"),
    }
    assert!(sw_unconfirmed
        .export_standard_xlsx(&tmp_path("unconfirmed-multi.xlsx"))
        .is_err());

    // 审计人员核对候选并显式填入全部关联卡号、确认多卡归属同一主账号后，余额链与冲正、无卡结息均通过
    plan.owner_cards = "6228000000000001111, 6228000000000002222".into();
    plan.confirm_multi_card_merge = true;
    let std_wb = materialize(&analysis, &plan).unwrap();
    let ImportOutcome::Ready(batch) = inspect_standard_workbook(&std_wb) else {
        panic!(
            "expected Ready batch with passing balance proof on reversals and blank-card interest"
        );
    };
    assert_eq!(batch.rows.len(), 5);
    assert!(!batch.summary.balance_chain_unverified);
    // 第3行：借方红字冲正 -> 实际资金回冲（收 5000，余额 10000 -> 15000）
    assert_eq!(batch.rows[2].dst, "110000000000001234");
    assert_eq!(batch.rows[2].amount, 500_000);
    assert!(batch.rows[2].note.contains("冲正红字=借方负数(-5000.00)"));
    // 第4行：贷方红字冲正 -> 实际资金减少（付 2000，余额 15000 -> 13000）
    assert_eq!(batch.rows[3].src, "110000000000001234");
    assert_eq!(batch.rows[3].amount, 200_000);
    assert!(batch.rows[3].note.contains("冲正红字=贷方负数(-2000.00)"));
    // 第5行：空卡号结息 -> 明确标记 卡号=(无卡/主账户)，归属主账号不漏账
    assert_eq!(batch.rows[4].dst, "110000000000001234");
    assert!(batch.rows[4].note.contains("卡号=(无卡/主账户)"));

    // 2. 冲正行如果余额确实错账（10000 + 5000 应为 15000，实值为 14000），仍必须触发 BALANCE_BREAK 全批暂缓
    let csv_bad = "\
本方账号,110000000000001234\n\
交易日期,借贷方向,交易金额,账户余额,对方账号,摘要\n\
2025-06-01,贷,10000.00,10000.00,ACCT-F,入账\n\
2025-06-02,借,-5000.00,14000.00,ACCT-B,冲正\n";
    let p_bad = tmp_path("bad-reversal.csv");
    std::fs::write(&p_bad, csv_bad).unwrap();
    let a_bad = analyze_file(&p_bad, None).unwrap();
    let sw_bad = materialize(&a_bad, &a_bad.default_plan()).unwrap();
    match inspect_standard_workbook(&sw_bad) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues.iter().any(|i| i.code == "BALANCE_BREAK"));
        }
        ImportOutcome::Ready(_) => panic!("expected BALANCE_BREAK on wrong reversal balance"),
    }

    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_file(&p_bad);
}

#[test]
fn same_day_interest_interleaving_reconciles_by_balance_chain_and_catches_real_breaks() {
    // 复现真实银行同日乱序：日终结息（时间 00:00:00 或空、空卡号）插在现金支取与 ATM 取款之间：
    //   原第3行：卡号1234 现金支取 借 2000.00 -> 余额 53112.03
    //   原第4行：(空卡号) 结息    贷   27.43 -> 余额 48139.46  (实际发生在 ATM 取款之后！)
    //   原第5行：卡号1234 ATM取款 借 5000.00 -> 余额 48112.03
    // 真实余额链：53112.03 - 5000.00 = 48112.03 -> + 27.43 = 48139.46
    let csv = "\
本方账号,110000000000001234,本方户名,合成户主丙\n\
交易日期,交易时间,交易卡号,借贷方向,交易金额,账户余额,摘要\n\
2025-06-21,09:30:00,6228000000000001234,借,2000.00,53112.03,现金支取\n\
2025-06-21,00:00:00,,贷,27.43,48139.46,结息\n\
2025-06-21,14:20:00,6228000000000001234,借,5000.00,48112.03,ATM取款\n\
2025-06-22,10:00:00,6228000000000001234,借,139.46,48000.00,次日消费\n";
    let p = tmp_path("same-day-interest-interleave.csv");
    std::fs::write(&p, csv).unwrap();

    let analysis = analyze_file(&p, None).unwrap();
    let std_wb = materialize(&analysis, &analysis.default_plan()).unwrap();
    let ImportOutcome::Ready(batch) = inspect_standard_workbook(&std_wb) else {
        panic!("expected same-day balance chain reconciliation to succeed");
    };
    assert_eq!(batch.rows.len(), 4);
    assert_eq!(batch.summary.reconciled_days.len(), 1);
    assert!(batch.summary.reconciled_days[0].contains("2025-06-21"));
    assert!(batch.summary.reconciled_days[0].contains("第3行 → 第5行 → 第4行"));
    // 闭环重排后的行序：现金支取(53112.03) -> ATM取款(48112.03) -> 结息(48139.46) -> 次日消费(48000.00)
    assert_eq!(batch.rows[0].after, Some(5_311_203));
    assert_eq!(batch.rows[1].after, Some(4_811_203));
    assert_eq!(batch.rows[2].after, Some(4_813_946));
    assert!(batch.rows[2].note.contains("卡号=(无卡/主账户)"));
    assert_eq!(batch.rows[3].after, Some(4_800_000));
    // 保留各自原始物理行号与原序/时间/账面序分离
    assert!(batch.rows[1].evidence.contains("CSV!5"));
    assert!(batch.rows[2].evidence.contains("CSV!4"));
    assert_eq!(
        batch.rows.iter().map(|r| r.orig_seq).collect::<Vec<_>>(),
        vec![1, 3, 2, 4]
    );
    assert_eq!(
        batch.rows.iter().map(|r| r.ledger_seq).collect::<Vec<_>>(),
        vec![Some(1), Some(2), Some(3), Some(4)]
    );

    // P2.6 ③ 核心回归：将 27.43 结息乱序样例导出为标准合同 XLSX 后用 inspect() 重读，
    // 与内存直检走同一套质检与余额链引擎，绝不再错报 27.43 的 ORDER_ANOMALY 或 BALANCE_BREAK！
    let exported = tmp_path("same-day-interest-interleave.standard.xlsx");
    std_wb.export_standard_xlsx(&exported).unwrap();
    let ImportOutcome::Ready(re_batch) = inspect(&exported, false) else {
        panic!("结息样例导出标准 XLSX 重读必须通过，不能再错报 27.43");
    };
    assert_eq!(re_batch.rows.len(), 4);
    assert_eq!(re_batch.summary.reconciled_days.len(), 1);
    assert_eq!(
        re_batch.rows.iter().map(|r| r.after).collect::<Vec<_>>(),
        vec![
            Some(5_311_203),
            Some(4_811_203),
            Some(4_813_946),
            Some(4_800_000)
        ]
    );
    assert_eq!(
        re_batch.rows.iter().map(|r| r.orig_seq).collect::<Vec<_>>(),
        vec![1, 3, 2, 4]
    );
    assert_eq!(
        re_batch
            .rows
            .iter()
            .map(|r| r.ledger_seq)
            .collect::<Vec<_>>(),
        vec![Some(1), Some(2), Some(3), Some(4)]
    );
    let _ = std::fs::remove_file(&exported);

    // 反例：若同日内余额确实差 1 分钱（48112.02），绝不能闭环放行，必须全批暂缓
    let csv_broken = csv.replace("48112.03", "48112.02");
    let p_bad = tmp_path("same-day-interest-broken.csv");
    std::fs::write(&p_bad, csv_broken).unwrap();
    let a_bad = analyze_file(&p_bad, None).unwrap();
    let sw_bad = materialize(&a_bad, &a_bad.default_plan()).unwrap();
    match inspect_standard_workbook(&sw_bad) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues.iter().any(|i| i.code == "BALANCE_BREAK"));
        }
        ImportOutcome::Ready(_) => panic!("expected BALANCE_BREAK on 1-cent discrepancy"),
    }

    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_file(&p_bad);
}

#[test]
fn raw_csv_with_balance_break_or_formula_triggers_batch_hold() {
    // 1. 余额断点必须触发全批暂缓
    let csv_bad_bal = "\
本方账号,ACCT-CSV\n\
交易日期,收付标志,交易金额,账户余额,对方账号\n\
2025-06-01,收入,1000.00,1000.00,ACCT-F\n\
2025-06-02,支出,300.00,500.00,ACCT-B\n";
    let p_bal = tmp_path("bad-bal.csv");
    std::fs::write(&p_bal, csv_bad_bal).unwrap();
    let a1 = analyze_file(&p_bal, None).unwrap();
    let sw1 = materialize(&a1, &a1.default_plan()).unwrap();
    match inspect_standard_workbook(&sw1) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues
                .iter()
                .any(|i| i.code == "BALANCE_BREAK" && i.severity == IssueSeverity::BatchHold));
        }
        ImportOutcome::Ready(_) => panic!("expected BALANCE_BREAK batch hold"),
    }

    // 2. CSV 含未固化公式单元格（=SUM(...)）必须触发全批暂缓
    let csv_formula = "\
本方账号,ACCT-CSV\n\
交易日期,收付标志,交易金额,账户余额,对方账号\n\
2025-06-01,收入,=500+500,1000.00,ACCT-F\n";
    let p_form = tmp_path("formula.csv");
    std::fs::write(&p_form, csv_formula).unwrap();
    let a2 = analyze_file(&p_form, None).unwrap();
    let sw2 = materialize(&a2, &a2.default_plan()).unwrap();
    match inspect_standard_workbook(&sw2) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues
                .iter()
                .any(|i| i.code == "FORMULA_CELL" && i.severity == IssueSeverity::BatchHold));
        }
        ImportOutcome::Ready(_) => panic!("expected FORMULA_CELL batch hold"),
    }

    let _ = std::fs::remove_file(&p_bal);
    let _ = std::fs::remove_file(&p_form);
}
