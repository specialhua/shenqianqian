//! P0 / M0 UOS 基线诊断、资源路径解析与 SQLCipher 加密库自检。
//! 仅用于合成样例验证，禁止使用真实业务数据。

use crate::window_backend;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;
use trace_core::{project, total, yuan};
use trace_store::{import::read, Store};

const SYNTHETIC_KEY: &str = "synthetic-demo-only";
const WRONG_KEY: &str = "wrong-synthetic-key";

fn share_dir_from_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bin_dir = exe.parent()?;
    let prefix = bin_dir.parent()?;
    Some(prefix.join("share/shenqianqian"))
}

pub fn resolve_font_path() -> Option<PathBuf> {
    let mut candidates = vec![PathBuf::from("fonts/TraceSampleSC.ttf")];
    if let Some(share) = share_dir_from_exe() {
        candidates.push(share.join("fonts/TraceSampleSC.ttf"));
    }
    candidates.push(PathBuf::from(
        "/usr/share/shenqianqian/fonts/TraceSampleSC.ttf",
    ));
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts/TraceSampleSC.ttf"));
    candidates.into_iter().find(|p| p.exists())
}

pub fn resolve_fixture(name: &str) -> PathBuf {
    let mut candidates = vec![PathBuf::from("fixtures").join(name)];
    if let Some(share) = share_dir_from_exe() {
        candidates.push(share.join("fixtures").join(name));
    }
    candidates.push(PathBuf::from("/usr/share/shenqianqian/fixtures").join(name));
    candidates.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name),
    );
    candidates
        .iter()
        .find(|p| p.exists())
        .cloned()
        .unwrap_or_else(|| PathBuf::from("fixtures").join(name))
}

pub fn default_crypto_test_path() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home)
            .join("shenqianqian-p0-test")
            .join("synthetic-probe.db");
    }
    std::env::temp_dir().join("shenqianqian-p0-synthetic.db")
}

fn run_first_line(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .and_then(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "未找到".into())
}

#[cfg(target_os = "linux")]
fn run_all_lines(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_cpu_model(cpuinfo: &str) -> Option<String> {
    for key in ["model name", "Hardware", "cpu model", "Processor"] {
        if let Some(value) = cpuinfo.lines().find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(key)
                .then(|| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        }) {
            return Some(value);
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
fn parse_meminfo_summary(meminfo: &str) -> Option<String> {
    let kb_of = |key: &str| -> Option<u64> {
        meminfo.lines().find_map(|line| {
            let rest = line.strip_prefix(key)?.trim();
            rest.split_whitespace().next()?.parse::<u64>().ok()
        })
    };
    let total_kb = kb_of("MemTotal:")?;
    let total = format_bytes(total_kb.saturating_mul(1024));
    match kb_of("MemAvailable:") {
        Some(avail_kb) => Some(format!(
            "总计 {total}，可用 {}",
            format_bytes(avail_kb.saturating_mul(1024))
        )),
        None => Some(format!("总计 {total}")),
    }
}

fn sqlcipher_probe() -> String {
    match Store::open(":memory:", SYNTHETIC_KEY).and_then(|s| s.cipher_version()) {
        Ok(ver) => format!("SQLCipher {ver}（已验证非明文）"),
        Err(err) => format!("异常：{err}"),
    }
}

pub fn environment_report(backend: &str, font_info: &str, scale_factor: Option<f32>) -> String {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "-".into());
    let scale_str = scale_factor
        .map(|s| format!("{s:.2}x ({}%)", (s * 100.0).round() as i32))
        .unwrap_or_else(|| "无窗口模式".into());
    let openssl_mode = if cfg!(feature = "vendored-openssl") {
        "vendored-openssl（静态内嵌）"
    } else {
        "系统 OpenSSL"
    };

    #[cfg(target_os = "linux")]
    let platform_block = {
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| "-".into());
        let os_release = std::fs::read_to_string("/etc/os-release")
            .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
            .unwrap_or_default();
        let pretty_os = os_release
            .lines()
            .find_map(|line| line.strip_prefix("PRETTY_NAME="))
            .unwrap_or(std::env::consts::OS)
            .trim_matches('"')
            .to_owned();
        let kernel = run_first_line("uname", &["-srm"]);
        let glibc = run_first_line("getconf", &["GNU_LIBC_VERSION"]);
        let cpu = std::fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|s| parse_cpu_model(&s))
            .unwrap_or_else(|| "未知".into());
        let mem = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|s| parse_meminfo_summary(&s))
            .unwrap_or_else(|| "未知".into());
        let fc_sans = run_first_line("fc-match", &["sans-serif"]);
        let ldd_summary = std::env::current_exe()
            .ok()
            .and_then(|p| run_all_lines("ldd", &[&p.to_string_lossy()]))
            .map(|out| {
                let missing: Vec<_> = out
                    .lines()
                    .filter(|l| l.contains("not found"))
                    .map(str::trim)
                    .collect();
                let count = out.lines().count();
                if missing.is_empty() {
                    format!("共 {count} 项，缺失 0 项\n{out}")
                } else {
                    format!(
                        "共 {count} 项，缺失 {} 项：{}\n{out}",
                        missing.len(),
                        missing.join(", ")
                    )
                }
            })
            .unwrap_or_else(|| "ldd 不可用".into());
        format!(
            "系统版本：{pretty_os}\n\
             内核架构：{kernel}（Rust {}，{} 核）\n\
             CPU / 内存：{cpu}  |  {mem}\n\
             glibc：{glibc}\n\
             会话环境：XDG_SESSION_TYPE={}  DISPLAY={}  WAYLAND_DISPLAY={}\n\
             输入法环境：QT_IM_MODULE={}  GTK_IM_MODULE={}  XMODIFIERS={}\n\
             系统默认 sans-serif：{fc_sans}\n\
             动态库检查：{ldd_summary}",
            std::env::consts::ARCH,
            std::thread::available_parallelism().map_or(0, |n| n.get()),
            var("XDG_SESSION_TYPE"),
            var("DISPLAY"),
            var("WAYLAND_DISPLAY"),
            var("QT_IM_MODULE"),
            var("GTK_IM_MODULE"),
            var("XMODIFIERS"),
        )
    };

    #[cfg(target_os = "macos")]
    let platform_block = {
        let os = format!(
            "{} {} ({})",
            run_first_line("sw_vers", &["-productName"]),
            run_first_line("sw_vers", &["-productVersion"]),
            run_first_line("sw_vers", &["-buildVersion"]),
        );
        format!(
            "系统版本：{os}\n\
             架构：{}/{} 核",
            std::env::consts::ARCH,
            std::thread::available_parallelism().map_or(0, |n| n.get()),
        )
    };

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let platform_block = format!(
        "系统版本：{} / {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );

    format!(
        "【审钱钱 shenqianqian · P0 环境诊断（仅合成数据验证）】\n\
         版本：{}  |  可执行文件：{exe}\n\
         Slint 后端：{backend}  |  渲染器：{}\n\
         窗口缩放：{scale_str}\n\
         字体加载：{font_info}\n\
         加密引擎：{}  |  OpenSSL：{openssl_mode}\n\
         合成样例目录：{}\n\
         {platform_block}",
        env!("CARGO_PKG_VERSION"),
        window_backend::renderer_mode(),
        sqlcipher_probe(),
        resolve_fixture("A.xlsx").display(),
    )
}

fn sha256_file(path: &Path) -> Result<(u64, String), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读取文件失败：{e}"))?;
    let hash = format!("{:x}", Sha256::digest(&bytes));
    Ok((bytes.len() as u64, hash))
}

fn assert_not_plaintext_sqlite(path: &Path) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读取库文件头失败：{e}"))?;
    if bytes.len() < 16 {
        return Err("库文件过小，写入可能未完成".into());
    }
    if bytes.starts_with(b"SQLite format 3") {
        return Err("安全拦截：检测到明文 SQLite 文件头！禁止以明文兜底".into());
    }
    Ok(())
}

/// 执行完整的 P0 合成加密库自检：建库 → 写合成 A → 关库 → 校验非明文 → 错口令拒绝 → 正确口令重开 → 校验完整性与数据。
pub fn run_crypto_selftest(out_path: &Path, fixture_a: &Path) -> Result<String, String> {
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建测试目录失败：{e}"))?;
    }
    if out_path.exists() {
        std::fs::remove_file(out_path).map_err(|e| format!("清理旧测试库失败：{e}"))?;
    }
    let path_str = out_path.to_string_lossy().into_owned();
    let batch_a = read(fixture_a, false)?;
    let cipher_ver;
    {
        let mut db =
            Store::open(&path_str, SYNTHETIC_KEY).map_err(|e| format!("新建加密库失败：{e}"))?;
        cipher_ver = db
            .cipher_version()
            .map_err(|e| format!("读取 cipher_version 失败：{e}"))?;
        let added = db
            .add(&batch_a)
            .map_err(|e| format!("写入合成样例 A 失败：{e}"))?;
        if !added {
            return Err("新库导入合成样例 A 返回 false".into());
        }
        db.task("p0-sample", &batch_a.rows[0].id, 3)
            .map_err(|e| format!("创建合成任务失败：{e}"))?;
        let (events, _) = db
            .run("p0-sample")
            .map_err(|e| format!("执行合成任务失败：{e}"))?;
        if events.len() != 4 {
            return Err(format!("预期 4 条事件，实际 {} 条", events.len()));
        }
    }

    assert_not_plaintext_sqlite(out_path)?;

    if Store::open(&path_str, WRONG_KEY).is_ok() {
        return Err("安全拦截：错误口令竟然打开了加密库！".into());
    }

    let reopen_check = verify_encrypted_copy(out_path)?;
    Ok(format!(
        "【P0 合成加密库自检：PASS】\n\
         1. 新建加密库并导入合成 A.xlsx（4 条观察，SQLCipher {cipher_ver}）：通过\n\
         2. 正常关闭后校验文件头非明文 SQLite：通过\n\
         3. 错误口令拒绝访问（已拦截）：通过\n\
         4. 正确口令重开与完整性核验：通过\n\
         --- 可直接将该合成加密库拷贝至第二台获准 UOS 设备验证异机重开 ---\n\
         副本路径：{}\n\
         第二台设备执行命令：shenqianqian --verify-copy \"{}\"\n\
         \n{reopen_check}",
        out_path.display(),
        out_path.display(),
    ))
}

/// 校验关闭后的合成加密库副本（可用于第二台获准 UOS 设备验异机重开与错口令拒绝）。
/// 按架构 7.3 节第 4 步，在临时隔离副本上执行重开与重跑核验，绝不回写源副本文件。
pub fn verify_encrypted_copy(db_path: &Path) -> Result<String, String> {
    if !db_path.exists() {
        return Err(format!("文件不存在：{}", db_path.display()));
    }
    let (size, hash) = sha256_file(db_path)?;
    assert_not_plaintext_sqlite(db_path)?;

    let isolated = std::env::temp_dir().join(format!(
        "shenqianqian-verify-copy-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::copy(db_path, &isolated).map_err(|e| format!("创建隔离核验副本失败：{e}"))?;
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(isolated.clone());

    let path_str = isolated.to_string_lossy().into_owned();
    if Store::open_existing(&path_str, WRONG_KEY).is_ok() {
        return Err("安全拦截：错误口令竟然打开了副本库！".into());
    }

    let mut db = Store::open_existing(&path_str, SYNTHETIC_KEY)
        .map_err(|e| format!("正确口令重开失败：{e}"))?;
    let cipher_ver = db
        .verify_integrity()
        .map_err(|e| format!("完整性校验失败：{e}"))?;
    let rows = db.rows().map_err(|e| format!("读取观察失败：{e}"))?;
    let events = db.view().map_err(|e| format!("计算事件失败：{e}"))?;
    let edges = project(&events);
    let ab_total = edges
        .get(&("A".to_owned(), "B".to_owned()))
        .map(|list| yuan(total(list)))
        .unwrap_or_else(|| "缺失".into());
    let (task_events, prev) = db
        .run("p0-sample")
        .map_err(|e| format!("重跑保存任务失败：{e}"))?;

    if rows.len() != 4 || edges.len() != 3 || ab_total != "700000.00" || task_events.len() != 4 {
        return Err(format!(
            "数据核对不符：观察={}（预期4），边={}（预期3），A→B={}（预期700000.00），任务事件={}（预期4）",
            rows.len(),
            edges.len(),
            ab_total,
            task_events.len()
        ));
    }

    Ok(format!(
        "【合成加密库副本校验：PASS（源副本只读未改动）】\n\
         文件路径：{}\n\
         文件大小：{}（{} 字节）\n\
         SHA-256：{hash}\n\
         文件头核查：非明文 SQLite（加密有效）\n\
         错口令测试：已拒绝\n\
         SQLCipher：{cipher_ver}（integrity_check / foreign_key_check / cipher_integrity_check 全通过）\n\
         内容核对：观察 4 条 / 有向边 3 条 / A → B 700000.00 元 / 任务 p0-sample 重跑 4 笔（前次修订 {prev:?}）",
        db_path.display(),
        format_bytes(size),
        size,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_cpu_and_meminfo() {
        assert_eq!(
            parse_cpu_model("processor\t: 0\nHardware\t: Kirin 990\n").as_deref(),
            Some("Kirin 990")
        );
        assert_eq!(
            parse_meminfo_summary("MemTotal:       8388608 kB\nMemAvailable:   4194304 kB\n")
                .as_deref(),
            Some("总计 8.00 GB，可用 4.00 GB")
        );
    }

    #[test]
    fn crypto_selftest_and_copy_verification_pass() {
        let out = std::env::temp_dir().join(format!(
            "shenqianqian-p0-unit-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let fixture_a = resolve_fixture("A.xlsx");
        let report = run_crypto_selftest(&out, &fixture_a).unwrap();
        assert!(report.contains("PASS"));
        assert!(report.contains("700000.00"));
        let (_, hash_before) = sha256_file(&out).unwrap();
        let copy_report = verify_encrypted_copy(&out).unwrap();
        let (_, hash_after) = sha256_file(&out).unwrap();
        assert_eq!(
            hash_before, hash_after,
            "verify_encrypted_copy 不得回写源副本"
        );
        assert!(copy_report.contains("副本校验：PASS"));
        let _ = std::fs::remove_file(&out);
    }
}
