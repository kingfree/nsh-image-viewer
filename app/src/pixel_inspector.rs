// SPDX-License-Identifier: GPL-3.0-only
//! Pixel inspector glue: snapshot view transform → screen↔image mapping, hover
//! sampling of the viewer's `PixelSource`, and Shift+click two-corner region selection.
//!
//! Geometry: the layout comes from `siv_render::compute_plane_layout` (the same
//! function the renderer and the controller's tiling use) with the snapshot's logical
//! dimensions, then `siv_extras::pixel::{screen_to_image, image_to_screen}` maps
//! between the rotated display rectangle and original image pixels. The pixel source
//! may have smaller dimensions than the logical image (RAW bootstrap preview, HDR SDR
//! fallback): the normalized coordinates map into the source's own grid.

use nsh_core::element::{blocking, set_clipboard_text};
use nsh_core::prelude::*;
use siv_core::constants::PIXEL_REGION_MAX_DIM;
use siv_core::geom::{Pos2, Rect as CoreRect};
use siv_extras::pixel::{
    self, Pixel, RegionError, SharedPixelSource, format_region_summary, format_region_text,
    image_to_screen, screen_to_image, validate_region,
};
use siv_render::{
    PlaneLayout, Rect as RenderRect, ScaleMode as RenderScaleMode, Vec2, compute_plane_layout,
};
use siv_viewer::CanvasMetrics;

use crate::dialogs::{AlertAction, AlertState, DialogId, PixelRegionState};
use crate::osd::ScaleMode;
use crate::state::AppState;

/// Canvas points per pan unit: pan is stored in logical points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewTransform {
    /// Logical full-document dimensions (snapshot `dimensions`).
    pub resolution: (u32, u32),
    /// Clockwise quarter turns (0..=3).
    pub rotation: u8,
    /// Fit / 1:1 mode.
    pub scale_mode: ScaleMode,
    /// Zoom factor (multiplier on fit, or physical px per image px in 1:1).
    pub zoom_factor: f32,
    /// Pan offset in logical points from the canvas centre.
    pub pan: [f32; 2],
}

/// The sampled pixel under the pointer for the hover readout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoverPixel {
    /// Image pixel coordinate (in the pixel source's grid).
    pub x: u32,
    pub y: u32,
    /// Sampled straight RGBA8; `None` when the tile is not resident (tiled images).
    pub pixel: Option<Pixel>,
}

impl HoverPixel {
    /// Upstream-style single-line readout: `x, y  #RRGGBB  RGBA(r, g, b, a)`
    /// (`x, y  …` when the pixel is not resident yet).
    pub fn readout(&self) -> String {
        match self.pixel {
            Some(p) => format!(
                "{}, {}  {}  RGBA({}, {}, {}, {})",
                self.x, self.y, p.hex_rgb(), p.r, p.g, p.b, p.a
            ),
            None => format!("{}, {}  …", self.x, self.y),
        }
    }
}

/// Plane layout for the current view in physical canvas pixels.
pub fn plane_layout(metrics: CanvasMetrics, view: &ViewTransform) -> Option<PlaneLayout> {
    let scale_mode = match view.scale_mode {
        ScaleMode::Fit => RenderScaleMode::FitToWindow,
        ScaleMode::OneToOne => RenderScaleMode::OriginalSize,
    };
    compute_plane_layout(
        Vec2::new(view.resolution.0 as f32, view.resolution.1 as f32),
        view.rotation,
        scale_mode,
        view.zoom_factor,
        view.pan,
        Vec2::new(metrics.physical_width as f32, metrics.physical_height as f32),
        metrics.scale(),
    )
}

fn core_rect(rect: RenderRect) -> CoreRect {
    CoreRect {
        min: Pos2::new(rect.min.x, rect.min.y),
        max: Pos2::new(rect.max.x, rect.max.y),
    }
}

/// Image pixel (in the pixel source's own grid) under `pointer_pt` (canvas points,
/// view-local). `None` when the pointer is outside the image or the view is empty.
pub fn image_pixel_at(
    pointer_pt: (f32, f32),
    metrics: CanvasMetrics,
    view: &ViewTransform,
    source_dims: (u32, u32),
) -> Option<(u32, u32)> {
    if source_dims.0 == 0 || source_dims.1 == 0 {
        return None;
    }
    let layout = plane_layout(metrics, view)?;
    let scale = metrics.scale();
    screen_to_image(
        Pos2::new(pointer_pt.0 * scale, pointer_pt.1 * scale),
        core_rect(layout.dest),
        i32::from(view.rotation),
        source_dims.0,
        source_dims.1,
    )
}

/// Maps a continuous image coordinate (pixel corners: 0..=src_w, 0..=src_h) to
/// physical canvas pixels through the rotated layout.
fn image_corner_to_canvas_phys(
    px: f32,
    py: f32,
    dest: CoreRect,
    rotation: u8,
    source_dims: (u32, u32),
) -> (f32, f32) {
    let (w, h) = (source_dims.0 as f32, source_dims.1 as f32);
    if w <= 0.0 || h <= 0.0 {
        return (dest.min.x, dest.min.y);
    }
    let (u, v) = match rotation % 4 {
        0 => (px / w, py / h),
        1 => (py / h, 1.0 - px / w),
        2 => (1.0 - px / w, 1.0 - py / h),
        _ => (1.0 - py / h, px / w),
    };
    (
        dest.min.x + u * (dest.max.x - dest.min.x),
        dest.min.y + v * (dest.max.y - dest.min.y),
    )
}

/// Canvas points rectangle (min, max) covering the inclusive image-pixel range
/// between corners `a` and `b` (in the pixel source's grid), for the selection overlay.
pub fn image_rect_to_canvas_pts(
    a: (u32, u32),
    b: (u32, u32),
    metrics: CanvasMetrics,
    view: &ViewTransform,
    source_dims: (u32, u32),
) -> Option<((f32, f32), (f32, f32))> {
    if source_dims.0 == 0 || source_dims.1 == 0 {
        return None;
    }
    let layout = plane_layout(metrics, view)?;
    let dest = core_rect(layout.dest);
    let scale = metrics.scale();
    let x0 = a.0.min(b.0) as f32;
    let x1 = a.0.max(b.0) as f32 + 1.0;
    let y0 = a.1.min(b.1) as f32;
    let y1 = a.1.max(b.1) as f32 + 1.0;
    let p0 = image_corner_to_canvas_phys(x0, y0, dest, view.rotation, source_dims);
    let p1 = image_corner_to_canvas_phys(x1, y1, dest, view.rotation, source_dims);
    Some((
        (p0.0.min(p1.0) / scale, p0.1.min(p1.1) / scale),
        (p0.0.max(p1.0) / scale, p0.1.max(p1.1) / scale),
    ))
}

/// Canvas points rectangle of one image pixel cell (hover marker).
pub fn pixel_cell_to_canvas_pts(
    pixel: (u32, u32),
    metrics: CanvasMetrics,
    view: &ViewTransform,
    source_dims: (u32, u32),
) -> Option<((f32, f32), (f32, f32))> {
    image_rect_to_canvas_pts(pixel, pixel, metrics, view, source_dims)
}

impl AppState {
    /// Current view transform from the mirrored snapshot signals.
    pub fn view_transform(&self) -> Option<ViewTransform> {
        let (w, h) = self.resolution.get_untracked()?;
        if w == 0 || h == 0 {
            return None;
        }
        let rotation = ((self.rotation_deg.get_untracked() / 90).rem_euclid(4)) as u8;
        Some(ViewTransform {
            resolution: (w, h),
            rotation,
            scale_mode: self.scale_mode.get_untracked(),
            zoom_factor: self.zoom_factor.get_untracked(),
            pan: self.pan.get_untracked(),
        })
    }

    /// The engine-thread viewer's pixel source for the current image (cheap Arc
    /// clone; `None` before boot or when the image has no CPU pixels yet).
    pub fn pixel_source(&self) -> Option<SharedPixelSource> {
        let slot = self.viewer.borrow();
        slot.as_ref().and_then(|core| core.pixel_source())
    }

    /// Canvas metrics currently in effect.
    pub(crate) fn effective_canvas_metrics(&self) -> Option<CanvasMetrics> {
        self.canvas_metrics.get().or_else(|| {
            let ratio = nsh_core::element::pixel_ratio();
            if ratio.is_finite() && ratio > 0.0 {
                let (w, h) = self
                    .window
                    .state()
                    .map(|s| (s.content_bounds.size.width.0, (s.content_bounds.size.height.0 - 24.0).max(1.0)))
                    .unwrap_or((1200.0, 776.0));
                Some(CanvasMetrics::new(
                    (w * ratio).round().max(1.0) as u32,
                    (h * ratio).round().max(1.0) as u32,
                    ratio,
                ))
            } else {
                None
            }
        })
    }

    /// Pointer position → image pixel in the pixel source's grid, if any.
    pub fn pixel_under_pointer(&self, pointer_pt: (f32, f32)) -> Option<(u32, u32)> {
        let source = self.pixel_source()?;
        let dims = source.dimensions();
        let metrics = self.effective_canvas_metrics()?;
        let view = self.view_transform()?;
        image_pixel_at(pointer_pt, metrics, &view, dims)
    }

    /// Samples the pixel under the pointer for the hover readout. Cheap: one Arc
    /// clone and one lookup; never decodes or blocks.
    pub fn update_hover_pixel(&self, pointer_pt: (f32, f32)) {
        let hover = match self.pixel_source() {
            Some(source) => {
                let dims = source.dimensions();
                match self
                    .effective_canvas_metrics()
                    .zip(self.view_transform())
                    .and_then(|(metrics, view)| image_pixel_at(pointer_pt, metrics, &view, dims))
                {
                    Some((x, y)) => Some(HoverPixel {
                        x,
                        y,
                        pixel: source.sample(x, y),
                    }),
                    None => None,
                }
            }
            None => None,
        };
        if self.hover_pixel.get_untracked() != hover {
            self.hover_pixel.set(hover);
        }
    }

    /// Hides the hover readout (pointer left the canvas / no image).
    pub fn clear_hover_pixel(&self) {
        if self.hover_pixel.get_untracked().is_some() {
            self.hover_pixel.set(None);
        }
    }

    /// Shift+click (AppAction::SelectPixelRegion): first click records the first
    /// corner, the second validates the region and opens the pixel-region dialog.
    pub fn pixel_region_click(&self) {
        let _ = self.locale.get();
        let Some(pos) = self.pointer.get_untracked() else {
            return;
        };
        let Some(source) = self.pixel_source() else {
            self.warn_pixel_region(rust_i18n::t!("pixel_inspector.not_ready").into_owned());
            return;
        };
        let dims = source.dimensions();
        let Some((img_x, img_y)) = self
            .effective_canvas_metrics()
            .zip(self.view_transform())
            .and_then(|(metrics, view)| image_pixel_at(pos, metrics, &view, dims))
        else {
            self.note("Pixel region: click on the image");
            return;
        };
        match self.pixel_first.get_untracked() {
            None => {
                self.pixel_first.set(Some((img_x, img_y)));
                self.note(format!(
                    "Pixel region: first corner ({img_x}, {img_y}) — Shift+click the opposite corner (Esc cancels)"
                ));
            }
            Some((x0, y0)) => {
                self.pixel_first.set(None);
                match validate_region(x0, y0, img_x, img_y, PIXEL_REGION_MAX_DIM) {
                    Ok(rect) => self.open_pixel_region_dialog(rect),
                    Err(RegionError::Empty) => {
                        self.warn_pixel_region(rust_i18n::t!("pixel_inspector.region_empty").into_owned());
                    }
                    Err(RegionError::TooLarge { w, h }) => {
                        self.warn_pixel_region(
                            rust_i18n::t!(
                                "pixel_inspector.region_too_large",
                                w = w.to_string(),
                                h = h.to_string(),
                                max = PIXEL_REGION_MAX_DIM.to_string()
                            )
                            .into_owned(),
                        );
                    }
                }
            }
        }
    }

    fn warn_pixel_region(&self, message: String) {
        let _ = self.locale.get();
        self.show_alert(AlertState {
            title: rust_i18n::t!("pixel_inspector.warning").into_owned(),
            message,
            confirm_label: rust_i18n::t!("btn.ok").into_owned(),
            cancel_label: None,
            destructive: false,
            action: AlertAction::None,
        });
    }

    /// Opens the pixel-region dialog for the half-open rect and extracts its pixels
    /// on a worker thread (`PixelSource::extract_region`); the grid fills in when the
    /// worker answers. Stale answers (the dialog was reopened) are dropped.
    pub fn open_pixel_region_dialog(&self, rect: pixel::RegionRect) {
        let _ = self.locale.get();
        let Some(source) = self.pixel_source() else {
            self.warn_pixel_region(rust_i18n::t!("pixel_inspector.not_ready").into_owned());
            return;
        };
        let generation = self.pixel_region_gen.get().wrapping_add(1);
        self.pixel_region_gen.set(generation);
        self.pixel_region.set(Some(PixelRegionState {
            x0: rect.x0,
            y0: rect.y0,
            x1: rect.x1,
            y1: rect.y1,
            pixels: None,
            summary: None,
        }));
        self.open_dialog(DialogId::PixelRegion);
        let state = self.clone();
        self.spawn_task(async move {
            let grid = blocking(move || source.extract_region(rect.x0, rect.y0, rect.x1, rect.y1)).await;
            if state.pixel_region_gen.get() != generation {
                return;
            }
            match grid {
                Ok(grid) => {
                    let summary = format_region_summary(&grid);
                    log::info!(target: "app.pixels", "{summary}");
                    state.pixel_region.update(|slot| {
                        if let Some(region) = slot {
                            region.summary = Some(summary);
                            region.pixels = Some(grid.pixels);
                        }
                    });
                }
                Err(err) => {
                    log::warn!(target: "app.pixels", "pixel region extraction failed: {err}");
                    state.note(format!("Pixel region extraction failed"));
                }
            }
        });
    }

    /// Formats the current region grid as hex rows (for the dialog's copy button).
    pub fn pixel_region_text(&self) -> Option<String> {
        let region = self.pixel_region.get_untracked()?;
        let pixels = region.pixels.clone()?;
        let width = region.x1.saturating_sub(region.x0);
        let height = region.y1.saturating_sub(region.y0);
        let grid = pixel::RegionGrid {
            x0: region.x0,
            y0: region.y0,
            width,
            height,
            pixels,
        };
        Some(format_region_text(&grid))
    }
}

/// Transparent overlay canvas drawn over the GPU image (as an absolute child of the
/// gpu_view, pointer-events: none): outlines the pixel cell under the pointer and the
/// in-progress Shift+click region (first corner → current pointer pixel). Reads the
/// reactive view signals inside the painter closure, so it follows zoom / pan /
/// rotation / theme changes without any engine-thread work.
pub fn inspector_overlay(state: &AppState) -> impl IntoElement + 'static {
    use siv_ui::theme::tokens;

    let s = state.clone();
    canvas(move || {
        let mut painter = Painter::new();
        let hover = s.hover_pixel.get();
        let first = s.pixel_first.get();
        if hover.is_none() && first.is_none() {
            return painter;
        }
        let Some(metrics) = s.canvas_layout.get() else {
            return painter;
        };
        let Some(resolution) = s.resolution.get() else {
            return painter;
        };
        if resolution.0 == 0 || resolution.1 == 0 {
            return painter;
        }
        let Some(source_dims) = s.pixel_source_dims.get() else {
            return painter;
        };
        let rotation = ((s.rotation_deg.get() / 90).rem_euclid(4)) as u8;
        let view = ViewTransform {
            resolution,
            rotation,
            scale_mode: s.scale_mode.get(),
            zoom_factor: s.zoom_factor.get(),
            pan: s.pan.get(),
        };
        let theme = tokens();
        let dark = nsh_core::element::dark();
        let ink = |c: AdaptiveColor| if dark { c.dark } else { c.light };
        // High-contrast double stroke like upstream's selection outline: the
        // foreground token on top of a wider canvas-token halo.
        let line = ink(theme.foreground);
        let halo = ink(theme.canvas);
        if let Some((min, max)) = first
            .zip(hover.map(|h| (h.x, h.y)).or(first))
            .and_then(|(a, b)| image_rect_to_canvas_pts(a, b, metrics, &view, source_dims))
        {
            painter = stroke_box(painter, min, max, halo, 3.0, 0.5);
            painter = stroke_box(painter, min, max, line, 1.5, 0.0);
        }
        if let Some(h) = hover
            && let Some((min, max)) = pixel_cell_to_canvas_pts((h.x, h.y), metrics, &view, source_dims)
        {
            painter = stroke_box(painter, min, max, halo, 2.5, 0.0);
            painter = stroke_box(painter, min, max, line, 1.0, 0.0);
        }
        painter
    })
    .absolute()
    .left(px(0.0))
    .top(px(0.0))
    .right(px(0.0))
    .bottom(px(0.0))
    .pointer_events(PointerEvents::None)
}

/// Strokes a rectangle in canvas points (optionally grown by `grow` points).
fn stroke_box(
    painter: Painter,
    min: (f32, f32),
    max: (f32, f32),
    color: Hsla,
    width: f32,
    grow: f32,
) -> Painter {
    let bounds = Bounds {
        origin: point(px(min.0 - grow), px(min.1 - grow)),
        size: size(px((max.0 - min.0) + 2.0 * grow), px((max.1 - min.1) + 2.0 * grow)),
    };
    painter
        .stroke_style(color)
        .line_width(px(width))
        .stroke_rect(bounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics() -> CanvasMetrics {
        CanvasMetrics::new(1000, 800, 1.0)
    }

    fn view() -> ViewTransform {
        ViewTransform {
            resolution: (1000, 800),
            rotation: 0,
            scale_mode: ScaleMode::Fit,
            zoom_factor: 1.0,
            pan: [0.0, 0.0],
            }
    }

    #[test]
    fn fit_view_maps_canvas_centre_to_image_centre() {
        let view = view();
        // 1000x800 image in a 1000x800 canvas: 1 image px = 1 canvas px.
        assert_eq!(image_pixel_at((500.0, 400.0), metrics(), &view, (1000, 800)), Some((500, 400)));
        assert_eq!(image_pixel_at((0.0, 0.0), metrics(), &view, (1000, 800)), Some((0, 0)));
        assert_eq!(image_pixel_at((999.0, 799.0), metrics(), &view, (1000, 800)), Some((999, 799)));
        assert_eq!(image_pixel_at((1000.0, 400.0), metrics(), &view, (1000, 800)), None);
    }

    #[test]
    fn fit_view_with_bars_maps_only_inside_the_image_rect() {
        // 1000x800 canvas, 2000x800 image → fit scale 0.5 → 1000x400 centred vertically.
        let mut view = view();
        view.resolution = (2000, 800);
        let m = metrics();
        assert_eq!(image_pixel_at((0.0, 100.0), m, &view, (2000, 800)), None, "letterbox bar");
        assert_eq!(image_pixel_at((500.0, 400.0), m, &view, (2000, 800)), Some((1000, 400)));
        assert_eq!(image_pixel_at((0.0, 200.0), m, &view, (2000, 800)), Some((0, 0)));
        assert_eq!(image_pixel_at((999.0, 599.0), m, &view, (2000, 800)), Some((1998, 798)));
    }

    #[test]
    fn ninety_degree_rotation_maps_corners() {
        // 1000x800 image rotated 90° on a square 1000x1000 canvas: the rotated display is
        // 800 wide x 1000 tall, fit scale 1.0, centred → x in [100, 900], y in [0, 1000].
        // rot 1: screen (u, v) in rotated space → original (x = (1 - v) * W, y = u * H).
        let mut view = view();
        view.resolution = (1000, 800);
        view.rotation = 1;
        let m = CanvasMetrics::new(1000, 1000, 1.0);
        // Top-left of the display (u≈0, v≈0) is original (W-1, 0); top-right (u≈1, v≈0)
        // is (W-1, H-1); bottom-left (u≈0, v≈1) is (0, 0); bottom-right (u≈1, v≈1) is (0, H-1).
        assert_eq!(image_pixel_at((100.0, 0.0), m, &view, (1000, 800)), Some((999, 0)));
        assert_eq!(image_pixel_at((899.0, 0.0), m, &view, (1000, 800)), Some((999, 799)));
        assert_eq!(image_pixel_at((100.0, 999.9), m, &view, (1000, 800)), Some((0, 0)));
        assert_eq!(image_pixel_at((899.0, 999.9), m, &view, (1000, 800)), Some((0, 799)));
        // One pixel inside the bottom-left corner is original (1, 0).
        assert_eq!(image_pixel_at((100.0, 999.0), m, &view, (1000, 800)), Some((1, 0)));
    }

    #[test]
    fn zoom_and_pan_shift_the_mapping() {
        let mut view = view();
        // Original size (1:1 physical), zoom 2, canvas 1000x800, image 400x300.
        view.resolution = (400, 300);
        view.scale_mode = ScaleMode::OneToOne;
        view.zoom_factor = 2.0;
        // display 800x600 centred at (500, 400): x in [100, 900], y in [100, 700].
        assert_eq!(image_pixel_at((100.0, 100.0), metrics(), &view, (400, 300)), Some((0, 0)));
        assert_eq!(image_pixel_at((500.0, 400.0), metrics(), &view, (400, 300)), Some((200, 150)));
        // Pan +50 logical points right and down moves the image right/down.
        view.pan = [50.0, 50.0];
        assert_eq!(image_pixel_at((500.0, 400.0), metrics(), &view, (400, 300)), Some((175, 125)));
        assert_eq!(image_pixel_at((150.0, 150.0), metrics(), &view, (400, 300)), Some((0, 0)));
    }

    #[test]
    fn high_dpi_scales_points_to_physical_pixels() {
        // Canvas 2000x1600 physical at 2x = 1000x800 points; image 1000x800 fit → 2000x1600 px.
        let m = CanvasMetrics::new(2000, 1600, 2.0);
        let view = view();
        // The image fills the 1000x800-pt canvas (2000x1600 physical px): the pixel at
        // (250 pt, 200 pt) is image pixel (250, 200); one image pixel is 2 physical px =
        // 1 pt on screen.
        assert_eq!(image_pixel_at((250.0, 200.0), m, &view, (1000, 800)), Some((250, 200)));
        // Image pixel (500, 400) is at the canvas centre (500 pt, 400 pt); its cell is
        // 2 physical px = 1 pt wide.
        let (min, max) = pixel_cell_to_canvas_pts((500, 400), m, &view, (1000, 800)).unwrap();
        assert!((min.0 - 500.0).abs() < 0.01 && (min.1 - 400.0).abs() < 0.01, "{min:?}");
        assert!((max.0 - 501.0).abs() < 0.01 && (max.1 - 401.0).abs() < 0.01, "{max:?}");
    }

    #[test]
    fn smaller_pixel_source_maps_into_its_own_grid() {
        // Logical image 1000x800 (fills the canvas 1:1), pixel source is a 500x400
        // bootstrap preview: the canvas centre maps to the source centre.
        let m = metrics();
        let view = view();
        assert_eq!(image_pixel_at((500.0, 400.0), m, &view, (500, 400)), Some((250, 200)));
        assert_eq!(image_pixel_at((0.0, 0.0), m, &view, (500, 400)), Some((0, 0)));
        assert_eq!(image_pixel_at((999.0, 799.0), m, &view, (500, 400)), Some((499, 399)));
    }

    #[test]
    fn selection_rect_covers_both_pixel_cells() {
        let m = CanvasMetrics::new(1000, 800, 2.0); // 500x400 points, image 1000x800 at fit
        let mut view = view();
        view.resolution = (500, 400);
        let view = view;
        let (min, max) = image_rect_to_canvas_pts((10, 10), (12, 11), m, &view, (500, 400)).unwrap();
        assert!((min.0 - 10.0).abs() < 0.01 && (min.1 - 10.0).abs() < 0.01, "{min:?}");
        // Inclusive pixels 10..=12 → 3 cells wide, 11..=11 → 1 cell? second corner (12, 11):
        // cells x 10..=12 (3 wide), y 10..=11 (2 tall).
        assert!((max.0 - 13.0).abs() < 0.01 && (max.1 - 12.0).abs() < 0.01, "{max:?}");
    }

    #[test]
    fn hover_readout_matches_upstream_layout() {
        let hover = HoverPixel {
            x: 12,
            y: 34,
            pixel: Some(Pixel::new(255, 128, 0, 255)),
        };
        assert_eq!(hover.readout(), "12, 34  #FF8000  RGBA(255, 128, 0, 255)");
        let pending = HoverPixel { x: 1, y: 2, pixel: None };
        assert_eq!(pending.readout(), "1, 2  …");
    }
}