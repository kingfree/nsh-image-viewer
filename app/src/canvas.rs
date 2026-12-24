// SPDX-License-Identifier: GPL-3.0-only
//! The one place the app touches `siv-render`.
//!
//! The app owns one `CanvasBridge` per GPU view; the `ViewerCore` pushes
//! `RenderCmd`s into it (via `ViewerConfig::with_bridge`) and the GPU view's
//! renderer factory receives clones of the same bridge. Keeping the
//! construction here means the rest of the app never names `siv_render`
//! directly.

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
