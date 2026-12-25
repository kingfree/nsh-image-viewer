# nsh-image-viewer

[中文](README_CN.md)

**nsh-image-viewer** is an NSH (Native Shell) 0.11 Rust-mode port of
[SimpleImageViewer](https://github.com/z16166/SimpleImageViewer) v3.1.7 — a fast image viewer for large
photo libraries (common stills, modern/HDR formats, Photoshop documents, 60+ camera RAW formats),
background music, directory-tree navigation and persistent settings.

The upstream egui/eframe/egui-wgpu shell was replaced by NSH: the egui-free core is reused unchanged,
the viewer state machine became the headless `siv-viewer` crate, and the image canvas is drawn by
`siv-render` on NSH's `GpuRenderer` render thread (wgpu 30, DX12). License: **GPL-3.0-only**.

![Screenshot](assets/screenshot.jpg)

---

## What changed from upstream

| Area | Upstream (SimpleImageViewer 3.1.7) | nsh-image-viewer (this port) |
|---|---|---|
| UI shell | egui / eframe / egui-wgpu | NSH 0.11 (Rust mode); styled controls and tokens in `crates/siv-ui` |
| GPU rendering | eframe/egui-wgpu + patched wgpu crates | `siv-render` (`CanvasRenderer: nsh_gpu::GpuRenderer`, wgpu 30, DX12) on NSH's render thread |
| Platforms | Windows (incl. Win7), macOS, Linux | **Windows 10 1809+ / 11 x64 only**; Win7 unsupported; no macOS/Linux build |
| HDR output | native HDR swap chain on Windows/Linux(HDR) | **SDR tone mapping only**: HDR files decode to float and are tone-mapped to the 8-bit target; EV control and the HDR gain-map SDR option remain |
| Packaging | cargo + Inno Setup release workflow | `nsh package --target windows` + `scripts/release-windows.ps1` (see [docs/PACKAGING.md](docs/PACKAGING.md)) |
| CI | upstream GitHub Actions | no CI workflow is shipped (upstream egui CI removed); verify locally with the commands below |

The upstream feature set is kept, with the gaps listed under [Known gaps](#known-gaps-in-this-port).
The upstream egui-free modules (loader, HDR decode, PSD/PSB, RAW, scanner, settings, audio, hotkeys,
context menu, print core, …) live in `crates/siv-core` with their module paths unchanged so upstream
changes can be merged; see [docs/UPSTREAM.md](docs/UPSTREAM.md).

---

## Features

- **Fast image loading** — background loader pool pre-loads adjacent images so navigation is instant. Includes the WIC pipeline optimization for large portrait (rotated) JPEG images on Windows.
- **Image formats** — Common and modern stills, Photoshop documents, and 60+ camera RAW formats (RAW is viewing-only).
  - **Common stills**: JPEG, PNG, GIF, BMP, TIFF, TGA, WebP, ICO, PNM, QOI
  - **Modern & high-dynamic**: JPEG XL (`.jxl`), AVIF / AVIFS sequences (`.avif`, `.avifs`), OpenEXR (`.exr`), Radiance HDR (`.hdr`), HEIF / HEIC / HIF (including typical iPhone HEIC)
  - **Photoshop**: PSD & PSB with full blend-mode support (including Hue, Saturation, Color, Luminosity), vector mask support, Bitmap / Indexed / Duotone / Multichannel / Lab colour modes, a RAM safety check before loading large PSB documents, and tone mapping for high-bit-depth files. When every layer is hidden, choose the heuristic preview or show-all-layers composite in **Settings > Display**.
  - **Camera RAW** (60+): Canon (`.cr2`, `.cr3`), Nikon (`.nef`, `.nrw`), Sony (`.arw`), Fujifilm (`.raf`), Panasonic (`.rw2`), Olympus (`.orf`), Pentax (`.pef`), Hasselblad (`.3fr`), Phase One (`.iiq`), and more
- **HDR-capable decoding, SDR presentation** — HDR or extended-range files are decoded as float and tone-mapped to an SDR (8-bit) target; `Ctrl + ↑` / `Ctrl + ↓` adjusts exposure (EV) and the **HDR gain-map on SDR display** option picks the embedded SDR master or the tone-mapped path for Ultra HDR JPEG, AVIF, HEIF/HEIC and JXL. **Native HDR swap-chain output is not available in this port.**
  - Ultra HDR JPEG and JPEGs with HDR metadata
  - Radiance HDR (`.hdr`), OpenEXR (`.exr`), log-encoded TIFF, JPEG XL, AVIF / AVIFS, HEIF / HEIC / HIF
- **Gigapixel image support** — tiled rendering engine for ultra-high-resolution images (100MP+), including very large JPEG photos; only visible tiles are uploaded to the GPU, with an LRU tile cache that keeps VRAM usage bounded
- **Image printing (Windows)** — prints through the system native print wizard with high-quality JPEG (95%) and automatic alpha flattening; print the entire image or just the zoomed **Visible Area**
- **Theme support** — **Dark**, **Light**, or **System** (follows OS preference) via settings
- **System tray integration** — optionally minimize to the tray on window close. Left-click restores the window, right-click opens a menu (Show Main Window / Settings / Exit); opening images in a new instance restores the running window (single instance) and loads them
- **Copy & cut to folder** — copy or move the current image to any folder from the context menu or with `Ctrl + Shift + C` / `Ctrl + Shift + X`; the folder dialog remembers path history, and a successful cut removes the file from the viewer list
- **Windows integration** — register as a recommended image viewer in the Windows "Open With" menu (no admin required) via **Settings > System**; an **Associate Formats** dialog selects file types and **Remove Association** removes all registry entries
- **Animated image playback** — animated GIF, APNG and animated WebP play automatically with correct frame timing
- **Smooth navigation** — arrow keys / `PageUp` / `PageDown`, mouse wheel zoom, pan in 1:1 mode, `F5` to refresh the image list without losing zoom/rotation animation state, `Ctrl + O` to pick an image folder from the main window
- **Custom hotkeys** — rebind navigation, zoom, rotation, slideshow, printing, open-folder (`Ctrl + O`), directory-tree toggle (`Ctrl + T`) and more in **Settings > Hotkeys**; chords are validated for conflicts and saved to `siv_hotkeys.yaml`. Defaults are listed under [Controls](#controls)
- **Two scale modes** — *Fit to Window* (default) and *Original Size (1:1)*; toggle with `Z`
- **EXIF & XMP metadata display** — right-click an image to view flattened EXIF information or XMP properties; click a value to copy it
- **Pixel inspector** — real-time pixel coordinates and RGBA color on hover, or `Shift + Click` to select a region and inspect a grid of pixel values (toggled in **Settings > Display**)
- **Modal dialogs** — settings, metadata, goto, copy/cut, wallpaper, file associations and confirms are true modals with a dimmed backdrop
- **Distraction-free mode** — hide all on-screen display (OSD) text in settings for a pure image view
- **Resume viewing** — optionally remember the last viewed image and resume from it on the next launch
- **Auto-play slideshow** — configurable interval (0.5 s – 1 h), optional loop / stop-at-end, random order, and 50–2000 ms transition animations
- **Background music** — playback of MP3, FLAC, OGG, WAV, AAC, M4A and **APE**; audio-device auto-reconnection on Windows; car-audio "Previous Track" logic (restart the track after 3 s, otherwise go to the previous track); output-device selection
- **CUE sheet & precise navigation** — full `.cue` support (WAV+CUE, FLAC+CUE, …) with track seeking by `INDEX 01` timestamps, also in large single-file albums; `.m3u` playlists are accepted as a music source
- **Smart metadata extraction** — Title / Artist / Track from built-in tags and external CUE sheets
- **Music HUD (OSD)** — minimalist overlay preferring CUE/tag metadata (Index + Title) over raw filenames, auto-hiding after 5 s of inactivity and waking on mouse movement or audio interaction
- **5-button transport bar** — ⏮ ⏪ ▶/⏸ ⏩ ⏭ in the Music tab for physical files and logical CUE tracks, plus a persisted volume slider
- **Recursive directory scan** — optionally include images in all subfolders
- **Directory tree navigation** — browse folders in an embedded side panel or a detached window, with Places (Desktop, Documents, drives, network locations), sorting and keyboard navigation (see [Known gaps](#known-gaps-in-this-port) for previews)
- **Keep gallery folder on double-click** — optional Library setting so Explorer-opened images browse their own folder for the session without replacing the saved gallery folder; folders chosen with **Pick** or the directory tree are still remembered
- **Camera RAW+JPEG pair handling** — show both, hide RAW, or hide JPG/JPEG when both exist for the same shot
- **PSD/PSB+JPEG pair handling** — show both, hide PSD/PSB, or hide JPG/JPEG when both exist for the same name
- **RAW demosaicing mode (CPU / GPU)** — enable **High-Quality RAW preview** in **Settings > Display**, then choose CPU or GPU. GPU mode uses compute shaders for full-resolution Bayer RAW; Fuji X-Trans, Super CCD, non-square pixels (e.g. Nikon D1X), oversized images or processing errors fall back to CPU, and the OSD shows the path actually running
- **Set as desktop wallpaper** — from the context menu with layout modes (Crop, Fit, Stretch, Tile, Center, per-monitor via `IDesktopWallpaper`)
- **Atmospheric transitions** — dual-texture transitions: **Cross-Fade**, **Zoom & Fade**, **Slide**, **Push**, **Page Flip**, **Ripple (Water)**, **Curtain** and **Random**, with 50–2000 ms duration
- **CJK text and filenames** — UI locales and paths in Chinese, Japanese and Korean render with the system CJK fonts
- **Persistent settings** — preferences are saved to `siv_settings.yaml` next to the executable and restored on the next launch (written by a debounced background saver)
- **Session restore** — last image directory, last viewed image and music path are remembered and restored on startup
- **Full-screen mode** — toggle with `F11` or `F`; the app always starts windowed
- **Settings panel** — a ten-tab modal panel (Library, Display, Slideshow, Background Music, Font & Appearance, Hotkeys, Context Menu, Language, System, About) with interface text size 12–32 px and a custom font family field
- **Image preloading toggle** — disable neighbour preloading to save resources
- **Jump to image** — press `G` to open a *Go to image…* dialog and jump to any index
- **Smart format detection** — identifies the real image format even when the extension is wrong (e.g. a JPEG named `.png`)
- **File deletion** — `Delete` moves the current image to the Recycle Bin, `Shift + Delete` deletes permanently (no confirmation dialog, as upstream)
- **Context menu** — right-click for Copy Path, Copy File, View EXIF / XMP, Set Wallpaper, Rotate, Print, Print Visible Area, copy/cut to folder
- **Custom context menu** — in **Settings > Context Menu**, reorder built-in items, add separators, show/hide entries, and add custom actions that launch an executable or a full command line (`%1` = current image path); saved to `siv_context_menu.yaml`
- **Multi-language support (i18n)** — English, Simplified Chinese, Traditional Chinese (Taiwan & Hong Kong), following the system language with a manual override in **Settings > Language**
- **Crash diagnostics** — Windows SEH handler and panic hook write `crash_report.txt` next to the executable, copy the report to the clipboard and show a system-modal error box; optional file logging with `SIV_LOG_FILE=1` (`RUST_LOG` for env_logger)

---

## Known gaps in this port

- **Directory tree image list and thumbnails**: the image-list pane beside/below the tree is implemented (stacked in the embedded sidebar, two columns in the detached window; sortable by name/size/modified; a click opens that image in the viewer and highlights it) with worker-decoded thumbnails in an LRU cache (fitted to 64×64 pt). Raster formats (PNG, JPEG, first frame of GIF/WebP, BMP, TGA, ICO, PNM, QOI) show real thumbnails; TIFF / AVIF / HEIF / JXL / EXR / HDR / PSD / RAW show a format badge placeholder (upstream's GPU strip previews are not ported). The list does not apply the RAW/PSD pairing or recursive-scan rules; thumbnails for the remaining formats and auto-refresh after file operations are follow-ups.
- **Hotkey capture**: binding rows capture keyboard chords. Mouse-wheel and modifier+mouse-button chords already present in `siv_hotkeys.yaml` are honoured, but capturing them from the UI is not implemented yet.
- **Music transport shortcuts**: `Ctrl + Alt + P` (play/pause), `Ctrl + Alt + ←` (previous) and `Ctrl + Alt + →` (next) are fixed shell shortcuts, merged on top of the hotkey config; they are not part of the rebindable hotkey list.
- **Fonts**: NSH 0.11 has no system-font enumeration, so the font family is picked from known families or typed as an installed family name; interface size scales text (frames grow with their labels).
- **HDR display output**: no native HDR swap chain / "Request native HDR surface" option; all output is SDR.
- **GPU coverage**: RAW demosaic, PSD layer blend and ISO/Ultra HDR gain-map compose run as compute jobs (`SubmitJob`); HDR tile uploads, transition snapshots for tiled/HDR images, adaptive upload budget tiers and an on-disk pipeline-cache hook (a no-op where the device lacks `PIPELINE_CACHE`, e.g. DX12 here) are ported. Still on CPU/SDR fallbacks: Apple HEIC, AVIF and JXL deferred gain maps, Ultra HDR multi-stage and oriented/tiled gain-map compose, RAW GPU bootstrap preview; HDR tiles and PSD GPU blending are implemented in `siv-render` but not yet wired into the `siv-viewer` production path (HDR tiles currently show the SDR preview; PSD uses the CPU compositor). See "Remaining work" in [docs/CONTRACT-render.md](docs/CONTRACT-render.md).
- **Platforms**: Windows 10 (1809) / 11 x64 only, DX12 GPU required (no software canvas fallback); Windows 7, macOS and Linux are not supported by this port.
- **Packaging**: `scripts/release-windows.ps1` must stage `vcomp140.dll` and the GPL license texts (plain `nsh package` output does not include them); see [docs/PACKAGING.md](docs/PACKAGING.md) for these and other release notes (tray overflow, exe/display name, build-cache quirk).

---

## Controls

| Key / Action | Effect |
|---|---|
| `Tab` | Toggle OSD (On-Screen Display) |
| `→` / `↓` / `PageDown` | Next image |
| `←` / `↑` / `PageUp` | Previous image |
| `Home` | First image |
| `End` | Last image |
| `+` / `=` / `-` | Zoom in / out |
| `*` (or `Numpad *`) / `Ctrl + 0` | Reset zoom & pan |
| `Ctrl + Mouse wheel` | Zoom |
| `Mouse wheel` | Next / Previous image |
| `Space` | Pause / Resume slideshow |
| `Z` | Toggle Fit ↔ Original size |
| `G` | Open *Go to image…* dialog (jump to index) |
| `F` / `F11` | Toggle full-screen |
| `F1` | Open Settings panel |
| `F5` | Refresh image file list |
| `Esc` | Exit full-screen / Close dialogs / Cancel region selection |
| `Shift + Left-Click` | Begin/complete pixel region selection |
| `Left-Click (bg)` | Close Settings panel |
| `Right-click` | Open context menu (Copy Path / Copy File / View EXIF / View XMP / Set Wallpaper / Rotate / Print / Print Visible Area / Copy or Cut to folder) |
| `Delete` | Move current image to Recycle Bin |
| `Shift + Delete` | Permanently delete current image (no Recycle Bin) |
| `Ctrl + P` | **Print** current image (full image) |
| `Ctrl + Shift + C` | **Copy** current image to a specified directory |
| `Ctrl + Shift + X` | **Cut** (move) current image to a specified directory |
| `Ctrl + Shift + T` | **Minimize** the visible window to tray |
| `Ctrl + O` | **Open folder picker** to choose an image directory |
| `Ctrl + T` | Toggle the embedded directory-tree sidebar |
| `Ctrl + →` / `Ctrl + ←` | Rotate 90° CW / CCW |
| `Ctrl + ↑` / `Ctrl + ↓` | Increase / decrease HDR exposure by **0.5 EV** |
| `Alt + Wheel Down / Up` | Rotate 90° CW / CCW |
| `Ctrl + Q` | Quit (every platform: the root view captures all keys) |
| `Alt + F4` | Close window (standard Windows close; minimizes to tray if enabled) |

#### Background music (fixed shortcuts)

| Key | Effect |
|---|---|
| `Ctrl + Alt + P` | Play / pause |
| `Ctrl + Alt + ←` | Previous track |
| `Ctrl + Alt + →` | Next track |

#### Directory tree (when a tree has focus)

| Key | Effect |
|---|---|
| `←` | Move to parent folder (no-op at top-level roots) |
| `→` | Expand and open the first subfolder (loads children if needed) |
| `↑` | Previous sibling folder; if none, move to parent |
| `↓` | Next sibling folder; if none, move to the parent's next sibling |
| `F5` | Refresh the current folder's subfolder list (selection unchanged) |

Click a folder in the tree to give it keyboard focus. Click the image list / main image area to return arrow keys and `F5` to the main window. In a dialog or the settings panel, `Esc` closes or cancels; while the Hotkeys tab is waiting for a chord, the next key is captured instead.

*Default shortcuts above (except the fixed music transport keys) can be remapped in **Settings > Hotkeys**.*

---

## Settings panel (`F1`)

| Setting | Description |
|---|---|
| **Library** | Choose the image folder with **Pick** or `Ctrl + O`, refresh the scan, recursive scan toggle, preload toggle, RAW+JPEG and PSD/PSB+JPEG pair handling (show both / skip primary / skip JPEG), keep the saved gallery folder unchanged when double-clicking an image, and resume viewing toggle |
| **Display** | Full-screen toggle, scale-mode selector, OSD visibility, pixel-inspector toggle, **High-Quality RAW preview** and **Demosaicing Mode (CPU / GPU)**, PSD all-hidden-layer strategy, image transitions (style + duration), HDR exposure / gain-map SDR display choice (with a note that native HDR output is unavailable) |
| **Slideshow** | Auto-advance toggle, interval, loop at end, random order |
| **Background Music** | Enable music, pick file / folder / CUE / `.m3u` source, transport controls (⏮ ⏪ ▶/⏸ ⏩ ⏭), output device list, music HUD toggle, volume |
| **Font & Appearance** | Interface size (12–32 px), interface font family, UI **Theme** (Dark / Light / System) |
| **Hotkeys** | Remap keyboard shortcuts for the viewer actions; conflict validation, per-action reset, Apply / Restore Defaults (saved to `siv_hotkeys.yaml`) |
| **Context Menu** | Reorder built-in items, add separators, enable/disable entries, hide entries (saved to `siv_context_menu.yaml`), add custom commands (`%1` = current image path) |
| **Language** | Switch between English, Simplified Chinese, Traditional Chinese (Taiwan / Hong Kong) |
| **System** | Minimize to tray on close; *(Windows)* register/unregister file type associations for the Windows "Open With" menu and the **Associate Formats** dialog |
| **About** | Version, upstream attribution, GPL-3.0-only notice, links to upstream and the license text |

---

## Platform support

| Platform | Status |
|---|---|
| Windows 10 (1809 / build 17763)+ x64, Windows 11 x64 | Supported (built and tested with NSH 0.11, DX12 GPU) |
| Windows 7 x64 | Not supported (Win7 redist and legacy GLES patches removed) |
| macOS, Linux | Not supported by this port (upstream SimpleImageViewer supports them) |

### HDR

HDR files open and display through **SDR tone mapping**; native HDR output is not
implemented. `Ctrl + ↑` / `Ctrl + ↓` adjusts exposure (EV) in 0.5 EV steps. For HDR images
with an embedded SDR master (Ultra HDR, AVIF, HEIF/HEIC, JXL), **Settings > Display > HDR
gain-map on SDR display** chooses between the embedded master and the tone-mapped result.
RAW files decode to the float HDR pipeline; **High-Quality RAW preview** enables full
demosaic (CPU or GPU).

---

## Settings and config files

`siv_settings.yaml` is written next to the executable after the first run (debounced
background writer):

```yaml
recursive: false
last_image_dir: "D:\\Photos"
auto_switch: true
auto_switch_interval: 5.0
loop_playback: true
scale_mode: fit_to_window
play_music: true
music_path: "D:\\Music"
volume: 0.8
music_paused: false
show_music_osd: true
last_music_track: "D:\\Music\\Album\\CD1.flac"
font_family: "Microsoft YaHei"
font_size: 16.0
preload: true
language: "zh-CN"
theme: "system"
minimize_to_tray_on_close: false
last_copy_cut_dir: "D:\\Photos"
```

Delete the file to reset all settings to defaults. The same directory (next to the
executable) holds `siv_hotkeys.yaml` (rebound hotkeys), `siv_context_menu.yaml` (custom
context menu), `crash_report.txt` (crash diagnostics; written only after a crash) and the
optional log file (`SIV_LOG_FILE=1`).

---

## Building and running

### Prerequisites (Windows x64)

| Requirement | Notes |
|---|---|
| Windows 10 (1809)+ / 11 x64 | NSH 0.11 minimum; Windows 11 x64 tested |
| Rust ≥ 1.97 (edition 2024 workspace) | `rustup target add x86_64-pc-windows-msvc` |
| Visual Studio 2022 with "Desktop development with C++" (MSVC v143 x64 + Windows SDK) | Used for the Rust MSVC link and by vcpkg. Build with VS 2022; VS 2026 preview installs may lack the x64 tools |
| NSH CLI 0.11.0 | `nsh --version` → `nsh 0.11.0`; must be on `PATH` |
| vcpkg git checkout + `vcpkg.exe` | Pinned to the baseline in `vcpkg.json` (`9818f30`); set `VCPKG_ROOT` to the checkout and `VCPKG_VISUAL_STUDIO_PATH` when the newest Visual Studio lacks the x64 toolset |
| Monkey's Audio SDK 13.27 | Unpack `https://monkeysaudio.com/files/MAC_1327_SDK.zip` into `3rdparty/monkey-sdk` (git-ignored; needed for APE playback) |
| CMake, Ninja, NASM | Only for rebuilding vcpkg ports from source (cache misses) |
| Inno Setup 6 / `signtool.exe` | Optional, only for the installer and signing steps in [docs/PACKAGING.md](docs/PACKAGING.md) |

`patched-crates/vcpkg` is wired through the root `Cargo.toml` `[patch.crates-io]`
(static link metadata for the `libraries/*-sys` build scripts).

### Quickstart

```sh
# from the repository root (bash; use your shell's syntax for env vars in PowerShell)

# 1. Native decode libraries (vcpkg manifest mode, x64-windows-static, git-ignored output)
export VCPKG_ROOT="$HOME/vcpkg"        # your vcpkg checkout
export VCPKG_VISUAL_STUDIO_PATH='C:\Program Files\Microsoft Visual Studio\2022\Community'   # only if the default VS lacks x64 tools
"$VCPKG_ROOT/vcpkg.exe" install --triplet x64-windows-static

# 2. Monkey's Audio SDK (build-time source for APE decoding)
mkdir -p 3rdparty && unzip MAC_1327_SDK.zip -d 3rdparty/monkey-sdk

# 3. Workspace check, tests and run
nsh check                               # workspace check (app + crates)
cargo test -p siv-render -p siv-ui -p siv-viewer -p siv-tree -p siv-extras -p siv-core --lib
cargo test -p siv-core --tests          # integration tests (format corpus, native deps)
nsh run                                 # run the app (Win32 backend, DX12 canvas)

# 4. Release package + installer (see docs/PACKAGING.md)
nsh package --target windows            # output: .nsh/out/
powershell -ExecutionPolicy Bypass -File scripts\release-windows.ps1
```

The first cargo build in a fresh worktree compiles the native libraries and can take a
while; vcpkg installs its ports into `<worktree>/vcpkg_installed/` from the shared binary
cache. `.cargo/config.toml` keeps the MSVC CRT static (`+crt-static`, matching vcpkg's
`/MT` libraries) and points `TMP`/`TEMP` at `build/msvc-tmp`.

**CI**: there is no GitHub Actions workflow in this repository — the upstream egui
workflows were removed during the port. Verification is the local command set above, the
`scripts/check-encoding.sh` grep and the release script; see [AGENTS.md](AGENTS.md).

---

## Architecture

The workspace is split so that only the app crate knows NSH UI APIs, only `siv-render`
touches wgpu, and everything else is headless and unit-testable:

| Crate | Role |
|---|---|
| `app/` (`nsh-app-nsh-image-viewer`) | NSH Rust-mode app: root component `App`, window/tray/single-instance, layout, input/hotkeys, OSD, status bar, ten-tab settings panel, modal dialogs, context menu, i18n, background-music service, settings persistence |
| `crates/siv-core/` (lib `simple_image_viewer`) | egui/wgpu-free upstream core: loader pool, format decoders, WIC, HDR/PSB/RAW pipelines, scanner, settings, audio engine, hotkey/context-menu models, print core, directory-tree places, crash SEH |
| `crates/siv-viewer/` | Headless viewer controller `ViewerCore`: file list, navigation, loader result gating, image install, preload/cache budgets, view transform, tiles, HDR state, animation, slideshow, transitions; emits `RenderCmd`s through a `RenderSink` |
| `crates/siv-render/` | `CanvasBridge` + `CanvasRenderer: GpuRenderer`: GPU uploads in row bands, tiled drawing, SDR/HDR planes, transitions, compute jobs (RAW demosaic, PSD/PSB layer blend, gain-map compose) on NSH's render thread |
| `crates/siv-tree/` | Headless directory-tree model: node store, Places/drives/network namespaces, sort, filtering, keyboard navigation, worker channels |
| `crates/siv-extras/` | Headless platform services: EXIF/XMP metadata, pixel source, file operations (recycle/delete/copy/move), wallpaper, print wrapper, Windows file associations |
| `crates/siv-ui/` | The viewer's styled controls and design tokens built on `nsh-base` (buttons, lists, menus, tabs, dialogs, OSD, sliders, theme) |
| `libraries/*-sys` | `-sys` crates binding libtiff, libjpeg-turbo, libraw, openexr-core, libavif, libheif, libjxl and Monkey's Audio SDK through vcpkg |

The engine/UI thread stays light: decoding, scanning, YAML writes, thumbnail work and GPU
uploads run on worker threads or the render thread; results come back through channels and
`RenderCmd`s with a wake → pump → signal pattern. Details, contracts and data flows are in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md); design-system rules are in
[docs/DESIGN.md](docs/DESIGN.md).

---

## Repository layout

| Path | Content |
|---|---|
| `app/` | NSH Rust app crate (`src/`, tests in modules; root component `App`) |
| `crates/` | `siv-core`, `siv-viewer`, `siv-render`, `siv-tree`, `siv-extras`, `siv-ui` (see above) |
| `libraries/` | Native `-sys` crates for the vcpkg ports |
| `vcpkg.json`, `vcpkg-configuration.json`, `vcpkg-overlays/`, `triplets/` | vcpkg manifest, overlay ports and triplets (the manifest is shared with upstream; Linux entries are unused by this port) |
| `patched-crates/` | `vcpkg` (static-link metadata patch, active) and `alsa-sys` (Linux upstream patch, unused on Windows) |
| `locales/` | `en`, `zh-CN`, `zh-TW`, `zh-HK` UI translations (rust-i18n) |
| `assets/` | App icon/screenshot and ICC profiles; `docs/screenshots/` holds the NSH gallery screenshots |
| `docs/` | `ARCHITECTURE.md`, `UPSTREAM.md`, `DESIGN.md`, `PACKAGING.md`, `CONTRACT-render.md`, screenshots |
| `scripts/` | `release-windows.ps1` + `ci/copy-vcomp140.ps1` (release), upstream fixture/sample generators (`gen_psd_*.py`, `generate_*.py`, `verify_gain_map_samples.py`), `check-encoding.sh` |
| `tools/` | Upstream icon-generation helper scripts (not needed to build) |
| `nsh.json` | NSH app manifest (id, version, entry `App`, icon, theme, window defaults) |
| `Cargo.toml`, `Cargo.lock` | Workspace (`app`, `crates/*`) and dependency lock |
| `AGENTS.md`, `CHANGELOG.md`, `LICENSE`, `README.md`, `README_CN.md` | Contributor guide, history, license, docs |

---

## Upstream

This repository keeps the upstream history: branch `main` is the upstream mirror
(`upstream/main` = https://github.com/z16166/SimpleImageViewer), `nsh` is the NSH port and
feature branches `nsh-*` live in `.worktrees/`. See [docs/UPSTREAM.md](docs/UPSTREAM.md)
for how to merge upstream changes (files moved to `crates/siv-core/src/`, vcpkg baseline
bumps, `git log --follow`).

---

## License

GNU General Public License, version 3 only (GPL-3.0-only) — see [LICENSE](LICENSE).
nsh-image-viewer is a port of SimpleImageViewer © 2024–2026 Simple Image Viewer
Contributors (https://github.com/z16166/SimpleImageViewer), distributed under the same
license.
