// SPDX-License-Identifier: GPL-3.0-only
//! Loader result gating: decide whether an incoming [`LoaderOutput`](siv_core::loader::LoaderOutput)
//! may be installed / uploaded.
//!
//! Ported from upstream `src/app/image_management/result_gate.rs` (functions unchanged apart
//! from module paths; upstream header retained). Window retention lives in
//! [`crate::preload`].

use crate::preload::prefetch_cache_retention;
use siv_core::loader::{
    DecodeProfile, DisplayRequirements, HDR_CAPACITY_MATCH_EPSILON, ImageData, LoadResult,
    PreviewResult, PreviewStage, RenderShape, SourceKey, TileResult, profile_satisfies_display,
    source_key_for_path,
};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateDecision {
    Accept,
    Discard,
    Requeue,
}

/// Context for window-based retention shared with prefetch cache eviction.
pub struct ResultGateContext {
    pub current_index: usize,
    pub image_count: usize,
    pub max_distance: usize,
}

impl ResultGateContext {
    pub fn new(current_index: usize, image_count: usize, max_distance: usize) -> Self {
        Self {
            current_index,
            image_count,
            max_distance,
        }
    }

    pub fn retention_for(&self, idx: usize, is_loading: bool) -> crate::preload::PrefetchCacheRetention {
        prefetch_cache_retention(
            self.current_index,
            self.image_count,
            self.max_distance,
            idx,
            is_loading,
        )
    }
}

pub(crate) fn source_key_matches_index(
    image_files: &[PathBuf],
    index: usize,
    source_key: SourceKey,
) -> bool {
    image_files
        .get(index)
        .is_some_and(|path| source_key_for_path(path) == source_key)
}

/// Install-time hard check: decoded shape vs an explicit required shape (never `Unknown`).
pub fn render_shape_matches_install(image_data: &ImageData, required: RenderShape) -> bool {
    if required == RenderShape::Unknown {
        return false;
    }
    image_data.preferred_render_shape() == required
}

fn render_shape_acceptable_at_install(
    load_result: &LoadResult,
    display: &DisplayRequirements,
) -> bool {
    let Ok(data) = &load_result.result else {
        return true;
    };
    let actual = data.preferred_render_shape();
    if display.render_shape != RenderShape::Unknown
        && !render_shape_matches_install(data, display.render_shape)
    {
        return false;
    }
    if load_result.decode_profile.render_shape != RenderShape::Unknown
        && actual != load_result.decode_profile.render_shape
    {
        return false;
    }
    true
}

/// Upstream `hdr_load_result_capacity_is_stale` (`src/app/image_management/mod.rs`).
/// Always false for this controller (SDR tone-mapped output, decode capacity 1.0), kept so the
/// gate logic stays identical to upstream.
pub(crate) fn hdr_load_result_capacity_is_stale(
    load_result: &LoadResult,
    current_ultra_hdr_decode_capacity: f32,
) -> bool {
    if load_result.raw_osd.is_some() {
        return false;
    }
    load_result.ultra_hdr_capacity_sensitive
        && matches!(
            &load_result.result,
            Ok(ImageData::Hdr { .. } | ImageData::HdrTiled { .. } | ImageData::HdrAnimated(_))
        )
        && (load_result.target_hdr_capacity - current_ultra_hdr_decode_capacity).abs()
            > HDR_CAPACITY_MATCH_EPSILON
}

/// Gate for a full `LoadResult` before GPU upload / cache install.
pub fn gate_load_result(
    ctx: &ResultGateContext,
    load_result: &LoadResult,
    image_files: &[PathBuf],
    display: &DisplayRequirements,
    is_loading: bool,
) -> GateDecision {
    let idx = load_result.index;
    // (3) source_key identity
    if !source_key_matches_index(image_files, idx, load_result.source_key) {
        return GateDecision::Discard;
    }
    // (1) preload window (+ in-flight retention while registered)
    if !ctx.retention_for(idx, is_loading).should_retain() {
        return GateDecision::Discard;
    }
    // (2) decode/display profile
    if !profile_satisfies_display(&load_result.decode_profile, display) {
        return GateDecision::Discard;
    }
    if !render_shape_acceptable_at_install(load_result, display) {
        return GateDecision::Discard;
    }
    // RAW HQ bootstrap without an HDR plane cannot satisfy the current viewer.
    if load_result.decode_profile.raw_high_quality
        && load_result.raw_osd.is_some()
        && !load_result
            .result
            .as_ref()
            .is_ok_and(|d| d.has_plane(siv_core::loader::PixelPlaneKind::Hdr))
    {
        return GateDecision::Discard;
    }
    if hdr_load_result_capacity_is_stale(load_result, display.ultra_hdr_decode_capacity) {
        return GateDecision::Requeue;
    }
    GateDecision::Accept
}

/// Gate for preview / HQ refinement updates.
pub fn gate_preview_result(
    ctx: &ResultGateContext,
    preview: &PreviewResult,
    image_files: &[PathBuf],
    display: &DisplayRequirements,
    is_loading: bool,
    existing_stage: Option<PreviewStage>,
) -> GateDecision {
    let idx = preview.index;
    if !source_key_matches_index(image_files, idx, preview.source_key) {
        return GateDecision::Discard;
    }
    if !profile_satisfies_display(&preview.decode_profile, display) {
        return GateDecision::Discard;
    }
    let incoming = preview.preview_bundle.stage();
    if let Some(existing) = existing_stage
        && !preview_stage_should_upgrade(existing, incoming)
    {
        return GateDecision::Discard;
    }
    // Refined HQ previews are expensive to regenerate for large tiled sources (PSB/EXR).
    if incoming == PreviewStage::Refined {
        return GateDecision::Accept;
    }
    if !ctx.retention_for(idx, is_loading).should_retain() {
        return GateDecision::Discard;
    }
    GateDecision::Accept
}

/// Gate for tile decode completion.
pub fn gate_tile_result(
    ctx: &ResultGateContext,
    tile: &TileResult,
    tm_index: usize,
    tm_profile: &DecodeProfile,
    image_files: &[PathBuf],
    source_key: SourceKey,
    is_loading: bool,
) -> GateDecision {
    if tile.index != tm_index {
        return GateDecision::Discard;
    }
    if !source_key_matches_index(image_files, tile.index, source_key) {
        return GateDecision::Discard;
    }
    // Tile workers emit epoch-only stubs; binding is (index, profile_epoch).
    if tile.decode_profile.profile_epoch != tm_profile.profile_epoch {
        return GateDecision::Discard;
    }
    if !ctx.retention_for(tile.index, is_loading).should_retain() {
        return GateDecision::Discard;
    }
    GateDecision::Accept
}

/// Whether an incoming preview stage should replace an existing preview.
pub fn preview_stage_should_upgrade(existing: PreviewStage, incoming: PreviewStage) -> bool {
    matches!(
        (existing, incoming),
        (_, PreviewStage::Refined) | (PreviewStage::Initial, PreviewStage::Initial)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use siv_core::loader::{
        ImageData, LoadResult, PreviewBundle, PreviewResult, TilePixelKind, TileResult,
        decode_profile_stub, source_key_for_path,
    };

    fn file_list() -> Vec<PathBuf> {
        (0..10).map(|i| PathBuf::from(format!("C:/imgs/{i:02}.png"))).collect()
    }

    fn display() -> DisplayRequirements {
        DisplayRequirements {
            raw_high_quality: false,
            psd_hidden_layer_strategy: Default::default(),
            raw_demosaic_mode: Default::default(),
            output_mode: siv_core::hdr::types::HdrOutputMode::SdrToneMapped,
            ultra_hdr_decode_capacity: 1.0,
            render_shape: RenderShape::Unknown,
            load_intent: siv_core::loader::LoadIntent::Current,
            device_id: None,
        }
    }

    fn load_result(index: usize, files: &[PathBuf]) -> LoadResult {
        let path = files.get(index);
        LoadResult {
            index,
            decode_profile: decode_profile_stub(),
            source_key: path.map(|p| source_key_for_path(p)).unwrap_or(0),
            result: Ok(ImageData::Static(
                siv_core::loader::DecodedImage::new(1, 1, vec![0, 0, 0, 255]),
            )),
            preview_bundle: PreviewBundle::initial(),
            ultra_hdr_capacity_sensitive: false,
            sdr_fallback_is_placeholder: false,
            target_hdr_capacity: 1.0,
            raw_osd: None,
            psd_osd: None,
            uploaded_planes: None,
            device_id: None,
            staged_gpu_plane_upload: false,
        }
    }

    #[test]
    fn accepts_current_and_window_neighbors_discards_outside() {
        let files = file_list();
        let ctx = ResultGateContext::new(0, files.len(), 2);
        let display = display();
        assert_eq!(
            gate_load_result(&ctx, &load_result(0, &files), &files, &display, false),
            GateDecision::Accept
        );
        // distance 2 is inside the window, distance 3 outside when not loading.
        assert_eq!(
            gate_load_result(&ctx, &load_result(2, &files), &files, &display, false),
            GateDecision::Accept
        );
        assert_eq!(
            gate_load_result(&ctx, &load_result(3, &files), &files, &display, false),
            GateDecision::Discard
        );
        // in-flight grace keeps an outside-window result.
        assert_eq!(
            gate_load_result(&ctx, &load_result(3, &files), &files, &display, true),
            GateDecision::Accept
        );
    }

    #[test]
    fn wraps_around_the_list_end() {
        let files = file_list();
        let ctx = ResultGateContext::new(0, files.len(), 2);
        let display = display();
        // index 9 is one step backward from 0.
        assert_eq!(
            gate_load_result(&ctx, &load_result(9, &files), &files, &display, false),
            GateDecision::Accept
        );
        assert_eq!(
            gate_load_result(&ctx, &load_result(8, &files), &files, &display, false),
            GateDecision::Accept
        );
        assert_eq!(
            gate_load_result(&ctx, &load_result(7, &files), &files, &display, false),
            GateDecision::Discard
        );
    }

    #[test]
    fn rejects_stale_source_key_and_profile_mismatch() {
        let files = file_list();
        let ctx = ResultGateContext::new(0, files.len(), 2);
        let display = display();
        let mut result = load_result(0, &files);
        result.source_key = 0xDEAD_BEEF;
        assert_eq!(
            gate_load_result(&ctx, &result, &files, &display, true),
            GateDecision::Discard
        );
        // A profile with a different PSD strategy does not satisfy the display requirements.
        let mut result = load_result(0, &files);
        result.decode_profile.psd_hidden_layer_strategy = Default::default();
        let mut other_display = display.clone();
        other_display.psd_hidden_layer_strategy =
            siv_core::settings::PsdHiddenLayerStrategy::ShowAllLayers;
        assert_eq!(
            gate_load_result(&ctx, &result, &files, &other_display, true),
            GateDecision::Discard
        );
        // ... and an out-of-range index is discarded through the source key check.
        assert_eq!(
            gate_load_result(&ctx, &load_result(42, &files), &files, &display, true),
            GateDecision::Discard
        );
    }

    #[test]
    fn requeues_hdr_result_decoded_for_another_capacity() {
        let files = file_list();
        let ctx = ResultGateContext::new(0, files.len(), 2);
        let display = display();
        let mut result = load_result(0, &files);
        result.ultra_hdr_capacity_sensitive = true;
        result.target_hdr_capacity = 2.0;
        result.result = Ok(ImageData::Hdr {
            hdr: Box::new(siv_core::hdr::types::HdrImageBuffer {
                width: 1,
                height: 1,
                format: siv_core::hdr::types::HdrPixelFormat::Rgba32Float,
                color_space: siv_core::hdr::types::HdrColorSpace::LinearSrgb,
                metadata: Default::default(),
                rgba_f32: std::sync::Arc::new(vec![0.0; 4]),
            }),
            fallback: siv_core::loader::DecodedImage::new(1, 1, vec![0, 0, 0, 255]),
        });
        assert_eq!(
            gate_load_result(&ctx, &result, &files, &display, true),
            GateDecision::Requeue
        );
        // Matching capacity is accepted.
        result.target_hdr_capacity = 1.0;
        assert_eq!(
            gate_load_result(&ctx, &result, &files, &display, true),
            GateDecision::Accept
        );
    }

    #[test]
    fn preview_stage_upgrade_rule_and_refined_retention() {
        assert!(preview_stage_should_upgrade(PreviewStage::Initial, PreviewStage::Refined));
        assert!(preview_stage_should_upgrade(PreviewStage::Initial, PreviewStage::Initial));
        assert!(preview_stage_should_upgrade(PreviewStage::Refined, PreviewStage::Refined));
        assert!(!preview_stage_should_upgrade(PreviewStage::Refined, PreviewStage::Initial));

        let files = file_list();
        let mut display = display();
        display.load_intent = siv_core::loader::LoadIntent::NeighborPrefetch;
        // index 5 is outside the window centred on 0 (distance 5 > 2).
        let ctx = ResultGateContext::new(0, files.len(), 2);
        let key = source_key_for_path(&files[5]);
        let mut preview = PreviewResult {
            index: 5,
            decode_profile: decode_profile_stub(),
            source_key: key,
            preview_bundle: PreviewBundle::refined(),
            error: None,
            cpu_demosaic_ms: None,
            raw_bootstrap_osd: None,
            sdr_texture_tag: None,
        };
        // Refined previews are kept even outside the prefetch window.
        assert_eq!(
            gate_preview_result(&ctx, &preview, &files, &display, false, None),
            GateDecision::Accept
        );
        // Initial previews outside the window are discarded.
        preview.preview_bundle = PreviewBundle::initial();
        assert_eq!(
            gate_preview_result(&ctx, &preview, &files, &display, false, None),
            GateDecision::Discard
        );
        // An Initial preview never downgrades an already refined preview.
        preview.index = 0;
        preview.source_key = source_key_for_path(&files[0]);
        assert_eq!(
            gate_preview_result(&ctx, &preview, &files, &display, false, Some(PreviewStage::Refined)),
            GateDecision::Discard
        );
    }

    #[test]
    fn tile_gate_checks_index_epoch_and_window() {
        let files = file_list();
        let ctx = ResultGateContext::new(3, files.len(), 2);
        let mut profile = decode_profile_stub();
        profile.profile_epoch = 7;
        let key = source_key_for_path(&files[3]);
        let tile = |index: usize, epoch: u64| {
            TileResult::new(index, epoch, 1, 2, TilePixelKind::Sdr, false)
        };
        assert_eq!(
            gate_tile_result(&ctx, &tile(3, 7), 3, &profile, &files, key, true),
            GateDecision::Accept
        );
        // Different tile-manager index.
        assert_eq!(
            gate_tile_result(&ctx, &tile(4, 7), 3, &profile, &files, key, true),
            GateDecision::Discard
        );
        // Stale profile epoch.
        assert_eq!(
            gate_tile_result(&ctx, &tile(3, 6), 3, &profile, &files, key, true),
            GateDecision::Discard
        );
        // Wrong source key.
        assert_eq!(
            gate_tile_result(&ctx, &tile(3, 7), 3, &profile, &files, 0xBAD, true),
            GateDecision::Discard
        );
        // Tile for an out-of-window index not loading.
        profile.profile_epoch = 7;
        assert_eq!(
            gate_tile_result(&ctx, &tile(3, 7), 3, &profile, &files, key, false),
            GateDecision::Accept // current index is always retained
        );
    }
}
