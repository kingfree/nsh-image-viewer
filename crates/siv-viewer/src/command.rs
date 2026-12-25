// SPDX-License-Identifier: GPL-3.0-only
//! App/user intents handled by [`crate::ViewerCore::handle`].

use crate::geometry::CanvasMetrics;
use crate::SetSlideshow;
use siv_core::settings::{HdrGainMapSdrDisplayMode, PsdHiddenLayerStrategy, RawDemosaicMode, Settings};
use siv_render::{ScaleMode, TransitionStyle};
use std::path::PathBuf;

/// Intents the app feeds into the controller (hotkeys, wheel, dialogs, timers, GPU events).
///
/// Based on upstream `src/app/input/actions.rs` (`AppAction`), `src/app/image_management/navigation.rs`
/// and `src/app/input/wheel.rs` / `src/app/rendering/geometry.rs`. All commands are cheap and
/// non-blocking; navigation requests kick off loader work on the worker pool and return at once.
#[derive(Debug, Clone)]
pub enum ViewerCommand {
    /// Scan `path` (directory) on the scanner pool and show its first image. Clears the
    /// previous list, image caches and GPU images; resets zoom/pan/rotation.
    OpenFolder { path: PathBuf, recursive: bool },
    /// Open one file immediately (single-item list) and scan its parent folder in the
    /// background; when the scan finishes the file list is replaced keeping this file current.
    OpenFile(PathBuf),
    /// Rescan the current folder, keeping the current file, view transform (zoom/pan/rotation/
    /// scale mode) and cached images keyed by path. Navigation is ignored while refreshing.
    Refresh,
    /// Navigate (wraps around). Ignored while a refresh scan is running.
    Next,
    Prev,
    First,
    Last,
    /// 0-based index; out-of-range is ignored.
    Goto(usize),
    /// Alias of [`Self::Goto`] (0-based index).
    SelectIndex(usize),
    /// Drop a file from the list after a delete/cut. Removing the current file advances to
    /// the next one (or the previous one when the last file was removed) and resets the view;
    /// removing another file just shifts indices (the current file stays current). Cached
    /// assets are remapped by path; the removed file's GPU image is dropped.
    RemoveFile(PathBuf),
    /// Reorder the current gallery to match the file browser's displayed image order
    /// (sort column / direction changes, hidden filter). Paths not in the viewer list are
    /// ignored; viewer entries missing from `order` keep their relative order at the end.
    /// The current file, view transform and cached images are preserved by path.
    ReorderFiles(Vec<PathBuf>),
    /// Notification that files may have changed on disk after a delete/cut: clears failed
    /// load marks (so failed files are retried), clears the current error and reloads the
    /// current image when it has no asset. Use [`Self::Refresh`] to rescan the folder.
    FilesChanged,
    /// Zoom by ×1.1 (clamped to [`ZOOM_FACTOR_MIN`, max zoom for the current mode]).
    ZoomIn,
    /// Zoom about a screen point given in **physical pixels** (top-left of the canvas):
    /// multiplies the zoom factor by `factor` and adjusts the pan so the image point under
    /// `pointer` stays under the pointer (upstream `zoom_at_mouse`). Clamped like ZoomIn.
    ZoomAt { factor: f32, pointer: [f32; 2] },
    /// Zoom by ÷1.1.
    ZoomOut,
    /// Multiply the zoom factor by `factor` (> 0, finite); clamped like [`Self::ZoomIn`].
    ZoomBy(f32),
    /// Reset zoom factor to 1.0 and pan to zero (keeps the scale mode).
    ResetZoom,
    /// Toggle FitToWindow ↔ OriginalSize; resets zoom and pan (upstream `ToggleScaleMode`).
    ToggleScaleMode,
    /// Switch the scale mode; resets zoom and pan.
    SetScaleMode(ScaleMode),
    /// Add to the pan offset (logical points, +x right, +y down).
    PanBy([f32; 2]),
    /// Set the pan offset (logical points).
    PanTo([f32; 2]),
    /// Rotate 90° clockwise/counter-clockwise, tracking the pan (upstream
    /// `apply_rotation_with_tracking`).
    RotateCw,
    RotateCcw,
    /// HDR exposure +0.5 EV / -0.5 EV (SDR tone-mapped output, clamped to [-8, +8] EV).
    ExposureUp,
    ExposureDown,
    /// Transition style + duration (clamped to 50..=2000 ms). Applies to later navigations.
    SetTransition { style: TransitionStyle, ms: u32 },
    /// Slideshow (upstream "auto switch"): enable, interval, loop, random order.
    SetSlideshow(SetSlideshow),
    /// Enable/disable neighbour preloading (current image always loads).
    SetPreload(bool),
    /// RAW quality toggle (re-decodes with a new profile; current view is kept).
    SetRawHighQuality(bool),
    SetRawDemosaicMode(RawDemosaicMode),
    SetPsdHiddenLayerStrategy(PsdHiddenLayerStrategy),
    /// SDR gain-map presentation (re-decodes with a new profile; gain-map GPU compose is TODO).
    SetHdrGainMapSdrDisplay(HdrGainMapSdrDisplayMode),
    /// Apply a whole settings document while running (settings panel edits, config reload).
    ///
    /// Only the fields the controller uses are acted on; everything else is stored so
    /// `ViewerCore::settings()` stays a complete copy. Core-owned fields (`scale_mode`,
    /// slideshow flags, exposure) keep the controller's live values unless the document
    /// actually changed them through this command:
    /// * decode-profile fields (`raw_high_quality`, `raw_demosaic_mode`,
    ///   `psd_hidden_layer_strategy`, `hdr_gain_map_sdr_display`): invalidate the profile and
    ///   reload the current image + neighbours;
    /// * `paired_raw_jpeg_handling` / `paired_psd_jpeg_handling`: rescan the open folder
    ///   (`Refresh`-style, keeping the current file when it survives the new pairing rule);
    /// * `preload`, `transition_style` / `transition_ms`: applied immediately (duration
    ///   clamped to 50..=2000 ms);
    /// * `hdr_sdr_white_nits` / `hdr_max_display_nits` / `hdr_exposure_ev_sdr`: re-send
    ///   `SetToneMap` and update the loader's HDR tone-map settings (the renderer's HDR plane
    ///   follows at once; SDR fallbacks are decoded with the loader's settings from then on).
    UpdateSettings(Box<Settings>),
    /// GPU view size changed (physical pixels + pixels-per-point). Recomputes zoom% and
    /// visible tiles; no `SetScene` is needed because the renderer uses its own frame size.
    Resize(CanvasMetrics),
    /// Advance animation playback if the current frame's deadline has passed
    /// (schedule with [`crate::ViewerCore::next_animation_deadline`]).
    AnimationTick,
    /// Run the slideshow if due (schedule with [`crate::ViewerCore::next_slideshow_deadline`]).
    SlideshowTick,
    /// Transition fallback tick if no `transition_end` event arrived
    /// (schedule with [`crate::ViewerCore::next_transition_deadline`]).
    TransitionTick,
    /// Abandon deferred work: queued tile requests, pending (not yet started) transition,
    /// in-flight neighbour loads and queued preload scan batches are cancelled/dropped;
    /// the current image load is kept. A running GPU transition finishes normally.
    CancelPending,
    /// Renderer event forwarded from the GPU view's `on_native_event`:
    /// `transition_end`, `transition_start`, `renderer_ready`, `image_uploaded`,
    /// `tile_uploaded`, `upload_rejected`, `frame_stats`.
    RendererEvent {
        name: String,
        data: serde_json::Value,
    },
}
