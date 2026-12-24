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

/// Formats the RAW OSD line from the viewer snapshot's `RawInfo`: camera / exposure,
/// sensor + rendered size, demosaic path and timings. `None` when the current asset
/// is not a RAW load (the controller only fills `raw_info` for RAW files).
pub fn format_raw_line(info: &siv_viewer::RawInfo) -> Option<String> {
    use siv_viewer::{RawDemosaicPath, RawRenderKind};
    let size = |s: Option<[u32; 2]>| {
        s.map(|[w, h]| format!("{w}×{h}")).unwrap_or_else(|| "—".to_string())
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(camera) = info.camera.as_ref().filter(|c| !c.is_empty()) {
        parts.push(camera.clone());
    }
    let mut exposure: Vec<String> = Vec::new();
    if let Some(v) = &info.iso { exposure.push(v.clone()); }
    if let Some(v) = &info.exposure_time { exposure.push(v.clone()); }
    if let Some(v) = &info.aperture { exposure.push(format!("f/{v}")); }
    if let Some(v) = &info.focal_length { exposure.push(v.clone()); }
    if !exposure.is_empty() {
        parts.push(exposure.join(" "));
    }
    let mut render = String::new();
    if info.sensor_size.is_some() {
        render.push_str(&rust_i18n::t!("raw.osd.sensor", size = size(info.sensor_size)));
        render.push(' ');
    }
    let output = size(info.output_size);
    render.push_str(&match info.render_kind {
        RawRenderKind::Embedded => rust_i18n::t!("raw.osd.render.embedded", size = output).into_owned(),
        RawRenderKind::HqBootstrap => rust_i18n::t!("raw.osd.render.hq_bootstrap", size = output).into_owned(),
        RawRenderKind::FullDevelop => rust_i18n::t!("raw.osd.render.full", size = output).into_owned(),
    });
    parts.push(render.trim().to_string());
    let demosaic = match info.demosaic_path {
        RawDemosaicPath::Embedded => rust_i18n::t!("raw.osd.demosaic.preview").into_owned(),
        RawDemosaicPath::Cpu | RawDemosaicPath::GpuFailedFallbackCpu => {
            rust_i18n::t!("raw.osd.demosaic.host").into_owned()
        }
        RawDemosaicPath::GpuPending | RawDemosaicPath::Gpu => {
            rust_i18n::t!("raw.osd.demosaic.video").into_owned()
        }
    };
    parts.push(demosaic);
    let mut timings: Vec<String> = Vec::new();
    if let Some(ms) = info.cpu_demosaic_ms {
        timings.push(rust_i18n::t!("raw.osd.timing.cpu", ms = ms.to_string()).into_owned());
    } else if let Some(ms) = info.gpu_demosaic_ms {
        timings.push(rust_i18n::t!("raw.osd.timing.gpu", ms = ms.to_string()).into_owned());
    }
    if !timings.is_empty() {
        parts.push(timings.join(" "));
    }
    Some(format!("RAW  {}", parts.join(" · ")))
}

/// Formats the PSD OSD line from the viewer snapshot's `PsdInfo`: stage + detail,
/// layer counts, colour mode/depth and blend path.
pub fn format_psd_line(info: &siv_viewer::PsdInfo) -> Option<String> {
    use siv_viewer::PsdBlendPath;
    let stage_key = match info.stage {
        "P1" => "osd.psd.stage.p1",
        "P2" => "osd.psd.stage.p2",
        "P2.5a" => "osd.psd.stage.p25a",
        "P2.5b" => "osd.psd.stage.p25b",
        _ => "osd.psd.stage.p3",
    };
    let detail_key = match info.stage_detail {
        "strict" => "osd.psd.detail.strict",
        "layer_comp" => "osd.psd.detail.layer_comp",
        "max_bbox" => "osd.psd.detail.max_bbox",
        "max_bbox_force_open" => "osd.psd.detail.max_bbox_force_open",
        "show_all_layers" => "osd.psd.detail.show_all_layers",
        "ir_thumb" => "osd.psd.detail.ir_thumb",
        _ => "osd.psd.detail.flattened",
    };
    let mut parts: Vec<String> = vec![
        format!(
            "PSD {} {}",
            rust_i18n::t!(stage_key),
            rust_i18n::t!(detail_key)
        ),
    ];
    match (info.layer_count, info.visible_layer_count) {
        (Some(total), Some(visible)) => parts.push(format!("{visible}/{total} layers")),
        (Some(total), None) => parts.push(format!("{total} layers")),
        _ => {}
    }
    let mut format_bits: Vec<String> = Vec::new();
    if let Some(mode) = info.color_mode {
        format_bits.push(mode.to_string());
    }
    if let Some(depth) = info.depth_bits {
        format_bits.push(format!("{depth}-bit"));
    }
    if let Some(channels) = info.channels {
        format_bits.push(format!("{channels}ch"));
    }
    if info.is_psb {
        format_bits.push("PSB".to_string());
    }
    if !format_bits.is_empty() {
        parts.push(format_bits.join(" "));
    }
    parts.push(match info.blend_path {
        PsdBlendPath::Cpu => "CPU".to_string(),
        PsdBlendPath::Gpu => "GPU".to_string(),
    });
    if info.compat_reveal {
        parts.push(rust_i18n::t!("osd.psd.compat_reveal").into_owned());
    }
    if info.transfer_uncertain {
        parts.push(rust_i18n::t!("osd.psd.transfer_uncertain").into_owned());
    }
    if let Some(ms) = info.load_ms {
        parts.push(format!("{ms}ms"));
    }
    if info.gpu_job_error.is_some() {
        parts.push("GPU failed → CPU".to_string());
    }
    Some(parts.join(" · "))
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
    fn raw_line_shows_camera_sizes_and_demosaic_path() {
        let info = siv_viewer::RawInfo {
            camera: Some("Fujifilm X-T5".into()),
            iso: Some("400".into()),
            exposure_time: Some("1/250s".into()),
            aperture: Some("2.8".into()),
            focal_length: Some("35mm".into()),
            sensor_size: Some([7728, 5152]),
            embedded_preview: Some([1920, 1280]),
            output_size: Some([7728, 5152]),
            render_kind: siv_viewer::RawRenderKind::FullDevelop,
            demosaic_path: siv_viewer::RawDemosaicPath::Cpu,
            cpu_demosaic_ms: Some(420),
            gpu_extract_ms: None,
            gpu_demosaic_ms: None,
            load_ms: Some(600),
            gpu_job_pending: false,
            gpu_job_error: None,
        };
        let line = format_raw_line(&info).unwrap();
        assert!(line.starts_with("RAW  Fujifilm X-T5"), "{line}");
        assert!(line.contains("400") && line.contains("1/250s") && line.contains("f/2.8"), "{line}");
        assert!(line.contains("7728×5152"), "{line}");
        assert!(line.contains("420ms"), "{line}");
    }

    #[test]
    fn psd_line_shows_stage_layers_format_and_blend_path() {
        let info = siv_viewer::PsdInfo {
            stage: "P2",
            stage_detail: "strict",
            compat_reveal: false,
            comp_name: None,
            reveal_root: None,
            transfer_uncertain: false,
            blend_path: siv_viewer::PsdBlendPath::Gpu,
            layer_count: Some(12),
            visible_layer_count: Some(8),
            color_mode: Some("RGB"),
            depth_bits: Some(16),
            channels: Some(4),
            is_psb: false,
            load_ms: Some(95),
            gpu_job_error: None,
        };
        let line = format_psd_line(&info).unwrap();
        assert!(line.starts_with("PSD P2 strict"), "{line}");
        assert!(line.contains("8/12 layers"), "{line}");
        assert!(line.contains("RGB 16-bit 4ch"), "{line}");
        assert!(line.contains("GPU") && line.contains("95ms"), "{line}");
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
