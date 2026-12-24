# nsh-image-viewer — agent guide

NSH (Rust mode) port of SimpleImageViewer v3.1.7. License: GPL-3.0-only.
Upstream mirror: branch `main` (tracks `upstream/main`, never commit to it).
Port integration branch: `nsh`. Feature work: branches `nsh-<name>` in `.worktrees/<name>`.

More docs: `README.md` (user-facing), `docs/ARCHITECTURE.md` (crates, threads, data flows),
`docs/UPSTREAM.md` (upstream merges, vcpkg baseline bumps), `docs/DESIGN.md` (`siv-ui` design
system), `docs/PACKAGING.md` (release), `docs/CONTRACT-render.md` and each crate's
`docs/CONTRACT-*.md`.

## User-confirmed decisions (2026-12-24)

- Keep the GPL-3.0-only license and every upstream feature; only replace egui / eframe / egui-wgpu with NSH.
- **The engine/UI thread stays light**: no decoding, directory scans, YAML writes, thumbnail work or GPU
  uploads in component bodies or event handlers. Run those on worker threads (loader pool, scanner pool,
  background saver) and hand results back through channels / `RenderCmd`. GPU work runs on NSH's render
  thread inside `GpuRenderer::render`; the engine thread only queues `RenderCmd`s and wakes via `GpuWaker`.
- Windows x64 first. No Windows 7. HDR files are decoded as float and tone-mapped to the 8-bit SDR target;
  no native HDR swap-chain output for now.
- Upstream must stay mergeable: don't rename upstream module paths inside `crates/siv-core`; keep upstream
  files that move into `siv-core` byte-identical unless a documented adaptation is required.

## Layout

| Path | Owner role | Content |
|---|---|---|
| `app/` | app | NSH Rust app crate `nsh-app-nsh-image-viewer`: root component `App`, window/tray/single-instance, layout, input/hotkeys, OSD, status bar, ten-tab settings panel, dialogs, context menu, i18n, audio service, persistence |
| `crates/siv-core/` | core | Upstream egui-free modules (loader pool, HDR decode, PSB/PSD, RAW, scanner, settings, audio, hotkeys, context menu, print core, directory-tree places, WIC, SEH); lib name `simple_image_viewer`; integration tests + `tests/data` |
| `crates/siv-viewer/` | viewer | Headless `ViewerCore` controller: file list, navigation, result gating, preload/cache, view transform, tiles, HDR state, animation, slideshow, transitions; emits `RenderCmd`s via `RenderSink` |
| `crates/siv-render/` | render | `CanvasBridge` + `CanvasRenderer: GpuRenderer` (SDR/HDR planes, row-band uploads, tiling, transitions, compute jobs) on NSH's render thread |
| `crates/siv-tree/` | tree | Headless directory-tree model: node store, Places/drives/network namespaces, sort/filter, keyboard nav, workers |
| `crates/siv-extras/` | extras | Headless platform services: EXIF/XMP metadata, pixel source, file ops, wallpaper, print wrapper, Windows file associations |
| `crates/siv-ui/` | ui | Styled controls + design tokens on `nsh-base` (nsh_base has behaviour only); `src/theme.json` |
| `libraries/*-sys`, `vcpkg.json`, `vcpkg-configuration.json`, `vcpkg-overlays/`, `triplets/`, `patched-crates/vcpkg` | core | Native decode libs (vcpkg manifest mode, `x64-windows-static`); root `Cargo.toml` `[patch.crates-io]` wires `patched-crates/vcpkg` |
| `locales/`, `assets/`, `docs/`, `scripts/`, `tools/` | shared | i18n yaml; icons/ICC/screenshot; docs + `docs/screenshots/`; fixture generators + `release-windows.ps1` + `ci/copy-vcomp140.ps1`; upstream icon helpers |
| `nsh.json`, `Cargo.toml`, `Cargo.lock`, `.cargo/config.toml`, `build/msvc-tmp/` | shared | NSH manifest, workspace manifest/lock, MSVC `+crt-static` + `[env]` (`VCPKG_ROOT`, `VCPKG_VISUAL_STUDIO_PATH`, `TMP`/`TEMP`) |

Removed (do not restore): upstream `src/` egui code, root `build.rs`, root `tests/`,
`patched-crates/{eframe,egui-wgpu,wgpu-core,wgpu-hal}`, `redist/`, `.github/`, `Cross.toml`,
`cliff.toml`, `.cargo/g++-lld-wrap.sh`, Linux/macOS CI scripts and non-Windows cargo target
config. `patched-crates/alsa-sys` is a kept-but-unused Linux upstream patch. There is no CI
workflow; verify locally with the commands below.

## Rules

- No new `egui` / `eframe` / `egui_wgpu` dependencies anywhere. wgpu types come from `nsh_gpu::wgpu` (wgpu 30).
- NSH crates are 0.11.0. Never invent an NSH API: read the 0.11.0 sources under
  `C:\Users\mei\AppData\Local\Temp\opencode\nsh-probe\crates\nsh-*-0.11.0\` (or `~/.cargo/registry/src`).
  GPU views only work when `nsh-platform-windows` has feature `shader` (already set in `app/Cargo.toml`).
- New files start with `// SPDX-License-Identifier: GPL-3.0-only` and a one-line module doc.
  Upstream files keep their header; add a short `// nsh-image-viewer: <change>` note where adapted.
- Stay inside your crate/branch. Shared files (`Cargo.toml` workspace, `app/Cargo.toml`, `.cargo/config.toml`)
  may be edited only when your crate needs it — keep edits minimal to avoid merge conflicts.
- Commit on your branch with clear messages (`-c user.name=… -c user.email=…` if git asks).
- Tools: `fastsh` MCP for shell/search; `tools.shell` (bash) for builds; `nsh` CLI on PATH.
- `siv-ui` owns the look: compose its controls and `theme` tokens in `app/`, never raw colours or
  `nsh_base` part styling (see `docs/DESIGN.md`).

## Build & verify

```sh
cd <worktree>
nsh check                        # workspace check (app + crates; ~30 s warm)
nsh run                          # run the app on Windows (Win32 backend, DX12 canvas)
nsh test                         # cargo test + headless TS tests (app is Rust-only)
nsh package --target windows     # release bundle in .nsh/out/ (see docs/PACKAGING.md)

cargo metadata --format-version 1 --no-deps > /dev/null
cargo test -p siv-core --lib
cargo test -p siv-render -p siv-ui -p siv-viewer -p siv-tree -p siv-extras -p siv-core --lib
cargo test -p siv-core --tests   # format corpus + native dependency checks
```

- vcpkg: root `C:\Users\mei\vcpkg` pinned at the baseline in `vcpkg.json` (currently `9818f30`);
  tool from VS 2022 Community. `.cargo/config.toml [env]` passes `VCPKG_ROOT` and
  `VCPKG_VISUAL_STUDIO_PATH` to cargo (defaults are this machine's paths; override for others).
  For direct `vcpkg` shell calls export both yourself.
- VS 2026 Community on this machine is incomplete (x86 only); always build with VS 2022 (default for cargo).
- Before the first `cargo check -p siv-core` / `-p siv-viewer` / `nsh check` in a worktree, install the
  vcpkg manifest there (from the shared binary cache, ~25 s):
  `VCPKG_ROOT=C:/Users/mei/vcpkg VCPKG_VISUAL_STUDIO_PATH='C:\Program Files\Microsoft Visual Studio\2022\Community' /c/Users/mei/vcpkg/vcpkg.exe install --triplet x64-windows-static`
  (run in the worktree root; creates `<worktree>/vcpkg_installed/`, git-ignored).
- Monkey's Audio SDK: `libraries/monkey-sdk-sys` builds against `3rdparty/monkey-sdk` (upstream CI
  downloads `MAC_1327_SDK.zip` from monkeysaudio.com). Every worktree needs its own copy
  (`3rdparty/` is git-ignored). `nsh package` needs the same setup.
- Headless tests do not load images on screen; visual GPU work must be checked with `nsh run` /
  `nsh test --target windows`. The packaged exe needs `scripts/release-windows.ps1` for
  `vcomp140.dll` + installer (see `docs/PACKAGING.md`).
- `scripts/check-encoding.sh` greps `app crates libraries locales scripts` for mojibake; run it
  before committing text changes.
- Upstream merges: `git fetch upstream && git merge upstream/main` into `nsh`; moved files live
  at `crates/siv-core/src/<upstream src path>`, hand-ported UI/GPU/app code stays in
  `app/`/`siv-render`/`siv-viewer`/`siv-extras`/`siv-tree`/`siv-ui`. Details and vcpkg
  baseline steps: `docs/UPSTREAM.md`. Use `git log --follow` for moved files.

## Known gaps (ported so far)

- Directory-tree image list + thumbnails: implemented in `app/src/tree_list.rs` + `app/src/thumbs.rs`
  (raster formats show real thumbnails; TIFF/AVIF/HEIF/JXL/EXR/HDR/PSD/RAW show a format badge placeholder;
  the list does not apply pairing/recursive-scan rules and does not auto-refresh after file ops).
- Hotkey UI captures keyboard chords only; wheel/mouse-button chords are read from
  `siv_hotkeys.yaml` but not captured in the UI.
- Music transport hotkeys (`Ctrl+Alt+P/Left/Right`) are fixed shell shortcuts, not in the
  rebindable hotkey model.
- No native HDR output (SDR tone mapping), no Win7/macOS/Linux, no system-font enumeration.
