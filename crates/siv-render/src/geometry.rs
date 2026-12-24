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

/// Rotate `corners` (physical pixels in the un-rotated plane) clockwise
/// about the layout pivot by its quarter turns (exact, no trig).
fn rotate_corners(layout: &PlaneLayout, corners: [Vec2; 4]) -> [Vec2; 4] {
    let pivot = layout.pivot;
    let steps = layout.rotation_steps.rem_euclid(4);
    corners.map(|corner| {
        let d = corner - pivot;
        // Screen coordinates: x right, y down; positive angle turns clockwise.
        let r = match steps {
            0 => d,
            1 => Vec2::new(-d.y, d.x),
            2 => Vec2::new(-d.x, -d.y),
            _ => Vec2::new(d.y, -d.x),
        };
        pivot + r
    })
}

/// Rotated physical pixel corners -> `[ndc_x, ndc_y, u, v]` vertices, or `None`
/// for a degenerate canvas / non-finite coordinates.
fn rotated_quad_vertices(
    layout: &PlaneLayout,
    corners: [Vec2; 4],
    canvas_px: Vec2,
) -> Option<[[f32; 4]; 4]> {
    if !(canvas_px.x > 0.0 && canvas_px.y > 0.0) {
        return None;
    }
    let uvs = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let rotated = rotate_corners(layout, corners);
    let mut out = [[0.0f32; 4]; 4];
    for i in 0..4 {
        let p = rotated[i];
        let ndc_x = p.x / canvas_px.x * 2.0 - 1.0;
        let ndc_y = 1.0 - p.y / canvas_px.y * 2.0;
        if !ndc_x.is_finite() || !ndc_y.is_finite() {
            return None;
        }
        out[i] = [ndc_x, ndc_y, uvs[i][0], uvs[i][1]];
    }
    Some(out)
}

/// Four vertices of the image quad as `[ndc_x, ndc_y, u, v]` in clip space
/// (top-left, top-right, bottom-right, bottom-left of the texture), with the
/// corners of `layout.unrotated_dest` rotated clockwise about `layout.pivot`
/// by the quarter turns (exact, no trig).
pub fn quad_vertices(layout: &PlaneLayout, canvas_px: Vec2) -> Option<[[f32; 4]; 4]> {
    let rect = layout.unrotated_dest;
    let corners = [
        Vec2::new(rect.min.x, rect.min.y),
        Vec2::new(rect.max.x, rect.min.y),
        Vec2::new(rect.max.x, rect.max.y),
        Vec2::new(rect.min.x, rect.max.y),
    ];
    rotated_quad_vertices(layout, corners, canvas_px)
}

/// Pixel rectangle `[x0, y0, x1, y1]` of tile `(col, row)` for an image of
/// `image_size` pixels with tile grid pitch `tile_size` (same geometry as
/// upstream `tile_rect_for_dimensions`), or `None` when out of bounds.
pub fn tile_pixel_rect(
    image_size: [u32; 2],
    tile_size: u32,
    col: u32,
    row: u32,
) -> Option<[u32; 4]> {
    if tile_size == 0 || image_size[0] == 0 || image_size[1] == 0 {
        return None;
    }
    let x0 = col.checked_mul(tile_size)?;
    let y0 = row.checked_mul(tile_size)?;
    if x0 >= image_size[0] || y0 >= image_size[1] {
        return None;
    }
    let x1 = x0.saturating_add(tile_size).min(image_size[0]);
    let y1 = y0.saturating_add(tile_size).min(image_size[1]);
    Some([x0, y0, x1, y1])
}

/// Quad vertices for a tile whose source-pixel rectangle is `tile_rect_px`
/// (`[x0, y0, x1, y1]` in the image's pixels), mapped through the layout's
/// un-rotated destination rect and rotated like the full image. Also returns
/// the rotated tile's axis-aligned bounds `[min_x, min_y, max_x, max_y]` in
/// physical pixels for culling.
pub fn tile_quad_vertices(
    layout: &PlaneLayout,
    tile_rect_px: [u32; 4],
    canvas_px: Vec2,
) -> Option<([[f32; 4]; 4], [f32; 4])> {
    let image = layout.image_size;
    if !(image.x > 0.0 && image.y > 0.0) {
        return None;
    }
    let rect = layout.unrotated_dest;
    let size = rect.size();
    let map = |x: f32, y: f32| {
        Vec2::new(
            rect.min.x + (x / image.x) * size.x,
            rect.min.y + (y / image.y) * size.y,
        )
    };
    let (x0, y0, x1, y1) = (
        tile_rect_px[0] as f32,
        tile_rect_px[1] as f32,
        tile_rect_px[2] as f32,
        tile_rect_px[3] as f32,
    );
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let corners = [
        map(x0, y0),
        map(x1, y0),
        map(x1, y1),
        map(x0, y1),
    ];
    let verts = rotated_quad_vertices(layout, corners, canvas_px)?;
    let rotated = rotate_corners(layout, corners);
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in rotated {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    Some((verts, [min_x, min_y, max_x, max_y]))
}

/// Tile coordinates whose tiles overlap the canvas under `layout` (rotated
/// bounds intersection), for layout `image_size` with `tile_size` pitch.
/// Column-major `(col, row)` pairs. The engine can use this to request only
/// the visible tiles from its loader.
pub fn visible_tile_coords(
    layout: &PlaneLayout,
    image_size: [u32; 2],
    tile_size: u32,
    canvas_px: Vec2,
) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    if tile_size == 0 || image_size[0] == 0 || image_size[1] == 0 {
        return out;
    }
    // A layout built for another size cannot be tiled consistently.
    if (layout.image_size.x - image_size[0] as f32).abs() > 0.5
        || (layout.image_size.y - image_size[1] as f32).abs() > 0.5
    {
        return out;
    }
    let cols = image_size[0].div_ceil(tile_size);
    let rows = image_size[1].div_ceil(tile_size);
    for row in 0..rows {
        for col in 0..cols {
            let Some(rect) = tile_pixel_rect(image_size, tile_size, col, row) else {
                continue;
            };
            let Some((_, [min_x, min_y, max_x, max_y])) =
                tile_quad_vertices(layout, rect, canvas_px)
            else {
                continue;
            };
            if max_x > 0.0 && min_x < canvas_px.x && max_y > 0.0 && min_y < canvas_px.y {
                out.push((col, row));
            }
        }
    }
    out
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

    #[test]
    fn tile_rects_follow_upstream_grid() {
        // 1000x600 image, 256 px tiles -> 4 cols x 3 rows, edge tiles clipped.
        assert_eq!(tile_pixel_rect([1000, 600], 256, 0, 0), Some([0, 0, 256, 256]));
        assert_eq!(tile_pixel_rect([1000, 600], 256, 3, 0), Some([768, 0, 1000, 256]));
        assert_eq!(tile_pixel_rect([1000, 600], 256, 0, 2), Some([0, 512, 256, 600]));
        assert_eq!(tile_pixel_rect([1000, 600], 256, 4, 0), None);
        assert_eq!(tile_pixel_rect([1000, 600], 256, 0, 3), None);
        assert_eq!(tile_pixel_rect([1000, 600], 0, 0, 0), None);
        assert_eq!(tile_pixel_rect([1000, 600], 256, u32::MAX, u32::MAX), None);
    }

    #[test]
    fn tile_quads_partition_the_full_image_quad() {
        let image = [1000u32, 600];
        let layout = compute_plane_layout(
            Vec2::new(1000.0, 600.0),
            1,
            ScaleMode::FitToWindow,
            1.5,
            [20.0, -10.0],
            Vec2::new(900.0, 700.0),
            1.0,
        )
        .unwrap();
        let canvas = Vec2::new(900.0, 700.0);
        // Corner tiles of the rotated image land inside the full quad bounds.
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        for row in 0..3u32 {
            for col in 0..4u32 {
                let rect = tile_pixel_rect(image, 256, col, row).unwrap();
                let (verts, aabb) = tile_quad_vertices(&layout, rect, canvas).unwrap();
                assert!(verts.iter().all(|v| v.iter().all(|c| c.is_finite())));
                min_x = min_x.min(aabb[0]);
                max_x = max_x.max(aabb[2]);
            }
        }
        assert!(min_x >= layout.dest.min.x - 0.01);
        assert!(max_x <= layout.dest.max.x + 0.01);
        assert!(approx(min_x, layout.dest.min.x));
        assert!(approx(max_x, layout.dest.max.x));
        // The first tile's top-left UV sits at the top-left corner of the image quad.
        let (first, _) = tile_quad_vertices(&layout, [0, 0, 256, 256], canvas).unwrap();
        let full = quad_vertices(&layout, canvas).unwrap();
        assert_eq!([first[0][2], first[0][3]], [0.0, 0.0]);
        // Rotation 0: first tile corner equals full quad's first corner.
        let layout0 = compute_plane_layout(
            Vec2::new(1000.0, 600.0),
            0,
            ScaleMode::FitToWindow,
            1.0,
            [0.0, 0.0],
            canvas,
            1.0,
        )
        .unwrap();
        let (first0, _) = tile_quad_vertices(&layout0, [0, 0, 256, 256], canvas).unwrap();
        let full0 = quad_vertices(&layout0, canvas).unwrap();
        assert!(approx(first0[0][0], full0[0][0]) && approx(first0[0][1], full0[0][1]));
        assert!(!approx(full0[0][0], first0[0][0] + 10.0));
        let _ = full;
    }

    #[test]
    fn visible_tile_coords_cull_offscreen_tiles() {
        // 1024x1024, rotation 0, 1:1 fit into 512x512: only the 4 256-px tiles at
        // 1:1? Fit zooms the whole image into 512 -> all 16 tiles are visible.
        let image = [1024u32, 1024];
        let layout = compute_plane_layout(
            Vec2::new(1024.0, 1024.0),
            0,
            ScaleMode::FitToWindow,
            1.0,
            [0.0, 0.0],
            Vec2::new(512.0, 512.0),
            1.0,
        )
        .unwrap();
        let all = visible_tile_coords(&layout, image, 256, Vec2::new(512.0, 512.0));
        assert_eq!(all.len(), 16);

        // Zoom in 4x and pan right/down so only the top-left tile overlaps the canvas:
        // dest is 2048x2048 centred at (256+256*?, ...). pan by (-768,-768) px at ppp 1
        // puts dest.min at (-1024+256-768) = -1536 .. 512: only cols/rows whose
        // 512-px on-screen tiles overlap [0,512] remain, i.e. the last col and row.
        let zoomed = compute_plane_layout(
            Vec2::new(1024.0, 1024.0),
            0,
            ScaleMode::OriginalSize,
            2.0,
            [-768.0, -768.0],
            Vec2::new(512.0, 512.0),
            1.0,
        )
        .unwrap();
        let visible = visible_tile_coords(&zoomed, image, 256, Vec2::new(512.0, 512.0));
        assert_eq!(visible, vec![(3, 3)]);
    }
}