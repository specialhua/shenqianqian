//! P4 完整集成与反例回归测试套件（全合成数据、完全离线）：
//! ① 空库与旧 v1 / v2 SQLCipher 库版本化迁移、失败原子回滚重开、旧任务保留与未知高版本拒绝；
//! ② 跨年多项目显式引用批次、SQL 查询层严格项目隔离（含候选/复核、身份、任务、画布、缓存）、
//!    解除引用与物理删除分开、影响预估、失效锚点清晰标注与派生明细清理；
//! ③ 四级人员库（人-账-卡-观察）：证件号仅加密保存且日志/报告/公开视图/密文文件均零明文泄露、
//!    同证件强提示人工确认、仅同名严禁自动合并、卡有效期与撤销、仅卡补主号不改 `obs`、
//!    无卡账户级流水单筛、确认后跨卡召回与可选按人折叠；
//! ④ 任务固定范围/锚点/规则版本、历史运行快照与稳定事件 ID、补 B 影响提示后由用户重跑、
//!    实算差异（新增 B→C 65万、两处证据增加、A→B 两笔 70万不变）、每任务画布保存与重开恢复；
//! ⑤ 跨进程 `ledger` CLI 全流程回归与跨进程乐观修订冲突拒绝。

use rusqlite::Connection;
use rust_xlsxwriter::Workbook;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use trace_core::{project_three_tier_with_identity, CardFilter, GraphFilter, ReviewKind};
use trace_store::import::read;
use trace_store::{
    IdentityMatchHint, ImportIdentityMergeSpec, Store, TaskCanvasState, DEFAULT_PROJECT_ID,
    SCHEMA_VERSION,
};

fn temp_path(tag: &str, ext: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "shenqianqian-p4-{tag}-{}-{}.{ext}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name)
}

fn sha256_file(path: &Path) -> String {
    format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
}

fn write_standard_xlsx(
    path: &Path,
    owner: &str,
    owner_name: &str,
    source_id: &str,
    rows: &[(&str, &str, &str, &str, &str, &str, &str, &str)],
) {
    let mut wb = Workbook::new();
    let s1 = wb.add_worksheet();
    s1.set_name("来源").unwrap();
    let meta = [
        ("格式版本", "1"),
        ("本方账号", owner),
        ("本方户名", owner_name),
        ("币种", "CNY"),
        ("金额单位", "元"),
        ("来源类型", "银行表格"),
        ("原件编号", source_id),
        ("原件摘要", "synthetic"),
        ("提取版本", "p4-test"),
        ("查询起日", "2025-06-01"),
        ("查询止日", "2025-07-31"),
        ("期初余额", "0.00"),
        ("完整性依据", "合成P4测试样例"),
    ];
    for (i, (k, v)) in meta.iter().enumerate() {
        s1.write_string(i as u32, 0, *k).unwrap();
        s1.write_string(i as u32, 1, *v).unwrap();
    }
    let s2 = wb.add_worksheet();
    s2.set_name("流水").unwrap();
    let head = [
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
    for (c, h) in head.iter().enumerate() {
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

/// ① 空库直建 v3 + 旧 v1 / v2 SQLCipher 加密库迁移、失败原子回滚重开、旧任务保留与未知版本拒绝。
#[test]
fn p4_1_empty_v1_v2_migration_rollback_reopen_and_old_tasks_preserved() {
    let key = "p4-mig-synthetic-key";

    // 1. 空库直接初始化 v4
    let empty_db = temp_path("empty-v4", "db");
    {
        let st = Store::create_new(empty_db.to_str().unwrap(), key).unwrap();
        assert_eq!(st.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(SCHEMA_VERSION, 4);
        st.verify_integrity().unwrap();
        let projs = st.projects().unwrap();
        assert_eq!(projs.len(), 1);
        assert_eq!(projs[0].id, DEFAULT_PROJECT_ID);
    }

    // 2. 构造旧 v1 加密库（含旧 batch / obs / pairs / tasks / runs），注入失败触发器验证整体原子回滚
    let v1_db = temp_path("legacy-v1", "db");
    {
        let conn = Connection::open(&v1_db).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        conn.execute_batch(
            "CREATE TABLE info(uid TEXT PRIMARY KEY,revision INTEGER,version INTEGER);
             INSERT INTO info VALUES('uid-v1-test', 2, 1);
             CREATE TABLE batch(hash TEXT PRIMARY KEY,meta TEXT);
             CREATE TABLE obs(id TEXT PRIMARY KEY,batch TEXT REFERENCES batch ON DELETE CASCADE,owner TEXT,src TEXT,dst TEXT,stamp TEXT,amount INTEGER,bal INTEGER,evidence TEXT,note TEXT);
             CREATE TABLE pairs(a TEXT PRIMARY KEY REFERENCES obs ON DELETE CASCADE,b TEXT UNIQUE REFERENCES obs ON DELETE CASCADE);
             CREATE TABLE tasks(name TEXT PRIMARY KEY,anchor TEXT REFERENCES obs ON DELETE SET NULL,hops INT);
             CREATE TABLE runs(name TEXT,revision INT,n INT,PRIMARY KEY(name,revision));
             INSERT INTO batch VALUES('hA', '{\"本方账号\":\"A\"}');
             INSERT INTO batch VALUES('hB', '{\"本方账号\":\"B\"}');
             INSERT INTO obs VALUES('hA:2','hA','A','F','A','2025-06-01 10:00:00',100000000,100000000,'A 流水!2','拨款');
             INSERT INTO obs VALUES('hA:3','hA','A','A','B','2025-06-02 10:00:00',60000000,40000000,'A 流水!3','付款1');
             INSERT INTO obs VALUES('hB:2','hB','B','A','B','2025-06-02 10:00:00',60000000,60000000,'B 流水!2','收款1');
             INSERT INTO obs VALUES('hB:4','hB','B','B','C','2025-06-05 10:00:00',65000000,NULL,'B 流水!4','转付C');
             INSERT INTO pairs VALUES('hA:3','hB:2');
             INSERT INTO tasks VALUES('old_v1_task','hA:2',3);
             INSERT INTO runs VALUES('old_v1_task',2,3);
             -- 注入触发器模拟 v1->v3 迁移最后阶段失败，检验单一事务原子回滚
             CREATE TRIGGER fail_v3_mig BEFORE UPDATE OF version ON info WHEN NEW.version = 3
             BEGIN SELECT RAISE(ABORT, 'simulated v3 migration crash'); END;",
        )
        .unwrap();
    }
    let err_v1 = Store::open_existing(v1_db.to_str().unwrap(), key)
        .err()
        .expect("injected failure must abort v1->v3 migration");
    assert!(err_v1.to_string().contains("simulated v3 migration crash"));
    {
        // 验证完全回滚回 v1，绝无半迁移 v3 表残留
        let conn = Connection::open(&v1_db).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        let ver: i64 = conn
            .query_row("SELECT version FROM info", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 1, "失败后必须保持原 v1 版本");
        let has_projects: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='projects'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_projects, 0, "回滚后不得残留 projects 表");
        conn.execute("DROP TRIGGER fail_v3_mig", []).unwrap();
    }
    // 清除故障后重开：原子迁移至 v4，旧批次、旧配对、旧任务、旧运行全部保留且可重跑
    {
        let mut st = Store::open_existing(v1_db.to_str().unwrap(), key).unwrap();
        assert_eq!(st.schema_version().unwrap(), 4);
        st.verify_integrity().unwrap();
        assert_eq!(st.batches().unwrap().len(), 2);
        assert_eq!(st.decisions().unwrap().len(), 1);
        let tasks = st.tasks().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "old_v1_task");
        assert_eq!(tasks[0].anchor.as_deref(), Some("hA:2"));
        let old_runs = st
            .task_runs_in_project(DEFAULT_PROJECT_ID, "old_v1_task")
            .unwrap();
        assert_eq!(old_runs.len(), 1);
        let (evs, prev) = st.run("old_v1_task").unwrap();
        assert_eq!(prev, Some(2));
        assert_eq!(evs.len(), 3);
    }

    // 3. 构造旧 v2 加密库，验证回滚与成功迁移至 v3 且旧任务完整保留
    let v2_db = temp_path("legacy-v2", "db");
    {
        let conn = Connection::open(&v2_db).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        conn.execute_batch(
            "CREATE TABLE info(uid TEXT PRIMARY KEY,revision INTEGER,version INTEGER);
             INSERT INTO info VALUES('uid-v2-test', 3, 2);
             CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,detail TEXT NOT NULL,migrated_at TEXT NOT NULL);
             INSERT INTO schema_migrations VALUES(2,'v2 base','2025-06-01T00:00:00Z');
             CREATE TABLE batch(hash TEXT PRIMARY KEY,meta TEXT,file_hash TEXT NOT NULL DEFAULT '',source_hash TEXT NOT NULL DEFAULT '',sheet_name TEXT NOT NULL DEFAULT '',mapping_version TEXT NOT NULL DEFAULT '',rules_version TEXT NOT NULL DEFAULT '',rules_digest TEXT NOT NULL DEFAULT '',reconciled_summary TEXT NOT NULL DEFAULT '');
             CREATE TABLE obs(id TEXT PRIMARY KEY,batch TEXT REFERENCES batch ON DELETE CASCADE,owner TEXT,src TEXT,dst TEXT,stamp TEXT,amount INTEGER,bal INTEGER,evidence TEXT,note TEXT,currency TEXT NOT NULL DEFAULT 'CNY',orig_seq INTEGER NOT NULL DEFAULT 0,ledger_seq INTEGER,source_id TEXT NOT NULL DEFAULT '',orig_sheet TEXT NOT NULL DEFAULT '',orig_row INTEGER,orig_page TEXT NOT NULL DEFAULT '',page_seq TEXT NOT NULL DEFAULT '',verify_status TEXT NOT NULL DEFAULT '',self_card TEXT NOT NULL DEFAULT '',counter_name TEXT NOT NULL DEFAULT '',counter_bank TEXT NOT NULL DEFAULT '',bank_ref TEXT NOT NULL DEFAULT '',summary TEXT NOT NULL DEFAULT '',extra_json TEXT NOT NULL DEFAULT '{}');
             CREATE TABLE pairs(a TEXT PRIMARY KEY REFERENCES obs ON DELETE CASCADE,b TEXT UNIQUE REFERENCES obs ON DELETE CASCADE);
             CREATE TABLE quarantine(id TEXT PRIMARY KEY,batch TEXT REFERENCES batch ON DELETE CASCADE,sheet TEXT,line INT,col TEXT,code TEXT,raw_value TEXT,detail TEXT,owner TEXT,stamp TEXT,amount INT,raw_line TEXT);
             CREATE TABLE review_decisions(a TEXT NOT NULL REFERENCES obs ON DELETE CASCADE,b TEXT NOT NULL REFERENCES obs ON DELETE CASCADE,kind TEXT NOT NULL,reason TEXT NOT NULL,PRIMARY KEY(a,b));
             CREATE TABLE review_history(seq INTEGER PRIMARY KEY AUTOINCREMENT,revision INTEGER NOT NULL,action TEXT NOT NULL,a TEXT NOT NULL,b TEXT NOT NULL,kind TEXT NOT NULL,reason TEXT NOT NULL,created_at TEXT NOT NULL);
             CREATE TABLE tasks(name TEXT PRIMARY KEY,anchor TEXT REFERENCES obs ON DELETE SET NULL,hops INT);
             CREATE TABLE runs(name TEXT,revision INT,n INT,PRIMARY KEY(name,revision));
             INSERT INTO batch VALUES('hA2','{}','hA2','hA2','流水','standard-v1','','','');
             INSERT INTO obs(id,batch,owner,src,dst,stamp,amount,bal,evidence,note,currency,orig_seq) VALUES('hA2:2','hA2','A','F','A','2025-06-01 10:00:00',100000000,100000000,'A!2','拨款','CNY',1);
             INSERT INTO obs(id,batch,owner,src,dst,stamp,amount,bal,evidence,note,currency,orig_seq) VALUES('hA2:3','hA2','A','A','B','2025-06-02 10:00:00',50000000,50000000,'A!3','付B','CNY',2);
             INSERT INTO tasks VALUES('old_v2_task','hA2:2',2);
             CREATE TRIGGER fail_v2_to_v3 BEFORE UPDATE OF version ON info WHEN NEW.version = 3
             BEGIN SELECT RAISE(ABORT, 'simulated v2->v3 crash'); END;",
        )
        .unwrap();
    }
    assert!(Store::open_existing(v2_db.to_str().unwrap(), key).is_err());
    {
        let conn = Connection::open(&v2_db).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        let ver: i64 = conn
            .query_row("SELECT version FROM info", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 2, "失败后必须完整回滚回 v2");
        conn.execute("DROP TRIGGER fail_v2_to_v3", []).unwrap();
    }
    {
        let mut st = Store::open_existing(v2_db.to_str().unwrap(), key).unwrap();
        assert_eq!(st.schema_version().unwrap(), 4);
        st.verify_integrity().unwrap();
        let tasks = st.tasks().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "old_v2_task");
        let (evs, _) = st.run("old_v2_task").unwrap();
        assert_eq!(evs.len(), 2);
    }

    // 4. 未知高版本 v99 必须拒绝且原文件字节 SHA-256 丝毫未变
    let v99_db = temp_path("future-v99", "db");
    {
        let conn = Connection::open(&v99_db).unwrap();
        conn.pragma_update(None, "key", key).unwrap();
        conn.execute_batch(
            "CREATE TABLE info(uid TEXT PRIMARY KEY,revision INTEGER,version INTEGER);
             INSERT INTO info VALUES('uid-v99', 0, 99);",
        )
        .unwrap();
    }
    let before_v99 = sha256_file(&v99_db);
    let err_v99 = Store::open_existing(v99_db.to_str().unwrap(), key)
        .err()
        .expect("v99 must be rejected");
    assert!(err_v99.to_string().contains("v99"));
    assert_eq!(sha256_file(&v99_db), before_v99);

    let _ = std::fs::remove_file(empty_db);
    let _ = std::fs::remove_file(v1_db);
    let _ = std::fs::remove_file(v2_db);
    let _ = std::fs::remove_file(v99_db);
}

/// ② 跨年多项目显式引用批次、SQL 查询层严格项目隔离、解除引用与物理删除分开及派生清理。
#[test]
fn p4_2_sql_project_isolation_cross_year_ref_unlink_vs_physical_delete() {
    let db_path = temp_path("project-iso", "db");
    let key = "p4-iso-key";
    let ba = read(&fixture("A.xlsx"), false).unwrap();
    let bb = read(&fixture("B.xlsx"), false).unwrap();

    let mut st = Store::create_new(db_path.to_str().unwrap(), key).unwrap();
    st.create_project("p2025", "2025年财政专项", Some(2025), "首年审计")
        .unwrap();
    st.create_project("p2026", "2026年延伸核查", Some(2026), "跨年延伸")
        .unwrap();
    st.create_project("p_other", "无关项目X", Some(2026), "完全隔离")
        .unwrap();

    // p2025 导入 A，p_other 导入 B
    assert!(st.add_to_project("p2025", &ba, "2025首导", None).unwrap());
    assert!(st
        .add_to_project("p_other", &bb, "无关项目导入", None)
        .unwrap());

    // 在 p2025 写入缓存、人员、画布、任务
    st.put_project_cache("p2025", "summary", "p2025-secret-cache")
        .unwrap();
    st.register_principal(
        "p2025",
        "项目一专员",
        "person",
        "身份证",
        "110101199001019999",
        "",
        "",
        None,
        None,
    )
    .unwrap();
    let anchor_a = format!("{}:2", ba.hash);
    let anchor_b = format!("{}:2", bb.hash);
    st.save_task_in_project("p2025", "t25", &anchor_a, 3, None, None)
        .unwrap();
    let mut canvas25 = TaskCanvasState::default();
    canvas25.zoom = 1.35;
    canvas25.pinned_positions.insert("A".into(), (120.0, 60.0));
    st.save_canvas("p2025", "t25", &canvas25, None).unwrap();

    // 严格 SQL 隔离断言：p2026 与 p_other 绝不可加载 p2025 的任何数据，反之亦然
    assert!(st.batches_in_project("p2026").unwrap().is_empty());
    assert!(st.rows_in_project("p2026").unwrap().is_empty());
    assert!(st.candidates_in_project("p2026").unwrap().is_empty());
    assert!(st.decisions_in_project("p2026").unwrap().is_empty());
    assert!(st.principals_in_project("p2026").unwrap().is_empty());
    assert!(st.tasks_in_project("p2026").unwrap().is_empty());
    assert!(st.load_canvas("p2026", "t25").unwrap().is_none());
    assert!(st.get_project_cache("p2026", "summary").unwrap().is_none());

    // p2025 绝不能拿无关项目 p_other 的行当锚点或做复核
    assert!(st
        .save_task_in_project("p2025", "illegal", &anchor_b, 2, None, None)
        .is_err());
    assert!(st
        .decide_in_project(
            "p2025",
            &format!("{}:3", ba.hash),
            &format!("{}:2", bb.hash),
            ReviewKind::Confirmed,
            "跨项目非法配对",
            None
        )
        .is_err());

    // 禁止对已存在于本机其他项目的批次静默复制导入，必须显式走跨年引用并填目的
    assert!(st.add_to_project("p2026", &ba, "尝试静默导", None).is_err());
    assert!(st
        .reference_batch_into_project("p2026", &ba.hash, "", None)
        .is_err());
    let ref26 = st
        .reference_batch_into_project("p2026", &ba.hash, "2026年延伸核查历史资金", None)
        .unwrap();
    assert_eq!(ref26.source_project_id, "p2025", "跨年引用不得改写原属项目");
    assert_eq!(ref26.purpose, "2026年延伸核查历史资金");
    assert_eq!(st.rows_in_project("p2026").unwrap().len(), 4);

    // 在 p2026 建任务、跑任务、写缓存，随后仅从 p2026 解除引用（绝不删底层批次、绝不影响 p2025）
    st.save_task_in_project("p2026", "t26", &anchor_a, 3, None, None)
        .unwrap();
    st.run_task_in_project("p2026", "t26", None).unwrap();
    st.put_project_cache("p2026", "k1", "v26").unwrap();

    let unlink_imp = st.preview_unlink_batch("p2026", &ba.hash).unwrap();
    assert!(!unlink_imp.is_physical_delete);
    assert_eq!(unlink_imp.affected_projects, vec!["p2026".to_owned()]);
    assert_eq!(
        unlink_imp.invalidated_anchor_tasks,
        vec![("p2026".to_owned(), "t26".to_owned())]
    );

    st.unlink_batch_from_project("p2026", &ba.hash, None)
        .unwrap();
    assert!(st.rows_in_project("p2026").unwrap().is_empty());
    assert!(st.get_project_cache("p2026", "k1").unwrap().is_none());
    let t26_after = st.tasks_in_project("p2026").unwrap().pop().unwrap();
    assert_eq!(t26_after.anchor_status, "unlinked");
    let run_err = st.run_task_in_project("p2026", "t26", None).unwrap_err();
    assert!(run_err.to_string().contains("解除引用"));
    let runs26 = st.task_runs_in_project("p2026", "t26").unwrap();
    assert_eq!(runs26[0].status, "invalidated_input_deleted");
    assert!(
        st.task_run_snapshot("p2026", runs26[0].run_id)
            .unwrap()
            .unwrap()
            .events
            .is_empty(),
        "解除引用后历史运行事件明细必须清空，防止残留已移除数据"
    );

    // 关键验证：p2025 完全不受 p2026 解除引用的影响！
    assert_eq!(st.rows_in_project("p2025").unwrap().len(), 4);
    assert_eq!(
        st.get_project_cache("p2025", "summary").unwrap().as_deref(),
        Some("p2025-secret-cache")
    );
    let r25 = st.run_task_in_project("p2025", "t25", None).unwrap();
    assert_eq!(r25.events.len(), 4);

    // 现在让 p2025 也引用 B、确认两对并重跑，再做物理删除 B 的影响预估与彻底清理
    st.reference_batch_into_project("p2025", &bb.hash, "核实B下游去向", None)
        .unwrap();
    st.decide_in_project(
        "p2025",
        &format!("{}:3", ba.hash),
        &format!("{}:2", bb.hash),
        ReviewKind::Confirmed,
        "双边核实",
        None,
    )
    .unwrap();
    st.decide_in_project(
        "p2025",
        &format!("{}:5", ba.hash),
        &format!("{}:3", bb.hash),
        ReviewKind::Confirmed,
        "双边核实",
        None,
    )
    .unwrap();
    let r25_ab = st.run_task_in_project("p2025", "t25", None).unwrap();
    assert_eq!(r25_ab.events.len(), 5);

    let del_imp = st.preview_delete_batch(&bb.hash).unwrap();
    assert!(del_imp.is_physical_delete);
    assert_eq!(del_imp.affected_projects.len(), 2); // p2025 & p_other
    assert_eq!(
        del_imp.shared_events_still_supported, 2,
        "删 B 后 A→B 两笔仍有独立 A 侧观察支持"
    );

    st.delete(&bb.hash).unwrap();
    assert!(st.get_project_cache("p2025", "summary").unwrap().is_none());
    // 历史含 B 的运行快照已标失效且事件明细被彻底抹净，绝不泄露 B 数据
    let runs25 = st.task_runs_in_project("p2025", "t25").unwrap();
    let run_ab_after = runs25
        .iter()
        .find(|r| r.run_id == r25_ab.run.run_id)
        .unwrap();
    assert_eq!(run_ab_after.status, "invalidated_input_deleted");
    assert!(run_ab_after.diff_summary.contains("输入已删除"));
    assert!(st
        .task_run_snapshot("p2025", run_ab_after.run_id)
        .unwrap()
        .unwrap()
        .events
        .is_empty());
    // p_other 随之清空，p2025 重跑恢复仅 A 关系（A→B 两笔 70 万仍在，B→C 退出）
    assert!(st.rows_in_project("p_other").unwrap().is_empty());
    let r25_after_del = st.run_task_in_project("p2025", "t25", None).unwrap();
    assert_eq!(r25_after_del.events.len(), 4);
    assert!(r25_after_del.events.iter().all(|e| e.row.src != "B"));
    assert_eq!(
        r25_after_del.run.missing_counterparties,
        vec!["B".to_owned(), "C".to_owned()]
    );

    let _ = std::fs::remove_file(db_path);
}

/// ③ 四级人员库（证件加密脱敏、同证人工确认、同名不自动并、仅卡补主号不改obs、空卡单筛、有效期/撤销跨卡召回与按人折叠）。
#[test]
fn p4_3_personnel_four_tier_privacy_id_confirm_card_validity_backfill_blank_filter_and_folding() {
    let db_path = temp_path("personnel", "db");
    let key = "p4-prin-key";
    let raw_id = "110101198501011234";
    let masked_id = "1101**********1234";

    let mut st = Store::create_new(db_path.to_str().unwrap(), key).unwrap();

    // 1. 登记人员「张三」+ 合成证件号 -> 公开对象/Debug/报告全部脱敏
    let h1 = st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "张三",
            "person",
            "身份证",
            raw_id,
            "138****0001",
            "初审",
            None,
            None,
        )
        .unwrap();
    let IdentityMatchHint::Created(p_zs) = h1 else {
        panic!("expected Created");
    };
    assert_eq!(p_zs.id_number_masked, masked_id);
    assert!(p_zs.has_id_number);
    assert!(!format!("{p_zs:?}").contains(raw_id));

    // 2. 相同证件号再次登记（未确认归并）-> 必须强提示人工确认，绝不静默合并或建重人
    let h2 = st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "张三（农行户名）",
            "person",
            "身份证",
            raw_id,
            "",
            "二次核查",
            None,
            None,
        )
        .unwrap();
    let IdentityMatchHint::SameIdNumberRequiresConfirm {
        existing,
        id_number_masked,
        prompt,
        ..
    } = h2
    else {
        panic!("expected SameIdNumberRequiresConfirm");
    };
    assert_eq!(existing.id, p_zs.id);
    assert_eq!(id_number_masked, masked_id);
    assert!(!prompt.contains(raw_id));
    assert!(prompt.contains(masked_id));
    assert_eq!(
        st.principals_in_project(DEFAULT_PROJECT_ID).unwrap().len(),
        1
    );

    // 人工确认归并
    let h3 = st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "张三",
            "person",
            "身份证",
            raw_id,
            "",
            "人工确认同人",
            Some(&p_zs.id),
            None,
        )
        .unwrap();
    assert!(matches!(h3, IdentityMatchHint::MergedConfirmed(_)));
    assert_eq!(
        st.principals_in_project(DEFAULT_PROJECT_ID).unwrap().len(),
        1
    );

    // 3. 仅同名「张三」无证件号 -> 严禁自动合并，必须独立建人并给出警告
    let h4 = st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "张三",
            "person",
            "",
            "",
            "",
            "另一同名人员",
            None,
            None,
        )
        .unwrap();
    assert!(matches!(
        h4,
        IdentityMatchHint::CreatedWithSameNameWarning { .. }
    ));
    assert_eq!(
        st.principals_in_project(DEFAULT_PROJECT_ID).unwrap().len(),
        2
    );

    // 4. 导入两份合成流水：
    //    - 张三农行卡（仅给了卡号 622848_ZS，含 1 笔有效期内收款、1 笔越期收款、1 笔空卡号结息）
    //    - 对手单位甲（向张三主账号 MASTER_ZS_ABC 付款两笔：2025-06-02 有效期内，2025-07-05 越期）
    //    - 张三建行账户（ACC_ZS_CCB，向丙付款 200 元）
    let f_zs_abc = temp_path("zs-abc", "xlsx");
    write_standard_xlsx(
        &f_zs_abc,
        "622848_ZS",
        "张三",
        "SRC_ZS_ABC",
        &[
            (
                "2025-06-02",
                "10:00:00",
                "收",
                "500.00",
                "500.00",
                "ACC_JIA",
                "甲公司",
                "收工程款",
            ),
            (
                "2025-06-21",
                "08:00:00",
                "收",
                "27.43",
                "527.43",
                "",
                "银行结息",
                "账户结息",
            ),
            (
                "2025-07-05",
                "10:00:00",
                "收",
                "600.00",
                "1127.43",
                "ACC_JIA",
                "甲公司",
                "越期收款",
            ),
        ],
    );
    let f_jia = temp_path("jia", "xlsx");
    write_standard_xlsx(
        &f_jia,
        "ACC_JIA",
        "甲公司",
        "SRC_JIA",
        &[
            (
                "2025-06-01",
                "09:00:00",
                "收",
                "2000.00",
                "2000.00",
                "FIN_SRC",
                "财政",
                "拨款",
            ),
            (
                "2025-06-02",
                "10:00:00",
                "付",
                "500.00",
                "1500.00",
                "MASTER_ZS_ABC",
                "张三",
                "付张三主号",
            ),
            (
                "2025-07-05",
                "10:00:00",
                "付",
                "600.00",
                "900.00",
                "MASTER_ZS_ABC",
                "张三",
                "越期付张三主号",
            ),
        ],
    );
    let f_zs_ccb = temp_path("zs-ccb", "xlsx");
    write_standard_xlsx(
        &f_zs_ccb,
        "ACC_ZS_CCB",
        "张三",
        "SRC_ZS_CCB",
        &[(
            "2025-06-10",
            "11:00:00",
            "收",
            "300.00",
            "300.00",
            "ACC_JIA",
            "甲公司",
            "建行收款",
        )],
    );

    let mut b_abc = read(&f_zs_abc, false).unwrap();
    // 给第 1、3 笔标上交易卡号，保留第 2 笔结息为空卡号，模拟“同账户下多卡 + 空卡结息”
    b_abc.rows[0].meta.self_card = "622848_ZS".into();
    b_abc.rows[1].meta.self_card.clear();
    b_abc.rows[2].meta.self_card = "622848_ZS".into();
    let b_jia = read(&f_jia, false).unwrap();
    let b_ccb = read(&f_zs_ccb, false).unwrap();

    st.add(&b_abc).unwrap();
    st.add(&b_jia).unwrap();
    st.add(&b_ccb).unwrap();

    // 5. 登记农行仅卡账户（master_account = None）+ 建行账户，并均挂接至张三
    let acct_abc = st
        .register_account(
            DEFAULT_PROJECT_ID,
            "622848_ZS",
            "农业银行",
            "张三",
            None,
            Some(&p_zs.id),
            "开户页",
            false,
            None,
        )
        .unwrap();
    assert_eq!(acct_abc.master_account, None);
    let acct_ccb = st
        .register_account(
            DEFAULT_PROJECT_ID,
            "ACC_ZS_CCB",
            "建设银行",
            "张三",
            Some("ACC_ZS_CCB"),
            Some(&p_zs.id),
            "开户页",
            true,
            None,
        )
        .unwrap();

    // 验证人员库跨行聚合：「张三 -> 农行 1 份 + 建行 1 份」
    let aggs = st
        .principal_aggregates_in_project(DEFAULT_PROJECT_ID)
        .unwrap();
    let zs_agg = aggs.iter().find(|a| a.principal.id == p_zs.id).unwrap();
    assert_eq!(zs_agg.accounts.len(), 2);
    assert_eq!(zs_agg.total_batches, 2);
    let report_txt = st.format_personnel_report(DEFAULT_PROJECT_ID).unwrap();
    assert!(report_txt.contains("农业银行") && report_txt.contains("建设银行"));
    assert!(report_txt.contains(masked_id));
    assert!(!report_txt.contains(raw_id), "人员库报告严禁包含明文证件号");

    // 6. 无卡/空卡号单筛验证：不漏看账户级结息行
    let blank_rows = st
        .rows_in_project_filtered(DEFAULT_PROJECT_ID, &CardFilter::BlankCardOnly)
        .unwrap();
    assert!(blank_rows
        .iter()
        .any(|r| r.owner == "622848_ZS" && r.meta.summary == "账户结息"));
    let card_rows = st
        .rows_in_project_filtered(DEFAULT_PROJECT_ID, &CardFilter::Card("622848_ZS".into()))
        .unwrap();
    assert_eq!(card_rows.len(), 2);

    // 7. 未补主号/未确认卡前：622848_ZS 与 MASTER_ZS_ABC 零跨卡镜像候选
    assert!(st.candidates().unwrap().is_empty());

    // 8. 仅卡后续补主账号（有效期 2025-01-01 ~ 2025-06-30）：obs 原行绝不修改，且立即召回有效期内 500 元镜像候选（不召回越期 600 元）
    let obs_before = st.rows().unwrap();
    let acct_abc_backfilled = st
        .backfill_master_account(
            DEFAULT_PROJECT_ID,
            &acct_abc.id,
            "MASTER_ZS_ABC",
            "银行主卡对应证明",
            "2025-01-01",
            "2025-06-30",
            None,
        )
        .unwrap();
    assert_eq!(
        acct_abc_backfilled.master_account.as_deref(),
        Some("MASTER_ZS_ABC")
    );
    let obs_after = st.rows().unwrap();
    assert_eq!(obs_before, obs_after, "补全主账号严禁篡改任何 obs 原行");

    let cands_valid = st.candidates().unwrap();
    assert_eq!(
        cands_valid.len(),
        1,
        "仅有效期内 2025-06-02 的 500 元应被跨卡召回"
    );
    assert_eq!(cands_valid[0].a, format!("{}:3", b_jia.hash));
    assert_eq!(cands_valid[0].b, format!("{}:2", b_abc.hash));

    // 9. 撤销该卡绑定后，跨卡召回立即停用，原行仍未改
    let card_rec = st
        .account_cards_in_project(DEFAULT_PROJECT_ID)
        .unwrap()
        .into_iter()
        .find(|c| c.card_no == "622848_ZS")
        .unwrap();
    st.revoke_card(DEFAULT_PROJECT_ID, &card_rec.id, "经核换绑失效", None)
        .unwrap();
    assert!(st.candidates().unwrap().is_empty());
    assert_eq!(st.rows().unwrap(), obs_before);

    // 重新确认卡：P4.6 强身份规则下，未人工核实主体证件与账户归属前不得按主体折叠；核实后方可折叠（仍不改原行）
    st.confirm_card(DEFAULT_PROJECT_ID, &card_rec.id, None)
        .unwrap();
    st.decide(
        &format!("{}:3", b_jia.hash),
        &format!("{}:2", b_abc.hash),
        ReviewKind::Confirmed,
        "主卡证明核实",
    )
    .unwrap();
    let evs = st.view().unwrap();
    let id_ctx_unverified = st.identity_context_in_project(DEFAULT_PROJECT_ID).unwrap();
    let unverified_fold = project_three_tier_with_identity(
        &evs,
        None,
        &GraphFilter {
            fold_by_principal: true,
            ..GraphFilter::default()
        },
        &BTreeSet::new(),
        &id_ctx_unverified,
    );
    assert!(
        !unverified_fold
            .visible_nodes
            .contains(&trace_core::graph::principal_node_key(&p_zs.id)),
        "P4.6红线：未完成独立证件身份核实前，即使已挂接人员也绝不得折叠成主体节点"
    );

    // 显式核实主体证件与两账户归属后再测试可选「按人折叠」视图（仍不修改任何原行）
    st.verify_principal_identity(
        DEFAULT_PROJECT_ID,
        &p_zs.id,
        "身份证",
        None,
        "银行开户底档核验",
        None,
    )
    .unwrap();
    st.verify_account_identity(
        DEFAULT_PROJECT_ID,
        &acct_abc.id,
        &p_zs.id,
        "农行开户资料确认",
        None,
    )
    .unwrap();
    st.verify_account_identity(
        DEFAULT_PROJECT_ID,
        &acct_ccb.id,
        &p_zs.id,
        "建行开户资料确认",
        None,
    )
    .unwrap();
    let id_ctx = st.identity_context_in_project(DEFAULT_PROJECT_ID).unwrap();
    let fold_proj = project_three_tier_with_identity(
        &evs,
        None,
        &GraphFilter {
            fold_by_principal: true,
            ..GraphFilter::default()
        },
        &BTreeSet::new(),
        &id_ctx,
    );
    assert!(fold_proj
        .visible_nodes
        .contains(&trace_core::graph::principal_node_key(&p_zs.id)));
    let folded_edge = &fold_proj.visible_edges[&(
        "ACC_JIA".into(),
        trace_core::graph::principal_node_key(&p_zs.id),
    )];
    assert!(folded_edge.count() >= 2);
    assert_eq!(st.rows().unwrap(), obs_before);

    // 10. 关键安全验证：关闭加密库后扫描磁盘原始字节，绝不含明文证件号！
    drop(st);
    let raw_bytes = std::fs::read(&db_path).unwrap();
    assert!(
        !raw_bytes
            .windows(raw_id.len())
            .any(|w| w == raw_id.as_bytes()),
        "SQLCipher 加密库原始文件字节中严禁出现明文证件号"
    );

    let _ = std::fs::remove_file(db_path);
    let _ = std::fs::remove_file(f_zs_abc);
    let _ = std::fs::remove_file(f_jia);
    let _ = std::fs::remove_file(f_zs_ccb);
}

/// ④ 任务固定范围/锚点/规则版本、补 B 影响提示与用户重跑实算差异、稳定事件 ID 与单任务画布跨重启持久化。
#[test]
fn p4_4_task_fixed_scope_impact_prompt_real_diff_stable_events_and_canvas_persistence() {
    let db_path = temp_path("task-diff-canvas", "db");
    let key = "p4-task-key";
    let ba = read(&fixture("A.xlsx"), false).unwrap();
    let bb = read(&fixture("B.xlsx"), false).unwrap();
    let anchor = format!("{}:2", ba.hash);

    let (ab1_stable_id, ab2_stable_id);
    {
        let mut st = Store::create_new(db_path.to_str().unwrap(), key).unwrap();
        st.add(&ba).unwrap();
        let saved = st
            .save_task_in_project(DEFAULT_PROJECT_ID, "audit_main", &anchor, 3, None, None)
            .unwrap();
        assert_eq!(saved.scope_batches, vec![ba.hash.clone()]);
        assert_eq!(
            saved.missing_counterparties,
            vec!["B".to_owned(), "C".to_owned()]
        );

        let run1 = st
            .run_task_in_project(DEFAULT_PROJECT_ID, "audit_main", None)
            .unwrap();
        assert_eq!(run1.events.len(), 4);
        ab1_stable_id = run1
            .events
            .iter()
            .find(|e| e.row.src == "A" && e.row.dst == "B" && e.row.amount == 60_000_000)
            .unwrap()
            .stable_event_id();
        ab2_stable_id = run1
            .events
            .iter()
            .find(|e| e.row.src == "A" && e.row.dst == "B" && e.row.amount == 10_000_000)
            .unwrap()
            .stable_event_id();

        // 为两个不同任务分别保存独立画布状态
        let mut c1 = TaskCanvasState {
            project_id: DEFAULT_PROJECT_ID.into(),
            task_name: "audit_main".into(),
            pinned_positions: BTreeMap::new(),
            hidden_nodes: BTreeSet::from(["C".to_owned()]),
            zoom: 1.45,
            pan_x: 42.5,
            pan_y: -19.25,
            fold_by_principal: false,
            selected_events: vec![ab1_stable_id.clone()],
        };
        c1.pinned_positions.insert("A".into(), (210.5, 88.25));
        st.save_canvas(DEFAULT_PROJECT_ID, "audit_main", &c1, None)
            .unwrap();

        let mut c2 = TaskCanvasState::default();
        c2.task_name = "audit_alt".into();
        c2.zoom = 0.8;
        c2.pinned_positions.insert("B".into(), (510.0, 140.0));
        st.save_canvas(DEFAULT_PROJECT_ID, "audit_alt", &c2, None)
            .unwrap();

        // 补入 B：严禁静默自动重跑，必须保留旧运行并提示影响（含命中待补对手 B）
        st.add(&bb).unwrap();
        assert_eq!(
            st.task_runs_in_project(DEFAULT_PROJECT_ID, "audit_main")
                .unwrap()
                .len(),
            1,
            "补入 B 不得自动覆盖或新增运行，须由用户确认重跑"
        );
        let impact = st
            .task_impact_in_project(DEFAULT_PROJECT_ID, "audit_main")
            .unwrap();
        assert!(impact.needs_refresh);
        assert!(impact.anchor_valid);
        assert_eq!(impact.added_batches.len(), 1);
        assert_eq!(impact.matched_missing_counterparties, vec!["B".to_owned()]);

        // 人工确认两对镜像后，由用户显式重跑，验证实算差异
        st.decide(
            &format!("{}:3", ba.hash),
            &format!("{}:2", bb.hash),
            ReviewKind::Confirmed,
            "回单一致1",
        )
        .unwrap();
        st.decide(
            &format!("{}:5", ba.hash),
            &format!("{}:3", bb.hash),
            ReviewKind::Confirmed,
            "回单一致2",
        )
        .unwrap();

        let run2 = st
            .run_task_in_project(DEFAULT_PROJECT_ID, "audit_main", None)
            .unwrap();
        assert_eq!(run2.events.len(), 5);

        // 1. 稳定事件 ID 在补 B 确认后保持完全一致
        let ab1_after = run2
            .events
            .iter()
            .find(|e| e.row.src == "A" && e.row.dst == "B" && e.row.amount == 60_000_000)
            .unwrap()
            .stable_event_id();
        let ab2_after = run2
            .events
            .iter()
            .find(|e| e.row.src == "A" && e.row.dst == "B" && e.row.amount == 10_000_000)
            .unwrap()
            .stable_event_id();
        assert_eq!(ab1_after, ab1_stable_id);
        assert_eq!(ab2_after, ab2_stable_id);

        // 2. 差异严格实算：新增 B→C 65万、两处证据增加、A→B 两笔 70万不变、B 移出缺口
        assert_eq!(run2.diff.added_edges.len(), 1);
        assert_eq!(run2.diff.added_edges[0].src, "B");
        assert_eq!(run2.diff.added_edges[0].dst, "C");
        assert_eq!(run2.diff.added_edges[0].curr_amount, 65_000_000);
        assert_eq!(run2.diff.evidence_increased.len(), 2);
        let ab_unchanged = run2
            .diff
            .unchanged_amount_edges
            .iter()
            .find(|e| e.src == "A" && e.dst == "B")
            .expect("A->B must be unchanged in count and amount");
        assert_eq!(ab_unchanged.prev_count, 2);
        assert_eq!(ab_unchanged.curr_count, 2);
        assert_eq!(ab_unchanged.prev_amount, 70_000_000);
        assert_eq!(ab_unchanged.curr_amount, 70_000_000);
        assert_eq!(ab_unchanged.prev_evidence, 2);
        assert_eq!(ab_unchanged.curr_evidence, 4);
        assert_eq!(run2.diff.filled_counterparties, vec!["B".to_owned()]);
        assert_eq!(
            run2.diff.remaining_missing_counterparties,
            vec!["C".to_owned()]
        );

        // 旧运行与新运行严格分存
        let all_runs = st
            .task_runs_in_project(DEFAULT_PROJECT_ID, "audit_main")
            .unwrap();
        assert_eq!(all_runs.len(), 2);
        assert_eq!(all_runs[0].event_count, 4);
        assert_eq!(all_runs[1].event_count, 5);
    }

    // 3. 完全关闭重开后，恢复每个任务独立画布状态（固定点、隐藏、缩放平移）
    {
        let st2 = Store::open_existing(db_path.to_str().unwrap(), key).unwrap();
        let c1 = st2
            .load_canvas(DEFAULT_PROJECT_ID, "audit_main")
            .unwrap()
            .expect("audit_main canvas must persist");
        assert!((c1.zoom - 1.45).abs() < 1e-3);
        assert!((c1.pan_x - 42.5).abs() < 1e-2);
        assert!((c1.pan_y - (-19.25)).abs() < 1e-2);
        assert!(c1.hidden_nodes.contains("C"));
        let pa = c1.pinned_positions["A"];
        assert!((pa.0 - 210.5).abs() < 1e-2 && (pa.1 - 88.25).abs() < 1e-2);

        let c2 = st2
            .load_canvas(DEFAULT_PROJECT_ID, "audit_alt")
            .unwrap()
            .expect("audit_alt canvas must persist independently");
        assert!((c2.zoom - 0.8).abs() < 1e-3);
        assert!(c2.pinned_positions.contains_key("B"));
        assert!(!c2.pinned_positions.contains_key("A"));
    }

    let _ = std::fs::remove_file(db_path);
}

/// ⑤ 跨进程 `ledger` CLI 完整 P4 回归（多项目引用、脱敏人员库、补 B 影响预检与实算差异、画布保存与跨进程修订校验）。
#[test]
fn p4_5_cross_process_cli_and_concurrency_regression() {
    let ledger_bin = PathBuf::from(env!("CARGO_BIN_EXE_ledger"));
    let db_path = temp_path("cli-p4", "db");
    let key = "p4-cli-key";
    let fix_a = fixture("A.xlsx").to_string_lossy().into_owned();
    let fix_b = fixture("B.xlsx").to_string_lossy().into_owned();

    let run_cli = |args: &[&str]| -> String {
        let mut child = Command::new(&ledger_bin)
            .arg(&db_path)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ledger");
        use std::io::Write;
        writeln!(child.stdin.as_mut().unwrap(), "{key}").unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "ledger {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };

    run_cli(&["project-create", "p2025", "2025专项", "2025", "首年"]);
    run_cli(&["project-create", "p2026", "2026延伸", "2026", "次年"]);

    let add_a = run_cli(&["project-add", "p2025", &fix_a]);
    let hash_a = add_a.split_whitespace().nth(1).unwrap().to_owned();
    // p2026 未引用前严格隔离为空
    assert!(run_cli(&["project-rows", "p2026"]).trim().is_empty());

    // 跨年引用到 p2026
    let ref_out = run_cli(&["project-ref", "p2026", &hash_a, "跨年延伸审计"]);
    assert!(ref_out.contains("原属项目 p2025"), "{ref_out}");

    // 人员库 CLI 脱敏验证：禁止命令行明文参数传证件号，必须 --id-stdin 从标准输入第二行传入
    let raw_id = "310101198802025678";
    {
        let mut child = Command::new(&ledger_bin)
            .arg(&db_path)
            .args(["principal-add", "p2026", "王五", "person", "身份证", raw_id])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ledger");
        use std::io::Write;
        writeln!(child.stdin.as_mut().unwrap(), "{key}").unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            !out.status.success(),
            "命令行明文传证件号必须被安全红线拒绝"
        );
        assert!(String::from_utf8_lossy(&out.stderr).contains("禁止通过命令行明文参数"));
    }
    let run_cli_with_id = |args: &[&str], id_line: &str| -> String {
        let mut child = Command::new(&ledger_bin)
            .arg(&db_path)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ledger");
        use std::io::Write;
        writeln!(child.stdin.as_mut().unwrap(), "{key}").unwrap();
        writeln!(child.stdin.as_mut().unwrap(), "{id_line}").unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "ledger {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let p_out = run_cli_with_id(
        &[
            "principal-add",
            "p2026",
            "王五",
            "person",
            "身份证",
            "--id-stdin",
        ],
        raw_id,
    );
    assert!(!p_out.contains(raw_id), "CLI 输出严禁包含明文证件号");
    assert!(p_out.contains("3101**********5678"), "{p_out}");
    let p_confirm_prompt = run_cli_with_id(
        &[
            "principal-add",
            "p2026",
            "王五",
            "person",
            "身份证",
            "--id-stdin",
        ],
        raw_id,
    );
    assert!(
        p_confirm_prompt.contains("需要人工确认"),
        "{p_confirm_prompt}"
    );
    assert!(!p_confirm_prompt.contains(raw_id));

    // CLI 最小可引用目录与引用预检
    let cat_out = run_cli(&["project-ref-catalog", "p2025"]);
    assert!(cat_out.contains(&hash_a[..12]), "{cat_out}");

    // 任务保存 -> 首次运行 -> 补 B -> 影响预检 -> 确认两对 -> 重跑差异实算
    let anchor = format!("{hash_a}:2");
    run_cli(&["project-task", "p2026", "t_cli", &anchor, "3"]);
    run_cli(&["project-run", "p2026", "t_cli"]);

    let add_b = run_cli(&["project-add", "p2026", &fix_b]);
    let hash_b = add_b.split_whitespace().nth(1).unwrap().to_owned();
    let imp_out = run_cli(&["project-impact", "p2026", "t_cli"]);
    assert!(imp_out.contains("命中原待补账簿对手：B"), "{imp_out}");

    run_cli(&[
        "project-pair",
        "p2026",
        &format!("{hash_a}:3"),
        &format!("{hash_b}:2"),
        "CLI核实1",
    ]);
    run_cli(&[
        "project-pair",
        "p2026",
        &format!("{hash_a}:5"),
        &format!("{hash_b}:3"),
        "CLI核实2",
    ]);
    let diff_out = run_cli(&["project-run", "p2026", "t_cli"]);
    assert!(diff_out.contains("新增 B → C  650000.00 元"), "{diff_out}");
    assert!(diff_out.contains("证据增加（2 处）"), "{diff_out}");
    assert!(
        diff_out.contains("A → B  2 笔 700000.00 元不变"),
        "{diff_out}"
    );

    // 跨进程保存与读取单任务画布
    run_cli(&[
        "canvas-save",
        "p2026",
        "t_cli",
        "1.25",
        "15.0",
        "-10.0",
        "A=100,50",
        "C",
    ]);
    let canvas_out = run_cli(&["canvas-show", "p2026", "t_cli"]);
    assert!(canvas_out.contains("zoom=1.25"), "{canvas_out}");
    assert!(canvas_out.contains("固定点=1"), "{canvas_out}");
    assert!(canvas_out.contains("隐藏点=1"), "{canvas_out}");

    // 跨进程乐观修订冲突拒绝：打开两连接，一端写入后，另一端旧修订写入必被拒绝
    let mut s1 = Store::open_existing(db_path.to_str().unwrap(), key).unwrap();
    let mut s2 = Store::open_existing(db_path.to_str().unwrap(), key).unwrap();
    let rev_shared = s1.revision().unwrap();
    s1.register_principal(
        "p2026",
        "并发甲",
        "person",
        "",
        "",
        "",
        "",
        None,
        Some(rev_shared),
    )
    .unwrap();
    let stale_err = s2
        .register_principal(
            "p2026",
            "并发乙",
            "person",
            "",
            "",
            "",
            "",
            None,
            Some(rev_shared),
        )
        .unwrap_err();
    assert!(stale_err.to_string().contains("跨进程修订冲突"));

    let _ = std::fs::remove_file(db_path);
}

/// ⑥ 独立验收阻断回归：
/// - 删除或解除引用后彻底裁剪画布失效账号/事件与任务派生账户缓存，且保留其他项目合法数据；
/// - 人员-账户关系可撤销并写入 review_history；
/// - 最小可引用目录按需加载，严禁空前缀或歧义前缀引用。
#[test]
fn p4_6_audit_remediation_canvas_prune_strict_ref_and_unlink_principal() {
    let db_path = temp_path("audit-remediation", "db");
    let key = "p4-audit-key";
    let ba = read(&fixture("A.xlsx"), false).unwrap();

    // 造一份引入独占对手 D_ONLY_B 的 B 侧合成表
    let f_b_extra = temp_path("b-only-d", "xlsx");
    write_standard_xlsx(
        &f_b_extra,
        "B",
        "单位B",
        "SRC_B_EXTRA",
        &[
            (
                "2025-06-02",
                "10:00:00",
                "收",
                "600000.00",
                "600000.00",
                "A",
                "单位A",
                "收A",
            ),
            (
                "2025-06-05",
                "10:00:00",
                "付",
                "500000.00",
                "100000.00",
                "D_ONLY_B",
                "独占对手D",
                "付D",
            ),
        ],
    );
    let bb = read(&f_b_extra, false).unwrap();

    let mut st = Store::create_new(db_path.to_str().unwrap(), key).unwrap();
    st.create_project("p2025", "项目2025", Some(2025), "")
        .unwrap();
    st.create_project("p_keep", "独立保留项目", Some(2026), "")
        .unwrap();
    st.add_to_project("p2025", &ba, "导A", None).unwrap();
    st.add_to_project("p2025", &bb, "导B", None).unwrap();

    // p_keep 显式引用 A，并保存独立画布与缓存
    st.reference_batch_into_project("p_keep", &ba.hash, "延伸核查A", None)
        .unwrap();
    let mut c_keep = TaskCanvasState::default();
    c_keep.project_id = "p_keep".into();
    c_keep.task_name = "tk".into();
    c_keep.pinned_positions.insert("A".into(), (50.0, 50.0));
    st.save_canvas("p_keep", "tk", &c_keep, None).unwrap();
    st.put_project_cache("p_keep", "keep_key", "keep_val")
        .unwrap();

    // p2025 保存含 D_ONLY_B 的任务、运行与画布
    let anchor_a = format!("{}:2", ba.hash);
    st.save_task_in_project("p2025", "t25", &anchor_a, 3, None, None)
        .unwrap();
    st.decide_in_project(
        "p2025",
        &format!("{}:3", ba.hash),
        &format!("{}:2", bb.hash),
        ReviewKind::Confirmed,
        "核实",
        None,
    )
    .unwrap();
    let r25 = st.run_task_in_project("p2025", "t25", None).unwrap();
    let evt_only_b = r25
        .events
        .iter()
        .find(|e| e.row.dst == "D_ONLY_B")
        .unwrap()
        .stable_event_id();
    let evt_a = r25
        .events
        .iter()
        .find(|e| e.row.src == "F" && e.row.dst == "A")
        .unwrap()
        .stable_event_id();

    let mut c25 = TaskCanvasState::default();
    c25.project_id = "p2025".into();
    c25.task_name = "t25".into();
    c25.pinned_positions.insert("A".into(), (100.0, 100.0));
    c25.pinned_positions
        .insert("D_ONLY_B".into(), (400.0, 100.0));
    c25.hidden_nodes.insert("D_ONLY_B".into());
    c25.selected_events = vec![evt_a.clone(), evt_only_b.clone()];
    st.save_canvas("p2025", "t25", &c25, None).unwrap();

    // 1. 物理删除 bb -> p2025 画布必须裁剪掉 D_ONLY_B 与 B 独占事件，任务派生 known/missing 不残留 B/D_ONLY_B，p_keep 合法数据丝毫未损！
    st.delete(&bb.hash).unwrap();
    let c25_after = st.load_canvas("p2025", "t25").unwrap().unwrap();
    assert!(c25_after.pinned_positions.contains_key("A"));
    assert!(
        !c25_after.pinned_positions.contains_key("D_ONLY_B"),
        "删批后画布固定点不得残留失效账号"
    );
    assert!(
        !c25_after.hidden_nodes.contains("D_ONLY_B"),
        "删批后画布隐藏集不得残留失效账号"
    );
    assert!(!c25_after.selected_events.contains(&evt_only_b));
    let t25_after = st.tasks_in_project("p2025").unwrap().pop().unwrap();
    assert!(!t25_after.known_accounts.contains(&"B".to_owned()));
    assert!(!t25_after
        .missing_counterparties
        .contains(&"D_ONLY_B".to_owned()));
    let c_keep_after = st.load_canvas("p_keep", "tk").unwrap().unwrap();
    assert!(c_keep_after.pinned_positions.contains_key("A"));
    assert_eq!(
        st.get_project_cache("p_keep", "keep_key")
            .unwrap()
            .as_deref(),
        Some("keep_val")
    );

    // 2. 解除 p_keep 对 A 的引用 -> p_keep 画布彻底清空（0 存续账号），p2025 画布与数据保持完整！
    st.unlink_batch_from_project("p_keep", &ba.hash, None)
        .unwrap();
    assert!(
        st.load_canvas("p_keep", "tk").unwrap().is_none(),
        "解除全部批次引用后画布不得遗留失效账号"
    );
    assert!(st
        .get_project_cache("p_keep", "keep_key")
        .unwrap()
        .is_none());
    assert!(st
        .load_canvas("p2025", "t25")
        .unwrap()
        .unwrap()
        .pinned_positions
        .contains_key("A"));

    // 3. 最小目录与严格前缀消歧：空前缀、非十六进制通配符（%/_）及歧义前缀均必拒绝
    assert!(st.resolve_batch_hash_strict("").is_err());
    for bad in ["%", "_", "a%", "a_", "*", "1234g", "a b"] {
        let e = st.resolve_batch_hash_strict(bad).unwrap_err();
        assert!(
            e.to_string().contains("十六进制"),
            "非法通配符「{bad}」必须被拒绝：{e}"
        );
    }
    assert!(st.preview_reference_batch("p_keep", "", "无前缀").is_err());
    // 构造确保命中同首字符的合成批次，验证歧义前缀必报错
    let mut first_chars: BTreeMap<String, Vec<String>> = BTreeMap::new();
    first_chars
        .entry(ba.hash[..1].to_owned())
        .or_default()
        .push(ba.hash.clone());
    let mut shared_prefix = None;
    let mut extra_files = Vec::new();
    for i in 1..=20usize {
        let fp = temp_path(&format!("cat-amb-{i}"), "xlsx");
        write_standard_xlsx(
            &fp,
            &format!("X_CAT_{i}"),
            "目录测试",
            &format!("SRC_CAT_{i}"),
            &[(
                "2025-06-08",
                "09:00:00",
                "收",
                "100.00",
                "100.00",
                "A",
                "A",
                &format!("摘要{i}"),
            )],
        );
        let b_cat = read(&fp, false).unwrap();
        st.add_to_project("p2025", &b_cat, "目录测试", None)
            .unwrap();
        let pfx = b_cat.hash[..1].to_owned();
        let entry_list = first_chars.entry(pfx.clone()).or_default();
        entry_list.push(b_cat.hash.clone());
        extra_files.push(fp);
        if entry_list.len() >= 2 {
            shared_prefix = Some(pfx);
            break;
        }
    }
    let amb_pfx =
        shared_prefix.expect("pigeonhole guarantees shared 1-hex prefix within 17 batches");
    let amb_err = st
        .preview_reference_batch("p_keep", &amb_pfx, "歧义前缀测试")
        .unwrap_err();
    assert!(
        amb_err.to_string().contains("歧义"),
        "歧义前缀必须拒绝而非取首个：{amb_err}"
    );
    let catalog = st.list_referenceable_batches("p_keep").unwrap();
    assert!(catalog.len() >= 2);
    assert!(catalog.iter().all(|e| !e.already_in_target_project));
    // 唯一前缀预检展示来源、期间/取得时间、用途
    let (entry, prompt) = st
        .preview_reference_batch("p_keep", &ba.hash[..12], "跨年复核A")
        .unwrap();
    assert_eq!(entry.origin_project_id, "p2025");
    assert!(prompt.contains("原始来源项目：p2025"), "{prompt}");
    assert!(prompt.contains("跨年复核A"), "{prompt}");
    assert!(prompt.contains("流水期间："), "{prompt}");
    for fp in extra_files {
        let _ = std::fs::remove_file(fp);
    }

    // 4. 人员-账户关系撤销（支持自然人与机构）并留痕至 review_history
    let IdentityMatchHint::Created(org) = st
        .register_principal(
            "p2025",
            "合成建筑有限公司",
            "org",
            "统一社会信用代码",
            "91110000MA0099999X",
            "",
            "",
            None,
            None,
        )
        .unwrap()
    else {
        panic!("expected org created");
    };
    let acct = st
        .register_account(
            "p2025",
            "A",
            "工行",
            "合成建筑有限公司",
            Some("A"),
            Some(&org.id),
            "开户许可证",
            true,
            None,
        )
        .unwrap();
    assert_eq!(acct.principal_id.as_deref(), Some(org.id.as_str()));
    st.unlink_account_from_principal("p2025", &acct.id, "核实非该机构账户", None)
        .unwrap();
    let acct_after = st
        .accounts_in_project("p2025")
        .unwrap()
        .into_iter()
        .find(|a| a.id == acct.id)
        .unwrap();
    assert!(acct_after.principal_id.is_none());
    let hist = st.review_history_in_project("p2025").unwrap();
    assert!(hist
        .iter()
        .any(|h| h.action == "unlink_principal_account" && h.a == acct.id));

    let _ = std::fs::remove_file(db_path);
    let _ = std::fs::remove_file(f_b_extra);
}

/// ⑦ 事务收口反例测试：
/// - 单一 SQLCipher 写事务完成「写入批次 + 归并主体 + 待核卡绑定」；
/// - 目标主体不存在、目标账簿已归属另一主体（禁静默改绑）或卡号冲突时，整批原子回滚（0 观察新增、修订不变、不吞错）；
/// - 重复导入（`added == false`）绝不改已有身份关系、不新增卡且不推进修订号。
#[test]
fn p4_7_atomic_import_merge_rollback_reimport_no_mutate_and_no_silent_rebind() {
    let db_path = temp_path("atomic-merge", "db");
    let key = "p4-atomic-key";
    let f1 = temp_path("merge-b1", "xlsx");
    let f2 = temp_path("merge-b2", "xlsx");
    write_standard_xlsx(
        &f1,
        "ACC_MERGE_1",
        "张三",
        "SRC_M1",
        &[(
            "2025-06-01",
            "10:00:00",
            "收",
            "100.00",
            "100.00",
            "F",
            "财政",
            "收款1",
        )],
    );
    write_standard_xlsx(
        &f2,
        "ACC_MERGE_2",
        "张三",
        "SRC_M2",
        &[(
            "2025-06-02",
            "10:00:00",
            "收",
            "200.00",
            "200.00",
            "F",
            "财政",
            "收款2",
        )],
    );
    let b1 = read(&f1, false).unwrap();
    let b2 = read(&f2, false).unwrap();

    let mut st = Store::create_new(db_path.to_str().unwrap(), key).unwrap();
    let IdentityMatchHint::Created(p_a) = st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "主体甲",
            "person",
            "身份证",
            "110101198001011111",
            "",
            "",
            None,
            None,
        )
        .unwrap()
    else {
        panic!("expected p_a");
    };
    let IdentityMatchHint::Created(p_b) = st
        .register_principal(
            DEFAULT_PROJECT_ID,
            "主体乙",
            "person",
            "身份证",
            "110101198001012222",
            "",
            "",
            None,
            None,
        )
        .unwrap()
    else {
        panic!("expected p_b");
    };

    // 反例 1：目标主体不存在 -> 整批原子回滚（批次、观察均未写入，修订不变）
    let rev0 = st.revision().unwrap();
    let err_missing = st
        .add_to_project_with_identity_merge(
            DEFAULT_PROJECT_ID,
            &b1,
            "测试",
            Some(rev0),
            &ImportIdentityMergeSpec {
                target_principal_id: "prin-nonexistent".into(),
                ledger_key: "ACC_MERGE_1".into(),
                bank_name: "合成行".into(),
                account_name: "张三".into(),
                pending_cards: vec!["6228_C1".into()],
                source_basis: "测试".into(),
            },
        )
        .unwrap_err();
    assert!(err_missing.to_string().contains("不存在"));
    assert!(st.batches().unwrap().is_empty());
    assert!(st.rows().unwrap().is_empty());
    assert_eq!(st.revision().unwrap(), rev0);

    // 反例 2：账簿 ACC_MERGE_1 已归属主体乙，尝试写入并归并至主体甲 -> 禁止静默改绑，整批原子回滚！
    let acct_existing = st
        .register_account(
            DEFAULT_PROJECT_ID,
            "ACC_MERGE_1",
            "合成行",
            "主体乙",
            Some("ACC_MERGE_1"),
            Some(&p_b.id),
            "原有归属",
            true,
            None,
        )
        .unwrap();
    let rev1 = st.revision().unwrap();
    let err_rebind = st
        .add_to_project_with_identity_merge(
            DEFAULT_PROJECT_ID,
            &b1,
            "测试",
            Some(rev1),
            &ImportIdentityMergeSpec {
                target_principal_id: p_a.id.clone(),
                ledger_key: "ACC_MERGE_1".into(),
                bank_name: "合成行".into(),
                account_name: "主体甲".into(),
                pending_cards: vec!["6228_C1".into()],
                source_basis: "测试".into(),
            },
        )
        .unwrap_err();
    assert!(err_rebind.to_string().contains("禁止静默改绑"));
    assert!(st.batches().unwrap().is_empty(), "回滚后不得遗留批次");
    assert!(st.rows().unwrap().is_empty(), "回滚后不得遗留观察行");
    assert_eq!(st.revision().unwrap(), rev1);
    assert_eq!(
        st.accounts_in_project(DEFAULT_PROJECT_ID).unwrap()[0]
            .principal_id
            .as_deref(),
        Some(p_b.id.as_str()),
        "原归属关系不得被篡改"
    );

    // 反例 3：卡号 6228_CONFLICT 已确认归属于 ACC_MERGE_1，导入 b2 并归并 ACC_MERGE_2 时若携带该冲突卡 -> 整批原子回滚（不吞错）！
    let card_conf = st
        .bind_card(
            DEFAULT_PROJECT_ID,
            &acct_existing.id,
            "6228_CONFLICT",
            "",
            "",
            "已确权卡",
            None,
        )
        .unwrap();
    st.confirm_card(DEFAULT_PROJECT_ID, &card_conf.id, None)
        .unwrap();
    let rev2 = st.revision().unwrap();
    let err_card_conflict = st
        .add_to_project_with_identity_merge(
            DEFAULT_PROJECT_ID,
            &b2,
            "测试",
            Some(rev2),
            &ImportIdentityMergeSpec {
                target_principal_id: p_a.id.clone(),
                ledger_key: "ACC_MERGE_2".into(),
                bank_name: "合成行".into(),
                account_name: "主体甲".into(),
                pending_cards: vec!["6228_CONFLICT".into()],
                source_basis: "测试".into(),
            },
        )
        .unwrap_err();
    assert!(err_card_conflict
        .to_string()
        .contains("已确认归属于另一账户"));
    assert!(st.batches().unwrap().is_empty());
    assert!(st.rows().unwrap().is_empty());
    assert_eq!(st.accounts_in_project(DEFAULT_PROJECT_ID).unwrap().len(), 1);
    assert_eq!(st.revision().unwrap(), rev2);

    // 正常单事务提交 b2 -> 成功写入批次、账户与待核卡，修订 +1
    let (added_ok, merged_aid) = st
        .add_to_project_with_identity_merge(
            DEFAULT_PROJECT_ID,
            &b2,
            "正常导入",
            Some(rev2),
            &ImportIdentityMergeSpec {
                target_principal_id: p_a.id.clone(),
                ledger_key: "ACC_MERGE_2".into(),
                bank_name: "合成行".into(),
                account_name: "主体甲".into(),
                pending_cards: vec!["6228_NEW_OK".into()],
                source_basis: "原表开户页确认".into(),
            },
        )
        .unwrap();
    assert!(added_ok);
    assert!(merged_aid.is_some());
    let rev3 = st.revision().unwrap();
    assert_eq!(rev3, rev2 + 1);
    assert_eq!(st.batches().unwrap().len(), 1);
    assert_eq!(st.accounts_in_project(DEFAULT_PROJECT_ID).unwrap().len(), 2);
    assert!(st
        .account_cards_in_project(DEFAULT_PROJECT_ID)
        .unwrap()
        .iter()
        .any(|c| c.card_no == "6228_NEW_OK" && c.status == "pending"));

    // 反例 4：重复导入相同 b2（哪怕传入不同主体或新卡）-> 返回 added=false，绝不修改已有身份/卡，也绝不推进修订号！
    let (re_added, re_aid) = st
        .add_to_project_with_identity_merge(
            DEFAULT_PROJECT_ID,
            &b2,
            "重复导入",
            Some(rev3),
            &ImportIdentityMergeSpec {
                target_principal_id: p_b.id.clone(),
                ledger_key: "ACC_MERGE_2".into(),
                bank_name: "篡改行".into(),
                account_name: "篡改户名".into(),
                pending_cards: vec!["6228_SHOULD_NOT_INSERT".into()],
                source_basis: "重导".into(),
            },
        )
        .unwrap();
    assert!(!re_added);
    assert!(re_aid.is_none());
    assert_eq!(st.revision().unwrap(), rev3, "重复导入绝不得推进修订号");
    let acct2 = st
        .accounts_in_project(DEFAULT_PROJECT_ID)
        .unwrap()
        .into_iter()
        .find(|a| a.ledger_key == "ACC_MERGE_2")
        .unwrap();
    assert_eq!(acct2.principal_id.as_deref(), Some(p_a.id.as_str()));
    assert!(!st
        .account_cards_in_project(DEFAULT_PROJECT_ID)
        .unwrap()
        .iter()
        .any(|c| c.card_no == "6228_SHOULD_NOT_INSERT"));

    let _ = std::fs::remove_file(db_path);
    let _ = std::fs::remove_file(f1);
    let _ = std::fs::remove_file(f2);
}
