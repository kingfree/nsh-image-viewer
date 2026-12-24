# Viewer controller contract (`siv-viewer` ↔ app)

Status: round 2 (headless controller: pixel source, RAW HQ/GPU demosaic, PSD info, ISO gain-map
compose job, `ZoomAt`, `RemoveFile`/`FilesChanged`, snapshot additions). GPL-3.0-only.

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
| Metadata probe threads (`siv-viewer-meta`, short-lived) | EXIF camera rows for RAW files and the PSD header + layer probe for Photoshop documents; results return through an internal channel drained by `pump()`. |
| NSH render thread | Drains `CanvasBridge` → `RenderCmd`s, uploads textures within its per-frame budget, runs GPU compute jobs (`SubmitJob`), draws, emits events (`job_done` / `job_failed` / `transition_end` / `renderer_ready`). |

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
| `SelectIndex(usize)` | Alias of `Goto`. |
| `RemoveFile(PathBuf)` | Delete/cut hook: drops the file from the list and remaps assets/keyed state by path (removed asset → `DropImage`, pinned transition assets follow the orphan rule; any transition is cancelled first). Non-current removal keeps the current file and view; removing the current file advances to the next file (previous when the last file was removed) with a reset view; removing the last remaining file clears caches/GPU images (`ClearImages`) and shows the background. Unknown paths are ignored. |
| `FilesChanged` | Delete/cut follow-up after external file changes: clears failed-load marks and the current error, then requests the current image / neighbours again (no folder rescan — use `Refresh` for that). |
| `ZoomIn` / `ZoomOut` | Multiply zoom factor by ×1.1 / ÷1.1, clamped to `[ZOOM_FACTOR_MIN, max_zoom_factor(mode)]`. |
| `ZoomBy(factor)` | Same clamp; non-finite / ≤ 0 ignored. |
| `ZoomAt { factor, pointer: [f32; 2] }` | Zoom about a screen point in **physical pixels** from the canvas top-left: multiplies the zoom factor by `factor` (same clamp) and adjusts the pan so the image point under the pointer stays fixed (upstream `zoom_at_mouse`: `pan' = d·(1 − ratio) + pan·ratio`, `d` = pointer − canvas centre in logical points, `ratio = new/old zoom`). Works in both scale modes and with rotation; invalid input ignored. |
| `ResetZoom` | zoom = 1, pan = 0 (keeps scale mode). |
| `ToggleScaleMode` / `SetScaleMode(mode)` | Switches FitToWindow ↔ OriginalSize, resets zoom/pan, keeps rotation. Mirrors `settings.scale_mode`. |
| `PanBy([dx,dy])` / `PanTo([x,y])` | Logical points from the canvas centre (+x right, +y down). |
| `RotateCw` / `RotateCcw` | 90° quarter turn; pan rotates with the image and is rescaled for fit-scale/aspect changes (upstream `apply_rotation_with_tracking`). |
| `ExposureUp` / `ExposureDown` | HDR EV ±0.5, clamped [-8, +8]; queues `SetToneMap`, updates loader tone settings + `settings.hdr_exposure_ev_sdr`. |
| `SetTransition { style, ms }` | Style + duration for later navigations; `ms` clamped to **50..=2000**; mirrors settings. |
| `SetSlideshow(SetSlideshow { enabled, interval_secs, loop_enabled, random_order })` | Enable/disable/pause, interval (clamp 0.5–3600 s), loop, random order. Enabling or changing resets the interval timer; changing random clears the shuffled order. Mirrors settings. |
| `SetPreload(bool)` | Enables/disables neighbour preloading (current image always loads). |
| `SetRawHighQuality(bool)`, `SetRawDemosaicMode(..)`, `SetPsdHiddenLayerStrategy(..)`, `SetHdrGainMapSdrDisplay(..)` | Change a decode-profile setting: bumps the loader profile epoch, cancels in-flight work, clears all cached/GPU images, keeps the current index/view and reloads current + neighbours. No-op when unchanged. |
| `UpdateSettings(Box<Settings>)` | Apply a whole settings document while running (settings panel edits; round 3, app wire): stores the document and keeps the controller-owned live values (`scale_mode`, slideshow flags) from its own state. Decode-profile fields (`raw_high_quality`, `raw_demosaic_mode`, `psd_hidden_layer_strategy`, `hdr_gain_map_sdr_display`) → `invalidate_decode_profile_and_reload()`; `paired_raw_jpeg_handling` / `paired_psd_jpeg_handling` → `Refresh`-style rescan of the open folder (current file kept when it survives the pairing rule); `preload`, `transition_style`/`transition_ms` (clamped 50..=2000 ms) applied at once; `hdr_sdr_white_nits`/`hdr_max_display_nits`/`hdr_exposure_ev_sdr` → `SetToneMap` + `loader.set_hdr_tone_map_settings` (HDR plane follows at once; SDR fallbacks are decoded with the loader's settings from then on). Unchanged document is a no-op. |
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
- `hdr: HdrInfo { output_mode, active, deferred, compose_pending, compose_error, exposure_ev,
  sdr_white_nits, max_display_nits, peak_nits, transfer, color_space }`.
  `output_mode` is always `HdrOutputMode::SdrToneMapped` (native HDR false). `active` = current image
  has a live HDR float plane (uploaded, or produced by a completed GPU job); `deferred` = HDR data
  present but not shown yet (GPU compose pending/failed, deferred Apple HEIC / unsupported compose,
  HDR tiles) and the SDR fallback is displayed; `compose_pending` = a RAW demosaic / gain-map compose
  job is queued or uploading; `compose_error` = `job_failed` reason for the current image.
- `animation: Option<AnimationInfo { frame, frame_count, delay_ms, playing }>` — only for multi-frame
  animations.
- `slideshow: SlideshowInfo { enabled, paused, interval_ms, random, loop_enabled, order_ready }`.
- `transition: TransitionInfo { active, pending, style, from, to, forward, duration_ms }`.
- `scanning: bool`, `refresh_scanning: bool`, `preload_enabled: bool`.
- `cached_assets: usize`, `cached_bytes: usize` (accounted CPU/GPU payload bytes of installed assets).
- `error: Option<String>` — current load/decode error text.
- `file_size: Option<u64>`, `file_modified_unix: Option<i64>` — from the scanner (`file_size` is
  `None` when unknown, e.g. right after `OpenFile` before its parent scan finishes).
- `image_mode: Option<ImageMode>` — `Static`, `Hdr` (static asset with an HDR summary: uploaded plane
  or GPU job completed/pending), `Tiled`, `Animated`; `None` without an asset. (`HdrTiled` maps to
  `Tiled` with `hdr.deferred = true`; `HdrAnimated` maps to `Animated` with HDR info.)
- `pixel_source_available: bool` — see "Pixel inspector source".
- `raw_info: Option<RawInfo>` — RAW diagnostics when the current asset came from a RAW load
  (`LoaderOutput::Image` or `Preview` with `RawOsdInfo`):
  `{ camera, iso, exposure_time, aperture, focal_length, sensor_size: Option<[u32;2]>,
  embedded_preview, output_size, render_kind: RawRenderKind::{Embedded, HqBootstrap, FullDevelop},
  demosaic_path: RawDemosaicPath::{Embedded, Cpu, GpuPending, Gpu, GpuFailedFallbackCpu},
  cpu_demosaic_ms, gpu_extract_ms, gpu_demosaic_ms, load_ms, gpu_job_pending, gpu_job_error }`.
  Camera/ISO/exposure/aperture/focal length come from the background EXIF probe and stay `None`
  when the file has no readable EXIF (or the container is not supported by the EXIF reader).
- `psd_info: Option<PsdInfo>` — PSD/PSB diagnostics when the current asset has `PsdOsdInfo`:
  `{ stage ("P1"|"P2"|"P2.5a"|"P2.5b"|"P3"), stage_detail ("flattened"|"strict"|"layer_comp"|
  "max_bbox"|"max_bbox_force_open"|"show_all_layers"|"ir_thumb"), compat_reveal, comp_name,
  reveal_root, transfer_uncertain, blend_path: PsdBlendPath::{Cpu, Gpu}, layer_count,
  visible_layer_count, color_mode ("RGB"|"Grayscale"|"CMYK"|"Lab"|…), depth_bits, channels, is_psb,
  load_ms, gpu_job_error }`. Layer counts / colour mode / depth / channels / is_psb come from the
  background PSD probe (header + `probe_psd_layers`, no pixel decode).

## Pixel inspector source

`ViewerCore::pixel_source(&self) -> Option<siv_extras::pixel::SharedPixelSource>` (cheap Arc clone, no
pixel copy on the engine thread). Pixels are **straight (non-premultiplied) RGBA8**; the upload buffer
is premultiplied separately and is not used for inspection.

| Current asset | `pixel_source()` | `pixel_source_available` |
|---|---|---|
| Static SDR / preview / HDR SDR fallback | `RgbaImageSource` over the decoded buffer (`Arc<Vec<u8>>` shared with the loader result) | `true` |
| Animated / HDR animated | `RgbaImageSource` over the currently displayed frame (frame 0 before playback starts) | `true` |
| Tiled | `TilePixelSource` reading `siv_core::tile_cache::PIXEL_CACHE` lazily; `sample` returns `None` for pixels whose tile is not resident (not decoded yet, failed, evicted) or when the cache epoch moved on (list change / refined preview / folder change); `extract_region` zero-fills missing pixels | `true` only when **every** tile of the grid is resident |
| No asset / HDR-only preview without SDR pixels | `None` | `false` |

Notes:
- HDR images expose their SDR fallback / baseline / bootstrap preview RGBA8 (the plane that is on
  screen until a GPU compose job finishes); after a RAW/gain-map job completes the fallback stays the
  pixel source. `pixel_source().dimensions()` can therefore be **smaller** than the logical
  `ViewerSnapshot::dimensions` (RAW bootstrap preview, downscaled preview). Map screen→image for
  sampling with the source's own `dimensions()`, not the layout dimensions, when they differ.
- The static/preview asset keeps the straight buffer alive for the inspector; the memory budget
  accounts raw + premultiplied upload bytes.
- The app may call `sample` on the engine thread; run `extract_region` for large regions/tiles on a
  worker (see `siv-extras` contract).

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
- **Deferred HDR + GPU jobs** (RAW GPU demosaic, ISO gain-map compose): asset install queues
  `UploadImage(fallback)`, `SubmitJob(GpuJob::RawDemosaic | GainMapCompose { output: asset id, .. })`,
  then `SetScene(asset id)`. `job_done { image, kind, width, height, hdr }` flips the asset to its
  live HDR plane (depth `Float32`, `hdr.active = true`, `hdr.compose_pending = false`), re-uploads
  the SDR fallback with `UploadImage` (the job output replaced both tables for the id; the fallback
  stays as transition source/fallback under the HDR plane) and pushes `SetScene` for the current
  image. `job_failed` keeps the fallback, records `hdr.compose_error` / `raw_info.gpu_job_error`
  and — for RAW demosaic — marks the index for CPU LibRaw and requests a CPU retry.
- **`renderer_ready`**: besides uploads, every resident non-failed `gpu_job` is re-submitted
  (`SubmitJob` with the stored job payload; `done` resets until the new `job_done`). Failed jobs
  are never resubmitted automatically. Jobs pending in the bridge also survive the rebuild on their
  own, but re-submitting keeps the engine's copy consistent. `DropImage(id)` / `ClearImages` drop
  queued jobs whose output is `id` (no event is emitted for them).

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
| `renderer_ready` | Refresh canvas metrics from `width/height/scale` if present; resend background, tone map, all resident uploads, re-submit non-failed GPU jobs, tiles, scene. |
| `job_done` | `{ image, kind, width, height, hdr }`: find the asset with `id == image` (stale ids ignored). RAW demosaic / gain-map compose → HDR plane live, fallback re-uploaded, RAW `gpu_demosaic_ms` recorded; PSD layer blend → `psd_info.blend_path = Gpu`. `SetScene` is pushed when the asset is current. |
| `job_failed` | `{ image, kind, reason }`: record the reason on the asset's job; HDR jobs revert to SDR fallback (`deferred = true`, `compose_pending = false`). RAW demosaic → index joins `gpu_demosaic_failed` (its decode profile becomes `RawDemosaicMode::Cpu`) and a CPU LibRaw retry is requested; gain-map/PSD failures just keep the fallback. |
| `upload_rejected` | Logged as a warning. |
| `transition_start`, `image_uploaded`, `tile_uploaded`, `frame_stats` | Acknowledged (no state change). |
| anything else | Ignored (debug log). |

### Deferred HDR → GPU compute jobs (round 2)

When a decoded `ImageData::Hdr` buffer has no ready float plane (`rgba_f32` empty; `build_hdr_plane`
returns `None`), `install_image_data` asks `jobs::deferred_hdr_job(id, &hdr, target_hdr_capacity)`:

1. `metadata.raw_gpu_source: Some(RawGpuSource)` (RAW HQ + `RawDemosaicMode::Gpu`, loader extracted the
   LibRaw CFA frame) → `RawDemosaicJob`: `output = asset id`, `width/height = source.width/height`,
   `raw_pixels: Arc<[u16]>` (one copy from LibRaw's `Arc<Vec<u16>>` because the bridge job takes
   `Arc<[u16]>`), `black_level`, `cfa_scale`, `bayer_pattern`, `rgb_cam`, `scene_color_scale`
   (the loader's values are already post `raw2image_ex` + `scale_colors`, linear baseline).
2. `metadata.gain_map.iso_deferred: Some(IsoGainMapGpuSource)` with real gain planes
   (`gain_width/height > 0`, non-empty `gain_rgba`) → `GainMapComposeJob`: `output = asset id`,
   `width/height = hdr.width/height`, `sdr_pixels` from `iso.sdr_rgba`, `gain_width/height`,
   `gain_pixels` from `iso.gain_rgba`, `gain_map_min/max`, `gamma`, `offset_sdr/hdr`,
   `hdr_capacity_min/max` from `iso.metadata` (`GainMapMetadata`), `target_hdr_capacity =
   max(max_display_nits, sdr_white_nits) / sdr_white_nits` from the current tone-map state.
3. Anything else (Apple HEIC deferred, embedded-SDR-master marker `gain_width == 0`, invalid planes)
   → no job; SDR fallback shown with `hdr.deferred = true`.

Job output ids are the **asset's own image id**, so the pending `SetScene` already references it
and the completed plane appears under the same id. `GpuJobState { kind, job, submitted_at, done,
failed_reason }` is kept on the asset: `job` allows re-submission on `renderer_ready`,
`submitted_at` measures the GPU round-trip (`raw_info.gpu_demosaic_ms`), `failed_reason` feeds
`hdr.compose_error` / `raw_info.gpu_job_error` and blocks re-submission.

**RAW round 2**: the heavy LibRaw work stays in `siv-core` on the loader/refinement workers (the
existing `ImageLoader::request_load` path honours `raw_high_quality` / `raw_demosaic_mode`):
- HQ off: embedded previews (`RawOsdInfo` backend `None` → `raw_info.demosaic_path = Embedded`).
- HQ on + `RawDemosaicMode::Cpu`: CPU `develop_scene_linear_hdr` on the loader worker → full HDR
  buffer (`demosaic_path = Cpu`, `cpu_demosaic_ms` from the loader).
- HQ on + `RawDemosaicMode::Gpu`: loader extracts the CFA frame and returns a deferred HDR buffer
  with a bootstrap preview fallback → the viewer submits `RawDemosaicJob` (`GpuPending`), flips to
  `Gpu` on `job_done` (`gpu_demosaic_ms` = job round-trip). On `job_failed` the index is added to
  `gpu_demosaic_failed`, `raw_demosaic_mode_for_index` returns `Cpu` (used by
  `display_requirements` and every `request_load`), the loader registration is cleared and a CPU
  retry is requested; the fallback preview stays visible until the CPU result installs
  (`GpuFailedFallbackCpu` → `Cpu`). `gpu_demosaic_failed` is remapped on list edits and cleared
  when the image cache is cleared (folder change / profile setting change).
- `RawOsdInfo` from the loader (and `PreviewResult.raw_bootstrap_osd` for bootstrap/refine updates)
  drives sensor size, embedded preview size, output size/rank, backend and timings. Camera / ISO /
  exposure / aperture / focal length come from a background EXIF probe (`siv_extras::metadata::
  read_exif_rows` on a short-lived thread); they stay `None` when EXIF is missing.

**PSD/PSB round 2 (CPU baseline)**: the loader already runs the upstream state machine
(`psb_sdr_main` / `psb_hdr_main`, P1 flattened → P2 strict layer composite → P2.5a Layer Comp →
P2.5b hidden-layer strategy → IR thumbnail) on loader workers; `LoadResult.psd_osd` maps to
`PsdInfo` (stage, detail, compat reveal, comp name, reveal root, transfer-uncertainty flag,
`load_ms`). A separate background probe parses the header + layer records
(`siv_core::psb_layer_composite::probe_psd_layers`: layer count / visible drawable count / colour
mode / depth / channels / PSD-vs-PSB) without decoding pixels. `blend_path` is `Cpu` on this path.
The `PsdLayerBlend` job lifecycle is wired generically in `job_done` / `job_failed` /
`renderer_ready` (done → `blend_path = Gpu`, no SDR re-upload; failed → `Cpu` + `gpu_job_error`)
and unit-tested with a synthetic job, but the current loader exposes no decoded layer planes, so no
PSD GPU job is submitted in production (see Decisions).

**ISO gain-map compose round 2**: a deferred ISO 21496-1 / Ultra HDR JPEG gain map (`iso_deferred`)
becomes a `GainMapComposeJob`; its output is a scene-linear HDR plane under the asset id, tone-mapped
by the renderer with the current `SetToneMap` (EV works live). On failure the SDR baseline texture
stays on screen (`hdr.deferred = true`, `hdr.compose_error`). Apple HEIC gain maps, AVIF/JXL
deferred gain maps and oriented/tiled gain-map compose are not submitted (renderer contract).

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
   `SetHdrGainMapSdrDisplay` stores the setting and reloads; ISO gain-map compose now runs through
   the renderer's `GainMapCompose` job (the embedded-SDR-master / `HdrToneMapped` presentation
   switch itself is still the upstream decode's choice).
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
12. **PSD/PSB GPU blend is not submitted in production** (CPU baseline, as allowed): the decoded
    layer planes (straight RGBA8, masks/opacity folded, blend keys, clipping flags) live inside
    `siv-core`'s private layer decoder; exposing them would be a large core API change, not a
    minimal addition. `psd_info.blend_path` is `Cpu`; the `PsdLayerBlend` job handling
    (`job_done`/`job_failed`/`renderer_ready`) is implemented and unit-tested with a synthetic job
    so wiring a future `PsdLayerBlendJob` producer only needs to attach `GpuJobState` to the asset.
13. **RAW GPU fallback = per-index CPU retry**: after `job_failed { kind: raw_demosaic }` the index
    joins `gpu_demosaic_failed`; `raw_demosaic_mode_for_index(idx)` returns
    `RawDemosaicMode::Cpu` for `display_requirements` and every `request_load`, the loader
    registration is cleared and the current/neighbour load is re-requested with CPU LibRaw. The
    index stays on CPU (also for neighbour preloads) until the image cache is cleared by a profile
    setting change or folder change. Matches upstream `gpu_demosaic_failed_indices`.
14. **GPU job output id = asset image id**: the pending scene already references the id, so the
    completed plane/image appears under it without a new `ImageId`. Because a completed job clears
    the other table for that id, the controller re-uploads the SDR fallback (`UploadImage`) on
    `job_done` so transitions still have an SDR texture; the HDR plane takes precedence for drawing.
15. **GPU job payload copies**: the bridge jobs carry `Arc<[u16]>` / `Arc<[u8]>` while siv-core
    hands over `Arc<Vec<..>>`; `build_raw_demosaic_job` / `build_gain_map_job` copy the buffers once
    at install time on the engine thread (a 20 MP RAW CFA frame is ~40 MB). Moving the conversion
    to a worker or changing the job payloads to `Arc<Vec<..>>` (renderer contract) would remove it.
16. **Pixel source convention**: straight (non-premultiplied) RGBA8 everywhere (static/preview/HDR
    fallback/animated frames/tile cache). HDR images expose the SDR fallback/preview plane; tile
    cache pixels are read lazily and become stale (return `None`) after a cache epoch bump. Small
    static/preview assets keep both the straight buffer (inspector) and the premultiplied upload
    buffer in the cache; the memory budget counts both.
17. **`RemoveFile` semantics**: removing the current file advances to the next one (the previous
    one when the last file was removed) with a reset view; removing the last remaining file clears
    caches and shows the background. Any list change cancels a running/pending transition (renderer
    cancel command) and clears the CPU tile cache (`TilePixelSource` goes stale). `FilesChanged`
    only clears failed marks/error and re-requests work (no folder rescan).
18. **Camera/ISO metadata**: `RawInfo.camera/iso/exposure_time/aperture/focal_length` come from
    `siv_extras::metadata::read_exif_rows` on a background probe thread because `RawOsdInfo` does
    not carry camera data. RAW containers the EXIF reader cannot open leave them `None`.
19. **PSD probe**: `RawInfo`-style layer counts / colour mode / depth / channels / PSD-vs-PSB come
    from `siv_core::psb_layer_composite::probe_psd_layers` + `PsdSectionIndex::parse` on a
    background thread reading the file again (no pixel decode); `load_ms` is the request→install
    wall time (includes loader queueing), since the loader does not expose separate PSD composite
    timings.
20. **`image_mode`**: `Static` | `Hdr` (static asset with HDR summary: uploaded plane or GPU job) |
    `Tiled` | `Animated`. `HdrTiled` is `Tiled` with `hdr.deferred = true`; `HdrAnimated` is
    `Animated` with HDR info.
## Out of scope this round (TODO, with upstream pointers)

- PSD/PSB GPU layer blend submission (decoder-internal layer planes; `src/psb_layer_blend_gpu.rs`, `siv_core::psb_layer_blend_gpu` stub) — CPU composite via `psb_sdr_main`/`psb_hdr_main` is the baseline. PSD/PSB async composite timing granularity (loader exposes no per-stage timings).
- Apple HEIC gain-map compose, AVIF/JXL deferred gain-map compose, Ultra HDR deferred multi-stage compose, oriented/tiled ISO gain-map compose (`src/hdr/*_gain_map_gpu.rs`, renderer contract "Remaining work"); these HDR planes stay deferred with their SDR fallback.
- RAW GPU bootstrap preview (the loader's `RAW_HQ_BOOTSTRAP_PREVIEW` is emitted as a generic `Preview`/SDR fallback and mapped to raw OSD), RAW HQ tiled refinement orchestration (`src/app/hdr_pending_work.rs`, `src/app/hdr_pending_dispatch.rs`, `src/app/image_management/loader_results/display.rs`); CPU HQ refinement notifications are consumed through the generic Preview path.
- HDR tiles (`ImageData::HdrTiled` hdr source) and native HDR swap-chain output.
- Directory tree store, thumbnails, list previews, file operations (the viewer exposes `RemoveFile`/`FilesChanged` hooks only), EXIF/XMP dialogs, pixel inspector UI, music sync, printing, wallpaper, tray, multi-window, IPC (`src/app/image_management/directory.rs` tree paths, `src/app/directory_tree_strip_cache.rs`, `src/app/rendering/file_ops.rs`, `src/app/pixel_inspector_ui.rs`, `src/app/media.rs`, `src/app/print.rs`, `src/app/metadata_extract.rs`).
- OSD text/info lines (the snapshot carries their data), hotkey issue overlay, persistence/YAML saving (`src/app/view_status.rs`, `src/app/hdr_status.rs`, `src/app/background_yaml_saver.rs`).
- Tile look-ahead padding / hardware-tier request caps (`src/app/rendering/tiled/helpers.rs::tiled_lookahead_padding`, `TileRequestSchedule`); exact visible tiles are requested.
- Animated-image cache for preloaded neighbours (preloaded animations stay as assets with frame 0 uploaded; playback starts on navigation).
- Slideshow pause toggle command (state field exists; force via `SetSlideshow { enabled: false }`).
- RAW/PSD OSD line formatting helpers (`RawOsdInfo`/`PsdOsdInfo` are mapped into `RawInfo`/`PsdInfo`; localized label strings stay in the app).
## Tests

`cargo check -p siv-viewer` and `cargo test -p siv-viewer` must pass (round 2: **76 unit + 2 integration**).

- Unit tests colocated in modules: `geometry` (zoom %, clamp, rotation/pan tracking, visible tiles,
  `zoom_at` pointer invariant for Fit/OriginalSize/rotation/HiDPI/clamped), `gate` (gating rules),
  `preload` (retention, circular distance, budgets, memory guard), `hdr` (upload mapping, sdr-grade
  clamp, EV steps), `animation` (deadlines/advance/clamp), `transition` (clamp, direction,
  begin/pending/pins/orphans), `slideshow` (auto-switch steps, configure, shuffle), `tiles` (grid,
  bookkeeping, `TilePixelSource` sampling/clipping/epoch staleness), `jobs` (`RawDemosaicJob` /
  `GainMapComposeJob` payload mapping, deferred selector priority, invalid planes), `core_tests.rs`
  (navigation/scene, transitions incl. pending/hold/orphan drops, slideshow, animation uploads, HDR
  upload + EV, preview→full refinement, failure reporting, memory-budget eviction,
  `renderer_ready` resync, profile invalidation, tiled requests → `UploadTile` + tile pixel source,
  `CancelPending`, pixel source for static/animation/HDR fallback, RAW GPU job
  submit/done/re-submit/drop/stale events, RAW GPU failure → CPU retry → full develop, gain-map job
  done + failure fallback without retry, `psd_info` mapping + synthetic `PsdLayerBlend` job
  done/failed, `ZoomAt` command, `RemoveFile` navigation/drops/empty list, `FilesChanged`).
- Integration tests (`tests/end_to_end.rs`):
  - Generated temp folder with a 64×32 PNG (semi-transparent pixel), a 32×64 JPEG and a 16×16 PNG;
    real scanner + `ImageLoader`; asserts recorded `RenderCmd`s (`UploadImage` premultiplied bytes +
    `SetScene` Fit; zoom/mode/rotation scenes; Next → b.jpg; Fade transition `StartTransition` +
    `transition_end`; First from cache; Refresh keeps view state and ignores navigation while
    scanning; OpenFile single-item → parent scan keeping the file), `ViewerSnapshot` (incl.
    `file_size`, `image_mode`, `pixel_source_available`) and pixel-source sampling of the PNG
    (straight RGBA8) and JPEG.
  - Minimal flattened 8×4 RGB PSD (same layout as `scripts/gen_psd_compress_fixtures.py`) decoded
    through the real loader: asserts `psd_info` (P1 / flattened / CPU blend path / 0 layers / RGB /
    8-bit / 3 channels / `load_ms`) from the background probe, straight RGBA8 pixel sampling, and
    the `UploadImage` + `SetScene` commands.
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
- `ImageLoader::with_wgpu` is not called: the viewer does not run GPU-side decode/pre-upload jobs
  (`DisplayRequirements::device_id = None`); GPU demosaic is submitted by the viewer through
  `RenderCmd::SubmitJob` instead.
- `siv-render` `GpuJob` payloads use `Arc<[T]>` while siv-core hands out `Arc<Vec<T>>` (one copy at
  install, see Decisions 15); `DropImage` silently cancels queued jobs (no event), which the viewer
  relies on for evicted pending assets.
- `siv-core` additions for round 2 (all additive): `hdr::GainMapMetadata` + fields made public
  (re-exported as `siv_core::hdr::GainMapMetadata`) so the viewer can build `GainMapComposeJob`;
  `psb_layer_composite::probe_psd_layers` + `PsdLayerProbe` for `PsdInfo`; earlier round:
  `ImageLoader::set_output_wake`, public `HdrTiledSource`/`HdrTiledSourceKind`/`HdrTileBuffer`.
- `RawOsdInfo` has no camera/ISO fields and the loader exposes no decoded PSD layer planes or PSD
  composite timing; the viewer compensates with background EXIF/PSD probes and `load_ms`
  (request→install wall time).
- `siv-core` `PsdSectionIndex::parse` is public; `parse_layer_records` remains private (wrapped by
  `probe_psd_layers`).