# Viewer controller contract (`siv-viewer` ↔ app)

Status: round 1 (headless controller). GPL-3.0-only.

`crates/siv-viewer` is the headless port of upstream's non-UI app logic
(`src/app/image_management/**`, `src/app/input/actions.rs`, `src/app/preload.rs`, the state parts of
`src/app/rendering/**`). It has no egui / NSH dependencies. It owns the file list, navigation, loader
orchestration glue, result gating, image cache + GPU upload queueing, preview refinement, preload and
memory budgets, HDR tone-map state, tiled-image requests, animation playback, slideshow state, view
transform and the transition state machine.

The app owns layout, input mapping, dialogs/OSD rendering, persistence and all signals. The GPU
renderer owns the actual uploads/animation (see `docs/CONTRACT-render.md`).

## Threading model

| Thread | Work |
|---|---|
| Engine thread (app task) | `ViewerCore::new`, `handle`, `pump`, `snapshot`. Cheap, non-blocking: no decoding, no image file reads, no GPU work. |
| Scanner pool (`siv_core::scanner`) | Directory walk; sends `ScanMessage::Batch/Done` to the controller and calls `ViewerConfig::wake`. |
| Loader pools (`siv_core::loader::ImageLoader`) | Decoding, HQ refinement, tile extraction; sends `LoaderOutput` to the controller and calls `wake` (through `ImageLoader::set_output_wake`, a minimal public wrapper added in siv-core). |
| NSH render thread | Drains `CanvasBridge` → `RenderCmd`s, uploads textures within its per-frame budget, draws, emits events. |

`ViewerCore` is `Send` and meant to live behind a mutex in the engine thread's state. The GPU view's
`on_native_event` forwards renderer events as `ViewerCommand::RendererEvent`.

```rust
use std::sync::Arc;
use siv_viewer::*;

let bridge = CanvasBridge::new();
let sink = Arc::new(bridge.clone());               // real render sink
let wake = Arc::new(move || app.wake_engine());    // called from worker threads
let mut core = ViewerCore::new(
    ViewerConfig::new(sink, wake, CanvasMetrics::new(1920, 1080, 1.0), settings)
        .with_preload_window(2),
);

// Engine-thread task (woken by `wake` / timers):
core.handle(ViewerCommand::OpenFolder { path: dir.into(), recursive: false });
let changed = core.pump();                         // drain scan/loader channels, gate, upload, advance
let snap = core.snapshot();                        // push into signals
// schedule timers:
//   core.next_slideshow_deadline() / next_animation_deadline() / next_transition_deadline()

// GPU view event: core.handle(ViewerCommand::RendererEvent { name: ev.name, data: ev.data });
```

## Configuration — `ViewerConfig`

| Field | Meaning |
|---|---|
| `sink: Arc<dyn RenderSink>` | Where `RenderCmd`s go. `CanvasBridge` implements `RenderSink`; tests use `RecordingSink` (records commands in order). |
| `wake: Arc<dyn Fn() + Send + Sync>` | Worker→engine wake callback (scanner + loader). Must be cheap and thread-safe. |
| `canvas: CanvasMetrics { physical_width, physical_height, scale_factor }` | GPU view size in physical pixels + pixels-per-point (non-finite / ≤ 0 scale is sanitised to 1.0). |
| `settings: siv_core::settings::Settings` | Initial settings. The controller keeps its own copy and mirrors view / transition / slideshow / HDR-EV / quality fields back into it (`core.settings()` for persistence). |
| `preload_window: usize` | Neighbour preload radius each way; 0 → `PREFETCH_WINDOW_DISTANCE` (2). |
| `budgets: Option<PreloadBudgets>` | Forward/backward preload byte budgets + asset cache byte budget; `None` derives them from system RAM (`PreloadBudgets::from_system`, upstream `compute_preload_budgets`). |
| `cache_budget_bytes: Option<u64>` | Overrides `budgets.cache_bytes`. |

Helpers: `ViewerConfig::new(sink, wake, canvas, settings)`, `ViewerConfig::with_bridge(bridge, wake, canvas, settings)`,
`.with_preload_window(n)`, `.with_budgets(b)`, `.with_cache_budget_bytes(bytes)`; `noop_wake()` for tests.

`ViewerCore::new` queues `SetBackground(DEFAULT_BACKGROUND)` and `SetToneMap(..)` on the sink.

## Commands — `ViewerCommand`

All are cheap/non-blocking; state and queued `RenderCmd`s update synchronously in `handle`. Based on
upstream `src/app/input/actions.rs`, `src/app/input/wheel.rs` and `src/app/image_management/navigation.rs`.

| Command | Behaviour |
|---|---|
| `OpenFolder { path, recursive }` | Cancels any scan/loads, clears list, caches, error and GPU images (`ClearImages`), resets zoom/pan/rotation, starts a background scan on the scanner pool, shows the first batch's first file immediately, sorts + remaps when the scan completes. Paired RAW/PSD+JPEG filtering uses the settings. |
| `OpenFile(path)` | Immediately shows a single-item list with `path` (clears caches, resets view) and starts loading it; scans `path.parent()` in the background and, when done, replaces the list keeping `path` current (cache remapped by path) if present. |
| `Refresh` | Rescans the current folder. During the scan navigation is ignored and the current image/view stay; at `Done` the list is replaced, state is remapped by path, the current file (anchor) and view transform (zoom/pan/rotation/scale mode) are kept; if the anchor vanished it starts at index 0 with a reset view; if the list became empty, caches/GPU images are cleared. |
| `Next` / `Prev` | Wrap around; ignored during a refresh scan, when empty, or when only one file. |
| `First` / `Last` / `Goto(usize)` | 0-based index; out of range ignored; same index ignored. |
| `ZoomIn` / `ZoomOut` | Multiply zoom factor by ×1.1 / ÷1.1, clamped to `[ZOOM_FACTOR_MIN, max_zoom_factor(mode)]`. |
| `ZoomBy(factor)` | Same clamp; non-finite / ≤ 0 ignored. |
| `ResetZoom` | zoom = 1, pan = 0 (keeps scale mode). |
| `ToggleScaleMode` / `SetScaleMode(mode)` | Switches FitToWindow ↔ OriginalSize, resets zoom/pan, keeps rotation. Mirrors `settings.scale_mode`. |
| `PanBy([dx,dy])` / `PanTo([x,y])` | Logical points from the canvas centre (+x right, +y down). |
| `RotateCw` / `RotateCcw` | 90° quarter turn; pan rotates with the image and is rescaled for fit-scale/aspect changes (upstream `apply_rotation_with_tracking`). |
| `ExposureUp` / `ExposureDown` | HDR EV ±0.5, clamped [-8, +8]; queues `SetToneMap`, updates loader tone settings + `settings.hdr_exposure_ev_sdr`. |
| `SetTransition { style, ms }` | Style + duration for later navigations; `ms` clamped to **50..=2000**; mirrors settings. |
| `SetSlideshow(SetSlideshow { enabled, interval_secs, loop_enabled, random_order })` | Enable/disable/pause, interval (clamp 0.5–3600 s), loop, random order. Enabling or changing resets the interval timer; changing random clears the shuffled order. Mirrors settings. |
| `SetPreload(bool)` | Enables/disables neighbour preloading (current image always loads). |
| `SetRawHighQuality(bool)`, `SetRawDemosaicMode(..)`, `SetPsdHiddenLayerStrategy(..)`, `SetHdrGainMapSdrDisplay(..)` | Change a decode-profile setting: bumps the loader profile epoch, cancels in-flight work, clears all cached/GPU images, keeps the current index/view and reloads current + neighbours. No-op when unchanged. |
| `Resize(CanvasMetrics)` | Updates canvas metrics; recomputes zoom% and re-requests visible tiles. No `SetScene` needed (the renderer uses its own frame size). |
| `AnimationTick` | Advances the animation when `now >= next_animation_deadline()`; re-uploads the current frame under the same `ImageId`. |
| `SlideshowTick` | Runs the slideshow step when due: next image, shuffle-to-first (random), or stop (loop off at the last image). |
| `TransitionTick` | Fallback: finishes a running transition past `duration + 250 ms grace` if no `transition_end` arrived, and starts a pending transition whose target is ready. |
| `CancelPending` | Cancels a *pending* (not yet started) transition (hold scene restored), flushes queued tile requests + pending tile markers, and cancels in-flight neighbour loads other than the current index. A running GPU transition is left to finish. |
| `RendererEvent { name, data }` | See "Renderer events". |

## `pump()` and timer deadlines

`pump(&mut self) -> bool` never blocks. It:

1. drains scan messages (batches → list; `Done` → sort/remap/refresh finish),
2. drains up to 128 loader outputs (`Image` / `Preview` / `Tile` / `Refined`) and gates/installs them,
3. starts a pending transition if its target became ready,
4. kicks neighbour preloads after the current image is installed and idle,
5. computes the visible tiles for the current view, uploads cached tiles directly and requests
   missing ones from the loader (max 32 requests per call).

It returns `true` when anything changed since the last `pump`/`snapshot` cycle (including commands
handled via `handle`). Call it from the engine-thread task woken by `wake` and timers.

Deadline methods (absolute `std::time::Instant`; schedule the timer for now + remaining):

- `next_animation_deadline()` — current frame's display end; `None` for static/single-frame images.
- `next_slideshow_deadline()` — next auto-advance; `None` when disabled/paused/stopped.
- `next_transition_deadline()` — nominal transition end + 250 ms grace.

## Snapshot — `ViewerSnapshot`

Plain data, cheap clone; no timers inside. Fields:

- `file_name: Option<String>`, `file_path: Option<PathBuf>`, `index: usize` (0-based), `position: usize`
  (1-based, 0 when empty), `count: usize`.
- `zoom_percent: u32` — physical pixels per image pixel × 100 (upstream OSD formula
  `effective_scale * pixels_per_point * 100`; see deviations). Fit mode = fit × zoom; OriginalSize =
  physical ratio (100% = 1:1 at any scale factor).
- `zoom_factor: f32`, `scale_mode: ScaleMode` (renderer enum), `rotation: u8` (0..=3), `pan: [f32; 2]`.
- `dimensions: Option<[u32; 2]>` — logical full-document size of the current image.
- `depth: Option<PixelDepth>` — `EightBit` (RGBA8 SDR / tiles) or `Float32` (HDR plane active).
- `quality: Option<AssetQuality>` — `Full` (from `LoaderOutput::Image`) or `Preview` (bootstrap/HQ preview).
- `loading: LoadingInfo { stage, loading, failed, refining }` with
  `LoadingStage::{Idle, Scanning, Loading, Preview, Ready, Failed}`:
  - `Scanning`: no files yet and a scan is running; `Loading`: current load in flight, no asset yet;
  - `Preview`: a preview asset is shown and/or a refinement is pending (`refining`);
  - `Ready`: full asset installed; `Failed`: current load failed (text in `error`).
- `hdr: HdrInfo { output_mode, active, deferred, exposure_ev, sdr_white_nits, max_display_nits, peak_nits, transfer, color_space }`.
  `output_mode` is always `HdrOutputMode::SdrToneMapped` this round (native HDR false). `active` =
  current image has an HDR float plane uploaded; `deferred` = HDR data present but not displayable
  (deferred gain map / RAW GPU compose / HDR tiles) and the SDR fallback is shown.
- `animation: Option<AnimationInfo { frame, frame_count, delay_ms, playing }>` — only for multi-frame
  animations.
- `slideshow: SlideshowInfo { enabled, paused, interval_ms, random, loop_enabled, order_ready }`.
- `transition: TransitionInfo { active, pending, style, from, to, forward, duration_ms }`.
- `scanning: bool`, `refresh_scanning: bool`, `preload_enabled: bool`.
- `cached_assets: usize`, `cached_bytes: usize` (accounted CPU/GPU payload bytes of installed assets).
- `error: Option<String>` — current load/decode error text.

## Render command flows (`RenderCmd` queues)

- **Install image** (`LoaderOutput::Image`): `UploadImage` (premultiplied sRGB RGBA8,
  `c' = round(c·a/255)`; opaque unchanged) — for HDR images first `UploadImage` (SDR fallback) then
  `UploadHdrImage`; then, when the index is current, `SetScene`. Assets preloaded for neighbours are
  uploaded immediately (no `SetScene`).
- **Scene**: `Scene { image: current asset id, scale_mode, zoom = zoom_factor, pan, rotation,
  filter: Linear, source_size: Some(dimensions) }`. `source_size` is always the logical full size so
  previews and tiled images are laid out at document resolution.
- **Navigation** (cache hit): `SetScene`; with a transition style + an outgoing image:
  `SetScene` then `StartTransition { style, from: outgoing id, to: new id, forward, duration_ms }`.
- **Navigation** (target not loaded, outgoing image exists): old frame held via
  `SetScene { image: Some(outgoing id), source_size: Some(old dims) }`; transition is *pending*; when
  the target installs: `UploadImage/Hdr`, `SetScene(new)`, `StartTransition` (if style ≠ None and the
  target is transition-ready).
- **Zoom/pan/rotate/reset/mode**: `SetScene` only.
- **Transition end**: on `transition_end` (or fallback tick) state → Idle; any pinned outgoing image
  that was evicted meanwhile is dropped with `DropImage`; distant cache eviction runs.
- **Eviction / size limits**: `DropImage(id)` (never for the current image; images pinned by a
  transition are dropped when the transition ends).
- **Cancel a running transition on the renderer**: there is no cancel command, so the controller
  pushes `StartTransition { style: None, from: None, to: None, forward: true, duration_ms: 0 }` (the
  renderer completes a None transition on the next frame and emits `transition_end`).
- **Clear everything**: `ClearImages` then `SetScene(empty/current view)` (open folder/file, profile
  invalidation).
- **`renderer_ready` event**: canvas metrics are refreshed from the event's `{width, height, scale}`
  when present; the controller resends `SetBackground`, `SetToneMap`, every resident asset's uploads
  (animated assets: current frame), then `SetScene` and tile re-uploads/requests (cached tiles come
  straight from `tile_cache::PIXEL_CACHE`).
- **Tiles**: `UploadTile { id, tile_size, col, row, width, height, pixels }` on each successful SDR
  tile result (or directly from `PIXEL_CACHE` hits after `renderer_ready`).
- **Tone map**: `SetToneMap` on creation, exposure change and `renderer_ready`.

## Feature details

### Result gating (`gate.rs`, port of `result_gate.rs`)

`gate_load_result` / `gate_preview_result` / `gate_tile_result` keep upstream rules:
source-key identity vs the current file list, circular preload-window retention (current index always
retained, outside-window entries retained while the loader still has the index registered), decode
profile vs `DisplayRequirements` (SDR tone-mapped output, decode capacity 1.0, render shape
`Unknown`), preview stage upgrade (`Refined` never downgraded, refined previews kept outside the
window), tile index/epoch/source-key checks, and the HDR capacity requeue rule (accepted but requeued
up to 3 times; always false under capacity 1.0).

A finished `LoadResult` clears the loader's in-flight registration (`finish_image_request`). A worker
result superseded by a newer registration for the same index (different profile epoch or core decode
capabilities) is discarded without clearing the newer registration — see
`in_flight_supersedes_result` in `core.rs`; upstream's `in_flight_profile_supersedes_load_result` is
not used directly because the worker stamps `render_shape` on its result but not on the registration.

### Preload and cache budgets (`preload.rs`, upstream `prefetch_retention.rs`, `src/app/preload.rs`)

- Window retention: `prefetch_circular_distance`, `prefetch_window_contains`,
  `prefetch_cache_retention` (current / within window / in-flight grace / outside window).
- Neighbour scheduling after the current image is installed (deferred while the current image is
  loading and while a directory scan runs): forward direction first (primary budget), then backward;
  each direction capped at the window radius and a byte budget from `estimate_preload_decode_bytes`
  (12× file size) with upstream's `decide_preload_for_budget` / oversized-probe rules; max 3
  concurrent decoder loads; failed neighbours are skipped.
- Memory guard: background preloads are skipped when available RAM is below the upstream
  proportional threshold (20% of total, clamped 1–4 GiB); the window then shrinks to the current
  image.
- Asset cache byte budget (`PreloadBudgets::cache_bytes`, default forward+backward+64 MiB, or
  `with_cache_budget_bytes`): evicts farthest-then-LRU non-current, non-pinned, not-in-flight
  assets (`DropImage`); the current image is always kept.
- Distant eviction runs on navigation, transition end, installs, and when the list changes.

### Preview → full-quality refinement

`LoaderOutput::Preview` (initial/refined) installs a `Preview` asset when the index has none (pixels
uploaded immediately so RAW/tiled bootstraps appear early), upgrades preview pixels on `Preview`
assets or tiled previews, adds an SDR fallback texture to HDR-only assets, and never downgrades a
full static texture. For tiled images a `Refined` preview replaces the preview texture
(`DropImage` + `UploadImage`), clears the CPU tile cache and restarts tile loading. A `Preview`
asset keeps `loading.stage = Preview` / `refining = true` until the full `LoadResult` arrives;
`Refined` previews clear `refining`.

### HDR

- SDR tone-mapped output only: loader output mode `SdrToneMapped`, decode capacity 1.0.
- `ToneMapState` from settings (`hdr_exposure_ev_sdr`, `hdr_sdr_white_nits`,
  `hdr_max_display_nits`); ±0.5 EV in `ExposureUp/Down`, clamped [-8, +8].
- `build_hdr_plane(&HdrImageBuffer)` → `HdrPlane` → `HdrImageUpload`:
  width/height, RGBA32F pixels (owned `Arc<[f32]>`), colour space from
  `metadata.color_space_hint()`, transfer/reference mapped 1:1 to the renderer enums,
  `sdr_grade_clamp` = mastering peak ∈ (0, 255] nits on non-PQ/HLG content (mirrors upstream
  `is_sdr_grade_for_display`, which is `pub(crate)` in siv-core). Empty / mismatched `rgba_f32`
  (deferred ISO gain map, RAW GPU demosaic) → no upload, SDR fallback stays, `hdr.deferred = true`.
- The SDR fallback texture is uploaded under the same id before the HDR plane; the renderer draws
  the plane when present and uses the texture as transition source/fallback.
- HDR animations upload the SDR fallback frame + that frame's HDR plane on each tick.

### Tiled images

- The loader decides tiling (`ImageData::Tiled / HdrTiled`; upstream 64 MP threshold lives in
  `siv_core::tile_cache`). `set_tile_size_for_image` (512 px, or 1024 px above 500 MP) is stored on
  the asset.
- Visible tiles: `ViewState::visible_tiles` = `siv_render::compute_plane_layout` +
  `visible_tile_coords` with the canvas in physical pixels (exact culling, no look-ahead padding yet).
- `TileState` tracks grid size, `pending`, `failed`, `uploaded` and the last visible set. Missing
  visible tiles are requested through `ImageLoader::request_tile` with the asset's decode profile and
  a `TileDecodeSource::Sdr` source (max 32 per pump; already-cached `PIXEL_CACHE` tiles are uploaded
  directly). Tile pixels come from `siv_core::tile_cache::PIXEL_CACHE` (index + col/row) and are pushed
  as `UploadTile` after premultiplication; `tile_pixel_rect` gives clipped edge-tile sizes.
- Any view change (zoom/pan/rotate/resize) flushes the loader's tile queue, clears pending markers and
  recomputes visible tiles; failed tiles are not retried until the source/view resets.
- A refined HQ tiled preview drops the GPU image (preview + tiles), re-uploads the new preview and
  restarts tile loading.
- HDR tiles (`ImageData::HdrTiled`): only the SDR fallback source is tiled/displayed this round;
  the HDR source is kept on the asset and `hdr.deferred = true`.

### Animations

- `ImageData::Animated` / `HdrAnimated`: frame 0 is uploaded at install under the asset's `ImageId`;
  an `AnimationState` schedules frames with `clamp_frame_delay` (delays ≤ 10 ms / zero → 100 ms,
  matching the loader). `AnimationTick` advances while the deadline passed (keeps the remainder;
  resyncs after a long stall), and pushes `UploadImage` (and `UploadHdrImage` for HDR animations) of
  the new frame under the same id. `next_animation_deadline()` exposes `frame_started + delay`.
- Single-frame animations report no `AnimationInfo` and no deadline.
- Navigation resets playback to frame 0 of the new image.

### Transitions

State machine (`TransitionState`): `Idle → Pending { target_index, from, from_size, style, forward,
duration_ms } → Running { from, to, target_index, style, forward, duration_ms, started } → Idle`.

- Style/duration from settings or `SetTransition`; duration clamped **50–2000 ms** (plan §3.2;
  upstream's UI allows up to 10 s).
- On navigation: `forward = navigation_is_forward(old, new, len)` (fewer-or-equal forward steps,
  wrap-aware; ties forward).
  - Target cached & transition-ready (has SDR/HDR texture or tiled preview) and outgoing image exists
    → `SetScene(target)` + `StartTransition` immediately.
  - Target not loaded and outgoing image exists → `Pending`, hold scene shows the outgoing image;
    when the target installs → `SetScene(target)` + `StartTransition` (if style ≠ None and target
    ready; otherwise Idle). With style `None` the pending state only serves as the hold frame.
  - No outgoing image → no transition; plain scene switch and load.
- `TransitionStyle::{None, Fade, ZoomFade, Slide, Push, PageFlip, Ripple, Curtain, Random}` map 1:1
  to `siv_render::TransitionStyle`; `Random` is resolved by the renderer.
- `from`/`to` ids stay pinned in the cache until the transition ends: evicting a pinned asset removes
  it from the map but queues its id as an orphan; `DropImage` is pushed when the transition ends or
  is replaced/cancelled.
- Finish triggers: `RendererEvent { name: "transition_end" }` (stale events whose `to` differs from
  the running target are ignored) or `TransitionTick` after `duration + 250 ms`.
- Starting a new transition while one runs simply pushes a new `StartTransition` (renderer replaces
  it silently); navigating without a new transition pushes a `style: None, duration 0` start to clear
  a running renderer transition.

### Slideshow

`SlideshowState` ports upstream `check_auto_switch` / `auto_switch_step`: `SetSlideshow` enables with
interval (0.5–3600 s, default 5 s from settings), optional loop (default true; loop off stops at the
last image and clears the deadline) and random order. `next_slideshow_deadline()` = last switch +
interval. `SlideshowTick` when due: next index (wrapping), or in random mode `ShuffleToFirst`
(Fisher–Yates shuffle of the file list, caches remapped by path, current = 0, view reset, order ready)
at the start and after the last index. Any navigation restarts the interval; enabling or changing the
configuration restarts it too. `slideshow.paused` is part of the state/snapshot (set false on
enable/navigation; no pause command in round 1).

### Renderer events

`ViewerCommand::RendererEvent { name, data }` with `data: serde_json::Value` (the app passes
`NativeEvent { name, data }` from the GPU view's `on_native_event`):

| `name` | Reaction |
|---|---|
| `transition_end` | Finish a running transition if `data.to` matches the running target (or the field is absent). |
| `renderer_ready` | Refresh canvas metrics from `width/height/scale` if present; resend background, tone map, all resident uploads, tiles, scene. |
| `upload_rejected` | Logged as a warning. |
| `transition_start`, `image_uploaded`, `tile_uploaded`, `frame_stats` | Acknowledged (no state change). |
| anything else | Ignored (debug log). |

## Decisions / deviations for the lead

1. **`zoom_percent`**: upstream computes `effective_scale * pixels_per_point * 100` because its
   `effective_scale` is in logical points. `ViewState::effective_scale` works in physical pixels, so
   `zoom_percent = effective_scale_physical * 100`. This equals upstream in both modes (Fit:
   fit × zoom × ppp × 100; OriginalSize: zoom_factor = physical px per image px → ×100) and avoids a
   double `ppp` factor on HiDPI.
2. **Transition duration clamp 50–2000 ms** per the mission/plan, while upstream settings allow up to
   10 s; `Settings` normalization still accepts 10 s, `ViewerCore` clamps when configuring its
   transition state and mirrors the clamped value into `settings.transition_ms`.
3. **`OpenFile`** shows the file instantly as a single-item list, then the parent scan replaces the
   list keeping that file current. `Refresh` blocks navigation while scanning (upstream behaviour).
4. **No `CancelTransition` / `DropTiles` renderer command**: a running transition is cleared with
   `StartTransition { style: None, duration_ms: 0 }`; tiled HQ preview replacement uses
   `DropImage` + re-upload preview + re-request tiles. If the renderer adds explicit cancel/drop-tile
   commands, only `core.rs` needs to change.
5. **Transition target readiness**: a tiled image without any preview texture is shown immediately
   (scene references its id, tiles requested) instead of waiting in Pending; with a preview (the
   normal loader output) it transitions normally. HDR-only images without SDR fallback pass their id
   to the renderer, which treats them as absent for the transition pass.
6. **Quality/RAW/PSD/display-mode setters** invalidate the whole asset cache and reload current +
   neighbours (upstream only invalidates affected indices); correctness first, cost on a toggle.
   `SetHdrGainMapSdrDisplay` only stores the setting and reloads — gain-map GPU compose itself is not
   implemented.
7. **HDR tiled** shows the SDR fallback tiles and reports `hdr.deferred`; **HDR animations** upload
   each frame's fallback + HDR plane under the same id.
8. **`ImageLoader` wake hook**: added `ImageLoader::set_output_wake(Arc<dyn Fn() + Send + Sync>)`
   (public wrapper around upstream's `pub(crate) set_root_redraw_wake`) in
   `crates/siv-core/src/loader/orchestrator/poll.rs`. Also re-exported `HdrTiledSource`,
   `HdrTiledSourceKind`, `HdrTileBuffer` publicly from `siv_core::hdr::tiled` so the viewer can name
   `ImageData::HdrTiled` fields (no behaviour change).
9. **`in_flight_supersedes_result`** replaces upstream's
   `in_flight_profile_supersedes_load_result` in the result handler because the worker stamps
   `render_shape` only on the result; the upstream helper would treat every freshly decoded result
   as superseded by its own registration.
10. **Failed neighbours** stay skipped for the rest of the session (re-navigating to the file clears
    the failure and retries, as upstream). Files only get a second chance via navigation or a profile
    setting change.
11. **`SetSlideshow` takes a `SetSlideshow` struct** (not struct-variant fields) so callers can build
    partial updates with `SetSlideshow::enabled(true)`.

## Out of scope this round (TODO, with upstream pointers)

- PSD/PSB GPU layer blend / async composite (`src/psb_*`, `src/app/image_management/loader_results/install.rs` PSD paths, `siv_core::psb_layer_blend_gpu` stub). Only the loader's CPU composite is shown.
- RAW GPU demosaic / LibRaw HQ refinement orchestration (`src/app/hdr_pending_work.rs`, `src/app/hdr_pending_dispatch.rs`, `src/app/image_management/loader_results/display.rs::apply_raw_gpu_demosaic_success`, `src/app/image_management/hdr_state.rs::apply_hdr_gain_map_sdr_display_from_cache`); CPU HQ refinement notifications are consumed through the generic Preview path.
- ISO gain-map / Apple HEIC / JPEG-R gain-map compose on GPU (`src/hdr/*_gain_map_gpu.rs`, `src/app/rendering/standard/hdr_draw.rs` embedded-SDR-master routing). Deferred HDR planes fall back to SDR and set `hdr.deferred`.
- HDR tiles (`ImageData::HdrTiled` hdr source) and native HDR swap-chain output.
- Directory tree store, thumbnails, list previews, file ops, EXIF/XMP, pixel inspector, music sync, printing, wallpaper, copy/cut/delete, tray, multi-window, IPC (`src/app/image_management/directory.rs` tree paths, `src/app/directory_tree_strip_cache.rs`, `src/app/rendering/file_ops.rs`, `src/app/pixel_inspector_ui.rs`, `src/app/media.rs`, `src/app/print.rs`, `src/app/metadata_extract.rs`).
- OSD text/info lines, hotkey issue overlay, persistence/YAML saving (`src/app/view_status.rs`, `src/app/hdr_status.rs`, `src/app/background_yaml_saver.rs`).
- Tile look-ahead padding / hardware-tier request caps (`src/app/rendering/tiled/helpers.rs::tiled_lookahead_padding`, `TileRequestSchedule`); exact visible tiles are requested.
- Animated-image cache for preloaded neighbours (preloaded animations stay as assets with frame 0 uploaded; playback starts on navigation).
- Slideshow pause toggle command (state field exists; force via `SetSlideshow { enabled: false }`).
- PSD/RAW OSD metadata stores (`RawOsdInfo`, `PsdOsdInfo`) are ignored beyond load success.

## Tests

`cargo check -p siv-viewer` and `cargo test -p siv-viewer` must pass.

- Unit tests colocated in modules: `geometry` (zoom %, clamp, rotation/pan tracking, visible tiles),
  `gate` (gating rules), `preload` (retention, circular distance, budgets, memory guard),
  `hdr` (upload mapping, sdr-grade clamp, EV steps), `animation` (deadlines/advance/clamp),
  `transition` (clamp, direction, begin/pending/pins/orphans), `slideshow` (auto-switch steps,
  configure, shuffle), `tiles` (grid + bookkeeping), `core_tests.rs` (navigation/scene, transitions
  incl. pending/hold/orphan drops, slideshow, animation uploads, HDR upload + EV, preview→full
  refinement, failure reporting, memory-budget eviction, `renderer_ready` resync, profile
  invalidation, tiled requests → `UploadTile`, `CancelPending`).
- Integration test `tests/end_to_end.rs`: generates a temp folder with a 64×32 PNG (semi-transparent
  pixel), a 32×64 JPEG and a 16×16 PNG, runs the real scanner + `ImageLoader`, and asserts the
  recorded `RenderCmd`s (`UploadImage` premultiplied bytes + `SetScene` Fit; zoom/mode/rotation
  scenes; Next → b.jpg; Fade transition `StartTransition` + `transition_end`; First from cache;
  Refresh keeps view state and ignores navigation while scanning; OpenFile single-item → parent scan
  keeping the file) and the `ViewerSnapshot`.

## Known gaps / notes for siv-render & siv-core (report, not edited here)

- `siv-render` has no command to cancel a running transition or to drop only the GPU tiles of an id
  (workarounds above). `StartTransition { style: None, duration_ms: 0 }` as a cancel is assumed to
  emit `transition_end` and draw the static scene on the next frame, per `docs/CONTRACT-render.md`.
- `siv-render` events carry `to` as `null` when `None`; the controller matches `data.to` against
  the running target and ignores mismatches (stale events after replacement). If the renderer ever
  emits `transition_end` for a replaced transition, that is handled by the same check.
- `siv-core` `HdrImageMetadata::is_sdr_grade_for_display` is `pub(crate)`; mirrored in `hdr.rs`.
  `ImageLoader::in_flight_snapshot` / `active_load_count` remain `pub(crate)`; the preload
  concurrency check approximates the in-flight count from candidate indices + current index.
- `ImageLoader::with_wgpu` is not called: the viewer does not run GPU-side decode/pre-upload jobs this
  round (`DisplayRequirements::device_id = None`).