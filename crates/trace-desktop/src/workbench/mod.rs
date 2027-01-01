//! P4.5 资金分析工作台独立交互原型（合成模拟数据，不替换正式主窗口、不迁库）。
//!
//! 模块拆分已按 `docs/P4-workbench.md` 预留清晰边界：
//! - `model`：合成数据、方案 C 五视图投影、共同对手矩阵、身份核实前后模拟与穿透审计记录状态机；
//! - `canvas`：高可读浅色专业审计画布栅格化、碰撞体自由拖动、独立缩放/平移、汇总边按笔展开；
//! - `ui`：Slint 浅色审计工作台壳层（顶栏、可收折左栏、可拖动/全屏分栏、右栏详情与记录、底部建议条）。

pub mod canvas;
pub mod model;
pub mod ui;

use slint::Rgb8Pixel;
use std::path::Path;

/// 极简零依赖无损 PNG 编码器（zlib stored block + CRC32 + Adler32），用于离线复现截图，不新增任何第三方依赖。
pub fn write_rgb_png(
    path: &Path,
    width: u32,
    height: u32,
    pixels: &[Rgb8Pixel],
) -> Result<(), String> {
    if pixels.len() != (width as usize) * (height as usize) {
        return Err(format!(
            "像素长度 {} 与尺寸 {}x{} 不匹配",
            pixels.len(),
            width,
            height
        ));
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }

    // PNG raw scanlines: filter byte (0) + RGB per row
    let row_len = 1 + (width as usize) * 3;
    let mut raw = Vec::with_capacity(row_len * height as usize);
    for y in 0..height as usize {
        raw.push(0u8);
        let row = &pixels[y * width as usize..(y + 1) * width as usize];
        for p in row {
            raw.push(p.r);
            raw.push(p.g);
            raw.push(p.b);
        }
    }

    // Wrap raw scanlines in valid zlib stream using uncompressed stored blocks (<= 65535 bytes each)
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut pos = 0usize;
    while pos < raw.len() {
        let remain = raw.len() - pos;
        let chunk_len = remain.min(65535);
        let is_final = if pos + chunk_len >= raw.len() {
            1u8
        } else {
            0u8
        };
        zlib.push(is_final);
        let len_u16 = chunk_len as u16;
        let nlen_u16 = !len_u16;
        zlib.extend_from_slice(&len_u16.to_le_bytes());
        zlib.extend_from_slice(&nlen_u16.to_le_bytes());
        zlib.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += chunk_len;
    }
    let adler = adler32(&raw);
    zlib.extend_from_slice(&adler.to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(2); // RGB color type
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    push_chunk(&mut png, b"IHDR", &ihdr);
    push_chunk(&mut png, b"IDAT", &zlib);
    push_chunk(&mut png, b"IEND", &[]);

    std::fs::write(path, png).map_err(|e| format!("写入 PNG 失败：{e}"))
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = 0xFFFF_FFFFu32;
    for &b in kind.iter().chain(data.iter()) {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}
