// SPDX-License-Identifier: GPL-3.0-only
//! HDR state: tone-map settings (EV / SDR white / max display nits), mapping of
//! `siv_core::hdr::types::HdrImageBuffer` + metadata to `siv_render::HdrImageUpload` and the
//! snapshot [`HdrInfo`].
//!
//! Output is always SDR tone-mapped (NSH's GPU target is 8-bit UNORM), matching upstream's
//! `HdrOutputMode::SdrToneMapped` path: decode loading uses capacity 1.0, exposure comes from
//! `settings.hdr_exposure_ev_sdr`, clamped to [-8, +8] EV in 0.5 EV steps (upstream
//! `src/app/input/wheel.rs::adjust_hdr_exposure_by_ev`). Native HDR swap-chain output, HDR
//! tiles and gain-map GPU compose are out of scope for this round.

use siv_core::hdr::types::{
    HdrColorSpace as CoreColorSpace, HdrImageBuffer, HdrImageMetadata, HdrOutputMode as CoreOutputMode,
    HdrReference as CoreReference, HdrToneMapSettings, HdrTransferFunction as CoreTransfer,
};
use siv_core::settings::Settings;
use siv_render::{
    HdrColorSpace, HdrImageUpload, HdrReference, HdrTransfer, ImageId, ToneMapSettings,
};
use std::sync::Arc;

/// EV step for [`crate::ViewerCommand::ExposureUp`] / [`crate::ViewerCommand::ExposureDown`].
pub const EXPOSURE_STEP_EV: f32 = 0.5;
/// Exposure clamp (upstream `-8.0..=8.0`).
pub const EXPOSURE_MIN_EV: f32 = -8.0;
pub const EXPOSURE_MAX_EV: f32 = 8.0;

/// Output mode of the canvas. Only SDR tone-mapped output is implemented (native HDR
/// swap-chain output is a later milestone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HdrOutputMode {
    /// HDR planes are tone-mapped to the 8-bit sRGB target.
    SdrToneMapped,
}

impl HdrOutputMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SdrToneMapped => "sdr_tone_mapped",
        }
    }
}

/// HDR tone-map settings held by the controller (exposure in EV for the SDR target).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToneMapState {
    pub exposure_ev: f32,
    pub sdr_white_nits: f32,
    pub max_display_nits: f32,
}

impl ToneMapState {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            exposure_ev: settings.hdr_exposure_ev_sdr.clamp(EXPOSURE_MIN_EV, EXPOSURE_MAX_EV),
            sdr_white_nits: if settings.hdr_sdr_white_nits.is_finite() && settings.hdr_sdr_white_nits > 0.0 {
                settings.hdr_sdr_white_nits
            } else {
                siv_core::hdr::types::DEFAULT_SDR_WHITE_NITS
            },
            max_display_nits: if settings.hdr_max_display_nits.is_finite() && settings.hdr_max_display_nits > 0.0 {
                settings.hdr_max_display_nits
            } else {
                siv_core::hdr::types::DEFAULT_MAX_DISPLAY_NITS
            },
        }
    }

    /// Accumulate `delta_ev` (clamped). Non-finite deltas are ignored. Returns whether the
    /// exposure changed.
    pub fn adjust_exposure(&mut self, delta_ev: f32) -> bool {
        if !delta_ev.is_finite() {
            return false;
        }
        let next = (self.exposure_ev + delta_ev).clamp(EXPOSURE_MIN_EV, EXPOSURE_MAX_EV);
        if (next - self.exposure_ev).abs() <= f32::EPSILON {
            return false;
        }
        self.exposure_ev = next;
        true
    }

    /// Settings for `RenderCmd::SetToneMap`.
    pub fn to_render(self) -> ToneMapSettings {
        ToneMapSettings {
            exposure_ev: self.exposure_ev,
            sdr_white_nits: self.sdr_white_nits,
            max_display_nits: self.max_display_nits,
        }
    }

    /// Settings for `ImageLoader::set_hdr_tone_map_settings` (CPU SDR fallbacks).
    pub fn to_core(self) -> HdrToneMapSettings {
        HdrToneMapSettings {
            exposure_ev: self.exposure_ev,
            sdr_white_nits: self.sdr_white_nits,
            max_display_nits: self.max_display_nits,
        }
    }
}

/// Summary of an HDR image's metadata / plane state for the snapshot and asset cache.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HdrSummary {
    /// An RGBA32F plane is (or will be) uploaded to the renderer for this asset.
    pub plane_active: bool,
    /// The decode produced HDR data the viewer cannot show yet (deferred gain map / RAW GPU
    /// compose, HDR tiles) so the SDR fallback is displayed instead.
    pub deferred: bool,
    /// A GPU compose job (`GpuJob::RawDemosaic` / `GainMapCompose`) is queued/uploading; the
    /// SDR fallback is shown until `job_done` registers the HDR plane.
    pub compose_pending: bool,
    /// Content peak luminance in nits (max-CLL, else mastering peak), when known.
    pub peak_nits: Option<f32>,
    pub transfer: Option<&'static str>,
    pub color_space: Option<&'static str>,
}

impl HdrSummary {
    pub fn none() -> Self {
        Self {
            plane_active: false,
            deferred: false,
            compose_pending: false,
            peak_nits: None,
            transfer: None,
            color_space: None,
        }
    }
}

/// A ready-to-upload linear HDR float plane built from an [`HdrImageBuffer`].
#[derive(Debug, Clone)]
pub struct HdrPlane {
    pub width: u32,
    pub height: u32,
    /// RGBA32F linear pixels (shared with the upload command; no copy on resend).
    pub pixels: Arc<[f32]>,
    pub color_space: HdrColorSpace,
    pub transfer: HdrTransfer,
    pub reference: HdrReference,
    pub sdr_grade_clamp: bool,
    pub summary: HdrSummary,
}

impl HdrPlane {
    /// Build the renderer upload for `id`.
    pub fn upload(&self, id: ImageId) -> HdrImageUpload {
        HdrImageUpload::new(id, self.width, self.height, Arc::clone(&self.pixels))
            .with_color_space(self.color_space)
            .with_transfer(self.transfer)
            .with_reference(self.reference)
            .with_sdr_grade_clamp(self.sdr_grade_clamp)
    }
}

fn map_color_space(space: CoreColorSpace) -> HdrColorSpace {
    match space {
        CoreColorSpace::LinearSrgb => HdrColorSpace::LinearSrgb,
        CoreColorSpace::LinearScRgb => HdrColorSpace::LinearScRgb,
        CoreColorSpace::Rec2020Linear => HdrColorSpace::Rec2020Linear,
        CoreColorSpace::Aces2065_1 => HdrColorSpace::Aces2065_1,
        CoreColorSpace::Xyz => HdrColorSpace::Xyz,
        CoreColorSpace::Unknown => HdrColorSpace::Unknown,
        CoreColorSpace::DisplayP3Linear => HdrColorSpace::DisplayP3Linear,
    }
}

fn map_transfer(transfer: CoreTransfer) -> HdrTransfer {
    match transfer {
        CoreTransfer::Linear => HdrTransfer::Linear,
        CoreTransfer::Srgb => HdrTransfer::Srgb,
        CoreTransfer::Pq => HdrTransfer::Pq,
        CoreTransfer::Hlg => HdrTransfer::Hlg,
        CoreTransfer::Gamma => HdrTransfer::Gamma,
        CoreTransfer::Unknown => HdrTransfer::Unknown,
        CoreTransfer::Bt709 => HdrTransfer::Bt709,
    }
}

fn map_reference(reference: CoreReference) -> HdrReference {
    match reference {
        CoreReference::SceneLinear => HdrReference::SceneLinear,
        CoreReference::DisplayReferred => HdrReference::DisplayReferred,
        CoreReference::SdrGainMapBase => HdrReference::SdrGainMapBase,
        CoreReference::Unknown => HdrReference::Unknown,
    }
}

/// Transfer label for the OSD (upstream `HdrImageMetadata::transfer_short_label`).
pub fn transfer_label(transfer: CoreTransfer) -> &'static str {
    match transfer {
        CoreTransfer::Linear => "Linear",
        CoreTransfer::Srgb => "sRGB",
        CoreTransfer::Pq => "PQ",
        CoreTransfer::Hlg => "HLG",
        CoreTransfer::Gamma => "Gamma",
        CoreTransfer::Unknown => "Unknown",
        CoreTransfer::Bt709 => "BT709",
    }
}

/// Colour-space label for the OSD.
pub fn color_space_label(space: CoreColorSpace) -> &'static str {
    match space {
        CoreColorSpace::LinearSrgb => "Linear sRGB",
        CoreColorSpace::LinearScRgb => "Linear scRGB",
        CoreColorSpace::Rec2020Linear => "Rec.2020",
        CoreColorSpace::Aces2065_1 => "ACES2065-1",
        CoreColorSpace::Xyz => "XYZ",
        CoreColorSpace::Unknown => "Unknown",
        CoreColorSpace::DisplayP3Linear => "Display P3",
    }
}

/// Upstream `HdrImageMetadata::is_sdr_grade_for_display` (pub(crate) in siv-core, so the
/// rule is mirrored here): mastering peak in (0, 255] nits on non-PQ/HLG content clamps RGB
/// to [0, 1] before the transfer decode so EV=0 matches the 8-bit SDR fallback.
pub fn is_sdr_grade_for_display(metadata: &HdrImageMetadata) -> bool {
    let peak = metadata.luminance.mastering_max_nits.unwrap_or(0.0);
    peak.is_finite()
        && peak > 0.0
        && peak <= 255.0
        && !matches!(
            metadata.transfer_function,
            CoreTransfer::Pq | CoreTransfer::Hlg
        )
}

fn peak_nits(metadata: &HdrImageMetadata) -> Option<f32> {
    metadata
        .luminance
        .max_cll_nits
        .or(metadata.luminance.mastering_max_nits)
        .or(metadata.luminance.max_fall_nits)
        .filter(|v| v.is_finite() && *v > 0.0)
}

/// Metadata summary for an HDR image (for the snapshot).
pub fn hdr_summary_from_metadata(metadata: &HdrImageMetadata, deferred: bool) -> HdrSummary {
    let space = metadata.color_space_hint();
    HdrSummary {
        plane_active: false,
        deferred,
        compose_pending: false,
        peak_nits: peak_nits(metadata),
        transfer: Some(transfer_label(metadata.transfer_function)),
        color_space: Some(color_space_label(space)),
    }
}

/// Map a decoded `HdrImageBuffer` to a renderer upload payload. Returns `None` when the float
/// plane is not display-ready (empty / mismatched `rgba_f32`, e.g. deferred ISO gain-map or
/// RAW GPU demosaic sources) — the caller then shows the SDR fallback and marks HDR deferred.
pub fn build_hdr_plane(hdr: &HdrImageBuffer) -> Option<HdrPlane> {
    let (w, h) = (hdr.width, hdr.height);
    if w == 0 || h == 0 {
        return None;
    }
    let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if hdr.rgba_f32.len() != expected {
        return None;
    }
    let space = hdr.metadata.color_space_hint();
    let transfer = hdr.metadata.transfer_function;
    let reference = hdr.metadata.reference;
    let summary = HdrSummary {
        plane_active: true,
        deferred: false,
        compose_pending: false,
        peak_nits: peak_nits(&hdr.metadata),
        transfer: Some(transfer_label(transfer)),
        color_space: Some(color_space_label(space)),
    };
    Some(HdrPlane {
        width: w,
        height: h,
        pixels: Arc::from(hdr.rgba_f32.as_slice()),
        color_space: map_color_space(space),
        transfer: map_transfer(transfer),
        reference: map_reference(reference),
        sdr_grade_clamp: is_sdr_grade_for_display(&hdr.metadata),
        summary,
    })
}

/// Snapshot HDR info for the current image + global tone-map state.
#[derive(Debug, Clone, PartialEq)]
pub struct HdrInfo {
    /// Always [`HdrOutputMode::SdrToneMapped`] this round (native HDR is not implemented).
    pub output_mode: HdrOutputMode,
    /// The current image has an HDR float plane uploaded/tone-mapped by the renderer.
    pub active: bool,
    /// The current image carries HDR data that is not shown (deferred compose / HDR tiles);
    /// its SDR fallback is displayed.
    pub deferred: bool,
    /// A GPU compose job for the current image is queued/uploading (RAW demosaic or ISO
    /// gain-map compose); `active` turns true when `job_done` arrives.
    pub compose_pending: bool,
    /// `job_failed` reason of the current image's GPU compose job, if it failed.
    pub compose_error: Option<String>,
    pub exposure_ev: f32,
    pub sdr_white_nits: f32,
    pub max_display_nits: f32,
    /// Content peak luminance in nits, when metadata provides it.
    pub peak_nits: Option<f32>,
    pub transfer: Option<&'static str>,
    pub color_space: Option<&'static str>,
}

impl HdrInfo {
    pub fn for_tone_map(tone: ToneMapState) -> Self {
        Self {
            output_mode: HdrOutputMode::SdrToneMapped,
            active: false,
            deferred: false,
            compose_pending: false,
            compose_error: None,
            exposure_ev: tone.exposure_ev,
            sdr_white_nits: tone.sdr_white_nits,
            max_display_nits: tone.max_display_nits,
            peak_nits: None,
            transfer: None,
            color_space: None,
        }
    }

    pub fn with_summary(mut self, summary: Option<HdrSummary>) -> Self {
        let Some(summary) = summary else {
            return self;
        };
        self.active = summary.plane_active;
        self.deferred = summary.deferred;
        self.compose_pending = summary.compose_pending;
        self.peak_nits = summary.peak_nits;
        self.transfer = summary.transfer;
        self.color_space = summary.color_space;
        self
    }

    /// Attach the GPU compose job failure reason (if any).
    pub fn with_job_error(mut self, error: Option<String>) -> Self {
        self.compose_error = error;
        self
    }
}

/// Map upstream settings output mode to core's storage enum (for `DisplayRequirements`).
pub(crate) fn core_output_mode() -> CoreOutputMode {
    CoreOutputMode::SdrToneMapped
}

#[cfg(test)]
mod tests {
    use super::*;
    use siv_core::hdr::types::{
        HdrImageMetadata, HdrLuminanceMetadata, HdrPixelFormat,
    };

    fn buffer(w: u32, h: u32, metadata: HdrImageMetadata) -> HdrImageBuffer {
        HdrImageBuffer {
            width: w,
            height: h,
            format: HdrPixelFormat::Rgba32Float,
            color_space: metadata.color_space_hint(),
            metadata,
            rgba_f32: Arc::new(vec![0.25; (w * h * 4) as usize]),
        }
    }

    #[test]
    fn maps_hdr_buffer_to_upload_payload() {
        let metadata = HdrImageMetadata {
            transfer_function: CoreTransfer::Pq,
            reference: CoreReference::DisplayReferred,
            luminance: HdrLuminanceMetadata {
                max_cll_nits: Some(1200.0),
                mastering_max_nits: Some(1000.0),
                ..Default::default()
            },
            ..HdrImageMetadata::from_color_space(CoreColorSpace::Rec2020Linear)
        };
        let plane = build_hdr_plane(&buffer(4, 2, metadata)).expect("plane");
        assert_eq!((plane.width, plane.height), (4, 2));
        assert_eq!(plane.pixels.len(), 32);
        assert_eq!(plane.color_space, HdrColorSpace::Rec2020Linear);
        assert_eq!(plane.transfer, HdrTransfer::Pq);
        assert_eq!(plane.reference, HdrReference::DisplayReferred);
        assert!(!plane.sdr_grade_clamp, "PQ content is never clamped");
        assert_eq!(plane.summary.peak_nits, Some(1200.0));
        assert_eq!(plane.summary.transfer, Some("PQ"));
        assert!(plane.summary.plane_active);
        let upload = plane.upload(42);
        assert_eq!(upload.id, 42);
        assert_eq!(upload.width, 4);
        assert_eq!(upload.height, 2);
        assert_eq!(upload.transfer, HdrTransfer::Pq);
        assert_eq!(upload.color_space, HdrColorSpace::Rec2020Linear);
        assert_eq!(upload.reference, HdrReference::DisplayReferred);
    }

    #[test]
    fn sdr_grade_clamp_follows_mastering_peak_and_transfer() {
        let sdr_metadata = HdrImageMetadata {
            transfer_function: CoreTransfer::Srgb,
            reference: CoreReference::DisplayReferred,
            luminance: HdrLuminanceMetadata {
                mastering_max_nits: Some(255.0),
                ..Default::default()
            },
            ..HdrImageMetadata::from_color_space(CoreColorSpace::LinearSrgb)
        };
        assert!(build_hdr_plane(&buffer(2, 2, sdr_metadata.clone()))
            .unwrap()
            .sdr_grade_clamp);
        let bright = HdrImageMetadata {
            luminance: HdrLuminanceMetadata {
                mastering_max_nits: Some(1000.0),
                ..sdr_metadata.luminance
            },
            ..sdr_metadata
        };
        assert!(!build_hdr_plane(&buffer(2, 2, bright)).unwrap().sdr_grade_clamp);
    }

    #[test]
    fn empty_or_mismatched_float_plane_is_deferred() {
        let mut hdr = buffer(2, 2, HdrImageMetadata::default());
        hdr.rgba_f32 = Arc::new(Vec::new());
        assert!(build_hdr_plane(&hdr).is_none());
        let mut hdr = buffer(2, 2, HdrImageMetadata::default());
        hdr.rgba_f32 = Arc::new(vec![0.0; 7]);
        assert!(build_hdr_plane(&hdr).is_none());
        assert!(build_hdr_plane(&buffer(0, 2, HdrImageMetadata::default())).is_none());
    }

    #[test]
    fn exposure_steps_half_ev_and_clamps() {
        let mut settings = Settings::default();
        settings.hdr_exposure_ev_sdr = 0.25;
        settings.hdr_sdr_white_nits = 203.0;
        settings.hdr_max_display_nits = 1000.0;
        let mut tone = ToneMapState::from_settings(&settings);
        assert_eq!(tone.exposure_ev, 0.25);
        assert!(tone.adjust_exposure(EXPOSURE_STEP_EV));
        assert_eq!(tone.exposure_ev, 0.75);
        assert!(tone.adjust_exposure(-EXPOSURE_STEP_EV));
        assert_eq!(tone.exposure_ev, 0.25);
        for _ in 0..40 {
            tone.adjust_exposure(EXPOSURE_STEP_EV);
        }
        assert_eq!(tone.exposure_ev, EXPOSURE_MAX_EV);
        assert!(!tone.adjust_exposure(0.5));
        for _ in 0..80 {
            tone.adjust_exposure(-EXPOSURE_STEP_EV);
        }
        assert_eq!(tone.exposure_ev, EXPOSURE_MIN_EV);
        assert!(!tone.adjust_exposure(f32::NAN));
        let render = tone.to_render();
        assert_eq!(render.exposure_ev, -8.0);
        assert_eq!(render.sdr_white_nits, 203.0);
        assert_eq!(render.max_display_nits, 1000.0);
        let core = tone.to_core();
        assert_eq!(core.exposure_ev, render.exposure_ev);
        assert_eq!(core.sdr_white_nits, render.sdr_white_nits);
        assert_eq!(core.max_display_nits, render.max_display_nits);
    }
}
