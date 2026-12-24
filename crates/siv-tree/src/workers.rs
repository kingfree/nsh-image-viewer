// SPDX-License-Identifier: GPL-3.0-only
//! Worker threads and filesystem reads for the directory tree.
//!
//! Adapted from upstream `src/app/directory_tree/workers.rs`:
//! - children scan loop with request coalescing (latest request per namespace path wins),
//! - `read_dir` helper threads with a timeout, global in-flight path guard and helper cap,
//! - bounded channels and send timeouts;
//! - added: per-request cancellation tokens (collapse / refresh / reload), child entry
//!   metadata (modified / size / hidden) and `contains_images` for `TreeFilter::images_only`,
//!   and the Places loader thread (upstream spawned it from app.rs).
//! Error strings are plain English (upstream used rust_i18n keys); see CONTRACT-tree.md.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, SendTimeoutError, Sender, TrySendError};
use parking_lot::Mutex;
use siv_core::directory_tree_places::{self, DirectoryTreePlaces};

/// Bounded capacity of the request and result channels between engine and worker.
pub(crate) const WORKER_CHANNEL_BOUND: usize = 64;
pub(crate) const READ_DIR_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const MAX_READ_DIR_HELPERS_INFLIGHT: usize = 4;
pub(crate) const RESULT_SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// Busy reads (same path being read elsewhere / helper cap) are retried up to this many times.
const BUSY_READ_MAX_RETRIES: u32 = 40;
const BUSY_READ_RETRY_DELAY: Duration = Duration::from_millis(5);

pub(crate) const ERR_READ_FAILED_PREFIX: &str = "Failed to read directory";
pub(crate) const ERR_READ_TIMEOUT: &str = "Reading directory timed out";
pub(crate) const ERR_READ_BUSY: &str = "Directory is already being read";
pub(crate) const ERR_THREAD_SPAWN: &str = "Failed to spawn directory reader thread";
pub(crate) const ERR_WORKERS_UNAVAILABLE: &str = "Directory tree worker thread unavailable";
pub(crate) const ERR_PLACES_PANICKED: &str = "Loading places panicked";
pub(crate) const ERR_PLACES_SPAWN: &str = "Failed to spawn places loader thread";

/// Coalescing wake callback: worker threads notify the engine at most once until `reset`.
#[derive(Clone)]
pub(crate) struct Waker {
    flagged: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Waker {
    pub(crate) fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            flagged: Arc::new(AtomicBool::new(false)),
            wake,
        }
    }

    /// Request an engine pump; calls the configured wake callback only if no wake is pending.
    pub(crate) fn notify(&self) {
        if !self.flagged.swap(true, AtomicOrdering::AcqRel) {
            (self.wake)();
        }
    }

    /// Clear the coalescing flag (called by `TreeModel::pump` before draining).
    pub(crate) fn reset(&self) {
        self.flagged.store(false, AtomicOrdering::Release);
    }
}

/// Subdirectory entry produced by a worker scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChildEntry {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    pub(crate) modified_unix: Option<i64>,
    pub(crate) size_bytes: u64,
    pub(crate) hidden: bool,
}

/// Result of scanning one directory: subdirectories plus whether the folder directly
/// contains supported image files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChildrenListing {
    pub(crate) children: Vec<ChildEntry>,
    pub(crate) contains_images: bool,
}

#[derive(Debug)]
pub(crate) struct ChildrenRequest {
    pub(crate) namespace_path: PathBuf,
    pub(crate) fs_path: PathBuf,
    pub(crate) generation: u64,
    pub(crate) request_id: u64,
    pub(crate) cancel: Arc<AtomicBool>,
}

#[derive(Debug)]
pub(crate) struct ChildrenResult {
    pub(crate) namespace_path: PathBuf,
    pub(crate) generation: u64,
    pub(crate) request_id: u64,
    pub(crate) result: Result<ChildrenListing, String>,
}

fn send_worker_result<T>(tx: &Sender<T>, mut msg: T, shutdown: &AtomicBool) -> bool {
    let deadline = std::time::Instant::now() + RESULT_SEND_TIMEOUT;
    loop {
        match tx.try_send(msg) {
            Ok(()) => return true,
            Err(TrySendError::Full(pending)) => {
                if shutdown.load(AtomicOrdering::Acquire) {
                    log::debug!("[Tree] Dropping worker result: shutting down");
                    return false;
                }
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    log::warn!("[Tree] Dropping worker result: result channel full");
                    return false;
                }
                msg = pending;
                match tx.send_timeout(msg, remaining) {
                    Ok(()) => return true,
                    Err(SendTimeoutError::Timeout(retry)) => msg = retry,
                    Err(SendTimeoutError::Disconnected(_)) => return false,
                }
            }
            Err(TrySendError::Disconnected(_)) => return false,
        }
    }
}

/// Paths with a helper thread still inside OS `read_dir` (including timed-out orphans).
static READ_DIR_INFLIGHT_PATHS: LazyLock<Mutex<HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
static READ_DIR_HELPER_THREAD_ID: AtomicU64 = AtomicU64::new(0);
static READ_DIR_HELPERS_INFLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Coalesce queued requests: keep the latest request per namespace path.
pub(crate) fn coalesce_children_requests(
    request: ChildrenRequest,
    request_rx: &Receiver<ChildrenRequest>,
) -> Vec<ChildrenRequest> {
    let mut by_path = HashMap::new();
    by_path.insert(request.namespace_path.clone(), request);
    while let Ok(next) = request_rx.try_recv() {
        by_path.insert(next.namespace_path.clone(), next);
    }
    by_path.into_values().collect()
}

pub(crate) fn spawn_children_worker(
    waker: Waker,
) -> (
    Option<Sender<ChildrenRequest>>,
    Receiver<ChildrenResult>,
    Arc<AtomicBool>,
) {
    let (request_tx, request_rx) = crossbeam_channel::bounded(WORKER_CHANNEL_BOUND);
    let (result_tx, result_rx) = crossbeam_channel::bounded(WORKER_CHANNEL_BOUND);
    let shutdown = Arc::new(AtomicBool::new(false));
    let worker_shutdown = Arc::clone(&shutdown);
    let spawn_result = std::thread::Builder::new()
        .name("siv-tree-children".to_string())
        .spawn(move || {
            children_worker_loop(request_rx, result_tx, worker_shutdown, waker);
        });
    match spawn_result {
        Ok(_handle) => (Some(request_tx), result_rx, shutdown),
        Err(err) => {
            log::error!("[Tree] Failed to spawn children worker: {err}");
            (None, result_rx, shutdown)
        }
    }
}

fn children_worker_loop(
    request_rx: Receiver<ChildrenRequest>,
    result_tx: Sender<ChildrenResult>,
    shutdown: Arc<AtomicBool>,
    waker: Waker,
) {
    while let Ok(request) = request_rx.recv() {
        if shutdown.load(AtomicOrdering::Acquire) {
            return;
        }
        for request in coalesce_children_requests(request, &request_rx) {
            if shutdown.load(AtomicOrdering::Acquire) {
                return;
            }
            if request.cancel.load(AtomicOrdering::Acquire) {
                // Cancelled while queued (collapse / refresh / reload): skip the read.
                continue;
            }
            // A busy read (another helper/model is reading the same path, or the process-wide
            // helper cap is temporarily reached) is retried briefly before reporting an error.
            let mut result = read_child_directories_with_timeout(&request.fs_path);
            let mut busy_retries = 0u32;
            while matches!(&result, Err(err) if err == ERR_READ_BUSY)
                && busy_retries < BUSY_READ_MAX_RETRIES
            {
                busy_retries += 1;
                if shutdown.load(AtomicOrdering::Acquire)
                    || request.cancel.load(AtomicOrdering::Acquire)
                {
                    break;
                }
                std::thread::sleep(BUSY_READ_RETRY_DELAY);
                result = read_child_directories_with_timeout(&request.fs_path);
            }
            if request.cancel.load(AtomicOrdering::Acquire) {
                // Cancelled while reading: drop the result without waking the engine.
                continue;
            }
            let delivered = send_worker_result(
                &result_tx,
                ChildrenResult {
                    namespace_path: request.namespace_path,
                    generation: request.generation,
                    request_id: request.request_id,
                    result,
                },
                &shutdown,
            );
            if !delivered {
                if shutdown.load(AtomicOrdering::Acquire) {
                    return;
                }
                continue;
            }
            waker.notify();
        }
    }
}

/// Spawn the detached Places loader thread (`siv_core::directory_tree_places::load`).
///
/// The thread is intentionally detached: Shell/COM enumeration may outlive a dropped model
/// (upstream notes the same orphan-thread pattern in `directory_tree_places`).
pub(crate) fn spawn_places_loader(
    waker: Waker,
) -> Result<Receiver<Result<DirectoryTreePlaces, String>>, String> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::Builder::new()
        .name("siv-tree-places".to_string())
        .spawn(move || {
            let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                directory_tree_places::load,
            )) {
                Ok(places) => Ok(places),
                Err(_) => Err(ERR_PLACES_PANICKED.to_string()),
            };
            let _ = tx.send(result);
            waker.notify();
        })
        .map_err(|err| {
            log::error!("[Tree] Failed to spawn places loader: {err}");
            ERR_PLACES_SPAWN.to_string()
        })?;
    Ok(rx)
}

struct InflightGuard {
    slot_freed: Arc<AtomicBool>,
}

struct ReadDirPathGuard(PathBuf);

impl Drop for ReadDirPathGuard {
    fn drop(&mut self) {
        READ_DIR_INFLIGHT_PATHS.lock().remove(&self.0);
    }
}

fn release_read_dir_helper_slot(slot_freed: &AtomicBool) {
    if !slot_freed.swap(true, AtomicOrdering::SeqCst) {
        READ_DIR_HELPERS_INFLIGHT.fetch_sub(1, AtomicOrdering::Release);
    }
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        release_read_dir_helper_slot(&self.slot_freed);
    }
}

fn read_child_directories_with_timeout(path: &Path) -> Result<ChildrenListing, String> {
    let path_buf = path.to_path_buf();
    {
        let mut inflight_paths = READ_DIR_INFLIGHT_PATHS.lock();
        if !inflight_paths.insert(path_buf.clone()) {
            return Err(ERR_READ_BUSY.to_string());
        }
    }

    loop {
        let current = READ_DIR_HELPERS_INFLIGHT.load(AtomicOrdering::Acquire);
        if current >= MAX_READ_DIR_HELPERS_INFLIGHT {
            READ_DIR_INFLIGHT_PATHS.lock().remove(&path_buf);
            log::warn!(
                "[Tree] read_dir helper cap ({MAX_READ_DIR_HELPERS_INFLIGHT}) reached; skipping {}",
                path.display()
            );
            return Err(ERR_READ_BUSY.to_string());
        }
        if READ_DIR_HELPERS_INFLIGHT
            .compare_exchange(
                current,
                current + 1,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Acquire,
            )
            .is_ok()
        {
            break;
        }
    }

    let (tx, rx) = crossbeam_channel::bounded(1);
    let path_for_thread = path_buf.clone();
    let helper_id = READ_DIR_HELPER_THREAD_ID.fetch_add(1, AtomicOrdering::Relaxed);
    // Orphan threads cannot be cancelled on all platforms; `slot_freed` recycles the inflight
    // cap exactly once whether the helper or the timeout path wins the race.
    // `READ_DIR_INFLIGHT_PATHS` blocks duplicate reads for the same path until the helper exits.
    let slot_freed = Arc::new(AtomicBool::new(false));
    let slot_freed_for_thread = Arc::clone(&slot_freed);
    if std::thread::Builder::new()
        .name(format!("siv-tree-read-dir-{helper_id}"))
        .spawn(move || {
            let _path_guard = ReadDirPathGuard(path_for_thread.clone());
            let _guard = InflightGuard {
                slot_freed: slot_freed_for_thread,
            };
            if let Err(err) = tx.send(read_child_directories(&path_for_thread)) {
                log::warn!("[Tree] read_dir orphan helper failed to send result: {err}");
            }
        })
        .is_err()
    {
        READ_DIR_INFLIGHT_PATHS.lock().remove(&path_buf);
        release_read_dir_helper_slot(&slot_freed);
        return Err(format!("{ERR_READ_FAILED_PREFIX}: {ERR_THREAD_SPAWN}"));
    }
    match rx.recv_timeout(READ_DIR_TIMEOUT) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => {
            if let Ok(result) = rx.try_recv() {
                return result;
            }
            release_read_dir_helper_slot(&slot_freed);
            log::warn!(
                "[Tree] read_dir timed out after {}s: {}",
                READ_DIR_TIMEOUT.as_secs(),
                path.display()
            );
            Err(ERR_READ_TIMEOUT.to_string())
        }
        Err(RecvTimeoutError::Disconnected) => {
            Err(format!("{ERR_READ_FAILED_PREFIX}: {ERR_THREAD_SPAWN}"))
        }
    }
}

fn modified_unix(metadata: &std::fs::Metadata) -> Option<i64> {
    use std::time::UNIX_EPOCH;
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
}

fn entry_is_hidden(name: &str, metadata: &std::fs::Metadata) -> bool {
    if name.starts_with('.') {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        if metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0 {
            return true;
        }
    }
    #[cfg(not(windows))]
    let _ = metadata;
    false
}

/// Read the subdirectories of `path` (skipping symlinks, junctions/reparse traversal
/// boundaries and upstream's non-browsable system folders) and note whether the folder
/// directly contains supported image files.
pub(crate) fn read_child_directories(path: &Path) -> Result<ChildrenListing, String> {
    let mut children = Vec::new();
    let mut contains_images = false;
    let entries = std::fs::read_dir(path)
        .map_err(|err| format!("{ERR_READ_FAILED_PREFIX}: {err}"))?;

    for entry in entries.flatten() {
        let child_path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let file_type = meta.file_type();
        if file_type.is_dir() {
            if file_type.is_symlink() {
                continue;
            }
            if siv_core::scanner::skip_directory_traversal_entry(
                &child_path,
                &file_type,
                Some(&meta),
            ) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let hidden = entry_is_hidden(&name, &meta);
            children.push(ChildEntry {
                path: child_path,
                name,
                modified_unix: modified_unix(&meta),
                size_bytes: meta.len(),
                hidden,
            });
        } else if !contains_images
            && child_path
                .extension()
                .is_some_and(siv_core::scanner::is_supported_extension)
        {
            contains_images = true;
        }
    }

    children.sort_by(|left, right| {
        crate::sort::compare_names(&left.name, &right.name).then_with(|| left.name.cmp(&right.name))
    });
    Ok(ChildrenListing {
        children,
        contains_images,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_children_requests_keeps_latest_per_namespace_path() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let make = |ns: &str, id: u64| ChildrenRequest {
            namespace_path: PathBuf::from(ns),
            fs_path: PathBuf::from(r"C:\"),
            generation: 0,
            request_id: id,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        tx.send(make("a", 1)).unwrap();
        tx.send(make("b", 2)).unwrap();
        tx.send(make("a", 3)).unwrap();
        let first = rx.recv().unwrap();
        let coalesced = coalesce_children_requests(first, &rx);
        assert_eq!(coalesced.len(), 2);
        let a = coalesced
            .iter()
            .find(|r| r.namespace_path == Path::new("a"))
            .unwrap();
        assert_eq!(a.request_id, 3);
        let b = coalesced
            .iter()
            .find(|r| r.namespace_path == Path::new("b"))
            .unwrap();
        assert_eq!(b.request_id, 2);
    }

    #[test]
    fn read_child_directories_lists_only_subdirectories() {
        let unique = format!(
            "siv-tree-workers-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let root = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(root.join("zeta")).unwrap();
        std::fs::create_dir_all(root.join("Alpha")).unwrap();
        std::fs::write(root.join("photo.png"), b"x").unwrap();
        std::fs::write(root.join("notes.txt"), b"x").unwrap();

        let listing = read_child_directories(&root).unwrap();
        std::fs::remove_dir_all(&root).ok();

        let names: Vec<&str> = listing.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["Alpha", "zeta"]);
        assert!(listing.contains_images);
        assert!(listing.children[0].path.ends_with("Alpha"));
    }

    #[test]
    fn read_child_directories_without_images_reports_false() {
        let unique = format!(
            "siv-tree-workers-noimg-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let root = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("notes.txt"), b"x").unwrap();

        let listing = read_child_directories(&root).unwrap();
        std::fs::remove_dir_all(&root).ok();

        assert_eq!(listing.children.len(), 1);
        assert!(!listing.contains_images);
    }

    #[test]
    fn read_child_directories_with_timeout_rejects_duplicate_inflight_path() {
        let unique_suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let path = std::env::temp_dir().join(format!("siv-dir-inflight-test-{unique_suffix}"));
        READ_DIR_INFLIGHT_PATHS.lock().insert(path.clone());
        let _cleanup = ReadDirPathGuard(path.clone());

        let result = read_child_directories_with_timeout(&path);
        assert_eq!(result.unwrap_err(), ERR_READ_BUSY);
    }

    #[test]
    fn missing_directory_reports_read_error() {
        let path = std::env::temp_dir().join("siv-tree-definitely-missing-dir-xyz");
        let err = read_child_directories(&path).unwrap_err();
        assert!(err.starts_with(ERR_READ_FAILED_PREFIX), "{err}");
    }
}
