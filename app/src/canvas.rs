// SPDX-License-Identifier: GPL-3.0-only
//! The one place the app touches `siv-render`.
//!
//! The render role owns `CanvasBridge` / `CanvasRenderer` / `RenderCmd`;
//! the app only builds the renderer for the GPU view and nudges it. When
//! `RenderCmd` grows (upload planes, set scene, ...), route those pushes
//! through `push_cmd` here so the rest of the app does not depend on its
//! shape.

use siv_render::CanvasRenderer;

/// Re-exported so the rest of the app never names `siv_render` directly.
pub use siv_render::CanvasBridge;

/// A fresh bridge for the canvas. The app keeps a clone; the GPU view's
/// renderer factory gets clones too.
pub fn new_bridge() -> CanvasBridge {
    CanvasBridge::new()
}

/// Makes the renderer for one GPU view mount.
pub fn make_renderer(bridge: CanvasBridge) -> CanvasRenderer {
    CanvasRenderer::new(bridge)
}

/// Wakes the renderer so it draws a fresh frame (after state the renderer
/// reads changed). Commands are queued here once `RenderCmd` is final:
/// TODO(render): `bridge.push(RenderCmd::…)`.
pub fn wake(bridge: &CanvasBridge) {
    bridge.wake();
}
