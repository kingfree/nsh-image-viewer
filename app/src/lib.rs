// SPDX-License-Identifier: GPL-3.0-only
//! nsh-image-viewer: the app's Rust UI (NSH Rust mode).
//!
//! The main window hosts the GPU canvas (a `siv_render::CanvasRenderer`
//! driven by the headless `siv_viewer::ViewerCore`) with the OSD drawn over
//! its frame, the status bar, a placeholder settings panel, input →
//! `AppAction` → `ViewerCommand` dispatch, and the platform plumbing
//! (fullscreen, tray + close-to-tray, single instance, file dialog, i18n,
//! theme, `siv_settings.yaml` persistence).

use nsh_base::theme;
use nsh_core::desktop::WindowAttributes;
use nsh_core::element::desktop::window as app_window;
use nsh_core::prelude::*;

use crate::canvas::CanvasBridge;
use crate::state::AppState;

// Upstream's locale files live at the repository root; rust-i18n resolves
// the path against this crate's manifest dir (`app/`).
rust_i18n::i18n!("../locales", fallback = "en");

pub mod actions;
mod canvas;
pub mod i18n;
pub mod keys;
pub mod osd;
mod persist;
mod platform;
mod state;
mod ui;
mod viewer;

pub use actions::AppAction;

/// The app's UI set (`nsh.json` `"rust"`): what a TSX entry may import.
#[native_module("nsh-image-viewer/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

/// The application's root component: the first window and its content on
/// the desktops, the app's screen off them.
#[component]
pub fn App() -> impl IntoElement {
    // Resolve the system language before any text is built so the first
    // render (initial status, window title, OSD) is already localized.
    let initial_locale = i18n::apply_locale(i18n::system_locale());
    let locale: Signal<&'static str> = signal(initial_locale);
    let bridge = canvas::new_bridge();

    let title_locale = locale.clone();
    let title = move || {
        let _ = title_locale.get();
        rust_i18n::t!("app.title").into_owned()
    };

    // Close presses are intercepted (on_close_press) so the window can
    // minimize to the tray instead of closing; `on_close_requested` decides.
    let mut attributes = WindowAttributes::default();
    attributes.min_size = Some(Some(size(px(640.0), px(400.0))));
    attributes.close_on_press = Some(false);

    app_window()
        .id("main")
        .title(title)
        .attributes(attributes)
        .content(move || app_content(locale.clone(), bridge.clone()))
}

/// Builds the main window's content. Runs once while the window is built;
/// `current_window()` here is the main window's ref.
fn app_content(locale: Signal<&'static str>, bridge: CanvasBridge) -> impl IntoElement {
    let window = nsh_core::element::desktop::current_window();
    let root_ref = element_ref();

    // Engine-thread wake channel: the viewer's `wake` callback (worker
    // threads) and every handler send on the unbounded side; the pump task
    // spawned by `start_viewer` drains it.
    let (wake_tx, wake_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    // Debounced YAML saver thread (settings are loaded on a blocking worker
    // in `start_viewer`; never on the engine thread).
    let saver = persist::spawn_saver();
    let state = AppState::new(window, bridge, root_ref, locale, wake_tx, saver);

    // Startup language (system → shipped locale) and appearance.
    state.apply_initial_preferences();
    // Focus, window hooks, tray, single-instance / open-files listeners.
    platform::install(&state);
    // Pump loop + off-thread settings load → `ViewerCore`.
    state.start_viewer(wake_rx);

    let s_key = state.clone();
    view()
        .flex_1()
        .size_full()
        .flex_col()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        // The root is a keyboard focus stop and captures every key, so the
        // platform defaults (F11, Ctrl+Q, Tab traversal) do not fire and the
        // key table sees them. Alt+F4 is never capturable and reaches
        // `on_close_press` instead.
        .focusable(true)
        .element_ref(&root_ref)
        .capture_keys(KeyCapture::All)
        .on_key_down(move |event: &KeyEvent| s_key.on_key_event(event))
        .child(ui::canvas_area(&state))
        .child(ui::status_bar(&state))
}
