// SPDX-License-Identifier: GPL-3.0-only
//! OSD (on-screen display) text formatting, adapted from upstream `src/ui/osd.rs`.
//!
//! Upstream paints the HUD at the bottom-left of the canvas: a main line
//! (index/count, file name, size, zoom %, resolution, image mode) and up to
//! three extra lines stacked above it (RAW, HDR in brackets, PSD). The app
//! adds the scale mode (FIT / 1:1) and rotation to the main line so the
//! shell's stubs are visible while the viewer core is ported.

/// Margin between the OSD block and the canvas' left/bottom edges (points).
pub const OSD_MARGIN: f32 = 12.0;
/// OSD text size (points).
pub const OSD_TEXT_SIZE: f32 = 12.0;
/// Vertical gap between OSD lines (points).
pub const OSD_HDR_LINE_GAP: f32 = 3.0;
/// Zoom shown on the OSD is bucketed so wheel-zoom does not rebuild strings
/// every frame (upstream `OSD_ZOOM_BUCKET_PCT`).
const OSD_ZOOM_BUCKET_PCT: u32 = 5;

/// How the image is laid out on the canvas (upstream `ImageOsdMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageOsdMode {
    /// Drawn as one texture.
    Static,
    /// Drawn in tiles (very large images).
    Tiled,
}

/// The scale mode of the canvas (upstream `ScaleMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleMode {
    /// Fit the image to the window (default).
    Fit,
    /// Original size, 1:1.
    OneToOne,
}

impl ScaleMode {
    /// The other mode (`Z` toggles).
    pub fn toggled(self) -> Self {
        match self {
            ScaleMode::Fit => ScaleMode::OneToOne,
            ScaleMode::OneToOne => ScaleMode::Fit,
        }
    }
}

/// Everything one OSD frame shows. Built from the app's signals by
/// `AppState::osd_frame`; the viewer core fills the image fields later.
#[derive(Debug, Clone, PartialEq)]
pub struct OsdFrame {
    pub current_index: usize,
    pub total_images: usize,
    pub file_name: Option<String>,
    pub file_size_bytes: Option<u64>,
    pub zoom_pct: u32,
    pub scale_mode: ScaleMode,
    pub rotation_deg: i32,
    pub resolution: Option<(u32, u32)>,
    pub image_mode: ImageOsdMode,
    /// Localized "STATIC" / "TILED" (upstream `osd.mode.*`).
    pub mode_label: String,
    /// RAW line (sensor size, demosaic path, timings), without brackets.
    pub raw_line: Option<String>,
    /// HDR line, shown wrapped in brackets.
    pub hdr_line: Option<String>,
    /// PSD line (stage, layers), without brackets.
    pub psd_line: Option<String>,
}

/// The four lines of an OSD frame, already formatted (empty optional lines
/// are `None`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OsdLines {
    pub main: String,
    pub raw: Option<String>,
    pub hdr: Option<String>,
    pub psd: Option<String>,
}

/// Buckets a zoom percentage to 5% steps (0 stays 0), as upstream does.
pub fn quantize_osd_zoom_pct(zoom_pct: u32) -> u32 {
    if zoom_pct == 0 {
        return 0;
    }
    ((zoom_pct + OSD_ZOOM_BUCKET_PCT / 2) / OSD_ZOOM_BUCKET_PCT * OSD_ZOOM_BUCKET_PCT)
        .max(OSD_ZOOM_BUCKET_PCT)
}

/// Formats a byte count with binary units, as upstream `format_file_size`.
pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * KB;
    const GB: f64 = 1024.0 * MB;
    const TB: f64 = 1024.0 * GB;
    const PB: f64 = 1024.0 * TB;
    const EB: f64 = 1024.0 * PB;
    let bytes_f = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes_f < MB {
        format!("{:.1} KB", bytes_f / KB)
    } else if bytes_f < GB {
        format!("{:.1} MB", bytes_f / MB)
    } else if bytes_f < TB {
        format!("{:.1} GB", bytes_f / GB)
    } else if bytes_f < PB {
        format!("{:.1} TB", bytes_f / TB)
    } else if bytes_f < EB {
        format!("{:.1} PB", bytes_f / PB)
    } else {
        format!("{:.1} EB", bytes_f / EB)
    }
}

/// The short scale-mode label on the OSD main line.
pub fn scale_mode_label(mode: ScaleMode) -> &'static str {
    match mode {
        ScaleMode::Fit => "FIT",
        ScaleMode::OneToOne => "1:1",
    }
}

/// Formats the OSD's main line. Upstream's columns, with the shell's scale
/// mode and rotation added after the zoom:
/// `index / total    name    size    zoom%    FIT    0°    W×H    [MODE]`
pub fn format_osd_main(frame: &OsdFrame) -> String {
    let index = if frame.total_images == 0 {
        0
    } else {
        frame.current_index + 1
    };
    let name = frame.file_name.as_deref().unwrap_or("—");
    let size = frame
        .file_size_bytes
        .map(format_file_size)
        .unwrap_or_else(|| "—".to_string());
    let resolution = frame
        .resolution
        .map(|(w, h)| format!("{w}×{h}"))
        .unwrap_or_else(|| "—×—".to_string());
    format!(
        "{} / {}    {}    {}    {}%    {}    {}°    {}    [{}]",
        index,
        frame.total_images,
        name,
        size,
        quantize_osd_zoom_pct(frame.zoom_pct),
        scale_mode_label(frame.scale_mode),
        frame.rotation_deg,
        resolution,
        frame.mode_label,
    )
}

/// Formats every OSD line of `frame`. The HDR line is wrapped in brackets
/// (`[HDR ...]`) as upstream `refresh_cached_hdr_line` does.
pub fn format_osd_lines(frame: &OsdFrame) -> OsdLines {
    OsdLines {
        main: format_osd_main(frame),
        raw: frame.raw_line.clone(),
        hdr: frame.hdr_line.as_ref().map(|line| format!("[{line}]")),
        psd: frame.psd_line.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> OsdFrame {
        OsdFrame {
            current_index: 2,
            total_images: 10,
            file_name: Some("photo.jpg".into()),
            file_size_bytes: Some(2_500_000),
            zoom_pct: 123,
            scale_mode: ScaleMode::Fit,
            rotation_deg: 0,
            resolution: Some((4000, 3000)),
            image_mode: ImageOsdMode::Static,
            mode_label: "STATIC".into(),
            raw_line: None,
            hdr_line: None,
            psd_line: None,
        }
    }

    #[test]
    fn zoom_is_bucketed_to_five_percent() {
        assert_eq!(quantize_osd_zoom_pct(0), 0);
        assert_eq!(quantize_osd_zoom_pct(1), 5);
        assert_eq!(quantize_osd_zoom_pct(2), 5);
        assert_eq!(quantize_osd_zoom_pct(33), 35);
        assert_eq!(quantize_osd_zoom_pct(35), 35);
        assert_eq!(quantize_osd_zoom_pct(37), 35);
        assert_eq!(quantize_osd_zoom_pct(38), 40);
        assert_eq!(quantize_osd_zoom_pct(123), 125);
    }

    #[test]
    fn file_sizes_use_binary_units() {
        assert_eq!(format_file_size(0), "0 B");
        assert_eq!(format_file_size(1023), "1023 B");
        assert_eq!(format_file_size(1024), "1.0 KB");
        assert_eq!(format_file_size(1024 * 1024), "1.0 MB");
        assert_eq!(format_file_size(1024 * 1024 * 1024), "1.0 GB");
        assert_eq!(format_file_size(1024_u64.pow(4)), "1.0 TB");
    }

    #[test]
    fn main_line_mirrors_the_upstream_columns() {
        let lines = format_osd_lines(&frame());
        assert_eq!(
            lines.main,
            "3 / 10    photo.jpg    2.4 MB    125%    FIT    0°    4000×3000    [STATIC]"
        );
        assert_eq!(lines.raw, None);
        assert_eq!(lines.hdr, None);
        assert_eq!(lines.psd, None);
    }

    #[test]
    fn extra_lines_stack_above_the_main_line_with_hdr_bracketed() {
        let mut f = frame();
        f.scale_mode = ScaleMode::OneToOne;
        f.rotation_deg = 90;
        f.image_mode = ImageOsdMode::Tiled;
        f.mode_label = "TILED".into();
        f.raw_line = Some("RAW Sensor 6000×4000 → Full 6000×4000".into());
        f.hdr_line = Some("HDR · SDR tone map".into());
        f.psd_line = Some("PSD P2 · strict layers".into());
        let lines = format_osd_lines(&f);
        assert!(lines.main.contains("1:1    90°"));
        assert!(lines.main.ends_with("[TILED]"));
        assert_eq!(
            lines.raw.as_deref(),
            Some("RAW Sensor 6000×4000 → Full 6000×4000")
        );
        assert_eq!(lines.hdr.as_deref(), Some("[HDR · SDR tone map]"));
        assert_eq!(lines.psd.as_deref(), Some("PSD P2 · strict layers"));
    }

    #[test]
    fn placeholder_frame_without_an_image_shows_dashes() {
        let f = OsdFrame {
            current_index: 0,
            total_images: 0,
            file_name: None,
            file_size_bytes: None,
            zoom_pct: 100,
            scale_mode: ScaleMode::Fit,
            rotation_deg: 0,
            resolution: None,
            image_mode: ImageOsdMode::Static,
            mode_label: "STATIC".into(),
            raw_line: None,
            hdr_line: None,
            psd_line: None,
        };
        assert_eq!(
            format_osd_main(&f),
            "0 / 0    —    —    100%    FIT    0°    —×—    [STATIC]"
        );
    }
}
