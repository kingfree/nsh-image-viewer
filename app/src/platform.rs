// SPDX-License-Identifier: GPL-3.0-only
//! Platform plumbing: keyboard focus, window hooks, tray, single-instance
//! and command-line launch handling.

use std::time::Duration;

use nsh_core::desktop::WindowMode;
use nsh_core::element::desktop::{MenuItem, launch, on_reopen, set_tray, tray};
use nsh_core::element::{
    effect, next_frame, next_open_files, next_second_instance, set_timeout, spawn,
};
use nsh_core::single_instance::SecondInstance;

use crate::state::AppState;

/// Installs everything that talks to the OS for the main window. Called
/// once while the window's content is built (all effects/tasks live under
/// the app's owner).
pub fn install(state: &AppState) {
    focus_root_soon(state);
    install_window_hooks(state);
    install_tray(state);
    install_launch_handlers(state);
    install_reopen(state);
    handle_first_launch(state);
}

/// Gives the root view the keyboard focus at startup so keys work without a
/// first click. The root view is `focusable(true)` + `capture_keys(All)`.
fn focus_root_soon(state: &AppState) {
    let s_timeout = state.clone();
    set_timeout(Duration::from_millis(60), move || s_timeout.root_ref.focus());
    let s_frame = state.clone();
    spawn(async move {
        next_frame().await;
        s_frame.root_ref.focus();
    });
}

/// Close-to-tray and fullscreen sync.
fn install_window_hooks(state: &AppState) {
    let s_close = state.clone();
    state
        .window
        .on_close_press(move |_reason| s_close.on_close_requested());

    let s_mode = state.clone();
    state.window.on_mode_change(move |mode, _minimized| {
        s_mode.sync_fullscreen_from_platform(mode == WindowMode::FullScreen);
    });
}

/// The tray icon: primary click restores the main window; the menu has
/// Show Main Window / Settings / Exit. Re-registered when the language
/// changes so its labels follow.
fn install_tray(state: &AppState) {
    let s = state.clone();
    effect(move || {
        // Subscribe to the locale signal so the menu is rebuilt on switch.
        let _ = s.locale.get();
        let label = |key: &str| rust_i18n::t!(key).into_owned();

        let on_show = s.clone();
        let on_settings = s.clone();
        let on_exit = s.clone();
        let on_click = s.clone();
        let items = vec![
            MenuItem::new(label("tray.show_window")).on_select(move || on_show.show_main_window()),
            MenuItem::new(label("tray.settings")).on_select(move || on_settings.open_settings()),
            MenuItem::separator(),
            MenuItem::new(label("tray.quit")).on_select(move || on_exit.quit_app("Quit (tray)")),
        ];
        set_tray(
            tray()
                .tooltip(label("app.title"))
                .menu(items)
                .on_click(move |_event| on_click.show_main_window()),
        );
    });
}

/// Later launches (nsh.json `"singleInstance": true`) and files the system
/// opens the app with. Both wait for an answer on the engine thread.
fn install_launch_handlers(state: &AppState) {
    let s_second = state.clone();
    spawn(async move {
        loop {
            let launch = next_second_instance().await;
            // Bring the running window forward, then report what it asked to open.
            s_second.show_main_window();
            s_second.handle_launch_args(&launch.args, &launch.cwd, "second instance");
        }
    });

    let s_files = state.clone();
    spawn(async move {
        loop {
            let files = next_open_files().await;
            if files.is_empty() {
                continue;
            }
            let args: Vec<String> = files
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect();
            s_files.show_main_window();
            s_files.handle_launch_args(&args, "", "open with");
        }
    });
}

/// Dock / taskbar re-activation brings the main window back.
fn install_reopen(state: &AppState) {
    let s = state.clone();
    on_reopen(move || s.show_main_window());
}

/// The command line of this (first) launch: take a path argument and log it.
fn handle_first_launch(state: &AppState) {
    let launch = launch();
    let (args, cwd) = if launch.args.is_empty() && launch.cwd.is_empty() {
        // Direct `cargo run` may not record the launch in the engine; the
        // process arguments are the same thing.
        let current = SecondInstance::current();
        (current.args, current.cwd)
    } else {
        (launch.args, launch.cwd)
    };
    log::info!(
        target: "app",
        "nsh-image-viewer shell started; launch args = {:?}",
        args
    );
    if !args.is_empty() {
        state.handle_launch_args(&args, &cwd, "first launch");
    }
}
