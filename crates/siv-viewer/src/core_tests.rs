// SPDX-License-Identifier: GPL-3.0-only
//! Unit tests for `ViewerCore` using synthetic assets + the recording sink (no disk / loader).

use super::*;
use crate::hdr::{EXPOSURE_MAX_EV, EXPOSURE_MIN_EV, HdrOutputMode};
use crate::sink::RecordingSink;
use crate::snapshot::AssetQuality;
use crate::jobs::tests::{deferred_buffer, hdr_metadata_with, iso_source, raw_source};
use crate::snapshot::{
    ImageMode, PsdBlendPath, PsdInfo, RawDemosaicPath, RawInfo, RawRenderKind,
};
use siv_core::hdr::types::{HdrImageBuffer, HdrImageMetadata, HdrPixelFormat};
use siv_core::loader::{
    PsdOsdInfo, RawDemosaicBackend, RawOsdInfo, RawRenderPixels,
};
use siv_extras::pixel::{Pixel, PixelSource};
use siv_render::PsdLayerBlendJob;
use siv_core::settings::{
    HdrGainMapSdrDisplayMode, PsdHiddenLayerStrategy, RawDemosaicMode,
    TransitionStyle as CoreTransitionStyle,
};

fn test_core_with(settings: Settings, canvas: CanvasMetrics, window: usize) -> (ViewerCore, Arc<RecordingSink>) {
    let sink = RecordingSink::new_arc();
    let budgets = PreloadBudgets {
        forward_bytes: 64 * 1024 * 1024,
        backward_bytes: 32 * 1024 * 1024,
        cache_bytes: 1024 * 1024 * 1024,
    };
    let core = ViewerCore::new(
        ViewerConfig::new(sink.clone(), noop_wake(), canvas, settings)
            .with_preload_window(window)
            .with_budgets(budgets),
    );
    (core, sink)
}

fn set_files(core: &mut ViewerCore, names: &[&str]) {
    core.files = names
        .iter()
        .enumerate()
        .map(|(i, n)| FileEntry {
            path: PathBuf::from(format!("C:/test/{n}")),
            size_bytes: 1000 + i as u64,
            modified_unix: Some(1_700_000_000 + i as i64),
        })
        .collect();
    core.current_index = 0;
    core.loader
        .sync_preload_plan(0, core.files.len(), core.preload_window);
}

#[test]
fn reorder_files_follows_browser_order_and_keeps_current_asset() {
    let canvas = CanvasMetrics::new(800, 600, 1.0);
    let (mut core, _sink) = test_core_with(Settings::default(), canvas, 1);
    set_files(&mut core, &["img10.jpg", "img2.jpg", "img1.jpg"]);
    core.current_index = 0;
    install_solid(&mut core, 0, 2, 2, [255, 0, 0, 255]);
    core.handle(ViewerCommand::ReorderFiles(vec![
        PathBuf::from("C:/test/img1.jpg"),
        PathBuf::from("C:/test/img2.jpg"),
        PathBuf::from("C:/test/img10.jpg"),
        PathBuf::from("C:/other/not-in-viewer.jpg"),
    ]));
    let names: Vec<String> = core
        .files()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["img1.jpg", "img2.jpg", "img10.jpg"]);
    // The current file (img10.jpg) stays current at its new index and keeps its asset.
    assert_eq!(core.current_index(), 2);
    assert_eq!(core.snapshot().file_name.as_deref(), Some("img10.jpg"));
    assert!(core.assets.contains_key(&2));
    // Files absent from the order keep their relative order at the end.
    core.handle(ViewerCommand::ReorderFiles(vec![
        PathBuf::from("C:/test/img2.jpg"),
    ]));
    let names: Vec<String> = core
        .files()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["img2.jpg", "img1.jpg", "img10.jpg"]);
    assert_eq!(core.current_index(), 2);
    assert!(core.assets.contains_key(&2));
}

fn solid(w: u32, h: u32, rgba: [u8; 4]) -> DecodedImage {
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..w * h {
        pixels.extend_from_slice(&rgba);
    }
    DecodedImage::new(w, h, pixels)
}

fn install_solid(core: &mut ViewerCore, idx: usize, w: u32, h: u32, rgba: [u8; 4]) -> ImageId {
    let expected_id = core
        .assets
        .get(&idx)
        .map(|a| a.id)
        .unwrap_or(core.next_image_id);
    let profile = core.display_profile_for(idx);
    core.install_image_data(
        idx,
        ImageData::Static(solid(w, h, rgba)),
        AssetQuality::Full,
        &profile,
        None,
        Some(PreviewStage::Refined),
    )
    .expect("install synthetic image");
    core.assets
        .get(&idx)
        .map(|a| a.id)
        .unwrap_or(expected_id)
}

#[test]
fn premultiply_matches_contract_formula() {
    // Opaque pixels are unchanged; alpha 128 halves channels with rounding.
    assert_eq!(
        premultiply_rgba8_srgb(&[10, 20, 30, 255, 100, 200, 50, 128, 255, 255, 255, 0]),
        vec![10, 20, 30, 255, 50, 100, 25, 128, 0, 0, 0, 0]
    );
    // c' = round(c * a / 255): 255*127/255 = 127; 1*127/255 = 0.498 -> 0; 2*127/255=0.996 -> 1.
    assert_eq!(
        premultiply_rgba8_srgb(&[255, 1, 2, 127]),
        vec![127, 0, 1, 127]
    );
}

#[test]
fn new_pushes_background_and_tone_map() {
    let (core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 2);
    let cmds = sink.snapshot();
    assert!(matches!(&cmds[..], [RenderCmd::SetBackground(_), RenderCmd::SetToneMap(t)] if t.exposure_ev == 0.0), "{cmds:?}");
    assert_eq!(core.snapshot().count, 0);
    assert_eq!(core.snapshot().loading.stage, LoadingStage::Idle);
}

#[test]
fn navigation_between_cached_assets_resets_view_and_respects_refresh_block() {
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 2);
    set_files(&mut core, &["a.png", "b.png", "c.png"]);
    let id_a = install_solid(&mut core, 0, 800, 600, [255, 0, 0, 255]);
    let id_b = install_solid(&mut core, 1, 1600, 1200, [0, 255, 0, 255]);
    let id_c = install_solid(&mut core, 2, 400, 400, [0, 0, 255, 255]);
    assert_eq!((id_a, id_b, id_c), (1, 2, 3));
    // Asset install for current shows it.
    let cmds = sink.snapshot();
    assert!(
        cmds.iter()
            .rev()
            .find_map(|c| match c {
                RenderCmd::SetScene(s) => Some(s.image),
                _ => None,
            })
            == Some(Some(id_a)),
        "scene should show the current asset: {cmds:?}"
    );
    assert_eq!(core.snapshot().zoom_percent, 100);

    // Zoom/rotate/pan apply to the scene.
    sink.take();
    core.handle(ViewerCommand::ZoomIn);
    let cmds = sink.take();
    assert!(matches!(&cmds[..], [RenderCmd::SetScene(s)] if (s.zoom - 1.1).abs() < 1e-5));
    assert_eq!(core.snapshot().zoom_factor, 1.1);
    core.handle(ViewerCommand::RotateCw);
    assert_eq!(core.snapshot().rotation, 1);
    assert_eq!(core.snapshot().scale_mode, ScaleMode::FitToWindow);
    core.handle(ViewerCommand::PanBy([10.0, -5.0]));
    assert_eq!(core.snapshot().pan, [10.0, -5.0]);
    core.handle(ViewerCommand::PanTo([1.0, 2.0]));
    assert_eq!(core.snapshot().pan, [1.0, 2.0]);

    // Next resets zoom/pan/rotation and shows the cached neighbour immediately.
    sink.take();
    core.handle(ViewerCommand::Next);
    assert_eq!(core.current_index(), 1);
    let snap = core.snapshot();
    assert_eq!(snap.index, 1);
    assert_eq!(snap.position, 2);
    assert_eq!(snap.file_name.as_deref(), Some("b.png"));
    assert_eq!(snap.dimensions, Some([1600, 1200]));
    assert_eq!(snap.zoom_factor, 1.0);
    assert_eq!(snap.pan, [0.0, 0.0]);
    assert_eq!(snap.rotation, 0);
    assert_eq!(snap.zoom_percent, 50); // 1600x1200 fit in 800x600
    let cmds = sink.take();
    assert!(matches!(&cmds[..], [RenderCmd::SetScene(s)] if s.image == Some(2) && s.zoom == 1.0 && s.rotation == 0));

    // Prev / First / Last / Goto wrap correctly and ignore out-of-range Goto.
    core.handle(ViewerCommand::Prev);
    assert_eq!(core.current_index(), 0);
    core.handle(ViewerCommand::Prev);
    assert_eq!(core.current_index(), 2);
    core.handle(ViewerCommand::First);
    assert_eq!(core.current_index(), 0);
    core.handle(ViewerCommand::Last);
    assert_eq!(core.current_index(), 2);
    core.handle(ViewerCommand::Goto(1));
    assert_eq!(core.current_index(), 1);
    core.handle(ViewerCommand::Goto(99));
    assert_eq!(core.current_index(), 1);
    // Goto to the same index is a no-op.
    sink.take();
    core.handle(ViewerCommand::Goto(1));
    assert!(sink.is_empty());

    // Scale mode toggle switches to OriginalSize, resets zoom/pan and updates settings.
    core.handle(ViewerCommand::ZoomIn);
    core.handle(ViewerCommand::PanBy([5.0, 5.0]));
    core.handle(ViewerCommand::ToggleScaleMode);
    let snap = core.snapshot();
    assert_eq!(snap.scale_mode, ScaleMode::OriginalSize);
    assert_eq!(snap.zoom_factor, 1.0);
    assert_eq!(snap.pan, [0.0, 0.0]);
    assert_eq!(snap.zoom_percent, 100, "1:1 is 100% in OriginalSize");
    assert_eq!(core_scale_mode(snap.scale_mode), core.settings.scale_mode);
    core.handle(ViewerCommand::SetScaleMode(ScaleMode::FitToWindow));
    assert_eq!(core.snapshot().scale_mode, ScaleMode::FitToWindow);
    core.handle(ViewerCommand::ResetZoom);
    core.handle(ViewerCommand::ZoomBy(f32::NAN));
    assert_eq!(core.snapshot().zoom_factor, 1.0);

    // Navigation is blocked while a refresh scan is running.
    core.scan = Some(fake_scan(ScanTarget::Refresh {
        anchor: PathBuf::from("C:/test/b.png"),
    }));
    core.handle(ViewerCommand::First);
    assert_eq!(core.current_index(), 1);
    assert!(core.snapshot().refresh_scanning);
    assert!(core.snapshot().scanning);
    core.scan = None;
}

fn fake_scan(target: ScanTarget) -> ScanSession {
    let (_tx, rx) = crossbeam_channel::bounded(1);
    ScanSession {
        generation: 1,
        rx,
        cancel: Arc::new(AtomicBool::new(false)),
        target,
        rows: Vec::new(),
    }
}

#[test]
fn transition_runs_pending_holds_and_finishes_on_event() {
    let mut settings = Settings::default();
    settings.transition_style = CoreTransitionStyle::Fade;
    settings.transition_ms = 300;
    let (mut core, sink) = test_core_with(settings, CanvasMetrics::new(800, 600, 1.0), 2);
    set_files(&mut core, &["a.png", "b.png", "c.png", "d.png"]);
    install_solid(&mut core, 0, 8, 8, [0, 0, 0, 255]);
    install_solid(&mut core, 1, 8, 8, [1, 0, 0, 255]);
    install_solid(&mut core, 2, 8, 8, [2, 0, 0, 255]);
    sink.take();

    // Cached target: SetScene then StartTransition immediately.
    core.handle(ViewerCommand::Next);
    assert_eq!(core.current_index(), 1);
    let cmds = sink.take();
    assert!(
        matches!(
            &cmds[..],
            [RenderCmd::SetScene(scene), RenderCmd::StartTransition(start)]
                if scene.image == Some(2)
                    && start.style == TransitionStyle::Fade
                    && start.from == Some(1)
                    && start.to == Some(2)
                    && start.forward
                    && start.duration_ms == 300
        ),
        "unexpected commands: {cmds:?}"
    );
    let snap = core.snapshot();
    assert!(snap.transition.active && !snap.transition.pending);
    assert_eq!(snap.transition.to, Some(2));
    assert_eq!(snap.transition.from, Some(1));
    assert!(core.next_transition_deadline().is_some());

    // transition_end with a different target id is stale and ignored.
    core.handle(ViewerCommand::RendererEvent {
        name: "transition_end".into(),
        data: serde_json::json!({"to": 99}),
    });
    assert!(core.snapshot().transition.active);
    core.handle(ViewerCommand::RendererEvent {
        name: "transition_end".into(),
        data: serde_json::json!({"to": 2, "style": "fade"}),
    });
    let snap = core.snapshot();
    assert!(!snap.transition.active && !snap.transition.pending);
    assert_eq!(core.next_transition_deadline(), None);

    // Missing target: pending transition holds the outgoing frame, then starts on install.
    sink.take();
    core.handle(ViewerCommand::Goto(3));
    assert_eq!(core.current_index(), 3);
    let snap = core.snapshot();
    assert!(snap.transition.pending && !snap.transition.active);
    assert_eq!(snap.transition.from, Some(2));
    assert_eq!(snap.transition.to, None);
    let cmds = sink.take();
    assert!(
        matches!(&cmds[..], [RenderCmd::SetScene(s)] if s.image == Some(2) && s.source_size == Some([8, 8])),
        "hold scene expected, got {cmds:?}"
    );
    // 1 → 3 on a 4-image list is a two-step tie: forward.
    install_solid(&mut core, 3, 8, 8, [3, 0, 0, 255]);
    let cmds = sink.take();
    assert!(
        matches!(
            &cmds[..],
            [RenderCmd::UploadImage(u), RenderCmd::SetScene(s), RenderCmd::StartTransition(t)]
                if u.id == 4
                    && s.image == Some(4)
                    && t.from == Some(2)
                    && t.to == Some(4)
                    && t.forward
                    && t.duration_ms == 300
        ),
        "install should start the pending transition, got {cmds:?}"
    );
    assert!(core.snapshot().transition.active);

    // A new navigation while running replaces the transition; backward direction is detected.
    sink.take();
    core.handle(ViewerCommand::Goto(2));
    let cmds = sink.take();
    assert!(
        matches!(
            &cmds[..],
            [RenderCmd::SetScene(s), RenderCmd::StartTransition(t)]
                if s.image == Some(3) && t.from == Some(4) && t.to == Some(3) && !t.forward
        ),
        "unexpected commands: {cmds:?}"
    );
}

#[test]
fn transition_minus_one_and_no_style_cancel_behavior() {
    // Default settings: transitions disabled → plain SetScene.
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 2);
    set_files(&mut core, &["a.png", "b.png"]);
    install_solid(&mut core, 0, 8, 8, [0, 0, 0, 255]);
    install_solid(&mut core, 1, 8, 8, [1, 0, 0, 255]);
    sink.take();
    core.handle(ViewerCommand::Next);
    let cmds = sink.take();
    assert!(matches!(&cmds[..], [RenderCmd::SetScene(s)] if s.image == Some(2)), "{cmds:?}");
    assert!(!core.snapshot().transition.active && !core.snapshot().transition.pending);
    assert_eq!(core.next_transition_deadline(), None);

    // SetTransition clamps duration to 50..=2000 ms and updates settings.
    core.handle(ViewerCommand::SetTransition {
        style: TransitionStyle::Random,
        ms: 10,
    });
    assert_eq!(core.transition.duration_ms, 50);
    assert_eq!(core.settings().transition_ms, 50);
    assert_eq!(core.settings().transition_style, CoreTransitionStyle::Random);
    core.handle(ViewerCommand::SetTransition {
        style: TransitionStyle::Push,
        ms: 99_999,
    });
    assert_eq!(core.transition.duration_ms, 2000);
    assert_eq!(core.transition.style, TransitionStyle::Push);
}

#[test]
fn pending_transition_can_be_cancelled_and_orphans_dropped() {
    let mut settings = Settings::default();
    settings.transition_style = CoreTransitionStyle::Ripple;
    settings.transition_ms = 200;
    let (mut core, sink) = test_core_with(settings, CanvasMetrics::new(800, 600, 1.0), 1);
    set_files(&mut core, &["a.png", "b.png", "c.png", "d.png", "e.png", "f.png"]);
    install_solid(&mut core, 0, 8, 8, [0, 0, 0, 255]);
    install_solid(&mut core, 1, 8, 8, [1, 0, 0, 255]);
    sink.take();

    // 0 → 1 runs immediately (from id 1 to id 2).
    core.handle(ViewerCommand::Next);
    assert!(core.snapshot().transition.active);
    // Jump to 3 (no asset): pending from id 2; index 0 is now outside the window and its
    // image is no longer pinned, so it is dropped; the pending outgoing image (id 2) is kept.
    sink.take();
    core.handle(ViewerCommand::Goto(3));
    let snap = core.snapshot();
    assert!(snap.transition.pending);
    assert_eq!(snap.transition.from, Some(2));
    assert!(!core.assets.contains_key(&0), "distant asset evicted");
    let cmds = sink.take();
    assert!(cmds.iter().any(|c| matches!(c, RenderCmd::DropImage(1))), "{cmds:?}");
    assert!(!cmds.iter().any(|c| matches!(c, RenderCmd::DropImage(2))), "pending outgoing image stays: {cmds:?}");
    // CancelPending releases the hold scene and the orphaned outgoing image, then shows the
    // current (background) scene.
    core.handle(ViewerCommand::CancelPending);
    assert!(!core.snapshot().transition.pending);
    let cmds = sink.take();
    assert!(
        cmds.iter().any(|c| matches!(c, RenderCmd::DropImage(2))),
        "released pending outgoing image is dropped: {cmds:?}"
    );
    assert!(matches!(cmds.last(), Some(RenderCmd::SetScene(s)) if s.image.is_none()), "{cmds:?}");
    assert!(!core.assets.contains_key(&2), "unpinned outgoing neighbour was evicted while pinned");
}

#[test]
fn transition_outgoing_image_dropped_when_replaced_outside_window() {
    let mut settings = Settings::default();
    settings.transition_style = CoreTransitionStyle::Fade;
    settings.transition_ms = 200;
    let (mut core, sink) = test_core_with(settings, CanvasMetrics::new(800, 600, 1.0), 1);
    set_files(&mut core, &["a.png", "b.png", "c.png", "d.png"]);
    // Preload the three images with a wide window, then shrink to the test's window of 1.
    core.preload_window = 3;
    install_solid(&mut core, 0, 8, 8, [0, 0, 0, 255]);
    install_solid(&mut core, 1, 8, 8, [1, 0, 0, 255]);
    install_solid(&mut core, 2, 8, 8, [2, 0, 0, 255]);
    core.preload_window = 1;
    sink.take();
    core.handle(ViewerCommand::Next); // 0 → 1, running from 1 to 2
    assert!(core.snapshot().transition.active);
    sink.take();
    core.handle(ViewerCommand::Next); // 1 → 2, replaces transition; index 0 is outside window
    let cmds = sink.take();
    assert!(
        matches!(&cmds[..], [RenderCmd::SetScene(s), RenderCmd::StartTransition(t), RenderCmd::DropImage(1)] if s.image == Some(3) && t.from == Some(2) && t.to == Some(3)),
        "expected new scene/transition then drop of the unpinned old outgoing image, got {cmds:?}"
    );
    assert!(core.snapshot().transition.active);
}

#[test]
fn slideshow_ticks_advance_stop_and_shuffle() {
    let _tile_guard = crate::tiles::TILE_CACHE_TEST_LOCK.lock();
    let (mut core, _sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 2);
    set_files(&mut core, &["a.png", "b.png", "c.png", "d.png"]);
    for (i, rgba) in [[0, 0, 0, 255], [1, 0, 0, 255], [2, 0, 0, 255], [3, 0, 0, 255]]
        .into_iter()
        .enumerate()
    {
        install_solid(&mut core, i, 8, 8, rgba);
    }
    core.slideshow.order_ready = false;
    core.handle(ViewerCommand::Goto(0));
    assert_eq!(core.next_slideshow_deadline(), None, "disabled by default");
    core.handle(ViewerCommand::SetSlideshow(SetSlideshow {
        enabled: true,
        interval_secs: Some(1.0),
        loop_enabled: Some(true),
        random_order: Some(false),
    }));
    let snap = core.snapshot();
    assert!(snap.slideshow.enabled && !snap.slideshow.paused && snap.slideshow.loop_enabled);
    assert_eq!(snap.slideshow.interval_ms, 1000);
    assert!(core.next_slideshow_deadline().is_some());
    assert!(core.settings().auto_switch);
    // Not due yet.
    core.handle(ViewerCommand::SlideshowTick);
    assert_eq!(core.current_index(), 0);
    // Backdate the switch time: advance to 1.
    core.slideshow.last_switch -= Duration::from_secs(5);
    core.handle(ViewerCommand::SlideshowTick);
    assert_eq!(core.current_index(), 1);
    // navigate_to restarts the interval.
    assert!(core.next_slideshow_deadline().unwrap() > Instant::now());
    // Loop disabled: stop at the last image.
    core.handle(ViewerCommand::SetSlideshow(SetSlideshow {
        enabled: true,
        interval_secs: None,
        loop_enabled: Some(false),
        random_order: Some(false),
    }));
    core.handle(ViewerCommand::Goto(3));
    core.slideshow.last_switch -= Duration::from_secs(5);
    core.handle(ViewerCommand::SlideshowTick);
    assert_eq!(core.current_index(), 3);
    assert_eq!(core.next_slideshow_deadline(), None);
    assert!(core.snapshot().slideshow.enabled);
    // Random mode: first tick shuffles and restarts at index 0, order_ready becomes true.
    core.handle(ViewerCommand::SetSlideshow(SetSlideshow {
        enabled: true,
        interval_secs: None,
        loop_enabled: Some(true),
        random_order: Some(true),
    }));
    assert!(!core.slideshow.order_ready);
    core.slideshow.last_switch -= Duration::from_secs(5);
    core.handle(ViewerCommand::SlideshowTick);
    assert_eq!(core.current_index(), 0);
    assert!(core.slideshow.order_ready);
    let mut names: Vec<String> = core
        .files()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["a.png", "b.png", "c.png", "d.png"]);
    assert!(core.snapshot().slideshow.order_ready);
    // Disabling hides the deadline and persists the setting.
    core.handle(ViewerCommand::SetSlideshow(SetSlideshow::enabled(false)));
    assert_eq!(core.next_slideshow_deadline(), None);
    assert!(!core.settings().auto_switch);
}

#[test]
fn animation_ticks_upload_the_next_frame_and_expose_deadlines() {
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core, &["anim.gif", "static.png"]);
    sink.take();
    let frame_px = |tag: u8| {
        let mut px = vec![0u8; 4 * 4 * 4];
        for p in px.chunks_exact_mut(4) {
            p.copy_from_slice(&[tag, 0, 0, 255]);
        }
        px
    };
    let frames = vec![
        AnimationFrame::new(4, 4, frame_px(10), Duration::from_millis(100)),
        AnimationFrame::new(4, 4, frame_px(20), Duration::from_millis(50)),
        AnimationFrame::new(4, 4, frame_px(30), Duration::from_millis(200)),
    ];
    let profile = core.display_profile_for(0);
    core.install_image_data(
        0,
        ImageData::Animated(frames),
        AssetQuality::Full,
        &profile,
        None,
        None,
    )
    .unwrap();
    let cmds = sink.take();
    assert!(
        matches!(&cmds[..], [RenderCmd::UploadImage(u), RenderCmd::SetScene(_)] if u.width == 4 && u.pixels[0] == 10),
        "{cmds:?}"
    );
    let snap = core.snapshot();
    assert_eq!(
        snap.animation,
        Some(AnimationInfo {
            frame: 0,
            frame_count: 3,
            delay_ms: 100,
            playing: true
        })
    );
    let deadline = core.next_animation_deadline().expect("animation deadline");
    assert_eq!(deadline, core.animation.as_ref().unwrap().deadline());
    // Not due yet.
    core.handle(ViewerCommand::AnimationTick);
    assert!(sink.is_empty());
    // 120 ms since frame 0 started: frame 0's 100 ms deadline passed and frame 1 (50 ms)
    // is still current.
    core.animation.as_mut().unwrap().frame_started -= Duration::from_millis(120);
    core.handle(ViewerCommand::AnimationTick);
    let snap = core.snapshot();
    let anim = snap.animation.unwrap();
    assert_eq!((anim.frame, anim.delay_ms), (1, 50));
    let cmds = sink.take();
    assert!(matches!(&cmds[..], [RenderCmd::UploadImage(u)] if u.width == 4 && u.pixels[0] == 20), "{cmds:?}");
    // Long stall: skips frames, resyncs, never spins.
    core.animation.as_mut().unwrap().frame_started -= Duration::from_secs(1);
    core.handle(ViewerCommand::AnimationTick);
    let anim = core.snapshot().animation.unwrap();
    assert_ne!(anim.frame, 1);
    assert!(core.next_animation_deadline().unwrap() > Instant::now());

    // Navigating to a static image stops playback; coming back restarts at frame 0 and
    // re-uploads frame 0 (the shared GPU texture may still show a later frame).
    let static_id = install_solid(&mut core, 1, 4, 4, [9, 9, 9, 255]);
    core.handle(ViewerCommand::Next);
    let snap = core.snapshot();
    assert_eq!(snap.file_name.as_deref(), Some("static.png"));
    assert_eq!(snap.animation, None);
    assert_eq!(core.next_animation_deadline(), None);
    assert_eq!(snap.dimensions, Some([4, 4]));
    sink.take();
    core.handle(ViewerCommand::First);
    let snap = core.snapshot();
    assert_eq!(snap.animation.map(|a| a.frame), Some(0));
    let cmds = sink.take();
    assert!(
        cmds.iter().any(|c| matches!(c, RenderCmd::SetScene(s) if s.image == Some(1)))
            && cmds.iter().any(|c| matches!(c, RenderCmd::UploadImage(u) if u.id == 1 && u.pixels[0] == 10)),
        "frame 0 re-upload on re-entry: {cmds:?}"
    );
    let _ = static_id;
    // An animated asset with a single frame reports no animation / no deadline.
    let profile = core.display_profile_for(0);
    core.install_image_data(
        0,
        ImageData::Animated(vec![AnimationFrame::new(4, 4, vec![5; 64], Duration::from_millis(100))]),
        AssetQuality::Full,
        &profile,
        None,
        None,
    )
    .unwrap();
    assert_eq!(core.snapshot().animation, None);
    assert_eq!(core.next_animation_deadline(), None);
}

fn hdr_buffer(w: u32, h: u32, empty: bool) -> HdrImageBuffer {
    let mut metadata = HdrImageMetadata::from_color_space(siv_core::hdr::types::HdrColorSpace::Rec2020Linear);
    metadata.transfer_function = siv_core::hdr::types::HdrTransferFunction::Pq;
    metadata.reference = siv_core::hdr::types::HdrReference::DisplayReferred;
    metadata.luminance.mastering_max_nits = Some(1000.0);
    metadata.luminance.max_cll_nits = Some(1400.0);
    HdrImageBuffer {
        width: w,
        height: h,
        format: HdrPixelFormat::Rgba32Float,
        color_space: siv_core::hdr::types::HdrColorSpace::Rec2020Linear,
        metadata,
        rgba_f32: Arc::new(if empty {
            Vec::new()
        } else {
            vec![0.125; (w * h * 4) as usize]
        }),
    }
}

#[test]
fn hdr_image_maps_to_hdr_upload_and_exposure_drives_tone_map() {
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core, &["pic.hdr"]);
    sink.take();
    let profile = core.display_profile_for(0);
    let data = ImageData::Hdr {
        hdr: Box::new(hdr_buffer(6, 4, false)),
        fallback: solid(6, 4, [10, 20, 30, 255]),
    };
    core.install_image_data(0, data.clone(), AssetQuality::Full, &profile, None, None)
        .unwrap();
    let cmds = sink.take();
    assert!(
        matches!(
            &cmds[..],
            [RenderCmd::UploadImage(img), RenderCmd::UploadHdrImage(hdr), RenderCmd::SetScene(scene)]
                if img.width == 6
                    && hdr.width == 6
                    && hdr.height == 4
                    && hdr.pixels.len() == 6 * 4 * 4
                    && hdr.color_space == siv_render::HdrColorSpace::Rec2020Linear
                    && hdr.transfer == siv_render::HdrTransfer::Pq
                    && hdr.reference == siv_render::HdrReference::DisplayReferred
                    && !hdr.sdr_grade_clamp
                    && scene.image == Some(1)
        ),
        "unexpected hdr commands: {cmds:?}"
    );
    let snap = core.snapshot();
    assert_eq!(snap.depth, Some(PixelDepth::Float32));
    assert_eq!(snap.dimensions, Some([6, 4]));
    assert!(snap.hdr.active && !snap.hdr.deferred);
    assert_eq!(snap.hdr.output_mode, HdrOutputMode::SdrToneMapped);
    assert_eq!(snap.hdr.peak_nits, Some(1400.0));
    assert_eq!(snap.hdr.transfer, Some("PQ"));
    assert_eq!(snap.hdr.exposure_ev, 0.0);

    // ±0.5 EV steps re-send only SetToneMap.
    core.handle(ViewerCommand::ExposureUp);
    let cmds = sink.take();
    assert!(
        matches!(&cmds[..], [RenderCmd::SetToneMap(t)] if (t.exposure_ev - 0.5).abs() < 1e-6 && t.sdr_white_nits == 203.0 && t.max_display_nits == 1000.0),
        "{cmds:?}"
    );
    assert_eq!(core.snapshot().hdr.exposure_ev, 0.5);
    assert_eq!(core.settings().hdr_exposure_ev_sdr, 0.5);
    core.handle(ViewerCommand::ExposureDown);
    core.handle(ViewerCommand::ExposureDown);
    assert_eq!(core.snapshot().hdr.exposure_ev, -0.5);
    for _ in 0..40 {
        core.handle(ViewerCommand::ExposureUp);
    }
    assert_eq!(core.snapshot().hdr.exposure_ev, EXPOSURE_MAX_EV);
    for _ in 0..80 {
        core.handle(ViewerCommand::ExposureDown);
    }
    assert_eq!(core.snapshot().hdr.exposure_ev, EXPOSURE_MIN_EV);

    // Deferred HDR (empty float plane) shows the SDR fallback and marks HDR deferred.
    let deferred = ImageData::Hdr {
        hdr: Box::new(hdr_buffer(6, 4, true)),
        fallback: solid(6, 4, [10, 20, 30, 255]),
    };
    core.install_image_data(0, deferred, AssetQuality::Full, &profile, None, None)
        .unwrap();
    let cmds = sink.take();
    assert!(cmds.iter().any(|c| matches!(c, RenderCmd::UploadImage(_))));
    assert!(!cmds.iter().any(|c| matches!(c, RenderCmd::UploadHdrImage(_))));
    let snap = core.snapshot();
    assert!(!snap.hdr.active && snap.hdr.deferred);
    assert_eq!(snap.depth, Some(PixelDepth::EightBit));
}

#[test]
fn preview_results_refine_and_full_result_becomes_ready() {
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core, &["a.raw"]);
    sink.take();
    let profile = core.display_profile_for(0);
    let key = source_key_for_path(&core.files[0].path);
    let make_preview = |stage: PreviewStage, w: u32, h: u32| PreviewResult {
        index: 0,
        decode_profile: profile.clone(),
        source_key: key,
        preview_bundle: PreviewBundle::from_planes(stage, Some(solid(w, h, [200, 100, 50, 255])), None),
        error: None,
        cpu_demosaic_ms: None,
        raw_bootstrap_osd: None,
        sdr_texture_tag: None,
    };
    // Initial preview installs instantly as a Preview asset.
    core.handle_preview_result(make_preview(PreviewStage::Initial, 8, 8));
    let snap = core.snapshot();
    assert_eq!(snap.quality, Some(AssetQuality::Preview));
    assert_eq!(snap.loading.stage, LoadingStage::Preview);
    assert!(snap.loading.refining);
    assert_eq!(snap.dimensions, Some([8, 8]));
    let cmds = sink.take();
    assert!(
        matches!(&cmds[..], [RenderCmd::UploadImage(u), RenderCmd::SetScene(s)] if u.id == 1 && u.width == 8 && s.image == Some(1) && s.source_size == Some([8, 8])),
        "{cmds:?}"
    );
    // Refined preview upgrades pixels + logical dimensions.
    core.handle_preview_result(make_preview(PreviewStage::Refined, 16, 16));
    let snap = core.snapshot();
    assert_eq!(snap.dimensions, Some([16, 16]));
    assert_eq!(snap.quality, Some(AssetQuality::Preview));
    assert!(snap.loading.refining);
    let cmds = sink.take();
    assert!(
        cmds.iter().any(|c| matches!(c, RenderCmd::UploadImage(u) if u.width == 16))
            && cmds.iter().any(|c| matches!(c, RenderCmd::SetScene(s) if s.source_size == Some([16, 16]))),
        "{cmds:?}"
    );
    // Full result: full-quality asset replaces the preview, clears the refining flag.
    let full = LoadResult {
        index: 0,
        decode_profile: profile.clone(),
        source_key: key,
        result: Ok(ImageData::Static(solid(16, 16, [1, 2, 3, 255]))),
        preview_bundle: PreviewBundle::initial(),
        ultra_hdr_capacity_sensitive: false,
        sdr_fallback_is_placeholder: false,
        target_hdr_capacity: 1.0,
        raw_osd: None,
        psd_osd: None,
        uploaded_planes: None,
        device_id: None,
        staged_gpu_plane_upload: false,
    };
    core.handle_load_result(full);
    let snap = core.snapshot();
    assert_eq!(snap.quality, Some(AssetQuality::Full));
    assert_eq!(snap.loading.stage, LoadingStage::Ready);
    assert!(!snap.loading.refining);
    assert!(!snap.loading.failed);
    assert_eq!(snap.error, None);
    let cmds = sink.take();
    assert!(
        matches!(&cmds[..], [RenderCmd::UploadImage(u), RenderCmd::SetScene(s)] if u.id == 1 && u.width == 16 && s.image == Some(1)),
        "{cmds:?}"
    );
    // A full static texture is never downgraded by a later preview.
    core.handle_preview_result(make_preview(PreviewStage::Refined, 8, 8));
    let snap = core.snapshot();
    assert_eq!(snap.dimensions, Some([16, 16]));
    assert!(sink.is_empty());
}

#[test]
fn failed_current_load_reports_error_and_navigation_retries() {
    let (mut core, _sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core, &["broken.png", "ok.png"]);
    let profile = core.display_profile_for(0);
    let key = source_key_for_path(&core.files[0].path);
    core.handle_load_result(LoadResult {
        index: 0,
        decode_profile: profile.clone(),
        source_key: key,
        result: Err(siv_core::loader::DecodeError::Message("unsupported image".into())),
        preview_bundle: PreviewBundle::initial(),
        ultra_hdr_capacity_sensitive: false,
        sdr_fallback_is_placeholder: false,
        target_hdr_capacity: 1.0,
        raw_osd: None,
        psd_osd: None,
        uploaded_planes: None,
        device_id: None,
        staged_gpu_plane_upload: false,
    });
    let snap = core.snapshot();
    assert_eq!(snap.loading.stage, LoadingStage::Failed);
    assert!(snap.loading.failed);
    assert_eq!(snap.error.as_deref(), Some("unsupported image"));
    assert_eq!(snap.loading.loading, false);
}

#[test]
fn memory_budget_evicts_farthest_neighbours_but_keeps_current() {
    let sink = RecordingSink::new_arc();
    let budgets = PreloadBudgets {
        forward_bytes: 1 << 20,
        backward_bytes: 1 << 20,
        cache_bytes: 10_000,
    };
    let mut core = ViewerCore::new(
        ViewerConfig::new(sink.clone(), noop_wake(), CanvasMetrics::new(800, 600, 1.0), Settings::default())
            .with_preload_window(3)
            .with_budgets(budgets),
    );
    set_files(&mut core, &["0.png", "1.png", "2.png", "3.png", "4.png", "5.png"]);
    core.preload_window = 5; // keep all indices inside the window so only the byte budget evicts
    core.budgets.cache_bytes = 1_000_000;
    // 40x40 RGBA = 6400 bytes raw (pixel source) + 6400 bytes premultiplied upload = 12 800
    // accounted bytes per asset; six assets = 76 800 bytes.
    const ASSET_BYTES: usize = 12_800;
    let id0 = install_solid(&mut core, 0, 40, 40, [0, 0, 0, 255]);
    for i in 1..=5usize {
        install_solid(&mut core, i, 40, 40, [i as u8, 0, 0, 255]);
    }
    assert_eq!(core.assets.len(), 6);
    assert_eq!(core.snapshot().cached_bytes, ASSET_BYTES * 6);
    sink.take();
    // Budget for two assets: farthest neighbours are evicted first (distance, then LRU).
    core.budgets.cache_bytes = (ASSET_BYTES * 2 + 100) as u64;
    core.evict_for_memory_budget();
    let dropped: Vec<u64> = sink
        .take()
        .iter()
        .filter_map(|c| match c {
            RenderCmd::DropImage(id) => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(dropped, vec![4, 3, 5, 2], "farthest/LRU first, ids 4,3,5,2");
    let snap = core.snapshot();
    assert_eq!(snap.cached_assets, 2);
    assert_eq!(snap.cached_bytes, ASSET_BYTES * 2);
    assert!(core.assets.contains_key(&0) && core.assets.contains_key(&5));
    assert_eq!(core.assets.get(&0).unwrap().id, id0);
    // The current image is always retained even if it alone exceeds the budget.
    core.budgets.cache_bytes = 100;
    core.evict_for_memory_budget();
    let snap = core.snapshot();
    assert_eq!(snap.cached_assets, 1);
    assert!(core.assets.contains_key(&0));
    let dropped: Vec<u64> = sink
        .take()
        .iter()
        .filter_map(|c| match c {
            RenderCmd::DropImage(id) => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(dropped, vec![6]);
}

#[test]
fn renderer_ready_resends_background_tone_map_uploads_and_scene() {
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 1);
    set_files(&mut core, &["a.png", "b.png"]);
    install_solid(&mut core, 0, 8, 8, [1, 2, 3, 255]);
    install_solid(&mut core, 1, 8, 8, [4, 5, 6, 255]);
    sink.take();
    core.handle(ViewerCommand::RendererEvent {
        name: "renderer_ready".into(),
        data: serde_json::json!({"renderer": "test", "width": 1024, "height": 768, "scale": 2.0}),
    });
    assert_eq!(core.canvas_metrics(), CanvasMetrics::new(1024, 768, 2.0));
    let cmds = sink.take();
    assert!(matches!(&cmds[0], RenderCmd::SetBackground(_)));
    assert!(matches!(&cmds[1], RenderCmd::SetToneMap(_)));
    let uploads = cmds.iter().filter(|c| matches!(c, RenderCmd::UploadImage(_))).count();
    assert_eq!(uploads, 2, "both resident images are re-uploaded: {cmds:?}");
    assert!(matches!(cmds.last(), Some(RenderCmd::SetScene(s)) if s.image == Some(1)));
}

#[test]
fn quality_setting_changes_bump_profile_and_clear_images() {
    let _tile_guard = crate::tiles::TILE_CACHE_TEST_LOCK.lock();
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 1);
    set_files(&mut core, &["a.raw"]);
    install_solid(&mut core, 0, 8, 8, [1, 2, 3, 255]);
    sink.take();
    let epoch_before = core.loader.profile_epoch();
    core.handle(ViewerCommand::SetRawHighQuality(true));
    assert!(core.settings().raw_high_quality);
    assert!(core.loader.profile_epoch() > epoch_before);
    assert!(core.assets.is_empty());
    let cmds = sink.take();
    assert!(matches!(&cmds[0], RenderCmd::ClearImages));
    assert!(cmds.iter().any(|c| matches!(c, RenderCmd::SetScene(s) if s.image.is_none())));
    // Setting the same value again is a no-op.
    let epoch = core.loader.profile_epoch();
    core.handle(ViewerCommand::SetRawHighQuality(true));
    assert_eq!(core.loader.profile_epoch(), epoch);
    // PSD strategy + RAW demosaic mode behave the same way.
    core.handle(ViewerCommand::SetPsdHiddenLayerStrategy(
        PsdHiddenLayerStrategy::ShowAllLayers,
    ));
    assert!(core.loader.profile_epoch() > epoch);
    assert_eq!(
        core.settings().psd_hidden_layer_strategy,
        PsdHiddenLayerStrategy::ShowAllLayers
    );
    core.handle(ViewerCommand::SetRawDemosaicMode(RawDemosaicMode::Cpu));
    assert_eq!(core.settings().raw_demosaic_mode, RawDemosaicMode::Cpu);
    core.handle(ViewerCommand::SetHdrGainMapSdrDisplay(
        HdrGainMapSdrDisplayMode::HdrToneMapped,
    ));
    assert_eq!(
        core.settings().hdr_gain_map_sdr_display,
        HdrGainMapSdrDisplayMode::HdrToneMapped
    );
}

struct FakeTiledSource {
    w: u32,
    h: u32,
}

impl TiledImageSource for FakeTiledSource {
    fn width(&self) -> u32 {
        self.w
    }

    fn height(&self) -> u32 {
        self.h
    }

    fn extract_tile(&self, _x: u32, _y: u32, w: u32, h: u32) -> Arc<Vec<u8>> {
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for px in pixels.chunks_exact_mut(4) {
            px.copy_from_slice(&[0x42, 0, 0, 255]);
        }
        Arc::new(pixels)
    }

    fn generate_preview(&self, max_w: u32, max_h: u32) -> (u32, u32, Vec<u8>) {
        let (w, h) = (max_w.min(self.w), max_h.min(self.h));
        (w, h, vec![0u8; (w * h * 4) as usize])
    }

    fn full_pixels(&self) -> Option<Arc<Vec<u8>>> {
        None
    }
}

#[test]
fn tiled_image_requests_visible_tiles_and_uploads_tile_results() {
    let _tile_guard = crate::tiles::TILE_CACHE_TEST_LOCK.lock();
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core, &["big.png"]);
    sink.take();
    let profile = core.display_profile_for(0);
    let source: Arc<dyn TiledImageSource> = Arc::new(FakeTiledSource { w: 2048, h: 1024 });
    let preview = PreviewBundle::initial().with_sdr(solid(32, 16, [7, 8, 9, 255]));
    core.install_image_data(
        0,
        ImageData::Tiled(source),
        AssetQuality::Full,
        &profile,
        Some(&preview),
        Some(PreviewStage::Initial),
    )
    .unwrap();
    let snap = core.snapshot();
    assert_eq!(snap.dimensions, Some([2048, 1024]));
    assert_eq!(snap.quality, Some(AssetQuality::Full));
    assert_eq!(snap.loading.stage, LoadingStage::Ready);
    let tiles = core.tiles.as_ref().expect("tile state");
    // 2048x1024 → 512 px tiles → 4x2 grid; fit-to-window shows all 8 tiles.
    assert_eq!((tiles.cols, tiles.rows, tiles.tile_size), (4, 2, 512));
    assert_eq!(tiles.visible.len(), 8);
    assert_eq!(tiles.pending.len(), 8, "all visible tiles requested");
    // Pixel inspector on a tiled image: the source is cheap and per-pixel sampling reads the
    // CPU tile cache; nothing is resident yet, so samples are None and availability is false.
    assert_eq!(snap.image_mode, Some(ImageMode::Tiled));
    assert!(!snap.pixel_source_available);
    let tile_pixels = core.pixel_source().expect("tile pixel source");
    assert_eq!(tile_pixels.dimensions(), (2048, 1024));
    assert_eq!(tile_pixels.sample(0, 0), None);
    assert_eq!(tile_pixels.sample(2047, 1023), None);
    let cmds = sink.take();
    assert!(
        matches!(
            &cmds[..],
            [RenderCmd::UploadImage(u), RenderCmd::SetScene(s)]
                if u.width == 32 && s.image == Some(1) && s.source_size == Some([2048, 1024])
        ),
        "{cmds:?}"
    );

    // The loader's tile workers decode the fake source and insert into PIXEL_CACHE; the
    // controller gates each TileResult and pushes UploadTile.
    let start = Instant::now();
    loop {
        core.pump();
        if core.tiles.as_ref().is_some_and(|t| t.uploaded.len() == 8) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "tile timeout: {:?}",
            core.tiles.as_ref().map(|t| (t.pending.len(), t.failed.len(), t.uploaded.len()))
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let tiles = core.tiles.as_ref().unwrap();
    assert!(tiles.pending.is_empty() && tiles.failed.is_empty());
    // Every tile is resident in the CPU cache: pixel inspection is now fully available.
    assert!(core.snapshot().pixel_source_available);
    let tile_pixels = core.pixel_source().unwrap();
    assert_eq!(tile_pixels.sample(0, 0), Some(Pixel::new(0x42, 0, 0, 255)));
    assert_eq!(tile_pixels.sample(2047, 1023), Some(Pixel::new(0x42, 0, 0, 255)));
    assert_eq!(tile_pixels.sample(2048, 0), None);
    let region = tile_pixels.extract_region(510, 0, 514, 2);
    assert_eq!((region.width, region.height), (4, 2));
    assert!(region.pixels.iter().all(|p| *p == [0x42, 0, 0, 255]));
    let cmds = sink.take();
    let uploads: Vec<_> = cmds
        .iter()
        .filter_map(|c| match c {
            RenderCmd::UploadTile(t) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(uploads.len(), 8, "{cmds:?}");
    let mut seen = HashSet::new();
    for t in &uploads {
        assert_eq!((t.tile_size, t.width, t.height), (512, 512, 512));
        assert_eq!(t.pixels.len(), 512 * 512 * 4);
        assert_eq!(&t.pixels[0..4], &[0x42, 0, 0, 255], "tile pixels premultiplied");
        assert_eq!(t.id, 1);
        seen.insert((t.col, t.row));
    }
    for row in 0..2 {
        for col in 0..4 {
            assert!(seen.contains(&(col, row)), "missing tile ({col},{row})");
        }
    }

    // Zooming in shrinks the visible tile set; every visible tile is already uploaded, so
    // nothing new is requested or uploaded.
    core.handle(ViewerCommand::ZoomBy(16.0));
    let tiles = core.tiles.as_ref().unwrap();
    assert!(
        !tiles.visible.is_empty() && tiles.visible.len() < 8,
        "visible after zoom: {:?}",
        tiles.visible
    );
    assert!(tiles.pending.is_empty());
    let cmds = sink.take();
    assert!(matches!(cmds.last(), Some(RenderCmd::SetScene(s)) if s.source_size == Some([2048, 1024])));
    assert!(!cmds.iter().any(|c| matches!(c, RenderCmd::UploadTile(_))));

    // Refined HQ preview for the tiled image replaces the preview texture (DropImage +
    // UploadImage) and restarts tile loading.
    let key = source_key_for_path(&core.files[0].path);
    let refined = PreviewResult {
        index: 0,
        decode_profile: profile.clone(),
        source_key: key,
        preview_bundle: PreviewBundle::refined().with_sdr(solid(64, 32, [1, 2, 3, 255])),
        error: None,
        cpu_demosaic_ms: None,
        raw_bootstrap_osd: None,
        sdr_texture_tag: None,
    };
    core.handle_preview_result(refined);
    let cmds = sink.take();
    assert!(
        matches!(&cmds[..2], [RenderCmd::DropImage(1), RenderCmd::UploadImage(u)] if u.id == 1 && u.width == 64),
        "{cmds:?}"
    );
    assert!(core.tiles.as_ref().is_some_and(|t| t.uploaded.is_empty() && !t.pending.is_empty()));
    // The refined preview cleared the CPU tile cache: the earlier pixel source is stale
    // (returns None) and availability drops until the tiles are decoded again.
    assert_eq!(tile_pixels.sample(0, 0), None);
    assert!(!core.snapshot().pixel_source_available);
}

#[test]
fn cancel_pending_cancels_only_a_pending_transition() {
    let mut settings = Settings::default();
    settings.transition_style = CoreTransitionStyle::Slide;
    settings.transition_ms = 300;
    let (mut core, sink) = test_core_with(settings, CanvasMetrics::new(800, 600, 1.0), 2);
    set_files(&mut core, &["a.png", "b.png", "c.png"]);
    let id_a = install_solid(&mut core, 0, 8, 8, [1, 2, 3, 255]);
    sink.take();
    // Target 1 has no asset: pending transition holds image 1.
    core.handle(ViewerCommand::Next);
    assert!(core.snapshot().transition.pending);
    assert_eq!(core.snapshot().transition.from, Some(id_a));
    core.handle(ViewerCommand::CancelPending);
    let snap = core.snapshot();
    assert!(!snap.transition.pending && !snap.transition.active);
    let cmds = sink.take();
    // Hold scene was replaced by the current (empty) scene.
    assert!(matches!(cmds.last(), Some(RenderCmd::SetScene(s)) if s.image.is_none()), "{cmds:?}");
    // Cancelling again is a no-op.
    core.handle(ViewerCommand::CancelPending);
    assert!(sink.is_empty());
}


// ---------------------------------------------------------------------------------------------
// Round 2: pixel source, RAW/PSD info, GPU job lifecycle, ZoomAt, RemoveFile/FilesChanged
// ---------------------------------------------------------------------------------------------

fn raw_osd_video(output_w: u32, output_h: u32) -> RawOsdInfo {
    RawOsdInfo {
        sensor_size: (16, 12),
        embedded_preview: Some((8, 6)),
        render_pixels: RawRenderPixels::HqBootstrap {
            width: output_w,
            height: output_h,
        },
        demosaic_backend: Some(RawDemosaicBackend::Video),
        cpu_demosaic_ms: None,
        gpu_extract_ms: Some(7),
        gpu_demosaic_ms: None,
    }
}

fn load_result_for(
    core: &ViewerCore,
    idx: usize,
    result: Result<ImageData, siv_core::loader::DecodeError>,
    raw_osd: Option<RawOsdInfo>,
    psd_osd: Option<PsdOsdInfo>,
) -> LoadResult {
    LoadResult {
        index: idx,
        decode_profile: core.display_profile_for(idx),
        source_key: source_key_for_path(&core.files[idx].path),
        result,
        preview_bundle: PreviewBundle::refined(),
        ultra_hdr_capacity_sensitive: false,
        sdr_fallback_is_placeholder: false,
        target_hdr_capacity: 1.0,
        raw_osd,
        psd_osd,
        uploaded_planes: None,
        device_id: None,
        staged_gpu_plane_upload: false,
    }
}

#[test]
fn pixel_source_samples_static_assets_and_follows_animation_frames() {
    let (mut core, _sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    assert!(core.pixel_source().is_none());
    assert!(!core.pixel_source_available());
    set_files(&mut core, &["a.png"]);
    let _ = install_solid(&mut core, 0, 2, 2, [10, 20, 30, 128]);
    let snap = core.snapshot();
    assert!(snap.pixel_source_available);
    assert_eq!(snap.image_mode, Some(ImageMode::Static));
    assert_eq!(snap.file_size, Some(1000));
    let src = core.pixel_source().expect("pixel source");
    assert_eq!(src.dimensions(), (2, 2));
    // Straight RGBA8: NOT premultiplied by the upload path (upload bytes are [5, 10, 15, 128]).
    assert_eq!(src.sample(0, 0), Some(Pixel::new(10, 20, 30, 128)));
    assert_eq!(src.sample(1, 1), Some(Pixel::new(10, 20, 30, 128)));
    assert_eq!(src.sample(2, 0), None);
    assert_eq!(src.sample(0, 2), None);
    let grid = src.extract_region(0, 0, 2, 1);
    assert_eq!((grid.x0, grid.y0, grid.width, grid.height), (0, 0, 2, 1));
    assert_eq!(grid.pixels, vec![[10, 20, 30, 128], [10, 20, 30, 128]]);
    // Out-of-bounds pixels are zero-filled by extract_region.
    let clipped = src.extract_region(1, 1, 3, 3);
    assert_eq!((clipped.width, clipped.height), (2, 2));
    assert_eq!(clipped.pixels[0], [10, 20, 30, 128]);
    assert_eq!(clipped.pixels[1], [0, 0, 0, 0]);

    // Animation: the pixel source follows the displayed frame.
    let frame_px = |tag: u8| {
        let mut px = vec![0u8; 4 * 4 * 4];
        for p in px.chunks_exact_mut(4) {
            p.copy_from_slice(&[tag, 0, 0, 255]);
        }
        px
    };
    let frames = vec![
        AnimationFrame::new(4, 4, frame_px(10), Duration::from_millis(100)),
        AnimationFrame::new(4, 4, frame_px(20), Duration::from_millis(100)),
    ];
    let profile = core.display_profile_for(0);
    core.install_image_data(0, ImageData::Animated(frames), AssetQuality::Full, &profile, None, None)
        .unwrap();
    assert_eq!(core.snapshot().image_mode, Some(ImageMode::Animated));
    assert!(core.pixel_source_available());
    assert_eq!(
        core.pixel_source().unwrap().sample(1, 1),
        Some(Pixel::new(10, 0, 0, 255))
    );
    core.animation.as_mut().unwrap().frame_started -= Duration::from_millis(120);
    core.handle(ViewerCommand::AnimationTick);
    assert_eq!(core.snapshot().animation.unwrap().frame, 1);
    assert_eq!(
        core.pixel_source().unwrap().sample(1, 1),
        Some(Pixel::new(20, 0, 0, 255))
    );
}

#[test]
fn hdr_asset_uses_sdr_fallback_pixels_and_reports_hdr_mode() {
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core, &["pic.hdr"]);
    sink.take();
    let profile = core.display_profile_for(0);
    let data = ImageData::Hdr {
        hdr: Box::new(hdr_buffer(6, 4, false)),
        fallback: solid(6, 4, [10, 20, 30, 200]),
    };
    core.install_image_data(0, data, AssetQuality::Full, &profile, None, None)
        .unwrap();
    let snap = core.snapshot();
    assert_eq!(snap.image_mode, Some(ImageMode::Hdr));
    assert_eq!(snap.depth, Some(PixelDepth::Float32));
    assert!(snap.pixel_source_available);
    let src = core.pixel_source().expect("HDR SDR fallback pixels");
    assert_eq!(src.dimensions(), (6, 4));
    assert_eq!(src.sample(0, 0), Some(Pixel::new(10, 20, 30, 200)));
}

#[test]
fn raw_gpu_job_lifecycle_submits_completes_resubmits_and_drops() {
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core, &["pic.raw", "other.png"]);
    sink.take();
    let hdr = deferred_buffer(16, 12, hdr_metadata_with(Some(raw_source(16, 12)), None));
    let fallback = solid(8, 6, [9, 8, 7, 255]);
    let result = load_result_for(
        &core,
        0,
        Ok(ImageData::Hdr {
            hdr: Box::new(hdr),
            fallback,
        }),
        Some(raw_osd_video(8, 6)),
        None,
    );
    core.handle_load_result(result);

    // [UploadImage(fallback), SubmitJob(RawDemosaic), SetScene]
    let cmds = sink.take();
    assert_eq!(cmds.len(), 3, "{cmds:?}");
    assert!(
        matches!(&cmds[0], RenderCmd::UploadImage(u) if u.id == 1 && u.width == 8 && u.height == 6),
        "{cmds:?}"
    );
    match &cmds[1] {
        RenderCmd::SubmitJob(GpuJob::RawDemosaic(job)) => {
            assert_eq!(job.output, 1);
            assert_eq!((job.width, job.height), (16, 12));
            assert_eq!(job.raw_pixels.len(), 16 * 12);
            assert_eq!(job.bayer_pattern, [0, 1, 1, 2]);
            assert_eq!(job.black_level, [0.0; 4]);
        }
        other => panic!("RawDemosaic job expected, got {other:?}"),
    }
    assert!(
        matches!(&cmds[2], RenderCmd::SetScene(s) if s.image == Some(1) && s.source_size == Some([16, 12])),
        "{cmds:?}"
    );

    let snap = core.snapshot();
    assert_eq!(snap.image_mode, Some(ImageMode::Hdr));
    assert!(!snap.hdr.active && snap.hdr.deferred && snap.hdr.compose_pending);
    assert_eq!(snap.hdr.compose_error, None);
    assert_eq!(snap.depth, Some(PixelDepth::EightBit));
    assert!(snap.pixel_source_available);
    // Bootstrap preview pixels back the inspector until the job finishes; their dimensions
    // (8x6) can be smaller than the logical 16x12 layout size.
    assert_eq!(snap.dimensions, Some([16, 12]));
    let src = core.pixel_source().unwrap();
    assert_eq!(src.dimensions(), (8, 6));
    assert_eq!(src.sample(0, 0), Some(Pixel::new(9, 8, 7, 255)));
    let raw = snap.raw_info.clone().expect("raw info");
    assert_eq!(
        raw,
        RawInfo {
            camera: None,
            iso: None,
            exposure_time: None,
            aperture: None,
            focal_length: None,
            sensor_size: Some([16, 12]),
            embedded_preview: Some([8, 6]),
            output_size: Some([8, 6]),
            render_kind: RawRenderKind::HqBootstrap,
            demosaic_path: RawDemosaicPath::GpuPending,
            cpu_demosaic_ms: None,
            gpu_extract_ms: Some(7),
            gpu_demosaic_ms: None,
            load_ms: None,
            gpu_job_pending: true,
            gpu_job_error: None,
        }
    );
    assert_eq!(snap.psd_info, None);

    // job_done → HDR plane live; SDR fallback re-uploaded so transitions keep a texture.
    sink.take();
    core.handle(ViewerCommand::RendererEvent {
        name: "job_done".into(),
        data: serde_json::json!({"image": 1, "kind": "raw_demosaic", "width": 16, "height": 12, "hdr": true}),
    });
    let cmds = sink.take();
    assert_eq!(cmds.len(), 2, "{cmds:?}");
    assert!(matches!(&cmds[0], RenderCmd::UploadImage(u) if u.id == 1 && u.width == 8));
    assert!(matches!(&cmds[1], RenderCmd::SetScene(s) if s.image == Some(1)));
    let snap = core.snapshot();
    assert!(snap.hdr.active && !snap.hdr.deferred && !snap.hdr.compose_pending);
    assert_eq!(snap.depth, Some(PixelDepth::Float32));
    let raw = snap.raw_info.unwrap();
    assert_eq!(raw.demosaic_path, RawDemosaicPath::Gpu);
    assert!(!raw.gpu_job_pending);
    assert!(raw.gpu_demosaic_ms.is_some(), "GPU job round-trip time recorded");
    assert_eq!(raw.render_kind, RawRenderKind::HqBootstrap);
    assert!(core.assets.get(&0).unwrap().gpu_job.as_ref().unwrap().done);

    // renderer_ready re-uploads and re-submits the job (its output lived on the old device).
    sink.take();
    core.handle(ViewerCommand::RendererEvent {
        name: "renderer_ready".into(),
        data: serde_json::json!({"renderer": "test", "width": 800, "height": 600, "scale": 1.0}),
    });
    let cmds = sink.take();
    let submitted = cmds
        .iter()
        .filter(|c| matches!(c, RenderCmd::SubmitJob(GpuJob::RawDemosaic(job)) if job.output == 1))
        .count();
    assert_eq!(submitted, 1, "job re-submitted after renderer_ready: {cmds:?}");
    assert!(cmds.iter().any(|c| matches!(c, RenderCmd::UploadImage(u) if u.id == 1)));
    assert!(matches!(cmds.last(), Some(RenderCmd::SetScene(s)) if s.image == Some(1)));

    // Removing the file drops its GPU image (and with it any queued/re-registered job).
    sink.take();
    core.handle(ViewerCommand::RemoveFile(PathBuf::from("C:/test/pic.raw")));
    let cmds = sink.take();
    assert!(
        cmds.iter().any(|c| matches!(c, RenderCmd::DropImage(1))),
        "removed asset must be dropped: {cmds:?}"
    );
    let snap = core.snapshot();
    assert_eq!(snap.file_name.as_deref(), Some("other.png"));
    assert_eq!(snap.raw_info, None);
    assert!(core.pixel_source().is_none());
    assert!(!snap.pixel_source_available);

    // A stale job_done for the dropped id is ignored.
    core.handle(ViewerCommand::RendererEvent {
        name: "job_done".into(),
        data: serde_json::json!({"image": 1, "kind": "raw_demosaic", "width": 16, "height": 12, "hdr": true}),
    });
    assert!(core.pixel_source().is_none());

    // Stale job events for an unknown image id are ignored too.
    sink.take();
    core.handle(ViewerCommand::RendererEvent {
        name: "job_failed".into(),
        data: serde_json::json!({"image": 999, "kind": "raw_demosaic", "reason": "too_large"}),
    });
    assert!(sink.is_empty());
}

#[test]
fn raw_gpu_job_failure_falls_back_to_cpu_libraw_and_installs_full_develop() {
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core, &["bad.raw", "b.png"]);
    sink.take();
    let hdr = deferred_buffer(16, 12, hdr_metadata_with(Some(raw_source(16, 12)), None));
    let result = load_result_for(
        &core,
        0,
        Ok(ImageData::Hdr {
            hdr: Box::new(hdr),
            fallback: solid(8, 6, [9, 8, 7, 255]),
        }),
        Some(raw_osd_video(8, 6)),
        None,
    );
    core.handle_load_result(result);
    sink.take();

    // GPU demosaic job rejected → index marked for CPU, CPU retry requested, fallback stays.
    core.handle(ViewerCommand::RendererEvent {
        name: "job_failed".into(),
        data: serde_json::json!({"image": 1, "kind": "raw_demosaic", "reason": "too_large"}),
    });
    let snap = core.snapshot();
    assert!(snap.hdr.deferred && !snap.hdr.active && !snap.hdr.compose_pending);
    assert_eq!(snap.hdr.compose_error.as_deref(), Some("too_large"));
    assert_eq!(snap.depth, Some(PixelDepth::EightBit));
    let raw = snap.raw_info.clone().unwrap();
    assert_eq!(raw.demosaic_path, RawDemosaicPath::GpuFailedFallbackCpu);
    assert_eq!(raw.gpu_job_error.as_deref(), Some("too_large"));
    assert!(!raw.gpu_job_pending);
    assert!(core.gpu_demosaic_failed.contains(&0));
    assert_eq!(core.display_requirements(0).raw_demosaic_mode, RawDemosaicMode::Cpu);
    assert!(
        core.load_requested_at.contains_key(&0),
        "CPU retry requested from the loader"
    );
    // The fallback scene is re-sent.
    let cmds = sink.take();
    assert!(matches!(cmds.last(), Some(RenderCmd::SetScene(s)) if s.image == Some(1)));
    // renderer_ready must not resubmit the failed job.
    core.handle(ViewerCommand::RendererEvent {
        name: "renderer_ready".into(),
        data: serde_json::json!({"renderer": "test", "width": 800, "height": 600, "scale": 1.0}),
    });
    assert!(!sink.take().iter().any(|c| matches!(c, RenderCmd::SubmitJob(_))));

    // CPU LibRaw result arrives (profile Cpu matches the per-index override) → full HDR plane.
    let mut cpu_hdr = HdrImageBuffer {
        width: 16,
        height: 12,
        format: HdrPixelFormat::Rgba32Float,
        color_space: siv_core::hdr::types::HdrColorSpace::LinearSrgb,
        metadata: hdr_metadata_with(None, None),
        rgba_f32: Arc::new(vec![0.25; 16 * 12 * 4]),
    };
    cpu_hdr.metadata.reference = siv_core::hdr::types::HdrReference::SceneLinear;
    let osd = RawOsdInfo {
        sensor_size: (16, 12),
        embedded_preview: Some((8, 6)),
        render_pixels: RawRenderPixels::FullDevelop {
            width: 16,
            height: 12,
        },
        demosaic_backend: Some(RawDemosaicBackend::Host),
        cpu_demosaic_ms: Some(42),
        gpu_extract_ms: None,
        gpu_demosaic_ms: None,
    };
    sink.take();
    let cpu_result = load_result_for(
        &core,
        0,
        Ok(ImageData::Hdr {
            hdr: Box::new(cpu_hdr),
            fallback: solid(16, 12, [1, 2, 3, 255]),
        }),
        Some(osd),
        None,
    );
    core.handle_load_result(cpu_result);
    let snap = core.snapshot();
    let raw = snap.raw_info.expect("raw info after CPU retry");
    assert_eq!(raw.demosaic_path, RawDemosaicPath::Cpu);
    assert_eq!(raw.render_kind, RawRenderKind::FullDevelop);
    assert_eq!(raw.output_size, Some([16, 12]));
    assert_eq!(raw.cpu_demosaic_ms, Some(42));
    assert_eq!(raw.gpu_job_error, None);
    assert!(snap.hdr.active && !snap.hdr.deferred);
    assert_eq!(snap.depth, Some(PixelDepth::Float32));
    let cmds = sink.take();
    assert!(cmds.iter().any(|c| matches!(c, RenderCmd::UploadHdrImage(h) if h.id == 1 && h.width == 16)));
}

#[test]
fn gain_map_compose_job_lifecycle_done_and_failure_fallback() {
    // --- success: gain map job submitted from iso_deferred, job_done makes the HDR plane live.
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core, &["ultra.jpg"]);
    sink.take();
    let hdr = deferred_buffer(4, 2, hdr_metadata_with(None, Some(iso_source(4, 2, 2, 1))));
    let result = load_result_for(
        &core,
        0,
        Ok(ImageData::Hdr {
            hdr: Box::new(hdr),
            fallback: solid(4, 2, [100, 150, 200, 255]),
        }),
        None,
        None,
    );
    core.handle_load_result(result);
    let cmds = sink.take();
    assert_eq!(cmds.len(), 3, "{cmds:?}");
    assert!(matches!(&cmds[0], RenderCmd::UploadImage(u) if u.id == 1 && u.width == 4));
    match &cmds[1] {
        RenderCmd::SubmitJob(GpuJob::GainMapCompose(job)) => {
            assert_eq!(job.output, 1);
            assert_eq!((job.width, job.height), (4, 2));
            assert_eq!(job.sdr_pixels.len(), 4 * 2 * 4);
            assert_eq!((job.gain_width, job.gain_height), (2, 1));
            assert_eq!(job.gain_pixels.len(), 2 * 1 * 4);
            assert_eq!(job.gain_map_max, [2.5, 1.5, 1.0]);
            assert_eq!(job.hdr_capacity_min, 1.0);
            assert_eq!(job.hdr_capacity_max, 4.0);
            let expected_target = 1000.0 / 203.0;
            assert!(
                (job.target_hdr_capacity - expected_target).abs() < 1e-4,
                "target capacity {}",
                job.target_hdr_capacity
            );
        }
        other => panic!("GainMapCompose job expected, got {other:?}"),
    }
    assert!(matches!(&cmds[2], RenderCmd::SetScene(s) if s.image == Some(1)));

    let snap = core.snapshot();
    assert_eq!(snap.image_mode, Some(ImageMode::Hdr));
    assert!(!snap.hdr.active && snap.hdr.deferred && snap.hdr.compose_pending);
    assert_eq!(snap.depth, Some(PixelDepth::EightBit));
    assert_eq!(snap.raw_info, None);
    // Baseline SDR plane backs the pixel inspector (straight RGBA8).
    assert_eq!(
        core.pixel_source().unwrap().sample(0, 0),
        Some(Pixel::new(100, 150, 200, 255))
    );

    sink.take();
    core.handle(ViewerCommand::RendererEvent {
        name: "job_done".into(),
        data: serde_json::json!({"image": 1, "kind": "gain_map_compose", "width": 4, "height": 2, "hdr": true}),
    });
    let cmds = sink.take();
    assert!(matches!(&cmds[..], [RenderCmd::UploadImage(_), RenderCmd::SetScene(s)] if s.image == Some(1)), "{cmds:?}");
    let snap = core.snapshot();
    assert!(snap.hdr.active && !snap.hdr.deferred && !snap.hdr.compose_pending);
    assert_eq!(snap.depth, Some(PixelDepth::Float32));

    // --- failure: keep the SDR baseline, record the error, never resubmit on renderer_ready.
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core, &["ultra.jpg"]);
    sink.take();
    let hdr = deferred_buffer(4, 2, hdr_metadata_with(None, Some(iso_source(4, 2, 2, 1))));
    let result = load_result_for(
        &core,
        0,
        Ok(ImageData::Hdr {
            hdr: Box::new(hdr),
            fallback: solid(4, 2, [100, 150, 200, 255]),
        }),
        None,
        None,
    );
    core.handle_load_result(result);
    sink.take();
    core.handle(ViewerCommand::RendererEvent {
        name: "job_failed".into(),
        data: serde_json::json!({"image": 1, "kind": "gain_map_compose", "reason": "size_mismatch"}),
    });
    let snap = core.snapshot();
    assert!(!snap.hdr.active && snap.hdr.deferred && !snap.hdr.compose_pending);
    assert_eq!(snap.hdr.compose_error.as_deref(), Some("size_mismatch"));
    assert_eq!(snap.depth, Some(PixelDepth::EightBit));
    assert!(!core.loader.is_loading(0), "gain-map failures do not trigger a loader retry");
    let cmds = sink.take();
    assert!(matches!(cmds.last(), Some(RenderCmd::SetScene(s)) if s.image == Some(1)));
    core.handle(ViewerCommand::RendererEvent {
        name: "renderer_ready".into(),
        data: serde_json::json!({"renderer": "test", "width": 800, "height": 600, "scale": 1.0}),
    });
    let cmds = sink.take();
    assert!(!cmds.iter().any(|c| matches!(c, RenderCmd::SubmitJob(_))), "{cmds:?}");
    assert!(cmds.iter().any(|c| matches!(c, RenderCmd::UploadImage(u) if u.id == 1)));
}

#[test]
fn psd_info_maps_osd_probe_and_layer_blend_job_paths() {
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core, &["doc.psd"]);
    core.psd_probes.insert(
        PathBuf::from("C:/test/doc.psd"),
        PsdFileProbe {
            layer_count: 3,
            visible_layer_count: 2,
            color_mode: Some("RGB"),
            depth_bits: 8,
            channels: Some(3),
            is_psb: false,
        },
    );
    let result = load_result_for(
        &core,
        0,
        Ok(ImageData::Static(solid(8, 4, [10, 20, 30, 255]))),
        None,
        Some(PsdOsdInfo::p25a_layer_comp(Some("Comp 1".to_string()))),
    );
    core.handle_load_result(result);
    let snap = core.snapshot();
    assert_eq!(snap.image_mode, Some(ImageMode::Static));
    assert_eq!(snap.file_size, Some(1000));
    assert_eq!(snap.file_modified_unix, Some(1_700_000_000));
    assert_eq!(snap.raw_info, None);
    assert_eq!(
        snap.psd_info,
        Some(PsdInfo {
            stage: "P2.5a",
            stage_detail: "layer_comp",
            compat_reveal: true,
            comp_name: Some("Comp 1".to_string()),
            reveal_root: None,
            transfer_uncertain: false,
            blend_path: PsdBlendPath::Cpu,
            layer_count: Some(3),
            visible_layer_count: Some(2),
            color_mode: Some("RGB"),
            depth_bits: Some(8),
            channels: Some(3),
            is_psb: false,
            load_ms: None,
            gpu_job_error: None,
        })
    );

    // Synthetic PSD layer-blend job: job_done flips blend_path to GPU and re-shows the scene
    // (no SDR re-upload — the job output is an SDR image registered under the asset id).
    let now = Instant::now();
    core.assets.get_mut(&0).unwrap().gpu_job = Some(GpuJobState {
        kind: GpuJobKind::PsdLayerBlend,
        job: GpuJob::PsdLayerBlend(PsdLayerBlendJob::new(1, 8, 4)),
        submitted_at: now,
        done: false,
        failed_reason: None,
    });
    sink.take();
    core.handle(ViewerCommand::RendererEvent {
        name: "job_done".into(),
        data: serde_json::json!({"image": 1, "kind": "psd_layer_blend", "width": 8, "height": 4, "hdr": false}),
    });
    let snap = core.snapshot();
    let psd = snap.psd_info.clone().unwrap();
    assert_eq!(psd.blend_path, PsdBlendPath::Gpu);
    assert_eq!(psd.gpu_job_error, None);
    assert_eq!(snap.depth, Some(PixelDepth::EightBit));
    let cmds = sink.take();
    assert!(matches!(&cmds[..], [RenderCmd::SetScene(s)] if s.image == Some(1)), "{cmds:?}");

    // Failure: blend_path falls back to CPU with the job error recorded.
    core.handle(ViewerCommand::RendererEvent {
        name: "job_failed".into(),
        data: serde_json::json!({"image": 1, "kind": "psd_layer_blend", "reason": "clip_group_missing"}),
    });
    let snap = core.snapshot();
    let psd = snap.psd_info.unwrap();
    assert_eq!(psd.blend_path, PsdBlendPath::Cpu);
    assert_eq!(psd.gpu_job_error.as_deref(), Some("clip_group_missing"));
    assert_eq!(psd.stage, "P2.5a");

    // P2 strict stage mapping without probe data.
    let (mut core2, _sink2) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core2, &["flat.psd"]);
    let result = load_result_for(
        &core2,
        0,
        Ok(ImageData::Static(solid(8, 4, [1, 2, 3, 255]))),
        None,
        Some(PsdOsdInfo::p2_strict()),
    );
    core2.handle_load_result(result);
    let psd = core2.snapshot().psd_info.unwrap();
    assert_eq!((psd.stage, psd.stage_detail), ("P2", "strict"));
    assert!(!psd.compat_reveal);
    assert_eq!(psd.blend_path, PsdBlendPath::Cpu);
    assert_eq!(psd.layer_count, None);
    assert_eq!(psd.color_mode, None);
    assert!(!psd.is_psb);
}

#[test]
fn zoom_at_command_adjusts_pan_and_remove_file_navigates() {
    let _tile_guard = crate::tiles::TILE_CACHE_TEST_LOCK.lock();
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 2);
    set_files(&mut core, &["a.png", "b.png", "c.png", "d.png"]);
    let id_a = install_solid(&mut core, 0, 1600, 1200, [0, 0, 0, 255]);
    let id_b = install_solid(&mut core, 1, 8, 8, [1, 0, 0, 255]);
    let id_c = install_solid(&mut core, 2, 8, 8, [2, 0, 0, 255]);
    let id_d = install_solid(&mut core, 3, 8, 8, [3, 0, 0, 255]);
    assert_eq!((id_a, id_b, id_c, id_d), (1, 2, 3, 4));

    // ZoomAt: 2x about physical pointer (560, 140) from the untouched fit view.
    sink.take();
    core.handle(ViewerCommand::ZoomAt {
        factor: 2.0,
        pointer: [560.0, 140.0],
    });
    let snap = core.snapshot();
    assert!((snap.zoom_factor - 2.0).abs() < 1e-5);
    assert!(
        (snap.pan[0] + 160.0).abs() < 1e-3 && (snap.pan[1] - 160.0).abs() < 1e-3,
        "pan {:?}",
        snap.pan
    );
    assert_eq!(snap.zoom_percent, 100, "fit 0.5 × zoom 2 = 100%");
    let cmds = sink.take();
    assert!(
        matches!(cmds.last(), Some(RenderCmd::SetScene(s)) if (s.zoom - 2.0).abs() < 1e-5 && (s.pan[0] + 160.0).abs() < 1e-3 && (s.pan[1] - 160.0).abs() < 1e-3),
        "{cmds:?}"
    );
    // ZoomAt clamps to the mode maximum (20x physical pixels → zoom factor 40 here).
    core.handle(ViewerCommand::ZoomAt {
        factor: 1e6,
        pointer: [560.0, 140.0],
    });
    assert!((core.snapshot().zoom_factor - 40.0).abs() < 1e-3);
    assert_eq!(core.snapshot().zoom_percent, 2000);
    // Invalid input does nothing.
    sink.take();
    core.handle(ViewerCommand::ZoomAt {
        factor: f32::NAN,
        pointer: [1.0, 2.0],
    });
    assert!(sink.is_empty());
    core.handle(ViewerCommand::ResetZoom);
    assert_eq!(core.snapshot().zoom_factor, 1.0);

    // --- RemoveFile: non-current removal keeps the current file and view, drops its image.
    core.handle(ViewerCommand::Goto(1)); // current = b.png
    assert_eq!(core.snapshot().file_name.as_deref(), Some("b.png"));
    core.handle(ViewerCommand::RotateCw);
    core.handle(ViewerCommand::PanBy([5.0, -4.0]));
    let before = core.snapshot();
    sink.take();
    core.handle(ViewerCommand::RemoveFile(PathBuf::from("C:/test/c.png")));
    let snap = core.snapshot();
    assert_eq!(snap.count, 3);
    assert_eq!(snap.index, 1);
    assert_eq!(snap.file_name.as_deref(), Some("b.png"));
    assert_eq!(snap.rotation, before.rotation);
    assert_eq!(snap.pan, before.pan);
    assert_eq!(snap.zoom_factor, before.zoom_factor);
    let mut keys: Vec<usize> = core.assets.keys().copied().collect();
    keys.sort_unstable();
    assert_eq!(keys, vec![0, 1, 2]);
    assert_eq!(core.assets.get(&0).unwrap().id, id_a);
    assert_eq!(core.assets.get(&1).unwrap().id, id_b);
    assert_eq!(core.assets.get(&2).unwrap().id, id_d, "d.png remapped from 3 to 2");
    let cmds = sink.take();
    assert!(cmds.iter().any(|c| matches!(c, RenderCmd::DropImage(id) if *id == id_c)), "removed c.png dropped: {cmds:?}");
    assert!(!cmds.iter().any(|c| matches!(c, RenderCmd::DropImage(id) if *id == id_d)));
    assert!(
        cmds.iter().any(|c| matches!(c, RenderCmd::SetScene(s) if s.image == Some(id_b) && s.rotation == before.rotation && s.pan == before.pan)),
        "{cmds:?}"
    );
    assert_eq!(core.snapshot().file_size, Some(1001));

    // --- Removing the current file advances to the next file (d.png) and resets the view.
    sink.take();
    core.handle(ViewerCommand::RemoveFile(PathBuf::from("C:/test/b.png")));
    let snap = core.snapshot();
    assert_eq!(snap.count, 2);
    assert_eq!(snap.index, 1);
    assert_eq!(snap.position, 2);
    assert_eq!(snap.file_name.as_deref(), Some("d.png"));
    assert_eq!(snap.rotation, 0);
    assert_eq!(snap.pan, [0.0, 0.0]);
    assert_eq!(snap.zoom_factor, 1.0);
    let cmds = sink.take();
    assert!(cmds.iter().any(|c| matches!(c, RenderCmd::DropImage(id) if *id == id_b)));
    let last_scene = cmds.iter().rev().find_map(|c| match c {
        RenderCmd::SetScene(s) => Some(s.image),
        _ => None,
    });
    assert_eq!(last_scene, Some(Some(id_d)), "{cmds:?}");

    // --- Removing the last file falls back to the previous one (a.png).
    core.handle(ViewerCommand::RemoveFile(PathBuf::from("C:/test/d.png")));
    let snap = core.snapshot();
    assert_eq!(snap.count, 1);
    assert_eq!(snap.index, 0);
    assert_eq!(snap.file_name.as_deref(), Some("a.png"));

    // --- Removing the final file clears caches/GPU images and shows the background.
    sink.take();
    core.handle(ViewerCommand::RemoveFile(PathBuf::from("C:/test/a.png")));
    let snap = core.snapshot();
    assert_eq!(snap.count, 0);
    assert_eq!(snap.file_name, None);
    assert_eq!(snap.index, 0);
    assert_eq!(snap.position, 0);
    assert_eq!(snap.cached_assets, 0);
    assert_eq!(snap.image_mode, None);
    assert!(!snap.pixel_source_available);
    let cmds = sink.take();
    assert!(cmds.iter().any(|c| matches!(c, RenderCmd::ClearImages)), "{cmds:?}");
    assert!(matches!(cmds.last(), Some(RenderCmd::SetScene(s)) if s.image.is_none()));

    // Unknown path is a no-op.
    core.handle(ViewerCommand::RemoveFile(PathBuf::from("C:/test/nope.png")));
    assert!(sink.is_empty());

    // SelectIndex is an alias of Goto.
    set_files(&mut core, &["a.png", "x.png", "c.png"]);
    install_solid(&mut core, 2, 8, 8, [5, 5, 5, 255]);
    core.handle(ViewerCommand::SelectIndex(2));
    assert_eq!(core.current_index(), 2);
}

#[test]
fn files_changed_clears_failures_and_retries_current() {
    let (mut core, _sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 1);
    set_files(&mut core, &["x.png", "y.png"]);
    core.failed.insert(0, "boom".to_string());
    core.failed.insert(1, "broken".to_string());
    core.error_message = Some("boom".to_string());
    assert!(core.loader.in_flight_profile(0).is_none());
    core.handle(ViewerCommand::FilesChanged);
    let snap = core.snapshot();
    assert_eq!(snap.error, None);
    assert!(!snap.loading.failed);
    assert!(core.failed.is_empty());
    assert_eq!(core.error_message, None);
    // The current image is requested again now that its failed mark is gone. (The fake
    // path is rejected immediately by the loader, so observe the request timestamp rather
    // than the in-flight registration.)
    assert!(core.load_requested_at.contains_key(&0));
    // A failed file is not re-requested while its failed mark exists (regression guard).
    let (mut core2, _sink2) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 0);
    set_files(&mut core2, &["x.png"]);
    core2.failed.insert(0, "boom".to_string());
    assert!(!core2.schedule_preloads(true));
    assert!(!core2.loader.is_loading(0));
}

#[test]
fn update_settings_applies_decode_profile_transition_preload_and_tone_map() {
    let _tile_guard = crate::tiles::TILE_CACHE_TEST_LOCK.lock();
    let (mut core, sink) = test_core_with(Settings::default(), CanvasMetrics::new(800, 600, 1.0), 1);
    set_files(&mut core, &["a.raw"]);
    install_solid(&mut core, 0, 8, 8, [1, 2, 3, 255]);
    sink.take();
    let epoch_before = core.loader.profile_epoch();
    let old_scale_mode = core.settings().scale_mode;
    let old_auto_switch = core.settings().auto_switch;

    let mut doc = core.settings().clone();
    doc.font_size = 20.0; // app-owned field: stored, nothing else
    doc.transition_style = CoreTransitionStyle::Slide;
    doc.transition_ms = 5; // clamped to the minimum
    doc.preload = !core.settings().preload;
    doc.hdr_sdr_white_nits = 250.0;
    doc.hdr_max_display_nits = 800.0;
    core.handle(ViewerCommand::UpdateSettings(Box::new(doc.clone())));
    assert_eq!(core.settings().font_size, 20.0);
    assert_eq!(core.settings().transition_style, CoreTransitionStyle::Slide);
    assert_eq!(core.settings().transition_ms, crate::transition::TRANSITION_MS_MIN);
    assert_eq!(core.settings().hdr_sdr_white_nits, 250.0);
    assert_eq!(core.settings().hdr_max_display_nits, 800.0);
    assert_eq!(core.settings().preload, doc.preload);
    assert_eq!(core.loader.profile_epoch(), epoch_before, "passive doc edits must not reload");
    let cmds = sink.take();
    assert!(
        cmds.iter().any(|c| matches!(c, RenderCmd::SetToneMap(t)
            if (t.sdr_white_nits - 250.0).abs() < 1e-6 && (t.max_display_nits - 800.0).abs() < 1e-6)),
        "{cmds:?}"
    );
    assert!(!cmds.iter().any(|c| matches!(c, RenderCmd::ClearImages)), "no reload for passive edits");
    assert_eq!(core.transition.style, crate::transition::render_transition_style(CoreTransitionStyle::Slide));
    assert_eq!(core.transition.duration_ms, crate::transition::TRANSITION_MS_MIN);

    // The same document again is a no-op.
    sink.take();
    core.handle(ViewerCommand::UpdateSettings(Box::new(doc.clone())));
    assert!(sink.take().is_empty());

    // Decode-profile fields invalidate the profile and reload the current image.
    let mut doc2 = doc.clone();
    doc2.raw_high_quality = !doc.raw_high_quality;
    core.handle(ViewerCommand::UpdateSettings(Box::new(doc2)));
    assert!(core.loader.profile_epoch() > epoch_before);
    assert!(core.assets.is_empty());
    let cmds = sink.take();
    assert!(matches!(cmds.first(), Some(RenderCmd::ClearImages)), "{cmds:?}");
    // PSD strategy / demosaic / gain-map fields behave the same way.
    let epoch = core.loader.profile_epoch();
    let mut doc3 = doc.clone();
    doc3.psd_hidden_layer_strategy = PsdHiddenLayerStrategy::ShowAllLayers;
    core.handle(ViewerCommand::UpdateSettings(Box::new(doc3)));
    assert!(core.loader.profile_epoch() > epoch);
    let mut doc4 = doc.clone();
    doc4.hdr_gain_map_sdr_display = HdrGainMapSdrDisplayMode::HdrToneMapped;
    core.handle(ViewerCommand::UpdateSettings(Box::new(doc4)));
    assert_eq!(
        core.settings().hdr_gain_map_sdr_display,
        HdrGainMapSdrDisplayMode::HdrToneMapped
    );

    // Core-owned fields keep the controller's live values when the document carries
    // stale copies (a settings edit racing SetScaleMode / the slideshow).
    let mut stale = doc.clone();
    stale.scale_mode = match old_scale_mode {
        siv_core::settings::ScaleMode::FitToWindow => siv_core::settings::ScaleMode::OriginalSize,
        siv_core::settings::ScaleMode::OriginalSize => siv_core::settings::ScaleMode::FitToWindow,
    };
    stale.auto_switch = !old_auto_switch;
    core.handle(ViewerCommand::UpdateSettings(Box::new(stale)));
    assert_eq!(core.settings().scale_mode, old_scale_mode);
    assert_eq!(core.settings().auto_switch, old_auto_switch);
}
