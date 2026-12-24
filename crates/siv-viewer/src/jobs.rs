// SPDX-License-Identifier: GPL-3.0-only
//! GPU compute job construction for deferred HDR images: RAW Bayer demosaic
//! (`RawGpuSource` → `RawDemosaicJob`) and ISO 21496-1 / Ultra HDR gain-map compose
//! (`IsoGainMapGpuSource` → `GainMapComposeJob`). Pure payload mapping; submission,
//! completion and fallback live in `core.rs`.

use siv_core::hdr::GainMapMetadata;
use siv_core::hdr::types::{HdrImageBuffer, IsoGainMapGpuSource, RawGpuSource};
use siv_render::{GainMapComposeJob, GpuJob, ImageId, RawDemosaicJob};
use std::sync::Arc;

/// Map a LibRaw CFA frame to a `RawDemosaicJob` under `output` (upstream
/// `raw_demosaic_gpu.rs` host preparation: `raw_pixels` are already post `raw2image_ex` +
/// `scale_colors`; `black_level` / `cfa_scale` are carried for uniform parity).
/// Returns `None` for zero/overflowing dimensions or a mismatched CFA buffer.
pub fn build_raw_demosaic_job(output: ImageId, src: &RawGpuSource) -> Option<RawDemosaicJob> {
    let (w, h) = (src.width, src.height);
    if w == 0 || h == 0 {
        return None;
    }
    let expected = (w as usize).checked_mul(h as usize)?;
    if src.raw_pixels.len() != expected {
        return None;
    }
    // nsh-image-viewer: the bridge contract carries `Arc<[u16]>` while LibRaw gives
    // `Arc<Vec<u16>>`; one copy at install time (documented in CONTRACT-viewer.md).
    let raw_pixels: Arc<[u16]> = Arc::from(src.raw_pixels.as_slice());
    Some(
        RawDemosaicJob::new(output, w, h, raw_pixels)
            .with_black_level(src.black_level)
            .with_cfa_scale(src.cfa_scale)
            .with_bayer_pattern(src.bayer_pattern)
            .with_rgb_cam(src.rgb_cam)
            .with_scene_color_scale(src.scene_color_scale),
    )
}

/// Map an ISO 21496-1 deferred gain-map source to a `GainMapComposeJob` under `output`
/// (upstream `jpeg_compose_gpu.rs`: SDR primary + gain map → scene-linear HDR plane).
/// `target_hdr_capacity` comes from the renderer tone map (`max(peak, white) / white`).
/// Returns `None` when the planes are empty / mismatched or the metadata is non-finite.
pub fn build_gain_map_job(
    output: ImageId,
    width: u32,
    height: u32,
    iso: &IsoGainMapGpuSource,
    target_hdr_capacity: f32,
) -> Option<GainMapComposeJob> {
    if width == 0 || height == 0 || iso.gain_width == 0 || iso.gain_height == 0 {
        return None;
    }
    let sdr_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let gain_len = (iso.gain_width as usize)
        .checked_mul(iso.gain_height as usize)?
        .checked_mul(4)?;
    if iso.sdr_rgba.len() != sdr_len || iso.gain_rgba.len() != gain_len {
        return None;
    }
    let m: &GainMapMetadata = &iso.metadata;
    let finite = |v: &[f32; 3]| v.iter().all(|x| x.is_finite());
    if !finite(&m.gain_map_min)
        || !finite(&m.gain_map_max)
        || !finite(&m.gamma)
        || !finite(&m.offset_sdr)
        || !finite(&m.offset_hdr)
        || !m.hdr_capacity_min.is_finite()
        || !m.hdr_capacity_max.is_finite()
        || !target_hdr_capacity.is_finite()
    {
        return None;
    }
    let sdr_pixels: Arc<[u8]> = Arc::from(iso.sdr_rgba.as_slice());
    let gain_pixels: Arc<[u8]> = Arc::from(iso.gain_rgba.as_slice());
    Some(
        GainMapComposeJob::new(
            output,
            width,
            height,
            sdr_pixels,
            iso.gain_width,
            iso.gain_height,
            gain_pixels,
        )
        .with_gain_map_min(m.gain_map_min)
        .with_gain_map_max(m.gain_map_max)
        .with_gamma(m.gamma)
        .with_offset_sdr(m.offset_sdr)
        .with_offset_hdr(m.offset_hdr)
        .with_hdr_capacity(m.hdr_capacity_min, m.hdr_capacity_max)
        .with_target_hdr_capacity(target_hdr_capacity),
    )
}

/// Outcome of inspecting a decoded `HdrImageBuffer` that has no display-ready float plane
/// (`rgba_f32` empty or not yet composed).
#[derive(Debug, Clone)]
pub enum DeferredHdrJob {
    /// `metadata.raw_gpu_source` → RAW Bayer demosaic job.
    RawDemosaic(RawDemosaicJob),
    /// `metadata.gain_map.iso_deferred` → ISO gain-map compose job.
    GainMapCompose(GainMapComposeJob),
    /// Nothing can be composed this round (e.g. Apple HEIC deferred, embedded-SDR-master
    /// marker, or invalid planes): keep showing the SDR fallback.
    Unsupported,
}

impl DeferredHdrJob {
    pub fn into_gpu_job(self) -> Option<GpuJob> {
        match self {
            Self::RawDemosaic(job) => Some(GpuJob::RawDemosaic(job)),
            Self::GainMapCompose(job) => Some(GpuJob::GainMapCompose(job)),
            Self::Unsupported => None,
        }
    }
}

/// Choose the GPU job that produces the float plane for a deferred [`HdrImageBuffer`].
/// RAW takes precedence (a RAW bootstrap never carries a gain map); ISO gain maps with real
/// gain planes map to `GainMapCompose`; everything else is [`DeferredHdrJob::Unsupported`].
pub fn deferred_hdr_job(
    output: ImageId,
    hdr: &HdrImageBuffer,
    target_hdr_capacity: f32,
) -> DeferredHdrJob {
    if let Some(src) = hdr.metadata.raw_gpu_source.as_ref() {
        return match build_raw_demosaic_job(output, src) {
            Some(job) => DeferredHdrJob::RawDemosaic(job),
            None => DeferredHdrJob::Unsupported,
        };
    }
    if let Some(iso) = hdr
        .metadata
        .gain_map
        .as_ref()
        .and_then(|gm| gm.iso_deferred.as_ref())
    {
        // `gain_width == 0` marks "embedded SDR master only" (no forward compose planes).
        if iso.gain_width == 0 || iso.gain_height == 0 || iso.gain_rgba.is_empty() {
            return DeferredHdrJob::Unsupported;
        }
        return match build_gain_map_job(
            output,
            hdr.width,
            hdr.height,
            iso,
            target_hdr_capacity,
        ) {
            Some(job) => DeferredHdrJob::GainMapCompose(job),
            None => DeferredHdrJob::Unsupported,
        };
    }
    DeferredHdrJob::Unsupported
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use siv_core::hdr::types::{
        HdrColorSpace, HdrGainMapMetadata, HdrImageMetadata, HdrPixelFormat, HdrReference,
        HdrTransferFunction,
    };
    use siv_render::GpuJob;

    pub(crate) fn raw_source(w: u32, h: u32) -> RawGpuSource {
        RawGpuSource {
            raw_width: w,
            raw_height: h,
            width: w,
            height: h,
            raw_pixels: Arc::new((0..w * h).map(|i| (i % 4095) as u16).collect()),
            black_level: [0.0; 4],
            cfa_scale: [1.0; 4],
            rgb_cam: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            maximum: 4095.0,
            bayer_pattern: [0, 1, 1, 2],
            scene_color_scale: [1.0, 1.0, 1.0],
            demosaic_method: siv_core::settings::RawDemosaicMethod::Ppg,
            bootstrap_preview: None,
        }
    }

    pub(crate) fn iso_source(w: u32, h: u32, gw: u32, gh: u32) -> IsoGainMapGpuSource {
        IsoGainMapGpuSource {
            sdr_rgba: Arc::new(vec![128u8; (w * h * 4) as usize]),
            gain_rgba: Arc::new(vec![200u8; (gw * gh * 4) as usize]),
            gain_width: gw,
            gain_height: gh,
            metadata: GainMapMetadata {
                gain_map_min: [0.0, 0.0, 0.0],
                gain_map_max: [2.5, 1.5, 1.0],
                gamma: [1.0, 1.0, 1.0],
                offset_sdr: [0.0, 0.0, 0.0],
                offset_hdr: [0.0, 0.0, 0.0],
                hdr_capacity_min: 1.0,
                hdr_capacity_max: 4.0,
                backward_direction: false,
            },
        }
    }

    pub(crate) fn hdr_metadata_with(
        raw: Option<RawGpuSource>,
        iso: Option<IsoGainMapGpuSource>,
    ) -> HdrImageMetadata {
        let mut metadata = HdrImageMetadata {
            transfer_function: HdrTransferFunction::Linear,
            reference: HdrReference::SceneLinear,
            color_profile: siv_core::hdr::types::HdrColorProfile::LinearSrgb,
            luminance: Default::default(),
            gain_map: None,
            raw_gpu_source: raw,
        };
        if let Some(iso) = iso {
            metadata.gain_map = Some(HdrGainMapMetadata {
                source: "JPEG_R",
                target_hdr_capacity: Some(4.0),
                diagnostic: String::new(),
                capped_display_referred: false,
                apple_heic_deferred: None,
                iso_deferred: Some(iso),
            });
        }
        metadata
    }

    pub(crate) fn deferred_buffer(
        w: u32,
        h: u32,
        metadata: HdrImageMetadata,
    ) -> HdrImageBuffer {
        HdrImageBuffer {
            width: w,
            height: h,
            format: HdrPixelFormat::Rgba32Float,
            color_space: HdrColorSpace::LinearSrgb,
            metadata,
            rgba_f32: Arc::new(Vec::new()),
        }
    }

    #[test]
    fn raw_job_maps_cfa_and_colour_parameters() {
        let mut src = raw_source(8, 6);
        src.rgb_cam = [0.5; 12];
        src.black_level = [1.0, 2.0, 3.0, 4.0];
        src.cfa_scale = [2.0, 2.0, 2.0, 2.0];
        src.bayer_pattern = [1, 0, 2, 1];
        src.scene_color_scale = [1.0, 0.9, 0.8];
        let job = build_raw_demosaic_job(7, &src).expect("raw job");
        assert_eq!(job.output, 7);
        assert_eq!((job.width, job.height), (8, 6));
        assert_eq!(job.raw_pixels.len(), 48);
        assert_eq!(job.raw_pixels[3], 3);
        assert_eq!(job.black_level, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(job.cfa_scale, [2.0; 4]);
        assert_eq!(job.bayer_pattern, [1, 0, 2, 1]);
        assert_eq!(job.rgb_cam, [0.5; 12]);
        assert_eq!(job.scene_color_scale, [1.0, 0.9, 0.8]);

        // Mismatched CFA buffer / zero size → None.
        let mut bad = raw_source(8, 6);
        bad.raw_pixels = Arc::new(vec![0; 10]);
        assert!(build_raw_demosaic_job(7, &bad).is_none());
        let mut zero = raw_source(0, 6);
        zero.raw_pixels = Arc::new(Vec::new());
        assert!(build_raw_demosaic_job(7, &zero).is_none());
    }

    #[test]
    fn gain_map_job_copies_metadata_and_planes() {
        let iso = iso_source(4, 2, 2, 1);
        let job = build_gain_map_job(9, 4, 2, &iso, 5.0).expect("gain job");
        assert_eq!(job.output, 9);
        assert_eq!((job.width, job.height), (4, 2));
        assert_eq!(job.sdr_pixels.len(), 4 * 2 * 4);
        assert_eq!((job.gain_width, job.gain_height), (2, 1));
        assert_eq!(job.gain_pixels.len(), 2 * 1 * 4);
        assert_eq!(job.gain_map_min, [0.0; 3]);
        assert_eq!(job.gain_map_max, [2.5, 1.5, 1.0]);
        assert_eq!(job.gamma, [1.0; 3]);
        assert_eq!(job.offset_sdr, [0.0; 3]);
        assert_eq!(job.offset_hdr, [0.0; 3]);
        assert_eq!((job.hdr_capacity_min, job.hdr_capacity_max), (1.0, 4.0));
        assert_eq!(job.target_hdr_capacity, 5.0);
        assert!(job.gain_weight() > 0.0);
        // Mismatched planes → None.
        assert!(build_gain_map_job(9, 4, 2, &iso_source(4, 2, 2, 0), 5.0).is_none());
        let mut bad = iso_source(4, 2, 2, 1);
        bad.gain_rgba = Arc::new(vec![0; 3]);
        assert!(build_gain_map_job(9, 4, 2, &bad, 5.0).is_none());
    }

    #[test]
    fn deferred_selector_prefers_raw_then_gain_map_then_unsupported() {
        let raw = deferred_buffer(8, 6, hdr_metadata_with(Some(raw_source(8, 6)), None));
        assert!(matches!(
            deferred_hdr_job(1, &raw, 4.9),
            DeferredHdrJob::RawDemosaic(job) if job.output == 1 && job.width == 8
        ));

        let gain = deferred_buffer(4, 2, hdr_metadata_with(None, Some(iso_source(4, 2, 2, 1))));
        match deferred_hdr_job(2, &gain, 4.9) {
            DeferredHdrJob::GainMapCompose(job) => {
                assert_eq!(job.output, 2);
                assert_eq!(job.target_hdr_capacity, 4.9);
            }
            other => panic!("expected gain map job, got {other:?}"),
        }
        assert!(matches!(
            deferred_hdr_job(2, &gain, 4.9).into_gpu_job(),
            Some(GpuJob::GainMapCompose(_))
        ));

        // Embedded-SDR-master marker (no gain planes) → unsupported.
        let marker = deferred_buffer(4, 2, hdr_metadata_with(None, Some(iso_source(4, 2, 0, 0))));
        assert!(matches!(
            deferred_hdr_job(3, &marker, 4.9),
            DeferredHdrJob::Unsupported
        ));
        // No HDR compose info at all → unsupported.
        let none = deferred_buffer(4, 2, hdr_metadata_with(None, None));
        assert!(matches!(deferred_hdr_job(4, &none, 4.9), DeferredHdrJob::Unsupported));
    }
}
