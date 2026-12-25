// SPDX-License-Identifier: GPL-3.0-only
//! The shell's views: the GPU canvas with the siv-ui OSD layer over it, the
//! bottom-right hint layer (keyboard shortcut guide + pixel-inspector hover
//! readout) and the music HUD. The settings panel (`settings_ui`), the modal
//! dialogs (`dialogs`) and the auto-hiding overlay title bar (`title_bar`)
//! are mounted from the root view.

use nsh_core::prelude::*;
use nsh_gpu::GpuViewExt;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;
use siv_viewer::LoadingStage;

use crate::i18n::tr;
use crate::osd::OsdLines;
use crate::state::AppState;

/// The toggleable directory tree sidebar on the left and, beside it, the GPU
/// canvas with the pixel-inspector overlay, the OSD layer, the music HUD and
/// the bottom-right hint layer drawn over its frame as its children.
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
    let s_hint = state.clone();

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
                        .child(crate::hud::hud_overlay(&s_hud))
                        // Bottom-right hints: pixel readout above the keyboard shortcut guide.
                        .child(hint_overlay(&s_hint)),
                ),
        )
}

/// The OSD text block at the canvas' bottom-left (`siv_ui::osd_layer`).
/// Upstream stacks the lines with the main HUD line at the bottom: the
/// transient status note (scanning / loading / last action), PSD, HDR
/// (bracketed), RAW, then the main line. Tab / "Show OSD" hides the whole
/// block; a load error is shown in the danger colour above the lines.
pub fn osd_overlay(state: &AppState) -> impl IntoElement + 'static {
    let s_show = state.clone();
    let s_main = state.clone();
    let s_err_show = state.clone();
    let s_err_text = state.clone();
    let s_note_show = state.clone();
    let s_note_text = state.clone();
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
        .child(when(
            move || !s_note_show.canvas_note().is_empty(),
            move || {
                let s = s_note_text.clone();
                osd_hint(move || s.canvas_note())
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

/// Bottom-right hint layer over the canvas: the pixel-inspector hover readout
/// ("x, y  #RRGGBB  RGBA(…)") above the one-line keyboard shortcut guide
/// (`hint.keyboard`, shown unless hidden via the context menu / settings panel
/// is open). Both follow the OSD visibility toggle.
fn hint_overlay(state: &AppState) -> impl IntoElement + 'static {
    let s_hover_cond = state.clone();
    let s_hover_text = state.clone();
    let s_hint_cond = state.clone();
    let s_hint_text = state.clone();

    view()
        .absolute()
        .right(px(12.0))
        .bottom(px(10.0))
        .flex_col()
        .items_end()
        .gap_1()
        .pointer_events(PointerEvents::None)
        .child(when(
            move || {
                s_hover_cond.osd_visible.get()
                    && s_hover_cond.pixel_first.get().is_none()
                    && s_hover_cond.hover_pixel.get().is_some()
            },
            move || {
                let s = s_hover_text.clone();
                text(move || s.hover_pixel.get().map(|h| h.readout()).unwrap_or_default())
                    .text_xs()
                    .text_color(move || tokens().osd_text)
                    .tabular_nums()
                    .whitespace_nowrap()
            },
        ))
        .child(when(
            move || {
                s_hint_cond.osd_visible.get()
                    && s_hint_cond.show_keyboard_hint.get()
                    && !s_hint_cond.settings_open.get()
            },
            move || {
                let s = s_hint_text.clone();
                text(move || tr(&s.locale, "hint.keyboard"))
                    .text_xs()
                    .text_color(move || tokens().osd_hint)
                    .whitespace_nowrap()
            },
        ))
}

impl AppState {
    /// The OSD note line: an active scan / load step, else the last shell note
    /// (cleared after a few seconds by `note`). Viewer errors have their own
    /// danger-coloured OSD line and are not repeated here.
    pub fn canvas_note(&self) -> String {
        let _ = self.locale.get();
        if self.scanning.get() || self.refresh_scanning.get() {
            let dir = self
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
        if self.total.get() > 0
            && matches!(
                self.stage.get(),
                LoadingStage::Loading | LoadingStage::Preview
            )
        {
            return rust_i18n::t!("status.loading").into_owned();
        }
        self.status.get()
    }
}
