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
