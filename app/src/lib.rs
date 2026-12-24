//! nsh-image-viewer: the app's Rust UI (NSH Rust mode).
//!
//! Skeleton milestone: a window whose content is a GPU view filled by
//! `siv_render::CanvasRenderer`, with a thin status line under it. The real
//! viewer (file list, loader, settings, dialogs) grows from here.

use nsh_base::theme;
use nsh_core::element::desktop::window as app_window;
use nsh_core::prelude::*;
use nsh_gpu::GpuViewExt;
use siv_render::{CanvasBridge, CanvasRenderer};

/// The app's UI set (`nsh.json` `"rust"`): what a TSX entry may import.
#[native_module("nsh-image-viewer/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

/// The application's root component: the main window's content.
#[component]
pub fn App() -> impl IntoElement {
    let bridge = CanvasBridge::new();
    let canvas_bridge = bridge.clone();

    let content = move || {
        let renderer_bridge = canvas_bridge.clone();
        view()
            .flex_1()
            .size_full()
            .flex_col()
            .bg(move || theme().background)
            .text_color(move || theme().foreground)
            .child(
                gpu_view()
                    .flex_1()
                    .renderer(move || CanvasRenderer::new(renderer_bridge.clone())),
            )
            .child(
                view()
                    .h(px(24.0))
                    .px(px(10.0))
                    .items_center()
                    .bg(move || theme().muted)
                    .child(
                        text("nsh-image-viewer")
                            .text_size(px(12.0))
                            .text_color(move || theme().muted_foreground),
                    ),
            )
    };

    app_window().id("main").content(content)
}
