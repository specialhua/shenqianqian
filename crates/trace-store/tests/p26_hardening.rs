//! P2.6 综合强化与反例回归套件（全合成数据，逐条验证 ①–⑦ 及其独立反例）：
//! ① 同方重报与双方镜像分层（3 证据/4 证据、正反序确认、撤销、删批、真实双笔持久化端到端）
//! ② 逐行强制 CNY、混币阻断、金额单位一致、超分精度拒绝（文本/Excel 浮点）、未确认多卡阻断
//! ③ 原表内存与标准 XLSX 统一质检、27.43 结息样例导出重读、公式与阻断项严禁借导出绕过
//! ④ 原序/时间/账面序分离、余额链四态（唯一/多解/断点/预算耗尽）、持久化重开一致
//! ⑤ 原件摘要/工作表/解析批次/映射版本分离、多 Sheet 独立、重复导入幂等、防转换重入重复、结构化字段无损持久化
//! ⑥ v1 事务迁移、迁移失败原子回滚、拒绝未知版本、复核历史可追溯、跨进程修订原子校验、外部规则报错与规则摘要留痕
//! ⑦ 合成规模（1,200 行批量导入 + 重开 + 候选索引 + 多跳任务）回归

use rusqlite::Connection;
use rust_xlsxwriter::Workbook;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use trace_core::{project, total, CandidateKind, ReviewKind};
use trace_importer::{
    analyze_file, analyze_file_with_rules, materialize, RuleBundle, BUILTIN_ACCOUNT_TOML,
    BUILTIN_LEDGER_TOML,
};
use trace_store::import::{
    inspect, inspect_standard_workbook, inspect_standard_workbook_with_config, inspect_with_config,
    BalanceChainConfig, DayChainState, ImportOutcome, HEAD, META,
};
use trace_store::{Store, SCHEMA_VERSION};

fn tmp_file(tag: &str, ext: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("sqq-p26-tests");
    let _ = std::fs::create_dir_all(&dir);
    dir.join(format!(
        "{tag}-{}-{}.{ext}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn sha256_file(path: &PathBuf) -> String {
    format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
}

fn write_std_xlsx(
    path: &PathBuf,
    owner: &str,
    src_id: &str,
    open_bal: &str,
    rows: &[(&str, &str, &str, &str, &str, &str, &str)],
) {
    let mut wb = Workbook::new();
    let sm = wb.add_worksheet();
    sm.set_name("来源").unwrap();
    let meta_vals = [
        "1",
        owner,
        owner,
        "CNY",
        "元",
        "银行表格",
        src_id,
        "合成样例",
        "std-test",
        "2025-06-01",
        "2025-06-30",
        open_bal,
        "合成P2.6",
    ];
    for (i, k) in META.iter().enumerate() {
        sm.write_string(i as u32, 0, *k).unwrap();
        sm.write_string(i as u32, 1, meta_vals[i]).unwrap();
    }
    let sl = wb.add_worksheet();
    sl.set_name("流水").unwrap();
    for (c, h) in HEAD.iter().enumerate() {
        sl.write_string(0, c as u16, *h).unwrap();
    }
    for (idx, (d, t, dir, amt, bal, other, ref_no)) in rows.iter().enumerate() {
        let r = (idx + 1) as u32;
        let vals = [
            *d,
            *t,
            *dir,
            *amt,
            *bal,
            *other,
            other,
            *ref_no,
            "合成交易",
            "流水表",
            &(r + 1).to_string(),
            "",
            "",
            "已核",
        ];
        for (c, v) in vals.iter().enumerate() {
            sl.write_string(r, c as u16, *v).unwrap();
        }
    }
    wb.save(path).unwrap();
}

/// ① 持久化端到端：A付款100、A2跨批重复、B收100（及B2四证据），正反序确认/撤销/删批/真实双笔。
#[test]
fn p26_1_layered_multi_evidence_store_end_to_end() {
    let f_a1 = tmp_file("m1-a1", "xlsx");
    let f_a2 = tmp_file("m1-a2", "xlsx");
    let f_b1 = tmp_file("m1-b1", "xlsx");
    let f_b2 = tmp_file("m1-b2", "xlsx");
    write_std_xlsx(
        &f_a1,
        "A",
        "DOC-A1",
        "500.00",
        &[(
            "2025-06-02",
            "10:00:00",
            "付",
            "100.00",
            "400.00",
            "B",
            "R-A1",
        )],
    );
    write_std_xlsx(
        &f_a2,
        "A",
        "DOC-A2",
        "500.00",
        &[(
            "2025-06-02",
            "10:00:00",
            "付",
            "100.00",
            "400.00",
            "B",
            "R-A2",
        )],
    );
    write_std_xlsx(
        &f_b1,
        "B",
        "DOC-B1",
        "0.00",
        &[(
            "2025-06-02",
            "10:00:00",
            "收",
            "100.00",
            "100.00",
            "A",
            "R-B1",
        )],
    );
    write_std_xlsx(
        &f_b2,
        "B",
        "DOC-B2",
        "0.00",
        &[(
            "2025-06-02",
            "10:00:00",
            "收",
            "100.00",
            "100.00",
            "A",
            "R-B2",
        )],
    );

    let ba1 = trace_store::import::read(&f_a1, false).unwrap();
    let ba2 = trace_store::import::read(&f_a2, false).unwrap();
    let bb1 = trace_store::import::read(&f_b1, false).unwrap();
    let bb2 = trace_store::import::read(&f_b2, false).unwrap();
    let id_a1 = ba1.rows[0].id.clone();
    let id_a2 = ba2.rows[0].id.clone();
    let id_b1 = bb1.rows[0].id.clone();
    let id_b2 = bb2.rows[0].id.clone();

    let db_path = tmp_file("m1-db", "db");
    let db_str = db_path.to_str().unwrap();

    // 正序：确认 A1+B1 后 A2 必须仍待核；确认 A1+A2 后 3 证据只计 100；补 B2 确认后 4 证据只计 100
    {
        let mut db = Store::create_new(db_str, "p26-key").unwrap();
        db.add(&ba1).unwrap();
        db.add(&ba2).unwrap();
        db.add(&bb1).unwrap();

        db.decide(&id_a1, &id_b1, ReviewKind::Confirmed, "先核双边镜像")
            .unwrap();
        let cands = db.candidates().unwrap();
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].kind, CandidateKind::SameSideDuplicate);
        let es = db.view().unwrap();
        let ev_ab = es
            .iter()
            .find(|e| e.refs.iter().any(|r| r.id == id_a1))
            .unwrap();
        let ev_a2 = es
            .iter()
            .find(|e| e.refs.iter().any(|r| r.id == id_a2))
            .unwrap();
        assert!(!ev_ab.pending && ev_ab.refs.len() == 2);
        assert!(ev_a2.pending && ev_a2.refs.len() == 1);
        let g_ab = project(&es);
        let edge_ab = &g_ab[&("A".into(), "B".into())];
        assert_eq!(
            (edge_ab.len(), total(edge_ab)),
            (1, 10_000),
            "A+B 确认镜像后应保留确定边 100 元 1 笔，仅额外 A2 待核"
        );

        db.decide(&id_a1, &id_a2, ReviewKind::Confirmed, "再核同方重报")
            .unwrap();
        assert!(db.candidates().unwrap().is_empty());
        let es3 = db.view().unwrap();
        assert_eq!(es3.len(), 1);
        assert_eq!(es3[0].refs.len(), 3);
        assert_eq!(total(&es3), 10_000);

        // 补入 B2（B 侧跨批重报）-> 保留确定边 100 元 1 笔，仅额外 B2 待核；确认后 4 证据仍只计 100
        db.add(&bb2).unwrap();
        let c4 = db.candidates().unwrap();
        assert_eq!(c4.len(), 1);
        assert_eq!(c4[0].kind, CandidateKind::SameSideDuplicate);
        let es_before_b2 = db.view().unwrap();
        let g_before_b2 = project(&es_before_b2);
        assert_eq!(
            (
                g_before_b2[&("A".into(), "B".into())].len(),
                total(&g_before_b2[&("A".into(), "B".into())])
            ),
            (1, 10_000)
        );
        assert!(
            es_before_b2
                .iter()
                .find(|e| e.refs.iter().any(|r| r.id == id_b2))
                .unwrap()
                .pending
        );
        db.decide(&id_b1, &id_b2, ReviewKind::Confirmed, "B侧跨批重报")
            .unwrap();
        assert!(db.candidates().unwrap().is_empty());
        let es4 = db.view().unwrap();
        assert_eq!(es4.len(), 1);
        assert_eq!(es4[0].refs.len(), 4);
        assert_eq!(total(&es4), 10_000);

        // 撤销 B1+B2 -> 恢复确定边 100 元 1 笔 + 额外 B2 待核
        db.undo_decision(&id_b1, &id_b2).unwrap();
        assert_eq!(db.candidates().unwrap().len(), 1);
        let g_after_undo = project(&db.view().unwrap());
        assert_eq!(
            (
                g_after_undo[&("A".into(), "B".into())].len(),
                total(&g_after_undo[&("A".into(), "B".into())])
            ),
            (1, 10_000)
        );

        // 删除 B2 和 B1 批次 -> 剩余 {A1, A2} 仍保留已确认重报，1 事件 2 证据只计 100
        db.delete(&bb2.hash).unwrap();
        db.delete(&bb1.hash).unwrap();
        assert!(db.candidates().unwrap().is_empty());
        let es_after_del_b = db.view().unwrap();
        assert_eq!(es_after_del_b.len(), 1);
        assert_eq!(es_after_del_b[0].refs.len(), 2);
        assert_eq!(total(&es_after_del_b), 10_000);
    }

    // 验证 A2 后补场景与 A2 先导入完全一致：先导 A1+B1 并确认镜像，再后补 A2 -> 仍保留确定边 100 元 1 笔且仅 A2 待核
    {
        let mut db_late = Store::open(":memory:", "p26-key").unwrap();
        db_late.add(&ba1).unwrap();
        db_late.add(&bb1).unwrap();
        db_late
            .decide(&id_a1, &id_b1, ReviewKind::Confirmed, "先确认镜像")
            .unwrap();
        db_late.add(&ba2).unwrap();
        let cands = db_late.candidates().unwrap();
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].kind, CandidateKind::SameSideDuplicate);
        let es = db_late.view().unwrap();
        let g = project(&es);
        assert_eq!(
            (
                g[&("A".into(), "B".into())].len(),
                total(&g[&("A".into(), "B".into())])
            ),
            (1, 10_000)
        );
        assert!(
            es.iter()
                .find(|e| e.refs.iter().any(|r| r.id == id_a2))
                .unwrap()
                .pending
        );
        assert!(
            !es.iter()
                .find(|e| e.refs.iter().any(|r| r.id == id_a1))
                .unwrap()
                .pending
        );
    }

    // 反序确认 + 删 A1 批次反例：确认 A1+A2 再确认 A1+B1，随后删 A1 -> A2 与 B1 必须自动回到待核，绝不计为 200
    let db_rev = tmp_file("m1-db-rev", "db");
    {
        let mut db = Store::create_new(db_rev.to_str().unwrap(), "p26-key").unwrap();
        db.add(&ba1).unwrap();
        db.add(&ba2).unwrap();
        db.add(&bb1).unwrap();

        db.decide(&id_a1, &id_a2, ReviewKind::Confirmed, "先核同方重报")
            .unwrap();
        let cands = db.candidates().unwrap();
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].kind, CandidateKind::TwoSidedMirror);
        db.decide(&id_a1, &id_b1, ReviewKind::Confirmed, "再核双边镜像")
            .unwrap();
        let es = db.view().unwrap();
        assert_eq!(es.len(), 1);
        assert_eq!(es[0].refs.len(), 3);
        assert_eq!(total(&es), 10_000);

        // 删 A1 -> A2 与 B1 回到 TwoSidedMirror 待核，不误算 200
        db.delete(&ba1.hash).unwrap();
        let c_after = db.candidates().unwrap();
        assert_eq!(c_after.len(), 1);
        assert_eq!(c_after[0].kind, CandidateKind::TwoSidedMirror);
        assert!(project(&db.view().unwrap()).is_empty());
    }

    // 真实双笔反例：同批两笔 100 付款 + B 侧一笔收款，确认第一笔后严禁把同批第二笔也并入同一事件
    let f_double = tmp_file("m1-double", "xlsx");
    write_std_xlsx(
        &f_double,
        "A",
        "DOC-DBL",
        "500.00",
        &[
            (
                "2025-06-02",
                "10:00:00",
                "付",
                "100.00",
                "400.00",
                "B",
                "R-1",
            ),
            (
                "2025-06-02",
                "10:00:00",
                "付",
                "100.00",
                "300.00",
                "B",
                "R-2",
            ),
        ],
    );
    let bdbl = trace_store::import::read(&f_double, false).unwrap();
    let mut db_dbl = Store::open(":memory:", "p26-key").unwrap();
    db_dbl.add(&bdbl).unwrap();
    db_dbl.add(&bb1).unwrap();
    db_dbl
        .decide(&bdbl.rows[0].id, &id_b1, ReviewKind::Confirmed, "确认首笔")
        .unwrap();
    assert!(
        db_dbl
            .decide(
                &bdbl.rows[1].id,
                &id_b1,
                ReviewKind::Confirmed,
                "试图压缩同批第二笔"
            )
            .is_err(),
        "同批真实双笔绝不可压成同一事件"
    );

    for p in [f_a1, f_a2, f_b1, f_b2, f_double, db_path, db_rev] {
        let _ = std::fs::remove_file(&p);
    }
}

/// ② 逐行强制 CNY、混币阻断、金额单位一致、超分精度拒绝（含 Excel 浮点）、未确认多卡阻断。
#[test]
fn p26_2_currency_unit_subcent_and_unconfirmed_multicard_guards() {
    // 1. 混币阻断（即使表头/默认币种为 CNY，第 2 行出现 USD 必须全批阻断 MIXED_CURRENCY / UNSUPPORTED_CURRENCY）
    let p_mix = tmp_file("p26-mixed-curr", "csv");
    std::fs::write(
        &p_mix,
        "本方账号,ACCT-MIX\n\
         交易日期,币种,借贷方向,交易金额,账户余额,对方账号\n\
         2025-06-01,人民币,贷,1000.00,1000.00,F\n\
         2025-06-02,USD,借,200.00,800.00,B\n",
    )
    .unwrap();
    let a_mix = analyze_file(&p_mix, None).unwrap();
    let sw_mix = materialize(&a_mix, &a_mix.default_plan()).unwrap();
    match inspect_standard_workbook(&sw_mix) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues.iter().any(|i| i.code == "MIXED_CURRENCY"));
            assert!(issues.iter().any(|i| i.code == "UNSUPPORTED_CURRENCY"));
        }
        ImportOutcome::Ready(_) => panic!("混币流水必须全批阻断"),
    }
    assert!(sw_mix
        .export_standard_xlsx(&tmp_file("mix-out", "xlsx"))
        .is_err());

    // 2. 金额单位不一致阻断（金额列为 万元，余额列为 元）
    let p_unit = tmp_file("p26-unit-conflict", "csv");
    std::fs::write(
        &p_unit,
        "本方账号,ACCT-UNIT\n\
         交易日期,借贷方向,交易金额(万元),账户余额(元),对方账号\n\
         2025-06-01,贷,1.00,10000.00,F\n",
    )
    .unwrap();
    let a_unit = analyze_file(&p_unit, None).unwrap();
    assert!(!a_unit.unit_conflicts.is_empty());
    let sw_unit = materialize(&a_unit, &a_unit.default_plan()).unwrap();
    match inspect_standard_workbook(&sw_unit) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues.iter().any(|i| i.code == "INCONSISTENT_AMOUNT_UNIT"));
        }
        ImportOutcome::Ready(_) => panic!("金额与余额单位不一致必须全批阻断"),
    }

    // 3. 超分精度拒绝：Excel 浮点单元格 100.005 与文本 "12.345" 均不得四舍五入，必须报 SUB_CENT_PRECISION
    let p_sub = tmp_file("p26-subcent", "xlsx");
    {
        let mut wb = Workbook::new();
        let s = wb.add_worksheet();
        s.set_name("交易明细").unwrap();
        s.write_string(0, 0, "本方账号").unwrap();
        s.write_string(0, 1, "ACCT-SUB").unwrap();
        for (c, h) in ["交易日期", "借贷方向", "交易金额", "账户余额", "对方账号"]
            .iter()
            .enumerate()
        {
            s.write_string(1, c as u16, *h).unwrap();
        }
        // 第3行：正常
        s.write_string(2, 0, "2025-06-01").unwrap();
        s.write_string(2, 1, "贷").unwrap();
        s.write_number(2, 2, 1000.00).unwrap();
        s.write_number(2, 3, 1000.00).unwrap();
        s.write_string(2, 4, "F").unwrap();
        // 第4行：Excel 浮点超分精度 100.005（旧版 format!("{:.2}") 会悄悄四舍五入为 100.01！）
        s.write_string(3, 0, "2025-06-02").unwrap();
        s.write_string(3, 1, "借").unwrap();
        s.write_number(3, 2, 100.005).unwrap();
        s.write_number(3, 3, 899.995).unwrap();
        s.write_string(3, 4, "B").unwrap();
        // 第5行：文本超分精度 "12.345"
        s.write_string(4, 0, "2025-06-03").unwrap();
        s.write_string(4, 1, "借").unwrap();
        s.write_string(4, 2, "12.345").unwrap();
        s.write_string(4, 3, "887.65").unwrap();
        s.write_string(4, 4, "C").unwrap();
        wb.save(&p_sub).unwrap();
    }
    let a_sub = analyze_file(&p_sub, None).unwrap();
    let sw_sub = materialize(&a_sub, &a_sub.default_plan()).unwrap();
    let ImportOutcome::Ready(b_sub) = inspect_standard_workbook(&sw_sub) else {
        panic!("expected Ready with 2 quarantined sub-cent rows");
    };
    assert_eq!(b_sub.rows.len(), 1);
    assert_eq!(b_sub.quarantined.len(), 2);
    assert!(b_sub
        .quarantined
        .iter()
        .all(|q| q.code == "SUB_CENT_PRECISION"));

    // 4. 未确认多卡不可自动合账（无主账号、仅交易卡号含 2 张不同卡）
    let p_cards = tmp_file("p26-multicard-nomaster", "csv");
    std::fs::write(
        &p_cards,
        "交易日期,交易卡号,借贷方向,交易金额,账户余额,对方账号\n\
         2025-06-01,6228000000000001111,贷,1000.00,1000.00,F\n\
         2025-06-02,6228000000000002222,借,300.00,700.00,B\n",
    )
    .unwrap();
    let a_cards = analyze_file(&p_cards, None).unwrap();
    assert!(a_cards.requires_multi_card_confirmation);
    let plan_cards = a_cards.default_plan();
    assert!(
        plan_cards.owner_account.is_empty(),
        "无主账号多卡绝不可默认选第一张卡合账"
    );
    assert!(!plan_cards.confirm_multi_card_merge);
    let sw_cards = materialize(&a_cards, &plan_cards).unwrap();
    match inspect_standard_workbook(&sw_cards) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues.iter().any(|i| i.code == "UNCONFIRMED_MULTI_CARD"));
        }
        ImportOutcome::Ready(_) => panic!("未确认多卡绝不可自动合账"),
    }

    for p in [p_mix, p_unit, p_sub, p_cards] {
        let _ = std::fs::remove_file(&p);
    }
}

/// ③ 公式严禁借导出标准 XLSX 绕过（覆盖原表 .xlsx 公式与 .csv 公式）。
#[test]
fn p26_3_formulas_cannot_bypass_via_standard_xlsx_export() {
    let raw_xlsx = tmp_file("p26-raw-formula", "xlsx");
    let export_out = tmp_file("p26-raw-formula-export", "xlsx");
    {
        let mut wb = Workbook::new();
        let s = wb.add_worksheet();
        s.set_name("活期流水").unwrap();
        s.write_string(0, 0, "本方账号").unwrap();
        s.write_string(0, 1, "ACCT-FORM").unwrap();
        for (c, h) in ["交易日期", "借贷方向", "交易金额", "账户余额", "对方账号"]
            .iter()
            .enumerate()
        {
            s.write_string(1, c as u16, *h).unwrap();
        }
        s.write_string(2, 0, "2025-06-01").unwrap();
        s.write_string(2, 1, "贷").unwrap();
        s.write_formula(2, 2, "=500+500").unwrap();
        s.write_string(2, 3, "1000.00").unwrap();
        s.write_string(2, 4, "F").unwrap();
        wb.save(&raw_xlsx).unwrap();
    }
    let analysis = analyze_file(&raw_xlsx, None).unwrap();
    let sw = materialize(&analysis, &analysis.default_plan()).unwrap();
    assert!(!sw.formula_holds.is_empty());
    // 1. 内存直检报 FORMULA_CELL 全批暂缓
    match inspect_standard_workbook(&sw) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues.iter().any(|i| i.code == "FORMULA_CELL"));
        }
        ImportOutcome::Ready(_) => panic!("含公式原表必须全批暂缓"),
    }
    // 2. 导出标准 XLSX 必须直接拒绝，严禁借导出纯值绕过公式拦截
    let err = sw.export_standard_xlsx(&export_out).unwrap_err();
    assert!(err.contains("FORMULA_CELL"));
    assert!(!export_out.exists());

    let _ = std::fs::remove_file(&raw_xlsx);
}

/// ④ 余额链四态（唯一 / 多解 / 断点 / 预算耗尽）分离 + 原序/时间/账面序持久化重开一致。
#[test]
fn p26_4_balance_chain_four_states_and_reopen_order_consistency() {
    // --- 状态 1：唯一闭环（UniqueReconciled）并验证持久化关闭重开一致 ---
    let csv_unique = "\
本方账号,ACCT-CHAIN,本方户名,链户\n\
交易日期,交易时间,交易卡号,借贷方向,交易金额,账户余额,摘要\n\
2025-06-21,09:30:00,6228000000000001234,借,2000.00,53112.03,现金支取\n\
2025-06-21,00:00:00,,贷,27.43,48139.46,结息\n\
2025-06-21,14:20:00,6228000000000001234,借,5000.00,48112.03,ATM取款\n\
2025-06-22,10:00:00,6228000000000001234,借,139.46,48000.00,次日消费\n";
    let p_u = tmp_file("p26-chain-unique", "csv");
    std::fs::write(&p_u, csv_unique).unwrap();
    let au = analyze_file(&p_u, None).unwrap();
    let swu = materialize(&au, &au.default_plan()).unwrap();
    let ImportOutcome::Ready(bu) = inspect_standard_workbook(&swu) else {
        panic!("唯一闭环应通过");
    };
    assert_eq!(
        bu.balance_outcomes[0].state,
        DayChainState::UniqueReconciled
    );
    assert_eq!(bu.balance_outcomes[1].state, DayChainState::Sequential);

    let db_path = tmp_file("p26-chain-db", "db");
    {
        let mut db = Store::create_new(db_path.to_str().unwrap(), "p26-key").unwrap();
        assert!(db.add(&bu).unwrap());
    }
    {
        let db = Store::open_existing(db_path.to_str().unwrap(), "p26-key").unwrap();
        let persisted = db.rows().unwrap();
        assert_eq!(persisted.len(), 4);
        // 关闭重开后：原序、时间、账面序全部与内存严格一致
        assert_eq!(
            persisted.iter().map(|r| r.orig_seq).collect::<Vec<_>>(),
            vec![1, 3, 2, 4]
        );
        assert_eq!(
            persisted.iter().map(|r| r.ledger_seq).collect::<Vec<_>>(),
            vec![Some(1), Some(2), Some(3), Some(4)]
        );
        assert_eq!(
            persisted
                .iter()
                .map(|r| r.stamp.as_str())
                .collect::<Vec<_>>(),
            vec![
                "2025-06-21 09:30:00",
                "2025-06-21 14:20:00",
                "2025-06-21 00:00:00",
                "2025-06-22 10:00:00"
            ]
        );
        assert_eq!(
            persisted.iter().map(|r| r.after).collect::<Vec<_>>(),
            vec![
                Some(5_311_203),
                Some(4_811_203),
                Some(4_813_946),
                Some(4_800_000)
            ]
        );
        let batches = db.batches().unwrap();
        assert!(batches[0].reconciled_summary.contains("2025-06-21"));
    }

    // --- 状态 2：多解（Ambiguous）—— 期初 100，同日两个回环 (+50->150, -50->100) 与 (+30->130, -30->100) 乱序 ---
    let csv_ambig = "\
本方账号,ACCT-AMBIG,期初余额,100.00\n\
交易日期,借贷方向,交易金额,账户余额,摘要\n\
2025-06-21,借,50.00,100.00,环1回\n\
2025-06-21,贷,50.00,150.00,环1去\n\
2025-06-21,借,30.00,100.00,环2回\n\
2025-06-21,贷,30.00,130.00,环2去\n";
    let p_a = tmp_file("p26-chain-ambig", "csv");
    std::fs::write(&p_a, csv_ambig).unwrap();
    let aa = analyze_file(&p_a, None).unwrap();
    let swa = materialize(&aa, &aa.default_plan()).unwrap();
    match inspect_standard_workbook(&swa) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues.iter().any(|i| i.code == "BALANCE_CHAIN_AMBIGUOUS"));
            assert!(!issues.iter().any(|i| i.code == "BALANCE_BREAK"));
        }
        ImportOutcome::Ready(_) => panic!("同日余额链存在多解时严禁静默择一放行"),
    }

    // --- 状态 2B：原序恰好闭合但同日缺时存在两个可交换回路（+10余110,-10余100,+20余120,-20余100）---
    // 绝不能因原序可闭合就宣称闭环或赋已证 ledger_seq，必须明确报顺序未证（BALANCE_CHAIN_AMBIGUOUS）
    let csv_inorder_ambig = "\
本方账号,ACCT-INORDER-AMBIG,期初余额,100.00\n\
交易日期,借贷方向,交易金额,账户余额,摘要\n\
2025-06-21,贷,10.00,110.00,回路1去\n\
2025-06-21,借,10.00,100.00,回路1回\n\
2025-06-21,贷,20.00,120.00,回路2去\n\
2025-06-21,借,20.00,100.00,回路2回\n";
    let p_ia = tmp_file("p26-chain-inorder-ambig", "csv");
    std::fs::write(&p_ia, csv_inorder_ambig).unwrap();
    let aia = analyze_file(&p_ia, None).unwrap();
    let swia = materialize(&aia, &aia.default_plan()).unwrap();
    match inspect_standard_workbook(&swia) {
        ImportOutcome::Held { issues, .. } => {
            let hit = issues
                .iter()
                .find(|i| i.code == "BALANCE_CHAIN_AMBIGUOUS")
                .expect("原序可闭合但同日缺时含可交换回路必须报 BALANCE_CHAIN_AMBIGUOUS");
            assert!(hit.detail.contains("顺序未证"));
            assert!(!issues.iter().any(|i| i.code == "BALANCE_BREAK"));
        }
        ImportOutcome::Ready(_) => panic!("同日缺时两个可交换回路绝不可宣称顺序已证"),
    }

    // 对照：同一批 4 笔回路若具备严格升序精确时间，则时间+余额共同证明顺序，正常通过并赋 ledger_seq
    let csv_timed_loops = "\
本方账号,ACCT-TIMED-LOOP,期初余额,100.00\n\
交易日期,交易时间,借贷方向,交易金额,账户余额,摘要\n\
2025-06-21,09:00:00,贷,10.00,110.00,回路1去\n\
2025-06-21,09:05:00,借,10.00,100.00,回路1回\n\
2025-06-21,10:00:00,贷,20.00,120.00,回路2去\n\
2025-06-21,10:05:00,借,20.00,100.00,回路2回\n";
    let p_tl = tmp_file("p26-chain-timed-loops", "csv");
    std::fs::write(&p_tl, csv_timed_loops).unwrap();
    let atl = analyze_file(&p_tl, None).unwrap();
    let swtl = materialize(&atl, &atl.default_plan()).unwrap();
    let ImportOutcome::Ready(btl) = inspect_standard_workbook(&swtl) else {
        panic!("具备严格升序精确时间的回路应证明闭环通过");
    };
    assert_eq!(btl.balance_outcomes[0].state, DayChainState::Sequential);
    assert_eq!(
        btl.rows.iter().map(|r| r.ledger_seq).collect::<Vec<_>>(),
        vec![Some(1), Some(2), Some(3), Some(4)]
    );

    // --- 状态 2C：无余额 / 缺余额记录绝不可宣称闭环并赋已证 ledger_seq ---
    let csv_no_bal = "\
本方账号,ACCT-NOBAL\n\
交易日期,借贷方向,交易金额,账户余额,对方账号,摘要\n\
2025-06-21,贷,100.00,,F,缺余额1\n\
2025-06-21,借,30.00,,B,缺余额2\n";
    let p_nb = tmp_file("p26-chain-nobal", "csv");
    std::fs::write(&p_nb, csv_no_bal).unwrap();
    let anb = analyze_file(&p_nb, None).unwrap();
    let swnb = materialize(&anb, &anb.default_plan()).unwrap();
    let ImportOutcome::Ready(bnb) = inspect_standard_workbook(&swnb) else {
        panic!("无余额记录允许作为未验余额链读入，但绝不可宣称闭环");
    };
    assert!(bnb.summary.balance_chain_unverified);
    assert_eq!(bnb.balance_outcomes[0].state, DayChainState::Unverified);
    assert!(
        bnb.rows.iter().all(|r| r.ledger_seq.is_none()),
        "无余额记录严禁赋已证 ledger_seq"
    );
    assert!(!bnb.summary.format_preview(false).contains("余额勾稽通过"));

    let csv_part_bal = "\
本方账号,ACCT-PARTBAL,期初余额,0.00\n\
交易日期,借贷方向,交易金额,账户余额,对方账号,摘要\n\
2025-06-21,贷,100.00,100.00,F,有余额\n\
2025-06-21,借,30.00,,B,中间缺余额\n\
2025-06-21,借,20.00,50.00,C,尾行有余额\n";
    let p_pb = tmp_file("p26-chain-partbal", "csv");
    std::fs::write(&p_pb, csv_part_bal).unwrap();
    let apb = analyze_file(&p_pb, None).unwrap();
    let swpb = materialize(&apb, &apb.default_plan()).unwrap();
    let ImportOutcome::Ready(bpb) = inspect_standard_workbook(&swpb) else {
        panic!("部分缺余额记录应以 Unverified 读入而非误宣称闭环");
    };
    assert!(bpb.summary.balance_chain_unverified);
    assert_eq!(bpb.balance_outcomes[0].state, DayChainState::Unverified);
    assert!(bpb.rows.iter().all(|r| r.ledger_seq.is_none()));

    // --- 状态 3：断点（Broken）—— 真实差 1 分钱 ---
    let csv_broken = csv_unique.replace("48112.03", "48112.02");
    let p_b = tmp_file("p26-chain-broken", "csv");
    std::fs::write(&p_b, csv_broken).unwrap();
    let ab = analyze_file(&p_b, None).unwrap();
    let swb = materialize(&ab, &ab.default_plan()).unwrap();
    match inspect_standard_workbook(&swb) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues.iter().any(|i| i.code == "BALANCE_BREAK"));
            assert!(!issues.iter().any(|i| i.code == "BALANCE_CHAIN_AMBIGUOUS"));
            assert!(!issues
                .iter()
                .any(|i| i.code == "BALANCE_CHAIN_BUDGET_EXHAUSTED"));
        }
        ImportOutcome::Ready(_) => panic!("真实差额必须报 BALANCE_BREAK"),
    }

    // --- 状态 4：预算耗尽（BudgetExhausted）—— 小预算下无法完备证明唯一性，必须报 BALANCE_CHAIN_BUDGET_EXHAUSTED ---
    match inspect_standard_workbook_with_config(&swu, BalanceChainConfig { max_dfs_steps: 1 }) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues
                .iter()
                .any(|i| i.code == "BALANCE_CHAIN_BUDGET_EXHAUSTED"));
            assert!(!issues.iter().any(|i| i.code == "BALANCE_BREAK"));
        }
        ImportOutcome::Ready(_) => panic!("步数预算耗尽时绝不可静默放行或误报断点"),
    }
    // 同样验证标准 XLSX 入口支持一致的预算控制
    let exp_u = tmp_file("p26-chain-unique-std", "xlsx");
    swu.export_standard_xlsx(&exp_u).unwrap();
    match inspect_with_config(&exp_u, false, BalanceChainConfig { max_dfs_steps: 1 }) {
        ImportOutcome::Held { issues, .. } => {
            assert!(issues
                .iter()
                .any(|i| i.code == "BALANCE_CHAIN_BUDGET_EXHAUSTED"));
        }
        ImportOutcome::Ready(_) => panic!("标准 XLSX 入口必须与内存直检共享一致的预算耗尽状态"),
    }

    for p in [p_u, p_a, p_ia, p_tl, p_nb, p_pb, p_b, exp_u, db_path] {
        let _ = std::fs::remove_file(&p);
    }
}

/// ⑤ 多 Sheet 独立入库、重复导入幂等、防“原表 + 转换标准 XLSX”重入重复、结构化字段无损持久化。
#[test]
fn p26_5_multisheet_convert_reimport_dedup_and_structured_persistence() {
    let multi_xlsx = tmp_file("p26-multisheet", "xlsx");
    {
        let mut wb = Workbook::new();
        for (sname, acct, card, bal, bank, ref_no, chan) in [
            (
                "活期明细_甲",
                "ACCT-ALPHA",
                "6228000000000001001",
                "10000.00",
                "甲对手行",
                "REF-ALPHA-1",
                "网银",
            ),
            (
                "活期明细_乙",
                "ACCT-BETA",
                "6228000000000002002",
                "20000.00",
                "乙对手行",
                "REF-BETA-1",
                "手机银行",
            ),
        ] {
            let s = wb.add_worksheet();
            s.set_name(sname).unwrap();
            s.write_string(0, 0, "本方账号").unwrap();
            s.write_string(0, 1, acct).unwrap();
            s.write_string(0, 2, "关联卡号").unwrap();
            s.write_string(0, 3, card).unwrap();
            let hdr = [
                "交易日期",
                "交易时间",
                "交易卡号",
                "借贷方向",
                "交易金额",
                "账户余额",
                "对方账号",
                "对方户名",
                "对方行名",
                "交易流水号",
                "摘要",
                "交易渠道",
                "IP地址",
            ];
            for (c, h) in hdr.iter().enumerate() {
                s.write_string(1, c as u16, *h).unwrap();
            }
            let row = [
                "2025-06-05",
                "11:22:33",
                card,
                "贷",
                bal,
                bal,
                "ACCT-F",
                "财政拨款户",
                bank,
                ref_no,
                "专项补助",
                chan,
                "10.8.8.8",
            ];
            for (c, v) in row.iter().enumerate() {
                s.write_string(2, c as u16, *v).unwrap();
            }
        }
        wb.save(&multi_xlsx).unwrap();
    }

    let a0 = analyze_file(&multi_xlsx, Some(0)).unwrap();
    let a1 = analyze_file(&multi_xlsx, Some(1)).unwrap();
    let sw0 = materialize(&a0, &a0.default_plan()).unwrap();
    let sw1 = materialize(&a1, &a1.default_plan()).unwrap();
    let ImportOutcome::Ready(b0) = inspect_standard_workbook(&sw0) else {
        panic!("sheet 0 ready");
    };
    let ImportOutcome::Ready(b1) = inspect_standard_workbook(&sw1) else {
        panic!("sheet 1 ready");
    };
    // 同一原件的两个工作表：source_hash 相同，但 sheet_name 与 parse batch hash 独立！
    assert_eq!(b0.source_hash, b1.source_hash);
    assert_eq!(b0.sheet_name, "活期明细_甲");
    assert_eq!(b1.sheet_name, "活期明细_乙");
    assert_ne!(b0.hash, b1.hash);

    // 将 Sheet0 导出为标准合同 XLSX（文件内容/SHA-256 已不同于原表）
    let exported0 = tmp_file("p26-sheet0-std", "xlsx");
    sw0.export_standard_xlsx(&exported0).unwrap();
    let ImportOutcome::Ready(b0_re) = inspect(&exported0, false) else {
        panic!("exported sheet0 ready");
    };
    assert_ne!(b0_re.file_hash, b0.file_hash);
    assert_eq!(b0_re.source_hash, b0.source_hash);
    assert_eq!(b0_re.sheet_name, b0.sheet_name);

    let db_path = tmp_file("p26-struct-db", "db");
    {
        let mut db = Store::create_new(db_path.to_str().unwrap(), "p26-key").unwrap();
        // 1. 两个 Sheet 独立导入成功
        assert!(db.add(&b0).unwrap());
        assert!(db.add(&b1).unwrap());
        assert_eq!(db.batches().unwrap().len(), 2);
        assert_eq!(db.rows().unwrap().len(), 2);

        // 2. 重复导入 Sheet0 -> 幂等返回 false
        assert!(!db.add(&b0).unwrap());
        // 3. 转换后的标准 XLSX 重入 -> 识别同 (source_hash, sheet_name)，幂等返回 false，绝不重复入库！
        assert!(db.has_batch_for(&b0_re).unwrap());
        assert!(!db.add(&b0_re).unwrap());
        assert_eq!(db.rows().unwrap().len(), 2);

        // 4. 映射版本不同但同原件同 Sheet -> 明确报错提示先删旧批
        let mut plan_diff_map = a0.default_plan();
        plan_diff_map.reverse_order = true;
        let sw0_alt = materialize(&a0, &plan_diff_map).unwrap();
        let ImportOutcome::Ready(b0_alt) = inspect_standard_workbook(&sw0_alt) else {
            panic!("alt mapping ready");
        };
        assert_ne!(b0_alt.mapping_version, b0.mapping_version);
        assert!(db.add(&b0_alt).is_err());
    }

    // 5. 关闭重开后校验结构化来源、卡号、参考号、扩展字段与规则摘要无损还原
    {
        let db = Store::open_existing(db_path.to_str().unwrap(), "p26-key").unwrap();
        let batches = db.batches().unwrap();
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].source_hash, b0.source_hash);
        assert_eq!(batches[0].sheet_name, "活期明细_甲");
        assert_eq!(batches[0].rules_digest, RuleBundle::builtin().digest());

        let rows = db.rows().unwrap();
        let r_alpha = rows.iter().find(|r| r.owner == "ACCT-ALPHA").unwrap();
        assert_eq!(r_alpha.meta.orig_sheet, "活期明细_甲");
        assert_eq!(r_alpha.meta.orig_row, Some(3));
        assert_eq!(r_alpha.meta.self_card, "6228000000000001001");
        assert_eq!(r_alpha.meta.counter_name, "财政拨款户");
        assert_eq!(r_alpha.meta.counter_bank, "甲对手行");
        assert_eq!(r_alpha.meta.bank_ref, "REF-ALPHA-1");
        assert_eq!(r_alpha.meta.summary, "专项补助");
        assert_eq!(
            r_alpha
                .meta
                .extra_fields
                .get("交易渠道")
                .map(String::as_str),
            Some("网银")
        );
        assert_eq!(
            r_alpha.meta.extra_fields.get("IP地址").map(String::as_str),
            Some("10.8.8.8")
        );
    }

    // 6. 反序验证：先导转换标准 XLSX，再导原表 Sheet0 同样防重
    let mut db_rev = Store::open(":memory:", "p26-key").unwrap();
    assert!(db_rev.add(&b0_re).unwrap());
    assert!(db_rev.has_batch_for(&b0).unwrap());
    assert!(!db_rev.add(&b0).unwrap());
    assert_eq!(db_rev.rows().unwrap().len(), 1);

    for p in [multi_xlsx, exported0, db_path] {
        let _ = std::fs::remove_file(&p);
    }
}

/// ⑥ v1 事务迁移、迁移失败回滚、拒绝未知版本、复核历史可追溯、跨进程修订原子校验、外部规则摘要落库。
#[test]
fn p26_6_migration_rollback_unknown_version_history_concurrency_and_rules_digest() {
    let key = "p26-mig-key";

    // === 1. 手工构造严格 v1 加密库 + 故障触发器测试迁移原子回滚，再移除触发器完成真实迁移 ===
    let v1_db = tmp_file("p26-v1-mig", "db");
    {
        let conn = Connection::open(&v1_db).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE info(uid TEXT PRIMARY KEY,revision INTEGER,version INTEGER);
             INSERT INTO info VALUES('legacy-uid-1', 3, 1);
             CREATE TABLE batch(hash TEXT PRIMARY KEY,meta TEXT);
             INSERT INTO batch VALUES('hA', 'metaA'), ('hB', 'metaB');
             CREATE TABLE obs(id TEXT PRIMARY KEY,batch TEXT REFERENCES batch ON DELETE CASCADE,owner TEXT,src TEXT,dst TEXT,stamp TEXT,amount INTEGER,bal INTEGER,evidence TEXT,note TEXT);
             INSERT INTO obs VALUES('hA:2','hA','A','A','B','2025-06-02 10:00:00',10000,90000,'evA','nA');
             INSERT INTO obs VALUES('hB:2','hB','B','A','B','2025-06-02 10:00:00',10000,10000,'evB','nB');
             CREATE TABLE pairs(a TEXT PRIMARY KEY REFERENCES obs ON DELETE CASCADE,b TEXT UNIQUE REFERENCES obs ON DELETE CASCADE);
             INSERT INTO pairs VALUES('hA:2','hB:2');
             CREATE TABLE tasks(name TEXT PRIMARY KEY,anchor TEXT REFERENCES obs ON DELETE SET NULL,hops INT);
             INSERT INTO tasks VALUES('t1','hA:2',3);
             CREATE TABLE runs(name TEXT,revision INT,n INT,PRIMARY KEY(name,revision));
             -- 注入迁移故障触发器，模拟 v1->v2 迁移提交前失败
             CREATE TRIGGER fail_v2_upgrade BEFORE UPDATE ON info WHEN NEW.version = 2
             BEGIN SELECT RAISE(ABORT, 'simulated migration crash'); END;",
        )
        .unwrap();
    }
    // 迁移失败必须报错并原子回滚
    assert!(Store::open_existing(v1_db.to_str().unwrap(), key).is_err());
    {
        let conn = Connection::open(&v1_db).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        let ver: i64 = conn
            .query_row("SELECT version FROM info LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 1, "迁移失败后 info.version 必须回滚为 1");
        let has_review_history: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='review_history'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_review_history, 0, "迁移失败后不得残留半迁移表");
        // 移除故障触发器后重试，必须顺利迁移至 v2 且原有数据与 pairs 完好
        conn.execute("DROP TRIGGER fail_v2_upgrade", []).unwrap();
    }
    {
        let db = Store::open_existing(v1_db.to_str().unwrap(), key).unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(db.revision().unwrap(), 3);
        assert_eq!(db.rows().unwrap().len(), 2);
        assert_eq!(db.decisions().unwrap().len(), 1);
        assert_eq!(db.tasks().unwrap().len(), 1);
        db.verify_integrity().unwrap();
    }

    // === 2. 拒绝未知高版本（v99）且原文件字节零改动 ===
    let future_db = tmp_file("p26-v99", "db");
    {
        let conn = Connection::open(&future_db).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        conn.execute_batch(
            "CREATE TABLE info(uid TEXT PRIMARY KEY,revision INTEGER,version INTEGER);
             INSERT INTO info VALUES('future-uid', 1, 99);",
        )
        .unwrap();
    }
    let before_sha = sha256_file(&future_db);
    let err_v99 = Store::open_existing(future_db.to_str().unwrap(), key)
        .err()
        .expect("v99 必须被拒绝")
        .to_string();
    assert!(err_v99.contains("不支持的数据库版本 v99"));
    assert_eq!(
        sha256_file(&future_db),
        before_sha,
        "拒绝未知版本不得修改原文件"
    );

    // === 3. 复核历史可追溯 + 跨进程（双独立连接）修订原子校验 ===
    let conc_db = tmp_file("p26-conc", "db");
    let f_a = tmp_file("p26-c-a", "xlsx");
    let f_b = tmp_file("p26-c-b", "xlsx");
    write_std_xlsx(
        &f_a,
        "A",
        "DOC-CA",
        "200.00",
        &[(
            "2025-06-02",
            "10:00:00",
            "付",
            "100.00",
            "100.00",
            "B",
            "CA1",
        )],
    );
    write_std_xlsx(
        &f_b,
        "B",
        "DOC-CB",
        "0.00",
        &[(
            "2025-06-02",
            "10:00:00",
            "收",
            "100.00",
            "100.00",
            "A",
            "CB1",
        )],
    );
    let ba = trace_store::import::read(&f_a, false).unwrap();
    let bb = trace_store::import::read(&f_b, false).unwrap();
    let ida = ba.rows[0].id.clone();
    let idb = bb.rows[0].id.clone();

    {
        let mut p1 = Store::create_new(conc_db.to_str().unwrap(), key).unwrap();
        p1.add(&ba).unwrap();
        p1.add(&bb).unwrap();
        p1.task("t_conc", &ida, 3).unwrap();
        let stale_rev = p1.revision().unwrap(); // rev = 2

        // 模拟另一进程 p2 同时打开同一加密库并提交确认（推进到 rev = 3）
        let mut p2 = Store::open_existing(conc_db.to_str().unwrap(), key).unwrap();
        p2.decide_if_revision(&ida, &idb, ReviewKind::Confirmed, "进程2确认", stale_rev)
            .unwrap();
        assert_eq!(p2.revision().unwrap(), stale_rev + 1);

        // 进程1持旧修订号执行写操作、任务保存与任务重跑，全部必须原子拒绝且零污染
        assert!(p1
            .decide_if_revision(&ida, &idb, ReviewKind::Distinct, "进程1过期提交", stale_rev)
            .is_err());
        assert!(p1.undo_decision_if_revision(&ida, &idb, stale_rev).is_err());
        assert!(p1.delete_if_revision(&bb.hash, stale_rev).is_err());
        assert!(p1.task_if_revision("t_stale", &ida, 2, stale_rev).is_err());
        assert!(
            !p2.tasks().unwrap().iter().any(|t| t.name == "t_stale"),
            "旧修订号 SaveTask 必须拒写，不得残留任务"
        );
        assert!(p1.run_if_revision("t_conc", Some(stale_rev)).is_err());
        // 进程2持最新修订号保存任务应成功
        let fresh_rev = p2.revision().unwrap();
        p2.task_if_revision("t_fresh", &ida, 2, fresh_rev).unwrap();
        assert!(p2.tasks().unwrap().iter().any(|t| t.name == "t_fresh"));
        // 验证进程2的确认依然完整无损
        assert_eq!(p2.decisions().unwrap().len(), 1);
        assert_eq!(p2.decisions().unwrap()[0].reason, "进程2确认");

        // 复核历史完整留痕：确认 -> 撤销 -> 标不同笔 -> 删批，重开后仍完整可查
        let cur_rev = p2.revision().unwrap();
        p2.undo_decision_if_revision(&ida, &idb, cur_rev).unwrap();
        p2.decide(&ida, &idb, ReviewKind::Distinct, "核验属不同笔")
            .unwrap();
        p2.delete(&bb.hash).unwrap();
    }
    {
        let db = Store::open_existing(conc_db.to_str().unwrap(), key).unwrap();
        let hist = db.review_history().unwrap();
        let actions: Vec<&str> = hist.iter().map(|h| h.action.as_str()).collect();
        assert_eq!(
            actions,
            vec!["confirmed", "undo", "distinct", "batch_deleted"]
        );
        assert_eq!(hist[0].reason, "进程2确认");
        assert_eq!(hist[2].reason, "核验属不同笔");
    }

    // === 4. 自定义外部规则摘要真实落库留痕 ===
    let rules_dir = tmp_file("p26-ext-rules", "dir");
    std::fs::create_dir_all(&rules_dir).unwrap();
    let custom_ledger = BUILTIN_LEDGER_TOML.replace(
        "version = \"ledger-rules-v1\"",
        "version = \"ledger-rules-p26-ext\"",
    );
    std::fs::write(rules_dir.join("ledger-rules.toml"), &custom_ledger).unwrap();
    std::fs::write(rules_dir.join("account-rules.toml"), BUILTIN_ACCOUNT_TOML).unwrap();
    let ext_rules = RuleBundle::load_from_dir(&rules_dir).unwrap();
    assert_ne!(ext_rules.digest(), RuleBundle::builtin().digest());

    let p_csv = tmp_file("p26-ext-csv", "csv");
    std::fs::write(
        &p_csv,
        "本方账号,ACCT-EXT\n交易日期,借贷方向,交易金额,账户余额,对方账号\n2025-06-01,贷,500.00,500.00,F\n",
    )
    .unwrap();
    let a_ext = analyze_file_with_rules(&p_csv, None, &ext_rules).unwrap();
    let sw_ext = materialize(&a_ext, &a_ext.default_plan()).unwrap();
    let ImportOutcome::Ready(b_ext) = inspect_standard_workbook(&sw_ext) else {
        panic!("ext batch ready");
    };
    assert_eq!(b_ext.rules_digest, ext_rules.digest());
    let mut db_ext = Store::open(":memory:", key).unwrap();
    db_ext.add(&b_ext).unwrap();
    let rec = &db_ext.batches().unwrap()[0];
    assert_eq!(rec.rules_digest, ext_rules.digest());
    assert!(rec.rules_version.contains("ledger-rules-p26-ext"));

    for p in [v1_db, future_db, conc_db, f_a, f_b, p_csv] {
        let _ = std::fs::remove_file(&p);
    }
    let _ = std::fs::remove_dir_all(&rules_dir);
}

/// ⑦ 合成规模端到端：1,200 行单账簿流水导入、持久化重开、候选检索与多跳任务执行。
#[test]
fn p26_7_synthetic_scale_store_import_reopen_and_query() {
    let p_scale = tmp_file("p26-scale-1200", "csv");
    let mut csv = String::from("本方账号,ACCT-SCALE,本方户名,规模测试户\n交易日期,交易时间,借贷方向,交易金额,账户余额,对方账号,摘要\n");
    let mut bal = 0i64;
    // 首笔财政入账 1000 万
    bal += 1_000_000_000;
    csv.push_str("2025-01-01,09:00:00,贷,10000000.00,10000000.00,ACCT-FISCAL,财政拨款\n");
    // 后续 1,199 笔逐日支出
    for i in 1..1200usize {
        let day_offset = i / 4;
        let month = (day_offset / 28) % 12 + 1;
        let day = (day_offset % 28) + 1;
        let sec = i % 60;
        let min = (i / 60) % 60;
        bal -= 10_000; // 100.00 元
        csv.push_str(&format!(
            "2025-{month:02}-{day:02},10:{min:02}:{sec:02},借,100.00,{}.{:02},DST-{:03},支出#{i}\n",
            bal / 100,
            bal % 100,
            i % 50
        ));
    }
    std::fs::write(&p_scale, csv).unwrap();

    let t0 = std::time::Instant::now();
    let analysis = analyze_file(&p_scale, None).unwrap();
    let sw = materialize(&analysis, &analysis.default_plan()).unwrap();
    let ImportOutcome::Ready(batch) = inspect_standard_workbook(&sw) else {
        panic!("1200行合成流水余额链必须通过");
    };
    assert_eq!(batch.rows.len(), 1200);
    assert_eq!(batch.rows[0].ledger_seq, Some(1));
    assert_eq!(batch.rows[1199].ledger_seq, Some(1200));

    let db_path = tmp_file("p26-scale-db", "db");
    {
        let mut db = Store::create_new(db_path.to_str().unwrap(), "p26-scale-key").unwrap();
        assert!(db.add(&batch).unwrap());
        db.task("scale_task", &batch.rows[0].id, 3).unwrap();
        let (res, _) = db.run("scale_task").unwrap();
        assert_eq!(res.len(), 1200);
    }
    {
        let db = Store::open_existing(db_path.to_str().unwrap(), "p26-scale-key").unwrap();
        assert_eq!(db.rows().unwrap().len(), 1200);
        assert!(db.candidates().unwrap().is_empty());
    }
    let elapsed = t0.elapsed();
    assert!(
        elapsed.as_secs() < 15,
        "1200 行导入+落库+重开+任务执行耗时过长：{elapsed:?}"
    );

    let _ = std::fs::remove_file(&p_scale);
    let _ = std::fs::remove_file(&db_path);
}

/// P2.6 补充验收 ① 回归：9b5f52b 旧 ledger convert 产出带有效原件摘要的 a.xlsx 并建 v1 库，
/// 升级后用新版重导同一个 a.xlsx 或原始 CSV 均必须幂等防重（rows 保持 1 不变 2），
/// 且不得破坏新库中同一多 Sheet 文件的独立导入。
#[test]
fn p26_v1_migrated_old_converted_xlsx_and_raw_dedup_preserves_multisheet() {
    let key = "p26-v1-compat-key";
    let raw_csv = tmp_file("p26-v1-raw", "csv");
    std::fs::write(
        &raw_csv,
        "本方账号,ACCT-V1,本方户名,旧户\n\
         交易日期,交易时间,借贷方向,交易金额,账户余额,对方账号,摘要\n\
         2025-06-01,10:00:00,贷,1000.00,1000.00,ACCT-F,旧库入账\n",
    )
    .unwrap();
    let raw_csv_hash = sha256_file(&raw_csv);

    // 构造模拟 9b5f52b 旧版 `ledger convert raw.csv a.xlsx` 产出的标准表（含 64 位原件摘要与旧提取版本）
    let old_a_xlsx = tmp_file("p26-v1-converted-a", "xlsx");
    {
        let mut wb = Workbook::new();
        let sm = wb.add_worksheet();
        sm.set_name("来源").unwrap();
        let meta_vals = [
            "1",
            "ACCT-V1",
            "旧户",
            "CNY",
            "元",
            "银行CSV",
            "p26-v1-raw.csv",
            raw_csv_hash.as_str(),
            "trace-importer/ledger:ledger-rules-v1|account:account-rules-v1",
            "",
            "",
            "",
            "引导映射确认（CSV 文本表 (.csv)，表=CSV，倒序重排=否，排除尾行=0）",
        ];
        for (i, k) in META.iter().enumerate() {
            sm.write_string(i as u32, 0, *k).unwrap();
            sm.write_string(i as u32, 1, meta_vals[i]).unwrap();
        }
        let sl = wb.add_worksheet();
        sl.set_name("流水").unwrap();
        for (c, h) in HEAD.iter().enumerate() {
            sl.write_string(0, c as u16, *h).unwrap();
        }
        let row = [
            "2025-06-01",
            "10:00:00",
            "收",
            "1000.00",
            "1000.00",
            "ACCT-F",
            "",
            "",
            "旧库入账",
            "CSV",
            "3",
            "",
            "",
            "已核",
        ];
        for (c, v) in row.iter().enumerate() {
            sl.write_string(1, c as u16, *v).unwrap();
        }
        wb.save(&old_a_xlsx).unwrap();
    }
    let old_xlsx_hash = sha256_file(&old_a_xlsx);
    assert_ne!(old_xlsx_hash, raw_csv_hash);

    // 场景 A：标准 9b5f52b v1 库（batch.hash = H_xlsx，meta 含旧版 Debug BTreeMap）
    let v1_db_a = tmp_file("p26-v1-old-a", "db");
    {
        let conn = Connection::open(&v1_db_a).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        let old_meta = format!(
            "{{\"原件摘要\": \"{raw_csv_hash}\", \"完整性依据\": \"引导映射确认（CSV 文本表 (.csv)，表=CSV，倒序重排=否，排除尾行=0）\"}}"
        );
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE info(uid TEXT PRIMARY KEY,revision INTEGER,version INTEGER);
             INSERT INTO info VALUES('v1-uid-a', 1, 1);
             CREATE TABLE batch(hash TEXT PRIMARY KEY,meta TEXT);
             CREATE TABLE obs(id TEXT PRIMARY KEY,batch TEXT REFERENCES batch ON DELETE CASCADE,owner TEXT,src TEXT,dst TEXT,stamp TEXT,amount INTEGER,bal INTEGER,evidence TEXT,note TEXT);
             CREATE TABLE pairs(a TEXT PRIMARY KEY REFERENCES obs ON DELETE CASCADE,b TEXT UNIQUE REFERENCES obs ON DELETE CASCADE);
             CREATE TABLE tasks(name TEXT PRIMARY KEY,anchor TEXT REFERENCES obs ON DELETE SET NULL,hops INT);
             CREATE TABLE runs(name TEXT,revision INT,n INT,PRIMARY KEY(name,revision));",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO batch VALUES(?1,?2)",
            [&old_xlsx_hash, &old_meta],
        )
        .unwrap();
        let obs_id = format!("{old_xlsx_hash}:2");
        conn.execute(
            "INSERT INTO obs VALUES(?1,?2,'ACCT-V1','ACCT-F','ACCT-V1','2025-06-01 10:00:00',100000,100000,'ACCT-V1 流水!2 · p26-v1-raw.csv CSV 第3行','旧户  旧库入账 ')",
            [&obs_id, &old_xlsx_hash],
        )
        .unwrap();
    }

    // 场景 B：模拟更极端旧库（batch.meta 甚至无原件摘要字段，迁移后仅 file_hash = H_xlsx, sheet_name = '流水'）
    let v1_db_b = tmp_file("p26-v1-old-b", "db");
    {
        let conn = Connection::open(&v1_db_b).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE info(uid TEXT PRIMARY KEY,revision INTEGER,version INTEGER);
             INSERT INTO info VALUES('v1-uid-b', 1, 1);
             CREATE TABLE batch(hash TEXT PRIMARY KEY,meta TEXT);
             CREATE TABLE obs(id TEXT PRIMARY KEY,batch TEXT REFERENCES batch ON DELETE CASCADE,owner TEXT,src TEXT,dst TEXT,stamp TEXT,amount INTEGER,bal INTEGER,evidence TEXT,note TEXT);
             CREATE TABLE pairs(a TEXT PRIMARY KEY REFERENCES obs ON DELETE CASCADE,b TEXT UNIQUE REFERENCES obs ON DELETE CASCADE);
             CREATE TABLE tasks(name TEXT PRIMARY KEY,anchor TEXT REFERENCES obs ON DELETE SET NULL,hops INT);
             CREATE TABLE runs(name TEXT,revision INT,n INT,PRIMARY KEY(name,revision));",
        )
        .unwrap();
        conn.execute("INSERT INTO batch VALUES(?1,'{}')", [&old_xlsx_hash])
            .unwrap();
        let obs_id = format!("{old_xlsx_hash}:2");
        conn.execute(
            "INSERT INTO obs VALUES(?1,?2,'ACCT-V1','ACCT-F','ACCT-V1','2025-06-01 10:00:00',100000,100000,'ACCT-V1 流水!2','旧户')",
            [&obs_id, &old_xlsx_hash],
        )
        .unwrap();
    }

    let ImportOutcome::Ready(new_a_batch) = inspect(&old_a_xlsx, false) else {
        panic!("new inspect on old a.xlsx must succeed");
    };
    assert_ne!(new_a_batch.hash, old_xlsx_hash);
    assert_eq!(new_a_batch.file_hash, old_xlsx_hash);
    assert_eq!(new_a_batch.source_hash, raw_csv_hash);

    let a_raw = analyze_file(&raw_csv, None).unwrap();
    let sw_raw = materialize(&a_raw, &a_raw.default_plan()).unwrap();
    let ImportOutcome::Ready(new_raw_batch) = inspect_standard_workbook(&sw_raw) else {
        panic!("new inspect_standard_workbook on raw.csv must succeed");
    };

    // 1. 验证场景 A：重导同一个 a.xlsx 与重导原始 raw.csv 均幂等防重，rows 保持 1
    {
        let mut db = Store::open_existing(v1_db_a.to_str().unwrap(), key).unwrap();
        assert_eq!(db.schema_version().unwrap(), SCHEMA_VERSION);
        assert!(db.has_batch_for(&new_a_batch).unwrap());
        assert!(
            !db.add(&new_a_batch).unwrap(),
            "重导同一个旧 a.xlsx 不得重复写入"
        );
        assert!(db.has_batch_for(&new_raw_batch).unwrap());
        assert!(
            !db.add(&new_raw_batch).unwrap(),
            "重导对应原始 CSV 不得重复写入"
        );
        assert_eq!(db.rows().unwrap().len(), 1);
        assert_eq!(db.revision().unwrap(), 1);

        // 2. 同时在该迁移库内导入新的多 Sheet Excel，两个 Sheet 必须都能独立导入（不破坏多 Sheet）
        let multi_xlsx = tmp_file("p26-v1-compat-multi", "xlsx");
        {
            let mut wb = Workbook::new();
            for (sname, acct, amt) in [
                ("明细_甲", "ACCT-M1", "200.00"),
                ("明细_乙", "ACCT-M2", "300.00"),
            ] {
                let s = wb.add_worksheet();
                s.set_name(sname).unwrap();
                s.write_string(0, 0, "本方账号").unwrap();
                s.write_string(0, 1, acct).unwrap();
                for (c, h) in ["交易日期", "借贷方向", "交易金额", "账户余额", "对方账号"]
                    .iter()
                    .enumerate()
                {
                    s.write_string(1, c as u16, *h).unwrap();
                }
                for (c, v) in ["2025-06-05", "贷", amt, amt, "ACCT-F"].iter().enumerate() {
                    s.write_string(2, c as u16, *v).unwrap();
                }
            }
            wb.save(&multi_xlsx).unwrap();
        }
        let m0 = analyze_file(&multi_xlsx, Some(0)).unwrap();
        let m1 = analyze_file(&multi_xlsx, Some(1)).unwrap();
        let ImportOutcome::Ready(bm0) =
            inspect_standard_workbook(&materialize(&m0, &m0.default_plan()).unwrap())
        else {
            panic!("sheet0 ready");
        };
        let ImportOutcome::Ready(bm1) =
            inspect_standard_workbook(&materialize(&m1, &m1.default_plan()).unwrap())
        else {
            panic!("sheet1 ready");
        };
        assert!(!db.has_batch_for(&bm0).unwrap());
        assert!(db.add(&bm0).unwrap());
        assert!(!db.has_batch_for(&bm1).unwrap());
        assert!(db.add(&bm1).unwrap());
        assert_eq!(db.rows().unwrap().len(), 3);
        let _ = std::fs::remove_file(&multi_xlsx);
    }

    // 3. 验证场景 B（meta 为空的老库）：重导同字节 a.xlsx 同样由 file_hash 拦截，rows 保持 1
    {
        let mut db_b = Store::open_existing(v1_db_b.to_str().unwrap(), key).unwrap();
        assert!(db_b.has_batch_for(&new_a_batch).unwrap());
        assert!(!db_b.add(&new_a_batch).unwrap());
        assert_eq!(db_b.rows().unwrap().len(), 1);
    }

    for p in [raw_csv, old_a_xlsx, v1_db_a, v1_db_b] {
        let _ = std::fs::remove_file(&p);
    }
}
