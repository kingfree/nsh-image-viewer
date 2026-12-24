// SPDX-License-Identifier: GPL-3.0-only
//! The canvas `GpuRenderer`: drains [`RenderCmd`]s, uploads SDR textures and
//! tiles on the render thread, and draws the image (or its visible tiles)
//! into `GpuFrame::target()`.
//!
//! Everything wgpu-side lives in [`GpuState`], rebuilt in `prepare` whenever
//! NSH opens a device (each window has its own device, and a surface's device
//! closes when it has no GPU views for a while). The CPU-side state (scene,
//! background, queued uploads) lives on [`CanvasRenderer`] and is only ever
//! touched on the render thread.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nsh_core::JsonValue;
use nsh_gpu::{GpuContext, GpuFrame, GpuRenderer, wgpu};
use serde_json::json;

use crate::bridge::{
    CanvasBridge, FilterMode, HdrImageUpload, ImageId, ImageUpload, RenderCmd, Scene, TileUpload,
    ToneMapSettings,
};
use crate::geometry::{self, PlaneLayout, QUAD_INDICES, Vec2};

/// Per-frame `queue.write_texture` budgets, mirroring upstream's 16/32/64 MiB
/// upload tiers (see `src/tile_cache.rs` / `src/hdr/renderer/upload.rs`). The
/// renderer starts at the lowest tier so one frame never blocks the render
/// thread for long; larger images upload in row bands over several frames.
pub const SDR_UPLOAD_BUDGET_TIERS: [usize; 3] = [16 << 20, 32 << 20, 64 << 20];

/// Default per-frame upload budget (16 MiB).
pub const DEFAULT_UPLOAD_BUDGET: usize = SDR_UPLOAD_BUDGET_TIERS[0];

/// Default GPU memory budget for resident tiles (least-recently-used tiles
/// are evicted above it, never tiles used by the current frame).
pub const DEFAULT_TILE_BUDGET_BYTES: usize = 256 << 20;

/// Default canvas clear colour (sRGB-encoded), a neutral dark grey.
pub const DEFAULT_BACKGROUND: [f32; 4] = [0.09, 0.09, 0.11, 1.0];

static NEXT_RENDERER_ID: AtomicU64 = AtomicU64::new(1);

/// Which texture an upload job fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UploadTarget {
    Image { id: ImageId },
    Tile { key: TileKey },
    HdrImage { id: ImageId },
}

/// A tile in the GPU tile cache. `tile_size` is the grid pitch in image
/// pixels, `(col, row)` the tile's place in that grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TileKey {
    id: ImageId,
    tile_size: u32,
    col: u32,
    row: u32,
}

/// An upload the renderer refused.
struct RejectedUpload {
    id: ImageId,
    reason: &'static str,
    tile: Option<[u32; 2]>,
}

/// The image canvas renderer (one per GPU view; rebuilt whenever NSH opens a
/// new device, so every GPU resource is created in `prepare`).
pub struct CanvasRenderer {
    bridge: CanvasBridge,
    /// Identifies this renderer instance in emitted events.
    instance_id: u64,

    // ---- CPU-side state (device independent) ----
    background: [f32; 4],
    scene: Scene,
    /// Images / tiles waiting to be uploaded (or partially uploaded) in row bands.
    pending_uploads: VecDeque<UploadJob>,
    /// Current HDR tone-map settings (applied to all HDR planes).
    tone_map: ToneMapSettings,
    /// HDR planes on the GPU need their uniform buffers rewritten.
    tone_map_dirty: bool,
    /// Per-frame upload byte budget.
    upload_budget: usize,
    /// GPU memory budget for resident tiles.
    tile_budget_bytes: usize,
    /// Counts rendered frames (including the first).
    frame_index: u64,
    /// `renderer_ready` has been emitted for the current device.
    ready: bool,
    /// Unsupported target format we already warned about.
    warned_format: Option<wgpu::TextureFormat>,

    // ---- GPU resources, rebuilt in `prepare` ----
    gpu: Option<GpuState>,
}

impl CanvasRenderer {
    pub fn new(bridge: CanvasBridge) -> Self {
        Self {
            bridge,
            instance_id: NEXT_RENDERER_ID.fetch_add(1, Ordering::Relaxed),
            background: DEFAULT_BACKGROUND,
            scene: Scene::default(),
            pending_uploads: VecDeque::new(),
            tone_map: ToneMapSettings::default(),
            tone_map_dirty: false,
            upload_budget: DEFAULT_UPLOAD_BUDGET,
            tile_budget_bytes: DEFAULT_TILE_BUDGET_BYTES,
            frame_index: 0,
            ready: false,
            warned_format: None,
            gpu: None,
        }
    }

    /// Override the per-frame upload byte budget (useful for tests and to
    /// probe the larger [`SDR_UPLOAD_BUDGET_TIERS`]).
    pub fn with_upload_budget(mut self, bytes: usize) -> Self {
        self.upload_budget = bytes.max(1);
        self
    }

    /// Override the GPU memory budget for resident tiles.
    pub fn with_tile_budget(mut self, bytes: usize) -> Self {
        self.tile_budget_bytes = bytes;
        self
    }

    /// The bridge this renderer drains.
    pub fn bridge(&self) -> &CanvasBridge {
        &self.bridge
    }

    /// Handle that schedules a frame from any thread (same as the bridge).
    pub fn request_redraw(&self) {
        self.bridge.wake();
    }
}

/// Process drained commands against the CPU state and the GPU registry;
/// rejected uploads are reported in `rejected`. A free function so the
/// renderer can lend its disjoint fields while keeping `gpu` mutably borrowed.
fn apply_commands(
    cmds: Vec<RenderCmd>,
    background: &mut [f32; 4],
    scene: &mut Scene,
    pending_uploads: &mut VecDeque<UploadJob>,
    tone_map: &mut ToneMapSettings,
    tone_map_dirty: &mut bool,
    gpu: &mut GpuState,
    rejected: &mut Vec<RejectedUpload>,
) {
    for cmd in cmds {
        match cmd {
            RenderCmd::SetBackground(color) => {
                *background = [
                    sanitize_unit(color[0], DEFAULT_BACKGROUND[0]),
                    sanitize_unit(color[1], DEFAULT_BACKGROUND[1]),
                    sanitize_unit(color[2], DEFAULT_BACKGROUND[2]),
                    sanitize_unit(color[3], DEFAULT_BACKGROUND[3]),
                ];
            }
            RenderCmd::SetScene(next) => *scene = sanitize_scene(next),
            RenderCmd::Redraw => {}
            RenderCmd::UploadImage(upload) => {
                match validate_upload(&upload, gpu.max_texture_side) {
                    Ok(()) => {
                        let target = UploadTarget::Image { id: upload.id };
                        // A newer upload for the same id supersedes any
                        // queued one; the old GPU texture (if any) stays
                        // drawn until the new upload completes.
                        pending_uploads.retain(|job| job.target != target);
                        pending_uploads.push_back(UploadJob::new(
                            target,
                            upload.width,
                            upload.height,
                            upload.pixels,
                        ));
                    }
                    Err(reason) => rejected.push(RejectedUpload {
                        id: upload.id,
                        reason,
                        tile: None,
                    }),
                }
            }
            RenderCmd::UploadTile(tile) => {
                match validate_tile(&tile, gpu.max_texture_side) {
                    Ok(()) => {
                        let key = TileKey {
                            id: tile.id,
                            tile_size: tile.tile_size,
                            col: tile.col,
                            row: tile.row,
                        };
                        let target = UploadTarget::Tile { key };
                        // A new grid pitch for an image invalidates tiles of
                        // other pitches (resident and queued).
                        gpu.retain_tiles(|k| !(k.id == tile.id && k.tile_size != tile.tile_size));
                        pending_uploads.retain(|job| match job.target {
                            UploadTarget::Tile { key: queued } => {
                                queued != key
                                    && !(queued.id == tile.id
                                        && queued.tile_size != tile.tile_size)
                            }
                            UploadTarget::Image { .. } | UploadTarget::HdrImage { .. } => true,
                        });
                        pending_uploads.push_back(UploadJob::new(
                            target,
                            tile.width,
                            tile.height,
                            tile.pixels,
                        ));
                    }
                    Err(reason) => rejected.push(RejectedUpload {
                        id: tile.id,
                        reason,
                        tile: Some([tile.col, tile.row]),
                    }),
                }
            }
            RenderCmd::UploadHdrImage(upload) => {
                match validate_hdr_upload(&upload, gpu.max_texture_side) {
                    Ok(()) => {
                        let id = upload.id;
                        let meta = HdrMeta::from_upload(&upload);
                        let target = UploadTarget::HdrImage { id };
                        pending_uploads.retain(|job| job.target != target);
                        pending_uploads.push_back(UploadJob::new_hdr(
                            target,
                            upload.width,
                            upload.height,
                            upload.pixels,
                            meta,
                        ));
                    }
                    Err(reason) => rejected.push(RejectedUpload {
                        id: upload.id,
                        reason,
                        tile: None,
                    }),
                }
            }
            RenderCmd::SetToneMap(settings) => {
                *tone_map = sanitize_tone_map(settings);
                *tone_map_dirty = true;
            }
            RenderCmd::DropImage(id) => {
                pending_uploads.retain(|job| match job.target {
                    UploadTarget::Image { id: queued } => queued != id,
                    UploadTarget::Tile { key } => key.id != id,
                    UploadTarget::HdrImage { id: queued } => queued != id,
                });
                gpu.images.remove(&id);
                gpu.hdr_images.remove(&id);
                gpu.retain_tiles(|k| k.id != id);
            }
            RenderCmd::ClearImages => {
                pending_uploads.clear();
                gpu.images.clear();
                gpu.hdr_images.clear();
                gpu.retain_tiles(|_| false);
            }
        }
    }
}

impl GpuRenderer for CanvasRenderer {
    fn prepare(&mut self, cx: &GpuContext<'_>) {
        self.gpu = Some(GpuState::new(cx.device(), self.tile_budget_bytes));
        // Whatever was uploaded before belonged to the previous device (or
        // this is a fresh renderer): the engine must resend its state.
        self.ready = false;
        self.warned_format = None;
        self.bridge.set_waker(cx.waker());
    }

    fn animating(&self) -> bool {
        // Static SDR scenes only change when commands arrive or the view is
        // resized; they never need per-display-frame renders.
        false
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        let width = frame.width();
        let height = frame.height();
        if width == 0 || height == 0 {
            // Nothing to draw into; NSH does not normally call render for a
            // collapsed view, but never panic on a zero-size frame.
            return;
        }
        let scale = frame.scale();
        let format = frame.format();
        self.frame_index = self.frame_index.wrapping_add(1);
        let frame_index = self.frame_index;

        // Lazily build GPU state if `prepare` never ran (defensive only:
        // NSH always calls `prepare` before the first frame).
        if self.gpu.is_none() {
            self.gpu = Some(GpuState::new(frame.device(), self.tile_budget_bytes));
            self.ready = false;
        }

        // ---- 1. Drain commands ----
        let cmds = self.bridge.take_pending();
        let mut rejected: Vec<RejectedUpload> = Vec::new();
        let gpu = self.gpu.as_mut().expect("GPU state initialised above");
        gpu.ensure_pipeline(frame.device(), format);
        apply_commands(
            cmds,
            &mut self.background,
            &mut self.scene,
            &mut self.pending_uploads,
            &mut self.tone_map,
            &mut self.tone_map_dirty,
            gpu,
            &mut rejected,
        );

        // ---- 2. Upload pending images / tiles within this frame's budget ----
        let budget = self.upload_budget.max(1);
        let upload_stats = drain_uploads(
            gpu,
            &mut self.pending_uploads,
            frame.device(),
            frame.queue(),
            budget,
            frame_index,
            &self.tone_map,
        );
        // Tone-map settings changed: rewrite the uniform of every resident
        // HDR plane (same frame, before its draw).
        if self.tone_map_dirty {
            for image in gpu.hdr_images.values() {
                let uniform = image.uniform(&self.tone_map);
                frame
                    .queue()
                    .write_buffer(&image.uniform_buf, 0, bytemuck::bytes_of(&uniform));
            }
            self.tone_map_dirty = false;
        }
        let pending_uploads = self.pending_uploads.len();
        let pending_upload_bytes: usize = self
            .pending_uploads
            .iter()
            .map(UploadJob::remaining_bytes)
            .sum();

        // ---- 3. Plan the quads (full texture and/or visible tiles) ----
        let canvas_px = Vec2::new(width as f32, height as f32);
        let planned = plan_quads(
            self.gpu.as_ref().expect("GPU state present"),
            &self.scene,
            canvas_px,
            scale,
        );

        // ---- 4. Mark used tiles, evict stale ones, write vertices ----
        let drawn = !planned.is_empty();
        let tiles_drawn = planned
            .iter()
            .filter(|q| matches!(q.bind, BindRef::Tile(_)))
            .count();
        if drawn {
            {
                let gpu = self.gpu.as_mut().expect("GPU state present");
                for quad in &planned {
                    if let BindRef::Tile(key) = quad.bind
                        && let Some(tile) = gpu.tiles.get_mut(&key)
                    {
                        tile.last_used_frame = frame_index;
                    }
                }
                gpu.evict_tiles(frame_index);
                gpu.ensure_vertex_capacity(frame.device(), planned.len() as u32);
                let mut verts: Vec<[f32; 4]> = Vec::with_capacity(planned.len() * 4);
                for quad in &planned {
                    verts.extend_from_slice(&quad.verts);
                }
                frame
                    .queue()
                    .write_buffer(&gpu.vertex_buf, 0, bytemuck::cast_slice(&verts));
            }
        }

        // ---- 5. Clear + draw into the frame target ----
        let target = frame.target().clone();
        let bg = self.background;
        let filter_index = filter_index(self.scene.filter);
        let pipeline_ready = self
            .gpu
            .as_ref()
            .is_some_and(|gpu| gpu.pipelines.contains_key(&format));
        if !pipeline_ready && self.warned_format != Some(format) {
            self.warned_format = Some(format);
            log::warn!("siv-render: unsupported target format {format:?}; clearing only");
        }
        {
            let gpu = self.gpu.as_ref().expect("GPU state present");
            let mut pass = frame.encoder().begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("siv-canvas"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: bg[0] as f64,
                            g: bg[1] as f64,
                            b: bg[2] as f64,
                            a: bg[3] as f64,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if drawn {
                pass.set_vertex_buffer(0, gpu.vertex_buf.slice(..));
                pass.set_index_buffer(gpu.index_buf.slice(..), wgpu::IndexFormat::Uint16);
                for (i, quad) in planned.iter().enumerate() {
                    let base_vertex = (i as i32) * 4;
                    match quad.bind {
                        BindRef::Hdr(id) => {
                            if let (Some(pipeline), Some(image)) =
                                (gpu.hdr_pipelines.get(&format), gpu.hdr_images.get(&id))
                            {
                                pass.set_pipeline(pipeline);
                                pass.set_bind_group(0, &image.bind_group, &[]);
                                pass.draw_indexed(
                                    0..QUAD_INDICES.len() as u32,
                                    base_vertex,
                                    0..1,
                                );
                            }
                        }
                        BindRef::Full(id) => {
                            if let (Some(pipeline), Some(image)) =
                                (gpu.pipelines.get(&format), gpu.images.get(&id))
                            {
                                pass.set_pipeline(pipeline);
                                pass.set_bind_group(0, &image.bind_groups[filter_index], &[]);
                                pass.draw_indexed(
                                    0..QUAD_INDICES.len() as u32,
                                    base_vertex,
                                    0..1,
                                );
                            }
                        }
                        BindRef::Tile(key) => {
                            if let (Some(pipeline), Some(tile)) =
                                (gpu.pipelines.get(&format), gpu.tiles.get(&key))
                            {
                                pass.set_pipeline(pipeline);
                                pass.set_bind_group(0, &tile.image.bind_groups[filter_index], &[]);
                                pass.draw_indexed(
                                    0..QUAD_INDICES.len() as u32,
                                    base_vertex,
                                    0..1,
                                );
                            }
                        }
                    }
                }
            }
        }

        // ---- 6. Events ----
        let format_label = format!("{format:?}");
        if !self.ready {
            self.ready = true;
            frame.emit(
                "renderer_ready",
                json!({
                    "renderer": self.instance_id,
                    "width": width,
                    "height": height,
                    "scale": scale,
                    "format": format_label,
                    "upload_budget": self.upload_budget,
                }),
            );
        }
        for rejected_upload in &rejected {
            let mut data = json!({
                "image": rejected_upload.id,
                "reason": rejected_upload.reason,
            });
            if let Some(tile) = rejected_upload.tile {
                data["tile"] = json!([tile[0], tile[1]]);
            }
            frame.emit("upload_rejected", data);
        }
        {
            let gpu = self.gpu.as_ref().expect("GPU state present");
            for completed in &upload_stats.completed {
                match *completed {
                    UploadTarget::Image { id } => {
                        if let Some(image) = gpu.images.get(&id) {
                            frame.emit(
                                "image_uploaded",
                                json!({ "image": id, "width": image.width, "height": image.height, "hdr": false }),
                            );
                        }
                    }
                    UploadTarget::HdrImage { id } => {
                        if let Some(image) = gpu.hdr_images.get(&id) {
                            frame.emit(
                                "image_uploaded",
                                json!({ "image": id, "width": image.width, "height": image.height, "hdr": true }),
                            );
                        }
                    }
                    UploadTarget::Tile { key } => {
                        if let Some(tile) = gpu.tiles.get(&key) {
                            frame.emit(
                                "tile_uploaded",
                                json!({
                                    "image": key.id,
                                    "tile_size": key.tile_size,
                                    "col": key.col,
                                    "row": key.row,
                                    "width": tile.image.width,
                                    "height": tile.image.height,
                                }),
                            );
                        }
                    }
                }
            }
        }
        let image_json = match self.scene.image {
            Some(id) => json!(id),
            None => JsonValue::Null,
        };
        let drawn_image = drawn && pipeline_ready;
        let (tiles_resident, tile_bytes, hdr_drawn) = {
            let gpu = self.gpu.as_ref().expect("GPU state present");
            (
                gpu.tiles.len(),
                gpu.tile_bytes,
                self.scene
                    .image
                    .is_some_and(|id| gpu.hdr_images.contains_key(&id)),
            )
        };
        frame.emit(
            "frame_stats",
            json!({
                "frame": frame_index,
                "renderer": self.instance_id,
                "width": width,
                "height": height,
                "scale": scale,
                "format": format_label,
                "image": image_json,
                "drawn": drawn_image,
                "uploads": upload_stats.images_completed,
                "tiles_uploaded": upload_stats.tiles_completed,
                "upload_chunks": upload_stats.chunks,
                "upload_bytes": upload_stats.bytes as u64,
                "pending_uploads": pending_uploads,
                "pending_upload_bytes": pending_upload_bytes as u64,
                "tiles_drawn": tiles_drawn,
                "tiles_resident": tiles_resident,
                "tile_bytes": tile_bytes as u64,
                "hdr": hdr_drawn,
                "exposure_ev": self.tone_map.exposure_ev,
                "zoom": self.scene.zoom,
                "rotation": self.scene.rotation,
                "animating": false,
            }),
        );

        // ---- 7. More bands to upload: ask for another frame ----
        if pending_uploads > 0 {
            self.bridge.wake();
        }
    }
}

fn sanitize_unit(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        fallback
    }
}

fn sanitize_scene(scene: Scene) -> Scene {
    let scale_mode = scene.scale_mode;
    let image = scene.image;
    let filter = scene.filter;
    let source_size = scene
        .source_size
        .filter(|size| size[0] > 0 && size[1] > 0);
    Scene {
        image,
        scale_mode,
        zoom: if scene.zoom.is_finite() && scene.zoom > 0.0 {
            scene.zoom
        } else {
            1.0
        },
        pan: [
            if scene.pan[0].is_finite() { scene.pan[0] } else { 0.0 },
            if scene.pan[1].is_finite() { scene.pan[1] } else { 0.0 },
        ],
        rotation: scene.rotation % 4,
        filter,
        source_size,
    }
}

fn sanitize_tone_map(settings: ToneMapSettings) -> ToneMapSettings {
    let defaults = ToneMapSettings::default();
    ToneMapSettings {
        exposure_ev: if settings.exposure_ev.is_finite() {
            settings.exposure_ev.clamp(-20.0, 20.0)
        } else {
            defaults.exposure_ev
        },
        sdr_white_nits: if settings.sdr_white_nits.is_finite() && settings.sdr_white_nits > 0.0 {
            settings.sdr_white_nits
        } else {
            defaults.sdr_white_nits
        },
        max_display_nits: if settings.max_display_nits.is_finite() && settings.max_display_nits > 0.0
        {
            settings.max_display_nits
        } else {
            defaults.max_display_nits
        },
    }
}

fn validate_hdr_upload(upload: &HdrImageUpload, max_texture_side: u32) -> Result<(), &'static str> {
    if upload.width == 0 || upload.height == 0 {
        return Err("empty");
    }
    let expected = (upload.width as usize)
        .checked_mul(upload.height as usize)
        .and_then(|n| n.checked_mul(4));
    if expected != Some(upload.pixels.len()) {
        return Err("size_mismatch");
    }
    if upload.width > max_texture_side || upload.height > max_texture_side {
        return Err("too_large");
    }
    Ok(())
}

fn validate_upload(upload: &ImageUpload, max_texture_side: u32) -> Result<(), &'static str> {
    if upload.width == 0 || upload.height == 0 {
        return Err("empty");
    }
    let expected = (upload.width as usize)
        .checked_mul(upload.height as usize)
        .and_then(|n| n.checked_mul(4));
    if expected != Some(upload.pixels.len()) {
        return Err("size_mismatch");
    }
    if upload.width > max_texture_side || upload.height > max_texture_side {
        return Err("too_large");
    }
    Ok(())
}

fn validate_tile(tile: &TileUpload, max_texture_side: u32) -> Result<(), &'static str> {
    if tile.width == 0 || tile.height == 0 || tile.tile_size == 0 {
        return Err("empty");
    }
    let expected = (tile.width as usize)
        .checked_mul(tile.height as usize)
        .and_then(|n| n.checked_mul(4));
    if expected != Some(tile.pixels.len()) {
        return Err("size_mismatch");
    }
    if tile.width > tile.tile_size || tile.height > tile.tile_size {
        return Err("size_mismatch");
    }
    if tile.width > max_texture_side || tile.height > max_texture_side {
        return Err("too_large");
    }
    if tile.col.checked_mul(tile.tile_size).is_none()
        || tile.row.checked_mul(tile.tile_size).is_none()
    {
        return Err("too_large");
    }
    Ok(())
}

fn filter_index(filter: FilterMode) -> usize {
    match filter {
        FilterMode::Linear => 0,
        FilterMode::Nearest => 1,
    }
}

// ---------------------------------------------------------------------------
// Quad planning (full texture + visible tiles)
// ---------------------------------------------------------------------------

enum BindRef {
    Full(ImageId),
    Tile(TileKey),
    Hdr(ImageId),
}

struct PlannedQuad {
    bind: BindRef,
    verts: [[f32; 4]; 4],
}

/// Full source size for layout: the scene's `source_size` override, else the
/// full texture's dimensions, else the extent covered by resident tiles.
fn source_size_for(gpu: &GpuState, scene: &Scene, id: ImageId) -> Option<[u32; 2]> {
    if let Some(size) = scene.source_size {
        return Some(size);
    }
    if let Some(image) = gpu.hdr_images.get(&id) {
        return Some([image.width, image.height]);
    }
    if let Some(image) = gpu.images.get(&id) {
        return Some([image.width, image.height]);
    }
    let mut acc: Option<[u32; 2]> = None;
    for key in gpu.tiles.keys().filter(|k| k.id == id) {
        let Some(tile) = gpu.tiles.get(key) else {
            continue;
        };
        let x = key.col.saturating_mul(key.tile_size).saturating_add(tile.image.width);
        let y = key.row.saturating_mul(key.tile_size).saturating_add(tile.image.height);
        acc = Some(match acc {
            Some(prev) => [prev[0].max(x), prev[1].max(y)],
            None => [x, y],
        });
    }
    acc
}

/// Plan every quad to draw for `scene`: the full texture (if resident) as the
/// base, then the visible tiles of the image (if any) on top, in grid order.
fn plan_quads(
    gpu: &GpuState,
    scene: &Scene,
    canvas_px: Vec2,
    scale: f32,
) -> Vec<PlannedQuad> {
    let mut planned = Vec::new();
    let Some(id) = scene.image else {
        return planned;
    };
    let Some([iw, ih]) = source_size_for(gpu, scene, id) else {
        return planned;
    };
    let Some(layout): Option<PlaneLayout> = geometry::compute_plane_layout(
        Vec2::new(iw as f32, ih as f32),
        scene.rotation,
        scene.scale_mode,
        scene.zoom,
        scene.pan,
        canvas_px,
        scale,
    ) else {
        return planned;
    };

    let full = gpu.images.get(&id);
    // An HDR float plane takes precedence over an SDR texture of the same id.
    if gpu.hdr_images.contains_key(&id) {
        if let Some(verts) = geometry::quad_vertices(&layout, canvas_px) {
            planned.push(PlannedQuad {
                bind: BindRef::Hdr(id),
                verts,
            });
        }
    } else if full.is_some()
        && let Some(verts) = geometry::quad_vertices(&layout, canvas_px)
    {
        planned.push(PlannedQuad {
            bind: BindRef::Full(id),
            verts,
        });
    }

    // Tiles are used when the scene declares a source size (tiled images,
    // optionally with a full preview underneath) or when there is no full
    // texture at all.
    let use_tiles = scene.source_size.is_some() || full.is_none();
    if use_tiles {
        let mut keys: Vec<TileKey> = gpu.tiles.keys().copied().filter(|k| k.id == id).collect();
        keys.sort_unstable_by_key(|k| (k.row, k.col, k.tile_size));
        for key in keys {
            let Some(tile) = gpu.tiles.get(&key) else {
                continue;
            };
            let Some(grid_rect) = geometry::tile_pixel_rect([iw, ih], key.tile_size, key.col, key.row)
            else {
                continue;
            };
            // Anchor the tile at its grid cell, clipped to the image bounds
            // and to what was actually uploaded.
            let x0 = grid_rect[0];
            let y0 = grid_rect[1];
            let x1 = x0.saturating_add(tile.image.width).min(iw);
            let y1 = y0.saturating_add(tile.image.height).min(ih);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let Some((verts, aabb)) =
                geometry::tile_quad_vertices(&layout, [x0, y0, x1, y1], canvas_px)
            else {
                continue;
            };
            if aabb[2] <= 0.0 || aabb[0] >= canvas_px.x || aabb[3] <= 0.0 || aabb[1] >= canvas_px.y {
                continue;
            }
            planned.push(PlannedQuad {
                bind: BindRef::Tile(key),
                verts,
            });
        }
    }
    planned
}

// ---------------------------------------------------------------------------
// GPU state (everything here dies with the device)
// ---------------------------------------------------------------------------

struct GpuState {
    bind_group_layout: wgpu::BindGroupLayout,
    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    /// SDR pipelines per target format (Bgra8Unorm on Windows, Rgba8Unorm elsewhere).
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    /// HDR float-plane bind group layout (texture + tone-map uniform).
    hdr_bind_group_layout: wgpu::BindGroupLayout,
    hdr_pipeline_layout: wgpu::PipelineLayout,
    /// HDR tone-map pipelines per target format.
    hdr_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    /// `[0]` = linear, `[1]` = nearest.
    samplers: [wgpu::Sampler; 2],
    vertex_buf: wgpu::Buffer,
    /// Quad capacity of `vertex_buf` (4 vertices per quad).
    vertex_capacity_quads: u32,
    index_buf: wgpu::Buffer,
    /// Full textures (non-tiled images, and previews for tiled ones).
    images: HashMap<ImageId, GpuImage>,
    /// Tiles of tiled images.
    tiles: HashMap<TileKey, GpuTile>,
    tile_bytes: usize,
    tile_budget_bytes: usize,
    /// HDR float planes (Rgba32Float) with their tone-map uniforms.
    hdr_images: HashMap<ImageId, GpuHdrImage>,
    max_texture_side: u32,
}

struct GpuImage {
    width: u32,
    height: u32,
    /// Keeps the texture alive; bind groups hold views of it.
    _texture: wgpu::Texture,
    /// `[0]` = linear bind group, `[1]` = nearest bind group.
    bind_groups: [wgpu::BindGroup; 2],
}

impl GpuImage {
    fn bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

struct GpuTile {
    image: GpuImage,
    last_used_frame: u64,
}

/// Input colour metadata of an HDR plane (shader `ToneMapSettings` fields).
#[derive(Debug, Clone, Copy)]
struct HdrMeta {
    color_space: u32,
    transfer: u32,
    reference: u32,
    grade_clamp: u32,
}

impl HdrMeta {
    fn from_upload(upload: &HdrImageUpload) -> Self {
        Self {
            color_space: upload.color_space as u32,
            transfer: upload.transfer as u32,
            reference: upload.reference as u32,
            grade_clamp: u32::from(upload.sdr_grade_clamp),
        }
    }
}

/// Must match `ToneMapSettings` in `hdr.wgsl` (48 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct HdrToneMapUniform {
    exposure_ev: f32,
    sdr_white_nits: f32,
    max_display_nits: f32,
    alpha: f32,
    input_color_space: u32,
    input_transfer_function: u32,
    input_reference: u32,
    sdr_grade_clamp: u32,
    uv_min: [f32; 2],
    uv_max: [f32; 2],
}

const _: () = assert!(std::mem::size_of::<HdrToneMapUniform>() == 48);

struct GpuHdrImage {
    width: u32,
    height: u32,
    /// Keeps the Rgba32Float texture alive; the bind group holds a view of it.
    _texture: wgpu::Texture,
    uniform_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    meta: HdrMeta,
}

impl GpuHdrImage {
    fn uniform(&self, settings: &ToneMapSettings) -> HdrToneMapUniform {
        HdrToneMapUniform {
            exposure_ev: settings.exposure_ev,
            sdr_white_nits: settings.sdr_white_nits,
            max_display_nits: settings.max_display_nits,
            alpha: 1.0,
            input_color_space: self.meta.color_space,
            input_transfer_function: self.meta.transfer,
            input_reference: self.meta.reference,
            sdr_grade_clamp: self.meta.grade_clamp,
            uv_min: [0.0, 0.0],
            uv_max: [1.0, 1.0],
        }
    }
}

impl GpuState {
    fn new(device: &wgpu::Device, tile_budget_bytes: usize) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("siv-canvas-sdr"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("sdr.wgsl"))),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("siv-canvas-sdr"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("siv-canvas-sdr"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let mut pipelines = HashMap::new();
        for format in [
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Rgba8Unorm,
        ] {
            pipelines.insert(
                format,
                create_pipeline(
                    device,
                    &pipeline_layout,
                    &shader,
                    format,
                    SDR_BLEND,
                ),
            );
        }
        let hdr_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("siv-canvas-hdr"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("hdr.wgsl"))),
        });
        let hdr_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("siv-canvas-hdr"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            // Rgba32Float is not filterable: the shader loads texels.
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
        let hdr_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("siv-canvas-hdr"),
            bind_group_layouts: &[Some(&hdr_bind_group_layout)],
            immediate_size: 0,
        });
        let mut hdr_pipelines = HashMap::new();
        for format in [
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Rgba8Unorm,
        ] {
            hdr_pipelines.insert(
                format,
                create_pipeline(
                    device,
                    &hdr_pipeline_layout,
                    &hdr_shader,
                    format,
                    // Upstream tone-map pipeline blends straight (non-premultiplied)
                    // encoded colour with ALPHA_BLENDING; match it.
                    wgpu::BlendState::ALPHA_BLENDING,
                ),
            );
        }
        let sampler = |label: &str, filter: wgpu::FilterMode| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                ..Default::default()
            })
        };
        let samplers = [
            sampler("siv-canvas-linear", wgpu::FilterMode::Linear),
            sampler("siv-canvas-nearest", wgpu::FilterMode::Nearest),
        ];

        const INITIAL_QUAD_CAPACITY: u32 = 16;
        let vertex_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("siv-canvas-quad-vertices"),
            size: u64::from(INITIAL_QUAD_CAPACITY)
                * 4
                * std::mem::size_of::<[f32; 4]>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let index_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("siv-canvas-quad-indices"),
            size: std::mem::size_of_val(&QUAD_INDICES) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: true,
        });
        {
            let mut view = index_buf
                .slice(..)
                .get_mapped_range_mut()
                .expect("a buffer mapped at creation maps its whole range");
            view.copy_from_slice(bytemuck::cast_slice(&QUAD_INDICES));
        }
        index_buf.unmap();

        Self {
            bind_group_layout,
            shader,
            pipeline_layout,
            pipelines,
            hdr_bind_group_layout,
            hdr_pipeline_layout,
            hdr_pipelines,
            samplers,
            vertex_buf,
            vertex_capacity_quads: INITIAL_QUAD_CAPACITY,
            index_buf,
            images: HashMap::new(),
            tiles: HashMap::new(),
            tile_bytes: 0,
            tile_budget_bytes,
            hdr_images: HashMap::new(),
            max_texture_side: device.limits().max_texture_dimension_2d,
        }
    }

    fn ensure_vertex_capacity(&mut self, device: &wgpu::Device, quads: u32) {
        if quads <= self.vertex_capacity_quads {
            return;
        }
        let mut capacity = self.vertex_capacity_quads.max(16);
        while capacity < quads {
            capacity = capacity.saturating_mul(2);
        }
        self.vertex_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("siv-canvas-quad-vertices"),
            size: u64::from(capacity) * 4 * std::mem::size_of::<[f32; 4]>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.vertex_capacity_quads = capacity;
    }

    /// Keep only tiles matching `keep`, updating the byte count.
    fn retain_tiles(&mut self, keep: impl Fn(&TileKey) -> bool) {
        let before = self.tiles.len();
        self.tiles.retain(|key, _| keep(key));
        if self.tiles.len() != before {
            self.tile_bytes = self.tiles.values().map(|tile| tile.image.bytes()).sum();
        }
    }

    /// Evict least-recently-used tiles above the memory budget. Tiles used by
    /// the frame being built (`last_used_frame == current_frame`) are never
    /// evicted, so a frame's draw set is stable even when it alone exceeds
    /// the budget.
    fn evict_tiles(&mut self, current_frame: u64) {
        while self.tile_bytes > self.tile_budget_bytes {
            let Some(oldest) = self
                .tiles
                .iter()
                .filter(|(_, tile)| tile.last_used_frame < current_frame)
                .min_by_key(|(_, tile)| tile.last_used_frame)
                .map(|(key, _)| *key)
            else {
                break;
            };
            if let Some(removed) = self.tiles.remove(&oldest) {
                self.tile_bytes = self.tile_bytes.saturating_sub(removed.image.bytes());
            }
        }
    }

    /// Build the pipeline for `format` if it is one of the two 8-bit UNORM
    /// formats NSH's frames use (BGRA on Windows, RGBA elsewhere).
    fn ensure_pipeline(&mut self, device: &wgpu::Device, format: wgpu::TextureFormat) -> bool {
        if self.pipelines.contains_key(&format) {
            return true;
        }
        match format {
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm => {
                let pipeline = create_pipeline(
                    device,
                    &self.pipeline_layout,
                    &self.shader,
                    format,
                    SDR_BLEND,
                );
                self.pipelines.insert(format, pipeline);
                let hdr_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("siv-canvas-hdr"),
                    source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("hdr.wgsl"))),
                });
                let hdr_pipeline = create_pipeline(
                    device,
                    &self.hdr_pipeline_layout,
                    &hdr_shader,
                    format,
                    wgpu::BlendState::ALPHA_BLENDING,
                );
                self.hdr_pipelines.insert(format, hdr_pipeline);
                true
            }
            _ => false,
        }
    }

    fn make_hdr_bind_group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        uniform_buf: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("siv-canvas-hdr"),
            layout: &self.hdr_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: uniform_buf.as_entire_binding(),
                },
            ],
        })
    }

    fn make_bind_group(
        &self,
        device: &wgpu::Device,
        view: &wgpu::TextureView,
        sampler_index: usize,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("siv-canvas-sdr"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.samplers[sampler_index]),
                },
            ],
        })
    }
}

/// SDR blend: premultiplied-alpha "over", in the target's sRGB-encoded space.
const SDR_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

fn create_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    blend: wgpu::BlendState,
) -> wgpu::RenderPipeline {
    const VERTEX_ATTRS: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("siv-canvas-sdr"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<[f32; 4]>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &VERTEX_ATTRS,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState {
            count: 1,
            mask: !0,
            alpha_to_coverage_enabled: false,
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

// ---------------------------------------------------------------------------
// Banded SDR upload (full images and tiles)
// ---------------------------------------------------------------------------

/// Pixel payload of an upload: RGBA8 (SDR, premultiplied sRGB) or RGBA32F (HDR).
enum UploadPixels {
    Sdr(Arc<[u8]>),
    Hdr(Arc<[f32]>),
}

impl UploadPixels {
    fn bytes_per_pixel(&self) -> usize {
        match self {
            UploadPixels::Sdr(_) => 4,
            UploadPixels::Hdr(_) => 16,
        }
    }

    fn texture_format(&self) -> wgpu::TextureFormat {
        match self {
            UploadPixels::Sdr(_) => wgpu::TextureFormat::Rgba8UnormSrgb,
            UploadPixels::Hdr(_) => wgpu::TextureFormat::Rgba32Float,
        }
    }

    /// Bytes of rows `row_start .. row_start + rows` (tightly packed rows).
    fn row_bytes(&self, row_start: u32, width: u32, rows: u32) -> &[u8] {
        let start = row_start as usize * width as usize;
        let count = rows as usize * width as usize;
        match self {
            UploadPixels::Sdr(pixels) => {
                let s = start * 4;
                &pixels[s..s + count * 4]
            }
            UploadPixels::Hdr(pixels) => bytemuck::cast_slice(&pixels[start..start + count]),
        }
    }
}

struct UploadJob {
    target: UploadTarget,
    width: u32,
    height: u32,
    pixels: UploadPixels,
    /// HDR colour metadata (only for `UploadTarget::HdrImage`).
    hdr: Option<HdrMeta>,
    /// Next row to upload.
    next_row: u32,
    /// Created on the first band; turned into a GPU image/tile on completion.
    texture: Option<wgpu::Texture>,
}

impl UploadJob {
    fn new(target: UploadTarget, width: u32, height: u32, pixels: Arc<[u8]>) -> Self {
        Self {
            target,
            width,
            height,
            pixels: UploadPixels::Sdr(pixels),
            hdr: None,
            next_row: 0,
            texture: None,
        }
    }

    fn new_hdr(
        target: UploadTarget,
        width: u32,
        height: u32,
        pixels: Arc<[f32]>,
        meta: HdrMeta,
    ) -> Self {
        Self {
            target,
            width,
            height,
            pixels: UploadPixels::Hdr(pixels),
            hdr: Some(meta),
            next_row: 0,
            texture: None,
        }
    }

    fn remaining_bytes(&self) -> usize {
        (self.height - self.next_row) as usize
            * self.width as usize
            * self.pixels.bytes_per_pixel()
    }
}

#[derive(Default)]
struct UploadStats {
    completed: Vec<UploadTarget>,
    images_completed: usize,
    tiles_completed: usize,
    chunks: u32,
    bytes: usize,
}

/// Upload queued images / tiles row-band by row-band until `budget` bytes
/// were written (always at least one band per frame so progress is
/// guaranteed). Completed uploads replace any previous GPU image or tile
/// with the same key.
#[allow(clippy::too_many_arguments)]
fn drain_uploads(
    gpu: &mut GpuState,
    jobs: &mut VecDeque<UploadJob>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    budget: usize,
    frame_index: u64,
    tone_map: &ToneMapSettings,
) -> UploadStats {
    let mut stats = UploadStats::default();
    let mut remaining = budget;
    while remaining > 0 {
        let Some(job) = jobs.front_mut() else {
            break;
        };
        if job.texture.is_none() {
            job.texture = Some(device.create_texture(&wgpu::TextureDescriptor {
                label: Some("siv-canvas-sdr-image"),
                size: wgpu::Extent3d {
                    width: job.width,
                    height: job.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                // SDR: premultiplied sRGB bytes, the sampler decodes to linear.
                // HDR: Rgba32Float linear light, loaded with textureLoad.
                format: job.pixels.texture_format(),
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            }));
        }
        let row_bytes = job.width as usize * job.pixels.bytes_per_pixel();
        let rows_left = job.height - job.next_row;
        let rows_this = rows_left.min((remaining / row_bytes).max(1) as u32);
        let len = rows_this as usize * row_bytes;
        {
            let texture = job.texture.as_ref().expect("texture created above");
            let data = job.pixels.row_bytes(job.next_row, job.width, rows_this);
            debug_assert_eq!(data.len(), len);
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: job.next_row,
                        z: 0,
                    },
                    ..texture.as_image_copy()
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes as u32),
                    rows_per_image: Some(rows_this),
                },
                wgpu::Extent3d {
                    width: job.width,
                    height: rows_this,
                    depth_or_array_layers: 1,
                },
            );
        }
        job.next_row += rows_this;
        stats.chunks += 1;
        stats.bytes += len;
        remaining = remaining.saturating_sub(len);

        if job.next_row >= job.height {
            let job = jobs.pop_front().expect("front job exists");
            let texture = job.texture.expect("texture created above");
            let view = texture.create_view(&Default::default());
            let make_sdr_image = |gpu: &GpuState, texture: wgpu::Texture| GpuImage {
                width: job.width,
                height: job.height,
                _texture: texture,
                bind_groups: [
                    gpu.make_bind_group(device, &view, 0),
                    gpu.make_bind_group(device, &view, 1),
                ],
            };
            match job.target {
                UploadTarget::Image { id } => {
                    let image = make_sdr_image(gpu, texture);
                    gpu.images.insert(id, image);
                    stats.images_completed += 1;
                }
                UploadTarget::HdrImage { id } => {
                    let meta = job.hdr.unwrap_or(HdrMeta {
                        color_space: 0,
                        transfer: 0,
                        reference: 0,
                        grade_clamp: 0,
                    });
                    let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("siv-canvas-hdr-uniform"),
                        size: std::mem::size_of::<HdrToneMapUniform>() as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    let bind_group = gpu.make_hdr_bind_group(device, &view, &uniform_buf);
                    let hdr_image = GpuHdrImage {
                        width: job.width,
                        height: job.height,
                        _texture: texture,
                        uniform_buf,
                        bind_group,
                        meta,
                    };
                    queue.write_buffer(
                        &hdr_image.uniform_buf,
                        0,
                        bytemuck::bytes_of(&hdr_image.uniform(tone_map)),
                    );
                    gpu.hdr_images.insert(id, hdr_image);
                    stats.images_completed += 1;
                }
                UploadTarget::Tile { key } => {
                    let image = make_sdr_image(gpu, texture);
                    let bytes = image.bytes();
                    if let Some(old) = gpu.tiles.insert(
                        key,
                        GpuTile {
                            image,
                            last_used_frame: frame_index,
                        },
                    ) {
                        gpu.tile_bytes = gpu.tile_bytes.saturating_sub(old.image.bytes());
                    }
                    gpu.tile_bytes += bytes;
                    stats.tiles_completed += 1;
                }
            }
            stats.completed.push(job.target);
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_validation_rejects_bad_sizes() {
        let good = ImageUpload::new(1, 2, 2, Arc::from(vec![0u8; 16]));
        assert_eq!(validate_upload(&good, 8192), Ok(()));
        let short = ImageUpload::new(2, 2, 2, Arc::from(vec![0u8; 15]));
        assert_eq!(validate_upload(&short, 8192), Err("size_mismatch"));
        let empty = ImageUpload::new(3, 0, 2, Arc::from(Vec::<u8>::new()));
        assert_eq!(validate_upload(&empty, 8192), Err("empty"));
        let huge = ImageUpload::new(4, 8193, 1, Arc::from(vec![0u8; 8193 * 4]));
        assert_eq!(validate_upload(&huge, 8192), Err("too_large"));
    }

    #[test]
    fn tile_validation_rejects_bad_tiles() {
        let tile = |w, h, ts, col, row, len| {
            TileUpload::new(1, ts, col, row, w, h, Arc::from(vec![0u8; len]))
        };
        assert_eq!(validate_tile(&tile(256, 256, 256, 0, 0, 256 * 256 * 4), 8192), Ok(()));
        // Edge tiles may be smaller than the grid pitch.
        assert_eq!(validate_tile(&tile(16, 8, 256, 3, 2, 16 * 8 * 4), 8192), Ok(()));
        assert_eq!(validate_tile(&tile(0, 8, 256, 0, 0, 0), 8192), Err("empty"));
        assert_eq!(validate_tile(&tile(8, 8, 0, 0, 0, 8 * 8 * 4), 8192), Err("empty"));
        assert_eq!(validate_tile(&tile(8, 8, 256, 0, 0, 8 * 8 * 4 - 1), 8192), Err("size_mismatch"));
        // Larger than the grid pitch.
        assert_eq!(validate_tile(&tile(257, 8, 256, 0, 0, 257 * 8 * 4), 8192), Err("size_mismatch"));
        // Grid coordinate overflow.
        assert_eq!(
            validate_tile(&tile(8, 8, 256, u32::MAX, 0, 8 * 8 * 4), 8192),
            Err("too_large")
        );
        assert_eq!(validate_tile(&tile(8, 8, 8193, 0, 0, 8 * 8 * 4), 8192), Ok(()));
        assert_eq!(
            validate_tile(&tile(8193, 1, 8193, 0, 0, 8193 * 4), 8192),
            Err("too_large")
        );
    }

    #[test]
    fn scene_sanitising_clamps_bad_values() {
        let scene = sanitize_scene(
            Scene::new(Some(9))
                .with_zoom(f32::NAN)
                .with_pan([f32::INFINITY, 2.0])
                .with_rotation(6)
                .with_source_size(100, 50),
        );
        assert_eq!(scene.zoom, 1.0);
        assert_eq!(scene.pan, [0.0, 2.0]);
        assert_eq!(scene.rotation, 2);
        assert_eq!(scene.image, Some(9));
        assert_eq!(scene.source_size, Some([100, 50]));
        assert_eq!(sanitize_scene(Scene::new(None).with_zoom(-3.0)).zoom, 1.0);
        assert_eq!(sanitize_scene(Scene::new(None).with_rotation(200)).rotation, 0);
        assert_eq!(
            sanitize_scene(Scene::new(None).with_source_size(0, 10)).source_size,
            None
        );
    }

    #[test]
    fn background_sanitising() {
        assert_eq!(sanitize_unit(f32::NAN, 0.5), 0.5);
        assert_eq!(sanitize_unit(-1.0, 0.5), 0.0);
        assert_eq!(sanitize_unit(2.0, 0.5), 1.0);
        assert_eq!(sanitize_unit(0.25, 0.5), 0.25);
    }

    #[test]
    fn filter_indices_match_sampler_order() {
        assert_eq!(filter_index(FilterMode::Linear), 0);
        assert_eq!(filter_index(FilterMode::Nearest), 1);
    }

    #[test]
    fn default_budget_is_the_lowest_upstream_tier() {
        assert_eq!(DEFAULT_UPLOAD_BUDGET, SDR_UPLOAD_BUDGET_TIERS[0]);
        assert_eq!(SDR_UPLOAD_BUDGET_TIERS, [16 << 20, 32 << 20, 64 << 20]);
    }

    #[test]
    fn shaders_parse_as_wgsl() {
        naga::front::wgsl::parse_str(include_str!("sdr.wgsl")).expect("sdr.wgsl parses");
        naga::front::wgsl::parse_str(include_str!("hdr.wgsl")).expect("hdr.wgsl parses");
    }

    #[test]
    fn tone_map_sanitising_clamps_bad_values() {
        let d = ToneMapSettings::default();
        let s = sanitize_tone_map(ToneMapSettings {
            exposure_ev: f32::NAN,
            sdr_white_nits: -5.0,
            max_display_nits: f32::INFINITY,
        });
        assert_eq!(s.exposure_ev, d.exposure_ev);
        assert_eq!(s.sdr_white_nits, d.sdr_white_nits);
        assert_eq!(s.max_display_nits, d.max_display_nits);
        let ok = sanitize_tone_map(ToneMapSettings {
            exposure_ev: 1.5,
            sdr_white_nits: 203.0,
            max_display_nits: 1000.0,
        });
        assert_eq!(ok.exposure_ev, 1.5);
        assert_eq!(sanitize_tone_map(ToneMapSettings { exposure_ev: 99.0, ..d }).exposure_ev, 20.0);
    }

    #[test]
    fn hdr_upload_validation_rejects_bad_sizes() {
        let good = HdrImageUpload::new(1, 2, 2, Arc::from(vec![0f32; 16]));
        assert_eq!(validate_hdr_upload(&good, 8192), Ok(()));
        let short = HdrImageUpload::new(2, 2, 2, Arc::from(vec![0f32; 15]));
        assert_eq!(validate_hdr_upload(&short, 8192), Err("size_mismatch"));
        let empty = HdrImageUpload::new(3, 0, 2, Arc::from(Vec::<f32>::new()));
        assert_eq!(validate_hdr_upload(&empty, 8192), Err("empty"));
        let huge = HdrImageUpload::new(4, 8193, 1, Arc::from(vec![0f32; 8193 * 4]));
        assert_eq!(validate_hdr_upload(&huge, 8192), Err("too_large"));
    }

    #[test]
    fn hdr_upload_metadata_maps_to_shader_discriminants() {
        use crate::bridge::{HdrColorSpace, HdrReference, HdrTransfer};
        let upload = HdrImageUpload::new(1, 1, 1, Arc::from(vec![0f32; 4]))
            .with_color_space(HdrColorSpace::DisplayP3Linear)
            .with_transfer(HdrTransfer::Pq)
            .with_reference(HdrReference::DisplayReferred)
            .with_sdr_grade_clamp(true);
        let meta = HdrMeta::from_upload(&upload);
        assert_eq!(meta.color_space, 6);
        assert_eq!(meta.transfer, 2);
        assert_eq!(meta.reference, 1);
        assert_eq!(meta.grade_clamp, 1);
    }
}