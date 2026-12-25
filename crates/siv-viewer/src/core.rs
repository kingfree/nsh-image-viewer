// SPDX-License-Identifier: GPL-3.0-only
//! `ViewerCore`: the headless viewer controller (engine thread).
//!
//! Coordinates the file list + scanner, loader requests / result gating, image cache and GPU
//! uploads through [`RenderSink`], view transform, tiles, HDR tone-map state, animation
//! playback, slideshow and the transition state machine. No method decodes, reads image files
//! synchronously or blocks: decoding/scanning run on the worker pools of `siv_core`, GPU
//! uploads run in the renderer when it drains the queued `RenderCmd`s.
//!
//! Ports upstream `src/app/image_management/*` (navigation, install, preload scheduling,
//! cache eviction, preview handling, directory scan glue) and the state parts of
//! `src/app/rendering/transitions.rs` / `src/app/input/actions.rs`.

use crate::animation::{clamp_frame_delay, AnimationState};
use crate::command::ViewerCommand;
use crate::gate::{
    GateDecision, ResultGateContext, gate_load_result, gate_preview_result, gate_tile_result,
};
use crate::geometry::{
    CanvasMetrics, ViewState, ZOOM_STEP, core_scale_mode, render_scale_mode,
};
use crate::hdr::{
    HdrInfo, HdrPlane, HdrSummary, ToneMapState, build_hdr_plane, core_output_mode, hdr_summary_from_metadata,
};
use crate::jobs::{DeferredHdrJob, deferred_hdr_job};
use crate::preload::{
    MAX_CONCURRENT_DECODER_LOADS, PreloadBudgetDecision, PreloadBudgets,
    decide_preload_for_budget, effective_prefetch_window_distance, estimate_preload_decode_bytes,
    prefetch_cache_retention, prefetch_circular_distance, prefetch_window_neighbors_in_direction,
    remote_adjusted_prefetch_window_distance, should_skip_remote_preload_candidate,
    should_request_oversized_preload_candidate, should_skip_background_preloads_for_memory,
};
use crate::sink::RenderSink;
use crate::slideshow::{
    AutoSwitchStep, SetSlideshow, SlideshowState, auto_switch_step, shuffle_order,
};
use crate::snapshot::{
    AnimationInfo, AssetQuality, ImageMode, LoadingInfo, LoadingStage, PixelDepth, PsdBlendPath,
    PsdInfo, RawDemosaicPath, RawInfo, RawRenderKind, ViewerSnapshot,
};
use crate::tiles::{TilePixelSource, TileState, bump_tile_cache_epoch};
use crate::transition::{
    TransitionPhase, TransitionState, navigation_is_forward, render_transition_style,
    core_transition_style,
};

use siv_core::hdr::tiled::HdrTiledSource;
use siv_core::hdr::types::HdrImageBuffer;
use siv_core::loader::{
    AnimationFrame, DecodeProfile, DecodedImage, DisplayRequirements, HdrAnimationFrame, ImageData,
    ImageLoader, LoadIntent, LoadResult, LoaderOutput, PreviewBundle, PreviewResult, PreviewStage,
    PsdDecodeStage, PsdOsdInfo, PsdStageDetail, RawDemosaicBackend, RawOsdInfo, RawRenderPixels,
    RenderShape, TileDecodeSource, TilePixelKind, TileResult, TiledImageSource,
    HDR_CAPACITY_MATCH_EPSILON, source_key_for_path,
};
use siv_core::psb_layer_composite::probe_psd_layers;
use siv_core::psb_section_index::PsdSectionIndex;
use siv_core::scanner::{ScanMessage, scan_directory};
use siv_core::settings::{RawDemosaicMode, Settings};
use siv_core::tile_cache::{self, PIXEL_CACHE, TileCoord};

use siv_extras::metadata::read_exif_rows;
use siv_extras::pixel::{RgbaImageSource, SharedPixelSource};
use siv_render::{
    CanvasBridge, DEFAULT_BACKGROUND, DEFAULT_UPLOAD_BUDGET, GpuJob, GpuJobKind, HdrImageUpload,
    ImageId, ImageUpload, RenderCmd, ScaleMode, TileUpload, ToneMapSettings, TransitionStyle,
};
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Upper bound of loader outputs processed per `pump()` call (keeps one pump short while
/// still draining bursts; anything left stays queued in the loader channel).
const MAX_OUTPUTS_PER_PUMP: usize = 128;
/// Visible tiles requested per `update_tile_requests` pass (the rest are requested on the
/// following pumps as results arrive).
const TILE_REQUESTS_PER_PUMP: usize = 32;

/// No-op wake callback (tests / headless harnesses).
pub fn noop_wake() -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(|| {})
}

// ---------------------------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------------------------

/// Construction parameters for [`ViewerCore`].
#[derive(Clone)]
pub struct ViewerConfig {
    /// Where GPU commands are queued (real: [`CanvasBridge`]; tests: [`RecordingSink`]).
    pub sink: Arc<dyn RenderSink>,
    /// Called from scanner / loader worker threads when new output may be available. The app
    /// uses it to wake the engine task that calls [`ViewerCore::pump`].
    pub wake: Arc<dyn Fn() + Send + Sync>,
    /// Initial GPU view size (physical pixels + pixels-per-point).
    pub canvas: CanvasMetrics,
    /// Initial settings (the controller keeps its own copy; read it back with
    /// [`ViewerCore::settings`] for persistence).
    pub settings: Settings,
    /// Neighbour preload radius each way (0 = use [`crate::preload::PREFETCH_WINDOW_DISTANCE`]).
    pub preload_window: usize,
    /// Byte budgets; `None` derives them from system RAM (upstream `compute_preload_budgets`).
    pub budgets: Option<PreloadBudgets>,
    /// Optional asset-cache budget override applied on top of `budgets`.
    pub cache_budget_bytes: Option<u64>,
}

impl ViewerConfig {
    /// Minimal configuration. For the real bridge use [`Self::with_bridge`].
    pub fn new(
        sink: Arc<dyn RenderSink>,
        wake: Arc<dyn Fn() + Send + Sync>,
        canvas: CanvasMetrics,
        settings: Settings,
    ) -> Self {
        Self {
            sink,
            wake,
            canvas,
            settings,
            preload_window: 0,
            budgets: None,
            cache_budget_bytes: None,
        }
    }

    /// Configuration backed by a [`CanvasBridge`] (one per GPU view).
    pub fn with_bridge(
        bridge: CanvasBridge,
        wake: Arc<dyn Fn() + Send + Sync>,
        canvas: CanvasMetrics,
        settings: Settings,
    ) -> Self {
        Self::new(Arc::new(bridge), wake, canvas, settings)
    }

    pub fn with_preload_window(mut self, window: usize) -> Self {
        self.preload_window = window;
        self
    }

    pub fn with_budgets(mut self, budgets: PreloadBudgets) -> Self {
        self.budgets = Some(budgets);
        self
    }

    pub fn with_cache_budget_bytes(mut self, bytes: u64) -> Self {
        self.cache_budget_bytes = Some(bytes);
        self
    }
}

// ---------------------------------------------------------------------------------------------
// Internal state
// ---------------------------------------------------------------------------------------------

/// Per-frame GPU upload budget recommended for this canvas (>4 MP physical uses 32/64 MiB).
fn upload_budget_for_canvas(canvas: CanvasMetrics) -> usize {
    let scale = if canvas.scale_factor.is_finite() && canvas.scale_factor > 0.0 {
        canvas.scale_factor
    } else {
        1.0
    };
    let width_pt = (canvas.physical_width as f32 / scale).round().max(1.0) as u32;
    let height_pt = (canvas.physical_height as f32 / scale).round().max(1.0) as u32;
    siv_render::recommend_upload_budget(width_pt, height_pt, scale)
}

#[derive(Debug, Clone)]
struct FileEntry {
    path: PathBuf,
    /// On-disk size from the scanner (0 = unknown; skips the preload byte estimate gate).
    size_bytes: u64,
    /// Modification time (unix seconds) from the scanner.
    modified_unix: Option<i64>,
}

/// Straight (non-premultiplied) RGBA8 pixels kept for the pixel inspector (Arc clone, no copy
/// on the engine thread). `width`/`height` are the buffer's own dimensions, which may be
/// smaller than the logical image size for bootstrap/preview fallbacks of HDR images.
#[derive(Debug, Clone)]
struct RawPixels {
    width: u32,
    height: u32,
    pixels: Arc<Vec<u8>>,
}

impl RawPixels {
    fn from_decoded(decoded: &DecodedImage) -> Option<Self> {
        let len = (decoded.width as usize)
            .checked_mul(decoded.height as usize)?
            .checked_mul(4)?;
        if decoded.width == 0 || decoded.height == 0 || decoded.rgba().len() != len {
            return None;
        }
        Some(Self {
            width: decoded.width,
            height: decoded.height,
            pixels: decoded.arc_pixels(),
        })
    }
}

/// Lifecycle of a submitted GPU compose job for an asset (RAW demosaic / gain-map compose;
/// PSD layer blend if a future path submits one).
struct GpuJobState {
    kind: GpuJobKind,
    /// Kept so `renderer_ready` can re-submit the job after a device rebuild.
    job: GpuJob,
    submitted_at: Instant,
    /// `job_done` was received (output registered on the renderer for the current device).
    done: bool,
    /// `job_failed` reason; failed jobs are not resubmitted on `renderer_ready`.
    failed_reason: Option<String>,
}

/// EXIF camera fields read on a background worker (RAW/PSD probe).
#[derive(Debug, Clone, Default, PartialEq)]
struct RawCameraMeta {
    camera: Option<String>,
    iso: Option<String>,
    exposure_time: Option<String>,
    aperture: Option<String>,
    focal_length: Option<String>,
}

/// PSD/PSB header + layer probe computed on a background worker.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PsdFileProbe {
    layer_count: usize,
    visible_layer_count: usize,
    color_mode: Option<&'static str>,
    depth_bits: u16,
    channels: Option<u32>,
    is_psb: bool,
}

/// Result of a background metadata probe (EXIF camera rows and/or PSD header/layer probe).
struct MetaResult {
    path: PathBuf,
    camera: Option<RawCameraMeta>,
    psd: Option<PsdFileProbe>,
}

fn psd_stage_label(stage: PsdDecodeStage) -> &'static str {
    match stage {
        PsdDecodeStage::P1 => "P1",
        PsdDecodeStage::P2 => "P2",
        PsdDecodeStage::P25a => "P2.5a",
        PsdDecodeStage::P25b => "P2.5b",
        PsdDecodeStage::P3 => "P3",
    }
}

fn psd_detail_label(detail: PsdStageDetail) -> &'static str {
    match detail {
        PsdStageDetail::Flattened => "flattened",
        PsdStageDetail::Strict => "strict",
        PsdStageDetail::LayerComp => "layer_comp",
        PsdStageDetail::MaxBbox => "max_bbox",
        PsdStageDetail::MaxBboxForceOpen => "max_bbox_force_open",
        PsdStageDetail::ShowAllLayers => "show_all_layers",
        PsdStageDetail::IrThumb => "ir_thumb",
    }
}

/// PSD colour mode code → label (Adobe PSD spec: 0 Bitmap, 1 Grayscale, 2 Indexed, 3 RGB,
/// 4 CMYK, 7 Multichannel, 8 Duotone, 9 Lab).
fn psd_color_mode_label(mode: u16) -> Option<&'static str> {
    match mode {
        0 => Some("Bitmap"),
        1 => Some("Grayscale"),
        2 => Some("Indexed"),
        3 => Some("RGB"),
        4 => Some("CMYK"),
        7 => Some("Multichannel"),
        8 => Some("Duotone"),
        9 => Some("Lab"),
        _ => None,
    }
}

fn raw_camera_from_rows(rows: &[siv_extras::metadata::TagRow]) -> RawCameraMeta {
    let value = |label: &str| {
        rows.iter()
            .find(|row| row.label == label)
            .map(|row| row.value.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let make = value("Camera make");
    let model = value("Camera model");
    let camera = match (make, model) {
        (Some(make), Some(model)) if !model.to_ascii_lowercase().starts_with(&make.to_ascii_lowercase()) => {
            Some(format!("{make} {model}"))
        }
        (_, Some(model)) => Some(model),
        (Some(make), None) => Some(make),
        (None, None) => None,
    };
    RawCameraMeta {
        camera,
        iso: value("ISO speed"),
        exposure_time: value("Exposure time"),
        aperture: value("Aperture (f-number)"),
        focal_length: value("Focal length"),
    }
}

/// RAW/PSD metadata probe run on a short-lived background thread: EXIF camera rows for RAW
/// files and the PSD header + layer probe for Photoshop documents. Never blocks the engine.
fn spawn_metadata_probe(
    path: PathBuf,
    need_camera: bool,
    need_psd: bool,
    tx: Sender<MetaResult>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let spawned = std::thread::Builder::new()
        .name("siv-viewer-meta".to_string())
        .spawn(move || {
            let camera = if need_camera {
                match read_exif_rows(&path) {
                    Ok(rows) => Some(raw_camera_from_rows(&rows)),
                    Err(_) => Some(RawCameraMeta::default()),
                }
            } else {
                None
            };
            let psd = if need_psd {
                std::fs::read(&path).ok().and_then(|bytes| {
                    let index = PsdSectionIndex::parse(&bytes).ok();
                    let layers = probe_psd_layers(&bytes).ok();
                    let probe = layers?;
                    Some(PsdFileProbe {
                        layer_count: probe.layers,
                        visible_layer_count: probe.visible_layers,
                        color_mode: index
                            .as_ref()
                            .map(|i| i.color_mode)
                            .or(Some(probe.color_mode))
                            .and_then(psd_color_mode_label),
                        depth_bits: probe.depth,
                        channels: index.as_ref().map(|i| i.channels),
                        is_psb: probe.is_psb,
                    })
                })
            } else {
                None
            };
            if camera.is_none() && psd.is_none() {
                return;
            }
            if tx.send(MetaResult { path, camera, psd }).is_ok() {
                wake();
            }
        });
    if let Err(err) = spawned {
        log::debug!("[siv-viewer] metadata probe thread not spawned: {err}");
    }
}

/// Premultiplied sRGB RGBA8 upload payload (`siv_render::ImageUpload` format).
#[derive(Debug, Clone)]
struct SdrTexture {
    width: u32,
    height: u32,
    pixels: Arc<[u8]>,
}

impl SdrTexture {
    fn from_decoded(decoded: &DecodedImage) -> Option<Self> {
        let len = (decoded.width as usize)
            .checked_mul(decoded.height as usize)?
            .checked_mul(4)?;
        if decoded.width == 0 || decoded.height == 0 || decoded.rgba().len() != len {
            return None;
        }
        Some(Self {
            width: decoded.width,
            height: decoded.height,
            pixels: premultiply_rgba8_srgb(decoded.rgba()).into(),
        })
    }
}

/// Premultiply straight RGBA8 sRGB pixels into the renderer's upload format
/// (`c' = round(c * a / 255)`; opaque pixels are unchanged). Matches the contract's
/// definition of `ImageUpload::pixels`.
pub fn premultiply_rgba8_srgb(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len());
    for px in src.chunks_exact(4) {
        let a = px[3] as u32;
        if a == 255 {
            out.extend_from_slice(px);
        } else if a == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let premul = |c: u8| -> u8 { ((c as u32 * a + 127) / 255) as u8 };
            out.extend_from_slice(&[premul(px[0]), premul(px[1]), premul(px[2]), px[3]]);
        }
    }
    // Trailing bytes (should not happen for validated buffers) are copied unchanged.
    let done = src.len() - src.len() % 4;
    out.extend_from_slice(&src[done..]);
    out
}

enum AssetKind {
    Static {
        sdr: Option<SdrTexture>,
        hdr: Option<HdrPlane>,
    },
    Tiled {
        sdr_source: Arc<dyn TiledImageSource>,
        /// Kept for a later HDR-tiles milestone; SDR tiles are displayed this round.
        #[allow(dead_code)]
        hdr_source: Option<Arc<dyn HdrTiledSource>>,
        preview: Option<SdrTexture>,
        tile_size: u32,
    },
    Animated {
        frames: Arc<Vec<AnimationFrame>>,
        hdr_frames: Option<Arc<Vec<HdrAnimationFrame>>>,
        delays: Arc<Vec<Duration>>,
    },
}

struct InstalledAsset {
    id: ImageId,
    /// Logical (full-document) pixel size used for layout / zoom math.
    dimensions: [u32; 2],
    quality: AssetQuality,
    #[allow(dead_code)]
    profile: DecodeProfile,
    kind: AssetKind,
    hdr: Option<HdrSummary>,
    /// Straight RGBA8 pixels for the pixel inspector (static / HDR-fallback / preview).
    sdr_raw: Option<RawPixels>,
    /// Pending / completed / failed GPU compose job (RAW demosaic, gain-map compose).
    gpu_job: Option<GpuJobState>,
    /// RAW loader diagnostics (OSD info) when this asset came from a RAW decode.
    raw_osd: Option<RawOsdInfo>,
    /// PSD/PSB decode stage info when this asset came from a Photoshop document.
    psd_osd: Option<PsdOsdInfo>,
    /// Wall time from `request_load` to install (includes queueing).
    load_ms: Option<u64>,
    bytes: usize,
    last_used: u64,
}

impl InstalledAsset {
    fn recompute_bytes(&mut self) {
        self.bytes = Self::kind_bytes(&self.kind)
            + self.sdr_raw.as_ref().map_or(0, |r| r.pixels.len());
    }

    /// Renderable as a transition source/target: has a full SDR texture, an HDR plane, or a
    /// tiled preview. (Tiled images without a preview still render through tiles when they are
    /// the current scene; they just do not participate in transitions yet.)
    fn is_render_ready(&self) -> bool {
        match &self.kind {
            AssetKind::Static { sdr, hdr } => sdr.is_some() || hdr.is_some(),
            AssetKind::Tiled { preview, .. } => preview.is_some(),
            AssetKind::Animated { frames, .. } => !frames.is_empty(),
        }
    }

    fn depth(&self) -> PixelDepth {
        // An HDR float plane is live when the uploaded plane or a completed GPU compose job
        // produced it (`HdrSummary::plane_active`); otherwise the SDR texture / tiles are shown.
        if self.hdr.as_ref().is_some_and(|h| h.plane_active) {
            PixelDepth::Float32
        } else {
            PixelDepth::EightBit
        }
    }

    fn kind_bytes(kind: &AssetKind) -> usize {
        match kind {
            AssetKind::Static { sdr, hdr } => {
                sdr.as_ref().map_or(0, |t| t.pixels.len())
                    + hdr.as_ref().map_or(0, |p| p.pixels.len() * std::mem::size_of::<f32>())
            }
            AssetKind::Tiled { preview, .. } => preview.as_ref().map_or(0, |t| t.pixels.len()),
            AssetKind::Animated {
                frames, hdr_frames, ..
            } => {
                let sdr: usize = frames.iter().map(|f| f.rgba().len()).sum();
                let hdr: usize = hdr_frames
                    .as_ref()
                    .map_or(0, |hf| hf.iter().map(|f| f.hdr.rgba_f32.len() * 4).sum());
                sdr + hdr
            }
        }
    }
}

fn sdr_upload_cmd(id: ImageId, texture: &SdrTexture) -> RenderCmd {
    RenderCmd::UploadImage(ImageUpload::new(
        id,
        texture.width,
        texture.height,
        Arc::clone(&texture.pixels),
    ))
}

fn hdr_upload_cmd(id: ImageId, plane: &HdrPlane) -> RenderCmd {
    RenderCmd::UploadHdrImage(plane.upload(id) as HdrImageUpload)
}

/// Commands that (re)upload the visible frame of `asset`: SDR fallback first, then HDR plane.
/// `anim_frame` selects the frame for animated assets (0 for static/tiled).
fn upload_cmds_for_asset(asset: &InstalledAsset, anim_frame: usize) -> Vec<RenderCmd> {
    match &asset.kind {
        AssetKind::Static { sdr, hdr } => {
            let mut cmds = Vec::new();
            if let Some(sdr) = sdr {
                cmds.push(sdr_upload_cmd(asset.id, sdr));
            }
            if let Some(hdr) = hdr {
                cmds.push(hdr_upload_cmd(asset.id, hdr));
            }
            cmds
        }
        AssetKind::Tiled { preview, .. } => preview
            .as_ref()
            .map(|tex| vec![sdr_upload_cmd(asset.id, tex)])
            .unwrap_or_default(),
        AssetKind::Animated {
            frames, hdr_frames, ..
        } => {
            let mut cmds = Vec::new();
            if let Some(frame) = frames.get(anim_frame) {
                let len = (frame.width as usize)
                    .checked_mul(frame.height as usize)
                    .and_then(|v| v.checked_mul(4));
                if len == Some(frame.rgba().len()) {
                    let pixels: Arc<[u8]> = premultiply_rgba8_srgb(frame.rgba()).into();
                    cmds.push(RenderCmd::UploadImage(ImageUpload::new(
                        asset.id,
                        frame.width,
                        frame.height,
                        pixels,
                    )));
                }
            }
            if let Some(hdr_frame) = hdr_frames.as_ref().and_then(|hf| hf.get(anim_frame))
                && let Some(plane) = build_hdr_plane(&hdr_frame.hdr)
            {
                cmds.push(hdr_upload_cmd(asset.id, &plane));
            }
            cmds
        }
    }
}

enum ScanTarget {
    /// Stream batches straight into `files`; sort + remap once at `Done`.
    Open,
    /// Single-file open: collect into `rows`; swap in at `Done` if `focus` is present.
    OpenFileKeep { focus: PathBuf },
    /// Refresh: collect into `rows`; swap in at `Done`, keeping `anchor` current and the
    /// view transform intact.
    Refresh { anchor: PathBuf },
}

struct ScanSession {
    generation: u64,
    rx: Receiver<ScanMessage>,
    cancel: Arc<AtomicBool>,
    target: ScanTarget,
    rows: Vec<FileEntry>,
}

/// Headless viewer controller. See `crates/siv-viewer/docs/CONTRACT-viewer.md`.
pub struct ViewerCore {
    sink: Arc<dyn RenderSink>,
    wake: Arc<dyn Fn() + Send + Sync>,
    loader: ImageLoader,
    settings: Settings,
    canvas: CanvasMetrics,
    view: ViewState,

    files: Vec<FileEntry>,
    current_index: usize,
    open_dir: Option<PathBuf>,
    open_recursive: bool,
    scan: Option<ScanSession>,
    scan_generation: u64,

    next_image_id: ImageId,
    assets: HashMap<usize, InstalledAsset>,
    failed: HashMap<usize, String>,
    preview_stage: HashMap<usize, PreviewStage>,
    refining: HashSet<usize>,
    tiles: Option<TileState>,
    animation: Option<AnimationState>,
    use_counter: u64,

    /// Indices whose RAW GPU demosaic job failed; they load with CPU LibRaw demosaic instead
    /// (upstream `gpu_demosaic_failed_indices` / `raw_demosaic_mode_for_index`).
    gpu_demosaic_failed: HashSet<usize>,
    /// When the current loader request for an index was issued (wall time for `load_ms`).
    load_requested_at: HashMap<usize, Instant>,
    /// In-flight loads preserved across a list reorder: (old index, source key)
    /// of the worker output → the file's index in the new list.
    result_index_remap: HashMap<(usize, u64), usize>,
    /// Background EXIF / PSD probe channel + path-keyed results.
    meta_tx: Sender<MetaResult>,
    meta_rx: Receiver<MetaResult>,
    camera_meta: HashMap<PathBuf, RawCameraMeta>,
    psd_probes: HashMap<PathBuf, PsdFileProbe>,

    tones: ToneMapState,
    transition: TransitionState,
    slideshow: SlideshowState,

    preload_window: usize,
    budgets: PreloadBudgets,

    error_message: Option<String>,
    changed: bool,
}

impl ViewerCore {
    /// Create the controller. Queues `SetBackground` and `SetToneMap` on the sink.
    pub fn new(config: ViewerConfig) -> Self {
        let ViewerConfig {
            sink,
            wake,
            canvas,
            settings,
            preload_window,
            budgets,
            cache_budget_bytes,
        } = config;
        let preload_window = if preload_window == 0 {
            crate::preload::PREFETCH_WINDOW_DISTANCE
        } else {
            preload_window
        };
        let mut budgets = budgets.unwrap_or_else(PreloadBudgets::from_system);
        if let Some(cache_bytes) = cache_budget_bytes {
            budgets.cache_bytes = cache_bytes;
        }
        let canvas = CanvasMetrics::new(
            canvas.physical_width,
            canvas.physical_height,
            canvas.scale_factor,
        );
        let view = ViewState::from_scale_mode(render_scale_mode(settings.scale_mode));
        let tones = ToneMapState::from_settings(&settings);
        let transition = TransitionState::new(
            render_transition_style(settings.transition_style),
            settings.transition_ms,
        );
        let now = Instant::now();
        let slideshow = SlideshowState::from_settings(&settings, now);

        let loader = ImageLoader::new();
        loader.set_output_wake(Arc::clone(&wake));
        loader.set_output_mode(core_output_mode());
        loader.set_hdr_target_capacity(1.0);
        loader.set_hdr_tone_map_settings(tones.to_core());

        sink.push(RenderCmd::SetBackground(DEFAULT_BACKGROUND));
        sink.push(RenderCmd::SetToneMap(tones.to_render()));
        // Large canvases (>4 MP physical) may use a larger per-frame upload
        // budget (32/64 MiB) so a big photo finishes uploading in fewer frames.
        let upload_budget = upload_budget_for_canvas(canvas);
        if upload_budget > DEFAULT_UPLOAD_BUDGET {
            sink.push(RenderCmd::SetUploadBudget { bytes: upload_budget });
        }
        let (meta_tx, meta_rx) = crossbeam_channel::unbounded();

        Self {
            sink,
            wake,
            loader,
            settings,
            canvas,
            view,
            files: Vec::new(),
            current_index: 0,
            open_dir: None,
            open_recursive: false,
            scan: None,
            scan_generation: 0,
            next_image_id: 1,
            assets: HashMap::new(),
            failed: HashMap::new(),
            preview_stage: HashMap::new(),
            refining: HashSet::new(),
            tiles: None,
            animation: None,
            use_counter: 0,
            gpu_demosaic_failed: HashSet::new(),
            load_requested_at: HashMap::new(),
            result_index_remap: HashMap::new(),
            meta_tx,
            meta_rx,
            camera_meta: HashMap::new(),
            psd_probes: HashMap::new(),
            tones,
            transition,
            slideshow,
            preload_window,
            budgets,
            error_message: None,
            changed: false,
        }
    }

    // -----------------------------------------------------------------------------------------
    // Public accessors
    // -----------------------------------------------------------------------------------------

    /// Current settings copy (view/transition/slideshow/HDR/quality fields are kept in sync
    /// with commands so the app can persist them).
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Current canvas metrics.
    pub fn canvas_metrics(&self) -> CanvasMetrics {
        self.canvas
    }

    /// Current file list.
    pub fn files(&self) -> Vec<PathBuf> {
        self.files.iter().map(|f| f.path.clone()).collect()
    }

    pub fn current_index(&self) -> usize {
        self.current_index
    }

    /// Current view transform.
    pub fn view(&self) -> ViewState {
        self.view
    }

    /// Deadline for the next animation frame, if the current image is a multi-frame animation
    /// (`AnimationTick` at/after this instant). `None` for static images / single-frame files.
    pub fn next_animation_deadline(&self) -> Option<Instant> {
        self.animation
            .as_ref()
            .filter(|a| a.index == self.current_index && a.is_playing())
            .map(|a| a.deadline())
    }

    /// Deadline for the next slideshow switch, if one is scheduled (`SlideshowTick`).
    pub fn next_slideshow_deadline(&self) -> Option<Instant> {
        self.slideshow.next_deadline()
    }

    /// Fallback deadline for a running transition if no `transition_end` event arrived
    /// (`TransitionTick`; nominal duration + grace).
    pub fn next_transition_deadline(&self) -> Option<Instant> {
        self.transition.tick_deadline()
    }

    /// Pixel-inspector source for the current image (`Arc clone` / no pixel copy on the engine
    /// thread). Pixels are **straight (non-premultiplied) RGBA8**.
    ///
    /// - Static SDR / preview / HDR SDR-fallback images: a [`RgbaImageSource`] over the decoded
    ///   buffer (for deferred RAW/gain-map HDR images this is the fallback/preview plane that
    ///   is on screen until the GPU job finishes).
    /// - Animated images: the currently displayed frame (frame 0 before playback starts).
    /// - Tiled images: a [`TilePixelSource`] reading `tile_cache::PIXEL_CACHE` lazily;
    ///   `sample` returns `None` for pixels whose tile is not resident, and the source goes
    ///   stale (returns `None`) if the tile cache is cleared/reordered.
    ///
    /// `None` when the current image has no CPU-side RGBA8 pixels (no asset yet, tiled without
    /// any source, HDR-only preview without an SDR buffer).
    pub fn pixel_source(&self) -> Option<SharedPixelSource> {
        let idx = self.current_index.min(self.files.len().saturating_sub(1));
        let asset = self.assets.get(&idx)?;
        match &asset.kind {
            AssetKind::Static { .. } => {
                let raw = asset.sdr_raw.as_ref()?;
                RgbaImageSource::new(raw.width, raw.height, Arc::clone(&raw.pixels))
                    .ok()
                    .map(RgbaImageSource::into_shared)
            }
            AssetKind::Tiled { tile_size, .. } => Some(Arc::new(TilePixelSource::new(
                idx,
                asset.dimensions[0],
                asset.dimensions[1],
                *tile_size,
            ))),
            AssetKind::Animated { frames, .. } => {
                let frame_idx = self
                    .animation
                    .as_ref()
                    .filter(|a| a.index == idx)
                    .map(|a| a.frame)
                    .unwrap_or(0);
                let frame = frames.get(frame_idx)?;
                RgbaImageSource::new(frame.width, frame.height, frame.arc_pixels())
                    .ok()
                    .map(RgbaImageSource::into_shared)
            }
        }
    }

    /// True when the pixel inspector can read every pixel of the current image: static /
    /// HDR-fallback / animated pixels are always complete; a tiled image is available only
    /// when every tile of its grid is resident in the CPU tile cache.
    pub fn pixel_source_available(&self) -> bool {
        let idx = self.current_index.min(self.files.len().saturating_sub(1));
        let Some(asset) = self.assets.get(&idx) else {
            return false;
        };
        match &asset.kind {
            AssetKind::Static { .. } => asset.sdr_raw.is_some(),
            AssetKind::Animated { frames, .. } => !frames.is_empty(),
            AssetKind::Tiled { tile_size, .. } => {
                let tile_size = (*tile_size).max(1);
                let cols = asset.dimensions[0].div_ceil(tile_size);
                let rows = asset.dimensions[1].div_ceil(tile_size);
                if cols == 0 || rows == 0 {
                    return false;
                }
                let cache = PIXEL_CACHE.read();
                (0..rows).all(|row| {
                    (0..cols).all(|col| cache.contains_tile(idx, TileCoord { col, row }))
                })
            }
        }
    }

    fn mark_changed(&mut self) {
        self.changed = true;
    }

    fn take_changed(&mut self) -> bool {
        std::mem::replace(&mut self.changed, false)
    }

    fn now_use(&mut self) -> u64 {
        self.use_counter += 1;
        self.use_counter
    }

    fn file_paths(&self) -> Vec<PathBuf> {
        self.files.iter().map(|f| f.path.clone()).collect()
    }

    fn current_path(&self) -> Option<PathBuf> {
        self.files.get(self.current_index).map(|f| f.path.clone())
    }

    fn current_resolution(&self) -> Option<[u32; 2]> {
        self.assets.get(&self.current_index).map(|a| a.dimensions)
    }

    fn gate_ctx(&self) -> ResultGateContext {
        ResultGateContext::new(self.current_index, self.files.len(), self.preload_window)
    }

    /// RAW demosaic mode for an index: CPU retry after a GPU demosaic job failure, else the
    /// user setting (upstream `raw_demosaic_mode_for_index`).
    fn raw_demosaic_mode_for_index(&self, idx: usize) -> RawDemosaicMode {
        if self.gpu_demosaic_failed.contains(&idx) {
            RawDemosaicMode::Cpu
        } else {
            self.settings.raw_demosaic_mode
        }
    }

    fn display_requirements(&self, idx: usize) -> DisplayRequirements {
        DisplayRequirements {
            raw_high_quality: self.settings.raw_high_quality,
            psd_hidden_layer_strategy: self.settings.psd_hidden_layer_strategy,
            raw_demosaic_mode: self.raw_demosaic_mode_for_index(idx),
            output_mode: core_output_mode(),
            ultra_hdr_decode_capacity: 1.0,
            render_shape: RenderShape::Unknown,
            load_intent: if idx == self.current_index {
                LoadIntent::Current
            } else {
                LoadIntent::NeighborPrefetch
            },
            device_id: None,
        }
    }

    fn is_refresh_scanning(&self) -> bool {
        self.scan
            .as_ref()
            .is_some_and(|s| matches!(s.target, ScanTarget::Refresh { .. }))
    }

    // -----------------------------------------------------------------------------------------
    // Command handling
    // -----------------------------------------------------------------------------------------

    /// Handle an app/user intent. Cheap and non-blocking; state (and queued render commands)
    /// are updated synchronously. Call [`Self::pump`] afterwards to process worker results.
    pub fn handle(&mut self, cmd: ViewerCommand) {
        match cmd {
            ViewerCommand::OpenFolder { path, recursive } => self.cmd_open_folder(path, recursive),
            ViewerCommand::OpenFile(path) => self.cmd_open_file(path),
            ViewerCommand::Refresh => self.cmd_refresh(),
            ViewerCommand::ReorderFiles(order) => self.cmd_reorder_files(order),
            ViewerCommand::Next => self.cmd_step(1),
            ViewerCommand::Prev => self.cmd_step(-1),
            ViewerCommand::First => self.cmd_navigate_first(),
            ViewerCommand::Last => self.cmd_navigate_last(),
            ViewerCommand::Goto(index) => self.cmd_goto(index),
            ViewerCommand::SelectIndex(index) => self.cmd_goto(index),
            ViewerCommand::RemoveFile(path) => self.cmd_remove_file(&path),
            ViewerCommand::FilesChanged => self.cmd_files_changed(),
            ViewerCommand::ZoomIn => {
                let res = self.current_resolution();
                if self.view.zoom_by(ZOOM_STEP, res, self.canvas) {
                    self.on_view_changed();
                }
            }
            ViewerCommand::ZoomAt { factor, pointer } => {
                let res = self.current_resolution();
                if self.view.zoom_at(factor, pointer, res, self.canvas) {
                    self.on_view_changed();
                }
            }
            ViewerCommand::ZoomOut => {
                let res = self.current_resolution();
                if self.view.zoom_by(1.0 / ZOOM_STEP, res, self.canvas) {
                    self.on_view_changed();
                }
            }
            ViewerCommand::ZoomBy(factor) => {
                let res = self.current_resolution();
                if self.view.zoom_by(factor, res, self.canvas) {
                    self.on_view_changed();
                }
            }
            ViewerCommand::ResetZoom => {
                if self.view.zoom_factor != 1.0 || self.view.pan != [0.0, 0.0] {
                    self.view.reset_zoom();
                    self.on_view_changed();
                }
            }
            ViewerCommand::ToggleScaleMode => {
                let next = match self.view.scale_mode {
                    ScaleMode::FitToWindow => ScaleMode::OriginalSize,
                    ScaleMode::OriginalSize => ScaleMode::FitToWindow,
                };
                self.set_scale_mode(next);
            }
            ViewerCommand::SetScaleMode(mode) => self.set_scale_mode(mode),
            ViewerCommand::PanBy(delta) => {
                if delta[0].is_finite() && delta[1].is_finite() && delta != [0.0, 0.0] {
                    self.view.pan = [self.view.pan[0] + delta[0], self.view.pan[1] + delta[1]];
                    self.on_view_changed();
                }
            }
            ViewerCommand::PanTo(pos) => {
                if pos[0].is_finite() && pos[1].is_finite() && pos != self.view.pan {
                    self.view.pan = pos;
                    self.on_view_changed();
                }
            }
            ViewerCommand::RotateCw => {
                let res = self.current_resolution();
                if res.is_some() && self.view.rotate(true, res, self.canvas) {
                    self.on_view_changed();
                }
            }
            ViewerCommand::RotateCcw => {
                let res = self.current_resolution();
                if res.is_some() && self.view.rotate(false, res, self.canvas) {
                    self.on_view_changed();
                }
            }
            ViewerCommand::ExposureUp => self.adjust_exposure(crate::hdr::EXPOSURE_STEP_EV),
            ViewerCommand::ExposureDown => self.adjust_exposure(-crate::hdr::EXPOSURE_STEP_EV),
            ViewerCommand::SetTransition { style, ms } => {
                let clamped = ms.clamp(crate::transition::TRANSITION_MS_MIN, crate::transition::TRANSITION_MS_MAX);
                if self.transition.style != style || self.transition.duration_ms != clamped || self.settings.transition_ms != clamped {
                    self.transition.configure(style, clamped);
                    self.settings.transition_style = core_transition_style(style);
                    self.settings.transition_ms = clamped;
                    self.mark_changed();
                }
            }
            ViewerCommand::SetSlideshow(set) => self.cmd_set_slideshow(set),
            ViewerCommand::SetPreload(enabled) => {
                if self.settings.preload != enabled {
                    self.settings.preload = enabled;
                    self.mark_changed();
                    if enabled {
                        self.schedule_preloads(true);
                    }
                }
            }
            ViewerCommand::SetRawHighQuality(hq) => {
                if self.settings.raw_high_quality != hq {
                    self.settings.raw_high_quality = hq;
                    self.invalidate_decode_profile_and_reload();
                }
            }
            ViewerCommand::SetRawDemosaicMode(mode) => {
                if self.settings.raw_demosaic_mode != mode {
                    self.settings.raw_demosaic_mode = mode;
                    self.invalidate_decode_profile_and_reload();
                }
            }
            ViewerCommand::SetPsdHiddenLayerStrategy(strategy) => {
                if self.settings.psd_hidden_layer_strategy != strategy {
                    self.settings.psd_hidden_layer_strategy = strategy;
                    self.invalidate_decode_profile_and_reload();
                }
            }
            ViewerCommand::SetHdrGainMapSdrDisplay(mode) => {
                if self.settings.hdr_gain_map_sdr_display != mode {
                    self.settings.hdr_gain_map_sdr_display = mode;
                    self.invalidate_decode_profile_and_reload();
                }
            }
            ViewerCommand::UpdateSettings(next) => self.cmd_update_settings(*next),
            ViewerCommand::Resize(metrics) => {
                let next = CanvasMetrics::new(
                    metrics.physical_width,
                    metrics.physical_height,
                    metrics.scale_factor,
                );
                if next != self.canvas {
                    self.canvas = next;
                    let upload_budget = upload_budget_for_canvas(self.canvas);
                    if upload_budget > DEFAULT_UPLOAD_BUDGET {
                        self.sink.push(RenderCmd::SetUploadBudget { bytes: upload_budget });
                    }
                    self.invalidate_tiles_for_view_change();
                    self.mark_changed();
                }
            }
            ViewerCommand::AnimationTick => {
                if self.tick_animation() {
                    self.mark_changed();
                }
            }
            ViewerCommand::SlideshowTick => {
                if self.tick_slideshow() {
                    self.mark_changed();
                }
            }
            ViewerCommand::TransitionTick => self.cmd_transition_tick(),
            ViewerCommand::CancelPending => self.cmd_cancel_pending(),
            ViewerCommand::RendererEvent { name, data } => self.cmd_renderer_event(&name, &data),
        }
    }

    fn set_scale_mode(&mut self, mode: ScaleMode) {
        if self.view.scale_mode == mode {
            return;
        }
        self.view.scale_mode = mode;
        self.view.reset_zoom();
        self.settings.scale_mode = core_scale_mode(mode);
        self.on_view_changed();
    }

    fn on_view_changed(&mut self) {
        self.push_scene();
        self.invalidate_tiles_for_view_change();
        self.mark_changed();
    }

    fn cmd_open_folder(&mut self, path: PathBuf, recursive: bool) {
        self.cancel_scan();
        self.clear_image_state();
        self.sink.push(RenderCmd::ClearImages);
        self.files.clear();
        self.current_index = 0;
        self.view.reset_for_navigation();
        self.slideshow.order_ready = false;
        self.slideshow.paused = false;
        self.slideshow.stopped = false;
        self.slideshow.mark_switched(Instant::now());
        self.open_dir = Some(path.clone());
        self.open_recursive = recursive;
        self.error_message = None;
        self.push_scene();
        self.start_scan(path, recursive, ScanTarget::Open);
        self.mark_changed();
    }

    fn cmd_open_file(&mut self, path: PathBuf) {
        self.cancel_scan();
        self.clear_image_state();
        self.sink.push(RenderCmd::ClearImages);
        self.view.reset_for_navigation();
        self.slideshow.order_ready = false;
        self.slideshow.paused = false;
        self.slideshow.stopped = false;
        self.slideshow.mark_switched(Instant::now());
        self.error_message = None;
        self.files = vec![FileEntry {
            path: path.clone(),
            size_bytes: 0,
            modified_unix: None,
        }];
        self.current_index = 0;
        self.push_scene();
        self.request_current_load();
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            let parent = parent.to_path_buf();
            let recursive = self.settings.recursive;
            self.open_dir = Some(parent.clone());
            self.open_recursive = recursive;
            self.start_scan(
                parent,
                recursive,
                ScanTarget::OpenFileKeep {
                    focus: path.clone(),
                },
            );
        }
        self.mark_changed();
    }

    fn cmd_refresh(&mut self) {
        if self.is_refresh_scanning() {
            return;
        }
        let Some(dir) = self.open_dir.clone() else {
            return;
        };
        if self.files.is_empty() {
            // Nothing on screen to keep: rescan as a fresh open.
            self.cancel_scan();
            self.start_scan(dir, self.open_recursive, ScanTarget::Open);
        } else {
            let Some(anchor) = self.current_path() else {
                return;
            };
            self.start_scan(
                dir,
                self.open_recursive,
                ScanTarget::Refresh { anchor },
            );
        }
        self.mark_changed();
    }

    fn navigation_blocked(&self) -> bool {
        self.files.is_empty() || self.is_refresh_scanning()
    }

    fn cmd_step(&mut self, delta: isize) {
        if self.navigation_blocked() {
            return;
        }
        let n = self.files.len();
        let target = (self.current_index as isize + delta).rem_euclid(n as isize) as usize;
        self.navigate_to(target);
    }

    fn cmd_navigate_first(&mut self) {
        if self.navigation_blocked() {
            return;
        }
        self.navigate_to(0);
    }

    fn cmd_navigate_last(&mut self) {
        if self.navigation_blocked() {
            return;
        }
        self.navigate_to(self.files.len() - 1);
    }

    fn cmd_goto(&mut self, index: usize) {
        if self.navigation_blocked() || index >= self.files.len() {
            return;
        }
        self.navigate_to(index);
    }

    /// Drop one file from the list (delete/cut hook). Indices and cached assets are remapped
    /// by path; removing the current file advances to the next one (previous when the last
    /// file was removed) and resets the view; removing another file keeps the current image
    /// and view untouched.
    fn cmd_remove_file(&mut self, path: &std::path::Path) {
        let Some(pos) = self.files.iter().position(|f| f.path == path) else {
            return;
        };
        let old_current = self.current_index;
        let old_len = self.files.len();
        let anchor = self.files.get(old_current).map(|f| f.path.clone());
        let mut new_rows: Vec<FileEntry> = Vec::with_capacity(old_len.saturating_sub(1));
        for (i, f) in self.files.iter().enumerate() {
            if i != pos {
                new_rows.push(f.clone());
            }
        }
        if new_rows.is_empty() {
            // Last file removed: drop caches/GPU images and show the background.
            self.clear_image_state();
            self.files.clear();
            self.current_index = 0;
            self.view.reset_for_navigation();
            self.sink.push(RenderCmd::ClearImages);
            self.push_scene();
            self.mark_changed();
            return;
        }
        let removing_current = pos == old_current;
        let prefer = if removing_current {
            // The next file shifts into `pos`; removing the last file selects the new last.
            pos.min(new_rows.len() - 1)
        } else if pos < old_current {
            old_current - 1
        } else {
            old_current
        };
        if removing_current {
            self.view.reset_for_navigation();
            self.slideshow.mark_switched(Instant::now());
        }
        let new_len = new_rows.len();
        self.apply_list(new_rows, anchor, Some(prefer.min(new_len - 1)));
        self.mark_changed();
    }

    /// Files on disk may have changed (delete/cut finished elsewhere): forget failed-load
    /// marks so failed files are retried, clear the current error and make sure the current
    /// image and its neighbours are loaded. Use `Refresh` to rescan the folder list.
    fn cmd_files_changed(&mut self) {
        self.failed.clear();
        self.error_message = None;
        if !self.files.is_empty() {
            self.schedule_preloads(true);
        }
        self.mark_changed();
    }

    /// Apply a settings document while running (see [`ViewerCommand::UpdateSettings`]).
    fn cmd_update_settings(&mut self, next: Settings) {
        let old = std::mem::replace(&mut self.settings, next);
        // Fields the controller owns through its own commands keep the live state; the
        // settings document mirrors them after every pump, so a doc edit that did not touch
        // them arrives with the same values.
        self.settings.scale_mode = old.scale_mode;
        self.settings.auto_switch = old.auto_switch;
        self.settings.auto_switch_interval = old.auto_switch_interval;
        self.settings.random_slideshow_order = old.random_slideshow_order;

        // Decode profile (RAW quality / demosaic, PSD hidden layers, gain-map presentation).
        let decode_changed = self.settings.raw_high_quality != old.raw_high_quality
            || self.settings.raw_demosaic_mode != old.raw_demosaic_mode
            || self.settings.psd_hidden_layer_strategy != old.psd_hidden_layer_strategy
            || self.settings.hdr_gain_map_sdr_display != old.hdr_gain_map_sdr_display;

        // Paired RAW+JPEG / PSD+JPEG handling changes the scanned file list: rescan.
        let paired_changed = self.settings.paired_raw_jpeg_handling != old.paired_raw_jpeg_handling
            || self.settings.paired_psd_jpeg_handling != old.paired_psd_jpeg_handling;

        // Transition style + duration.
        let style = render_transition_style(self.settings.transition_style);
        let duration_ms = crate::transition::clamp_transition_ms(self.settings.transition_ms);
        let transition_changed =
            self.transition.style != style || self.transition.duration_ms != duration_ms;
        if transition_changed {
            self.transition.configure(style, duration_ms);
            self.settings.transition_ms = duration_ms;
            self.mark_changed();
        }

        // Preload.
        let preload_enabled = !old.preload && self.settings.preload;

        // HDR tone map (exposure + white/max nits).
        let tones = ToneMapState::from_settings(&self.settings);
        let tones_changed = tones != self.tones;
        if tones_changed {
            self.tones = tones;
            self.settings.hdr_exposure_ev_sdr = self.tones.exposure_ev;
            self.settings.hdr_sdr_white_nits = tones.sdr_white_nits;
            self.settings.hdr_max_display_nits = tones.max_display_nits;
            self.loader.set_hdr_tone_map_settings(self.tones.to_core());
            self.sink.push(RenderCmd::SetToneMap(self.tones.to_render()));
            self.mark_changed();
        }

        if decode_changed {
            self.invalidate_decode_profile_and_reload();
        }
        if paired_changed && (self.open_dir.is_some() || !self.files.is_empty()) {
            self.cmd_refresh();
        }
        if preload_enabled {
            self.mark_changed();
            self.schedule_preloads(true);
        }
    }

    fn adjust_exposure(&mut self, delta_ev: f32) {
        if self.tones.adjust_exposure(delta_ev) {
            self.settings.hdr_exposure_ev_sdr = self.tones.exposure_ev;
            self.loader.set_hdr_tone_map_settings(self.tones.to_core());
            self.sink.push(RenderCmd::SetToneMap(self.tones.to_render()));
            self.mark_changed();
        }
    }

    fn cmd_set_slideshow(&mut self, set: SetSlideshow) {
        let now = Instant::now();
        let was_enabled = self.slideshow.enabled;
        if self.slideshow.configure(set, now) {
            self.settings.auto_switch = self.slideshow.enabled;
            self.settings.auto_switch_interval = self.slideshow.interval.as_secs_f32();
            self.settings.random_slideshow_order = self.slideshow.random;
            self.mark_changed();
            // Enabling the slideshow from idle starts the interval now (configure already did).
            let _ = was_enabled;
        }
    }

    /// Bump the decode profile epoch, drop every cached asset / in-flight work and reload the
    /// current image with the new quality settings. Keeps the current index and view transform.
    fn invalidate_decode_profile_and_reload(&mut self) {
        self.loader.bump_profile_epoch();
        self.clear_image_state();
        self.sink.push(RenderCmd::ClearImages);
        self.push_scene();
        self.mark_changed();
        if !self.files.is_empty() {
            self.schedule_preloads(true);
        }
    }

    fn clear_image_state(&mut self) {
        self.loader.cancel_all();
        self.loader.flush_tile_queue();
        PIXEL_CACHE.write().clear();
        bump_tile_cache_epoch();
        self.assets.clear();
        self.failed.clear();
        self.preview_stage.clear();
        self.refining.clear();
        self.tiles = None;
        self.animation = None;
        self.gpu_demosaic_failed.clear();
        self.load_requested_at.clear();
        self.result_index_remap.clear();
        let _ = self.transition.reset();
        self.error_message = None;
    }

    fn cmd_cancel_pending(&mut self) {
        let mut changed = false;
        if self.transition.is_pending() {
            self.transition.phase = TransitionPhase::Idle;
            self.drop_released_orphans();
            changed = true;
            // The hold scene showed the previous image; restore the current scene.
            self.push_scene();
        }
        self.loader.flush_tile_queue();
        if let Some(tiles) = self.tiles.as_mut()
            && !tiles.pending.is_empty()
        {
            tiles.clear_for_view_change();
            changed = true;
        }
        let cur = self.current_index;
        let neighbours: Vec<usize> = (0..self.files.len())
            .filter(|&i| i != cur && self.loader.is_loading(i))
            .collect();
        if !neighbours.is_empty() {
            self.loader.cancel_indices(neighbours);
            changed = true;
        }
        if changed {
            self.mark_changed();
        }
    }

    // -----------------------------------------------------------------------------------------
    // Scanning
    // -----------------------------------------------------------------------------------------

    fn cancel_scan(&mut self) {
        if let Some(old) = self.scan.take() {
            old.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn start_scan(&mut self, dir: PathBuf, recursive: bool, target: ScanTarget) {
        self.cancel_scan();
        // A refresh must re-read the folder from the filesystem; a normal open
        // may reuse a fresh cached listing (shared with the browser/tree).
        if matches!(target, ScanTarget::Refresh { .. }) {
            siv_core::dir_cache::invalidate_dir(&dir);
        }
        self.scan_generation = self.scan_generation.wrapping_add(1).max(1);
        let generation = self.scan_generation;
        let (tx, rx) = crossbeam_channel::bounded(64);
        let cancel = Arc::new(AtomicBool::new(false));
        scan_directory(
            dir,
            recursive,
            self.settings.paired_raw_jpeg_handling,
            self.settings.paired_psd_jpeg_handling,
            generation,
            tx,
            Arc::clone(&cancel),
            Some(Arc::clone(&self.wake)),
        );
        self.scan = Some(ScanSession {
            generation,
            rx,
            cancel,
            target,
            rows: Vec::new(),
        });
    }

    fn drain_scan(&mut self) -> bool {
        let Some(session) = self.scan.as_ref() else {
            return false;
        };
        let generation = session.generation;
        let mut batches: Vec<Vec<FileEntry>> = Vec::new();
        let mut done = false;
        loop {
            match session.rx.try_recv() {
                Ok(ScanMessage::Batch { generation: g, files }) if g == generation => {
                    batches.push(
                        files
                            .into_iter()
                            .map(|(path, size_bytes, modified_unix)| FileEntry {
                                path,
                                size_bytes,
                                modified_unix,
                            })
                            .collect(),
                    );
                }
                Ok(ScanMessage::Done { generation: g, .. }) if g == generation => {
                    done = true;
                    break;
                }
                Ok(_) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    done = true;
                    break;
                }
            }
        }
        let mut changed = false;
        if !batches.is_empty() {
            let target_is_open = matches!(
                self.scan.as_ref().map(|s| &s.target),
                Some(ScanTarget::Open)
            );
            if target_is_open {
                let was_empty = self.files.is_empty();
                for batch in batches {
                    self.files.extend(batch);
                }
                if was_empty && !self.files.is_empty() {
                    self.current_index = 0;
                    self.ensure_current_loaded_and_scene();
                }
            } else if let Some(session) = self.scan.as_mut() {
                for batch in batches {
                    session.rows.extend(batch);
                }
            }
            changed = true;
        }
        if done {
            changed |= self.finish_scan();
        }
        changed
    }

    fn finish_scan(&mut self) -> bool {
        let Some(session) = self.scan.take() else {
            return false;
        };
        let mut rows = session.rows;
        match session.target {
            ScanTarget::Open => {
                let mut sorted = self.files.clone();
                sorted.sort_by(|a, b| siv_core::natural_sort::compare_paths_by_name(&a.path, &b.path));
                let anchor = self.current_path();
                self.apply_sorted_list(sorted, anchor, None);
                if self.files.is_empty() {
                    self.error_message = Some("No images found".to_string());
                } else {
                    self.schedule_preloads(true);
                }
            }
            ScanTarget::OpenFileKeep { focus } => {
                rows.sort_by(|a, b| siv_core::natural_sort::compare_paths_by_name(&a.path, &b.path));
                if rows.iter().any(|r| r.path == focus) {
                    self.apply_sorted_list(rows, Some(focus), None);
                }
                self.schedule_preloads(true);
            }
            ScanTarget::Refresh { anchor } => {
                rows.sort_by(|a, b| siv_core::natural_sort::compare_paths_by_name(&a.path, &b.path));
                if rows.is_empty() {
                    self.clear_image_state();
                    self.files.clear();
                    self.current_index = 0;
                    self.sink.push(RenderCmd::ClearImages);
                    self.error_message = Some("No images found".to_string());
                    self.push_scene();
                } else {
                    let anchor_found = rows.iter().any(|r| r.path == anchor);
                    self.apply_sorted_list(rows, Some(anchor.clone()), None);
                    if !anchor_found {
                        // Anchor vanished: start over on the first file with a fresh view.
                        self.view.reset_for_navigation();
                        self.ensure_current_loaded_and_scene();
                    }
                    self.schedule_preloads(true);
                }
            }
        }
        true
    }

    /// Replace `files` with an already-ordered list (scan finished / refresh).
    fn apply_sorted_list(
        &mut self,
        new_rows: Vec<FileEntry>,
        anchor: Option<PathBuf>,
        prefer_index: Option<usize>,
    ) -> bool {
        self.apply_list(new_rows, anchor, prefer_index)
    }

    /// Reorder the gallery to follow the file browser's displayed image order
    /// (sort column/direction, hidden filter). All existing files stay in the
    /// list: order paths present in the list come first in the given order,
    /// any remaining entries keep their relative order after them. The current
    /// file stays current and cached assets/in-flight loads are remapped by path.
    fn cmd_reorder_files(&mut self, order: Vec<PathBuf>) {
        if self.files.len() <= 1 || order.is_empty() {
            return;
        }
        let old_files = self.files.clone();
        let by_path: HashMap<&Path, &FileEntry> = old_files
            .iter()
            .map(|entry| (entry.path.as_path(), entry))
            .collect();
        let mut seen: HashSet<PathBuf> = HashSet::with_capacity(old_files.len());
        let mut new_rows: Vec<FileEntry> = Vec::with_capacity(old_files.len());
        for path in &order {
            if let Some(entry) = by_path.get(path.as_path())
                && seen.insert(path.clone())
            {
                new_rows.push((*entry).clone());
            }
        }
        for entry in &old_files {
            if seen.insert(entry.path.clone()) {
                new_rows.push(entry.clone());
            }
        }
        if new_rows.len() == old_files.len()
            && new_rows
                .iter()
                .zip(old_files.iter())
                .all(|(new, old)| new.path == old.path)
        {
            return;
        }
        let anchor = self.current_path();
        self.apply_list(new_rows, anchor, None);
        self.mark_changed();
    }

    /// Replace `files` with `new_rows`, remapping every index-keyed piece of state by path.
    /// `anchor` (old/current path) becomes the new current index, unless `prefer_index` is
    /// given (slideshow shuffle, file removal). Cancels in-flight loads, any transition and
    /// drops tiles when the list changed. Returns whether a remap happened.
    fn apply_list(
        &mut self,
        new_rows: Vec<FileEntry>,
        anchor: Option<PathBuf>,
        prefer_index: Option<usize>,
    ) -> bool {
        let old_files = std::mem::take(&mut self.files);
        let identity = old_files.len() == new_rows.len()
            && old_files
                .iter()
                .zip(new_rows.iter())
                .all(|(a, b)| a.path == b.path);
        if identity {
            self.files = new_rows;
            self.ensure_current_loaded_and_scene();
            return false;
        }
        let new_index_by_path: HashMap<PathBuf, usize> = new_rows
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.clone(), i))
            .collect();

        // Indices are about to change. In-flight loads whose file still exists
        // keep running under their new index (a scan finishing must not cancel
        // and re-read the NAS image that is about to appear); the rest are
        // cancelled. Any transition is cancelled (no animating a stale target)
        // and tiles are dropped (tile queues carry old indices).
        let mut inflight_remap: HashMap<usize, usize> = HashMap::new();
        for old_idx in self.loader.in_flight_snapshot() {
            if let Some(old_file) = old_files.get(old_idx)
                && let Some(&new_idx) = new_index_by_path.get(&old_file.path)
            {
                inflight_remap.insert(old_idx, new_idx);
                let key = siv_core::loader::source_key_for_path(&old_file.path);
                self.result_index_remap.insert((old_idx, key), new_idx);
            }
        }
        self.loader.remap_or_cancel_inflight(&inflight_remap);
        self.loader.flush_tile_queue();
        PIXEL_CACHE.write().clear();
        bump_tile_cache_epoch();
        self.tiles = None;
        self.animation = None;
        self.load_requested_at.clear();
        let had_running = self.transition.is_running();
        if had_running {
            self.transition.push_cancel_to_renderer(self.sink.as_ref());
        }
        self.transition.phase = TransitionPhase::Idle;

        let old_assets = std::mem::take(&mut self.assets);
        for (old_idx, asset) in old_assets {
            let mapped = old_files
                .get(old_idx)
                .and_then(|f| new_index_by_path.get(&f.path).copied());
            match mapped {
                Some(new_idx) => {
                    self.assets.insert(new_idx, asset);
                }
                None => self.drop_or_orphan_asset(asset),
            }
        }
        self.failed = remap_index_map(
            std::mem::take(&mut self.failed),
            &old_files,
            &new_index_by_path,
        );
        self.preview_stage = remap_index_map(
            std::mem::take(&mut self.preview_stage),
            &old_files,
            &new_index_by_path,
        );
        self.refining = std::mem::take(&mut self.refining)
            .into_iter()
            .filter_map(|old_idx| {
                old_files
                    .get(old_idx)
                    .and_then(|f| new_index_by_path.get(&f.path).copied())
            })
            .collect();
        let old_failed_gpu = std::mem::take(&mut self.gpu_demosaic_failed);
        self.gpu_demosaic_failed = old_failed_gpu
            .into_iter()
            .filter_map(|old_idx| {
                old_files
                    .get(old_idx)
                    .and_then(|f| new_index_by_path.get(&f.path).copied())
            })
            .collect();

        self.files = new_rows;
        let len = self.files.len();
        self.current_index = prefer_index
            .or_else(|| anchor.and_then(|p| new_index_by_path.get(&p).copied()))
            .unwrap_or(0)
            .min(len.saturating_sub(1));
        self.error_message = None;
        self.drop_released_orphans();
        self.ensure_current_loaded_and_scene();
        true
    }

    // -----------------------------------------------------------------------------------------
    // Navigation
    // -----------------------------------------------------------------------------------------

    fn navigate_to(&mut self, target: usize) {
        let n = self.files.len();
        if n == 0 || target >= n || target == self.current_index || self.is_refresh_scanning() {
            return;
        }
        let old = self.current_index;
        let forward = navigation_is_forward(old, target, n);
        let from = self
            .assets
            .get(&old)
            .filter(|a| a.is_render_ready())
            .map(|a| (a.id, a.dimensions));
        let style = self.transition.style;
        let duration = self.transition.duration_ms;
        let now = Instant::now();
        let had_running = self.transition.is_running();

        // Per-image state resets (upstream navigate_to).
        self.current_index = target;
        self.view.reset_for_navigation();
        self.error_message = None;
        self.animation = None;
        self.tiles = None;
        self.loader.flush_tile_queue();
        self.slideshow.mark_switched(now);

        let target_asset = self
            .assets
            .get(&target)
            .map(|a| (a.id, a.is_render_ready()));
        match target_asset {
            Some((to_id, ready)) => {
                self.push_scene();
                if style != TransitionStyle::None && ready && from.is_some() {
                    let from_id = from.map(|(id, _)| id);
                    self.transition.begin(
                        self.sink.as_ref(),
                        from_id,
                        to_id,
                        target,
                        forward,
                        style,
                        duration,
                        now,
                    );
                } else {
                    self.transition.phase = TransitionPhase::Idle;
                    if had_running {
                        self.transition
                            .push_cancel_to_renderer(self.sink.as_ref());
                    }
                }
                self.drop_released_orphans();
                self.setup_tiles_for_current();
                self.start_animation_for_current_if_needed();
            }
            None => {
                if let Some((from_id, from_dims)) = from {
                    // Hold the outgoing frame until the target is ready (upstream
                    // prev_texture hold / pending_transition_target).
                    if had_running {
                        self.transition
                            .push_cancel_to_renderer(self.sink.as_ref());
                    }
                    self.transition.set_pending(
                        target,
                        Some(from_id),
                        Some(from_dims),
                        style,
                        forward,
                        duration,
                    );
                    self.push_hold_scene(from_id, from_dims);
                    self.drop_released_orphans();
                } else {
                    self.transition.phase = TransitionPhase::Idle;
                    if had_running {
                        self.transition
                            .push_cancel_to_renderer(self.sink.as_ref());
                    }
                    self.drop_released_orphans();
                    self.push_scene();
                }
            }
        }

        self.ensure_target_loaded(target);
        self.loader
            .sync_preload_plan(self.current_index, self.files.len(), self.preload_window);
        self.evict_distant_prefetch_caches();
        self.evict_for_memory_budget();
        let retain = HashSet::new();
        self.loader.cancel_outside_prefetch_window(
            self.current_index,
            self.files.len(),
            self.preload_window,
            &retain,
        );
        self.schedule_preloads(forward);
        self.mark_changed();
    }

    /// Make sure the current target gets loaded: promote an in-flight neighbour load, retry a
    /// previously failed file, or request a new load.
    fn ensure_target_loaded(&mut self, target: usize) {
        self.loader
            .sync_preload_plan(self.current_index, self.files.len(), self.preload_window);
        if target >= self.files.len() || self.assets.contains_key(&target) {
            return;
        }
        if self.failed.remove(&target).is_some() {
            self.error_message = None;
        }
        if self.loader.is_loading(target) {
            self.loader.promote_inflight_to_current(target);
            return;
        }
        if let Some(path) = self.files.get(target).map(|f| f.path.clone()) {
            self.request_load(target, path);
        }
    }

    fn request_load(&mut self, index: usize, path: PathBuf) -> bool {
        self.loader
            .sync_preload_plan(self.current_index, self.files.len(), self.preload_window);
        let spawned = self.loader.request_load(
            index,
            path,
            self.settings.raw_high_quality,
            self.raw_demosaic_mode_for_index(index),
            self.settings.psd_hidden_layer_strategy,
        );
        if spawned {
            self.load_requested_at.insert(index, Instant::now());
        }
        spawned
    }

    fn request_current_load(&mut self) {
        let idx = self.current_index;
        if idx >= self.files.len() || self.assets.contains_key(&idx) {
            return;
        }
        if self.failed.contains_key(&idx) {
            return;
        }
        if self.loader.is_loading(idx) {
            self.loader
                .sync_preload_plan(idx, self.files.len(), self.preload_window);
            self.loader.promote_inflight_to_current(idx);
            return;
        }
        if let Some(path) = self.files.get(idx).map(|f| f.path.clone()) {
            self.request_load(idx, path);
        }
    }

    fn ensure_current_loaded_and_scene(&mut self) {
        if self.files.is_empty() {
            self.current_index = 0;
            self.push_scene();
            return;
        }
        self.current_index = self.current_index.min(self.files.len() - 1);
        if self.assets.contains_key(&self.current_index) {
            self.activate_current_asset();
        } else {
            self.push_scene();
            self.request_current_load();
        }
    }

    fn push_scene(&self) {
        let (image, size) = match self.assets.get(&self.current_index) {
            Some(asset) => (Some(asset.id), Some(asset.dimensions)),
            None => (None, None),
        };
        self.sink
            .push(RenderCmd::SetScene(self.view.scene(image, size)));
    }

    fn push_hold_scene(&self, from_id: ImageId, from_size: [u32; 2]) {
        self.sink
            .push(RenderCmd::SetScene(self.view.scene(Some(from_id), Some(from_size))));
    }

    /// Resolve the scene / pending transition / tiles / animation after the current index's
    /// asset was installed or upgraded.
    fn activate_current_asset(&mut self) {
        let idx = self.current_index;
        let Some((asset_id, ready)) = self
            .assets
            .get(&idx)
            .map(|a| (a.id, a.is_render_ready()))
        else {
            self.push_scene();
            return;
        };
        let pending = match &self.transition.phase {
            TransitionPhase::Pending {
                target_index,
                from,
                style,
                forward,
                duration_ms,
                ..
            } if *target_index == idx => Some((*from, *style, *forward, *duration_ms)),
            _ => None,
        };
        if let Some((from, style, forward, duration_ms)) = pending {
            self.push_scene();
            if style != TransitionStyle::None && ready {
                self.transition.begin(
                    self.sink.as_ref(),
                    from,
                    asset_id,
                    idx,
                    forward,
                    style,
                    duration_ms,
                    Instant::now(),
                );
            } else {
                self.transition.phase = TransitionPhase::Idle;
            }
            self.drop_released_orphans();
        } else {
            self.push_scene();
        }
        self.setup_tiles_for_current();
        self.start_animation_for_current_if_needed();
        self.evict_distant_prefetch_caches();
        self.evict_for_memory_budget();
    }

    fn setup_tiles_for_current(&mut self) {
        let idx = self.current_index;
        let Some(asset) = self.assets.get(&idx) else {
            self.tiles = None;
            return;
        };
        let (image_id, tile_size, dims, profile) = match &asset.kind {
            AssetKind::Tiled { tile_size, .. } => {
                (asset.id, *tile_size, asset.dimensions, asset.profile.clone())
            }
            _ => {
                self.tiles = None;
                return;
            }
        };
        let reuse = self.tiles.as_ref().is_some_and(|t| {
            t.index == idx
                && t.image_id == image_id
                && t.tile_size == tile_size
                && t.profile == profile
        });
        if !reuse {
            self.tiles = Some(TileState::new(idx, image_id, dims, tile_size, profile));
        }
        self.update_tile_requests();
    }

    fn invalidate_tiles_for_view_change(&mut self) {
        if self.tiles.is_none() {
            return;
        }
        self.loader.flush_tile_queue();
        if let Some(tiles) = self.tiles.as_mut() {
            tiles.clear_for_view_change();
        }
        self.update_tile_requests();
    }

    /// Compute the visible tiles for the current view and upload cached tiles / request the
    /// missing ones from the loader. Returns whether anything was pushed or requested.
    fn update_tile_requests(&mut self) -> bool {
        let idx = self.current_index;
        let Some(asset) = self.assets.get(&idx) else {
            return false;
        };
        let (image_id, tile_size, dims, source) = match &asset.kind {
            AssetKind::Tiled {
                tile_size,
                sdr_source,
                ..
            } => (asset.id, *tile_size, asset.dimensions, Arc::clone(sdr_source)),
            _ => return false,
        };
        let Some(tiles) = self.tiles.as_ref() else {
            return false;
        };
        if tiles.index != idx || tiles.image_id != image_id || tiles.tile_size != tile_size {
            return false;
        }
        let visible = self.view.visible_tiles(dims, tile_size, self.canvas);
        let visible_changed = self
            .tiles
            .as_ref()
            .is_some_and(|t| t.visible != visible);
        if visible_changed {
            self.loader.flush_tile_queue();
            if let Some(tiles) = self.tiles.as_mut() {
                tiles.pending.clear();
                tiles.visible = visible.clone();
            }
        }
        let mut changed = false;
        let mut to_request: Vec<(u32, u32)> = Vec::new();
        for &(col, row) in &visible {
            let Some(tiles) = self.tiles.as_mut() else {
                break;
            };
            let key = (col, row);
            if tiles.uploaded.contains(&key) || tiles.pending.contains(&key) || tiles.failed.contains(&key) {
                continue;
            }
            // A tile already decoded into the CPU cache (e.g. after renderer_ready) can be
            // uploaded directly without a loader round-trip.
            let cached = PIXEL_CACHE
                .read()
                .get(idx, TileCoord { col, row });
            if let Some(pixels) = cached {
                let Some(rect) = siv_render::tile_pixel_rect(dims, tile_size, col, row) else {
                    continue;
                };
                let (tw, th) = (rect[2] - rect[0], rect[3] - rect[1]);
                let expected = tw as usize * th as usize * 4;
                if tw == 0 || th == 0 || pixels.len() != expected {
                    tiles.failed.insert(key);
                    continue;
                }
                let upload = TileUpload::new(
                    image_id,
                    tile_size,
                    col,
                    row,
                    tw,
                    th,
                    premultiply_rgba8_srgb(&pixels).into(),
                );
                self.sink.push(RenderCmd::UploadTile(upload));
                tiles.mark_uploaded_from_cache(col, row);
                changed = true;
                continue;
            }
            if to_request.len() >= TILE_REQUESTS_PER_PUMP {
                break;
            }
            to_request.push(key);
        }
        if to_request.is_empty() {
            return changed;
        }
        // Loader workers read the global tile size; make it match this image.
        tile_cache::set_tile_size_for_image(dims[0], dims[1]);
        if tile_cache::get_tile_size() != tile_size {
            return changed;
        }
        let profile = match self.assets.get(&idx) {
            Some(a) => a.profile.clone(),
            None => return changed,
        };
        let decode_source = TileDecodeSource::Sdr(source);
        let mut requested = Vec::new();
        for (col, row) in to_request {
            if self.loader.request_tile(
                idx,
                profile.clone(),
                0,
                decode_source.clone(),
                col,
                row,
            ) {
                requested.push((col, row));
            }
        }
        if !requested.is_empty() {
            if let Some(tiles) = self.tiles.as_mut() {
                for key in requested {
                    tiles.pending.insert(key);
                }
            }
            changed = true;
        }
        changed
    }

    // -----------------------------------------------------------------------------------------
    // Animation / slideshow / transition ticks
    // -----------------------------------------------------------------------------------------

    fn start_animation_for_current_if_needed(&mut self) {
        let idx = self.current_index;
        let Some(asset) = self.assets.get(&idx) else {
            self.animation = None;
            return;
        };
        let delays = match &asset.kind {
            AssetKind::Animated { delays, .. } => Arc::clone(delays),
            _ => {
                if self.animation.as_ref().is_some_and(|a| a.index == idx) {
                    self.animation = None;
                }
                return;
            }
        };
        if self
            .animation
            .as_ref()
            .is_some_and(|a| a.index == idx && a.frame_count == delays.len())
        {
            return;
        }
        // (Re)start at frame 0; the GPU texture for this id may still show a later frame from
        // an earlier visit, so frame 0 is uploaded again (unless the install path just pushed
        // it and pre-created the state).
        let cmds = upload_cmds_for_asset(asset, 0);
        self.animation = AnimationState::new(idx, delays, Instant::now());
        if self.animation.is_some() {
            for cmd in cmds {
                self.sink.push(cmd);
            }
        }
    }

    fn tick_animation(&mut self) -> bool {
        let idx = self.current_index;
        let Some(anim) = self.animation.as_mut() else {
            return false;
        };
        if anim.index != idx {
            self.animation = None;
            return false;
        }
        let now = Instant::now();
        if anim.advance(now).is_none() {
            return false;
        }
        let frame = anim.frame;
        let Some(asset) = self.assets.get(&idx) else {
            return false;
        };
        let cmds = upload_cmds_for_asset(asset, frame);
        for cmd in cmds {
            self.sink.push(cmd);
        }
        true
    }

    fn tick_slideshow(&mut self) -> bool {
        let now = Instant::now();
        let Some(deadline) = self.slideshow.next_deadline() else {
            return false;
        };
        if now < deadline {
            return false;
        }
        let n = self.files.len();
        if n == 0 {
            return false;
        }
        if self.is_refresh_scanning() {
            return false;
        }
        match auto_switch_step(
            n,
            self.current_index,
            self.slideshow.random,
            self.slideshow.order_ready,
            self.slideshow.loop_enabled,
        ) {
            AutoSwitchStep::Stop => {
                self.slideshow.stopped = true;
                false
            }
            AutoSwitchStep::NavigateTo(idx) => {
                if idx == self.current_index {
                    self.slideshow.mark_switched(now);
                    return false;
                }
                self.navigate_to(idx);
                true
            }
            AutoSwitchStep::ShuffleToFirst => {
                self.shuffle_slideshow_to_first();
                true
            }
        }
    }

    fn shuffle_slideshow_to_first(&mut self) {
        let n = self.files.len();
        if n == 0 {
            self.slideshow.order_ready = false;
            return;
        }
        let now = Instant::now();
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15)
            ^ (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let order = shuffle_order(n, seed);
        let new_rows: Vec<FileEntry> = order.iter().map(|&old| self.files[old].clone()).collect();
        self.view.reset_for_navigation();
        self.apply_sorted_list(new_rows, None, Some(0));
        self.slideshow.order_ready = true;
        self.slideshow.mark_switched(now);
        self.mark_changed();
    }

    fn finish_transition(&mut self) {
        let released = self.transition.reset();
        for id in released {
            self.sink.push(RenderCmd::DropImage(id));
        }
        self.evict_distant_prefetch_caches();
        self.evict_for_memory_budget();
    }

    fn cmd_transition_tick(&mut self) {
        let mut changed = false;
        if self.transition.is_overdue(Instant::now()) {
            self.finish_transition();
            changed = true;
        }
        if self.transition.pending_target() == Some(self.current_index)
            && self.assets.contains_key(&self.current_index)
            && self.transition.is_pending()
        {
            self.activate_current_asset();
            changed = true;
        }
        if changed {
            self.mark_changed();
        }
    }

    fn cmd_renderer_event(&mut self, name: &str, data: &serde_json::Value) {
        match name {
            "transition_end" => {
                if self.transition.is_running() {
                    let running_to = match &self.transition.phase {
                        TransitionPhase::Running { to, .. } => Some(*to),
                        _ => None,
                    };
                    let matches = match data.get("to") {
                        Some(value) => value.as_u64() == running_to,
                        None => true,
                    };
                    if matches {
                        self.finish_transition();
                        self.mark_changed();
                    }
                }
            }
            "renderer_ready" => {
                if let (Some(w), Some(h)) = (
                    data.get("width").and_then(|v| v.as_u64()),
                    data.get("height").and_then(|v| v.as_u64()),
                ) && w > 0
                    && h > 0
                {
                    let scale = data
                        .get("scale")
                        .and_then(|v| v.as_f64())
                        .map(|v| v as f32)
                        .unwrap_or_else(|| self.canvas.scale());
                    let next = CanvasMetrics::new(w as u32, h as u32, scale);
                    if next != self.canvas {
                        self.canvas = next;
                    }
                }
                self.on_renderer_ready();
                self.mark_changed();
            }
            "upload_rejected" => {
                log::warn!("[siv-viewer] renderer rejected an upload: {data}");
            }
            "job_done" => self.handle_job_done(data),
            "job_failed" => self.handle_job_failed(data),
            "transition_start" | "image_uploaded" | "tile_uploaded" | "frame_stats" => {}
            other => {
                log::debug!("[siv-viewer] ignoring renderer event {other}");
            }
        }
    }

    fn job_kind_from_event(data: &serde_json::Value) -> Option<GpuJobKind> {
        match data.get("kind").and_then(|v| v.as_str())? {
            "raw_demosaic" => Some(GpuJobKind::RawDemosaic),
            "psd_layer_blend" => Some(GpuJobKind::PsdLayerBlend),
            "gain_map_compose" => Some(GpuJobKind::GainMapCompose),
            _ => None,
        }
    }

    /// `job_done { image, kind, width, height, hdr }`: the GPU compose job's output is
    /// registered under `image` (== the asset id). RAW demosaic / gain-map compose flip the
    /// asset to its live HDR plane; PSD layer blend flips `psd_info.blend_path` to GPU.
    fn handle_job_done(&mut self, data: &serde_json::Value) {
        let Some(image) = data.get("image").and_then(|v| v.as_u64()) else {
            return;
        };
        let Some(kind) = Self::job_kind_from_event(data) else {
            return;
        };
        let Some(idx) = self
            .assets
            .iter()
            .find(|(_, asset)| asset.id == image)
            .map(|(&idx, _)| idx)
        else {
            return; // stale event for an evicted asset
        };
        let mut fallback_cmd: Option<RenderCmd> = None;
        if let Some(asset) = self.assets.get_mut(&idx) {
            let now = Instant::now();
            let elapsed_ms = match asset.gpu_job.as_mut().filter(|job| job.kind == kind) {
                Some(job) => {
                    job.done = true;
                    job.failed_reason = None;
                    let ms = now
                        .saturating_duration_since(job.submitted_at)
                        .as_millis()
                        .min(u128::from(u32::MAX)) as u32;
                    job.submitted_at = now;
                    Some(ms)
                }
                None => None,
            };
            match kind {
                GpuJobKind::RawDemosaic | GpuJobKind::GainMapCompose => {
                    if let Some(summary) = asset.hdr.as_mut() {
                        summary.plane_active = true;
                        summary.deferred = false;
                        summary.compose_pending = false;
                    }
                    if kind == GpuJobKind::RawDemosaic
                        && let Some(osd) = asset.raw_osd.as_mut()
                    {
                        osd.gpu_demosaic_ms = Some(elapsed_ms.unwrap_or(0));
                    }
                    // The job output replaced both tables for this id; re-upload the SDR
                    // fallback so transitions from this image still have an SDR texture.
                    if let AssetKind::Static { sdr: Some(sdr), .. } = &asset.kind {
                        fallback_cmd = Some(sdr_upload_cmd(asset.id, sdr));
                    }
                }
                GpuJobKind::PsdLayerBlend => {}
            }
        }
        if let Some(cmd) = fallback_cmd {
            self.sink.push(cmd);
        }
        if idx == self.current_index {
            self.push_scene();
        }
        self.mark_changed();
    }

    /// `job_failed { image, kind, reason }`: keep the SDR fallback. RAW demosaic failures
    /// mark the index for CPU LibRaw demosaic and request a CPU retry (the gate accepts the
    /// CPU profile through `raw_demosaic_mode_for_index`).
    fn handle_job_failed(&mut self, data: &serde_json::Value) {
        let Some(image) = data.get("image").and_then(|v| v.as_u64()) else {
            return;
        };
        let Some(kind) = Self::job_kind_from_event(data) else {
            return;
        };
        let reason = data
            .get("reason")
            .and_then(|v| v.as_str())
            .unwrap_or("failed")
            .to_string();
        let Some(idx) = self
            .assets
            .iter()
            .find(|(_, asset)| asset.id == image)
            .map(|(&idx, _)| idx)
        else {
            return;
        };
        if let Some(asset) = self.assets.get_mut(&idx) {
            if let Some(job) = asset.gpu_job.as_mut().filter(|job| job.kind == kind) {
                job.failed_reason = Some(reason);
                job.done = false;
            }
            match kind {
                GpuJobKind::RawDemosaic | GpuJobKind::GainMapCompose => {
                    if let Some(summary) = asset.hdr.as_mut() {
                        summary.plane_active = false;
                        summary.deferred = true;
                        summary.compose_pending = false;
                    }
                }
                GpuJobKind::PsdLayerBlend => {}
            }
        }
        if kind == GpuJobKind::RawDemosaic {
            self.gpu_demosaic_failed.insert(idx);
            if let Some(path) = self.files.get(idx).map(|f| f.path.clone()) {
                // Clear any stale registration so the CPU retry is accepted.
                self.loader.finish_image_request(idx);
                let _ = self.request_load(idx, path);
            }
        }
        if idx == self.current_index {
            self.push_scene();
        }
        self.mark_changed();
    }

    /// The renderer (re)started on a device without our textures: resend everything resident.
    fn on_renderer_ready(&mut self) {
        self.sink.push(RenderCmd::SetBackground(DEFAULT_BACKGROUND));
        self.sink
            .push(RenderCmd::SetToneMap(self.tones.to_render()));
        let mut indices: Vec<usize> = self.assets.keys().copied().collect();
        indices.sort_unstable();
        let anim_index = self.animation.as_ref().map(|a| (a.index, a.frame));
        for idx in indices {
            let Some(asset) = self.assets.get(&idx) else {
                continue;
            };
            let frame = anim_index
                .filter(|(i, _)| *i == idx)
                .map(|(_, f)| f)
                .unwrap_or(0);
            for cmd in upload_cmds_for_asset(asset, frame) {
                self.sink.push(cmd);
            }
        }
        // GPU compose jobs: pending jobs survive in the bridge, but completed ones must be
        // re-submitted because their output texture lived on the old device (failed jobs are
        // not retried automatically).
        let mut job_indices: Vec<usize> = self.assets.keys().copied().collect();
        job_indices.sort_unstable();
        for idx in job_indices {
            let Some(asset) = self.assets.get_mut(&idx) else {
                continue;
            };
            if let Some(job) = asset.gpu_job.as_mut()
                && job.failed_reason.is_none()
            {
                job.done = false;
                job.submitted_at = Instant::now();
                self.sink.push(RenderCmd::SubmitJob(job.job.clone()));
            }
        }
        // GPU tiles are gone with the old device; re-upload cached visible tiles or re-request.
        if let Some(tiles) = self.tiles.as_mut() {
            tiles.pending.clear();
            tiles.uploaded.clear();
            tiles.visible.clear();
        }
        self.push_scene();
        self.update_tile_requests();
    }

    // -----------------------------------------------------------------------------------------
    // Pump / loader output processing
    // -----------------------------------------------------------------------------------------

    /// Drain scanner/loader channels non-blockingly, gate results, install/upload images,
    /// resolve pending transitions and advance tile requests. Returns whether anything
    /// changed since the last `pump`/`snapshot` cycle (commands handled via [`Self::handle`]
    /// count too). The app calls this from the engine-thread task woken by `wake`/timers.
    pub fn pump(&mut self) -> bool {
        let mut changed = false;
        changed |= self.drain_scan();
        changed |= self.drain_loader();
        changed |= self.drain_meta();
        if self.transition.is_pending()
            && self.transition.pending_target() == Some(self.current_index)
            && self.assets.contains_key(&self.current_index)
        {
            self.activate_current_asset();
            changed = true;
        }
        changed |= self.maybe_schedule_neighbor_preloads();
        changed |= self.update_tile_requests();
        if changed {
            self.mark_changed();
        }
        self.take_changed()
    }

    /// After the current image finishes installing, kick neighbour preloads when idle
    /// (upstream `maybe_schedule_neighbor_preloads_after_current_install`).
    fn maybe_schedule_neighbor_preloads(&mut self) -> bool {
        if !self.settings.preload
            || self.scan.is_some()
            || self.files.is_empty()
            || self.transition.is_active()
        {
            return false;
        }
        let cur = self.current_index.min(self.files.len() - 1);
        if !self.assets.contains_key(&cur) || self.loader.is_loading(cur) {
            return false;
        }
        self.schedule_preloads(true)
    }

    /// Collect background EXIF camera / PSD layer probe results.
    fn drain_meta(&mut self) -> bool {
        let mut changed = false;
        while let Ok(result) = self.meta_rx.try_recv() {
            if let Some(camera) = result.camera {
                self.camera_meta.insert(result.path.clone(), camera);
                changed = true;
            }
            if let Some(psd) = result.psd {
                self.psd_probes.insert(result.path.clone(), psd);
                changed = true;
            }
        }
        changed
    }

    fn drain_loader(&mut self) -> bool {
        let mut changed = false;
        for _ in 0..MAX_OUTPUTS_PER_PUMP {
            let Some(output) = self.loader.poll() else {
                break;
            };
            changed = true;
            match output {
                LoaderOutput::Image(result) => self.handle_load_result(*result),
                LoaderOutput::Tile(tile) => {
                    self.handle_tile_result(tile);
                }
                LoaderOutput::Preview(preview) => self.handle_preview_result(preview),
                LoaderOutput::Refined { index, .. } => {
                    self.refining.remove(&index);
                }
            }
        }
        changed
    }

    fn handle_load_result(&mut self, mut result: LoadResult) {
        if let Some(new_idx) = self
            .result_index_remap
            .remove(&(result.index, result.source_key))
        {
            result.index = new_idx;
        }
        let idx = result.index;
        if idx >= self.files.len() {
            self.loader.finish_image_request(idx);
            return;
        }
        // A newer registration for the same index supersedes this worker output. The
        // registration and its own result differ only in `load_intent` (neighbour promoted to
        // current) and `render_shape` (stamped by the worker once it knows the decoded shape),
        // so compare the core decode capabilities + profile epoch instead of full equality.
        if let Some(in_flight) = self.loader.in_flight_profile(idx)
            && in_flight_supersedes_result(&in_flight, &result.decode_profile)
        {
            return;
        }
        let is_loading = self.loader.in_flight_profile(idx).is_some();
        let ctx = self.gate_ctx();
        let paths = self.file_paths();
        let display = self.display_requirements(idx);
        let decision = gate_load_result(&ctx, &result, &paths, &display, is_loading);
        // The worker leaves the registration to the engine; clear it now that the result is
        // either accepted or discarded (loader.rs "as long as our index is still in the map").
        self.loader.finish_image_request(idx);
        match decision {
            GateDecision::Discard => return,
            GateDecision::Requeue => {
                if self.loader.try_note_capacity_requeue(idx)
                    && let Some(path) = self.files.get(idx).map(|f| f.path.clone())
                {
                    self.request_load(idx, path);
                }
                return;
            }
            GateDecision::Accept => {}
        }
        let load_ms = self
            .load_requested_at
            .remove(&idx)
            .map(|t| t.elapsed().as_millis() as u64);
        let profile = result.decode_profile.clone();
        let preview_bundle = result.preview_bundle;
        let stage = preview_bundle.stage();
        let raw_osd = result.raw_osd;
        let psd_osd = result.psd_osd;
        match result.result {
            Ok(data) => {
                match self.install_image_data(
                    idx,
                    data,
                    AssetQuality::Full,
                    &profile,
                    Some(&preview_bundle),
                    Some(stage),
                ) {
                    Ok(()) => {
                        self.loader.clear_capacity_requeue(idx);
                        let path = self.files.get(idx).map(|f| f.path.clone());
                        if let Some(asset) = self.assets.get_mut(&idx) {
                            asset.raw_osd = raw_osd;
                            asset.psd_osd = psd_osd;
                            asset.load_ms = load_ms;
                        }
                        if let Some(path) = path {
                            let probe_camera = self
                                .assets
                                .get(&idx)
                                .is_some_and(|a| a.raw_osd.is_some())
                                && !self.camera_meta.contains_key(&path);
                            let probe_psd = self
                                .assets
                                .get(&idx)
                                .is_some_and(|a| a.psd_osd.is_some())
                                && !self.psd_probes.contains_key(&path);
                            if probe_camera || probe_psd {
                                spawn_metadata_probe(
                                    path,
                                    probe_camera,
                                    probe_psd,
                                    self.meta_tx.clone(),
                                    Arc::clone(&self.wake),
                                );
                            }
                        }
                    }
                    Err(err) => self.handle_load_failure(idx, &err),
                }
            }
            Err(err) => {
                if err.is_cancelled() {
                    return;
                }
                self.handle_load_failure(idx, &err.to_string());
            }
        }
    }

    fn handle_load_failure(&mut self, idx: usize, message: &str) {
        self.refining.remove(&idx);
        self.load_requested_at.remove(&idx);
        self.failed.insert(idx, message.to_string());
        if idx == self.current_index {
            self.error_message = Some(message.to_string());
            self.animation = None;
            if self.transition.pending_target() == Some(idx) {
                self.transition.phase = TransitionPhase::Idle;
                self.drop_released_orphans();
                self.push_scene();
            }
            self.mark_changed();
        }
    }

    fn handle_preview_result(&mut self, mut update: PreviewResult) {
        if let Some(new_idx) = self
            .result_index_remap
            .get(&(update.index, update.source_key))
            .copied()
        {
            update.index = new_idx;
        }
        let idx = update.index;
        if idx >= self.files.len() {
            return;
        }
        let ctx = self.gate_ctx();
        let display = self.display_requirements(idx);
        let paths = self.file_paths();
        let is_loading = self.loader.in_flight_profile(idx).is_some();
        let existing_stage = self.preview_stage.get(&idx).copied();
        if gate_preview_result(&ctx, &update, &paths, &display, is_loading, existing_stage)
            != GateDecision::Accept
        {
            return;
        }
        let stage = update.preview_bundle.stage();
        match self.preview_stage.get(&idx) {
            Some(PreviewStage::Refined) => {}
            _ => {
                self.preview_stage.insert(idx, stage);
            }
        }
        if stage == PreviewStage::Refined {
            self.refining.remove(&idx);
        } else {
            self.refining.insert(idx);
        }
        let had_asset = self.assets.contains_key(&idx);
        if let Some(sdr) = update.preview_bundle.sdr() {
            self.apply_preview_sdr(idx, sdr, stage);
        }
        if let Some(hdr) = update.preview_bundle.hdr() {
            self.apply_preview_hdr(idx, hdr, stage);
        }
        if let Some(osd) = &update.raw_bootstrap_osd
            && let Some(asset) = self.assets.get_mut(&idx)
        {
            // RAW HQ bootstrap / refine notification: update the RAW OSD row (timings, rank).
            asset.raw_osd = Some(osd.clone());
            if let Some(path) = self.files.get(idx).map(|f| f.path.clone())
                && !self.camera_meta.contains_key(&path)
            {
                spawn_metadata_probe(
                    path,
                    true,
                    false,
                    self.meta_tx.clone(),
                    Arc::clone(&self.wake),
                );
            }
        }
        if idx == self.current_index && self.assets.contains_key(&idx) {
            if !had_asset {
                self.activate_current_asset();
            } else if self.transition.is_pending()
                && self.transition.pending_target() == Some(idx)
            {
                self.activate_current_asset();
            }
        }
        self.mark_changed();
    }

    /// Unpremultiplied RGBA8 preview pixels → asset update. Creates a preview asset if the
    /// index had none; replaces preview pixels on Preview assets / tiled previews; upgrades
    /// HDR-only assets with an SDR fallback texture; never downgrades a full static texture.
    fn apply_preview_sdr(&mut self, idx: usize, preview: &DecodedImage, stage: PreviewStage) {
        let Some(texture) = SdrTexture::from_decoded(preview) else {
            return;
        };
        let has_asset = self.assets.contains_key(&idx);
        if !has_asset {
            let id = self.alloc_image_id_for(idx);
            let cmds = vec![sdr_upload_cmd(id, &texture)];
            let mut asset = InstalledAsset {
                id,
                dimensions: [texture.width, texture.height],
                quality: AssetQuality::Preview,
                profile: self.display_profile_for(idx),
                kind: AssetKind::Static {
                    sdr: Some(texture),
                    hdr: None,
                },
                hdr: None,
                sdr_raw: RawPixels::from_decoded(preview),
                gpu_job: None,
                raw_osd: None,
                psd_osd: None,
                load_ms: None,
                bytes: 0,
                last_used: self.now_use(),
            };
            asset.recompute_bytes();
            self.assets.insert(idx, asset);
            for cmd in cmds {
                self.sink.push(cmd);
            }
            self.evict_distant_prefetch_caches();
            self.evict_for_memory_budget();
            return;
        }

        let mut cmds: Vec<RenderCmd> = Vec::new();
        let mut push_scene_if_current = false;
        let mut reset_tiles = false;
        let use_ticket = self.now_use();
        if let Some(asset) = self.assets.get_mut(&idx) {
            let id = asset.id;
            match &mut asset.kind {
                AssetKind::Static { sdr, hdr } => {
                    let replace = match (&asset.quality, sdr.is_some()) {
                        (AssetQuality::Full, true) => false,
                        _ => true,
                    };
                    if replace {
                        cmds.push(sdr_upload_cmd(id, &texture));
                        *sdr = Some(texture);
                        asset.sdr_raw = RawPixels::from_decoded(preview);
                        if asset.quality == AssetQuality::Preview {
                            asset.dimensions = [preview.width, preview.height];
                            push_scene_if_current = true;
                        }
                        let _ = hdr;
                    }
                }
                AssetKind::Tiled { preview: slot, .. } => {
                    if stage == PreviewStage::Refined || slot.is_none() {
                        let cmd = sdr_upload_cmd(id, &texture);
                        *slot = Some(texture);
                        if stage == PreviewStage::Refined {
                            // New source pixels: drop GPU tiles + preview, re-upload the preview
                            // and restart tile requests.
                            cmds.push(RenderCmd::DropImage(id));
                            reset_tiles = true;
                        }
                        cmds.push(cmd);
                    }
                }
                AssetKind::Animated { .. } => {}
            }
            asset.recompute_bytes();
            asset.last_used = use_ticket;
        }
        if reset_tiles {
            PIXEL_CACHE.write().remove_image(idx);
            bump_tile_cache_epoch();
            self.loader.flush_tile_queue();
            if self.tiles.as_ref().is_some_and(|t| t.index == idx) {
                if let Some(tiles) = self.tiles.as_mut() {
                    tiles.clear_for_new_source();
                }
            }
        }
        for cmd in cmds {
            self.sink.push(cmd);
        }
        if idx == self.current_index {
            if push_scene_if_current && !reset_tiles {
                self.push_scene();
            }
            if reset_tiles {
                self.setup_tiles_for_current();
            }
        }
    }

    /// HDR preview / HQ refinement plane → asset update (upload the float plane under the
    /// asset's id, or create an HDR-only preview asset). Deferred gain-map/RAW planes are
    /// recorded as `deferred` and the SDR fallback stays visible.
    fn apply_preview_hdr(&mut self, idx: usize, hdr: &Arc<HdrImageBuffer>, stage: PreviewStage) {
        let plane = build_hdr_plane(hdr);
        if !self.assets.contains_key(&idx) {
            let Some(plane) = plane else {
                return;
            };
            let id = self.alloc_image_id_for(idx);
            let dims = [plane.width, plane.height];
            let hdr_summary = plane.summary;
            let cmd = hdr_upload_cmd(id, &plane);
            let mut asset = InstalledAsset {
                id,
                dimensions: dims,
                quality: AssetQuality::Preview,
                profile: self.display_profile_for(idx),
                kind: AssetKind::Static {
                    sdr: None,
                    hdr: Some(plane),
                },
                hdr: Some(hdr_summary),
                sdr_raw: None,
                gpu_job: None,
                raw_osd: None,
                psd_osd: None,
                load_ms: None,
                bytes: 0,
                last_used: self.now_use(),
            };
            asset.recompute_bytes();
            self.assets.insert(idx, asset);
            self.sink.push(cmd);
            return;
        }
        let mut cmds = Vec::new();
        let mut update_dims: Option<[u32; 2]> = None;
        let use_ticket = self.now_use();
        if let Some(asset) = self.assets.get_mut(&idx) {
            // A deferred GPU compose job owns the HDR plane for this asset; a stray preview
            // plane must not compete with its output under the same id.
            if asset.gpu_job.is_some() {
                return;
            }
            match &mut asset.kind {
                AssetKind::Static { hdr: slot, .. } => {
                    match plane {
                        Some(plane) => {
                            cmds.push(hdr_upload_cmd(asset.id, &plane));
                            asset.hdr = Some(plane.summary);
                            let dims = [plane.width, plane.height];
                            *slot = Some(plane);
                            if asset.quality == AssetQuality::Preview && stage == PreviewStage::Refined {
                                asset.dimensions = dims;
                                update_dims = Some(dims);
                            }
                        }
                        None => {
                            asset.hdr = Some(hdr_summary_from_metadata(&hdr.metadata, true));
                        }
                    }
                }
                AssetKind::Tiled { .. } => {
                    // HDR tiles are not rendered this round; record metadata only.
                    asset.hdr = Some(hdr_summary_from_metadata(&hdr.metadata, true));
                }
                AssetKind::Animated { .. } => {}
            }
            asset.recompute_bytes();
            asset.last_used = use_ticket;
        }
        for cmd in cmds {
            self.sink.push(cmd);
        }
        if idx == self.current_index && update_dims.is_some() {
            self.push_scene();
        }
    }

    // -----------------------------------------------------------------------------------------
    // Install
    // -----------------------------------------------------------------------------------------

    fn alloc_image_id_for(&mut self, idx: usize) -> ImageId {
        if let Some(asset) = self.assets.get(&idx) {
            return asset.id;
        }
        let id = self.next_image_id.max(1);
        self.next_image_id = id + 1;
        id
    }

    /// Decode profile matching the current settings (used for preview-created assets / tiles).
    fn display_profile_for(&self, idx: usize) -> DecodeProfile {
        let req = self.display_requirements(idx);
        DecodeProfile {
            raw_high_quality: req.raw_high_quality,
            psd_hidden_layer_strategy: req.psd_hidden_layer_strategy,
            raw_demosaic_mode: req.raw_demosaic_mode,
            output_mode: req.output_mode,
            ultra_hdr_decode_capacity: req.ultra_hdr_decode_capacity,
            render_shape: RenderShape::Unknown,
            load_intent: req.load_intent,
            profile_epoch: self.loader.profile_epoch(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn install_image_data(
        &mut self,
        idx: usize,
        data: ImageData,
        quality: AssetQuality,
        profile: &DecodeProfile,
        preview: Option<&PreviewBundle>,
        stage: Option<PreviewStage>,
    ) -> Result<(), String> {
        let id = self.alloc_image_id_for(idx);
        let mut hdr: Option<HdrSummary> = None;
        let mut sdr_raw: Option<RawPixels> = None;
        let mut pending_job: Option<GpuJob> = None;
        let dimensions: [u32; 2];
        let kind: AssetKind;
        match data {
            ImageData::Static(decoded) => {
                let texture = SdrTexture::from_decoded(&decoded)
                    .ok_or_else(|| "decoded image has invalid dimensions".to_string())?;
                dimensions = [texture.width, texture.height];
                sdr_raw = RawPixels::from_decoded(&decoded);
                kind = AssetKind::Static {
                    sdr: Some(texture),
                    hdr: None,
                };
            }
            ImageData::Hdr {
                hdr: hdr_buf,
                fallback,
            } => {
                dimensions = [hdr_buf.width, hdr_buf.height];
                let fallback_tex = SdrTexture::from_decoded(&fallback);
                sdr_raw = RawPixels::from_decoded(&fallback);
                let plane = build_hdr_plane(&hdr_buf);
                if plane.is_none() {
                    // Deferred HDR: RAW GPU demosaic or ISO gain-map compose job. The SDR
                    // fallback (bootstrap preview / gain-map baseline) stays on screen until
                    // `job_done` registers the float plane under the same id.
                    match deferred_hdr_job(
                        id,
                        &hdr_buf,
                        self.tones.to_core().target_hdr_capacity(),
                    ) {
                        DeferredHdrJob::RawDemosaic(job) => {
                            let mut summary = hdr_summary_from_metadata(&hdr_buf.metadata, true);
                            summary.compose_pending = true;
                            hdr = Some(summary);
                            pending_job = Some(GpuJob::RawDemosaic(job));
                        }
                        DeferredHdrJob::GainMapCompose(job) => {
                            let mut summary = hdr_summary_from_metadata(&hdr_buf.metadata, true);
                            summary.compose_pending = true;
                            hdr = Some(summary);
                            pending_job = Some(GpuJob::GainMapCompose(job));
                        }
                        DeferredHdrJob::Unsupported => {
                            hdr = Some(hdr_summary_from_metadata(&hdr_buf.metadata, true));
                        }
                    }
                } else {
                    hdr = plane.as_ref().map(|p| p.summary);
                }
                if plane.is_none() && fallback_tex.is_none() {
                    return Err("HDR image could not be prepared for display".to_string());
                }
                kind = AssetKind::Static {
                    sdr: fallback_tex,
                    hdr: plane,
                };
            }
            ImageData::Tiled(source) => {
                let (w, h) = (source.width(), source.height());
                if w == 0 || h == 0 {
                    return Err("tiled image has invalid dimensions".to_string());
                }
                dimensions = [w, h];
                tile_cache::set_tile_size_for_image(w, h);
                let tile_size = tile_cache::get_tile_size();
                let preview_tex = preview
                    .and_then(|b| b.sdr())
                    .and_then(SdrTexture::from_decoded);
                kind = AssetKind::Tiled {
                    sdr_source: source,
                    hdr_source: None,
                    preview: preview_tex,
                    tile_size,
                };
            }
            ImageData::HdrTiled {
                hdr: hdr_source,
                fallback,
            } => {
                let (w, h) = (fallback.width(), fallback.height());
                if w == 0 || h == 0 {
                    return Err("tiled image has invalid dimensions".to_string());
                }
                dimensions = [w, h];
                tile_cache::set_tile_size_for_image(w, h);
                let tile_size = tile_cache::get_tile_size();
                let metadata = hdr_source.metadata();
                hdr = Some(hdr_summary_from_metadata(&metadata, true));
                let preview_tex = preview
                    .and_then(|b| b.sdr())
                    .and_then(SdrTexture::from_decoded);
                kind = AssetKind::Tiled {
                    sdr_source: fallback,
                    hdr_source: Some(hdr_source),
                    preview: preview_tex,
                    tile_size,
                };
            }
            ImageData::Animated(frames) => {
                let Some(first) = frames.first() else {
                    return Err("animated image has no frames".to_string());
                };
                dimensions = [first.width, first.height];
                let delays: Arc<Vec<Duration>> = Arc::new(
                    frames
                        .iter()
                        .map(|f| clamp_frame_delay(f.delay))
                        .collect(),
                );
                kind = AssetKind::Animated {
                    frames: Arc::new(frames),
                    hdr_frames: None,
                    delays,
                };
            }
            ImageData::HdrAnimated(frames) => {
                let Some(first) = frames.first() else {
                    return Err("animated image has no frames".to_string());
                };
                dimensions = [first.width(), first.height()];
                let delays: Arc<Vec<Duration>> = Arc::new(
                    frames
                        .iter()
                        .map(|f| clamp_frame_delay(f.delay))
                        .collect(),
                );
                hdr = Some(match build_hdr_plane(&first.hdr) {
                    Some(p) => p.summary,
                    None => hdr_summary_from_metadata(&first.hdr.metadata, true),
                });
                let sdr_frames: Vec<AnimationFrame> = frames
                    .iter()
                    .map(|f| {
                        AnimationFrame::from_arc(
                            f.fallback.width,
                            f.fallback.height,
                            f.fallback.arc_pixels(),
                            f.delay,
                        )
                    })
                    .collect();
                kind = AssetKind::Animated {
                    frames: Arc::new(sdr_frames),
                    hdr_frames: Some(Arc::new(frames)),
                    delays,
                };
            }
        }

        let gpu_job = pending_job.map(|job| GpuJobState {
            kind: job.kind(),
            job,
            submitted_at: Instant::now(),
            done: false,
            failed_reason: None,
        });
        let last_used = self.now_use();
        let mut asset = InstalledAsset {
            id,
            dimensions,
            quality,
            profile: profile.clone(),
            kind,
            hdr,
            sdr_raw,
            gpu_job,
            raw_osd: None,
            psd_osd: None,
            load_ms: None,
            bytes: 0,
            last_used,
        };
        asset.recompute_bytes();
        let cmds = upload_cmds_for_asset(&asset, 0);
        let submit = asset.gpu_job.as_ref().map(|job| job.job.clone());
        self.assets.insert(idx, asset);
        self.failed.remove(&idx);
        self.refining.remove(&idx);
        if let Some(stage) = stage {
            match self.preview_stage.get(&idx) {
                Some(PreviewStage::Refined) => {}
                _ => {
                    self.preview_stage.insert(idx, stage);
                }
            }
        }
        for cmd in cmds {
            self.sink.push(cmd);
        }
        if let Some(job) = submit {
            // Queued before SetScene (pushed by activate_current_asset below).
            self.sink.push(RenderCmd::SubmitJob(job));
        }
        if idx == self.current_index {
            self.error_message = None;
            // Frame 0 was just uploaded above; pre-create the playback state so
            // `start_animation_for_current_if_needed` does not upload it a second time.
            if let Some(delays) = match &self.assets.get(&idx).map(|a| &a.kind) {
                Some(AssetKind::Animated { delays, .. }) => Some(Arc::clone(delays)),
                _ => None,
            } {
                self.animation = AnimationState::new(idx, delays, Instant::now());
            }
            self.activate_current_asset();
        } else {
            self.evict_distant_prefetch_caches();
            self.evict_for_memory_budget();
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Tiles
    // -----------------------------------------------------------------------------------------

    fn handle_tile_result(&mut self, tile: TileResult) -> bool {
        let Some(tiles) = self.tiles.as_ref() else {
            return false;
        };
        let tm_index = tiles.index;
        let tm_profile = tiles.profile.clone();
        let tile_size = tiles.tile_size;
        let image_id = tiles.image_id;
        let ctx = self.gate_ctx();
        let paths = self.file_paths();
        let source_key = paths
            .get(tm_index)
            .map(|p| source_key_for_path(p))
            .unwrap_or(0);
        let is_loading = self.loader.in_flight_profile(tm_index).is_some();
        if gate_tile_result(&ctx, &tile, tm_index, &tm_profile, &paths, source_key, is_loading)
            != GateDecision::Accept
        {
            return false;
        }
        if tile.pixel_kind != TilePixelKind::Sdr {
            if let Some(tiles) = self.tiles.as_mut() {
                tiles.pending.remove(&(tile.col, tile.row));
            }
            return false;
        }
        let dims = match self.assets.get(&tm_index) {
            Some(asset) => asset.dimensions,
            None => return false,
        };
        let coord = TileCoord {
            col: tile.col,
            row: tile.row,
        };
        let pixels = PIXEL_CACHE.read().get(tm_index, coord);
        let Some(pixels) = pixels else {
            if let Some(tiles) = self.tiles.as_mut() {
                if tile.failed {
                    tiles.mark_failed(tile.col, tile.row);
                } else {
                    tiles.pending.remove(&(tile.col, tile.row));
                }
            }
            return false;
        };
        let Some(rect) = siv_render::tile_pixel_rect(dims, tile_size, tile.col, tile.row) else {
            if let Some(tiles) = self.tiles.as_mut() {
                tiles.mark_failed(tile.col, tile.row);
            }
            return false;
        };
        let (tw, th) = (rect[2] - rect[0], rect[3] - rect[1]);
        let expected = tw as usize * th as usize * 4;
        if tw == 0 || th == 0 || pixels.len() != expected {
            if let Some(tiles) = self.tiles.as_mut() {
                tiles.mark_failed(tile.col, tile.row);
            }
            return false;
        }
        let upload = TileUpload::new(
            image_id,
            tile_size,
            tile.col,
            tile.row,
            tw,
            th,
            premultiply_rgba8_srgb(&pixels).into(),
        );
        self.sink.push(RenderCmd::UploadTile(upload));
        if let Some(tiles) = self.tiles.as_mut() {
            tiles.mark_succeeded(tile.col, tile.row);
        }
        true
    }

    // -----------------------------------------------------------------------------------------
    // Preload + eviction
    // -----------------------------------------------------------------------------------------

    fn schedule_preloads(&mut self, forward: bool) -> bool {
        let n = self.files.len();
        if n == 0 {
            return false;
        }
        let cur = self.current_index.min(n - 1);
        self.loader.sync_preload_plan(cur, n, self.preload_window);
        let mut changed = false;
        // Always load the current image unless cached / in flight / failed.
        if !self.assets.contains_key(&cur) && !self.loader.is_loading(cur) && !self.failed.contains_key(&cur)
            && let Some(path) = self.files.get(cur).map(|f| f.path.clone())
        {
            changed |= self.request_load(cur, path);
        }
        if !self.settings.preload || self.scan.is_some() {
            return changed;
        }
        // Defer neighbour work until the current image is on screen.
        if !self.assets.contains_key(&cur) && self.loader.is_loading(cur) {
            return changed;
        }
        siv_core::system_memory::refresh_if_stale();
        let available = siv_core::system_memory::available_memory_mb();
        let total = siv_core::system_memory::total_memory_mb();
        if should_skip_background_preloads_for_memory(available, total) {
            // Low memory: shrink the window to the current image.
            self.evict_distant_prefetch_caches_with_window(cur, 0);
            return changed;
        }
        let window = effective_prefetch_window_distance(available, total, self.preload_window);
        if window == 0 {
            return changed;
        }
        // NAS/SMB: shared bandwidth and higher latency. Prefetch only the
        // immediate neighbours and skip large files so background work never
        // starves the image the user is looking at.
        let remote = self
            .files
            .get(cur)
            .is_some_and(|file| siv_core::path_location::is_remote_path(&file.path));
        let window = remote_adjusted_prefetch_window_distance(window, remote);
        if window == 0 {
            return changed;
        }
        let (primary_budget, secondary_budget) = if forward {
            (self.budgets.forward_bytes, self.budgets.backward_bytes)
        } else {
            (self.budgets.backward_bytes, self.budgets.forward_bytes)
        };
        let primary = prefetch_window_neighbors_in_direction(cur, n, window, forward);
        let secondary = prefetch_window_neighbors_in_direction(cur, n, window, !forward);
        changed |= self.preload_direction(&primary, window, primary_budget, remote);
        changed |= self.preload_direction(&secondary, window, secondary_budget, remote);
        changed
    }

    fn preload_direction(
        &mut self,
        candidates: &[usize],
        max_count: usize,
        budget: u64,
        remote: bool,
    ) -> bool {
        let mut count = 0usize;
        let mut new_bytes = 0u64;
        let mut loading_count = candidates
            .iter()
            .filter(|&&idx| self.loader.is_loading(idx))
            .count();
        if self.loader.is_loading(self.current_index) {
            loading_count += 1;
        }
        let mut requested = false;
        for &idx in candidates {
            if count >= max_count {
                break;
            }
            if self.assets.contains_key(&idx) || self.loader.is_loading(idx) {
                count += 1;
                continue;
            }
            if self.failed.contains_key(&idx) {
                // Do not storm a broken file; still occupies a window slot.
                count += 1;
                continue;
            }
            if loading_count >= MAX_CONCURRENT_DECODER_LOADS {
                break;
            }
            let file_size = self.files.get(idx).map(|f| f.size_bytes).unwrap_or(0);
            if should_skip_remote_preload_candidate(file_size, remote) {
                continue;
            }
            let candidate_bytes = estimate_preload_decode_bytes(file_size);
            match decide_preload_for_budget(count, new_bytes, candidate_bytes, budget) {
                PreloadBudgetDecision::Request => {}
                PreloadBudgetDecision::SkipCandidate => {
                    if !should_request_oversized_preload_candidate(file_size, candidate_bytes, budget) {
                        continue;
                    }
                }
                PreloadBudgetDecision::StopDirection => break,
            }
            let Some(path) = self.files.get(idx).map(|f| f.path.clone()) else {
                continue;
            };
            if self.request_load(idx, path) {
                requested = true;
                loading_count += 1;
                count += 1;
                let charge = if candidate_bytes > budget {
                    budget
                } else {
                    candidate_bytes.max(file_size)
                };
                new_bytes = new_bytes.saturating_add(charge);
            } else {
                count += 1;
            }
        }
        requested
    }

    fn evict_distant_prefetch_caches(&mut self) {
        let cur = self.current_index;
        let window = self.preload_window;
        self.evict_distant_prefetch_caches_with_window(cur, window);
    }

    fn evict_distant_prefetch_caches_with_window(&mut self, cur: usize, window: usize) {
        let n = self.files.len();
        let keys: Vec<usize> = self.assets.keys().copied().collect();
        let mut evict = Vec::new();
        for idx in keys {
            let is_loading = self.loader.is_loading(idx);
            if !prefetch_cache_retention(cur, n, window, idx, is_loading).should_retain() {
                evict.push(idx);
            }
        }
        for idx in evict {
            self.evict_asset(idx);
        }
    }

    fn evict_for_memory_budget(&mut self) {
        let budget = self.budgets.cache_bytes;
        let mut total: u64 = self.assets.values().map(|a| a.bytes as u64).sum();
        if total <= budget {
            return;
        }
        let cur = self.current_index;
        let n = self.files.len();
        let pins = self.transition.pins();
        let mut candidates: Vec<(usize, usize, u64)> = self
            .assets
            .iter()
            .filter(|&(&idx, asset)| {
                idx != cur && !pins.contains(&asset.id) && !self.loader.is_loading(idx)
            })
            .map(|(&idx, asset)| {
                (
                    idx,
                    prefetch_circular_distance(cur, n, idx),
                    asset.last_used,
                )
            })
            .collect();
        // Farthest from the current index first, then least recently used.
        candidates.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then(a.2.cmp(&b.2))
                .then(b.0.cmp(&a.0))
        });
        for (idx, _, _) in candidates {
            if total <= budget {
                break;
            }
            if let Some(asset) = self.assets.remove(&idx) {
                total = total.saturating_sub(asset.bytes as u64);
                if self.animation.as_ref().is_some_and(|a| a.index == idx) {
                    self.animation = None;
                }
                if self.tiles.as_ref().is_some_and(|t| t.index == idx) {
                    self.tiles = None;
                }
                if pins.contains(&asset.id) {
                    self.transition.queue_orphan(asset.id);
                } else {
                    self.sink.push(RenderCmd::DropImage(asset.id));
                }
            }
        }
        // The current image is always retained even if it alone exceeds the budget.
    }

    fn drop_or_orphan_asset(&mut self, asset: InstalledAsset) {
        if self.transition.pins().contains(&asset.id) {
            self.transition.queue_orphan(asset.id);
        } else {
            self.sink.push(RenderCmd::DropImage(asset.id));
        }
    }

    fn evict_asset(&mut self, idx: usize) {
        let Some(asset) = self.assets.remove(&idx) else {
            return;
        };
        if self.animation.as_ref().is_some_and(|a| a.index == idx) {
            self.animation = None;
        }
        if self.tiles.as_ref().is_some_and(|t| t.index == idx) {
            self.tiles = None;
        }
        self.drop_or_orphan_asset(asset);
    }

    fn drop_released_orphans(&mut self) {
        for id in self.transition.take_released_orphans() {
            self.sink.push(RenderCmd::DropImage(id));
        }
    }

    // -----------------------------------------------------------------------------------------
    // Snapshot
    // -----------------------------------------------------------------------------------------

    /// Describe UI-visible state. Cheap; call after `handle` / `pump`.
    pub fn snapshot(&self) -> ViewerSnapshot {
        let n = self.files.len();
        let idx = self.current_index.min(n.saturating_sub(1));
        let file_path = self.files.get(idx).map(|f| f.path.clone());
        let file_name = file_path.as_ref().and_then(|p| {
            p.file_name().map(|name| name.to_string_lossy().into_owned())
        });
        let asset = self.assets.get(&idx);
        let dimensions = asset.map(|a| a.dimensions);
        let zoom_percent = match dimensions {
            Some(dims) => self.view.zoom_percent(dims, self.canvas),
            None => (self.view.zoom_factor * 100.0).round().max(0.0) as u32,
        };
        let loading_now = n > 0 && self.loader.is_loading(idx);
        let failed = n > 0 && self.failed.contains_key(&idx);
        let refining = asset.is_some_and(|a| {
            a.quality == AssetQuality::Preview || self.refining.contains(&idx)
        });
        let stage = if failed {
            LoadingStage::Failed
        } else if let Some(asset) = asset {
            if refining || asset.quality == AssetQuality::Preview {
                LoadingStage::Preview
            } else {
                LoadingStage::Ready
            }
        } else if loading_now {
            LoadingStage::Loading
        } else if n == 0 && self.scan.is_some() {
            LoadingStage::Scanning
        } else {
            LoadingStage::Idle
        };
        let error = if failed {
            self.error_message
                .clone()
                .or_else(|| self.failed.get(&idx).cloned())
        } else {
            self.error_message.clone()
        };
        let hdr = HdrInfo::for_tone_map(self.tones)
            .with_summary(asset.and_then(|a| a.hdr))
            .with_job_error(
                asset
                    .and_then(|a| a.gpu_job.as_ref())
                    .and_then(|job| job.failed_reason.clone()),
            );
        let animation = self
            .animation
            .as_ref()
            .filter(|a| a.index == idx && a.frame_count > 1)
            .map(|a| AnimationInfo {
                frame: a.frame,
                frame_count: a.frame_count,
                delay_ms: a.frame_delay().as_millis() as u64,
                playing: a.is_playing(),
            });
        let cached_bytes = self.assets.values().map(|a| a.bytes).sum();
        let file_size = self.files.get(idx).map(|f| f.size_bytes).filter(|s| *s > 0);
        let file_modified_unix = self.files.get(idx).and_then(|f| f.modified_unix);
        let image_mode = asset.map(Self::asset_image_mode);
        let raw_info = asset.and_then(|a| self.build_raw_info(idx, a));
        let psd_info = asset.and_then(|a| self.build_psd_info(idx, a));
        let pixel_source_available = self.pixel_source_available();
        ViewerSnapshot {
            file_name,
            file_path,
            index: if n == 0 { 0 } else { idx },
            position: if n == 0 { 0 } else { idx + 1 },
            count: n,
            zoom_percent,
            zoom_factor: self.view.zoom_factor,
            scale_mode: self.view.scale_mode,
            rotation: self.view.rotation,
            pan: self.view.pan,
            dimensions,
            depth: asset.map(|a| a.depth()),
            quality: asset.map(|a| a.quality),
            loading: LoadingInfo {
                stage,
                loading: loading_now,
                failed,
                refining,
            },
            hdr,
            animation,
            slideshow: self.slideshow.info(),
            transition: self.transition.info(),
            scanning: self.scan.is_some(),
            refresh_scanning: self.is_refresh_scanning(),
            preload_enabled: self.settings.preload,
            cached_assets: self.assets.len(),
            cached_bytes,
            error,
            file_size,
            file_modified_unix,
            image_mode,
            raw_info,
            psd_info,
            pixel_source_available,
        }
    }

    fn asset_image_mode(asset: &InstalledAsset) -> ImageMode {
        match &asset.kind {
            AssetKind::Static { .. } => {
                if asset.hdr.is_some() {
                    ImageMode::Hdr
                } else {
                    ImageMode::Static
                }
            }
            AssetKind::Tiled { .. } => ImageMode::Tiled,
            AssetKind::Animated { .. } => ImageMode::Animated,
        }
    }

    fn build_raw_info(&self, idx: usize, asset: &InstalledAsset) -> Option<RawInfo> {
        let osd = asset.raw_osd.as_ref()?;
        let camera = self
            .files
            .get(idx)
            .and_then(|f| self.camera_meta.get(&f.path))
            .cloned()
            .unwrap_or_default();
        let (render_kind, output_size) = match osd.render_pixels {
            RawRenderPixels::Embedded { width, height } => {
                (RawRenderKind::Embedded, Some([width, height]))
            }
            RawRenderPixels::HqBootstrap { width, height } => {
                (RawRenderKind::HqBootstrap, Some([width, height]))
            }
            RawRenderPixels::FullDevelop { width, height } => {
                (RawRenderKind::FullDevelop, Some([width, height]))
            }
        };
        let gpu_job = asset
            .gpu_job
            .as_ref()
            .filter(|job| job.kind == GpuJobKind::RawDemosaic);
        let demosaic_path = match osd.demosaic_backend {
            None => RawDemosaicPath::Embedded,
            Some(RawDemosaicBackend::Host) => RawDemosaicPath::Cpu,
            Some(RawDemosaicBackend::Video) => match gpu_job {
                Some(job) if job.failed_reason.is_some() => RawDemosaicPath::GpuFailedFallbackCpu,
                Some(job) if job.done => RawDemosaicPath::Gpu,
                Some(_) => RawDemosaicPath::GpuPending,
                None if self.gpu_demosaic_failed.contains(&idx) => {
                    RawDemosaicPath::GpuFailedFallbackCpu
                }
                None => RawDemosaicPath::GpuPending,
            },
        };
        let sensor_size = (osd.sensor_size != (0, 0)).then_some([osd.sensor_size.0, osd.sensor_size.1]);
        Some(RawInfo {
            camera: camera.camera,
            iso: camera.iso,
            exposure_time: camera.exposure_time,
            aperture: camera.aperture,
            focal_length: camera.focal_length,
            sensor_size,
            embedded_preview: osd.embedded_preview.map(|(w, h)| [w, h]),
            output_size,
            render_kind,
            demosaic_path,
            cpu_demosaic_ms: osd.cpu_demosaic_ms,
            gpu_extract_ms: osd.gpu_extract_ms,
            gpu_demosaic_ms: osd.gpu_demosaic_ms,
            load_ms: asset.load_ms,
            gpu_job_pending: demosaic_path == RawDemosaicPath::GpuPending,
            gpu_job_error: gpu_job.and_then(|job| job.failed_reason.clone()),
        })
    }

    fn build_psd_info(&self, idx: usize, asset: &InstalledAsset) -> Option<PsdInfo> {
        let osd = asset.psd_osd.as_ref()?;
        let probe = self
            .files
            .get(idx)
            .and_then(|f| self.psd_probes.get(&f.path));
        let psd_job = asset
            .gpu_job
            .as_ref()
            .filter(|job| job.kind == GpuJobKind::PsdLayerBlend);
        let blend_path = match psd_job {
            Some(job) if job.done && job.failed_reason.is_none() => PsdBlendPath::Gpu,
            _ => PsdBlendPath::Cpu,
        };
        Some(PsdInfo {
            stage: psd_stage_label(osd.stage),
            stage_detail: psd_detail_label(osd.stage_detail),
            compat_reveal: osd.compat_reveal,
            comp_name: osd.comp_name.clone(),
            reveal_root: osd.reveal_root.clone(),
            transfer_uncertain: osd.transfer_uncertain,
            blend_path,
            layer_count: probe.map(|p| p.layer_count),
            visible_layer_count: probe.map(|p| p.visible_layer_count),
            color_mode: probe.and_then(|p| p.color_mode),
            depth_bits: probe.map(|p| p.depth_bits),
            channels: probe.and_then(|p| p.channels),
            is_psb: probe.is_some_and(|p| p.is_psb),
            load_ms: asset.load_ms,
            gpu_job_error: psd_job.and_then(|job| job.failed_reason.clone()),
        })
    }
}

/// Whether an in-flight registration `in_flight` is newer than a finished worker result's
/// `spawn_profile` and therefore supersedes it (upstream `in_flight_profile_supersedes_load_result`
/// without the render-shape stamp false-positive).
fn in_flight_supersedes_result(in_flight: &DecodeProfile, result: &DecodeProfile) -> bool {
    if in_flight.profile_epoch != result.profile_epoch {
        return in_flight.profile_epoch > result.profile_epoch;
    }
    in_flight.raw_high_quality != result.raw_high_quality
        || in_flight.psd_hidden_layer_strategy != result.psd_hidden_layer_strategy
        || in_flight.raw_demosaic_mode != result.raw_demosaic_mode
        || in_flight.output_mode != result.output_mode
        || (in_flight.ultra_hdr_decode_capacity - result.ultra_hdr_decode_capacity).abs()
            > HDR_CAPACITY_MATCH_EPSILON
}

fn remap_index_map<V>(
    map: HashMap<usize, V>,
    old_files: &[FileEntry],
    new_index_by_path: &HashMap<PathBuf, usize>,
) -> HashMap<usize, V> {
    let mut out = HashMap::new();
    for (old_idx, value) in map {
        if let Some(new_idx) = old_files
            .get(old_idx)
            .and_then(|f| new_index_by_path.get(&f.path).copied())
        {
            out.insert(new_idx, value);
        }
    }
    out
}

/// Default tone-map settings from `Settings` (convenience for the app / tests).
pub fn tone_map_settings_from_settings(settings: &Settings) -> ToneMapSettings {
    ToneMapState::from_settings(settings).to_render()
}

#[cfg(test)]
#[path = "core_tests.rs"]
mod tests;
