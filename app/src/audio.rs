// SPDX-License-Identifier: GPL-3.0-only
//! Background-music service.
//!
//! Owns the core `siv_core::audio::AudioPlayer` (which runs its decode /
//! output loop on its own thread) on the engine thread. Playlist scanning,
//! CUE resolution and output-device enumeration run on NSH's blocking pool;
//! their results resume on the engine thread through `spawn`. A light
//! `set_interval` ticker mirrors the player's lock-free slots into signals
//! for the Music tab and the HUD while music is enabled, and `set_timeout`
//! timers drive the HUD's 5 s auto-hide with a generation guard.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nsh_core::element::{Signal, Spawned, blocking, set_interval, set_timeout, signal, spawn};
use siv_core::audio::AudioPlayer;
use siv_core::constants::{MUSIC_HUD_IDLE_SECONDS, MUSIC_PLAYING_REPAINT_INTERVAL};
use siv_core::settings::Settings;

use crate::state::AppState;

/// Seconds into a track after which "previous" restarts it instead of going
/// back (car-audio rule, same threshold as upstream's CUE `prev_track`).
pub const PREV_RESTART_THRESHOLD_MS: u64 = 3_000;
/// Rewind / fast-forward step used by the transport's ◀◀ / ▶▶ buttons.
pub const STEP_SECONDS: f64 = 10.0;
/// How long a HUD seek target overrides the reported position before the
/// player's own clock wins (upstream's 30 s seek timeout).
const SEEK_LOCK_TIMEOUT: Duration = Duration::from_secs(30);
/// Re-arm a HUD hide timer when it would fire more than this early.
const HUD_TIMER_SLACK_MS: u64 = 250;

/// One background-music intent. Kept deliberately close to upstream's music
/// actions; the audio service consumes it on the engine thread.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioCommand {
    /// Start or stop the music player (`play_music`).
    SetEnabled(bool),
    /// Pick a new music source: one file, a folder, a CUE sheet or a .m3u.
    SetSource(PathBuf),
    Play,
    Pause,
    TogglePlayPause,
    /// Previous / next file in the scanned playlist.
    PrevFile,
    NextFile,
    /// "Previous" with the car-audio rule (restart the current track past 3 s,
    /// else go to the previous track/file) — the five-key bar's and HUD's ⏮.
    PrevSmart,
    /// Previous / next CUE track inside the current file.
    PrevTrack,
    NextTrack,
    /// Seek to `seconds` in the current track.
    Seek(f64),
    /// Playback volume, 0.0..=1.0.
    SetVolume(f32),
    /// Re-scan the configured source (after changing the folder).
    Rescan,
    /// Select an output device by name, or the default device with `None`.
    SetDevice(Option<String>),
    /// Enumerate the output devices again (blocking pool).
    RefreshDevices,
}

impl AudioCommand {
    /// Short name for logs and the status-bar note.
    pub const fn name(&self) -> &'static str {
        match self {
            AudioCommand::SetEnabled(_) => "SetEnabled",
            AudioCommand::SetSource(_) => "SetSource",
            AudioCommand::Play => "Play",
            AudioCommand::Pause => "Pause",
            AudioCommand::TogglePlayPause => "TogglePlayPause",
            AudioCommand::PrevFile => "PrevFile",
            AudioCommand::NextFile => "NextFile",
            AudioCommand::PrevSmart => "PrevSmart",
            AudioCommand::PrevTrack => "PrevTrack",
            AudioCommand::NextTrack => "NextTrack",
            AudioCommand::Seek(_) => "Seek",
            AudioCommand::SetVolume(_) => "SetVolume",
            AudioCommand::Rescan => "Rescan",
            AudioCommand::SetDevice(_) => "SetDevice",
            AudioCommand::RefreshDevices => "RefreshDevices",
        }
    }
}

/// What went wrong in the music service (shown in the status bar and the
/// Music tab; localized at render time so a language switch re-labels it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioIssueKind {
    /// `play_music` is on but no music folder / file is configured.
    NoSource,
    /// The source yielded no supported audio files.
    NoAudio,
    /// The output device could not be opened (core error slot).
    NoDevice,
    /// A file could not be decoded (unsupported codec or corrupt data).
    Decode,
    /// Any other backend error.
    Device,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioIssue {
    pub kind: AudioIssueKind,
    pub detail: Option<String>,
}

impl AudioIssue {
    /// Classifies a raw error string written by the audio thread.
    pub fn classify(raw: &str) -> Self {
        let raw = raw.trim();
        let split = |prefix: &str| -> Option<String> {
            raw.strip_prefix(prefix)
                .map(|rest| rest.trim().trim_start_matches(':').trim().to_string())
                .filter(|rest| !rest.is_empty())
        };
        if raw.to_ascii_lowercase().starts_with("audio device error") {
            Self { kind: AudioIssueKind::NoDevice, detail: split("Audio device error") }
        } else if raw.to_ascii_lowercase().starts_with("unreadable audio file") {
            Self { kind: AudioIssueKind::Decode, detail: split("Unreadable audio file") }
        } else {
            Self { kind: AudioIssueKind::Device, detail: Some(raw.to_string()) }
        }
    }
}

/// Car-audio "previous" policy: inside a CUE sheet the core's `prev_track`
/// applies the 3 s rule itself; a plain file restarts when past 3 s, else
/// goes to the previous playlist entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrevAction {
    PrevCueTrack,
    RestartCurrent,
    PreviousFile,
}

pub fn prev_action(elapsed_ms: u64, has_cue_tracks: bool) -> PrevAction {
    if has_cue_tracks {
        PrevAction::PrevCueTrack
    } else if elapsed_ms > PREV_RESTART_THRESHOLD_MS {
        PrevAction::RestartCurrent
    } else {
        PrevAction::PreviousFile
    }
}

/// Clamps a rewind / forward step to `0..=duration`; 0 when no track is loaded.
pub fn step_position(pos_ms: u64, dur_ms: u64, delta_ms: i64) -> u64 {
    if dur_ms == 0 {
        return 0;
    }
    let next = pos_ms as i64 + delta_ms;
    next.clamp(0, dur_ms as i64) as u64
}

/// `m:ss` elapsed / total time for the HUD and the state line.
pub fn format_ms(ms: u64) -> String {
    let total = ms / 1000;
    format!("{}:{:02}", total / 60, total % 60)
}

/// Display title for the HUD: tags / CUE metadata (which already carries the
/// track number + title + artist) win over the file name.
pub fn hud_title(meta: Option<&str>, file_name: Option<&str>) -> String {
    meta.filter(|m| !m.trim().is_empty())
        .or(file_name)
        .unwrap_or("")
        .to_string()
}

/// Turns the configured music source into a playable file or folder. A CUE
/// sheet resolves to the audio file named by its `FILE` line; everything
/// else must exist as a file or folder.
pub fn resolve_music_source(path: &Path) -> Option<PathBuf> {
    let is_cue = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cue"));
    if is_cue {
        let bytes = std::fs::read(path).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        for line in text.lines() {
            let line = line.trim();
            let Some(rest) = line.strip_prefix("FILE") else {
                continue;
            };
            let rest = rest.trim();
            let name = if let Some(quoted) = rest.strip_prefix('"') {
                quoted.split('"').next().unwrap_or("")
            } else {
                rest.split_whitespace().next().unwrap_or("")
            };
            if name.is_empty() {
                continue;
            }
            let candidate = if Path::new(name).is_absolute() {
                PathBuf::from(name)
            } else {
                parent.join(name)
            };
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        return None;
    }
    (path.is_file() || path.is_dir()).then(|| path.to_path_buf())
}

/// Pure schedule for the HUD's 5 s idle auto-hide: remembers the last
/// interaction and the armed timeout's generation so stale timers are
/// ignored and mouse moves do not spawn a timer each time.
#[derive(Debug, Clone)]
pub struct HudAutoHide {
    idle: Duration,
    last_activity: Instant,
    generation: u64,
    armed_until: Option<Instant>,
}

impl HudAutoHide {
    pub fn new(idle: Duration, now: Instant) -> Self {
        Self { idle, last_activity: now, generation: 0, armed_until: None }
    }

    /// Whether the HUD is still inside its idle window.
    pub fn is_active(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_activity) < self.idle
    }

    /// Records an interaction at `now`. Returns the generation and delay of
    /// a new timeout to arm, or `None` when the armed timer is close enough
    /// (its callback re-arms by the remaining time if activity continued).
    pub fn wake(&mut self, now: Instant) -> Option<(u64, Duration)> {
        self.last_activity = now;
        let desired = now + self.idle;
        let slack = Duration::from_millis(HUD_TIMER_SLACK_MS);
        if let Some(armed) = self.armed_until
            && armed + slack >= desired
        {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.armed_until = Some(desired);
        Some((self.generation, self.idle))
    }

    /// A timeout with `generation` fired at `now`. Stale generations are
    /// ignored; if activity continued past the old deadline, returns the next
    /// generation and remaining delay to re-arm.
    pub fn on_timer(&mut self, generation: u64, now: Instant) -> Option<(u64, Duration)> {
        if generation != self.generation {
            return None;
        }
        self.armed_until = None;
        let desired = self.last_activity + self.idle;
        if now < desired {
            let delay = desired - now;
            self.generation = self.generation.wrapping_add(1);
            self.armed_until = Some(now + delay);
            return Some((self.generation, delay));
        }
        None
    }
}

#[derive(Default)]
struct ScanState {
    generation: u64,
    scanning: bool,
    cancel: Option<Arc<AtomicBool>>,
    files: Option<Vec<PathBuf>>,
}

/// Shared audio-service state; only the signals and `hud_visible` are public
/// (views read them), the worker handles stay private to this module.
pub struct AudioInner {
    player: RefCell<AudioPlayer>,
    scan: RefCell<ScanState>,
    ticker: RefCell<Option<Spawned<()>>>,
    hud: RefCell<HudAutoHide>,
    seeking: Cell<Option<(u64, Instant)>>,
    // Signals read by the HUD (`hud.rs`) and the Music tab (`settings_ui/music.rs`).
    pub enabled: Signal<bool>,
    pub paused: Signal<bool>,
    /// Enabled, not paused and a track loaded (drives the HUD's play glyph).
    pub playing: Signal<bool>,
    pub scanning: Signal<bool>,
    pub count: Signal<Option<usize>>,
    pub track: Signal<Option<String>>,
    pub title: Signal<String>,
    pub pos_ms: Signal<u64>,
    pub dur_ms: Signal<u64>,
    pub cue_track: Signal<Option<usize>>,
    pub cue_count: Signal<usize>,
    pub issue: Signal<Option<AudioIssue>>,
    pub devices: Signal<Vec<String>>,
    /// Bumped on every device refresh so the Music tab rebuilds its select.
    pub devices_rev: Signal<u32>,
    pub hud_visible: Signal<bool>,
}

/// Cloneable handle stored on `AppState` (engine thread only, like the
/// viewer controller).
#[derive(Clone)]
pub struct AudioRuntime {
    pub inner: Rc<AudioInner>,
}

impl AudioRuntime {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            inner: Rc::new(AudioInner {
                player: RefCell::new(AudioPlayer::new()),
                scan: RefCell::new(ScanState::default()),
                ticker: RefCell::new(None),
                hud: RefCell::new(HudAutoHide::new(
                    Duration::from_secs(MUSIC_HUD_IDLE_SECONDS),
                    now,
                )),
                seeking: Cell::new(None),
                enabled: signal(false),
                paused: signal(false),
                playing: signal(false),
                scanning: signal(false),
                count: signal(None),
                track: signal(None),
                title: signal(String::new()),
                pos_ms: signal(0u64),
                dur_ms: signal(0u64),
                cue_track: signal(None),
                cue_count: signal(0usize),
                issue: signal(None),
                devices: signal(Vec::new()),
                devices_rev: signal(0u32),
                hud_visible: signal(false),
            }),
        }
    }
}

impl Default for AudioRuntime {
    fn default() -> Self {
        Self::new()
    }
}

fn set_if_changed<T: Clone + PartialEq + 'static>(sig: &Signal<T>, value: T) {
    if sig.get_untracked() != value {
        sig.set(value);
    }
}

impl AppState {
    /// Sends one audio intent to the service. The engine thread only queues
    /// commands, updates persisted flags and refreshes signals; scanning,
    /// decoding and output run on worker threads.
    pub fn send_audio(&self, command: AudioCommand) {
        log::debug!(target: "app.audio", "audio command: {:?}", command);
        self.audio_activity();
        match command {
            AudioCommand::SetEnabled(on) => self.audio_set_enabled(on),
            AudioCommand::SetSource(path) => self.audio_set_source(path),
            AudioCommand::Rescan => self.audio_rescan(),
            AudioCommand::Play => self.audio_play(),
            AudioCommand::Pause => self.audio_pause(),
            AudioCommand::TogglePlayPause => self.audio_toggle_play(),
            AudioCommand::PrevFile => self.audio_prev_file(),
            AudioCommand::NextFile => self.audio_next_smart(),
            AudioCommand::PrevSmart => self.audio_prev_smart(),
            AudioCommand::PrevTrack => self.audio_prev_track(),
            AudioCommand::NextTrack => self.audio_next_track(),
            AudioCommand::Seek(seconds) => self.audio_seek_seconds(seconds),
            AudioCommand::SetVolume(volume) => self.audio_set_volume(volume),
            AudioCommand::SetDevice(device) => self.audio_set_device(device),
            AudioCommand::RefreshDevices => self.audio_refresh_devices(),
        }
        self.audio_tick();
    }

    // ------------------------------------------------------------------
    // Boot / enable / scan
    // ------------------------------------------------------------------

    /// Restores the persisted music session after settings loaded: device
    /// selection, device list, and (when `play_music` is on) the playlist
    /// scan starting at `last_music_file` / `last_music_cue_track`.
    pub fn audio_boot(&self, settings: &Settings) {
        let inner = &self.audio.inner;
        set_if_changed(&inner.enabled, settings.play_music);
        set_if_changed(&inner.paused, settings.music_paused);
        if let Some(device) = settings.audio_device.clone() {
            inner.player.borrow().set_device(Some(device));
        }
        self.audio_refresh_devices();
        // cpal's first enumeration can race the engine start-up and come back
        // empty; retry once shortly after when that happens.
        let retry = self.clone();
        set_timeout(Duration::from_millis(1_200), move || {
            if retry.audio.inner.devices.get_untracked().is_empty() {
                retry.audio_refresh_devices();
            }
        });
        if settings.play_music {
            self.audio_ensure_ticker();
            self.audio_rescan();
            self.audio_activity();
        }
        self.audio_tick();
    }

    fn audio_set_enabled(&self, on: bool) {
        let was_on = self.settings.with_untracked(|d| d.play_music);
        if on == was_on {
            if on {
                self.audio_activity();
            }
            return;
        }
        if on {
            self.update_settings(|d| {
                d.play_music = true;
                d.music_paused = false;
            });
            set_if_changed(&self.audio.inner.enabled, true);
            set_if_changed(&self.audio.inner.paused, false);
            self.audio_ensure_ticker();
            self.audio_rescan();
            self.audio_activity();
        } else {
            self.update_settings(|d| d.play_music = false);
            set_if_changed(&self.audio.inner.enabled, false);
            self.audio_cancel_scan();
            self.audio_cancel_ticker();
            self.audio_stop_player();
            self.audio_clear_issue();
            self.audio_refresh_hud_visibility();
            self.note("Background music off");
        }
    }

    fn audio_set_source(&self, path: PathBuf) {
        let is_cue = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cue"));
        let file = path.is_file() && !is_cue;
        self.update_settings(|d| {
            d.music_path = Some(path.clone());
            d.last_music_file = file.then(|| path.clone());
            d.last_music_cue_track = None;
            d.music_paused = false;
        });
        set_if_changed(&self.audio.inner.paused, false);
        if self.settings.with_untracked(|d| d.play_music) {
            self.audio_rescan();
        }
        self.note(format!("Music source: {}", path.display()));
    }

    /// Cancels the running scan (if any) and marks the service not scanning.
    fn audio_cancel_scan(&self) {
        let mut scan = self.audio.inner.scan.borrow_mut();
        scan.generation = scan.generation.wrapping_add(1);
        if let Some(cancel) = scan.cancel.take() {
            cancel.store(false, Ordering::Relaxed);
        }
        scan.scanning = false;
        scan.files = None;
        drop(scan);
        set_if_changed(&self.audio.inner.scanning, false);
        set_if_changed(&self.audio.inner.count, None);
    }

    /// Re-scans `music_path` on the blocking pool and, when files are found,
    /// hands the playlist to the core player starting at the persisted track.
    fn audio_rescan(&self) {
        let enabled = self.settings.with_untracked(|d| d.play_music);
        self.audio_cancel_scan();
        if !enabled {
            self.audio_stop_player();
            return;
        }
        let Some(raw) = self.settings.with_untracked(|d| d.music_path.clone()) else {
            self.audio_stop_player();
            self.audio_report_issue(AudioIssue { kind: AudioIssueKind::NoSource, detail: None });
            return;
        };
        let cancel = Arc::new(AtomicBool::new(true));
        let generation = {
            let mut scan = self.audio.inner.scan.borrow_mut();
            scan.generation = scan.generation.wrapping_add(1);
            scan.scanning = true;
            scan.cancel = Some(Arc::clone(&cancel));
            scan.generation
        };
        set_if_changed(&self.audio.inner.scanning, true);
        self.audio_clear_issue();

        let state = self.clone();
        let scan_raw = raw.clone();
        spawn(async move {
            let files = blocking(move || match resolve_music_source(&scan_raw) {
                Some(source) => siv_core::audio::collect_music_files(&source, Some(cancel)),
                None => Vec::new(),
            })
            .await;
            match files {
                Ok(files) => state.audio_scan_finished(generation, raw, files),
                Err(err) => {
                    log::warn!(target: "app.audio", "music scan task failed: {err}");
                    state.audio_scan_failed(generation, err.to_string());
                }
            }
        });
    }

    fn audio_scan_finished(&self, generation: u64, raw: PathBuf, files: Vec<PathBuf>) {
        {
            let mut scan = self.audio.inner.scan.borrow_mut();
            if scan.generation != generation {
                return;
            }
            scan.scanning = false;
            scan.cancel = None;
            scan.files = (!files.is_empty()).then(|| files.clone());
        }
        set_if_changed(&self.audio.inner.scanning, false);
        if !self.settings.with_untracked(|d| d.play_music) {
            return;
        }
        if files.is_empty() {
            set_if_changed(&self.audio.inner.count, None);
            self.audio_stop_player();
            self.audio_report_issue(AudioIssue { kind: AudioIssueKind::NoAudio, detail: None });
            return;
        }
        let count = files.len();
        set_if_changed(&self.audio.inner.count, Some(count));
        self.audio_clear_issue();

        let (last_file, last_cue, paused, volume) = self
            .settings
            .with_untracked(|d| (d.last_music_file.clone(), d.last_music_cue_track, d.music_paused, d.volume));
        let start_idx = last_file.as_ref().and_then(|last| files.iter().position(|p| p == last));
        let start_track = if start_idx.is_some() { last_cue } else { None };
        self.audio.inner.seeking.set(None);
        {
            let mut player = self.audio.inner.player.borrow_mut();
            player.start_at(files, start_idx, start_track, paused);
            // `start_at` starts the worker thread; volume sent before that
            // would be dropped, so it follows the playlist command.
            player.set_volume(volume);
        }
        self.audio_ensure_ticker();
        set_if_changed(&self.audio.inner.paused, paused);
        log::info!(
            target: "app.audio",
            "music playlist ready: {count} file(s) from {} (start file {:?}, cue {:?})",
            raw.display(),
            start_idx,
            start_track
        );
        self.audio_activity();
        self.audio_schedule_sync(120);
    }

    fn audio_scan_failed(&self, generation: u64, detail: String) {
        if self.audio.inner.scan.borrow().generation != generation {
            return;
        }
        {
            let mut scan = self.audio.inner.scan.borrow_mut();
            scan.scanning = false;
            scan.cancel = None;
        }
        set_if_changed(&self.audio.inner.scanning, false);
        set_if_changed(&self.audio.inner.count, None);
        self.audio_stop_player();
        self.audio_report_issue(AudioIssue { kind: AudioIssueKind::Device, detail: Some(detail) });
    }

    fn audio_stop_player(&self) {
        self.audio.inner.player.borrow_mut().stop();
        self.audio.inner.seeking.set(None);
        let inner = &self.audio.inner;
        set_if_changed(&inner.track, None);
        set_if_changed(&inner.title, String::new());
        set_if_changed(&inner.pos_ms, 0u64);
        set_if_changed(&inner.dur_ms, 0u64);
        set_if_changed(&inner.cue_track, None);
        set_if_changed(&inner.cue_count, 0usize);
        set_if_changed(&inner.playing, false);
        self.audio_refresh_hud_visibility();
    }

    // ------------------------------------------------------------------
    // Transport
    // ------------------------------------------------------------------

    fn audio_play(&self) {
        if !self.settings.with_untracked(|d| d.play_music) {
            self.audio_set_enabled(true);
            return;
        }
        let failed_playlist = matches!(
            self.audio.inner.issue.get_untracked(),
            Some(AudioIssue { kind: AudioIssueKind::Decode | AudioIssueKind::NoAudio | AudioIssueKind::NoSource, .. })
        );
        let files_ready = self.audio.inner.scan.borrow().files.is_some() && !failed_playlist;
        if !files_ready {
            // Nothing playable loaded (failed scan / decode error / empty source): try again.
            self.audio_rescan();
            return;
        }
        self.update_settings(|d| d.music_paused = false);
        set_if_changed(&self.audio.inner.paused, false);
        if let Some(AudioIssue { kind: AudioIssueKind::NoSource | AudioIssueKind::NoAudio, .. }) =
            self.audio.inner.issue.get_untracked()
        {
            self.audio_clear_issue();
        }
        self.audio.inner.player.borrow().play();
        self.audio_activity();
        self.audio_schedule_sync(120);
    }

    fn audio_pause(&self) {
        if !self.settings.with_untracked(|d| d.play_music) {
            return;
        }
        self.update_settings(|d| d.music_paused = true);
        set_if_changed(&self.audio.inner.paused, true);
        set_if_changed(&self.audio.inner.playing, false);
        self.audio.inner.player.borrow().pause();
        self.audio_activity();
    }

    fn audio_toggle_play(&self) {
        let enabled = self.settings.with_untracked(|d| d.play_music);
        let paused = self.settings.with_untracked(|d| d.music_paused);
        if !enabled || paused {
            self.audio_play();
        } else {
            self.audio_pause();
        }
    }

    fn audio_prev_file(&self) {
        if !self.settings.with_untracked(|d| d.play_music) {
            return;
        }
        self.audio.inner.seeking.set(None);
        self.audio.inner.player.borrow().prev_file();
        self.audio_schedule_sync(120);
    }

    /// "Next": inside a CUE sheet advance to the next track (the core's
    /// `next_track` clears the sink on the last track, which makes its feed
    /// loop continue with the next playlist entry); otherwise next file.
    fn audio_next_smart(&self) {
        if !self.settings.with_untracked(|d| d.play_music) {
            return;
        }
        let has_cue = self.audio.inner.player.borrow().has_tracks();
        self.audio.inner.seeking.set(None);
        {
            let player = self.audio.inner.player.borrow();
            if has_cue {
                player.next_track();
            } else {
                player.next_file();
            }
        }
        self.audio_activity();
        self.audio_schedule_sync(120);
    }

    fn audio_prev_track(&self) {
        if !self.settings.with_untracked(|d| d.play_music) {
            return;
        }
        self.audio.inner.seeking.set(None);
        self.audio.inner.player.borrow().prev_track();
        self.audio_schedule_sync(120);
    }

    fn audio_next_track(&self) {
        if !self.settings.with_untracked(|d| d.play_music) {
            return;
        }
        self.audio.inner.seeking.set(None);
        self.audio.inner.player.borrow().next_track();
        self.audio_schedule_sync(120);
    }

    /// The `MusicPrev` action: car-audio rule (restart when past 3 s, else
    /// the previous file; CUE sheets defer to the core's per-track rule).
    pub fn audio_prev_smart(&self) {
        if !self.settings.with_untracked(|d| d.play_music) {
            return;
        }
        let has_cue = self.audio.inner.player.borrow().has_tracks();
        let elapsed = self.audio.inner.pos_ms.get_untracked();
        match prev_action(elapsed, has_cue) {
            PrevAction::PrevCueTrack => self.audio_prev_track(),
            PrevAction::RestartCurrent => self.audio_seek_ms(0),
            PrevAction::PreviousFile => self.audio_prev_file(),
        }
        self.audio_activity();
    }

    /// Rewind / fast-forward by `delta_seconds` (HUD ◀◀ / ▶▶, clamped).
    pub fn audio_step(&self, delta_seconds: f64) {
        if !self.settings.with_untracked(|d| d.play_music) {
            return;
        }
        let dur = self.audio.inner.dur_ms.get_untracked();
        let cur = self.audio.inner.pos_ms.get_untracked();
        let target = step_position(cur, dur, (delta_seconds * 1000.0).round() as i64);
        if dur > 0 {
            self.audio_seek_ms(target);
        }
    }

    fn audio_seek_seconds(&self, seconds: f64) {
        if !seconds.is_finite() {
            return;
        }
        let ms = (seconds.max(0.0) * 1000.0).round() as u64;
        self.audio_seek_ms(ms);
    }

    fn audio_seek_ms(&self, ms: u64) {
        if !self.settings.with_untracked(|d| d.play_music) {
            return;
        }
        let dur = self.audio.inner.dur_ms.get_untracked();
        let target = if dur > 0 { ms.min(dur) } else { ms };
        self.audio.inner.player.borrow().seek(Duration::from_millis(target));
        self.audio.inner.seeking.set(Some((target, Instant::now())));
        set_if_changed(&self.audio.inner.pos_ms, target);
        self.audio_activity();
        self.audio_schedule_sync(120);
    }

    fn audio_set_volume(&self, volume: f32) {
        let volume = if volume.is_finite() { volume.clamp(0.0, 1.0) } else { 0.0 };
        self.update_settings(|d| d.volume = volume);
        self.audio.inner.player.borrow().set_volume(volume);
    }

    fn audio_set_device(&self, device: Option<String>) {
        let device = device.filter(|name| !name.is_empty() && name != "default");
        self.update_settings(|d| d.audio_device = device.clone());
        self.audio.inner.player.borrow().set_device(device.clone());
        self.audio_clear_issue();
        self.note(match &device {
            Some(name) => format!("Audio output device: {name}"),
            None => "Audio output device: default".to_string(),
        });
        self.audio_schedule_sync(400);
    }

    /// Enumerates output devices on the blocking pool (cpal enumeration can
    /// stall the engine thread on some drivers).
    pub fn audio_refresh_devices(&self) {
        let state = self.clone();
        spawn(async move {
            let devices = blocking(|| AudioPlayer::new().list_devices()).await.unwrap_or_default();
            state.audio_set_devices(devices);
        });
    }

    fn audio_set_devices(&self, devices: Vec<String>) {
        set_if_changed(&self.audio.inner.devices, devices);
        let rev = self.audio.inner.devices_rev.get_untracked().wrapping_add(1);
        self.audio.inner.devices_rev.set(rev);
    }

    // ------------------------------------------------------------------
    // Engine-thread ticker: player slots -> signals
    // ------------------------------------------------------------------

    fn audio_ensure_ticker(&self) {
        let mut ticker = self.audio.inner.ticker.borrow_mut();
        if ticker.is_some() {
            return;
        }
        let state = self.clone();
        *ticker = Some(set_interval(MUSIC_PLAYING_REPAINT_INTERVAL, move || {
            state.audio_tick();
        }));
    }

    fn audio_cancel_ticker(&self) {
        if let Some(ticker) = self.audio.inner.ticker.borrow_mut().take() {
            ticker.cancel();
        }
    }

    fn audio_schedule_sync(&self, delay_ms: u64) {
        let state = self.clone();
        set_timeout(Duration::from_millis(delay_ms), move || state.audio_tick());
    }

    /// Mirrors the player's lock-free slots into the UI signals (only writing
    /// changed values), reports new backend errors and persists the current
    /// track / CUE index. Cheap enough for the 500 ms ticker.
    pub fn audio_tick(&self) {
        if !self.settings.with_untracked(|d| d.play_music) {
            self.audio_refresh_hud_visibility();
            return;
        }
        let inner = &self.audio.inner;

        let raw_error = inner.player.borrow().take_error();
        if let Some(raw) = raw_error {
            let issue = AudioIssue::classify(&raw);
            let stop_after = issue.kind == AudioIssueKind::Decode;
            self.audio_report_issue(issue);
            if stop_after {
                // A corrupt / unsupported file would otherwise be retried
                // forever by the core's feed loop: stop it and mark paused.
                inner.player.borrow_mut().stop();
                self.update_settings(|d| d.music_paused = true);
                set_if_changed(&inner.paused, true);
            }
        }
        if inner.player.borrow().take_needs_restart() {
            log::warn!(target: "app.audio", "audio watchdog requested a restart; re-scanning");
            self.audio_rescan();
            return;
        }

        let (track, path, meta, dur_ms, raw_pos_ms, cue_idx, cue_count, has_cue) = {
            let player = inner.player.borrow();
            (
                player.get_current_track(),
                player.get_current_track_path(),
                player.get_metadata(),
                player.get_duration_ms(),
                player.get_pos_ms(),
                player.get_current_cue_track(),
                player.get_cue_markers().len(),
                player.has_tracks(),
            )
        };

        // Seek lock: show the requested target until the decoder catches up.
        let mut pos_ms = raw_pos_ms;
        if let Some((target, at)) = inner.seeking.get() {
            if raw_pos_ms.abs_diff(target) < 2_000 || at.elapsed() >= SEEK_LOCK_TIMEOUT {
                inner.seeking.set(None);
            } else {
                pos_ms = target;
            }
        }

        let cue_track = if has_cue { cue_idx } else { None };
        let cue_count = if has_cue { cue_count } else { 0 };

        // Persist the playing file / CUE track for session restore.
        if let Some(current_path) = &path {
            let (last_file, last_cue) = self
                .settings
                .with_untracked(|d| (d.last_music_file.clone(), d.last_music_cue_track));
            if last_file.as_ref() != Some(current_path) || last_cue != cue_track {
                let current_path = current_path.clone();
                self.update_settings(|d| {
                    d.last_music_file = Some(current_path);
                    d.last_music_cue_track = cue_track;
                });
            }
        }

        let title = hud_title(meta.as_deref(), track.as_deref());
        let doc_paused = self.settings.with_untracked(|d| d.music_paused);
        let playing = !doc_paused && track.is_some() && dur_ms > 0;
        set_if_changed(&inner.track, track);
        set_if_changed(&inner.title, title);
        set_if_changed(&inner.pos_ms, pos_ms);
        set_if_changed(&inner.dur_ms, dur_ms);
        set_if_changed(&inner.cue_track, cue_track);
        set_if_changed(&inner.cue_count, cue_count);
        set_if_changed(&inner.paused, doc_paused);
        set_if_changed(&inner.playing, playing);

        // Playback recovered: drop a stale device error.
        if playing {
            if let Some(AudioIssue { kind: AudioIssueKind::NoDevice | AudioIssueKind::Device, .. }) =
                inner.issue.get_untracked()
            {
                self.audio_clear_issue();
            }
        }
        self.audio_refresh_hud_visibility();
    }

    // ------------------------------------------------------------------
    // HUD activity / auto-hide
    // ------------------------------------------------------------------

    /// Records a user interaction (mouse move over the canvas, transport,
    /// volume, source change, track change): shows the HUD and (re)arms its
    /// idle hide timer when needed.
    pub fn audio_activity(&self) {
        let now = Instant::now();
        let armed = self.audio.inner.hud.borrow_mut().wake(now);
        log::debug!(target: "app.audio", "audio activity: arm={:?}", armed);
        self.audio_refresh_hud_visibility();
        if let Some((generation, delay)) = armed {
            let state = self.clone();
            set_timeout(delay, move || state.audio_hud_timer(generation));
        }
    }

    fn audio_hud_timer(&self, generation: u64) {
        let next = self.audio.inner.hud.borrow_mut().on_timer(generation, Instant::now());
        log::debug!(target: "app.audio", "HUD timer gen={generation} fired -> next={:?}", next.map(|(g, d)| (g, d.as_millis())));
        self.audio_refresh_hud_visibility();
        if let Some((generation, delay)) = next {
            let state = self.clone();
            set_timeout(delay, move || state.audio_hud_timer(generation));
        }
    }

    /// Called after the "Show music overlay" switch changes.
    pub fn audio_osd_changed(&self) {
        self.audio_activity();
    }

    fn audio_refresh_hud_visibility(&self) {
        let active = self.audio.inner.hud.borrow().is_active(Instant::now());
        let (enabled, show_osd) = self.settings.with_untracked(|d| (d.play_music, d.show_music_osd));
        let has_track = self.audio.inner.track.get_untracked().is_some();
        let has_duration = self.audio.inner.dur_ms.get_untracked() > 0;
        let visible = enabled && show_osd && active && has_track && has_duration;
        set_if_changed(&self.audio.inner.hud_visible, visible);
    }

    // ------------------------------------------------------------------
    // Errors
    // ------------------------------------------------------------------

    /// Localized text for an issue (reads the locale signal reactively).
    pub fn audio_issue_text(&self, issue: &AudioIssue) -> String {
        let _ = self.locale.get();
        issue_message(issue)
    }

    fn audio_report_issue(&self, issue: AudioIssue) {
        let changed = self.audio.inner.issue.get_untracked().as_ref() != Some(&issue);
        set_if_changed(&self.audio.inner.issue, Some(issue.clone()));
        if changed {
            let text = {
                let _ = self.locale.get();
                issue_message(&issue)
            };
            log::warn!(target: "app.audio", "{text}");
            self.note(text);
        }
    }

    fn audio_clear_issue(&self) {
        set_if_changed(&self.audio.inner.issue, None);
    }
}

/// Localized message for `issue` in the active rust-i18n locale.
pub fn issue_message(issue: &AudioIssue) -> String {
    let detail = issue.detail.clone().unwrap_or_default();
    match issue.kind {
        AudioIssueKind::NoSource => rust_i18n::t!("music.error.no_source").into_owned(),
        AudioIssueKind::NoAudio => rust_i18n::t!("music.error.no_audio").into_owned(),
        AudioIssueKind::NoDevice => {
            rust_i18n::t!("music.error.no_device", err = detail).into_owned()
        }
        AudioIssueKind::Decode => rust_i18n::t!("music.error.decode", name = detail).into_owned(),
        AudioIssueKind::Device => rust_i18n::t!("music.error.device", err = detail).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "siv-audio-test-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn smart_prev_command_is_the_five_key_bar_previous() {
        // The UI's ⏮ must use the car-audio rule, not the raw playlist step.
        assert_eq!(AudioCommand::PrevSmart.name(), "PrevSmart");
        assert_ne!(AudioCommand::PrevSmart, AudioCommand::PrevFile);
        assert_eq!(prev_action(3_001, false), PrevAction::RestartCurrent);
        assert_eq!(prev_action(3_000, false), PrevAction::PreviousFile);
    }

    #[test]
    fn prev_policy_follows_car_audio_rule() {
        assert_eq!(prev_action(0, false), PrevAction::PreviousFile);
        assert_eq!(prev_action(3_000, false), PrevAction::PreviousFile);
        assert_eq!(prev_action(3_001, false), PrevAction::RestartCurrent);
        assert_eq!(prev_action(60_000, false), PrevAction::RestartCurrent);
        // CUE sheets: the core's prev_track applies the same 3 s rule per track.
        assert_eq!(prev_action(500, true), PrevAction::PrevCueTrack);
        assert_eq!(prev_action(40_000, true), PrevAction::PrevCueTrack);
    }

    #[test]
    fn step_and_time_helpers() {
        assert_eq!(step_position(5_000, 200_000, 10_000), 15_000);
        assert_eq!(step_position(5_000, 200_000, -10_000), 0);
        assert_eq!(step_position(198_000, 200_000, 10_000), 200_000);
        assert_eq!(step_position(5_000, 0, 10_000), 0);
        assert_eq!(format_ms(0), "0:00");
        assert_eq!(format_ms(65_999), "1:05");
        assert_eq!(format_ms(3_600_000), "60:00");
        assert_eq!(hud_title(Some("2. Song - Artist"), Some("02.mp3")), "2. Song - Artist");
        assert_eq!(hud_title(None, Some("song.flac")), "song.flac");
        assert_eq!(hud_title(Some("  "), Some("song.flac")), "song.flac");
        assert_eq!(hud_title(None, None), "");
    }

    #[test]
    fn issue_classification() {
        let device = AudioIssue::classify("Audio device error: no default output device");
        assert_eq!(device.kind, AudioIssueKind::NoDevice);
        assert_eq!(device.detail.as_deref(), Some("no default output device"));
        let decode = AudioIssue::classify("Unreadable audio file: broken.mp3");
        assert_eq!(decode.kind, AudioIssueKind::Decode);
        assert_eq!(decode.detail.as_deref(), Some("broken.mp3"));
        let other = AudioIssue::classify("something else");
        assert_eq!(other.kind, AudioIssueKind::Device);
        assert_eq!(other.detail.as_deref(), Some("something else"));
    }

    #[test]
    fn hud_auto_hide_tracks_activity_and_ignores_stale_timers() {
        let idle = Duration::from_secs(5);
        let t0 = Instant::now();
        let mut hud = HudAutoHide::new(idle, t0);
        assert!(hud.is_active(t0));
        assert!(!hud.is_active(t0 + idle));

        // First interaction arms a timer with generation 1.
        let (g1, delay) = hud.wake(t0).unwrap();
        assert_eq!(delay, idle);
        // Another interaction within the slack window reuses the armed timer.
        assert!(hud.wake(t0 + Duration::from_millis(100)).is_none());

        // A later interaction bumps the generation; older timers are stale.
        let (g2, _) = hud.wake(t0 + Duration::from_millis(600)).unwrap();
        assert!(g2 != g1);
        assert!(hud.on_timer(g1, t0 + Duration::from_secs(1)).is_none());
        assert!(hud.on_timer(999, t0 + idle + Duration::from_millis(500)).is_none());
        assert!(hud.is_active(t0 + idle));

        // Activity at 0.6 s means the deadline is 5.6 s; a timer at 5.0 s re-arms.
        let (g3, remaining) = hud.on_timer(g2, t0 + idle).unwrap();
        assert_eq!(remaining, Duration::from_millis(600));
        // The replaced timer (g2) is now stale.
        assert!(hud.on_timer(g2, t0 + idle + Duration::from_millis(600)).is_none());
        // No activity after that: the re-armed timer fires and the HUD is idle.
        assert!(hud.on_timer(g3, t0 + idle + Duration::from_millis(600)).is_none());
        assert!(!hud.is_active(t0 + idle + Duration::from_millis(600)));

        // Waking after idle arms a fresh timer.
        let (g4, _) = hud.wake(t0 + Duration::from_secs(20)).unwrap();
        assert!(g4 != g3);
        assert!(hud.is_active(t0 + Duration::from_secs(20)));
        assert!(!hud.is_active(t0 + Duration::from_secs(25)));
    }

    #[test]
    fn cue_source_resolves_file_entry_and_playlist_is_sorted() {
        let dir = temp_dir("scan");
        let album = dir.join("album.flac");
        std::fs::write(&album, b"not really flac").unwrap();
        let cue = dir.join("album.cue");
        std::fs::write(
            &cue,
            "PERFORMER \"Artist\"\nFILE \"album.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n",
        )
        .unwrap();
        assert_eq!(resolve_music_source(&cue), Some(album.clone()));
        assert_eq!(resolve_music_source(&dir), Some(dir.clone()));
        assert_eq!(resolve_music_source(&dir.join("missing.mp3")), None);

        // Playlist ordering: stable lexicographic path order, unsupported skipped.
        let music = dir.join("music");
        std::fs::create_dir_all(music.join("sub")).unwrap();
        for name in ["b.mp3", "a.flac", "notes.txt", "c.m3u"] {
            std::fs::write(music.join(name), b"x").unwrap();
        }
        std::fs::write(music.join("sub").join("d.wav"), b"x").unwrap();
        let files = siv_core::audio::collect_music_files(&music, None);
        let names: Vec<String> = files
            .iter()
            .map(|p| p.strip_prefix(&music).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(names, vec!["a.flac", "b.mp3", "c.m3u", "sub/d.wav"]);
        let single = siv_core::audio::collect_music_files(&album, None);
        assert_eq!(single, vec![album.clone()]);
        let cue_as_playlist = siv_core::audio::collect_music_files(&cue, None);
        assert!(cue_as_playlist.is_empty(), "core's collector skips .cue; the app resolves it first");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn music_error_and_transport_keys_exist_in_all_locales() {
        let _guard = crate::i18n::LOCALE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for (tag, _) in crate::i18n::LOCALES {
            rust_i18n::set_locale(tag);
            for key in [
                "music.rewind",
                "music.forward",
                "music.error.no_source",
                "music.error.no_audio",
                "music.error.no_device",
                "music.error.decode",
                "music.error.device",
            ] {
                let text = rust_i18n::t!(key).into_owned();
                assert_ne!(text, key, "missing {key} in {tag}");
            }
        }
        rust_i18n::set_locale("en");
    }
}