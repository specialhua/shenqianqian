use std::path::Path;
use trace_core::{mirrors, project, total};
use trace_store::{
    import::{read, Batch},
    Store,
};
fn load(name: &str) -> Batch {
    read(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(format!("{name}.xlsx")),
        name.starts_with("legacy"),
    )
    .unwrap()
}
fn mem() -> Store {
    Store::open(":memory:", "demo-test").unwrap()
}
fn confirm(s: &mut Store, a: &Batch, b: &Batch) {
    for i in [1, 3] {
        let x = &a.rows[i];
        let y = b.rows.iter().find(|r| mirrors(x, r)).unwrap();
        s.link(&x.id, &y.id).unwrap();
    }
}
#[test]
fn end_to_end() {
    for prefix in ["", "legacy/"] {
        for rev in [true, false] {
            let a = load(&format!("{prefix}A"));
            let b = load(&format!("{prefix}B"));
            let mut s = mem();
            if rev {
                s.add(&b).unwrap();
            }
            s.add(&a).unwrap();
            if !rev {
                assert_eq!(project(&s.view().unwrap()).len(), 3);
                s.add(&b).unwrap();
            }
            assert!(!s.add(&b).unwrap());
            assert_eq!(s.rows().unwrap().len(), 7);
            assert_eq!(s.view().unwrap().iter().filter(|e| e.pending).count(), 4);
            confirm(&mut s, &a, &b);
            let es = s.view().unwrap();
            assert_eq!(es.len(), 5);
            let g = project(&es);
            assert_eq!(g.len(), 4);
            assert_eq!(total(&es), 265000000);
            let ab = &g[&("A".into(), "B".into())];
            assert_eq!((ab.len(), total(ab)), (2, 70000000));
            assert_eq!(ab.iter().map(|e| e.refs.len()).sum::<usize>(), 4);
            assert!(s.link(&a.rows[1].id, &b.rows[0].id).is_err());
            s.unlink(&a.rows[1].id).unwrap();
            assert_eq!(s.view().unwrap().iter().filter(|e| e.pending).count(), 2);
            s.delete(&b.hash).unwrap();
            assert_eq!(s.rows().unwrap().len(), 4);
            assert_eq!(project(&s.view().unwrap()).len(), 3);
        }
    }
}
#[test]
fn double_payment() {
    let a = load("double");
    let mut s = mem();
    s.add(&a).unwrap();
    let es = s.view().unwrap();
    assert_eq!(es.len(), 2);
    assert_eq!(total(&es), 20000000);
}
#[test]
fn bad_balance() {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/bad.xlsx");
    assert!(read(&p, false).err().unwrap().contains("余额"));
}
#[test]
fn reopen() {
    let path = std::env::temp_dir().join(format!(
        "trace-test-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let p = path.to_str().unwrap();
    let a = load("A");
    let b = load("B");
    {
        let mut s = Store::open(p, "test-only").unwrap();
        s.add(&a).unwrap();
        s.task("T", &a.rows[0].id, 3).unwrap();
        assert_eq!(s.run("T").unwrap().0.len(), 4);
    }
    assert!(!std::fs::read(p).unwrap().starts_with(b"SQLite format"));
    assert!(Store::open(p, "wrong").is_err());
    {
        let mut s = Store::open(p, "test-only").unwrap();
        s.add(&b).unwrap();
        confirm(&mut s, &a, &b);
        let (es, prev) = s.run("T").unwrap();
        assert_eq!(es.len(), 5);
        assert_eq!(prev, Some(1));
        s.delete(&a.hash).unwrap();
        assert!(s.run("T").is_err());
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn create_new_and_open_existing_protect_file_integrity() {
    let path = std::env::temp_dir().join(format!(
        "trace-vault-p1-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let p = path.to_str().unwrap();

    // 不存在的文件拒绝解锁，且不能悄悄创建空文件
    assert!(Store::open_existing(p, "k1").is_err());
    assert!(!path.exists());

    // 显式新建加密库：为空库，修订号 0，禁止自动灌入数据
    let a = load("A");
    assert_eq!(a.summary.owner, "A");
    assert_eq!(a.summary.row_count, 4);
    assert_eq!(a.summary.inflow_count, 1);
    assert_eq!(a.summary.inflow_total, 100_000_000);
    assert_eq!(a.summary.outflow_count, 3);
    assert_eq!(a.summary.outflow_total, 100_000_000);
    {
        let mut s = Store::create_new(p, "vault-secret").unwrap();
        assert_eq!(s.revision().unwrap(), 0);
        assert!(s.rows().unwrap().is_empty());
        assert!(s.batches().unwrap().is_empty());
        s.add(&a).unwrap();
        assert_eq!(s.revision().unwrap(), 1);
        assert!(s.has_batch(&a.hash).unwrap());
    }

    let original_bytes = std::fs::read(&path).unwrap();
    assert!(!original_bytes.starts_with(b"SQLite format"));

    // 已有文件拒绝重复新建，且原文件字节保持不变
    assert!(Store::create_new(p, "other-secret").is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original_bytes);

    // 错误口令解锁拒绝，且原文件字节保持不变
    assert!(Store::open_existing(p, "wrong-secret").is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original_bytes);

    // 正确口令解锁成功且数据与批次记录完整
    {
        let s = Store::open_existing(p, "vault-secret").unwrap();
        assert_eq!(s.revision().unwrap(), 1);
        assert_eq!(s.batches().unwrap().len(), 1);
        assert_eq!(s.rows().unwrap().len(), 4);
    }

    std::fs::remove_file(path).unwrap();
}
