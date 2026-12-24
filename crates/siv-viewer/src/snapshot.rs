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
}
