// SPDX-License-Identifier: GPL-3.0-only
//! View transform state (scale mode / zoom / pan / rotation), canvas metrics, zoom%/scene
//! math and visible-tile computation.
//!
//! Ported from upstream `src/app/rendering/geometry.rs` (`calculate_effective_scale`,
//! `compute_display_rect`, `max_zoom_factor_for_mode`, `apply_rotation_with_tracking`) and
//! `src/app/input/wheel.rs` (`zoom_at_mouse` zoom clamping). The plane layout itself is
//! computed by `siv_render::compute_plane_layout` so the controller and the renderer share
//! one geometry implementation.

use siv_core::settings::ScaleMode as CoreScaleMode;
use siv_render::{ImageId, ScaleMode, Scene, Vec2};

/// Zoom step used by ZoomIn/ZoomOut (upstream 1.1).
pub const ZOOM_STEP: f32 = 1.1;
/// Minimum zoom factor (upstream `ZOOM_FACTOR_MIN`).
pub const ZOOM_FACTOR_MIN: f32 = siv_core::constants::ZOOM_FACTOR_MIN;
/// Maximum zoom factor (upstream `ZOOM_FACTOR_MAX`).
pub const ZOOM_FACTOR_MAX: f32 = siv_core::constants::ZOOM_FACTOR_MAX;

/// Size of the GPU view: physical pixels plus pixels-per-point (`GpuFrame::scale()`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanvasMetrics {
    pub physical_width: u32,
    pub physical_height: u32,
    pub scale_factor: f32,
}

fn sanitize_scale(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

impl Default for CanvasMetrics {
    fn default() -> Self {
        Self {
            physical_width: 1280,
            physical_height: 800,
            scale_factor: 1.0,
        }
    }
}

impl CanvasMetrics {
    pub fn new(physical_width: u32, physical_height: u32, scale_factor: f32) -> Self {
        Self {
            physical_width,
            physical_height,
            scale_factor: sanitize_scale(scale_factor),
        }
    }

    /// Pixels per logical point (always finite and > 0).
    pub fn scale(&self) -> f32 {
        sanitize_scale(self.scale_factor)
    }

    pub fn logical_width(&self) -> f32 {
        self.physical_width as f32 / self.scale()
    }

    pub fn logical_height(&self) -> f32 {
        self.physical_height as f32 / self.scale()
    }

    /// Canvas size in physical pixels.
    pub fn canvas_px(&self) -> Vec2 {
        Vec2::new(self.physical_width as f32, self.physical_height as f32)
    }
}

/// Upstream `ScaleMode` (settings) → renderer `ScaleMode` (bridge contract).
pub fn render_scale_mode(mode: CoreScaleMode) -> ScaleMode {
    match mode {
        CoreScaleMode::FitToWindow => ScaleMode::FitToWindow,
        CoreScaleMode::OriginalSize => ScaleMode::OriginalSize,
    }
}

/// Renderer `ScaleMode` → upstream settings `ScaleMode`.
pub fn core_scale_mode(mode: ScaleMode) -> CoreScaleMode {
    match mode {
        ScaleMode::FitToWindow => CoreScaleMode::FitToWindow,
        ScaleMode::OriginalSize => CoreScaleMode::OriginalSize,
    }
}

fn rotated_dims(res: [u32; 2], rotation: u8) -> (f32, f32) {
    let w = res[0] as f32;
    let h = res[1] as f32;
    if rotation % 2 == 1 { (h, w) } else { (w, h) }
}

/// Physical fit scale (physical pixels per image pixel at zoom factor 1.0) for the rotated
/// image inside the canvas.
pub fn fit_scale_physical(res: [u32; 2], canvas: CanvasMetrics, rotation: u8) -> Option<f32> {
    let (rw, rh) = rotated_dims(res, rotation);
    let cw = canvas.physical_width as f32;
    let ch = canvas.physical_height as f32;
    if rw <= 0.0 || rh <= 0.0 || cw <= 0.0 || ch <= 0.0 {
        return None;
    }
    Some((cw / rw).min(ch / rh))
}

/// View transform of the current image (upstream `zoom_factor`, `pan_offset`,
/// `current_rotation` and `settings.scale_mode`).
///
/// - `zoom_factor`: multiplier on the fit scale (`FitToWindow`) or **physical** pixels per
///   image pixel (`OriginalSize`, 1.0 = 1:1).
/// - `pan`: logical points from the canvas centre (+x right, +y down).
/// - `rotation`: clockwise quarter turns, 0..=3.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewState {
    pub scale_mode: ScaleMode,
    pub zoom_factor: f32,
    pub pan: [f32; 2],
    pub rotation: u8,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            scale_mode: ScaleMode::FitToWindow,
            zoom_factor: 1.0,
            pan: [0.0, 0.0],
            rotation: 0,
        }
    }
}

impl ViewState {
    pub fn from_scale_mode(scale_mode: ScaleMode) -> Self {
        Self {
            scale_mode,
            ..Self::default()
        }
    }

    /// Reset zoom and pan but keep the scale mode (upstream ZoomReset / ToggleScaleMode).
    pub fn reset_zoom(&mut self) {
        self.zoom_factor = 1.0;
        self.pan = [0.0, 0.0];
    }

    /// Reset everything navigation resets: rotation, zoom and pan (scale mode is a setting).
    pub fn reset_for_navigation(&mut self) {
        self.rotation = 0;
        self.reset_zoom();
    }

    /// Effective display scale in physical pixels per (rotated) image pixel.
    pub fn effective_scale(&self, res: [u32; 2], canvas: CanvasMetrics) -> Option<f32> {
        match self.scale_mode {
            ScaleMode::FitToWindow => {
                Some(fit_scale_physical(res, canvas, self.rotation)? * self.zoom_factor)
            }
            ScaleMode::OriginalSize => Some(self.zoom_factor),
        }
    }

    /// OSD zoom percentage: physical pixels per image pixel × 100 (upstream
    /// `effective_scale * pixels_per_point * 100`; since [`Self::effective_scale`] already
    /// returns physical pixels per image pixel the pixels-per-point factor is not applied
    /// twice). Fit mode shows fit × zoom; OriginalSize shows the physical ratio with
    /// 100% = 1:1 regardless of the canvas scale factor.
    pub fn zoom_percent(&self, res: [u32; 2], canvas: CanvasMetrics) -> u32 {
        match self.effective_scale(res, canvas) {
            Some(scale) => (scale * 100.0).round().max(0.0) as u32,
            None => 0,
        }
    }

    /// Upper bound for `zoom_factor` in the current scale mode (upstream
    /// `max_zoom_factor_for_mode` / `max_zoom_factor_to_reach_physical_cap`).
    pub fn max_zoom_factor(&self, res: Option<[u32; 2]>, canvas: CanvasMetrics) -> f32 {
        match self.scale_mode {
            ScaleMode::OriginalSize => ZOOM_FACTOR_MAX,
            ScaleMode::FitToWindow => {
                let Some(res) = res else {
                    return ZOOM_FACTOR_MAX;
                };
                let Some(fit) = fit_scale_physical(res, canvas, self.rotation) else {
                    return ZOOM_FACTOR_MAX;
                };
                let physical = fit * canvas.scale();
                if physical > 0.0001 {
                    ZOOM_FACTOR_MAX / physical
                } else {
                    ZOOM_FACTOR_MAX
                }
            }
        }
    }

    /// Multiply the zoom factor, clamped to [`ZOOM_FACTOR_MIN`, max zoom]. Returns whether
    /// the zoom factor changed.
    pub fn zoom_by(&mut self, factor: f32, res: Option<[u32; 2]>, canvas: CanvasMetrics) -> bool {
        if !factor.is_finite() || factor <= 0.0 {
            return false;
        }
        let upper = self
            .max_zoom_factor(res, canvas)
            .max(ZOOM_FACTOR_MIN);
        let next = (self.zoom_factor * factor).clamp(ZOOM_FACTOR_MIN, upper);
        if (next - self.zoom_factor).abs() <= f32::EPSILON {
            return false;
        }
        self.zoom_factor = next;
        true
    }

    /// Zoom about a screen point (physical pixels from the canvas top-left), keeping the
    /// image point under the pointer fixed: multiplies the zoom factor by `factor` (clamped
    /// like [`Self::zoom_by`]) and adjusts the pan with upstream's
    /// `zoom_pan_offset_for_screen_point`: `pan' = d·(1 − ratio) + pan·ratio` where `d` is the
    /// pointer relative to the canvas centre in logical points and `ratio = new/old zoom`.
    /// Non-finite / non-positive factors or pointers are ignored. Returns whether zoom changed.
    pub fn zoom_at(
        &mut self,
        factor: f32,
        pointer_px: [f32; 2],
        res: Option<[u32; 2]>,
        canvas: CanvasMetrics,
    ) -> bool {
        if !factor.is_finite()
            || factor <= 0.0
            || !pointer_px[0].is_finite()
            || !pointer_px[1].is_finite()
        {
            return false;
        }
        let old_zoom = self.zoom_factor;
        let upper = self.max_zoom_factor(res, canvas).max(ZOOM_FACTOR_MIN);
        let new_zoom = (old_zoom * factor).clamp(ZOOM_FACTOR_MIN, upper);
        if (new_zoom - old_zoom).abs() <= f32::EPSILON {
            return false;
        }
        let ratio = new_zoom / old_zoom;
        let scale = canvas.scale();
        let dx = pointer_px[0] / scale - canvas.logical_width() * 0.5;
        let dy = pointer_px[1] / scale - canvas.logical_height() * 0.5;
        self.pan = [
            dx * (1.0 - ratio) + self.pan[0] * ratio,
            dy * (1.0 - ratio) + self.pan[1] * ratio,
        ];
        self.zoom_factor = new_zoom;
        true
    }

    /// Rotate 90° and keep the canvas point under the image centre fixed (upstream
    /// `apply_rotation_with_tracking`): pan rotates with the image and is rescaled when the
    /// fit scale changes (aspect swap or canvas resize).
    pub fn rotate(&mut self, clockwise: bool, res: Option<[u32; 2]>, canvas: CanvasMetrics) -> bool {
        let old_scale = res.and_then(|res| self.effective_scale(res, canvas));
        self.rotation = if clockwise {
            (self.rotation + 1) % 4
        } else {
            (self.rotation + 3) % 4
        };
        let p = self.pan;
        let rotated = if clockwise {
            [-p[1], p[0]]
        } else {
            [p[1], -p[0]]
        };
        self.pan = rotated;
        if let (Some(old_scale), Some(new_scale)) =
            (old_scale, res.and_then(|res| self.effective_scale(res, canvas)))
            && old_scale > 0.0001
        {
            let ratio = new_scale / old_scale;
            self.pan = [self.pan[0] * ratio, self.pan[1] * ratio];
        }
        true
    }

    /// Build the renderer scene for the current transform.
    pub fn scene(&self, image: Option<ImageId>, source_size: Option<[u32; 2]>) -> Scene {
        let mut scene = Scene::new(image)
            .with_scale_mode(self.scale_mode)
            .with_zoom(self.zoom_factor)
            .with_pan(self.pan)
            .with_rotation(self.rotation);
        if let Some([w, h]) = source_size {
            scene = scene.with_source_size(w, h);
        }
        scene
    }

    /// Tile coordinates intersecting the canvas for a tiled image of `res` pixels.
    /// Uses the renderer's own layout + `visible_tile_coords` math (siv-render contract).
    pub fn visible_tiles(
        &self,
        res: [u32; 2],
        tile_size: u32,
        canvas: CanvasMetrics,
    ) -> Vec<(u32, u32)> {
        if tile_size == 0 || res[0] == 0 || res[1] == 0 {
            return Vec::new();
        }
        let canvas_px = canvas.canvas_px();
        let Some(layout) = siv_render::compute_plane_layout(
            Vec2::new(res[0] as f32, res[1] as f32),
            self.rotation,
            self.scale_mode,
            self.zoom_factor,
            self.pan,
            canvas_px,
            canvas.scale(),
        ) else {
            return Vec::new();
        };
        siv_render::visible_tile_coords(&layout, res, tile_size, canvas_px)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas() -> CanvasMetrics {
        CanvasMetrics::new(800, 600, 1.0)
    }

    #[test]
    fn fit_zoom_percent_uses_effective_scale_times_ppp() {
        let view = ViewState::default();
        // 1600x1200 in 800x600 → fit scale 0.5 → 50%.
        assert_eq!(view.zoom_percent([1600, 1200], canvas()), 50);
        assert_eq!(view.zoom_percent([800, 600], canvas()), 100);
        // HiDPI: 1600x1200 physical canvas at 2.0 → logical 800x600; same fit ratio.
        let hidpi = CanvasMetrics::new(1600, 1200, 2.0);
        let v = ViewState::default();
        assert_eq!(v.zoom_percent([1600, 1200], hidpi), 100);
    }

    #[test]
    fn original_size_zoom_percent_is_physical_pixel_ratio() {
        let hidpi = CanvasMetrics::new(1600, 1200, 2.0);
        let view = ViewState {
            scale_mode: ScaleMode::OriginalSize,
            zoom_factor: 1.0,
            pan: [0.0; 2],
            rotation: 0,
        };
        assert_eq!(view.zoom_percent([1000, 800], hidpi), 100);
        let view = ViewState {
            zoom_factor: 2.0,
            ..view
        };
        assert_eq!(view.zoom_percent([1000, 800], hidpi), 200);
    }

    #[test]
    fn zoom_in_out_clamps_and_never_panics_on_tiny_images() {
        let mut view = ViewState::default();
        assert!(view.zoom_by(ZOOM_STEP, Some([1600, 1200]), canvas()));
        assert!((view.zoom_factor - 1.1).abs() < 1e-5);
        assert!(view.zoom_by(1.0 / ZOOM_STEP, Some([1600, 1200]), canvas()));
        assert!((view.zoom_factor - 1.0).abs() < 1e-5);
        // Fit mode max: physical cap 20x original pixels → 1600-wide image in 800 canvas:
        // fit=0.5, max zoom factor = 20 / 0.5 = 40.
        let max = view.max_zoom_factor(Some([1600, 1200]), canvas());
        assert!((max - 40.0).abs() < 1e-4);
        for _ in 0..200 {
            view.zoom_by(ZOOM_STEP, Some([1600, 1200]), canvas());
        }
        assert!((view.zoom_factor - max).abs() < 1e-4);
        // 1x1 image: max zoom factor < ZOOM_FACTOR_MIN must not panic and stays at the floor.
        let mut tiny = ViewState::default();
        tiny.zoom_by(0.5, Some([1, 1]), canvas());
        assert!(tiny.zoom_factor >= ZOOM_FACTOR_MIN);
        assert!(!tiny.zoom_by(f32::NAN, Some([1, 1]), canvas()));
        // OriginalSize clamps to ZOOM_FACTOR_MAX directly.
        let mut orig = ViewState::from_scale_mode(ScaleMode::OriginalSize);
        for _ in 0..200 {
            orig.zoom_by(ZOOM_STEP, Some([100, 100]), canvas());
        }
        assert!((orig.zoom_factor - ZOOM_FACTOR_MAX).abs() < 1e-4);
    }

    #[test]
    fn rotation_rotates_pan_and_rescales_for_aspect_swap() {
        let mut view = ViewState::default();
        view.pan = [30.0, -10.0];
        // 1600x800 (2:1) in 800x600: fit = min(0.5, 0.75) = 0.5.
        // After 90° the image is 800x1600: fit = min(1.0, 0.375) = 0.375.
        assert!(view.rotate(true, Some([1600, 800]), canvas()));
        assert_eq!(view.rotation, 1);
        let ratio = 0.375 / 0.5;
        assert!((view.pan[0] - (-(-10.0) * ratio)).abs() < 1e-5);
        assert!((view.pan[1] - (30.0 * ratio)).abs() < 1e-5);
        // Counter-clockwise restores the original pan exactly.
        assert!(view.rotate(false, Some([1600, 800]), canvas()));
        assert_eq!(view.rotation, 0);
        assert!((view.pan[0] - 30.0).abs() < 1e-4);
        assert!((view.pan[1] - (-10.0)).abs() < 1e-4);
    }

    /// Fraction of the (unrotated) image under physical canvas point `p` for a layout.
    fn image_fraction_under(layout: &siv_render::PlaneLayout, p: Vec2) -> (f32, f32) {
        let d = p - layout.pivot;
        // Inverse of the clockwise quarter-turn rotation applied by the renderer; the
        // unrotated plane is in canvas-absolute coordinates, so add the pivot back.
        let inv = match layout.rotation_steps.rem_euclid(4) {
            0 => d,
            1 => Vec2::new(d.y, -d.x),
            2 => Vec2::new(-d.x, -d.y),
            _ => Vec2::new(-d.y, d.x),
        };
        let point = layout.pivot + inv;
        let rect = layout.unrotated_dest;
        (
            (point.x - rect.min.x) / rect.width(),
            (point.y - rect.min.y) / (rect.max.y - rect.min.y),
        )
    }

    fn fraction_at(view: &ViewState, res: [u32; 2], canvas: CanvasMetrics, p: [f32; 2]) -> (f32, f32) {
        let layout = siv_render::compute_plane_layout(
            Vec2::new(res[0] as f32, res[1] as f32),
            view.rotation,
            view.scale_mode,
            view.zoom_factor,
            view.pan,
            canvas.canvas_px(),
            canvas.scale(),
        )
        .expect("layout");
        image_fraction_under(&layout, Vec2::new(p[0], p[1]))
    }

    #[test]
    fn zoom_at_keeps_the_image_point_under_the_pointer() {
        let res = [1600, 900];
        let canvas = CanvasMetrics::new(800, 600, 1.0);
        let pointer = [560.0, 140.0]; // away from the centre
        let before = fraction_at(&ViewState::default(), res, canvas, pointer);
        // FitToWindow, centre-ish pointer: zoom in 2x.
        let mut view = ViewState::default();
        view.pan = [20.0, -12.0];
        let before_pan = fraction_at(&view, res, canvas, pointer);
        assert!(view.zoom_at(2.0, pointer, Some(res), canvas));
        assert!((view.zoom_factor - 2.0).abs() < 1e-5);
        let after = fraction_at(&view, res, canvas, pointer);
        assert!((before_pan.0 - after.0).abs() < 1e-3, "u: {before_pan:?} vs {after:?}");
        assert!((before_pan.1 - after.1).abs() < 1e-3, "v: {before_pan:?} vs {after:?}");
        // Zooming out about the same pointer stays invariant too.
        let before_out = fraction_at(&view, res, canvas, pointer);
        assert!(view.zoom_at(0.5, pointer, Some(res), canvas));
        let after_out = fraction_at(&view, res, canvas, pointer);
        assert!((before_out.0 - after_out.0).abs() < 1e-3);
        assert!((before_out.1 - after_out.1).abs() < 1e-3);

        // OriginalSize + rotation: invariant under the same rule.
        let mut orig = ViewState {
            scale_mode: ScaleMode::OriginalSize,
            zoom_factor: 1.0,
            pan: [0.0, 0.0],
            rotation: 1,
        };
        let p2 = [610.0, 330.0];
        let f0 = fraction_at(&orig, res, canvas, p2);
        assert!(orig.zoom_at(1.7, p2, Some(res), canvas));
        let f1 = fraction_at(&orig, res, canvas, p2);
        assert!((f0.0 - f1.0).abs() < 1e-3, "{f0:?} vs {f1:?}");
        assert!((f0.1 - f1.1).abs() < 1e-3, "{f0:?} vs {f1:?}");

        // HiDPI: pointer is in physical pixels; invariant still holds.
        let hidpi = CanvasMetrics::new(1600, 1200, 2.0);
        let php = [900.0, 500.0];
        let mut hv = ViewState::default();
        let h0 = fraction_at(&hv, res, hidpi, php);
        assert!(hv.zoom_at(1.5, php, Some(res), hidpi));
        let h1 = fraction_at(&hv, res, hidpi, php);
        assert!((h0.0 - h1.0).abs() < 1e-3);
        assert!((h0.1 - h1.1).abs() < 1e-3);

        // Clamped zoom still keeps the pointer invariant (uses the actual ratio).
        let mut clamped = ViewState::default();
        let res_small = [1600, 1200]; // fit 0.5 → max zoom factor 40
        let c0 = fraction_at(&clamped, res_small, canvas, pointer);
        assert!(clamped.zoom_at(1000.0, pointer, Some(res_small), canvas));
        assert!((clamped.zoom_factor - 40.0).abs() < 1e-3);
        let c1 = fraction_at(&clamped, res_small, canvas, pointer);
        assert!((c0.0 - c1.0).abs() < 1e-2, "{c0:?} vs {c1:?}");
        assert!((c0.1 - c1.1).abs() < 1e-2, "{c0:?} vs {c1:?}");

        // Invalid input is ignored.
        let mut bad = ViewState::default();
        assert!(!bad.zoom_at(f32::NAN, pointer, Some(res), canvas));
        assert!(!bad.zoom_at(2.0, [f32::INFINITY, 0.0], Some(res), canvas));
        assert!(!bad.zoom_at(0.0, pointer, Some(res), canvas));
        assert_eq!(bad, ViewState::default());
        let _ = before;
    }

    #[test]
    fn scene_carries_transform_and_source_size() {
        let view = ViewState {
            scale_mode: ScaleMode::OriginalSize,
            zoom_factor: 2.0,
            pan: [5.0, -6.0],
            rotation: 3,
        };
        let scene = view.scene(Some(9), Some([4000, 3000]));
        assert_eq!(scene.image, Some(9));
        assert_eq!(scene.scale_mode, ScaleMode::OriginalSize);
        assert_eq!(scene.zoom, 2.0);
        assert_eq!(scene.pan, [5.0, -6.0]);
        assert_eq!(scene.rotation, 3);
        assert_eq!(scene.source_size, Some([4000, 3000]));
    }

    #[test]
    fn visible_tiles_cover_canvas_and_shrink_when_zoomed_in() {
        let res = [4096, 2048];
        let tile = 512; // 8 x 4 grid
        let view = ViewState::default();
        let all = view.visible_tiles(res, tile, canvas());
        assert_eq!(all.len(), 32);
        // 8x zoom in at the centre: only the 2x2 tiles around the centre should remain.
        let mut zoomed = view;
        zoomed.zoom_factor = 8.0;
        let some = zoomed.visible_tiles(res, tile, canvas());
        assert!(!some.is_empty() && some.len() < all.len(), "tiles: {some:?}");
        // Tiles are all in bounds.
        for (c, r) in &some {
            assert!(*c < 8 && *r < 4);
        }
    }
}
