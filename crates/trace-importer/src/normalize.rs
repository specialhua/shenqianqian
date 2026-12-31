//! 逐行值解析与归一：
//! - 严禁补零猜测数值型长账号或科学计数法账号；
//! - 严格保留日期与时分秒精度，缺时行绝不补 00:00:00；
//! - 金额采用纯十进制整数运算到分（支持元与万元），杜绝浮点误差。

use crate::reader::CellVal;
use crate::schema::AmountUnit;
use chrono::{Duration, NaiveDate, NaiveTime};

/// 识别文本形式的科学计数法（如 "6.22202E+18"、"1.23e15"）。
pub fn is_scientific_notation(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() {
        return false;
    }
    let Some(pos) = s.find(['e', 'E']) else {
        return false;
    };
    let (mantissa, exp) = (&s[..pos], &s[pos + 1..]);
    let mantissa = mantissa.strip_prefix(['+', '-']).unwrap_or(mantissa);
    let exp = exp.strip_prefix(['+', '-']).unwrap_or(exp);
    if mantissa.is_empty() || exp.is_empty() || !exp.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut parts = mantissa.split('.');
    let Some(int_part) = parts.next() else {
        return false;
    };
    let frac_part = parts.next();
    if parts.next().is_some() {
        return false;
    }
    let int_ok = !int_part.is_empty() && int_part.bytes().all(|b| b.is_ascii_digit());
    let frac_ok = frac_part.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()));
    int_ok && frac_ok
}

fn excel_serial_to_date_time(serial: f64) -> Option<(NaiveDate, Option<NaiveTime>)> {
    if !serial.is_finite() || serial < 1.0 || serial > 2958465.0 {
        return None;
    }
    let base = NaiveDate::from_ymd_opt(1899, 12, 30)?;
    let days = serial.floor() as i64;
    let frac = serial - serial.floor();
    let date = base.checked_add_signed(Duration::days(days))?;
    // 若小数部分为 0，则视为纯日期，严禁伪造 00:00:00
    if frac.abs() <= 1e-9 {
        return Some((date, None));
    }
    let secs = (frac * 86400.0).round() as u32;
    if secs >= 86400 {
        let next_day = date.checked_add_signed(Duration::days(1))?;
        return Some((next_day, NaiveTime::from_hms_opt(0, 0, 0)));
    }
    let time = NaiveTime::from_num_seconds_from_midnight_opt(secs, 0)?;
    Some((date, Some(time)))
}

fn excel_serial_to_time_only(serial: f64) -> Option<NaiveTime> {
    if !serial.is_finite() || !(0.0..1.0).contains(&serial) {
        return None;
    }
    let secs = (serial * 86400.0).round() as u32;
    if secs >= 86400 {
        return NaiveTime::from_hms_opt(23, 59, 59);
    }
    NaiveTime::from_num_seconds_from_midnight_opt(secs, 0)
}

pub fn parse_date_only(raw: &str) -> Option<NaiveDate> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return Some(d);
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y/%m/%d") {
        return Some(d);
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y.%m.%d") {
        return Some(d);
    }
    if s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(d) = NaiveDate::parse_from_str(s, "%Y%m%d") {
            return Some(d);
        }
    }
    if s.contains('年') && s.contains('月') {
        let cleaned = s.replace('年', "-").replace('月', "-").replace('日', "");
        if let Ok(d) = NaiveDate::parse_from_str(cleaned.trim(), "%Y-%m-%d") {
            return Some(d);
        }
    }
    None
}

pub fn parse_time_only(raw: &str) -> Option<NaiveTime> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // 去掉毫秒部分（如 10:20:30.123）
    let core = s.split('.').next().unwrap_or(s).trim();
    if let Ok(t) = NaiveTime::parse_from_str(core, "%H:%M:%S") {
        return Some(t);
    }
    if let Ok(t) = NaiveTime::parse_from_str(core, "%H:%M") {
        return Some(t);
    }
    if core.len() == 6 && core.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(t) = NaiveTime::parse_from_str(core, "%H%M%S") {
            return Some(t);
        }
    }
    None
}

pub fn parse_date_time_text(raw: &str) -> Option<(NaiveDate, Option<NaiveTime>)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(d) = parse_date_only(s) {
        return Some((d, None));
    }
    // 14 位紧凑时间戳 YYYYMMDDHHMMSS
    if s.len() == 14 && s.bytes().all(|b| b.is_ascii_digit()) {
        let d = parse_date_only(&s[..8])?;
        let t = parse_time_only(&s[8..14])?;
        return Some((d, Some(t)));
    }
    // 日期 + 空格/T + 时间
    let split = s.find(' ').or_else(|| s.find('T')).or_else(|| s.find('t'));
    if let Some(pos) = split {
        let (d_part, t_part) = (&s[..pos], s[pos + 1..].trim());
        if let Some(d) = parse_date_only(d_part.trim()) {
            if t_part.is_empty() {
                return Some((d, None));
            }
            if let Some(t) = parse_time_only(t_part) {
                return Some((d, Some(t)));
            }
        }
    }
    // 兼容无空格拼接 "2025-06-0110:00:00"
    if s.is_ascii() && s.len() >= 18 {
        if let Some(d) = parse_date_only(&s[..10]) {
            if let Some(t) = parse_time_only(&s[10..]) {
                return Some((d, Some(t)));
            }
        }
    }
    None
}

pub fn parse_date_time_cell(
    date_cell: Option<&CellVal>,
    time_cell: Option<&CellVal>,
) -> Result<(NaiveDate, Option<NaiveTime>), (&'static str, String)> {
    let (date, mut time) = match date_cell {
        None | Some(CellVal::Empty) => {
            return Err(("INVALID_DATE", "交易日期为空".into()));
        }
        Some(CellVal::DateTimeSerial(v)) => {
            excel_serial_to_date_time(*v).ok_or(("INVALID_DATE", "Excel 日期序列号无效".into()))?
        }
        Some(CellVal::DateTimeIso(s)) | Some(CellVal::Text(s)) => parse_date_time_text(s)
            .ok_or(("INVALID_DATE", format!("无法识别的交易日期格式：{s}")))?,
        Some(CellVal::Int(n)) => {
            let s = n.to_string();
            parse_date_time_text(&s).ok_or(("INVALID_DATE", format!("无法识别的整数日期：{s}")))?
        }
        Some(CellVal::Float(f)) => {
            if f.fract() == 0.0 && (*f >= 19000101.0 && *f <= 29991231.0) {
                let s = format!("{:.0}", f);
                parse_date_time_text(&s)
                    .ok_or(("INVALID_DATE", format!("无法识别的日期值：{s}")))?
            } else {
                excel_serial_to_date_time(*f)
                    .ok_or(("INVALID_DATE", format!("无法识别的日期数值：{f}")))?
            }
        }
        _ => return Err(("INVALID_DATE", "日期单元格类型无效".into())),
    };

    if time.is_none() {
        match time_cell {
            None | Some(CellVal::Empty) => {}
            Some(CellVal::DateTimeSerial(v)) => {
                let frac = v - v.floor();
                time = excel_serial_to_time_only(frac);
                if time.is_none() && *v != 0.0 {
                    return Err(("INVALID_TIME", "Excel 时间序列号无效".into()));
                }
            }
            Some(CellVal::Float(f)) => {
                if (0.0..1.0).contains(f) {
                    time = excel_serial_to_time_only(*f);
                } else {
                    return Err(("INVALID_TIME", format!("无法识别的时间数值：{f}")));
                }
            }
            Some(CellVal::Int(n)) => {
                let s = format!("{n:06}");
                time = Some(
                    parse_time_only(&s)
                        .ok_or(("INVALID_TIME", format!("无法识别的整数时间：{n}")))?,
                );
            }
            Some(CellVal::Text(s)) | Some(CellVal::DateTimeIso(s)) => {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    if let Some(t) = parse_time_only(trimmed) {
                        time = Some(t);
                    } else if let Some((_, Some(t))) = parse_date_time_text(trimmed) {
                        time = Some(t);
                    } else {
                        return Err(("INVALID_TIME", format!("无法识别的交易时间：{trimmed}")));
                    }
                }
            }
            _ => return Err(("INVALID_TIME", "时间单元格类型无效".into())),
        }
    }

    Ok((date, time))
}

pub fn looks_like_date_value(v: &CellVal) -> bool {
    match v {
        CellVal::DateTimeSerial(f) => *f >= 20000.0 && *f <= 100000.0,
        CellVal::DateTimeIso(s) | CellVal::Text(s) => parse_date_time_text(s).is_some(),
        CellVal::Int(n) => {
            (*n >= 19900101 && *n <= 20991231) || (*n >= 19900101000000 && *n <= 20991231235959)
        }
        _ => false,
    }
}

pub fn looks_like_pure_time_value(v: &CellVal) -> bool {
    match v {
        CellVal::Text(s) => parse_date_only(s).is_none() && parse_time_only(s).is_some(),
        CellVal::Float(f) | CellVal::DateTimeSerial(f) => *f >= 0.0 && *f < 1.0,
        _ => false,
    }
}

pub fn looks_like_amount_value(v: &CellVal) -> bool {
    match v {
        CellVal::Int(_) | CellVal::Float(_) => true,
        CellVal::Text(s) => parse_decimal_cents_text(s, AmountUnit::Yuan).is_ok(),
        _ => false,
    }
}

/// 纯十进制文本金额转分（i64），支持千分位逗号、货币前缀与元/万元单位；拒绝科学计数法。
pub fn parse_decimal_cents_text(
    raw: &str,
    unit: AmountUnit,
) -> Result<i64, (&'static str, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(("EMPTY_AMOUNT", "金额为空".into()));
    }
    if is_scientific_notation(trimmed) {
        return Err((
            "SCIENTIFIC_NOTATION",
            "金额为科学计数法文本，疑似精度已丢失".into(),
        ));
    }
    let upper = trimmed.to_ascii_uppercase();
    for foreign in [
        "USD", "HKD", "EUR", "GBP", "JPY", "AUD", "CAD", "CHF", "SGD", "美元", "港币", "港元",
        "欧元", "英镑", "日元", "$", "€", "£",
    ] {
        if upper.contains(foreign) {
            return Err((
                "UNSUPPORTED_CURRENCY",
                format!("金额含非人民币币种标识（{foreign}），首版仅支持 CNY：{trimmed}"),
            ));
        }
    }
    match unit {
        AmountUnit::Yuan if trimmed.contains('万') => {
            return Err((
                "AMOUNT_UNIT_MISMATCH",
                format!("单元格含「万」单位，与当前「元」口径不一致：{trimmed}"),
            ));
        }
        AmountUnit::TenThousandYuan if trimmed.contains('元') && !trimmed.contains("万元") => {
            return Err((
                "AMOUNT_UNIT_MISMATCH",
                format!("单元格含「元」单位，与当前「万元」口径不一致：{trimmed}"),
            ));
        }
        _ => {}
    }
    let cleaned = trimmed
        .replace([',', '，', ' ', '\t', '\u{3000}'], "")
        .replace("RMB", "")
        .replace("CNY", "")
        .replace("万元", "")
        .replace(['¥', '￥', '元', '万'], "");
    if cleaned.is_empty() || cleaned == "-" || cleaned == "--" {
        return Err(("EMPTY_AMOUNT", "金额为空或占位符".into()));
    }
    let (neg, body) = if let Some(rest) = cleaned.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = cleaned.strip_prefix('+') {
        (false, rest)
    } else {
        (false, cleaned.as_str())
    };
    if body.is_empty() {
        return Err(("INVALID_AMOUNT", format!("金额格式无效：{trimmed}")));
    }

    let mut parts = body.split('.');
    let int_part = parts.next().unwrap_or("");
    let frac_part = parts.next().unwrap_or("");
    if parts.next().is_some()
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
        || (int_part.is_empty() && frac_part.is_empty())
    {
        return Err(("INVALID_AMOUNT", format!("金额格式无效：{trimmed}")));
    }

    let target_frac_digits = match unit {
        AmountUnit::Yuan => 2usize,
        AmountUnit::TenThousandYuan => 6usize,
    };

    // 检查小数位是否超出到分精度（超出部分非零则明确拒绝，严禁静默四舍五入）
    if frac_part.len() > target_frac_digits
        && frac_part[target_frac_digits..].bytes().any(|b| b != b'0')
    {
        return Err((
            "SUB_CENT_PRECISION",
            format!("金额小数精度超过分（禁止四舍五入）：{trimmed}"),
        ));
    }

    let scale: i128 = match unit {
        AmountUnit::Yuan => 100,
        AmountUnit::TenThousandYuan => 1_000_000,
    };
    let int_val: i128 = if int_part.is_empty() {
        0
    } else {
        int_part
            .parse::<i128>()
            .map_err(|_| ("INVALID_AMOUNT", format!("金额数值过大：{trimmed}")))?
    };

    let mut frac_padded = String::with_capacity(target_frac_digits);
    let take_len = frac_part.len().min(target_frac_digits);
    frac_padded.push_str(&frac_part[..take_len]);
    for _ in take_len..target_frac_digits {
        frac_padded.push('0');
    }
    let frac_val: i128 = frac_padded
        .parse::<i128>()
        .map_err(|_| ("INVALID_AMOUNT", format!("金额小数部分无效：{trimmed}")))?;

    let total = int_val
        .checked_mul(scale)
        .and_then(|v| v.checked_add(frac_val))
        .ok_or(("INVALID_AMOUNT", format!("金额溢出：{trimmed}")))?;
    let signed = if neg { -total } else { total };
    i64::try_from(signed).map_err(|_| ("INVALID_AMOUNT", format!("金额超出 i64 范围：{trimmed}")))
}

pub fn parse_amount_cell(
    cell: Option<&CellVal>,
    unit: AmountUnit,
) -> Result<Option<i64>, (&'static str, String)> {
    match cell {
        None | Some(CellVal::Empty) => Ok(None),
        Some(CellVal::Text(s)) => {
            let t = s.trim();
            if t.is_empty() || t == "-" || t == "--" {
                return Ok(None);
            }
            parse_decimal_cents_text(t, unit).map(Some)
        }
        Some(CellVal::Int(n)) => {
            let scale: i128 = match unit {
                AmountUnit::Yuan => 100,
                AmountUnit::TenThousandYuan => 1_000_000,
            };
            let v = i128::from(*n)
                .checked_mul(scale)
                .and_then(|x| i64::try_from(x).ok())
                .ok_or(("INVALID_AMOUNT", format!("金额溢出：{n}")))?;
            Ok(Some(v))
        }
        Some(CellVal::Float(f)) => {
            if !f.is_finite() || f.abs() >= 1e13 {
                return Err(("INVALID_AMOUNT", format!("浮点金额无效或过大：{f}")));
            }
            let exact_str = f.to_string();
            if !is_scientific_notation(&exact_str) {
                // 使用 Rust Ryū 最短精确十进制表示直接校验，杜绝 format!("{:.2}") 静默四舍五入吞掉超分精度
                return parse_decimal_cents_text(&exact_str, unit).map(Some);
            }
            let scale_f = match unit {
                AmountUnit::Yuan => 100.0_f64,
                AmountUnit::TenThousandYuan => 1_000_000.0_f64,
            };
            let scaled = *f * scale_f;
            let rounded = scaled.round();
            if (scaled - rounded).abs() > 1e-6 {
                return Err((
                    "SUB_CENT_PRECISION",
                    format!("浮点金额小数精度超过分（禁止四舍五入）：{f}"),
                ));
            }
            if rounded < (i64::MIN as f64) || rounded > (i64::MAX as f64) {
                return Err(("INVALID_AMOUNT", format!("金额超出 i64 范围：{f}")));
            }
            Ok(Some(rounded as i64))
        }
        _ => Err(("INVALID_AMOUNT", "金额单元格类型无效".into())),
    }
}

/// 账号读取：保留文本前导零与 19 位长卡号；数值型单元格与科学计数法一律报错，严禁补零猜值。
pub fn parse_account_cell(cell: Option<&CellVal>) -> Result<String, (&'static str, String)> {
    match cell {
        None | Some(CellVal::Empty) => Ok(String::new()),
        Some(CellVal::Text(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed == "-" || trimmed == "--" {
                return Ok(String::new());
            }
            if is_scientific_notation(trimmed) {
                return Err((
                    "SCIENTIFIC_NOTATION",
                    "账号为文本科学计数法，疑似精度已丢失，禁止猜测还原".into(),
                ));
            }
            Ok(trimmed.to_owned())
        }
        Some(CellVal::Int(_) | CellVal::Float(_)) => Err((
            "NUMERIC_LONG_ACCOUNT",
            "账号为数值单元格而非文本，长卡号可能丢失前导零或末位精度，禁止补零猜值".into(),
        )),
        _ => Err(("ACCOUNT_TYPE_ERROR", "账号单元格必须存为文本".into())),
    }
}

pub fn format_cents_plain(cents: i64) -> String {
    let neg = cents < 0;
    let abs = i128::from(cents).abs();
    let yuan = abs / 100;
    let fen = abs % 100;
    if neg {
        format!("-{yuan}.{fen:02}")
    } else {
        format!("{yuan}.{fen:02}")
    }
}
