// SPDX-License-Identifier: GPL-3.0-only
//! nsh-image-viewer: egui/wgpu-free stub for upstream `src/psb_layer_blend_gpu.rs`.
//!
//! The offscreen wgpu compute path for PSD/PSB separable blending is ported to
//! `siv-render` (from upstream `psb_layer_blend_gpu.rs` + WGSL shader source in
//! `psb_blend_gpu_shaders.rs`, which is moved unchanged). Core keeps the pure admission
//! helpers and a `PsdGpuContext` without device handles; `try_blend_layers_gpu` always
//! returns `None` so the compositor takes the CPU path.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Skip GPU when the canvas is small enough that upload/sync dominate.
pub(crate) const GPU_BLEND_MIN_SHORT_SIDE: u32 = 512;
pub(crate) const GPU_BLEND_MIN_PIXELS: u64 = 512 * 512;

pub struct PsdGpuContext {
    pub device_id: u64,
    pub device_id_live: Arc<AtomicU64>,
    pub is_opengl: bool,
}

impl PsdGpuContext {
    pub fn is_device_current(&self) -> bool {
        self.device_id == self.device_id_live.load(Ordering::Acquire)
    }
}

#[allow(dead_code)]
pub(crate) struct DecodedLayerRef<'a> {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub blend: [u8; 4],
    pub clipping: u8,
    pub rgba: &'a [u8],
}

pub(crate) fn gpu_blend_worthwhile(width: u32, height: u32) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let short = width.min(height);
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    short >= GPU_BLEND_MIN_SHORT_SIDE && pixels >= GPU_BLEND_MIN_PIXELS
}

/// nsh-image-viewer: GPU path ported to siv-render — always falls back to CPU blending.
pub(crate) fn try_blend_layers_gpu(
    _ctx: &PsdGpuContext,
    _canvas_w: u32,
    _canvas_h: u32,
    _initial_canvas: &[u8],
    _layers: &[DecodedLayerRef<'_>],
    _cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Option<Vec<u8>> {
    None
}
