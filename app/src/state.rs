// SPDX-License-Identifier: GPL-3.0-only
//! Shell state (signals) and the central `AppAction` dispatch.
//!
//! Wave 2: the headless `ViewerCore` (in `viewer.rs`) owns the file list,
//! loading, view transform and GPU command queue; this module mirrors its
//! snapshot into fine-grained signals and turns user input into
//! `ViewerCommand`s. Handlers stay light: mutate signals, send a command or
//! start async work — no decoding, scanning, YAML or file I/O here.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::Duration;

use nsh_core::desktop::{WindowAttributes, WindowMode};
use nsh_core::element::desktop::{WindowRef, popup_menu_at, quit};
use nsh_core::element::{
    Appearance, ContextMenuEvent, ElementRef, KeyEvent, MouseButton, MouseEvent, Owner,
    PressEvent, Signal, SignalEquals, WheelEvent, file_dialog, set_timeout, signal, signal_with,
    spawn,
};
use siv_core::context_menu::model::{
    ContextMenuConfigFile, default_context_menu_config_file,
};
use siv_core::hotkeys::model::{HotkeyActionId, HotkeyConfigFile, default_hotkey_config_file};
use siv_core::settings::Settings;
use siv_core::theme::AppTheme;
use siv_ui::theme::{Accent, ColorStyle, FontSize, WindowBackdrop};
use siv_viewer::{
    CanvasMetrics, HdrInfo, ImageMode, LoadingStage, PsdInfo, RawInfo, ViewerCommand, ViewerCore,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::actions::AppAction;
use crate::audio::{AudioCommand, AudioRuntime};
use crate::canvas::CanvasBridge;
use crate::context_menu::CtxEditor;
use crate::dialogs::file_assoc::{ExtStatusView, FormatRow};
use crate::dialogs::wallpaper::MonitorView;
use crate::dialogs::{
    AlertAction, AlertState, DialogId, MetaStatus, PixelRegionState, TagView, XmpData,
};
use crate::pixel_inspector::HoverPixel;
use crate::i18n::tr;
use crate::keys::{
    Key, KeyChord, core_chord_string, default_runtime_map, runtime_map_with_music,
};
use crate::osd::{ImageOsdMode, OsdFrame, OsdLines, ScaleMode, format_osd_lines};
use crate::settings_ui::SettingsTab;
use crate::viewer::PersistState;

/// The app's theme choice (upstream `theme: dark | light | system`, plus
/// `dark_gray` ported from VeloFiles).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    System,
    Dark,
    Light,
    DarkGray,
}

impl ThemeMode {
    /// The NSH appearance this choice shows (dark gray renders as dark).
    pub fn appearance(self) -> Appearance {
        match self {
            ThemeMode::System => Appearance::System,
            ThemeMode::Dark | ThemeMode::DarkGray => Appearance::Dark,
            ThemeMode::Light => Appearance::Light,
        }
    }

    /// The siv-ui scheme that renders this choice.
    pub fn to_scheme(self) -> siv_ui::theme::Scheme {
        match self {
            ThemeMode::System => siv_ui::theme::Scheme::System,
            ThemeMode::Dark => siv_ui::theme::Scheme::Dark,
            ThemeMode::Light => siv_ui::theme::Scheme::Light,
            ThemeMode::DarkGray => siv_ui::theme::Scheme::DarkGray,
        }
    }

    /// The label i18n key (upstream `theme.*`).
    pub fn label_key(self) -> &'static str {
        match self {
            ThemeMode::System => "theme.system",
            ThemeMode::Dark => "theme.dark",
            ThemeMode::Light => "theme.light",
            ThemeMode::DarkGray => "theme.dark_gray",
        }
    }

    /// Upstream settings value → shell theme choice.
    pub fn from_app_theme(theme: AppTheme) -> Self {
        match theme {
            AppTheme::Dark => ThemeMode::Dark,
            AppTheme::Light => ThemeMode::Light,
            AppTheme::System => ThemeMode::System,
            AppTheme::DarkGray => ThemeMode::DarkGray,
        }
    }

    /// Shell theme choice → upstream settings value.
    pub fn to_app_theme(self) -> AppTheme {
        match self {
            ThemeMode::Dark => AppTheme::Dark,
            ThemeMode::Light => AppTheme::Light,
            ThemeMode::System => AppTheme::System,
            ThemeMode::DarkGray => AppTheme::DarkGray,
        }
    }

    /// Whether this choice shows the dark palette (for the canvas clear color).
    pub fn is_dark(self) -> bool {
        match self {
            ThemeMode::Dark | ThemeMode::DarkGray => true,
            ThemeMode::Light => false,
            ThemeMode::System => nsh_core::element::dark(),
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
    /// The focusable tree list (embedded sidebar or detached window), focused
    /// when the user clicks in the tree so arrow keys drive it.
    pub tree_list_ref: ElementRef,
    /// The focusable image list below / beside the tree (embedded sidebar or
    /// detached window), focused on a row click so arrows / Enter drive it.
    pub image_list_ref: ElementRef,
    /// Long-lived task owner for workers started from dialog / row listeners.
    /// Plain `spawn` tasks end with the listener's owner (a dialog's `when`
    /// branch is disposed as soon as the dialog closes), so file ops, print
    /// polling and association / wallpaper workers are spawned under this root.
    pub bg_owner: Owner,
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
    /// Background-music service (core player + scan + now-playing signals).
    pub audio: AudioRuntime,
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
    /// Hide the system title bar; the app draws its own auto-revealing title bar.
    pub hide_title_bar: Signal<bool>,
    /// The overlay title bar is currently revealed (pointer at the top edge).
    pub title_bar_visible: Signal<bool>,
    /// The main window is maximized (maximize/restore glyph in the overlay title bar).
    pub window_maximized: Signal<bool>,
    /// Generation of the transient status note (older hide timers are ignored).
    pub note_gen: std::cell::Cell<u64>,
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
    /// Cold-start reveal gate: the main window opens hidden and is revealed
    /// once the launch/resume image has pixels (preview or full), failed, or
    /// there is nothing to load, so it never flashes an empty canvas.
    /// Cleared by `reveal_startup_window` / `show_main_window` / `hide_to_tray`.
    pub startup_reveal_pending: Rc<Cell<bool>>,
    /// The launch/resume opens were issued (armed at the end of `finish_boot`).
    pub startup_reveal_armed: Rc<Cell<bool>>,
    /// The window is parked just off-screen while the first image frame renders.
    pub startup_window_parked: Rc<Cell<bool>>,
    /// The renderer reported a frame that drew the first image.
    pub startup_first_frame_drawn: Rc<Cell<bool>>,
    /// Current folder shown in the status bar.
    pub folder: Signal<Option<String>>,

    // --- Settings document, settings panel, hotkeys and context-menu config.
    /// Full settings document mirrored from `siv_settings.yaml` and edited by
    /// the settings panel (signal_with Never: every update notifies).
    pub settings: Signal<Settings>,
    /// Interface text size in px (12-32) and font family, mirrored to siv-ui.
    pub font_size: Signal<f32>,
    pub font_family: Signal<String>,
    // --- Appearance preferences (ported from VeloFiles' appearance settings).
    /// Follow the OS text scale instead of `font_size`.
    pub font_size_follow_system: Signal<bool>,
    /// Accent color source (system / preset / custom).
    pub accent: Signal<Accent>,
    /// Applied custom accent (`#rrggbb`).
    pub custom_accent: Signal<String>,
    /// Text in the custom hex field (may be invalid while typing).
    pub custom_accent_draft: Signal<String>,
    /// Color style (vibrant / ambient / soft / monochrome).
    pub color_style: Signal<ColorStyle>,
    /// User-selected window backdrop (Mica / Mica Alt / Acrylic / solid).
    pub window_backdrop: Signal<WindowBackdrop>,
    /// Native backdrop currently set on the window (staged transitions).
    pub native_backdrop: Rc<Cell<WindowBackdrop>>,
    /// Whether shell surfaces are translucent over the active backdrop.
    pub surface_translucent: Signal<bool>,
    /// Windows accent color read from the registry (`#rrggbb`), when known.
    pub system_accent_hex: Signal<Option<String>>,
    /// Installed system font families (enumerated on a worker).
    pub system_fonts: Signal<Vec<String>>,
    pub system_fonts_loaded: Signal<bool>,
    pub system_fonts_loading: Signal<bool>,
    /// Font picker expansion + search text (Font & size section).
    pub font_picker_open: Signal<bool>,
    pub font_search: Signal<String>,
    /// Selected settings tab.
    pub settings_tab: Signal<SettingsTab>,
    /// Typed custom font family draft (Font & UI tab).
    pub font_family_draft: Signal<String>,
    /// Persisted hotkey config: applied and draft (Hotkeys tab) copies.
    pub hotkey_config: Signal<HotkeyConfigFile>,
    pub hotkey_draft: Signal<HotkeyConfigFile>,
    pub hotkey_capture: Signal<Option<HotkeyActionId>>,
    pub hotkey_message: Signal<Option<String>>,
    pub hotkey_error: Signal<bool>,
    /// Runtime chord -> action map rebuilt from the validated hotkey config.
    pub hotkey_map: Rc<RefCell<HashMap<KeyChord, AppAction>>>,
    /// Context-menu config: live, draft (Context Menu tab) and inline editor.
    pub ctx_config: Signal<ContextMenuConfigFile>,
    pub ctx_draft: Signal<ContextMenuConfigFile>,
    pub ctx_editor: Signal<Option<CtxEditor>>,
    pub ctx_message: Signal<Option<String>>,
    // --- Modal dialogs and alert state.
    pub dialog: Signal<Option<DialogId>>,
    pub alert: Signal<Option<AlertState>>,
    pub goto_input: Signal<String>,
    pub goto_error: Signal<Option<String>>,
    pub copy_cut_dir: Signal<String>,
    pub copy_cut_overwrite: Signal<bool>,
    pub copy_cut_error: Signal<Option<String>>,
    pub wallpaper_mode: Signal<String>,
    pub wallpaper_target: Signal<String>,
    /// Slideshow "loop at the end" (core slideshow state; not in Settings).
    pub slideshow_loop: Signal<bool>,
    pub pixel_region: Signal<Option<PixelRegionState>>,
    pub exif_data: Signal<Option<Vec<TagView>>>,
    pub exif_status: Signal<MetaStatus>,
    pub xmp_data: Signal<Option<XmpData>>,
    pub xmp_status: Signal<MetaStatus>,
    pub formats: Signal<Vec<FormatRow>>,
    pub assoc_selected: Signal<Vec<String>>,
    pub assoc_touched: Signal<bool>,
    pub assoc_status: Signal<Option<Vec<ExtStatusView>>>,
    pub assoc_busy: Signal<bool>,
    // --- File operations / print / wallpaper backends.
    pub file_op_busy: Signal<bool>,
    pub print_handle: Rc<RefCell<Option<siv_extras::print::PrintHandle>>>,
    pub print_busy: Signal<bool>,
    pub wallpaper_current: Signal<Option<String>>,
    pub wallpaper_monitors: Signal<Vec<MonitorView>>,
    pub wallpaper_busy: Signal<bool>,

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
    /// Image mode of the current asset (OSD tag + pixel inspector notes).
    pub image_mode: Signal<ImageMode>,
    /// RAW diagnostics of the current asset (OSD RAW line).
    pub raw_info: Signal<Option<RawInfo>>,
    /// PSD/PSB diagnostics of the current asset (OSD PSD line).
    pub psd_info: Signal<Option<PsdInfo>>,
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
    /// A local file drag is over the window (shows the drop overlay; see
    /// `drop_target.rs`).
    pub file_drag_active: Signal<bool>,
    /// Generation of the drop being resolved on a blocking worker; a newer
    /// drop makes an older resolution stale.
    pub drop_gen: Rc<Cell<u64>>,
    /// Pan offset mirrored from the viewer snapshot (logical points).
    pub pan: Signal<[f32; 2]>,
    /// Canvas metrics as a reactive signal (the painter overlay reads it).
    pub canvas_layout: Signal<Option<CanvasMetrics>>,
    /// Pixel under the pointer (x, y, sampled RGBA) for the hover readout.
    pub hover_pixel: Signal<Option<HoverPixel>>,
    /// First corner of a Shift+click pixel-region selection (image pixel).
    pub pixel_first: Signal<Option<(u32, u32)>>,
    /// Dimensions of the viewer's pixel source (may be smaller than the
    /// logical snapshot dimensions for RAW bootstrap / HDR fallbacks).
    pub pixel_source_dims: Signal<Option<(u32, u32)>>,
    /// Generation of the open pixel-region extraction (stale workers drop).
    pub pixel_region_gen: Rc<Cell<u64>>,

    // --- Directory tree (siv-tree engine-thread model, see tree_ui.rs).
    /// Embedded sidebar visible (mirrors Settings::show_directory_tree_nav).
    pub tree_open: Signal<bool>,
    /// Embedded sidebar width in points.
    pub tree_width: Signal<f32>,
    /// Keyboard focus is in a tree panel (routes arrows / F5 to the tree).
    pub tree_focused: Signal<bool>,
    /// Latest visible-row snapshot published from the tree model.
    pub tree_snapshot: Signal<Option<siv_tree::TreeSnapshot>>,
    /// Engine-thread tree model (created at startup; worker scans wake the pump).
    pub tree_model: Rc<RefCell<Option<siv_tree::TreeModel>>>,
    /// True while Places or any child scan is loading.
    pub tree_busy: Signal<bool>,
    /// Places / scan error line shown under the header.
    pub tree_error: Signal<Option<String>>,
    /// Divider drag start: (start width, start pointer x in the sidebar row).
    pub tree_drag: Rc<Cell<Option<(f32, f32)>>>,

    // --- Directory-tree image list + thumbnails (tree_list.rs / thumbs.rs).
    /// Selected folder's image rows, sort state, loading / error (see tree_list.rs).
    pub image_list: Signal<crate::tree_list::ImageListState>,
    /// Row index range the virtual list reported as viewable (thumbnail requests).
    pub image_list_visible: Signal<Option<(usize, usize)>>,
    /// Keyboard focus is in the image list (arrows / Enter / F5 drive the list
    /// instead of the folder tree; only while `tree_focused` is also set).
    pub image_list_focused: Signal<bool>,
    /// Generation of the active listing task (stale worker results are dropped).
    pub image_list_gen: Rc<Cell<u64>>,
    /// Bumped whenever a thumbnail lands in the cache (rows rebuild reactively).
    pub thumb_rev: Signal<u64>,
    /// Engine-side thumbnail hub: worker pool + bounded LRU cache.
    pub thumbs: Rc<RefCell<crate::thumbs::ThumbHub>>,

    // --- Directory browser navigation bar + file-system watch (browser_nav.rs / browser_watch.rs).
    /// Back / forward history of visited folders (see `browser_nav.rs`).
    pub nav_history: Rc<RefCell<siv_browser::NavHistory>>,
    /// Bumped when the history changes (Back / Forward button availability).
    pub nav_rev: Signal<u64>,
    /// The address bar path input is in inline edit mode.
    pub nav_editing: Signal<bool>,
    /// Text currently in the path input.
    pub nav_draft: Signal<String>,
    /// Selection range of the path input (char indices; select-all when editing starts).
    pub nav_select: Signal<(u32, u32)>,
    /// Autocomplete suggestions for the current draft (worker-scanned).
    pub nav_suggestions: Signal<Rc<[siv_browser::PathSuggestion]>>,
    /// Highlighted suggestion index (-1 = none / typed text wins).
    pub nav_suggest_index: Signal<i32>,
    /// Generation of the active autocomplete scan (stale scans are dropped).
    pub nav_draft_gen: Rc<Cell<u64>>,
    /// Validation error of the last committed path draft.
    pub nav_error: Signal<Option<String>>,
    /// Folder watcher of the currently shown folder (stopped when the folder changes).
    pub watch: Rc<RefCell<Option<siv_browser::watch::DirWatcher>>>,
    /// Folder the watcher was started for.
    pub watch_dir: Rc<RefCell<Option<PathBuf>>>,
    /// Set by the watcher worker thread when the kernel reports a change.
    pub watch_dirty: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Coalesce / debounce state of pending file-system changes.
    pub watch_debounce: Rc<RefCell<siv_browser::watch::WatchDebounce>>,
    /// Token of the armed debounce timer (stale timers are ignored).
    pub watch_timer: Rc<Cell<u64>>,

    // --- In-app updater (updater.rs).
    /// Update phase, available version/notes, progress and pending download.
    pub updater: crate::updater::UpdaterRuntime,
}

impl AppState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        window: WindowRef,
        bridge: CanvasBridge,
        root_ref: ElementRef,
        tree_list_ref: ElementRef,
        image_list_ref: ElementRef,
        locale: Signal<&'static str>,
        wake_tx: UnboundedSender<()>,
        saver: Option<Sender<Settings>>,
    ) -> Self {
        let status = tr(&locale, "status.open_dir_hint");
        let (bg_owner, ()) = nsh_core::element::create_root(|| {});
        // Thumbnail hub (2 decode workers + LRU); workers wake the engine pump.
        let thumbs = {
            let tx = wake_tx.clone();
            let wake: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || {
                let _ = tx.send(());
            });
            Self::new_thumb_hub(wake)
        };
        Self {
            bridge,
            window,
            root_ref,
            tree_list_ref,
            image_list_ref,
            bg_owner,
            canvas_metrics: Rc::new(Cell::new(None)),
            viewer: Rc::new(RefCell::new(None)),
            wake_tx,
            pending_paths: Rc::new(RefCell::new(Vec::new())),
            timers: Timers::default(),
            saver,
            audio: AudioRuntime::new(),
            persist: Rc::new(RefCell::new(PersistState::default())),
            recursive: signal(false),
            last_image_dir: Rc::new(RefCell::new(None)),
            last_viewed_image: Rc::new(RefCell::new(None)),
            locale,
            status: signal(status),
            osd_visible: signal(true),
            hide_title_bar: signal(false),
            title_bar_visible: signal(false),
            window_maximized: signal(false),
            note_gen: std::cell::Cell::new(0),
            fullscreen: signal(false),
            settings_open: signal(false),
            scheme: signal(ThemeMode::System),
            close_to_tray: signal(false),
            hidden_to_tray: signal(false),
            startup_reveal_pending: Rc::new(Cell::new(false)),
            startup_reveal_armed: Rc::new(Cell::new(false)),
            startup_window_parked: Rc::new(Cell::new(false)),
            startup_first_frame_drawn: Rc::new(Cell::new(false)),
            folder: signal(None),
            settings: signal_with(Settings::default(), SignalEquals::Never),
            font_size: signal(siv_core::settings::Settings::default().font_size),
            font_family: signal(siv_core::settings::Settings::default().font_family),
            font_size_follow_system: signal(false),
            accent: signal(Accent::System),
            custom_accent: signal(siv_ui::theme::DEFAULT_CUSTOM_ACCENT_HEX.to_string()),
            custom_accent_draft: signal(siv_ui::theme::DEFAULT_CUSTOM_ACCENT_HEX.to_string()),
            color_style: signal(ColorStyle::Vibrant),
            window_backdrop: signal(WindowBackdrop::None),
            native_backdrop: Rc::new(Cell::new(WindowBackdrop::None)),
            surface_translucent: signal(false),
            system_accent_hex: signal(None),
            system_fonts: signal(Vec::new()),
            system_fonts_loaded: signal(false),
            system_fonts_loading: signal(false),
            font_picker_open: signal(false),
            font_search: signal(String::new()),
            settings_tab: signal(SettingsTab::Library),
            font_family_draft: signal(String::new()),
            hotkey_config: signal(default_hotkey_config_file()),
            hotkey_draft: signal(default_hotkey_config_file()),
            hotkey_capture: signal(None),
            hotkey_message: signal(None),
            hotkey_error: signal(false),
            hotkey_map: Rc::new(RefCell::new(default_runtime_map())),
            ctx_config: signal(default_context_menu_config_file()),
            ctx_draft: signal(default_context_menu_config_file()),
            ctx_editor: signal(None),
            ctx_message: signal(None),
            dialog: signal(None),
            alert: signal(None),
            goto_input: signal(String::new()),
            goto_error: signal(None),
            copy_cut_dir: signal(String::new()),
            copy_cut_overwrite: signal(false),
            copy_cut_error: signal(None),
            wallpaper_mode: signal("crop".to_string()),
            wallpaper_target: signal("all".to_string()),
            wallpaper_current: signal(None),
            wallpaper_monitors: signal(Vec::new()),
            wallpaper_busy: signal(false),
            file_op_busy: signal(false),
            print_handle: Rc::new(RefCell::new(None)),
            print_busy: signal(false),
            slideshow_loop: signal(true),
            pixel_region: signal(None),
            exif_data: signal(None),
            exif_status: signal(MetaStatus::Idle),
            xmp_data: signal(None),
            xmp_status: signal(MetaStatus::Idle),
            formats: signal(Vec::new()),
            assoc_selected: signal(Vec::new()),
            assoc_touched: signal(false),
            assoc_status: signal(None),
            assoc_busy: signal(false),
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
            image_mode: signal(ImageMode::Static),
            raw_info: signal(None),
            psd_info: signal(None),
            stage: signal(LoadingStage::Idle),
            error: signal(None),
            scanning: signal(false),
            refresh_scanning: signal(false),
            slideshow_running: signal(false),
            pointer: signal(None),
            drag_last: signal(None),
            file_drag_active: signal(false),
            drop_gen: Rc::new(Cell::new(0)),
            pan: signal([0.0, 0.0]),
            canvas_layout: signal(None),
            hover_pixel: signal(None),
            pixel_first: signal(None),
            pixel_source_dims: signal(None),
            pixel_region_gen: Rc::new(Cell::new(0)),
            tree_open: signal(false),
            tree_width: signal(crate::tree_ui::TREE_WIDTH_DEFAULT),
            tree_focused: signal(false),
            tree_snapshot: signal(None),
            tree_model: Rc::new(RefCell::new(None)),
            tree_busy: signal(false),
            tree_error: signal(None),
            tree_drag: Rc::new(Cell::new(None)),
            image_list: signal(crate::tree_list::ImageListState::default()),
            image_list_visible: signal(None),
            image_list_focused: signal(false),
            image_list_gen: Rc::new(Cell::new(0)),
            thumb_rev: signal(0),
            thumbs,
            nav_history: crate::browser_watch::new_nav_history(),
            nav_rev: signal(0),
            nav_editing: signal(false),
            nav_draft: signal(String::new()),
            nav_select: signal((0, 0)),
            nav_suggestions: signal(Rc::from(Vec::new())),
            nav_suggest_index: signal(-1),
            nav_draft_gen: Rc::new(Cell::new(0)),
            nav_error: signal(None),
            watch: Rc::new(RefCell::new(None)),
            watch_dir: Rc::new(RefCell::new(None)),
            watch_dirty: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            watch_debounce: Rc::new(RefCell::new(siv_browser::watch::WatchDebounce::new())),
            watch_timer: Rc::new(Cell::new(0)),
            updater: crate::updater::UpdaterRuntime::new(),
        }
    }

    /// Spawns an engine-thread background task under the app's long-lived owner,
    /// so it keeps running after the dialog / row that started it unmounts.
    /// Use this for every worker started from a dialog button, menu item or row
    /// listener (file ops, drain loops, registry / wallpaper / metadata reads).
    pub fn spawn_task<F>(&self, future: F)
    where
        F: std::future::Future<Output = ()> + 'static,
    {
        let owner = self.bg_owner;
        owner.run(|| {
            let _ = spawn(future);
        });
    }

    /// Schedules `action` after `delay` under the long-lived task owner (so a
    /// timer armed from a dialog / row listener survives its unmount).
    pub fn set_bg_timeout(&self, delay: std::time::Duration, action: impl FnOnce() + 'static) {
        let owner = self.bg_owner;
        owner.run(|| {
            nsh_core::element::set_timeout(delay, action);
        });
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
        // Notes show as a hint line in the OSD stack and fade after a few seconds.
        let generation = self.note_gen.get().wrapping_add(1);
        self.note_gen.set(generation);
        let s = self.clone();
        self.set_bg_timeout(std::time::Duration::from_secs(4), move || {
            if s.note_gen.get() == generation {
                s.status.set(String::new());
            }
        });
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
        let (image_mode, mode_label) = match self.image_mode.get() {
            ImageMode::Tiled => (ImageOsdMode::Tiled, tr(&self.locale, "osd.mode.tiled")),
            ImageMode::Static | ImageMode::Hdr | ImageMode::Animated => {
                (ImageOsdMode::Static, tr(&self.locale, "osd.mode.static"))
            }
        };
        let hdr_line = self
            .hdr
            .get()
            .as_ref()
            .and_then(|hdr| format_hdr_line(&self.locale, hdr));
        let raw_line = self.raw_info.get().as_ref().and_then(crate::osd::format_raw_line);
        let psd_line = self.psd_info.get().as_ref().and_then(crate::osd::format_psd_line);
        OsdFrame {
            current_index: index,
            total_images: total,
            file_name: self.file_name.get(),
            file_size_bytes: self.file_size.get(),
            zoom_pct: self.zoom_percent.get(),
            scale_mode: self.scale_mode.get(),
            rotation_deg: self.rotation_deg.get(),
            resolution: self.resolution.get(),
            image_mode,
            mode_label,
            raw_line,
            hdr_line,
            psd_line,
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
    ///
    /// While the hotkeys tab is waiting for a chord, the event is consumed by
    /// the capture instead of running an action. While a modal (settings
    /// panel, dialog or alert) is open only F1 (settings toggle) is honoured.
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
        if self.capture_hotkey_event(event) {
            return;
        }
        let Some(chord) = KeyChord::from_key_event(event) else {
            return;
        };
        if self.modal_open() {
            // F1 still toggles the settings panel from inside it.
            if chord == KeyChord::key(crate::keys::MOD_NONE, Key::F(1)) {
                self.dispatch(AppAction::ToggleSettings);
            }
            return;
        }
        // Inline address-bar editing owns the keyboard: typing a path never triggers viewer
        // hotkeys; Tab / arrows pick suggestions, Enter commits and Esc cancels.
        if self.nav_editing.get_untracked() && self.on_nav_edit_key_event(event) {
            return;
        }
        // Keyboard focus in a directory tree: arrows and F5 drive the tree
        // instead of image navigation / folder refresh (Esc leaves the tree).
        if self.tree_focused.get_untracked() && self.on_tree_key_event(event) {
            return;
        }
        let action = self.hotkey_action(chord).or_else(|| {
            // Ctrl+Q always quits: the persisted hotkey model omits Quit on
            // Windows, but the root view captures all keys (upstream Ctrl+Q).
            (chord == KeyChord::key(crate::keys::MOD_CTRL, Key::Char('q'))).then_some(AppAction::Quit)
        });
        if let Some(action) = action {
            // Toggles ignore key auto-repeat; navigation-like keys repeat.
            if event.repeat && is_toggle(action) {
                return;
            }
            self.dispatch(action);
        }
    }

    /// Whether a modal surface (settings panel, dialog or alert) owns input.
    pub fn modal_open(&self) -> bool {
        self.settings_open.get_untracked()
            || self.dialog.get_untracked().is_some()
            || self.alert.get_untracked().is_some()
    }

    /// Wheel over the canvas: plain wheel navigates, Ctrl zooms, Alt
    /// rotates (the default bindings decide; the viewer zooms about centre).
    pub fn on_wheel_event(&self, event: &WheelEvent) {
        if self.modal_open() {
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
        if let Some(action) = self.hotkey_action(chord) {
            // Ctrl+wheel zooms about the pointer (ViewerCommand::ZoomAt) when the
            // wheel event carries the pointer position in the canvas view.
            let x = event.position.x.0;
            let y = event.position.y.0;
            let pointer_valid = x.is_finite() && y.is_finite();
            if pointer_valid {
                let scale = self
                    .canvas_metrics
                    .get()
                    .map(|m| m.scale())
                    .unwrap_or_else(|| {
                        let ratio = nsh_core::element::pixel_ratio();
                        if ratio.is_finite() && ratio > 0.0 { ratio } else { 1.0 }
                    });
                let pointer = [x * scale, y * scale];
                match action {
                    AppAction::ZoomIn => {
                        self.send_command(ViewerCommand::ZoomAt {
                            factor: siv_viewer::ZOOM_STEP,
                            pointer,
                        });
                        return;
                    }
                    AppAction::ZoomOut => {
                        self.send_command(ViewerCommand::ZoomAt {
                            factor: 1.0 / siv_viewer::ZOOM_STEP,
                            pointer,
                        });
                        return;
                    }
                    _ => {}
                }
            }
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
        // A press in the content below the overlay title bar hides its overlay.
        self.title_bar_press_y(pos.1);
        // Clicking the canvas leaves the directory tree / image list keyboard focus.
        if self.tree_focused.get_untracked() {
            self.tree_focused.set(false);
        }
        if self.image_list_focused.get_untracked() {
            self.image_list_focused.set(false);
        }
        if let Some(chord) = KeyChord::from_mouse(MouseButton::Left, &event.modifiers) {
            if self.hotkey_action(chord) == Some(AppAction::SelectPixelRegion) {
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
        // Pointer near the top edge reveals the hidden overlay title bar.
        self.title_bar_pointer_y(pos.1);
        // Any pointer movement over the canvas wakes the music HUD (5 s idle hide).
        self.audio_activity();
        // Pixel inspector: sample the image pixel under the pointer (cheap:
        // one Arc clone + one lookup on the engine thread).
        self.update_hover_pixel(pos);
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
        log::debug!(target: "app.ctxmenu", "context menu requested at ({:.0}, {:.0}) modal={}", event.page_position.x.0, event.page_position.y.0, self.modal_open());
        self.open_context_menu(event.page_position);
    }

    fn open_context_menu(&self, at: nsh_core::geometry::Point<nsh_core::geometry::Points>) {
        if self.modal_open() {
            return;
        }
        // Items come from the live ContextMenuConfigFile (order, visibility,
        // separators, custom %1 commands); see `context_menu.rs`.
        let items = crate::context_menu::build_menu_items(self);
        log::debug!(target: "app.ctxmenu", "opening popup menu with {} items", items.len());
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
                // Keep the directory-tree image list in sync with the refreshed gallery.
                self.refresh_image_list();
                self.note("Refreshing file list…");
            }
            AppAction::ToggleFullscreen => {
                let next = !self.fullscreen.get_untracked();
                self.set_fullscreen(next);
            }
            AppAction::ExitFullscreen => {
                if self.pixel_first.get_untracked().is_some() {
                    // Esc cancels a pending first pixel-region corner.
                    self.pixel_first.set(None);
                    self.note("Pixel region selection cancelled");
                } else if self.tree_focused.get_untracked() && !self.modal_open() {
                    self.leave_tree_focus();
                } else if self.settings_open.get_untracked() {
                    self.close_settings();
                    self.note("Settings panel closed (Esc)");
                } else if self.dialog.get_untracked().is_some() {
                    self.close_dialog();
                } else if self.alert.get_untracked().is_some() {
                    self.close_alert();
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
                if self.settings_open.get_untracked() {
                    self.close_settings();
                } else {
                    self.dialog.set(None);
                    self.alert.set(None);
                    self.tree_focused.set(false);
                    self.settings_open.set(true);
                    self.note("Settings panel opened");
                }
            }
            AppAction::PickDirectory => self.pick_directory(),
            AppAction::ToggleTray => self.hide_to_tray("Minimize to tray"),
            AppAction::Quit => self.quit_app("Quit"),
            AppAction::Delete => self.confirm_delete(false),
            // Shift+Delete deletes permanently without a confirmation (upstream).
            AppAction::PermanentDelete => self.delete_current(true),
            AppAction::Print => self.start_print(false),
            AppAction::ToggleGoto => {
                if self.dialog.get_untracked() == Some(DialogId::Goto) {
                    self.close_dialog();
                } else {
                    self.open_goto_dialog();
                }
            }
            AppAction::SelectPixelRegion => self.pixel_region_click(),
            AppAction::CopyTo => self.open_copy_cut_dialog(false),
            AppAction::CutTo => self.open_copy_cut_dialog(true),
            AppAction::ToggleDirectoryTreeNav | AppAction::ToggleDirectoryTree => {
                self.toggle_tree()
            }
            AppAction::MusicPrev => self.audio_prev_smart(),
            AppAction::MusicPlayPause => self.send_audio(AudioCommand::TogglePlayPause),
            AppAction::MusicNext => self.send_audio(AudioCommand::NextFile),
        }
    }

    /// Closes the settings panel and leaves any hotkey capture mode.
    pub fn close_settings(&self) {
        if self.hotkey_capture.get_untracked().is_some() {
            self.hotkey_capture.set(None);
        }
        if self.settings_open.get_untracked() {
            self.settings_open.set(false);
            self.note("Settings panel closed");
        }
    }

    /// Asks for confirmation before deleting the current image (the file
    /// operation itself is a seam until siv-extras lands).
    pub fn confirm_delete(&self, permanent: bool) {
        let Some(name) = self.file_name.get_untracked() else {
            self.note("No image selected");
            return;
        };
        let _ = self.locale.get();
        let message = if permanent {
            rust_i18n::t!("confirm.permanent_delete_msg", name = name).into_owned()
        } else {
            rust_i18n::t!("confirm.delete_msg", name = name).into_owned()
        };
        self.show_alert(AlertState {
            title: rust_i18n::t!("confirm.delete_title").into_owned(),
            message,
            confirm_label: if permanent {
                rust_i18n::t!("btn.delete_permanently").into_owned()
            } else {
                rust_i18n::t!("btn.move_to_recycle_bin").into_owned()
            },
            cancel_label: Some(rust_i18n::t!("btn.cancel").into_owned()),
            destructive: permanent,
            action: AlertAction::DeleteCurrent { permanent },
        });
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
        self.startup_reveal_pending.set(false);
        self.window.hide();
        self.hidden_to_tray.set(true);
        self.note(why);
    }

    /// Brings the main window back from the tray and gives the root view the
    /// keyboard focus again.
    pub fn show_main_window(&self) {
        self.startup_reveal_pending.set(false);
        self.bring_parked_window_on_screen();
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
        // Upstream persists `last_viewed_image` in `on_exit` when resume is on; on the
        // normal path apply_snapshot already queued the save for the current image.
        if self.settings.with_untracked(|doc| doc.resume_last_image) {
            let current = self.file_path.get_untracked();
            let changed = {
                let mut last = self.last_viewed_image.borrow_mut();
                crate::viewer::remember_viewed_image(true, current.as_deref(), &mut last)
            };
            if changed {
                self.queue_save_settings();
            }
        }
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

    /// Switches the theme preference (follow system / light / dark / dark gray).
    pub fn set_scheme(&self, scheme: ThemeMode) {
        self.scheme.set(scheme);
        self.apply_appearance_now();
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
        self.settings.update(|s| s.recursive = on);
        self.note(format!("Recursive scan: {}", if on { "on" } else { "off" }));
        self.queue_save_settings();
    }

    /// Applies the startup appearance (siv-ui dark default) before the saved
    /// settings arrive; `finish_boot` applies the persisted theme and language.
    pub fn apply_initial_preferences(&self) {
        self.apply_appearance_now();
    }

    /// The appearance the theme runtime should show now (translucent shell
    /// surfaces only while a window backdrop is active and revealed).
    pub fn appearance(&self) -> siv_ui::theme::Appearance {
        let backdrop = if self.surface_translucent.get() {
            self.window_backdrop.get()
        } else {
            WindowBackdrop::None
        };
        siv_ui::theme::Appearance {
            scheme: self.scheme.get().to_scheme(),
            accent: self.accent.get(),
            custom_hex: self.custom_accent.get(),
            style: self.color_style.get(),
            backdrop,
            system_accent_hex: self.system_accent_hex.get(),
            font_family: crate::settings_ui::appearance::resolve_family(&self.font_family.get()),
        }
    }

    /// Builds and installs the appearance tokens now (the signal effects also
    /// do this on every change; calling it directly keeps handlers immediate).
    pub fn apply_appearance_now(&self) {
        siv_ui::theme::apply_appearance(self.appearance());
        self.apply_canvas_background();
    }

    /// Selects an accent color source (system / preset / custom); `Custom`
    /// uses the last valid custom hex.
    pub fn set_accent(&self, accent: Accent) {
        self.accent.set(accent);
        self.update_settings(|d| d.accent_color = accent.as_str().to_string());
        self.apply_appearance_now();
        self.note(format!("Accent → {}", accent.as_str()));
    }

    /// Applies a custom accent hex (`#RGB` / `#RRGGBB`) and selects it;
    /// invalid text leaves the accent unchanged and returns false.
    pub fn set_custom_accent(&self, raw: &str) -> bool {
        let Some(hex) = siv_ui::theme::normalize_hex_color(raw) else {
            return false;
        };
        self.custom_accent.set(hex.clone());
        self.accent.set(Accent::Custom);
        self.update_settings(|d| {
            d.accent_color = Accent::Custom.as_str().to_string();
            d.custom_accent_color = hex.clone();
        });
        self.apply_appearance_now();
        self.note(format!("Accent → custom {hex}"));
        true
    }

    /// Selects the color style (vibrant / ambient / soft / monochrome).
    pub fn set_color_style(&self, style: ColorStyle) {
        self.color_style.set(style);
        self.update_settings(|d| d.color_style = style.as_str().to_string());
        self.apply_appearance_now();
        self.note(format!("Color style → {}", style.as_str()));
    }

    /// Chooses the window material (Mica / Mica Alt / Acrylic / solid). The
    /// window effect stages the native backdrop and the translucent surfaces.
    pub fn set_window_backdrop(&self, next: WindowBackdrop) {
        if self.window_backdrop.get_untracked() == next {
            return;
        }
        self.window_backdrop.set(next);
        self.update_settings(|d| d.window_backdrop = next.as_str().to_string());
        self.note(format!("Window backdrop → {}", next.as_str()));
    }

    fn set_native_backdrop(&self, backdrop: WindowBackdrop) {
        self.native_backdrop.set(backdrop);
        let nsh = match backdrop {
            WindowBackdrop::None => nsh_core::desktop::Backdrop::None,
            WindowBackdrop::Window => nsh_core::desktop::Backdrop::Window,
            WindowBackdrop::Sidebar => nsh_core::desktop::Backdrop::Sidebar,
            WindowBackdrop::Popover => nsh_core::desktop::Backdrop::Popover,
        };
        let mut attributes = WindowAttributes::default();
        attributes.backdrop = Some(nsh);
        self.window.set(attributes);
    }

    /// Staged backdrop transition (ported from VeloFiles
    /// `applyWindowBackdropTransition`): when turning a material on, enable the
    /// native backdrop behind the still-opaque shell and reveal translucent
    /// surfaces after a short hold; when turning it off, make the shell opaque
    /// first and clear the native backdrop once that frame can present.
    pub fn apply_window_backdrop(&self, next: WindowBackdrop, animate: bool) {
        let current = self.native_backdrop.get();
        if current == next {
            let translucent = next.is_translucent();
            if self.surface_translucent.get_untracked() != translucent {
                self.surface_translucent.set(translucent);
            }
            return;
        }
        if next == WindowBackdrop::None {
            self.surface_translucent.set(false);
            if animate {
                let state = self.clone();
                set_timeout(Duration::from_millis(70), move || {
                    if state.window_backdrop.get_untracked() == WindowBackdrop::None {
                        state.set_native_backdrop(WindowBackdrop::None);
                    }
                });
            } else {
                self.set_native_backdrop(WindowBackdrop::None);
            }
        } else if current == WindowBackdrop::None {
            self.set_native_backdrop(next);
            self.surface_translucent.set(false);
            if animate {
                let state = self.clone();
                set_timeout(Duration::from_millis(70), move || {
                    if state.window_backdrop.get_untracked() != WindowBackdrop::None {
                        state.surface_translucent.set(true);
                    }
                });
            } else {
                self.surface_translucent.set(true);
            }
        } else {
            self.set_native_backdrop(next);
            self.surface_translucent.set(true);
        }
    }

    /// Sets the numeric interface text size in points and stops following the
    /// system text scale.
    pub fn set_font_size(&self, px: f32) {
        self.font_size.set(px);
        self.font_size_follow_system.set(false);
        self.update_settings(|d| {
            d.font_size = px;
            d.font_size_follow_system = false;
        });
    }

    /// Follows the OS text scale instead of a numeric interface size.
    pub fn set_font_size_follow_system(&self) {
        self.font_size_follow_system.set(true);
        self.update_settings(|d| d.font_size_follow_system = true);
    }

    /// Restores the default typography: platform UI font and the 14 px preset.
    pub fn reset_typography(&self) {
        let default_family = crate::settings_ui::appearance::SYSTEM_DEFAULT_FAMILY.to_string();
        self.font_family.set(default_family.clone());
        self.font_family_draft.set(String::new());
        self.font_size.set(siv_ui::theme::DEFAULT_FONT_SIZE);
        self.font_size_follow_system.set(false);
        self.update_settings(|d| {
            d.font_family = default_family;
            d.font_size = siv_ui::theme::DEFAULT_FONT_SIZE;
            d.font_size_follow_system = false;
        });
        self.apply_appearance_now();
        self.note("Typography reset".to_string());
    }

    /// Expands / collapses the installed-fonts picker; expanding triggers the
    /// first enumeration on a worker.
    pub fn toggle_font_picker(&self) {
        let next = !self.font_picker_open.get_untracked();
        self.font_picker_open.set(next);
        if next {
            self.load_system_fonts(false);
        }
    }

    /// Enumerates installed font families on a blocking worker (cached until
    /// `force` refreshes the list).
    pub fn load_system_fonts(&self, force: bool) {
        if self.system_fonts_loading.get_untracked() {
            return;
        }
        if !force && self.system_fonts_loaded.get_untracked() {
            return;
        }
        self.system_fonts_loading.set(true);
        let state = self.clone();
        spawn(async move {
            let result =
                nsh_core::element::blocking(crate::system_appearance::enumerate_system_fonts).await;
            match result {
                Ok(fonts) => {
                    state.system_fonts.set(fonts);
                    state.system_fonts_loaded.set(true);
                }
                Err(err) => log::warn!(target: "app.theme", "enumerating system fonts failed: {err}"),
            }
            state.system_fonts_loading.set(false);
        });
    }

    /// Reads the Windows accent color from the registry on a worker and keeps
    /// the `system` accent swatch live.
    pub fn load_system_accent(&self) {
        let state = self.clone();
        spawn(async move {
            let hex = nsh_core::element::blocking(crate::system_appearance::read_system_accent_hex)
                .await
                .ok()
                .flatten();
            if hex.is_some() {
                state.system_accent_hex.set(hex);
            }
        });
    }
    /// Pushes the active theme's `canvas` token to the GPU renderer clear
    /// colour. `ViewerCore` always sends the fixed dark background, so the
    /// app re-applies this after the core's own `SetBackground` (at boot, on
    /// scheme change and after `renderer_ready`) so the OSD tokens stay
    /// legible in the light palette too.
    pub fn apply_canvas_background(&self) {
        let canvas = siv_ui::theme::tokens().canvas;
        let dark = self.scheme.get_untracked().is_dark();
        let c = if dark { canvas.dark } else { canvas.light };
        if c.a < 0.999 {
            // Windows Photos-style translucency: with a Mica / Mica Alt / Acrylic
            // window material the theme's `canvas` token is translucent, so the
            // GPU frame clears to transparent and the root surface (which fills
            // with that token) plus the system backdrop show through behind the
            // image. Solid mode keeps the opaque clear below.
            self.bridge.set_background([0.0, 0.0, 0.0, 0.0]);
            return;
        }
        let rgb = c.to_rgb();
        self.bridge.set_background([rgb.r, rgb.g, rgb.b, 1.0]);
    }

    // ------------------------------------------------------------------
    // Settings document + hotkeys
    // ------------------------------------------------------------------

    /// Mutates the settings document and queues a background save. The engine
    /// thread only clones and writes the signal; YAML stays on the saver.
    /// Mutates the settings document, queues a background save and sends the new
    /// document to the viewer (`ViewerCommand::UpdateSettings`) so decode profile,
    /// paired RAW/PSD handling, transitions, preload and HDR nits apply without a
    /// restart (the controller ignores fields it does not own).
    pub fn update_settings(&self, f: impl FnOnce(&mut Settings)) {
        let mut next = self.settings.with_untracked(|s| s.clone());
        let resume_before = next.resume_last_image;
        f(&mut next);
        // Turning "resume last viewed image" on anchors it to the image on screen.
        if !resume_before && next.resume_last_image {
            let current = self.file_path.get_untracked();
            let mut last = self.last_viewed_image.borrow_mut();
            crate::viewer::remember_viewed_image(true, current.as_deref(), &mut last);
        }
        self.settings.set(next.clone());
        self.send_command(ViewerCommand::UpdateSettings(Box::new(next)));
        self.queue_save_settings();
    }

    /// Mirrors the fields `ViewerCore` owns (changed by commands, hotkeys or
    /// its own snapshot) back into the settings document so the settings
    /// panel always shows the live values.
    pub fn sync_settings_from_core(&self, core: &Settings) {
        let mut changed = false;
        let mut next = self.settings.with_untracked(|doc| {
            let mut doc = doc.clone();
            macro_rules! sync {
                ($field:ident) => {
                    if doc.$field != core.$field {
                        doc.$field = core.$field.clone();
                        changed = true;
                    }
                };
            }
            sync!(scale_mode);
            sync!(transition_style);
            sync!(transition_ms);
            sync!(preload);
            sync!(raw_high_quality);
            sync!(raw_demosaic_mode);
            sync!(psd_hidden_layer_strategy);
            sync!(hdr_gain_map_sdr_display);
            sync!(auto_switch);
            sync!(auto_switch_interval);
            sync!(random_slideshow_order);
            sync!(hdr_exposure_ev_sdr);
            doc
        });
        if changed {
            next.recursive = self.recursive.get_untracked();
            self.settings.set(next);
        }
    }

    /// The action `chord` is bound to by the live hotkey config.
    pub fn hotkey_action(&self, chord: KeyChord) -> Option<AppAction> {
        self.hotkey_map.borrow().get(&chord).copied()
    }

    /// Installs a hotkey config: validates/normalizes it, rebuilds the runtime
    /// lookup and persists the YAML on a worker thread.
    pub fn apply_hotkeys_config(&self, config: &HotkeyConfigFile) {
        let validation = siv_core::hotkeys::validate::validate_hotkey_config(config);
        let normalized = validation.normalized.clone();
        *self.hotkey_map.borrow_mut() = runtime_map_with_music(&normalized);
        self.hotkey_config.set(normalized.clone());
        self.hotkey_draft.set(normalized.clone());
        self.hotkey_capture.set(None);
        let state = self.clone();
        spawn(async move {
            let result = nsh_core::element::blocking(move || {
                siv_core::hotkeys::io::save_hotkeys_file(&normalized)
            })
            .await;
            match result {
                Ok(Ok(())) => log::debug!(target: "app.hotkeys", "hotkey config saved"),
                Ok(Err(err)) => {
                    log::warn!(target: "app.hotkeys", "saving hotkey config failed: {err}");
                    state.note(format!("Saving hotkey config failed: {err}"));
                }
                Err(err) => {
                    log::warn!(target: "app.hotkeys", "hotkey save task failed: {err}");
                }
            }
        });
    }

    /// Validates the Hotkeys-tab draft; blocks on conflicts (upstream
    /// `hotkeys.conflict_block_save`), otherwise applies and saves it.
    pub fn apply_hotkeys_draft(&self) -> bool {
        let draft = self.hotkey_draft.get_untracked();
        let validation = siv_core::hotkeys::validate::validate_hotkey_config(&draft);
        if !validation.conflicts.is_empty() {
            self.hotkey_error.set(true);
            self.hotkey_message
                .set(Some(tr(&self.locale, "hotkeys.conflict_block_save")));
            return false;
        }
        self.apply_hotkeys_config(&draft);
        self.hotkey_error.set(false);
        self.hotkey_message
            .set(Some(tr(&self.locale, "hotkeys.apply_success")));
        self.note(tr(&self.locale, "hotkeys.apply_success"));
        true
    }

    /// Restores the draft and the live config to the built-in defaults.
    pub fn reset_hotkeys_to_defaults(&self) {
        let defaults = default_hotkey_config_file();
        self.hotkey_draft.set(defaults.clone());
        self.apply_hotkeys_config(&defaults);
        self.hotkey_error.set(false);
        self.hotkey_message
            .set(Some(tr(&self.locale, "hotkeys.apply_success")));
    }

    /// Starts capturing the next key chord for `action`.
    pub fn begin_hotkey_capture(&self, action: HotkeyActionId) {
        self.hotkey_capture.set(Some(action));
        self.hotkey_message
            .set(Some(tr(&self.locale, "hotkeys.capture_hint")));
        self.hotkey_error.set(false);
    }

    /// Feeds a key event to the capture mode. Returns true when capture owns
    /// the event (the caller must not dispatch an action).
    pub fn capture_hotkey_event(&self, event: &KeyEvent) -> bool {
        let Some(action) = self.hotkey_capture.get_untracked() else {
            return false;
        };
        if event.repeat || event.is_composing {
            return true;
        }
        let name = event.key.as_str();
        if name == "Escape" || event.code.as_str() == "Escape" {
            self.hotkey_capture.set(None);
            self.hotkey_error.set(false);
            self.hotkey_message
                .set(Some(tr(&self.locale, "hotkeys.capture_cancelled")));
            return true;
        }
        // Standalone modifier presses are not a chord yet.
        if matches!(
            name,
            "Shift" | "Control" | "Alt" | "Meta" | "AltGraph" | "CapsLock" | "NumLock"
        ) {
            return true;
        }
        let Some(chord) = KeyChord::from_key_event(event) else {
            return true;
        };
        let Some(text) = core_chord_string(chord) else {
            self.hotkey_error.set(true);
            self.hotkey_message
                .set(Some(tr(&self.locale, "hotkeys.capture_unsupported")));
            self.hotkey_capture.set(None);
            return true;
        };
        self.set_captured_hotkey(action, text);
        true
    }

    /// Writes a captured chord into the draft for `action` (replacing its
    /// chords, like upstream's single captured binding) and leaves capture.
    pub fn set_captured_hotkey(&self, action: HotkeyActionId, chord_text: String) {
        use siv_core::hotkeys::model::{HotkeyBindingEntry, action_id_to_str};
        let id_str = action_id_to_str(action);
        let mut draft = self.hotkey_draft.get_untracked();
        match draft.bindings.iter_mut().find(|b| b.action_id == id_str) {
            Some(entry) => {
                entry.keys = vec![chord_text];
                entry.enabled = true;
            }
            None => draft.bindings.push(HotkeyBindingEntry {
                action_id: id_str.to_string(),
                keys: vec![chord_text],
                enabled: true,
                comment: String::new(),
            }),
        }
        self.hotkey_draft.set(draft);
        self.hotkey_capture.set(None);
        self.hotkey_error.set(false);
        self.hotkey_message
            .set(Some(tr(&self.locale, "hotkeys.capture_recorded")));
    }

    /// Resets one action's chords in the draft to the built-in defaults.
    pub fn reset_hotkey_action(&self, action: HotkeyActionId) {
        use siv_core::hotkeys::model::action_id_to_str;
        let id_str = action_id_to_str(action);
        let defaults = default_hotkey_config_file();
        let keys = defaults
            .bindings
            .iter()
            .find(|b| b.action_id == id_str)
            .map(|b| b.keys.clone())
            .unwrap_or_default();
        let mut draft = self.hotkey_draft.get_untracked();
        if let Some(entry) = draft.bindings.iter_mut().find(|b| b.action_id == id_str) {
            entry.keys = keys;
            entry.enabled = true;
        }
        self.hotkey_draft.set(draft);
        if self.hotkey_capture.get_untracked() == Some(action) {
            self.hotkey_capture.set(None);
        }
        self.hotkey_error.set(false);
        self.hotkey_message
            .set(Some(tr(&self.locale, "hotkeys.reset_one_done")));
    }}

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
        for mode in [ThemeMode::System, ThemeMode::Dark, ThemeMode::Light, ThemeMode::DarkGray] {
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
            | AppAction::ToggleDirectoryTree
            | AppAction::Delete
            | AppAction::PermanentDelete
            | AppAction::MusicPlayPause
    )
}
