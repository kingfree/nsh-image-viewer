// SPDX-License-Identifier: GPL-3.0-only
//! Preload window retention and byte budgets (no egui).
//!
//! Ported from upstream `src/app/image_management/prefetch_retention.rs` (retention reasons,
//! circular distance, window neighbours/caps), `src/app/image_management/mod.rs`
//! (`PREFETCH_WINDOW_DISTANCE`, `estimate_preload_decode_bytes`, `decide_preload_for_budget`,
//! `should_request_oversized_preload_candidate`, `should_skip_background_preloads_for_memory`)
//! and `src/app/preload.rs` (`compute_preload_budgets`). The per-frame scheduling loop that
//! uses these helpers lives in `core.rs`.

use std::collections::HashSet;

/// Default neighbour preload radius each way (upstream `PREFETCH_WINDOW_DISTANCE`).
pub const PREFETCH_WINDOW_DISTANCE: usize = siv_core::loader::DEFAULT_PREFETCH_WINDOW_DISTANCE;
/// NAS/SMB: neighbour preload radius each way. SMB bandwidth is shared, so
/// only the immediate next/previous image is prefetched while the current one
/// is on screen (instead of the local ±2 window).
pub const REMOTE_PREFETCH_WINDOW_DISTANCE: usize = 1;
/// NAS/SMB: do not prefetch neighbour files larger than this; pulling a huge
/// RAW/PSD/tiled image in the background would starve the image being viewed.
pub const REMOTE_PRELOAD_MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Upstream `MAX_CONCURRENT_DECODER_LOADS`.
pub const MAX_CONCURRENT_DECODER_LOADS: usize = siv_core::loader::MAX_IMG_LOADER_THREADS;
/// Upstream `CACHE_SIZE`: current + both directions + transition buffer slots.
pub const CACHE_SLOTS: usize = PREFETCH_WINDOW_DISTANCE * 2 + 1 + 2;

const MIN_AVAILABLE_MEMORY_FOR_BACKGROUND_PRELOAD_MB: u64 = 1024;
const MAX_AVAILABLE_MEMORY_FOR_BACKGROUND_PRELOAD_MB: u64 = 4096;
const BACKGROUND_PRELOAD_MEMORY_RESERVE_DIVISOR: u64 = 5;

const LARGE_FILE_TILED_PRELOAD_CANDIDATE_BYTES: u64 = 64 * 1024 * 1024;
const NEAR_BUDGET_PRELOAD_NUMERATOR: u64 = 3;
const NEAR_BUDGET_PRELOAD_DENOMINATOR: u64 = 2;
const PRELOAD_DECODE_SIZE_MULTIPLIER: u64 = 12;

const MIN_FORWARD_BUDGET_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FORWARD_BUDGET_BYTES: u64 = 512 * 1024 * 1024;
const MIN_BACKWARD_BUDGET_BYTES: u64 = 32 * 1024 * 1024;
const MAX_BACKWARD_BUDGET_BYTES: u64 = 256 * 1024 * 1024;

/// Preload byte budgets (derived from system RAM, overridable for tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreloadBudgets {
    pub forward_bytes: u64,
    pub backward_bytes: u64,
    /// Accounted asset-cache budget (current + neighbours + transition buffers).
    pub cache_bytes: u64,
}

impl PreloadBudgets {
    /// Upstream `compute_preload_budgets`: forward = RAM/32 clamped to [64, 512] MiB,
    /// backward = RAM/64 clamped to [32, 256] MiB. Asset cache budget is their sum plus a
    /// 64 MiB headroom for the current image (always retained).
    pub fn from_system() -> Self {
        siv_core::system_memory::refresh_if_stale();
        let total = siv_core::system_memory::total_memory_mb().saturating_mul(1024 * 1024);
        let forward = (total / 32).clamp(MIN_FORWARD_BUDGET_BYTES, MAX_FORWARD_BUDGET_BYTES);
        let backward = (total / 64).clamp(MIN_BACKWARD_BUDGET_BYTES, MAX_BACKWARD_BUDGET_BYTES);
        Self {
            forward_bytes: forward,
            backward_bytes: backward,
            cache_bytes: forward
                .saturating_add(backward)
                .saturating_add(64 * 1024 * 1024),
        }
    }

    pub fn with_cache_bytes(mut self, cache_bytes: u64) -> Self {
        self.cache_bytes = cache_bytes;
        self
    }
}

/// Why a prefetch cache entry is kept during distant eviction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefetchRetainReason {
    CurrentIndex,
    WithinWindow { distance: usize },
    InFlightLoad,
}

/// Why a prefetch cache entry is evicted during distant eviction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefetchEvictReason {
    EmptyList,
    OutsideWindow { distance: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefetchCacheRetention {
    Retain(PrefetchRetainReason),
    Evict(PrefetchEvictReason),
}

impl PrefetchCacheRetention {
    pub fn should_retain(self) -> bool {
        matches!(self, Self::Retain(_))
    }

    pub fn log_label(self) -> &'static str {
        match self {
            Self::Retain(PrefetchRetainReason::CurrentIndex) => "current_index",
            Self::Retain(PrefetchRetainReason::WithinWindow { .. }) => "within_window",
            Self::Retain(PrefetchRetainReason::InFlightLoad) => "in_flight_load",
            Self::Evict(PrefetchEvictReason::EmptyList) => "empty_list",
            Self::Evict(PrefetchEvictReason::OutsideWindow { .. }) => "outside_window",
        }
    }
}

/// Memory guard threshold in MiB: 20% of total RAM clamped to [1024, 4096] MiB.
pub fn background_preload_memory_guard_threshold_mb(total_memory_mb: u64) -> u64 {
    let proportional_reserve = total_memory_mb.saturating_div(BACKGROUND_PRELOAD_MEMORY_RESERVE_DIVISOR);
    proportional_reserve.clamp(
        MIN_AVAILABLE_MEMORY_FOR_BACKGROUND_PRELOAD_MB,
        MAX_AVAILABLE_MEMORY_FOR_BACKGROUND_PRELOAD_MB,
    )
}

/// True when available memory is too low for background (neighbour) preloads.
pub fn should_skip_background_preloads_for_memory(
    available_memory_mb: u64,
    total_memory_mb: u64,
) -> bool {
    available_memory_mb < background_preload_memory_guard_threshold_mb(total_memory_mb)
}

/// Neighbour preload radius after applying the remote/NAS bandwidth policy:
/// remote folders are limited to [`REMOTE_PREFETCH_WINDOW_DISTANCE`].
pub fn remote_adjusted_prefetch_window_distance(window: usize, remote: bool) -> usize {
    if remote {
        window.min(REMOTE_PREFETCH_WINDOW_DISTANCE)
    } else {
        window
    }
}

/// Whether a neighbour preload candidate is skipped by the remote/NAS policy
/// (files above [`REMOTE_PRELOAD_MAX_FILE_BYTES`]).
pub fn should_skip_remote_preload_candidate(file_size: u64, remote: bool) -> bool {
    remote && file_size > REMOTE_PRELOAD_MAX_FILE_BYTES
}

/// Effective neighbour preload radius aligned with scheduling / memory guard.
pub fn effective_prefetch_window_distance(
    available_memory_mb: u64,
    total_memory_mb: u64,
    configured: usize,
) -> usize {
    if should_skip_background_preloads_for_memory(available_memory_mb, total_memory_mb) {
        0
    } else {
        configured
    }
}

/// Circular distance between two indices in a ring of `image_count`.
pub fn prefetch_circular_distance(
    current_index: usize,
    image_count: usize,
    candidate: usize,
) -> usize {
    if image_count == 0 {
        return usize::MAX;
    }
    let dist_forward = (candidate + image_count - current_index) % image_count;
    let dist_backward = (current_index + image_count - candidate) % image_count;
    dist_forward.min(dist_backward)
}

/// Whether `candidate` is within `max_distance` of `current_index` on the ring.
pub fn prefetch_window_contains(
    current_index: usize,
    image_count: usize,
    candidate: usize,
    max_distance: usize,
) -> bool {
    prefetch_circular_distance(current_index, image_count, candidate) <= max_distance
}

/// Neighbour indices within the preload window in one ring direction (excludes current).
pub fn prefetch_window_neighbors_in_direction(
    current_index: usize,
    image_count: usize,
    max_distance: usize,
    forward: bool,
) -> Vec<usize> {
    if image_count <= 1 || max_distance == 0 {
        return Vec::new();
    }
    (1..=max_distance)
        .map(|delta| {
            if forward {
                (current_index + delta) % image_count
            } else {
                (current_index + image_count - delta) % image_count
            }
        })
        .collect()
}

/// Max distinct indices inside the circular preload window (includes current).
pub fn prefetch_window_index_cap(image_count: usize, max_distance: usize) -> usize {
    if image_count == 0 {
        return 0;
    }
    image_count.min(max_distance.saturating_mul(2).saturating_add(1))
}

/// Indices inside the circular preload window (includes current).
pub fn prefetch_window_index_set(
    current_index: usize,
    image_count: usize,
    max_distance: usize,
) -> HashSet<usize> {
    let mut indices = HashSet::new();
    if image_count == 0 {
        return indices;
    }
    indices.insert(current_index);
    if max_distance == 0 {
        return indices;
    }
    for delta in 1..=max_distance {
        indices.insert((current_index + delta) % image_count);
        indices.insert((current_index + image_count - delta) % image_count);
    }
    indices
}

/// Window distance + in-flight registration retention rule (upstream
/// `prefetch_cache_retention`).
pub fn prefetch_cache_retention(
    current_index: usize,
    image_count: usize,
    max_distance: usize,
    idx: usize,
    is_loading: bool,
) -> PrefetchCacheRetention {
    if image_count == 0 {
        return PrefetchCacheRetention::Evict(PrefetchEvictReason::EmptyList);
    }
    if idx == current_index {
        return PrefetchCacheRetention::Retain(PrefetchRetainReason::CurrentIndex);
    }
    let distance = prefetch_circular_distance(current_index, image_count, idx);
    if prefetch_window_contains(current_index, image_count, idx, max_distance) {
        return PrefetchCacheRetention::Retain(PrefetchRetainReason::WithinWindow { distance });
    }
    if is_loading {
        // In-flight grace: keep entries while a load is still registered.
        return PrefetchCacheRetention::Retain(PrefetchRetainReason::InFlightLoad);
    }
    PrefetchCacheRetention::Evict(PrefetchEvictReason::OutsideWindow { distance })
}

/// Conservative decoded-footprint estimate for a preload candidate (12× file size;
/// upstream `estimate_preload_decode_bytes`). Unknown size (0) skips the byte gate.
pub fn estimate_preload_decode_bytes(file_size: u64) -> u64 {
    if file_size > 0 {
        file_size.saturating_mul(PRELOAD_DECODE_SIZE_MULTIPLIER)
    } else {
        0
    }
}

/// Budget decision for one candidate (upstream `PreloadBudgetDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreloadBudgetDecision {
    Request,
    SkipCandidate,
    StopDirection,
}

/// Whether an oversized candidate should still be requested (near budget or huge file that
/// likely becomes a disk-backed tiled source).
pub fn should_request_oversized_preload_candidate(
    file_size: u64,
    candidate_bytes: u64,
    budget: u64,
) -> bool {
    let near_budget_limit = budget
        .saturating_mul(NEAR_BUDGET_PRELOAD_NUMERATOR)
        .saturating_div(NEAR_BUDGET_PRELOAD_DENOMINATOR);
    candidate_bytes > budget
        && (candidate_bytes <= near_budget_limit
            || file_size >= LARGE_FILE_TILED_PRELOAD_CANDIDATE_BYTES)
}

/// Upstream `decide_preload_for_budget`.
pub fn decide_preload_for_budget(
    count: usize,
    new_bytes: u64,
    candidate_bytes: u64,
    budget: u64,
) -> PreloadBudgetDecision {
    if candidate_bytes == 0 || new_bytes.saturating_add(candidate_bytes) <= budget {
        return PreloadBudgetDecision::Request;
    }
    if count == 0 || new_bytes == 0 {
        PreloadBudgetDecision::SkipCandidate
    } else {
        PreloadBudgetDecision::StopDirection
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_index_always_retained() {
        assert_eq!(
            prefetch_cache_retention(5, 10, 2, 5, false),
            PrefetchCacheRetention::Retain(PrefetchRetainReason::CurrentIndex)
        );
    }

    #[test]
    fn within_window_neighbor_retained_without_loading() {
        assert_eq!(
            prefetch_cache_retention(5, 10, 2, 7, false),
            PrefetchCacheRetention::Retain(PrefetchRetainReason::WithinWindow { distance: 2 })
        );
        assert_eq!(
            prefetch_cache_retention(5, 10, 2, 3, false),
            PrefetchCacheRetention::Retain(PrefetchRetainReason::WithinWindow { distance: 2 })
        );
    }

    #[test]
    fn outside_window_evicted_when_not_loading() {
        assert_eq!(
            prefetch_cache_retention(5, 10, 2, 8, false),
            PrefetchCacheRetention::Evict(PrefetchEvictReason::OutsideWindow { distance: 3 })
        );
    }

    #[test]
    fn outside_window_retained_while_in_flight() {
        assert_eq!(
            prefetch_cache_retention(5, 10, 2, 8, true),
            PrefetchCacheRetention::Retain(PrefetchRetainReason::InFlightLoad)
        );
    }

    #[test]
    fn empty_list_evicts_everything() {
        assert_eq!(
            prefetch_cache_retention(0, 0, 2, 0, false),
            PrefetchCacheRetention::Evict(PrefetchEvictReason::EmptyList)
        );
    }

    #[test]
    fn circular_distance_wraps() {
        assert_eq!(prefetch_circular_distance(0, 10, 5), 5);
        assert_eq!(prefetch_circular_distance(9, 10, 0), 1);
        assert_eq!(prefetch_circular_distance(0, 10, 9), 1);
        assert_eq!(prefetch_circular_distance(0, 0, 3), usize::MAX);
    }

    #[test]
    fn neighbors_in_direction_and_window_set() {
        assert_eq!(prefetch_window_neighbors_in_direction(8, 10, 2, true), vec![9, 0]);
        assert_eq!(prefetch_window_neighbors_in_direction(1, 10, 2, false), vec![0, 9]);
        assert!(prefetch_window_neighbors_in_direction(0, 1, 2, true).is_empty());
        assert!(prefetch_window_neighbors_in_direction(0, 10, 0, true).is_empty());

        let set = prefetch_window_index_set(0, 10, 2);
        assert_eq!(set, HashSet::from([0, 1, 2, 8, 9]));
        let small = prefetch_window_index_set(0, 3, 2);
        assert_eq!(small, HashSet::from([0, 1, 2]));
        assert_eq!(prefetch_window_index_cap(10, 2), 5);
        assert_eq!(prefetch_window_index_cap(3, 2), 3);
    }

    #[test]
    fn budget_decision_matches_upstream_rules() {
        use PreloadBudgetDecision::*;
        // Unknown sizes skip the byte gate.
        assert_eq!(decide_preload_for_budget(0, 0, 0, 100), Request);
        // Fits.
        assert_eq!(decide_preload_for_budget(1, 40, 50, 100), Request);
        // First candidate over budget: skip it (do not stop), later smaller ones may fit?
        assert_eq!(decide_preload_for_budget(0, 0, 150, 100), SkipCandidate);
        // Some bytes already used: stop the direction.
        assert_eq!(decide_preload_for_budget(1, 40, 70, 100), StopDirection);
    }

    #[test]
    fn oversized_candidates_probe_near_budget_or_large_files() {
        // 120 MiB estimate vs 100 MiB budget (1.5x) → probe.
        assert!(should_request_oversized_preload_candidate(10, 120, 100));
        // 200 MiB estimate vs 100 MiB budget, small file → skip.
        assert!(!should_request_oversized_preload_candidate(10, 200, 100));
        // Huge file (>= 64 MiB on disk) → probe even when estimate is far over budget.
        assert!(should_request_oversized_preload_candidate(
            64 * 1024 * 1024,
            2_000,
            100
        ));
    }

    #[test]
    fn remote_policy_clamps_preload_window_and_skips_large_neighbours() {
        assert_eq!(remote_adjusted_prefetch_window_distance(2, false), 2);
        assert_eq!(remote_adjusted_prefetch_window_distance(2, true), 1);
        assert_eq!(remote_adjusted_prefetch_window_distance(0, true), 0);
        assert!(!should_skip_remote_preload_candidate(64 * 1024 * 1024, false));
        assert!(!should_skip_remote_preload_candidate(
            REMOTE_PRELOAD_MAX_FILE_BYTES,
            true
        ));
        assert!(should_skip_remote_preload_candidate(
            REMOTE_PRELOAD_MAX_FILE_BYTES + 1,
            true
        ));
    }

    #[test]
    fn memory_guard_shrinks_window_to_current_only() {
        assert_eq!(effective_prefetch_window_distance(500, 16000, 2), 0);
        assert_eq!(effective_prefetch_window_distance(8000, 16000, 2), 2);
        assert!(should_skip_background_preloads_for_memory(500, 16000));
        assert!(!should_skip_background_preloads_for_memory(5000, 16000));
        // Threshold: 20% clamped to [1024, 4096].
        assert_eq!(background_preload_memory_guard_threshold_mb(8000), 1600);
        assert_eq!(background_preload_memory_guard_threshold_mb(16000), 3200);
        assert_eq!(background_preload_memory_guard_threshold_mb(64000), 4096);
        assert_eq!(background_preload_memory_guard_threshold_mb(1000), 1024);
    }

    #[test]
    fn decode_estimate_scales_file_size() {
        assert_eq!(estimate_preload_decode_bytes(0), 0);
        assert_eq!(estimate_preload_decode_bytes(1000), 12_000);
        assert_eq!(
            estimate_preload_decode_bytes(u64::MAX),
            u64::MAX
        );
    }
}
