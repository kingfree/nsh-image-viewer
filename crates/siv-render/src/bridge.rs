// SPDX-License-Identifier: GPL-3.0-only
//! Engine → render-thread contract: [`CanvasBridge`], [`RenderCmd`] and the plain-data scene/upload types.
//!
//! Nothing in this module touches wgpu or NSH: the engine thread (and worker
//! threads) build these values, push them through [`CanvasBridge::push`], and
//! the render thread consumes them in `CanvasRenderer::render`. See
//! `docs/CONTRACT-render.md` for the full contract and the events the
//! renderer emits back.

use std::collections::VecDeque;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use nsh_gpu::GpuWaker;
use parking_lot::Mutex;

/// Identifies an uploaded image on the canvas. The engine allocates ids and
/// must keep them unique while the image can still be drawn or uploaded.
pub type ImageId = u64;

/// How the image is fitted into the canvas (upstream `ScaleMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScaleMode {
    /// Scale to fit the canvas, centred, times `Scene::zoom` (1.0 = fit).
    #[default]
    FitToWindow,
    /// `Scene::zoom` is the number of **physical** screen pixels per image
    /// pixel (1.0 = 1:1, upstream "Original Size"); the canvas stays centred
    /// plus `Scene::pan` regardless of the window's scale factor.
    OriginalSize,
}

/// Texture sampling for the image quad. Upstream SDR textures are always
/// linear; nearest is offered for pixel inspection / pixel art.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FilterMode {
    /// Bilinear (with sRGB decode → linear filter → sRGB encode).
    #[default]
    Linear,
    /// Nearest-neighbour.
    Nearest,
}

/// The static scene drawn on every frame (until the next `SetScene`).
///
/// Geometry is expressed in logical points relative to the canvas (the GPU
/// view's box); the renderer multiplies by `GpuFrame::scale()` and maps the
/// result onto the view's physical pixels. Build one with [`Scene::new`] and
/// the `with_*` helpers so new fields do not break callers.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    /// Image to draw, or `None` to show only the background.
    pub image: Option<ImageId>,
    /// Fit-to-window vs original size.
    pub scale_mode: ScaleMode,
    /// Zoom factor: multiplier on the fit scale (`ScaleMode::FitToWindow`)
    /// or physical pixels per image pixel (`ScaleMode::OriginalSize`).
    pub zoom: f32,
    /// Pan offset from the canvas centre, in logical points (x right, y down).
    pub pan: [f32; 2],
    /// Clockwise quarter turns, 0..=3 (`rotation % 4`).
    pub rotation: u8,
    /// Texture sampling for the quad.
    pub filter: FilterMode,
    /// Full source size in image pixels when it differs from the uploaded
    /// texture (tiled images, or a downscaled preview texture shown at the
    /// original resolution). `None` = the full texture's own dimensions.
    /// Required for tiled images that have no full texture.
    pub source_size: Option<[u32; 2]>,
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            image: None,
            scale_mode: ScaleMode::FitToWindow,
            zoom: 1.0,
            pan: [0.0, 0.0],
            rotation: 0,
            filter: FilterMode::Linear,
            source_size: None,
        }
    }
}

impl Scene {
    /// A fit-to-window scene showing `image`, zoom 1, no pan, no rotation.
    pub fn new(image: Option<ImageId>) -> Self {
        Self {
            image,
            ..Self::default()
        }
    }

    pub fn with_scale_mode(mut self, scale_mode: ScaleMode) -> Self {
        self.scale_mode = scale_mode;
        self
    }

    pub fn with_zoom(mut self, zoom: f32) -> Self {
        self.zoom = zoom;
        self
    }

    pub fn with_pan(mut self, pan: [f32; 2]) -> Self {
        self.pan = pan;
        self
    }

    pub fn with_rotation(mut self, rotation: u8) -> Self {
        self.rotation = rotation;
        self
    }

    pub fn with_filter(mut self, filter: FilterMode) -> Self {
        self.filter = filter;
        self
    }

    /// Full source size in image pixels (tiled images / previews at original
    /// resolution); `None` uses the full texture's dimensions.
    pub fn with_source_size(mut self, width: u32, height: u32) -> Self {
        self.source_size = Some([width, height]);
        self
    }
}

/// An SDR image upload: RGBA8, **sRGB-encoded, premultiplied alpha** — the
/// same bytes as egui's `Color32` / `ColorImage::from_rgba_unmultiplied`
/// produce. `pixels.len()` must be `width * height * 4`.
#[derive(Clone)]
pub struct ImageUpload {
    /// Image key ([`ImageId`]).
    pub id: ImageId,
    /// Width in pixels; also the image's source width for layout.
    pub width: u32,
    /// Height in pixels; also the image's source height for layout.
    pub height: u32,
    /// RGBA8 premultiplied sRGB bytes, row-major, tightly packed.
    pub pixels: Arc<[u8]>,
}

impl fmt::Debug for ImageUpload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageUpload")
            .field("id", &self.id)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.pixels.len())
            .finish()
    }
}

impl ImageUpload {
    /// Upload from premultiplied sRGB RGBA8 bytes (`pixels.len()` should be
    /// `width * height * 4`; a mismatch is rejected by the renderer).
    pub fn new(id: ImageId, width: u32, height: u32, pixels: Arc<[u8]>) -> Self {
        Self {
            id,
            width,
            height,
            pixels,
        }
    }
}


/// HDR colour space, discriminants matching upstream `HdrColorSpace` and the
/// shader's `INPUT_COLOR_SPACE_*` constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u32)]
pub enum HdrColorSpace {
    #[default]
    LinearSrgb = 0,
    LinearScRgb = 1,
    Rec2020Linear = 2,
    Aces2065_1 = 3,
    Xyz = 4,
    Unknown = 5,
    DisplayP3Linear = 6,
}

/// HDR transfer function, discriminants matching upstream
/// `HdrTransferFunction` and the shader's `INPUT_TRANSFER_*` constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u32)]
pub enum HdrTransfer {
    #[default]
    Linear = 0,
    Srgb = 1,
    Pq = 2,
    Hlg = 3,
    Gamma = 4,
    Unknown = 5,
    Bt709 = 6,
}

/// HDR reference white, matching upstream `HdrReference`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u32)]
pub enum HdrReference {
    #[default]
    SceneLinear = 0,
    DisplayReferred = 1,
    SdrGainMapBase = 2,
    Unknown = 3,
}

/// Upstream `DEFAULT_SDR_WHITE_NITS`.
pub const DEFAULT_SDR_WHITE_NITS: f32 = 203.0;
/// Upstream `DEFAULT_MAX_DISPLAY_NITS`.
pub const DEFAULT_MAX_DISPLAY_NITS: f32 = 1000.0;

/// HDR tone-map settings (upstream `HdrToneMapSettings`). Applied to every
/// HDR plane when drawn into the SDR target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToneMapSettings {
    /// Exposure compensation in stops (EV).
    pub exposure_ev: f32,
    /// SDR white level in nits.
    pub sdr_white_nits: f32,
    /// Peak display luminance the SDR tone map compresses toward, in nits.
    pub max_display_nits: f32,
}

impl Default for ToneMapSettings {
    fn default() -> Self {
        Self {
            exposure_ev: 0.0,
            sdr_white_nits: DEFAULT_SDR_WHITE_NITS,
            max_display_nits: DEFAULT_MAX_DISPLAY_NITS,
        }
    }
}

/// A linear HDR float plane upload: RGBA32F (`width * height * 4` floats,
/// row-major), in the given colour space / transfer / reference. The renderer
/// tone-maps it to the SDR 8-bit sRGB target with the current
/// [`ToneMapSettings`] (upstream `HdrOutputMode::SdrToneMap` path). Uploading
/// an HDR plane for an id that also has an SDR texture makes the HDR plane
/// take precedence; the SDR texture stays as a fallback.
#[derive(Clone)]
pub struct HdrImageUpload {
    /// Image key ([`ImageId`]).
    pub id: ImageId,
    pub width: u32,
    pub height: u32,
    /// RGBA32F linear-light pixels (`width * height * 4` floats).
    pub pixels: Arc<[f32]>,
    /// Primaries / colour space of `pixels`.
    pub color_space: HdrColorSpace,
    /// Transfer function of `pixels`.
    pub transfer: HdrTransfer,
    /// Scene-linear or display-referred content.
    pub reference: HdrReference,
    /// SDR-grade content: clamp RGB to [0,1] before the EOTF (upstream
    /// `sdr_grade_clamp`; set when mastering peak ≤ 255 nits, non-PQ/HLG).
    pub sdr_grade_clamp: bool,
}

impl fmt::Debug for HdrImageUpload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HdrImageUpload")
            .field("id", &self.id)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("floats", &self.pixels.len())
            .field("color_space", &self.color_space)
            .field("transfer", &self.transfer)
            .field("reference", &self.reference)
            .field("sdr_grade_clamp", &self.sdr_grade_clamp)
            .finish()
    }
}

impl HdrImageUpload {
    /// Scene-linear sRGB primaries, linear transfer (the common float-plane
    /// case): `HdrImageUpload::new(id, w, h, pixels)`.
    pub fn new(id: ImageId, width: u32, height: u32, pixels: Arc<[f32]>) -> Self {
        Self {
            id,
            width,
            height,
            pixels,
            color_space: HdrColorSpace::LinearSrgb,
            transfer: HdrTransfer::Linear,
            reference: HdrReference::SceneLinear,
            sdr_grade_clamp: false,
        }
    }

    pub fn with_color_space(mut self, color_space: HdrColorSpace) -> Self {
        self.color_space = color_space;
        self
    }

    pub fn with_transfer(mut self, transfer: HdrTransfer) -> Self {
        self.transfer = transfer;
        self
    }

    pub fn with_reference(mut self, reference: HdrReference) -> Self {
        self.reference = reference;
        self
    }

    pub fn with_sdr_grade_clamp(mut self, clamp: bool) -> Self {
        self.sdr_grade_clamp = clamp;
        self
    }
}

/// A tile upload for a tiled image (see [`Scene::source_size`]). Tiles share
/// the image's [`ImageId`]; `(col, row)` index a grid of `tile_size`-pixel
/// tiles starting at the image's top-left. Only tiles that intersect the
/// canvas are drawn, on top of any full texture uploaded for the same id
/// (useful as a low-resolution preview).
#[derive(Clone)]
pub struct TileUpload {
    /// Image key ([`ImageId`]).
    pub id: ImageId,
    /// Tile grid pitch in image pixels (e.g. 256, 512 or 1024).
    pub tile_size: u32,
    /// Column in the tile grid.
    pub col: u32,
    /// Row in the tile grid.
    pub row: u32,
    /// Pixel width of this tile (≤ `tile_size`; edge tiles are clipped).
    pub width: u32,
    /// Pixel height of this tile (≤ `tile_size`; edge tiles are clipped).
    pub height: u32,
    /// RGBA8 premultiplied sRGB bytes (`width * height * 4`).
    pub pixels: Arc<[u8]>,
}

impl fmt::Debug for TileUpload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TileUpload")
            .field("id", &self.id)
            .field("tile_size", &self.tile_size)
            .field("col", &self.col)
            .field("row", &self.row)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.pixels.len())
            .finish()
    }
}

impl TileUpload {
    /// Tile `(col, row)` of a `tile_size` grid from premultiplied sRGB RGBA8
    /// bytes; `pixels.len()` must be `width * height * 4`.
    pub fn new(
        id: ImageId,
        tile_size: u32,
        col: u32,
        row: u32,
        width: u32,
        height: u32,
        pixels: Arc<[u8]>,
    ) -> Self {
        Self {
            id,
            tile_size,
            col,
            row,
            width,
            height,
            pixels,
        }
    }
}



/// An HDR tile upload for a tiled HDR image (>64 MP, or any tiled float
/// source). Mirrors [`HdrImageUpload`] per tile and shares the SDR tile grid
/// geometry ([`TileUpload`]): `(col, row)` index a grid of `tile_size`-pixel
/// tiles from the image's top-left; `width`/`height` are the tile's pixel
/// size (≤ `tile_size`; edge tiles are clipped). `pixels` is RGBA32F linear
/// light (`width * height * 4` floats). Missing tiles leave the background
/// (or an SDR preview texture uploaded for the same id) visible underneath.
/// Set `Scene::with_source_size` to the full image extent for layout.
#[derive(Clone)]
pub struct HdrTileUpload {
    /// Image key ([`ImageId`]).
    pub id: ImageId,
    /// Tile grid pitch in image pixels (e.g. 256, 512 or 1024).
    pub tile_size: u32,
    /// Column in the tile grid.
    pub col: u32,
    /// Row in the tile grid.
    pub row: u32,
    /// Pixel width of this tile (≤ `tile_size`; edge tiles are clipped).
    pub width: u32,
    /// Pixel height of this tile (≤ `tile_size`; edge tiles are clipped).
    pub height: u32,
    /// RGBA32F linear-light pixels (`width * height * 4` floats).
    pub pixels: Arc<[f32]>,
    /// Primaries / colour space of `pixels`.
    pub color_space: HdrColorSpace,
    /// Transfer function of `pixels`.
    pub transfer: HdrTransfer,
    /// Scene-linear or display-referred content.
    pub reference: HdrReference,
    /// SDR-grade content: clamp RGB to [0,1] before the EOTF (upstream
    /// `sdr_grade_clamp`).
    pub sdr_grade_clamp: bool,
}

impl fmt::Debug for HdrTileUpload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HdrTileUpload")
            .field("id", &self.id)
            .field("tile_size", &self.tile_size)
            .field("col", &self.col)
            .field("row", &self.row)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("floats", &self.pixels.len())
            .field("color_space", &self.color_space)
            .field("transfer", &self.transfer)
            .field("reference", &self.reference)
            .field("sdr_grade_clamp", &self.sdr_grade_clamp)
            .finish()
    }
}

impl HdrTileUpload {
    /// Tile `(col, row)` of a `tile_size` grid from scene-linear sRGB RGBA32F
    /// pixels (`pixels.len()` must be `width * height * 4`).
    pub fn new(
        id: ImageId,
        tile_size: u32,
        col: u32,
        row: u32,
        width: u32,
        height: u32,
        pixels: Arc<[f32]>,
    ) -> Self {
        Self {
            id,
            tile_size,
            col,
            row,
            width,
            height,
            pixels,
            color_space: HdrColorSpace::LinearSrgb,
            transfer: HdrTransfer::Linear,
            reference: HdrReference::SceneLinear,
            sdr_grade_clamp: false,
        }
    }

    pub fn with_color_space(mut self, color_space: HdrColorSpace) -> Self {
        self.color_space = color_space;
        self
    }

    pub fn with_transfer(mut self, transfer: HdrTransfer) -> Self {
        self.transfer = transfer;
        self
    }

    pub fn with_reference(mut self, reference: HdrReference) -> Self {
        self.reference = reference;
        self
    }

    pub fn with_sdr_grade_clamp(mut self, clamp: bool) -> Self {
        self.sdr_grade_clamp = clamp;
        self
    }
}
/// Transition styles (upstream `TransitionStyle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransitionStyle {
    /// No animation (the switch is immediate; `transition_end` is still emitted).
    #[default]
    None,
    /// Cross-fade: incoming fades in over the outgoing image.
    Fade,
    /// Zoom & fade: incoming fades in while scaling 0.95 → 1, outgoing fades out scaling 1 → 1.05.
    ZoomFade,
    /// Slide: incoming slides in horizontally over the stable outgoing image.
    Slide,
    /// Push: incoming slides in from one side while pushing the outgoing image out the other.
    Push,
    /// Page flip: vertical wipe across the union of both destinations with a soft shadow.
    PageFlip,
    /// Ripple: incoming revealed by an expanding circle from the image centre, with rings.
    Ripple,
    /// Curtain: incoming opens from the centre while the outgoing halves slide apart.
    Curtain,
    /// Pick one of the other styles pseudo-randomly on the renderer (upstream `Random`).
    Random,
}

impl TransitionStyle {
    /// Styles `Random` chooses from (upstream `RANDOM_POOL`).
    pub const RANDOM_POOL: [TransitionStyle; 7] = [
        TransitionStyle::Fade,
        TransitionStyle::ZoomFade,
        TransitionStyle::Slide,
        TransitionStyle::Push,
        TransitionStyle::PageFlip,
        TransitionStyle::Ripple,
        TransitionStyle::Curtain,
    ];

    /// The style's index in the shader (`None`/`Random` are resolved first).
    pub(crate) fn shader_index(self) -> u32 {
        match self {
            TransitionStyle::Fade => 0,
            TransitionStyle::ZoomFade => 1,
            TransitionStyle::Slide => 2,
            TransitionStyle::Push => 3,
            TransitionStyle::PageFlip => 4,
            TransitionStyle::Ripple => 5,
            TransitionStyle::Curtain => 6,
            TransitionStyle::None | TransitionStyle::Random => 0,
        }
    }

    /// Lower-case name used in `transition_start` / `transition_end` events.
    pub fn name(self) -> &'static str {
        match self {
            TransitionStyle::None => "none",
            TransitionStyle::Fade => "fade",
            TransitionStyle::ZoomFade => "zoom_fade",
            TransitionStyle::Slide => "slide",
            TransitionStyle::Push => "push",
            TransitionStyle::PageFlip => "page_flip",
            TransitionStyle::Ripple => "ripple",
            TransitionStyle::Curtain => "curtain",
            TransitionStyle::Random => "random",
        }
    }
}

/// Start a transition between the outgoing image and the incoming one.
///
/// Both images use the current [`Scene`] transform (fit/original size, zoom,
/// pan, rotation) applied to their own dimensions. Transitions draw the
/// **SDR textures** of the two ids; an id that only has an HDR float plane
/// is treated as absent (upload an SDR fallback texture to animate HDR
/// images). Tiles are not animated: upload a full preview texture for the
/// outgoing image if it is tiled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionStart {
    /// Style to play. `Random` is resolved by the renderer when the command
    /// is processed; `None` completes immediately.
    pub style: TransitionStyle,
    /// Outgoing image (the one shown before), or `None` to come from the
    /// plain background. Must stay resident until `transition_end`.
    pub from: Option<ImageId>,
    /// Incoming image, or `None` for the current [`Scene::image`].
    pub to: Option<ImageId>,
    /// `true` = forward (next: slides in from the right, pushes left, page
    /// flips left-to-right); `false` = backward.
    pub forward: bool,
    /// Duration in milliseconds (0 completes on the next frame).
    pub duration_ms: u32,
}

impl TransitionStart {
    /// A forward transition of 300 ms from `from` to `to`.
    pub fn new(style: TransitionStyle, from: Option<ImageId>, to: Option<ImageId>) -> Self {
        Self {
            style,
            from,
            to,
            forward: true,
            duration_ms: 300,
        }
    }

    pub fn with_forward(mut self, forward: bool) -> Self {
        self.forward = forward;
        self
    }

    pub fn with_duration_ms(mut self, duration_ms: u32) -> Self {
        self.duration_ms = duration_ms;
        self
    }
}

/// Kind of a GPU compute job submitted with [`RenderCmd::SubmitJob`].
///
/// Named as `kind` in the `job_done` / `job_failed` events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuJobKind {
    /// RAW Bayer demosaic (PPG + LibRaw colour step) → linear HDR plane.
    RawDemosaic,
    /// PSD/PSB layer stack blend (separable + non-separable modes) → SDR image.
    PsdLayerBlend,
    /// ISO 21496-1 / Ultra HDR gain-map compose (SDR + gain map) → linear HDR plane.
    GainMapCompose,
}

impl GpuJobKind {
    /// Lower-case name used in `job_done` / `job_failed` events.
    pub fn name(self) -> &'static str {
        match self {
            GpuJobKind::RawDemosaic => "raw_demosaic",
            GpuJobKind::PsdLayerBlend => "psd_layer_blend",
            GpuJobKind::GainMapCompose => "gain_map_compose",
        }
    }
}

/// RAW demosaic job (upstream `src/hdr/raw_demosaic_gpu.rs`): Bayer CFA
/// samples → scene-linear RGBA32F HDR image under `output`.
///
/// `raw_pixels` are the CFA samples exactly as the upstream host prepared
/// them (`RawGpuSource::raw_pixels`: output of LibRaw `raw2image_ex` +
/// `scale_colors`, i.e. black level and CFA scale are already applied on the
/// host; `black_level` / `cfa_scale` are carried only to mirror the upstream
/// uniform layout and are normally `[0; 4]` / `[1; 4]`). The shader is a
/// faithful port of the upstream two-pass PPG compute shader (green plane,
/// then R/B interpolation + LibRaw `rgb_cam` + `scene_color_scale / 65535`).
#[derive(Clone, Debug)]
pub struct RawDemosaicJob {
    /// Output image id (registered as an HDR plane in the renderer's image table).
    pub output: ImageId,
    /// CFA / image width in pixels.
    pub width: u32,
    /// CFA / image height in pixels.
    pub height: u32,
    /// `width * height` u16 CFA samples, row-major.
    pub raw_pixels: Arc<[u16]>,
    /// Per-CFA black level (LibRaw `cblack`), for host CFA extraction parity.
    pub black_level: [f32; 4],
    /// LibRaw `scale_colors` multipliers (host CFA extraction parity).
    pub cfa_scale: [f32; 4],
    /// Bayer colour of each of the 4 CFA phases: 0 = R, 1 = G, 2 = B, 3 = G2.
    /// Standard RGGB is `[0, 1, 1, 2]`.
    pub bayer_pattern: [u32; 4],
    /// LibRaw `rgb_cam` output matrix (3x4 row-major; the 4th column is ignored).
    pub rgb_cam: [f32; 12],
    /// Per-channel scene colour scale (LibRaw output colour / PPG counts).
    /// The shader multiplies by `scene_color_scale / 65535`.
    pub scene_color_scale: [f32; 3],
}

impl RawDemosaicJob {
    /// Identity colour matrix / scale, black level 0, RGGB pattern.
    pub fn new(output: ImageId, width: u32, height: u32, raw_pixels: Arc<[u16]>) -> Self {
        Self {
            output,
            width,
            height,
            raw_pixels,
            black_level: [0.0; 4],
            cfa_scale: [1.0; 4],
            bayer_pattern: [0, 1, 1, 2],
            rgb_cam: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            scene_color_scale: [1.0, 1.0, 1.0],
        }
    }

    pub fn with_black_level(mut self, black_level: [f32; 4]) -> Self {
        self.black_level = black_level;
        self
    }

    pub fn with_cfa_scale(mut self, cfa_scale: [f32; 4]) -> Self {
        self.cfa_scale = cfa_scale;
        self
    }

    pub fn with_bayer_pattern(mut self, bayer_pattern: [u32; 4]) -> Self {
        self.bayer_pattern = bayer_pattern;
        self
    }

    pub fn with_rgb_cam(mut self, rgb_cam: [f32; 12]) -> Self {
        self.rgb_cam = rgb_cam;
        self
    }

    pub fn with_scene_color_scale(mut self, scene_color_scale: [f32; 3]) -> Self {
        self.scene_color_scale = scene_color_scale;
        self
    }
}

/// One decoded PSD/PSB layer for [`PsdLayerBlendJob`].
///
/// Pixels are **straight (non-premultiplied) RGBA8**, row-major, tightly
/// packed, exactly the bytes upstream decodes for a layer (layer opacity and
/// masks are already folded into the alpha channel by the decoder). `blend`
/// is the PSD 4-byte blend key (`"norm"`, `"mul "`, `"scrn"`, `"colr"`, …).
#[derive(Clone)]
pub struct PsdBlendLayer {
    /// Layer left edge in canvas pixels (may be negative).
    pub left: i32,
    /// Layer top edge in canvas pixels (may be negative).
    pub top: i32,
    /// Layer width in pixels (0 = empty layer, skipped).
    pub width: u32,
    /// Layer height in pixels (0 = empty layer, skipped).
    pub height: u32,
    /// PSD 4-byte blend key; separable, non-separable, `"pass"` / `"diss"`
    /// (both Normal, like the CPU path) and unknown keys (Normal) are accepted.
    pub blend: [u8; 4],
    /// Non-zero = clipping layer (clipped to the base layer below it, upstream
    /// `clipping` byte semantics).
    pub clipping: u8,
    /// Straight RGBA8 pixels (`width * height * 4` bytes).
    pub pixels: Arc<[u8]>,
}

impl fmt::Debug for PsdBlendLayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PsdBlendLayer")
            .field("left", &self.left)
            .field("top", &self.top)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("blend", &String::from_utf8_lossy(&self.blend))
            .field("clipping", &self.clipping)
            .field("bytes", &self.pixels.len())
            .finish()
    }
}

impl PsdBlendLayer {
    /// A normal-blend layer at `(left, top)` with straight RGBA8 pixels.
    pub fn new(
        left: i32,
        top: i32,
        width: u32,
        height: u32,
        blend: [u8; 4],
        pixels: Arc<[u8]>,
    ) -> Self {
        Self {
            left,
            top,
            width,
            height,
            blend,
            clipping: 0,
            pixels,
        }
    }

    /// Mark this layer as clipped to the base layer below it.
    pub fn with_clipping(mut self, clipping: bool) -> Self {
        self.clipping = u8::from(clipping);
        self
    }
}

/// PSD/PSB layer stack blend job (upstream `src/psb_layer_blend_gpu.rs`):
/// straight RGBA8 canvas + ordered layers (bottom to top) → blended straight
/// RGBA8 composited on the GPU, then premultiplied sRGB RGBA8 registered as an
/// SDR image under `output` (drawable like an `ImageUpload`).
#[derive(Clone, Debug)]
pub struct PsdLayerBlendJob {
    /// Output image id (registered as an SDR image in the renderer's image table).
    pub output: ImageId,
    /// Canvas width in pixels.
    pub width: u32,
    /// Canvas height in pixels.
    pub height: u32,
    /// Straight RGBA8 initial canvas (`width * height * 4` bytes). When `None`
    /// the canvas starts fully transparent.
    pub initial_canvas: Option<Arc<[u8]>>,
    /// Layers in upstream compositing order: bottommost first, topmost last.
    pub layers: Vec<PsdBlendLayer>,
}

impl PsdLayerBlendJob {
    /// Empty (transparent) canvas without layers; add layers with
    /// [`Self::with_layer`] / [`Self::with_layers`].
    pub fn new(output: ImageId, width: u32, height: u32) -> Self {
        Self {
            output,
            width,
            height,
            initial_canvas: None,
            layers: Vec::new(),
        }
    }

    /// Straight RGBA8 canvas to start from (e.g. the decoded flattened image).
    pub fn with_initial_canvas(mut self, pixels: Arc<[u8]>) -> Self {
        self.initial_canvas = Some(pixels);
        self
    }

    pub fn with_layer(mut self, layer: PsdBlendLayer) -> Self {
        self.layers.push(layer);
        self
    }

    pub fn with_layers(mut self, layers: impl IntoIterator<Item = PsdBlendLayer>) -> Self {
        self.layers.extend(layers);
        self
    }
}

/// ISO 21496-1 / Ultra HDR gain-map compose job (upstream
/// `src/hdr/jpeg_compose_gpu.rs`): SDR primary + gain map → scene-linear
/// RGBA32F HDR image under `output`.
///
/// Both inputs are RGBA8 as decoded (sRGB-encoded for `sdr_pixels`; raw
/// `[0, 1]` gain values for `gain_pixels`, e.g. a grayscale map replicated
/// into RGB). The gain map is bilinearly resampled to the primary size; the
/// HDR recovery follows the upstream WGSL: `boost =
/// 2^(min + (max - min) * gain^(1/gamma) * weight)`, `hdr = max((linear(SDR)
/// + offset_sdr) * boost - offset_hdr, 0)`.
#[derive(Clone, Debug)]
pub struct GainMapComposeJob {
    /// Output image id (registered as an HDR plane in the renderer's image table).
    pub output: ImageId,
    /// Primary / SDR image width (output width).
    pub width: u32,
    /// Primary / SDR image height (output height).
    pub height: u32,
    /// SDR primary, RGBA8 sRGB-encoded (`width * height * 4` bytes).
    pub sdr_pixels: Arc<[u8]>,
    /// Gain map width in pixels.
    pub gain_width: u32,
    /// Gain map height in pixels.
    pub gain_height: u32,
    /// Gain map, RGBA8 (`gain_width * gain_height * 4` bytes).
    pub gain_pixels: Arc<[u8]>,
    /// Per-channel ISO gain-map min value (log2 gain at gain 0).
    pub gain_map_min: [f32; 3],
    /// Per-channel ISO gain-map max value (log2 gain at gain 1).
    pub gain_map_max: [f32; 3],
    /// Per-channel gamma (≥ 1e-20).
    pub gamma: [f32; 3],
    /// Per-channel SDR offset (ISO `offset_sdr`).
    pub offset_sdr: [f32; 3],
    /// Per-channel HDR offset (ISO `offset_hdr`).
    pub offset_hdr: [f32; 3],
    /// ISO `hdr_capacity_min` (ratio to SDR white).
    pub hdr_capacity_min: f32,
    /// ISO `hdr_capacity_max` (ratio to SDR white).
    pub hdr_capacity_max: f32,
    /// Target display HDR capacity (upstream `target_hdr_capacity()` =
    /// `max(max_display_nits, sdr_white_nits) / sdr_white_nits`); the gain-map
    /// weight interpolates between min and max capacity.
    pub target_hdr_capacity: f32,
}

impl GainMapComposeJob {
    /// Neutral metadata (min = max = 0, gamma 1, zero offsets, capacity 1).
    pub fn new(
        output: ImageId,
        width: u32,
        height: u32,
        sdr_pixels: Arc<[u8]>,
        gain_width: u32,
        gain_height: u32,
        gain_pixels: Arc<[u8]>,
    ) -> Self {
        Self {
            output,
            width,
            height,
            sdr_pixels,
            gain_width,
            gain_height,
            gain_pixels,
            gain_map_min: [0.0; 3],
            gain_map_max: [0.0; 3],
            gamma: [1.0; 3],
            offset_sdr: [0.0; 3],
            offset_hdr: [0.0; 3],
            hdr_capacity_min: 1.0,
            hdr_capacity_max: 1.0,
            target_hdr_capacity: DEFAULT_MAX_DISPLAY_NITS / DEFAULT_SDR_WHITE_NITS,
        }
    }

    pub fn with_gain_map_min(mut self, gain_map_min: [f32; 3]) -> Self {
        self.gain_map_min = gain_map_min;
        self
    }

    pub fn with_gain_map_max(mut self, gain_map_max: [f32; 3]) -> Self {
        self.gain_map_max = gain_map_max;
        self
    }

    pub fn with_gamma(mut self, gamma: [f32; 3]) -> Self {
        self.gamma = gamma;
        self
    }

    pub fn with_offset_sdr(mut self, offset_sdr: [f32; 3]) -> Self {
        self.offset_sdr = offset_sdr;
        self
    }

    pub fn with_offset_hdr(mut self, offset_hdr: [f32; 3]) -> Self {
        self.offset_hdr = offset_hdr;
        self
    }

    pub fn with_hdr_capacity(mut self, min: f32, max: f32) -> Self {
        self.hdr_capacity_min = min;
        self.hdr_capacity_max = max;
        self
    }

    pub fn with_target_hdr_capacity(mut self, capacity: f32) -> Self {
        self.target_hdr_capacity = capacity;
        self
    }

    /// Upstream `gain_map_weight(metadata, target_hdr_capacity)`.
    pub fn gain_weight(&self) -> f32 {
        gain_map_weight(
            self.hdr_capacity_min,
            self.hdr_capacity_max,
            self.target_hdr_capacity,
        )
    }
}

/// Upstream `hdr::gain_map::gain_map_weight`: interpolate the gain-map weight
/// from the display's target HDR capacity between `hdr_capacity_min` and
/// `hdr_capacity_max` (log2 space, clamped to [-1, 1]; 0 when the capacities
/// coincide).
pub fn gain_map_weight(hdr_capacity_min: f32, hdr_capacity_max: f32, target_hdr_capacity: f32) -> f32 {
    let base_log2 = hdr_capacity_min.max(f32::MIN_POSITIVE).log2();
    let alt_log2 = hdr_capacity_max.max(f32::MIN_POSITIVE).log2();
    let denom = alt_log2 - base_log2;
    if denom.abs() <= 1e-5 {
        return 0.0;
    }
    let display_log2 = target_hdr_capacity.max(f32::MIN_POSITIVE).log2();
    let w = ((display_log2 - base_log2) / denom).clamp(0.0, 1.0);
    if alt_log2 < base_log2 { -w } else { w }
}

/// A GPU compute job submitted with [`RenderCmd::SubmitJob`].
///
/// Jobs run on the render thread at the start of `render()` in submission
/// order, before the frame is drawn. Each job writes its result into the
/// renderer's image table under its `output` id, so a following
/// `SetScene(Scene::new(Some(output)))` draws it like an uploaded image
/// (RAW demosaic and gain-map compose produce linear HDR planes; PSD layer
/// blend produces a premultiplied sRGB SDR image). Completion is reported with
/// `job_done { image, kind, width, height, hdr }`; invalid jobs are rejected
/// with `job_failed { image, kind, reason }`.
#[derive(Clone, Debug)]
pub enum GpuJob {
    RawDemosaic(RawDemosaicJob),
    PsdLayerBlend(PsdLayerBlendJob),
    GainMapCompose(GainMapComposeJob),
}

impl GpuJob {
    pub fn kind(&self) -> GpuJobKind {
        match self {
            GpuJob::RawDemosaic(_) => GpuJobKind::RawDemosaic,
            GpuJob::PsdLayerBlend(_) => GpuJobKind::PsdLayerBlend,
            GpuJob::GainMapCompose(_) => GpuJobKind::GainMapCompose,
        }
    }

    /// The output [`ImageId`] this job produces.
    pub fn output(&self) -> ImageId {
        match self {
            GpuJob::RawDemosaic(job) => job.output,
            GpuJob::PsdLayerBlend(job) => job.output,
            GpuJob::GainMapCompose(job) => job.output,
        }
    }
}

/// A command from the engine thread to the render thread.
///
/// Variants are processed in order inside `CanvasRenderer::render`. All of
/// them are cheap to construct and `Send`; pixel data travels as shared
/// `Arc<[u8]>` and is not copied into JSON.
#[derive(Debug, Clone)]
pub enum RenderCmd {
    /// Canvas clear colour: sRGB-encoded components in 0..=1 (written as-is
    /// into the 8-bit UNORM target, alpha premultiplied as usual).
    SetBackground([f32; 4]),
    /// Upload (or replace) an SDR image. If an image with the same id is
    /// already shown, it stays visible until the new upload finishes.
    UploadImage(ImageUpload),
    /// Upload or replace one tile of a tiled image (drawn on top of any full
    /// texture with the same id). Tiles with another `tile_size` for the same
    /// id are dropped when the first tile of a new grid arrives.
    UploadTile(TileUpload),
    /// Upload or replace an HDR float plane (tone-mapped to SDR when drawn).
    UploadHdrImage(HdrImageUpload),
    /// Upload or replace one tile of a tiled HDR image (tone-mapped to SDR
    /// when drawn). Tiles share the SDR tile grid geometry and LRU cache
    /// budget; a full SDR preview texture (`UploadImage` + `Scene::source_size`)
    /// with the same id is drawn underneath. The first tile of a new
    /// `tile_size` for an id drops older-grid tiles (SDR and HDR) of that id.
    UploadHdrTile(HdrTileUpload),
    /// Replace the tone-map settings (exposure EV, white/peak nits) used for
    /// every HDR plane. Re-renders HDR scenes without re-uploading pixels.
    SetToneMap(ToneMapSettings),
    /// Start a transition animation from the outgoing to the incoming image.
    /// While it runs, `CanvasRenderer::animating()` is `true` (NSH renders
    /// every display frame) and the static scene draw is replaced by the
    /// transition pass. A new `StartTransition` replaces a running one
    /// silently. Events: `transition_start` when accepted, `transition_end`
    /// when the final frame is drawn.
    StartTransition(TransitionStart),
    /// Drop a GPU image (its full texture and its tiles) and cancel any
    /// queued uploads for it.
    DropImage(ImageId),
    /// Drop every GPU image and cancel every queued upload.
    ClearImages,
    /// Submit a GPU compute job (RAW demosaic, PSD/PSB layer blend, gain-map
    /// compose). Jobs run at the start of `render()` in submission order before
    /// drawing, in bounded per-frame steps; the result is stored under the
    /// job's `output` id and reported with `job_done` / `job_failed`.
    SubmitJob(GpuJob),
    /// Set the per-frame upload byte budget (row-band limit for
    /// `UploadImage`/`UploadTile`/`UploadHdrImage`/`UploadHdrTile`, bytes per
    /// frame; clamped to at least 1). Default 16 MiB; see
    /// `siv_render::recommend_upload_budget` for a canvas-based tier choice
    /// (16/32/64 MiB).
    SetUploadBudget { bytes: usize },
    /// Set (or with `None` clear) the file where the on-disk wgpu pipeline
    /// cache is stored. Only used on devices with `Features::PIPELINE_CACHE`
    /// (e.g. Vulkan); reads/writes happen on helper threads and all I/O
    /// failures are ignored. Defaults to the `SIV_RENDER_PIPELINE_CACHE` env
    /// var when set at renderer creation.
    SetCachePath(Option<PathBuf>),
    /// Replace the static scene (image, fit/zoom/pan/rotation/filter).
    SetScene(Scene),
    /// Render one frame even though nothing else changed.
    Redraw,
}

/// Shared handle between the app (engine thread, worker threads) and the
/// canvas renderer (render thread).
///
/// Use **one bridge per GPU view**: every renderer made from a bridge drains
/// the same command queue. A remounted view (new renderer, same bridge) picks
/// up whatever is queued and emits `renderer_ready` so the engine can resend
/// its state.
#[derive(Clone, Default)]
pub struct CanvasBridge {
    inner: Arc<BridgeInner>,
}

#[derive(Default)]
struct BridgeInner {
    state: Mutex<BridgeState>,
}

#[derive(Default)]
struct BridgeState {
    /// Set by `GpuRenderer::prepare`; replaced when the device is recreated.
    waker: Option<GpuWaker>,
    /// Commands not yet consumed by `render`.
    pending: VecDeque<RenderCmd>,
    /// Something changed since the last frame was requested.
    dirty: bool,
    /// Last `SetUploadBudget` pushed through this bridge. New renderers made
    /// from the bridge (view remount, device rebuild) start with it instead of
    /// the 16 MiB default.
    upload_budget: Option<usize>,
    /// Last `SetCachePath` pushed through this bridge (same persistence):
    /// `None` = never set, `Some(None)` = explicitly cleared, `Some(Some(p))`.
    cache_path: Option<Option<PathBuf>>,
}

impl CanvasBridge {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue a command and wake the renderer. Safe to call from any thread.
    pub fn push(&self, cmd: RenderCmd) {
        let waker = {
            let mut state = self.inner.state.lock();
            // Renderer-wide settings survive the renderer itself (a remounted
            // view or a reopened device makes a new `CanvasRenderer` from
            // this bridge).
            match &cmd {
                RenderCmd::SetUploadBudget { bytes } => {
                    state.upload_budget = Some((*bytes).max(1));
                }
                RenderCmd::SetCachePath(path) => state.cache_path = Some(path.clone()),
                _ => {}
            }
            state.pending.push_back(cmd);
            state.dirty = true;
            state.waker.clone()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// Ask for a frame without a command. Safe to call from any thread.
    pub fn wake(&self) {
        let waker = {
            let mut state = self.inner.state.lock();
            state.dirty = true;
            state.waker.clone()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// Queue [`RenderCmd::SetBackground`].
    pub fn set_background(&self, rgba: [f32; 4]) {
        self.push(RenderCmd::SetBackground(rgba));
    }

    /// Queue [`RenderCmd::UploadImage`].
    pub fn upload_image(&self, upload: ImageUpload) {
        self.push(RenderCmd::UploadImage(upload));
    }

    /// Queue [`RenderCmd::UploadTile`].
    pub fn upload_tile(&self, tile: TileUpload) {
        self.push(RenderCmd::UploadTile(tile));
    }

    /// Queue [`RenderCmd::UploadHdrImage`].
    pub fn upload_hdr_image(&self, upload: HdrImageUpload) {
        self.push(RenderCmd::UploadHdrImage(upload));
    }

    /// Queue [`RenderCmd::UploadHdrTile`].
    pub fn upload_hdr_tile(&self, tile: HdrTileUpload) {
        self.push(RenderCmd::UploadHdrTile(tile));
    }

    /// Queue [`RenderCmd::SetUploadBudget`].
    pub fn set_upload_budget(&self, bytes: usize) {
        self.push(RenderCmd::SetUploadBudget { bytes });
    }

    /// Queue [`RenderCmd::SetCachePath`].
    pub fn set_cache_path(&self, path: Option<PathBuf>) {
        self.push(RenderCmd::SetCachePath(path));
    }

    /// Queue [`RenderCmd::SetToneMap`].
    pub fn set_tone_map(&self, settings: ToneMapSettings) {
        self.push(RenderCmd::SetToneMap(settings));
    }

    /// Queue [`RenderCmd::StartTransition`].
    pub fn start_transition(&self, transition: TransitionStart) {
        self.push(RenderCmd::StartTransition(transition));
    }

    /// Queue [`RenderCmd::DropImage`].
    pub fn drop_image(&self, id: ImageId) {
        self.push(RenderCmd::DropImage(id));
    }

    /// Queue [`RenderCmd::ClearImages`].
    pub fn clear_images(&self) {
        self.push(RenderCmd::ClearImages);
    }

    /// Queue [`RenderCmd::SubmitJob`].
    pub fn submit_job(&self, job: GpuJob) {
        self.push(RenderCmd::SubmitJob(job));
    }

    /// Queue [`RenderCmd::SetScene`].
    pub fn set_scene(&self, scene: Scene) {
        self.push(RenderCmd::SetScene(scene));
    }

    /// Queue [`RenderCmd::Redraw`].
    pub fn redraw(&self) {
        self.push(RenderCmd::Redraw);
    }

    /// Called from `GpuRenderer::prepare` with the current device's waker.
    pub(crate) fn set_waker(&self, waker: GpuWaker) {
        let pending = {
            let mut state = self.inner.state.lock();
            state.waker = Some(waker.clone());
            state.dirty
        };
        if pending {
            waker.wake();
        }
    }

    /// Last upload budget pushed through this bridge, if any.
    pub(crate) fn recorded_upload_budget(&self) -> Option<usize> {
        self.inner.state.lock().upload_budget
    }

    /// Last `SetCachePath` pushed through this bridge: `None` never set,
    /// `Some(None)` explicitly cleared, `Some(Some(path))` set.
    pub(crate) fn recorded_cache_path(&self) -> Option<Option<PathBuf>> {
        self.inner.state.lock().cache_path.clone()
    }

    pub(crate) fn take_pending(&self) -> Vec<RenderCmd> {
        let mut state = self.inner.state.lock();
        state.dirty = false;
        state.pending.drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_queue_in_order_without_a_waker() {
        let bridge = CanvasBridge::new();
        bridge.set_background([0.0, 0.0, 0.0, 1.0]);
        bridge.upload_image(ImageUpload::new(7, 2, 2, Arc::from(vec![0u8; 16])));
        bridge.set_scene(Scene::new(Some(7)).with_zoom(2.0).with_rotation(3));
        bridge.redraw();

        let drained = bridge.take_pending();
        assert_eq!(drained.len(), 4);
        assert!(matches!(drained[0], RenderCmd::SetBackground(_)));
        assert!(matches!(&drained[1], RenderCmd::UploadImage(u) if u.id == 7 && u.pixels.len() == 16));
        assert!(matches!(&drained[2], RenderCmd::SetScene(s) if s.image == Some(7) && s.zoom == 2.0 && s.rotation == 3));
        assert!(matches!(drained[3], RenderCmd::Redraw));
        // Draining resets the queue but keeps later pushes flowing.
        assert!(bridge.take_pending().is_empty());
        bridge.drop_image(7);
        assert!(matches!(bridge.take_pending().as_slice(), [RenderCmd::DropImage(7)]));
    }

    #[test]
    fn submit_job_queues_gpu_jobs_in_submission_order() {
        let bridge = CanvasBridge::new();
        let raw = GpuJob::RawDemosaic(RawDemosaicJob::new(10, 2, 2, Arc::from(vec![0u16; 4])));
        let psd = GpuJob::PsdLayerBlend(PsdLayerBlendJob::new(11, 2, 2));
        let gain = GpuJob::GainMapCompose(GainMapComposeJob::new(
            12,
            1,
            1,
            Arc::from(vec![0u8; 4]),
            1,
            1,
            Arc::from(vec![0u8; 4]),
        ));
        bridge.submit_job(raw);
        bridge.submit_job(psd);
        bridge.submit_job(gain);
        let drained = bridge.take_pending();
        assert_eq!(drained.len(), 3);
        match &drained[0] {
            RenderCmd::SubmitJob(job) => {
                assert_eq!(job.kind(), GpuJobKind::RawDemosaic);
                assert_eq!(job.output(), 10);
            }
            other => panic!("unexpected {:?}", other),
        }
        match &drained[1] {
            RenderCmd::SubmitJob(job) => {
                assert_eq!(job.kind(), GpuJobKind::PsdLayerBlend);
                assert_eq!(job.output(), 11);
            }
            other => panic!("unexpected {:?}", other),
        }
        match &drained[2] {
            RenderCmd::SubmitJob(job) => {
                assert_eq!(job.kind(), GpuJobKind::GainMapCompose);
                assert_eq!(job.output(), 12);
            }
            other => panic!("unexpected {:?}", other),
        }
        // Cloneable / Send / Sync payloads keep the bridge thread-safe.
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<GpuJob>();
    }

    #[test]
    fn gain_map_job_weight_follows_bridge_helper() {
        assert_eq!(gain_map_weight(1.0, 1.0, 4.926), 0.0);
        assert_eq!(gain_map_weight(1.0, 4.0, 2.0), 0.5);
        assert_eq!(gain_map_weight(1.0, 4.0, 128.0), 1.0);
        let job = GainMapComposeJob::new(
            1,
            1,
            1,
            Arc::from(vec![0u8; 4]),
            1,
            1,
            Arc::from(vec![0u8; 4]),
        )
        .with_hdr_capacity(1.0, 4.0)
        .with_target_hdr_capacity(2.0);
        assert_eq!(job.gain_weight(), 0.5);
    }

    #[test]
    fn scene_builders_keep_static_defaults() {
        let scene = Scene::new(Some(1));
        assert_eq!(scene.scale_mode, ScaleMode::FitToWindow);
        assert_eq!(scene.zoom, 1.0);
        assert_eq!(scene.pan, [0.0, 0.0]);
        assert_eq!(scene.rotation, 0);
        assert_eq!(scene.filter, FilterMode::Linear);
        let scene = scene
            .with_scale_mode(ScaleMode::OriginalSize)
            .with_pan([3.0, -4.0])
            .with_filter(FilterMode::Nearest);
        assert_eq!(scene.scale_mode, ScaleMode::OriginalSize);
        assert_eq!(scene.pan, [3.0, -4.0]);
        assert_eq!(scene.filter, FilterMode::Nearest);
        assert_eq!(scene.source_size, None);
        let tiled = scene.with_source_size(12000, 9000);
        assert_eq!(tiled.source_size, Some([12000, 9000]));
    }

    #[test]
    fn round3_commands_queue_with_tile_and_settings_payloads() {
        let bridge = CanvasBridge::new();
        let hdr_tile = HdrTileUpload::new(9, 256, 1, 2, 256, 128, Arc::from(vec![0f32; 256 * 128 * 4]))
            .with_color_space(HdrColorSpace::DisplayP3Linear)
            .with_transfer(HdrTransfer::Hlg)
            .with_reference(HdrReference::DisplayReferred)
            .with_sdr_grade_clamp(true);
        bridge.upload_hdr_tile(hdr_tile);
        bridge.set_upload_budget(32 << 20);
        bridge.set_cache_path(Some(PathBuf::from("C:/tmp/siv-cache.bin")));
        bridge.set_cache_path(None);

        let drained = bridge.take_pending();
        assert_eq!(drained.len(), 4);
        match &drained[0] {
            RenderCmd::UploadHdrTile(tile) => {
                assert_eq!((tile.id, tile.tile_size, tile.col, tile.row), (9, 256, 1, 2));
                assert_eq!((tile.width, tile.height), (256, 128));
                assert_eq!(tile.pixels.len(), 256 * 128 * 4);
                assert_eq!(tile.color_space, HdrColorSpace::DisplayP3Linear);
                assert_eq!(tile.transfer, HdrTransfer::Hlg);
                assert_eq!(tile.reference, HdrReference::DisplayReferred);
                assert!(tile.sdr_grade_clamp);
                assert!(format!("{tile:?}").contains("floats: 131072"));
            }
            other => panic!("unexpected {:?}", other),
        }
        assert!(matches!(drained[1], RenderCmd::SetUploadBudget { bytes } if bytes == 32 << 20));
        assert!(matches!(&drained[2], RenderCmd::SetCachePath(Some(p)) if p == &PathBuf::from("C:/tmp/siv-cache.bin")));
        assert!(matches!(drained[3], RenderCmd::SetCachePath(None)));
    }

    #[test]
    fn hdr_tile_builders_default_to_scene_linear_srgb() {
        let tile = HdrTileUpload::new(1, 512, 0, 0, 4, 4, Arc::from(vec![0f32; 64]));
        assert_eq!(tile.color_space, HdrColorSpace::LinearSrgb);
        assert_eq!(tile.transfer, HdrTransfer::Linear);
        assert_eq!(tile.reference, HdrReference::SceneLinear);
        assert!(!tile.sdr_grade_clamp);
    }

    #[test]
    fn renderer_settings_are_remembered_on_the_bridge() {
        let bridge = CanvasBridge::new();
        assert_eq!(bridge.recorded_upload_budget(), None);
        assert_eq!(bridge.recorded_cache_path(), None);
        bridge.set_upload_budget(0);
        assert_eq!(bridge.recorded_upload_budget(), Some(1));
        bridge.set_upload_budget(32 << 20);
        assert_eq!(bridge.recorded_upload_budget(), Some(32 << 20));
        bridge.set_cache_path(Some(PathBuf::from("C:/tmp/c.bin")));
        assert_eq!(
            bridge.recorded_cache_path(),
            Some(Some(PathBuf::from("C:/tmp/c.bin")))
        );
        bridge.set_cache_path(None);
        assert_eq!(bridge.recorded_cache_path(), Some(None));
        // Direct pushes are remembered too (same clamps as the command handler).
        bridge.push(RenderCmd::SetUploadBudget { bytes: 64 << 20 });
        assert_eq!(bridge.recorded_upload_budget(), Some(64 << 20));
        // A clone shares the same remembered settings.
        let other = bridge.clone();
        other.push(RenderCmd::SetUploadBudget { bytes: 5 });
        assert_eq!(bridge.recorded_upload_budget(), Some(5));
    }

    #[test]
    fn bridge_is_send_sync_and_cloneable() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<CanvasBridge>();
        let a = CanvasBridge::new();
        let b = a.clone();
        a.set_background([1.0, 0.0, 0.0, 1.0]);
        assert_eq!(b.take_pending().len(), 1);
    }
}