//! GPU renderer for the image canvas.
//!
//! `CanvasRenderer` is a `nsh_gpu::GpuRenderer`: NSH runs it on the window
//! surface's render thread and composites the frames it draws into
//! [`GpuFrame::target`] under the GPU view's children. The engine thread
//! (and worker threads) never touch wgpu; they push [`RenderCmd`]s through
//! [`CanvasBridge`] and wake the renderer with its [`GpuWaker`].
//!
//! Skeleton milestone: the renderer only drains commands and clears the
//! target. Textured quads, tone-mapping, tiling and transitions are ported
//! from the upstream `src/hdr/renderer` + `src/app/rendering` next.

use std::sync::Arc;

use nsh_gpu::{GpuContext, GpuFrame, GpuRenderer, GpuWaker, wgpu};
use parking_lot::Mutex;

/// Shared handle between the app (engine thread, worker threads) and the
/// canvas renderer (render thread).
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
    pending: Vec<RenderCmd>,
    /// Something changed since the last frame was requested.
    dirty: bool,
}

/// A command from the engine thread to the render thread.
#[derive(Debug, Clone)]
pub enum RenderCmd {
    /// Canvas clear colour (sRGB-encoded components, as drawn into the target).
    SetBackground([f32; 4]),
    /// Request a new frame even when nothing else changed (e.g. an animation
    /// step or fresh pixels uploaded by the renderer itself).
    Redraw,
}

impl CanvasBridge {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue a command and wake the renderer. Safe to call from any thread.
    pub fn push(&self, cmd: RenderCmd) {
        let waker = {
            let mut state = self.inner.state.lock();
            state.pending.push(cmd);
            state.dirty = true;
            state.waker.clone()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// Wake the renderer without a command (a frame will be rendered).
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

    /// Called from `GpuRenderer::prepare` with the current device's waker.
    fn set_waker(&self, waker: GpuWaker) {
        let pending = {
            let mut state = self.inner.state.lock();
            state.waker = Some(waker.clone());
            state.dirty
        };
        if pending {
            waker.wake();
        }
    }

    fn take_pending(&self) -> Vec<RenderCmd> {
        let mut state = self.inner.state.lock();
        state.dirty = false;
        std::mem::take(&mut state.pending)
    }
}

/// The image canvas renderer (one per GPU view; rebuilt whenever NSH opens a
/// new device, so every GPU resource is created in `prepare`).
pub struct CanvasRenderer {
    bridge: CanvasBridge,
    background: [f32; 4],
}

impl CanvasRenderer {
    pub fn new(bridge: CanvasBridge) -> Self {
        Self {
            bridge,
            background: [0.09, 0.09, 0.11, 1.0],
        }
    }
}

impl GpuRenderer for CanvasRenderer {
    fn prepare(&mut self, cx: &GpuContext<'_>) {
        let _ = (cx.device(), cx.queue());
        self.bridge.set_waker(cx.waker());
    }

    fn render(&mut self, frame: &mut GpuFrame<'_>) {
        for cmd in self.bridge.take_pending() {
            match cmd {
                RenderCmd::SetBackground(color) => self.background = color,
                RenderCmd::Redraw => {}
            }
        }
        let [r, g, b, a] = self.background;
        // `frame.target()` borrows `frame`; clone the view handle first so the
        // encoder can be borrowed mutably below (TextureView is a cheap handle).
        let target = frame.target().clone();
        let _pass = frame.encoder().begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("siv-canvas-clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: r as f64,
                        g: g as f64,
                        b: b as f64,
                        a: a as f64,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
}
