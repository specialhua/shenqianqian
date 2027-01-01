//! P4.6 独立验收与强身份规则回归套件（全合成数据、完全离线）：
//! 1. v3 -> v4 单一原子事务迁移、失败回滚重开、旧记录绝不凭已挂接人员自动升级为已核身份；
//! 2. `docs/P4-workbench.md` 独立验收样例全流程：
//!    - A 两张卡向「张某·卡甲」付 10、20 元，B 向同名同卡付 40 元，A 另向「张某·卡乙」付 50 元；
//!    - 默认对手线索甲 2 方 3 笔 70 元（身份待核）、乙分列 50 元；移除 B 后 A 两卡不满足 2 方门槛；
//!    - 补甲流水核对 3 笔后仍 70 元；仅流水缺证件禁止核实与合并；
//!    - 核实证件与两卡归属后主体视图显示 4 笔 120 元、账户视图仍分列；
//!    - 撤销乙归属后恢复分列、撤销卡归属挂起跨卡人工判断并留痕，原始 `obs` 零篡改；
//!    - 不同证件、掩码碰巧相同、同号异名、跨项目均严格隔离不得误并，磁盘密文零明文证件号。

use rusqlite::Connection;
use rust_xlsxwriter::Workbook;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use trace_core::{
    project_three_tier_with_identity, resolve_counterparty_clues_from_events,
    CounterpartyClueStatus, GraphFilter, ReviewKind,
};
use trace_store::import::read;
use trace_store::{IdentityMatchHint, Store, DEFAULT_PROJECT_ID, SCHEMA_VERSION};

fn temp_path(tag: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "shenqianqian-p46-{tag}-{}-{}.{ext}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn write_std_xlsx(
    path: &Path,
    owner: &str,
    owner_name: &str,
    source_id: &str,
    rows: &[(&str, &str, &str, &str, &str, &str, &str, &str)],
) {
    let mut wb = Workbook::new();
    let s1 = wb.add_worksheet();
    s1.set_name("来源").unwrap();
    for (i, (k, v)) in [
        ("格式版本", "1"),
        ("本方账号", owner),
        ("本方户名", owner_name),
        ("币种", "CNY"),
        ("金额单位", "元"),
        ("来源类型", "银行表格"),
        ("原件编号", source_id),
        ("原件摘要", "synthetic"),
        ("提取版本", "p46-test"),
        ("查询起日", "2025-06-01"),
        ("查询止日", "2025-06-30"),
        ("期初余额", "0.00"),
        ("完整性依据", "P4.6合成验收样例"),
    ]
    .iter()
    .enumerate()
    {
        s1.write_string(i as u32, 0, *k).unwrap();
        s1.write_string(i as u32, 1, *v).unwrap();
    }
    let s2 = wb.add_worksheet();
    s2.set_name("流水").unwrap();
    for (c, h) in [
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
    ]
    .iter()
    .enumerate()
    {
        s2.write_string(0, c as u16, *h).unwrap();
    }
    for (idx, r) in rows.iter().enumerate() {
        let row_num = (idx + 1) as u32;
        s2.write_string(row_num, 0, r.0).unwrap();
        s2.write_string(row_num, 1, r.1).unwrap();
        s2.write_string(row_num, 2, r.2).unwrap();
        s2.write_string(row_num, 3, r.3).unwrap();
        s2.write_string(row_num, 4, r.4).unwrap();
        s2.write_string(row_num, 5, r.5).unwrap();
        s2.write_string(row_num, 6, r.6).unwrap();
        s2.write_string(row_num, 7, "").unwrap();
        s2.write_string(row_num, 8, r.7).unwrap();
        s2.write_string(row_num, 9, "原表").unwrap();
        s2.write_string(row_num, 10, &(row_num + 1).to_string())
            .unwrap();
        s2.write_string(row_num, 11, "").unwrap();
        s2.write_string(row_num, 12, "").unwrap();
        s2.write_string(row_num, 13, "已核").unwrap();
    }
    wb.save(path).unwrap();
}

/// ① v3 -> v4 单一事务迁移、失败回滚重开，且旧已挂接人员与 confirmed 账户绝不自动升级为已核实身份。
#[test]
fn p46_v3_to_v4_migration_rollback_and_no_auto_upgrade() {
    let key = "p46-v3-mig-key";
    let db_path = temp_path("legacy-v3", "db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        conn.execute_batch(
            "CREATE TABLE info(uid TEXT PRIMARY KEY,revision INTEGER,version INTEGER);
             INSERT INTO info VALUES('uid-v3-p46', 4, 3);
             CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,detail TEXT NOT NULL,migrated_at TEXT NOT NULL);
             INSERT INTO schema_migrations VALUES(3,'v3 base','2025-06-01T00:00:00Z');
             CREATE TABLE projects(id TEXT PRIMARY KEY,uid TEXT NOT NULL UNIQUE,name TEXT NOT NULL UNIQUE,fiscal_year INTEGER,description TEXT NOT NULL DEFAULT '',revision INTEGER NOT NULL DEFAULT 0,created_at TEXT NOT NULL);
             INSERT INTO projects VALUES('default','proj-1','默认项目',2025,'',4,'2025-06-01T00:00:00Z');
             CREATE TABLE batch(hash TEXT PRIMARY KEY,meta TEXT,file_hash TEXT NOT NULL DEFAULT '',source_hash TEXT NOT NULL DEFAULT '',sheet_name TEXT NOT NULL DEFAULT '',mapping_version TEXT NOT NULL DEFAULT '',rules_version TEXT NOT NULL DEFAULT '',rules_digest TEXT NOT NULL DEFAULT '',reconciled_summary TEXT NOT NULL DEFAULT '',object_uid TEXT NOT NULL DEFAULT '',origin_project_id TEXT NOT NULL DEFAULT 'default',acquired_at TEXT NOT NULL DEFAULT '',owner_hint TEXT NOT NULL DEFAULT '',period_summary TEXT NOT NULL DEFAULT '',row_count_hint INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE project_batches(project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,batch_hash TEXT NOT NULL REFERENCES batch(hash) ON DELETE CASCADE,source_project_id TEXT NOT NULL DEFAULT '',acquired_at TEXT NOT NULL DEFAULT '',purpose TEXT NOT NULL DEFAULT '',referenced_at TEXT NOT NULL,PRIMARY KEY(project_id, batch_hash));
             CREATE TABLE obs(id TEXT PRIMARY KEY,batch TEXT REFERENCES batch ON DELETE CASCADE,owner TEXT,src TEXT,dst TEXT,stamp TEXT,amount INTEGER,bal INTEGER,evidence TEXT,note TEXT,currency TEXT NOT NULL DEFAULT 'CNY',orig_seq INTEGER NOT NULL DEFAULT 0,ledger_seq INTEGER,source_id TEXT NOT NULL DEFAULT '',orig_sheet TEXT NOT NULL DEFAULT '',orig_row INTEGER,orig_page TEXT NOT NULL DEFAULT '',page_seq TEXT NOT NULL DEFAULT '',verify_status TEXT NOT NULL DEFAULT '',self_card TEXT NOT NULL DEFAULT '',counter_name TEXT NOT NULL DEFAULT '',counter_bank TEXT NOT NULL DEFAULT '',bank_ref TEXT NOT NULL DEFAULT '',summary TEXT NOT NULL DEFAULT '',extra_json TEXT NOT NULL DEFAULT '{}',time_precision TEXT NOT NULL DEFAULT 'date_only');
             CREATE TABLE pairs(a TEXT PRIMARY KEY REFERENCES obs ON DELETE CASCADE,b TEXT UNIQUE REFERENCES obs ON DELETE CASCADE);
             CREATE TABLE quarantine(id TEXT PRIMARY KEY,batch TEXT REFERENCES batch ON DELETE CASCADE,sheet TEXT,line INT,col TEXT,code TEXT,raw_value TEXT,detail TEXT,owner TEXT,stamp TEXT,amount INT,raw_line TEXT);
             CREATE TABLE review_decisions(project_id TEXT NOT NULL DEFAULT 'default' REFERENCES projects(id) ON DELETE CASCADE,a TEXT NOT NULL REFERENCES obs(id) ON DELETE CASCADE,b TEXT NOT NULL REFERENCES obs(id) ON DELETE CASCADE,kind TEXT NOT NULL,reason TEXT NOT NULL,PRIMARY KEY(project_id, a, b));
             CREATE TABLE review_history(seq INTEGER PRIMARY KEY AUTOINCREMENT,project_id TEXT NOT NULL DEFAULT 'default',revision INTEGER NOT NULL,action TEXT NOT NULL,a TEXT NOT NULL,b TEXT NOT NULL,kind TEXT NOT NULL,reason TEXT NOT NULL,created_at TEXT NOT NULL);
             CREATE TABLE principals(id TEXT PRIMARY KEY,project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,name TEXT NOT NULL,kind TEXT NOT NULL DEFAULT 'person',id_type TEXT NOT NULL DEFAULT '',id_number_raw TEXT NOT NULL DEFAULT '',id_number_masked TEXT NOT NULL DEFAULT '',phone_masked TEXT NOT NULL DEFAULT '',notes TEXT NOT NULL DEFAULT '',created_at TEXT NOT NULL);
             CREATE TABLE accounts(id TEXT PRIMARY KEY,project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,principal_id TEXT REFERENCES principals(id) ON DELETE SET NULL,ledger_key TEXT NOT NULL,master_account TEXT,bank_name TEXT NOT NULL DEFAULT '',account_name TEXT NOT NULL DEFAULT '',currency TEXT NOT NULL DEFAULT 'CNY',source_basis TEXT NOT NULL DEFAULT '',confirmed INTEGER NOT NULL DEFAULT 0,created_at TEXT NOT NULL,UNIQUE(project_id, ledger_key));
             CREATE TABLE account_cards(id TEXT PRIMARY KEY,project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,card_no TEXT NOT NULL,valid_from TEXT NOT NULL DEFAULT '',valid_to TEXT NOT NULL DEFAULT '',source_basis TEXT NOT NULL DEFAULT '',status TEXT NOT NULL DEFAULT 'pending',confirmed_at TEXT NOT NULL DEFAULT '',revoked_at TEXT NOT NULL DEFAULT '',revoke_reason TEXT NOT NULL DEFAULT '',UNIQUE(project_id, account_id, card_no));
             CREATE TABLE stable_events(project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,stable_event_id TEXT NOT NULL,src TEXT NOT NULL,dst TEXT NOT NULL,currency TEXT NOT NULL,amount INTEGER NOT NULL,stamp TEXT NOT NULL,basis_kind TEXT NOT NULL,rule_version TEXT NOT NULL,updated_rev INTEGER NOT NULL,PRIMARY KEY(project_id, stable_event_id));
             CREATE TABLE stable_event_obs(project_id TEXT NOT NULL,stable_event_id TEXT NOT NULL,obs_id TEXT NOT NULL REFERENCES obs(id) ON DELETE CASCADE,PRIMARY KEY(project_id, obs_id),FOREIGN KEY(project_id, stable_event_id) REFERENCES stable_events(project_id, stable_event_id) ON DELETE CASCADE);
             CREATE TABLE tasks(project_id TEXT NOT NULL DEFAULT 'default' REFERENCES projects(id) ON DELETE CASCADE,name TEXT NOT NULL,task_uid TEXT NOT NULL UNIQUE,anchor TEXT REFERENCES obs(id) ON DELETE SET NULL,anchor_status TEXT NOT NULL DEFAULT 'valid',hops INTEGER NOT NULL,direction TEXT NOT NULL DEFAULT 'forward',hop_window_days INTEGER,cutoff_date TEXT NOT NULL DEFAULT '',rule_version TEXT NOT NULL DEFAULT 'v1.2-p4',scope_batches_json TEXT NOT NULL DEFAULT '[]',known_accounts_json TEXT NOT NULL DEFAULT '[]',missing_counterparties_json TEXT NOT NULL DEFAULT '[]',needs_refresh INTEGER NOT NULL DEFAULT 0,impact_note TEXT NOT NULL DEFAULT '',created_at TEXT NOT NULL,updated_at TEXT NOT NULL,PRIMARY KEY(project_id, name));
             CREATE TABLE runs(name TEXT,revision INT,n INT,PRIMARY KEY(name,revision));
             CREATE TABLE task_runs(run_id INTEGER PRIMARY KEY AUTOINCREMENT,project_id TEXT NOT NULL,task_name TEXT NOT NULL,revision INTEGER NOT NULL,rule_version TEXT NOT NULL,scope_batches_json TEXT NOT NULL,known_accounts_json TEXT NOT NULL,missing_counterparties_json TEXT NOT NULL,event_count INTEGER NOT NULL,total_amount INTEGER NOT NULL,status TEXT NOT NULL DEFAULT 'active',diff_summary TEXT NOT NULL DEFAULT '',created_at TEXT NOT NULL,FOREIGN KEY(project_id, task_name) REFERENCES tasks(project_id, name) ON DELETE CASCADE);
             CREATE TABLE task_run_events(run_id INTEGER NOT NULL REFERENCES task_runs(run_id) ON DELETE CASCADE,project_id TEXT NOT NULL,stable_event_id TEXT NOT NULL,src TEXT NOT NULL,dst TEXT NOT NULL,currency TEXT NOT NULL,amount INTEGER NOT NULL,stamp TEXT NOT NULL,pending INTEGER NOT NULL,obs_ids_json TEXT NOT NULL,batch_hashes_json TEXT NOT NULL);
             CREATE TABLE task_canvas(project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,task_name TEXT NOT NULL,pinned_json TEXT NOT NULL DEFAULT '{}',hidden_json TEXT NOT NULL DEFAULT '[]',zoom REAL NOT NULL DEFAULT 1.0,pan_x REAL NOT NULL DEFAULT 0.0,pan_y REAL NOT NULL DEFAULT 0.0,fold_by_principal INTEGER NOT NULL DEFAULT 0,selected_events_json TEXT NOT NULL DEFAULT '[]',updated_at TEXT NOT NULL,PRIMARY KEY(project_id, task_name));
             CREATE TABLE project_cache(project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,cache_key TEXT NOT NULL,revision INTEGER NOT NULL,payload TEXT NOT NULL,updated_at TEXT NOT NULL,PRIMARY KEY(project_id, cache_key));

             -- 旧 v3 已挂接人员且 confirmed=1 的记录
             INSERT INTO principals VALUES('p_old','default','旧库张某','person','身份证','110101198801011111','1101**********1111','','旧数据','2025-06-01T00:00:00Z');
             INSERT INTO accounts VALUES('a_old','default','p_old','6222020001000001','6222020001000001','农行','旧库张某','CNY','旧开户页',1,'2025-06-01T00:00:00Z');

             CREATE TRIGGER fail_v4_mig BEFORE UPDATE OF version ON info WHEN NEW.version = 4
             BEGIN SELECT RAISE(ABORT, 'simulated v3->v4 crash'); END;",
        )
        .unwrap();
    }

    // 失败必须原子回滚回 v3，不残留 identity_history 表
    let err = Store::open_existing(db_path.to_str().unwrap(), key)
        .err()
        .expect("injected trigger must fail v3->v4 migration");
    assert!(err.to_string().contains("simulated v3->v4 crash"));
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        let ver: i64 = conn
            .query_row("SELECT version FROM info", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 3);
        let has_hist: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='identity_history'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_hist, 0, "回滚后不得残留 identity_history");
        conn.execute("DROP TRIGGER fail_v4_mig", []).unwrap();
    }

    // 清除触发器后迁移成功至 v4，且旧记录绝不得被自动升级为 verified！
    let st = Store::open_existing(db_path.to_str().unwrap(), key).unwrap();
    assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 4);
    st.verify_integrity().unwrap();

    let prins = st.principals_in_project(DEFAULT_PROJECT_ID).unwrap();
    assert_eq!(prins.len(), 1);
    assert_eq!(
        prins[0].identity_status, "unverified",
        "旧库主体绝不得自动升级为 verified"
    );
    let accts = st.accounts_in_project(DEFAULT_PROJECT_ID).unwrap();
    assert_eq!(accts.len(), 1);
    assert!(accts[0].confirmed);
    assert_eq!(
        accts[0].identity_status, "unverified",
        "旧库 confirmed=1 且已挂接人员的账户绝不得自动升级为 verified"
    );
    let ctx = st.identity_context_in_project(DEFAULT_PROJECT_ID).unwrap();
    assert_eq!(
        ctx.principal_for_account_on_date("6222020001000001", "2025-06-15"),
        None,
        "旧未核实账户不得自动参与按主体折叠"
    );

    let _ = std::fs::remove_file(db_path);
}

/// ② `docs/P4-workbench.md` 独立验收样例端到端全流程 + 跨项目隔离 + 挂起判断 + 密文零明文证件号。
#[test]
fn p46_independent_acceptance_sample_full_lifecycle() {
    let db_path = temp_path("acceptance", "db");
    let key = "p46-accept-key";
    let card_j = "006222020001000001"; // 张某·卡甲（含前导零）
    let card_y = "006222020001000002"; // 张某·卡乙（含前导零）
    let raw_id_zhang = "110101198706153321";
    let raw_id_other = "110101199002028876";

    let f_a1 = temp_path("a-card1", "xlsx");
    let f_a2 = temp_path("a-card2", "xlsx");
    let f_b = temp_path("b-master", "xlsx");
    let f_j = temp_path("zhang-j", "xlsx");

    write_std_xlsx(
        &f_a1,
        "A_CARD1",
        "宏远联合社",
        "SRC_A1",
        &[
            (
                "2025-06-01",
                "09:00:00",
                "收",
                "200.00",
                "200.00",
                "FIN_F",
                "财政专户",
                "补贴拨款",
            ),
            (
                "2025-06-02",
                "10:00:00",
                "付",
                "10.00",
                "190.00",
                card_j,
                "张某",
                "A卡1付甲",
            ),
            (
                "2025-06-05",
                "",
                "付",
                "50.00",
                "140.00",
                card_y,
                "张某",
                "A卡1付乙",
            ),
        ],
    );
    write_std_xlsx(
        &f_a2,
        "A_CARD2",
        "宏远联合社",
        "SRC_A2",
        &[
            (
                "2025-06-01",
                "09:05:00",
                "收",
                "100.00",
                "100.00",
                "FIN_F",
                "财政专户",
                "备付金",
            ),
            (
                "2025-06-03",
                "11:00:00",
                "付",
                "20.00",
                "80.00",
                card_j,
                "张某",
                "A卡2付甲",
            ),
        ],
    );
    write_std_xlsx(
        &f_b,
        "B_MASTER",
        "城建公司",
        "SRC_B",
        &[
            (
                "2025-06-01",
                "10:00:00",
                "收",
                "100.00",
                "100.00",
                "FIN_F",
                "财政专户",
                "拨款",
            ),
            (
                "2025-06-04",
                "14:00:00",
                "付",
                "40.00",
                "60.00",
                card_j,
                "张某",
                "B付甲",
            ),
        ],
    );
    write_std_xlsx(
        &f_j,
        card_j,
        "张某",
        "SRC_J",
        &[
            (
                "2025-06-02",
                "10:00:00",
                "收",
                "10.00",
                "10.00",
                "A_CARD1",
                "宏远联合社",
                "收A卡1",
            ),
            (
                "2025-06-03",
                "11:00:00",
                "收",
                "20.00",
                "30.00",
                "A_CARD2",
                "宏远联合社",
                "收A卡2",
            ),
            (
                "2025-06-04",
                "14:00:00",
                "收",
                "40.00",
                "70.00",
                "B_MASTER",
                "城建公司",
                "收B",
            ),
        ],
    );

    let ba1 = read(&f_a1, false).unwrap();
    let ba2 = read(&f_a2, false).unwrap();
    let bb = read(&f_b, false).unwrap();
    let bj = read(&f_j, false).unwrap();

    let mut st = Store::create_new(db_path.to_str().unwrap(), key).unwrap();
    st.create_project("p_main", "主验收项目", Some(2025), "P4.6验收")
        .unwrap();
    st.create_project("p_other", "隔离对比项目", Some(2025), "跨项目隔离")
        .unwrap();

    // 导入 A 两卡 + B 至主项目
    st.add_to_project("p_main", &ba1, "首导A1", None).unwrap();
    st.add_to_project("p_main", &ba2, "首导A2", None).unwrap();
    st.add_to_project("p_main", &bb, "首导B", None).unwrap();

    // 核实机构 A（含两张卡 A_CARD1 / A_CARD2）和机构 B
    let IdentityMatchHint::Created(pa) = st
        .register_principal(
            "p_main",
            "宏远联合社",
            "org",
            "统一社会信用代码",
            "91110000MA0000001A",
            "",
            "",
            None,
            None,
        )
        .unwrap()
    else {
        panic!("expected pa");
    };
    st.verify_principal_identity("p_main", &pa.id, "统一社会信用代码", None, "工商执照", None)
        .unwrap();
    let acct_a = st
        .register_account(
            "p_main",
            "A_MASTER",
            "农行",
            "宏远联合社",
            Some("A_MASTER"),
            Some(&pa.id),
            "开户资料",
            true,
            None,
        )
        .unwrap();
    st.verify_account_identity("p_main", &acct_a.id, &pa.id, "农行开户回单", None)
        .unwrap();
    let c_a1 = st
        .bind_card(
            "p_main",
            &acct_a.id,
            "A_CARD1",
            "2025-01-01",
            "2025-12-31",
            "开户卡清单",
            None,
        )
        .unwrap();
    let c_a2 = st
        .bind_card(
            "p_main",
            &acct_a.id,
            "A_CARD2",
            "2025-01-01",
            "2025-12-31",
            "开户卡清单",
            None,
        )
        .unwrap();
    st.confirm_card("p_main", &c_a1.id, None).unwrap();
    st.confirm_card("p_main", &c_a2.id, None).unwrap();

    let IdentityMatchHint::Created(pb) = st
        .register_principal(
            "p_main",
            "城建公司",
            "org",
            "统一社会信用代码",
            "91110000MA0000002B",
            "",
            "",
            None,
            None,
        )
        .unwrap()
    else {
        panic!("expected pb");
    };
    st.verify_principal_identity("p_main", &pb.id, "统一社会信用代码", None, "工商执照", None)
        .unwrap();
    let acct_b = st
        .register_account(
            "p_main",
            "B_MASTER",
            "建行",
            "城建公司",
            Some("B_MASTER"),
            Some(&pb.id),
            "开户资料",
            true,
            None,
        )
        .unwrap();
    st.verify_account_identity("p_main", &acct_b.id, &pb.id, "建行开户回单", None)
        .unwrap();

    // 1. 验收点一：甲为 2 个已核主体 3 笔 70 元（身份待核）、乙为 1 个已核主体 1 笔 50 元（独立分列）
    let rows_ab = st.rows_in_project("p_main").unwrap();
    let evs_ab = st.view_in_project("p_main").unwrap();
    let id_ctx = st.identity_context_in_project("p_main").unwrap();
    let clues = resolve_counterparty_clues_from_events(&evs_ab, &rows_ab, &id_ctx);
    let cj = clues.iter().find(|c| c.account_no == card_j).unwrap();
    let cy = clues.iter().find(|c| c.account_no == card_y).unwrap();
    assert_eq!(cj.verified_party_count, 2);
    assert_eq!(cj.unverified_account_count, 0);
    assert_eq!(cj.tx_count, 3);
    assert_eq!(cj.our_out_tx_count, 3);
    assert_eq!(cj.our_in_tx_count, 0);
    assert_eq!(cj.total_amount, 7000);
    assert!(!cj.identity_verified);
    assert_eq!(cj.status, CounterpartyClueStatus::UnverifiedAccount);
    assert_eq!(cy.verified_party_count, 1);
    assert_eq!(cy.tx_count, 1);
    assert_eq!(cy.total_amount, 5000);

    // 2. 验收点二：移除 B 后，A 两张卡不能让甲满足两方门槛（仅 1 个已核主体）
    st.unlink_batch_from_project("p_main", &bb.hash, None)
        .unwrap();
    let clues_no_b = resolve_counterparty_clues_from_events(
        &st.view_in_project("p_main").unwrap(),
        &st.rows_in_project("p_main").unwrap(),
        &id_ctx,
    );
    let cj_no_b = clues_no_b.iter().find(|c| c.account_no == card_j).unwrap();
    assert_eq!(
        cj_no_b.verified_party_count, 1,
        "A两卡只计1方，移除B后不满足2方门槛"
    );

    // 重新引用 B 回到主项目
    st.reference_batch_into_project("p_main", &bb.hash, "恢复B核查共同对手", None)
        .unwrap();

    // 3. 验收点三：补入甲流水并人工确认 3 笔收款镜像 -> 仍合计 70 元（绝不重复算 140），且仅流水缺证仍身份待核、不合并乙
    st.add_to_project("p_main", &bj, "补调张某卡甲流水", None)
        .unwrap();
    let cands = st.candidates_in_project("p_main").unwrap();
    assert_eq!(cands.len(), 3);
    for c in &cands {
        st.decide_in_project(
            "p_main",
            &c.a,
            &c.b,
            ReviewKind::Confirmed,
            "双方回单一致",
            None,
        )
        .unwrap();
    }
    let evs_after_j = st.view_in_project("p_main").unwrap();
    let j_in_total: i128 = evs_after_j
        .iter()
        .filter(|e| e.row.dst == card_j && !e.pending)
        .map(|e| i128::from(e.row.amount))
        .sum();
    assert_eq!(j_in_total, 7000, "补甲流水并确认三笔后仍为 70 元");
    let clues_after_j = resolve_counterparty_clues_from_events(
        &evs_after_j,
        &st.rows_in_project("p_main").unwrap(),
        &st.identity_context_in_project("p_main").unwrap(),
    );
    let cj_after_j = clues_after_j
        .iter()
        .find(|c| c.account_no == card_j)
        .unwrap();
    assert_eq!(cj_after_j.tx_count, 3, "双边确认后线索去重仍计 3 笔");
    assert_eq!(
        cj_after_j.total_amount, 7000,
        "双边确认后线索去重仍为 70 元"
    );
    assert_eq!(cj_after_j.pending_tx_count, 0);
    assert!(cj_after_j.has_own_ledger);
    assert!(!cj_after_j.identity_verified);

    // 登记无证件的「张某」并挂接甲、乙，尝试核实必须被拒（缺证件），且主体视图绝不合并甲乙
    let IdentityMatchHint::Created(p_z_noid) = st
        .register_principal(
            "p_main",
            "张某",
            "person",
            "",
            "",
            "",
            "仅有流水无证件",
            None,
            None,
        )
        .unwrap()
    else {
        panic!("expected p_z_noid");
    };
    let acct_j = st
        .register_account(
            "p_main",
            card_j,
            "农行",
            "张某",
            Some(card_j),
            Some(&p_z_noid.id),
            "流水抬头",
            true,
            None,
        )
        .unwrap();
    let acct_y = st
        .register_account(
            "p_main",
            card_y,
            "建行",
            "张某",
            Some(card_y),
            Some(&p_z_noid.id),
            "对手行",
            true,
            None,
        )
        .unwrap();
    assert!(
        st.verify_principal_identity("p_main", &p_z_noid.id, "", None, "只有流水", None)
            .is_err(),
        "缺完整证件号不得通过身份核实"
    );
    assert!(
        st.verify_account_identity("p_main", &acct_j.id, &p_z_noid.id, "流水", None)
            .is_err(),
        "持有人未核实证件时不得确认账户归属为已核实主体"
    );
    let proj_still_unverified = project_three_tier_with_identity(
        &evs_after_j,
        None,
        &GraphFilter {
            fold_by_principal: true,
            ..GraphFilter::default()
        },
        &BTreeSet::new(),
        &st.identity_context_in_project("p_main").unwrap(),
    );
    assert!(
        !proj_still_unverified
            .visible_nodes
            .contains(&trace_core::graph::principal_node_key(&p_z_noid.id)),
        "仅取得流水但缺证件仍为身份待核，绝不得折叠合并甲乙"
    );

    // 4. 验收点四：补充完整证件号并核实主体与甲/乙两卡归属 -> 主体视图 4 笔 120 元，账户视图仍分列 70 + 50
    st.verify_principal_identity(
        "p_main",
        &p_z_noid.id,
        "身份证",
        Some(raw_id_zhang),
        "银行开户底档+身份证复印件",
        None,
    )
    .unwrap();
    // 证件号冲突拦截：用另一不同证件号再次核实同一主体必须被拒
    assert!(
        st.verify_principal_identity(
            "p_main",
            &p_z_noid.id,
            "身份证",
            Some(raw_id_other),
            "冲突证件",
            None
        )
        .is_err(),
        "不同证件号冲突必须拒绝静默覆盖"
    );
    st.verify_account_identity(
        "p_main",
        &acct_j.id,
        &p_z_noid.id,
        "农行开户资料确认甲卡",
        None,
    )
    .unwrap();
    st.verify_account_identity(
        "p_main",
        &acct_y.id,
        &p_z_noid.id,
        "建行开户资料确认乙卡",
        None,
    )
    .unwrap();

    let id_ctx_verified = st.identity_context_in_project("p_main").unwrap();
    let proj_principal = project_three_tier_with_identity(
        &evs_after_j,
        None,
        &GraphFilter {
            fold_by_principal: true,
            ..GraphFilter::default()
        },
        &BTreeSet::new(),
        &id_ctx_verified,
    );
    assert!(proj_principal
        .visible_nodes
        .contains(&trace_core::graph::principal_node_key(&p_z_noid.id)));
    let zhang_total_cnt: usize = proj_principal
        .visible_edges
        .iter()
        .filter(|((_, dst), _)| dst == &trace_core::graph::principal_node_key(&p_z_noid.id))
        .map(|(_, e)| e.count())
        .sum();
    let zhang_total_amt: i128 = proj_principal
        .visible_edges
        .iter()
        .filter(|((_, dst), _)| dst == &trace_core::graph::principal_node_key(&p_z_noid.id))
        .map(|(_, e)| e.amount())
        .sum();
    assert_eq!(zhang_total_cnt, 4, "主体视图应合并甲乙共 4 笔");
    assert_eq!(zhang_total_amt, 12_000, "主体视图应合并甲乙共 120.00 元");

    let proj_account = project_three_tier_with_identity(
        &evs_after_j,
        None,
        &GraphFilter {
            fold_by_principal: false,
            ..GraphFilter::default()
        },
        &BTreeSet::new(),
        &id_ctx_verified,
    );
    assert!(proj_account.visible_nodes.contains(card_j));
    assert!(proj_account.visible_nodes.contains(card_y));
    assert!(!proj_account
        .visible_nodes
        .contains(&trace_core::graph::principal_node_key(&p_z_noid.id)));

    // 5. 验收点五：撤销乙归属 -> 立即恢复甲乙分列，原始流水 obs 丝毫不变，且写入身份留痕
    let obs_before = st.rows_in_project("p_main").unwrap();
    st.revoke_account_identity("p_main", &acct_y.id, "核实乙卡原件不符，撤销归属", None)
        .unwrap();
    assert_eq!(st.rows_in_project("p_main").unwrap(), obs_before);
    let id_ctx_revoked = st.identity_context_in_project("p_main").unwrap();
    let proj_after_revoke = project_three_tier_with_identity(
        &evs_after_j,
        None,
        &GraphFilter {
            fold_by_principal: true,
            ..GraphFilter::default()
        },
        &BTreeSet::new(),
        &id_ctx_revoked,
    );
    assert!(
        proj_after_revoke.visible_nodes.contains(card_y),
        "撤销乙归属后，乙卡必须在主体视图中恢复独立分列"
    );
    let zhang_after_revoke_amt: i128 = proj_after_revoke
        .visible_edges
        .iter()
        .filter(|((_, dst), _)| dst == &trace_core::graph::principal_node_key(&p_z_noid.id))
        .map(|(_, e)| e.amount())
        .sum();
    assert_eq!(
        zhang_after_revoke_amt, 7_000,
        "撤销乙后张某[主体]仅保留甲卡 70 元"
    );

    let hist = st.identity_history_in_project("p_main").unwrap();
    assert!(hist.iter().any(|h| h.action == "verify_principal"));
    assert!(hist.iter().any(|h| h.action == "verify_account"));
    assert!(hist.iter().any(|h| h.action == "revoke_account"));

    // 5.5 撤销主体核实并删除甲流水依据后：绝不沿用旧已核身份，且甲流水覆盖立即恢复为缺失
    st.revoke_principal_identity("p_main", &p_z_noid.id, "证件原件复核存疑", None)
        .unwrap();
    st.delete(&bj.hash).unwrap();
    let clues_after_del = resolve_counterparty_clues_from_events(
        &st.view_in_project("p_main").unwrap(),
        &st.rows_in_project("p_main").unwrap(),
        &st.identity_context_in_project("p_main").unwrap(),
    );
    let cj_after_del = clues_after_del
        .iter()
        .find(|c| c.account_no == card_j)
        .unwrap();
    assert!(
        !cj_after_del.identity_verified,
        "撤销主体身份后绝不得沿用旧已核身份"
    );
    assert!(
        !cj_after_del.has_own_ledger,
        "删除甲流水批次后必须恢复为缺失本方流水"
    );
    assert_eq!(cj_after_del.tx_count, 3);
    assert_eq!(cj_after_del.total_amount, 7000);

    // 6. 验收点六：跨项目严格隔离（p_other 零可见、零串用）+ 撤销卡挂起跨卡判断
    assert!(st.principals_in_project("p_other").unwrap().is_empty());
    assert!(st
        .identity_history_in_project("p_other")
        .unwrap()
        .is_empty());

    // 测试撤销跨卡绑定时自动挂起依赖该卡的跨端复核判断
    let f_x1 = temp_path("cross-pay", "xlsx");
    let f_x2 = temp_path("cross-rec", "xlsx");
    write_std_xlsx(
        &f_x1,
        "PAYER_X",
        "付方X",
        "SRC_X1",
        &[
            (
                "2025-06-09",
                "09:00:00",
                "收",
                "100.00",
                "100.00",
                "FIN_X",
                "财政X",
                "期初入账",
            ),
            (
                "2025-06-10",
                "10:00:00",
                "付",
                "88.00",
                "12.00",
                "CARD_K9",
                "收方K",
                "跨卡付",
            ),
        ],
    );
    write_std_xlsx(
        &f_x2,
        "MASTER_K9",
        "收方K",
        "SRC_X2",
        &[(
            "2025-06-10",
            "10:00:00",
            "收",
            "88.00",
            "88.00",
            "PAYER_X",
            "付方X",
            "主号收",
        )],
    );
    let bx1 = read(&f_x1, false).unwrap();
    let bx2 = read(&f_x2, false).unwrap();
    st.add_to_project("p_other", &bx1, "导X1", None).unwrap();
    st.add_to_project("p_other", &bx2, "导X2", None).unwrap();
    let acct_k = st
        .register_account(
            "p_other",
            "MASTER_K9",
            "农行",
            "收方K",
            Some("MASTER_K9"),
            None,
            "开户",
            true,
            None,
        )
        .unwrap();
    let ck = st
        .bind_card(
            "p_other",
            &acct_k.id,
            "CARD_K9",
            "2025-01-01",
            "2025-12-31",
            "银行证明",
            None,
        )
        .unwrap();
    st.confirm_card("p_other", &ck.id, None).unwrap();
    let xcands = st.candidates_in_project("p_other").unwrap();
    assert_eq!(xcands.len(), 1);
    st.decide_in_project(
        "p_other",
        &xcands[0].a,
        &xcands[0].b,
        ReviewKind::Confirmed,
        "跨卡核实",
        None,
    )
    .unwrap();
    assert_eq!(st.decisions_in_project("p_other").unwrap().len(), 1);

    st.revoke_card("p_other", &ck.id, "卡证明作废", None)
        .unwrap();
    assert!(
        st.decisions_in_project("p_other").unwrap().is_empty(),
        "撤销卡归属后依赖该卡的跨卡判断不得继续作为有效决定沿用"
    );
    let susp = st.suspended_decisions_in_project("p_other").unwrap();
    assert_eq!(susp.len(), 1);
    assert!(susp[0].suspended_reason.contains("CARD_K9"));

    // 7. 磁盘密文零明文证件号检查
    drop(st);
    let raw_bytes = std::fs::read(&db_path).unwrap();
    assert!(
        !raw_bytes
            .windows(raw_id_zhang.len())
            .any(|w| w == raw_id_zhang.as_bytes()),
        "加密库磁盘字节严禁出现明文证件号"
    );

    for p in [db_path, f_a1, f_a2, f_b, f_j, f_x1, f_x2] {
        let _ = std::fs::remove_file(p);
    }
}

/// ③ P4.6 独立复核负例：
/// - 拒绝掩码（`*` / `xx` / `尾号`）及明显残缺证件号（登记、导入预检、核实全链拦截）；
/// - 拒绝既有证件类型冲突与主体类别（自然人/机构）冲突（含登记归并与导入同证预检）；
/// - 已核实账户禁止通过 `verify_account_identity` / `link_account_to_principal` / `register_account` 直接换绑另一主体绕过撤销流程，必须先撤销留痕再重核。
#[test]
fn p46_audit_negative_masked_id_type_kind_conflict_and_no_rebind_bypass_revoke() {
    let db_path = temp_path("neg-guards", "db");
    let key = "p46-neg-key";
    let mut st = Store::create_new(db_path.to_str().unwrap(), key).unwrap();

    // 1. 登记阶段拒绝掩码 / 残缺 / 主体类别与证件类型冲突
    assert!(st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "掩码甲",
            "person",
            "身份证",
            "1101**********1234",
            "",
            "",
            None,
            None
        )
        .is_err());
    assert!(st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "残缺甲",
            "person",
            "身份证",
            "1101011990",
            "",
            "",
            None,
            None
        )
        .is_err());
    assert!(st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "掩码乙",
            "person",
            "身份证",
            "110101xxxx01011234",
            "",
            "",
            None,
            None
        )
        .is_err());
    assert!(st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "类别错配机构",
            "org",
            "身份证",
            "110101198801011234",
            "",
            "",
            None,
            None
        )
        .is_err());
    assert!(st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "类别错配个人",
            "person",
            "统一社会信用代码",
            "91110000MA0000001A",
            "",
            "",
            None,
            None
        )
        .is_err());

    // 2. 合法登记个人 A 与个人 B，检验 verify_principal_identity 拒绝掩码/残缺/证件类型冲突/类别冲突
    let IdentityMatchHint::Created(p_a) = st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "甲自然人",
            "person",
            "",
            "",
            "",
            "",
            None,
            None,
        )
        .unwrap()
    else {
        panic!("expected p_a");
    };
    assert!(st
        .verify_principal_identity(
            DEFAULT_PROJECT_ID,
            &p_a.id,
            "身份证",
            Some("1101****1234"),
            "底档",
            None
        )
        .is_err());
    assert!(st
        .verify_principal_identity(
            DEFAULT_PROJECT_ID,
            &p_a.id,
            "身份证",
            Some("12345"),
            "底档",
            None
        )
        .is_err());
    assert!(st
        .verify_principal_identity(
            DEFAULT_PROJECT_ID,
            &p_a.id,
            "统一社会信用代码",
            Some("91110000MA0000001A"),
            "底档",
            None
        )
        .is_err());

    // 正常核实甲自然人
    let raw_id_a = "110101198901012345";
    st.verify_principal_identity(
        DEFAULT_PROJECT_ID,
        &p_a.id,
        "身份证",
        Some(raw_id_a),
        "身份证原件",
        None,
    )
    .unwrap();

    // 既有证件类型冲突（身份证 vs 护照）在 verify / register / import check 均须拦截
    assert!(st
        .verify_principal_identity(
            DEFAULT_PROJECT_ID,
            &p_a.id,
            "护照",
            Some(raw_id_a),
            "重核",
            None
        )
        .is_err());
    assert!(st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "甲同号换证类",
            "person",
            "护照",
            raw_id_a,
            "",
            "",
            None,
            None
        )
        .is_err());
    assert!(st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "甲同号换机构",
            "org",
            "身份证",
            raw_id_a,
            "",
            "",
            None,
            None
        )
        .is_err());
    assert!(st
        .check_import_identity_in_project(DEFAULT_PROJECT_ID, "甲自然人", "护照", Some(raw_id_a))
        .is_err());
    // 导入预检面对掩码证件号严禁误命中已有主体
    let masked_chk = st
        .check_import_identity_in_project(
            DEFAULT_PROJECT_ID,
            "无名",
            "身份证",
            Some("1101**********2345"),
        )
        .unwrap();
    assert_eq!(masked_chk, trace_store::ImportIdentityCheck::None);

    // 3. 已核实账户禁止直接换绑另一主体绕过撤销！
    let IdentityMatchHint::Created(p_b) = st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "乙自然人",
            "person",
            "身份证",
            "110101199102026789",
            "",
            "",
            None,
            None,
        )
        .unwrap()
    else {
        panic!("expected p_b");
    };
    st.verify_principal_identity(
        DEFAULT_PROJECT_ID,
        &p_b.id,
        "身份证",
        None,
        "身份证原件",
        None,
    )
    .unwrap();

    let acct = st
        .register_account(
            DEFAULT_PROJECT_ID,
            "6222020007777777",
            "工行",
            "甲自然人",
            Some("6222020007777777"),
            Some(&p_a.id),
            "开户",
            true,
            None,
        )
        .unwrap();
    st.verify_account_identity(DEFAULT_PROJECT_ID, &acct.id, &p_a.id, "工行开户回单", None)
        .unwrap();

    // 三条路径均严禁直接把已核属甲的账户换绑给乙（必须先撤销留痕！）
    assert!(st
        .verify_account_identity(DEFAULT_PROJECT_ID, &acct.id, &p_b.id, "试图直接换绑", None)
        .is_err());
    assert!(st
        .link_account_to_principal(DEFAULT_PROJECT_ID, &acct.id, &p_b.id, "试图绕过", None)
        .is_err());
    assert!(st
        .register_account(
            DEFAULT_PROJECT_ID,
            "6222020007777777",
            "工行",
            "乙自然人",
            None,
            Some(&p_b.id),
            "试图覆写",
            true,
            None
        )
        .is_err());

    // 先显式撤销原归属留痕后，才允许重新核实归属乙
    st.revoke_account_identity(DEFAULT_PROJECT_ID, &acct.id, "原核实有误，改核乙", None)
        .unwrap();
    let rebound = st
        .verify_account_identity(
            DEFAULT_PROJECT_ID,
            &acct.id,
            &p_b.id,
            "新开户回单确认归乙",
            None,
        )
        .unwrap();
    assert_eq!(rebound.principal_id.as_deref(), Some(p_b.id.as_str()));
    assert_eq!(rebound.identity_status, "verified");

    let _ = std::fs::remove_file(db_path);
}
