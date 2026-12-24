// SPDX-License-Identifier: GPL-3.0-only
//! Background-music settings tab (upstream `src/ui/settings/music.rs`).
//!
//! Layout and bindings only: play/OSD/paused/volume/source are persisted in
//! `Settings`, while playback commands go to the `AudioCommand` seam (the
//! audio backend arrives in a later wave).

use std::path::PathBuf;

use nsh_core::element::{file_dialog, spawn};
use nsh_core::prelude::*;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::audio::AudioCommand;
use crate::i18n::tr;
use crate::settings_ui::{clean, seam_note};
use crate::state::AppState;

/// Audio file extensions offered by the music file picker.
pub const MUSIC_EXTENSIONS: &[&str] = &["mp3", "flac", "wav", "ogg", "m4a", "aac", "wma", "ape", "opus", "cue"];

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
                        .p_2()
                        .rounded(px(tokens().radius_sm))
                        .bg(move || tokens().muted)
                        .child(label(move || {
                            s_source.locate_music_source()
                        }).text_xs().text_color(move || tokens().muted_foreground)),
                )
                .child(setting_row(
                    move || tr(&s_osd.locale, "label.show_music_osd"),
                    switch(
                        move || s_osd.settings.with(|d| d.show_music_osd),
                        "",
                        move |on| s_osd.update_settings(|d| d.show_music_osd = on),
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
                            move || s_prev.send_audio(AudioCommand::PrevFile),
                        ))
                        .child(icon_button(
                            "◀◀",
                            move || tr(&s_prev_track.locale, "music.prev_track"),
                            ButtonVariant::Ghost,
                            ControlSize::Small,
                            move || s_prev_track.send_audio(AudioCommand::PrevTrack),
                        ))
                        .child(icon_button(
                            move || {
                                if s_toggle.settings.with(|d| d.music_paused) { "▶" } else { "❚❚" }
                            },
                            move || tr(&s_toggle.locale, "music.play_pause"),
                            ButtonVariant::Secondary,
                            ControlSize::Small,
                            move || s_toggle.send_audio(AudioCommand::TogglePlayPause),
                        ))
                        .child(icon_button(
                            "▶▶",
                            move || tr(&s_next_track.locale, "music.next_track"),
                            ButtonVariant::Ghost,
                            ControlSize::Small,
                            move || s_next_track.send_audio(AudioCommand::NextTrack),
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
                        s_vol_ctl.update_settings(|d| d.volume = volume);
                        s_vol_ctl.send_audio(AudioCommand::SetVolume(volume));
                    },
                ))
                .child(setting_row(
                    move || tr(&s_device.locale, "music.output_device"),
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            select(
                                vec![SelectItem::new("default", tr(&state.locale, "music.default_device"))],
                                move || Some(SharedString::from("default")),
                                "Default Device",
                                move || tr(&s_device.locale, "music.output_device"),
                                ControlSize::Small,
                                move |_| {
                                    s_device.note("Audio device selection arrives with the audio backend");
                                },
                            )
                            .w(px(180.0)),
                        )
                        .child(icon_button(
                            "↻",
                            move || tr(&s_refresh.locale, "music.refresh_devices"),
                            ButtonVariant::Ghost,
                            ControlSize::Small,
                            move || s_refresh.note("Audio device selection arrives with the audio backend"),
                        )),
                ))
                .child(caption(move || {
                    let _ = s_status.locale.get();
                    let doc = s_status.settings.get();
                    let state_key = if !doc.play_music {
                        "music.is_off"
                    } else if doc.music_paused {
                        "music.is_paused"
                    } else {
                        "music.is_playing"
                    };
                    let mut line = tr(&s_status.locale, state_key);
                    if let Some(track) = doc.last_music_file {
                        let name = track
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| track.to_string_lossy().into_owned());
                        line = format!("{line} — {name}");
                    }
                    line
                })),
        ))
        .child(seam_note("music.backend_pending", state))
}

impl AppState {
    /// Text shown for the current music source (file / folder path, or the
    /// "no supported file/folder" placeholder).
    pub fn locate_music_source(&self) -> String {
        let _ = self.locale.get();
        let doc = self.settings.get();
        match doc.last_music_file.as_ref().or(doc.music_path.as_ref()) {
            Some(path) => path.to_string_lossy().into_owned(),
            None => tr(&self.locale, "label.no_music"),
        }
    }

    /// Picks a music file (or CUE sheet) or a music folder asynchronously and
    /// stores it in the settings document; the audio seam picks it up.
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

    /// Stores a picked music file or folder and notifies the audio seam.
    pub fn set_music_source(&self, path: PathBuf) {
        let file = path.is_file();
        self.update_settings(|d| {
            d.music_path = Some(path.clone());
            if file {
                d.last_music_file = Some(path.clone());
            } else {
                d.last_music_file = None;
            }
            d.music_paused = false;
        });
        self.send_audio(AudioCommand::SetSource(path));
        self.send_audio(AudioCommand::Rescan);
        self.note("Music source updated (backend pending)");
    }
}