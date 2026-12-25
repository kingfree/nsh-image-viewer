// SPDX-License-Identifier: GPL-3.0-only
//! Rasterises assets/icon.svg into assets/icon.png, assets/icon.ico, assets/icon.jpg and
//! docs/screenshots/icon-preview.png.
//!
//! Run from anywhere in the repository:
//!
//!     cargo run --release --manifest-path scripts/icon-tool/Cargo.toml
//!
//! Inputs:  assets/icon.svg (the source of truth), docs/screenshots/icon-old.png (the previous
//!          icon, shown in the preview sheet for comparison; optional).
//! Outputs: assets/icon.png (256x256 RGBA), assets/icon.ico (16..256 px), assets/icon.jpg
//!          (256x256 RGB flattened on white), docs/screenshots/icon-preview.png.

use std::fs;
use std::path::{Path, PathBuf};

/// Every frame stored in assets/icon.ico. 256 px is a PNG entry, the rest are 32-bit BMP.
const ICO_SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];

#[derive(Clone)]
struct Image {
    w: u32,
    h: u32,
    /// Straight (non-premultiplied) RGBA8.
    rgba: Vec<u8>,
}

fn render(tree: &usvg::Tree, size: u32) -> Image {
    let mut pixmap = tiny_skia::Pixmap::new(size, size).expect("pixmap");
    let sx = size as f32 / tree.size().width();
    let sy = size as f32 / tree.size().height();
    resvg::render(
        tree,
        tiny_skia::Transform::from_scale(sx, sy),
        &mut pixmap.as_mut(),
    );
    let src = pixmap.take();
    let mut rgba = vec![0u8; src.len()];
    for (s, d) in src.chunks_exact(4).zip(rgba.chunks_exact_mut(4)) {
        let a = s[3] as u32;
        if a == 0 {
            continue;
        }
        for c in 0..3 {
            d[c] = (((s[c] as u32 * 255) + a / 2) / a).min(255) as u8;
        }
        d[3] = a as u8;
    }
    Image { w: size, h: size, rgba }
}

fn encode_png(img: &Image) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, img.w, img.h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::High);
        let mut w = enc.write_header().expect("png header");
        w.write_image_data(&img.rgba).expect("png data");
    }
    out
}

fn decode_png(bytes: &[u8]) -> Result<Image, String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; reader.output_buffer_size().ok_or("png too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width, info.height);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    match info.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(&buf[..info.buffer_size()]),
        png::ColorType::Rgb => {
            for p in buf[..info.buffer_size()].chunks_exact(3) {
                rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
        }
        other => return Err(format!("unsupported PNG colour type for reference icon: {other:?}")),
    }
    Ok(Image { w, h, rgba })
}

/// One 32-bit bottom-up BMP icon entry (BITMAPINFOHEADER + BGRA pixels + 1-bpp AND mask).
fn ico_bmp(img: &Image) -> Vec<u8> {
    let w = img.w as usize;
    let h = img.h as usize;
    let xor_size = w * h * 4;
    let and_row = w.div_ceil(32) * 4;
    let and_size = and_row * h;
    let mut out = Vec::with_capacity(40 + xor_size + and_size);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&((h * 2) as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&((xor_size + and_size) as u32).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]); // ppm, clrUsed, clrImportant
    for y in (0..h).rev() {
        for x in 0..w {
            let p = &img.rgba[(y * w + x) * 4..][..4];
            out.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
    }
    for y in (0..h).rev() {
        let mut row = vec![0u8; and_row];
        for x in 0..w {
            if img.rgba[(y * w + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        out.extend_from_slice(&row);
    }
    out
}

fn encode_ico(frames: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    out.extend_from_slice(&(frames.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * frames.len() as u32;
    for (size, data) in frames {
        let dim = if *size >= 256 { 0 } else { *size as u8 };
        out.extend_from_slice(&[dim, dim, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in frames {
        out.extend_from_slice(data);
    }
    out
}

/// RGB pixels flattened onto an opaque background.
fn flatten(img: &Image, bg: [u8; 3]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((img.w * img.h * 3) as usize);
    for p in img.rgba.chunks_exact(4) {
        let a = p[3] as u32;
        for c in 0..3 {
            rgb.push((((p[c] as u32 * a) + (bg[c] as u32 * (255 - a)) + 127) / 255) as u8);
        }
    }
    rgb
}

fn encode_jpeg(img: &Image, quality: u8) -> Vec<u8> {
    let rgb = flatten(img, [0xFF, 0xFF, 0xFF]);
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, quality)
        .encode(&rgb, img.w as u16, img.h as u16, jpeg_encoder::ColorType::Rgb)
        .expect("jpeg encode");
    out
}

// ───────────────────────────── preview sheet ─────────────────────────────

const SHEET_W: u32 = 1200;
const SHEET_H: u32 = 636;
const DARK_BG: [u8; 3] = [0x1B, 0x1C, 0x22];
const LIGHT_BG: [u8; 3] = [0xF4, 0xF5, 0xF7];
const SHEET_BG: [u8; 3] = [0xE7, 0xE9, 0xEE];
const TITLE_FG: [u8; 3] = [0x22, 0x25, 0x30];
const DARK_MUTED: [u8; 3] = [0x8B, 0x91, 0xA4];
const DARK_TEXT: [u8; 3] = [0xD5, 0xD9, 0xE4];
const LIGHT_MUTED: [u8; 3] = [0x69, 0x70, 0x84];
const LIGHT_TEXT: [u8; 3] = [0x25, 0x29, 0x36];

struct Canvas {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

impl Canvas {
    fn new(w: u32, h: u32, fill: [u8; 3]) -> Self {
        let mut px = Vec::with_capacity((w * h * 3) as usize);
        for _ in 0..w * h {
            px.extend_from_slice(&fill);
        }
        Self { w, h, px }
    }

    fn set(&mut self, x: u32, y: u32, c: [u8; 3]) {
        if x < self.w && y < self.h {
            let i = ((y * self.w + x) * 3) as usize;
            self.px[i..i + 3].copy_from_slice(&c);
        }
    }

    fn rect(&mut self, x: u32, y: u32, w: u32, h: u32, c: [u8; 3]) {
        for yy in y..y + h {
            for xx in x..x + w {
                self.set(xx, yy, c);
            }
        }
    }

    fn frame(&mut self, x: u32, y: u32, w: u32, h: u32, c: [u8; 3]) {
        self.rect(x, y, w, 1, c);
        self.rect(x, y + h - 1, w, 1, c);
        self.rect(x, y, 1, h, c);
        self.rect(x + w - 1, y, 1, h, c);
    }

    /// Alpha-blend a straight-alpha RGBA image at (dx, dy).
    fn blit(&mut self, img: &Image, dx: u32, dy: u32) {
        for y in 0..img.h {
            for x in 0..img.w {
                let tx = dx + x;
                let ty = dy + y;
                if tx >= self.w || ty >= self.h {
                    continue;
                }
                let p = &img.rgba[((y * img.w + x) * 4) as usize..][..4];
                let a = p[3] as u32;
                if a == 0 {
                    continue;
                }
                let i = ((ty * self.w + tx) * 3) as usize;
                for c in 0..3 {
                    self.px[i + c] = ((p[c] as u32 * a + self.px[i + c] as u32 * (255 - a) + 127) / 255) as u8;
                }
            }
        }
    }

    /// Draw uppercase bitmap text with the built-in 5x7 font scaled by scale.
    fn text(&mut self, s: &str, x: u32, y: u32, scale: u32, c: [u8; 3]) {
        let mut cx = x;
        for ch in s.chars() {
            if let Some(rows) = glyph(ch) {
                if ch != ' ' {
                    for (ry, row) in rows.iter().enumerate() {
                        for (rx, bit) in row.bytes().enumerate() {
                            if bit == b'1' {
                                self.rect(cx + rx as u32 * scale, y + ry as u32 * scale, scale, scale, c);
                            }
                        }
                    }
                }
            }
            cx += 6 * scale;
        }
    }

    fn text_w(s: &str, scale: u32) -> u32 {
        (s.chars().count() as u32 * 6 - 1) * scale
    }

    fn save_png(&self, path: &Path) {
        let mut rgba = Vec::with_capacity((self.w * self.h * 4) as usize);
        for p in self.px.chunks_exact(3) {
            rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
        }
        let img = Image { w: self.w, h: self.h, rgba };
        fs::write(path, encode_png(&img)).expect("write preview png");
    }
}

fn glyph(ch: char) -> Option<[&'static str; 7]> {
    let g = match ch {
        '0' => ["01110", "10001", "10011", "10101", "11001", "10001", "01110"],
        '1' => ["00100", "01100", "00100", "00100", "00100", "00100", "01110"],
        '2' => ["01110", "10001", "00001", "00010", "00100", "01000", "11111"],
        '3' => ["11110", "00001", "00001", "01110", "00001", "00001", "11110"],
        '4' => ["00010", "00110", "01010", "10010", "11111", "00010", "00010"],
        '5' => ["11111", "10000", "11110", "00001", "00001", "10001", "01110"],
        '6' => ["00110", "01000", "10000", "11110", "10001", "10001", "01110"],
        '7' => ["11111", "00001", "00010", "00100", "01000", "01000", "01000"],
        '8' => ["01110", "10001", "10001", "01110", "10001", "10001", "01110"],
        '9' => ["01110", "10001", "10001", "01111", "00001", "00010", "01100"],
        'A' => ["01110", "10001", "10001", "11111", "10001", "10001", "10001"],
        'C' => ["01110", "10001", "10000", "10000", "10000", "10001", "01110"],
        'D' => ["11110", "10001", "10001", "10001", "10001", "10001", "11110"],
        'E' => ["11111", "10000", "10000", "11110", "10000", "10000", "11111"],
        'G' => ["01110", "10001", "10000", "10111", "10001", "10001", "01111"],
        'H' => ["10001", "10001", "10001", "11111", "10001", "10001", "10001"],
        'I' => ["01110", "00100", "00100", "00100", "00100", "00100", "01110"],
        'K' => ["10001", "10010", "10100", "11000", "10100", "10010", "10001"],
        'L' => ["10000", "10000", "10000", "10000", "10000", "10000", "11111"],
        'N' => ["10001", "11001", "10101", "10011", "10001", "10001", "10001"],
        'O' => ["01110", "10001", "10001", "10001", "10001", "10001", "01110"],
        'P' => ["11110", "10001", "10001", "11110", "10000", "10000", "10000"],
        'R' => ["11110", "10001", "10001", "11110", "10100", "10010", "10001"],
        'S' => ["01111", "10000", "10000", "01110", "00001", "00001", "11110"],
        'T' => ["11111", "00100", "00100", "00100", "00100", "00100", "00100"],
        'V' => ["10001", "10001", "10001", "10001", "10001", "01010", "00100"],
        'W' => ["10001", "10001", "10001", "10101", "10101", "11011", "10001"],
        'X' => ["10001", "10001", "01010", "00100", "01010", "10001", "10001"],
        'Z' => ["11111", "00001", "00010", "00100", "01000", "10000", "11111"],
        '-' => ["00000", "00000", "00000", "11111", "00000", "00000", "00000"],
        ' ' => ["00000", "00000", "00000", "00000", "00000", "00000", "00000"],
        _ => return None,
    };
    Some(g)
}

fn build_preview(tree: &usvg::Tree, icon256: &Image, old_icon: Option<&Image>) -> Canvas {
    let mut c = Canvas::new(SHEET_W, SHEET_H, SHEET_BG);
    c.text("ICON PREVIEW  -  NEW VS OLD", 25, 24, 2, TITLE_FG);

    let panel_w = 564;
    let hero_y = 64;
    let hero_h = 336;

    // Hero row: 256 px new icon beside the old one, on dark and light panels.
    for (px, bg, border, muted, fg, tag) in [
        (24u32, DARK_BG, [0x30, 0x32, 0x3C], DARK_MUTED, DARK_TEXT, "DARK"),
        (612, LIGHT_BG, [0xD6, 0xD9, 0xE1], LIGHT_MUTED, LIGHT_TEXT, "LIGHT"),
    ] {
        c.rect(px, hero_y, panel_w, hero_h, bg);
        c.frame(px, hero_y, panel_w, hero_h, border);
        c.text(tag, px + 16, hero_y + 14, 1, muted);
        c.text("NEW", px + 20, hero_y + 36, 1, fg);
        c.blit(icon256, px + 16, hero_y + 54);
        if let Some(old) = old_icon {
            c.text("OLD", px + 288, hero_y + 36, 1, fg);
            c.blit(old, px + 284, hero_y + 54);
        }
    }

    // Size rows: 128 / 64 / 48 / 32 / 16 px at actual size on dark and on light.
    let row_y = 416;
    let row_h = 196;
    let baseline = row_y + 162;
    let slots = [(28u32, 128u32), (172, 64), (252, 48), (318, 32), (368, 16)];
    for (px, bg, border, muted, fg, tag) in [
        (24u32, DARK_BG, [0x30, 0x32, 0x3C], DARK_MUTED, DARK_TEXT, "DARK  SIZES"),
        (612, LIGHT_BG, [0xD6, 0xD9, 0xE1], LIGHT_MUTED, LIGHT_TEXT, "LIGHT  SIZES"),
    ] {
        c.rect(px, row_y, panel_w, row_h, bg);
        c.frame(px, row_y, panel_w, row_h, border);
        c.text(tag, px + 16, row_y + 14, 1, muted);
        for (slot_x, size) in slots {
            let img = render(tree, size);
            let x = px + slot_x + (size - img.w) / 2;
            let y = baseline - img.h;
            c.blit(&img, x, y);
            let label = size.to_string();
            let lw = Canvas::text_w(&label, 1);
            c.text(&label, x + (img.w.saturating_sub(lw)) / 2, baseline + 12, 1, fg);
        }
    }
    c
}

fn main() {
    let root: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repository root");
    let svg_path = root.join("assets").join("icon.svg");
    let svg = fs::read_to_string(&svg_path).expect("read assets/icon.svg");
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).expect("parse assets/icon.svg");
    if (tree.size().width(), tree.size().height()) != (512.0, 512.0) {
        panic!("assets/icon.svg must be a 512x512 viewBox");
    }

    // 256 px master.
    let icon256 = render(&tree, 256);
    let png = encode_png(&icon256);
    fs::write(root.join("assets").join("icon.png"), &png).expect("write icon.png");
    println!("assets/icon.png   256x256  {:>6} bytes", png.len());

    // Multi-size ICO: 32-bit BMP entries below 256 px, PNG entry for 256 px (same bytes as icon.png).
    let mut frames: Vec<(u32, Vec<u8>)> = Vec::new();
    for size in ICO_SIZES {
        let data = if size >= 256 {
            png.clone()
        } else {
            ico_bmp(&render(&tree, size))
        };
        frames.push((size, data));
    }
    let ico = encode_ico(&frames);
    fs::write(root.join("assets").join("icon.ico"), &ico).expect("write icon.ico");
    let frame_list: Vec<String> = ICO_SIZES.iter().map(|s| s.to_string()).collect();
    println!(
        "assets/icon.ico   {} frames [{}]  {:>6} bytes",
        ICO_SIZES.len(),
        frame_list.join(","),
        ico.len()
    );

    // JPEG copy (opaque, flattened on white).
    let jpg = encode_jpeg(&icon256, 92);
    fs::write(root.join("assets").join("icon.jpg"), &jpg).expect("write icon.jpg");
    println!("assets/icon.jpg   256x256  {:>6} bytes", jpg.len());

    // Preview sheet: rendered icons at every displayed size plus the old reference copy.
    let old_path = root.join("docs").join("screenshots").join("icon-old.png");
    let old_icon = match fs::read(&old_path) {
        Ok(bytes) => Some(decode_png(&bytes).expect("decode docs/screenshots/icon-old.png")),
        Err(_) => {
            eprintln!("note: {} not found; preview sheet will omit the old icon", old_path.display());
            None
        }
    };
    let preview = build_preview(&tree, &icon256, old_icon.as_ref());
    let preview_path = root.join("docs").join("screenshots").join("icon-preview.png");
    // Verification screenshots are not tracked; make sure the local preview folder exists.
    let _ = std::fs::create_dir_all(preview_path.parent().expect("preview path has a parent"));
    preview.save_png(&preview_path);
    println!(
        "docs/screenshots/icon-preview.png  {}x{}  {} bytes",
        preview.w,
        preview.h,
        fs::metadata(&preview_path).unwrap().len()
    );
}
