// SPDX-License-Identifier: GPL-3.0-only
//! In-app updates: checks GitHub Releases through `nsh-updater`, downloads
//! and verifies the release archive on a blocking worker, swaps the installed
//! app and restarts it.
//!
//! The packaged `nsh/assets/nsh-updater.json` (written by `nsh package` from
//! `nsh.json`'s `"updater"`) names the source, the version this build was
//! packaged as and the Ed25519 public key that signs `latest.json`.
//! Development runs and unpackaged builds have no such file, so the update
//! controls report "unavailable". Network and disk work run on `blocking`
//! workers; the engine thread only flips signals and calls `restart()`.

use std::cell::{Cell, RefCell};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nsh_core::element::{blocking, open_url};
use nsh_core::prelude::*;

use crate::i18n::tr;
use crate::state::AppState;

/// Where the packaged app keeps its updater configuration.
const CONFIG_CANDIDATES: [&str; 4] = [
    "nsh/assets/nsh-updater.json",
    "nsh/nsh-updater.json",
    "assets/nsh-updater.json",
    "nsh-updater.json",
];

/// The updater's user-visible state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdatePhase {
    /// No check ran yet.
    #[default]
    Idle,
    /// This build carries no updater configuration (development / portable build without it).
    Unavailable,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Installing,
    Error,
}

/// What the last check found and where its download is (engine thread only).
#[derive(Clone)]
pub struct PendingUpdate {
    pub config_id: String,
    pub config: Vec<u8>,
    pub available: nsh_updater::Available,
    pub archive: Option<PathBuf>,
}

/// Updater signals + shared progress, owned by `AppState`.
#[derive(Clone)]
pub struct UpdaterRuntime {
    pub phase: Signal<UpdatePhase>,
    pub available_version: Signal<String>,
    pub notes: Signal<String>,
    pub download_url: Signal<String>,
    /// Download progress in percent (0..=100), for `siv_ui::progress_bar`.
    pub progress: Signal<f32>,
    pub error: Signal<Option<String>>,
    pub can_install: Signal<bool>,
    pub busy: Signal<bool>,
    pub pending: Rc<RefCell<Option<PendingUpdate>>>,
    pub progress_cell: Arc<Mutex<(u64, Option<u64>)>>,
    pub auto_checked: Cell<bool>,
    pub check_gen: Cell<u64>,
}

impl UpdaterRuntime {
    pub fn new() -> Self {
        Self {
            phase: signal(UpdatePhase::Idle),
            available_version: signal(String::new()),
            notes: signal(String::new()),
            download_url: signal(String::new()),
            progress: signal(0.0),
            error: signal(None),
            can_install: signal(false),
            busy: signal(false),
            pending: Rc::new(RefCell::new(None)),
            progress_cell: Arc::new(Mutex::new((0, None))),
            auto_checked: Cell::new(false),
            check_gen: Cell::new(0),
        }
    }
}

impl Default for UpdaterRuntime {
    fn default() -> Self {
        Self::new()
    }
}

/// The packaged updater configuration (`nsh-updater.json`), if this build has one.
pub fn read_config() -> Option<Vec<u8>> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    CONFIG_CANDIDATES
        .iter()
        .find_map(|rel| std::fs::read(dir.join(rel)).ok())
}

fn http_get_bytes(url: &str) -> Result<Vec<u8>, String> {
    let mut resp = ureq::get(url).call().map_err(|e| format!("{url}: {e}"))?;
    resp.body_mut()
        .read_to_vec()
        .map_err(|e| format!("{url}: {e}"))
}

struct CheckOutcome {
    config_id: String,
    config: Vec<u8>,
    available: Option<nsh_updater::Available>,
    can_install: bool,
}

/// Worker: fetch the signed manifest and decide whether a newer version exists.
fn check_worker() -> Result<Option<CheckOutcome>, String> {
    let Some(bytes) = read_config() else {
        return Ok(None);
    };
    let config = nsh_updater::Config::parse(&bytes).map_err(|e| e.to_string())?;
    let installation = nsh_updater::install::Installation::current(&config.id, &bytes);
    if let Some(installation) = &installation {
        // Windows leftovers of an earlier update (or a check without one).
        installation.remove_leftovers();
    }
    let manifest = http_get_bytes(&config.manifest_url())?;
    let signature = match config.signature_url() {
        Some(url) => Some(http_get_bytes(&url)?),
        None => None,
    };
    let available = config
        .check(&manifest, signature.as_deref(), &nsh_updater::platform())
        .map_err(|e| e.to_string())?;
    let can_install = available.as_ref().is_some_and(|a| a.sha256.is_some())
        && installation.is_some_and(|i| i.can_install());
    Ok(Some(CheckOutcome {
        config_id: config.id,
        config: bytes,
        available,
        can_install,
    }))
}

/// Worker: stream the archive to `dest`, hashing and size-checking it as it arrives.
fn download_worker(
    url: String,
    sha256: String,
    size: Option<u64>,
    dest: PathBuf,
    progress: Arc<Mutex<(u64, Option<u64>)>>,
) -> Result<PathBuf, String> {
    let mut resp = ureq::get(&url).call().map_err(|e| format!("{url}: {e}"))?;
    let total = size.or_else(|| {
        resp.headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
    });
    if let Ok(mut p) = progress.lock() {
        *p = (0, total);
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut file = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
    let mut download = nsh_updater::Download::new(&sha256, size);
    let mut reader = resp.body_mut().as_reader();
    let mut buf = vec![0u8; 64 * 1024];
    let mut received_total = 0u64;
    let mut last_tick = Instant::now();
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let received = download.update(&buf[..n]).map_err(|e| e.to_string())?;
        received_total = received;
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        if last_tick.elapsed() >= Duration::from_millis(120) {
            if let Ok(mut p) = progress.lock() {
                *p = (received, total);
            }
            last_tick = Instant::now();
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    if let Ok(mut p) = progress.lock() {
        *p = (received_total, total);
    }
    // SHA-256 and size must match what the signed manifest says.
    download.finish().map_err(|e| e.to_string())?;
    Ok(dest)
}

/// Worker: swap the installed app for the verified archive (the running app restarts after).
fn install_worker(config_id: String, config: Vec<u8>, archive: PathBuf) -> Result<(), String> {
    let installation = nsh_updater::install::Installation::current(&config_id, &config)
        .ok_or_else(|| "not running from an installed app package".to_string())?;
    if !installation.can_install() {
        return Err("the app directory is not writable by this user".to_string());
    }
    installation.install(&archive).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&archive);
    Ok(())
}

fn sanitize_version(version: &str) -> String {
    version
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

impl AppState {
    /// Startup check: runs once per launch when the build has updater configuration.
    pub fn updater_auto_check(&self) {
        if self.updater.auto_checked.replace(true) {
            return;
        }
        if read_config().is_none() {
            self.updater.phase.set(UpdatePhase::Unavailable);
            return;
        }
        self.updater_check(false);
    }

    /// Checks the release feed (`manual`: user pressed the button; shows a note when up to date).
    pub fn updater_check(&self, manual: bool) {
        if self.updater.busy.get_untracked() {
            return;
        }
        let generation = self.updater.check_gen.get().wrapping_add(1);
        self.updater.check_gen.set(generation);
        self.updater.busy.set(true);
        self.updater.error.set(None);
        self.updater.phase.set(UpdatePhase::Checking);
        let s = self.clone();
        self.spawn_task(async move {
            let res = blocking(check_worker)
                .await
                .unwrap_or_else(|e| Err(format!("update check worker failed: {e}")));
            if s.updater.check_gen.get() != generation {
                return;
            }
            s.finish_check(manual, res);
        });
    }

    fn finish_check(&self, manual: bool, res: Result<Option<CheckOutcome>, String>) {
        self.updater.busy.set(false);
        match res {
            Err(e) => {
                self.updater.error.set(Some(e));
                self.updater.phase.set(UpdatePhase::Error);
            }
            Ok(None) => {
                *self.updater.pending.borrow_mut() = None;
                self.updater.phase.set(UpdatePhase::Unavailable);
            }
            Ok(Some(CheckOutcome { available: None, .. })) => {
                *self.updater.pending.borrow_mut() = None;
                self.updater.phase.set(UpdatePhase::UpToDate);
                if manual {
                    self.note(tr(&self.locale, "update.up_to_date"));
                }
            }
            Ok(Some(CheckOutcome {
                config_id,
                config,
                available: Some(available),
                can_install,
            })) => {
                log::info!(
                    target: "app.updater",
                    "update available: {} (can_install={can_install})",
                    available.version
                );
                self.updater.available_version.set(available.version.clone());
                self.updater.notes.set(available.notes.clone().unwrap_or_default());
                self.updater.download_url.set(available.url.clone());
                self.updater.can_install.set(can_install);
                self.updater.progress.set(0.0);
                *self.updater.pending.borrow_mut() = Some(PendingUpdate {
                    config_id,
                    config,
                    available,
                    archive: None,
                });
                self.updater.phase.set(UpdatePhase::Available);
                if manual {
                    let msg = rust_i18n::t!(
                        "update.available_note",
                        version = self.updater.available_version.get_untracked()
                    )
                    .into_owned();
                    self.note(msg);
                }
            }
        }
    }

    /// "Download and restart": downloads + verifies, installs, then restarts into the new version.
    pub fn updater_download_and_install(&self) {
        if self.updater.busy.get_untracked() {
            return;
        }
        let Some(pending) = self.updater.pending.borrow().clone() else {
            return;
        };
        if !self.updater.can_install.get_untracked() {
            let _ = open_url(pending.available.url.clone());
            return;
        }
        let Some(sha256) = pending.available.sha256.clone() else {
            let _ = open_url(pending.available.url.clone());
            return;
        };
        let dest = std::env::temp_dir().join(format!(
            "nsh-image-viewer-update-{}.zip",
            sanitize_version(&pending.available.version)
        ));
        let progress = self.updater.progress_cell.clone();
        if let Ok(mut p) = progress.lock() {
            *p = (0, pending.available.size);
        }
        self.updater.busy.set(true);
        self.updater.error.set(None);
        self.updater.progress.set(0.0);
        self.updater.phase.set(UpdatePhase::Downloading);
        self.updater_poll_progress();
        let s = self.clone();
        self.spawn_task(async move {
            let url = pending.available.url.clone();
            let size = pending.available.size;
            let dest_w = dest.clone();
            let progress_w = progress.clone();
            let result = blocking(move || download_worker(url, sha256, size, dest_w, progress_w))
                .await
                .unwrap_or_else(|e| Err(format!("download worker failed: {e}")));
            s.finish_download(pending, result);
        });
    }

    /// Refreshes the progress signal from the worker's shared counter while downloading.
    fn updater_poll_progress(&self) {
        if self.updater.phase.get_untracked() != UpdatePhase::Downloading {
            return;
        }
        let (received, total) = self
            .updater
            .progress_cell
            .lock()
            .map(|p| *p)
            .unwrap_or((0, None));
        let percent = match total {
            Some(total) if total > 0 => (received as f32 / total as f32 * 100.0).clamp(0.0, 100.0),
            _ => 0.0,
        };
        self.updater.progress.set(percent);
        let s = self.clone();
        self.set_bg_timeout(Duration::from_millis(150), move || s.updater_poll_progress());
    }

    fn finish_download(&self, mut pending: PendingUpdate, result: Result<PathBuf, String>) {
        match result {
            Err(e) => {
                self.updater.busy.set(false);
                self.updater.error.set(Some(e));
                self.updater.phase.set(UpdatePhase::Error);
            }
            Ok(archive) => {
                pending.archive = Some(archive.clone());
                *self.updater.pending.borrow_mut() = Some(pending.clone());
                self.updater.progress.set(100.0);
                self.updater.phase.set(UpdatePhase::Installing);
                // The swap moves/replaces our executable: remember where we run from
                // before the restart spawns the new version at the user's path.
                nsh_core::restart::remember_program();
                let s = self.clone();
                self.spawn_task(async move {
                    let config_id = pending.config_id.clone();
                    let config = pending.config.clone();
                    let archive_w = archive.clone();
                    let res = blocking(move || install_worker(config_id, config, archive_w))
                        .await
                        .unwrap_or_else(|e| Err(format!("install worker failed: {e}")));
                    match res {
                        Ok(()) => {
                            log::info!(target: "app.updater", "update installed; restarting");
                            nsh_core::element::desktop::restart();
                        }
                        Err(e) => {
                            s.updater.busy.set(false);
                            s.updater.error.set(Some(e));
                            s.updater.phase.set(UpdatePhase::Error);
                        }
                    }
                });
            }
        }
    }

    /// Opens the release's download page when this build cannot replace itself.
    pub fn updater_open_download_page(&self) {
        let url = self.updater.download_url.get_untracked();
        if !url.is_empty() {
            let _ = open_url(url);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_version_keeps_semver_characters() {
        assert_eq!(sanitize_version("0.1.0"), "0.1.0");
        assert_eq!(sanitize_version("1.2.3-beta.1"), "1.2.3-beta.1");
        assert_eq!(sanitize_version("1.0/../x"), "1.0_.._x");
    }

    #[test]
    fn test_binaries_carry_no_updater_config() {
        // The shipped `nsh-updater.json` lives beside the packaged exe only;
        // unit-test binaries run from target/... so they see no config.
        assert!(read_config().is_none());
    }

    /// Live end-to-end check against the published GitHub release. Point
    /// `SIV_UPDATER_TEST_CONFIG` at a packaged `nsh/assets/nsh-updater.json`
    /// and run `cargo test -p nsh-app-nsh-image-viewer --lib -- --ignored`.
    #[test]
    #[ignore = "network: fetches the published manifest and archive from GitHub"]
    fn live_update_manifest_and_archive_verify() {
        let cfg_path = std::env::var("SIV_UPDATER_TEST_CONFIG")
            .expect("set SIV_UPDATER_TEST_CONFIG to nsh/assets/nsh-updater.json of a package");
        let packaged = std::fs::read(&cfg_path).expect("read packaged updater config");
        // Pretend to be an older install so the manifest offers the current release.
        let packaged = String::from_utf8(packaged).expect("config is UTF-8");
        let config_json = packaged.replace(
            &format!("\"version\":\"{}\"", env!("CARGO_PKG_VERSION")),
            "\"version\":\"0.0.1\"",
        );
        assert_ne!(config_json, packaged, "packaged config names this version");
        let config = nsh_updater::Config::parse(config_json.as_bytes()).expect("parse config");
        let manifest = http_get_bytes(&config.manifest_url()).expect("fetch latest.json");
        let signature = config
            .signature_url()
            .map(|url| http_get_bytes(&url).expect("fetch latest.json.sig"));
        let available = config
            .check(&manifest, signature.as_deref(), &nsh_updater::platform())
            .expect("signature/manifest check")
            .expect("newer version offered");
        assert_eq!(available.version, env!("CARGO_PKG_VERSION"));
        let sha256 = available.sha256.expect("manifest carries an archive hash");
        assert_eq!(sha256.len(), 64);
        let mut resp = ureq::get(&available.url)
            .call()
            .expect("download update archive");
        let mut download = nsh_updater::Download::new(&sha256, available.size);
        let mut reader = resp.body_mut().as_reader();
        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let n = reader.read(&mut buf).expect("read archive");
            if n == 0 {
                break;
            }
            download.update(&buf[..n]).expect("hash archive");
            total += n as u64;
        }
        download.finish().expect("verify archive hash/size");
        if let Some(size) = available.size {
            assert_eq!(total, size);
        }
    }
}
