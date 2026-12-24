// SPDX-License-Identifier: GPL-3.0-only
//! Printing glue: `AppAction::Print` (Ctrl+P / context menu) prints the full image, the
//! context menu's "Print visible area" prints the visible crop. Both spawn the print
//! worker through `siv_extras::print` (non-blocking) and poll its `PrintHandle` from a
//! timer; results become a status note or an alert.

use std::path::PathBuf;
use std::time::Duration;

use nsh_core::element::set_timeout;
use siv_extras::print::{self, PrintMode};
use siv_render::{Rect as RenderRect, Vec2};
use siv_viewer::CanvasMetrics;

use crate::dialogs::{AlertAction, AlertState};
use crate::i18n::tr;
use crate::pixel_inspector::{ViewTransform, plane_layout};
use crate::state::AppState;

/// Interval between non-blocking `PrintHandle::try_result` polls.
pub const PRINT_POLL_MS: u64 = 150;

/// Visible crop rect `[x, y, w, h]` in **original image pixels** for the current view
/// (upstream `print_image` / `PrintMode::VisibleArea`): the intersection of the image's
/// display rectangle with the canvas, mapped back through the rotation. Returns `None`
/// when the image is completely off-screen or the view is empty (caller prints it all).
pub fn visible_crop_rect(metrics: CanvasMetrics, view: &ViewTransform) -> Option<[u32; 4]> {
    let layout = plane_layout(metrics, view)?;
    let (w, h) = view.resolution;
    if w == 0 || h == 0 {
        return None;
    }
    let canvas = RenderRect {
        min: Vec2::new(0.0, 0.0),
        max: Vec2::new(metrics.physical_width as f32, metrics.physical_height as f32),
    };
    let inter_min_x = layout.dest.min.x.max(canvas.min.x);
    let inter_min_y = layout.dest.min.y.max(canvas.min.y);
    let inter_max_x = layout.dest.max.x.min(canvas.max.x);
    let inter_max_y = layout.dest.max.y.min(canvas.max.y);
    if inter_max_x <= inter_min_x || inter_max_y <= inter_min_y {
        return None;
    }
    // Rotated image dimensions (continuous pixel coordinates).
    let rot = view.rotation % 4;
    let (rot_w, rot_h) = if rot % 2 == 1 {
        (h as f32, w as f32)
    } else {
        (w as f32, h as f32)
    };
    let disp_w = layout.dest.width();
    let disp_h = layout.dest.max.y - layout.dest.min.y;
    if disp_w <= 0.0 || disp_h <= 0.0 {
        return None;
    }
    // Visible range in rotated-image pixel space (continuous, 0..rot_w / 0..rot_h).
    let u0 = ((inter_min_x - layout.dest.min.x) / disp_w * rot_w).clamp(0.0, rot_w);
    let u1 = ((inter_max_x - layout.dest.min.x) / disp_w * rot_w).clamp(0.0, rot_w);
    let v0 = ((inter_min_y - layout.dest.min.y) / disp_h * rot_h).clamp(0.0, rot_h);
    let v1 = ((inter_max_y - layout.dest.min.y) / disp_h * rot_h).clamp(0.0, rot_h);
    if u1 <= u0 || v1 <= v0 {
        return None;
    }
    let (wf, hf) = (w as f32, h as f32);
    // Normalized rotated-image coordinates (u along the rotated width, v along the height).
    let (un0, un1, vn0, vn1) = (u0 / rot_w, u1 / rot_w, v0 / rot_h, v1 / rot_h);
    // Inverse of the display→image mapping (same table as pixel_inspector::screen_to_image).
    let (x0, x1, y0, y1) = match rot {
        0 => (un0 * wf, un1 * wf, vn0 * hf, vn1 * hf),
        1 => ((1.0 - vn1) * wf, (1.0 - vn0) * wf, un0 * hf, un1 * hf),
        2 => ((1.0 - un1) * wf, (1.0 - un0) * wf, (1.0 - vn1) * hf, (1.0 - vn0) * hf),
        _ => (vn0 * wf, vn1 * wf, (1.0 - un1) * hf, (1.0 - un0) * hf),
    };
    let x = x0.floor().max(0.0) as u32;
    let y = y0.floor().max(0.0) as u32;
    let x_end = (x1.ceil().max(0.0) as u32).min(w);
    let y_end = (y1.ceil().max(0.0) as u32).min(h);
    let cw = x_end.saturating_sub(x).max(1);
    let ch = y_end.saturating_sub(y).max(1);
    Some([x, y, cw.min(w.saturating_sub(x).max(1)), ch.min(h.saturating_sub(y).max(1))])
}

impl AppState {
    /// `AppAction::Print` / context menu: spawns the print worker (`siv_extras::print`)
    /// for the current image. `visible_area` prints only the visible crop when the view
    /// transform is known. Only one print job runs at a time (like upstream's
    /// `is_printing` flag).
    pub fn start_print(&self, visible_area: bool) {
        let _ = self.locale.get();
        if self.print_busy.get_untracked() || self.print_handle.borrow().is_some() {
            self.note(tr(&self.locale, "print.processing"));
            return;
        }
        let Some(path) = self.file_path.get_untracked().map(PathBuf::from) else {
            self.note("No image selected");
            return;
        };
        let crop = if visible_area {
            self.effective_canvas_metrics()
                .zip(self.view_transform())
                .and_then(|(metrics, view)| visible_crop_rect(metrics, &view))
        } else {
            None
        };
        let handle = match crop {
            Some(crop) => {
                log::info!(target: "app.print", "print visible area {:?} of {}", crop, path.display());
                print::print_visible_region(&path, crop)
            }
            None => {
                log::info!(target: "app.print", "print full image {}", path.display());
                print::print_image(&path, PrintMode::Full)
            }
        };
        *self.print_handle.borrow_mut() = Some(handle);
        self.print_busy.set(true);
        self.note(tr(&self.locale, "print.processing"));
        self.schedule_print_poll();
    }

    fn schedule_print_poll(&self) {
        let state = self.clone();
        set_timeout(Duration::from_millis(PRINT_POLL_MS), move || state.poll_print());
    }

    /// Non-blocking poll of the print worker's `PrintHandle` (timer + pump). While the
    /// worker is busy the poll reschedules itself; the first result clears the handle
    /// and becomes a note (success) or an alert (failure).
    pub fn poll_print(&self) {
        let result = {
            let slot = self.print_handle.borrow();
            let Some(handle) = slot.as_ref() else {
                return;
            };
            handle.try_result()
        };
        match result {
            None => self.schedule_print_poll(),
            Some(Ok(())) => {
                *self.print_handle.borrow_mut() = None;
                self.print_busy.set(false);
                self.note("Print job sent to the system print dialog");
            }
            Some(Err(message)) => {
                *self.print_handle.borrow_mut() = None;
                self.print_busy.set(false);
                let _ = self.locale.get();
                log::warn!(target: "app.print", "print failed: {message}");
                self.show_alert(AlertState {
                    title: tr(&self.locale, "print.title"),
                    message: rust_i18n::t!("print.failed", err = message).into_owned(),
                    confirm_label: tr(&self.locale, "btn.ok"),
                    cancel_label: None,
                    destructive: false,
                    action: AlertAction::None,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osd::ScaleMode;

    fn view(res: (u32, u32)) -> ViewTransform {
        ViewTransform {
            resolution: res,
            rotation: 0,
            scale_mode: ScaleMode::OneToOne,
            zoom_factor: 1.0,
            pan: [0.0, 0.0],
        }
    }

    #[test]
    fn full_view_prints_the_whole_image() {
        // 1:1 at zoom 1 on a 400x300 canvas with a 400x300 image: everything visible.
        let metrics = CanvasMetrics::new(400, 300, 1.0);
        assert_eq!(visible_crop_rect(metrics, &view((400, 300))), Some([0, 0, 400, 300]));
    }

    #[test]
    fn zoomed_in_view_crops_the_visible_centre() {
        // 400x300 canvas, 400x300 image at 1:1 zoom 2.0: display 800x600 centred →
        // visible x in [200, 600] of 800 → image x in [100, 300]; same for y.
        let metrics = CanvasMetrics::new(400, 300, 1.0);
        let mut v = view((400, 300));
        v.zoom_factor = 2.0;
        assert_eq!(visible_crop_rect(metrics, &v), Some([100, 75, 200, 150]));
    }

    #[test]
    fn panned_view_crops_the_visible_corner() {
        let metrics = CanvasMetrics::new(400, 300, 1.0);
        let mut v = view((400, 300));
        v.zoom_factor = 2.0;
        // Pan image right/down by 100 points: display min becomes (-200+100, -150+100) =
        // (-100, -50); visible x in [0, 400] → image x in [50, 250]; y in [0, 300] → [25, 175].
        v.pan = [100.0, 100.0];
        assert_eq!(visible_crop_rect(metrics, &v), Some([50, 25, 200, 150]));
    }

    #[test]
    fn rotated_view_crops_in_original_image_coordinates() {
        // 400x400 canvas, 400x200 image rotated 90° at 1:1 zoom 1: rotated display is
        // 200x400 centred → visible x in [100, 300] of 200 wide → u in [0, 1] (rot height
        // 400, v in [0, 1]); original x in [(1-v1)*W, (1-v0)*W] = [0, 400], y in [0, 200].
        let metrics = CanvasMetrics::new(400, 400, 1.0);
        let mut v = view((400, 200));
        v.rotation = 1;
        assert_eq!(visible_crop_rect(metrics, &v), Some([0, 0, 400, 200]));
        // Zoom 2: rotated display 400x800 centred → visible v in [200, 600] of 800 →
        // rotated u in [0, 1], v in [0.25, 0.75] → original x = (1-v)*400 ∈ [100, 300],
        // y = u*200 ∈ [0, 200].
        v.zoom_factor = 2.0;
        assert_eq!(visible_crop_rect(metrics, &v), Some([100, 0, 200, 200]));
    }

    #[test]
    fn offscreen_image_has_no_visible_crop() {
        let metrics = CanvasMetrics::new(400, 300, 1.0);
        let mut v = view((400, 300));
        v.zoom_factor = 1.0;
        v.pan = [1000.0, 0.0];
        assert_eq!(visible_crop_rect(metrics, &v), None);
    }

    #[test]
    fn print_worker_failure_is_immediate_and_cached() {
        // Through the real worker: a missing file fails fast; the handle returns the same
        // result on repeated try_result polls (no print dialog opens for a missing file).
        let path = std::env::temp_dir().join("siv-print-missing-test-image.png");
        let _ = std::fs::remove_file(&path);
        let handle = print::print_image(&path, PrintMode::Full);
        let first = handle.wait();
        assert!(first.is_err());
        assert_eq!(handle.try_result(), Some(first));
    }
}
