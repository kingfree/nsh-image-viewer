// SPDX-License-Identifier: GPL-3.0-only
//! siv-extras: headless platform & integration services for the viewer UI.
//!
//! Every module here is egui/NSH-free and safe to call from a worker thread:
//! the engine/UI thread only calls the cheap pure helpers (`plan`, `status`,
//! formatting, `try_result`, `sample`) and hands blocking work (EXIF/XMP
//! parsing, region extraction for tiled sources, file operations, wallpaper
//! apply, printing, registry writes) to `blocking` / std threads.
//!
//! * [`metadata`] — EXIF + XMP flattened display rows (`kamadak-exif`, `xmpkit`, `quick-xml`).
//! * [`pixel`] — `PixelSource` abstraction over RGBA8 data, region grids and readout formatting.
//! * [`ops`] — recycle-bin / permanent delete, copy, move (cut) with cross-volume fallback.
//! * [`wallpaper`] — layout modes, pure `plan()` and the `wallpaper` / `IDesktopWallpaper` executor.
//! * [`print`] — async wrapper around `siv_core::print` plus the pure print-path plan.
//! * `assoc` (Windows only) — HKCU file associations, pure `plan()` and read-only `status()`.

pub mod metadata;
pub mod ops;
pub mod pixel;
pub mod print;
pub mod wallpaper;

#[cfg(target_os = "windows")]
pub mod assoc;