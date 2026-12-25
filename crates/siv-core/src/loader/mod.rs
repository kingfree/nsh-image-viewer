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

//! Image loading (`ImageLoader`), decode pipeline ([`decode`]), helper modules, and GPU texture cache.

mod decode;

/// Fast JPEG thumbnail for UI lists: DCT-scaled decode via libjpeg-turbo
/// (`decode_to_rgba_with_max_side`) from an mmap (which on remote/NAS paths
/// comes through the sequential cache preload), with EXIF orientation applied.
/// Returns straight RGBA8 pixels sized by the DCT scale factor for `max_side`.
pub fn fast_jpeg_thumbnail_rgba(path: &std::path::Path, max_side: u32) -> Result<DecodedImage, String> {
    let (mmap, _) = crate::mmap_util::map_file(path)?;
    match decode::try_decode_jpeg_strip_dct(&mmap, max_side) {
        Some(Ok((decoded, _logical))) => Ok(decoded),
        Some(Err(err)) => Err(err),
        None => Err("jpeg thumbnail decode returned no result".into()),
    }
}

/// Remote/NAS JPEG thumbnail: read only a 512 KiB prefix first and use the
/// embedded EXIF thumbnail when present (typical camera JPEGs: ~10 KB read
/// instead of the whole multi-MB file). Falls back to the DCT-scaled full
/// decode when there is no usable EXIF thumbnail.
pub fn fast_remote_jpeg_thumbnail_rgba(
    path: &std::path::Path,
    max_side: u32,
) -> Result<DecodedImage, String> {
    if let Ok(prefix) = crate::mmap_util::read_prefix(path, 512 * 1024) {
        if let Some(mut thumb) = metadata::extract_exif_thumbnail_from_bytes(&prefix, path) {
            let orientation = crate::metadata_utils::get_exif_orientation_from_bytes(&prefix, Some(path));
            if orientation > 1 {
                let pixels = thumb.rgba().to_vec();
                let (width, height, pixels) = crate::libtiff_loader::apply_orientation_buffer(
                    pixels,
                    thumb.width,
                    thumb.height,
                    orientation,
                );
                thumb = DecodedImage::new(width, height, pixels);
            }
            return Ok(fit_thumbnail_to_box(thumb, max_side));
        }
    }
    fast_jpeg_thumbnail_rgba(path, max_side)
}

fn fit_thumbnail_to_box(image: DecodedImage, max_side: u32) -> DecodedImage {
    let longest = image.width.max(image.height);
    if longest == 0 || longest <= max_side {
        return image;
    }
    let Some(rgba) = image::RgbaImage::from_raw(image.width, image.height, image.rgba().to_vec()) else {
        return image;
    };
    let scale = f64::from(max_side) / f64::from(longest);
    let width = ((f64::from(image.width) * scale).round() as u32).max(1);
    let height = ((f64::from(image.height) * scale).round() as u32).max(1);
    let resized = image::imageops::resize(&rgba, width, height, image::imageops::FilterType::Triangle);
    DecodedImage::new(width, height, resized.into_raw())
}
mod decode_cancel;
mod decode_profile;
pub(crate) mod embedded_sdr_fallback;
mod hdr_fallback;
mod jpeg_tiled;
mod metadata;
mod orchestrator;
mod orientation;
mod preview_aspect;
mod preview_caps;
mod psd_osd;
mod raw_osd;
// nsh-image-viewer: `texture_cache` (egui TextureHandle cache) stays in src/loader/
// and is ported by the render/app roles; core has no egui textures.
mod tiled_sources;
mod types;

#[allow(unused_imports)]
// Re-export-only surface for `crate::loader::*`; rustc may lint unused items here.
pub use decode_cancel::{
    DECODE_CANCELLED, DecodeCancelFlag, DecodeError, PSD_HDR_NOT_WANTED,
    STRICT_LAYER_COMPOSITE_BLANK, check_decode_cancel, check_decode_cancel_str,
};
#[allow(unused_imports)]
pub use decode_profile::{
    DEFAULT_PREFETCH_WINDOW_DISTANCE, DecodeProfile, DisplayRequirements,
    HDR_CAPACITY_MATCH_EPSILON, InFlightLoad, LoadIntent, MAX_CURRENT_IMAGE_OS_THREADS,
    MAX_IMG_LOADER_THREADS, ProfileSpawnRelation, decode_profile_stub, decode_profile_with_epoch,
    in_flight_profile_supersedes_hq_refinement, in_flight_profile_supersedes_load_result,
    output_mode_is_hdr, profile_satisfies_display, profile_spawn_relation,
};
pub use orchestrator::ImageLoader;
pub(crate) use orchestrator::should_prefetch_raw_gpu_open;
#[allow(unused_imports)]
// Re-export-only surface for `crate::loader::*`; rustc may lint unused items here.
pub use preview_aspect::preview_aspect_matches_logical;
pub(crate) use preview_caps::DIRECTORY_TREE_STRIP_POOL;
pub(crate) use preview_caps::REFINEMENT_POOL;
#[allow(unused_imports)]
// `MONITOR_PREVIEW_CAP` is part of the public loader re-export surface.
pub use preview_caps::{
    GPU_DEMOSAIC_SUPPORTED, MONITOR_PREVIEW_CAP, PREVIEW_LIMIT, hq_preview_max_side,
    refresh_hq_preview_monitor_cap_from_physical_pixels,
};
#[allow(unused_imports)]
pub use psd_osd::{PsdDecodeStage, PsdOsdInfo, PsdStageDetail};
pub(crate) use raw_osd::elapsed_ms_u32;
pub use raw_osd::{RawDemosaicBackend, RawLoadOutput, RawOsdInfo, RawRenderPixels};
// nsh-image-viewer: `pub use texture_cache::{TextureCache, TextureCacheInsert};` removed
// with the egui-bound texture cache (ported in siv-render).
pub use types::*;

pub(crate) use decode::downsample_decoded_for_strip;
pub(crate) use decode::{
    DirectoryTreeThumbDecodeOptions, DirectoryTreeThumbSlowPrimarySkipReason,
    STRIP_DEFER_SLOW_EMBEDDED_SDR, STRIP_DEFER_SLOW_STATIC_FULL_DECODE,
    generate_directory_tree_thumb_decode_from_path,
    strip_path_provides_reusable_static_full_decode,
};
pub(crate) use hdr_fallback::{
    cheap_hdr_sdr_placeholder_rgba8, directory_tree_strip_from_hdr_or_fallback,
    directory_tree_strip_logical_for_preview, hdr_directory_tree_strip_cache_sync_viable,
    hdr_directory_tree_strip_sdr_at_max_side, hdr_display_requests_sdr_preview,
    hdr_gain_map_sdr_display_mode_affects_image, hdr_has_embedded_sdr_master_display,
    hdr_has_iso_deferred_gain_map, hdr_raw_gpu_bootstrap_fallback_decoded,
    hdr_raw_gpu_demosaic_pending, hdr_sdr_fallback_is_placeholder_for_load,
    hdr_sdr_fallback_rgba8_or_placeholder, hdr_supports_embedded_sdr_master_display,
    hdr_tone_map_plane_available_in_cache, hdr_tone_map_settings_for_directory_tree_strip,
    index_hdr_gain_map_sdr_display_mode_affects, prefer_embedded_iso_gain_map_sdr_on_sdr_output,
    raw_gpu_source_has_bootstrap_preview, should_use_embedded_sdr_master_load,
    static_hdr_background_plane_upload_eligible,
};
pub(crate) use metadata::{
    extract_exif_thumbnail, extract_exif_thumbnail_from_bytes, extract_exif_thumbnail_from_mmap,
    extract_exif_thumbnail_from_mmap_probed, extract_exif_thumbnail_probed,
};
pub(crate) use orientation::{
    apply_exif_orientation_to_hdr_pair, apply_exif_orientation_to_image_data,
    hdr_gain_map_decode_capacity,
};

pub(crate) fn tiff_may_be_camera_raw(path: &std::path::Path) -> bool {
    decode::tiff_may_be_camera_raw(path)
}

pub(crate) fn tiff_may_be_camera_raw_bytes(bytes: &[u8]) -> bool {
    decode::tiff_may_be_camera_raw_bytes(bytes)
}

pub(crate) fn tiff_ifd0_suggests_libraw_raw(bytes: &[u8]) -> bool {
    decode::tiff_ifd0_suggests_libraw_raw(bytes)
}

pub(crate) use decode::is_maybe_animated;
