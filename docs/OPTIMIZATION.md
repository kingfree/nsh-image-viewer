# Optimization notes — upstream v3.1.7 vs nsh-image-viewer v4.0.0

Measured on 2026-12-25 on the same Windows x64 machine (DX12 GPU), from the final
release artifacts in `.nsh/out` and the upstream v3.1.7 release archive
(`SimpleImageViewer.exe` + `vcomp140.dll` + docs). Numbers are single-machine
measurements and will drift with hardware, GPU drivers and cold/warm file cache.

## Size

| Artifact | Upstream v3.1.7 | nsh-image-viewer v4.0.0 | Delta |
|---|---:|---:|---:|
| Main executable | 45,997,568 B (43.9 MiB) | 61,157,888 B (58.3 MiB) | +33% |
| Portable archive | 17,955,374 B (17.1 MiB) | 32,081,257 B (30.6 MiB) | +79% |
| Installer | — (zip only) | 23,936,730 B (22.8 MiB) | new |
| Extra runtime in the package | `vcomp140.dll` (193,152 B) | `dxcompiler.dll` (22,462,304 B) + `vcomp140.dll` | +22.5 MB |

The port's archive is larger mainly because the NSH runtime and `dxcompiler.dll`
(wgpu's DX12 shader compiler, larger than the DirectX shader compiler upstream statically
links) ship alongside the app. Compressed code size is actually lower than upstream: the
61.2 MB port exe compresses to about 32.1 MB total archive, while the 46.0 MB upstream exe
ships in a 18.0 MB archive; roughly half of the port archive is the incompressible
`dxcompiler.dll`.

### Stripping

`Cargo.toml` sets `[profile.release] strip = "debuginfo"` (symbols for the crash handler's
log-style backtraces are not required). A PE section scan of the release exe shows 7 sections
and **0 bytes** of `.debug_*` data:

| Build | Size | `.debug_*` sections |
|---|---:|---:|
| Debug build (`cargo build -p nsh-app-nsh-image-viewer`) | 102,275,584 B (97.5 MiB) | 0 (no debug sections, but unoptimized) |
| Release build (fat LTO + `strip = "debuginfo"`) | 61,157,888 B (58.3 MiB) | 0 |

The release packaging step also removes user state and leftovers from the staging directory
(`siv_settings.yaml`, `siv_hotkeys.yaml`, `siv_context_menu.yaml`, `siv_log.txt`,
`crash_report.txt`, `*.log`, `.nsh-updater-*`) so a package never leaks local settings.

## Startup and memory

Method: both apps launched on the same folder (one 756 KB JPEG and two ~34 KB PNG/JPG),
each run alternating, 4 s settle time, three runs. "Window" is the time from
`CreateProcess` to `MainWindowHandle != 0` (polled every 20 ms). Working set and private
bytes are taken 4 s after the window appears. The port's measurement includes its first-run
settings file creation; upstream's timing is biased in its favour because its OS window is
created before its first frame is rendered.

| Metric | Upstream v3.1.7 | nsh-image-viewer v4.0.0 | Delta |
|---|---:|---:|---:|
| Window — run 1 (cold) | 1,989 ms | 486 ms | −76% |
| Window — run 2 | 270 ms | 505 ms | +87% |
| Window — run 3 | 171 ms | 312 ms | +82% |
| Working set (runs 1–3) | 426.4 / 422.8 / 423.0 MB | 328.3 / 326.7 / 313.4 MB | −23% (median 423 → 327 MB) |
| Private bytes (runs 1–3) | 447.6 / 449.7 / 449.9 MB | 311.5 / 304.7 / 292.2 MB | −32% (median 449.7 → 304.7 MB) |
| Threads | 56 | 63–64 | +7–8 |

The cold start is faster in the port (no egui/eframe warm-up, native Win32 window and
Direct2D GPU canvas); warm starts are slower by ~0.2 s because the port creates its
decode/preload/render worker threads and NSH UI tree before the window is shown. Steady-state
memory is ~96 MB lower despite the extra worker threads, since the egui/eframe/wgpu-fork
stack is gone.

## What changed in the port

- **Shell**: egui/eframe/egui-wgpu replaced by NSH 0.11 (Rust mode): Win32 native window,
  Direct2D/DirectWrite UI, NSH GPU renderer (wgpu 30, DX12), no patched wgpu fork.
- **Core reuse**: `siv-core` is the upstream egui-free core with its 60+ decoders intact;
  the viewer state machine moved to the headless `siv-viewer` crate and the image canvas
  to `siv-render` (SDR/HDR planes, tiled gigapixel drawing, GPU compute jobs for RAW
  demosaic, PSD layer blending and gain-map composition, 8 WGSL transitions, upload budgets,
  pipeline cache).
- **Threading**: decoding, scanning, YAML writes, thumbnails and GPU uploads never run on
  the engine/UI thread; GPU work is submitted to the render thread via `CanvasBridge` and
  woken with `GpuWaker`.
- **File browser** (ported from VeloFiles, MIT): address bar/breadcrumbs/history, places and
  drives sidebar, file-type icons, worker-loaded thumbnails, hidden-file filtering, Windows
  shell context menu, filesystem-watch auto refresh, detached window.
- **Appearance** (VeloFiles-style): theme (system/light/dark/dark gray), accent color (system,
  6 presets, custom hex), colour styles (vivid/ambient/soft/monochrome), window material
  (solid/Mica/Mica Alt/Acrylic), font picker and size presets.
- **UI**: auto-hiding custom title bar option, full-row settings with a fixed control column
  and notes on their own line, context-menu quick actions (goto, settings, zoom, fit/original,
  fullscreen) with image-dependent items disabled when no image is loaded, drag-and-drop
  loading, pixel-inspector hover readout, music HUD, 4 locales.
- **Distribution**: new gradient app icon (embedded in exe and `nsh/icon.ico`), signed
  in-app updates (`latest.json` + Ed25519 signature, SHA-256/size-verified download, install
  and restart), portable zip + per-user Inno Setup installer, release script that strips
  local state and bundles `vcomp140.dll` and license files.
- **Quality**: ~1,400 unit tests across the workspace (app 129, siv-core 968, siv-viewer 79,
  siv-render 68, siv-extras 63, siv-tree 48, siv-browser 32, siv-ui 18) plus a feature audit
  tracking every upstream feature.

## Reproducing

```powershell
# release package
$env:VCPKG_ROOT = 'C:/Users/mei/vcpkg'
$env:VCPKG_VISUAL_STUDIO_PATH = 'C:\Program Files\Microsoft Visual Studio\2022\Community'
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/release-windows.ps1

# startup/memory comparison (alternating runs, 4 s settle)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/compare-runtime.ps1 `
  -UpExe <upstream>\SimpleImageViewer.exe -NewExe .nsh\out\nsh-image-viewer\nsh-image-viewer.exe `
  -Folder <sample-folder> -SettleMs 4000 -Runs 3
```

`scripts/compare-runtime.ps1` is a small measurement helper (not required for building).
