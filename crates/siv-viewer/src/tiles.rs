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
use siv_render::ImageId;
use std::collections::HashSet;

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

#[cfg(test)]
mod tests {
    use super::*;
    use siv_core::loader::decode_profile_stub;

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
}
