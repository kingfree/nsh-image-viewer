// SPDX-License-Identifier: GPL-3.0-only
//! GPU renderer for the image canvas.
//!
//! `CanvasRenderer` is a `nsh_gpu::GpuRenderer`: NSH runs it on the window
//! surface's render thread and composites the frames it draws into
//! `GpuFrame::target()` under the GPU view's children. The engine thread
//! (and worker threads) never touch wgpu; they push [`RenderCmd`]s through
//! [`CanvasBridge`] and wake the renderer with its `GpuWaker`.
//!
//! Implemented (SDR path): image and tile uploads in row bands within a
//! per-frame byte budget, fit-to-window / original-size layout, zoom, pan, 90°
//! rotation, linear / nearest sampling, sRGB encode into the BGRA8 or RGBA8
//! UNORM target, background clear, tiled drawing with an LRU tile cache, and
//! the events `renderer_ready`, `image_uploaded`, `tile_uploaded`,
//! `upload_rejected` and `frame_stats`.
//!
//! See `docs/CONTRACT-render.md` for the bridge contract. HDR tone-mapping,
//! transitions and compute jobs are the next milestones.

mod bridge;
mod geometry;
mod renderer;

pub use bridge::{
    CanvasBridge, FilterMode, ImageId, ImageUpload, RenderCmd, ScaleMode, Scene, TileUpload,
};
pub use geometry::{
    PlaneLayout, Rect, Vec2, compute_plane_layout, quad_vertices, tile_pixel_rect,
    tile_quad_vertices, visible_tile_coords,
};
pub use renderer::{
    CanvasRenderer, DEFAULT_BACKGROUND, DEFAULT_TILE_BUDGET_BYTES, DEFAULT_UPLOAD_BUDGET,
    SDR_UPLOAD_BUDGET_TIERS,
};