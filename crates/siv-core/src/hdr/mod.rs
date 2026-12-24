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
//
// nsh-image-viewer: hdr/mod.rs is adapted for the egui/wgpu-free siv-core crate.
// GPU-bound upstream modules (`capabilities`, `surface`, `vulkan_metadata`, `wsi_probe`,
// `wgsl_color`, `raw_demosaic_gpu`, `jpeg_compose_gpu`, `renderer/`, `monitor/`,
// `linux_diag`) are ported in siv-render / kept in src/; core keeps egui/wgpu-free
// bridges under the same module paths (monitor, renderer, raw_demosaic_gpu).

pub mod avif;
#[cfg(feature = "avif-native")]
pub(crate) mod avif_gain_map_deferred;
// nsh-image-viewer: GPU-bound `capabilities` ported to siv-render.
pub(crate) mod cicp;
pub mod decode;
pub mod exr_tiled;
pub(crate) mod gain_map;
// nsh-image-viewer: viewer needs the ISO gain-map descriptor fields for the GPU compose job.
pub use gain_map::GainMapMetadata;
pub mod heif;
#[cfg(feature = "heif-native")]
pub(crate) mod heif_apple_gain_map;
#[cfg(feature = "heif-native")]
pub(crate) mod heif_apple_gain_map_compose_simd;
#[cfg(feature = "heif-native")]
pub(crate) mod heif_apple_gain_map_gpu;
#[cfg(feature = "jpegxl")]
pub(crate) mod icc_primaries_lcms;
pub(crate) mod iso_gain_map_compose_simd;
pub(crate) mod iso_gain_map_frame_reuse;
pub(crate) mod jpeg_gain_map_gpu;
pub mod jpegxl;
#[cfg(feature = "jpegxl")]
pub(crate) mod jxl_gain_map_deferred;
#[cfg(any(target_os = "linux", test))]
pub(crate) mod linux_admission;
// nsh-image-viewer: `linux_diag` is wgpu-bound (TextureFormat diagnostics); kept in src/.
pub(crate) mod logluv_decode;
// nsh-image-viewer: egui/wgpu-free monitor types only (full monitor/ probe in src/).
#[path = "monitor_bridge.rs"]
pub mod monitor;
pub(crate) mod mpf;
pub(crate) mod openexr_core;
// nsh-image-viewer: CPU reference/calibration helpers extracted from upstream
// `raw_demosaic_gpu.rs`; the wgpu compute pipeline lives in siv-render.
#[path = "raw_demosaic_cpu.rs"]
pub(crate) mod raw_demosaic_gpu;
pub(crate) mod simd_fast_pow;
pub(crate) mod openexr_core_backend {
    pub(crate) use super::openexr_core::*;
}
pub mod platform;
pub mod radiance_tiled;
// nsh-image-viewer: egui/wgpu-free renderer types + CPU fallbacks only; the live
// wgpu renderer is ported to siv-render from upstream src/hdr/renderer/.
#[path = "renderer_bridge.rs"]
pub mod renderer;
pub mod status;
// nsh-image-viewer: GPU-bound `surface` / `vulkan_metadata` / `wsi_probe` / `wgsl_color`
// ported to siv-render.
pub mod tiled;
pub mod types;
pub mod ultra_hdr;
pub(crate) mod ultra_hdr_compose;
pub(crate) mod ultra_hdr_deferred;
// nsh-image-viewer: egui/wgpu-free WSI gates subset; Vulkan probing ported to siv-render.
#[path = "wsi_probe_bridge.rs"]
pub mod wsi_probe;
