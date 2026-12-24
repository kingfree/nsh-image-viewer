# Canvas renderer contract (`siv-render` ↔ engine)

Status: milestones 1–6 (SDR static image, tiling, HDR tone-map, transitions). GPL-3.0-only.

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
| `SetToneMap(ToneMapSettings)` | `{ exposure_ev, sdr_white_nits, max_display_nits }` | Replace the tone-map settings used for every HDR plane; re-renders without re-uploading. |
| `StartTransition(TransitionStart)` | `style`, `from: Option<ImageId>`, `to: Option<ImageId>`, `forward: bool`, `duration_ms: u32` | Play a transition from the outgoing image to the incoming one (see "Transitions"). |
| `DropImage(ImageId)` | id | Drop the GPU image (full texture, HDR plane **and** tiles) and cancel any queued uploads for that id. |
| `ClearImages` | — | Drop every GPU image/tile and cancel every queued upload. |
| `SetScene(Scene)` | see below | Replace the static scene. |
| `Redraw` | — | Render one frame although nothing changed. |

Convenience wrappers on `CanvasBridge`: `set_background`, `upload_image`,
`drop_image`, `clear_images`, `set_scene`, `redraw`, plus `push(cmd)` and
`wake()`. All are thread-safe (`CanvasBridge: Send + Sync + Clone`).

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

`UploadImage` never blocks the render thread for more than one frame's
budget. The renderer queues jobs and drains them in row bands with
`queue.write_texture` inside `render()`, spending at most **16 MiB per
frame** by default (`DEFAULT_UPLOAD_BUDGET`; tiers
`SDR_UPLOAD_BUDGET_TIERS = [16, 32, 64] MiB` like upstream). When a job
spans frames the renderer calls its own waker for the next frame; the image
is drawn once its last band is written. `CanvasRenderer::with_upload_budget`
overrides the budget (tests). A replacement upload of an id that is already
on the GPU keeps the old texture visible until the new one completes.

Invalid uploads (empty, `pixels.len()` mismatch, or larger than
`device.limits().max_texture_dimension_2d`) are dropped and reported with
an `upload_rejected` event; they never panic the renderer.

## Events (renderer → engine)

Parsed from `on_native_event` (`event.name`, `event.data` as JSON):

| Name | When | Data |
|---|---|---|
| `renderer_ready` | Once per renderer/device, on its first rendered frame (also after the device was rebuilt and `prepare` ran again). | `{ renderer, width, height, scale, format, upload_budget }` |
| `image_uploaded` | A full image's or HDR plane's last row band was written and it is drawable. | `{ image, width, height, hdr }` |
| `tile_uploaded` | A tile's last row band was written and the tile is drawable. | `{ image, tile_size, col, row, width, height }` |
| `upload_rejected` | An `UploadImage` or `UploadTile` was refused. | `{ image, reason }` (+ `tile: [col, row]` for tiles); reason ∈ `"empty"`, `"size_mismatch"`, `"too_large"`. |
| `transition_start` | A `StartTransition` was accepted (style already resolved if it was `Random`). | `{ style, from, to, forward, duration_ms }` |
| `transition_end` | The transition's final frame was drawn (the static scene path draws it); emitted on the next rendered frame for `style: None` / `duration_ms: 0`. | `{ style, from, to, forward, duration_ms }` |
| `frame_stats` | Every rendered frame. | `{ frame, renderer, width, height, scale, format, image, drawn, transition_drawn, transition, transition_progress, uploads, tiles_uploaded, upload_chunks, upload_bytes, pending_uploads, pending_upload_bytes, tiles_drawn, tiles_resident, tile_bytes, hdr, exposure_ev, zoom, rotation, animating }` |

`renderer_ready` is the resync point: GPU textures belong to the device they
were made on, and NSH closes a surface's device after it has had no GPU views
for a while (and gives every window its own device). When the app receives
`renderer_ready` it should (re)send everything the canvas needs —
`SetBackground`, `SetScene`, and `UploadImage` for every image that should
stay resident. Uploads are idempotent; on the very first mount resending is
harmless. A remounted view (new `CanvasRenderer` from the same bridge, same
or new device) works the same way.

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
`max_display_nits = 1000`. `SetToneMap` rewrites each plane's uniform
buffer and redraws the frame; no pixel re-upload. HDR output is always SDR
tone-mapped (NSH's target is 8-bit UNORM); native HDR output is not
implemented. HDR **tiles** and gain-map compose (ISO 21496 / Apple HEIC /
RAW demosaic) are not implemented yet — the app should upload the decoded
float plane via `HdrImageUpload` (and may keep an SDR fallback texture).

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
`from: None` comes from the plain background. The pass samples the **SDR
full textures** of the two ids: an id that is only available as tiles needs a
full preview texture as `from`, and an id that only has an HDR float plane
is treated as absent (upload an SDR fallback texture for the same id to
animate HDR images). Blending is done in linear premultiplied light through
the same sRGB-encoded UNORM output as the SDR pass; shadow/ring alpha and
sizes scale with `frame.scale()`. A new `StartTransition` replaces a running
one silently. Keep `from` resident until `transition_end`.

Implementation notes: the transition pipeline is a fullscreen-triangle
pipeline with **no vertex buffer layout** (wgpu rejects a draw into a pipeline
that declares vertex buffers that are not bound — an early version shared the
quad pipeline and every transition draw failed validation silently while the
view kept its previous frame). Style/has-from/has-to/forward travel in the
uniform as an integer-valued float (not `f32::from_bits` bit tricks, whose
small bit patterns are denormals and may be flushed to zero on the GPU).
`frame_stats.transition_progress` reports the progress used for that frame.

## Remaining work (not implemented in this round)

- **Compute jobs** (`GpuJob` host API is not defined yet). Ports to do in
  `crates/siv-render`:
  - RAW demosaic (PPG + RGB compute pipelines, uniform/param layout, buffer
    readback or direct HDR-plane upload): upstream `src/hdr/raw_demosaic_gpu.rs`
    (`RAW_DEMOSAIC_COMPUTE_SHADER`, lines ~24-780) and its callers in
    `src/app` / `src/loader`. Result would be an `HdrImageUpload` produced on
    the render thread or read back by the engine.
  - PSD/PSB layer blend (16 blend-mode pipelines + scratch storage):
    upstream `src/psb_layer_blend_gpu.rs` (~1.9k lines, WGSL inline,
    `BlendParamsUniform` at line ~105).
  - Gain-map compose: `src/hdr/jpeg_compose_gpu.rs`,
    `src/hdr/avif_gain_map_deferred.rs`, `src/hdr/heif_apple_gain_map_gpu.rs`,
    `src/hdr/iso_gain_map_compose_simd*.rs` (CPU fallbacks exist), and the
    pipeline cache `src/wgpu_pipeline_cache.rs`.
  - Shared helper: a `wgpu::ComputePipeline` created in `prepare` (owned by
    `GpuState`), storage buffers created in `render`, dispatched into
    `frame.encoder()`; completion reported with `frame.on_gpu_done` or a
    map-async readback followed by an `image_uploaded`-style event.
- **HDR tiles** (`Rgba32Float` `UploadTile` variant) and drawing HDR planes in
  transitions (currently transitions sample SDR full textures only; upload an
  SDR fallback texture for the same id to animate HDR images).
- **Tiled images in transitions**: the outgoing/incoming layers are full SDR
  textures; upload a full preview texture (`UploadImage` + `Scene::source_size`)
  to animate a tiled image.
- **Adaptive upload budget**: the renderer uses 16 MiB/frame
  (`DEFAULT_UPLOAD_BUDGET`); the 32/64 MiB tiers of `SDR_UPLOAD_BUDGET_TIERS`
  exist but are not switched to adaptively.
- **Pipeline cache**: shaders/pipelines are compiled in `prepare` per device
  (no wgpu on-disk pipeline cache yet); first frame after a device rebuild
  pays the compile cost.

New variants will be added to `RenderCmd` without changing the existing
ones; `Scene` gains fields with `with_*` builders and `Default`.

## Verification harness

An out-of-tree harness lives at
`C:\Users\mei\AppData\Local\Temp\opencode\harness-render` (NSH Rust app
depending on this crate by path). It loads `assets/screenshot.jpg` and
procedural pattern/big/tiled/HDR images, waits for `renderer_ready`, then
drives the bridge from keys and mouse (zoom, pan, filter, rotation,
fit/1:1, background, banded big upload, `UploadTile` grid, HDR plane + EV,
the eight transition styles, redraw, view unmount/remount) and logs every
emitted event to `harness.log` / stdout.