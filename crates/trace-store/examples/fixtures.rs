use rust_xlsxwriter::{Color, Format, Workbook};
use trace_store::import::{HEAD, META};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let h = Format::new()
        .set_bold()
        .set_background_color(Color::RGB(0x18465c))
        .set_font_color(Color::White);
    let rows = [
        (
            "A",
            vec![
                (1, "收", 100, 100, "F"),
                (2, "付", 60, 40, "B"),
                (3, "付", 30, 10, "C"),
                (4, "付", 10, 0, "B"),
            ],
        ),
        (
            "B",
            vec![
                (2, "收", 60, 60, "A"),
                (4, "收", 10, 70, "A"),
                (5, "付", 65, 5, "C"),
            ],
        ),
        (
            "double",
            vec![(1, "付", 10, 10, "Q"), (1, "付", 10, 0, "Q")],
        ),
        ("bad", vec![(1, "收", 100, 99, "F")]),
        ("template", vec![]),
    ];
    for (key, rs) in rows {
        let mut w = Workbook::new();
        let s = w.add_worksheet();
        s.set_name("来源")?;
        s.set_column_width(0, 21)?.set_column_width(1, 44)?;
        let meta = [
            "1",
            key,
            "合成样例",
            "CNY",
            "元",
            "银行表格",
            "SYN",
            "",
            "1",
            "2025-06-01",
            "2025-06-30",
            if key == "double" { "200000" } else { "0" },
            "仅演示",
        ];
        for (i, k) in META.iter().enumerate() {
            s.write_string_with_format(i as u32, 0, *k, &h)?;
            if key != "template" || matches!(i, 0 | 3 | 4) {
                s.write_string(i as u32, 1, meta[i])?;
            }
        }
        let s = w.add_worksheet();
        s.set_name("流水")?;
        s.set_freeze_panes(1, 2)?;
        for (i, k) in HEAD.iter().enumerate() {
            s.set_column_width(i as u16, 17)?
                .write_string_with_format(0, i as u16, *k, &h)?;
        }
        for (i, (d, dir, v, bal, other)) in rs.iter().enumerate() {
            let cells = [
                format!("2025-06-{d:02}"),
                "10:00:00".into(),
                dir.to_string(),
                (v * 10000).to_string(),
                (bal * 10000).to_string(),
                other.to_string(),
                "".into(),
                "".into(),
                "虚构".into(),
                "原表".into(),
                (i + 2).to_string(),
                "".into(),
                "".into(),
                "已核".into(),
            ];
            for (j, x) in cells.iter().enumerate() {
                s.write_string(i as u32 + 1, j as u16, x)?;
            }
        }
        w.save(format!("fixtures/{key}.xlsx"))?;
    }
    Ok(())
}
