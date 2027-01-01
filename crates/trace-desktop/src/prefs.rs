//! 本机界面布局与最近工作库偏好持久化（P4.5 / P4.6）：
//! - 仅保存布局模式、分栏比例、侧栏状态、表格字号、列宽与最近工作库文件路径；
//! - **红线**：严禁保存口令、密钥、原始证件号、流水观察或任何业务证据副本！

use std::path::PathBuf;

pub const DEFAULT_COL_WIDTHS: [i32; 7] = [126, 78, 78, 98, 86, 76, 184];

#[derive(Clone, Debug, PartialEq)]
pub struct WorkbenchPrefs {
    /// 0=上下, 1=左右（全屏状态不落盘，重开回到上次常规分栏）
    pub split_mode: i32,
    pub split_ratio: f32,
    /// 0=展开, 1=图标, 2=隐藏
    pub left_nav_mode: i32,
    pub right_drawer_open: bool,
    pub table_font_size: i32,
    pub col_widths: [i32; 7],
    /// 最近打开/新建的加密工作库路径（仅路径，严禁存口令）
    pub recent_dbs: Vec<String>,
}

impl Default for WorkbenchPrefs {
    fn default() -> Self {
        Self {
            split_mode: 0,
            split_ratio: 0.54,
            left_nav_mode: 0,
            right_drawer_open: true,
            table_font_size: 12,
            col_widths: DEFAULT_COL_WIDTHS,
            recent_dbs: Vec::new(),
        }
    }
}

impl WorkbenchPrefs {
    pub fn prefs_path() -> Option<PathBuf> {
        if let Some(override_path) = std::env::var_os("SHENQIANQIAN_PREFS_PATH") {
            let p = PathBuf::from(override_path);
            if !p.as_os_str().is_empty() {
                return Some(p);
            }
        }
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("shenqianqian").join("prefs.ini"));
        }
        std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| {
            PathBuf::from(h)
                .join(".config")
                .join("shenqianqian")
                .join("prefs.ini")
        })
    }

    pub fn load() -> Self {
        let Some(path) = Self::prefs_path() else {
            return Self::default();
        };
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        Self::parse(&raw)
    }

    pub fn save(&self) {
        let Some(path) = Self::prefs_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, self.serialize());
    }

    pub fn push_recent_db(&mut self, db_path: &str) {
        let clean = db_path.trim();
        if clean.is_empty() {
            return;
        }
        self.recent_dbs.retain(|p| p != clean);
        self.recent_dbs.insert(0, clean.to_owned());
        if self.recent_dbs.len() > 6 {
            self.recent_dbs.truncate(6);
        }
    }

    pub fn serialize(&self) -> String {
        let mut out = String::new();
        out.push_str("# shenqianqian local UI preferences (layout & recent DB paths only; NO keys or evidence)\n");
        let mode = if self.split_mode == 1 { 1 } else { 0 };
        out.push_str(&format!("split_mode={mode}\n"));
        out.push_str(&format!(
            "split_ratio={:.4}\n",
            self.split_ratio.clamp(0.25, 0.75)
        ));
        out.push_str(&format!(
            "left_nav_mode={}\n",
            self.left_nav_mode.clamp(0, 2)
        ));
        out.push_str(&format!(
            "right_drawer_open={}\n",
            if self.right_drawer_open { 1 } else { 0 }
        ));
        out.push_str(&format!(
            "table_font_size={}\n",
            self.table_font_size.clamp(10, 18)
        ));
        let widths: Vec<String> = self
            .col_widths
            .iter()
            .map(|w| (*w).clamp(52, 420).to_string())
            .collect();
        out.push_str(&format!("col_widths={}\n", widths.join(",")));
        for p in &self.recent_dbs {
            if !p.contains('\n') && !p.contains('\r') {
                out.push_str(&format!("recent_db={p}\n"));
            }
        }
        out
    }

    pub fn parse(raw: &str) -> Self {
        let mut p = Self::default();
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            match k.trim() {
                "split_mode" => {
                    if let Ok(n) = v.trim().parse::<i32>() {
                        p.split_mode = if n == 1 { 1 } else { 0 };
                    }
                }
                "split_ratio" => {
                    if let Ok(f) = v.trim().parse::<f32>() {
                        if f.is_finite() {
                            p.split_ratio = f.clamp(0.25, 0.75);
                        }
                    }
                }
                "left_nav_mode" => {
                    if let Ok(n) = v.trim().parse::<i32>() {
                        p.left_nav_mode = n.clamp(0, 2);
                    }
                }
                "right_drawer_open" => {
                    p.right_drawer_open = v.trim() != "0" && v.trim() != "false";
                }
                "table_font_size" => {
                    if let Ok(n) = v.trim().parse::<i32>() {
                        p.table_font_size = n.clamp(10, 18);
                    }
                }
                "col_widths" => {
                    let parts: Vec<i32> = v
                        .split(',')
                        .filter_map(|s| s.trim().parse::<i32>().ok())
                        .collect();
                    if parts.len() == 7 {
                        for (i, w) in parts.into_iter().enumerate() {
                            p.col_widths[i] = w.clamp(52, 420);
                        }
                    }
                }
                "recent_db" => {
                    let s = v.trim();
                    if !s.is_empty()
                        && !p.recent_dbs.iter().any(|x| x == s)
                        && p.recent_dbs.len() < 6
                    {
                        p.recent_dbs.push(s.to_owned());
                    }
                }
                _ => {}
            }
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_roundtrip_clamps_and_stores_no_secrets() {
        let mut p = WorkbenchPrefs::default();
        p.split_mode = 1;
        p.split_ratio = 0.62;
        p.left_nav_mode = 1;
        p.right_drawer_open = false;
        p.table_font_size = 14;
        p.col_widths = [150, 120, 118, 124, 90, 110, 210];
        p.push_recent_db("/tmp/work-a.db");
        p.push_recent_db("/tmp/work-b.db");

        let raw = p.serialize();
        let back = WorkbenchPrefs::parse(&raw);
        assert_eq!(back, p);
        assert_eq!(back.recent_dbs[0], "/tmp/work-b.db");
    }
}
