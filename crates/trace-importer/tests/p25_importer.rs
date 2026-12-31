use encoding_rs::GB18030;
use rust_xlsxwriter::Workbook;
use std::path::{Path, PathBuf};
use trace_importer::{
    analyze_file, materialize, parse_override_spec, read_workbook_bytes, FieldRole, FileKind,
    MatchKind, MaterializedRow, SheetRole, TableMode,
};

fn tmp_path(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("sqq-p25-tests");
    let _ = std::fs::create_dir_all(&dir);
    dir.join(format!("{}-{name}", std::process::id()))
}

/// 构造一个最小合法的合成 BIFF8 `.xls`（OLE2/CFB 容器 + Workbook 流），纯用于端到端验证 `.xls` 解析路径。
fn build_minimal_biff8_xls(sheet_name: &str, rows: &[&[&str]]) -> Vec<u8> {
    fn rec(id: u16, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + payload.len());
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    // 使用 BIFF8 Unicode 字符串（UTF-16LE，flag = 0x01）确保中文完美支持
    fn biff8_str_u8len(s: &str) -> Vec<u8> {
        let u16s: Vec<u16> = s.encode_utf16().collect();
        let mut out = Vec::with_capacity(2 + u16s.len() * 2);
        out.push(u16s.len() as u8);
        out.push(0x01); // high-byte UTF-16LE
        for ch in u16s {
            out.extend_from_slice(&ch.to_le_bytes());
        }
        out
    }

    fn biff8_str_u16len(s: &str) -> Vec<u8> {
        let u16s: Vec<u16> = s.encode_utf16().collect();
        let mut out = Vec::with_capacity(3 + u16s.len() * 2);
        out.extend_from_slice(&(u16s.len() as u16).to_le_bytes());
        out.push(0x01); // high-byte UTF-16LE
        for ch in u16s {
            out.extend_from_slice(&ch.to_le_bytes());
        }
        out
    }

    // 1. 构造 Sheet 子流
    let mut sheet_stream = Vec::new();
    // BOF (0x0809): version=0x0600, type=0x0010 (worksheet)
    let mut ws_bof = vec![0u8; 16];
    ws_bof[0..2].copy_from_slice(&0x0600u16.to_le_bytes());
    ws_bof[2..4].copy_from_slice(&0x0010u16.to_le_bytes());
    sheet_stream.extend_from_slice(&rec(0x0809, &ws_bof));

    for (r_idx, row) in rows.iter().enumerate() {
        for (c_idx, val) in row.iter().enumerate() {
            if val.is_empty() {
                continue;
            }
            // LABEL (0x0204): rw(2), col(2), ixfe(2), BIFF8 string(u16len)
            let mut p = Vec::new();
            p.extend_from_slice(&(r_idx as u16).to_le_bytes());
            p.extend_from_slice(&(c_idx as u16).to_le_bytes());
            p.extend_from_slice(&0u16.to_le_bytes());
            p.extend_from_slice(&biff8_str_u16len(val));
            sheet_stream.extend_from_slice(&rec(0x0204, &p));
        }
    }
    sheet_stream.extend_from_slice(&rec(0x000A, &[])); // EOF

    // 2. 构造 Workbook 全局流
    let mut globals = Vec::new();
    let mut wb_bof = vec![0u8; 16];
    wb_bof[0..2].copy_from_slice(&0x0600u16.to_le_bytes());
    wb_bof[2..4].copy_from_slice(&0x0005u16.to_le_bytes()); // workbook globals
    globals.extend_from_slice(&rec(0x0809, &wb_bof));

    // CODEPAGE (0x0042): 1200 = UTF-16LE
    globals.extend_from_slice(&rec(0x0042, &1200u16.to_le_bytes()));

    // BOUNDSHEET8 (0x0085): lbPlyPos(4) + grbit(2) + sheet_name(u8len)
    let name_bytes = biff8_str_u8len(sheet_name);
    let bs_payload_len = 6 + name_bytes.len();
    let eof_len = 4;
    let sheet_offset = (globals.len() + 4 + bs_payload_len + eof_len) as u32;
    let mut bs = Vec::with_capacity(bs_payload_len);
    bs.extend_from_slice(&sheet_offset.to_le_bytes());
    bs.extend_from_slice(&0u16.to_le_bytes());
    bs.extend_from_slice(&name_bytes);
    globals.extend_from_slice(&rec(0x0085, &bs));
    globals.extend_from_slice(&rec(0x000A, &[])); // EOF

    let mut wb_stream = globals;
    wb_stream.extend_from_slice(&sheet_stream);
    // 确保 Workbook 流至少 4096 字节，这样进入普通 FAT 扇区而非 Mini-FAT
    let wb_len = wb_stream.len();
    let min_stream_len = wb_len.max(4096);
    let wb_sectors = min_stream_len.div_ceil(512);
    wb_stream.resize(wb_sectors * 512, 0);

    // 3. 封装为标准 OLE2/CFB (v3, 512-byte sectors):
    // Header (512B) + Sector 0 (FAT) + Sector 1 (Directory) + Sectors 2..(2+wb_sectors) (Workbook)
    const FREE: u32 = 0xFFFF_FFFF;
    const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
    const FATSECT: u32 = 0xFFFF_FFFD;

    let mut cfb = vec![0u8; 512 * (1 + 2 + wb_sectors)];
    // Header
    cfb[0..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    cfb[24..26].copy_from_slice(&0x003Eu16.to_le_bytes()); // minor version
    cfb[26..28].copy_from_slice(&0x0003u16.to_le_bytes()); // major version 3
    cfb[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes()); // little-endian
    cfb[30..32].copy_from_slice(&9u16.to_le_bytes()); // sector shift 512
    cfb[32..34].copy_from_slice(&6u16.to_le_bytes()); // mini sector shift 64
    cfb[44..48].copy_from_slice(&1u32.to_le_bytes()); // num FAT sectors = 1
    cfb[48..52].copy_from_slice(&1u32.to_le_bytes()); // first dir sector = 1
    cfb[56..60].copy_from_slice(&4096u32.to_le_bytes()); // mini stream cutoff
    cfb[60..64].copy_from_slice(&ENDOFCHAIN.to_le_bytes()); // first mini FAT
    cfb[64..68].copy_from_slice(&0u32.to_le_bytes()); // num mini FAT
    cfb[68..72].copy_from_slice(&ENDOFCHAIN.to_le_bytes()); // first DIFAT
    cfb[72..76].copy_from_slice(&0u32.to_le_bytes()); // num DIFAT
                                                      // DIFAT[0] = sector 0 (FAT), rest = FREE
    cfb[76..80].copy_from_slice(&0u32.to_le_bytes());
    for i in 1..109 {
        let off = 76 + i * 4;
        cfb[off..off + 4].copy_from_slice(&FREE.to_le_bytes());
    }

    // Sector 0: FAT
    let fat_base = 512;
    let write_fat = |buf: &mut [u8], idx: usize, val: u32| {
        let off = fat_base + idx * 4;
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    };
    for i in 0..128 {
        write_fat(&mut cfb, i, FREE);
    }
    write_fat(&mut cfb, 0, FATSECT);
    write_fat(&mut cfb, 1, ENDOFCHAIN);
    for s in 0..wb_sectors {
        let next = if s + 1 < wb_sectors {
            (2 + s + 1) as u32
        } else {
            ENDOFCHAIN
        };
        write_fat(&mut cfb, 2 + s, next);
    }

    // Sector 1: Directory (Root Entry + Workbook Entry)
    let dir_base = 512 * 2;
    let write_dir_entry = |buf: &mut [u8],
                           slot: usize,
                           name: &str,
                           obj_type: u8,
                           child: u32,
                           start_sec: u32,
                           size: u32| {
        let base = dir_base + slot * 128;
        let u16s: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        for (i, ch) in u16s.iter().enumerate() {
            buf[base + i * 2..base + i * 2 + 2].copy_from_slice(&ch.to_le_bytes());
        }
        buf[base + 64..base + 66].copy_from_slice(&((u16s.len() * 2) as u16).to_le_bytes());
        buf[base + 66] = obj_type;
        buf[base + 67] = 1; // color black
        buf[base + 68..base + 72].copy_from_slice(&FREE.to_le_bytes()); // left
        buf[base + 72..base + 76].copy_from_slice(&FREE.to_le_bytes()); // right
        buf[base + 76..base + 80].copy_from_slice(&child.to_le_bytes()); // child
        buf[base + 116..base + 120].copy_from_slice(&start_sec.to_le_bytes());
        buf[base + 120..base + 124].copy_from_slice(&size.to_le_bytes());
    };
    write_dir_entry(&mut cfb, 0, "Root Entry", 5, 1, ENDOFCHAIN, 0);
    write_dir_entry(&mut cfb, 1, "Workbook", 2, FREE, 2, wb_stream.len() as u32);

    // Sectors 2..: Workbook stream
    let data_base = 512 * 3;
    cfb[data_base..data_base + wb_stream.len()].copy_from_slice(&wb_stream);
    cfb
}

#[test]
fn sheet1_account_info_and_sheet2_ledger_are_linked_and_exported() {
    let path = tmp_path("multi-sheet.xlsx");
    let mut wb = Workbook::new();

    // Sheet1: 开户/账户信息页（含 19 位前导零账号、关联卡号、户名、证件号、查询期间）
    let s1 = wb.add_worksheet();
    s1.set_name("开户信息").unwrap();
    let info = [
        ("客户名称", "示例农村信用联合社A"),
        ("账号", "0062220210010000123"),
        ("卡号", "6222021001000012399"),
        ("身份证号", "330102198501011234"),
        ("开户行", "示例商业银行营业部"),
        ("币种", "人民币"),
        ("查询期间", "2025-06-01 至 2025-06-30"),
        ("期初余额", "0.00"),
    ];
    for (r, (k, v)) in info.iter().enumerate() {
        s1.write_string(r as u32, 0, *k).unwrap();
        s1.write_string(r as u32, 1, *v).unwrap();
    }

    // Sheet2: 流水明细（故意不含本方账号列，考验跨 Sheet 自动关联）
    let s2 = wb.add_worksheet();
    s2.set_name("交易明细").unwrap();
    let hdr = [
        "交易日期",
        "交易时间",
        "收付标志",
        "交易金额",
        "账户余额",
        "对方账号",
        "对方户名",
        "交易流水号",
        "摘要",
    ];
    for (c, h) in hdr.iter().enumerate() {
        s2.write_string(0, c as u16, *h).unwrap();
    }
    let rows = [
        [
            "2025-06-01",
            "09:15:00",
            "收入",
            "1,000,000.00",
            "1,000,000.00",
            "0010000000000000001",
            "财政专户F",
            "REF001",
            "财政拨款",
        ],
        [
            "2025-06-02",
            "14:20:00",
            "支出",
            "600,000.00",
            "400,000.00",
            "0020000000000000002",
            "合作社B",
            "REF002",
            "项目款",
        ],
    ];
    for (r, row) in rows.iter().enumerate() {
        for (c, v) in row.iter().enumerate() {
            s2.write_string(r as u32 + 1, c as u16, *v).unwrap();
        }
    }
    wb.save(&path).unwrap();

    let analysis = analyze_file(&path, None).unwrap();
    assert!(!analysis.is_standard_contract);
    assert_eq!(analysis.sheet_summaries.len(), 2);
    assert_eq!(analysis.sheet_summaries[0].role, SheetRole::AccountInfo);
    assert_eq!(
        analysis.sheet_summaries[1].role,
        SheetRole::TransactionLedger
    );
    assert_eq!(analysis.selected_sheet, 1);
    assert_eq!(analysis.mode, TableMode::SingleAccountDirection);
    assert!(analysis.conflicts.is_empty());

    let plan = analysis.default_plan();
    assert_eq!(plan.owner_account, "0062220210010000123");
    assert_eq!(plan.owner_name, "示例农村信用联合社A");
    assert_eq!(plan.currency, "CNY");
    assert_eq!(plan.period_start, "2025-06-01");
    assert_eq!(plan.period_end, "2025-06-30");
    assert_eq!(
        analysis
            .extracted_meta
            .id_number_masked
            .as_ref()
            .unwrap()
            .value,
        "3301**********1234"
    );

    let std_wb = materialize(&analysis, &plan).unwrap();
    assert_eq!(std_wb.rows.len(), 2);
    match &std_wb.rows[0] {
        MaterializedRow::Valid(r) => {
            assert_eq!(r.trade_date, "2025-06-01");
            assert_eq!(r.trade_time, "09:15:00");
            assert_eq!(r.direction, "收");
            assert_eq!(r.amount, "1000000.00");
            assert_eq!(r.balance, "1000000.00");
            assert_eq!(r.counter_account, "0010000000000000001");
            assert_eq!(r.orig_sheet, "交易明细");
            assert_eq!(r.orig_row, 2);
        }
        other => panic!("expected valid row, got {other:?}"),
    }

    // 导出标准合同 v1 XLSX 并重新探测，确认符合标准合同 v1
    let exported = tmp_path("exported-standard.xlsx");
    std_wb.export_standard_xlsx(&exported).unwrap();
    let re_analysis = analyze_file(&exported, None).unwrap();
    assert!(re_analysis.is_standard_contract);

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&exported);
}

#[test]
fn preamble_non_first_row_header_and_footer_rows_are_handled() {
    let path = tmp_path("preamble-footer.xlsx");
    let mut wb = Workbook::new();
    let s = wb.add_worksheet();
    s.set_name("流水导出").unwrap();
    // 第 1~5 行为抬头与开户信息
    s.write_string(0, 0, "某银行账户交易明细查询单").unwrap();
    s.write_string(1, 0, "户名：测试单位甲").unwrap();
    s.write_string(2, 0, "账号：0099887766554433221").unwrap();
    s.write_string(3, 0, "查询期间：2025-06-01 ~ 2025-06-30")
        .unwrap();
    s.write_string(4, 0, "币种：人民币").unwrap();

    // 第 6 行（0-based idx=5）才是表头
    let hdr = [
        "交易日期",
        "借贷标志",
        "交易金额(元)",
        "交易后余额",
        "对手账号",
        "对手户名",
        "附言",
    ];
    for (c, h) in hdr.iter().enumerate() {
        s.write_string(5, c as u16, *h).unwrap();
    }
    // 第 7~8 行数据
    s.write_string(6, 0, "2025/06/01").unwrap();
    s.write_string(6, 1, "贷").unwrap();
    s.write_string(6, 2, "50000.00").unwrap();
    s.write_string(6, 3, "50000.00").unwrap();
    s.write_string(6, 4, "ACCT-F").unwrap();
    s.write_string(6, 5, "付款方F").unwrap();
    s.write_string(6, 6, "入账").unwrap();

    s.write_string(7, 0, "2025/06/03").unwrap();
    s.write_string(7, 1, "借").unwrap();
    s.write_string(7, 2, "20000.00").unwrap();
    s.write_string(7, 3, "30000.00").unwrap();
    s.write_string(7, 4, "ACCT-B").unwrap();
    s.write_string(7, 5, "收款方B").unwrap();
    s.write_string(7, 6, "支付").unwrap();

    // 第 9~10 行为尾部合计与打印时间
    s.write_string(8, 0, "合计").unwrap();
    s.write_string(8, 2, "70000.00").unwrap();
    s.write_string(9, 0, "打印时间：2025-07-01 12:00:00")
        .unwrap();

    wb.save(&path).unwrap();

    let analysis = analyze_file(&path, None).unwrap();
    assert_eq!(analysis.header_row_idx, Some(5)); // 物理第 6 行
    assert_eq!(analysis.excluded_footer_rows.len(), 2);
    assert_eq!(analysis.excluded_footer_rows[0].physical_row, 9);
    assert_eq!(analysis.excluded_footer_rows[1].physical_row, 10);

    let plan = analysis.default_plan();
    assert_eq!(plan.owner_account, "0099887766554433221");
    assert_eq!(plan.owner_name, "测试单位甲");

    let std_wb = materialize(&analysis, &plan).unwrap();
    assert_eq!(std_wb.rows.len(), 2);
    match &std_wb.rows[0] {
        MaterializedRow::Valid(r) => {
            assert_eq!(r.trade_date, "2025-06-01");
            assert_eq!(r.trade_time, ""); // 缺时绝不补 00:00:00
            assert_eq!(r.direction, "收");
            assert_eq!(r.orig_row, 7);
        }
        other => panic!("unexpected {other:?}"),
    }

    let _ = std::fs::remove_file(&path);
}

#[test]
fn grouped_two_row_header_split_debit_credit_and_reverse_order() {
    let path = tmp_path("grouped-reverse.xlsx");
    let mut wb = Workbook::new();
    let s = wb.add_worksheet();
    s.set_name("明细").unwrap();
    s.write_string(0, 0, "本方账号：ACCT-A").unwrap();
    // 双层表头：第 2 行分组，第 3 行叶子
    s.write_string(1, 0, "交易日期").unwrap();
    s.write_string(1, 1, "发生额").unwrap();
    s.write_string(1, 3, "对方信息").unwrap();
    s.write_string(1, 5, "余额").unwrap();

    s.write_string(2, 1, "借方").unwrap();
    s.write_string(2, 2, "贷方").unwrap();
    s.write_string(2, 3, "账号").unwrap();
    s.write_string(2, 4, "户名").unwrap();

    // 倒序流水（最新在最上面）：6月4日 -> 6月2日 -> 6月1日
    let data = [
        [
            "2025-06-04",
            "100000.00",
            "",
            "ACCT-B",
            "单位B",
            "300000.00",
        ],
        [
            "2025-06-02",
            "600000.00",
            "",
            "ACCT-B",
            "单位B",
            "400000.00",
        ],
        [
            "2025-06-01",
            "",
            "1000000.00",
            "ACCT-F",
            "财政F",
            "1000000.00",
        ],
    ];
    for (i, row) in data.iter().enumerate() {
        for (c, v) in row.iter().enumerate() {
            s.write_string(3 + i as u32, c as u16, *v).unwrap();
        }
    }
    wb.save(&path).unwrap();

    let analysis = analyze_file(&path, None).unwrap();
    assert_eq!(analysis.group_header_row_idx, Some(1));
    assert_eq!(analysis.header_row_idx, Some(2));
    assert_eq!(analysis.mode, TableMode::SingleAccountSplitAmt);
    assert!(analysis.detected_reverse_order);

    let plan = analysis.default_plan();
    assert!(plan.reverse_order);
    let std_wb = materialize(&analysis, &plan).unwrap();
    assert_eq!(std_wb.rows.len(), 3);
    // 逆序重排后第一笔应是 2025-06-01（原物理第 6 行）
    match &std_wb.rows[0] {
        MaterializedRow::Valid(r) => {
            assert_eq!(r.trade_date, "2025-06-01");
            assert_eq!(r.direction, "收");
            assert_eq!(r.amount, "1000000.00");
            assert_eq!(r.orig_row, 6);
        }
        other => panic!("unexpected {other:?}"),
    }
    match &std_wb.rows[2] {
        MaterializedRow::Valid(r) => {
            assert_eq!(r.trade_date, "2025-06-04");
            assert_eq!(r.direction, "付");
            assert_eq!(r.amount, "100000.00");
            assert_eq!(r.orig_row, 4);
        }
        other => panic!("unexpected {other:?}"),
    }

    let _ = std::fs::remove_file(&path);
}

#[test]
fn gb18030_csv_with_escaped_long_account_and_quoted_commas() {
    let csv_text = "\
账户交易明细导出\r\n\
本方账号,=\"0062220200000000888\",户名,合作社甲\r\n\
交易时间,有符号金额,交易后余额,对方账号,对方户名,摘要\r\n\
2025-06-01 09:30:00,\"+100,000.00\",\"100,000.00\",=\"0011223344556677889\",财政专户,\"拨款,一期\"\r\n\
2025-06-02,\"-40,000.00\",\"60,000.00\",\t0099887766554433221,供应商乙,货款\r\n";

    let (gbk_bytes, _, _) = GB18030.encode(csv_text);
    let path = tmp_path("bank-gbk.csv");
    std::fs::write(&path, &*gbk_bytes).unwrap();

    let analysis = analyze_file(&path, None).unwrap();
    assert_eq!(analysis.workbook.kind, FileKind::Csv);
    assert_eq!(analysis.workbook.encoding, "GB18030/GBK");
    assert_eq!(analysis.mode, TableMode::SingleAccountSignedAmt);

    let plan = analysis.default_plan();
    assert_eq!(plan.owner_account, "0062220200000000888");
    assert_eq!(plan.owner_name, "合作社甲");

    let std_wb = materialize(&analysis, &plan).unwrap();
    assert_eq!(std_wb.rows.len(), 2);
    match &std_wb.rows[0] {
        MaterializedRow::Valid(r) => {
            assert_eq!(r.trade_date, "2025-06-01");
            assert_eq!(r.trade_time, "09:30:00");
            assert_eq!(r.direction, "收");
            assert_eq!(r.amount, "100000.00");
            assert_eq!(r.counter_account, "0011223344556677889");
            assert_eq!(r.summary, "拨款,一期");
        }
        other => panic!("unexpected {other:?}"),
    }
    match &std_wb.rows[1] {
        MaterializedRow::Valid(r) => {
            assert_eq!(r.trade_date, "2025-06-02");
            assert_eq!(r.trade_time, "");
            assert_eq!(r.direction, "付");
            assert_eq!(r.amount, "40000.00");
            assert_eq!(r.counter_account, "0099887766554433221");
        }
        other => panic!("unexpected {other:?}"),
    }

    let _ = std::fs::remove_file(&path);
}

#[test]
fn biff8_xls_end_to_end_parsing_works() {
    let xls_bytes = build_minimal_biff8_xls(
        "银行流水",
        &[
            &["户名：示例单位X", "账号：0088000000000000001"],
            &[
                "交易日期",
                "收支标志",
                "交易金额",
                "余额",
                "对方账号",
                "摘要",
            ],
            &[
                "20250601",
                "收入",
                "250000.00",
                "250000.00",
                "0099000000000000002",
                "拨付",
            ],
            &[
                "20250603",
                "支出",
                "50000.00",
                "200000.00",
                "0077000000000000003",
                "转出",
            ],
        ],
    );
    let wb = read_workbook_bytes(Path::new("synthetic-bank.xls"), &xls_bytes).unwrap();
    assert_eq!(wb.kind, FileKind::Xls);

    let analysis = trace_importer::ImportAnalysis::analyze_workbook(wb, None);
    assert_eq!(analysis.header_row_idx, Some(1));
    let plan = analysis.default_plan();
    assert_eq!(plan.owner_account, "0088000000000000001");
    let std_wb = materialize(&analysis, &plan).unwrap();
    assert_eq!(std_wb.rows.len(), 2);
    match &std_wb.rows[1] {
        MaterializedRow::Valid(r) => {
            assert_eq!(r.trade_date, "2025-06-03");
            assert_eq!(r.direction, "付");
            assert_eq!(r.amount, "50000.00");
            assert_eq!(r.balance, "200000.00");
            assert_eq!(r.counter_account, "0077000000000000003");
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn audit_redlines_block_available_balance_value_date_conflicts_and_sci_notation() {
    let path = tmp_path("redlines.xlsx");
    let mut wb = Workbook::new();
    let s = wb.add_worksheet();
    s.set_name("流水").unwrap();
    // 故意构造：起息日（必须排除）、可用余额（必须排除）、两个同级金额列（必须报冲突而非静默猜）
    let hdr = [
        "起息日",
        "交易日期",
        "收付方向",
        "交易金额",
        "本方金额",
        "可用余额",
        "对方账号",
    ];
    for (c, h) in hdr.iter().enumerate() {
        s.write_string(0, c as u16, *h).unwrap();
    }
    s.write_string(1, 0, "2025-06-02").unwrap();
    s.write_string(1, 1, "2025-06-01").unwrap();
    s.write_string(1, 2, "付").unwrap();
    s.write_string(1, 3, "1000.00").unwrap();
    s.write_string(1, 4, "1000.00").unwrap();
    s.write_string(1, 5, "9000.00").unwrap();
    // 科学计数法文本账号，必须进隔离待核
    s.write_string(1, 6, "6.22202E+18").unwrap();
    wb.save(&path).unwrap();

    let analysis = analyze_file(&path, None).unwrap();
    // 1. 起息日和可用余额必须被主动排除，绝不能映射为交易日期或交易后余额
    assert_eq!(analysis.blocked_columns.len(), 2);
    assert!(analysis
        .blocked_columns
        .iter()
        .any(|(_, h, _)| h == "起息日"));
    assert!(analysis
        .blocked_columns
        .iter()
        .any(|(_, h, _)| h == "可用余额"));
    let bal_map = analysis
        .mappings
        .iter()
        .find(|m| m.role == FieldRole::Balance)
        .unwrap();
    assert_eq!(bal_map.col_idx, None);

    // 2. 两个同级金额列必须报冲突，且未解决前 materialize 拒绝执行
    assert_eq!(analysis.conflicts.len(), 1);
    assert_eq!(analysis.conflicts[0].role, FieldRole::Amount);
    let amt_map = analysis
        .mappings
        .iter()
        .find(|m| m.role == FieldRole::Amount)
        .unwrap();
    assert_eq!(amt_map.match_kind, MatchKind::Conflict);

    let mut plan = analysis.default_plan();
    plan.owner_account = "ACCT-A".into();
    let err = materialize(&analysis, &plan).unwrap_err();
    assert!(err.contains("列冲突"), "expected conflict error, got {err}");

    // 3. 人工显式指定 amount=4（第4列「交易金额」）后可以物化，但科学计数法行必须进隔离待核
    plan.column_overrides = parse_override_spec("amount=4", analysis.headers.len()).unwrap();
    let std_wb = materialize(&analysis, &plan).unwrap();
    assert_eq!(std_wb.rows.len(), 1);
    match &std_wb.rows[0] {
        MaterializedRow::Quarantine {
            issue,
            row_for_export,
        } => {
            assert_eq!(issue.code, "SCIENTIFIC_NOTATION");
            assert_eq!(issue.row, 2);
            assert_eq!(row_for_export.verify_status, "异常");
        }
        other => panic!("expected quarantine for scientific notation, got {other:?}"),
    }

    let _ = std::fs::remove_file(&path);
}

#[test]
fn dual_party_table_resolves_direction_by_owner_and_quarantines_unrelated_row() {
    let path = tmp_path("dual-party.xlsx");
    let mut wb = Workbook::new();
    let s = wb.add_worksheet();
    s.set_name("对公明细").unwrap();
    let hdr = [
        "交易日期",
        "付款人账号",
        "付款人户名",
        "收款人账号",
        "收款人户名",
        "交易金额",
        "交易后余额",
    ];
    for (c, h) in hdr.iter().enumerate() {
        s.write_string(0, c as u16, *h).unwrap();
    }
    let rows = [
        [
            "2025-06-01",
            "ACCT-F",
            "财政",
            "ACCT-A",
            "本方A",
            "100000.00",
            "100000.00",
        ],
        [
            "2025-06-02",
            "ACCT-A",
            "本方A",
            "ACCT-B",
            "对手B",
            "60000.00",
            "40000.00",
        ],
        [
            "2025-06-03",
            "ACCT-X",
            "无关X",
            "ACCT-Y",
            "无关Y",
            "5000.00",
            "40000.00",
        ],
    ];
    for (i, r) in rows.iter().enumerate() {
        for (c, v) in r.iter().enumerate() {
            s.write_string(1 + i as u32, c as u16, *v).unwrap();
        }
    }
    wb.save(&path).unwrap();

    let analysis = analyze_file(&path, None).unwrap();
    assert_eq!(analysis.mode, TableMode::DualParty);
    let mut plan = analysis.default_plan();
    plan.owner_account = "ACCT-A".into();
    plan.owner_name = "本方A".into();

    let std_wb = materialize(&analysis, &plan).unwrap();
    assert_eq!(std_wb.rows.len(), 3);
    assert!(
        matches!(&std_wb.rows[0], MaterializedRow::Valid(r) if r.direction == "收" && r.counter_account == "ACCT-F")
    );
    assert!(
        matches!(&std_wb.rows[1], MaterializedRow::Valid(r) if r.direction == "付" && r.counter_account == "ACCT-B")
    );
    assert!(matches!(
        &std_wb.rows[2],
        MaterializedRow::Quarantine { issue, .. } if issue.code == "OWNER_MISMATCH_IN_DUAL_PARTY"
    ));

    let _ = std::fs::remove_file(&path);
}

#[test]
fn direction_header_variants_like_jiedai_biaoji_with_jie_dai_values_work() {
    let csv = "\
本方账号,ACCT-DIR\n\
交易日期,借贷标记,交易金额,账户余额,对方账号\n\
2025-06-01,贷,10000.00,10000.00,ACCT-F\n\
2025-06-02,借,4000.00,6000.00,ACCT-B\n\
2025-06-03,贷(入),2000.00,8000.00,ACCT-F\n\
2025-06-04,借(出),1000.00,7000.00,ACCT-B\n";
    let wb = read_workbook_bytes(Path::new("jiedai-biaoji.csv"), csv.as_bytes()).unwrap();
    let analysis = trace_importer::ImportAnalysis::analyze_workbook(wb, None);
    assert_eq!(analysis.mode, TableMode::SingleAccountDirection);
    let dir_map = analysis
        .mappings
        .iter()
        .find(|m| m.role == FieldRole::Direction)
        .unwrap();
    assert_eq!(dir_map.col_idx, Some(1));
    assert_eq!(dir_map.header_text, "借贷标记");

    let std_wb = materialize(&analysis, &analysis.default_plan()).unwrap();
    assert_eq!(std_wb.rows.len(), 4);
    assert!(matches!(&std_wb.rows[0], MaterializedRow::Valid(r) if r.direction == "收"));
    assert!(matches!(&std_wb.rows[1], MaterializedRow::Valid(r) if r.direction == "付"));
    assert!(matches!(&std_wb.rows[2], MaterializedRow::Valid(r) if r.direction == "收"));
    assert!(matches!(&std_wb.rows[3], MaterializedRow::Valid(r) if r.direction == "付"));
}

#[test]
fn real_world_22col_sheet1_master_account_and_32col_sheet2_with_extra_clues() {
    let path = tmp_path("bank-32col-split-card-account.xlsx");
    let mut wb = Workbook::new();

    // Sheet1: 22列横表开户信息（银行把卡号放在「账号」列，真正主账号放在「借记卡主账户账号」列）
    let s1 = wb.add_worksheet();
    s1.set_name("账户信息").unwrap();
    let s1_hdr = [
        "账户名称",
        "证件类型",
        "证件号码",
        "账号",
        "账户类型",
        "借记卡主账户账号",
        "币种",
        "钞汇",
        "册号",
        "笔号",
        "存期",
        "余额",
        "可用余额",
        "开户金额",
        "可冻结金额",
        "业务冻结金额",
        "司法冻结金额",
        "冻结状态",
        "转营业外余额",
        "开户日期",
        "开户机构号",
        "开户机构名称",
    ];
    let s1_val = [
        "合成客户张三",
        "居民身份证",
        "330102198808081234",
        "6228480000000001234", // 银行把卡号放「账号」列
        "借记卡",
        "110000000000008888", // 真正的主账户账号
        "人民币",
        "钞",
        "0001",
        "0001",
        "活期",
        "40000.00",
        "40000.00",
        "0.00",
        "40000.00",
        "0.00",
        "0.00",
        "正常",
        "0.00",
        "2020-01-01",
        "330101",
        "示例银行营业部",
    ];
    for (c, h) in s1_hdr.iter().enumerate() {
        s1.write_string(0, c as u16, *h).unwrap();
        s1.write_string(1, c as u16, s1_val[c]).unwrap();
    }

    // Sheet2: 32列流水明细（同时存在「账号」和「交易卡号」列 + 大量高价值审计扩展线索列）
    let s2 = wb.add_worksheet();
    s2.set_name("交易明细").unwrap();
    let s2_hdr = [
        "序号",
        "客户名称",
        "账号",
        "币种",
        "钞汇",
        "册号",
        "笔号",
        "存期",
        "交易日期",
        "交易时间",
        "活期存款",
        "交易卡号",
        "摘要",
        "借贷方向",
        "交易金额",
        "账户余额",
        "柜员号",
        "交易机构号",
        "交易机构名",
        "对方账号",
        "对方户名",
        "对方行名",
        "对方行号",
        "交易流水号",
        "交易渠道",
        "自助设备编号",
        "扩充备注",
        "IP地址",
        "MAC地址",
        "第三方订单号",
        "商户号",
        "商户名称",
    ];
    for (c, h) in s2_hdr.iter().enumerate() {
        s2.write_string(0, c as u16, *h).unwrap();
    }
    let rows = [
        [
            "1",
            "合成客户张三",
            "6228480000000001234",
            "人民币",
            "钞",
            "0001",
            "0001",
            "活期",
            "2025-06-01",
            "09:10:00",
            "活期",
            "6228480000000001234",
            "财政补助",
            "贷",
            "100000.00",
            "100000.00",
            "T001",
            "330101",
            "营业部",
            "0010000000000000001",
            "财政专户",
            "示例农商行",
            "402331000001",
            "SN20250601001",
            "超级网银",
            "",
            "补助拨款一期",
            "10.0.0.1",
            "AA-BB-CC-DD-EE-FF",
            "ORD-998877",
            "MCH-001",
            "示例商户甲",
        ],
        [
            "2",
            "合成客户张三",
            "6228480000000001234",
            "人民币",
            "钞",
            "0001",
            "0001",
            "活期",
            "2025-06-02",
            "14:25:00",
            "活期",
            "6228480000000001234",
            "网银转出",
            "借",
            "60000.00",
            "40000.00",
            "T002",
            "330101",
            "营业部",
            "6217000000000002345",
            "合成李四",
            "示例建行支行",
            "105331000002",
            "SN20250602002",
            "手机银行",
            "ATM-09",
            "工程款转付",
            "10.0.0.2",
            "11-22-33-44-55-66",
            "ORD-665544",
            "MCH-002",
            "示例建材店",
        ],
    ];
    for (r, row) in rows.iter().enumerate() {
        for (c, v) in row.iter().enumerate() {
            s2.write_string(1 + r as u32, c as u16, *v).unwrap();
        }
    }
    wb.save(&path).unwrap();

    let analysis = analyze_file(&path, None).unwrap();
    // 1. Sheet1 绝不能被误判为流水表，必须识别为 AccountInfo；Sheet2 选中为流水表
    assert_eq!(analysis.sheet_summaries[0].role, SheetRole::AccountInfo);
    assert_eq!(
        analysis.sheet_summaries[1].role,
        SheetRole::TransactionLedger
    );
    assert_eq!(analysis.selected_sheet, 1);
    // 2. 账号与交易卡号已拆分，无任何假冲突！
    assert!(
        analysis.conflicts.is_empty(),
        "unexpected conflicts: {:?}",
        analysis.conflicts
    );
    let card_map = analysis
        .mappings
        .iter()
        .find(|m| m.role == FieldRole::SelfCard)
        .unwrap();
    assert_eq!(card_map.header_text, "交易卡号");
    let bank_map = analysis
        .mappings
        .iter()
        .find(|m| m.role == FieldRole::CounterBank)
        .unwrap();
    assert_eq!(bank_map.header_text, "对方行名");

    // 3. 主账号自动取「借记卡主账户账号」，原「账号」与「交易卡号」自动归入关联卡号
    let plan = analysis.default_plan();
    assert_eq!(plan.owner_account, "110000000000008888");
    assert_eq!(plan.owner_name, "合成客户张三");
    assert_eq!(plan.owner_cards, "6228480000000001234");
    assert_eq!(
        analysis.extracted_meta.bank_name.as_ref().unwrap().value,
        "示例银行营业部"
    );
    assert_eq!(
        analysis.extracted_meta.id_type.as_ref().unwrap().value,
        "居民身份证"
    );
    assert_eq!(
        analysis
            .extracted_meta
            .id_number_masked
            .as_ref()
            .unwrap()
            .value,
        "3301**********1234"
    );

    // 4. 物化后行内账号虽填的是卡号（与确认的关联卡号一致），不应误触发 OWNER_MISMATCH，且扩展审计线索全部保留
    let std_wb = materialize(&analysis, &plan).unwrap();
    assert_eq!(std_wb.rows.len(), 2);
    match &std_wb.rows[1] {
        MaterializedRow::Valid(r) => {
            assert_eq!(r.direction, "付");
            assert_eq!(r.amount, "60000.00");
            assert_eq!(r.self_card, "6228480000000001234");
            assert_eq!(r.counter_bank, "示例建行支行");
            assert!(r.extra_clues.contains("卡号=6228480000000001234"));
            assert!(r.extra_clues.contains("对方行=示例建行支行"));
            assert!(r.extra_clues.contains("交易渠道=手机银行"));
            assert!(r.extra_clues.contains("扩充备注=工程款转付"));
            assert!(r.extra_clues.contains("第三方订单号=ORD-665544"));
            assert!(r.extra_clues.contains("商户名称=示例建材店"));
            assert!(r.extra_clues.contains("IP地址=10.0.0.2"));
            assert!(r.extra_clues.contains("MAC地址=11-22-33-44-55-66"));
            assert!(r.extra_clues.contains("自助设备编号=ATM-09"));
        }
        other => panic!("expected valid row with extra clues, got {other:?}"),
    }

    let _ = std::fs::remove_file(&path);
}

#[test]
fn standard_contract_fixture_is_recognized_as_standard() {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/A.xlsx");
    let analysis = analyze_file(&fixture, None).unwrap();
    assert!(analysis.is_standard_contract);
}
