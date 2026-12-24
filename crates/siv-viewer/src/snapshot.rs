// SPDX-License-Identifier: GPL-3.0-only
//! `ViewerSnapshot`: plain-data description of UI-visible state produced by
//! [`crate::ViewerCore::snapshot`]. The app pushes it into signals.

use crate::hdr::HdrInfo;
use crate::transition::TransitionInfo;
use siv_render::ScaleMode;
use std::path::PathBuf;

/// Which pipeline produced the pixels currently shown for the current image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetQuality {
    /// Downscaled / bootstrap preview; a full-quality load or refinement is expected.
    Preview,
    /// Full decode from a `LoaderOutput::Image` result.
    Full,
}

/// Coarse loading stage of the current image (for spinners / status text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadingStage {
    /// No folder open yet (or empty list with no error).
    Idle,
    /// Directory scan in progress and the list is still empty.
    Scanning,
    /// Current image load requested; no pixels installed yet.
    Loading,
    /// Pixels are installed but a full-quality load or refinement is still pending.
    Preview,
    /// Current image is fully loaded.
    Ready,
    /// Current image load failed (see `ViewerSnapshot::error`).
    Failed,
}

/// Loading flags for the current image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadingInfo {
    pub stage: LoadingStage,
    /// A loader task for the current index is in flight.
    pub loading: bool,
    /// The current image's last load failed.
    pub failed: bool,
    /// A preview is displayed while a full decode or HQ refinement is pending.
    pub refining: bool,
}

/// Pixel depth of the current image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelDepth {
    /// RGBA8 SDR texture / SDR tiles.
    EightBit,
    /// RGBA32F linear HDR plane, tone-mapped to the SDR target by the renderer.
    Float32,
}

/// Animation playback info for the current image (GIF / APNG / WebP / HDR animation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnimationInfo {
    pub frame: usize,
    pub frame_count: usize,
    /// Display duration of the current frame in milliseconds.
    pub delay_ms: u64,
    /// True when there is more than one frame and playback advances on AnimationTick.
    pub playing: bool,
}

/// Slideshow ("auto switch") state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlideshowInfo {
    pub enabled: bool,
    pub paused: bool,
    pub interval_ms: u64,
    pub random: bool,
    pub loop_enabled: bool,
    /// True when a random order has been shuffled for the current pass (random mode only).
    pub order_ready: bool,
}

/// Pipeline / layout mode of the current image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageMode {
    /// Static SDR image (RGBA8 texture).
    Static,
    /// Static image with an HDR float plane (uploaded or produced by a GPU compose job).
    Hdr,
    /// Tiled image drawn from 512/1024 px tiles (SDR; `hdr.deferred` marks HDR-tiled sources).
    Tiled,
    /// Multi-frame animation (GIF / APNG / WebP / HDR animation).
    Animated,
}

impl ImageMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Hdr => "hdr",
            Self::Tiled => "tiled",
            Self::Animated => "animated",
        }
    }
}

/// Which pixels currently drive a RAW file's display (upstream `RawRenderPixels`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawRenderKind {
    Embedded,
    HqBootstrap,
    FullDevelop,
}

/// How the RAW pixels are (being) developed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawDemosaicPath {
    /// No full develop: camera/file embedded preview only.
    Embedded,
    /// CPU LibRaw develop on a loader/refinement worker.
    Cpu,
    /// GPU demosaic job queued / uploading (preview or fallback shown meanwhile).
    GpuPending,
    /// GPU demosaic job completed; the HDR plane is live.
    Gpu,
    /// GPU demosaic job failed; a CPU LibRaw retry was requested and the fallback preview
    /// stays visible until it arrives.
    GpuFailedFallbackCpu,
}

impl RawDemosaicPath {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Embedded => "embedded",
            Self::Cpu => "cpu",
            Self::GpuPending => "gpu_pending",
            Self::Gpu => "gpu",
            Self::GpuFailedFallbackCpu => "gpu_failed_fallback_cpu",
        }
    }
}

/// RAW diagnostics for the current image (snapshot field `raw_info`).
#[derive(Debug, Clone, PartialEq)]
pub struct RawInfo {
    /// Camera make + model from EXIF (background metadata probe; `None` until read / absent).
    pub camera: Option<String>,
    pub iso: Option<String>,
    pub exposure_time: Option<String>,
    pub aperture: Option<String>,
    pub focal_length: Option<String>,
    /// LibRaw logical sensor/output grid before demosaic.
    pub sensor_size: Option<[u32; 2]>,
    /// Embedded preview dimensions (`unpack_thumb`), when present.
    pub embedded_preview: Option<[u32; 2]>,
    /// Pixel dimensions of the buffer currently driving the display.
    pub output_size: Option<[u32; 2]>,
    pub render_kind: RawRenderKind,
    pub demosaic_path: RawDemosaicPath,
    /// CPU LibRaw `develop_scene_linear_hdr` duration reported by the loader.
    pub cpu_demosaic_ms: Option<u32>,
    /// CFA extraction duration on the load thread (GPU path).
    pub gpu_extract_ms: Option<u32>,
    /// GPU demosaic job duration (submit → `job_done` wall time).
    pub gpu_demosaic_ms: Option<u32>,
    /// Wall time from `request_load` to install (includes queueing).
    pub load_ms: Option<u64>,
    pub gpu_job_pending: bool,
    /// `job_failed` reason when the GPU demosaic job was rejected.
    pub gpu_job_error: Option<String>,
}

/// How a PSD/PSB layer stack was blended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsdBlendPath {
    /// CPU compositor inside the loader (siv-core `psb_sdr_main` / `psb_hdr_main`).
    Cpu,
    /// GPU `GpuJob::PsdLayerBlend` (siv-render).
    Gpu,
}

impl PsdBlendPath {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
        }
    }
}

/// PSD/PSB diagnostics for the current image (snapshot field `psd_info`).
#[derive(Debug, Clone, PartialEq)]
pub struct PsdInfo {
    /// Decode stage label: `"P1"`, `"P2"`, `"P2.5a"`, `"P2.5b"`, `"P3"`.
    pub stage: &'static str,
    /// Stage detail label: `"flattened"`, `"strict"`, `"layer_comp"`, `"max_bbox"`,
    /// `"max_bbox_force_open"`, `"show_all_layers"`, `"ir_thumb"`.
    pub stage_detail: &'static str,
    pub compat_reveal: bool,
    pub comp_name: Option<String>,
    pub reveal_root: Option<String>,
    pub transfer_uncertain: bool,
    pub blend_path: PsdBlendPath,
    /// Number of non-divider layers (background probe; `None` until read / for flattened-only files).
    pub layer_count: Option<usize>,
    /// Strict-visibility drawable layers (background probe).
    pub visible_layer_count: Option<usize>,
    /// "RGB" | "Grayscale" | "CMYK" | "Lab" | "Indexed" | "Bitmap" | "Duotone" | "Multichannel" | ...
    pub color_mode: Option<&'static str>,
    pub depth_bits: Option<u16>,
    pub channels: Option<u32>,
    pub is_psb: bool,
    /// Wall time from `request_load` to install (includes queueing).
    pub load_ms: Option<u64>,
    /// `job_failed` reason when a GPU blend job was rejected (`None` on the CPU path).
    pub gpu_job_error: Option<String>,
}

/// Everything the OSD / side panels / dialogs read from the controller.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewerSnapshot {
    /// Current file name (e.g. `photo.jpg`), if a file list entry exists.
    pub file_name: Option<String>,
    /// Full path of the current file.
    pub file_path: Option<PathBuf>,
    /// 0-based current index (0 when the list is empty).
    pub index: usize,
    /// 1-based position for display (0 when the list is empty).
    pub position: usize,
    /// Number of files in the list.
    pub count: usize,
    /// OSD zoom percentage (fit × zoom × pixels_per_point × 100, or physical pixel
    /// ratio in OriginalSize mode).
    pub zoom_percent: u32,
    /// Zoom factor (multiplier on fit scale, or physical pixels per image pixel).
    pub zoom_factor: f32,
    pub scale_mode: ScaleMode,
    /// Clockwise quarter turns, 0..=3.
    pub rotation: u8,
    /// Pan offset in logical points.
    pub pan: [f32; 2],
    /// Logical (full-document) dimensions of the current image, when known.
    pub dimensions: Option<[u32; 2]>,
    /// Depth of the currently displayed plane.
    pub depth: Option<PixelDepth>,
    /// Full decode vs preview for the current image.
    pub quality: Option<AssetQuality>,
    pub loading: LoadingInfo,
    pub hdr: HdrInfo,
    pub animation: Option<AnimationInfo>,
    pub slideshow: SlideshowInfo,
    pub transition: TransitionInfo,
    /// Whether a directory scan is running.
    pub scanning: bool,
    /// True while a Refresh scan is rebuilding the list (navigation is blocked).
    pub refresh_scanning: bool,
    pub preload_enabled: bool,
    /// Installed image assets in the CPU/GPU cache.
    pub cached_assets: usize,
    /// Accounted bytes of the installed assets.
    pub cached_bytes: usize,
    /// Error text for the current image (load/decode failure), if any.
    pub error: Option<String>,
    /// On-disk size of the current file from the scanner (`None` when unknown, e.g. right
    /// after `OpenFile` before its parent scan completes).
    pub file_size: Option<u64>,
    /// Modification time of the current file (unix seconds) from the scanner, when known.
    pub file_modified_unix: Option<i64>,
    /// Pipeline / layout mode of the current image (`None` when nothing is installed).
    pub image_mode: Option<ImageMode>,
    /// RAW diagnostics when the current image is a RAW file.
    pub raw_info: Option<RawInfo>,
    /// PSD/PSB diagnostics when the current image is a Photoshop document.
    pub psd_info: Option<PsdInfo>,
    /// True when [`crate::ViewerCore::pixel_source`] can serve pixel inspection: static /
    /// HDR-fallback / animated pixels are always available; tiled images only when every
    /// tile of the grid is resident in the CPU tile cache.
    pub pixel_source_available: bool,
}
