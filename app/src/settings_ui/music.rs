// SPDX-License-Identifier: GPL-3.0-only
//! Background-music settings tab (upstream `src/ui/settings/music.rs`).
//!
//! Bound to the audio service (`crate::audio`): switches, source pickers,
//! the five-key transport bar, volume, output device and the live state line
//! read the service's signals and send `AudioCommand`s; persisted values go
//! through `Settings` / the background saver.

use std::path::PathBuf;

use nsh_core::element::{file_dialog, spawn};
use nsh_core::prelude::*;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::audio::{AudioCommand, STEP_SECONDS, format_ms};
use crate::i18n::tr;
use crate::settings_ui::clean;
use crate::state::AppState;

/// Audio file extensions offered by the music file picker (core formats plus
/// playlists/sheets; the scan resolves CUE sheets to their audio file).
pub const MUSIC_EXTENSIONS: &[&str] = &["mp3", "flac", "wav", "ogg", "m4a", "aac", "ape", "m3u", "cue"];

pub fn music_tab(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let s_play = state.clone();
    let s_source = state.clone();
    let s_dir = state.clone();
    let s_file = state.clone();
    let s_osd = state.clone();
    let s_track = state.clone();
    let s_prev = state.clone();
    let s_prev_track = state.clone();
    let s_toggle = state.clone();
    let s_next_track = state.clone();
    let s_next = state.clone();
    let s_vol = state.clone();
    let s_vol_ctl = state.clone();
    let s_device = state.clone();
    let s_refresh = state.clone();
    let s_status = state.clone();
    let s_badge = state.clone();
    let badge_issue = state.audio.inner.issue.clone();
    let status_issue = state.audio.inner.issue.clone();
    let toggle_glyph = state.clone();

    view()
        .flex_col()
        .gap_4()
        .child(settings_section(
            move || tr(&s.locale, "section.music"),
            view()
                .flex_col()
                .gap_2()
                .child(setting_row(
                    move || tr(&s_play.locale, "label.play_music"),
                    switch(
                        move || s_play.settings.with(|d| d.play_music),
                        "",
                        move |on| s_play.send_audio(AudioCommand::SetEnabled(on)),
                    )
                    .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "label.play_music")))
                    }),
                ))
                .child(setting_row_help(
                    move || tr(&s_source.locale, "section.music_source"),
                    move || tr(&s_source.locale, "hint.music_source"),
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(button_with_icon(
                            "♪",
                            move || clean(&s_dir.locale, "btn.pick_dir"),
                            ButtonVariant::Secondary,
                            ControlSize::Small,
                            move || s_dir.pick_music_source(false),
                        ))
                        .child(button_with_icon(
                            "♪",
                            move || clean(&s_file.locale, "btn.pick_file"),
                            ButtonVariant::Secondary,
                            ControlSize::Small,
                            move || s_file.pick_music_source(true),
                        )),
                ))
                .child(
                    view()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .rounded(px(tokens().radius_sm))
                        .bg(move || tokens().muted)
                        .child(label(move || s_source.locate_music_source()).text_xs().text_color(move || tokens().muted_foreground))
                        .child(text(move || library_badge(&s_badge))
                            .text_xs()
                            .text_color(move || {
                                if badge_issue.get().is_some() {
                                    tokens().danger
                                } else {
                                    tokens().accent_2
                                }
                            })
                            .whitespace_nowrap()
                            .truncate()),
                )
                .child(setting_row(
                    move || tr(&s_osd.locale, "label.show_music_osd"),
                    switch(
                        move || s_osd.settings.with(|d| d.show_music_osd),
                        "",
                        move |on| {
                            s_osd.update_settings(|d| d.show_music_osd = on);
                            s_osd.audio_osd_changed();
                        },
                    )
                    .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "label.show_music_osd")))
                    }),
                ))
                .child(setting_row(
                    move || tr(&s_track.locale, "section.music_playback"),
                    view()
                        .flex_row()
                        .items_center()
                        .gap_0()
                        .child(icon_button(
                            "|◀",
                            move || tr(&s_prev.locale, "music.prev_file"),
                            ButtonVariant::Ghost,
                            ControlSize::Small,
                            move || s_prev.send_audio(AudioCommand::PrevSmart),
                        ))
                        .child(icon_button(
                            "◀◀",
                            move || tr(&s_prev_track.locale, "music.rewind"),
                            ButtonVariant::Ghost,
                            ControlSize::Small,
                            move || s_prev_track.audio_step(-STEP_SECONDS),
                        ))
                        .child(icon_button(
                            move || if toggle_glyph.audio.inner.playing.get() { "❚❚" } else { "▶" },
                            move || tr(&s_toggle.locale, "music.play_pause"),
                            ButtonVariant::Secondary,
                            ControlSize::Small,
                            move || s_toggle.send_audio(AudioCommand::TogglePlayPause),
                        ))
                        .child(icon_button(
                            "▶▶",
                            move || tr(&s_next_track.locale, "music.forward"),
                            ButtonVariant::Ghost,
                            ControlSize::Small,
                            move || s_next_track.audio_step(STEP_SECONDS),
                        ))
                        .child(icon_button(
                            "▶|",
                            move || tr(&s_next.locale, "music.next_file"),
                            ButtonVariant::Ghost,
                            ControlSize::Small,
                            move || s_next.send_audio(AudioCommand::NextFile),
                        )),
                ))
                .child(slider(
                    move || clean(&s_vol.locale, "label.volume"),
                    move || (s_vol.settings.with(|d| d.volume) as f64 * 100.0).clamp(0.0, 100.0),
                    0.0,
                    100.0,
                    1.0,
                    |v| format!("{v:.0}%"),
                    false,
                    move |v| {
                        let volume = (v / 100.0).clamp(0.0, 1.0) as f32;
                        s_vol_ctl.send_audio(AudioCommand::SetVolume(volume));
                    },
                ))
                .child(setting_row(
                    move || tr(&s_device.locale, "music.output_device"),
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(device_select(&state))
                        .child(icon_button(
                            "↻",
                            move || tr(&s_refresh.locale, "music.refresh_devices"),
                            ButtonVariant::Ghost,
                            ControlSize::Small,
                            move || s_refresh.send_audio(AudioCommand::RefreshDevices),
                        )),
                ))
                .child(
                    text(move || music_status_line(&s_status))
                        .text_xs()
                        .text_color(move || {
                            if status_issue.get().is_some() {
                                tokens().danger
                            } else {
                                tokens().muted_foreground
                            }
                        })
                        .whitespace_nowrap()
                        .truncate(),
                ),
        ))
}

/// The scanning / "N files ready" / library-error line under the source path.
fn library_badge(state: &AppState) -> String {
    let _ = state.locale.get();
    let audio = &state.audio.inner;
    if audio.scanning.get() {
        return tr(&state.locale, "music.scanning");
    }
    if let Some(issue) = audio.issue.get() {
        if matches!(issue.kind, crate::audio::AudioIssueKind::NoAudio) {
            return state.audio_issue_text(&issue);
        }
    }
    match audio.count.get() {
        Some(count) if count > 0 => rust_i18n::t!("music.files_ready", count = count).into_owned(),
        _ => String::new(),
    }
}

/// The live state line under the controls: issue text, off, scanning,
/// ready-to-play, or "Playing/Paused — title (CUE i/n) · m:ss / m:ss".
fn music_status_line(state: &AppState) -> String {
    let _ = state.locale.get();
    let audio = &state.audio.inner;
    if let Some(issue) = audio.issue.get() {
        return state.audio_issue_text(&issue);
    }
    if !audio.enabled.get() {
        return tr(&state.locale, "music.is_off");
    }
    if audio.scanning.get() {
        return tr(&state.locale, "music.scanning");
    }
    let Some(track) = audio.track.get() else {
        return match audio.count.get() {
            Some(count) if count > 0 => rust_i18n::t!("music.files_ready", count = count).into_owned(),
            _ => tr(&state.locale, "music.is_off"),
        };
    };
    let paused = audio.paused.get();
    let mut line = tr(&state.locale, if paused { "music.is_paused" } else { "music.is_playing" });
    let title = audio.title.get();
    if !title.is_empty() && title != track {
        line.push(' ');
        line.push_str(&title);
    } else {
        line.push(' ');
        line.push_str(&track);
    }
    if let Some(index) = audio.cue_track.get() {
        let total = audio.cue_count.get();
        if total > 0 {
            line.push_str(&format!(" (CUE {}/{total})", index + 1));
        }
    }
    let dur = audio.dur_ms.get();
    if dur > 0 {
        line.push_str(&format!(" · {} / {}", format_ms(audio.pos_ms.get()), format_ms(dur)));
    }
    line
}

/// The output-device select. \`select\` takes its items once, so the select is
/// rebuilt (two alternating branches, keyed on \`devices_rev\`) whenever the
/// blocking device enumeration returns a new list.
fn device_select(state: &AppState) -> impl IntoElement + 'static {
    let even_state = state.clone();
    let odd_state = state.clone();
    let rev = state.audio.inner.devices_rev.clone();
    when(
        move || rev.get() % 2 == 0,
        move || device_select_branch(even_state.clone()),
    )
    .otherwise(move || device_select_branch(odd_state.clone()))
}

fn device_select_branch(state: AppState) -> impl IntoElement + 'static {
    let devices = state.audio.inner.devices.get_untracked();
    let mut items = vec![SelectItem::new(
        "default",
        tr(&state.locale, "music.default_device"),
    )];
    for (index, name) in devices.iter().enumerate() {
        items.push(SelectItem::new(format!("dev-{index}"), name.clone()));
    }
    let s_value = state.clone();
    let value_devices = devices.clone();
    let s_change = state.clone();
    let s_placeholder = state.clone();
    let s_label = state.clone();
    select(
        items,
        move || {
            let current = s_value.settings.with(|d| d.audio_device.clone());
            let value = current
                .and_then(|name| value_devices.iter().position(|d| *d == name))
                .map(|index| format!("dev-{index}"))
                .unwrap_or_else(|| "default".to_string());
            Some(SharedString::from(value))
        },
        move || tr(&s_placeholder.locale, "music.default_device"),
        move || tr(&s_label.locale, "music.output_device"),
        ControlSize::Small,
        move |picked| {
            let picked = picked.map(|value| value.to_string()).unwrap_or_else(|| "default".to_string());
            let device = if picked == "default" {
                None
            } else {
                picked
                    .strip_prefix("dev-")
                    .and_then(|index| index.parse::<usize>().ok())
                    .and_then(|index| devices.get(index).cloned())
            };
            s_change.send_audio(AudioCommand::SetDevice(device));
        },
    )
    .w(px(200.0))
}

impl AppState {
    /// Text shown for the current music source (the configured file / folder
    /// path, or the "no supported file/folder" placeholder).
    pub fn locate_music_source(&self) -> String {
        let _ = self.locale.get();
        let doc = self.settings.get();
        match doc.music_path.as_ref().or(doc.last_music_file.as_ref()) {
            Some(path) => path.to_string_lossy().into_owned(),
            None => tr(&self.locale, "label.no_music"),
        }
    }

    /// Picks a music file (or CUE sheet / .m3u) or a music folder
    /// asynchronously and hands it to the audio service.
    pub fn pick_music_source(&self, file: bool) {
        let state = self.clone();
        let title = tr(&self.locale, "section.music");
        spawn(async move {
            let mut dialog = file_dialog().title(title);
            if let Some(start) = state
                .settings
                .with_untracked(|d| d.music_path.clone())
                .and_then(|p| if p.is_dir() { Some(p) } else { p.parent().map(|p| p.to_path_buf()) })
                .or_else(|| state.last_image_dir.borrow().clone())
                && start.is_dir()
            {
                dialog = dialog.directory(start);
            }
            if file {
                let name = rust_i18n::t!("folder_picker.filter_music").into_owned();
                dialog = dialog.filter(nsh_core::file_dialog::FileFilter::new(name, MUSIC_EXTENSIONS.iter().copied()));
            }
            let picked = if file { dialog.open_file().await } else { dialog.open_folder().await };
            match picked {
                Ok(Some(path)) => state.set_music_source(path),
                Ok(None) => {}
                Err(err) => state.note(format!("Music picker failed: {err}")),
            }
        });
    }

    /// Stores a picked music file or folder (through the audio service, which
    /// updates the persisted settings and re-scans when music is enabled).
    pub fn set_music_source(&self, path: PathBuf) {
        self.send_audio(AudioCommand::SetSource(path));
    }
}