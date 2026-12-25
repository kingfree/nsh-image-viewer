// SPDX-License-Identifier: GPL-3.0-only
//! Shared directory-listing cache for large / NAS folders.
//!
//! The viewer scanner, the browser/list pane and the folder tree all enumerate
//! the same directories. On an SMB share every enumeration is network round
//! trips, so [`load_directory`] single-flights per directory: one worker lists
//! it (Windows: `FindFirstFileExW(FindExInfoBasic, FIND_FIRST_EX_LARGE_FETCH)`,
//! metadata straight from `WIN32_FIND_DATAW`, no per-file stat) while other
//! callers wait for and reuse the same result. Fresh results stay cached for
//! [`DIR_CACHE_TTL`] (bounded by directory / entry counts) and can be
//! invalidated explicitly on refresh or filesystem-watch events.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Freshness window of a cached directory listing.
pub const DIR_CACHE_TTL: Duration = Duration::from_secs(10);
/// Error text returned when a streaming callback asked to stop.
pub const DIR_LOAD_CANCELLED: &str = "directory load cancelled";

const MAX_CACHED_DIRS: usize = 96;
const MAX_CACHED_ENTRIES: usize = 200_000;
const STREAM_CHUNK_ENTRIES: usize = 64;

/// One directory entry with the metadata taken from the enumeration itself.
#[derive(Debug, Clone)]
pub struct DirEntryInfo {
    pub name: OsString,
    pub path: PathBuf,
    pub is_dir: bool,
    /// Symlink / junction / cloud reparse point.
    pub is_reparse: bool,
    pub size: u64,
    pub modified_unix: Option<i64>,
    /// Windows file attributes (`FILE_ATTRIBUTE_*`); 0 on other platforms.
    pub file_attributes: u32,
}

const FILE_ATTRIBUTE_HIDDEN_BIT: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM_BIT: u32 = 0x4;
const FILE_ATTRIBUTE_DIRECTORY_BIT: u32 = 0x10;
const FILE_ATTRIBUTE_OFFLINE_MASK: u32 = 0x1000 | 0x40000 | 0x400000;

impl DirEntryInfo {
    pub fn is_hidden(&self) -> bool {
        (self.file_attributes & FILE_ATTRIBUTE_HIDDEN_BIT) != 0
    }

    pub fn is_system(&self) -> bool {
        (self.file_attributes & FILE_ATTRIBUTE_SYSTEM_BIT) != 0
    }

    /// OneDrive / cloud placeholder or offline file: do not scan or load.
    pub fn is_offline(&self) -> bool {
        (self.file_attributes & FILE_ATTRIBUTE_OFFLINE_MASK) != 0
    }

    pub fn is_directory(&self) -> bool {
        self.is_dir || (self.file_attributes & FILE_ATTRIBUTE_DIRECTORY_BIT) != 0
    }
}

#[derive(Debug, Default)]
pub struct DirListing {
    pub entries: Vec<DirEntryInfo>,
}

type LoadResult = Result<Arc<DirListing>, String>;

struct Slot {
    value: Mutex<Option<LoadResult>>,
    cv: Condvar,
}

struct CacheState {
    ready: HashMap<String, (Arc<DirListing>, Instant)>,
    order: VecDeque<String>,
    total_entries: usize,
    inflight: HashMap<String, Arc<Slot>>,
}

fn cache_state() -> &'static Mutex<CacheState> {
    static STATE: OnceLock<Mutex<CacheState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(CacheState {
            ready: HashMap::new(),
            order: VecDeque::new(),
            total_entries: 0,
            inflight: HashMap::new(),
        })
    })
}

fn lock_state() -> std::sync::MutexGuard<'static, CacheState> {
    cache_state().lock().unwrap_or_else(|e| e.into_inner())
}

fn cache_key(dir: &Path) -> String {
    let text = dir.to_string_lossy().replace('/', "\\");
    let trimmed = text.trim_end_matches(|c| c == '\\' || c == '/');
    #[cfg(windows)]
    {
        trimmed.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

fn stream_listing(
    listing: &DirListing,
    on_chunk: &mut dyn FnMut(&[DirEntryInfo]) -> bool,
) -> bool {
    for chunk in listing.entries.chunks(STREAM_CHUNK_ENTRIES.max(1)) {
        if !on_chunk(chunk) {
            return false;
        }
    }
    true
}

fn prune_locked(state: &mut CacheState) {
    while state.ready.len() > MAX_CACHED_DIRS || state.total_entries > MAX_CACHED_ENTRIES {
        let Some(oldest) = state.order.pop_front() else {
            break;
        };
        if let Some((listing, _)) = state.ready.remove(&oldest) {
            state.total_entries = state.total_entries.saturating_sub(listing.entries.len());
        }
    }
}

/// List a directory, reusing a fresh cached listing or joining an enumeration
/// already in flight for the same directory. `on_chunk` (when given) receives
/// the entries in chunks; returning `false` from it aborts the load with
/// [`DIR_LOAD_CANCELLED`] (the partial result is not cached).
pub fn load_directory(
    dir: &Path,
    mut on_chunk: Option<&mut dyn FnMut(&[DirEntryInfo]) -> bool>,
) -> Result<Arc<DirListing>, String> {
    let key = cache_key(dir);
    let now = Instant::now();
    let (slot, owner) = {
        let mut state = lock_state();
        if let Some((listing, at)) = state.ready.get(&key) {
            if now.duration_since(*at) <= DIR_CACHE_TTL {
                let listing = Arc::clone(listing);
                state.order.retain(|k| k != &key);
                state.order.push_back(key);
                drop(state);
                if let Some(cb) = on_chunk.as_deref_mut() {
                    if !stream_listing(&listing, cb) {
                        return Err(DIR_LOAD_CANCELLED.to_string());
                    }
                }
                return Ok(listing);
            }
            if let Some((expired, _)) = state.ready.remove(&key) {
                state.total_entries = state.total_entries.saturating_sub(expired.entries.len());
            }
            state.order.retain(|k| k != &key);
        }
        if let Some(existing) = state.inflight.get(&key).cloned() {
            (existing, false)
        } else {
            let slot = Arc::new(Slot {
                value: Mutex::new(None),
                cv: Condvar::new(),
            });
            state.inflight.insert(key.clone(), Arc::clone(&slot));
            (slot, true)
        }
    };

    if !owner {
        let mut guard = slot.value.lock().unwrap_or_else(|e| e.into_inner());
        let result: LoadResult = loop {
            if let Some(result) = guard.clone() {
                break result;
            }
            guard = slot.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
        };
        drop(guard);
        if matches!(&result, Err(err) if err == DIR_LOAD_CANCELLED) {
            // The loading caller was cancelled; enumerate ourselves instead.
            return load_directory(dir, on_chunk);
        }
        if let Ok(listing) = &result {
            if let Some(cb) = on_chunk.as_deref_mut() {
                if !stream_listing(listing, cb) {
                    return Err(DIR_LOAD_CANCELLED.to_string());
                }
            }
        }
        return result;
    }

    // Owner: enumerate (streaming chunks to our own callback as they arrive).
    let started = Instant::now();
    let mut stream = on_chunk;
    let enumerated = enumerate_directory(dir, &mut |chunk| match stream.as_deref_mut() {
        Some(cb) => cb(chunk),
        None => true,
    });
    if let Ok(entries) = &enumerated {
        log::debug!(
            target: "siv.dir_cache",
            "enumerated {} entries in {:?}: {}",
            entries.len(),
            started.elapsed(),
            dir.display()
        );
    }
    let result: LoadResult = enumerated.map(|entries| Arc::new(DirListing { entries }));
    let stored = match &result {
        Ok(listing) => Ok(Arc::clone(listing)),
        Err(err) => Err(err.clone()),
    };

    {
        let mut state = lock_state();
        state.inflight.remove(&key);
        if let Ok(listing) = &stored {
            state.ready.insert(key.clone(), (Arc::clone(listing), Instant::now()));
            state.order.push_back(key);
            state.total_entries = state.total_entries.saturating_add(listing.entries.len());
            prune_locked(&mut state);
        }
        let mut value = slot.value.lock().unwrap_or_else(|e| e.into_inner());
        *value = Some(stored.clone());
        slot.cv.notify_all();
    }
    stored
}

/// Drop the cached listing of `dir` (next load enumerates it again).
pub fn invalidate_dir(dir: &Path) {
    let key = cache_key(dir);
    let mut state = lock_state();
    if let Some((listing, _)) = state.ready.remove(&key) {
        state.total_entries = state.total_entries.saturating_sub(listing.entries.len());
    }
    state.order.retain(|k| k != &key);
}

/// Drop the cached listing of the directory containing `path`.
pub fn invalidate_parent(path: &Path) {
    if let Some(parent) = path.parent() {
        invalidate_dir(parent);
    }
}

pub fn clear_directory_cache() {
    let mut state = lock_state();
    state.ready.clear();
    state.order.clear();
    state.total_entries = 0;
}

#[cfg(target_os = "windows")]
fn enumerate_directory(
    dir: &Path,
    on_chunk: &mut dyn FnMut(&[DirEntryInfo]) -> bool,
) -> Result<Vec<DirEntryInfo>, String> {
    use std::mem::MaybeUninit;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH,
        FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
        WIN32_FIND_DATAW,
    };

    fn filetime_to_unix_seconds(ft: windows::Win32::Foundation::FILETIME) -> Option<i64> {
        let ticks = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
        if ticks == 0 {
            return None;
        }
        let secs = ticks / 10_000_000;
        secs.checked_sub(11_644_473_600).map(|v| v as i64)
    }

    const SEP: u16 = 92;
    let mut pattern: Vec<u16> = dir.as_os_str().encode_wide().collect();
    if pattern.len() >= 240
        && !(pattern.len() >= 4
            && pattern[0] == SEP
            && pattern[1] == SEP
            && (pattern[2] == u16::from(b'?') || pattern[2] == u16::from(b'.'))
            && pattern[3] == SEP)
    {
        let original = std::mem::take(&mut pattern);
        if original.starts_with(&[SEP, SEP]) {
            pattern.extend([
                SEP, SEP, u16::from(b'?'), SEP, u16::from(b'U'), u16::from(b'N'), u16::from(b'C'),
                SEP,
            ]);
            pattern.extend_from_slice(&original[2..]);
        } else {
            pattern.extend([SEP, SEP, u16::from(b'?'), SEP]);
            pattern.extend_from_slice(&original);
        }
    }
    if !pattern.last().is_some_and(|&c| c == SEP || c == 47) {
        pattern.push(SEP);
    }
    pattern.push(b'*' as u16);
    pattern.push(0);

    let mut data = MaybeUninit::<WIN32_FIND_DATAW>::zeroed();
    let handle = match unsafe {
        FindFirstFileExW(
            PCWSTR(pattern.as_ptr()),
            FindExInfoBasic,
            data.as_mut_ptr() as *mut core::ffi::c_void,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    } {
        Ok(handle) => handle,
        Err(err) => {
            // An empty directory reports ERROR_FILE_NOT_FOUND (2).
            if (err.code().0 & 0xFFFF) == 2 {
                return Ok(Vec::new());
            }
            return Err(err.message().to_string());
        }
    };

    let mut all = Vec::new();
    let mut chunk: Vec<DirEntryInfo> = Vec::with_capacity(STREAM_CHUNK_ENTRIES);
    let mut cancelled = false;
    loop {
        let entry = unsafe { data.assume_init_ref() };
        let name_len = entry
            .cFileName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.cFileName.len());
        if name_len > 0 {
            let name = OsString::from_wide(&entry.cFileName[..name_len]);
            let is_dot = name == "." || name == "..";
            if !is_dot {
                let attrs = entry.dwFileAttributes;
                let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
                let size = if is_dir {
                    0
                } else {
                    (u64::from(entry.nFileSizeHigh) << 32) | u64::from(entry.nFileSizeLow)
                };
                let info = DirEntryInfo {
                    path: dir.join(&name),
                    name,
                    is_dir,
                    is_reparse,
                    size,
                    modified_unix: filetime_to_unix_seconds(entry.ftLastWriteTime),
                    file_attributes: attrs,
                };
                chunk.push(info.clone());
                all.push(info);
                if chunk.len() >= STREAM_CHUNK_ENTRIES {
                    if !on_chunk(&chunk) {
                        cancelled = true;
                        break;
                    }
                    chunk.clear();
                }
            }
        }
        if unsafe { FindNextFileW(handle, data.as_mut_ptr()) }.is_err() {
            break;
        }
    }
    let _ = unsafe { FindClose(handle) };
    if cancelled {
        return Err(DIR_LOAD_CANCELLED.to_string());
    }
    if !chunk.is_empty() && !on_chunk(&chunk) {
        return Err(DIR_LOAD_CANCELLED.to_string());
    }
    Ok(all)
}

#[cfg(not(target_os = "windows"))]
fn enumerate_directory(
    dir: &Path,
    on_chunk: &mut dyn FnMut(&[DirEntryInfo]) -> bool,
) -> Result<Vec<DirEntryInfo>, String> {
    use std::time::UNIX_EPOCH;
    let read = std::fs::read_dir(dir).map_err(|err| err.to_string())?;
    let mut all = Vec::new();
    let mut chunk = Vec::with_capacity(STREAM_CHUNK_ENTRIES);
    for entry in read.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let file_type = meta.file_type();
        let modified_unix = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs() as i64);
        let info = DirEntryInfo {
            path: entry.path(),
            name: entry.file_name(),
            is_dir: file_type.is_dir(),
            is_reparse: file_type.is_symlink(),
            size: if file_type.is_file() { meta.len() } else { 0 },
            modified_unix,
            file_attributes: 0,
        };
        chunk.push(info.clone());
        all.push(info);
        if chunk.len() >= STREAM_CHUNK_ENTRIES {
            if !on_chunk(&chunk) {
                return Err(DIR_LOAD_CANCELLED.to_string());
            }
            chunk.clear();
        }
    }
    if !chunk.is_empty() && !on_chunk(&chunk) {
        return Err(DIR_LOAD_CANCELLED.to_string());
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "siv-dir-cache-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn load_directory_caches_and_invalidation_sees_changes() {
        let dir = temp_dir("basic");
        std::fs::write(dir.join("a.jpg"), vec![0u8; 128]).unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        clear_directory_cache();
        let first = load_directory(&dir, None).expect("first listing");
        let names: Vec<String> = first
            .entries
            .iter()
            .map(|e| e.name.to_string_lossy().into_owned())
            .collect();
        assert!(names.contains(&"a.jpg".to_string()));
        assert!(names.contains(&"sub".to_string()));
        assert!(first
            .entries
            .iter()
            .find(|e| e.name == "sub")
            .is_some_and(|e| e.is_dir));

        // Cached result is reused even after the file disappears...
        std::fs::remove_file(dir.join("a.jpg")).unwrap();
        let cached = load_directory(&dir, None).expect("cached listing");
        assert!(cached
            .entries
            .iter()
            .any(|e| e.name.to_string_lossy() == "a.jpg"));
        // ...until invalidated.
        invalidate_dir(&dir);
        let fresh = load_directory(&dir, None).expect("fresh listing");
        assert!(!fresh
            .entries
            .iter()
            .any(|e| e.name.to_string_lossy() == "a.jpg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streaming_callback_receives_all_entries_and_can_cancel() {
        let dir = temp_dir("stream");
        for index in 0..150 {
            std::fs::write(dir.join(format!("f{index:03}.jpg")), b"x").unwrap();
        }
        clear_directory_cache();
        let mut streamed = 0usize;
        let listing = load_directory(
            &dir,
            Some(&mut |chunk| {
                streamed += chunk.len();
                true
            }),
        )
        .expect("listing");
        assert_eq!(streamed, 150);
        assert_eq!(listing.entries.len(), 150);

        // Cached hit still streams to a new consumer.
        let mut again = 0usize;
        let _ = load_directory(
            &dir,
            Some(&mut |chunk| {
                again += chunk.len();
                true
            }),
        )
        .expect("cached listing");
        assert_eq!(again, 150);

        // Cancelling callback does not cache a partial listing.
        invalidate_dir(&dir);
        let err = load_directory(&dir, Some(&mut |_| false)).unwrap_err();
        assert_eq!(err, DIR_LOAD_CANCELLED);
        let full = load_directory(&dir, None).expect("retry after cancel");
        assert_eq!(full.entries.len(), 150);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_directory_handles_empty_directory() {
        let dir = temp_dir("empty");
        clear_directory_cache();
        let listing = load_directory(&dir, None).expect("empty listing");
        assert!(listing.entries.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
