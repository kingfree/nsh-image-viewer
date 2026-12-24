// SPDX-License-Identifier: GPL-3.0-only
//! End-to-end headless flow: real scanner + real `ImageLoader` decoding temp PNG/JPEG files,
//! asserting the `RenderCmd`s recorded by `RecordingSink` and the `ViewerSnapshot`.

use image::{ExtendedColorType, ImageEncoder};
use siv_viewer::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "siv-viewer-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) {
    let file = std::fs::File::create(path).expect("create png");
    let encoder = image::codecs::png::PngEncoder::new(std::io::BufWriter::new(file));
    encoder
        .write_image(rgba, w, h, ExtendedColorType::Rgba8)
        .expect("encode png");
}

fn write_jpeg(path: &Path, w: u32, h: u32, rgb: &[u8]) {
    let file = std::fs::File::create(path).expect("create jpeg");
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(file, 95);
    encoder
        .encode(rgb, w, h, ExtendedColorType::Rgb8)
        .expect("encode jpeg");
}

fn pump_until<F: Fn(&ViewerCore) -> bool>(core: &mut ViewerCore, timeout: Duration, cond: F) -> bool {
    let start = Instant::now();
    loop {
        core.pump();
        if cond(core) {
            return true;
        }
        if start.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn find_scene(cmds: &[RenderCmd], source_size: [u32; 2]) -> Option<Scene> {
    cmds.iter().rev().find_map(|c| match c {
        RenderCmd::SetScene(scene) if scene.source_size == Some(source_size) => Some(scene.clone()),
        _ => None,
    })
}

#[test]
fn open_folder_load_navigate_transition_and_refresh_with_real_loader() {
    let dir = TempDir::new("e2e");
    // a.png: 64x32; pixel (0,0) is semi-transparent to check premultiplication on upload.
    let (aw, ah) = (64u32, 32u32);
    let mut rgba = vec![0u8; (aw * ah * 4) as usize];
    for px in rgba.chunks_exact_mut(4) {
        px.copy_from_slice(&[200, 100, 50, 255]);
    }
    rgba[0..4].copy_from_slice(&[200, 100, 50, 128]);
    write_png(&dir.path().join("a.png"), aw, ah, &rgba);
    write_jpeg(&dir.path().join("b.jpg"), 32, 64, &vec![128u8; 32 * 64 * 3]);
    write_png(&dir.path().join("c.png"), 16, 16, &vec![255u8; 16 * 16 * 4]);
    // Unsupported file must be filtered out by the scanner.
    std::fs::write(dir.path().join("notes.txt"), b"not an image").unwrap();

    let sink = RecordingSink::new_arc();
    let settings = Settings {
        auto_switch: false,
        ..Settings::default()
    };
    let canvas = CanvasMetrics::new(800, 600, 1.0);
    let mut core = ViewerCore::new(
        ViewerConfig::new(sink.clone(), noop_wake(), canvas, settings).with_preload_window(1),
    );
    sink.take(); // drop the constructor's SetBackground + SetToneMap

    // --- Open folder → background scan → list → load first file → UploadImage + SetScene ---
    core.handle(ViewerCommand::OpenFolder {
        path: dir.path().to_path_buf(),
        recursive: false,
    });
    assert!(
        pump_until(&mut core, Duration::from_secs(20), |c| {
            let s = c.snapshot();
            s.count == 3
                && !s.scanning
                && s.file_name.as_deref() == Some("a.png")
                && s.loading.stage == LoadingStage::Ready
                && s.cached_assets >= 2
        }),
        "final snapshot: {:?}",
        core.snapshot()
    );
    let snap = core.snapshot();
    assert_eq!(snap.index, 0);
    assert_eq!(snap.position, 1);
    assert_eq!(snap.count, 3);
    assert_eq!(snap.file_name.as_deref(), Some("a.png"));
    assert_eq!(snap.dimensions, Some([64, 32]));
    assert_eq!(snap.depth, Some(PixelDepth::EightBit));
    assert_eq!(snap.quality, Some(AssetQuality::Full));
    assert_eq!(snap.rotation, 0);
    assert_eq!(snap.zoom_factor, 1.0);
    assert_eq!(snap.zoom_percent, 1250, "64x32 fit in 800x600 = 12.5x = 1250%");
    assert_eq!(snap.error, None);
    // Round 2 snapshot fields: file metadata, pipeline mode, pixel inspector.
    assert_eq!(
        snap.file_size,
        Some(std::fs::metadata(dir.path().join("a.png")).unwrap().len())
    );
    assert!(snap.file_modified_unix.is_some());
    assert_eq!(snap.image_mode, Some(ImageMode::Static));
    assert_eq!(snap.raw_info, None);
    assert_eq!(snap.psd_info, None);
    assert!(snap.pixel_source_available);
    let pixels = core.pixel_source().expect("pixel source for a.png");
    assert_eq!(pixels.dimensions(), (64, 32));
    // Straight (non-premultiplied) RGBA8: pixel (0,0) keeps its raw values even though the
    // upload payload was premultiplied to [100, 50, 25, 128].
    assert_eq!(pixels.sample(0, 0), Some(Pixel::new(200, 100, 50, 128)));
    assert_eq!(pixels.sample(1, 0), Some(Pixel::new(200, 100, 50, 255)));
    assert_eq!(pixels.sample(64, 0), None);
    assert_eq!(
        pixels.extract_region(0, 0, 2, 1).pixels,
        vec![[200, 100, 50, 128], [200, 100, 50, 255]]
    );
    // Preload fetched b.jpg (window 1) into the asset cache.
    assert!(snap.cached_assets >= 2, "neighbour preload: {snap:?}");

    let cmds = sink.take();
    let upload_pos = cmds
        .iter()
        .position(|c| matches!(c, RenderCmd::UploadImage(u) if u.id == 1 && u.width == 64 && u.height == 32))
        .unwrap_or_else(|| panic!("UploadImage for a.png expected: {cmds:?}"));
    match &cmds[upload_pos] {
        RenderCmd::UploadImage(u) => {
            assert_eq!(u.pixels.len(), 64 * 32 * 4);
            assert_eq!(&u.pixels[0..4], &[100, 50, 25, 128], "premultiplied sRGB");
            assert_eq!(&u.pixels[4..8], &[200, 100, 50, 255], "opaque unchanged");
        }
        _ => unreachable!(),
    }
    let scene_pos = cmds
        .iter()
        .position(|c| matches!(c, RenderCmd::SetScene(s) if s.image == Some(1) && s.source_size == Some([64, 32])))
        .unwrap_or_else(|| panic!("SetScene for a.png expected: {cmds:?}"));
    assert!(upload_pos < scene_pos, "upload queued before scene: {cmds:?}");
    match &cmds[scene_pos] {
        RenderCmd::SetScene(s) => {
            assert_eq!(s.scale_mode, ScaleMode::FitToWindow);
            assert_eq!(s.zoom, 1.0);
            assert_eq!(s.pan, [0.0, 0.0]);
            assert_eq!(s.rotation, 0);
        }
        _ => unreachable!(),
    }

    // --- Zoom / fit ↔ 1:1 / rotate → Scene ---
    core.handle(ViewerCommand::ZoomIn);
    let cmds = sink.take();
    assert!(
        matches!(cmds.last(), Some(RenderCmd::SetScene(s)) if (s.zoom - 1.1).abs() < 1e-4),
        "{cmds:?}"
    );
    assert_eq!(core.snapshot().zoom_percent, 1375);
    assert_eq!(core.snapshot().pan, [0.0, 0.0]);

    core.handle(ViewerCommand::ToggleScaleMode);
    let snap = core.snapshot();
    assert_eq!(snap.scale_mode, ScaleMode::OriginalSize);
    assert_eq!(snap.zoom_factor, 1.0);
    assert_eq!(snap.zoom_percent, 100, "OriginalSize 1:1 is 100%");
    core.handle(ViewerCommand::RotateCw);
    let cmds = sink.take();
    assert!(
        matches!(cmds.last(), Some(RenderCmd::SetScene(s)) if s.rotation == 1 && s.scale_mode == ScaleMode::OriginalSize && s.zoom == 1.0),
        "{cmds:?}"
    );
    assert_eq!(core.snapshot().rotation, 1);
    core.handle(ViewerCommand::SetScaleMode(ScaleMode::FitToWindow));
    let snap = core.snapshot();
    assert_eq!(snap.scale_mode, ScaleMode::FitToWindow);
    assert_eq!(snap.zoom_factor, 1.0);
    assert_eq!(snap.pan, [0.0, 0.0]);
    assert_eq!(snap.rotation, 1, "mode switch keeps rotation (upstream ToggleScaleMode)");
    let cmds = sink.take();
    assert!(
        matches!(cmds.last(), Some(RenderCmd::SetScene(s)) if s.scale_mode == ScaleMode::FitToWindow && s.rotation == 1),
        "{cmds:?}"
    );

    // --- Next: b.jpg (32x64) is shown, preloaded or loaded through the real loader ---
    sink.take();
    core.handle(ViewerCommand::Next);
    assert!(
        pump_until(&mut core, Duration::from_secs(20), |c| {
            let s = c.snapshot();
            s.file_name.as_deref() == Some("b.jpg") && s.loading.stage == LoadingStage::Ready
        }),
        "snapshot: {:?}",
        core.snapshot()
    );
    let snap = core.snapshot();
    assert_eq!(snap.index, 1);
    assert_eq!(snap.position, 2);
    assert_eq!(snap.dimensions, Some([32, 64]));
    assert_eq!(snap.rotation, 0);
    assert_eq!(snap.zoom_factor, 1.0);
    assert_eq!(snap.zoom_percent, 938, "32x64 fit in 800x600 = 9.375x = 938%");
    let cmds = sink.take();
    let b_scene = find_scene(&cmds, [32, 64]).unwrap_or_else(|| panic!("SetScene b.jpg: {cmds:?}"));
    assert_eq!(b_scene.scale_mode, ScaleMode::FitToWindow);
    assert_eq!(b_scene.zoom, 1.0);
    assert_eq!(b_scene.rotation, 0);
    let b_id = b_scene.image.expect("b image id");
    assert_ne!(b_id, 1);
    assert_eq!(snap.file_size, Some(std::fs::metadata(dir.path().join("b.jpg")).unwrap().len()));
    // The pixel source follows the current image (JPEG decoded to RGBA8, opaque).
    let pixels = core.pixel_source().expect("pixel source for b.jpg");
    assert_eq!(pixels.dimensions(), (32, 64));
    let px = pixels.sample(10, 10).expect("b.jpg pixel");
    assert!(px.a == 255 && (px.r as i32 - 128).abs() <= 3 && (px.g as i32 - 128).abs() <= 3, "{px:?}");

    // --- Transition on Next: c.png with Fade/300 ms → StartTransition ---
    core.handle(ViewerCommand::SetTransition {
        style: TransitionStyle::Fade,
        ms: 300,
    });
    sink.take();
    core.handle(ViewerCommand::Next);
    assert_eq!(core.snapshot().index, 2);
    assert!(
        pump_until(&mut core, Duration::from_secs(20), |c| {
            let s = c.snapshot();
            let loaded = s.file_name.as_deref() == Some("c.png") && s.loading.stage == LoadingStage::Ready;
            let transition_visible = s.transition.active || s.transition.pending;
            loaded && transition_visible
        }),
        "snapshot: {:?}",
        core.snapshot()
    );
    // The target may have been preloaded (transition starts immediately) or still loading
    // (pending, then StartTransition once installed). Either way wait for the GPU transition.
    if core.snapshot().transition.pending {
        assert!(
            pump_until(&mut core, Duration::from_secs(20), |c| c.snapshot().transition.active),
            "snapshot: {:?}",
            core.snapshot()
        );
    }
    let snap = core.snapshot();
    assert!(snap.transition.active && !snap.transition.pending);
    let cmds = sink.take();
    let started = cmds
        .iter()
        .find_map(|c| match c {
            RenderCmd::StartTransition(t) => Some(t.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("StartTransition expected: {cmds:?}"));
    let c_scene = find_scene(&cmds, [16, 16]).unwrap_or_else(|| panic!("SetScene c.png: {cmds:?}"));
    let c_id = c_scene.image.expect("c image id");
    assert_eq!(started.style, TransitionStyle::Fade);
    assert_eq!(started.from, Some(b_id));
    assert_eq!(started.to, Some(c_id));
    assert!(started.forward);
    assert_eq!(started.duration_ms, 300);
    assert!(core.next_transition_deadline().is_some());
    // Renderer reports completion → transition cleared.
    core.handle(ViewerCommand::RendererEvent {
        name: "transition_end".into(),
        data: serde_json::json!({"style": "fade", "from": b_id, "to": c_id, "forward": true, "duration_ms": 300}),
    });
    assert!(!core.snapshot().transition.active);
    assert_eq!(core.next_transition_deadline(), None);

    // --- First goes back to a.png from cache (immediate SetScene with id 1) ---
    sink.take();
    core.handle(ViewerCommand::First);
    assert_eq!(core.snapshot().index, 0);
    assert!(
        pump_until(&mut core, Duration::from_secs(20), |c| c.snapshot().file_name.as_deref() == Some("a.png") && c.snapshot().loading.stage == LoadingStage::Ready),
        "snapshot: {:?}",
        core.snapshot()
    );
    let cmds = sink.take();
    assert!(cmds.iter().any(|c| matches!(c, RenderCmd::SetScene(s) if s.image == Some(1))));

    // --- Refresh keeps view state and the current file ---
    core.handle(ViewerCommand::ZoomBy(2.0));
    core.handle(ViewerCommand::RotateCw);
    core.handle(ViewerCommand::PanBy([12.0, -7.0]));
    let before = core.snapshot();
    // Fit scale is 12.5; a 64x32 image is capped at 20x physical pixels → max zoom factor
    // 20 / 12.5 = 1.6, so ZoomBy(2.0) clamps there. After RotateCw the rotated 32x64 image
    // fits at 9.375 → 9.375 × 1.6 = 15x = 1500%.
    assert!((before.zoom_factor - 1.6).abs() < 1e-4, "{before:?}");
    assert_eq!(before.zoom_percent, 1500);
    assert_eq!(before.rotation, 1);
    assert_eq!(before.pan, [12.0, -7.0]);
    core.handle(ViewerCommand::Refresh);
    assert!(core.snapshot().refresh_scanning);
    // Navigation is ignored while the refresh scan is running.
    core.handle(ViewerCommand::Last);
    assert_eq!(core.snapshot().index, 0);
    assert!(
        pump_until(&mut core, Duration::from_secs(20), |c| {
            let s = c.snapshot();
            !s.scanning && !s.refresh_scanning
        }),
        "snapshot: {:?}",
        core.snapshot()
    );
    let after = core.snapshot();
    assert_eq!(after.count, 3);
    assert_eq!(after.index, 0);
    assert_eq!(after.file_name.as_deref(), Some("a.png"));
    assert_eq!(after.rotation, before.rotation);
    assert!((after.zoom_factor - before.zoom_factor).abs() < 1e-4);
    assert_eq!(after.pan, before.pan);
    assert_eq!(after.scale_mode, before.scale_mode);
    assert_eq!(after.zoom_percent, before.zoom_percent);
    assert!(
        pump_until(&mut core, Duration::from_secs(20), |c| c.snapshot().loading.stage == LoadingStage::Ready),
        "snapshot: {:?}",
        core.snapshot()
    );

    // --- OpenFile: instant single-file open, then the parent scan replaces the list ---
    sink.take();
    core.handle(ViewerCommand::OpenFile(dir.path().join("b.jpg")));
    assert_eq!(core.snapshot().count, 1);
    assert_eq!(core.snapshot().file_name.as_deref(), Some("b.jpg"));
    assert!(
        pump_until(&mut core, Duration::from_secs(20), |c| {
            let s = c.snapshot();
            s.count == 3 && !s.scanning && s.file_name.as_deref() == Some("b.jpg") && s.loading.stage == LoadingStage::Ready
        }),
        "snapshot: {:?}",
        core.snapshot()
    );
    let snap = core.snapshot();
    assert_eq!(snap.index, 1);
    assert_eq!(snap.position, 2);
    assert_eq!(snap.dimensions, Some([32, 64]));
    // Navigation works again after the replacement; the cached a.png is still usable.
    sink.take();
    core.handle(ViewerCommand::Prev);
    assert_eq!(core.snapshot().index, 0);
    assert!(
        pump_until(&mut core, Duration::from_secs(20), |c| c.snapshot().file_name.as_deref() == Some("a.png") && c.snapshot().loading.stage == LoadingStage::Ready),
        "snapshot: {:?}",
        core.snapshot()
    );
}

/// Minimal flattened PSD/PSB bytes: 8x4 RGB, 8-bit, compression 0 (planar R,G,B), no layers.
/// Mirrors `scripts/gen_psd_compress_fixtures.py` (upstream fixture generator).
fn minimal_flat_psd_rgb8() -> Vec<u8> {
    const W: u32 = 8;
    const H: u32 = 4;
    const C: u32 = 3;
    let mut planar = vec![0u8; (C * W * H) as usize];
    for y in 0..H {
        for x in 0..W {
            let i = (y * W + x) as usize;
            planar[i] = (x * 17 + y * 3) as u8;
            planar[(W * H) as usize + i] = (x * 9 + y * 11) as u8;
            planar[2 * (W * H) as usize + i] = (255 - x * 13 - y * 5) as u8;
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"8BPS");
    out.extend_from_slice(&1u16.to_be_bytes()); // version 1 (PSD)
    out.extend_from_slice(&[0u8; 6]);
    out.extend_from_slice(&(C as u16).to_be_bytes());
    out.extend_from_slice(&H.to_be_bytes());
    out.extend_from_slice(&W.to_be_bytes());
    out.extend_from_slice(&8u16.to_be_bytes()); // depth
    out.extend_from_slice(&3u16.to_be_bytes()); // RGB colour mode
    out.extend_from_slice(&0u32.to_be_bytes()); // colour mode data
    out.extend_from_slice(&0u32.to_be_bytes()); // image resources
    out.extend_from_slice(&0u32.to_be_bytes()); // layer and mask info
    out.extend_from_slice(&0u16.to_be_bytes()); // raw image data compression
    out.extend_from_slice(&planar);
    out
}

#[test]
fn psd_flat_document_decodes_with_psd_info_and_pixel_source() {
    let dir = TempDir::new("psd");
    std::fs::write(dir.path().join("doc.psd"), minimal_flat_psd_rgb8()).unwrap();
    let sink = RecordingSink::new_arc();
    let mut core = ViewerCore::new(ViewerConfig::new(
        sink.clone(),
        noop_wake(),
        CanvasMetrics::new(800, 600, 1.0),
        Settings {
            auto_switch: false,
            ..Settings::default()
        },
    ));
    core.handle(ViewerCommand::OpenFolder {
        path: dir.path().to_path_buf(),
        recursive: false,
    });
    assert!(
        pump_until(&mut core, Duration::from_secs(20), |c| {
            let s = c.snapshot();
            s.count == 1
                && !s.scanning
                && s.loading.stage == LoadingStage::Ready
                && s.psd_info.as_ref().is_some_and(|p| p.color_mode.is_some())
        }),
        "snapshot: {:?}",
        core.snapshot()
    );
    let snap = core.snapshot();
    assert_eq!(snap.file_name.as_deref(), Some("doc.psd"));
    assert_eq!(snap.dimensions, Some([8, 4]));
    assert_eq!(snap.image_mode, Some(ImageMode::Static));
    assert_eq!(snap.depth, Some(PixelDepth::EightBit));
    assert_eq!(snap.quality, Some(AssetQuality::Full));
    assert!(snap.pixel_source_available);
    assert_eq!(
        snap.file_size,
        Some(std::fs::metadata(dir.path().join("doc.psd")).unwrap().len())
    );
    let psd = snap.psd_info.clone().expect("psd info");
    assert_eq!(psd.stage, "P1");
    assert_eq!(psd.stage_detail, "flattened");
    assert!(!psd.compat_reveal);
    assert_eq!(psd.comp_name, None);
    assert_eq!(psd.blend_path, PsdBlendPath::Cpu);
    assert_eq!(psd.layer_count, Some(0));
    assert_eq!(psd.visible_layer_count, Some(0));
    assert_eq!(psd.color_mode, Some("RGB"));
    assert_eq!(psd.depth_bits, Some(8));
    assert_eq!(psd.channels, Some(3));
    assert!(!psd.is_psb);
    assert!(psd.load_ms.is_some(), "request→install time recorded");
    assert_eq!(psd.gpu_job_error, None);
    assert_eq!(snap.raw_info, None);
    assert_eq!(snap.error, None);

    // Pixel inspector reads the decoded straight RGBA8 buffer (R,G,B from the planar data).
    let src = core.pixel_source().expect("pixel source");
    assert_eq!(src.dimensions(), (8, 4));
    assert_eq!(src.sample(0, 0), Some(Pixel::new(0, 0, 255, 255)));
    assert_eq!(src.sample(1, 0), Some(Pixel::new(17, 9, 242, 255)));
    assert_eq!(src.sample(0, 1), Some(Pixel::new(3, 11, 250, 255)));
    assert_eq!(src.sample(7, 3), Some(Pixel::new(128, 96, 149, 255)));
    assert_eq!(src.sample(8, 0), None);

    // The recorded command stream contains the decoded PSD upload + scene.
    let cmds = sink.snapshot();
    assert!(
        cmds.iter().any(|c| matches!(c, RenderCmd::UploadImage(u) if u.width == 8 && u.height == 4)),
        "{cmds:?}"
    );
    assert!(
        cmds.iter().any(|c| matches!(c, RenderCmd::SetScene(s) if s.source_size == Some([8, 4]))),
        "{cmds:?}"
    );
}
