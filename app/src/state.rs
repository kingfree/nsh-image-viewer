// SPDX-License-Identifier: GPL-3.0-only
//! Shell state (signals) and the central `AppAction` dispatch.
//!
//! Wave 2: the headless `ViewerCore` (in `viewer.rs`) owns the file list,
//! loading, view transform and GPU command queue; this module mirrors its
//! snapshot into fine-grained signals and turns user input into
//! `ViewerCommand`s. Handlers stay light: mutate signals, send a command or
//! start async work — no decoding, scanning, YAML or file I/O here.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use nsh_core::desktop::WindowMode;
use nsh_core::element::desktop::{MenuItem, WindowRef, popup_menu_at, quit};
use nsh_core::element::{
    Appearance, ContextMenuEvent, ElementRef, KeyEvent, MouseButton, MouseEvent, PressEvent,
    Signal, WheelEvent, file_dialog, signal, spawn,
};
use siv_core::settings::Settings;
use siv_core::theme::AppTheme;
use siv_viewer::{CanvasMetrics, HdrInfo, LoadingStage, ViewerCommand, ViewerCore};
use tokio::sync::mpsc::UnboundedSender;

use crate::actions::AppAction;
use crate::canvas::CanvasBridge;
use crate::i18n::tr;
use crate::keys::{KeyChord, default_action};
use crate::osd::{ImageOsdMode, OsdFrame, OsdLines, ScaleMode, format_osd_lines};
use crate::viewer::PersistState;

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

    /// Upstream settings value → shell theme choice.
    pub fn from_app_theme(theme: AppTheme) -> Self {
        match theme {
            AppTheme::Dark => ThemeMode::Dark,
            AppTheme::Light => ThemeMode::Light,
            AppTheme::System => ThemeMode::System,
        }
    }

    /// Shell theme choice → upstream settings value.
    pub fn to_app_theme(self) -> AppTheme {
        match self {
            ThemeMode::Dark => AppTheme::Dark,
            ThemeMode::Light => AppTheme::Light,
            ThemeMode::System => AppTheme::System,
        }
    }
}

/// Which timer slot an animation / slideshow / transition timeout uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerKind {
    Animation,
    Slideshow,
    Transition,
}

/// Generation counters that invalidate stale timers when a deadline moves.
#[derive(Clone, Default)]
pub struct Timers {
    animation: Rc<Cell<u64>>,
    slideshow: Rc<Cell<u64>>,
    transition: Rc<Cell<u64>>,
}

impl Timers {
    pub fn slot(&self, kind: TimerKind) -> &Rc<Cell<u64>> {
        match kind {
            TimerKind::Animation => &self.animation,
            TimerKind::Slideshow => &self.slideshow,
            TimerKind::Transition => &self.transition,
        }
    }
}

/// The application shell's state: fine-grained signals shared by every
/// view and handler through cheap clones, plus the engine-thread viewer.
#[derive(Clone)]
pub struct AppState {
    /// Renderer seam (see `canvas.rs`); one bridge per canvas view.
    pub bridge: CanvasBridge,
    /// The main window (`current_window()` while its content is built).
    pub window: WindowRef,
    /// The keyboard-focusable root view, refocused when the window returns
    /// from the tray.
    pub root_ref: ElementRef,
    /// Latest GPU-view layout size (physical pixels + pixels per point).
    pub canvas_metrics: Rc<Cell<Option<CanvasMetrics>>>,
    /// The headless viewer controller (created once settings finished
    /// loading off the engine thread; engine thread only).
    pub viewer: Rc<RefCell<Option<ViewerCore>>>,
    /// Wakes the engine-thread pump task (worker threads + handlers send).
    pub wake_tx: UnboundedSender<()>,
    /// Paths from launch args / dialogs that arrived before the viewer was
    /// ready.
    pub pending_paths: Rc<RefCell<Vec<PathBuf>>>,
    /// Timer generations.
    pub timers: Timers,
    /// Settings save channel (background YAML writer).
    pub saver: Option<Sender<Settings>>,
    /// Last viewer-side persisted-settings key (avoids redundant saves).
    pub persist: Rc<RefCell<PersistState>>,

    // --- Shell settings mirrored from `siv_settings.yaml`.
    /// Recursive directory scan (applies to later OpenFolder commands).
    pub recursive: Signal<bool>,
    pub last_image_dir: Rc<RefCell<Option<PathBuf>>>,
    pub last_viewed_image: Rc<RefCell<Option<PathBuf>>>,

    // --- UI state.
    /// Current UI language (one of `i18n::LOCALES`' tags).
    pub locale: Signal<&'static str>,
    /// Last shell note, shown in the status bar when nothing more urgent
    /// (error / scanning / loading) applies.
    pub status: Signal<String>,
    /// OSD visibility (Tab toggles it, settings own its default).
    pub osd_visible: Signal<bool>,
    /// Whether the main window is full screen.
    pub fullscreen: Signal<bool>,
    /// Whether the settings panel is open (placeholder until the UI role
    /// brings the real settings pages).
    pub settings_open: Signal<bool>,
    /// Theme choice.
    pub scheme: Signal<ThemeMode>,
    /// "Minimize to tray on close" (upstream default: false).
    pub close_to_tray: Signal<bool>,
    /// The main window is hidden to the tray.
    pub hidden_to_tray: Signal<bool>,
    /// Current folder shown in the status bar.
    pub folder: Signal<Option<String>>,

    // --- Viewer snapshot mirror (`ViewerSnapshot` → signals).
    pub file_name: Signal<Option<String>>,
    pub file_path: Signal<Option<String>>,
    pub index: Signal<usize>,
    pub position: Signal<usize>,
    pub total: Signal<usize>,
    pub file_size: Signal<Option<u64>>,
    pub resolution: Signal<Option<(u32, u32)>>,
    pub zoom_percent: Signal<u32>,
    pub zoom_factor: Signal<f32>,
    pub scale_mode: Signal<ScaleMode>,
    pub rotation_deg: Signal<i32>,
    pub exposure_ev: Signal<f32>,
    pub hdr: Signal<Option<HdrInfo>>,
    /// RAW line placeholder (the round-1 viewer snapshot has no RAW info).
    pub raw_line: Signal<Option<String>>,
    /// PSD line placeholder (the round-1 viewer snapshot has no PSD info).
    pub psd_line: Signal<Option<String>>,
    pub stage: Signal<LoadingStage>,
    pub error: Signal<Option<String>>,
    pub scanning: Signal<bool>,
    pub refresh_scanning: Signal<bool>,
    pub slideshow_running: Signal<bool>,

    // --- Pointer (for pan / pixel inspector).
    /// Pointer position in canvas points (view-local).
    pub pointer: Signal<Option<(f32, f32)>>,
    /// Last pointer position of an active pan drag.
    pub drag_last: Signal<Option<(f32, f32)>>,
}

impl AppState {
    pub fn new(
        window: WindowRef,
        bridge: CanvasBridge,
        root_ref: ElementRef,
        locale: Signal<&'static str>,
        wake_tx: UnboundedSender<()>,
        saver: Option<Sender<Settings>>,
    ) -> Self {
        let status = tr(&locale, "status.open_dir_hint");
        Self {
            bridge,
            window,
            root_ref,
            canvas_metrics: Rc::new(Cell::new(None)),
            viewer: Rc::new(RefCell::new(None)),
            wake_tx,
            pending_paths: Rc::new(RefCell::new(Vec::new())),
            timers: Timers::default(),
            saver,
            persist: Rc::new(RefCell::new(PersistState::default())),
            recursive: signal(false),
            last_image_dir: Rc::new(RefCell::new(None)),
            last_viewed_image: Rc::new(RefCell::new(None)),
            locale,
            status: signal(status),
            osd_visible: signal(true),
            fullscreen: signal(false),
            settings_open: signal(false),
            scheme: signal(ThemeMode::System),
            close_to_tray: signal(false),
            hidden_to_tray: signal(false),
            folder: signal(None),
            file_name: signal(None),
            file_path: signal(None),
            index: signal(0),
            position: signal(0),
            total: signal(0),
            file_size: signal(None),
            resolution: signal(None),
            zoom_percent: signal(100),
            zoom_factor: signal(1.0),
            scale_mode: signal(ScaleMode::Fit),
            rotation_deg: signal(0),
            exposure_ev: signal(0.0),
            hdr: signal(None),
            raw_line: signal(None),
            psd_line: signal(None),
            stage: signal(LoadingStage::Idle),
            error: signal(None),
            scanning: signal(false),
            refresh_scanning: signal(false),
            slideshow_running: signal(false),
            pointer: signal(None),
            drag_last: signal(None),
        }
    }

    // ------------------------------------------------------------------
    // Status / logging
    // ------------------------------------------------------------------

    /// Records a shell note: the log (e.g. `--log` / RUST_LOG) and the
    /// status bar's fallback text when no error/scan/loading is active.
    pub fn note(&self, message: impl Into<String>) {
        let message = message.into();
        log::info!(target: "app.action", "{}", message);
        self.status.set(message);
    }

    // ------------------------------------------------------------------
    // OSD view-model
    // ------------------------------------------------------------------

    /// The OSD's current zoom percentage (already in physical-pixel terms
    /// from the viewer; `osd::format_osd_main` buckets it to 5% steps).
    pub fn zoom_pct(&self) -> u32 {
        self.zoom_percent.get()
    }

    /// Builds the OSD frame from the signals (reads them reactively).
    pub fn osd_frame(&self) -> OsdFrame {
        let total = self.total.get();
        let index = if total == 0 {
            0
        } else {
            self.index.get().min(total - 1)
        };
        // TODO(tiling): `ImageOsdMode::Tiled` once the viewer snapshot
        // exposes the tiled image mode.
        let mode_label = tr(&self.locale, "osd.mode.static");
        let hdr_line = self
            .hdr
            .get()
            .as_ref()
            .and_then(|hdr| format_hdr_line(&self.locale, hdr));
        OsdFrame {
            current_index: index,
            total_images: total,
            file_name: self.file_name.get(),
            file_size_bytes: self.file_size.get(),
            zoom_pct: self.zoom_percent.get(),
            scale_mode: self.scale_mode.get(),
            rotation_deg: self.rotation_deg.get(),
            resolution: self.resolution.get(),
            image_mode: ImageOsdMode::Static,
            mode_label,
            raw_line: self.raw_line.get(),
            hdr_line,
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
            // Toggles ignore key auto-repeat; navigation-like keys repeat.
            if event.repeat && is_toggle(action) {
                return;
            }
            self.dispatch(action);
        }
    }

    /// Wheel over the canvas: plain wheel navigates, Ctrl zooms, Alt
    /// rotates (the default bindings decide; the viewer zooms about centre).
    pub fn on_wheel_event(&self, event: &WheelEvent) {
        if self.settings_open.get_untracked() {
            return;
        }
        let chord = KeyChord::from_wheel(event);
        log::debug!(
            target: "app.input",
            "wheel delta={:?} ctrl={} alt={} shift={} cmd={} chord={:?}",
            event.delta, event.modifiers.ctrl, event.modifiers.alt, event.modifiers.shift, event.modifiers.cmd, chord
        );
        let Some(chord) = chord else {
            return;
        };
        if let Some(action) = default_action(chord) {
            self.dispatch(action);
        }
    }

    /// Whether a drag should pan the image: 1:1 mode, or fit mode zoomed in
    /// past fit (the image can be larger than the canvas).
    fn can_pan(&self) -> bool {
        self.scale_mode.get_untracked() == ScaleMode::OneToOne
            || self.zoom_factor.get_untracked() > 1.0 + 1e-3
    }

    /// Primary button pressed on the canvas: Shift starts a pixel-region
    /// selection (core pending); otherwise start a pan drag when the image
    /// can move.
    pub fn on_pointer_down(&self, event: &PressEvent) {
        if self.settings_open.get_untracked() {
            return;
        }
        // View-local points; the viewer's `PanBy` takes logical points too.
        let pos = (event.position.x.0, event.position.y.0);
        self.pointer.set(Some(pos));
        if let Some(chord) = KeyChord::from_mouse(MouseButton::Left, &event.modifiers) {
            if default_action(chord) == Some(AppAction::SelectPixelRegion) {
                self.dispatch(AppAction::SelectPixelRegion);
                return;
            }
        }
        if self.can_pan() {
            self.drag_last.set(Some(pos));
        } else {
            self.drag_last.set(None);
        }
        log::debug!(
            target: "app.pointer",
            "press at ({:.1}, {:.1}) clicks={} pan={}",
            pos.0,
            pos.1,
            event.clicks,
            self.drag_last.get_untracked().is_some()
        );
    }

    /// Mouse moved over the canvas: updates the pointer readout, and pans
    /// the view with `ViewerCommand::PanBy` while a drag is active. NSH has
    /// no pointer capture, so a move whose `pressed_button` is no longer the
    /// left button (the release happened outside the window) ends the drag.
    pub fn on_mouse_move(&self, event: &MouseEvent) {
        let pos = (event.position.x.0, event.position.y.0);
        self.pointer.set(Some(pos));
        let Some(last) = self.drag_last.get_untracked() else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag_last.set(None);
            return;
        }
        let (dx, dy) = (pos.0 - last.0, pos.1 - last.1);
        if dx != 0.0 || dy != 0.0 {
            self.send_command(ViewerCommand::PanBy([dx, dy]));
            self.drag_last.set(Some(pos));
        }
    }

    /// The press ended (inside or outside the canvas).
    pub fn on_pointer_up(&self, event: &PressEvent) {
        self.drag_last.set(None);
        log::debug!(
            target: "app.pointer",
            "release at ({:.1}, {:.1})",
            event.position.x.0,
            event.position.y.0
        );
    }

    /// A completed left click on the canvas.
    pub fn on_click(&self, event: &PressEvent) {
        if self.settings_open.get_untracked() {
            // Upstream: a left click outside the panel closes settings.
            self.dispatch(AppAction::ToggleSettings);
            return;
        }
        if event.clicks >= 2 {
            log::debug!(target: "app.pointer", "double-click at ({:.0}, {:.0})", event.position.x.0, event.position.y.0);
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

    /// Performs `action`: viewer actions become `ViewerCommand`s, shell
    /// actions change signals, the rest log `unimplemented action`.
    pub fn dispatch(&self, action: AppAction) {
        match action {
            AppAction::Next => self.send_command(ViewerCommand::Next),
            AppAction::Prev => self.send_command(ViewerCommand::Prev),
            AppAction::First => self.send_command(ViewerCommand::First),
            AppAction::Last => self.send_command(ViewerCommand::Last),
            AppAction::ZoomIn => self.send_command(ViewerCommand::ZoomIn),
            AppAction::ZoomOut => self.send_command(ViewerCommand::ZoomOut),
            AppAction::ZoomReset => self.send_command(ViewerCommand::ResetZoom),
            AppAction::ToggleScaleMode => self.send_command(ViewerCommand::ToggleScaleMode),
            AppAction::RotateCW => self.send_command(ViewerCommand::RotateCw),
            AppAction::RotateCCW => self.send_command(ViewerCommand::RotateCcw),
            AppAction::HdrExposureUp => {
                self.send_command(ViewerCommand::ExposureUp);
                self.queue_save_settings();
            }
            AppAction::HdrExposureDown => {
                self.send_command(ViewerCommand::ExposureDown);
                self.queue_save_settings();
            }
            AppAction::ToggleAutoSwitch => {
                let enable = !self.slideshow_running.get_untracked();
                self.send_command(ViewerCommand::SetSlideshow(
                    siv_viewer::SetSlideshow::enabled(enable),
                ));
                self.queue_save_settings();
                self.note(format!(
                    "Slideshow {}",
                    if enable { "running" } else { "stopped" }
                ));
            }
            AppAction::RefreshFileList => {
                self.send_command(ViewerCommand::Refresh);
                self.note("Refreshing file list…");
            }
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
                    // Nothing to exit: abandon deferred viewer work (pending
                    // transition, queued tile requests, neighbour loads).
                    self.send_command(ViewerCommand::CancelPending);
                    self.note("Cancelled pending work (Esc)");
                }
            }
            AppAction::ToggleOSD => {
                let next = !self.osd_visible.get_untracked();
                self.osd_visible.set(next);
                self.note(format!("OSD {}", if next { "shown" } else { "hidden" }));
                self.queue_save_settings();
            }
            AppAction::ToggleSettings => {
                let next = !self.settings_open.get_untracked();
                self.settings_open.set(next);
                self.note(format!(
                    "Settings panel {}",
                    if next { "opened" } else { "closed" }
                ));
            }
            AppAction::PickDirectory => self.pick_directory(),
            AppAction::ToggleTray => self.hide_to_tray("Minimize to tray"),
            AppAction::Quit => self.quit_app("Quit"),
            // Actions whose UI/logic arrives in a later wave (goto dialog,
            // file ops, print, pixel inspector, tree, music transport).
            AppAction::Delete
            | AppAction::PermanentDelete
            | AppAction::Print
            | AppAction::ToggleGoto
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

    /// Shows the native folder picker asynchronously; the chosen directory is
    /// opened through the viewer (`OpenFolder`).
    pub fn pick_directory(&self) {
        let state = self.clone();
        let title = tr(&self.locale, "section.directory");
        self.note("Choosing a folder…");
        spawn(async move {
            match file_dialog().title(title).open_folder().await {
                Ok(Some(path)) => state.open_folder(path, "folder picker"),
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
        self.queue_save_settings();
    }

    /// Switches dark / light / follow-system.
    pub fn set_scheme(&self, scheme: ThemeMode) {
        self.scheme.set(scheme);
        nsh_core::element::set_color_scheme(scheme.appearance());
        self.note(format!("Theme → {scheme:?}"));
        self.queue_save_settings();
    }

    /// Toggle "minimize to tray on close".
    pub fn set_close_to_tray(&self, on: bool) {
        self.close_to_tray.set(on);
        self.note(format!("Close to tray: {}", if on { "on" } else { "off" }));
        self.queue_save_settings();
    }

    /// Toggle recursive directory scanning for later opens.
    pub fn set_recursive(&self, on: bool) {
        self.recursive.set(on);
        self.note(format!("Recursive scan: {}", if on { "on" } else { "off" }));
        self.queue_save_settings();
    }

    /// Applies the startup appearance (system) before the saved settings
    /// arrive; `finish_boot` applies the persisted theme and language.
    pub fn apply_initial_preferences(&self) {
        nsh_core::element::set_color_scheme(self.scheme.get_untracked().appearance());
    }
}

/// Formats the HDR OSD line from the viewer's [`HdrInfo`] using upstream's
/// `hdr.osd.*` locale keys, or `None` when the current image has no HDR
/// data. Mirrors `siv_core::hdr::status::hdr_osd_tag_from_parts` (SDR
/// tone-mapped output only this round).
pub fn format_hdr_line(locale: &Signal<&'static str>, hdr: &HdrInfo) -> Option<String> {
    if !hdr.active && !hdr.deferred {
        return None;
    }
    let _ = locale.get();
    let (render, output) = if hdr.active {
        (
            rust_i18n::t!("hdr.render_path.float_plane").into_owned(),
            rust_i18n::t!("hdr.output.sdr_tone_mapped").into_owned(),
        )
    } else {
        (
            rust_i18n::t!("hdr.render_path.sdr_fallback").into_owned(),
            rust_i18n::t!("hdr.output.sdr").into_owned(),
        )
    };
    let tag = match hdr.color_space {
        Some(color) => rust_i18n::t!(
            "hdr.osd.tag_with_color",
            color = color,
            render = render,
            output = output
        )
        .into_owned(),
        None => rust_i18n::t!(
            "hdr.osd.tag_without_color",
            render = render,
            output = output
        )
        .into_owned(),
    };
    let ev = if hdr.exposure_ev.is_finite() {
        hdr.exposure_ev
    } else {
        0.0
    };
    Some(format!("{tag} · {ev:+.1} EV"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_mode_round_trips_app_theme() {
        for mode in [ThemeMode::System, ThemeMode::Dark, ThemeMode::Light] {
            assert_eq!(ThemeMode::from_app_theme(mode.to_app_theme()), mode);
        }
        assert_eq!(ThemeMode::from_app_theme(AppTheme::Dark), ThemeMode::Dark);
        assert_eq!(ThemeMode::Light.to_app_theme(), AppTheme::Light);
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
