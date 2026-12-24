// SPDX-License-Identifier: GPL-3.0-only
//! Pixel inspector service: RGBA8 pixel sources, region extraction and
//! hover/region readout formatting.
//!
//! adapted from upstream src/pixel_inspector.rs and
//! src/app/pixel_inspector_ui.rs (nsh-image-viewer: egui-free service built on
//! `siv_core::pixel_inspector`; hover/region formatting kept identical to the
//! upstream OSD text plus hex/decimal/normalized helpers).

use std::sync::Arc;

use siv_core::geom::{Pos2, Rect};
use siv_core::pixel_inspector;

/// One RGBA8 pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Pixel {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Pixel {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn from_rgba(rgba: [u8; 4]) -> Self {
        Self {
            r: rgba[0],
            g: rgba[1],
            b: rgba[2],
            a: rgba[3],
        }
    }

    pub const fn to_rgba(self) -> [u8; 4] {
        [self.r, self.g, self.b, self.a]
    }

    /// `#RRGGBBAA` (uppercase, alpha included).
    pub fn hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
    }

    /// `#RRGGBB` (uppercase, alpha dropped).
    pub fn hex_rgb(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// `RR GG BB AA` — the upstream hover OSD byte layout.
    pub fn bytes_hex(self) -> String {
        format!("{:02X} {:02X} {:02X} {:02X}", self.r, self.g, self.b, self.a)
    }

    /// `r, g, b, a` as decimal 0–255 values.
    pub fn decimal(self) -> String {
        format!("{}, {}, {}, {}", self.r, self.g, self.b, self.a)
    }

    /// `r, g, b, a` normalized to 0.0–1.0 (four decimals).
    pub fn normalized(self) -> String {
        format!(
            "{:.4}, {:.4}, {:.4}, {:.4}",
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0
        )
    }
}

/// Error constructing a pixel source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PixelError {
    /// Width × height × 4 overflows `usize`.
    TooLarge { width: u32, height: u32 },
    /// The buffer length does not equal `width * height * 4`.
    BadBufferLength { expected: usize, actual: usize },
}

impl std::fmt::Display for PixelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PixelError::TooLarge { width, height } => {
                write!(f, "pixel buffer {width}×{height} is too large")
            }
            PixelError::BadBufferLength { expected, actual } => {
                write!(f, "expected {expected} RGBA bytes, got {actual}")
            }
        }
    }
}

impl std::error::Error for PixelError {}

/// A rectangular grid of RGBA8 pixels extracted from a source.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegionGrid {
    /// Top-left image coordinate of the grid (0 for a synthetic/empty grid).
    pub x0: u32,
    pub y0: u32,
    pub width: u32,
    pub height: u32,
    /// Row-major RGBA8 pixels; `pixels.len() == width * height` when non-empty.
    pub pixels: Vec<[u8; 4]>,
}

impl RegionGrid {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0 || self.pixels.is_empty()
    }

    pub fn pixel_count(&self) -> usize {
        self.pixels.len()
    }

    /// Pixel at grid column/row (not image coordinates).
    pub fn get(&self, col: u32, row: u32) -> Option<Pixel> {
        if col >= self.width || row >= self.height {
            return None;
        }
        self.pixels
            .get((row * self.width + col) as usize)
            .map(|&rgba| Pixel::from_rgba(rgba))
    }

    /// Iterate rows as `&[[u8; 4]]` slices.
    pub fn rows(&self) -> impl Iterator<Item = &[[u8; 4]]> {
        // Width 0 means an empty grid; avoid chunks(0), which panics.
        let w = (self.width as usize).max(1);
        self.pixels.chunks(w)
    }

    /// One line per row of `RRGGBBAA` (alpha first? no: RGBA byte order)
    /// tokens separated by single spaces.
    pub fn to_hex_lines(&self) -> String {
        let w = self.width as usize;
        if w == 0 || self.pixels.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        for (i, row) in self.pixels.chunks(w).enumerate() {
            if i > 0 {
                out.push('\n');
            }
            for (j, px) in row.iter().enumerate() {
                if j > 0 {
                    out.push(' ');
                }
                out.push_str(&format!(
                    "{:02X}{:02X}{:02X}{:02X}",
                    px[0], px[1], px[2], px[3]
                ));
            }
        }
        out
    }
}

/// Read-only pixel access handed to the pixel inspector.
///
/// Implementations must be `Send + Sync`: the UI may call `sample` on the
/// engine thread while `extract_region` runs on a worker thread.
pub trait PixelSource: Send + Sync {
    /// `(width, height)` in pixels.
    fn dimensions(&self) -> (u32, u32);

    /// Sample one pixel; `None` when out of bounds or unavailable.
    fn sample(&self, x: u32, y: u32) -> Option<Pixel>;

    /// Extract the half-open region `[x0, x1) × [y0, y1)` (image coordinates).
    /// Out-of-bounds coordinates are zero-filled; an empty/inverted rect
    /// yields an empty grid.
    fn extract_region(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> RegionGrid;
}

impl<T: PixelSource + ?Sized> PixelSource for Arc<T> {
    fn dimensions(&self) -> (u32, u32) {
        (**self).dimensions()
    }
    fn sample(&self, x: u32, y: u32) -> Option<Pixel> {
        (**self).sample(x, y)
    }
    fn extract_region(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> RegionGrid {
        (**self).extract_region(x0, y0, x1, y1)
    }
}

/// Shared, type-erased pixel source (`Arc<dyn PixelSource>`).
pub type SharedPixelSource = Arc<dyn PixelSource>;

/// Owned RGBA8 image buffer implementing [`PixelSource`].
///
/// nsh-image-viewer note: `siv_core::pixel_inspector::PixelDataSource` and its
/// `sample_hover_pixel` / `extract_region` functions are `pub(crate)`, so the
/// sampling and region extraction below carry the same logic locally
/// (adapted from upstream src/pixel_inspector.rs); only the screen/image
/// coordinate mapping is delegated to siv-core.
#[derive(Debug, Clone)]
pub struct RgbaImageSource {
    width: u32,
    height: u32,
    pixels: Arc<Vec<u8>>,
}

impl RgbaImageSource {
    /// Build from a shared RGBA8 buffer. Validates `len == width * height * 4`.
    pub fn new(width: u32, height: u32, pixels: Arc<Vec<u8>>) -> Result<Self, PixelError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(PixelError::TooLarge { width, height })?;
        if pixels.len() != expected {
            return Err(PixelError::BadBufferLength {
                expected,
                actual: pixels.len(),
            });
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Build from an owned RGBA8 buffer (e.g. a decoded image).
    pub fn from_vec(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, PixelError> {
        Self::new(width, height, Arc::new(pixels))
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub fn shared_pixels(&self) -> Arc<Vec<u8>> {
        Arc::clone(&self.pixels)
    }

    /// Wrap as a shared trait object.
    pub fn into_shared(self) -> SharedPixelSource {
        Arc::new(self)
    }
}

impl PixelSource for RgbaImageSource {
    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    // nsh-image-viewer: same logic as upstream sample_hover_pixel(Static) —
    // bounds check, then 4 bytes at (y * width + x) * 4.
    fn sample(&self, x: u32, y: u32) -> Option<Pixel> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y as usize * self.width as usize + x as usize) * 4;
        let pixels = &self.pixels;
        if idx + 3 < pixels.len() {
            Some(Pixel::new(
                pixels[idx],
                pixels[idx + 1],
                pixels[idx + 2],
                pixels[idx + 3],
            ))
        } else {
            None
        }
    }

    // nsh-image-viewer: same logic as upstream extract_region(Static) —
    // half-open rect, out-of-bounds pixels stay zero-filled, empty/inverted
    // rects yield an empty grid.
    fn extract_region(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> RegionGrid {
        if x1 <= x0 || y1 <= y0 {
            return RegionGrid::empty();
        }
        let w = (x1 - x0) as usize;
        let h = (y1 - y0) as usize;
        let mut out_pixels = vec![[0u8, 0, 0, 0]; w * h];
        let pixels = &self.pixels;
        for y in y0..y1 {
            if y >= self.height {
                continue;
            }
            let dest_row = (y - y0) as usize;
            for x in x0..x1 {
                if x >= self.width {
                    continue;
                }
                let dest_col = (x - x0) as usize;
                let idx = (y as usize * self.width as usize + x as usize) * 4;
                if idx + 3 < pixels.len() {
                    out_pixels[dest_row * w + dest_col] = [
                        pixels[idx],
                        pixels[idx + 1],
                        pixels[idx + 2],
                        pixels[idx + 3],
                    ];
                }
            }
        }
        RegionGrid {
            x0,
            y0,
            width: w as u32,
            height: h as u32,
            pixels: out_pixels,
        }
    }
}

/// Validate an inclusive pixel selection `(x0, y0)–(x1, y1)` (either corner
/// order, as produced by a drag) and normalize it to a half-open rect.
///
/// adapted from upstream src/pixel_inspector.rs `validate_pixel_region`
/// (siv-core keeps that helper crate-private, so the egui-free service carries
/// the same logic for the UI dialog).
pub fn validate_region(
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    max_dim: u32,
) -> Result<RegionRect, RegionError> {
    if x0 == x1 && y0 == y1 {
        return Err(RegionError::Empty);
    }
    let x_min = x0.min(x1);
    let x_max = x0.max(x1);
    let y_min = y0.min(y1);
    let y_max = y0.max(y1);
    let w = x_max - x_min + 1;
    let h = y_max - y_min + 1;
    if w > max_dim || h > max_dim {
        return Err(RegionError::TooLarge { w, h });
    }
    Ok(RegionRect {
        x0: x_min,
        y0: y_min,
        x1: x_max + 1,
        y1: y_max + 1,
    })
}

/// Half-open region rect (`x1`/`y1` exclusive), image pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionRect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl RegionRect {
    pub fn width(&self) -> u32 {
        self.x1.saturating_sub(self.x0)
    }

    pub fn height(&self) -> u32 {
        self.y1.saturating_sub(self.y0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionError {
    Empty,
    TooLarge { w: u32, h: u32 },
}

impl std::fmt::Display for RegionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RegionError::Empty => write!(f, "pixel region is empty"),
            RegionError::TooLarge { w, h } => {
                write!(f, "pixel region {w}×{h} exceeds the maximum size")
            }
        }
    }
}

impl std::error::Error for RegionError {}

/// Canvas screen position → original image pixel coordinate (top-left origin).
/// Thin re-export of `siv_core::pixel_inspector::screen_to_image_coord`.
pub fn screen_to_image(
    screen_pos: Pos2,
    display_rect: Rect,
    rotation_steps: i32,
    img_w: u32,
    img_h: u32,
) -> Option<(u32, u32)> {
    pixel_inspector::screen_to_image_coord(screen_pos, display_rect, rotation_steps, img_w, img_h)
}

/// Original image pixel coordinate → canvas screen position.
/// Thin re-export of `siv_core::pixel_inspector::image_to_screen_coord`.
pub fn image_to_screen(
    img_pos: (u32, u32),
    display_rect: Rect,
    rotation_steps: i32,
    img_w: u32,
    img_h: u32,
) -> Pos2 {
    pixel_inspector::image_to_screen_coord(img_pos, display_rect, rotation_steps, img_w, img_h)
}

/// Hover readout: coordinates plus optional sampled pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelReadout {
    pub x: u32,
    pub y: u32,
    pub pixel: Option<Pixel>,
}

impl PixelReadout {
    /// Upstream-compatible two-line OSD tooltip:
    ///
    /// ```text
    /// X: 12    Y: 34
    /// RGBA: FF 80 00 FF
    /// ```
    ///
    /// Missing pixels render as `RGBA: …` exactly like upstream.
    pub fn hover_text(&self) -> String {
        let rgba = match self.pixel {
            Some(p) => p.bytes_hex(),
            None => "…".to_string(),
        };
        format!("X: {:<5} Y: {:<5}\nRGBA: {}", self.x, self.y, rgba)
    }

    /// Single-line detail text with hex, decimal and normalized forms:
    /// `X: 12, Y: 34 — #FF8000FF (255, 128, 0, 255) — normalized (1.0000, 0.5020, 0.0000, 1.0000)`.
    pub fn detail_text(&self) -> String {
        match self.pixel {
            Some(p) => format!(
                "X: {}, Y: {} — {} ({}) — normalized ({})",
                self.x,
                self.y,
                p.hex(),
                p.decimal(),
                p.normalized()
            ),
            None => format!("X: {}, Y: {} — RGBA: …", self.x, self.y),
        }
    }
}

/// Format the upstream-compatible hover readout for `(x, y)`.
pub fn format_hover_text(x: u32, y: u32, pixel: Option<Pixel>) -> String {
    PixelReadout { x, y, pixel }.hover_text()
}

/// Format the detailed single-line hover readout.
pub fn format_hover_detail(x: u32, y: u32, pixel: Option<Pixel>) -> String {
    PixelReadout { x, y, pixel }.detail_text()
}

/// One-line region summary: `Region 4×3 at (2, 5) — 12 pixels`.
pub fn format_region_summary(grid: &RegionGrid) -> String {
    if grid.is_empty() {
        return "Region: empty".to_string();
    }
    format!(
        "Region {}×{} at ({}, {}) — {} pixels",
        grid.width,
        grid.height,
        grid.x0,
        grid.y0,
        grid.pixel_count()
    )
}

/// Multi-line region readout: summary plus hex rows (one row per line).
pub fn format_region_text(grid: &RegionGrid) -> String {
    if grid.is_empty() {
        return format_region_summary(grid);
    }
    format!("{}\n{}", format_region_summary(grid), grid.to_hex_lines())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_source() -> RgbaImageSource {
        // 4×3 image: R = x*10, G = y*10, B = 1, A = 255
        let mut pixels = Vec::new();
        for y in 0..3u32 {
            for x in 0..4u32 {
                pixels.extend_from_slice(&[(x * 10) as u8, (y * 10) as u8, 1, 255]);
            }
        }
        RgbaImageSource::from_vec(4, 3, pixels).unwrap()
    }

    #[test]
    fn constructor_validates_buffer_length() {
        assert!(matches!(
            RgbaImageSource::from_vec(2, 2, vec![0; 12]),
            Err(PixelError::BadBufferLength {
                expected: 16,
                actual: 12
            })
        ));
        assert!(RgbaImageSource::from_vec(2, 2, vec![0; 16]).is_ok());
        assert_eq!(sample_source().dimensions(), (4, 3));
    }

    #[test]
    fn sample_inside_and_outside() {
        let src = sample_source();
        assert_eq!(src.sample(0, 0), Some(Pixel::new(0, 0, 1, 255)));
        assert_eq!(src.sample(3, 2), Some(Pixel::new(30, 20, 1, 255)));
        assert_eq!(src.sample(1, 1), Some(Pixel::new(10, 10, 1, 255)));
        assert_eq!(src.sample(4, 0), None);
        assert_eq!(src.sample(0, 3), None);
        assert_eq!(src.sample(u32::MAX, u32::MAX), None);
    }

    #[test]
    fn shared_trait_object_works() {
        let shared: SharedPixelSource = sample_source().into_shared();
        assert_eq!(shared.sample(2, 1), Some(Pixel::new(20, 10, 1, 255)));
        assert_eq!(shared.extract_region(0, 0, 2, 2).pixel_count(), 4);
        let cloned = Arc::clone(&shared);
        assert_eq!(cloned.dimensions(), (4, 3));
    }

    #[test]
    fn extract_region_half_open() {
        let src = sample_source();
        let grid = src.extract_region(1, 1, 3, 3);
        assert_eq!((grid.x0, grid.y0, grid.width, grid.height), (1, 1, 2, 2));
        assert_eq!(grid.pixels.len(), 4);
        assert_eq!(grid.get(0, 0), Some(Pixel::new(10, 10, 1, 255)));
        assert_eq!(grid.get(1, 0), Some(Pixel::new(20, 10, 1, 255)));
        assert_eq!(grid.get(0, 1), Some(Pixel::new(10, 20, 1, 255)));
        assert_eq!(grid.get(1, 1), Some(Pixel::new(20, 20, 1, 255)));
        assert_eq!(grid.get(2, 0), None);
        assert!(!grid.is_empty());
        assert_eq!(format_region_summary(&grid), "Region 2×2 at (1, 1) — 4 pixels");
        assert_eq!(
            grid.to_hex_lines(),
            "0A0A01FF 140A01FF\n0A1401FF 141401FF"
        );
    }

    #[test]
    fn extract_region_empty_or_inverted() {
        let src = sample_source();
        assert!(src.extract_region(2, 2, 2, 2).is_empty());
        assert!(src.extract_region(3, 0, 1, 2).is_empty());
        assert_eq!(format_region_summary(&RegionGrid::empty()), "Region: empty");
    }

    #[test]
    fn extract_region_clips_out_of_bounds_to_zero() {
        let src = sample_source();
        // 4×3 source: x=4 and y=3 are outside and stay zero-filled.
        let grid = src.extract_region(2, 2, 5, 4);
        assert_eq!((grid.width, grid.height), (3, 2));
        assert_eq!(grid.get(0, 0), Some(Pixel::new(20, 20, 1, 255)));
        assert_eq!(grid.get(1, 0), Some(Pixel::new(30, 20, 1, 255)));
        assert_eq!(grid.get(2, 0), Some(Pixel::new(0, 0, 0, 0)));
        assert_eq!(grid.get(0, 1), Some(Pixel::new(0, 0, 0, 0)));
        assert_eq!(grid.get(2, 1), Some(Pixel::new(0, 0, 0, 0)));
    }

    #[test]
    fn pixel_text_formats() {
        let p = Pixel::new(255, 128, 0, 255);
        assert_eq!(p.hex(), "#FF8000FF");
        assert_eq!(p.hex_rgb(), "#FF8000");
        assert_eq!(p.bytes_hex(), "FF 80 00 FF");
        assert_eq!(p.decimal(), "255, 128, 0, 255");
        assert_eq!(p.normalized(), "1.0000, 0.5020, 0.0000, 1.0000");
        assert_eq!(p.to_rgba(), [255, 128, 0, 255]);
        assert_eq!(Pixel::from_rgba([255, 128, 0, 255]), p);
    }

    #[test]
    fn hover_text_matches_upstream_layout() {
        let text = format_hover_text(12, 34, Some(Pixel::new(0xFF, 0x80, 0x00, 0xFF)));
        assert_eq!(text, "X: 12    Y: 34   \nRGBA: FF 80 00 FF");
        let missing = format_hover_text(7, 8, None);
        assert_eq!(missing, "X: 7     Y: 8    \nRGBA: …");
        let detail = format_hover_detail(12, 34, Some(Pixel::new(255, 128, 0, 255)));
        assert_eq!(
            detail,
            "X: 12, Y: 34 — #FF8000FF (255, 128, 0, 255) — normalized (1.0000, 0.5020, 0.0000, 1.0000)"
        );
        assert_eq!(format_hover_detail(7, 8, None), "X: 7, Y: 8 — RGBA: …");
    }

    #[test]
    fn region_text_includes_summary_and_rows() {
        let src = sample_source();
        let grid = src.extract_region(0, 0, 2, 1);
        let text = format_region_text(&grid);
        assert!(text.starts_with("Region 2×1 at (0, 0) — 2 pixels\n"));
        assert!(text.ends_with("000001FF 0A0001FF"));
    }

    #[test]
    fn validate_region_cases() {
        let max_dim = 128;
        assert_eq!(validate_region(10, 20, 10, 20, max_dim), Err(RegionError::Empty));
        assert_eq!(
            validate_region(10, 20, 50, 20, max_dim),
            Ok(RegionRect {
                x0: 10,
                y0: 20,
                x1: 51,
                y1: 21
            })
        );
        assert_eq!(
            validate_region(30, 5, 30, 80, max_dim),
            Ok(RegionRect {
                x0: 30,
                y0: 5,
                x1: 31,
                y1: 81
            })
        );
        assert_eq!(
            validate_region(10, 10, 150, 10, max_dim),
            Err(RegionError::TooLarge { w: 141, h: 1 })
        );
        // Reversed drag corners normalize to the same rect.
        assert_eq!(
            validate_region(50, 20, 10, 20, max_dim),
            Ok(RegionRect {
                x0: 10,
                y0: 20,
                x1: 51,
                y1: 21
            })
        );
        let r = validate_region(1, 2, 4, 6, max_dim).unwrap();
        assert_eq!((r.width(), r.height()), (4, 5));
    }

    #[test]
    fn screen_mapping_delegates_to_core() {
        let rect = Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(110.0, 110.0));
        let img = screen_to_image(Pos2::new(60.0, 60.0), rect, 0, 100, 100).unwrap();
        assert_eq!(img, (50, 50));
        let screen = image_to_screen(img, rect, 0, 100, 100);
        assert_eq!(screen, Pos2::new(60.0, 60.0));
        assert_eq!(screen_to_image(Pos2::new(5.0, 5.0), rect, 0, 100, 100), None);
    }
}