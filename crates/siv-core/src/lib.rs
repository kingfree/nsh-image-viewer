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

//! siv-core: the egui/wgpu-free Rust core extracted from SimpleImageViewer.
//!
//! nsh-image-viewer: module list mirrors upstream `src/main.rs` (plus upstream
//! `src/lib.rs`) with the egui/wgpu-bound modules left in `src/` and ported into
//! `crates/siv-render` / `app`. Module paths are kept identical to upstream
//! (`crate::loader`, `crate::hdr`, `crate::psb_*`, ...) so upstream merges stay simple.

#![recursion_limit = "256"]

// nsh-image-viewer: allow moved modules/tests to keep using upstream's
// `simple_image_viewer::simd_*` crate paths from inside this library crate.
extern crate self as simple_image_viewer;

// nsh-image-viewer: upstream `rust_i18n::i18n!("locales")`; relative to crates/siv-core.
rust_i18n::i18n!("../../locales");

#[macro_use]
pub mod preload_debug;
pub mod allocator_tuning;
pub mod audio;
pub mod constants;
pub mod context_menu;
pub mod directory_tree_places;
pub mod formats;
pub mod hdr;
// nsh-image-viewer: own logical Key/Modifiers types (replaces egui types in hotkeys).
pub mod hotkeys;
pub mod libtiff_loader;
pub mod loader;
pub mod lru_order;
#[cfg(target_os = "macos")]
pub mod macos_image_io;
pub mod metadata_utils;
pub mod mmap_util;
pub mod dir_cache;
pub mod natural_sort;
pub mod path_location;
pub mod pixel_inspector;
pub mod print;
// nsh-image-viewer: `psb_blend_gpu_shaders.rs` (WGSL constants + admission helpers) is
// wgpu-free and moved unchanged; `psb_layer_blend_gpu` is an egui/wgpu-free stub mapped
// from `psb_layer_blend_gpu_stub.rs` (real compute path ported to siv-render).
pub mod psb_blend_gpu_shaders;
pub mod psb_blend_nonseparable;
pub mod psb_blend_nonseparable_full;
pub mod psb_blend_separable;
pub mod psb_cmyk_cms;
pub mod psb_cmyk_simd;
pub mod psb_color_convert;
pub mod psb_descriptor;
pub mod psb_downconvert_simd;
pub mod psb_hdr_blend;
pub mod psb_hdr_composite;
pub mod psb_hdr_flat;
pub mod psb_hdr_interleave_simd;
pub mod psb_hdr_main;
pub mod psb_hdr_routing_tests;
pub mod psb_hdr_tile_composite;
pub mod psb_hdr_tiled_flat;
pub mod psb_hdr_tiled_layers;
pub mod psb_icc_hdr;
#[path = "psb_layer_blend_gpu_stub.rs"]
pub mod psb_layer_blend_gpu;
pub mod psb_layer_blend_simd;
pub mod psb_layer_clip;
pub mod psb_layer_composite;
pub mod psb_layer_comps;
pub mod psb_layer_decode;
pub mod psb_layer_decode_pool;
pub mod psb_layer_rgba_simd;
pub mod psb_p25_pipeline;
pub mod psb_p25_reveal;
pub mod psb_packbits_simd;
pub mod psb_reader;
pub mod psb_reader_tiled;
pub mod psb_reader_util;
pub mod psb_sdr_main;
pub mod psb_section_index;
pub mod psb_simd_mul_div255;
pub mod psb_vector_mask;
pub mod psb_zip;
pub mod raw_processor;
pub mod scanner;
#[cfg(target_os = "windows")]
pub mod seh_handler;
pub mod settings;
pub mod simd_downsample;
pub mod simd_pixel_convert;
pub mod simd_swizzle;
pub mod system_memory;
// nsh-image-viewer: egui-free helpers + upstream-path shims.
pub mod geom;
// egui-free subset of upstream `src/tile_cache.rs` (TileManager stays in src/).
pub mod tile_cache;
// egui-free subset of upstream `src/theme.rs` (AppTheme persisted in settings).
pub mod theme;
#[cfg(target_os = "windows")]
pub mod wic;
