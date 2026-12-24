# nsh-image-viewer — agent guide

NSH (Rust mode) port of SimpleImageViewer v3.1.7. License: GPL-3.0-only.
Upstream mirror: branch `main` (tracks `upstream/main`, never commit to it).
Port integration branch: `nsh`. Feature work: branches `nsh-<name>` in `.worktrees/<name>`.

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
| `app/` | app | NSH Rust app crate: root component `App`, window, layout, input, OSD, panels, dialogs |
| `crates/siv-core/` | core | Upstream egui-free modules (loader, hdr decode, psb, scanner, settings, audio, …) |
| `crates/siv-render/` | render | `CanvasBridge` + `CanvasRenderer: GpuRenderer` (SDR/HDR planes, tiling, transitions, compute) |
| `crates/siv-ui/` | ui | Styled controls + design tokens (nsh_base has behaviour only) |
| `libraries/*-sys`, `vcpkg-overlays/`, `triplets/`, `vcpkg.json` | core | Native decode libs (vcpkg, x64-windows-static) |
| `src/`, `Cargo.lock`, `tests/` (upstream egui code) | reference | Being moved into `crates/siv-core` (core agent) and ported into `app`/`siv-render` |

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

## Build & verify

```sh
cd <worktree>
cargo check -p siv-core          # core (needs vcpkg ports; first build installs from the warm binary cache)
nsh check                        # workspace check (app + crates + TS tests)
nsh run                          # run the app on Windows (Win32 backend)
nsh test                         # cargo test + headless TS tests
```

- vcpkg: root `C:\Users\mei\vcpkg` pinned at upstream baseline `9818f30`; tool from VS 2022 Community.
  `.cargo/config.toml [env]` passes `VCPKG_ROOT` and `VCPKG_VISUAL_STUDIO_PATH` to cargo. For direct
  `vcpkg` shell calls export both yourself. The scoop vcpkg (older tool) is gone; do not reinstall it.
- VS 2026 Community on this machine is incomplete (x86 only); always build with VS 2022 (default for cargo).
- Headless tests do not load images; visual GPU work must be checked with `nsh run` / `nsh test --target windows`.
- Before the first `cargo check -p siv-core` / `-p siv-viewer` in a worktree, install the vcpkg manifest there
  (from the shared binary cache, a few seconds):
  `VCPKG_ROOT=C:/Users/mei/vcpkg VCPKG_VISUAL_STUDIO_PATH='C:\Program Files\Microsoft Visual Studio\2022\Community' /c/Users/mei/vcpkg/vcpkg.exe install --triplet x64-windows-static`
  (run in the worktree root; creates `<worktree>/vcpkg_installed/`, git-ignored).
- Monkey's Audio SDK: `libraries/monkey-sdk-sys` builds against `3rdparty/monkey-sdk` (upstream CI downloads
  `MAC_1327_SDK.zip` from monkeysaudio.com). Every worktree needs its own copy (`3rdparty/` is git-ignored;
  the main worktree and `.worktrees/core` have one). vcpkg installs its ports to `<worktree>/vcpkg_installed/`
  from the shared binary cache on the first `cargo check -p siv-core`.
- The upstream egui code that has not been ported yet stays under `src/` (app, ui, startup, hdr/renderer, …) as
  reference; `crates/siv-core` holds the moved egui-free core (lib name `simple_image_viewer`).
