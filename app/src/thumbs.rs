// SPDX-License-Identifier: GPL-3.0-only
//! Worker thumbnail cache for the directory-tree image list.
//!
//! Threading: decoding, downscaling and orientation correction run on a small fixed pool of
//! worker threads (`THUMB_WORKERS`, bounded queue); they never touch app state. A worker sends
//! a decoded straight-RGBA thumbnail through a std channel and calls the shared engine wake.
//! The engine thread drains results in `AppState::pump_thumbs`, wraps the pixels in an NSH
//! `ImageSrc::rgba` pixel buffer (no PNG encode: NSH 0.11 draws pixel buffers directly) and
//! stores them in a bounded LRU cache keyed by path + size + mtime + pixel size.
//!
//! Formats: common raster formats decode through the `image` crate (PNG/APNG first frame,
//! JPEG, GIF first frame, BMP, WebP first frame, TGA, ICO, PNM, QOI; EXIF orientation is
//! applied). Every other supported image format (TIFF, AVIF, HEIF/HEIC, JXL, EXR, HDR, PSD/PSB,
//! camera RAW) is shown as a neutral format badge placeholder this wave.
//!
//! TODO(thumbnails): route the placeholder formats through the siv-core loader / WIC / GPU
//! strip previews like upstream (`directory_tree_strip_cache.rs`, `strip_previews/*`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use nsh_core::element::ImageSrc;

/// Logical size thumbnails are generated for (points): a square box the image is fitted into.
pub const THUMB_MAX_PT: f32 = 64.0;
/// Largest thumbnail edge in physical pixels (512 % DPI of the 64 pt box).
pub const THUMB_MAX_PX: u32 = 192;
/// Smallest thumbnail edge in physical pixels.
pub const THUMB_MIN_PX: u32 = 32;
/// LRU capacity in entries.
pub const THUMB_CACHE_MAX_ENTRIES: usize = 256;
/// LRU capacity in bytes (pixel buffers + small placeholder entries).
pub const THUMB_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
/// Thumbnail decode worker threads (bounded concurrency).
pub const THUMB_WORKERS: usize = 2;
/// Queued jobs kept at most; further visible rows retry on the next pump.
const THUMB_QUEUE_MAX: usize = 512;
/// Results drained per pump call before re-arming the engine wake.
const THUMB_POLL_BATCH: usize = 64;

/// Raster extensions the `image` crate decodes on a worker for thumbnails.
pub const RASTER_THUMB_EXTENSIONS: &[&str] = &[
    "png", "apng", "jpg", "jpeg", "gif", "bmp", "webp", "tga", "ico", "qoi", "ppm", "pbm", "pgm",
    "pnm",
];

/// Lower-cased file extension of `path`, if any.
pub fn extension_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
}

/// Whether the worker pool can decode a real thumbnail for `path`; other supported formats
/// get a format badge placeholder.
pub fn thumb_supported(path: &Path) -> bool {
    extension_lower(path)
        .is_some_and(|ext| RASTER_THUMB_EXTENSIONS.contains(&ext.as_str()))
}

/// Neutral placeholder badge text for a non-raster format (upstream previews every format
/// through its GPU strip pipeline; this wave shows a labelled tile instead).
pub fn format_badge(ext: &str) -> String {
    let lower = ext.to_ascii_lowercase();
    match lower.as_str() {
        "tif" | "tiff" => return "TIFF".into(),
        "psd" | "psb" => return "PSD".into(),
        "exr" => return "EXR".into(),
        "hdr" => return "HDR".into(),
        "avif" | "avifs" => return "AVIF".into(),
        "heif" | "heic" | "hif" => return "HEIF".into(),
        "jxl" => return "JXL".into(),
        _ => {}
    }
    if is_raw_extension(&lower) {
        return "RAW".into();
    }
    lower.chars().take(4).collect::<String>().to_ascii_uppercase()
}

/// Placeholder badge for a path (its extension mapped through [`format_badge`]).
pub fn format_badge_for_path(path: &Path) -> String {
    extension_lower(path)
        .map(|ext| format_badge(&ext))
        .filter(|badge| !badge.is_empty())
        .unwrap_or_else(|| "IMG".into())
}

/// Camera RAW extensions come from the siv-core format registry (LibRaw discovery, WIC RAW).
fn is_raw_extension(ext_lower: &str) -> bool {
    let registry = siv_core::formats::get_registry();
    let registry = registry.read();
    registry.formats.iter().any(|format| {
        format.extension.eq_ignore_ascii_case(ext_lower)
            && format.group == siv_core::formats::FormatGroup::WicRaw
    })
}

/// Thumbnail pixel size for a display pixel ratio: the 64 pt box at that ratio, clamped.
pub fn thumb_px_for_ratio(pixel_ratio: f32) -> u32 {
    let ratio = if pixel_ratio.is_finite() && pixel_ratio > 0.0 {
        pixel_ratio
    } else {
        1.0
    };
    ((THUMB_MAX_PT * ratio).round() as u32).clamp(THUMB_MIN_PX, THUMB_MAX_PX)
}

/// Cache key of a thumbnail: the source file identity (path + size + mtime) and pixel size.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThumbKey {
    pub path: std::path::PathBuf,
    pub size: u64,
    pub modified_unix: Option<i64>,
    pub max_px: u32,
}

/// A cached thumbnail: decoded RGBA pixels ready for `image()` or a placeholder badge.
#[derive(Clone)]
pub enum ThumbSlot {
    Ready(ImageSrc),
    Badge(String),
}

impl ThumbSlot {
    /// Accounted byte size for the cache budget: a decoded thumbnail fits within
    /// `max_px` × `max_px` straight RGBA (conservative upper bound, since `ImageSrc` keeps
    /// its pixels opaque) plus a small fixed overhead per entry; a badge is its text length.
    fn accounted_bytes(&self, max_px: u32) -> usize {
        match self {
            ThumbSlot::Ready(_) => (max_px as usize).saturating_mul(max_px as usize).saturating_mul(4) + 64,
            ThumbSlot::Badge(text) => text.len() + 64,
        }
    }
}

struct CacheEntry {
    slot: ThumbSlot,
    used: u64,
    bytes: usize,
}

/// Bounded LRU cache of finished thumbnails (engine thread only, plain data).
pub struct ThumbCache {
    entries: HashMap<ThumbKey, CacheEntry>,
    clock: u64,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl ThumbCache {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
            bytes: 0,
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
        }
    }

    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    /// Looks a thumbnail up and marks it most recently used.
    pub fn get(&mut self, key: &ThumbKey) -> Option<ThumbSlot> {
        let now = self.tick();
        let entry = self.entries.get_mut(key)?;
        entry.used = now;
        Some(entry.slot.clone())
    }

    pub fn contains(&self, key: &ThumbKey) -> bool {
        self.entries.contains_key(key)
    }

    /// Inserts a thumbnail (replacing an existing entry for the key) and evicts least recently
    /// used entries until both the entry and byte bounds hold. An entry larger than the byte
    /// budget is dropped instead of stored.
    pub fn insert(&mut self, key: ThumbKey, slot: ThumbSlot) {
        let bytes = slot.accounted_bytes(key.max_px);
        if let Some(old) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.bytes);
        }
        if bytes > self.max_bytes {
            return;
        }
        let used = self.tick();
        self.entries.insert(key, CacheEntry { slot, used, bytes });
        self.bytes += bytes;
        while self.entries.len() > self.max_entries || self.bytes > self.max_bytes {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(removed.bytes);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

/// Decoded straight-RGBA thumbnail produced on a worker thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbPixels {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Decodes `path` and fits it within `max_px` × `max_px` (never upscaled), applying EXIF
/// orientation when the decoder reports it. Runs on a thumbnail worker thread.
pub fn decode_thumbnail(path: &Path, max_px: u32) -> Result<ThumbPixels, String> {
    let max_px = max_px.clamp(THUMB_MIN_PX, THUMB_MAX_PX);
    use image::ImageDecoder as _;
    let ext = extension_lower(path);
    // JPEG: DCT-scaled TurboJPEG decode from an mmap instead of a full-size
    // `image` decode. On NAS the mmap goes through the sequential preload,
    // and only the scaled IDCT is computed (~10x faster, 1/64 memory).
    if matches!(ext.as_deref(), Some("jpg" | "jpeg")) {
        let remote = siv_core::path_location::is_remote_path(path);
        let fast = if remote {
            siv_core::loader::fast_remote_jpeg_thumbnail_rgba(path, max_px)
        } else {
            siv_core::loader::fast_jpeg_thumbnail_rgba(path, max_px)
        };
        if let Ok(decoded) = fast {
            if decoded.width > 0 && decoded.height > 0 {
                return Ok(ThumbPixels {
                    width: decoded.width,
                    height: decoded.height,
                    pixels: decoded.rgba().to_vec(),
                });
            }
        }
    }
    // Other raster formats: on remote/NAS paths `ImageReader::open` reads
    // through an 8 KiB BufReader (many tiny SMB reads). Read the file in one
    // pass and decode from memory instead.
    if siv_core::path_location::is_remote_path(path) {
        let bytes = std::fs::read(path).map_err(|err| format!("read: {err}"))?;
        let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|err| format!("probe: {err}"))?;
        let decoder = reader.into_decoder().map_err(|err| format!("decoder: {err}"))?;
        return decode_thumbnail_with_decoder(decoder, max_px);
    }
    let reader = image::ImageReader::open(path)
        .map_err(|err| format!("open: {err}"))?
        .with_guessed_format()
        .map_err(|err| format!("probe: {err}"))?;
    let decoder = reader.into_decoder().map_err(|err| format!("decoder: {err}"))?;
    decode_thumbnail_with_decoder(decoder, max_px)
}

/// Orientation-correct, fit-within-`max_px` thumbnail from an `image` decoder.
fn decode_thumbnail_with_decoder<D: image::ImageDecoder>(
    mut decoder: D,
    max_px: u32,
) -> Result<ThumbPixels, String> {
    use image::ImageDecoder as _;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(|err| format!("decode: {err}"))?;
    img.apply_orientation(orientation);
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("empty image".into());
    }
    let longest = w.max(h);
    let img = if longest > max_px {
        let scale = f64::from(max_px) / f64::from(longest);
        let tw = ((f64::from(w) * scale).round() as u32).max(1);
        let th = ((f64::from(h) * scale).round() as u32).max(1);
        img.resize_exact(tw, th, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Ok(ThumbPixels {
        width: rgba.width(),
        height: rgba.height(),
        pixels: rgba.into_raw(),
    })
}

// ---------------------------------------------------------------------------
// Persistent on-disk thumbnail cache (local app data, never on the NAS share)
// ---------------------------------------------------------------------------

/// Small binary cache for decoded thumbnails, keyed like [`ThumbKey`] (path +
/// size + mtime + pixel size). On NAS folders a revisit or a later launch gets
/// the thumbnail from the local disk instead of reading the network file again.
/// Set `SIV_THUMB_DISK_CACHE=0` to disable; `SIV_THUMB_CACHE_DIR` overrides the folder.
mod disk_cache {
    use super::{ThumbKey, ThumbPixels};
    use std::fs;
    use std::hash::{Hash, Hasher};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::SystemTime;

    const MAGIC: &[u8; 9] = b"SIVTHUMB1";
    const MAX_CACHED_EDGE: u32 = 512;
    const PRUNE_ENTRIES: usize = 4096;
    const PRUNE_KEEP: usize = 3072;

    fn enabled() -> bool {
        if cfg!(test) {
            return false;
        }
        !std::env::var_os("SIV_THUMB_DISK_CACHE")
            .is_some_and(|value| matches!(value.to_string_lossy().as_ref(), "0" | "false" | "off"))
    }

    fn cache_dir() -> Option<PathBuf> {
        if !enabled() {
            return None;
        }
        if let Some(custom) = std::env::var_os("SIV_THUMB_CACHE_DIR").filter(|value| !value.is_empty()) {
            return Some(PathBuf::from(custom));
        }
        #[cfg(target_os = "windows")]
        {
            std::env::var_os("LOCALAPPDATA")
                .filter(|value| !value.is_empty())
                .map(|base| PathBuf::from(base).join("nsh-image-viewer").join("thumb-cache"))
        }
        #[cfg(not(target_os = "windows"))]
        {
            std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
                .map(|base| base.join("nsh-image-viewer").join("thumb-cache"))
        }
    }

    fn file_name_for(key: &ThumbKey) -> String {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        b"siv-thumb-v1".hash(&mut hasher);
        // Case-insensitive path spelling: SMB/NTFS share names are case-insensitive.
        key.path.to_string_lossy().to_lowercase().hash(&mut hasher);
        key.size.hash(&mut hasher);
        key.modified_unix.hash(&mut hasher);
        key.max_px.hash(&mut hasher);
        format!("{:016x}.bin", hasher.finish())
    }

    pub fn load_from(dir: &Path, key: &ThumbKey) -> Option<ThumbPixels> {
        let bytes = fs::read(dir.join(file_name_for(key))).ok()?;
        if bytes.len() < 17 || &bytes[..9] != MAGIC {
            return None;
        }
        let width = u32::from_le_bytes(bytes[9..13].try_into().ok()?);
        let height = u32::from_le_bytes(bytes[13..17].try_into().ok()?);
        if width == 0 || height == 0 || width > MAX_CACHED_EDGE || height > MAX_CACHED_EDGE {
            return None;
        }
        let pixel_len = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if bytes.len() != 17 + pixel_len {
            return None;
        }
        Some(ThumbPixels {
            width,
            height,
            pixels: bytes[17..].to_vec(),
        })
    }

    fn save_to(dir: &Path, key: &ThumbKey, pixels: &ThumbPixels) {
        if pixels.width == 0
            || pixels.height == 0
            || pixels.width > MAX_CACHED_EDGE
            || pixels.height > MAX_CACHED_EDGE
        {
            return;
        }
        if pixels.pixels.len() != (pixels.width as usize) * (pixels.height as usize) * 4 {
            return;
        }
        let _ = fs::create_dir_all(dir);
        static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let name = file_name_for(key);
        let tmp = dir.join(format!(
            ".{}.{}.{}.tmp",
            &name[..16],
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let mut out = Vec::with_capacity(17 + pixels.pixels.len());
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&pixels.width.to_le_bytes());
        out.extend_from_slice(&pixels.height.to_le_bytes());
        out.extend_from_slice(&pixels.pixels);
        if fs::write(&tmp, &out).is_err() {
            return;
        }
        let target = dir.join(&name);
        if fs::rename(&tmp, &target).is_err() {
            let _ = fs::remove_file(&target);
            if fs::rename(&tmp, &target).is_err() {
                let _ = fs::remove_file(&tmp);
                return;
            }
        }
        maybe_spawn_prune(dir);
    }

    /// Once per process, trim the oldest entries when the cache exceeds
    /// [`PRUNE_ENTRIES`] files (bounds disk use to roughly 100–250 MiB).
    fn maybe_spawn_prune(dir: &Path) {
        static PRUNE_STARTED: AtomicBool = AtomicBool::new(false);
        if PRUNE_STARTED.swap(true, Ordering::AcqRel) {
            return;
        }
        let dir = dir.to_path_buf();
        let _ = std::thread::Builder::new()
            .name("siv-thumb-cache-prune".into())
            .spawn(move || {
                let Ok(read) = fs::read_dir(&dir) else {
                    return;
                };
                let mut files: Vec<(SystemTime, PathBuf)> = read
                    .flatten()
                    .filter(|entry| entry.file_name().to_string_lossy().ends_with(".bin"))
                    .filter_map(|entry| {
                        let meta = entry.metadata().ok()?;
                        Some((meta.modified().ok()?, entry.path()))
                    })
                    .collect();
                if files.len() <= PRUNE_ENTRIES {
                    return;
                }
                files.sort_by_key(|(modified, _)| *modified);
                let remove = files.len().saturating_sub(PRUNE_KEEP);
                for (_, path) in files.into_iter().take(remove) {
                    let _ = fs::remove_file(path);
                }
            });
    }

    pub fn load(key: &ThumbKey) -> Option<ThumbPixels> {
        load_from(&cache_dir()?, key)
    }

    pub fn save(key: &ThumbKey, pixels: &ThumbPixels) {
        if let Some(dir) = cache_dir() {
            save_to(&dir, key, pixels);
        }
    }

    #[cfg(test)]
    pub fn round_trip_in(dir: &Path, key: &ThumbKey, pixels: &ThumbPixels) {
        save_to(dir, key, pixels);
        assert_eq!(load_from(dir, key), Some(pixels.clone()));
    }
}

// ---------------------------------------------------------------------------
// Worker pool + engine-side hub
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ThumbJob {
    generation: u64,
    key: ThumbKey,
}

struct ThumbResult {
    generation: u64,
    key: ThumbKey,
    result: Result<ThumbPixels, String>,
}

struct PoolShared {
    queue: Mutex<VecDeque<ThumbJob>>,
    cond: Condvar,
    generation: AtomicU64,
    shutdown: AtomicBool,
    /// Keys the UI still wants (visible rows); queued jobs not in this set
    /// are dropped on scroll and workers skip them before decoding.
    wanted: Arc<Mutex<HashSet<ThumbKey>>>,
}

/// Fixed-size thumbnail decode pool. Workers are detached threads: dropping the pool signals
/// shutdown and lets idle workers exit on their own (an in-flight decode finishes and is
/// discarded).
pub struct ThumbPool {
    shared: Arc<PoolShared>,
    rx: Receiver<ThumbResult>,
}

impl ThumbPool {
    /// Starts `THUMB_WORKERS` worker threads; `wake` is called (from the worker) after each
    /// result is sent.
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let shared = Arc::new(PoolShared {
            queue: Mutex::new(VecDeque::new()),
            cond: Condvar::new(),
            generation: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
            wanted: Arc::new(Mutex::new(HashSet::new())),
        });
        let (tx, rx): (Sender<ThumbResult>, Receiver<ThumbResult>) = std::sync::mpsc::channel();
        for index in 0..THUMB_WORKERS {
            let shared = shared.clone();
            let tx = tx.clone();
            let wake = wake.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("siv-thumb-{index}"))
                .spawn(move || thumb_worker(shared, tx, wake));
            if let Err(err) = spawned {
                log::warn!(target: "app.thumbs", "thumbnail worker {index} failed to start: {err}");
            }
        }
        Self { shared, rx }
    }

    /// Queues a job unless the queue is already full (the engine retries visible rows later).
    fn submit(&self, job: ThumbJob) -> bool {
        let Ok(mut queue) = self.shared.queue.lock() else {
            return false;
        };
        if queue.len() >= THUMB_QUEUE_MAX {
            return false;
        }
        let key = job.key.clone();
        queue.push_back(job);
        if let Ok(mut wanted) = self.shared.wanted.lock() {
            wanted.insert(key);
        }
        self.shared.cond.notify_one();
        true
    }

    /// Keep only queued jobs whose key is still wanted (visible rows); drops
    /// the rest on scroll so a large NAS folder is not downloaded row by row.
    fn retain_keys(&self, keys: &HashSet<ThumbKey>) {
        if let Ok(mut queue) = self.shared.queue.lock() {
            queue.retain(|job| keys.contains(&job.key));
        }
        if let Ok(mut wanted) = self.shared.wanted.lock() {
            *wanted = keys.clone();
        }
    }

    /// Invalidates queued and in-flight jobs of older generations (workers skip them).
    fn set_generation(&self, generation: u64) {
        self.shared.generation.store(generation, Ordering::Relaxed);
        if let Ok(mut queue) = self.shared.queue.lock() {
            queue.clear();
        }
        if let Ok(mut wanted) = self.shared.wanted.lock() {
            wanted.clear();
        }
    }

    fn try_recv(&self) -> Result<ThumbResult, TryRecvError> {
        self.rx.try_recv()
    }
}

impl Drop for ThumbPool {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Relaxed);
        self.shared.cond.notify_all();
    }
}

fn thumb_worker(shared: Arc<PoolShared>, tx: Sender<ThumbResult>, wake: Arc<dyn Fn() + Send + Sync>) {
    loop {
        let job = {
            let Ok(mut queue) = shared.queue.lock() else {
                return;
            };
            loop {
                if shared.shutdown.load(Ordering::Relaxed) {
                    return;
                }
                // Newest first: after a fast scroll the rows now on screen decode first.
                if let Some(job) = queue.pop_back() {
                    break job;
                }
                let Ok(next) = shared.cond.wait(queue) else {
                    return;
                };
                queue = next;
            }
        };
        if job.generation != shared.generation.load(Ordering::Relaxed) {
            continue;
        }
        let still_wanted = |key: &ThumbKey| {
            shared
                .wanted
                .lock()
                .map(|wanted| wanted.contains(key))
                .unwrap_or(false)
        };
        if !still_wanted(&job.key) {
            continue;
        }
        let result = if let Some(cached) = disk_cache::load(&job.key) {
            Ok(cached)
        } else {
            let decoded = decode_thumbnail(&job.key.path, job.key.max_px);
            if let Ok(pixels) = &decoded {
                disk_cache::save(&job.key, pixels);
            }
            decoded
        };
        if job.generation != shared.generation.load(Ordering::Relaxed) || !still_wanted(&job.key)
        {
            continue;
        }
        if tx
            .send(ThumbResult {
                generation: job.generation,
                key: job.key,
                result,
            })
            .is_err()
        {
            return;
        }
        wake();
    }
}

/// Engine-side thumbnail hub: the LRU cache, pending set, generation and worker pool.
/// Lives behind `Rc<RefCell<ThumbHub>>` on the engine thread.
pub struct ThumbHub {
    cache: ThumbCache,
    pool: ThumbPool,
    pending: HashSet<ThumbKey>,
    generation: u64,
}

impl ThumbHub {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            cache: ThumbCache::new(THUMB_CACHE_MAX_ENTRIES, THUMB_CACHE_MAX_BYTES),
            pool: ThumbPool::new(wake),
            pending: HashSet::new(),
            generation: 0,
        }
    }

    /// Cancels queued/in-flight requests of the previous listing generation and forgets them;
    /// the finished LRU cache is kept (entries are keyed by path + size + mtime).
    pub fn cancel_all(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending.clear();
        self.pool.set_generation(self.generation);
    }

    /// Cached thumbnail for `key` (marks it recently used).
    pub fn get(&mut self, key: &ThumbKey) -> Option<ThumbSlot> {
        self.cache.get(key)
    }

    pub fn is_pending(&self, key: &ThumbKey) -> bool {
        self.pending.contains(key)
    }

    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    pub fn cache_bytes(&self) -> usize {
        self.cache.bytes()
    }

    /// Drops pending/queued thumbnail work for rows that scrolled out of view.
    /// In-flight decodes finish (or are skipped before decoding when not yet
    /// started); their results are discarded by the worker.
    pub fn retain_visible(&mut self, visible: &HashSet<ThumbKey>) {
        self.pending.retain(|key| visible.contains(key));
        let keep: HashSet<ThumbKey> = self.pending.clone();
        self.pool.retain_keys(&keep);
    }

    /// Requests a thumbnail unless it is cached, already pending, or the queue is full.
    /// Returns true when a job was submitted.
    pub fn request(&mut self, key: ThumbKey) -> bool {
        if self.cache.contains(&key) || self.pending.contains(&key) {
            return false;
        }
        let job = ThumbJob {
            generation: self.generation,
            key: key.clone(),
        };
        if self.pool.submit(job) {
            self.pending.insert(key);
            true
        } else {
            false
        }
    }

    /// Drains up to `THUMB_POLL_BATCH` worker results into the cache. Returns
    /// `(inserted, more_pending)`; stale-generation results are dropped.
    pub fn poll(&mut self) -> (usize, bool) {
        let mut inserted = 0;
        let mut drained = 0;
        loop {
            if drained >= THUMB_POLL_BATCH {
                return (inserted, true);
            }
            match self.pool.try_recv() {
                Ok(result) => {
                    drained += 1;
                    if result.generation != self.generation {
                        continue;
                    }
                    self.pending.remove(&result.key);
                    let slot = match result.result {
                        Ok(pixels) => ThumbSlot::Ready(ImageSrc::rgba(
                            pixels.width,
                            pixels.height,
                            pixels.pixels,
                        )),
                        Err(err) => {
                            log::debug!(
                                target: "app.thumbs",
                                "thumbnail failed for {}: {err}",
                                result.key.path.display()
                            );
                            ThumbSlot::Badge(format_badge_for_path(&result.key.path))
                        }
                    };
                    self.cache.insert(result.key, slot);
                    inserted += 1;
                }
                Err(TryRecvError::Empty) => return (inserted, false),
                Err(TryRecvError::Disconnected) => return (inserted, false),
            }
        }
    }
}

/// Waits for `condition` to hold (tests and helpers); returns false on timeout.
pub fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    condition()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    fn key(name: &str, size: u64) -> ThumbKey {
        ThumbKey {
            path: PathBuf::from(format!("C:/tmp/{name}")),
            size,
            modified_unix: Some(1_700_000_000),
            max_px: 80,
        }
    }

    fn badge(text: &str) -> ThumbSlot {
        ThumbSlot::Badge(text.to_string())
    }

    #[test]
    fn thumb_px_scales_with_ratio_and_clamps() {
        assert_eq!(thumb_px_for_ratio(1.0), 64);
        assert_eq!(thumb_px_for_ratio(2.0), 128);
        // Invalid ratios fall back to 1.0; tiny valid ratios clamp to the minimum box.
        assert_eq!(thumb_px_for_ratio(0.0), 64);
        assert_eq!(thumb_px_for_ratio(0.25), THUMB_MIN_PX);
        assert_eq!(thumb_px_for_ratio(f32::NAN), 64);
        assert_eq!(thumb_px_for_ratio(100.0), THUMB_MAX_PX);
    }

    #[test]
    fn raster_and_placeholder_extensions() {
        for ext in ["png", "JPG", "jpeg", "gif", "bmp", "webp", "tga", "ico", "pnm", "qoi", "apng"] {
            assert!(thumb_supported(Path::new(&format!("C:/x/a.{ext}"))), "{ext}");
        }
        for ext in ["tiff", "avif", "heic", "jxl", "exr", "hdr", "psd", "cr2", "orf"] {
            assert!(!thumb_supported(Path::new(&format!("C:/x/a.{ext}"))), "{ext}");
        }
        assert!(!thumb_supported(Path::new("C:/x/noext")));
    }

    #[test]
    fn format_badges_name_non_raster_formats() {
        assert_eq!(format_badge("tif"), "TIFF");
        assert_eq!(format_badge("TIFF"), "TIFF");
        assert_eq!(format_badge("psb"), "PSD");
        assert_eq!(format_badge("exr"), "EXR");
        assert_eq!(format_badge("hdr"), "HDR");
        assert_eq!(format_badge("avif"), "AVIF");
        assert_eq!(format_badge("heic"), "HEIF");
        assert_eq!(format_badge("jxl"), "JXL");
        // A LibRaw-discovered camera extension maps to RAW; a short unknown one is uppercased.
        assert_eq!(format_badge("cr2"), "RAW");
        assert_eq!(format_badge("nef"), "RAW");
        assert_eq!(format_badge("webp"), "WEBP");
        assert_eq!(format_badge_for_path(Path::new("C:/x/photo.CR3")), "RAW");
        assert_eq!(format_badge_for_path(Path::new("C:/x/icon")), "IMG");
    }

    #[test]
    fn cache_evicts_least_recently_used_entry() {
        let mut cache = ThumbCache::new(2, usize::MAX);
        cache.insert(key("a.png", 1), badge("A"));
        cache.insert(key("b.png", 1), badge("B"));
        // Touch "a" so "b" becomes the least recently used entry.
        assert!(cache.get(&key("a.png", 1)).is_some());
        cache.insert(key("c.png", 1), badge("C"));
        assert_eq!(cache.len(), 2);
        assert!(cache.contains(&key("a.png", 1)));
        assert!(!cache.contains(&key("b.png", 1)));
        assert!(cache.contains(&key("c.png", 1)));
    }

    #[test]
    fn cache_keys_include_file_identity_and_pixel_size() {
        let mut cache = ThumbCache::new(8, usize::MAX);
        cache.insert(key("a.png", 10), badge("OLD"));
        assert!(!cache.contains(&key("a.png", 11)));
        let mut other_px = key("a.png", 10);
        other_px.max_px = 128;
        assert!(!cache.contains(&other_px));
        // Same key with a new slot replaces the old entry and its byte accounting.
        cache.insert(key("a.png", 10), badge("A MUCH LONGER BADGE"));
        assert_eq!(cache.len(), 1);
        assert!(cache.get(&key("a.png", 10)).is_some());
    }

    #[test]
    fn cache_respects_byte_budget_and_skips_oversized_entries() {
        // Each badge entry accounts for len + 64 bytes.
        let mut cache = ThumbCache::new(100, 140);
        cache.insert(key("a", 1), badge("123456")); // 70 bytes
        cache.insert(key("b", 1), badge("123456")); // 70 bytes -> 140 bytes
        assert_eq!(cache.len(), 2);
        cache.insert(key("c", 1), badge("123456")); // evicts the oldest ("a")
        assert_eq!(cache.len(), 2);
        assert!(!cache.contains(&key("a", 1)));
        assert!(cache.bytes() <= 140);
        cache.insert(key("huge", 1), badge(&"x".repeat(200)));
        assert!(!cache.contains(&key("huge", 1)));
        assert!(cache.len() <= 2);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "siv-thumbs-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn decode_thumbnail_fits_within_box_and_keeps_aspect() {
        let dir = temp_dir("decode");
        let wide = dir.join("wide.png");
        let big = image::RgbaImage::from_fn(400, 200, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 90, 255]));
        big.save(&wide).unwrap();
        let thumb = decode_thumbnail(&wide, 80).unwrap();
        assert_eq!((thumb.width, thumb.height), (80, 40));
        assert_eq!(thumb.pixels.len(), 80 * 40 * 4);
        // Small images are not upscaled.
        let small = dir.join("small.png");
        image::RgbaImage::from_pixel(16, 12, image::Rgba([1, 2, 3, 255])).save(&small).unwrap();
        let thumb = decode_thumbnail(&small, 80).unwrap();
        assert_eq!((thumb.width, thumb.height), (16, 12));
        // A corrupt file is an error, not a panic.
        let broken = dir.join("broken.png");
        std::fs::write(&broken, b"not an image").unwrap();
        assert!(decode_thumbnail(&broken, 80).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hub_worker_decodes_requests_and_drops_cancelled_generations() {
        let dir = temp_dir("hub");
        let good = dir.join("good.png");
        image::RgbaImage::from_pixel(64, 32, image::Rgba([200, 100, 50, 255])).save(&good).unwrap();
        let bad = dir.join("bad.png");
        std::fs::write(&bad, b"garbage").unwrap();

        let wake_count = Arc::new(AtomicUsize::new(0));
        let counter = wake_count.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        let mut hub = ThumbHub::new(wake);

        let good_key = ThumbKey {
            path: good.clone(),
            size: std::fs::metadata(&good).unwrap().len(),
            modified_unix: None,
            max_px: 72,
        };
        let bad_key = ThumbKey {
            path: bad.clone(),
            size: std::fs::metadata(&bad).unwrap().len(),
            modified_unix: None,
            max_px: 72,
        };
        assert!(hub.request(good_key.clone()));
        assert!(!hub.request(good_key.clone()), "duplicate request is ignored");
        assert!(hub.request(bad_key.clone()));
        let mut inserted = 0;
        assert!(wait_until(Duration::from_secs(10), || {
            let (n, _) = hub.poll();
            inserted += n;
            inserted >= 2
        }));
        assert!(wake_count.load(Ordering::Relaxed) >= 2);
        assert!(matches!(hub.get(&good_key), Some(ThumbSlot::Ready(_))));
        assert!(hub.cache_bytes() >= 64 * 32 * 4);
        assert!(matches!(hub.get(&bad_key), Some(ThumbSlot::Badge(text)) if text == "PNG"));

        // A cancelled generation drops results of jobs still in flight.
        hub.cancel_all();
        let stale = ThumbKey {
            path: good.clone(),
            size: 999,
            modified_unix: None,
            max_px: 72,
        };
        assert!(hub.request(stale.clone()));
        hub.cancel_all();
        std::thread::sleep(Duration::from_millis(250));
        let (n, _) = hub.poll();
        assert_eq!(n, 0);
        assert!(!hub.is_pending(&stale));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_thumbnail_cache_round_trips_and_rejects_corrupt_files() {
        let dir = std::env::temp_dir().join(format!("siv-thumb-disk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = ThumbKey {
            path: PathBuf::from(r"\\nas\photos\001.jpg"),
            size: 123_456,
            modified_unix: Some(1_700_000_000),
            max_px: 192,
        };
        let pixels = ThumbPixels {
            width: 4,
            height: 2,
            pixels: (0..32u8).collect(),
        };
        super::disk_cache::round_trip_in(&dir, &key, &pixels);
        // Corrupting the cached file makes the loader ignore it (re-decode path).
        let file = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().ends_with(".bin"))
            .expect("cache file written");
        std::fs::write(file.path(), b"garbage").unwrap();
        assert!(super::disk_cache::load_from(&dir, &key).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
