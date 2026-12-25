// SPDX-License-Identifier: GPL-3.0-only
//! Viewer glue: boots the headless `ViewerCore` off the engine thread, runs
//! its engine-thread pump loop, mirrors `ViewerSnapshot` into signals, and
//! routes open requests (`OpenFolder` / `OpenFile`) and settings persistence.
//!
//! Threading: `ViewerCore` lives behind `Rc<RefCell<Option<..>>>` on the
//! engine thread. Worker threads (scanner, loader) and the GPU render thread
//! only call the `wake` callback (an unbounded tokio channel send), which
//! wakes the engine-thread pump task. `siv_settings.yaml` is read on a
//! blocking worker before the core is built and written by `persist.rs`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nsh_core::desktop::{WindowAttributes, WindowFrame};
use nsh_core::element::{NativeEvent, blocking, set_timeout, spawn};
use nsh_core::geometry::{Bounds, Points, px};
use siv_core::settings::Settings;
use siv_ui::theme::{Accent, ColorStyle, WindowBackdrop};
use siv_viewer::{
    CanvasMetrics, LoadingStage, ScaleMode as ViewerScaleMode, ViewerCommand, ViewerConfig,
    ViewerCore, ViewerSnapshot,
};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::osd::ScaleMode;
use crate::state::{AppState, ThemeMode, TimerKind};

/// The viewer-side settings fields the controller mirrors into its own
/// `Settings` copy; a change means the user changed something persisted.
#[derive(Clone, PartialEq)]
struct PersistKey {
    scale_mode: siv_core::settings::ScaleMode,
    auto_switch: bool,
    auto_switch_interval: u32,
    random_slideshow_order: bool,
    transition_style: siv_core::settings::TransitionStyle,
    transition_ms: u32,
    hdr_exposure_ev_sdr: u32,
    preload: bool,
}

impl PersistKey {
    fn from_settings(settings: &Settings) -> Self {
        Self {
            scale_mode: settings.scale_mode,
            auto_switch: settings.auto_switch,
            auto_switch_interval: settings.auto_switch_interval.to_bits(),
            random_slideshow_order: settings.random_slideshow_order,
            transition_style: settings.transition_style,
            transition_ms: settings.transition_ms,
            hdr_exposure_ev_sdr: settings.hdr_exposure_ev_sdr.to_bits(),
            preload: settings.preload,
        }
    }
}

/// Persisted-settings bookkeeping shared between the engine-thread helpers.
#[derive(Default)]
pub struct PersistState {
    last_key: Option<PersistKey>,
}

/// Milliseconds since the startup clock was first read (`App()` entry), for
/// cold-start timeline logs.
pub(crate) fn startup_mark() -> u128 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis()
}

/// Whether a renderer `frame_stats` payload reports a finished frame that
/// drew the current image (full image, preview, or tiles) and is complete
/// enough to show: no upload still pending, or a downscaled preview drawn
/// while the full tiles / refinement continue in the background. Cold start
/// reveals the window on the first such frame.
fn frame_draws_image(data: &nsh_core::JsonValue, preview_stage: bool) -> bool {
    let drawn = data.get("drawn").and_then(|v| v.as_bool()).unwrap_or(false);
    let tiles = ["tiles_drawn", "hdr_tiles_drawn"]
        .iter()
        .filter_map(|key| data.get(*key).and_then(|v| v.as_u64()))
        .sum::<u64>();
    let pending_uploads = data
        .get("pending_uploads")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    (drawn || tiles > 0) && (pending_uploads == 0 || (preview_stage && drawn))
}

impl AppState {
    // ------------------------------------------------------------------
    // Startup / pump loop
    // ------------------------------------------------------------------

    /// Cold-start gate: parks the main window just off-screen (visible to
    /// NSH, so it paints and the GPU canvas initializes while the launch /
    /// resume image decodes and uploads) instead of showing it empty. The
    /// window opens without taking the foreground (`activate: false`), so
    /// parking does not disturb the app the user is in. `finish_boot` arms
    /// the gate; `reveal_startup_window` centers the window on the primary
    /// display once the first image frame is drawn, failed, or there is
    /// nothing to load. A timeout is the safety net.
    pub fn park_window_for_startup(&self) {
        self.startup_reveal_pending.set(true);
        self.startup_reveal_armed.set(false);
        self.startup_window_parked.set(true);
        self.startup_first_frame_drawn.set(false);
        self.window.set_bounds(WindowFrame {
            x: Some(px(-32000.0)),
            y: Some(px(-100.0)),
            width: None,
            height: None,
            animated: None,
        });
    }

    /// Moves a parked startup window to the center of the primary display
    /// (idempotent). Used by `reveal_startup_window` and `show_main_window`.
    pub(crate) fn bring_parked_window_on_screen(&self) {
        if !self.startup_window_parked.replace(false) {
            return;
        }
        let primary = nsh_core::element::desktop::displays()
            .into_iter()
            .find(|display| display.primary)
            .map(|display| display.id);
        self.window.center(primary);
    }

    /// Shows the main window after the startup gate opened (idempotent): the
    /// parked window is centered on the primary display, activated and
    /// focused. By then the render thread has drawn the first image frame
    /// (preview or full), so the window never appears empty.
    pub fn reveal_startup_window(&self, reason: &str) {
        if !self.startup_reveal_pending.replace(false) {
            return;
        }
        log::info!(target: "app.viewer", "startup reveal: {reason}");
        log::debug!(target: "app.startup", "reveal ({reason}) at +{} ms", startup_mark());
        self.bring_parked_window_on_screen();
        self.hidden_to_tray.set(false);
        let mut attrs = WindowAttributes::default();
        attrs.activate = Some(true);
        self.window.set(attrs);
        self.window.show();
        self.window.focus();
        self.root_ref.focus();
    }

    /// Opens the startup gate for outcomes that do not wait for a rendered
    /// image: the first load failed (show the error), or there is nothing to
    /// load (empty viewer). A loading image waits for the renderer's
    /// `frame_stats` with the first drawn frame instead.
    fn maybe_reveal_startup_window(&self, _when: &str) {
        if !self.startup_reveal_pending.get() || !self.startup_reveal_armed.get() {
            return;
        }
        let (stage, count, scanning) = {
            let slot = self.viewer.borrow();
            let Some(core) = slot.as_ref() else {
                return;
            };
            let snap = core.snapshot();
            (snap.loading.stage, snap.count, snap.scanning)
        };
        let reason = match stage {
            LoadingStage::Failed => Some("first image failed"),
            _ if count == 0 && !scanning => Some("nothing to load"),
            _ => None,
        };
        if let Some(reason) = reason {
            self.reveal_startup_window(reason);
        }
    }

    /// Starts the engine-side viewer pump loop and loads `siv_settings.yaml`
    /// on a blocking worker thread; when it arrives, `finish_boot` builds the
    /// `ViewerCore` on the engine thread.
    pub fn start_viewer(&self, wake_rx: UnboundedReceiver<()>) {
        let s_pump = self.clone();
        spawn(async move {
            let mut rx = wake_rx;
            while rx.recv().await.is_some() {
                // Coalesce the burst of wakes queued while the engine was busy.
                while rx.try_recv().is_ok() {}
                s_pump.pump_and_sync();
            }
        });

        let s_boot = self.clone();
        spawn(async move {
            // Settings, hotkeys and the context-menu config are small YAML
            // files read together on one blocking worker (never on the engine
            // thread; missing files are seeded with upstream defaults).
            let loaded = blocking(|| {
                let settings = Settings::load();
                let hotkeys = siv_core::hotkeys::io::load_or_init_hotkeys_file().unwrap_or_else(|err| {
                    log::warn!(target: "app.hotkeys", "loading hotkey config failed: {err}");
                    siv_core::hotkeys::model::default_hotkey_config_file()
                });
                let ctx = siv_core::context_menu::io::load_or_init_context_menu_file().unwrap_or_else(|err| {
                    log::warn!(target: "app.ctxmenu", "loading context menu config failed: {err}");
                    siv_core::context_menu::model::default_context_menu_config_file()
                });
                (settings, hotkeys, ctx)
            })
            .await
            .unwrap_or_else(|_| {
                (
                    Settings::default(),
                    siv_core::hotkeys::model::default_hotkey_config_file(),
                    siv_core::context_menu::model::default_context_menu_config_file(),
                )
            });
            s_boot.finish_boot(loaded.0, loaded.1, loaded.2);
        });

        // The image-format registry builds LibRaw's extension list; snapshot
        // it on a worker for the file-association checklist.
        let s_formats = self.clone();
        spawn(async move {
            let rows = blocking(crate::dialogs::file_assoc::load_format_rows)
                .await
                .unwrap_or_default();
            if rows.is_empty() {
                return;
            }
            s_formats
                .assoc_selected
                .set(rows.iter().map(|f| f.extension.clone()).collect());
            s_formats.formats.set(rows);
        });
    }

    /// Creates the `ViewerCore` with the loaded settings, applies the shell
    /// preferences from them, mirrors the first snapshot and opens any path
    /// requested before the viewer existed (launch args), else resumes the
    /// last gallery folder.
    pub fn finish_boot(
        &self,
        settings: Settings,
        hotkeys: siv_core::hotkeys::model::HotkeyConfigFile,
        ctx_config: siv_core::context_menu::model::ContextMenuConfigFile,
    ) {
        log::debug!(target: "app.startup", "finish_boot start at +{} ms", startup_mark());
        let metrics = self.current_canvas_metrics();
        let tx = self.wake_tx.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = tx.send(());
        });
        let core = ViewerCore::new(ViewerConfig::with_bridge(
            self.bridge.clone(),
            wake,
            metrics,
            settings.clone(),
        ));
        *self.viewer.borrow_mut() = Some(core);
        // After the core queued its fixed dark background: use the theme's canvas token.
        self.apply_canvas_background();

        // Shell state from the loaded settings.
        self.recursive.set(settings.recursive);
        if !settings.language.is_empty() {
            let tag = crate::i18n::apply_locale(&settings.language);
            self.locale.set(tag);
        }
        let theme = ThemeMode::from_app_theme(settings.theme);
        self.scheme.set(theme);
        self.accent.set(Accent::parse(&settings.accent_color));
        let custom_accent = siv_ui::theme::normalize_hex_color(&settings.custom_accent_color)
            .unwrap_or_else(|| siv_ui::theme::DEFAULT_CUSTOM_ACCENT_HEX.to_string());
        self.custom_accent.set(custom_accent.clone());
        self.custom_accent_draft.set(custom_accent);
        self.color_style.set(ColorStyle::parse(&settings.color_style));
        let backdrop = WindowBackdrop::parse(&settings.window_backdrop);
        self.window_backdrop.set(backdrop);
        self.apply_window_backdrop(backdrop, false);
        self.apply_appearance_now();
        self.load_system_accent();
        self.osd_visible.set(settings.show_osd);
        self.hide_title_bar.set(settings.hide_title_bar);
        self.apply_title_bar_mode();
        self.close_to_tray.set(settings.minimize_to_tray_on_close);
        *self.last_image_dir.borrow_mut() = settings.last_image_dir.clone();
        *self.last_viewed_image.borrow_mut() = settings.last_viewed_image.clone();

        // Settings document + interface font (siv-ui theme scale/family).
        self.font_size.set(settings.font_size);
        self.font_size_follow_system
            .set(settings.font_size_follow_system);
        self.font_family.set(settings.font_family.clone());
        self.font_family_draft.set(if settings.font_family == "System Default" {
            String::new()
        } else {
            settings.font_family.clone()
        });
        self.settings.set(settings.clone());
        // Directory-tree model (Places loader thread) + persisted sidebar state.
        self.init_tree();

        // Hotkeys and the context menu config.
        self.hotkey_config.set(hotkeys.clone());
        self.hotkey_draft.set(hotkeys.clone());
        // Background music: enumerate output devices and restore the saved session.
        self.audio_boot(&settings);
        *self.hotkey_map.borrow_mut() = crate::keys::runtime_map_with_music(&hotkeys);
        self.ctx_config.set(ctx_config.clone());
        self.ctx_draft.set(ctx_config);
        // In-app updates: one silent check per launch (packaged builds only).
        self.updater_auto_check();

        {
            let slot = self.viewer.borrow();
            if let Some(core) = slot.as_ref() {
                self.persist.borrow_mut().last_key = Some(PersistKey::from_settings(core.settings()));
                self.apply_snapshot(&core.snapshot());
            }
        }
        self.schedule_timers();
        log::info!(
            target: "app.viewer",
            "viewer ready: canvas {}x{} @{}x, settings loaded",
            metrics.physical_width,
            metrics.physical_height,
            metrics.scale_factor
        );

        // Launch paths queued before the viewer existed.
        let pending: Vec<PathBuf> = self.pending_paths.borrow_mut().drain(..).collect();
        let had_pending = !pending.is_empty();
        for path in pending {
            self.open_path(path, "launch");
        }
        // Session resume: reopen the last viewed image when "Resume from last
        // viewed image" is on, else the last gallery folder (upstream).
        if !had_pending {
            let last_image = self.last_viewed_image.borrow().clone();
            let resumed_image = if settings.resume_last_image
                && last_image.as_ref().is_some_and(|p| p.is_file())
            {
                if let Some(image) = last_image {
                    self.open_file(image, "resume");
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if !resumed_image {
                let dir = self.last_image_dir.borrow().clone();
                if let Some(dir) = dir
                    && dir.is_dir()
                {
                    self.open_folder(dir, "resume");
                }
            }
        }

        // Startup reveal gate: launch/resume opens are issued. Reveal now if
        // nothing is loading, else as soon as the first snapshot has pixels.
        self.startup_reveal_armed.set(true);
        log::debug!(target: "app.startup", "finish_boot opens issued at +{} ms", startup_mark());
        self.maybe_reveal_startup_window("boot");
        let state = self.clone();
        set_timeout(Duration::from_secs(15), move || {
            if state.startup_reveal_pending.get() {
                state.reveal_startup_window("timeout (first image still loading)");
            }
        });
    }

    /// Drains viewer work (non-blocking), mirrors a changed snapshot into the
    /// signals, persists viewer-side setting changes, and re-arms timers.
    pub fn pump_and_sync(&self) {
        // Directory-tree workers share this wake channel: drain their results and
        // forward open requests before the viewer's own pump (the image list's
        // thumbnail workers are drained too).
        self.pump_tree();
        self.pump_thumbs();
        // Browser navigation history + debounced folder watch (browser_watch.rs).
        self.pump_browser();
        let cycle = {
            let mut slot = self.viewer.borrow_mut();
            let Some(core) = slot.as_mut() else {
                return;
            };
            if core.pump() {
                Some((core.snapshot(), core.settings().clone()))
            } else {
                None
            }
        };
        if let Some((snapshot, settings)) = cycle {
            self.apply_snapshot(&snapshot);
            self.sync_settings_from_core(&settings);
            self.maybe_persist_from_core(&settings);
        }
        // Show the main window once the startup image is on screen.
        self.maybe_reveal_startup_window("snapshot");
        // Always re-arm: a timer can fire a hair early without the tick
        // advancing anything, and the next deadline is then the same instant.
        self.schedule_timers();
    }

    /// Sends `command` to the viewer and wakes the pump task. Commands are
    /// cheap/non-blocking; state and queued `RenderCmd`s update synchronously.
    pub fn send_command(&self, command: ViewerCommand) {
        {
            let mut slot = self.viewer.borrow_mut();
            let Some(core) = slot.as_mut() else {
                return;
            };
            core.handle(command);
        }
        let _ = self.wake_tx.send(());
    }

    fn schedule_timers(&self) {
        let deadlines = {
            let slot = self.viewer.borrow();
            let Some(core) = slot.as_ref() else {
                return;
            };
            (
                core.next_animation_deadline(),
                core.next_slideshow_deadline(),
                core.next_transition_deadline(),
            )
        };
        self.arm_timer(TimerKind::Animation, deadlines.0, ViewerCommand::AnimationTick);
        self.arm_timer(TimerKind::Slideshow, deadlines.1, ViewerCommand::SlideshowTick);
        self.arm_timer(
            TimerKind::Transition,
            deadlines.2,
            ViewerCommand::TransitionTick,
        );
    }

    /// Schedules one timer through NSH's `set_timeout`; a newer schedule for
    /// the same slot bumps the generation so the old timeout is ignored.
    fn arm_timer(&self, kind: TimerKind, deadline: Option<Instant>, tick: ViewerCommand) {
        let slot = self.timers.slot(kind).clone();
        let generation = slot.get().wrapping_add(1);
        slot.set(generation);
        let Some(deadline) = deadline else {
            return;
        };
        // A deadline already in the past is retried at a bounded pace: some
        // ticks cannot advance yet (slideshow enabled with no files, a
        // refresh scan running) and must not spin the engine thread at 1 ms.
        let minimum = match kind {
            TimerKind::Animation => Duration::from_millis(1),
            TimerKind::Transition => Duration::from_millis(5),
            TimerKind::Slideshow => Duration::from_millis(250),
        };
        let delay = deadline.saturating_duration_since(Instant::now()).max(minimum);
        let state = self.clone();
        set_timeout(delay, move || {
            if state.timers.slot(kind).get() != generation {
                return;
            }
            state.send_command(tick);
        });
    }

    // ------------------------------------------------------------------
    // Snapshot → signals
    // ------------------------------------------------------------------

    /// Copies the viewer's snapshot into the shell's fine-grained signals,
    /// only writing signals whose value changed.
    pub fn apply_snapshot(&self, snap: &ViewerSnapshot) {
        let previous_index = self.index.get_untracked();
        set_changed(&self.file_name, snap.file_name.clone());

        // File size comes from the scanner's snapshot; right after OpenFile (before the
        // parent scan finishes) it is None, so fall back to an off-thread metadata read.
        let path_str = snap
            .file_path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());
        let path_changed = set_changed(&self.file_path, path_str.clone());
        if path_changed && self.settings.with_untracked(|doc| doc.resume_last_image) {
            // "Resume viewing": remember the image now on screen so a later
            // quit / crash resumes from it (upstream saves on exit; here the
            // debounced saver already writes it while browsing).
            let changed = {
                let mut last = self.last_viewed_image.borrow_mut();
                remember_viewed_image(true, path_str.as_deref(), &mut last)
            };
            if changed {
                self.queue_save_settings();
            }
        }
        if let Some(size) = snap.file_size {
            set_changed(&self.file_size, Some(size));
        } else if path_changed {
            set_changed(&self.file_size, None);
            if let Some(path) = snap.file_path.clone() {
                let state = self.clone();
                let expected = path_str;
                spawn(async move {
                    let size = blocking(move || {
                        std::fs::metadata(&path).ok().map(|meta| meta.len())
                    })
                    .await
                    .ok()
                    .flatten();
                    if state.file_path.get_untracked() == expected {
                        state.file_size.set(size);
                    }
                });
            }
        }

        if let Some(parent) = snap.file_path.as_ref().and_then(|path| path.parent()) {
            set_changed(
                &self.folder,
                Some(parent.to_string_lossy().into_owned()),
            );
        }

        set_changed(&self.index, snap.index);
        set_changed(&self.position, snap.position);
        set_changed(&self.total, snap.count);
        set_changed(&self.resolution, snap.dimensions.map(|[w, h]| (w, h)));
        set_changed(&self.zoom_percent, snap.zoom_percent);
        set_changed(&self.zoom_factor, snap.zoom_factor);
        set_changed(&self.pan, snap.pan);
        set_changed(&self.scale_mode, osd_scale_mode(snap.scale_mode));
        set_changed(&self.rotation_deg, snap.rotation as i32 * 90);
        set_changed(&self.exposure_ev, snap.hdr.exposure_ev);
        set_changed(&self.hdr, Some(snap.hdr.clone()));
        set_changed(&self.image_mode, snap.image_mode.unwrap_or(siv_viewer::ImageMode::Static));
        set_changed(&self.raw_info, snap.raw_info.clone());
        set_changed(&self.psd_info, snap.psd_info.clone());
        // Pixel-inspector source dimensions (may differ from the logical dimensions for
        // RAW bootstrap previews / HDR SDR fallbacks); cheap Arc clone on the engine thread.
        let pixel_dims = {
            let slot = self.viewer.borrow();
            slot.as_ref()
                .and_then(|core| core.pixel_source())
                .map(|source| {
                    let (w, h) = source.dimensions();
                    (w, h)
                })
        };
        set_changed(&self.pixel_source_dims, pixel_dims);
        // The current image changed: the hover readout belongs to the old one.
        if path_changed || snap.index != previous_index {
            self.pixel_first.set(None);
            if self.hover_pixel.get_untracked().is_some() {
                self.hover_pixel.set(None);
            }
            if let Some(pos) = self.pointer.get_untracked() {
                self.update_hover_pixel(pos);
            }
        }
        let previous_stage = self.stage.get_untracked();
        set_changed(&self.stage, snap.loading.stage);
        if previous_stage != snap.loading.stage {
            log::debug!(
                target: "app.startup",
                "stage {:?} -> {:?} at +{} ms (index {} file {:?})",
                previous_stage,
                snap.loading.stage,
                startup_mark(),
                snap.index,
                snap.file_name
            );
        }
        set_changed(&self.error, snap.error.clone());
        set_changed(&self.scanning, snap.scanning);
        set_changed(&self.refresh_scanning, snap.refresh_scanning);
        set_changed(
            &self.slideshow_running,
            snap.slideshow.enabled && !snap.slideshow.paused,
        );
        // Once the viewer finished scanning a folder (or changed its list), follow
        // the image list's current sort/filter order for wheel navigation.
        self.sync_viewer_order_with_image_list();
    }

    // ------------------------------------------------------------------
    // Canvas layout / renderer events
    // ------------------------------------------------------------------

    /// GPU view laid out at `bounds` (points, relative to its parent): turn
    /// it into physical pixels with NSH's pixels-per-point and tell the
    /// viewer (`Resize`). Verified on the 200% DPI machine: 1200x776 pt →
    /// 2400x1552 px at scale 2.
    pub fn on_canvas_layout(&self, bounds: &Bounds<Points>) {
        let scale = nsh_core::element::pixel_ratio();
        if !(scale.is_finite() && scale > 0.0) {
            return;
        }
        let width = (bounds.size.width.0 * scale).round().max(0.0) as u32;
        let height = (bounds.size.height.0 * scale).round().max(0.0) as u32;
        if width == 0 || height == 0 {
            return;
        }
        let metrics = CanvasMetrics::new(width, height, scale);
        if self.canvas_metrics.replace(Some(metrics)) == Some(metrics) {
            return;
        }
        // Reactive copy for the pixel-inspector overlay painter.
        if self.canvas_layout.get_untracked() != Some(metrics) {
            self.canvas_layout.set(Some(metrics));
        }
        log::debug!(
            target: "app.viewer",
            "canvas layout: {}x{} px @ {}x",
            width,
            height,
            scale
        );
        if self.viewer.borrow().is_some() {
            self.send_command(ViewerCommand::Resize(metrics));
        }
    }

    /// The GPU view's `on_native_event`: forward the renderer's events
    /// (`renderer_ready`, `transition_end`, `image_uploaded`, ...) to the
    /// viewer, which decides what each one means.
    pub fn forward_renderer_event(&self, event: &NativeEvent) {
        if self.viewer.borrow().is_none() {
            return;
        }
        let was_renderer_ready = event.name.as_ref() == "renderer_ready";
        if matches!(event.name.as_ref(), "renderer_ready" | "image_uploaded") {
            log::debug!(
                target: "app.startup",
                "renderer event {} at +{} ms",
                event.name,
                startup_mark()
            );
        }
        // Cold start: reveal the parked window once a rendered frame actually
        // drew the first image (full image, preview, or tiles) with no upload
        // still pending. The render thread has finished that frame; the
        // window paints it on its next tick, so give it a moment before
        // centering the window on screen.
        if event.name.as_ref() == "frame_stats"
            && self.startup_reveal_pending.get()
            && self.startup_reveal_armed.get()
            && !self.startup_first_frame_drawn.get()
            && frame_draws_image(&event.data, self.stage.get_untracked() == LoadingStage::Preview)
        {
            self.startup_first_frame_drawn.set(true);
            let state = self.clone();
            set_timeout(Duration::from_millis(40), move || {
                state.reveal_startup_window("first image frame drawn");
            });
        }
        self.send_command(ViewerCommand::RendererEvent {
            name: event.name.to_string(),
            data: event.data.clone(),
        });
        // The core re-sends its fixed dark background on renderer_ready; keep
        // the theme's canvas colour on top of it.
        if was_renderer_ready {
            self.apply_canvas_background();
        }
    }

    /// Initial canvas metrics for `ViewerCore::new`: the last layout if the
    /// GPU view was already laid out, else the window content size minus the
    /// status bar, times the window's scale factor.
    fn current_canvas_metrics(&self) -> CanvasMetrics {
        if let Some(metrics) = self.canvas_metrics.get() {
            return metrics;
        }
        let scale = {
            let ratio = nsh_core::element::pixel_ratio();
            if ratio.is_finite() && ratio > 0.0 {
                ratio
            } else {
                1.0
            }
        };
        let (width_pt, height_pt) = self
            .window
            .state()
            .map(|state| {
                (
                    state.content_bounds.size.width.0,
                    (state.content_bounds.size.height.0 - 24.0).max(1.0),
                )
            })
            .unwrap_or((1200.0, 776.0));
        CanvasMetrics::new(
            (width_pt * scale).round().max(1.0) as u32,
            (height_pt * scale).round().max(1.0) as u32,
            scale,
        )
    }

    // ------------------------------------------------------------------
    // Opening folders / files (dialogs, launch args, second instance, drops)
    // ------------------------------------------------------------------

    /// Resolves a path argument from any source and opens it as a folder or
    /// file. Queued until the viewer finished booting.
    pub fn open_path(&self, path: PathBuf, source: &str) {
        if self.viewer.borrow().is_none() {
            self.pending_paths.borrow_mut().push(path);
            return;
        }
        if path.is_dir() {
            self.open_folder(path, source);
        } else if path.is_file() {
            self.open_file(path, source);
        } else {
            self.note(format!(
                "Open request ({source}): not found: {}",
                path.display()
            ));
        }
    }

    /// Opens `path` as the gallery folder (scanner on the worker pool).
    pub fn open_folder(&self, path: PathBuf, source: &str) {
        if !path.is_dir() {
            self.note(format!(
                "Open request ({source}): not a folder: {}",
                path.display()
            ));
            return;
        }
        if self.viewer.borrow().is_none() {
            self.pending_paths.borrow_mut().push(path);
            return;
        }
        let recursive = self.recursive.get_untracked();
        self.folder.set(Some(path.to_string_lossy().into_owned()));
        *self.last_image_dir.borrow_mut() = Some(path.clone());
        self.send_command(ViewerCommand::OpenFolder {
            path: path.clone(),
            recursive,
        });
        self.note(format!("Open folder: {}", path.display()));
        self.queue_save_settings();
    }

    /// Opens one image file; the viewer shows it immediately and scans its
    /// parent folder in the background (upstream double-click behaviour).
    pub fn open_file(&self, path: PathBuf, source: &str) {
        if !path.is_file() {
            self.note(format!(
                "Open request ({source}): not a file: {}",
                path.display()
            ));
            return;
        }
        if self.viewer.borrow().is_none() {
            self.pending_paths.borrow_mut().push(path);
            return;
        }
        let parent = path.parent().map(|parent| parent.to_path_buf());
        if let Some(parent) = &parent {
            self.folder.set(Some(parent.to_string_lossy().into_owned()));
        }
        *self.last_viewed_image.borrow_mut() = Some(path.clone());
        // Upstream: opening a file updates the gallery folder unless the
        // "keep gallery folder on double-click" option is on.
        let keep_gallery = self
            .settings
            .with_untracked(|doc| doc.keep_gallery_dir_on_double_click);
        if !keep_gallery {
            if let Some(parent) = parent {
                *self.last_image_dir.borrow_mut() = Some(parent);
            }
        }
        self.send_command(ViewerCommand::OpenFile(path.clone()));
        self.note(format!("Open file: {}", path.display()));
        self.queue_save_settings();
    }

    /// Handles a command line passed by a first or later launch (or a tray
    /// "open with" hand-off): opens the first path-looking argument.
    pub fn handle_launch_args(&self, args: &[String], cwd: &str, source: &str) {
        for arg in args {
            if arg.starts_with('-') {
                continue;
            }
            let path = Path::new(arg);
            let full = if path.is_absolute() || cwd.is_empty() {
                path.to_path_buf()
            } else {
                Path::new(cwd).join(path)
            };
            self.open_path(full, source);
            return;
        }
        if !args.is_empty() {
            log::info!(
                target: "app",
                "launch ({source}) with flag arguments only: {}",
                args.join(" ")
            );
        }
    }

    // ------------------------------------------------------------------
    // Settings persistence
    // ------------------------------------------------------------------

    /// Sends the current settings snapshot to the background saver (debounced
    /// YAML write on the saver thread). No-op until the viewer exists.
    pub fn queue_save_settings(&self) {
        let Some(tx) = self.saver.as_ref() else {
            return;
        };
        let viewer = self.viewer.borrow();
        let Some(core) = viewer.as_ref() else {
            return;
        };
        let mut settings = core.settings().clone();
        // ViewerCore owns the fields its commands mutate (scale mode,
        // slideshow, transition, preload, RAW/PSD/HDR display modes); every
        // shell-owned field comes from the settings document / shell signals.
        let doc = self.settings.with_untracked(|doc| doc.clone());
        settings.theme = self.scheme.get_untracked().to_app_theme();
        settings.language = self.locale.get_untracked().to_string();
        settings.show_osd = self.osd_visible.get_untracked();
        settings.hide_title_bar = self.hide_title_bar.get_untracked();
        settings.minimize_to_tray_on_close = self.close_to_tray.get_untracked();
        settings.recursive = self.recursive.get_untracked();
        settings.last_image_dir = self.last_image_dir.borrow().clone();
        settings.last_viewed_image = self.last_viewed_image.borrow().clone();
        settings.browse_mode = doc.browse_mode;
        settings.show_directory_tree_nav = doc.show_directory_tree_nav;
        settings.directory_tree_nav_style = doc.directory_tree_nav_style;
        settings.directory_tree_show_list_previews = doc.directory_tree_show_list_previews;
        settings.directory_tree_list_preview_size = doc.directory_tree_list_preview_size;
        settings.fullscreen = self.fullscreen.get_untracked();
        settings.keep_gallery_dir_on_double_click = doc.keep_gallery_dir_on_double_click;
        settings.paired_raw_jpeg_handling = doc.paired_raw_jpeg_handling;
        settings.paired_psd_jpeg_handling = doc.paired_psd_jpeg_handling;
        settings.resume_last_image = doc.resume_last_image;
        settings.play_music = doc.play_music;
        settings.music_path = doc.music_path;
        settings.volume = doc.volume;
        settings.music_paused = doc.music_paused;
        settings.show_music_osd = doc.show_music_osd;
        settings.last_music_file = doc.last_music_file;
        settings.last_music_cue_track = doc.last_music_cue_track;
        settings.audio_device = doc.audio_device;
        settings.font_family = doc.font_family;
        settings.font_size = doc.font_size;
        settings.font_size_follow_system = doc.font_size_follow_system;
        settings.accent_color = doc.accent_color;
        settings.custom_accent_color = doc.custom_accent_color;
        settings.color_style = doc.color_style;
        settings.window_backdrop = doc.window_backdrop;
        settings.show_pixel_inspector = doc.show_pixel_inspector;
        settings.hdr_native_surface_enabled = doc.hdr_native_surface_enabled;
        settings.hdr_exposure_ev_native = doc.hdr_exposure_ev_native;
        settings.hdr_sdr_white_nits = doc.hdr_sdr_white_nits;
        settings.hdr_max_display_nits = doc.hdr_max_display_nits;
        settings.last_copy_cut_dir = doc.last_copy_cut_dir;
        let _ = tx.send(settings);
    }

    /// Saves only when the viewer mirrored a persisted setting change
    /// (`scale_mode`, slideshow, HDR EV, transition, preload).
    fn maybe_persist_from_core(&self, settings: &Settings) {
        let key = PersistKey::from_settings(settings);
        let changed = {
            let mut persist = self.persist.borrow_mut();
            if persist.last_key.as_ref() == Some(&key) {
                false
            } else {
                persist.last_key = Some(key);
                true
            }
        };
        if changed {
            self.queue_save_settings();
        }
    }
}

/// Keeps `last_viewed_image` on the image currently shown when resume-on-startup
/// is enabled. Returns true when the stored path changed.
pub fn remember_viewed_image(
    resume_enabled: bool,
    current: Option<&str>,
    stored: &mut Option<PathBuf>,
) -> bool {
    if !resume_enabled {
        return false;
    }
    let Some(current) = current.map(Path::new) else {
        return false;
    };
    if stored.as_deref() == Some(current) {
        return false;
    }
    *stored = Some(current.to_path_buf());
    true
}

/// Writes a signal only when its value differs (keeps reactive re-renders
/// down while the viewer pumps).
fn set_changed<T: Clone + PartialEq + 'static>(signal: &nsh_core::element::Signal<T>, value: T) -> bool {
    if signal.get_untracked() != value {
        signal.set(value);
        true
    } else {
        false
    }
}

/// Viewer scale mode → OSD scale mode.
fn osd_scale_mode(mode: ViewerScaleMode) -> ScaleMode {
    match mode {
        ViewerScaleMode::OriginalSize => ScaleMode::OneToOne,
        ViewerScaleMode::FitToWindow => ScaleMode::Fit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_scale_mode_maps_to_osd_scale_mode() {
        assert_eq!(osd_scale_mode(ViewerScaleMode::FitToWindow), ScaleMode::Fit);
        assert_eq!(osd_scale_mode(ViewerScaleMode::OriginalSize), ScaleMode::OneToOne);
    }

    #[test]
    fn remember_viewed_image_tracks_the_current_file_only_when_resume_is_on() {
        let mut stored = None;
        // Off: nothing is recorded.
        assert!(!remember_viewed_image(false, Some("C:/photos/1.png"), &mut stored));
        assert_eq!(stored, None);
        // On: the viewed image is recorded, unchanged values are not rewritten.
        assert!(remember_viewed_image(true, Some("C:/photos/1.png"), &mut stored));
        assert_eq!(stored.as_deref(), Some(Path::new("C:/photos/1.png")));
        assert!(!remember_viewed_image(true, Some("C:/photos/1.png"), &mut stored));
        // Navigation to another image updates it; no image keeps the last one.
        assert!(remember_viewed_image(true, Some("C:/photos/2.jpg"), &mut stored));
        assert_eq!(stored.as_deref(), Some(Path::new("C:/photos/2.jpg")));
        assert!(!remember_viewed_image(true, None, &mut stored));
        assert_eq!(stored.as_deref(), Some(Path::new("C:/photos/2.jpg")));
    }

    fn frame_stats(pairs: &[(&str, nsh_core::JsonValue)]) -> nsh_core::JsonValue {
        nsh_core::JsonValue::Object(
            pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect(),
        )
    }

    #[test]
    fn startup_reveal_waits_for_a_drawn_frame_with_uploads_done() {
        // Renderer frames before the image is uploaded / drawn: keep waiting.
        assert!(!frame_draws_image(&nsh_core::JsonValue::Null, false));
        assert!(!frame_draws_image(
            &frame_stats(&[
                ("drawn", false.into()),
                ("tiles_drawn", 0u64.into()),
                ("pending_uploads", 0u64.into()),
            ]),
            false
        ));
        assert!(!frame_draws_image(
            &frame_stats(&[
                ("drawn", true.into()),
                ("pending_uploads", 2u64.into()),
            ]),
            false
        ));
        // Full image drawn, nothing left to upload.
        assert!(frame_draws_image(
            &frame_stats(&[
                ("drawn", true.into()),
                ("pending_uploads", 0u64.into()),
            ]),
            false
        ));
        // A preview drawn while refinement / tile uploads still run may show.
        assert!(frame_draws_image(
            &frame_stats(&[
                ("drawn", true.into()),
                ("pending_uploads", 4u64.into()),
            ]),
            true
        ));
        // Tiles alone do not show while uploads are still pending.
        assert!(!frame_draws_image(
            &frame_stats(&[
                ("drawn", false.into()),
                ("tiles_drawn", 2u64.into()),
                ("pending_uploads", 5u64.into()),
            ]),
            true
        ));
        // Tiled image: tiles drawn and uploads finished.
        assert!(frame_draws_image(
            &frame_stats(&[
                ("drawn", false.into()),
                ("tiles_drawn", 3u64.into()),
                ("pending_uploads", 0u64.into()),
            ]),
            false
        ));
        // An empty payload never counts as a drawn image.
        assert!(!frame_draws_image(&frame_stats(&[]), false));
    }
}
