// SPDX-License-Identifier: GPL-3.0-only
//! Debounced background writer for `siv_settings.yaml`.
//!
//! The engine thread never serializes or writes YAML: it sends the newest
//! `Settings` snapshot over a std channel, and this worker thread coalesces
//! bursts for a short quiet period before writing the file (exe-adjacent,
//! per `siv_core::settings::settings_path`).

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use siv_core::settings::Settings;

/// How long the writer waits for a newer snapshot before writing.
const DEBOUNCE: Duration = Duration::from_millis(350);

/// Starts the saver thread. Returns the channel to send settings snapshots to
/// (`None` if the thread could not be started).
pub fn spawn_saver() -> Option<Sender<Settings>> {
    let (tx, rx) = channel::<Settings>();
    match std::thread::Builder::new()
        .name("siv-settings-save".into())
        .spawn(move || saver_loop(rx))
    {
        Ok(_) => Some(tx),
        Err(err) => {
            log::warn!(target: "app.settings", "cannot start the settings saver thread: {err}");
            None
        }
    }
}

fn saver_loop(rx: Receiver<Settings>) {
    loop {
        let Ok(mut latest) = rx.recv() else {
            return;
        };
        loop {
            match rx.recv_timeout(DEBOUNCE) {
                Ok(next) => latest = next,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => {
                    write(&latest);
                    return;
                }
            }
        }
        write(&latest);
    }
}

fn write(settings: &Settings) {
    let path = siv_core::settings::settings_path();
    match settings.save() {
        Ok(()) => log::debug!(target: "app.settings", "saved {}", path.display()),
        Err(err) => log::warn!(target: "app.settings", "saving {} failed: {err}", path.display()),
    }
}
