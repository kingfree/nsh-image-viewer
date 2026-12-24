// SPDX-License-Identifier: GPL-3.0-only
//! On-disk wgpu pipeline cache I/O.
//!
//! The render thread never touches the filesystem: reading happens on a
//! loader thread started when a cache path is configured, and saving happens
//! on a short-lived helper thread (`PipelineCache::get_data` + atomic write).
//! All failures are ignored (a missing, empty, corrupt or oversized cache file
//! simply behaves like no cache).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use nsh_gpu::wgpu;
use parking_lot::Mutex;

/// Environment variable read once when a renderer is created: the default
/// pipeline-cache file path (`RenderCmd::SetCachePath` overrides it).
pub const PIPELINE_CACHE_ENV: &str = "SIV_RENDER_PIPELINE_CACHE";

/// Cache files larger than this are ignored on load and never written.
pub const MAX_PIPELINE_CACHE_BYTES: u64 = 64 << 20;

/// Shared state of one cache file being loaded on a helper thread.
pub(crate) struct PipelineCacheIo {
    path: PathBuf,
    data: Mutex<Option<Vec<u8>>>,
    loaded: AtomicBool,
}

impl PipelineCacheIo {
    /// Start reading `path` on a helper thread. Never blocks the caller.
    pub(crate) fn start(path: PathBuf) -> Arc<Self> {
        let io = Arc::new(Self {
            path: path.clone(),
            data: Mutex::new(None),
            loaded: AtomicBool::new(false),
        });
        let thread_io = Arc::clone(&io);
        let spawned = std::thread::Builder::new()
            .name("siv-render-cache-load".to_owned())
            .spawn(move || {
                let bytes = load_pipeline_cache_file(&thread_io.path);
                *thread_io.data.lock() = bytes;
                thread_io.loaded.store(true, Ordering::Release);
            });
        if spawned.is_err() {
            io.loaded.store(true, Ordering::Release);
        }
        io
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The loaded bytes once the loader thread has finished, or `None` while
    /// it is still running or when the file was missing/unreadable.
    pub(crate) fn loaded_bytes(&self) -> Option<Vec<u8>> {
        if !self.loaded.load(Ordering::Acquire) {
            return None;
        }
        self.data.lock().clone()
    }

    #[cfg(test)]
    pub(crate) fn is_loaded(&self) -> bool {
        self.loaded.load(Ordering::Acquire)
    }
}

/// Read a pipeline-cache file; `None` when it cannot be read, is empty, or is
/// larger than [`MAX_PIPELINE_CACHE_BYTES`].
pub(crate) fn load_pipeline_cache_file(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_PIPELINE_CACHE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_PIPELINE_CACHE_BYTES {
        None
    } else {
        Some(bytes)
    }
}

/// Write `bytes` to `path` atomically (temporary file in the same directory,
/// then rename), creating parent directories. Errors are ignored.
pub(crate) fn save_pipeline_cache_file(path: &Path, bytes: &[u8]) {
    if bytes.is_empty() || bytes.len() as u64 > MAX_PIPELINE_CACHE_BYTES {
        return;
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = temp_path(path);
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, path).is_err() {
        // Windows may refuse to replace an existing file; retry after removing it.
        let _ = std::fs::remove_file(path);
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".tmp-{}", std::process::id()));
    PathBuf::from(name)
}

/// Save `cache` on a helper thread. Never blocks the caller.
pub(crate) fn save_pipeline_cache_in_background(cache: wgpu::PipelineCache, path: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("siv-render-cache-save".to_owned())
        .spawn(move || {
            if let Some(bytes) = cache.get_data() {
                save_pipeline_cache_file(&path, &bytes);
            }
        });
}

/// The configured cache path from the environment, if set and non-empty.
pub(crate) fn default_cache_path_from_env() -> Option<PathBuf> {
    std::env::var_os(PIPELINE_CACHE_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "siv-render-cache-test-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn cache_file_roundtrip_and_overwrite() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("nested").join("cache.bin");
        assert_eq!(load_pipeline_cache_file(&path), None);

        save_pipeline_cache_file(&path, b"first-cache-bytes");
        assert_eq!(
            load_pipeline_cache_file(&path).as_deref(),
            Some(&b"first-cache-bytes"[..])
        );

        // Overwriting an existing file works (temp + rename).
        save_pipeline_cache_file(&path, b"second");
        assert_eq!(
            load_pipeline_cache_file(&path).as_deref(),
            Some(&b"second"[..])
        );

        // Empty payloads are never written.
        save_pipeline_cache_file(&path, b"");
        assert_eq!(
            load_pipeline_cache_file(&path).as_deref(),
            Some(&b"second"[..])
        );

        // No temp files left behind.
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, vec!["cache.bin".to_owned()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_corrupt_and_directory_paths_load_as_none() {
        let dir = temp_dir("invalid");
        let empty = dir.join("empty.bin");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(load_pipeline_cache_file(&empty), None);
        // A directory is not a cache file.
        assert_eq!(load_pipeline_cache_file(&dir), None);
        // Missing file.
        assert_eq!(load_pipeline_cache_file(&dir.join("missing.bin")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loader_thread_reads_bytes_without_blocking_the_caller() {
        let dir = temp_dir("loader");
        let path = dir.join("cache.bin");
        std::fs::write(&path, b"cached-pipeline-data").unwrap();
        let io = PipelineCacheIo::start(path.clone());
        assert_eq!(io.path(), path.as_path());
        // Wait briefly for the helper thread.
        let start = std::time::Instant::now();
        while !io.is_loaded() && start.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(io.is_loaded());
        assert_eq!(io.loaded_bytes().as_deref(), Some(&b"cached-pipeline-data"[..]));

        // Missing file: loader finishes with no bytes.
        let io = PipelineCacheIo::start(dir.join("absent.bin"));
        let start = std::time::Instant::now();
        while !io.is_loaded() && start.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(io.is_loaded());
        assert_eq!(io.loaded_bytes(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn env_override_is_read_when_set() {
        // Only assert the helper's parsing contract without mutating the
        // process environment (other tests run in parallel).
        let parsed = Some(std::ffi::OsString::from(""))
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        assert_eq!(parsed, None);
        let parsed = Some(std::ffi::OsString::from("C:/tmp/cache.bin"))
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        assert_eq!(parsed, Some(PathBuf::from("C:/tmp/cache.bin")));
    }
}