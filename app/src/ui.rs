// SPDX-License-Identifier: GPL-3.0-only
//! The shell's views: canvas + OSD overlay, status bar, and the placeholder
//! settings panel (theme / language / display / directory / system switches
//! that exercise the shell's plumbing; real settings pages come from siv-ui).

use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_gpu::GpuViewExt;
use siv_viewer::LoadingStage;

use crate::i18n::{LOCALES, tr};
use crate::osd::{OsdLines, OSD_HDR_LINE_GAP, OSD_MARGIN, OSD_TEXT_SIZE, ScaleMode};
use crate::state::{AppState, ThemeMode};

/// The area between the window frame and the status bar: the GPU canvas
/// (with the OSD drawn over its frame as its children) and, while open, the
/// settings panel floating over the canvas' right edge.
pub fn canvas_area(state: &AppState) -> impl IntoElement + 'static {
    let bridge = state.bridge.clone();
    let s_osd = state.clone();
    let s_wheel = state.clone();
    let s_down = state.clone();
    let s_up = state.clone();
    let s_move = state.clone();
    let s_click = state.clone();
    let s_menu = state.clone();
    let s_layout = state.clone();
    let s_event = state.clone();
    let s_panel_cond = state.clone();
    let s_panel = state.clone();

    view()
        .flex_1()
        .w_full()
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
                // Laid-out box of the GPU view → CanvasMetrics (Resize).
                .on_layout(move |bounds: &Bounds<Points>| s_layout.on_canvas_layout(bounds))
                // Renderer events (renderer_ready, transition_end, ...) → ViewerCommand::RendererEvent.
                .on_native_event(move |event: &NativeEvent| s_event.forward_renderer_event(event))
                .child(osd_overlay(&s_osd)),
        )
        .child(when(
            move || s_panel_cond.settings_open.get(),
            move || settings_panel(s_panel.clone()),
        ))
}

/// The OSD text block at the canvas' bottom-left. Upstream stacks up to four
/// lines with the main HUD line at the bottom: PSD, HDR (bracketed), RAW,
/// then the main line (see upstream `src/ui/osd.rs::render_image`).
pub fn osd_overlay(state: &AppState) -> impl IntoElement + 'static {
    let s_main = state.clone();
    view()
        .absolute()
        .left(px(OSD_MARGIN))
        .bottom(px(OSD_MARGIN))
        .flex_col()
        .items_start()
        .gap(px(OSD_HDR_LINE_GAP))
        .child(osd_optional_line(state, |lines| lines.psd.clone()))
        .child(osd_optional_line(state, |lines| lines.hdr.clone()))
        .child(osd_optional_line(state, |lines| lines.raw.clone()))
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
            osd_text(move || pick(&s_inner.osd_lines()).unwrap_or_default())
        },
    )
}

/// OSD colour over the canvas: upstream's dark-palette `osd_text`
/// (240, 240, 240), with a shadow so it reads on bright images too. The
/// canvas clear colour is dark in both themes, so a fixed light colour is
/// legible where `theme().foreground` would be near-black in light mode.
pub const OSD_TEXT_COLOR: u32 = 0xF0F0F0;

fn osd_text(f: impl Fn() -> String + 'static) -> impl IntoElement + 'static {
    text(f)
        .text_size(px(OSD_TEXT_SIZE))
        .text_color(rgb(OSD_TEXT_COLOR))
        .text_shadow_sm()
        .whitespace_nowrap()
}

/// The 24px status bar: last action on the left, folder / index / zoom /
/// scale / rotation and the pointer position on the right.
pub fn status_bar(state: &AppState) -> impl IntoElement + 'static {
    let s_left = state.clone();
    let s_error = state.clone();
    let s_status = state.clone();
    let s_pointer = state.clone();

    view()
        .h(px(24.0))
        .w_full()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .px(px(10.0))
        .bg(move || theme().muted)
        .text_color(move || theme().muted_foreground)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .child(
                    text(move || status_line(&s_left))
                        .text_size(px(12.0))
                        .text_color(move || {
                            if s_error.error.get().is_some() {
                                theme().destructive
                            } else {
                                theme().muted_foreground
                            }
                        })
                        .whitespace_nowrap()
                        .truncate(),
                ),
        )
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
            .text_size(px(11.0))
            .whitespace_nowrap(),
        )
        .child(
            text(move || match s_pointer.pointer.get() {
                Some((x, y)) => format!("{x:.0}, {y:.0}"),
                None => "—, —".to_string(),
            })
            .text_size(px(11.0))
            .whitespace_nowrap(),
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

/// Placeholder panel: the shell toggles (theme, language, OSD, fullscreen,
/// scale mode, slideshow, recursive scan, close-to-tray). The real settings
/// pages come from the UI/core roles.
pub fn settings_panel(state: AppState) -> impl IntoElement + 'static {
    let state = &state;
    let s_title = state.clone();
    let s_close_label = state.clone();
    let s_close = state.clone();

    let mut panel = view()
        .absolute()
        .top(px(0.0))
        .right(px(0.0))
        .bottom(px(0.0))
        .w(px(320.0))
        .p(px(14.0))
        .gap(px(10.0))
        .flex_col()
        .overflow_hidden()
        .bg(move || theme().card)
        .text_color(move || theme().card_foreground)
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(move || tr(&s_title.locale, "app.window_title"))
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(panel_button(
                    state,
                    move || tr(&s_close_label.locale, "btn.close"),
                    || false,
                    move || s_close.dispatch(crate::actions::AppAction::ToggleSettings),
                )),
        );

    // Theme: follow system / dark / light.
    panel = panel.child(panel_section(state, "section.theme"));
    let mut theme_row = view().flex_row().flex_wrap().gap(px(6.0));
    for mode in [ThemeMode::System, ThemeMode::Dark, ThemeMode::Light] {
        let s_label = state.clone();
        let s_active = state.clone();
        let s_press = state.clone();
        theme_row = theme_row.child(panel_button(
            state,
            move || tr(&s_label.locale, mode.label_key()),
            move || s_active.scheme.get() == mode,
            move || s_press.set_scheme(mode),
        ));
    }
    panel = panel.child(theme_row);

    // Language: the four locales upstream ships.
    panel = panel.child(panel_section(state, "section.language"));
    let mut lang_row = view().flex_row().flex_wrap().gap(px(6.0));
    for (tag, label_key) in LOCALES {
        let s_label = state.clone();
        let s_active = state.clone();
        let s_press = state.clone();
        lang_row = lang_row.child(panel_button(
            state,
            move || tr(&s_label.locale, label_key),
            move || s_active.locale.get() == *tag,
            move || s_press.set_language(tag),
        ));
    }
    panel = panel.child(lang_row);

    // Display: the shell's working toggles.
    panel = panel.child(panel_section(state, "section.display"));
    let mut display_col = view().flex_col().items_start().gap(px(6.0));

    {
        let s_label = state.clone();
        let s_active = state.clone();
        let s_press = state.clone();
        display_col = display_col.child(panel_button(
            state,
            move || tr(&s_label.locale, "label.show_osd"),
            move || s_active.osd_visible.get(),
            move || s_press.dispatch(crate::actions::AppAction::ToggleOSD),
        ));
    }
    {
        let s_label = state.clone();
        let s_active = state.clone();
        let s_press = state.clone();
        display_col = display_col.child(panel_button(
            state,
            move || tr(&s_label.locale, "label.fullscreen"),
            move || s_active.fullscreen.get(),
            move || s_press.dispatch(crate::actions::AppAction::ToggleFullscreen),
        ));
    }
    {
        let s_label = state.clone();
        let s_active = state.clone();
        let s_press = state.clone();
        display_col = display_col.child(panel_button(
            state,
            move || {
                let mode_key = if s_label.scale_mode.get() == ScaleMode::Fit {
                    "scale.fit"
                } else {
                    "scale.original"
                };
                format!(
                    "{}: {}",
                    tr(&s_label.locale, "label.scale_mode"),
                    tr(&s_label.locale, mode_key)
                )
            },
            move || s_active.scale_mode.get() == ScaleMode::OneToOne,
            move || s_press.dispatch(crate::actions::AppAction::ToggleScaleMode),
        ));
    }
    {
        let s_label = state.clone();
        let s_active = state.clone();
        let s_press = state.clone();
        display_col = display_col.child(panel_button(
            state,
            move || tr(&s_label.locale, "label.auto_advance"),
            move || s_active.slideshow_running.get(),
            move || s_press.dispatch(crate::actions::AppAction::ToggleAutoSwitch),
        ));
    }
    panel = panel.child(display_col);

    // Directory: recursive scan for the next folder opened.
    panel = panel.child(panel_section(state, "section.directory"));
    {
        let s_label = state.clone();
        let s_active = state.clone();
        let s_press = state.clone();
        panel = panel.child(panel_button(
            state,
            move || {
                format!(
                    "{}: {}",
                    tr(&s_label.locale, "label.recursive_scan"),
                    if s_label.recursive.get() { "On" } else { "Off" }
                )
            },
            move || s_active.recursive.get(),
            move || {
                let next = !s_press.recursive.get_untracked();
                s_press.set_recursive(next);
            },
        ));
    }

    // System: close-to-tray (upstream default off; persisted in settings).
    panel = panel.child(panel_section(state, "section.system_general"));
    {
        let s_label = state.clone();
        let s_active = state.clone();
        let s_press = state.clone();
        panel = panel.child(panel_button(
            state,
            move || {
                format!(
                    "{}: {}",
                    tr(&s_label.locale, "label.minimize_to_tray_on_close"),
                    if s_label.close_to_tray.get() { "On" } else { "Off" }
                )
            },
            move || s_active.close_to_tray.get(),
            move || {
                let next = !s_press.close_to_tray.get_untracked();
                s_press.set_close_to_tray(next);
            },
        ));
    }

    panel.child(
        text("Shell placeholder — full settings pages arrive with siv-ui.")
            .text_size(px(11.0))
            .text_color(move || theme().muted_foreground),
    )
}

fn panel_section(state: &AppState, title_key: &'static str) -> impl IntoElement + 'static {
    let s = state.clone();
    text(move || tr(&s.locale, title_key))
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || theme().muted_foreground)
        .mt(px(4.0))
}

fn panel_button(
    _state: &AppState,
    label: impl Fn() -> String + 'static,
    active: impl Fn() -> bool + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement + 'static {
    let active = std::rc::Rc::new(active);
    let active_bg = active.clone();
    let active_fg = active;
    view()
        .px(px(9.0))
        .py(px(5.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .bg(move || {
            if active_bg() {
                theme().primary
            } else {
                theme().secondary
            }
        })
        .text_color(move || {
            if active_fg() {
                theme().primary_foreground
            } else {
                theme().secondary_foreground
            }
        })
        .on_press(on_press)
        .child(text(label).text_size(px(12.0)).whitespace_nowrap())
}
