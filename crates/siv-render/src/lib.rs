// SPDX-License-Identifier: GPL-3.0-only
//! GPU renderer for the image canvas.
//!
//! `CanvasRenderer` is a `nsh_gpu::GpuRenderer`: NSH runs it on the window
//! surface's render thread and composites the frames it draws into
//! `GpuFrame::target()` under the GPU view's children. The engine thread
//! (and worker threads) never touch wgpu; they push [`RenderCmd`]s through
//! [`CanvasBridge`] and wake the renderer with its `GpuWaker`.
//!
//! Implemented: SDR image/tile and HDR plane/tile uploads in row bands within
//! a configurable per-frame byte budget (`recommend_upload_budget` tiers),
//! fit-to-window / original-size layout, zoom, pan, 90° rotation, linear /
//! nearest sampling, sRGB encode into the BGRA8 or RGBA8 UNORM target,
//! background clear, tiled drawing with a shared SDR+HDR LRU tile cache, HDR
//! float planes and tiles tone-mapped to SDR (upstream `SdrToneMap` path, live
//! EV / nits), two-texture transitions (8 styles) with internal snapshots for
//! tiled-only / HDR-only sides, GPU compute jobs (RAW demosaic, PSD/PSB layer
//! blend, ISO gain-map compose), an optional on-disk pipeline cache, and the
//! events `renderer_ready`, `image_uploaded`, `tile_uploaded`,
//! `hdr_tile_uploaded`, `upload_rejected`, `transition_start`,
//! `transition_end`, `job_done`, `job_failed` and `frame_stats`.
//!
//! See `docs/CONTRACT-render.md` for the bridge contract.

mod bridge;
mod geometry;
mod jobs;
mod pipeline_cache;
mod renderer;

pub use bridge::{
    CanvasBridge, DEFAULT_MAX_DISPLAY_NITS, DEFAULT_SDR_WHITE_NITS, FilterMode, GainMapComposeJob,
    GpuJob, GpuJobKind, HdrColorSpace, HdrImageUpload, HdrReference, HdrTileUpload, HdrTransfer,
    ImageId, ImageUpload, PsdBlendLayer, PsdLayerBlendJob, RawDemosaicJob, RenderCmd, ScaleMode,
    Scene, TileUpload, ToneMapSettings, TransitionStart, TransitionStyle, gain_map_weight,
};
pub use geometry::{
    PlaneLayout, Rect, Vec2, compute_plane_layout, quad_vertices, tile_pixel_rect,
    tile_quad_vertices, visible_tile_coords,
};
pub use pipeline_cache::{MAX_PIPELINE_CACHE_BYTES, PIPELINE_CACHE_ENV};
pub use renderer::{
    CanvasRenderer, DEFAULT_BACKGROUND, DEFAULT_JOB_BUDGET, DEFAULT_TILE_BUDGET_BYTES,
    DEFAULT_UPLOAD_BUDGET, SDR_UPLOAD_BUDGET_TIERS, TRANSITION_SNAPSHOT_MAX_SIDE,
    recommend_upload_budget,
};
