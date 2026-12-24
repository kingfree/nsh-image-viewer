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
    /// Drop a GPU image and cancel any queued upload for it.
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