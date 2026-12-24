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
    /// Replace the tone-map settings (exposure EV, white/peak nits) used for
    /// every HDR plane. Re-renders HDR scenes without re-uploading pixels.
    SetToneMap(ToneMapSettings),
    /// Drop a GPU image (its full texture and its tiles) and cancel any
    /// queued uploads for it.
    DropImage(ImageId),
    /// Drop every GPU image and cancel every queued upload.
    ClearImages,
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
}

impl CanvasBridge {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue a command and wake the renderer. Safe to call from any thread.
    pub fn push(&self, cmd: RenderCmd) {
        let waker = {
            let mut state = self.inner.state.lock();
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

    /// Queue [`RenderCmd::SetToneMap`].
    pub fn set_tone_map(&self, settings: ToneMapSettings) {
        self.push(RenderCmd::SetToneMap(settings));
    }

    /// Queue [`RenderCmd::DropImage`].
    pub fn drop_image(&self, id: ImageId) {
        self.push(RenderCmd::DropImage(id));
    }

    /// Queue [`RenderCmd::ClearImages`].
    pub fn clear_images(&self) {
        self.push(RenderCmd::ClearImages);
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
    fn bridge_is_send_sync_and_cloneable() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<CanvasBridge>();
        let a = CanvasBridge::new();
        let b = a.clone();
        a.set_background([1.0, 0.0, 0.0, 1.0]);
        assert_eq!(b.take_pending().len(), 1);
    }
}