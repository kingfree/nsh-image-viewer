// SPDX-License-Identifier: GPL-3.0-only
//! nsh-image-viewer: egui-free portion of upstream `src/tile_cache.rs`.
//!
//! Core (loader, decoder, pixel inspector) only needs tile configuration, coordinates,
//! and the CPU tile pixel cache; those are copied verbatim from upstream lines 17-372.
//! The egui/wgpu texture-owning `TileManager` / `TileStatus` stay in `src/tile_cache.rs`
//! and are ported by the render/app roles.

// nsh-image-viewer: egui `TextureHandle` import removed (TileManager stays in src/tile_cache.rs).
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Packed tile size (high 32 bits) and GPU tile cache limit (low 32 bits).
/// Updated atomically so readers never observe mismatched pairs.
static TILE_CONFIG: AtomicU64 = AtomicU64::new(pack_tile_config(512, 512));

const fn pack_tile_config(tile_size: u32, max_tiles_base: u32) -> u64 {
    ((tile_size as u64) << 32) | (max_tiles_base as u64)
}

fn unpack_tile_config(packed: u64) -> (u32, u32) {
    ((packed >> 32) as u32, packed as u32)
}

/// Get the current tile size.
pub fn get_tile_size() -> u32 {
    unpack_tile_config(TILE_CONFIG.load(Ordering::Acquire)).0
}

/// Get the current GPU tile cache base limit.
pub fn get_max_tiles_base() -> usize {
    unpack_tile_config(TILE_CONFIG.load(Ordering::Acquire)).1 as usize
}

/// Set tile size based on image dimensions.
/// Also adjusts the GPU tile cache limit to maintain constant VRAM budget.
pub fn set_tile_size_for_image(width: u32, height: u32) {
    let megapixels = (width as u64 * height as u64) / 1_000_000;
    let size = if megapixels > 500 { 1024 } else { 512 };
    // Keep VRAM budget constant: 512 tiles * 512*512*4 = 512MB
    // For 1024 tiles: 128 * 1024*1024*4 = 512MB
    let max_tiles = if size == 1024 { 128 } else { 512 };
    TILE_CONFIG.store(pack_tile_config(size, max_tiles), Ordering::Release);
}

/// Update the GPU tile cache base limit while preserving the current tile size.
pub fn set_max_tiles_base(max_tiles: usize) {
    let max_tiles = u32::try_from(max_tiles).unwrap_or(u32::MAX);
    let mut current = TILE_CONFIG.load(Ordering::Acquire);
    loop {
        let (tile_size, _) = unpack_tile_config(current);
        let next = pack_tile_config(tile_size, max_tiles);
        match TILE_CONFIG.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => break,
            Err(actual) => current = actual,
        }
    }
}

/// Pixel count threshold above which tiled mode is activated.
/// Updated dynamically based on HardwareTier in app.rs.
pub static TILED_THRESHOLD: AtomicU64 = AtomicU64::new(64_000_000);

/// Get the current tiled-mode pixel threshold.
pub fn get_tiled_threshold() -> u64 {
    TILED_THRESHOLD.load(Ordering::Acquire)
}

/// Maximum texture side length supported by most GPUs (conservative limit).
/// Large images exceeding this will be rendered using tiles.
/// This value is updated dynamically at startup based on GPU hardware limits.
pub static MAX_TEXTURE_SIDE: AtomicU32 =
    AtomicU32::new(crate::constants::ABSOLUTE_MAX_TEXTURE_SIDE);

pub fn get_max_texture_side() -> u32 {
    MAX_TEXTURE_SIDE.load(Ordering::Acquire)
}

/// Coordinate of a tile within the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileCoord {
    pub col: u32,
    pub row: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TileRect {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

const RGBA8_CHANNELS: usize = 4;

pub(crate) fn tile_count_for_extent(extent: u32) -> u32 {
    let tile_size = get_tile_size();
    if tile_size == 0 {
        return 0;
    }
    extent.div_ceil(tile_size)
}

pub(crate) fn tile_rect_for_dimensions(
    full_width: u32,
    full_height: u32,
    coord: TileCoord,
) -> Option<TileRect> {
    let tile_size = get_tile_size();
    if tile_size == 0 {
        return None;
    }

    let x = coord.col.checked_mul(tile_size)?;
    let y = coord.row.checked_mul(tile_size)?;
    let remaining_width = full_width.checked_sub(x)?;
    let remaining_height = full_height.checked_sub(y)?;
    let width = tile_size.min(remaining_width);
    let height = tile_size.min(remaining_height);
    if width == 0 || height == 0 {
        return None;
    }

    Some(TileRect {
        x,
        y,
        width,
        height,
    })
}

pub(crate) fn rgba8_len_for_dimensions(width: u32, height: u32) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(RGBA8_CHANNELS))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PendingTileKey {
    pub coord: TileCoord,
    pub pixel_kind: crate::loader::TilePixelKind,
}

impl PendingTileKey {
    pub fn new(coord: TileCoord, pixel_kind: crate::loader::TilePixelKind) -> Self {
        Self { coord, pixel_kind }
    }
}

/// Global cache for decoded tile pixels (CPU RAM).
/// Each tile (512x512 RGBA) is exactly 1MB.
pub struct TilePixelCache {
    /// Key: (image_index, col, row)
    entries: HashMap<(usize, u32, u32), Arc<Vec<u8>>>,
    lru: Mutex<crate::lru_order::LruOrder<(usize, u32, u32)>>,
    current_bytes: usize,
    max_mb: usize,
}

impl TilePixelCache {
    pub fn new(max_mb: usize) -> Self {
        Self {
            entries: HashMap::new(),
            lru: Mutex::new(crate::lru_order::LruOrder::default()),
            current_bytes: 0,
            max_mb,
        }
    }

    pub fn set_max_mb(&mut self, max_mb: usize) {
        self.max_mb = max_mb;
    }

    #[cfg(feature = "tile-debug")]
    pub fn count_for_image(&self, index: usize) -> usize {
        self.entries
            .keys()
            .filter(|(idx, _, _)| *idx == index)
            .count()
    }

    pub fn contains_tile(&self, index: usize, coord: TileCoord) -> bool {
        self.entries.contains_key(&(index, coord.col, coord.row))
    }

    /// Remove one tile entry. Returns true if an entry was removed.
    pub fn remove_tile(&mut self, index: usize, coord: TileCoord) -> bool {
        let key = (index, coord.col, coord.row);
        if let Some(pixels) = self.entries.remove(&key) {
            self.current_bytes -= pixels.len();
            self.lru.lock().remove(key);
            true
        } else {
            false
        }
    }

    pub fn get(&self, index: usize, coord: TileCoord) -> Option<Arc<Vec<u8>>> {
        let key = (index, coord.col, coord.row);
        if let Some(pixels) = self.entries.get(&key) {
            self.lru.lock().touch(key);
            Some(Arc::clone(pixels))
        } else {
            None
        }
    }

    pub fn insert(&mut self, index: usize, coord: TileCoord, pixels: Arc<Vec<u8>>) {
        let key = (index, coord.col, coord.row);

        // Handle duplicate insertions: remove old entry first to update memory accounting and LRU
        if let Some(old_pixels) = self.entries.remove(&key) {
            self.current_bytes -= old_pixels.len();
            self.lru.lock().remove(key);
        }

        let bytes = pixels.len();
        let max_bytes = self.max_mb * 1024 * 1024;
        let mut lru = self.lru.lock();

        // Evict if needed
        while !lru.is_empty() && self.current_bytes + bytes > max_bytes {
            if let Some(evicted_key) = lru.pop_oldest()
                && let Some(evicted_pixels) = self.entries.remove(&evicted_key)
            {
                self.current_bytes -= evicted_pixels.len();
            }
        }

        if self.current_bytes + bytes <= max_bytes {
            self.entries.insert(key, Arc::clone(&pixels));
            lru.touch(key);
            self.current_bytes += bytes;
        }
    }

    /// Remove all tiles belonging to a specific image index.
    pub fn remove_image(&mut self, index: usize) {
        self.entries.retain(|key, pixels| {
            if key.0 == index {
                self.current_bytes -= pixels.len();
                false
            } else {
                true
            }
        });
        self.lru.lock().retain_keys(|key| key.0 != index);
    }

    /// Remove all tiles belonging to any of the provided image indices.
    pub fn remove_images(&mut self, indices: &std::collections::HashSet<usize>) {
        if indices.is_empty() {
            return;
        }
        self.entries.retain(|key, pixels| {
            if indices.contains(&key.0) {
                self.current_bytes -= pixels.len();
                false
            } else {
                true
            }
        });
        self.lru.lock().retain_keys(|key| !indices.contains(&key.0));
    }

    pub fn relocate_image(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        let keys_to_relocate: Vec<_> = self
            .entries
            .keys()
            .filter(|&&(idx, _, _)| idx == from)
            .copied()
            .collect();
        let mut lru = self.lru.lock();
        for key in keys_to_relocate {
            if let Some(pixels) = self.entries.remove(&key) {
                let new_key = (to, key.1, key.2);
                self.entries.insert(new_key, pixels);
                lru.rename(key, new_key);
            }
        }
    }

    pub fn permute_images(&mut self, old_to_new: &[usize]) {
        if old_to_new.is_empty() {
            return;
        }
        let keys: Vec<_> = self.entries.keys().copied().collect();
        for key in keys {
            let idx = key.0;
            if idx >= old_to_new.len() {
                continue;
            }
            let new_idx = old_to_new[idx];
            if new_idx == idx {
                continue;
            }
            if let Some(pixels) = self.entries.remove(&key) {
                debug_assert!(
                    !self.entries.contains_key(&(new_idx, key.1, key.2)),
                    "permute_images: duplicate target index {new_idx} for tile key {:?}",
                    key
                );
                self.entries.insert((new_idx, key.1, key.2), pixels);
            }
        }
        self.lru.lock().remap_ordered(|(idx, col, row)| {
            if idx >= old_to_new.len() {
                Some((idx, col, row))
            } else {
                let new_idx = old_to_new[idx];
                if new_idx == idx {
                    Some((idx, col, row))
                } else {
                    Some((new_idx, col, row))
                }
            }
        });
    }

    pub fn remove_images_except(&mut self, except_idx: usize) {
        self.entries.retain(|key, pixels| {
            if key.0 != except_idx {
                self.current_bytes -= pixels.len();
                false
            } else {
                true
            }
        });
        self.lru.lock().retain_keys(|key| key.0 == except_idx);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.lru.lock().clear();
        self.current_bytes = 0;
    }

    pub fn has_image(&self, image_index: usize) -> bool {
        self.entries.keys().any(|(idx, _, _)| *idx == image_index)
    }

    /// Unique image indices with at least one cached tile (diagnostics / legacy scans).
    #[allow(dead_code)]
    pub fn distinct_image_indices(&self) -> Vec<usize> {
        let mut indices: Vec<usize> = self.entries.keys().map(|(idx, _, _)| *idx).collect();
        indices.sort_unstable();
        indices.dedup();
        indices
    }
}

/// The global tile pixel cache instance.
pub static PIXEL_CACHE: LazyLock<RwLock<TilePixelCache>> = LazyLock::new(|| {
    RwLock::new(TilePixelCache::new(512)) // Default 512MB, will be updated by settings
});

