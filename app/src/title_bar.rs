// SPDX-License-Identifier: GPL-3.0-only
//! The app's own title bar for "hide the system title bar": an overlay row at
//! the top of the window with the app icon, quick buttons, the app title and
//! the window controls (minimize / maximize-restore / close). It appears when
//! the pointer moves to the top edge and hides again once the pointer leaves
//! it. The system title bar stays the default.

use nsh_core::desktop::{
    TitleBarControls, TitleBarOptions, TitleBarStyle, WindowAttributes, WindowControl, WindowMode,
};
use nsh_core::element::ImageSrc;
use nsh_core::geometry::Points;
use nsh_core::prelude::*;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::i18n::tr;
use crate::state::AppState;

/// Height of the overlay title bar in points.
pub const TITLE_BAR_HEIGHT: f32 = 32.0;
/// Pointer y (window-content points) at or above which the hidden bar appears.
pub const REVEAL_Y: f32 = 4.0;
/// Pointer y beyond which a shown bar hides again.
pub const HIDE_Y: f32 = TITLE_BAR_HEIGHT + 4.0;
/// Width of one window-control button (minimize / maximize / close).
const CONTROL_WIDTH: f32 = 46.0;

/// Next visibility of the auto-hiding title bar for pointer row `y`.
pub fn next_visibility(y: f32, visible: bool) -> bool {
    if y <= REVEAL_Y {
        true
    } else if visible && y > HIDE_Y {
        false
    } else {
        visible
    }
}

/// The app icon (`assets/icon.png`, 256x256) decoded once into straight RGBA
/// for NSH's pixel-buffer image source; a 1x1 transparent pixel if decoding fails.
fn app_icon_source() -> ImageSrc {
    use std::sync::OnceLock;
    static ICON: OnceLock<(u32, u32, Vec<u8>)> = OnceLock::new();
    let (width, height, rgba) = ICON.get_or_init(|| {
        let bytes: &[u8] = include_bytes!("../../assets/icon.png");
        match image::load_from_memory(bytes) {
            Ok(img) => {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                (w, h, rgba.into_raw())
            }
            Err(_) => (1, 1, vec![0, 0, 0, 0]),
        }
    });
    ImageSrc::rgba(*width, *height, rgba.clone())
}

impl AppState {
    /// Context-menu toggle for the one-line keyboard shortcut guide.
    pub fn toggle_keyboard_hint(&self) {
        let next = !self.show_keyboard_hint.get_untracked();
        self.show_keyboard_hint.set(next);
        self.queue_save_settings();
    }

    /// Settings toggle: hide the system title bar and use the app's own
    /// auto-revealing overlay title bar (or go back to the system one).
    pub fn set_hide_title_bar(&self, on: bool) {
        if self.hide_title_bar.get_untracked() == on {
            return;
        }
        self.hide_title_bar.set(on);
        self.apply_title_bar_mode();
        self.queue_save_settings();
    }

    /// Applies `hide_title_bar` to the main window: system title bar, or no
    /// system frame controls and the app's own window buttons.
    pub fn apply_title_bar_mode(&self) {
        let hidden = self.hide_title_bar.get_untracked();
        let mut bar = TitleBarOptions::default();
        if hidden {
            bar.style = TitleBarStyle::Hidden;
            bar.controls = TitleBarControls::App;
            bar.height = Some(Points(TITLE_BAR_HEIGHT));
        } else {
            bar.style = TitleBarStyle::Default;
            bar.controls = TitleBarControls::System;
            bar.height = None;
        }
        let mut attrs = WindowAttributes::default();
        attrs.title_bar = Some(bar);
        self.window.set(attrs);
        if !hidden {
            self.title_bar_visible.set(false);
        }
    }

    /// Pointer moved over the window content (root view / canvas): reveal the
    /// hidden title bar at the top edge, hide it once the pointer leaves it.
    pub fn title_bar_pointer_y(&self, y: f32) {
        if !self.hide_title_bar.get_untracked() {
            return;
        }
        let visible = self.title_bar_visible.get_untracked();
        let next = next_visibility(y, visible);
        if next != visible {
            self.title_bar_visible.set(next);
        }
    }

    /// A press in the content below the bar hides a shown overlay title bar.
    pub fn title_bar_press_y(&self, y: f32) {
        if self.title_bar_visible.get_untracked() && y > HIDE_Y {
            self.title_bar_visible.set(false);
        }
    }

    /// Window mode changed (maximize / restore / fullscreen): keep the
    /// maximize-restore glyph and the fullscreen state in sync.
    pub fn sync_window_mode(&self, mode: WindowMode) {
        self.sync_fullscreen_from_platform(mode == WindowMode::FullScreen);
        let maximized = mode == WindowMode::Maximized;
        if self.window_maximized.get_untracked() != maximized {
            self.window_maximized.set(maximized);
        }
    }
}

/// A window-control button (minimize / maximize-restore / close): NSH
/// hit-tests `.window_control(..)` views as the system caption buttons
/// (snap layouts over maximize, accessibility roles) and carries out the press.
fn window_control_button(
    glyph: impl IntoReactive<SharedString>,
    control: WindowControl,
    close: bool,
) -> impl IntoElement + 'static {
    view()
        .w(px(CONTROL_WIDTH))
        .h(px(TITLE_BAR_HEIGHT))
        .flex_row()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .window_drag(false)
        .window_control(control)
        .hover(move |s| {
            if close {
                s.bg(tokens().danger)
            } else {
                s.bg(tokens().muted)
            }
        })
        .active(move |s| {
            if close {
                s.bg(tokens().danger.opacity(0.85))
            } else {
                s.bg(tokens().border)
            }
        })
        .child(
            text(glyph)
                .text_xs()
                .text_color(move || tokens().foreground)
                .select_none(),
        )
}

/// The overlay title bar: app icon + title, quick buttons (folder, tree,
/// settings, fullscreen) and the window controls. Mounted at the top of the
/// root view while the hidden title bar is revealed.
pub fn overlay(state: AppState) -> impl IntoElement + 'static {
    let icon = app_icon_source();
    let s_title = state.clone();
    let s_tree = state.clone();
    let s_open = state.clone();
    let s_settings = state.clone();
    let s_osd = state.clone();
    let s_full = state.clone();
    let s_max = state.clone();
    let s_min_lbl = state.clone();
    let s_max_lbl = state.clone();
    let s_close_lbl = state.clone();

    view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .h(px(TITLE_BAR_HEIGHT))
        .z_index(1000)
        .flex_row()
        .items_center()
        .window_drag(true)
        .bg(move || tokens().header)
        .border_b_1()
        .border_color(move || tokens().border)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .pl(px(10.0))
                .pr(px(6.0))
                .child(
                    image(icon)
                        .w(px(18.0))
                        .h(px(18.0))
                        .object_fit(ResizeMode::Contain),
                )
                .child(
                    text(move || tr(&s_title.locale, "app.title"))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || tokens().foreground)
                        .whitespace_nowrap()
                        .select_none(),
                ),
        )
        .child(view().flex_1().min_w(px(0.0)))
        // Quick buttons: window drag off so presses reach the buttons.
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .pr(px(6.0))
                .window_drag(false)
                .child(icon_button(
                    "◱",
                    move || tr(&s_open.locale, "titlebar.open_folder"),
                    ButtonVariant::Ghost,
                    ControlSize::Small,
                    move || s_open.dispatch(crate::AppAction::PickDirectory),
                ))
                .child(icon_button(
                    "▤",
                    move || tr(&s_tree.locale, "titlebar.toggle_tree"),
                    ButtonVariant::Ghost,
                    ControlSize::Small,
                    move || s_tree.dispatch(crate::AppAction::ToggleDirectoryTree),
                ))
                .child(icon_button(
                    "⚙",
                    move || tr(&s_settings.locale, "titlebar.settings"),
                    ButtonVariant::Ghost,
                    ControlSize::Small,
                    move || s_settings.dispatch(crate::AppAction::ToggleSettings),
                ))
                .child(icon_button(
                    "⛶",
                    move || tr(&s_osd.locale, "titlebar.fullscreen"),
                    ButtonVariant::Ghost,
                    ControlSize::Small,
                    move || s_full.dispatch(crate::AppAction::ToggleFullscreen),
                )),
        )
        // Window controls: platform-hit-tested caption buttons drawn by the app.
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_shrink_0()
                .child(window_control_button(
                    "─",
                    WindowControl::Minimize,
                    false,
                ))
                .child(window_control_button(
                    move || {
                        if s_max.window_maximized.get() {
                            SharedString::from("❐")
                        } else {
                            SharedString::from("□")
                        }
                    },
                    WindowControl::Maximize,
                    false,
                ))
                .child(window_control_button(
                    "✕",
                    WindowControl::Close,
                    true,
                )),
        )
        .child(
            // Localized accessibility names for the caption buttons live in
            // the platform's own button roles; the signals are read so the
            // labels follow a language switch (used by assistive tech via the
            // system roles NSH assigns).
            view().hidden().child(
                text(move || {
                    format!(
                        "{} {} {}",
                        tr(&s_min_lbl.locale, "titlebar.minimize"),
                        tr(&s_max_lbl.locale, "titlebar.maximize_restore"),
                        tr(&s_close_lbl.locale, "titlebar.close")
                    )
                })
                .text_xs(),
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_zone_and_hide_zone_are_distinct() {
        // Moving to the very top reveals the bar.
        assert!(next_visibility(0.0, false));
        assert!(next_visibility(REVEAL_Y, false));
        // Just below the reveal zone keeps the current state.
        assert!(!next_visibility(REVEAL_Y + 0.5, false));
        assert!(next_visibility(10.0, true));
        // Leaving the bar area hides it again.
        assert!(!next_visibility(HIDE_Y + 0.1, true));
        assert!(next_visibility(TITLE_BAR_HEIGHT - 1.0, true));
    }
}
