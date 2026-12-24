# Architecture

nsh-image-viewer is a workspace of small crates around one NSH Rust-mode app. The
guiding rule is that **only `app/` knows NSH UI APIs**, **only `siv-render` touches wgpu**,
and **the engine/UI thread never blocks**: decoding, scanning, YAML writes and GPU uploads
run on workers or the render thread.

```
                       NSH runtime (window, signals, GPU view, render thread)
    ┌───────────────────────────────────────────────────────────────────────────┐
    │  app/  (root component App, AppState signals, panels, dialogs, OSD)       │
    │   │  ViewerCommand                 │ RenderCmd          │ TreeCommand     │
    │   ▼                               ▼                    ▼                 │
    │  siv-viewer::ViewerCore ──RenderSink──▶ siv-render::CanvasBridge          │
    │   │  (engine thread)      (queue + wake)   │                              │
    │   │                                         ▼  render thread               │
    │   │                                   CanvasRenderer: GpuRenderer         │
    │   │  siv-tree::TreeModel               (uploads, draw, compute jobs)       │
    │   ▼                                                                       │
    │  siv-core: loader pools, scanner, HDR/PSB/RAW decode, settings, audio     │
    │  siv-extras: metadata, pixel, file ops, wallpaper, print, associations    │
    └───────────────────────────────────────────────────────────────────────────┘
```

## Crates

| Crate | Responsibility | Key entry points | Contract / docs |
|---|---|---|---|
| `app/` (`nsh-app-nsh-image-viewer`) | NSH Rust-mode shell: root component `App`, `AppState` signals, window/tray/single-instance, input and hotkeys, OSD, status bar, ten-tab settings panel, modal dialogs, context menu, i18n, music service, settings persistence, crash hook | `app/src/lib.rs`, `state.rs`, `viewer.rs`, `tree_ui.rs`, `audio.rs`, `keys.rs`, `persist.rs` | `app/src/lib.rs` module docs, `docs/DESIGN.md` |
| `crates/siv-core/` (lib `simple_image_viewer`) | Upstream egui-free core, module paths unchanged: format decoders, native lib bindings, loader pool, scanner, PSB/PSD, RAW, HDR decode, tile cache, settings model, audio engine, hotkey/context-menu models, print core, directory-tree places, WIC, SEH handler, crash constants | `siv_core::loader::ImageLoader`, `scanner`, `settings::Settings`, `audio::AudioPlayer`, `hotkeys`, `context_menu`, `print`, `directory_tree_places` | `crates/siv-core/src/lib.rs`, `docs/UPSTREAM.md` |
| `crates/siv-viewer/` | Headless viewer controller `ViewerCore`: file list, navigation, loader result gating, install → upload via `RenderSink`, cache/preload budgets, view transform, tiles, HDR tone-map state, animation, slideshow, transition state machine; emits `RenderCmd`s | `ViewerCore::{new, handle, pump, snapshot}`, `ViewerCommand`, `ViewerSnapshot`, `RenderSink` | `crates/siv-viewer/docs/CONTRACT-viewer.md` |
| `crates/siv-render/` | `CanvasBridge` (engine→render command queue + `GpuWaker` + event queue) and `CanvasRenderer: nsh_gpu::GpuRenderer` (dx12/wgpu 30): row-band texture uploads, SDR/HDR planes, fit/1:1 layout, zoom/pan/rotation, tiled drawing with LRU cache, 8 transition styles, compute jobs | `CanvasBridge::push`, `RenderCmd`, `CanvasRenderer::render`, `GpuJob` | `docs/CONTRACT-render.md` |
| `crates/siv-tree/` | Headless directory-tree model: node arena, Places/drives/network namespaces, lazy `read_dir` workers, sorting/filtering, keyboard navigation, snapshots and open requests | `TreeModel::{new, handle, pump, snapshot, take_open_request}`, `TreeCommand`, `TreeRow` | `crates/siv-tree/docs/CONTRACT-tree.md` |
| `crates/siv-extras/` | Headless platform services safe to call through worker threads: EXIF/XMP rows, pixel source/region grid, recycle/delete/copy/move, wallpaper plan+apply, print wrapper, Windows HKCU file associations | `metadata`, `pixel`, `ops`, `wallpaper`, `print`, `assoc` | `crates/siv-extras/docs/CONTRACT-extras.md` |
| `crates/siv-ui/` | The viewer's look: semantic tokens (`theme.json`, `Scheme`), styled controls on `nsh-base` (buttons, inputs, lists, menus, tabs, dialogs, OSD, sliders, selects, toggles, scrollbars) | `siv_ui::prelude`, `siv_ui::theme` | `docs/DESIGN.md` |
| `libraries/*-sys` | Native bindings built by the vcpkg manifest: libtiff, libjpeg-turbo, libraw, openexr-core, libavif, libheif, libjxl, monkey-sdk | each crate's `build.rs` | `docs/PACKAGING.md` |

Supporting files: `patched-crates/vcpkg` (wired by `[patch.crates-io]` in the root
`Cargo.toml` for static-link metadata; `patched-crates/alsa-sys` is an unused Linux
upstream patch), `locales/` (rust-i18n), `assets/`, `docs/`, `scripts/`.

## Contracts

Each boundary has a written contract; change the contract when you change the boundary.

| Contract | Covers |
|---|---|
| [docs/CONTRACT-render.md](CONTRACT-render.md) | `RenderCmd`s, uploads and budgets, renderer events, compute jobs, tiling, HDR, transitions, rendering model |
| [crates/siv-viewer/docs/CONTRACT-viewer.md](../crates/siv-viewer/docs/CONTRACT-viewer.md) | `ViewerConfig`, `ViewerCommand`, `pump`/deadlines, `ViewerSnapshot`, pixel-inspector source, render-command flows, deviations, known gaps |
| [crates/siv-tree/docs/CONTRACT-tree.md](../crates/siv-tree/docs/CONTRACT-tree.md) | `TreeConfig`, `TreeCommand`, keyboard nav, `pump`, snapshots, namespaces, sort/filter, workers, ported vs omitted |
| [crates/siv-extras/docs/CONTRACT-extras.md](../crates/siv-extras/docs/CONTRACT-extras.md) | Threading contract and API of every `siv-extras` module |
| [docs/DESIGN.md](DESIGN.md) | `siv-ui` tokens, typography, control inventory, motion, gallery harness, NSH 0.11 limits |
| [docs/PACKAGING.md](PACKAGING.md) | Prerequisites, packaging, release script, signing, installer, verified behaviour, limitations |
| [docs/UPSTREAM.md](UPSTREAM.md) | Branch model, upstream sync and file mapping, vcpkg baseline bumps |

## Thread model

| Thread / pool | Lives in | Work | Never does |
|---|---|---|---|
| **Engine/UI thread** (NSH app task) | `app/` | Build views from signals, dispatch input as `ViewerCommand` / `TreeCommand` / `AudioCommand`, run the pump loop, queue `RenderCmd`s, schedule timers, enqueue settings snapshots | decode, read images, scan directories, write YAML, parse metadata, GPU uploads, blocking waits |
| **NSH render thread** | `siv-render` | Drain `CanvasBridge` commands, upload textures in row bands within per-frame budgets, draw planes/tiles, run `GpuJob` compute passes, emit renderer events; calls `GpuWaker` when the engine must look at an event | touch engine state or app signals |
| **Loader pools** | `siv-core::loader::ImageLoader` | Decode, HQ refinement, tile extraction, previews; send `LoaderOutput`, call the wake callback | touch UI or GPU |
| **Scanner pool** | `siv-core::scanner` | Directory walk; send `ScanMessage::Batch/Done`, call wake | touch UI |
| **Short-lived probe threads** | `siv-viewer` | EXIF camera rows for RAW, PSD header/layer probe; return through an internal channel drained by `pump()` | — |
| **Tree workers** | `siv-tree` | `siv-tree-children` + up to 4 `read_dir` helper threads (30 s timeout), `siv-tree-places` (Shell/COM Places); send results + coalesced wake | touch model state |
| **Settings saver** | `app/src/persist.rs` | Coalesce `Settings` snapshots (350 ms debounce) and write `siv_settings.yaml` | touch UI |
| **Audio thread** | `siv-core::audio::AudioPlayer` | Decode + output loop, device reconnection; playlist scanning and device enumeration on NSH's blocking pool; results resume on the engine thread | touch UI |
| **NSH blocking pool** | runtime | File dialogs, metadata parsing, region extraction, file ops, wallpaper apply, printing, association registry reads/writes | — |

### Wake → pump → signals

All three models (`ViewerCore`, `TreeModel`, the audio service) follow the same pattern:

1. A worker finishes and pushes its result into a channel, then calls the `wake` callback
   (an unbounded tokio channel send in the app; coalesced in `TreeModel`). The wake callback
   is cheap and thread-safe; it never touches model state.
2. The engine-thread pump task wakes, calls `model.pump()` (drains channels, gates results,
   advances state, queues `RenderCmd`s / open requests) and, if anything changed, copies a
   `snapshot()` into fine-grained NSH `Signal`s.
3. Views read those signals. Component bodies and event handlers only mutate signals, send
   commands or start async work — they never block.

The renderer wakes the engine the same way: it drains `RenderCmd`s on its own thread and
emits events (`renderer_ready`, `image_uploaded`, `tile_uploaded`, `upload_rejected`,
`transition_start`, `transition_end`, `job_done`, `job_failed`, `frame_stats`) which the
app forwards as `ViewerCommand::RendererEvent`. Timer deadlines come from
`ViewerCore::next_*_deadline()` (slideshow, animation, transition) and are scheduled with
NSH timers.

## Key data flows

### App → viewer → render (images)

1. **Input** — `app/src/keys.rs` resolves a chord through the hotkey config map to an
   `AppAction`; `state.rs` turns it into a `ViewerCommand` (`Navigate`, `ZoomBy`,
   `Rotate`, `OpenFolder`, `OpenFile`, `ToggleSlideshow`, …) and calls
   `ViewerCore::handle`.
2. **Scan + load** — `ViewerCore` asks `siv_core::scanner` for the directory (on a worker)
   and `siv_core::loader::ImageLoader` for the current image and its neighbours (preload
   window). Results arrive through channels + wake; `pump()` gates stale results by
   request/path/shape (`gate.rs`) so late decodes never overwrite newer navigation.
3. **Install → upload** — accepted results are installed into the controller's cache;
   `ViewerCore` pushes `RenderCmd::UploadImage` / `UploadHdrImage` / `UploadTile` (or a
   `SubmitJob` for GPU RAW demosaic, PSD layer blend, gain-map compose) through
   `RenderSink::push` (the real sink is `CanvasBridge`), then wakes the renderer.
4. **Render** — `CanvasRenderer::render` drains the bridge on NSH's render thread, uploads
   within per-frame byte budgets, draws the SDR/HDR plane or tiles (with transition state),
   and emits events. The engine receives them as `ViewerCommand::RendererEvent` and
   `pump()` advances job/transition state and drops superseded uploads.
5. **Mirror to UI** — `app/src/viewer.rs` mirrors `ViewerSnapshot` (position, file name,
   loading stage, OSD lines, HDR/RAW/PSD info, playback, transition) into signals; the OSD,
   status bar and dialogs read them.

### App → audio

`app/src/audio.rs` owns `siv_core::audio::AudioPlayer` (which runs its own decode/output
thread). The Music tab, transport buttons, HUD and fixed shortcuts (`Ctrl+Alt+P/Left/Right`)
send `AudioCommand`s (play/pause, prev/next, rewind/forward, volume, device, source).
Playlist scanning, CUE resolution and device enumeration run on NSH's blocking pool and
resume on the engine thread. A light `set_interval` ticker mirrors the player's lock-free
status into signals; `set_timeout` timers drive the HUD's 5 s auto-hide. Non-paused state
and the last track are persisted through `siv_settings.yaml`.

### App → tree

`app/src/tree_ui.rs` owns `siv_tree::TreeModel` on the engine thread. Mouse/keyboard input
on the embedded sidebar or the detached tree window becomes `TreeCommand`s (`Select`,
`Expand`, `Key`, `Refresh`, `Reveal`); `siv-tree` workers load Places and directory
listings and wake the engine; `pump_tree` drains results and publishes flattened rows into
`tree_snapshot`. When the user opens a folder from the tree, the app forwards
`OpenRequest::fs_path` as `ViewerCommand::OpenFolder`.

### Platform services (metadata, pixel, ops, wallpaper, print, associations)

`app/src/dialogs/*`, `pixel_inspector.rs`, `print_ui.rs` call `siv-extras` through NSH's
`blocking`/spawn helpers (or `siv_extras::blocking`) with the cheap pure functions (`plan`,
`status`, formatting) on the engine thread; results become dialog/signal state. Nothing
in `siv-extras` depends on NSH or egui, so it is unit-tested headlessly.

### Settings, hotkeys, context menu, i18n

- `siv_core::settings::Settings` is the persisted model (`siv_settings.yaml` next to the
  exe). The app loads it on a worker before building the core and sends snapshots to the
  debounced saver in `persist.rs`.
- `siv_hotkeys.yaml` / `siv_context_menu.yaml` use `siv_core::hotkeys` /
  `siv_core::context_menu` models and validation; the app rebuilds its runtime chord map
  after Apply (`keys::runtime_map_with_music` merges the fixed music chords on top).
- `locales/*.yaml` are loaded by `rust_i18n`; `app/src/i18n.rs` resolves the system
  locale and exposes `tr(&locale, key)` to views.

## Where to add features

| Change | Where |
|---|---|
| New image format / decoder tweak | `crates/siv-core/src/formats.rs` + loader modules (`crates/siv-core/src/loader/**`), `hdr/**` for float/HDR paths; a `libraries/*-sys` crate and `vcpkg.json` entry if a new native library is needed; add tests under `crates/siv-core/src/**/tests*` or `crates/siv-core/tests/` |
| New viewer behaviour (navigation, cache, gating, slideshow, animation, transition state) | `crates/siv-viewer/src/` + `ViewerCommand` in `command.rs` + mirror in `app/src/viewer.rs` / `state.rs`; update `CONTRACT-viewer.md` |
| New GPU draw / effect / compute pass | `crates/siv-render/src/` (`RenderCmd`, geometry, renderer, `jobs/`); contracts in `docs/CONTRACT-render.md`; keep wgpu usage inside this crate and use `nsh_gpu::wgpu` |
| New control or visual style | `crates/siv-ui/src/` controls on `nsh-base` using `theme` tokens; follow `docs/DESIGN.md`; never style nsh_base parts or hard-code colours in `app/` |
| New dialog / panel / menu item | `app/src/dialogs/`, `app/src/settings_ui/`, `app/src/context_menu.rs`; add locale keys to all `locales/*.yaml`; context-menu items also need the model in `siv_core::context_menu` |
| New setting | Field in `siv_core::settings::Settings` (serde default), row in the right `app/src/settings_ui/*` tab, locale key, and wiring in `app/src/state.rs` / `viewer.rs` |
| New shortcut / action | `AppAction` (`app/src/actions.rs`), default binding (`app/src/keys.rs`), dispatch (`state.rs`), and the action descriptor in `siv_core::hotkeys::model` if it should be rebindable |
| Directory-tree feature | Model in `crates/siv-tree/src/` (+ `CONTRACT-tree.md`), drawing/input in `app/src/tree_ui.rs` |
| Platform service (files, printing, wallpaper, metadata, associations) | `crates/siv-extras/src/` (+ `CONTRACT-extras.md`); call it from the app via blocking workers |
| Native dependency version / baseline | `vcpkg.json` / overlay ports + `docs/UPSTREAM.md` (vcpkg baseline bumps) and `docs/PACKAGING.md` |
