// SPDX-License-Identifier: GPL-3.0-only
//! The shell's views: the GPU canvas with the siv-ui OSD layer over it and
//! the siv-ui status bar. The settings panel (`settings_ui`) and modal
//! dialogs (`dialogs`) are mounted from the root view.

use nsh_core::prelude::*;
use nsh_gpu::GpuViewExt;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;
use siv_viewer::LoadingStage;

use crate::osd::OsdLines;
use crate::state::AppState;

/// The area between the window frame and the status bar: the toggleable directory
/// tree sidebar on the left and, beside it, the GPU canvas with the pixel-inspector
/// overlay and the OSD layer drawn over its frame as its children.
pub fn canvas_area(state: &AppState) -> impl IntoElement + 'static {
    let bridge = state.bridge.clone();
    let s_sidebar = state.clone();
    let s_overlay = state.clone();
    let s_osd = state.clone();
    let s_wheel = state.clone();
    let s_down = state.clone();
    let s_up = state.clone();
    let s_move = state.clone();
    let s_click = state.clone();
    let s_menu = state.clone();
    let s_layout = state.clone();
    let s_event = state.clone();
    let s_hud = state.clone();

    view()
        .flex_1()
        .w_full()
        .relative()
        .overflow_hidden()
        .flex_row()
        .child(when(
            move || s_sidebar.tree_open.get(),
            move || {
                let s = s_sidebar.clone();
                crate::tree_ui::embedded_sidebar(s)
            },
        ))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .relative()
                .overflow_hidden()
                .flex_col()
                .child(
                    gpu_view()
                        .flex_1()
                        .w_full()
                        .relative()
                        .focusable(true)
                        .renderer(move || crate::canvas::make_renderer(bridge.clone()))
                        .on_wheel(move |e: &WheelEvent| s_wheel.on_wheel_event(e))
                        .on_press_down(move |e: &PressEvent| s_down.on_pointer_down(e))
                        .on_press_up(move |e: &PressEvent| s_up.on_pointer_up(e))
                        .on_mouse_move(move |e: &MouseEvent| s_move.on_mouse_move(e))
                        .on_press(move |e: &PressEvent| s_click.on_click(e))
                        .on_context_menu(move |e: &ContextMenuEvent| s_menu.on_context_menu(e))
                        // Laid-out box of the GPU view -> CanvasMetrics (Resize).
                        .on_layout(move |bounds: &Bounds<Points>| s_layout.on_canvas_layout(bounds))
                        // Renderer events (renderer_ready, transition_end, ...) -> ViewerCommand::RendererEvent.
                        .on_native_event(move |event: &NativeEvent| s_event.forward_renderer_event(event))
                        // Pixel inspector overlay: hover cell + Shift+click selection outline.
                        .child(crate::pixel_inspector::inspector_overlay(&s_overlay))
                        .child(osd_overlay(&s_osd))
                        // Music HUD strip at the canvas' bottom centre (auto-hidden by the audio service).
                        .child(crate::hud::hud_overlay(&s_hud)),
                ),
        )
}

/// The OSD text block at the canvas' bottom-left (`siv_ui::osd_layer`).
/// Upstream stacks up to four lines with the main HUD line at the bottom:
/// PSD, HDR (bracketed), RAW, then the main line. Tab / "Show OSD" hides the
/// whole block; a load error is shown in the danger colour above the lines.
pub fn osd_overlay(state: &AppState) -> impl IntoElement + 'static {
    let s_show = state.clone();
    let s_main = state.clone();
    let s_err_show = state.clone();
    let s_err_text = state.clone();
    // The layer must stay an absolute direct child of the GPU view, so
    // visibility is a style binding on the layer itself (not a wrapper).
    osd_layer()
        .style_when(move || !s_show.osd_visible.get(), |style| style.hidden())
        .child(when(
            move || s_err_show.error.get().is_some(),
            move || {
                let s = s_err_text.clone();
                osd_error(move || s.error.get().unwrap_or_default())
            },
        ))
        .child(osd_optional_line(&s_main, |lines| lines.psd.clone()))
        .child(osd_optional_line(&s_main, |lines| lines.hdr.clone()))
        .child(osd_optional_line(&s_main, |lines| lines.raw.clone()))
        .child(osd_text(move || s_main.osd_lines().main))
}

fn osd_optional_line(
    state: &AppState,
    pick: fn(&OsdLines) -> Option<String>,
) -> impl IntoElement + 'static {
    let s_cond = state.clone();
    let s_text = state.clone();
    when(
        move || pick(&s_cond.osd_lines()).is_some(),
        move || {
            let s_inner = s_text.clone();
            osd_hint(move || pick(&s_inner.osd_lines()).unwrap_or_default())
        },
    )
}

/// The 24 pt status bar (`siv_ui::status_bar`): last action / error / scan
/// state on the left; folder, index, zoom, scale, rotation and the pointer
/// readout on the right.
pub fn status_bar(state: &AppState) -> impl IntoElement + 'static {
    let s_left = state.clone();
    let s_error = state.clone();
    let s_status = state.clone();
    let s_tree = state.clone();
    let s_readout = state.clone();

    siv_ui::osd::status_bar(
        view()
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .child(
                text(move || status_line(&s_left))
                    .text_xs()
                    .text_color(move || {
                        if s_error.error.get().is_some() {
                            tokens().danger
                        } else {
                            tokens().muted_foreground
                        }
                    })
                    .whitespace_nowrap()
                    .truncate(),
            ),
        view()
            .flex_row()
            .items_center()
            .gap_3()
            .child(
                text(move || {
                    let _ = s_status.locale.get();
                    let folder = match s_status.folder.get() {
                        Some(path) => std::path::Path::new(&path)
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or(path),
                        None => rust_i18n::t!("label.no_dir").into_owned(),
                    };
                    let total = s_status.total.get();
                    let index = if total == 0 {
                        0
                    } else {
                        s_status.index.get() + 1
                    };
                    let zoom = s_status.zoom_pct();
                    let scale = crate::osd::scale_mode_label(s_status.scale_mode.get());
                    let rotation = s_status.rotation_deg.get();
                    format!("{folder}  ·  {index}/{total}  ·  {zoom}%  ·  {scale}  ·  {rotation}°")
                })
                .text_xs()
                .text_color(move || tokens().muted_foreground)
                .tabular_nums()
                .whitespace_nowrap(),
            )
            .child(
                // Pixel-inspector hover readout over the image ("x, y  #RRGGBB  RGBA(…)"),
                // falling back to the raw pointer position outside the image.
                text(move || match s_readout.hover_pixel.get() {
                    Some(hover) => hover.readout(),
                    None => match s_readout.pointer.get() {
                        Some((x, y)) => format!("{x:.0}, {y:.0}"),
                        None => "—, —".to_string(),
                    },
                })
                .text_xs()
                .text_color(move || tokens().muted_foreground)
                .tabular_nums()
                .whitespace_nowrap(),
            )
            .child(crate::tree_ui::tree_toggle_button(s_tree)),
    )
}

/// The status bar's left text: the viewer's error, an active scan / load, or
/// the last shell note when idle.
fn status_line(state: &AppState) -> String {
    let _ = state.locale.get();
    if let Some(error) = state.error.get() {
        return format!("Error: {error}");
    }
    if state.scanning.get() || state.refresh_scanning.get() {
        let dir = state
            .folder
            .get()
            .map(|path| {
                std::path::Path::new(&path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or(path)
            })
            .unwrap_or_default();
        return rust_i18n::t!("status.scanning", dir = dir).into_owned();
    }
    if state.total.get() > 0
        && matches!(
            state.stage.get(),
            LoadingStage::Loading | LoadingStage::Preview
        )
    {
        return rust_i18n::t!("status.loading").into_owned();
    }
    state.status.get()
}