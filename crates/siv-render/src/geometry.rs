// SPDX-License-Identifier: GPL-3.0-only
//! Plane layout math for the canvas.
//!
//! Adapted from upstream `src/app/rendering/geometry.rs` (`PlaneLayout`,
//! `rotated_image_size_for_display`, `unrotated_draw_rect_for_display`,
//! `compute_display_rect` in the `FitToWindow` / `OriginalSize` branches).
//! Upstream drew egui meshes in logical points on the UI thread; the same
//! rules run here on the render thread in physical pixels (`pixels_per_point`
//! is `GpuFrame::scale()`), with the canvas origin at the view's top-left.

use crate::bridge::ScaleMode;

/// 2-D point / vector in pixels (or points where noted).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

impl std::ops::Add for Vec2 {
    type Output = Vec2;
    fn add(self, rhs: Vec2) -> Vec2 {
        Vec2::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl std::ops::Sub for Vec2 {
    type Output = Vec2;
    fn sub(self, rhs: Vec2) -> Vec2 {
        Vec2::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl std::ops::Mul<f32> for Vec2 {
    type Output = Vec2;
    fn mul(self, rhs: f32) -> Vec2 {
        Vec2::new(self.x * rhs, self.y * rhs)
    }
}

/// Axis-aligned rectangle (y down, like egui / screen coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub min: Vec2,
    pub max: Vec2,
}

impl Rect {
    pub fn from_min_size(min: Vec2, size: Vec2) -> Self {
        Self {
            min,
            max: Vec2::new(min.x + size.x, min.y + size.y),
        }
    }

    pub fn from_center_size(center: Vec2, size: Vec2) -> Self {
        let half = size * 0.5;
        Self {
            min: center - half,
            max: center + half,
        }
    }

    pub fn center(&self) -> Vec2 {
        Vec2::new(
            0.5 * (self.min.x + self.max.x),
            0.5 * (self.min.y + self.max.y),
        )
    }

    pub fn size(&self) -> Vec2 {
        Vec2::new(self.max.x - self.min.x, self.max.y - self.min.y)
    }

    pub fn width(&self) -> f32 {
        self.max.x - self.min.x
    }
}

/// Where the image plane lands in the canvas, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaneLayout {
    /// Source image size in image pixels.
    pub image_size: Vec2,
    /// `image_size` with width/height swapped for odd quarter turns.
    pub rotated_image_size: Vec2,
    /// Rotated display rectangle (the image's visible bounds).
    pub dest: Rect,
    /// Un-rotated rectangle the texture quad is built in, before rotating
    /// its corners about `pivot` by `angle`.
    pub unrotated_dest: Rect,
    /// Centre of `dest` (rotation pivot).
    pub pivot: Vec2,
    /// Clockwise quarter turns, 0..=3.
    pub rotation_steps: i32,
    /// `rotation_steps * PI / 2` radians (clockwise in screen coordinates).
    pub angle: f32,
    /// Display pixels per rotated source pixel (`dest.width / rotated.width`).
    pub effective_scale: f32,
}

/// Swap width/height for odd quarter turns (upstream
/// `rotated_image_size_for_display`).
pub fn rotated_image_size_for_display(img_size: Vec2, rotation_steps: i32) -> Vec2 {
    if rotation_steps.rem_euclid(4) % 2 != 0 {
        Vec2::new(img_size.y, img_size.x)
    } else {
        img_size
    }
}

/// Un-rotated draw rect that keeps the rotated display bounds' centre and
/// swaps its extents for odd quarter turns (upstream
/// `unrotated_draw_rect_for_display`).
pub fn unrotated_draw_rect_for_display(rotated_display_rect: Rect, rotation_steps: i32) -> Rect {
    let size = rotated_display_rect.size();
    let size = if rotation_steps.rem_euclid(4) % 2 != 0 {
        Vec2::new(size.y, size.x)
    } else {
        size
    };
    Rect::from_center_size(rotated_display_rect.center(), size)
}

/// Compute the image plane layout for one frame.
///
/// - `image_size`: source image size in image pixels.
/// - `rotation`: clockwise quarter turns (any `u8`, reduced mod 4).
/// - `zoom`: multiplier on the fit scale (`FitToWindow`) or physical screen
///   pixels per image pixel (`OriginalSize`); non-finite or non-positive
///   values fall back to 1.0.
/// - `pan`: logical points from the canvas centre (multiplied by
///   `pixels_per_point`).
/// - `canvas_px`: canvas size in physical pixels.
/// - `pixels_per_point`: physical pixels per logical point (`frame.scale()`).
///
/// Returns `None` for a zero-sized canvas or image (nothing to draw).
pub fn compute_plane_layout(
    image_size: Vec2,
    rotation: u8,
    scale_mode: ScaleMode,
    zoom: f32,
    pan: [f32; 2],
    canvas_px: Vec2,
    pixels_per_point: f32,
) -> Option<PlaneLayout> {
    if !(image_size.x > 0.0 && image_size.y > 0.0)
        || !image_size.x.is_finite()
        || !image_size.y.is_finite()
        || !(canvas_px.x > 0.0 && canvas_px.y > 0.0)
    {
        return None;
    }
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let zoom = if zoom.is_finite() && zoom > 0.0 { zoom } else { 1.0 };
    let pan_pt = Vec2::new(
        if pan[0].is_finite() { pan[0] } else { 0.0 },
        if pan[1].is_finite() { pan[1] } else { 0.0 },
    );
    let pan_px = pan_pt * ppp;

    let rotation_steps = i32::from(rotation % 4);
    let rotated_image_size = rotated_image_size_for_display(image_size, rotation_steps);
    let canvas_center = canvas_px * 0.5;

    // Upstream `compute_display_rect`, in physical pixels:
    // - FitToWindow: `disp_pt = rotated * fit * zoom`; `* ppp` == same in px.
    // - OriginalSize: `disp_pt = rotated * zoom / ppp`; `* ppp` == `rotated * zoom`.
    let (disp, center) = match scale_mode {
        ScaleMode::FitToWindow => {
            let scale = if rotated_image_size.x > 0.1 && rotated_image_size.y > 0.1 {
                (canvas_px.x / rotated_image_size.x).min(canvas_px.y / rotated_image_size.y) * zoom
            } else {
                zoom
            };
            (rotated_image_size * scale, canvas_center + pan_px)
        }
        ScaleMode::OriginalSize => (rotated_image_size * zoom, canvas_center + pan_px),
    };

    let dest = Rect::from_center_size(center, disp);
    let unrotated_dest = unrotated_draw_rect_for_display(dest, rotation_steps);
    let effective_scale = if rotated_image_size.x > 0.0 {
        dest.width() / rotated_image_size.x
    } else {
        0.0
    };

    Some(PlaneLayout {
        image_size,
        rotated_image_size,
        dest,
        unrotated_dest,
        pivot: dest.center(),
        rotation_steps,
        angle: rotation_steps as f32 * (std::f32::consts::PI / 2.0),
        effective_scale,
    })
}

/// Four vertices of the image quad as `[ndc_x, ndc_y, u, v]` in clip space
/// (top-left, top-right, bottom-right, bottom-left of the texture), with the
/// corners of `layout.unrotated_dest` rotated clockwise about `layout.pivot`
/// by the quarter turns (exact, no trig).
pub fn quad_vertices(layout: &PlaneLayout, canvas_px: Vec2) -> Option<[[f32; 4]; 4]> {
    if !(canvas_px.x > 0.0 && canvas_px.y > 0.0) {
        return None;
    }
    let rect = layout.unrotated_dest;
    let pivot = layout.pivot;
    let corners = [
        (Vec2::new(rect.min.x, rect.min.y), [0.0, 0.0]),
        (Vec2::new(rect.max.x, rect.min.y), [1.0, 0.0]),
        (Vec2::new(rect.max.x, rect.max.y), [1.0, 1.0]),
        (Vec2::new(rect.min.x, rect.max.y), [0.0, 1.0]),
    ];
    let mut out = [[0.0f32; 4]; 4];
    for (i, (corner, uv)) in corners.into_iter().enumerate() {
        let d = corner - pivot;
        // Screen coordinates: x right, y down; positive angle turns clockwise.
        let r = match layout.rotation_steps.rem_euclid(4) {
            0 => d,
            1 => Vec2::new(-d.y, d.x),
            2 => Vec2::new(-d.x, -d.y),
            _ => Vec2::new(d.y, -d.x),
        };
        let p = pivot + r;
        let ndc_x = p.x / canvas_px.x * 2.0 - 1.0;
        let ndc_y = 1.0 - p.y / canvas_px.y * 2.0;
        if !ndc_x.is_finite() || !ndc_y.is_finite() {
            return None;
        }
        out[i] = [ndc_x, ndc_y, uv[0], uv[1]];
    }
    Some(out)
}

/// Triangle indices (two triangles, `u16`) for a quad of [`quad_vertices`].
pub const QUAD_INDICES: [u16; 6] = [0, 1, 2, 0, 2, 3];

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn rotated_size_swaps_only_for_quarter_turns() {
        let size = Vec2::new(400.0, 200.0);
        assert_eq!(rotated_image_size_for_display(size, 0), size);
        assert_eq!(rotated_image_size_for_display(size, 1), Vec2::new(200.0, 400.0));
        assert_eq!(rotated_image_size_for_display(size, 2), size);
        assert_eq!(rotated_image_size_for_display(size, 3), Vec2::new(200.0, 400.0));
        assert_eq!(rotated_image_size_for_display(size, -1), Vec2::new(200.0, 400.0));
    }

    #[test]
    fn unrotated_rect_preserves_rotated_bounds() {
        let rotated = Rect::from_center_size(Vec2::new(100.0, 80.0), Vec2::new(40.0, 120.0));
        let q = unrotated_draw_rect_for_display(rotated, 1);
        assert_eq!(q.center(), rotated.center());
        assert_eq!(q.size(), Vec2::new(120.0, 40.0));
        assert_eq!(unrotated_draw_rect_for_display(rotated, 2), rotated);
    }

    #[test]
    fn fit_to_window_centres_and_scales() {
        // 400x200 image in a 1000x800 canvas: fit = 2.5 -> 1000x500 centred.
        let layout = compute_plane_layout(
            Vec2::new(400.0, 200.0),
            0,
            ScaleMode::FitToWindow,
            1.0,
            [0.0, 0.0],
            Vec2::new(1000.0, 800.0),
            1.0,
        )
        .unwrap();
        assert!(approx(layout.dest.min.x, 0.0));
        assert!(approx(layout.dest.min.y, 150.0));
        assert!(approx(layout.dest.width(), 1000.0));
        assert!(approx(layout.dest.size().y, 500.0));
        assert!(approx(layout.effective_scale, 2.5));
        assert_eq!(layout.unrotated_dest, layout.dest);
    }

    #[test]
    fn fit_zoom_and_pan_follow_upstream_rules() {
        // Zoom 2 about the canvas centre; pan in logical points scaled by ppp.
        let layout = compute_plane_layout(
            Vec2::new(400.0, 200.0),
            0,
            ScaleMode::FitToWindow,
            2.0,
            [10.0, -20.0],
            Vec2::new(1000.0, 800.0),
            2.0,
        )
        .unwrap();
        assert!(approx(layout.dest.size().x, 2000.0));
        assert!(approx(layout.dest.size().y, 1000.0));
        // centre = (500, 400) + pan_px(20, -40) = (520, 360)
        let c = layout.dest.center();
        assert!(approx(c.x, 520.0));
        assert!(approx(c.y, 360.0));
    }

    #[test]
    fn original_size_is_one_image_pixel_per_physical_pixel_at_zoom_one() {
        for ppp in [1.0f32, 1.5, 2.0] {
            let canvas = Vec2::new(1000.0 * ppp, 800.0 * ppp);
            let layout = compute_plane_layout(
                Vec2::new(400.0, 200.0),
                0,
                ScaleMode::OriginalSize,
                1.0,
                [0.0, 0.0],
                canvas,
                ppp,
            )
            .unwrap();
            assert!(approx(layout.dest.width(), 400.0));
            assert!(approx(layout.dest.size().y, 200.0));
            let c = layout.dest.center();
            assert!(approx(c.x, canvas.x * 0.5));
            assert!(approx(c.y, canvas.y * 0.5));

            // Zoom 2 = 2 physical pixels per image pixel.
            let zoomed = compute_plane_layout(
                Vec2::new(400.0, 200.0),
                0,
                ScaleMode::OriginalSize,
                2.0,
                [0.0, 0.0],
                canvas,
                ppp,
            )
            .unwrap();
            assert!(approx(zoomed.dest.width(), 800.0));
            assert!(approx(zoomed.dest.size().y, 400.0));
        }
    }

    #[test]
    fn rotation_swaps_dest_and_keeps_centre() {
        // 400x200, rotation 1 (CW), fit into 1000x800 -> rotated 200x400 fits at 2.
        let layout = compute_plane_layout(
            Vec2::new(400.0, 200.0),
            1,
            ScaleMode::FitToWindow,
            1.0,
            [0.0, 0.0],
            Vec2::new(1000.0, 800.0),
            1.0,
        )
        .unwrap();
        assert_eq!(layout.rotation_steps, 1);
        assert!(approx(layout.dest.width(), 400.0));
        assert!(approx(layout.dest.size().y, 800.0));
        assert!(approx(layout.dest.min.x, 300.0));
        assert!(approx(layout.dest.min.y, 0.0));
        assert!(approx(layout.unrotated_dest.size().x, 800.0));
        assert!(approx(layout.unrotated_dest.size().y, 400.0));
        let pivot = layout.pivot;
        assert!(approx(pivot.x, 500.0));
        assert!(approx(pivot.y, 400.0));
    }

    #[test]
    fn quad_rotation_matches_upstream_mesh() {
        // Upstream `sdr_texture_mesh_uses_shared_plane_rotation`: image 10x20,
        // rotation 1, dest 20x10 at (0,0) (ppp 1). Vertex 0 lands at (20, 0).
        let layout = compute_plane_layout(
            Vec2::new(10.0, 20.0),
            1,
            ScaleMode::FitToWindow,
            1.0,
            [0.0, 0.0],
            Vec2::new(20.0, 10.0),
            1.0,
        )
        .unwrap();
        assert!(approx(layout.dest.min.x, 0.0));
        assert!(approx(layout.dest.min.y, 0.0));
        assert!(approx(layout.unrotated_dest.min.x, 5.0));
        assert!(approx(layout.unrotated_dest.min.y, -5.0));
        let verts = quad_vertices(&layout, Vec2::new(20.0, 10.0)).unwrap();
        // Pixel (20, 0) in a 20x10 canvas -> NDC (1, 1).
        assert!(approx(verts[0][0], 1.0));
        assert!(approx(verts[0][1], 1.0));
        assert_eq!([verts[0][2], verts[0][3]], [0.0, 0.0]);
        // Rotated corners: the quad now fills the whole canvas.
        for v in verts {
            assert!(approx(v[0].abs(), 1.0));
            assert!(approx(v[1].abs(), 1.0));
        }
    }

    #[test]
    fn quad_ndc_maps_identity_fit() {
        let canvas = Vec2::new(1000.0, 800.0);
        let layout = compute_plane_layout(
            Vec2::new(400.0, 200.0),
            0,
            ScaleMode::FitToWindow,
            1.0,
            [0.0, 0.0],
            canvas,
            1.0,
        )
        .unwrap();
        let verts = quad_vertices(&layout, canvas).unwrap();
        // min = (0, 150), max = (1000, 650)
        assert!(approx(verts[0][0], -1.0));
        assert!(approx(verts[0][1], 0.625));
        assert!(approx(verts[1][0], 1.0));
        assert!(approx(verts[1][1], 0.625));
        assert!(approx(verts[2][0], 1.0));
        assert!(approx(verts[2][1], -0.625));
        assert!(approx(verts[3][0], -1.0));
        assert!(approx(verts[3][1], -0.625));
        assert_eq!([verts[2][2], verts[2][3]], [1.0, 1.0]);
        assert_eq!([verts[3][2], verts[3][3]], [0.0, 1.0]);
    }

    #[test]
    fn all_four_rotations_keep_the_dest_bounds() {
        for rot in 0..4u8 {
            let layout = compute_plane_layout(
                Vec2::new(300.0, 500.0),
                rot,
                ScaleMode::FitToWindow,
                1.5,
                [12.0, -7.0],
                Vec2::new(900.0, 700.0),
                1.0,
            )
            .unwrap();
            let verts = quad_vertices(&layout, Vec2::new(900.0, 700.0)).unwrap();
            // Back to pixels.
            let px: Vec<(f32, f32)> = verts
                .iter()
                .map(|v| ((v[0] + 1.0) * 0.5 * 900.0, (1.0 - v[1]) * 0.5 * 700.0))
                .collect();
            let min_x = px.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
            let max_x = px.iter().map(|p| p.0).fold(f32::NEG_INFINITY, f32::max);
            let min_y = px.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
            let max_y = px.iter().map(|p| p.1).fold(f32::NEG_INFINITY, f32::max);
            assert!(approx(min_x, layout.dest.min.x), "rot {rot} min_x");
            assert!(approx(max_x, layout.dest.max.x), "rot {rot} max_x");
            assert!(approx(min_y, layout.dest.min.y), "rot {rot} min_y");
            assert!(approx(max_y, layout.dest.max.y), "rot {rot} max_y");
        }
    }

    #[test]
    fn degenerate_inputs_do_not_draw() {
        assert!(compute_plane_layout(Vec2::new(0.0, 10.0), 0, ScaleMode::FitToWindow, 1.0, [0.0, 0.0], Vec2::new(10.0, 10.0), 1.0).is_none());
        assert!(compute_plane_layout(Vec2::new(10.0, 10.0), 0, ScaleMode::FitToWindow, 1.0, [0.0, 0.0], Vec2::new(0.0, 10.0), 1.0).is_none());
        assert!(compute_plane_layout(Vec2::new(f32::NAN, 10.0), 0, ScaleMode::FitToWindow, 1.0, [0.0, 0.0], Vec2::new(10.0, 10.0), 1.0).is_none());
        // Non-finite zoom / pan fall back to sane values instead of producing NaN vertices.
        let layout = compute_plane_layout(
            Vec2::new(100.0, 100.0),
            0,
            ScaleMode::FitToWindow,
            f32::NAN,
            [f32::INFINITY, 3.0],
            Vec2::new(200.0, 200.0),
            1.0,
        )
        .unwrap();
        let verts = quad_vertices(&layout, Vec2::new(200.0, 200.0)).unwrap();
        assert!(verts.iter().all(|v| v.iter().all(|c| c.is_finite())));
    }

    #[test]
    fn zero_scale_factor_does_not_divide_by_zero() {
        let layout = compute_plane_layout(
            Vec2::new(100.0, 50.0),
            0,
            ScaleMode::OriginalSize,
            1.0,
            [0.0, 0.0],
            Vec2::new(200.0, 100.0),
            0.0,
        )
        .unwrap();
        assert!(layout.dest.size().x.is_finite());
        assert!(approx(layout.dest.width(), 100.0));
    }
}