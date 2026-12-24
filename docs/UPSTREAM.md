# Keeping in sync with upstream (SimpleImageViewer)

nsh-image-viewer is a fork of [SimpleImageViewer](https://github.com/z16166/SimpleImageViewer)
(upstream `main`, v3.1.7 base). The repository keeps upstream's history so its changes can be
merged instead of re-imported.

## Branch model

| Branch | Meaning |
|---|---|
| `main` | Mirror of `upstream/main`. Never commit to it; only fast-forward it from `upstream` |
| `nsh` | NSH port integration branch (what ships) |
| `nsh-<name>` | Feature/fix branches in `.worktrees/<name>`, branched from `nsh` and merged back into it |

```sh
git remote -v                                   # 'upstream' should point at z16166/SimpleImageViewer
git fetch upstream
git checkout main && git merge --ff-only upstream/main   # update the mirror
git checkout nsh && git merge upstream/main              # bring upstream into the port
```

Do the merge on `nsh` (or a dedicated `nsh-merge-<date>` worktree) — not on a feature branch.

## Where upstream files went

The NSH port moved almost all egui-free upstream code verbatim into `crates/siv-core`, keeping
the module paths, and rewrote the UI/GPU layers as new crates. Upstream `src/` no longer exists
in the port and must not come back.

| Upstream path | Port path | Notes |
|---|---|---|
| `src/lib.rs`, `src/main.rs` module list | `crates/siv-core/src/lib.rs` | egui/wgpu-bound modules removed from the module list |
| `src/loader/**`, `src/hdr/**` (decode), `src/psb_*.rs`, `src/tile_cache.rs`, `src/raw_processor.rs`, `src/scanner.rs`, `src/settings.rs`, `src/audio/**`, `src/hotkeys/**`, `src/context_menu/**`, `src/print.rs`, `src/theme.rs`, `src/wic/**`, `src/directory_tree_places/**`, `src/pixel_inspector.rs`, `src/metadata_utils.rs`, `src/seh_handler.rs`, `src/windows_utils.rs`, `src/formats.rs`, … | `crates/siv-core/src/<same relative path>` | Moved logic; module paths inside the crate are unchanged. Adaptations carry a `// nsh-image-viewer: <reason>` comment |
| `src/app/**` (app state, image management, input, rendering orchestration, transitions, slideshow, preload, animation, file ops) | `crates/siv-viewer/src/` (headless controller) + `app/src/` (NSH shell) + `crates/siv-extras/src/` (file ops, print, wallpaper, metadata, pixel) | Hand port: each module doc names the upstream source file |
| `src/hdr/renderer/**`, `src/hdr/raw_demosaic_gpu.rs`, `src/hdr/jpeg_compose_gpu.rs`, `src/psb_layer_blend_gpu.rs`, `src/wgpu_pipeline_cache.rs`, `src/wgpu_preprobe_cache.rs` | `crates/siv-render/src/` (`bridge.rs`, `renderer.rs`, `geometry.rs`, `jobs/*`) | Rewritten against `nsh_gpu::wgpu` (wgpu 30) on NSH's render thread |
| `src/ui/**`, `src/app/..._ui.rs`, dialogs, settings panels | `app/src/` (`settings_ui/`, `dialogs/`, `osd.rs`, `hud.rs`, `context_menu.rs`, `tree_ui.rs`, `keys.rs`, …) and `crates/siv-ui/` | Rewritten as NSH components and styled controls |
| `src/app/directory_tree/**` | `crates/siv-tree/src/` + `app/src/tree_ui.rs` | Headless model + NSH tree UI |
| `locales/*.yaml` | `locales/*.yaml` | Same files; the port added keys |
| `libraries/**`, `vcpkg.json`, `vcpkg-configuration.json`, `vcpkg-overlays/**`, `triplets/**`, `patched-crates/vcpkg`, `assets/**`, `scripts/gen_psd_*.py`, other fixture scripts, `tests/data/**` (moved to `crates/siv-core/tests/data/`) | same path / `crates/siv-core/tests/` | Merge normally; integration tests live in `crates/siv-core/tests/` |

Removed on purpose (do not restore):

- `src/` in its entirety (leftover un-ported egui code), root `build.rs` (the workspace root is a
  virtual manifest; NSH handles packaging/icons), root `tests/` (moved to `crates/siv-core/tests`).
- `patched-crates/{eframe,egui-wgpu,wgpu-core,wgpu-hal}` (replaced by NSH's own GPU stack and
  `siv-render`), `redist/` (Win7 `d3dcompiler_47.dll`), `Cross.toml`, `cliff.toml`,
  upstream `.github/` workflows, Linux/macOS CI scripts under `scripts/ci/` (only
  `copy-vcomp140.ps1` remains, used by `release-windows.ps1`).
- `.cargo/g++-lld-wrap.sh` and the non-Windows `.cargo/config.toml` target sections.
- Upstream root `Cargo.toml` package/dependencies/patches: the root manifest is now a workspace
  (`app`, `crates/*`) with `[patch.crates-io] vcpkg` only. `Cargo.lock` belongs to the workspace.

## Resolving a merge conflict

1. **File moved to `crates/siv-core/src/<path>`** — upstream changes `src/<path>`, you changed
   `crates/siv-core/src/<path>`. Take upstream's file and re-apply the local adaptations:
   ```sh
   # 1. list the local adaptations first (they are marked // nsh-image-viewer: ...)
   rg -n 'nsh-image-viewer' crates/siv-core/src/loader/foo.rs
   # 2. take upstream's file
   git show upstream/main:src/loader/foo.rs > crates/siv-core/src/loader/foo.rs
   ```
   Re-apply each adaptation upstream does not have (compare with the pre-merge file via
   `git show HEAD:crates/siv-core/src/loader/foo.rs` and `git log --follow -p -- crates/siv-core/src/loader/foo.rs`). Then remove the re-added upstream file: `git rm --cached src/loader/foo.rs`
   (or `git rm -r src` if the whole old tree came back).
2. **File hand-ported to another crate** — upstream changes `src/app/**`, `src/ui/**`,
   `src/startup/**`, `src/hdr/renderer/**`, `src/psb_layer_blend_gpu.rs`, `src/wgpu_*.rs`, …
   Take `--ours` (keep the port), read upstream's diff (`git diff <merge-base> upstream/main -- src/<path>`),
   and apply the *behaviour* change to the owning crate by hand (`siv-viewer`, `siv-render`,
   `siv-extras`, `siv-tree`, `siv-ui`, `app`). The module docs name the upstream file they port;
   `rg -n 'src/app/...' crates app` finds the owner. Do not resurrect `src/`.
3. **Upstream-only files that are intentionally gone** (`build.rs`, `.github/**`, `Cross.toml`,
   `cliff.toml`, `patched-crates/eframe/**`, …) — keep them deleted (`git rm -r --cached <path>`
   or `git checkout --ours` for modify/delete conflicts).
4. **`CHANGELOG.md`** — keep upstream's released sections verbatim; put port entries under the
   port's own heading, not inside an upstream release.
5. **Locales** — merge both sides; upstream key renames may need the same rename in
   `app/src/**` where the key is referenced.

## History for moved files

Files were copied into `crates/siv-core` rather than renamed, so a plain `git log` on the new
path starts at the move. Use `git log --follow` (and `git log --follow -p`, `git blame`) or look
at upstream directly with `git log upstream/main -- src/<path>` to see the pre-move history.

## vcpkg baseline bumps

Upstream periodically bumps `builtin-baseline` in `vcpkg.json`. To take one:

1. Merge `vcpkg.json` (and any `vcpkg-overlays/` / `triplets/` changes) from upstream.
2. Check out the new baseline commit in the vcpkg checkout (`C:\Users\mei\vcpkg` by default;
   `VCPKG_ROOT` selects another one):
   ```sh
   cd C:/Users/mei/vcpkg && git fetch origin && git checkout <new-baseline>
   ```
   The vcpkg tool must not be older than the baseline's version database; update it with
   `git pull` and rebuild `vcpkg.exe` if vcpkg reports `no version database entry`.
3. In every worktree remove `vcpkg_installed/` and reinstall the manifest:
   ```sh
   rm -rf vcpkg_installed
   VCPKG_ROOT=C:/Users/mei/vcpkg \
   VCPKG_VISUAL_STUDIO_PATH='C:\Program Files\Microsoft Visual Studio\2022\Community' \
   /c/Users/mei/vcpkg/vcpkg.exe install --triplet x64-windows-static
   ```
   The shared binary cache makes unchanged ports instant; new/changed ports build from source
   (CMake, Ninja, NASM needed).
4. Rebuild and re-verify: `nsh check`, the `cargo test` set, and the packaged exe's imports /
   packaged smoke test (a new port version may add DLL dependencies or link flags — update
   `scripts/release-windows.ps1`). See `docs/PACKAGING.md` → "Refreshing the vcpkg baseline".

## After every upstream merge

```sh
nsh check
cargo test -p siv-core --lib
cargo test -p siv-render -p siv-ui -p siv-viewer -p siv-tree -p siv-extras -p siv-core --lib
cargo test -p siv-core --tests
nsh run          # spot-check the canvas, OSD, dialogs and HDR tone mapping
```

Upstream features that are not ported yet (directory-tree thumbnails/list pane, native HDR
output, macOS/Linux/Win7) stay in the port's known-gaps list in `README.md` until implemented.
