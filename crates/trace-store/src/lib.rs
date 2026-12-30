pub mod import;
use import::Batch;
use rusqlite::{params, Connection};
use trace_core::{events, forward, mirrors, project, total, yuan, Event, Row};
pub type Res<T> = Result<T, Box<dyn std::error::Error>>;
pub struct Store(Connection);
impl Store {
    pub fn open(path: &str, key: &str) -> Res<Self> {
        if key.is_empty() {
            return Err("需要独立库口令".into());
        }
        let db = Connection::open(path)?;
        db.pragma_update(None, "key", key)?;
        let _: String = db.query_row("PRAGMA cipher_version", [], |r| r.get(0))?;
        db.execute_batch("SELECT count(*) FROM sqlite_master; PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON; PRAGMA temp_store=MEMORY;
 CREATE TABLE IF NOT EXISTS info(uid TEXT PRIMARY KEY,revision INTEGER,version INTEGER);
 INSERT INTO info SELECT lower(hex(randomblob(16))),0,1 WHERE NOT EXISTS(SELECT 1 FROM info);
 CREATE TABLE IF NOT EXISTS batch(hash TEXT PRIMARY KEY,meta TEXT);
 CREATE TABLE IF NOT EXISTS obs(id TEXT PRIMARY KEY,batch TEXT REFERENCES batch ON DELETE CASCADE,owner TEXT,src TEXT,dst TEXT,stamp TEXT,amount INTEGER,bal INTEGER,evidence TEXT,note TEXT);
 CREATE INDEX IF NOT EXISTS ledger ON obs(owner,stamp);
 CREATE TABLE IF NOT EXISTS pairs(a TEXT PRIMARY KEY REFERENCES obs ON DELETE CASCADE,b TEXT UNIQUE REFERENCES obs ON DELETE CASCADE);
 CREATE TABLE IF NOT EXISTS tasks(name TEXT PRIMARY KEY,anchor TEXT REFERENCES obs ON DELETE SET NULL,hops INT);
 CREATE TABLE IF NOT EXISTS runs(name TEXT,revision INT,n INT,PRIMARY KEY(name,revision));")?;
        Ok(Self(db))
    }
    pub fn cipher_version(&self) -> Res<String> {
        let ver: String = self
            .0
            .query_row("PRAGMA cipher_version", [], |r| r.get(0))?;
        if ver.trim().is_empty() {
            return Err("未启用 SQLCipher 加密，拒绝继续".into());
        }
        Ok(ver)
    }
    pub fn verify_integrity(&self) -> Res<String> {
        let ver = self.cipher_version()?;
        let integrity: String = self
            .0
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if integrity != "ok" {
            return Err(format!("integrity_check 失败：{integrity}").into());
        }
        let mut fk = self.0.prepare("PRAGMA foreign_key_check")?;
        if fk.query_map([], |_| Ok(()))?.next().is_some() {
            return Err("foreign_key_check 存在外键异常".into());
        }
        let mut ci = self.0.prepare("PRAGMA cipher_integrity_check")?;
        let mut cipher_issues = Vec::new();
        for row in ci.query_map([], |r| r.get::<_, String>(0))? {
            cipher_issues.push(row?);
        }
        if !cipher_issues.is_empty() {
            return Err(
                format!("cipher_integrity_check 异常：{}", cipher_issues.join("; ")).into(),
            );
        }
        Ok(ver)
    }
    pub fn add(&mut self, b: &Batch) -> Res<bool> {
        let t = self.0.transaction()?;
        if t.execute(
            "INSERT OR IGNORE INTO batch VALUES(?,?)",
            params![b.hash, b.meta],
        )? == 0
        {
            return Ok(false);
        }
        for r in &b.rows {
            t.execute(
                "INSERT INTO obs VALUES(?,?,?,?,?,?,?,?,?,?)",
                params![
                    r.id, b.hash, r.owner, r.src, r.dst, r.stamp, r.amount, r.after, r.evidence,
                    r.note
                ],
            )?;
        }
        t.execute("UPDATE info SET revision=revision+1", [])?;
        t.commit()?;
        Ok(true)
    }
    pub fn delete(&mut self, hash: &str) -> Res<()> {
        let t = self.0.transaction()?;
        if t.execute("DELETE FROM batch WHERE hash=?", [hash])? != 1 {
            return Err("批次不存在".into());
        }
        t.execute_batch("DELETE FROM runs;UPDATE info SET revision=revision+1;")?;
        t.commit()?;
        Ok(())
    }
    pub fn rows(&self) -> Res<Vec<Row>> {
        let mut q = self.0.prepare(
            "SELECT id,owner,src,dst,stamp,amount,bal,evidence,note FROM obs ORDER BY stamp,id",
        )?;
        let rows = q.query_map([], |r| {
            Ok(Row {
                id: r.get(0)?,
                owner: r.get(1)?,
                src: r.get(2)?,
                dst: r.get(3)?,
                stamp: r.get(4)?,
                amount: r.get(5)?,
                after: r.get(6)?,
                evidence: r.get(7)?,
                note: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
    pub fn view(&self) -> Res<Vec<Event>> {
        let mut q = self.0.prepare("SELECT a,b FROM pairs")?;
        let pairs = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(events(&self.rows()?, &pairs))
    }
    pub fn link(&mut self, a: &str, b: &str) -> Res<()> {
        let rows = self.rows()?;
        let find = |s: &str| rows.iter().find(|r| r.id == s).ok_or("观察不存在");
        if !mirrors(find(a)?, find(b)?) {
            return Err("不符合镜像候选条件".into());
        }
        let t = self.0.transaction()?;
        if t.execute("INSERT INTO pairs SELECT ?1,?2 WHERE NOT EXISTS(SELECT 1 FROM pairs WHERE a IN (?1,?2) OR b IN (?1,?2))",[a,b])?!=1{return Err("候选已被占用".into())}
        t.execute("UPDATE info SET revision=revision+1", [])?;
        t.commit()?;
        Ok(())
    }
    pub fn unlink(&mut self, a: &str) -> Res<()> {
        let t = self.0.transaction()?;
        if t.execute("DELETE FROM pairs WHERE a=?1 OR b=?1", [a])? != 1 {
            return Err("没有这条配对".into());
        }
        t.execute("UPDATE info SET revision=revision+1", [])?;
        t.commit()?;
        Ok(())
    }
    pub fn task(&self, name: &str, anchor: &str, hops: u32) -> Res<()> {
        if !(1..=8).contains(&hops) {
            return Err("跳数应为1到8".into());
        }
        self.0.execute(
            "INSERT INTO tasks VALUES(?,?,?)",
            params![name, anchor, hops],
        )?;
        Ok(())
    }
    pub fn run(&mut self, name: &str) -> Res<(Vec<Event>, Option<i64>)> {
        let t = self.0.transaction()?;
        let (id, hops, rev): (Option<String>, usize, i64) = t.query_row(
            "SELECT anchor,hops,revision FROM tasks,info WHERE name=?",
            [name],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let id = id.ok_or("锚点已删除")?;
        let prev = t.query_row(
            "SELECT max(revision) FROM runs WHERE name=? AND revision<?",
            params![name, rev],
            |r| r.get::<_, Option<i64>>(0),
        )?;
        t.commit()?;
        let results = forward(&self.view()?, &id, hops)?;
        if self.0.execute(
            "INSERT OR REPLACE INTO runs SELECT ?1,revision,?2 FROM info WHERE revision=?3",
            params![name, results.len(), rev],
        )? == 0
        {
            return Err("修订已变，重跑".into());
        }
        Ok((results, prev))
    }
}
pub fn report(es: &[Event]) -> String {
    let mut s = String::new();
    for ((a, b), list) in project(es) {
        s += &format!("{a} → {b}  {} 元  {} 笔\n", yuan(total(&list)), list.len());
        for e in list {
            for r in e.refs {
                s += &format!("  {}  {}  {}\n", r.stamp, r.evidence, r.note)
            }
        }
    }
    for e in es
        .iter()
        .filter(|e| e.pending || !trace_core::named(&e.row.dst) || !trace_core::named(&e.row.src))
    {
        s += &format!("未计入边  {} {}\n", e.row.evidence, e.row.id)
    }
    s
}
