use calamine::{open_workbook_auto_from_rs, Data, Range, Reader};
use encoding_rs::GB18030;
use sha2::{Digest, Sha256};
use std::io::Cursor;
use std::path::Path;

pub const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Xlsx,
    Xls,
    Csv,
}

impl FileKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Xlsx => "Excel (.xlsx)",
            Self::Xls => "Excel 97-2003 (.xls)",
            Self::Csv => "CSV 文本表 (.csv)",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum CellVal {
    Empty,
    Text(String),
    Int(i64),
    Float(f64),
    DateTimeSerial(f64),
    DateTimeIso(String),
    Bool(bool),
    Error(String),
}

impl CellVal {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Text(s) => s.trim().is_empty(),
            _ => false,
        }
    }

    pub fn display_text(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Text(s) => s.trim().to_owned(),
            Self::Int(n) => n.to_string(),
            Self::Float(n) => {
                if n.fract() == 0.0 && n.abs() < 1e15 {
                    format!("{:.0}", n)
                } else {
                    n.to_string()
                }
            }
            Self::DateTimeSerial(v) => format!("ExcelDate({v:.6})"),
            Self::DateTimeIso(s) => s.trim().to_owned(),
            Self::Bool(b) => b.to_string(),
            Self::Error(e) => format!("Error({e})"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormulaCell {
    pub sheet: String,
    pub row: usize,     // 1-based physical row
    pub col_idx: usize, // 0-based physical col
    pub formula: String,
}

#[derive(Clone, Debug)]
pub struct RawSheet {
    pub name: String,
    pub row_offset: usize,
    pub col_offset: usize,
    pub rows: Vec<Vec<CellVal>>,
    pub formulas: Vec<FormulaCell>,
    pub formula_check_supported: bool,
}

impl RawSheet {
    pub fn physical_row(&self, rel_idx: usize) -> usize {
        self.row_offset + rel_idx + 1
    }
}

#[derive(Clone, Debug)]
pub struct RawWorkbook {
    pub path_name: String,
    pub hash: String,
    pub kind: FileKind,
    pub encoding: String,
    pub delimiter: Option<char>,
    pub warnings: Vec<String>,
    pub sheets: Vec<RawSheet>,
}

impl RawWorkbook {
    /// 判断是否为审钱钱标准合同 v1 工作簿（XLSX 且同时含「来源」和「流水」工作表）。
    pub fn is_standard_contract_v1(&self) -> bool {
        if self.kind != FileKind::Xlsx {
            return false;
        }
        let has_meta = self.sheets.iter().any(|s| s.name == "来源");
        let has_ledger = self.sheets.iter().any(|s| s.name == "流水");
        has_meta && has_ledger
    }
}

pub fn col_letter(idx: usize) -> String {
    let mut n = idx + 1;
    let mut out = String::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        out.push((b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    out.chars().rev().collect()
}

pub fn detect_file_kind(path: &Path, bytes: &[u8]) -> Result<FileKind, String> {
    if bytes.len() >= 4 && &bytes[..4] == b"PK\x03\x04" {
        return Ok(FileKind::Xlsx);
    }
    if bytes.len() >= 8 && bytes[..8] == [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1] {
        return Ok(FileKind::Xls);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "csv" | "tsv" | "txt" => Ok(FileKind::Csv),
        "xlsx" | "xlsm" => Err("文件扩展名为 .xlsx，但文件头不是有效的 ZIP/OOXML 工作簿".into()),
        "xls" => Err("文件扩展名为 .xls，但文件头不是有效的 OLE2 工作簿（若实际为 CSV/TSV 文本，请改扩展名为 .csv）".into()),
        _ => {
            // 若无二进制零字节，尝试按 CSV 读取
            if !bytes.iter().take(4096).any(|&b| b == 0) {
                Ok(FileKind::Csv)
            } else {
                Err("不支持的文件格式：仅支持 .xlsx、.xls、.csv".into())
            }
        }
    }
}

fn convert_data(d: &Data) -> CellVal {
    match d {
        Data::Empty => CellVal::Empty,
        Data::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                CellVal::Empty
            } else {
                CellVal::Text(trimmed.to_owned())
            }
        }
        Data::Int(n) => CellVal::Int(*n),
        Data::Float(n) => CellVal::Float(*n),
        Data::Bool(b) => CellVal::Bool(*b),
        Data::DateTime(dt) => CellVal::DateTimeSerial(dt.as_f64()),
        Data::DateTimeIso(s) => CellVal::DateTimeIso(s.trim().to_owned()),
        Data::DurationIso(s) => CellVal::Text(s.trim().to_owned()),
        Data::Error(e) => CellVal::Error(format!("{e:?}")),
    }
}

fn collect_formulas(sheet_name: &str, range: &Range<String>) -> Vec<FormulaCell> {
    let mut out = Vec::new();
    let row_off = range.start().map(|p| p.0 as usize).unwrap_or(0);
    let col_off = range.start().map(|p| p.1 as usize).unwrap_or(0);
    for (r_idx, row) in range.rows().enumerate() {
        for (c_idx, val) in row.iter().enumerate() {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                out.push(FormulaCell {
                    sheet: sheet_name.to_owned(),
                    row: row_off + r_idx + 1,
                    col_idx: col_off + c_idx,
                    formula: trimmed.to_owned(),
                });
            }
        }
    }
    out
}

pub fn read_workbook(path: &Path) -> Result<RawWorkbook, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("读取文件失败：{}（{e}）", path.display()))?;
    read_workbook_bytes(path, &bytes)
}

pub fn read_workbook_bytes(path: &Path, bytes: &[u8]) -> Result<RawWorkbook, String> {
    if bytes.is_empty() {
        return Err("文件为空".into());
    }
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!(
            "文件大小 {} 字节超过 16 MiB 单文件限制",
            bytes.len()
        ));
    }
    let hash = format!("{:x}", Sha256::digest(bytes));
    let path_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_owned();
    let kind = detect_file_kind(path, bytes)?;

    match kind {
        FileKind::Xlsx | FileKind::Xls => read_excel_bytes(path_name, hash, kind, bytes),
        FileKind::Csv => read_csv_bytes(path_name, hash, bytes),
    }
}

fn read_excel_bytes(
    path_name: String,
    hash: String,
    kind: FileKind,
    bytes: &[u8],
) -> Result<RawWorkbook, String> {
    let mut wb = open_workbook_auto_from_rs(Cursor::new(bytes.to_vec()))
        .map_err(|e| format!("打开 {} 工作簿失败：{e}", kind.label()))?;
    let names = wb.sheet_names().to_vec();
    if names.is_empty() {
        return Err("工作簿不含任何工作表".into());
    }
    let mut sheets = Vec::with_capacity(names.len());
    let mut warnings = Vec::new();
    for name in names {
        let range = wb
            .worksheet_range(&name)
            .map_err(|e| format!("读取工作表「{name}」失败：{e}"))?;
        let row_offset = range.start().map(|p| p.0 as usize).unwrap_or(0);
        let col_offset = range.start().map(|p| p.1 as usize).unwrap_or(0);
        let rows: Vec<Vec<CellVal>> = range
            .rows()
            .map(|r| r.iter().map(convert_data).collect())
            .collect();
        let (formulas, formula_check_supported) = match wb.worksheet_formula(&name) {
            Ok(f) => (collect_formulas(&name, &f), true),
            Err(_) => {
                if kind == FileKind::Xls {
                    warnings.push(format!(
                        "工作表「{name}」为旧版 .xls 格式，未能读取公式表，请确认导出时不含未固化公式"
                    ));
                    (Vec::new(), false)
                } else {
                    warnings.push(format!("工作表「{name}」公式表读取失败"));
                    (Vec::new(), false)
                }
            }
        };
        sheets.push(RawSheet {
            name,
            row_offset,
            col_offset,
            rows,
            formulas,
            formula_check_supported,
        });
    }
    Ok(RawWorkbook {
        path_name,
        hash,
        kind,
        encoding: if kind == FileKind::Xlsx {
            "XLSX".into()
        } else {
            "XLS".into()
        },
        delimiter: None,
        warnings,
        sheets,
    })
}

fn decode_csv_text(bytes: &[u8]) -> (String, String, Option<String>) {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        if let Ok(s) = std::str::from_utf8(rest) {
            return (s.to_owned(), "UTF-8 (BOM)".into(), None);
        }
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return (s.to_owned(), "UTF-8".into(), None);
    }
    let (decoded, _, had_errors) = GB18030.decode(bytes);
    let warn = if had_errors {
        Some("CSV 按 GB18030/GBK 解码时存在无法识别的字节，已用替代字符占位，请重点核对原行".into())
    } else {
        None
    };
    (decoded.into_owned(), "GB18030/GBK".into(), warn)
}

fn detect_delimiter(text: &str) -> char {
    let candidates = [',', '\t', ';', '|'];
    let sample_lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(25)
        .collect();
    if sample_lines.is_empty() {
        return ',';
    }
    let mut best = ',';
    let mut best_score = 0usize;
    for delim in candidates {
        let mut counts = Vec::new();
        for line in &sample_lines {
            let mut in_quotes = false;
            let mut cnt = 0usize;
            for ch in line.chars() {
                if ch == '"' {
                    in_quotes = !in_quotes;
                } else if ch == delim && !in_quotes {
                    cnt += 1;
                }
            }
            if cnt > 0 {
                counts.push(cnt);
            }
        }
        if counts.is_empty() {
            continue;
        }
        // 统计出现频率最高的非零列数（常见表头和数据行会聚集在同一列数）
        let mut freq = std::collections::BTreeMap::<usize, usize>::new();
        for c in &counts {
            *freq.entry(*c).or_insert(0) += 1;
        }
        let max_consistency = freq.values().copied().max().unwrap_or(0);
        let max_cols = counts.iter().copied().max().unwrap_or(0);
        let score = max_consistency * 100 + max_cols * 2;
        if score > best_score {
            best_score = score;
            best = delim;
        }
    }
    best
}

fn parse_csv_rows(text: &str, delim: char) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur_field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur_field.push(ch);
            }
        } else if ch == '"' && cur_field.is_empty() {
            in_quotes = true;
        } else if ch == delim {
            cur_row.push(std::mem::take(&mut cur_field));
        } else if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            cur_row.push(std::mem::take(&mut cur_field));
            rows.push(std::mem::take(&mut cur_row));
        } else if ch == '\n' {
            cur_row.push(std::mem::take(&mut cur_field));
            rows.push(std::mem::take(&mut cur_row));
        } else {
            cur_field.push(ch);
        }
    }
    if !cur_field.is_empty() || !cur_row.is_empty() {
        cur_row.push(cur_field);
        rows.push(cur_row);
    }
    rows
}

/// 剥离国内银行 CSV 常见的防科学计数法文本包裹，例如 `="622202..."` 或前导 `\t`。
/// 注意：普通公式（如 `=SUM(A1:A5)`）绝不剥离，而是记录为 FormulaCell 拦截。
fn clean_csv_cell(
    raw: &str,
    sheet: &str,
    row: usize,
    col_idx: usize,
) -> (CellVal, Option<FormulaCell>) {
    let trimmed = raw.trim_matches(|c: char| c == ' ' || c == '\t' || c == '\u{3000}');
    if trimmed.is_empty() {
        return (CellVal::Empty, None);
    }
    if let Some(inner) = trimmed.strip_prefix("=\"") {
        if let Some(unwrapped) = inner.strip_suffix('"') {
            let v = unwrapped.trim().replace("\"\"", "\"");
            return if v.is_empty() {
                (CellVal::Empty, None)
            } else {
                (CellVal::Text(v), None)
            };
        }
    }
    if let Some(formula_body) = trimmed.strip_prefix('=') {
        let fb = formula_body.trim();
        if !fb.is_empty() {
            return (
                CellVal::Text(trimmed.to_owned()),
                Some(FormulaCell {
                    sheet: sheet.to_owned(),
                    row,
                    col_idx,
                    formula: fb.to_owned(),
                }),
            );
        }
    }
    (CellVal::Text(trimmed.to_owned()), None)
}

fn read_csv_bytes(path_name: String, hash: String, bytes: &[u8]) -> Result<RawWorkbook, String> {
    let (text, encoding, decode_warn) = decode_csv_text(bytes);
    let mut warnings = Vec::new();
    if let Some(w) = decode_warn {
        warnings.push(w);
    }
    let delim = detect_delimiter(&text);
    let sheet_name = "CSV".to_owned();
    let parsed = parse_csv_rows(&text, delim);
    let mut rows = Vec::with_capacity(parsed.len());
    let mut formulas = Vec::new();
    for (r_idx, raw_row) in parsed.into_iter().enumerate() {
        let mut cells = Vec::with_capacity(raw_row.len());
        for (c_idx, raw_cell) in raw_row.into_iter().enumerate() {
            let (cv, formula) = clean_csv_cell(&raw_cell, &sheet_name, r_idx + 1, c_idx);
            if let Some(f) = formula {
                formulas.push(f);
            }
            cells.push(cv);
        }
        rows.push(cells);
    }
    Ok(RawWorkbook {
        path_name,
        hash,
        kind: FileKind::Csv,
        encoding,
        delimiter: Some(delim),
        warnings,
        sheets: vec![RawSheet {
            name: sheet_name,
            row_offset: 0,
            col_offset: 0,
            rows,
            formulas,
            formula_check_supported: true,
        }],
    })
}
