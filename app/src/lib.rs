// SPDX-License-Identifier: GPL-3.0-only
//! nsh-image-viewer: the app's Rust UI (NSH Rust mode).
//!
//! The main window hosts the GPU canvas (a `siv_render::CanvasRenderer`
//! driven by the headless `siv_viewer::ViewerCore`) with the siv-ui OSD
//! layer over its frame, the siv-ui status bar, the ten-tab siv-ui settings
//! panel, the upstream modal dialogs (Goto, confirm, EXIF/XMP, copy/cut,
//! pixel region, wallpaper, file associations) and the config-driven
//! context menu, plus the platform plumbing (fullscreen, tray + close-to-tray,
//! single instance, file dialog, i18n, siv-ui theme, YAML persistence).

use nsh_core::desktop::WindowAttributes;
use nsh_core::element::desktop::window as app_window;
use nsh_core::element::effect;
use nsh_core::prelude::*;
use siv_ui::theme::{self, Scheme};

use crate::canvas::CanvasBridge;
use crate::state::AppState;

// Upstream's locale files live at the repository root; rust-i18n resolves
// the path against this crate's manifest dir (`app/`).
rust_i18n::i18n!("../locales", fallback = "en");

pub mod actions;
pub mod audio;
pub mod browser_nav;
pub mod browser_watch;
mod canvas;
pub mod clipboard_files;
pub mod context_menu;
pub mod crash;
pub mod dialogs;
pub mod drop_target;
pub mod file_icons;
pub mod hud;
pub mod i18n;
pub mod keys;
pub mod osd;
mod persist;
pub mod pixel_inspector;
mod platform;
pub mod print_ui;
pub mod settings_ui;
pub mod shell_menu;
mod state;
pub mod system_appearance;
pub mod thumbs;
mod title_bar;
pub mod tree_list;
pub mod tree_ui;
mod ui;
pub mod updater;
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
    log::debug!(target: "app.startup", "App() entry at +{} ms", viewer::startup_mark());
    // Crash diagnostics first: Windows SEH capture + panic hook that writes a report
    // next to the executable (upstream src/startup/panic.rs essentials).
    crash::install();
    // Logging: file logger next to the exe (SIV_LOG_FILE=1) or env_logger (RUST_LOG).
    // Idempotent (Once), so both this and `main.rs` can call it.
    crash::init_logging();
    // siv-ui design system: tokens + scrollbars are installed before the
    // first view is built (nsh.json also names theme.json so geometry is
    // right on the first frame); the persisted scheme is applied by the
    // effect in `app_content` once the settings arrived.
    theme::init(Scheme::Dark);
    siv_ui::primitives::install_scrollbars();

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
    // Cold start: the window is shown without taking the foreground while it
    // is parked off-screen for the first image; `reveal_startup_window`
    // activates it once the image is on screen.
    attributes.activate = Some(false);

    app_window()
        .id("main")
        .title(title)
        .attributes(attributes)
        .content(move || app_content(locale.clone(), bridge.clone()))
}

/// Builds the main window's content. Runs once while the window is built;
/// `current_window()` here is the main window's ref.
fn app_content(locale: Signal<&'static str>, bridge: CanvasBridge) -> impl IntoElement {
    log::debug!(target: "app.startup", "app_content start at +{} ms", viewer::startup_mark());
    let window = nsh_core::element::desktop::current_window();
    let root_ref = element_ref();
    // Focusable directory-tree list ref (embedded sidebar; see tree_ui.rs).
    let tree_ref = element_ref();
    // Focusable image-list ref (embedded sidebar, below the tree; see tree_list.rs).
    let image_list_ref = element_ref();

    // Engine-thread wake channel: the viewer's `wake` callback (worker
    // threads) and every handler send on the unbounded side; the pump task
    // spawned by `start_viewer` drains it.
    let (wake_tx, wake_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    // Debounced YAML saver thread (settings are loaded on a blocking worker
    // in `start_viewer`; never on the engine thread).
    let saver = persist::spawn_saver();
    let state = AppState::new(
        window,
        bridge,
        root_ref,
        tree_ref,
        image_list_ref,
        locale,
        wake_tx,
        saver,
    );

    // Cold start: park the window just off-screen (it renders without taking
    // the foreground) until the launch/resume image frame has actually been
    // drawn by the GPU canvas, then center and activate it. No empty canvas
    // flashes and no background app loses focus while the image loads.
    state.park_window_for_startup();
    // Startup language (system -> shipped locale) and appearance.
    state.apply_initial_preferences();
    // Focus, window hooks, tray, single-instance / open-files listeners.
    platform::install(&state);
    // Pump loop + off-thread settings load -> `ViewerCore`.
    state.start_viewer(wake_rx);

    // siv-ui runtime theme bindings: the full appearance (scheme, accent,
    // custom hex, color style, backdrop translucency, font family) and the
    // interface text size preference (presets -> NSH font scale).
    {
        let s_appearance = state.clone();
        effect(move || {
            let appearance = s_appearance.appearance();
            theme::apply_appearance(appearance);
            // Keep the GPU canvas clear colour on the theme's canvas token.
            s_appearance.apply_canvas_background();
        });
    }
    {
        let s_font_size = state.clone();
        effect(move || {
            let pref = if s_font_size.font_size_follow_system.get() {
                theme::FontSize::System
            } else {
                theme::FontSize::Px(s_font_size.font_size.get())
            };
            theme::apply_font_size(pref);
        });
    }
    {
        // Window material staging: native backdrop first, translucent shell
        // surfaces after it is active (and the reverse when going solid).
        let s_backdrop = state.clone();
        effect(move || {
            let next = s_backdrop.window_backdrop.get();
            s_backdrop.apply_window_backdrop(next, true);
        });
    }

    let s_key = state.clone();
    let s_settings = state.clone();
    let s_mouse = state.clone();
    let s_bar_show = state.clone();
    let s_bar = state.clone();
    // Drag-and-drop of files / folders from Explorer or other apps (drop_target.rs).
    let s_drop_enter = state.clone();
    let s_drop_leave = state.clone();
    let s_drop = state.clone();
    let s_drop_over = state.clone();
    view()
        .flex_1()
        .size_full()
        .flex_col()
        // The root fill sits behind the GPU canvas: `canvas` equals `background`
        // in solid mode and becomes translucent over a Mica / Acrylic backdrop,
        // letting the material show through the image area (Windows Photos style).
        .bg(move || siv_ui::theme::tokens().canvas)
        .text_color(move || siv_ui::theme::tokens().foreground)
        // The root is a keyboard focus stop and captures every key, so the
        // platform defaults (F11, Ctrl+Q, Tab traversal) do not fire and the
        // key table sees them. Alt+F4 is never capturable and reaches
        // `on_close_press` instead.
        .focusable(true)
        .element_ref(&root_ref)
        .capture_keys(KeyCapture::All)
        .on_key_down(move |event: &KeyEvent| s_key.on_key_event(event))
        // Pointer tracking for the auto-hiding overlay title bar (revealed at the top edge).
        .on_mouse_move(move |event: &MouseEvent| {
            s_mouse.title_bar_pointer_y(event.page_position.y.0);
        })
        .on_file_drag_enter(move |event: &FileDragEvent| s_drop_enter.on_file_drag_enter(event))
        .on_file_drag_leave(move |_: &()| s_drop_leave.on_file_drag_leave())
        .on_file_drop(move |event: &FileDropEvent| s_drop.on_file_drop(event))
        .child(ui::canvas_area(&state))
        .child(when(
            move || s_settings.settings_open.get(),
            move || settings_ui::settings_panel_view(s_settings.clone()),
        ))
        .child(dialogs::mount_dialogs(state.clone()))
        .child(when(
            move || s_drop_over.file_drag_active.get(),
            move || crate::drop_target::drop_overlay(s_drop_over.clone()),
        ))
        // The app's own title bar ("hide the system title bar"): overlays the top edge
        // of the window while the pointer is near it; hidden while the settings panel is open.
        .child(when(
            move || {
                s_bar_show.hide_title_bar.get()
                    && s_bar_show.title_bar_visible.get()
                    && !s_bar_show.settings_open.get()
            },
            move || title_bar::overlay(s_bar.clone()),
        ))
}