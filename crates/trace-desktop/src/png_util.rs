//! 零外部依赖的无损 RGB8 PNG 编码器（供正式主窗口 `shenqianqian` 与原型 `workbench-proto` 离屏截图复用）。

use slint::Rgb8Pixel;
use std::path::Path;

pub fn write_rgb_png(
    path: &Path,
    width: u32,
    height: u32,
    pixels: &[Rgb8Pixel],
) -> Result<(), String> {
    if pixels.len() != (width as usize) * (height as usize) {
        return Err("RGB 像素缓冲长度与宽高不匹配".into());
    }
    let mut raw = Vec::with_capacity((height as usize) * (1 + (width as usize) * 3));
    for y in 0..height as usize {
        raw.push(0u8); // filter type 0 (None)
        let row = &pixels[y * (width as usize)..(y + 1) * (width as usize)];
        for p in row {
            raw.push(p.r);
            raw.push(p.g);
            raw.push(p.b);
        }
    }
    let zlib = zlib_store(&raw);
    let mut out = Vec::with_capacity(zlib.len() + 64);
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &zlib);
    push_png_chunk(&mut out, b"IEND", &[]);

    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(path, out).map_err(|e| format!("写出 PNG 失败：{} ({e})", path.display()))
}

fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(kind, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(kind: &[u8; 4], data: &[u8]) -> u32 {
    let mut c: u32 = 0xffff_ffff;
    for &b in kind.iter().chain(data.iter()) {
        c ^= u32::from(b);
        for _ in 0..8 {
            if c & 1 != 0 {
                c = (c >> 1) ^ 0xedb8_8320;
            } else {
                c >>= 1;
            }
        }
    }
    !c
}

fn zlib_store(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + (data.len() / 65535 + 1) * 5 + 6);
    out.push(0x78);
    out.push(0x01);
    let mut offset = 0usize;
    while offset < data.len() {
        let len = (data.len() - offset).min(65535);
        let is_final = offset + len >= data.len();
        out.push(if is_final { 1 } else { 0 });
        let l16 = len as u16;
        out.extend_from_slice(&l16.to_le_bytes());
        out.extend_from_slice(&(!l16).to_le_bytes());
        out.extend_from_slice(&data[offset..offset + len]);
        offset += len;
    }
    if data.is_empty() {
        out.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
    }
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    let adler = (s2 << 16) | s1;
    out.extend_from_slice(&adler.to_be_bytes());
    out
}
