use encoding_rs::GB18030;
use rust_xlsxwriter::Workbook;
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = Path::new("fixtures/raw");
    std::fs::create_dir_all(dir)?;

    // 1. 合成多 Sheet 银行电子流水（Sheet1 开户信息 + Sheet2 前置抬头/双层表头/借贷分列/倒序/尾部合计）
    let mut wb = Workbook::new();
    let s1 = wb.add_worksheet();
    s1.set_name("开户信息")?;
    let info = [
        ("客户名称", "合成农村信用联合社A"),
        ("账号", "0062220210010000123"),
        ("卡号", "6222021001000012399"),
        ("身份证号", "330102198501011234"),
        ("开户行", "示例银行营业部"),
        ("币种", "人民币"),
        ("查询期间", "2025-06-01 至 2025-06-30"),
        ("期初余额", "0.00"),
    ];
    for (r, (k, v)) in info.iter().enumerate() {
        s1.write_string(r as u32, 0, *k)?;
        s1.write_string(r as u32, 1, *v)?;
    }

    let s2 = wb.add_worksheet();
    s2.set_name("交易明细")?;
    s2.write_string(0, 0, "示例银行账户历史交易明细（纯合成测试数据）")?;
    s2.write_string(1, 0, "打印机构：示例支行")?;
    // 第 3~4 行为双层表头
    s2.write_string(2, 0, "交易日期")?;
    s2.write_string(2, 1, "交易时间")?;
    s2.write_string(2, 2, "发生额")?;
    s2.write_string(2, 4, "交易后余额")?;
    s2.write_string(2, 5, "对方信息")?;
    s2.write_string(2, 7, "摘要")?;

    s2.write_string(3, 2, "借方")?;
    s2.write_string(3, 3, "贷方")?;
    s2.write_string(3, 5, "账号")?;
    s2.write_string(3, 6, "户名")?;

    // 倒序交易（最新在最上）
    let rows = [
        [
            "2025-06-04",
            "15:10:00",
            "100,000.00",
            "",
            "0.00",
            "0062220220020000456",
            "合成合作社B",
            "尾款",
        ],
        [
            "2025-06-03",
            "11:20:00",
            "300,000.00",
            "",
            "100,000.00",
            "C",
            "合成供应商C",
            "货款",
        ],
        [
            "2025-06-02",
            "10:05:00",
            "600,000.00",
            "",
            "400,000.00",
            "0062220220020000456",
            "合成合作社B",
            "首付款",
        ],
        [
            "2025-06-01",
            "09:00:00",
            "",
            "1,000,000.00",
            "1,000,000.00",
            "F",
            "合成财政专户F",
            "财政拨款",
        ],
    ];
    for (i, r) in rows.iter().enumerate() {
        for (c, v) in r.iter().enumerate() {
            s2.write_string(4 + i as u32, c as u16, *v)?;
        }
    }
    s2.write_string(8, 0, "合计")?;
    s2.write_string(8, 2, "1,000,000.00")?;
    s2.write_string(8, 3, "1,000,000.00")?;
    s2.write_string(9, 0, "打印时间：2025-07-01 08:30:00")?;
    wb.save(dir.join("bank_multisheet.xlsx"))?;

    // 2. 合成 GB18030 银行 CSV（前置抬头 + ="..." 19位账号 + 千分位金额 + 缺时日期行）
    let csv = "\
示例银行对公账户流水CSV（纯合成测试数据）\r\n\
本方账号,=\"0062220220020000456\",户名,合成合作社B\r\n\
交易日期,收付标志,交易金额,账户余额,对方账号,对方户名,摘要\r\n\
2025-06-02,收入,\"600,000.00\",\"600,000.00\",=\"0062220210010000123\",合成农村信用联合社A,收到首付款\r\n\
2025-06-04,收入,\"100,000.00\",\"700,000.00\",=\"0062220210010000123\",合成农村信用联合社A,收到尾款\r\n\
2025-06-05,支出,\"650,000.00\",\"50,000.00\",C,合成供应商C,转付工程款\r\n\
合计,,\"1,350,000.00\",,,,\r\n";
    let (gbk, _, _) = GB18030.encode(csv);
    std::fs::write(dir.join("bank_gbk.csv"), &*gbk)?;

    println!(
        "已生成合成原始银行样例：fixtures/raw/bank_multisheet.xlsx 与 fixtures/raw/bank_gbk.csv"
    );
    Ok(())
}
