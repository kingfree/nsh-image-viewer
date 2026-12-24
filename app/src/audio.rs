// SPDX-License-Identifier: GPL-3.0-only
//! Background-music seam.
//!
//! The audio backend (rodio/symphonia/lofty port from upstream `src/audio`)
//! lands in a later wave. The settings page and transport buttons already
//! speak this command vocabulary; [`AppState::send_audio`] applies the state
//! part (paused / volume in the settings document) and only logs the playback
//! command until a backend is connected.

use std::path::PathBuf;

use crate::state::AppState;

/// One background-music intent. Kept deliberately close to upstream's music
/// actions so the later audio service can consume it unchanged.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioCommand {
    /// Start or stop the music player (`play_music`).
    SetEnabled(bool),
    /// Pick a new music source: one file, a folder, or a CUE sheet.
    SetSource(PathBuf),
    Play,
    Pause,
    TogglePlayPause,
    /// Previous / next file in the scanned playlist.
    PrevFile,
    NextFile,
    /// Previous / next CUE track inside the current file.
    PrevTrack,
    NextTrack,
    /// Seek to `seconds` in the current track.
    Seek(f64),
    /// Playback volume, 0.0..=1.0.
    SetVolume(f32),
    /// Re-scan the configured source (after changing the folder).
    Rescan,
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
            AudioCommand::PrevTrack => "PrevTrack",
            AudioCommand::NextTrack => "NextTrack",
            AudioCommand::Seek(_) => "Seek",
            AudioCommand::SetVolume(_) => "SetVolume",
            AudioCommand::Rescan => "Rescan",
        }
    }
}

impl AppState {
    /// Sends one audio intent to the (not yet connected) backend. The engine
    /// thread only logs and updates the persisted music flags; no I/O here.
    pub fn send_audio(&self, command: AudioCommand) {
        log::info!(target: "app.audio", "audio command (seam, no backend): {:?}", command);
        match &command {
            AudioCommand::TogglePlayPause => {
                let paused = self.settings.with_untracked(|s| s.music_paused);
                let next = !paused;
                self.update_settings(|s| s.music_paused = next);
                self.note(if next { "Music paused (backend pending)" } else { "Music play requested (backend pending)" });
            }
            AudioCommand::Play => {
                self.update_settings(|s| s.music_paused = false);
                self.note("Music play requested (backend pending)");
            }
            AudioCommand::Pause => {
                self.update_settings(|s| s.music_paused = true);
                self.note("Music paused (backend pending)");
            }
            AudioCommand::SetEnabled(on) => {
                self.update_settings(|s| s.play_music = *on);
                self.note(if *on { "Background music on (backend pending)" } else { "Background music off" });
            }
            AudioCommand::PrevFile | AudioCommand::NextFile | AudioCommand::PrevTrack | AudioCommand::NextTrack => {
                self.note(format!("{} requested (backend pending)", command.name()));
            }
            _ => {}
        }
    }
}
