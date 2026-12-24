// SPDX-License-Identifier: GPL-3.0-only
//! Tiled image state: per-image tile grid, visible-tile computation, pending/failed/uploaded
//! tile bookkeeping.
//!
//! Ported from upstream `src/app/rendering/tiled/helpers.rs` / `src/tile_cache.rs`
//! (pending tile markers, failed-tile suppression, view-change invalidation). Visible tiles
//! are computed with `siv_render::visible_tile_coords` so the controller requests exactly the
//! tiles the renderer culls to.

use crate::geometry::{CanvasMetrics, ViewState};
use siv_core::loader::DecodeProfile;
use siv_core::tile_cache::{PIXEL_CACHE, TileCoord};
use siv_extras::pixel::{Pixel, PixelSource, RegionGrid};
use siv_render::ImageId;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

/// Bumped whenever the CPU tile cache is cleared / an image's cached tiles are discarded, so
/// [`TilePixelSource`] handles held by the pixel inspector cannot read tiles of a later image
/// that reuses the same index.
static TILE_CACHE_EPOCH: AtomicU64 = AtomicU64::new(1);

/// Invalidate every outstanding [`TilePixelSource`] (call after clearing `PIXEL_CACHE` or
/// removing an image's tiles).
pub(crate) fn bump_tile_cache_epoch() {
    TILE_CACHE_EPOCH.fetch_add(1, Ordering::AcqRel);
}

pub(crate) fn tile_cache_epoch() -> u64 {
    TILE_CACHE_EPOCH.load(Ordering::Acquire)
}

/// Serializes tests that read or clear the process-global `PIXEL_CACHE` / tile epoch
/// (unit tests run in parallel threads).
#[cfg(test)]
pub(crate) static TILE_CACHE_TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());


/// Tile coordinates whose tiles overlap the canvas under `view` (column-major `(col, row)`).
pub fn visible_tiles(
    view: &ViewState,
    canvas: CanvasMetrics,
    image_size: [u32; 2],
    tile_size: u32,
) -> Vec<(u32, u32)> {
    view.visible_tiles(image_size, tile_size, canvas)
}

/// Tile bookkeeping for the currently displayed tiled image.
#[derive(Debug, Clone)]
pub struct TileState {
    /// File-list index of the tiled image.
    pub index: usize,
    /// GPU image id shared by all tiles.
    pub image_id: ImageId,
    /// Tile grid pitch in image pixels (upstream `tile_cache::get_tile_size`).
    pub tile_size: u32,
    pub cols: u32,
    pub rows: u32,
    /// Decode profile used for tile requests (epoch must match worker output).
    pub profile: DecodeProfile,
    /// Tiles requested from the loader and not yet delivered.
    pub pending: HashSet<(u32, u32)>,
    /// Tiles whose decode failed; not re-requested until the view/source resets.
    pub failed: HashSet<(u32, u32)>,
    /// Tiles already pushed as `UploadTile` (GPU resident, barring device rebuild).
    pub uploaded: HashSet<(u32, u32)>,
    /// Visible tile set computed for the current view.
    pub visible: Vec<(u32, u32)>,
}

impl TileState {
    pub fn new(
        index: usize,
        image_id: ImageId,
        image_size: [u32; 2],
        tile_size: u32,
        profile: DecodeProfile,
    ) -> Self {
        let tile_size = tile_size.max(1);
        Self {
            index,
            image_id,
            tile_size,
            cols: image_size[0].div_ceil(tile_size),
            rows: image_size[1].div_ceil(tile_size),
            profile,
            pending: HashSet::new(),
            failed: HashSet::new(),
            uploaded: HashSet::new(),
            visible: Vec::new(),
        }
    }

    /// Total tiles in the grid.
    pub fn tile_count(&self) -> usize {
        self.cols as usize * self.rows as usize
    }

    /// Forget pending/visible markers after a view change (queued requests were flushed).
    pub fn clear_for_view_change(&mut self) {
        self.pending.clear();
        self.visible.clear();
    }

    /// Forget every tile marker after the source pixels changed (HQ preview / new decode):
    /// the caller also clears the CPU tile cache and GPU tiles are replaced by re-upload.
    pub fn clear_for_new_source(&mut self) {
        self.pending.clear();
        self.failed.clear();
        self.uploaded.clear();
        self.visible.clear();
    }

    /// A tile result arrived successfully (pixels are in `tile_cache::PIXEL_CACHE`).
    pub fn mark_succeeded(&mut self, col: u32, row: u32) {
        self.pending.remove(&(col, row));
        self.failed.remove(&(col, row));
        self.uploaded.insert((col, row));
    }

    /// A tile decode failed.
    pub fn mark_failed(&mut self, col: u32, row: u32) {
        self.pending.remove(&(col, row));
        self.failed.insert((col, row));
    }

    /// A tile was pushed directly from the CPU tile cache (no loader round-trip).
    pub fn mark_uploaded_from_cache(&mut self, col: u32, row: u32) {
        self.failed.remove(&(col, row));
        self.uploaded.insert((col, row));
    }

    /// Whether `(col, row)` is visible under `view`.
    pub fn is_visible(&self, col: u32, row: u32) -> bool {
        self.visible.contains(&(col, row))
    }
}

/// Pixel-inspector source over the CPU tile cache (`siv_core::tile_cache::PIXEL_CACHE`) of
/// the currently displayed tiled image.
///
/// Pixels are **straight (non-premultiplied) RGBA8** in full-image coordinates
/// (`dimensions()` = logical full size). `sample` returns `None` when the pixel's tile is not
/// resident in the CPU tile cache (not decoded yet, failed, or evicted) or when the cache was
/// invalidated after this source was created (list change / refined preview / folder change).
/// `extract_region` zero-fills pixels whose tile is missing.
#[derive(Debug, Clone)]
pub struct TilePixelSource {
    index: usize,
    width: u32,
    height: u32,
    tile_size: u32,
    epoch: u64,
}

impl TilePixelSource {
    pub fn new(index: usize, width: u32, height: u32, tile_size: u32) -> Self {
        Self {
            index,
            width,
            height,
            tile_size: tile_size.max(1),
            epoch: tile_cache_epoch(),
        }
    }
}

impl PixelSource for TilePixelSource {
    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn sample(&self, x: u32, y: u32) -> Option<Pixel> {
        if tile_cache_epoch() != self.epoch || x >= self.width || y >= self.height {
            return None;
        }
        let col = x / self.tile_size;
        let row = y / self.tile_size;
        let pixels = PIXEL_CACHE.read().get(self.index, TileCoord { col, row })?;
        let rect = siv_render::tile_pixel_rect([self.width, self.height], self.tile_size, col, row)?;
        let tile_w = (rect[2] - rect[0]) as usize;
        let lx = (x - rect[0]) as usize;
        let ly = (y - rect[1]) as usize;
        let offset = (ly * tile_w + lx) * 4;
        if offset + 3 < pixels.len() {
            Some(Pixel::new(
                pixels[offset],
                pixels[offset + 1],
                pixels[offset + 2],
                pixels[offset + 3],
            ))
        } else {
            None
        }
    }

    fn extract_region(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> RegionGrid {
        if x1 <= x0 || y1 <= y0 {
            return RegionGrid::empty();
        }
        let w = (x1 - x0) as usize;
        let h = (y1 - y0) as usize;
        let Some(count) = w.checked_mul(h) else {
            return RegionGrid::empty();
        };
        if count > 64 * 1024 * 1024 {
            // Guard against absurd rectangles from the engine thread; the UI validates sizes.
            return RegionGrid::empty();
        }
        let mut pixels = vec![[0u8; 4]; count];
        for y in y0..y1 {
            for x in x0..x1 {
                if let Some(p) = self.sample(x, y) {
                    pixels[(y - y0) as usize * w + (x - x0) as usize] = p.to_rgba();
                }
            }
        }
        RegionGrid {
            x0,
            y0,
            width: w as u32,
            height: h as u32,
            pixels,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use siv_core::loader::decode_profile_stub;
    use std::sync::Arc;

    fn state() -> TileState {
        TileState::new(0, 7, [4096, 2050], 512, decode_profile_stub())
    }

    #[test]
    fn grid_dimensions_cover_edge_tiles() {
        let s = state();
        assert_eq!((s.cols, s.rows), (8, 5));
        assert_eq!(s.tile_count(), 40);
        let one = TileState::new(0, 1, [512, 512], 512, decode_profile_stub());
        assert_eq!((one.cols, one.rows), (1, 1));
    }

    #[test]
    fn pending_failed_uploaded_bookkeeping() {
        let mut s = state();
        s.pending.insert((1, 2));
        s.pending.insert((2, 2));
        s.mark_succeeded(1, 2);
        assert!(!s.pending.contains(&(1, 2)));
        assert!(s.uploaded.contains(&(1, 2)));
        s.mark_failed(2, 2);
        assert!(!s.pending.contains(&(2, 2)));
        assert!(s.failed.contains(&(2, 2)));
        // Success clears a prior failure (retry succeeded).
        s.failed.insert((3, 1));
        s.mark_uploaded_from_cache(3, 1);
        assert!(!s.failed.contains(&(3, 1)));
        assert!(s.uploaded.contains(&(3, 1)));
    }

    #[test]
    fn view_change_keeps_failed_but_clears_pending_and_visible() {
        let mut s = state();
        s.pending.insert((0, 0));
        s.failed.insert((4, 1));
        s.uploaded.insert((2, 2));
        s.visible = vec![(0, 0), (1, 0)];
        s.clear_for_view_change();
        assert!(s.pending.is_empty());
        assert!(s.visible.is_empty());
        assert!(s.failed.contains(&(4, 1)));
        assert!(s.uploaded.contains(&(2, 2)));
        s.clear_for_new_source();
        assert!(s.failed.is_empty() && s.uploaded.is_empty());
    }

    #[test]
    fn visible_tiles_helper_matches_view_math() {
        let view = ViewState::default();
        let canvas = CanvasMetrics::new(800, 600, 1.0);
        let visible = visible_tiles(&view, canvas, [1024, 1024], 512);
        assert_eq!(visible.len(), 4);
        assert!(visible.contains(&(0, 0)));
        assert!(visible.contains(&(1, 1)));
    }

    #[test]
    fn tile_pixel_source_samples_cached_tiles_and_goes_stale_after_epoch_bump() {
        let _guard = TILE_CACHE_TEST_LOCK.lock();
        const INDEX: usize = 77; // test-only index far away from real images
        PIXEL_CACHE.write().remove_image(INDEX);
        let src = TilePixelSource::new(INDEX, 1024, 768, 512);
        assert_eq!(src.dimensions(), (1024, 768));
        // Nothing cached → every sample is None (out of bounds or missing tile).
        assert_eq!(src.sample(0, 0), None);
        assert_eq!(src.sample(600, 600), None);
        assert_eq!(src.sample(5000, 0), None);

        // Cache tile (0,0): 512x512 filled with [1,2,3,4] except first pixel [9,8,7,6].
        let mut tile00 = vec![0u8; 512 * 512 * 4];
        for px in tile00.chunks_exact_mut(4) {
            px.copy_from_slice(&[1, 2, 3, 4]);
        }
        tile00[0..4].copy_from_slice(&[9, 8, 7, 6]);
        // Cache the clipped edge tile (1,1): 512x256 (image height 768).
        let mut tile11 = vec![0u8; 512 * 256 * 4];
        for px in tile11.chunks_exact_mut(4) {
            px.copy_from_slice(&[20, 30, 40, 50]);
        }
        {
            let mut cache = PIXEL_CACHE.write();
            cache.insert(INDEX, TileCoord { col: 0, row: 0 }, Arc::new(tile00));
            cache.insert(INDEX, TileCoord { col: 1, row: 1 }, Arc::new(tile11));
        }
        assert_eq!(src.sample(0, 0), Some(Pixel::new(9, 8, 7, 6)));
        assert_eq!(src.sample(1, 0), Some(Pixel::new(1, 2, 3, 4)));
        assert_eq!(src.sample(511, 511), Some(Pixel::new(1, 2, 3, 4)));
        assert_eq!(src.sample(512, 512), Some(Pixel::new(20, 30, 40, 50)));
        assert_eq!(src.sample(1023, 767), Some(Pixel::new(20, 30, 40, 50)));
        assert_eq!(src.sample(1024, 767), None);
        // Tile (1,0) is not cached → None even though its neighbour tile is.
        assert_eq!(src.sample(600, 100), None);

        // extract_region: cached pixels copied, missing-tile pixels zero-filled.
        let grid = src.extract_region(510, 510, 514, 514);
        assert_eq!((grid.x0, grid.y0, grid.width, grid.height), (510, 510, 4, 4));
        assert_eq!(grid.pixels[0], [1, 2, 3, 4]); // (510,510) tile (0,0)
        assert_eq!(grid.pixels[1], [1, 2, 3, 4]); // (511,510) tile (0,0)
        assert_eq!(grid.pixels[2], [0, 0, 0, 0]); // (512,510) tile (1,0) missing
        assert_eq!(grid.pixels[3], [0, 0, 0, 0]); // (513,510) tile (1,0) missing
        assert_eq!(grid.pixels[1 * 4], [1, 2, 3, 4]); // (510,511) tile (0,0)
        assert_eq!(grid.pixels[1 * 4 + 2], [0, 0, 0, 0]); // (512,511) still row tile (1,0)
        // Row 512 starts tile row 1: tile (0,1) is missing, tile (1,1) is the clipped edge tile.
        let lower = src.extract_region(510, 512, 514, 514);
        assert_eq!(lower.pixels[0], [0, 0, 0, 0]); // (510,512) tile (0,1) missing
        assert_eq!(lower.pixels[2], [20, 30, 40, 50]); // (512,512) tile (1,1)
        assert_eq!(lower.pixels[3], [20, 30, 40, 50]); // (513,512) tile (1,1)
        assert!(src.extract_region(5, 5, 5, 9).is_empty());

        // Bumping the cache epoch invalidates outstanding sources (list change / refine):
        // a source created under an older epoch returns None even though tiles are cached.
        let stale = TilePixelSource {
            index: INDEX,
            width: 1024,
            height: 768,
            tile_size: 512,
            epoch: tile_cache_epoch().wrapping_sub(1),
        };
        assert_eq!(stale.sample(0, 0), None);
        assert_eq!(stale.sample(512, 512), None);
        PIXEL_CACHE.write().remove_image(INDEX);
    }
}
