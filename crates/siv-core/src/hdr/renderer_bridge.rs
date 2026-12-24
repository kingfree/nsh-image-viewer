// SPDX-License-Identifier: GPL-3.0-only
//! nsh-image-viewer: egui/wgpu-free bridge for upstream `src/hdr/renderer`.
//!
//! Core modules reference a handful of `crate::hdr::renderer::*` items (output mode,
//! pending-work queues, preview tone-mapping, loader pre-upload). The live wgpu renderer
//! is ported into `siv-render` by the render role; here we keep the pure types and CPU
//! fallbacks so the loader/tiled previews keep working without a GPU device.

use crate::hdr::types::{HdrImageBuffer, HdrToneMapSettings};

/// Framebuffer / shader output mode for the HDR image-plane pipeline.
///
/// Mirrors upstream `hdr/renderer/output_mode.rs` (the wgpu-dependent
/// `for_target_format` / diagnostics helpers stay in siv-render).
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HdrRenderOutputMode {
    /// SDR framebuffer: tone-map HDR float -> display in WGSL (`encode_sdr`).
    SdrToneMapped = 0,
    /// Linear scRGB / EDR (`Rgba16Float`, `Rgba32Float`).
    NativeHdr = 1,
    /// PQ HDR10 (`Rgb10a2Unorm` + compositor ST 2084).
    NativeHdrPq = 2,
    /// Gamma 2.2 electrical for KWin KMS HDR offload (`Rgb10a2Unorm`).
    NativeHdrGamma22 = 3,
}

impl HdrRenderOutputMode {
    pub fn is_native_hdr(self) -> bool {
        matches!(
            self,
            Self::NativeHdr | Self::NativeHdrPq | Self::NativeHdrGamma22
        )
    }

    pub fn as_diagnostic_label(self) -> &'static str {
        match self {
            Self::NativeHdr => "native_hdr",
            Self::NativeHdrPq => "native_hdr_pq",
            Self::NativeHdrGamma22 => "native_hdr_gamma22",
            Self::SdrToneMapped => "sdr_tone_mapped",
        }
    }

    pub fn rgb10a2_uses_pq_shader(self) -> bool {
        matches!(self, Self::NativeHdrPq)
    }
}

/// Placeholder for upstream `ImagePlaneUpload` (wgpu texture handles).
///
/// nsh-image-viewer: GPU path ported to siv-render; core never uploads planes, so
/// `LoadResult::uploaded_planes` is always `None` in the core loader.
pub struct ImagePlaneUpload {
    _private: (),
}

/// Placeholder for upstream `HdrPendingWorkQueues` (GPU upload work queues).
///
/// nsh-image-viewer: GPU path ported to siv-render; the core loader keeps the field for
/// API compatibility but never enqueues GPU work.
#[derive(Default)]
pub struct HdrPendingWorkQueues {
    _private: (),
}

impl HdrPendingWorkQueues {
    pub fn new_shared() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }
}

/// nsh-image-viewer: GPU preview tone-map context switch ported to siv-render.
/// Core always runs the CPU path synchronously.
pub(crate) fn with_preview_tone_map_gpu<R>(f: impl FnOnce() -> R) -> R {
    f()
}

/// nsh-image-viewer: `loader_background_upload_image_plane` is not available without a
/// wgpu device; the loader simply skips background GPU pre-upload in core.
pub(crate) fn loader_background_upload_image_plane_unavailable() -> Result<
    Option<ImagePlaneUpload>,
    String,
> {
    Ok(None)
}

const PREVIEW_STRIP_MAX_SIDE: u32 = 128;

fn preview_tone_settings(buffer: &HdrImageBuffer) -> HdrToneMapSettings {
    let mut tone = HdrToneMapSettings::default();
    if let Some(max) = buffer.metadata.luminance.mastering_max_nits
        && max.is_finite()
        && max > tone.sdr_white_nits
    {
        tone.max_display_nits = max;
    }
    tone
}

/// Route HDR -> SDR bytes for downsampled previews: SIMD strip for small images, then
/// (upstream: GPU compute for large images), then the CPU fallback.
///
/// nsh-image-viewer: GPU path ported to siv-render; core always uses the CPU fallback.
pub(crate) fn hdr_to_sdr_rgba8_for_preview(
    buffer: &HdrImageBuffer,
    exposure_ev: f32,
) -> Result<Vec<u8>, String> {
    let max_side = buffer.width.max(buffer.height);
    let tone = preview_tone_settings(buffer);

    if max_side <= PREVIEW_STRIP_MAX_SIDE {
        return crate::hdr::decode::hdr_to_sdr_rgba8_strip_preview(buffer, exposure_ev, &tone);
    }

    crate::hdr::decode::hdr_to_sdr_rgba8_with_tone_settings(buffer, exposure_ev, &tone)
}
