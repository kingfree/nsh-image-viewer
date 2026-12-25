// Simple Image Viewer - A high-performance, cross-platform image viewer
// Copyright (C) 2024-2026 Simple Image Viewer Contributors
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Remote/NAS files up to this size are read once sequentially in large chunks
/// (`FILE_FLAG_SEQUENTIAL_SCAN`) before mmap, so decode page faults hit the
/// local file cache instead of issuing small SMB reads. Larger files (multi-GB
/// PSD/PSB) skip the warm pass so they are not read twice when they do not fit
/// in the file cache.
const NETWORK_WARM_MAX_BYTES: u64 = 256 * 1024 * 1024;
const NETWORK_WARM_CHUNK_BYTES: usize = 4 * 1024 * 1024;
const RECENT_WARM_TTL: Duration = Duration::from_secs(60);
const RECENT_WARM_CAP: usize = 16;

fn network_warm_disabled() -> bool {
    std::env::var_os("SIV_NETWORK_WARM")
        .is_some_and(|value| matches!(value.to_string_lossy().as_ref(), "0" | "false" | "off"))
}

fn open_for_read(path: &Path, sequential: bool) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "windows")]
    if sequential {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_SEQUENTIAL_SCAN;
        options.custom_flags(FILE_FLAG_SEQUENTIAL_SCAN.0);
    }
    let _ = sequential;
    options.open(path)
}

fn warm_file_cache_with_chunk(file: &mut File, len: u64, chunk: usize) -> std::io::Result<()> {
    let mut remaining = len;
    let chunk = (len as usize).min(chunk.max(1)).max(1);
    let mut buf = vec![0u8; chunk];
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        match file.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => remaining -= n as u64,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

/// Pulls a remote file into the OS file cache with large sequential reads.
fn warm_file_cache(file: &mut File, len: u64) -> std::io::Result<()> {
    warm_file_cache_with_chunk(file, len, NETWORK_WARM_CHUNK_BYTES)
}

type WarmKey = (PathBuf, u64);

fn recent_warm() -> &'static Mutex<VecDeque<(WarmKey, Instant)>> {
    static RECENT: OnceLock<Mutex<VecDeque<(WarmKey, Instant)>>> = OnceLock::new();
    RECENT.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn recently_warmed(path: &Path, len: u64) -> bool {
    let Ok(mut recent) = recent_warm().lock() else {
        return false;
    };
    let now = Instant::now();
    recent.retain(|(_, at)| now.duration_since(*at) <= RECENT_WARM_TTL);
    recent
        .iter()
        .any(|((warm_path, warm_len), _)| *warm_len == len && warm_path == path)
}

fn mark_warmed(path: &Path, len: u64) {
    if let Ok(mut recent) = recent_warm().lock() {
        recent.push_back(((path.to_path_buf(), len), Instant::now()));
        while recent.len() > RECENT_WARM_CAP {
            recent.pop_front();
        }
    }
}

/// NAS fast path: read the whole file once with large sequential requests
/// before `Mmap::map` so decoder page faults are served from local RAM. The
/// same file+length is warmed at most once per minute (metadata probes and
/// fallback decoders often map the file again right after the primary path).
fn warm_remote_if_needed(path: &Path, file: &mut File, len: u64, remote: bool) {
    if !remote
        || len == 0
        || len > NETWORK_WARM_MAX_BYTES
        || network_warm_disabled()
        || recently_warmed(path, len)
    {
        return;
    }
    let started = Instant::now();
    match warm_file_cache(file, len) {
        Ok(()) => {
            mark_warmed(path, len);
            log::debug!(
                "[mmap] sequential NAS preload: {} bytes in {:?} ({})",
                len,
                started.elapsed(),
                path.display()
            );
        }
        Err(err) => log::debug!(
            "[mmap] NAS preload failed ({err}); decoding via mmap: {}",
            path.display()
        ),
    }
}

/// User-facing error for empty or sub-header-sized image paths.
pub(crate) fn image_file_too_small_error(len: u64) -> String {
    if len == 0 {
        rust_i18n::t!("error.empty_image_file").to_string()
    } else {
        rust_i18n::t!(
            "error.image_file_too_small",
            bytes = len,
            min = crate::constants::MIN_IMAGE_FILE_BYTES
        )
        .to_string()
    }
}

fn reject_len_below_image_minimum(len: u64) -> Result<(), String> {
    if len < crate::constants::MIN_IMAGE_FILE_BYTES {
        Err(image_file_too_small_error(len))
    } else {
        Ok(())
    }
}

/// Cheap metadata probe before mmap/decode scheduling (one stat, no worker spawn).
pub(crate) fn reject_if_image_file_too_small(path: &Path) -> Result<(), String> {
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    reject_len_below_image_minimum(len)
}

/// Read a whole file into memory with large sequential reads (remote/NAS
/// decode path: avoids memory-mapping network files, whose page faults can be
/// dramatically slower than one buffered read).
pub(crate) fn read_buffered_file(path: &Path) -> Result<Vec<u8>, String> {
    let remote = crate::path_location::is_remote_path(path);
    let mut file = open_for_read(path, remote).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    reject_len_below_image_minimum(len)?;
    if len > (2u64 << 30) {
        return Err("file too large for buffered decode".into());
    }
    let started = Instant::now();
    let mut buf = vec![0u8; len as usize];
    file.read_exact(&mut buf).map_err(|e| e.to_string())?;
    log::debug!(
        "[mmap] NAS buffered read: {} bytes in {:?} ({})",
        len,
        started.elapsed(),
        path.display()
    );
    Ok(buf)
}

/// Read up to `max_bytes` from the start of `path` with large sequential
/// reads (used to extract EXIF thumbnails / headers from remote files without
/// pulling the whole file first).
pub(crate) fn read_prefix(path: &Path, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    let mut file = open_for_read(path, true)?;
    let mut buf = vec![0u8; max_bytes.max(1)];
    let mut filled = 0usize;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    buf.truncate(filled);
    Ok(buf)
}

/// Memory-map an existing file whose length is already known (no redundant `metadata()` call).
pub(crate) fn map_file_with_len(path: &Path, len: u64) -> Result<(memmap2::Mmap, u64), String> {
    reject_len_below_image_minimum(len)?;
    let remote = crate::path_location::is_remote_path(path);
    // Keep FILE_FLAG_SEQUENTIAL_SCAN off the mapping handle: Windows may drop
    // sequentially-scanned pages behind the read pointer, making later mmap
    // page faults re-read a large file from the network. The warm pass uses
    // explicit 4 MiB reads, which already gives large SMB requests.
    let mut file = open_for_read(path, false).map_err(|e| e.to_string())?;
    warm_remote_if_needed(path, &mut file, len, remote);
    let mmap = unsafe { memmap2::Mmap::map(&file).map_err(|e| e.to_string())? };
    Ok((mmap, len))
}

/// Memory-map an existing file for read-only decoding paths (checklist: avoid `read_to_end` duplication).
///
/// Returns `(mmap, len)` from a single `metadata()` call so callers need not re-stat for size checks.
/// Remote/NAS files are first streamed into the OS file cache with large sequential
/// reads (see [`warm_remote_if_needed`]) before the read-only mapping is created.
pub(crate) fn map_file(path: &Path) -> Result<(memmap2::Mmap, u64), String> {
    let remote = crate::path_location::is_remote_path(path);
    // Normal handle for the mapping (see map_file_with_len).
    let mut file = open_for_read(path, false).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    reject_len_below_image_minimum(len)?;
    warm_remote_if_needed(path, &mut file, len, remote);
    // SAFETY: mmap from the same `file` handle as metadata to avoid
    // a second open + TOCTOU window between stat and mmap.
    let mmap = unsafe { memmap2::Mmap::map(&file).map_err(|e| e.to_string())? };
    Ok((mmap, len))
}

#[cfg(test)]
mod tests {
    use super::{
        image_file_too_small_error, map_file, map_file_with_len, reject_if_image_file_too_small,
    };
    use crate::constants::MIN_IMAGE_FILE_BYTES;
    use std::fs;
    use std::path::PathBuf;

    fn temp_image_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("siv-mmap-util-{name}-{}", std::process::id()))
    }

    #[test]
    fn image_file_too_small_error_distinguishes_empty_and_sub_header() {
        let empty = image_file_too_small_error(0);
        assert!(empty.contains("empty") || empty.contains("空"));
        let tiny = image_file_too_small_error(4);
        assert!(tiny.contains('4') || tiny.contains("4"));
    }

    #[test]
    fn reject_if_image_file_too_small_blocks_empty_and_sub_header_files() {
        let path = temp_image_path("reject");
        let _ = fs::remove_file(&path);

        fs::write(&path, []).unwrap();
        assert!(reject_if_image_file_too_small(&path).is_err());

        fs::write(&path, [0u8; 4]).unwrap();
        assert!(reject_if_image_file_too_small(&path).is_err());

        fs::write(&path, vec![0u8; MIN_IMAGE_FILE_BYTES as usize]).unwrap();
        assert!(reject_if_image_file_too_small(&path).is_ok());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn map_file_with_len_skips_metadata() {
        let path = temp_image_path("map_with_len");
        let _ = fs::remove_file(&path);

        fs::write(&path, [0u8; 4]).unwrap();
        assert!(map_file_with_len(&path, 4).is_err());

        let bytes = vec![0u8; MIN_IMAGE_FILE_BYTES as usize];
        fs::write(&path, &bytes).unwrap();
        let (mmap, len) = map_file_with_len(&path, bytes.len() as u64).expect("map_with_len");
        assert_eq!(len, bytes.len() as u64);
        assert_eq!(mmap.len(), bytes.len());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn map_file_returns_len_and_rejects_tiny_files() {
        let path = temp_image_path("map");
        let _ = fs::remove_file(&path);

        fs::write(&path, [0u8; 4]).unwrap();
        assert!(map_file(&path).is_err());

        let bytes = vec![0u8; MIN_IMAGE_FILE_BYTES as usize];
        fs::write(&path, &bytes).unwrap();
        let (mmap, len) = map_file(&path).expect("map");
        assert_eq!(len, bytes.len() as u64);
        assert_eq!(mmap.len(), bytes.len());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn warm_file_cache_reads_the_whole_file_in_small_chunks() {
        use super::warm_file_cache_with_chunk;
        let path = temp_image_path("warm");
        let _ = fs::remove_file(&path);
        let bytes: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(&path, &bytes).unwrap();
        let mut file = fs::File::open(&path).unwrap();
        warm_file_cache_with_chunk(&mut file, bytes.len() as u64, 777).expect("warm read");
        let mut tail = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut tail).unwrap();
        assert!(tail.is_empty(), "warm pass must consume the whole file");
        let _ = fs::remove_file(&path);
    }
}
