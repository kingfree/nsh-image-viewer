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
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nsh_core::JsonValue;
use nsh_gpu::{GpuContext, GpuFrame, GpuRenderer, wgpu};
use serde_json::json;

use crate::bridge::{
    CanvasBridge, FilterMode, HdrImageUpload, HdrTileUpload, ImageId, ImageUpload, RenderCmd, Scene,
    TileUpload, ToneMapSettings, TransitionStyle,
};
use crate::geometry::{self, PlaneLayout, QUAD_INDICES, Vec2};
use crate::jobs::{self, CompletedJob, JobGpu, PendingJob};
use crate::pipeline_cache::{self, PipelineCacheIo};
pub use crate::jobs::DEFAULT_JOB_BUDGET;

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
/// Longest side of an internal transition snapshot texture (tiled-only or
/// HDR-only outgoing/incoming images). Images with a longer side are scaled
/// down (aspect preserved) into the snapshot for the duration of the
/// transition; the snapshot is drawn with the full image's logical size.
pub const TRANSITION_SNAPSHOT_MAX_SIDE: u32 = 4096;

/// Pick a per-frame upload budget tier (one of [`SDR_UPLOAD_BUDGET_TIERS`])
/// for a canvas of `width_pt` × `height_pt` **logical points** shown at
/// `scale` (physical pixels per point, `GpuFrame::scale()`; pass 1.0 if the
/// size is already in physical pixels):
///
/// - up to 4 MP physical → 16 MiB,
/// - up to 16 MP physical → 32 MiB,
/// - more → 64 MiB.
///
/// The renderer default stays 16 MiB; the engine can call
/// `CanvasBridge::set_upload_budget(recommend_upload_budget(w, h, scale))`
/// on startup and on resize (the bigger the canvas, the more bytes a frame
/// can afford to upload). Non-finite/zero inputs fall back to 16 MiB.
pub fn recommend_upload_budget(width_pt: u32, height_pt: u32, scale: f32) -> usize {
    let scale = if scale.is_finite() && scale > 0.0 {
        f64::from(scale)
    } else {
        1.0
    };
    let physical = f64::from(width_pt) * scale * f64::from(height_pt) * scale;
    let megapixels = physical / 1_000_000.0;
    if !megapixels.is_finite() || megapixels <= 4.0 {
        SDR_UPLOAD_BUDGET_TIERS[0]
    } else if megapixels <= 16.0 {
        SDR_UPLOAD_BUDGET_TIERS[1]
    } else {
        SDR_UPLOAD_BUDGET_TIERS[2]
    }
}

/// Clamp an upload budget from a command to a usable value.
fn sanitize_upload_budget(bytes: usize) -> usize {
    bytes.max(1)
}

static NEXT_RENDERER_ID: AtomicU64 = AtomicU64::new(1);

/// Which texture an upload job fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UploadTarget {
    Image { id: ImageId },
    Tile { key: TileKey },
    HdrImage { id: ImageId },
    HdrTile { key: TileKey },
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
    /// GPU compute jobs waiting to run, in submission order (CPU-side queue;
    /// survives a device rebuild, GPU staging is rebuilt in `prepare`).
    pending_jobs: VecDeque<PendingJob>,
    /// Next job sequence number (renderer-local; identifies the staged job).
    next_job_seq: u64,
    /// Per-frame job work budget in bytes (input uploads + output reservation).
    job_budget: usize,
    /// Current HDR tone-map settings (applied to all HDR planes).
    tone_map: ToneMapSettings,
    /// HDR planes on the GPU need their uniform buffers rewritten.
    tone_map_dirty: bool,
    /// Per-frame upload byte budget.
    upload_budget: usize,
    /// GPU memory budget for resident tiles (SDR + HDR tiles share it).
    tile_budget_bytes: usize,
    /// Running transition animation, if any (`animating()` is true while set).
    transition: Option<ActiveTransition>,
    /// Full image extents remembered from `Scene::source_size` (for tiled
    /// images whose outgoing transition snapshot needs the full extent).
    known_sizes: HashMap<ImageId, [u32; 2]>,
    /// Where the on-disk wgpu pipeline cache lives (if any); loading runs on
    /// `cache_io`'s helper thread.
    cache_path: Option<PathBuf>,
    cache_io: Option<Arc<PipelineCacheIo>>,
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
        // Settings pushed through the bridge earlier (by a previous renderer
        // of a remounted view or by the app before the first mount) win over
        // the defaults / environment.
        let cache_path = bridge
            .recorded_cache_path()
            .unwrap_or_else(pipeline_cache::default_cache_path_from_env);
        let cache_io = cache_path.clone().map(PipelineCacheIo::start);
        let upload_budget = bridge
            .recorded_upload_budget()
            .map(sanitize_upload_budget)
            .unwrap_or(DEFAULT_UPLOAD_BUDGET);
        Self {
            bridge,
            instance_id: NEXT_RENDERER_ID.fetch_add(1, Ordering::Relaxed),
            background: DEFAULT_BACKGROUND,
            scene: Scene::default(),
            pending_uploads: VecDeque::new(),
            pending_jobs: VecDeque::new(),
            next_job_seq: 0,
            job_budget: DEFAULT_JOB_BUDGET,
            tone_map: ToneMapSettings::default(),
            tone_map_dirty: false,
            upload_budget,
            tile_budget_bytes: DEFAULT_TILE_BUDGET_BYTES,
            transition: None,
            known_sizes: HashMap::new(),
            cache_path,
            cache_io,
            frame_index: 0,
            ready: false,
            warned_format: None,
            gpu: None,
        }
    }

    /// Override the on-disk wgpu pipeline cache path (same effect as
    /// `RenderCmd::SetCachePath(Some(path))`, applied at the next `prepare`).
    pub fn with_cache_path(mut self, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        self.cache_io = Some(PipelineCacheIo::start(path.clone()));
        self.cache_path = Some(path);
        self
    }

    /// Override the per-frame upload byte budget (useful for tests and to
    /// probe the larger [`SDR_UPLOAD_BUDGET_TIERS`]).
    pub fn with_upload_budget(mut self, bytes: usize) -> Self {
        self.upload_budget = bytes.max(1);
        self
    }

    /// Override the per-frame job work budget in bytes (input uploads plus
    /// output texture reservation; default [`DEFAULT_JOB_BUDGET`]). A frame
    /// always makes progress on the front job even if the job exceeds it.
    pub fn with_job_budget(mut self, bytes: usize) -> Self {
        self.job_budget = bytes.max(1);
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
#[allow(clippy::too_many_arguments)]
fn apply_commands(
    cmds: Vec<RenderCmd>,
    background: &mut [f32; 4],
    scene: &mut Scene,
    pending_uploads: &mut VecDeque<UploadJob>,
    pending_jobs: &mut VecDeque<PendingJob>,
    next_job_seq: &mut u64,
    known_sizes: &mut HashMap<ImageId, [u32; 2]>,
    upload_budget: &mut usize,
    cache_path: &mut Option<PathBuf>,
    cache_io: &mut Option<Arc<PipelineCacheIo>>,
    tone_map: &mut ToneMapSettings,
    tone_map_dirty: &mut bool,
    transition: &mut Option<ActiveTransition>,
    events: &mut Vec<(&'static str, JsonValue)>,
    frame_index: u64,
    gpu: &mut GpuState,
    rejected: &mut Vec<RejectedUpload>,
    rejected_jobs: &mut usize,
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
            RenderCmd::SetScene(next) => {
                let next = sanitize_scene(next);
                // Remember the full extent of tiled (or preview) images so an
                // outgoing transition snapshot can use the right aspect.
                if let (Some(id), Some(size)) = (next.image, next.source_size) {
                    known_sizes.insert(id, size);
                }
                *scene = next;
            }
            RenderCmd::Redraw => {}
            RenderCmd::SetUploadBudget { bytes } => {
                *upload_budget = sanitize_upload_budget(bytes);
            }
            RenderCmd::SetCachePath(path) => {
                if *cache_path != path {
                    *cache_io = path.clone().map(PipelineCacheIo::start);
                    *cache_path = path;
                }
            }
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
                        // other pitches (resident and queued, SDR and HDR).
                        invalidate_other_tile_pitches(
                            gpu,
                            pending_uploads,
                            tile.id,
                            tile.tile_size,
                        );
                        pending_uploads.retain(|job| job.target != target);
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
            RenderCmd::UploadHdrTile(tile) => {
                match validate_hdr_tile(&tile, gpu.max_texture_side) {
                    Ok(()) => {
                        let key = TileKey {
                            id: tile.id,
                            tile_size: tile.tile_size,
                            col: tile.col,
                            row: tile.row,
                        };
                        let meta = HdrMeta::from_hdr_tile(&tile);
                        let target = UploadTarget::HdrTile { key };
                        invalidate_other_tile_pitches(
                            gpu,
                            pending_uploads,
                            tile.id,
                            tile.tile_size,
                        );
                        pending_uploads.retain(|job| job.target != target);
                        pending_uploads.push_back(UploadJob::new_hdr(
                            target,
                            tile.width,
                            tile.height,
                            tile.pixels,
                            meta,
                        ));
                    }
                    Err(reason) => rejected.push(RejectedUpload {
                        id: tile.id,
                        reason,
                        tile: Some([tile.col, tile.row]),
                    }),
                }
            }
            RenderCmd::SetToneMap(settings) => {
                *tone_map = sanitize_tone_map(settings);
                *tone_map_dirty = true;
                // Active HDR transition snapshots bake the tone map; let them
                // rebuild with the new exposure/nits on this frame.
                gpu.bump_content_revision();
            }
            RenderCmd::StartTransition(start) => {
                let seed = frame_index
                    ^ start.from.unwrap_or(0).wrapping_mul(0x9e37_79b9_7f4a_7c15)
                    ^ start.to.unwrap_or(0).wrapping_mul(0xbf58_476d_1ce4_e5b9)
                    ^ (u64::from(start.forward) << 7)
                    ^ u64::from(start.duration_ms);
                let style = resolve_transition_style(start.style, seed);
                let to = start.to.or(scene.image);
                let active = ActiveTransition::new(
                    style,
                    start.from,
                    to,
                    start.forward,
                    start.duration_ms,
                );
                // Internal snapshot layers of a previous transition are stale now.
                gpu.transition_snapshots.clear();
                if style == TransitionStyle::None {
                    // Immediate switch: the static scene is the final frame;
                    // report the end so the engine can settle its state.
                    *transition = None;
                    events.push((
                        "transition_end",
                        json!({
                            "style": style.name(),
                            "from": start.from,
                            "to": to,
                            "forward": start.forward,
                            "duration_ms": start.duration_ms,
                        }),
                    ));
                } else {
                    events.push(("transition_start", active.info()));
                    *transition = Some(active);
                }
            }
            RenderCmd::SubmitJob(job) => {
                let kind = job.kind();
                let image = job.output();
                match jobs::validate_job(&job, gpu.max_texture_side) {
                    Ok(()) => {
                        let seq = *next_job_seq;
                        *next_job_seq = next_job_seq.wrapping_add(1);
                        pending_jobs.push_back(PendingJob { seq, job });
                    }
                    Err(reason) => {
                        *rejected_jobs += 1;
                        events.push((
                            "job_failed",
                            json!({
                                "image": image,
                                "kind": kind.name(),
                                "reason": reason,
                            }),
                        ));
                    }
                }
            }
            RenderCmd::DropImage(id) => {
                pending_uploads.retain(|job| match job.target {
                    UploadTarget::Image { id: queued } => queued != id,
                    UploadTarget::Tile { key } => key.id != id,
                    UploadTarget::HdrImage { id: queued } => queued != id,
                    UploadTarget::HdrTile { key } => key.id != id,
                });
                // Drop queued jobs that have not finished for this id (their
                // GPU staging is discarded when the queue front changes).
                pending_jobs.retain(|entry| entry.job.output() != id);
                known_sizes.remove(&id);
                gpu.images.remove(&id);
                gpu.hdr_images.remove(&id);
                gpu.transition_snapshots.remove(&id);
                gpu.retain_tiles(|k| k.id != id);
                gpu.retain_hdr_tiles(|k| k.id != id);
                gpu.bump_content_revision();
            }
            RenderCmd::ClearImages => {
                pending_uploads.clear();
                pending_jobs.clear();
                known_sizes.clear();
                gpu.images.clear();
                gpu.hdr_images.clear();
                gpu.hdr_tiles.clear();
                gpu.hdr_tile_bytes = 0;
                gpu.transition_snapshots.clear();
                gpu.retain_tiles(|_| false);
                gpu.bump_content_revision();
            }
        }
    }
}

impl GpuRenderer for CanvasRenderer {
    fn prepare(&mut self, cx: &GpuContext<'_>) {
        let cache_bytes = self.cache_io.as_ref().and_then(|io| io.loaded_bytes());
        let cache_path = self.cache_io.as_ref().map(|io| io.path().to_path_buf());
        self.gpu = Some(GpuState::new(
            cx.device(),
            cx.queue(),
            self.tile_budget_bytes,
            cache_bytes.as_deref(),
            cache_path,
        ));
        // Whatever was uploaded before belonged to the previous device (or
        // this is a fresh renderer): the engine must resend its state.
        self.ready = false;
        self.warned_format = None;
        self.bridge.set_waker(cx.waker());
    }

    fn animating(&self) -> bool {
        // Only a running transition needs every display frame; static scenes
        // change on commands, waker wake-ups or view resize only.
        self.transition.is_some()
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
            let cache_bytes = self.cache_io.as_ref().and_then(|io| io.loaded_bytes());
            let cache_path = self.cache_io.as_ref().map(|io| io.path().to_path_buf());
            self.gpu = Some(GpuState::new(
                frame.device(),
                frame.queue(),
                self.tile_budget_bytes,
                cache_bytes.as_deref(),
                cache_path,
            ));
            self.ready = false;
        }

        // ---- 1. Drain commands ----
        let cmds = self.bridge.take_pending();
        let mut rejected: Vec<RejectedUpload> = Vec::new();
        let mut rejected_jobs = 0usize;
        let mut events: Vec<(&'static str, JsonValue)> = Vec::new();
        let gpu = self.gpu.as_mut().expect("GPU state initialised above");
        gpu.ensure_pipeline(frame.device(), format);
        apply_commands(
            cmds,
            &mut self.background,
            &mut self.scene,
            &mut self.pending_uploads,
            &mut self.pending_jobs,
            &mut self.next_job_seq,
            &mut self.known_sizes,
            &mut self.upload_budget,
            &mut self.cache_path,
            &mut self.cache_io,
            &mut self.tone_map,
            &mut self.tone_map_dirty,
            &mut self.transition,
            &mut events,
            frame_index,
            gpu,
            &mut rejected,
            &mut rejected_jobs,
        );

        // ---- 1b. Run GPU compute jobs (submission order, bounded per frame) ----
        // Device/Queue are cheap handles; cloning them avoids borrowing the
        // frame while its command encoder is lent to the job pipelines.
        let job_device = frame.device().clone();
        let job_queue = frame.queue().clone();
        let job_step = {
            let encoder = frame.encoder();
            gpu.jobs.run(
                &mut self.pending_jobs,
                &job_device,
                &job_queue,
                encoder,
                self.job_budget,
            )
        };
        let job_done_count = job_step.completed.len();
        for completed in job_step.completed {
            let id = completed.id;
            let kind = completed.kind;
            let hdr = completed.hdr;
            let (w, h) = (completed.width, completed.height);
            gpu.insert_job_output(&job_device, &job_queue, completed, &self.tone_map);
            events.push((
                "job_done",
                json!({
                    "image": id,
                    "kind": kind.name(),
                    "width": w,
                    "height": h,
                    "hdr": hdr,
                }),
            ));
        }
        for failed in &job_step.failed {
            events.push((
                "job_failed",
                json!({
                    "image": failed.id,
                    "kind": failed.kind.name(),
                    "reason": failed.reason,
                }),
            ));
        }
        let job_failed_count = rejected_jobs + job_step.failed.len();
        let job_chunks = job_step.chunks;
        let job_bytes = job_step.bytes;
        let pending_jobs = self.pending_jobs.len();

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
            let write_uniform = |image: &GpuHdrImage| {
                let uniform = image.uniform(&self.tone_map);
                frame
                    .queue()
                    .write_buffer(&image.uniform_buf, 0, bytemuck::bytes_of(&uniform));
            };
            for image in gpu.hdr_images.values() {
                write_uniform(image);
            }
            for tile in gpu.hdr_tiles.values() {
                write_uniform(&tile.image);
            }
            self.tone_map_dirty = false;
        }
        let pending_uploads = self.pending_uploads.len();
        let pending_upload_bytes: usize = self
            .pending_uploads
            .iter()
            .map(UploadJob::remaining_bytes)
            .sum();

        // ---- 3. Finish a transition whose time is up, then plan the frame ----
        if self
            .transition
            .as_ref()
            .is_some_and(ActiveTransition::finished)
        {
            if let Some(done) = self.transition.take() {
                events.push(("transition_end", done.info()));
                gpu.transition_snapshots.clear();
            }
        }
        let canvas_px = Vec2::new(width as f32, height as f32);
        // Build/refresh the internal SDR snapshots a running transition needs
        // for sides that are tiled-only or HDR-only. The outgoing side must be
        // drawable (full SDR texture or snapshot); if it is not, the transition
        // is skipped gracefully (`transition_end`, static draw).
        if let Some(active) = &self.transition {
            let from_id = active.from;
            let to_id = active.to.or(self.scene.image);
            // Clone the handles so the encoder can be borrowed mutably.
            let snap_device = frame.device().clone();
            let snap_queue = frame.queue().clone();
            {
                let encoder = frame.encoder();
                ensure_transition_snapshots(
                    gpu,
                    &snap_device,
                    &snap_queue,
                    encoder,
                    from_id,
                    to_id,
                    &self.scene,
                    &self.known_sizes,
                );
            }
            let from_ok = match from_id {
                None => true,
                Some(id) => {
                    gpu.images.contains_key(&id) || gpu.transition_snapshots.contains_key(&id)
                }
            };
            if !from_ok {
                if let Some(done) = self.transition.take() {
                    events.push(("transition_end", done.info()));
                    gpu.transition_snapshots.clear();
                }
            }
        }
        let transition_frame = self.transition.as_ref().and_then(|active| {
            let progress = active.progress();
            plan_transition(gpu, &self.scene, active, progress, canvas_px, scale)
        });
        let planned = if transition_frame.is_some() {
            Vec::new()
        } else {
            plan_quads(gpu, &self.scene, canvas_px, scale)
        };
        if let Some(transition) = &transition_frame {
            frame.queue().write_buffer(
                &gpu.transition_uniform_buf,
                0,
                bytemuck::bytes_of(&transition.uniform),
            );
        }

        // ---- 4. Mark used tiles, evict stale ones, write vertices ----
        let drawn = !planned.is_empty();
        let tiles_drawn = planned
            .iter()
            .filter(|q| matches!(q.bind, BindRef::Tile(_)))
            .count();
        let hdr_tiles_drawn = planned
            .iter()
            .filter(|q| matches!(q.bind, BindRef::HdrTile(_)))
            .count();
        if drawn {
            for quad in &planned {
                match quad.bind {
                    BindRef::Tile(key) => {
                        if let Some(tile) = gpu.tiles.get_mut(&key) {
                            tile.last_used_frame = frame_index;
                        }
                    }
                    BindRef::HdrTile(key) => {
                        if let Some(tile) = gpu.hdr_tiles.get_mut(&key) {
                            tile.last_used_frame = frame_index;
                        }
                    }
                    BindRef::Full(_) | BindRef::Hdr(_) => {}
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

        // ---- 5. Clear + draw into the frame target ----
        let target = frame.target().clone();
        let bg = self.background;
        let filter_index = filter_index(self.scene.filter);
        let pipeline_ready = gpu.pipelines.contains_key(&format);
        if !pipeline_ready && self.warned_format != Some(format) {
            self.warned_format = Some(format);
            log::warn!("siv-render: unsupported target format {format:?}; clearing only");
        }
        {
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
            if let Some(transition) = &transition_frame {
                if let Some(pipeline) = gpu.transition_pipelines.get(&format) {
                    let from_bind = transition_bind_group(gpu, transition.from);
                    let to_bind = transition_bind_group(gpu, transition.to);
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, from_bind, &[]);
                    pass.set_bind_group(1, to_bind, &[]);
                    pass.set_bind_group(2, &gpu.transition_uniform_bind, &[]);
                    pass.draw(0..3, 0..1);
                }
            } else if drawn {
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
                        BindRef::HdrTile(key) => {
                            if let (Some(pipeline), Some(tile)) =
                                (gpu.hdr_pipelines.get(&format), gpu.hdr_tiles.get(&key))
                            {
                                pass.set_pipeline(pipeline);
                                pass.set_bind_group(0, &tile.image.bind_group, &[]);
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
                    "pipeline_cache": gpu.pipeline_cache.is_some(),
                }),
            );
        }
        for (name, data) in events {
            frame.emit(name, data);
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
                UploadTarget::HdrTile { key } => {
                    if let Some(tile) = gpu.hdr_tiles.get(&key) {
                        frame.emit(
                            "hdr_tile_uploaded",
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
        let image_json = match self.scene.image {
            Some(id) => json!(id),
            None => JsonValue::Null,
        };
        let drawn_image = drawn && pipeline_ready;
        let format_label = format!("{format:?}");
        let hdr_drawn = self
            .scene
            .image
            .is_some_and(|id| gpu.hdr_images.contains_key(&id))
            || hdr_tiles_drawn > 0;
        let transition_name = self.transition.as_ref().map(|t| t.style.name());
        let transition_progress = self
            .transition
            .as_ref()
            .map(|t| (t.progress() * 1000.0).round() / 1000.0);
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
                "transition_drawn": transition_frame.is_some(),
                "transition": transition_name,
                "transition_progress": transition_progress,
                "uploads": upload_stats.images_completed,
                "tiles_uploaded": upload_stats.tiles_completed,
                "upload_chunks": upload_stats.chunks,
                "upload_bytes": upload_stats.bytes as u64,
                "pending_uploads": pending_uploads,
                "pending_upload_bytes": pending_upload_bytes as u64,
                "jobs_done": job_done_count,
                "jobs_failed": job_failed_count,
                "pending_jobs": pending_jobs,
                "job_chunks": job_chunks,
                "job_bytes": job_bytes as u64,
                "tiles_drawn": tiles_drawn,
                "tiles_resident": gpu.tiles.len(),
                "tile_bytes": gpu.tile_bytes as u64,
                "hdr_tiles_uploaded": upload_stats.hdr_tiles_completed,
                "hdr_tiles_drawn": hdr_tiles_drawn,
                "hdr_tiles_resident": gpu.hdr_tiles.len(),
                "hdr_tile_bytes": gpu.hdr_tile_bytes as u64,
                "snapshots": gpu.transition_snapshots.len(),
                "hdr": hdr_drawn,
                "exposure_ev": self.tone_map.exposure_ev,
                "zoom": self.scene.zoom,
                "rotation": self.scene.rotation,
                "animating": self.transition.is_some(),
            }),
        );

        // ---- 7. More upload bands / job steps: ask for another frame ----
        // Persist the pipeline cache once, after the first rendered frame
        // (pipelines are all compiled by then), on a helper thread.
        gpu.maybe_save_pipeline_cache();
        if pending_uploads > 0 || pending_jobs > 0 {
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
/// Reject an invalid HDR tile upload: empty, wrong pixel count, larger than
/// its grid pitch, larger than the device's texture side, or grid overflow.
fn validate_hdr_tile(tile: &HdrTileUpload, max_texture_side: u32) -> Result<(), &'static str> {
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

/// A new tile grid pitch for `id` invalidates resident and queued tiles
/// (SDR and HDR) of that image with other pitches.
fn invalidate_other_tile_pitches(
    gpu: &mut GpuState,
    pending_uploads: &mut VecDeque<UploadJob>,
    id: ImageId,
    tile_size: u32,
) {
    gpu.retain_tiles(|k| !(k.id == id && k.tile_size != tile_size));
    gpu.retain_hdr_tiles(|k| !(k.id == id && k.tile_size != tile_size));
    pending_uploads.retain(|job| match job.target {
        UploadTarget::Tile { key } | UploadTarget::HdrTile { key } => {
            !(key.id == id && key.tile_size != tile_size)
        }
        UploadTarget::Image { .. } | UploadTarget::HdrImage { .. } => true,
    });
}

/// Full image extent covered by tiles described as `(tile_size, col, row,
/// width, height)` — `max(col * tile_size + width, row * tile_size + height)`.
/// Used when the full extent of a tiled image was never announced through
/// `Scene::source_size` (e.g. an outgoing transition snapshot built from tile
/// metadata alone).
fn tiles_extent<I>(tiles: I) -> Option<[u32; 2]>
where
    I: IntoIterator<Item = (u32, u32, u32, u32, u32)>,
{
    let mut acc: Option<[u32; 2]> = None;
    for (tile_size, col, row, width, height) in tiles {
        let x = col
            .checked_mul(tile_size)
            .and_then(|x| x.checked_add(width))?;
        let y = row
            .checked_mul(tile_size)
            .and_then(|y| y.checked_add(height))?;
        acc = Some(match acc {
            Some(prev) => [prev[0].max(x), prev[1].max(y)],
            None => [x, y],
        });
    }
    acc
}

/// Snapshot texture dimensions for a logical image extent `full`: scaled down
/// (aspect preserved, at least 1x1) so the longer side is at most `max_side`.
/// Returns `full` unchanged when it already fits.
fn snapshot_dimensions(full: [u32; 2], max_side: u32) -> [u32; 2] {
    let w = full[0].max(1);
    let h = full[1].max(1);
    let max_side = max_side.max(1);
    if w.max(h) <= max_side {
        return [w, h];
    }
    let scale = f64::from(max_side) / f64::from(w.max(h));
    let sw = ((f64::from(w) * scale).round() as u32).clamp(1, max_side);
    let sh = ((f64::from(h) * scale).round() as u32).clamp(1, max_side);
    [sw, sh]
}

/// Quad vertices (NDC + uv) for a pixel rectangle `rect = [x0, y0, x1, y1]`
/// of an image whose logical size is `logical`, drawn into a snapshot texture
/// that covers the whole logical extent. `None` for degenerate rectangles.
fn snapshot_quad(rect: [u32; 4], logical: [u32; 2]) -> Option<[[f32; 4]; 4]> {
    if logical[0] == 0 || logical[1] == 0 || rect[2] <= rect[0] || rect[3] <= rect[1] {
        return None;
    }
    let lw = logical[0] as f32;
    let lh = logical[1] as f32;
    let x0 = rect[0] as f32 / lw * 2.0 - 1.0;
    let x1 = rect[2] as f32 / lw * 2.0 - 1.0;
    let y0 = 1.0 - rect[1] as f32 / lh * 2.0;
    let y1 = 1.0 - rect[3] as f32 / lh * 2.0;
    Some([
        [x0, y0, 0.0, 0.0],
        [x1, y0, 1.0, 0.0],
        [x1, y1, 1.0, 1.0],
        [x0, y1, 0.0, 1.0],
    ])
}

/// Pixel rectangle of a tile in the logical image: its grid cell clipped to
/// the image extent and to the tile texture's own dimensions.
fn tile_rect_in_logical(
    logical: [u32; 2],
    key: &TileKey,
    tile_width: u32,
    tile_height: u32,
) -> Option<[u32; 4]> {
    let x0 = key.col.checked_mul(key.tile_size)?;
    let y0 = key.row.checked_mul(key.tile_size)?;
    if x0 >= logical[0] || y0 >= logical[1] {
        return None;
    }
    let x1 = x0.saturating_add(tile_width).min(logical[0]);
    let y1 = y0.saturating_add(tile_height).min(logical[1]);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some([x0, y0, x1, y1])
}

// ---------------------------------------------------------------------------
// Quad planning (full texture + visible tiles)
// ---------------------------------------------------------------------------

enum BindRef {
    Full(ImageId),
    Tile(TileKey),
    Hdr(ImageId),
    HdrTile(TileKey),
}

struct PlannedQuad {
    bind: BindRef,
    verts: [[f32; 4]; 4],
}

/// Full source size for layout: the scene's `source_size` override, else the
/// full HDR plane's dimensions, else the full SDR texture's dimensions, else
/// the extent covered by resident SDR/HDR tiles.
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
    tiles_extent(
        gpu.tiles
            .iter()
            .filter(|(k, _)| k.id == id)
            .map(|(k, t)| (k.tile_size, k.col, k.row, t.image.width, t.image.height))
            .chain(
                gpu.hdr_tiles
                    .iter()
                    .filter(|(k, _)| k.id == id)
                    .map(|(k, t)| (k.tile_size, k.col, k.row, t.image.width, t.image.height)),
            ),
    )
}

/// Plan every quad to draw for `scene`: the full texture (if resident) as the
/// base, then the visible tiles of the image (SDR and/or HDR) on top, in grid
/// order. Tiles are culled by their rotated bounds against the canvas.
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
    // SDR texture at all.
    let use_tiles = scene.source_size.is_some() || full.is_none();
    if use_tiles {
        // Collect SDR and HDR tiles of the image in grid order.
        let mut entries: Vec<(TileKey, bool)> = gpu
            .tiles
            .keys()
            .filter(|k| k.id == id)
            .map(|k| (*k, false))
            .chain(
                gpu.hdr_tiles
                    .keys()
                    .filter(|k| k.id == id)
                    .map(|k| (*k, true)),
            )
            .collect();
        entries.sort_unstable_by_key(|(k, hdr)| (*hdr, k.row, k.col, k.tile_size));
        for (key, is_hdr) in entries {
            let (tile_w, tile_h) = if is_hdr {
                match gpu.hdr_tiles.get(&key) {
                    Some(tile) => (tile.image.width, tile.image.height),
                    None => continue,
                }
            } else {
                match gpu.tiles.get(&key) {
                    Some(tile) => (tile.image.width, tile.image.height),
                    None => continue,
                }
            };
            let Some(rect) = tile_rect_in_logical([iw, ih], &key, tile_w, tile_h) else {
                continue;
            };
            let Some((verts, aabb)) = geometry::tile_quad_vertices(&layout, rect, canvas_px)
            else {
                continue;
            };
            if aabb[2] <= 0.0 || aabb[0] >= canvas_px.x || aabb[3] <= 0.0 || aabb[1] >= canvas_px.y {
                continue;
            }
            planned.push(PlannedQuad {
                bind: if is_hdr {
                    BindRef::HdrTile(key)
                } else {
                    BindRef::Tile(key)
                },
                verts,
            });
        }
    }
    planned
}
// ---------------------------------------------------------------------------
// Transitions (two-texture pass, ported from upstream transition math)
// ---------------------------------------------------------------------------

struct ActiveTransition {
    /// Resolved style (never `None` / `Random`).
    style: TransitionStyle,
    from: Option<ImageId>,
    to: Option<ImageId>,
    forward: bool,
    duration_ms: u32,
    started: std::time::Instant,
}

impl ActiveTransition {
    fn new(
        style: TransitionStyle,
        from: Option<ImageId>,
        to: Option<ImageId>,
        forward: bool,
        duration_ms: u32,
    ) -> Self {
        Self {
            style,
            from,
            to,
            forward,
            duration_ms,
            started: std::time::Instant::now(),
        }
    }

    fn info(&self) -> JsonValue {
        json!({
            "style": self.style.name(),
            "from": self.from,
            "to": self.to,
            "forward": self.forward,
            "duration_ms": self.duration_ms,
        })
    }

    fn progress(&self) -> f32 {
        if self.duration_ms == 0 {
            return 1.0;
        }
        (self.started.elapsed().as_secs_f32() * 1000.0 / self.duration_ms as f32).clamp(0.0, 1.0)
    }

    fn finished(&self) -> bool {
        self.duration_ms == 0 || self.started.elapsed().as_millis() >= u128::from(self.duration_ms)
    }
}

/// Resolve `Random` to one of upstream's `RANDOM_POOL` styles from a seed.
fn resolve_transition_style(style: TransitionStyle, seed: u64) -> TransitionStyle {
    match style {
        TransitionStyle::Random => {
            let mut x = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            x ^= x >> 33;
            x = x.wrapping_mul(0xff51afd7ed558ccd);
            x ^= x >> 33;
            TransitionStyle::RANDOM_POOL[(x % TransitionStyle::RANDOM_POOL.len() as u64) as usize]
        }
        other => other,
    }
}

/// Integer-valued float stored in `u[0].w`: style (0..6) + has_from*16 +
/// has_to*32 + forward*64. Must match the decoding in `transition.wgsl`.
fn encode_transition_flags(
    style: TransitionStyle,
    has_from: bool,
    has_to: bool,
    forward: bool,
) -> f32 {
    let bits = style.shader_index()
        | (u32::from(has_from) << 4)
        | (u32::from(has_to) << 5)
        | (u32::from(forward) << 6);
    bits as f32
}

/// Must match the `u` uniform array in `transition.wgsl` (11 vec4 slots).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TransitionUniform {
    slots: [[f32; 4]; 11],
}

const _: () = assert!(std::mem::size_of::<TransitionUniform>() == 176);

/// One transition frame: the uniform to upload and the SDR textures bound as
/// the outgoing (`from`) and incoming (`to`) layers.
/// Which GPU texture a transition layer samples: a full SDR image (uploaded
/// or job output) or an internal snapshot of a tiled-only / HDR-only image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransitionSource {
    Image(ImageId),
    Snapshot(ImageId),
}

struct TransitionFrame {
    uniform: TransitionUniform,
    from: Option<TransitionSource>,
    to: Option<TransitionSource>,
}

/// Resolve the SDR layer a transition side draws from: the full SDR texture
/// when present (preferred), else the internal snapshot. Returns the texture
/// source and the logical image size layout uses.
fn transition_layer(
    gpu: &GpuState,
    id: ImageId,
    incoming: bool,
    scene: &Scene,
) -> Option<(TransitionSource, [u32; 2])> {
    if let Some(image) = gpu.images.get(&id) {
        let size = if incoming {
            scene.source_size.unwrap_or([image.width, image.height])
        } else {
            [image.width, image.height]
        };
        return Some((TransitionSource::Image(id), size));
    }
    gpu.transition_snapshots
        .get(&id)
        .map(|snapshot| (TransitionSource::Snapshot(id), snapshot.logical_size))
}

/// Resolve the bind group a transition pass binds for `source`.
fn transition_bind_group(gpu: &GpuState, source: Option<TransitionSource>) -> &wgpu::BindGroup {
    match source {
        Some(TransitionSource::Image(id)) => gpu
            .images
            .get(&id)
            .map(|image| &image.bind_groups[0]),
        Some(TransitionSource::Snapshot(id)) => gpu
            .transition_snapshots
            .get(&id)
            .map(|snapshot| &snapshot.image.bind_groups[0]),
        None => None,
    }
    .unwrap_or(&gpu.placeholder_bind)
}

/// 2-D affine transform `(x, y) -> (a*x + b*y + c, d*x + e*y + f)`.
#[derive(Clone, Copy, Debug)]
struct Affine {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Affine {
    fn identity() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 0.0,
            e: 1.0,
            f: 0.0,
        }
    }

    fn translate(x: f32, y: f32) -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: x,
            d: 0.0,
            e: 1.0,
            f: y,
        }
    }

    /// `next ∘ self`: apply `self` first, then `next`.
    fn then(self, next: Affine) -> Affine {
        Affine {
            a: next.a * self.a + next.b * self.d,
            b: next.a * self.b + next.b * self.e,
            c: next.a * self.c + next.b * self.f + next.c,
            d: next.d * self.a + next.e * self.d,
            e: next.d * self.b + next.e * self.e,
            f: next.d * self.c + next.e * self.f + next.f,
        }
    }

    /// The two rows `[m00, m01, m02, 0]` / `[m10, m11, m12, 0]` for the uniform.
    fn rows(&self) -> ([f32; 4], [f32; 4]) {
        ([self.a, self.b, self.c, 0.0], [self.d, self.e, self.f, 0.0])
    }
}

/// Screen pixel → source uv for an image plane layout (inverse of the quad
/// transform: undo the clockwise quarter turns, then map `unrotated_dest` to
/// `[0, 1]²`).
fn screen_to_uv(layout: &PlaneLayout) -> Affine {
    let und = layout.unrotated_dest;
    let size = und.size();
    if !(size.x > 0.0 && size.y > 0.0) || !layout.pivot.x.is_finite() || !layout.pivot.y.is_finite()
    {
        return Affine::identity();
    }
    let pivot = layout.pivot;
    let to_rel = Affine {
        a: 1.0,
        b: 0.0,
        c: -pivot.x,
        d: 0.0,
        e: 1.0,
        f: -pivot.y,
    };
    // Inverse of the clockwise quarter turns used in `geometry::rotate_corners`.
    let inv_rot = match layout.rotation_steps.rem_euclid(4) {
        1 => Affine {
            a: 0.0,
            b: 1.0,
            c: 0.0,
            d: -1.0,
            e: 0.0,
            f: 0.0,
        },
        2 => Affine {
            a: -1.0,
            b: 0.0,
            c: 0.0,
            d: 0.0,
            e: -1.0,
            f: 0.0,
        },
        3 => Affine {
            a: 0.0,
            b: -1.0,
            c: 0.0,
            d: 1.0,
            e: 0.0,
            f: 0.0,
        },
        _ => Affine::identity(),
    };
    let back = Affine::translate(pivot.x, pivot.y);
    let to_uv = Affine {
        a: 1.0 / size.x,
        b: 0.0,
        c: -und.min.x / size.x,
        d: 0.0,
        e: 1.0 / size.y,
        f: -und.min.y / size.y,
    };
    to_rel.then(inv_rot).then(back).then(to_uv)
}

fn shift_layout(layout: &PlaneLayout, dx: f32, dy: f32) -> PlaneLayout {
    let mut out = *layout;
    out.dest = geometry::Rect {
        min: Vec2::new(out.dest.min.x + dx, out.dest.min.y + dy),
        max: Vec2::new(out.dest.max.x + dx, out.dest.max.y + dy),
    };
    out.unrotated_dest = geometry::Rect {
        min: Vec2::new(out.unrotated_dest.min.x + dx, out.unrotated_dest.min.y + dy),
        max: Vec2::new(out.unrotated_dest.max.x + dx, out.unrotated_dest.max.y + dy),
    };
    out.pivot = Vec2::new(out.pivot.x + dx, out.pivot.y + dy);
    out
}

fn scale_layout_about_center(layout: &PlaneLayout, scale: f32) -> PlaneLayout {
    let mut out = *layout;
    out.dest = geometry::Rect::from_center_size(layout.pivot, layout.dest.size() * scale);
    out.unrotated_dest =
        geometry::Rect::from_center_size(layout.pivot, layout.unrotated_dest.size() * scale);
    out.effective_scale = layout.effective_scale * scale;
    out
}

/// Plan one transition frame, following upstream `compute_transition_params`
/// and the per-style geometry in `standard/draw.rs`,
/// `standard/transitions.rs` and `rendering/transitions.rs`:
///
/// | style | easing | what moves |
/// |---|---|---|
/// | Fade | cubic-out alpha | incoming alpha `ease_out`, outgoing `1 - t` |
/// | ZoomFade | cubic-out | alphas as Fade; incoming scales 0.95→1, outgoing 1→1.05 |
/// | Slide | cubic-out | incoming offset `dir·(1-ease_out)·W`, outgoing static |
/// | Push | cubic-out | incoming `dir·(1-ease_out)·W`, outgoing `-dir·ease_out·W` |
/// | PageFlip | smoothstep | wipe at `clip_x` across the union rect; 40 pt shadow |
/// | Ripple | smoothstep | circle radius `max_radius·ease`; 4 rings |
/// | Curtain | cubic-out | halves shift `±ease·half_width`; 30 pt split shadows |
fn plan_transition(
    gpu: &GpuState,
    scene: &Scene,
    transition: &ActiveTransition,
    progress: f32,
    canvas_px: Vec2,
    scale: f32,
) -> Option<TransitionFrame> {
    if !(canvas_px.x > 0.0 && canvas_px.y > 0.0) {
        return None;
    }
    let ppp = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };

    // Both sides sample an SDR layer: the full SDR texture of the id when
    // resident, else the internal snapshot built from its tiles / HDR plane
    // (see `ensure_transition_snapshots`).
    let from_layer = transition
        .from
        .and_then(|id| transition_layer(gpu, id, false, scene));
    let to_layer = transition
        .to
        .or(scene.image)
        .and_then(|id| transition_layer(gpu, id, true, scene));
    if from_layer.is_none() && to_layer.is_none() {
        return None;
    }

    let layout_for = |size: [u32; 2]| -> Option<PlaneLayout> {
        geometry::compute_plane_layout(
            Vec2::new(size[0] as f32, size[1] as f32),
            scene.rotation,
            scene.scale_mode,
            scene.zoom,
            scene.pan,
            canvas_px,
            ppp,
        )
    };
    let from_layout = from_layer.and_then(|(_, size)| layout_for(size));
    let to_layout = to_layer.and_then(|(_, size)| layout_for(size));

    let t = progress.clamp(0.0, 1.0);
    let ease_out = 1.0 - (1.0 - t).powi(3);
    let smooth = t * t * (3.0 - 2.0 * t);
    let dir = if transition.forward { 1.0 } else { -1.0 };
    let canvas_rect = geometry::Rect {
        min: Vec2::new(0.0, 0.0),
        max: canvas_px,
    };

    let mut alpha_from = 1.0f32;
    let mut alpha_to = 1.0f32;
    let mut clip_x = 0.0f32;
    let mut ease_slot = 0.0f32;
    let mut union_rect = [0.0, 0.0, canvas_px.x, canvas_px.y];
    let mut slot3 = [0.0f32; 4];

    let mut from_left = from_layout
        .as_ref()
        .map(screen_to_uv)
        .unwrap_or_else(Affine::identity);
    let mut from_right = from_left;
    let mut to_mat = to_layout
        .as_ref()
        .map(screen_to_uv)
        .unwrap_or_else(Affine::identity);

    // Upstream `transition_union_rect`: union of both destinations clamped to
    // the canvas, falling back to the whole canvas when empty.
    let union_of = |a: Option<&PlaneLayout>, b: Option<&PlaneLayout>| -> geometry::Rect {
        let mut min = Vec2::new(f32::INFINITY, f32::INFINITY);
        let mut max = Vec2::new(f32::NEG_INFINITY, f32::NEG_INFINITY);
        let mut any = false;
        for layout in [a, b].into_iter().flatten() {
            any = true;
            min.x = min.x.min(layout.dest.min.x);
            min.y = min.y.min(layout.dest.min.y);
            max.x = max.x.max(layout.dest.max.x);
            max.y = max.y.max(layout.dest.max.y);
        }
        if !any {
            return canvas_rect;
        }
        let bounded = geometry::Rect {
            min: Vec2::new(min.x.max(canvas_rect.min.x), min.y.max(canvas_rect.min.y)),
            max: Vec2::new(max.x.min(canvas_rect.max.x), max.y.min(canvas_rect.max.y)),
        };
        if bounded.width() > 0.0 && bounded.max.y > bounded.min.y {
            bounded
        } else {
            canvas_rect
        }
    };

    match transition.style {
        TransitionStyle::Fade => {
            alpha_from = 1.0 - t;
            alpha_to = ease_out;
        }
        TransitionStyle::ZoomFade => {
            alpha_from = 1.0 - t;
            alpha_to = ease_out;
            if let Some(layout) = &from_layout {
                from_left = screen_to_uv(&scale_layout_about_center(layout, 1.0 + 0.05 * t));
                from_right = from_left;
            }
            if let Some(layout) = &to_layout {
                to_mat = screen_to_uv(&scale_layout_about_center(
                    layout,
                    0.95 + 0.05 * ease_out,
                ));
            }
        }
        TransitionStyle::Slide => {
            // Upstream multiplies the normalised offset by the canvas width.
            if let Some(layout) = &to_layout {
                to_mat = screen_to_uv(&shift_layout(
                    layout,
                    dir * (1.0 - ease_out) * canvas_px.x,
                    0.0,
                ));
            }
        }
        TransitionStyle::Push => {
            if let Some(layout) = &to_layout {
                to_mat = screen_to_uv(&shift_layout(
                    layout,
                    dir * (1.0 - ease_out) * canvas_px.x,
                    0.0,
                ));
            }
            if let Some(layout) = &from_layout {
                from_left = screen_to_uv(&shift_layout(
                    layout,
                    -dir * ease_out * canvas_px.x,
                    0.0,
                ));
                from_right = from_left;
            }
        }
        TransitionStyle::PageFlip => {
            let union = union_of(from_layout.as_ref(), to_layout.as_ref());
            clip_x = if transition.forward {
                union.max.x - union.width() * smooth
            } else {
                union.min.x + union.width() * smooth
            };
            ease_slot = smooth;
            union_rect = [union.min.x, union.min.y, union.max.x, union.max.y];
        }
        TransitionStyle::Ripple => {
            let center = to_layout
                .as_ref()
                .or(from_layout.as_ref())
                .map(|layout| layout.pivot)
                .unwrap_or(Vec2::new(canvas_px.x * 0.5, canvas_px.y * 0.5));
            let corners = [
                Vec2::new(0.0, 0.0),
                Vec2::new(canvas_px.x, 0.0),
                Vec2::new(0.0, canvas_px.y),
                canvas_px,
            ];
            let max_radius = corners
                .iter()
                .map(|corner| ((corner.x - center.x).powi(2) + (corner.y - center.y).powi(2)).sqrt())
                .fold(0.0f32, f32::max);
            slot3 = [center.x, center.y, max_radius * smooth, max_radius];
        }
        TransitionStyle::Curtain => {
            let union = union_of(from_layout.as_ref(), to_layout.as_ref());
            let center_x = (union.min.x + union.max.x) * 0.5;
            let half_w = union.width() * 0.5;
            let shift = ease_out * half_w;
            slot3 = [center_x - shift, center_x + shift, 0.0, 0.0];
            ease_slot = ease_out;
            union_rect = [union.min.x, union.min.y, union.max.x, union.max.y];
            if let Some(layout) = &from_layout {
                from_left = screen_to_uv(&shift_layout(layout, -shift, 0.0));
                from_right = screen_to_uv(&shift_layout(layout, shift, 0.0));
            }
        }
        TransitionStyle::None | TransitionStyle::Random => return None,
    }

    let flags = encode_transition_flags(
        transition.style,
        from_layer.is_some(),
        to_layer.is_some(),
        transition.forward,
    );
    let (fl1, fl2) = from_left.rows();
    let (fr1, fr2) = from_right.rows();
    let (t1, t2) = to_mat.rows();
    let mut slots = [[0.0f32; 4]; 11];
    slots[0] = [canvas_px.x, canvas_px.y, t, flags];
    slots[1] = [alpha_from, alpha_to, clip_x, ease_slot];
    slots[2] = union_rect;
    slots[3] = slot3;
    slots[4] = fl1;
    slots[5] = fl2;
    slots[6] = fr1;
    slots[7] = fr2;
    slots[8] = t1;
    slots[9] = t2;
    slots[10] = [ppp, 0.0, 0.0, 0.0];
    Some(TransitionFrame {
        uniform: TransitionUniform { slots },
        from: from_layer.map(|(source, _)| source),
        to: to_layer.map(|(source, _)| source),
    })
}

// ---------------------------------------------------------------------------
// Transition snapshots (tiled-only / HDR-only images)
// ---------------------------------------------------------------------------

/// Ensure the internal SDR snapshots a running transition needs exist and are
/// up to date for the outgoing (`from`) and incoming (`to`) ids.
///
/// A side that has a full SDR texture needs no snapshot (any stale snapshot
/// for it is dropped). Otherwise a snapshot is built from, in order: its
/// resident HDR plane when that covers the whole image (tone-mapped to SDR),
/// its resident SDR tiles, or its resident HDR tiles (tone-mapped per tile).
/// A snapshot is rebuilt whenever `GpuState::content_revision` changed
/// (tiles or planes arrived/changed/evicted). Sides with no resident source
/// keep no snapshot; the caller decides whether that ends or pauses the
/// transition.
#[allow(clippy::too_many_arguments)]
fn ensure_transition_snapshots(
    gpu: &mut GpuState,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    from: Option<ImageId>,
    to: Option<ImageId>,
    scene: &Scene,
    known_sizes: &HashMap<ImageId, [u32; 2]>,
) {
    for (slot, id) in [from, to].into_iter().enumerate() {
        let Some(id) = id else {
            continue;
        };
        if gpu.images.contains_key(&id) {
            // A full SDR texture takes precedence; drop any stale snapshot.
            gpu.transition_snapshots.remove(&id);
            continue;
        }
        let fresh = gpu
            .transition_snapshots
            .get(&id)
            .is_some_and(|snapshot| snapshot.revision == gpu.content_revision);
        if fresh {
            continue;
        }
        // The full extent announced through `Scene::source_size` (remembered
        // per image id when it was the scene's image), or the current scene's.
        let known_size = known_sizes.get(&id).copied().or_else(|| {
            (scene.image == Some(id))
                .then_some(scene.source_size)
                .flatten()
        });
        if !build_snapshot(gpu, device, queue, encoder, id, known_size, slot) {
            gpu.transition_snapshots.remove(&id);
        }
    }
}

#[derive(Clone, Copy)]
enum SnapshotBind {
    HdrPlane(ImageId),
    SdrTile(TileKey),
    HdrTile(TileKey),
}

/// Draw an SDR snapshot of `id` into an internal `Rgba8Unorm` texture (later
/// sampled through an `Rgba8UnormSrgb` view) covering the logical extent
/// `known_size` (or the extent derived from the resident tiles / HDR plane).
/// Returns `false` when no source pixels are resident.
fn build_snapshot(
    gpu: &mut GpuState,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    id: ImageId,
    known_size: Option<[u32; 2]>,
    slot: usize,
) -> bool {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        HdrPlane,
        SdrTiles,
        HdrTiles,
    }

    let mut sdr_keys: Vec<TileKey> = gpu.tiles.keys().copied().filter(|k| k.id == id).collect();
    let mut hdr_keys: Vec<TileKey> = gpu.hdr_tiles.keys().copied().filter(|k| k.id == id).collect();
    let plane = gpu.hdr_images.get(&id);
    // An HDR plane is the full image when its dimensions match the known
    // extent (or no extent was announced); otherwise it is a preview and the
    // HDR/SDR tiles carry the full resolution.
    let plane_is_full = plane.is_some_and(|plane| {
        known_size.is_none_or(|size| size == [plane.width, plane.height])
            || (sdr_keys.is_empty() && hdr_keys.is_empty())
    });
    let (kind, logical) = if plane_is_full {
        let plane = plane.expect("checked above");
        (Kind::HdrPlane, known_size.unwrap_or([plane.width, plane.height]))
    } else if !sdr_keys.is_empty() {
        sdr_keys.sort_unstable_by_key(|k| (k.row, k.col, k.tile_size));
        let derived = tiles_extent(sdr_keys.iter().filter_map(|k| {
            gpu.tiles
                .get(k)
                .map(|tile| (k.tile_size, k.col, k.row, tile.image.width, tile.image.height))
        }));
        let Some(size) = known_size.or(derived) else {
            return false;
        };
        (Kind::SdrTiles, size)
    } else if !hdr_keys.is_empty() {
        hdr_keys.sort_unstable_by_key(|k| (k.row, k.col, k.tile_size));
        let derived = tiles_extent(hdr_keys.iter().filter_map(|k| {
            gpu.hdr_tiles
                .get(k)
                .map(|tile| (k.tile_size, k.col, k.row, tile.image.width, tile.image.height))
        }));
        let Some(size) = known_size.or(derived) else {
            return false;
        };
        (Kind::HdrTiles, size)
    } else if let Some(plane) = plane {
        (Kind::HdrPlane, known_size.unwrap_or([plane.width, plane.height]))
    } else {
        return false;
    };
    if logical[0] == 0 || logical[1] == 0 {
        return false;
    }

    // Quads in snapshot NDC (logical pixel rectangles mapped onto the whole
    // snapshot), plus which texture each samples.
    let mut quads: Vec<[[f32; 4]; 4]> = Vec::new();
    let mut binds: Vec<SnapshotBind> = Vec::new();
    match kind {
        Kind::HdrPlane => {
            let Some(verts) = snapshot_quad([0, 0, logical[0], logical[1]], logical) else {
                return false;
            };
            quads.push(verts);
            binds.push(SnapshotBind::HdrPlane(id));
        }
        Kind::SdrTiles => {
            for key in &sdr_keys {
                let Some(tile) = gpu.tiles.get(key) else {
                    continue;
                };
                let Some(rect) =
                    tile_rect_in_logical(logical, key, tile.image.width, tile.image.height)
                else {
                    continue;
                };
                let Some(verts) = snapshot_quad(rect, logical) else {
                    continue;
                };
                quads.push(verts);
                binds.push(SnapshotBind::SdrTile(*key));
            }
        }
        Kind::HdrTiles => {
            for key in &hdr_keys {
                let Some(tile) = gpu.hdr_tiles.get(key) else {
                    continue;
                };
                let Some(rect) =
                    tile_rect_in_logical(logical, key, tile.image.width, tile.image.height)
                else {
                    continue;
                };
                let Some(verts) = snapshot_quad(rect, logical) else {
                    continue;
                };
                quads.push(verts);
                binds.push(SnapshotBind::HdrTile(*key));
            }
        }
    }
    if quads.is_empty() {
        return false;
    }

    let max_side = TRANSITION_SNAPSHOT_MAX_SIDE.min(gpu.max_texture_side).max(1);
    let [sw, sh] = snapshot_dimensions(logical, max_side);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("siv-render-transition-snapshot"),
        size: wgpu::Extent3d {
            width: sw,
            height: sh,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        // Unorm storage rendered with raw sRGB-encoded codes (the SDR/HDR
        // shaders write sRGB codes to UNORM targets); sampled through the
        // sRGB view format so the transition pass gets linear light.
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[wgpu::TextureFormat::Rgba8UnormSrgb],
    });
    let render_view = texture.create_view(&Default::default());
    let srgb_view = texture.create_view(&wgpu::TextureViewDescriptor {
        format: Some(wgpu::TextureFormat::Rgba8UnormSrgb),
        ..Default::default()
    });

    // Vertex data goes into this side's own snapshot buffer: all
    // `queue.write_buffer` calls land before the frame's command buffer, so
    // from/to (and the main quad pass) need separate buffers.
    let slot = slot.min(1);
    gpu.ensure_snapshot_vertex_capacity(device, slot, quads.len() as u32);
    let mut verts: Vec<[f32; 4]> = Vec::with_capacity(quads.len() * 4);
    for quad in &quads {
        verts.extend_from_slice(quad);
    }
    queue.write_buffer(
        &gpu.snapshot_vertex_bufs[slot],
        0,
        bytemuck::cast_slice(&verts),
    );

    let target_format = wgpu::TextureFormat::Rgba8Unorm;
    let pipeline = match kind {
        Kind::HdrPlane | Kind::HdrTiles => gpu.hdr_pipelines.get(&target_format),
        Kind::SdrTiles => gpu.pipelines.get(&target_format),
    };
    let Some(pipeline) = pipeline else {
        return false;
    };
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("siv-render-transition-snapshot"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &render_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    // Missing tiles stay transparent: the transition pass
                    // blends the snapshot over the canvas background.
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_vertex_buffer(0, gpu.snapshot_vertex_bufs[slot].slice(..));
        pass.set_index_buffer(gpu.index_buf.slice(..), wgpu::IndexFormat::Uint16);
        for (i, bind) in binds.iter().enumerate() {
            let bind_group = match bind {
                SnapshotBind::HdrPlane(id) => {
                    gpu.hdr_images.get(id).map(|image| &image.bind_group)
                }
                SnapshotBind::SdrTile(key) => {
                    gpu.tiles.get(key).map(|tile| &tile.image.bind_groups[0])
                }
                SnapshotBind::HdrTile(key) => {
                    gpu.hdr_tiles.get(key).map(|tile| &tile.image.bind_group)
                }
            };
            if let Some(bind_group) = bind_group {
                pass.set_bind_group(0, bind_group, &[]);
                pass.draw_indexed(0..QUAD_INDICES.len() as u32, (i as i32) * 4, 0..1);
            }
        }
    }

    let linear = gpu.make_bind_group(device, &srgb_view, 0);
    let nearest = gpu.make_bind_group(device, &srgb_view, 1);
    let revision = gpu.content_revision;
    gpu.transition_snapshots.insert(
        id,
        GpuSnapshot {
            image: GpuImage {
                width: sw,
                height: sh,
                _texture: texture,
                bind_groups: [linear, nearest],
            },
            logical_size: logical,
            revision,
        },
    );
    true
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
    /// Tiles of tiled SDR images.
    tiles: HashMap<TileKey, GpuTile>,
    tile_bytes: usize,
    tile_budget_bytes: usize,
    /// HDR float planes (Rgba32Float) with their tone-map uniforms.
    hdr_images: HashMap<ImageId, GpuHdrImage>,
    /// Tiles of tiled HDR images (Rgba32Float, tone-mapped per tile).
    hdr_tiles: HashMap<TileKey, GpuHdrTile>,
    hdr_tile_bytes: usize,
    /// SDR snapshots of tiled-only / HDR-only images being animated.
    transition_snapshots: HashMap<ImageId, GpuSnapshot>,
    /// Quad vertex buffers for snapshot passes: one per transition side
    /// (0 = outgoing, 1 = incoming), so both can be rebuilt in the same frame
    /// without clobbering the main quad buffer (`queue.write_buffer` calls all
    /// land before the frame's command buffer, hence separate buffers).
    snapshot_vertex_bufs: [wgpu::Buffer; 2],
    snapshot_capacity_quads: [u32; 2],
    /// Bumped whenever resident pixels of any image change (uploads, job
    /// outputs, drops, evictions), so transition snapshots know when they are
    /// stale.
    content_revision: u64,
    /// On-disk pipeline cache (only on devices with `Features::PIPELINE_CACHE`;
    /// saved on a helper thread after the first rendered frame and on drop).
    pipeline_cache: Option<wgpu::PipelineCache>,
    cache_path: Option<PathBuf>,
    cache_saved: bool,
    /// Two-texture transition pass (groups 0/1 reuse `bind_group_layout`).
    transition_pipeline_layout: wgpu::PipelineLayout,
    transition_pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    transition_uniform_buf: wgpu::Buffer,
    transition_uniform_bind: wgpu::BindGroup,
    /// 1x1 transparent texture bound for a missing transition layer.
    _placeholder_texture: wgpu::Texture,
    placeholder_bind: wgpu::BindGroup,
    /// Compute-job pipelines + the staging of the job being processed.
    jobs: JobGpu,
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

    fn from_hdr_tile(tile: &HdrTileUpload) -> Self {
        Self {
            color_space: tile.color_space as u32,
            transfer: tile.transfer as u32,
            reference: tile.reference as u32,
            grade_clamp: u32::from(tile.sdr_grade_clamp),
        }
    }
}
impl Default for HdrMeta {
    fn default() -> Self {
        Self {
            color_space: 0,
            transfer: 0,
            reference: 0,
            grade_clamp: 0,
        }
    }
}

/// Build a tone-mapped HDR texture wrapper (uniform buffer + bind group)
/// for a full plane or a tile; writes the initial uniform for `tone_map`.
#[allow(clippy::too_many_arguments)]
fn make_hdr_image(
    gpu: &GpuState,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: wgpu::Texture,
    view: &wgpu::TextureView,
    width: u32,
    height: u32,
    meta: HdrMeta,
    tone_map: &ToneMapSettings,
) -> GpuHdrImage {
    let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("siv-canvas-hdr-uniform"),
        size: std::mem::size_of::<HdrToneMapUniform>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = gpu.make_hdr_bind_group(device, view, &uniform_buf);
    let hdr_image = GpuHdrImage {
        width,
        height,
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
    hdr_image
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
    fn bytes(&self) -> usize {
        self.width as usize * self.height as usize * 16
    }
}
/// An HDR tile in the GPU cache: a tone-mapped `Rgba32Float` tile plus its
/// own tone-map uniform (same layout as a full HDR plane).
struct GpuHdrTile {
    image: GpuHdrImage,
    last_used_frame: u64,
}

/// An internal SDR snapshot of a tiled-only or HDR-only image, built when a
/// transition needs an SDR layer for an id that has no full SDR texture.
struct GpuSnapshot {
    /// Render-target-capable texture (`Rgba8Unorm`, sampled as sRGB).
    image: GpuImage,
    /// Full logical image size in image pixels (layout uses this, not the
    /// snapshot texture's possibly downscaled dimensions).
    logical_size: [u32; 2],
    /// `GpuState::content_revision` when the snapshot was built; a different
    /// revision means tiles/planes changed and the snapshot is rebuilt.
    revision: u64,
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

impl Drop for GpuState {
    fn drop(&mut self) {
        if !self.cache_saved
            && let (Some(cache), Some(path)) = (self.pipeline_cache.take(), self.cache_path.take())
        {
            pipeline_cache::save_pipeline_cache_in_background(cache, path);
        }
    }
}

impl GpuState {
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        tile_budget_bytes: usize,
        cache_data: Option<&[u8]>,
        cache_path: Option<PathBuf>,
    ) -> Self {
        let pipeline_cache = if device.features().contains(wgpu::Features::PIPELINE_CACHE) {
            // SAFETY: `cache_data` comes from a previous `PipelineCache::get_data()`
            // saved by this renderer (or is None); `fallback: true` makes data
            // from another driver/adapter safely ignored.
            Some(unsafe {
                device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                    label: Some("siv-render"),
                    data: cache_data,
                    fallback: true,
                })
            })
        } else {
            None
        };
        let cache_enabled = pipeline_cache.is_some();        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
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
                    true,
                    pipeline_cache.as_ref(),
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
                    true,
                    pipeline_cache.as_ref(),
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

        // ---- transition pass ----
        let transition_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("siv-canvas-transition"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("transition.wgsl"))),
        });
        let transition_uniform_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("siv-canvas-transition-uniform"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });
        let transition_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("siv-canvas-transition"),
                bind_group_layouts: &[
                    Some(&bind_group_layout),
                    Some(&bind_group_layout),
                    Some(&transition_uniform_layout),
                ],
                immediate_size: 0,
            });
        let mut transition_pipelines = HashMap::new();
        for format in [
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Rgba8Unorm,
        ] {
            transition_pipelines.insert(
                format,
                create_pipeline(
                    device,
                    &transition_pipeline_layout,
                    &transition_shader,
                    format,
                    SDR_BLEND,
                    // Fullscreen triangle from @builtin(vertex_index): no vertex buffers.
                    false,
                    pipeline_cache.as_ref(),
                ),
            );
        }
        let transition_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("siv-canvas-transition-uniform"),
            size: std::mem::size_of::<TransitionUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let transition_uniform_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("siv-canvas-transition-uniform"),
            layout: &transition_uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: transition_uniform_buf.as_entire_binding(),
            }],
        });
        let placeholder_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("siv-canvas-transition-placeholder"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            placeholder_texture.as_image_copy(),
            &[0u8, 0, 0, 0],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let placeholder_view = placeholder_texture.create_view(&Default::default());
        let placeholder_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("siv-canvas-transition-placeholder"),
            layout: &bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&placeholder_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&samplers[0]),
                },
            ],
        });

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
        let make_snapshot_buf = || {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("siv-canvas-snapshot-vertices"),
                size: u64::from(INITIAL_QUAD_CAPACITY)
                    * 4
                    * std::mem::size_of::<[f32; 4]>() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let snapshot_vertex_bufs = [make_snapshot_buf(), make_snapshot_buf()];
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
            hdr_tiles: HashMap::new(),
            hdr_tile_bytes: 0,
            transition_snapshots: HashMap::new(),
            snapshot_vertex_bufs,
            snapshot_capacity_quads: [INITIAL_QUAD_CAPACITY; 2],
            content_revision: 1,
            pipeline_cache,
            cache_path: if cache_enabled { cache_path } else { None },
            cache_saved: false,
            transition_pipeline_layout,
            transition_pipelines,
            transition_uniform_buf,
            transition_uniform_bind,
            _placeholder_texture: placeholder_texture,
            placeholder_bind,
            jobs: JobGpu::new(device, queue),
            max_texture_side: device.limits().max_texture_dimension_2d,
        }
    }

    /// Register a completed job's output texture in the image table.
    ///
    /// HDR job outputs (RAW demosaic, gain-map compose) become linear
    /// scene-referred `Rgba32Float` planes with a fresh tone-map uniform;
    /// SDR job outputs (PSD blend) are already premultiplied sRGB bytes and
    /// become `GpuImage`s drawn by the SDR pass. A job output replaces any
    /// existing image of either kind under the same id so `SetScene(Some(id))`
    /// always shows the job result.
    fn insert_job_output(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        completed: CompletedJob,
        tone_map: &ToneMapSettings,
    ) {
        let id = completed.id;
        let view = completed.texture.create_view(&Default::default());
        if completed.hdr {
            let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("siv-jobs-hdr-uniform"),
                size: std::mem::size_of::<HdrToneMapUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = self.make_hdr_bind_group(device, &view, &uniform_buf);
            let hdr_image = GpuHdrImage {
                width: completed.width,
                height: completed.height,
                _texture: completed.texture,
                uniform_buf,
                bind_group,
                // Job outputs are scene-linear sRGB (LinearSrgb, linear
                // transfer, scene-linear reference, no SDR-grade clamp).
                meta: HdrMeta {
                    color_space: 0,
                    transfer: 0,
                    reference: 0,
                    grade_clamp: 0,
                },
            };
            queue.write_buffer(
                &hdr_image.uniform_buf,
                0,
                bytemuck::bytes_of(&hdr_image.uniform(tone_map)),
            );
            self.images.remove(&id);
            self.hdr_images.insert(id, hdr_image);
        } else {
            let image = GpuImage {
                width: completed.width,
                height: completed.height,
                _texture: completed.texture,
                bind_groups: [
                    self.make_bind_group(device, &view, 0),
                    self.make_bind_group(device, &view, 1),
                ],
            };
            self.hdr_images.remove(&id);
            self.images.insert(id, image);
        }
        self.bump_content_revision();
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

    fn ensure_snapshot_vertex_capacity(&mut self, device: &wgpu::Device, slot: usize, quads: u32) {
        let slot = slot.min(1);
        if quads <= self.snapshot_capacity_quads[slot] {
            return;
        }
        let mut capacity = self.snapshot_capacity_quads[slot].max(16);
        while capacity < quads {
            capacity = capacity.saturating_mul(2);
        }
        self.snapshot_vertex_bufs[slot] = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("siv-canvas-snapshot-vertices"),
            size: u64::from(capacity) * 4 * std::mem::size_of::<[f32; 4]>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.snapshot_capacity_quads[slot] = capacity;
    }

    fn bump_content_revision(&mut self) {
        self.content_revision = self.content_revision.wrapping_add(1);
    }

    /// Keep only SDR tiles matching `keep`, updating the byte count.
    fn retain_tiles(&mut self, keep: impl Fn(&TileKey) -> bool) {
        let before = self.tiles.len();
        self.tiles.retain(|key, _| keep(key));
        if self.tiles.len() != before {
            self.tile_bytes = self.tiles.values().map(|tile| tile.image.bytes()).sum();
            self.bump_content_revision();
        }
    }

    /// Keep only HDR tiles matching `keep`, updating the byte count.
    fn retain_hdr_tiles(&mut self, keep: impl Fn(&TileKey) -> bool) {
        let before = self.hdr_tiles.len();
        self.hdr_tiles.retain(|key, _| keep(key));
        if self.hdr_tiles.len() != before {
            self.hdr_tile_bytes = self
                .hdr_tiles
                .values()
                .map(|tile| tile.image.bytes())
                .sum();
            self.bump_content_revision();
        }
    }

    /// Evict least-recently-used tiles above the shared memory budget (SDR
    /// and HDR tiles count together). Tiles used by the frame being built
    /// (`last_used_frame == current_frame`) are never evicted, so a frame's
    /// draw set is stable even when it alone exceeds the budget.
    fn evict_tiles(&mut self, current_frame: u64) {
        while self.tile_bytes + self.hdr_tile_bytes > self.tile_budget_bytes {
            let sdr_oldest = self
                .tiles
                .iter()
                .filter(|(_, tile)| tile.last_used_frame < current_frame)
                .min_by_key(|(_, tile)| tile.last_used_frame)
                .map(|(key, tile)| (tile.last_used_frame, *key));
            let hdr_oldest = self
                .hdr_tiles
                .iter()
                .filter(|(_, tile)| tile.last_used_frame < current_frame)
                .min_by_key(|(_, tile)| tile.last_used_frame)
                .map(|(key, tile)| (tile.last_used_frame, *key));
            let pick = match (sdr_oldest, hdr_oldest) {
                (Some(a), Some(b)) if a.0 <= b.0 => Some((true, a.1)),
                (Some(_), Some(b)) => Some((false, b.1)),
                (Some(a), None) => Some((true, a.1)),
                (None, Some(b)) => Some((false, b.1)),
                (None, None) => None,
            };
            let Some((is_sdr, key)) = pick else {
                break;
            };
            if is_sdr {
                if let Some(removed) = self.tiles.remove(&key) {
                    self.tile_bytes = self.tile_bytes.saturating_sub(removed.image.bytes());
                    self.bump_content_revision();
                }
            } else if let Some(removed) = self.hdr_tiles.remove(&key) {
                self.hdr_tile_bytes = self
                    .hdr_tile_bytes
                    .saturating_sub(removed.image.bytes());
                self.bump_content_revision();
            }
        }
    }

    /// Save the pipeline cache once (on a helper thread) after the first
    /// rendered frame, when a cache and a path are configured.
    fn maybe_save_pipeline_cache(&mut self) {
        if self.cache_saved {
            return;
        }
        if let (Some(cache), Some(path)) = (self.pipeline_cache.clone(), self.cache_path.clone()) {
            self.cache_saved = true;
            pipeline_cache::save_pipeline_cache_in_background(cache, path);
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
                    true,
                    self.pipeline_cache.as_ref(),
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
                    true,
                    self.pipeline_cache.as_ref(),
                );
                self.hdr_pipelines.insert(format, hdr_pipeline);
                let transition_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("siv-canvas-transition"),
                    source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("transition.wgsl"))),
                });
                let transition_pipeline = create_pipeline(
                    device,
                    &self.transition_pipeline_layout,
                    &transition_shader,
                    format,
                    SDR_BLEND,
                    false,
                    self.pipeline_cache.as_ref(),
                );
                self.transition_pipelines.insert(format, transition_pipeline);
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

/// `vertex_buffers`: `true` for pipelines drawing the shared quad vertex
/// buffer (position + uv per vertex); `false` for fullscreen-triangle
/// pipelines that generate vertices from `@builtin(vertex_index)`. A pipeline
/// that declares a vertex buffer layout fails validation if the buffer is not
/// bound at draw time, so the transition pass must not declare one.
#[allow(clippy::too_many_arguments)]
fn create_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    blend: wgpu::BlendState,
    vertex_buffers: bool,
    cache: Option<&wgpu::PipelineCache>,
) -> wgpu::RenderPipeline {
    const VERTEX_ATTRS: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2];
    let buffers = [Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<[f32; 4]>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &VERTEX_ATTRS,
    })];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("siv-canvas"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: if vertex_buffers { &buffers } else { &[] },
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
        cache,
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
        let start_pixels = row_start as usize * width as usize;
        let count_pixels = rows as usize * width as usize;
        match self {
            // RGBA8: 1 element per pixel.
            UploadPixels::Sdr(pixels) => {
                let start = start_pixels * 4;
                let end = start + count_pixels * 4;
                &pixels[start..end]
            }
            // RGBA32F: 4 f32 elements per pixel.
            UploadPixels::Hdr(pixels) => {
                let start = start_pixels * 4;
                let end = start + count_pixels * 4;
                bytemuck::cast_slice(&pixels[start..end])
            }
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
    hdr_tiles_completed: usize,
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
                    gpu.bump_content_revision();
                }
                UploadTarget::HdrImage { id } => {
                    let hdr_image = make_hdr_image(
                        gpu,
                        device,
                        queue,
                        texture,
                        &view,
                        job.width,
                        job.height,
                        job.hdr.unwrap_or(HdrMeta::default()),
                        tone_map,
                    );
                    gpu.hdr_images.insert(id, hdr_image);
                    stats.images_completed += 1;
                    gpu.bump_content_revision();
                }
                UploadTarget::HdrTile { key } => {
                    let hdr_image = make_hdr_image(
                        gpu,
                        device,
                        queue,
                        texture,
                        &view,
                        job.width,
                        job.height,
                        job.hdr.unwrap_or(HdrMeta::default()),
                        tone_map,
                    );
                    let bytes = hdr_image.bytes();
                    if let Some(old) = gpu.hdr_tiles.insert(
                        key,
                        GpuHdrTile {
                            image: hdr_image,
                            last_used_frame: frame_index,
                        },
                    ) {
                        gpu.hdr_tile_bytes = gpu.hdr_tile_bytes.saturating_sub(old.image.bytes());
                    }
                    gpu.hdr_tile_bytes += bytes;
                    stats.hdr_tiles_completed += 1;
                    gpu.bump_content_revision();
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
                    gpu.bump_content_revision();
                }
            }            stats.completed.push(job.target);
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
    fn upload_rows_slice_packed_rgba8_and_rgba32f() {
        // 3x2 SDR image (24 bytes): row 1 is bytes 12..24.
        let sdr = UploadPixels::Sdr(Arc::from((0u8..24).collect::<Vec<u8>>()));
        assert_eq!(sdr.bytes_per_pixel(), 4);
        assert_eq!(sdr.row_bytes(0, 3, 1), &(0u8..12).collect::<Vec<u8>>()[..]);
        assert_eq!(sdr.row_bytes(1, 3, 1), &(12u8..24).collect::<Vec<u8>>()[..]);
        assert_eq!(sdr.row_bytes(0, 3, 2).len(), 24);
        // 3x2 HDR image: 6 RGBA32F pixels = 24 floats = 96 bytes; row 1 = 12 floats (48 bytes).
        let floats: Vec<f32> = (0..24).map(|v| v as f32).collect();
        let hdr = UploadPixels::Hdr(Arc::from(floats.into_boxed_slice()));
        assert_eq!(hdr.bytes_per_pixel(), 16);
        assert_eq!(hdr.row_bytes(0, 3, 1).len(), 3 * 16);
        assert_eq!(hdr.row_bytes(0, 3, 2).len(), 6 * 16);
        let row1: &[f32] = bytemuck::cast_slice(hdr.row_bytes(1, 3, 1));
        assert_eq!(row1, &[12.0, 13.0, 14.0, 15.0, 16.0, 17.0, 18.0, 19.0, 20.0, 21.0, 22.0, 23.0]);
        // Every byte of the HDR buffer is reachable through row bands.
        let all: Vec<u8> = (0..2u32).flat_map(|row| hdr.row_bytes(row, 3, 1).to_vec()).collect();
        assert_eq!(all.len(), 96);
    }

    #[test]
    fn shaders_parse_as_wgsl() {
        naga::front::wgsl::parse_str(include_str!("sdr.wgsl")).expect("sdr.wgsl parses");
        naga::front::wgsl::parse_str(include_str!("hdr.wgsl")).expect("hdr.wgsl parses");
        naga::front::wgsl::parse_str(include_str!("transition.wgsl"))
            .expect("transition.wgsl parses");
    }

    #[test]
    fn screen_to_uv_inverts_rotation_and_offset() {
        // 400x200 image, rotation 1 (CW), 1:1 at 2x in a 1000x800 canvas, pan (30,-10).
        let canvas = Vec2::new(1000.0, 800.0);
        let layout = crate::geometry::compute_plane_layout(
            Vec2::new(400.0, 200.0),
            1,
            crate::bridge::ScaleMode::OriginalSize,
            2.0,
            [30.0, -10.0],
            canvas,
            1.0,
        )
        .unwrap();
        let m = screen_to_uv(&layout);
        // The un-rotated rect corner (uv 0,0) rotated into screen space maps back to (0,0).
        let rect = layout.unrotated_dest;
        let pivot = layout.pivot;
        let fwd = |u: f32, v: f32| {
            let p = Vec2::new(
                rect.min.x + u * rect.width(),
                rect.min.y + v * rect.size().y,
            );
            let d = p - pivot;
            let r = Vec2::new(-d.y, d.x); // one clockwise quarter turn
            pivot + r
        };
        for (u, v) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.3, 0.7)] {
            let s = fwd(u, v);
            let got_u = m.a * s.x + m.b * s.y + m.c;
            let got_v = m.d * s.x + m.e * s.y + m.f;
            assert!((got_u - u).abs() < 1e-4, "u {u} -> {got_u}");
            assert!((got_v - v).abs() < 1e-4, "v {v} -> {got_v}");
        }
    }

    #[test]
    fn shift_and_scale_layouts_move_the_mapped_quad() {
        let canvas = Vec2::new(800.0, 600.0);
        let layout = crate::geometry::compute_plane_layout(
            Vec2::new(200.0, 100.0),
            0,
            crate::bridge::ScaleMode::OriginalSize,
            1.0,
            [0.0, 0.0],
            canvas,
            1.0,
        )
        .unwrap();
        // dest is centred: min (300, 250), max (500, 350).
        let shifted = shift_layout(&layout, 40.0, -20.0);
        assert_eq!(shifted.dest.min, Vec2::new(340.0, 230.0));
        assert_eq!(shifted.pivot, Vec2::new(440.0, 280.0));
        let m = screen_to_uv(&shifted);
        let uv = |x: f32, y: f32| (m.a * x + m.b * y + m.c, m.d * x + m.e * y + m.f);
        let (u, v) = uv(340.0, 230.0);
        assert!((u - 0.0).abs() < 1e-4 && (v - 0.0).abs() < 1e-4);
        let (u, v) = uv(540.0, 330.0);
        assert!((u - 1.0).abs() < 1e-4 && (v - 1.0).abs() < 1e-4);

        let scaled = scale_layout_about_center(&layout, 1.05);
        // 210x105 about (400, 300).
        assert!((scaled.dest.width() - 210.0).abs() < 1e-3);
        assert!((scaled.dest.size().y - 105.0).abs() < 1e-3);
        assert_eq!(scaled.pivot, layout.pivot);
        let m = screen_to_uv(&scaled);
        let (u, v) = (m.a * 295.0 + m.b * 247.5 + m.c, m.d * 295.0 + m.e * 247.5 + m.f);
        assert!((u - 0.0).abs() < 1e-4 && (v - 0.0).abs() < 1e-4);
    }

    #[test]
    fn transition_flags_encode_as_integer_valued_floats() {
        // Fade, from+to present, forward: 0 + 16 + 32 + 64 = 112.
        let f = encode_transition_flags(TransitionStyle::Fade, true, true, true);
        assert_eq!(f, 112.0);
        let d = f as u32;
        assert_eq!(d & 0x0F, 0);
        assert_ne!(d & 16, 0);
        assert_ne!(d & 32, 0);
        assert_ne!(d & 64, 0);
        // Curtain, no from, to present, backward: 6 + 32 = 38.
        let f = encode_transition_flags(TransitionStyle::Curtain, false, true, false);
        assert_eq!(f, 38.0);
        assert_eq!(f as u32, 6 | 32);
        // Never denormal: every encoding is either 0.0 or a normal float.
        for style in TransitionStyle::RANDOM_POOL {
            for (hf, ht, fw) in [(false, false, false), (true, false, true), (false, true, true), (true, true, true)] {
                let bits = encode_transition_flags(style, hf, ht, fw);
                assert!(bits.fract() == 0.0);
                assert!(bits == 0.0 || bits >= f32::MIN_POSITIVE, "{bits} would be denormal");
            }
        }
    }

    #[test]
    fn random_style_resolves_into_the_upstream_pool() {
        for seed in 0..64u64 {
            let style = resolve_transition_style(TransitionStyle::Random, seed);
            assert!(TransitionStyle::RANDOM_POOL.contains(&style));
            assert_ne!(style, TransitionStyle::None);
            assert_ne!(style, TransitionStyle::Random);
        }
        assert_eq!(
            resolve_transition_style(TransitionStyle::Curtain, 5),
            TransitionStyle::Curtain
        );
        let all: std::collections::HashSet<&str> = (0..200u64)
            .map(|seed| resolve_transition_style(TransitionStyle::Random, seed).name())
            .collect();
        assert_eq!(all.len(), TransitionStyle::RANDOM_POOL.len());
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

    #[test]
    fn hdr_tile_validation_rejects_bad_tiles() {
        let tile = |w, h, ts, col, row, floats| {
            HdrTileUpload::new(1, ts, col, row, w, h, Arc::from(vec![0f32; floats]))
        };
        assert_eq!(validate_hdr_tile(&tile(256, 256, 256, 0, 0, 256 * 256 * 4), 8192), Ok(()));
        // Edge tiles may be smaller than the grid pitch.
        assert_eq!(validate_hdr_tile(&tile(16, 8, 256, 3, 2, 16 * 8 * 4), 8192), Ok(()));
        assert_eq!(validate_hdr_tile(&tile(0, 8, 256, 0, 0, 0), 8192), Err("empty"));
        assert_eq!(validate_hdr_tile(&tile(8, 8, 0, 0, 0, 64), 8192), Err("empty"));
        // RGBA32F: four floats per pixel.
        assert_eq!(
            validate_hdr_tile(&tile(8, 8, 256, 0, 0, 8 * 8 * 4 - 1), 8192),
            Err("size_mismatch")
        );
        assert_eq!(
            validate_hdr_tile(&tile(257, 8, 256, 0, 0, 257 * 8 * 4), 8192),
            Err("size_mismatch")
        );
        assert_eq!(
            validate_hdr_tile(&tile(8, 8, 256, u32::MAX, 0, 8 * 8 * 4), 8192),
            Err("too_large")
        );
        assert_eq!(
            validate_hdr_tile(&tile(8193, 1, 8193, 0, 0, 8193 * 4), 8192),
            Err("too_large")
        );
    }

    #[test]
    fn hdr_tile_metadata_maps_to_shader_discriminants() {
        use crate::bridge::{HdrColorSpace, HdrReference, HdrTransfer};
        let tile = HdrTileUpload::new(1, 256, 1, 2, 8, 8, Arc::from(vec![0f32; 256]))
            .with_color_space(HdrColorSpace::Rec2020Linear)
            .with_transfer(HdrTransfer::Hlg)
            .with_reference(HdrReference::SdrGainMapBase)
            .with_sdr_grade_clamp(true);
        let meta = HdrMeta::from_hdr_tile(&tile);
        assert_eq!(meta.color_space, 2);
        assert_eq!(meta.transfer, 3);
        assert_eq!(meta.reference, 2);
        assert_eq!(meta.grade_clamp, 1);
        let default = HdrMeta::default();
        assert_eq!((default.color_space, default.transfer, default.reference, default.grade_clamp), (0, 0, 0, 0));
    }

    #[test]
    fn recommended_upload_budget_follows_canvas_megapixels() {
        // Logical size at scale 1.0: 1000x800 = 0.8 MP -> 16 MiB.
        assert_eq!(recommend_upload_budget(1000, 800, 1.0), SDR_UPLOAD_BUDGET_TIERS[0]);
        // 1920x1080 = 2.07 MP -> 16 MiB; at scale 1.5 = 4.66 MP -> 32 MiB.
        assert_eq!(recommend_upload_budget(1920, 1080, 1.0), SDR_UPLOAD_BUDGET_TIERS[0]);
        assert_eq!(recommend_upload_budget(1920, 1080, 1.5), SDR_UPLOAD_BUDGET_TIERS[1]);
        // 1920x1080 at 2.0 = 8.29 MP -> 32 MiB.
        assert_eq!(recommend_upload_budget(1920, 1080, 2.0), SDR_UPLOAD_BUDGET_TIERS[1]);
        // 2560x1440 at 2.0 = 14.75 MP -> 32 MiB; 3840x2160 at 2.0 = 33.2 MP -> 64 MiB.
        assert_eq!(recommend_upload_budget(2560, 1440, 2.0), SDR_UPLOAD_BUDGET_TIERS[1]);
        assert_eq!(recommend_upload_budget(3840, 2160, 2.0), SDR_UPLOAD_BUDGET_TIERS[2]);
        // Bad scale / zero size fall back to the default tier.
        assert_eq!(recommend_upload_budget(1920, 1080, f32::NAN), SDR_UPLOAD_BUDGET_TIERS[0]);
        assert_eq!(recommend_upload_budget(1920, 1080, 0.0), SDR_UPLOAD_BUDGET_TIERS[0]);
        assert_eq!(recommend_upload_budget(0, 0, 2.0), SDR_UPLOAD_BUDGET_TIERS[0]);
        // Every answer is one of the tiers.
        for (w, h, s) in [(640, 480, 1.0), (800, 600, 2.0), (1920, 1080, 3.0), (7680, 4320, 2.0)] {
            assert!(SDR_UPLOAD_BUDGET_TIERS.contains(&recommend_upload_budget(w, h, s)));
        }
    }

    #[test]
    fn upload_budget_is_clamped_to_at_least_one_byte() {
        assert_eq!(sanitize_upload_budget(0), 1);
        assert_eq!(sanitize_upload_budget(1), 1);
        assert_eq!(sanitize_upload_budget(32 << 20), 32 << 20);
    }

    #[test]
    fn transition_snapshot_dimensions_preserve_aspect_within_cap() {
        // Already within the cap: unchanged.
        assert_eq!(snapshot_dimensions([640, 400], 4096), [640, 400]);
        assert_eq!(snapshot_dimensions([4096, 4096], 4096), [4096, 4096]);
        // Landscape 10000x5000 -> 4096x2048.
        assert_eq!(snapshot_dimensions([10000, 5000], 4096), [4096, 2048]);
        // Portrait 5000x10000 -> 2048x4096.
        assert_eq!(snapshot_dimensions([5000, 10000], 4096), [2048, 4096]);
        // Extreme strip keeps at least one pixel on the short side.
        assert_eq!(snapshot_dimensions([100000, 1], 4096), [4096, 1]);
        // Degenerate input never yields a zero dimension.
        assert_eq!(snapshot_dimensions([0, 0], 4096), [1, 1]);
        assert_eq!(snapshot_dimensions([10, 10], 0), [1, 1]);
        // Aspect ratio is preserved within rounding.
        let [sw, sh] = snapshot_dimensions([8001, 4500], 2048);
        assert!(sw <= 2048 && sh <= 2048 && sw == 2048);
        assert!((sw as f64 / sh as f64 - 8001.0 / 4500.0).abs() < 0.01);
    }

    #[test]
    fn snapshot_quad_maps_logical_pixels_to_ndc() {
        // Full extent: the whole snapshot.
        let full = snapshot_quad([0, 0, 800, 600], [800, 600]).unwrap();
        assert_eq!(full[0], [-1.0, 1.0, 0.0, 0.0]);
        assert_eq!(full[1], [1.0, 1.0, 1.0, 0.0]);
        assert_eq!(full[2], [1.0, -1.0, 1.0, 1.0]);
        assert_eq!(full[3], [-1.0, -1.0, 0.0, 1.0]);
        // Top-right quadrant.
        let q = snapshot_quad([400, 0, 800, 300], [800, 600]).unwrap();
        assert_eq!(q[0], [0.0, 1.0, 0.0, 0.0]);
        assert_eq!(q[2], [1.0, 0.0, 1.0, 1.0]);
        // Degenerate rectangles are skipped.
        assert!(snapshot_quad([0, 0, 0, 10], [800, 600]).is_none());
        assert!(snapshot_quad([0, 0, 10, 10], [0, 600]).is_none());
    }

    #[test]
    fn tiles_extent_and_tile_rects_use_tile_metadata() {
        let key = |col, row| TileKey { id: 5, tile_size: 512, col, row };
        // 6x4 grid of 512 tiles over 2600x1800: last column 40 px wide, last row 264 px tall.
        let extent = tiles_extent([
            (512, 0, 0, 512, 512),
            (512, 5, 0, 40, 512),
            (512, 0, 3, 512, 264),
            (512, 5, 3, 40, 264),
        ]);
        assert_eq!(extent, Some([5 * 512 + 40, 3 * 512 + 264]));
        assert_eq!(tiles_extent(std::iter::empty()), None);
        // Overflowing coordinates are rejected rather than wrapping.
        assert_eq!(tiles_extent([(u32::MAX, 2, 0, 256, 256)]), None);

        // Tile rects clamp to the logical extent and the tile's own size.
        assert_eq!(tile_rect_in_logical([2600, 1800], &key(0, 0), 512, 512), Some([0, 0, 512, 512]));
        assert_eq!(tile_rect_in_logical([2600, 1800], &key(5, 0), 40, 512), Some([2560, 0, 2600, 512]));
        assert_eq!(tile_rect_in_logical([2600, 1800], &key(5, 3), 40, 264), Some([2560, 1536, 2600, 1800]));
        // A tile larger than the remaining extent is clipped.
        assert_eq!(tile_rect_in_logical([1000, 600], &key(1, 1), 512, 512), Some([512, 512, 1000, 600]));
        assert_eq!(tile_rect_in_logical([1000, 600], &key(2, 0), 512, 512), None);
        assert_eq!(tile_rect_in_logical([1000, 600], &key(0, 2), 512, 512), None);
    }}