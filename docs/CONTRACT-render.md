# Canvas renderer contract (`siv-render` ↔ engine)

Status: milestones 1–7 (SDR static image, tiling, HDR tone-map, transitions, GPU compute jobs). GPL-3.0-only.

`CanvasRenderer` is a `nsh_gpu::GpuRenderer` running on NSH's GPU render
thread. The engine thread and worker threads never touch wgpu: they push
`RenderCmd`s through a `CanvasBridge` (one bridge per GPU view) and the
bridge wakes the renderer through the `GpuWaker` NSH hands to `prepare`.
The renderer talks back only through `GpuFrame::emit(name, JsonValue)`, which
arrives in the app as the GPU view's `on_native_event` (Rust: `NativeEvent
{ name, data }`).

```rust
let bridge = CanvasBridge::new();
// App component: gpu_view().flex_1().renderer({
//     let bridge = bridge.clone();
//     move || CanvasRenderer::new(bridge.clone())
// })
//     .on_native_event(move |ev: &NativeEvent| { ... })
// Engine / worker thread:
bridge.upload_image(ImageUpload::new(id, w, h, pixels));
bridge.set_scene(Scene::new(Some(id)).with_zoom(1.0));
```

## Commands (`RenderCmd`, `crates/siv-render/src/bridge.rs`)

All payloads are plain data / `Arc<[u8]>`; no wgpu types cross the bridge.
Commands are processed in order at the start of the next `render()`.

| Variant | Fields | Meaning |
|---|---|---|
| `SetBackground([f32; 4])` | sRGB-encoded RGBA, 0..=1 | Clear colour (written as-is into the 8-bit UNORM target; alpha is premultiplied as usual — use alpha 1.0). |
| `UploadImage(ImageUpload)` | `id: ImageId` (`u64`), `width: u32`, `height: u32`, `pixels: Arc<[u8]>` | Upload or replace an SDR image. `pixels` is RGBA8, row-major, tightly packed, `width * height * 4` bytes, **sRGB-encoded with premultiplied alpha** (the bytes egui's `ColorImage::from_rgba_unmultiplied` produces: `c' = round(c * a / 255)` per RGB channel; opaque images are unchanged). `width`/`height` are also the image's source size for layout. |
| `UploadTile(TileUpload)` | `id`, `tile_size`, `col`, `row`, `width`, `height`, `pixels: Arc<[u8]>` | Upload or replace one tile of a tiled image (same RGBA8 premultiplied sRGB bytes as `UploadImage`). `col`/`row` index a grid of `tile_size`-pixel tiles from the image's top-left; `width`/`height` are the tile's pixel size (≤ `tile_size`; edge tiles are clipped). The first tile of a new `tile_size` for an id drops older-grid tiles of that id. |
| `UploadHdrImage(HdrImageUpload)` | `id`, `width`, `height`, `pixels: Arc<[f32]>`, `color_space`, `transfer`, `reference`, `sdr_grade_clamp` | Upload or replace a linear HDR float plane: RGBA32F, `width * height * 4` floats, row-major. Drawn tone-mapped to SDR (see "HDR"), taking precedence over an SDR texture uploaded for the same id (which stays as fallback). |
| `SetToneMap(ToneMapSettings)` | `{ exposure_ev, sdr_white_nits, max_display_nits }` | Replace the tone-map settings used for every HDR plane/tile; re-renders without re-uploading (active HDR transition snapshots rebuild too). |
| `UploadHdrTile(HdrTileUpload)` | `id`, `tile_size`, `col`, `row`, `width`, `height`, `pixels: Arc<[f32]>`, `color_space`, `transfer`, `reference`, `sdr_grade_clamp` | Upload or replace one tile of a tiled HDR image (RGBA32F, `width * height * 4` floats; same metadata as `UploadHdrImage`). Same grid geometry and LRU budget as `UploadTile`; each visible tile is tone-mapped to SDR by the HDR pass. A full SDR preview texture (`UploadImage` + `Scene::source_size`) under the same id is drawn underneath; the first tile of a new `tile_size` for an id drops older-grid tiles (SDR and HDR) of that id. |
| `SetUploadBudget { bytes }` | per-frame upload byte budget | Row-band limit for all uploads in one frame (clamped to ≥ 1). Default 16 MiB; choose a tier with `recommend_upload_budget(w_pt, h_pt, scale)` or pass 16/32/64 MiB directly. Remembered on the bridge: a renderer made later from the same bridge (view remount / reopened device) starts with it. |
| `SetCachePath(Option<PathBuf>)` | path or `None` | On-disk wgpu pipeline-cache file. Used only on devices with `Features::PIPELINE_CACHE` (Vulkan; DX12 typically reports no cache and this is a no-op). Reads happen on a loader thread, writes on a helper thread after the first rendered frame and on drop; all I/O errors are ignored. `None` disables it; never-set falls back to the `SIV_RENDER_PIPELINE_CACHE` env var at renderer creation. Remembered on the bridge like `SetUploadBudget`. |
| `StartTransition(TransitionStart)` | `style`, `from: Option<ImageId>`, `to: Option<ImageId>`, `forward: bool`, `duration_ms: u32` | Play a transition from the outgoing image to the incoming one (see "Transitions"). |
| `DropImage(ImageId)` | id | Drop the GPU image (full texture, HDR plane **and** tiles) and cancel any queued uploads for that id. |
| `ClearImages` | — | Drop every GPU image/tile and cancel every queued upload. |
| `SetScene(Scene)` | see below | Replace the static scene. |
| `SubmitJob(GpuJob)` | `RawDemosaic(RawDemosaicJob)`, `PsdLayerBlend(PsdLayerBlendJob)`, `GainMapCompose(GainMapComposeJob)` | Queue a GPU compute job (see "Compute jobs"). The result is stored under the job's `output: ImageId`; events `job_done` / `job_failed`. |
| `Redraw` | — | Render one frame although nothing changed. |

Convenience wrappers on `CanvasBridge`: `set_background`, `upload_image`,
`upload_tile`, `upload_hdr_image`, `upload_hdr_tile`, `set_tone_map`,
`set_scene`, `drop_image`, `clear_images`, `start_transition`,
`set_upload_budget`, `set_cache_path`, `submit_job`, `redraw`, plus
`push(cmd)` and `wake()`. All are thread-safe (`CanvasBridge: Send + Sync + Clone`).
`SetUploadBudget` and `SetCachePath` are also remembered in the bridge's shared
state, so a `CanvasRenderer` made later from the same bridge (remounted view or
reopened device) starts with them instead of the defaults.

### `Scene`

Built with `Scene::new(Option<ImageId>)` plus `with_scale_mode`,
`with_zoom`, `with_pan`, `with_rotation`, `with_filter` (defaults: fit to
window, zoom 1.0, pan 0, rotation 0, linear filter). Fields:

- `image: Option<ImageId>` — image to draw; `None` (or an id that is not
  uploaded) draws only the background.
- `scale_mode: ScaleMode::FitToWindow | OriginalSize` (upstream `ScaleMode`).
- `zoom: f32` — `FitToWindow`: multiplier on the fit scale (1.0 = fit);
  `OriginalSize`: **physical** screen pixels per image pixel (1.0 = 1:1).
  Non-finite or ≤ 0 falls back to 1.0.
- `pan: [f32; 2]` — offset from the canvas centre in **logical points**
  (x right, y down), multiplied by `GpuFrame::scale()`.
- `rotation: u8` — clockwise quarter turns, reduced mod 4.
- `filter: FilterMode::Linear | Nearest` — bilinear (upstream always uses
  linear for SDR textures) or nearest-neighbour.
- `source_size: Option<[u32; 2]>` (`with_source_size(w, h)`) — full source
  size in image pixels when it differs from the uploaded texture: tiled
  images, or a downscaled preview shown at the original resolution. `None`
  uses the full texture's dimensions. Required for tiled images that have no
  full texture (the renderer falls back to the extent covered by tiles).

Geometry matches upstream `compute_display_rect` / `compute_plane_layout`:
the canvas is the GPU view's whole box (`(0,0)`–`frame.size()` in points,
`frame.width() × frame.height()` physical pixels), and the renderer works
in physical pixels (`frame.scale()` is `pixels_per_point`).

## Uploads and budgets

`UploadImage` / `UploadTile` / `UploadHdrImage` / `UploadHdrTile` never block
the render thread for more than one frame's budget. The renderer queues jobs
and drains them in row bands with `queue.write_texture` inside `render()`,
spending at most the current per-frame budget: **16 MiB by default**
(`DEFAULT_UPLOAD_BUDGET`; tiers `SDR_UPLOAD_BUDGET_TIERS = [16, 32, 64]` MiB
like upstream). One band is always written per frame even when the budget is
smaller than a row, so progress is guaranteed and a frame may exceed the
budget by less than one row. When a job spans frames the renderer calls its
own waker for the next frame; the image is drawn once its last band is
written. `CanvasRenderer::with_upload_budget` overrides the budget for tests.

Choosing a tier: `siv_render::recommend_upload_budget(width_pt, height_pt,
scale)` maps the canvas size (logical points × `GpuFrame::scale()`) to a tier
— ≤ 4 MP physical → 16 MiB, ≤ 16 MP → 32 MiB, more → 64 MiB (documented
heuristic; the default stays 16 MiB). Push it with
`bridge.set_upload_budget(recommend_upload_budget(w, h, scale))` at startup
and on resize (`RenderCmd::SetUploadBudget { bytes }`). The bridge remembers
the last value, so a renderer created later (view remount, reopened device)
starts with it and reports it in `renderer_ready.upload_budget`.

A replacement upload of an id that is already on the GPU keeps the old
texture visible until the new one completes. Invalid uploads (empty,
`pixels.len()` mismatch, tile larger than its grid pitch, or larger than
`device.limits().max_texture_dimension_2d`) are dropped and reported with an
`upload_rejected` event; they never panic the renderer.


## Events (renderer → engine)

Parsed from `on_native_event` (`event.name`, `event.data` as JSON):

| Name | When | Data |
|---|---|---|
| `renderer_ready` | Once per renderer/device, on its first rendered frame (also after the device was rebuilt and `prepare` ran again). | `{ renderer, width, height, scale, format, upload_budget, pipeline_cache }` (`pipeline_cache`: whether this device has a wgpu pipeline cache) |
| `image_uploaded` | A full image's or HDR plane's last row band was written and it is drawable. | `{ image, width, height, hdr }` |
| `tile_uploaded` | An SDR tile's last row band was written and the tile is drawable. | `{ image, tile_size, col, row, width, height }` |
| `hdr_tile_uploaded` | An HDR tile's last row band was written and the tile is drawable. | `{ image, tile_size, col, row, width, height }` |
| `upload_rejected` | An `UploadImage`, `UploadTile`, `UploadHdrImage` or `UploadHdrTile` was refused. | `{ image, reason }` (+ `tile: [col, row]` for tiles); reason ∈ `"empty"`, `"size_mismatch"`, `"too_large"`. |
| `job_done` | A `SubmitJob` job finished its last step and its output image is registered and drawable. | `{ image, kind, width, height, hdr }`; `kind` ∈ `"raw_demosaic"`, `"psd_layer_blend"`, `"gain_map_compose"`; `hdr` is `true` for RAW demosaic / gain-map compose (linear HDR plane) and `false` for PSD layer blend (premultiplied sRGB SDR image). |
| `job_failed` | A `SubmitJob` job was rejected at submission (or failed to encode). | `{ image, kind, reason }`; `kind` as above; `reason` ∈ `"empty"`, `"size_mismatch"`, `"too_large"` (plus internal `"uniform_ring_exhausted"` / `"clip_group_missing"`). |
| `transition_start` | A `StartTransition` was accepted (style already resolved if it was `Random`). | `{ style, from, to, forward, duration_ms }` |
| `transition_end` | The transition's final frame was drawn (the static scene path draws it); emitted on the next rendered frame for `style: None` / `duration_ms: 0`. | `{ style, from, to, forward, duration_ms }` |
| `frame_stats` | Every rendered frame. | `{ frame, renderer, width, height, scale, format, image, drawn, transition_drawn, transition, transition_progress, snapshots, uploads, tiles_uploaded, hdr_tiles_uploaded, upload_chunks, upload_bytes, pending_uploads, pending_upload_bytes, jobs_done, jobs_failed, pending_jobs, job_chunks, job_bytes, tiles_drawn, tiles_resident, tile_bytes, hdr_tiles_drawn, hdr_tiles_resident, hdr_tile_bytes, hdr, exposure_ev, zoom, rotation, animating }` |

`renderer_ready` is the resync point: GPU textures belong to the device they
were made on, and NSH closes a surface's device after it has had no GPU views
for a while (and gives every window its own device). When the app receives
`renderer_ready` it should (re)send everything the canvas needs —
`SetBackground`, `SetScene`, and `UploadImage` for every image that should
stay resident. Uploads are idempotent; on the very first mount resending is
harmless. A remounted view (new `CanvasRenderer` from the same bridge, same
or new device) works the same way.

## Compute jobs (`GpuJob`, `crates/siv-render/src/jobs/`)

Jobs run on the render thread at the start of `render()`, after commands are
drained and **before** the frame is drawn, in submission order. All compute
pipelines/layouts are created in `prepare` (one set per device); each job's
input/output textures are created while it runs and released afterwards. A job
is a plain-data value (`Send + Sync + Clone`, pixel data as `Arc<[..]>`) and
produces an image under the caller-chosen `output: ImageId` in the renderer's
image table:

- `RawDemosaic` and `GainMapCompose` register a **linear scene-referred HDR
  float plane** (`Rgba32Float`, colour space `LinearSrgb`, transfer `Linear`,
  reference `SceneLinear`, no SDR-grade clamp). It is drawn through the normal
  HDR tone-map path and follows later `SetToneMap` commands.
- `PsdLayerBlend` registers an **SDR image** (premultiplied sRGB RGBA8, exactly
  the byte semantics of `UploadImage`), drawn through the normal SDR path.

A completed job replaces any existing image of either kind under the same id
(and clears the other table's entry for that id, unlike `UploadImage` which
keeps an SDR fallback under an HDR plane). The output becomes drawable in the
same frame it completes, so `submit_job(...)` immediately followed by
`set_scene(Scene::new(Some(output)))` shows the result as soon as the job
finishes. `job_done { image, kind, width, height, hdr }` is emitted on that
frame before `frame_stats`; `frame_stats` reports `jobs_done`, `jobs_failed`,
`pending_jobs`, `job_chunks`, `job_bytes` for the frame.

**Budgeting.** `DEFAULT_JOB_BUDGET` = 16 MiB per frame
(`CanvasRenderer::with_job_budget(bytes)` overrides). A job's inputs are
uploaded in row bands with `queue.write_texture`; once all inputs are in, its
compute passes are recorded into `frame.encoder()` and its output texture size
is reserved against the budget. Each frame processes the front job(s) strictly
in order while budget remains and always makes progress: if a job's inputs
remain it uploads at least one band; if its output alone exceeds the budget it
still dispatches on a frame where nothing else ran. While jobs remain pending
the renderer calls its waker for another frame (`animating()` stays
`transition.is_some()`). A single job's compute dispatch is one frame step
(GPU execution itself is asynchronous); the CPU-side upload, allocation and
command-encoding work is what the budget bounds.

**Validation and cancellation.** Jobs are validated when the command is
processed (non-zero sizes, `pixels.len()` matches `width * height * (bpp)`,
dimensions ≤ `max_texture_dimension_2d`); an invalid job is never queued and
emits `job_failed { image, kind, reason }` on that frame. `DropImage(id)`
also drops queued jobs whose `output == id` (no `job_done` / `job_failed` is
emitted for them) and `ClearImages` drops every queued job. Pending jobs are
CPU-side and survive a device rebuild; their GPU upload progress restarts after
`prepare` on the new device. Two jobs with the same output id both run in
submission order, each emitting `job_done`; the later one wins.

### `RawDemosaic(RawDemosaicJob)`

Port of upstream `src/hdr/raw_demosaic_gpu.rs` (two-pass LibRaw PPG demosaic:
`cs_ppg_green` writes an `R32Float` green plane with a 22×22 CFA/luma
workgroup tile and ±3 mirrored CFA neighbours; `cs_ppg_rgb` interpolates R/B,
applies `rgb_cam`, truncates+clips to `[0, 65535]` and multiplies by
`scene_color_scale / 65535`). Fields: `output`, `width`, `height`,
`raw_pixels: Arc<[u16]>` (`width * height`, CFA samples as the upstream host
prepared them — after LibRaw `raw2image_ex` + `scale_colors`), `black_level:
[f32; 4]`, `cfa_scale: [f32; 4]`, `bayer_pattern: [u32; 4]` (0 = R, 1 = G,
2 = B, 3 = G2; RGGB = `[0, 1, 1, 2]`), `rgb_cam: [f32; 12]` (3×4 row-major,
4th column unused), `scene_color_scale: [f32; 3]`. Builders: `new(output, w, h,
raw_pixels)` (identity matrix/scale, RGGB) + `with_*`. `black_level` /
`cfa_scale` are packed into the uniform for parity with the upstream struct
(the shader does not read them; the host already applied them).

### `PsdLayerBlend(PsdLayerBlendJob)`

Port of upstream `src/psb_layer_blend_gpu.rs` + `psb_blend_gpu_shaders.rs`.
Fields: `output`, `width`, `height`, `initial_canvas: Option<Arc<[u8]>>`
(straight RGBA8, `None` = transparent), `layers: Vec<PsdBlendLayer>`
(bottommost first). `PsdBlendLayer { left: i32, top: i32, width, height, blend:
[u8; 4], clipping: u8, pixels: Arc<[u8]> }`: straight (non-premultiplied) RGBA8
pixels with layer opacity/masks already folded into alpha by the decoder, PSD
4-byte blend key, non-zero `clipping` = clipped to the base layer below.
Supported blend keys: all 20 upstream separable modes (`norm`, `scrn`, `lddg`,
`mul `, `over`, `sLit`, `hLit`, `vLit`, `lLit`, `pLit`, `hMix`, `diff`,
`excl`, `subt`, `fdiv`, `dark`, `idiv`, `lbrn`, `lite`, `div `) **plus** the
non-separable / per-pixel modes (`hue `, `sat `, `colr`, `lum `, `dkCl`, `lgCl`,
ISO 32000-1 formulas from upstream `psb_blend_nonseparable*.rs`, added as
`cs_blend_hue` … `cs_blend_lighter_color` in `psb_blend.wgsl`); `pass`,
`diss` and unknown keys behave as Normal (matching upstream's CPU path).
Clipping groups use the upstream scratch-texture algorithm (base layer
materialised, clipped layers blended into it, base-alpha mask applied, group
blended onto the canvas with the base layer's blend key). Empty (0-sized)
layers are skipped. After the stack, `cs_premultiply` converts the straight
RGBA8 canvas to premultiplied sRGB bytes and the result is copied into an
`Rgba8UnormSrgb` texture (`Rgba8Unorm`/`Rgba8UnormSrgb` are copy-compatible)
— no CPU readback. The job has no minimum-size gate (unlike upstream's
512×512 admission heuristic); small canvases work too.

### `GainMapCompose(GainMapComposeJob)`

Port of upstream `src/hdr/jpeg_compose_gpu.rs` (ISO 21496-1 / Ultra HDR JPEG
gain-map compose): `sdr_pixels` (RGBA8, sRGB-encoded) sampled bilinearly against
`gain_pixels` (RGBA8 gain map, `gain_width × gain_height`), then `boost =
2^(min + (max − min) · gain^(1/gamma) · weight)`, `hdr = max((linear(SDR) +
offset_sdr) · boost − offset_hdr, 0)`, alpha from the SDR primary. Fields:
`output`, `width`, `height`, `sdr_pixels: Arc<[u8]>`, `gain_width`,
`gain_height`, `gain_pixels: Arc<[u8]>`, `gain_map_min/max: [f32; 3]`, `gamma:
[f32; 3]`, `offset_sdr/hdr: [f32; 3]`, `hdr_capacity_min`, `hdr_capacity_max`,
`target_hdr_capacity` (default `DEFAULT_MAX_DISPLAY_NITS /
DEFAULT_SDR_WHITE_NITS`). `gain_weight = gain_map_weight(hdr_capacity_min,
hdr_capacity_max, target_hdr_capacity)` is the ported upstream
`hdr::gain_map::gain_map_weight` (also exported as `siv_render::gain_map_weight`).
The WGSL is the upstream full-frame + tile shader; this job uses the full-frame
`cs_compose_jpeg_gain` entry (orientation/tile fields are zero; oriented or
tiled sources should pre-orient/pass the physical primary).

## Rendering model

- `animating()` is `false` for static SDR scenes: NSH renders only when the
  view's size/scale changes, a prop changes, or the bridge wakes the
  renderer. Zoom/pan/rotate keystrokes therefore re-render exactly one frame
  each (visible as one `frame_stats` per command batch).
- The target is 8-bit UNORM, **BGRA on Windows and RGBA elsewhere**
  (`frame.format()`), holding **sRGB-encoded, premultiplied** colours. The
  fragment shader samples an `Rgba8UnormSrgb` texture (hardware sRGB decode
  → linear filtering), then encodes linear → sRGB itself. Blend is
  premultiplied `One / OneMinusSrcAlpha` (matching upstream egui's blend
  space). Pipelines exist for both `Bgra8Unorm` and `Rgba8Unorm`; any other
  format clears only (with a warning) instead of panicking.
- The clear colour is written raw into the UNORM target, so
  `SetBackground` takes sRGB-encoded values.
- `render()` tolerates partial state: no image, image not uploaded yet,
  dropped image, pending uploads, zero-size frame → background clear only.
- The engine may call `push`/`wake` before `prepare` ran; commands queue in
  the bridge and the first frame after `prepare` drains them.

## What the app must do per feature (this milestone)

- **Show an image**: pick an `ImageId`, premultiply the decoded RGBA8 pixels
  (sRGB), `upload_image(ImageUpload::new(id, w, h, pixels))`, then
  `set_scene(Scene::new(Some(id)))`.
- **Resize**: nothing — the next frame (triggered by NSH for the new view
  size) recomputes the quad from `frame.width()/height()/scale()`.
- **Zoom / pan / rotate / fit ↔ 1:1 / filter**: `set_scene(...)` with the
  new `Scene`. Upstream helpers map directly: `zoom_factor` → `zoom`,
  `current_rotation` → `rotation`, `pan_offset` (egui points) → `pan`;
  "Original Size" → `ScaleMode::OriginalSize`.
- **Switch image**: `set_scene(Scene::new(Some(new_id)))`; upload `new_id`
  first (or in the same batch — both are applied before the frame is drawn
  if it fits the budget). Keep the old image resident for preloading, drop it
  with `drop_image(id)` when evicted; `clear_images()` on directory change.
- **Background**: `set_background([r, g, b, 1.0])` with sRGB components.
- **Device / view remount**: on `renderer_ready`, resend background, scene and
  resident uploads. Use one `CanvasBridge` per GPU view.

## Tiling

Images too large for one texture (upstream tiles above
`TILED_THRESHOLD` = 64 MP) are uploaded as tiles and drawn tile by tile:

1. Engine sets `Scene::new(Some(id)).with_source_size(full_w, full_h)`.
2. Engine uploads the tiles that intersect the canvas with
   `UploadTile` (optionally also `UploadImage` for the same id as a
   low-resolution preview; it is drawn underneath the tiles). Tile geometry
   matches upstream `tile_cache.rs`: `cols = ceil(w / tile_size)`,
   `rows = ceil(h / tile_size)`, edge tiles clipped.
3. Renderer keeps a GPU tile cache per tile key `(id, tile_size, col, row)`
   with an LRU byte budget (`DEFAULT_TILE_BUDGET_BYTES` = 256 MiB; override
   with `CanvasRenderer::with_tile_budget`). Tiles used by a frame are never
   evicted by that frame.
4. Every frame the renderer draws only tiles whose rotated bounds intersect
   the canvas (culling), rotated/panned/zoomed with the same layout as the
   full image.

For requesting the right tiles, the engine can reuse the renderer's own math:
`siv_render::compute_plane_layout(...)` + `siv_render::visible_tile_coords(
&layout, [w, h], tile_size, canvas_px)` (canvas size in physical pixels, e.g.
from the layout/chrome size × scale, or simply request all tiles around the
visible rect). `siv_render::tile_pixel_rect` gives a tile's pixel size for
clipped edge tiles. Tiles larger than the device's
`max_texture_dimension_2d` are rejected; 256/512/1024 px tiles are safe
everywhere.

**HDR tiles.** Tiled HDR images use `UploadHdrTile(HdrTileUpload { id,
tile_size, col, row, width, height, pixels: Arc<[f32]>, color_space,
transfer, reference, sdr_grade_clamp })` instead of `UploadTile` (same grid,
same culling, same shared LRU byte budget as SDR tiles; `hdr_tiles_drawn`,
`hdr_tiles_resident`, `hdr_tile_bytes` in `frame_stats`; event
`hdr_tile_uploaded`). Each tile is an `Rgba32Float` texture drawn by the HDR
tone-map pass with its own tone-map uniform (`SetToneMap` updates every
tile). An optional full SDR preview texture (`UploadImage` +
`Scene::source_size`) with the same id is drawn underneath the HDR tiles, as
for SDR tiles. A full `UploadHdrImage` plane with the same id takes
precedence over tiles; when the scene declares `source_size` larger than the
plane's dimensions, the plane is a preview and the HDR tiles are drawn on
top. Tiles default to scene-linear sRGB (`LinearSrgb`, `Linear`,
`SceneLinear`, `sdr_grade_clamp = false`); use the `with_*` builders for
other content.
## HDR

`UploadHdrImage` takes an RGBA32F plane in linear light plus its colour
metadata (`HdrColorSpace`, `HdrTransfer`, `HdrReference`,
`sdr_grade_clamp`; discriminants match upstream `src/hdr/types.rs`). The
renderer keeps it in an `Rgba32Float` texture and draws it with
`hdr.wgsl` — a port of upstream `HDR_IMAGE_PLANE_SHADER`'s
`SdrToneMap` branch: manual bilinear / footprint downsampling with
`textureLoad` (Rgba32Float is not filterable), transfer decode (sRGB /
BT.709 / PQ / HLG), colour-space conversion (Rec.2020 / Display P3 /
ACES2065-1 / XYZ → linear sRGB), then:

- scene-linear / PQ / HLG content: `display_scale = sdr_white / max(max_display,
  sdr_white)`, Reinhard `rgb / (1 + rgb)`, gamma 2.2 encode;
- display-referred sRGB (`transfer == Srgb` and `reference != SceneLinear`):
  clamp, piecewise IEC 61966-2-1 sRGB encode;
- both apply `exposure_ev` (`* 2^EV`) first.

Defaults (upstream): `exposure_ev = 0`, `sdr_white_nits = 203`,
`max_display_nits = 1000`. `SetToneMap` rewrites each plane's (and each
tile's) uniform buffer and redraws the frame; no pixel re-upload. HDR output
is always SDR tone-mapped (NSH's target is 8-bit UNORM); native HDR output is
not implemented.

**HDR tiles** (>64 MP HDR sources, or any tiled float source): upload
`UploadHdrTile` per visible tile with `Scene::with_source_size(full_w,
full_h)` (see "Tiling"). Missing tiles leave the background or an SDR
preview texture (same id) visible. The `hdr` flag in `frame_stats` is `true`
when the scene image has an HDR plane or drew HDR tiles. Gain-map compose
(ISO 21496 / Apple HEIC / JPEG_R) is still a compute job (`GainMapCompose`)
whose output is a linear HDR plane; deferred HEIC/AVIF/JXL gain-map pipelines
are listed under "Remaining work".

## Transitions

`StartTransition(TransitionStart { style, from, to, forward, duration_ms })`
starts an animation: NSH renders every display frame while
`CanvasRenderer::animating()` is `true` (it returns `self.transition.is_some()`),
and the static quad draw is replaced by one fullscreen two-texture pass
(`transition.wgsl`, bind groups: outgoing SDR texture + sampler, incoming SDR
texture + sampler, uniform). When the elapsed time reaches `duration_ms` the
renderer drops the transition (so `animating()` becomes false), draws the
normal static scene as the final frame and emits `transition_end`.

`TransitionStyle` options and how they map to upstream
(`compute_transition_params` / `standard/draw.rs` / `standard/transitions.rs`):

| Style | Motion |
|---|---|
| `None` | No animation; emits `transition_end` on the next frame. |
| `Fade` | Incoming alpha = cubic-out(t); outgoing alpha = 1 - t, underneath. |
| `ZoomFade` | As Fade, incoming scales 0.95 → 1, outgoing scales 1 → 1.05 about centre. |
| `Slide` | Incoming offset `dir·(1 - ease_out)·canvas_width`; outgoing static underneath. |
| `Push` | Incoming `dir·(1 - ease_out)·W`, outgoing `-dir·ease_out·W`. |
| `PageFlip` | Wipe at `clip_x` across the union of both destinations (smoothstep), 40 pt shadow strip. |
| `Ripple` | Incoming revealed inside a circle of radius `max_radius·smoothstep(t)` from the incoming image centre; 4 decorative rings. |
| `Curtain` | Incoming opens from the centre (`±ease_out·half_width`); outgoing halves slide apart; 30 pt split shadows. |
| `Random` | Resolved by the renderer to one of the seven pool styles. |

`forward` selects the direction of Slide/Push/PageFlip (next vs previous).
Both images use the current `Scene` transform (scale mode, zoom, pan,
rotation) applied to their own dimensions; `to` defaults to `scene.image`;
`from: None` comes from the plain background. Blending is done in linear
premultiplied light through the same sRGB-encoded UNORM output as the SDR
pass; shadow/ring alpha and sizes scale with `frame.scale()`. A new
`StartTransition` replaces a running one silently. Keep `from` resident until
`transition_end`.

### Layers: full SDR texture first, then internal snapshots

Each side (`from`, `to`) is sampled from an SDR texture:

1. **Full SDR texture** (`UploadImage` / job output with that id) when
   resident — preferred, exactly as before. For the incoming side the layout
   uses `Scene::source_size` when set (so a downscaled preview stretches over
   the full image extent).
2. **Internal snapshot** when the id has no full SDR texture but resident
   pixels of another kind: an HDR plane (`UploadHdrImage`, tone-mapped to SDR
   with the current `SetToneMap` settings), SDR tiles (`UploadTile`), or HDR
   tiles (`UploadHdrTile`, tone-mapped per tile). The renderer composes those
   into a private `Rgba8Unorm` texture covering the full logical image extent
   (sampled as sRGB), at most `TRANSITION_SNAPSHOT_MAX_SIDE` = 4096 px on the
   longer side (larger extents are downscaled, aspect preserved; layout
   still uses the full logical size). Missing tiles stay transparent, so the
   canvas background shows through them. The logical extent comes from
   `Scene::source_size` remembered per image id when it was last the scene's
   image, else from the extent covered by the resident tiles / plane.
3. Snapshots are built at the start of the frame after `StartTransition`
   (using pixels uploaded by that frame) and rebuilt whenever resident pixels
   or tone-map settings change while the transition runs; they are dropped
   when the transition ends, is replaced, or when the id is dropped/cleared.
   While any snapshot exists `frame_stats.snapshots` is non-zero.

Graceful behaviour: if `from` is `Some(id)` and neither a full SDR texture nor
a snapshot can be built from it (nothing resident for that id, e.g. tiles
were never uploaded or were dropped), the transition is skipped — the
renderer emits `transition_start` then `transition_end` on the same frame and
draws the static scene. If `to` is not drawable yet the transition still
runs with the outgoing side only (the incoming layer / its snapshot appears
as soon as its pixels are resident). The engine therefore only needs to
keep the outgoing id's textures or tiles resident until `transition_end` —
no SDR fallback/preview texture is required for tiled-only or HDR-only
images.

Implementation notes: the transition pipeline is a fullscreen-triangle
pipeline with **no vertex buffer layout** (wgpu rejects a draw into a pipeline
that declares vertex buffers that are not bound — an early version shared the
quad pipeline and every transition draw failed validation silently while the
view kept its previous frame). Style/has-from/has-to/forward travel in the
uniform as an integer-valued float (not `f32::from_bits` bit tricks, whose
small bit patterns are denormals and may be flushed to zero on the GPU).
`frame_stats.transition_progress` reports the progress used for that frame.

## Remaining work (not implemented in this round)

- **Remaining upstream GPU jobs** (not ported here; CPU paths stay):
  Apple HEIC gain-map compose (`heif_apple_gain_map_gpu.rs` /
  `apple_compose_gpu.rs`), AVIF gain-map compose, JXL deferred gain-map
  compose, Ultra HDR deferred multi-stage compose, RAW GPU bootstrap preview,
  and oriented/tiled gain-map compose (the `cs_compose_jpeg_gain_tile` entry
  is compiled but not wired to a job payload).
- **Pipeline cache coverage**: the on-disk cache (`SetCachePath` /
  `SIV_RENDER_PIPELINE_CACHE`) is only created on devices with
  `wgpu::Features::PIPELINE_CACHE` (Vulkan; on the DX12 devices NSH opens on
  Windows `renderer_ready.pipeline_cache` is normally `false` and the setting
  is a no-op). Compute-job pipelines (`jobs/`) are not passed the cache, and
  cache bytes loaded on the helper thread are only picked up by a `prepare`
  that runs after the load finishes (a renderer prepared earlier starts with an
  empty cache and still saves on exit).
- **Transition snapshots**: a snapshot is a per-transition GPU texture
  (≤ 4096 px longer side) rebuilt whenever resident pixels / tone map change;
  very large tiled images rebuild it on each newly arrived tile batch during
  the transition. Missing tiles are transparent in the snapshot (no attempt
  to fetch them). `Scene::source_size` should be set while a tiled image is
  shown so its outgoing snapshot knows the full extent; otherwise the extent
  covered by the resident tiles is used.
- **Transition HDR fidelity**: HDR sides are tone-mapped into the 8-bit SDR
  snapshot at snapshot-build time (the HDR float plane/tiles themselves are
  not sampled by the transition shader), so an HDR image inside a transition
  is limited to 8-bit SDR with the current tone map.

New variants will be added to `RenderCmd` without changing the existing
ones; `Scene` gains fields with `with_*` builders and `Default`.

## Verification harness

An out-of-tree harness lives at
`C:\Users\mei\AppData\Local\Temp\opencode\harness-render` (NSH Rust app
depending on this crate by path). It loads `assets/screenshot.jpg`,
procedural pattern/big/tiled/HDR-plane/HDR-tile images, waits for
`renderer_ready`, then drives the bridge from keys and mouse (zoom, pan,
filter, rotation, fit/1:1, background, banded big upload, `UploadTile` grid,
HDR plane + EV, HDR tiles `j`, the eight transition styles, `x`/`z` Fade /
style cycle, `c` transition from the displayed image incl. tiled-only/HDR-only
snapshots, `v` transition to the tiled-only image, `d` drop the tiled id to
exercise the graceful skip, `k` cycle upload budgets, redraw, view
unmount/remount) and logs every emitted event to `harness.log` / stdout.

`C:\Users\mei\AppData\Local\Temp\opencode\harness-jobs` is the copy used
for compute jobs: it submits synthetic `RawDemosaic`, `PsdLayerBlend`
(separable + non-separable + clipping) and `GainMapCompose` jobs from keys
(`j` RAW, `k` PSD, `u` gain map, `o` gain map +2 EV, `v` invalid job),
logs `job_done`/`job_failed`, and displays each result with
`SetScene(Some(output))`.