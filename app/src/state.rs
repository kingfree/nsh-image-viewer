// SPDX-License-Identifier: GPL-3.0-only
//! Shell state (signals) and the central `AppAction` dispatch.
//!
//! Handlers stay light: they mutate signals, call the window/tray APIs or
//! start async work. File scanning, decoding, settings persistence and the
//! real image view-model come from the core/loader roles in later waves;
//! the placeholder image fields here are the seam they will fill.

use nsh_core::desktop::WindowMode;
use nsh_core::element::desktop::{MenuItem, WindowRef, popup_menu_at, quit};
use nsh_core::element::{
    Appearance, ContextMenuEvent, ElementRef, KeyEvent, MouseButton, MouseEvent, PressEvent,
    Signal, WheelEvent, file_dialog, signal, spawn,
};
use crate::actions::AppAction;
use crate::canvas::CanvasBridge;
use crate::i18n::tr;
use crate::keys::{KeyChord, default_action};
use crate::osd::{ImageOsdMode, OsdFrame, OsdLines, ScaleMode, format_osd_lines};

/// Smallest zoom factor (upstream `ZOOM_FACTOR_MIN`).
pub const ZOOM_FACTOR_MIN: f32 = 0.05;
/// Largest zoom factor the shell's stub accepts.
pub const ZOOM_FACTOR_MAX: f32 = 64.0;
/// One zoom step (upstream multiplies/divides by 1.1).
pub const ZOOM_STEP: f32 = 1.1;
/// One HDR exposure step in EV.
pub const EXPOSURE_STEP_EV: f32 = 0.5;
/// Exposure clamp in EV (upstream `effective_render_output_mode` clamp).
pub const EXPOSURE_LIMIT_EV: f32 = 8.0;

/// The app's theme choice (upstream `theme: dark | light | system`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    System,
    Dark,
    Light,
}

impl ThemeMode {
    /// The NSH appearance this choice shows.
    pub fn appearance(self) -> Appearance {
        match self {
            ThemeMode::System => Appearance::System,
            ThemeMode::Dark => Appearance::Dark,
            ThemeMode::Light => Appearance::Light,
        }
    }

    /// The label i18n key (upstream `theme.*`).
    pub fn label_key(self) -> &'static str {
        match self {
            ThemeMode::System => "theme.system",
            ThemeMode::Dark => "theme.dark",
            ThemeMode::Light => "theme.light",
        }
    }
}

/// The application shell's state: fine-grained signals shared by every
/// view and handler through cheap clones.
#[derive(Clone)]
pub struct AppState {
    /// Renderer seam (see `canvas.rs`).
    pub bridge: CanvasBridge,
    /// The main window (`current_window()` while its content is built).
    pub window: WindowRef,
    /// The keyboard-focusable root view, refocused when the window returns
    /// from the tray.
    pub root_ref: ElementRef,
    /// Current UI language (one of `i18n::LOCALES`' tags).
    pub locale: Signal<&'static str>,
    /// Last action / event message, shown in the status bar.
    pub status: Signal<String>,
    /// OSD visibility (Tab toggles it; settings will own its default).
    pub osd_visible: Signal<bool>,
    /// Whether the main window is full screen.
    pub fullscreen: Signal<bool>,
    /// Whether the settings panel is open (placeholder until the UI role
    /// brings the real settings pages).
    pub settings_open: Signal<bool>,
    /// Theme choice.
    pub scheme: Signal<ThemeMode>,
    /// Fit vs 1:1.
    pub scale_mode: Signal<ScaleMode>,
    /// Zoom factor (upstream: 1.0 = fit).
    pub zoom_factor: Signal<f32>,
    /// Rotation in degrees clockwise: 0 / 90 / 180 / 270.
    pub rotation_deg: Signal<i32>,
    /// HDR exposure offset in EV (SDR tone-map slot placeholder).
    pub exposure_ev: Signal<f32>,
    /// Whether slideshow playback is running (timer comes with the core).
    pub slideshow_running: Signal<bool>,
    /// "Minimize to tray on close" option (upstream default: false).
    pub close_to_tray: Signal<bool>,
    /// The main window is hidden to the tray.
    pub hidden_to_tray: Signal<bool>,
    /// Chosen image folder, as shown to the user.
    pub folder: Signal<Option<String>>,

    // --- Image view-model placeholders (filled by the viewer core later).
    pub index: Signal<usize>,
    pub total: Signal<usize>,
    pub file_name: Signal<Option<String>>,
    pub file_size: Signal<Option<u64>>,
    pub resolution: Signal<Option<(u32, u32)>>,
    pub raw_line: Signal<Option<String>>,
    pub hdr_line: Signal<Option<String>>,
    pub psd_line: Signal<Option<String>>,

    // --- Pointer (for the future pan / pixel inspector).
    /// Pointer position in canvas points (view-local).
    pub pointer: Signal<Option<(f32, f32)>>,
    /// Last pointer position of an active pan drag.
    pub drag_last: Signal<Option<(f32, f32)>>,
    /// Accumulated pan offset in points (stub; the renderer will consume
    /// the real transform through `canvas.rs`).
    pub pan_offset: Signal<(f32, f32)>,
}

impl AppState {
    pub fn new(
        window: WindowRef,
        bridge: CanvasBridge,
        root_ref: ElementRef,
        locale: Signal<&'static str>,
    ) -> Self {
        let status = tr(&locale, "status.open_dir_hint");
        Self {
            bridge,
            window,
            root_ref,
            locale,
            status: signal(status),
            osd_visible: signal(true),
            fullscreen: signal(false),
            settings_open: signal(false),
            scheme: signal(ThemeMode::System),
            scale_mode: signal(ScaleMode::Fit),
            zoom_factor: signal(1.0),
            rotation_deg: signal(0),
            exposure_ev: signal(0.0),
            slideshow_running: signal(false),
            close_to_tray: signal(false),
            hidden_to_tray: signal(false),
            folder: signal(None),
            index: signal(0),
            total: signal(0),
            file_name: signal(None),
            file_size: signal(None),
            resolution: signal(None),
            raw_line: signal(None),
            hdr_line: signal(None),
            psd_line: signal(None),
            pointer: signal(None),
            drag_last: signal(None),
            pan_offset: signal((0.0, 0.0)),
        }
    }

    // ------------------------------------------------------------------
    // Status / logging
    // ------------------------------------------------------------------

    /// Records a message: the log (e.g. `--log` / RUST_LOG) and the status
    /// bar's last-event text.
    pub fn note(&self, message: impl Into<String>) {
        let message = message.into();
        log::info!(target: "app.action", "{}", message);
        self.status.set(message);
    }

    // ------------------------------------------------------------------
    // OSD view-model
    // ------------------------------------------------------------------

    /// The OSD's current zoom percentage (bucketed by `osd::format_osd_main`).
    pub fn zoom_pct(&self) -> u32 {
        (self.zoom_factor.get() * 100.0).round().clamp(1.0, 100_000.0) as u32
    }

    /// Builds the OSD frame from the signals (reads them reactively).
    pub fn osd_frame(&self) -> OsdFrame {
        let total = self.total.get();
        let index = if total == 0 {
            0
        } else {
            self.index.get().min(total - 1)
        };
        // TODO(tiling): `ImageOsdMode::Tiled` once the loader reports tiled
        // frames; today the placeholder is always `Static`.
        let mode_label = tr(&self.locale, "osd.mode.static");
        OsdFrame {
            current_index: index,
            total_images: total,
            file_name: self.file_name.get(),
            file_size_bytes: self.file_size.get(),
            zoom_pct: self.zoom_pct(),
            scale_mode: self.scale_mode.get(),
            rotation_deg: self.rotation_deg.get(),
            resolution: self.resolution.get(),
            image_mode: ImageOsdMode::Static,
            mode_label,
            raw_line: self.raw_line.get(),
            hdr_line: self.hdr_line.get(),
            psd_line: self.psd_line.get(),
        }
    }

    /// The formatted OSD lines (reads the signals reactively).
    pub fn osd_lines(&self) -> OsdLines {
        format_osd_lines(&self.osd_frame())
    }

    // ------------------------------------------------------------------
    // Input handlers
    // ------------------------------------------------------------------

    /// Key down on the root view (all keys are captured; see `lib.rs`).
    pub fn on_key_event(&self, event: &KeyEvent) {
        log::debug!(
            target: "app.input",
            "key={:?} code={:?} ctrl={} alt={} shift={} cmd={} repeat={} prevented={} composing={}",
            event.key.as_str(),
            event.code.as_str(),
            event.modifiers.ctrl,
            event.modifiers.alt,
            event.modifiers.shift,
            event.modifiers.cmd,
            event.repeat,
            event.default_prevented,
            event.is_composing
        );
        let Some(chord) = KeyChord::from_key_event(event) else {
            return;
        };
        if let Some(action) = default_action(chord) {
            // Only repeated navigation-like keys need repeats; repeating
            // toggle actions (F11, Tab, F1, ...) on key auto-repeat is
            // noise, so toggles ignore repeats.
            if event.repeat && is_toggle(action) {
                return;
            }
            self.dispatch(action);
        } else if event.default_prevented && !event.repeat {
            log::debug!(target: "app.input", "unbound key: {chord}");
        }
    }

    /// Wheel over the canvas: plain wheel navigates, Ctrl zooms, Alt
    /// rotates (the default bindings decide).
    pub fn on_wheel_event(&self, event: &WheelEvent) {
        if self.settings_open.get_untracked() {
            return;
        }
        let Some(chord) = KeyChord::from_wheel(event) else {
            return;
        };
        if let Some(action) = default_action(chord) {
            self.dispatch(action);
        }
    }

    /// Primary button pressed on the canvas: Shift starts a pixel-region
    /// selection (core pending), a plain press starts a pan drag.
    pub fn on_pointer_down(&self, event: &PressEvent) {
        if self.settings_open.get_untracked() {
            return;
        }
        let pos = (event.position.x.0, event.position.y.0);
        self.pointer.set(Some(pos));
        if let Some(chord) = KeyChord::from_mouse(MouseButton::Left, &event.modifiers) {
            if default_action(chord) == Some(AppAction::SelectPixelRegion) {
                self.dispatch(AppAction::SelectPixelRegion);
                return;
            }
        }
        self.drag_last.set(Some(pos));
        log::debug!(target: "app.pointer", "press at ({:.1}, {:.1}) clicks={}", pos.0, pos.1, event.clicks);
    }

    /// Mouse moved over the canvas: updates the pointer readout, and pans
    /// while a drag is active.
    pub fn on_mouse_move(&self, event: &MouseEvent) {
        let pos = (event.position.x.0, event.position.y.0);
        self.pointer.set(Some(pos));
        let Some(last) = self.drag_last.get_untracked() else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            // The release went somewhere we did not hear (no pointer
            // capture across the window edge): end the drag here.
            self.drag_last.set(None);
            return;
        }
        let (dx, dy) = (pos.0 - last.0, pos.1 - last.1);
        if dx != 0.0 || dy != 0.0 {
            self.pan_offset.update(|p| {
                p.0 += dx;
                p.1 += dy;
            });
            self.drag_last.set(Some(pos));
        }
    }

    /// The press ended (inside or outside the canvas).
    pub fn on_pointer_up(&self, event: &PressEvent) {
        if self.drag_last.get_untracked().is_some() {
            let (pan_x, pan_y) = self.pan_offset.get_untracked();
            log::debug!(
                target: "app.pointer",
                "release at ({:.1}, {:.1}), pan=({pan_x:.1}, {pan_y:.1})",
                event.position.x.0,
                event.position.y.0
            );
        }
        self.drag_last.set(None);
    }

    /// A completed left click on the canvas.
    pub fn on_click(&self, event: &PressEvent) {
        if self.settings_open.get_untracked() {
            // Upstream: a left click outside the panel closes settings.
            self.dispatch(AppAction::ToggleSettings);
            return;
        }
        if event.clicks >= 2 {
            self.note(format!("double-click at ({:.0}, {:.0})", event.position.x.0, event.position.y.0));
        }
    }

    /// Secondary click on the canvas: native popup menu at the pointer.
    pub fn on_context_menu(&self, event: &ContextMenuEvent) {
        self.open_context_menu(event.page_position);
    }

    fn open_context_menu(&self, at: nsh_core::geometry::Point<nsh_core::geometry::Points>) {
        let menu_label = |key: &str| tr(&self.locale, key);
        let stub = |key: &str| {
            let state = self.clone();
            let label = tr(&state.locale, key);
            MenuItem::new(label.clone()).on_select(move || {
                state.note(format!("unimplemented action: {label}"));
            })
        };
        let rotate_ccw = {
            let state = self.clone();
            MenuItem::new(menu_label("ctx.rotate_ccw")).on_select(move || {
                state.dispatch(AppAction::RotateCCW);
            })
        };
        let rotate_cw = {
            let state = self.clone();
            MenuItem::new(menu_label("ctx.rotate_cw")).on_select(move || {
                state.dispatch(AppAction::RotateCW);
            })
        };
        let fullscreen = {
            let state = self.clone();
            let label = tr(&state.locale, "ctx.fullscreen_enter");
            MenuItem::new(label).on_select(move || {
                state.dispatch(AppAction::ToggleFullscreen);
            })
        };
        let quit_item = {
            let state = self.clone();
            MenuItem::new(menu_label("tray.quit")).on_select(move || {
                state.quit_app("Quit (context menu)");
            })
        };
        let items = vec![
            stub("ctx.copy_path"),
            stub("ctx.copy_file"),
            stub("ctx.view_exif"),
            stub("ctx.view_xmp"),
            MenuItem::separator(),
            rotate_ccw,
            rotate_cw,
            stub("btn.set_wallpaper"),
            stub("ctx.print_full"),
            MenuItem::separator(),
            fullscreen,
            MenuItem::separator(),
            quit_item,
        ];
        drop(popup_menu_at(items, at));
    }

    // ------------------------------------------------------------------
    // Dispatch
    // ------------------------------------------------------------------

    /// Performs `action` (or logs that it is not ported yet).
    pub fn dispatch(&self, action: AppAction) {
        match action {
            AppAction::ToggleFullscreen => {
                let next = !self.fullscreen.get_untracked();
                self.set_fullscreen(next);
            }
            AppAction::ExitFullscreen => {
                if self.settings_open.get_untracked() {
                    self.settings_open.set(false);
                    self.note("Settings panel closed (Esc)");
                } else if self.fullscreen.get_untracked() {
                    self.set_fullscreen(false);
                } else {
                    self.note("Esc: nothing to exit");
                }
            }
            AppAction::ToggleOSD => {
                let next = !self.osd_visible.get_untracked();
                self.osd_visible.set(next);
                self.note(format!("OSD {}", if next { "shown" } else { "hidden" }));
            }
            AppAction::ToggleSettings => {
                let next = !self.settings_open.get_untracked();
                self.settings_open.set(next);
                self.note(format!(
                    "Settings panel {}",
                    if next { "opened" } else { "closed" }
                ));
            }
            AppAction::ZoomIn => self.zoom_by(ZOOM_STEP),
            AppAction::ZoomOut => self.zoom_by(1.0 / ZOOM_STEP),
            AppAction::ZoomReset => {
                self.zoom_factor.set(1.0);
                self.pan_offset.set((0.0, 0.0));
                self.note("Zoom reset → 100%");
                crate::canvas::wake(&self.bridge);
            }
            AppAction::ToggleScaleMode => {
                let next = self.scale_mode.get_untracked().toggled();
                self.scale_mode.set(next);
                self.zoom_factor.set(1.0);
                self.pan_offset.set((0.0, 0.0));
                self.note(format!(
                    "Scale mode → {}",
                    crate::osd::scale_mode_label(next)
                ));
                crate::canvas::wake(&self.bridge);
            }
            AppAction::RotateCW => self.rotate_by(90),
            AppAction::RotateCCW => self.rotate_by(270),
            AppAction::HdrExposureUp => self.adjust_exposure(EXPOSURE_STEP_EV),
            AppAction::HdrExposureDown => self.adjust_exposure(-EXPOSURE_STEP_EV),
            AppAction::PickDirectory => self.pick_directory(),
            AppAction::ToggleTray => self.hide_to_tray("Minimize to tray"),
            AppAction::Quit => self.quit_app("Quit"),
            AppAction::ToggleAutoSwitch => {
                let next = !self.slideshow_running.get_untracked();
                self.slideshow_running.set(next);
                self.note(format!(
                    "Slideshow {} (timer arrives with the viewer core)",
                    if next { "running" } else { "paused" }
                ));
            }
            // Viewer-core actions not ported in the shell wave: log them and
            // leave the seam open (loader/scanner/dialogs/music arrive later).
            AppAction::Next
            | AppAction::Prev
            | AppAction::First
            | AppAction::Last
            | AppAction::Delete
            | AppAction::PermanentDelete
            | AppAction::Print
            | AppAction::ToggleGoto
            | AppAction::RefreshFileList
            | AppAction::SelectPixelRegion
            | AppAction::CopyTo
            | AppAction::CutTo
            | AppAction::ToggleDirectoryTreeNav
            | AppAction::MusicPrev
            | AppAction::MusicPlayPause
            | AppAction::MusicNext => {
                self.note(format!("unimplemented action: {}", action.name()));
            }
        }
    }

    fn zoom_by(&self, factor: f32) {
        let next = (self.zoom_factor.get_untracked() * factor).clamp(ZOOM_FACTOR_MIN, ZOOM_FACTOR_MAX);
        self.zoom_factor.set(next);
        self.note(format!("Zoom → {}%", self.zoom_pct()));
        // TODO(render): push the view transform (`RenderCmd::SetView` once
        // `siv-render` defines it).
    }

    fn rotate_by(&self, delta: i32) {
        let next = (self.rotation_deg.get_untracked() + delta).rem_euclid(360);
        self.rotation_deg.set(next);
        self.note(format!("Rotate → {next}°"));
    }

    fn adjust_exposure(&self, delta_ev: f32) {
        let next = (self.exposure_ev.get_untracked() + delta_ev).clamp(-EXPOSURE_LIMIT_EV, EXPOSURE_LIMIT_EV);
        self.exposure_ev.set(next);
        self.note(format!("Exposure → {next:+.1} EV"));
    }

    // ------------------------------------------------------------------
    // Window / tray / dialogs / theme / language
    // ------------------------------------------------------------------

    /// Puts the main window in or out of full screen.
    pub fn set_fullscreen(&self, on: bool) {
        self.fullscreen.set(on);
        self.window
            .set_mode(if on { WindowMode::FullScreen } else { WindowMode::Normal });
        self.note(format!("Fullscreen {}", if on { "on" } else { "off" }));
    }

    /// The platform reports the window's mode changed (also covers native
    /// transitions): keep `fullscreen` in sync without echoing a command.
    pub fn sync_fullscreen_from_platform(&self, on: bool) {
        if self.fullscreen.get_untracked() != on {
            self.fullscreen.set(on);
            self.note(format!(
                "Fullscreen {} (platform)",
                if on { "on" } else { "off" }
            ));
        }
    }

    /// The user pressed the close button / Alt+F4 (the window has
    /// `close_on_press(false)`, so it stays open until we decide).
    pub fn on_close_requested(&self) {
        if self.close_to_tray.get_untracked() {
            self.hide_to_tray("Minimized to tray on close");
        } else {
            self.quit_app("Quit (window close)");
        }
    }

    /// Hides the main window to the tray.
    pub fn hide_to_tray(&self, why: &str) {
        self.window.hide();
        self.hidden_to_tray.set(true);
        self.note(why);
    }

    /// Brings the main window back from the tray and gives the root view the
    /// keyboard focus again.
    pub fn show_main_window(&self) {
        self.window.show();
        self.window.focus();
        self.hidden_to_tray.set(false);
        self.root_ref.focus();
        self.note("Show main window");
    }

    /// Opens the settings panel (tray "Settings" item).
    pub fn open_settings(&self) {
        self.show_main_window();
        if !self.settings_open.get_untracked() {
            self.settings_open.set(true);
        }
        self.note("Settings panel opened (tray)");
    }

    /// Ends the app.
    pub fn quit_app(&self, why: &str) {
        log::info!(target: "app.action", "{why}");
        self.status.set(why.to_string());
        quit();
    }

    /// Shows the native folder picker asynchronously and stores the chosen
    /// directory (the scanner arrives with the core role).
    pub fn pick_directory(&self) {
        let state = self.clone();
        let title = tr(&self.locale, "section.directory");
        self.note("Choosing a folder…");
        spawn(async move {
            // TODO(core): hand the chosen folder to the scanner / viewer core.
            match file_dialog().title(title).open_folder().await {
                Ok(Some(path)) => {
                    let shown = path.to_string_lossy().into_owned();
                    state.folder.set(Some(shown.clone()));
                    state.note(format!("Folder chosen: {shown}"));
                }
                Ok(None) => state.note("Folder picker cancelled"),
                Err(err) => state.note(format!("Folder picker failed: {err}")),
            }
        });
    }

    /// Switches the UI language: rust-i18n, NSH's i18n and the `locale`
    /// signal that reactive text reads.
    pub fn set_language(&self, tag: &str) {
        let tag = crate::i18n::apply_locale(tag);
        self.locale.set(tag);
        self.note(format!("Language → {tag}"));
    }

    /// Switches dark / light / follow-system.
    pub fn set_scheme(&self, scheme: ThemeMode) {
        self.scheme.set(scheme);
        nsh_core::element::set_color_scheme(scheme.appearance());
        self.note(format!("Theme → {:?}", scheme));
        crate::canvas::wake(&self.bridge);
    }

    /// Applies the startup language and theme (cheap: no I/O).
    pub fn apply_initial_preferences(&self) {
        let tag = self.locale.get_untracked();
        crate::i18n::apply_locale(tag);
        nsh_core::element::set_color_scheme(self.scheme.get_untracked().appearance());
    }

    /// Handles a command line passed by a first or later launch: takes the
    /// first path-looking argument and logs what would be opened.
    pub fn handle_launch_args(&self, args: &[String], cwd: &str, source: &str) {
        for arg in args {
            if arg.starts_with('-') {
                continue;
            }
            let path = std::path::Path::new(arg);
            let full = if path.is_absolute() {
                path.to_path_buf()
            } else if cwd.is_empty() {
                path.to_path_buf()
            } else {
                std::path::Path::new(cwd).join(path)
            };
            let kind = if full.is_dir() {
                "folder"
            } else if full.is_file() {
                "file"
            } else {
                "path"
            };
            let shown = full.to_string_lossy().into_owned();
            self.note(format!("Open request ({source}) {kind}: {shown}"));
            // TODO(core): a folder goes to the scanner, a file to the viewer
            // (and its directory becomes the gallery unless configured not to).
            return;
        }
        // Flags only: nothing to open.
        if !args.is_empty() {
            self.note(format!("Launch ({source}): {}", args.join(" ")));
        }
    }
}

/// Toggle-like actions ignore key auto-repeat; navigation-like ones do not.
fn is_toggle(action: AppAction) -> bool {
    matches!(
        action,
        AppAction::ToggleFullscreen
            | AppAction::ToggleSettings
            | AppAction::ToggleOSD
            | AppAction::ToggleScaleMode
            | AppAction::ToggleAutoSwitch
            | AppAction::ToggleTray
            | AppAction::PickDirectory
            | AppAction::Quit
            | AppAction::Print
            | AppAction::CopyTo
            | AppAction::CutTo
            | AppAction::ToggleGoto
            | AppAction::RefreshFileList
            | AppAction::ToggleDirectoryTreeNav
            | AppAction::Delete
            | AppAction::PermanentDelete
    )
}
