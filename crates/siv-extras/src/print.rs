// SPDX-License-Identifier: GPL-3.0-only
//! Print service: thin asynchronous wrapper around `siv_core::print`.
//!
//! adapted from upstream src/print.rs + src/app/rendering/file_ops.rs
//! (`print_image` job construction). nsh-image-viewer: `siv_core::print`
//! already owns the Windows `ShellExecuteW "print"` wizard fast path and the
//! macOS/Linux PDF export; this module only builds jobs, hands back a
//! non-blocking status handle and exposes the pure path-selection plan for
//! tests. No print dialog is ever opened by the tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam_channel::{Receiver, TryRecvError};

pub use siv_core::print::{PrintJob, PrintMode as CorePrintMode};

/// Print mode requested by the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrintMode {
    /// Print the whole image.
    Full,
    /// Print only the visible region (pass the crop rect in original image
    /// pixel coordinates via [`print_visible_region`]).
    VisibleRegion,
}

impl PrintMode {
    /// Map to the `siv_core::print::PrintMode` expected by `PrintJob`.
    pub fn to_core(self) -> CorePrintMode {
        match self {
            PrintMode::Full => CorePrintMode::FullImage,
            PrintMode::VisibleRegion => CorePrintMode::VisibleArea,
        }
    }
}

/// Which print path a job will take (pure decision table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrintPlan {
    /// Windows fast path: `ShellExecuteW("print")` on the original file
    /// (JPEG, or opaque PNG/BMP/TIFF/GIF, full image, non-tiled).
    SystemPrintOriginal,
    /// Flatten/crop to RGB, encode a temporary JPEG (quality 95) and hand it
    /// to the Windows print wizard.
    TempJpegSystemPrint,
    /// Non-Windows: render a temporary PDF (300 DPI page) and open it in the
    /// default viewer / Preview.
    TempPdfOpen,
}

/// Pure print path decision, mirroring the fast paths in
/// `siv_core::print::process_print_job`.
///
/// `ext` is the original file extension (with or without a leading dot,
/// any case); `is_opaque` is whether the decoded image has no alpha channel
/// (only consulted for the Windows full-image fast path); `is_tiled` is true
/// for tiled sources (which are always downsampled and re-encoded).
pub fn plan(mode: PrintMode, ext: &str, is_opaque: bool, is_tiled: bool) -> PrintPlan {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    let is_jpeg = ext == "jpg" || ext == "jpeg";
    let windows = cfg!(target_os = "windows");

    if windows && mode == PrintMode::Full && !is_tiled {
        if is_jpeg {
            return PrintPlan::SystemPrintOriginal;
        }
        // The standard path only reaches this fast path after decoding; the
        // caller supplies that answer as `is_opaque`.
        if is_opaque && matches!(ext.as_str(), "png" | "bmp" | "tif" | "tiff" | "gif") {
            return PrintPlan::SystemPrintOriginal;
        }
    }
    if windows {
        PrintPlan::TempJpegSystemPrint
    } else {
        PrintPlan::TempPdfOpen
    }
}

/// Handle to a background print job (the actual work runs on the thread
/// spawned by `siv_core::print::spawn_print_job`).
///
/// Safe to keep on the engine thread: `try_result()` never blocks; `wait()`
/// blocks and belongs on a worker thread.
pub struct PrintHandle {
    busy: Arc<AtomicBool>,
    rx: Receiver<Option<String>>,
    cached: Mutex<Option<Result<(), String>>>,
}

fn decode_status(msg: Option<String>) -> Result<(), String> {
    match msg {
        None => Ok(()),
        Some(err) => Err(err),
    }
}

impl PrintHandle {
    /// `true` while the worker thread is still running.
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }

    /// Non-blocking poll for the job result (`None` = still printing).
    /// The first received result is cached, so later calls return the same
    /// value instead of mistaking the closed channel for a failure.
    pub fn try_result(&self) -> Option<Result<(), String>> {
        if let Some(cached) = self.cached.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return Some(cached);
        }
        let result = match self.rx.try_recv() {
            Ok(msg) => Some(decode_status(msg)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(
                "print worker exited without reporting a result".to_string()
            )),
        }?;
        *self.cached.lock().unwrap_or_else(|e| e.into_inner()) = Some(result.clone());
        Some(result)
    }

    /// Block until the job reports its result. Call from a worker thread (or
    /// in tests), never from a component body / event handler.
    pub fn wait(&self) -> Result<(), String> {
        if let Some(cached) = self.cached.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return cached;
        }
        let result = match self.rx.recv() {
            Ok(msg) => decode_status(msg),
            Err(_) => Err("print worker exited without reporting a result".to_string()),
        };
        *self.cached.lock().unwrap_or_else(|e| e.into_inner()) = Some(result.clone());
        result
    }
}

/// Start a print job for `job` on a background thread (via
/// `siv_core::print::spawn_print_job`).
pub fn spawn_job(job: PrintJob) -> PrintHandle {
    let busy = Arc::new(AtomicBool::new(false));
    let (tx, rx) = crossbeam_channel::bounded(1);
    siv_core::print::spawn_print_job(job, Arc::clone(&busy), tx);
    PrintHandle {
        busy,
        rx,
        cached: Mutex::new(None),
    }
}

/// Print `path` in `mode`. `VisibleRegion` without a crop prints the full
/// image; use [`print_visible_region`] to pass the visible rect.
pub fn print_image(path: impl AsRef<Path>, mode: PrintMode) -> PrintHandle {
    let path = path.as_ref().to_path_buf();
    spawn_job(PrintJob {
        mode: mode.to_core(),
        original_path: path,
        crop_rect_pixels: None,
        is_tiled: false,
        tile_pixel_buffer: None,
        tile_full_width: 0,
        tile_full_height: 0,
    })
}

/// Print only `crop_rect_pixels` (`[x, y, w, h]` in original image pixels) of
/// `path`.
pub fn print_visible_region(path: impl AsRef<Path>, crop_rect_pixels: [u32; 4]) -> PrintHandle {
    let path = path.as_ref().to_path_buf();
    spawn_job(PrintJob {
        mode: CorePrintMode::VisibleArea,
        original_path: path,
        crop_rect_pixels: Some(crop_rect_pixels),
        is_tiled: false,
        tile_pixel_buffer: None,
        tile_full_width: 0,
        tile_full_height: 0,
    })
}

/// Print a tiled source from its full RGBA pixel buffer (downsampled on the
/// background worker, as upstream does for tiled images).
pub fn print_tiled(
    path: impl AsRef<Path>,
    tile_pixel_buffer: Arc<Vec<u8>>,
    full_width: u32,
    full_height: u32,
    mode: PrintMode,
    crop_rect_pixels: Option<[u32; 4]>,
) -> PrintHandle {
    spawn_job(PrintJob {
        mode: mode.to_core(),
        original_path: path.as_ref().to_path_buf(),
        crop_rect_pixels: crop_rect_pixels.filter(|_| mode == PrintMode::VisibleRegion),
        is_tiled: true,
        tile_pixel_buffer: Some(tile_pixel_buffer),
        tile_full_width: full_width,
        tile_full_height: full_height,
    })
}

/// Build the job that [`print_image`] would spawn (no thread started).
pub fn build_job(path: PathBuf, mode: PrintMode) -> PrintJob {
    PrintJob {
        mode: mode.to_core(),
        original_path: path,
        crop_rect_pixels: None,
        is_tiled: false,
        tile_pixel_buffer: None,
        tile_full_width: 0,
        tile_full_height: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_maps_to_core_mode() {
        assert!(matches!(PrintMode::Full.to_core(), CorePrintMode::FullImage));
        assert!(matches!(PrintMode::VisibleRegion.to_core(), CorePrintMode::VisibleArea));
    }

    #[test]
    fn build_job_fields() {
        let job = build_job(PathBuf::from("C:/x/a.png"), PrintMode::VisibleRegion);
        assert!(matches!(job.mode, CorePrintMode::VisibleArea));
        assert_eq!(job.original_path, PathBuf::from("C:/x/a.png"));
        assert!(job.crop_rect_pixels.is_none());
        assert!(!job.is_tiled);
        assert!(job.tile_pixel_buffer.is_none());
        assert_eq!((job.tile_full_width, job.tile_full_height), (0, 0));
        let full = build_job(PathBuf::from("a.jpg"), PrintMode::Full);
        assert!(matches!(full.mode, CorePrintMode::FullImage));
    }

    #[test]
    fn plan_matches_core_fast_paths() {
        let windows = cfg!(target_os = "windows");
        let temp = if windows {
            PrintPlan::TempJpegSystemPrint
        } else {
            PrintPlan::TempPdfOpen
        };

        // Full JPEG (non-tiled) uses the system print fast path only on Windows.
        let jpeg = plan(PrintMode::Full, "jpg", false, false);
        if windows {
            assert_eq!(jpeg, PrintPlan::SystemPrintOriginal);
            assert_eq!(plan(PrintMode::Full, "JPEG", false, false), PrintPlan::SystemPrintOriginal);
            assert_eq!(plan(PrintMode::Full, "png", true, false), PrintPlan::SystemPrintOriginal);
            assert_eq!(plan(PrintMode::Full, "bmp", true, false), PrintPlan::SystemPrintOriginal);
            assert_eq!(plan(PrintMode::Full, "tiff", true, false), PrintPlan::SystemPrintOriginal);
            assert_eq!(plan(PrintMode::Full, "gif", true, false), PrintPlan::SystemPrintOriginal);
        } else {
            assert_eq!(jpeg, PrintPlan::TempPdfOpen);
        }

        // Anything that needs flattening / cropping / tiling / decoding is re-encoded.
        assert_eq!(plan(PrintMode::Full, "png", false, false), temp); // alpha channel
        assert_eq!(plan(PrintMode::VisibleRegion, "jpg", true, false), temp); // visible area
        assert_eq!(plan(PrintMode::Full, "jpg", true, true), temp); // tiled
        assert_eq!(plan(PrintMode::Full, "png", true, true), temp); // tiled
        assert_eq!(plan(PrintMode::Full, "exr", true, false), temp); // HDR decode path
        assert_eq!(plan(PrintMode::Full, "webp", true, false), temp); // not in fast-path list
        assert_eq!(plan(PrintMode::Full, "", true, false), temp);
    }

    #[test]
    fn missing_file_fails_without_opening_a_dialog() {
        // "definitely-missing.png" is neither a fast-path extension nor
        // readable, so siv_core::print fails in image::open before any system
        // print call. Exercises the worker/handle plumbing for real.
        let missing = std::env::temp_dir()
            .join("siv-extras-tests")
            .join("definitely-missing-print.png");
        let _ = std::fs::remove_file(&missing);
        let handle = print_image(&missing, PrintMode::Full);
        let result = handle.wait();
        assert!(result.is_err(), "expected an error for a missing file, got {result:?}");
        // Result is cached and non-blocking poll agrees.
        assert!(handle.try_result().is_some());
        // Eventually the worker clears the busy flag.
        for _ in 0..200 {
            if !handle.is_busy() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!handle.is_busy());
    }

    #[test]
    fn visible_region_missing_file_also_fails_cleanly() {
        let missing = std::env::temp_dir()
            .join("siv-extras-tests")
            .join("definitely-missing-region.png");
        let handle = print_visible_region(&missing, [0, 0, 10, 10]);
        assert!(handle.wait().is_err());
    }
}