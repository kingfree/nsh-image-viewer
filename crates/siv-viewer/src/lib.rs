// SPDX-License-Identifier: GPL-3.0-only
//! siv-viewer: headless viewer controller (`ViewerCore`) ported from upstream's non-UI
//! app logic (`src/app/**` of SimpleImageViewer). No egui / NSH dependencies.
//!
//! The controller runs on the engine thread. It owns the file list, navigation, loader
//! result gating, image install → GPU upload through a [`RenderSink`] (real:
//! [`siv_render::CanvasBridge`]), preload / cache budgets, HDR tone-map state, animation
//! playback, slideshow, view transform and the transition state machine. Decoding and
//! directory scans stay on the worker pools of [`siv_core::loader::ImageLoader`] and
//! [`siv_core::scanner`]; GPU uploads happen on NSH's render thread when it drains the
//! queued [`siv_render::RenderCmd`]s.
//!
//! Contract: `docs/CONTRACT-viewer.md` in this crate.

mod animation;
mod command;
mod core;
mod gate;
mod geometry;
mod hdr;
mod jobs;
mod preload;
mod sink;
mod slideshow;
mod snapshot;
mod tiles;
mod transition;

pub use animation::{
    AnimationState, DEFAULT_FRAME_DELAY_MS, MIN_FRAME_DELAY_MS, clamp_frame_delay,
};
pub use command::ViewerCommand;
pub use core::{
    ViewerConfig, ViewerCore, noop_wake, premultiply_rgba8_srgb,
    tone_map_settings_from_settings,
};
pub use gate::{
    GateDecision, ResultGateContext, gate_load_result, gate_preview_result, gate_tile_result,
    preview_stage_should_upgrade, render_shape_matches_install,
};
pub use geometry::{
    CanvasMetrics, ViewState, ZOOM_FACTOR_MAX, ZOOM_FACTOR_MIN, ZOOM_STEP, core_scale_mode,
    render_scale_mode,
};
pub use hdr::{
    EXPOSURE_MAX_EV, EXPOSURE_MIN_EV, EXPOSURE_STEP_EV, HdrInfo, HdrOutputMode, HdrPlane,
    HdrSummary, ToneMapState, build_hdr_plane, color_space_label, hdr_summary_from_metadata,
    is_sdr_grade_for_display, transfer_label,
};
pub use jobs::{
    DeferredHdrJob, build_gain_map_job, build_raw_demosaic_job, deferred_hdr_job,
};
pub use preload::{
    CACHE_SLOTS, PREFETCH_WINDOW_DISTANCE, PrefetchCacheRetention, PrefetchEvictReason,
    PrefetchRetainReason, PreloadBudgetDecision, PreloadBudgets, decide_preload_for_budget,
    estimate_preload_decode_bytes, prefetch_cache_retention, prefetch_circular_distance,
    prefetch_window_contains, prefetch_window_index_cap, prefetch_window_index_set,
    prefetch_window_neighbors_in_direction,
};
pub use sink::{RecordingSink, RenderSink, bridge_sink};
pub use slideshow::{
    AutoSwitchStep, SetSlideshow, SlideshowState, auto_switch_step, shuffle_order,
};
pub use snapshot::{
    AnimationInfo, AssetQuality, ImageMode, LoadingInfo, LoadingStage, PixelDepth, PsdBlendPath,
    PsdInfo, RawDemosaicPath, RawInfo, RawRenderKind, SlideshowInfo, ViewerSnapshot,
};
pub use tiles::{TilePixelSource, TileState, visible_tiles};
pub use transition::{
    TRANSITION_GRACE, TRANSITION_MS_MAX, TRANSITION_MS_MIN, TransitionInfo, TransitionPhase,
    TransitionState, clamp_transition_ms, core_transition_style, navigation_is_forward,
    render_transition_style,
};

/// Re-export of the renderer's plain-data types the app needs alongside the controller.
pub use siv_render::{
    CanvasBridge, GainMapComposeJob, GpuJob, GpuJobKind, HdrColorSpace, HdrImageUpload,
    HdrReference, HdrTransfer, ImageId, ImageUpload, PsdBlendLayer, PsdLayerBlendJob,
    RawDemosaicJob, RenderCmd, ScaleMode, Scene, TileUpload, ToneMapSettings, TransitionStart,
    TransitionStyle,
};
/// Pixel-inspector types re-exported from `siv-extras`.
pub use siv_extras::pixel::{Pixel, PixelSource, RgbaImageSource, SharedPixelSource};
/// Re-export of the core settings enums accepted by [`ViewerCommand`].
pub use siv_core::settings::{
    HdrGainMapSdrDisplayMode, PsdHiddenLayerStrategy, RawDemosaicMode, Settings,
};
