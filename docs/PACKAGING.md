# Packaging and releasing on Windows

This document covers how `nsh-image-viewer` (NSH 0.11.0, Rust mode) is built into a
self-contained Windows x64 release, what is inside the package, the measured verification
results, and how to sign, install and publish it. License: GPL-3.0-only.

## TL;DR

```powershell
# from the repository root, once per worktree (see "Prerequisites")
winget install --id JRSoftware.InnoSetup --exact   # optional: builds the installer
$env:VCPKG_ROOT = "$HOME\vcpkg"; $env:VCPKG_VISUAL_STUDIO_PATH = 'C:\Program Files\Microsoft Visual Studio\2022\Community'
  & "$env:VCPKG_ROOT\vcpkg.exe" install --triplet x64-windows-static

# build + fix-up + installer (+ optional signing)
powershell -ExecutionPolicy Bypass -File scripts\release-windows.ps1
```

The script runs `nsh package --target windows`, stages `vcomp140.dll` next to the
executable, rebuilds `nsh-image-viewer.zip`, recompiles `nsh-image-viewer-setup.exe` with
Inno Setup 6, and optionally signs the executable and installer.

## Prerequisites

| Requirement | Notes |
|---|---|
| Windows 10 (1809 / build 17763) or later, x64 | NSH 0.11 minimum; Windows 11 x64 tested |
| NSH CLI 0.11.0 | `nsh --version` → `nsh 0.11.0`; `nsh` on `PATH` |
| Rust toolchain + cargo | Built and tested with `cargo 1.102.0` / `rustc 1.100.1` (incl. the huacnlee/cargo fork); `rustup target` x86_64-pc-windows-msvc |
| Visual Studio 2022 (Community is enough) with MSVC v143 x64 and a Windows SDK | Passed to vcpkg via `VCPKG_VISUAL_STUDIO_PATH` when the newest Visual Studio install lacks the x64 toolset |
| vcpkg git checkout | Pinned to the baseline in `vcpkg.json` (`9818f30`); set `VCPKG_ROOT` to the checkout |
| CMake, Ninja, NASM | Only needed when vcpkg has to build a port from source (first time / cache miss) |
| Monkey's Audio SDK `3rdparty/monkey-sdk` | Git-ignored. Copy from another worktree or unpack `https://monkeysaudio.com/files/MAC_1327_SDK.zip` into `3rdparty/monkey-sdk` |
| Inno Setup 6 (optional) | `winget install --id JRSoftware.InnoSetup --exact --silent --accept-package-agreements --accept-source-agreements`. With winget it installs per-user to `%LOCALAPPDATA%\Programs\Inno Setup 6\ISCC.exe`; NSH finds both that path and `C:\Program Files (x86)\Inno Setup 6\ISCC.exe` |
| `signtool.exe` (optional signing) | From the Windows SDK; not on the default `PATH`, the release script locates it under `Windows Kits\10\bin\<ver>\x64\signtool.exe` |

### Per-worktree setup

Run from the worktree root:

```sh
# 1. Native decode libraries (x64-windows-static, manifest mode).
#    Installs into <worktree>/vcpkg_installed/ from the shared binary cache (~3 s warm).
export VCPKG_ROOT="$HOME/vcpkg"        # your vcpkg checkout
export VCPKG_VISUAL_STUDIO_PATH='C:\Program Files\Microsoft Visual Studio\2022\Community'   # only if the default VS lacks x64 tools
"$VCPKG_ROOT/vcpkg.exe" install --triplet x64-windows-static

# 2. Monkey's Audio SDK (build-time source, not shipped as a DLL).
mkdir -p 3rdparty && cp -r ../<other-worktree>/3rdparty/monkey-sdk 3rdparty/
# or: curl -LO https://monkeysaudio.com/files/MAC_1327_SDK.zip && unzip it into 3rdparty/monkey-sdk
```

### Cargo configuration (`.cargo/config.toml`)

The file at the repository root is picked up by the runner build because NSH generates its
workspace inside the repository (`<worktree>/.nsh/rust-describe/`) and runs Cargo there.
Run `nsh package` from the repository root. Verified on the generated runner build: the
`rustc` command line contains `-C target-feature=+crt-static`, and `VCPKG_ROOT` /
`VCPKG_VISUAL_STUDIO_PATH` from `[env]` reach the build scripts.

- `[target.x86_64-pc-windows-msvc] rustflags = ["-C", "target-feature=+crt-static"]` —
  statically links the MSVC CRT (no `VCRUNTIME140.dll` / `MSVCP140.dll`) and matches the
  `/MT` vcpkg libraries. **Keep this enabled**; it was already present at the base commit.
- `[env] VCPKG_ROOT`, `VCPKG_VISUAL_STUDIO_PATH` (`force = false`, so shell/CI overrides win).
- `[env] TMP`, `TEMP` = `build/msvc-tmp` (`relative = true, force = true`); keep the
  `build/msvc-tmp` directory present.
- `patched-crates/vcpkg` is wired by the root `Cargo.toml` `[patch.crates-io]` (NSH carries it into the generated runner workspace).

If the build is launched from outside the repository (or with a custom `--manifest-path`),
Cargo will not see this config: pass the flags through the environment instead:
`CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"` (or an
equivalent `RUSTFLAGS`), plus `VCPKG_ROOT` and `VCPKG_VISUAL_STUDIO_PATH`.

## Building

```sh
# Option A: stock NSH packaging (output: <worktree>/.nsh/out/)
nsh package --target windows
nsh package --target windows --format msix   # additionally writes an .msix (see "MSIX")

# Option B: full release (recommended; adds vcomp140.dll and refreshes zip + installer)
powershell -ExecutionPolicy Bypass -File scripts/release-windows.ps1
```

What NSH does for a Rust-root app:

- Generates a throwaway Cargo workspace in `.nsh/rust-describe/` (the Rust description
  crate first, then the Windows runner in the same workspace).
- Builds the runner with the `runner` profile from the generated `Cargo.toml`:
  `inherits = "release"`, `lto = "fat"`, `codegen-units = 1`, `strip = true`. The app's
  own `[profile.release]` does **not** apply to that generated workspace. Set
  `CARGO_PROFILE_RUNNER_STRIP=false` if you need symbols for a crash report
  (`RUST_BACKTRACE` shows addresses in stripped release builds).
- Embeds the app icon from `nsh.json` `"icon": "assets/icon.png"` into the executable and
  writes `nsh/icon.ico` beside the bundle.
- Bundles `dxcompiler.dll` (+ three license text files) next to the executable for
  wgpu/DX12 shader compilation, and `nsh/app.json` (name, id, version, window defaults,
  `singleInstance`).
- Compiles `.nsh\out\nsh-image-viewer.iss` with Inno Setup 6 when `ISCC.exe` is found.

### Measured build times and outputs (4.0.0, build 1, 2026-12-25)

| Step | Cold worktree (final 4.0.0 build) | Warm rebuild |
|---|---|---|
| Rust description crate (`nsh` skips the runner build, `describe` profile) | 2m 16s | — |
| Windows runner (`runner` profile, fat LTO, 1 CGU) | 24m 31s | cached when nothing changed |
| Package directory + zip + updater archive | 2.4 s | 2.4 s |
| Inno Setup installer (`ISCC.exe`) | 59.7 s | ~20 s |
| **`nsh package --target windows` total** | **~27m** | — |
| Signing manifest (`nsh update-manifest`) | <1 s | <1 s |

Outputs in `.nsh/out/` (all git-ignored), final 4.0.0 build:

| File | Size (bytes) | Notes |
|---|---|---|
| `nsh-image-viewer/` | 84,024,733 | Directory, ready to copy/run |
| `nsh-image-viewer/nsh-image-viewer.exe` | 61,157,888 | 58.3 MiB; stripped of debuginfo (0 `.debug_*` sections); PE32+ x64 GUI |
| `nsh-image-viewer/dxcompiler.dll` | 22,462,304 | Bundled by NSH (wgpu DX12 compiler) + 3 license files |
| `nsh-image-viewer/nsh/icon.ico` | 145,269 | Multi-size gradient icon (also embedded in the exe) |
| `nsh-image-viewer/nsh/assets/nsh-updater.json` | — | Updater feed config (github `kingfree/nsh-image-viewer`, version 4.0.0, public key) |
| `nsh-image-viewer/nsh/app.json` | — | {"name":"nsh-image-viewer","id":"com.nshimageviewer.app","version":"4.0.0",...,"singleInstance":true} |
| `nsh-image-viewer/vcomp140.dll` | 193,152 | Added by the release script (MSVC OpenMP runtime); absent from plain `nsh package` |
| `nsh-image-viewer.zip` | 32,081,257 | 30.6 MiB; top-level `nsh-image-viewer/` folder; sha256 `c78588c0…` |
| `nsh-image-viewer-4.0.0-windows-x86_64.zip` | 32,081,257 | Updater archive rebuilt by the script from the fixed-up staging dir; sha256 `f1da25b6…` |
| `latest.json` / `latest.json.sig` | 3,112 / 89 | Signed update manifest |
| `nsh-image-viewer-setup.exe` | 23,936,730 | 22.8 MiB; per-user Inno Setup installer, includes `vcomp140.dll`; sha256 `8073ecd9…` |

See [`docs/OPTIMIZATION.md`](OPTIMIZATION.md) for the size/startup/memory comparison against
upstream v3.1.7, the stripping check and the list of port improvements.

## What is in the package / self-containedness

`nsh-image-viewer.exe` imports only Windows system DLLs plus one redistributable runtime
(checked with `dumpbin /dependents`):

```
bcryptprimitives.dll, kernel32.dll, ntdll.dll, api-ms-win-core-synch-l1-2-0.dll,
oleaut32.dll, user32.dll, dwmapi.dll, imm32.dll, gdi32.dll, dwrite.dll, ole32.dll,
shlwapi.dll, combase.dll, shell32.dll, comctl32.dll, advapi32.dll, wtsapi32.dll,
uiautomationcore.dll, dcomp.dll, d2d1.dll, windowscodecs.dll, dxgi.dll, d3d11.dll,
api-ms-win-core-winrt-l1-1-0.dll, coremessaging.dll, api-ms-win-shcore-scaling-l1-1-1.dll,
psapi.dll, powrprof.dll, pdh.dll, opengl32.dll, setupapi.dll,
api-ms-win-core-winrt-error-l1-1-0.dll, bcrypt.dll, crypt32.dll, ws2_32.dll,
KERNEL32.dll, ADVAPI32.dll, VCOMP140.DLL
```

- **No `VCRUNTIME140.dll`, no `MSVCP140.dll`, no `lib*.dll`** — `+crt-static` works for
  NSH + wgpu 30 + `siv-*` + the vcpkg static libraries. Do not drop `+crt-static`.
- **`VCOMP140.DLL` is the one runtime that is not in Windows**: LibRaw is built with
  OpenMP (`vcpkg.json` libraw feature `openmp`), and
  `libraries/libraw-sys/build.rs` emits `cargo:rustc-link-lib=dylib=vcomp`
  (upstream also ships it via `scripts/ci/copy-vcomp140.ps1`). `scripts/release-windows.ps1`
  copies it from
  `VC\Redist\MSVC\<ver>\x64\Microsoft.VC143.OpenMP\vcomp140.dll`
  next to the exe, into the zip, and into the installer. Verified with the process module
  list: `VCOMP140.DLL` is loaded from the package directory, not from `System32`.
  Without it, a clean machine fails at startup with a missing `VCOMP140.DLL`.
- `dxcompiler.dll` is bundled by NSH (with `dxcompiler.LICENSE-*.txt`) and is loaded by
  wgpu's DX12 backend at runtime.
- `d3dcompiler_47.dll` is an inbox Windows DLL on Windows 10 1809+ and is not bundled
  (same as upstream's Win10/11 release; only upstream's Win7 build shipped it).
- Locales are compiled into the executable by `rust_i18n::i18n!("../locales", ...)`
  (en, zh-CN, zh-TW, zh-HK); no external locale or asset files are needed at runtime.
- NSH's own framework UI strings are baked into the generated runner
  (`.nsh/rust-describe/translations.json` → `include_str!`).

## `scripts/release-windows.ps1`

```powershell
powershell -ExecutionPolicy Bypass -File scripts\release-windows.ps1 [options]
```

Steps (in order):

1. `nsh package --target windows` (skip with `-SkipPackage`).
2. Delete a stale `siv_settings.yaml` from the package directory (never ship user settings),
   then stage `vcomp140.dll` with `scripts/ci/copy-vcomp140.ps1 -Arch x64`.
3. If `-CertSubject` or `-PfxPath` is given: sign `<Name>.exe` with `signtool`
   (SHA-256, timestamped) before it is archived or put into the installer.
4. Rebuild `<Name>.zip` from the directory with `%SystemRoot%\System32\tar.exe -a -c`
   (standard forward-slash zip; falls back to `.NET ZipFile`). `-SkipZip` skips this.
5. Recompile `<Name>.iss` with `ISCC.exe /Q /O<OutDir>` so the installer contains
   `vcomp140.dll` (and the signed exe); sign `<Name>-setup.exe` when signing.
   `-SkipInstaller` skips this.
6. Print artifact sizes and SHA-256 hashes.

Options: `-SkipPackage`, `-SkipZip`, `-SkipInstaller`, `-OutDir <dir>` (default
`.nsh\out`), `-CertSubject "<subject>"`, `-PfxPath <file.pfx>` (password from
`NSH_WINDOWS_CERT_PASSWORD`), `-TimestampUrl <url>` (default
`http://timestamp.digicert.com`). The script is ASCII-only so Windows PowerShell 5.1 reads
it correctly regardless of the system code page.

If Inno Setup is not installed the script warns, leaves `<Name>.iss`, and you can compile it
later with `ISCC.exe /Q /O.nsh\out .nsh\out\nsh-image-viewer.iss`.

## Signing (optional, needs a certificate)

Unsigned builds run, but SmartScreen shows "Windows protected your PC" until reputation is
built. Sign the app executable **before** zipping and building the installer, then sign the
installer:

```powershell
# Certificate in the current user's store:
powershell -ExecutionPolicy Bypass -File scripts\release-windows.ps1 -SkipPackage -CertSubject "Example Inc"

# Or a .pfx:
$env:NSH_WINDOWS_CERT_PASSWORD = "..."
powershell -ExecutionPolicy Bypass -File scripts\release-windows.ps1 -SkipPackage -PfxPath C:\keys\release.pfx
```

Manual equivalent:

```powershell
$st = "C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\signtool.exe"
& $st sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /n "Example Inc" .nsh\out\nsh-image-viewer\nsh-image-viewer.exe
& "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe" /Q /O.nsh\out .nsh\out\nsh-image-viewer.iss
& $st sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /n "Example Inc" .nsh\out\nsh-image-viewer-setup.exe
& $st verify /pa .nsh\out\nsh-image-viewer-setup.exe
```

Always timestamp (`/tr` + `/td SHA256`). No certificate is configured in this repository;
choosing/obtaining one is a release-owner decision.

## Installer and other formats

### Directory + zip (default)

`.nsh/out/nsh-image-viewer/` and `.nsh/out/nsh-image-viewer.zip` are portable: copy or
extract anywhere writable and run `nsh-image-viewer.exe`. Verified by extracting the zip to a
separate temp directory and launching it; settings were written next to the exe.

### Inno Setup installer (`-setup.exe`)

NSH always writes `nsh-image-viewer.iss`; when Inno Setup 6 is installed it also compiles
`nsh-image-viewer-setup.exe`. From the generated `.iss`:

- `PrivilegesRequired=lowest`, `DefaultDirName={autopf}\nsh-image-viewer`: for a standard
  user `{autopf}` is `%LOCALAPPDATA%\Programs`, so no administrator rights are needed.
  Inno Setup picks the per-user directory; `/CURRENTUSER` can be passed explicitly.
- `MinVersion=10.0.17763` (Windows 10 1809), x64 only.
- Creates a Start menu shortcut (AppUserModelID `com.nshimageviewer.app`) and an optional
  desktop shortcut task, registers an Installed apps entry and an uninstaller, closes a
  running copy and upgrades in place (`CloseApplications=force`).
- `[Files] Source: "nsh-image-viewer\*" ... recursesubdirs` — includes everything staged in
  the directory (so `vcomp140.dll` is only in the installer after `release-windows.ps1`
  or a manual `ISCC.exe` run).
- Uninstalling keeps the app's data, including an exe-adjacent `siv_settings.yaml`.

Verified with a silent install to a temp directory:

```powershell
Start-Process .nsh\out\nsh-image-viewer-setup.exe -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/CURRENTUSER','/DIR="C:\Temp\siv-installed"' -Wait
# ... launch C:\Temp\siv-installed\nsh-image-viewer.exe <folder> ...
Start-Process C:\Temp\siv-installed\unins000.exe -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait
```

The installed files included `vcomp140.dll`, `dxcompiler.dll` and `nsh/`; the installed
exe launched, wrote `siv_settings.yaml` beside itself, and the uninstaller removed the app
files.

### Localized shortcuts

`scripts/release-windows.ps1` patches the generated `.iss` before ISCC runs: the Start Menu
and desktop shortcuts are named by the system UI language (`GetUserDefaultUILanguage` in
`[Code]`, selected through `Check:` functions) — **图片查看器** for Chinese Simplified
(`0x0804`, `0x1004`), **圖片查看器** for Chinese Traditional Taiwan (`0x0404`), **圖片檢視器**
for Chinese Traditional Hong Kong/Macau (`0x0C04`, `0x1404`), and **Image Viewer** for every
other language. Setup also deletes the old `nsh-image-viewer.lnk` shortcuts left by earlier
versions. The script stays ASCII-only; the Chinese names are built from code points and
written into the UTF-8 (BOM) `.iss`.

### MSIX (`--format msix`) — not self-contained as generated

`nsh package --target windows --format msix` writes `.nsh/out/nsh-image-viewer.msix`
(72,771,377 bytes as measured) with `AppxManifest.xml` (full-trust desktop app, min version
`10.0.17763.0`), generated logos from the icon, and block map. Caveats found:

- The MSIX payload contains the exe, `dxcompiler.dll` and `nsh/` but **not**
  `vcomp140.dll`; NSH 0.11 has no hook for extra files at the package root, so the app
  would need the VC++ redistributable on the machine or a repacked MSIX.
- Full-trust MSIX installs under `WindowsApps`, which is read-only for the app. Because
  `siv_core::settings::settings_path()` is exe-adjacent, `siv_settings.yaml` cannot be
  saved there (settings changes are lost between runs).
- Identity defaults to `Name="com.nshimageviewer.app" Publisher="CN=nsh-image-viewer"`;
  a Store submission needs `windows.identityName` / `windows.publisher` in `nsh.json`
  (and `--sign cert.pfx` with `NSH_WINDOWS_CERT_PASSWORD` to install outside the Store).

Treat MSIX as unsupported until those are addressed (lead decision).

### In-app updates (configured)

`nsh.json` has an `"updater"` block:

```json
"updater": { "github": "kingfree/nsh-image-viewer", "publicKey": "<base64 Ed25519 key>" }
```

- The signing key pair lives outside the repository: `../keys/update.secret` (private, never
  committed) and `keys/update.pub` (committed; its base64 text is `updater.publicKey` in
  `nsh.json`). Regenerate with `nsh keygen keys/update` and update `nsh.json` if the key changes.
- `nsh package --target windows` writes `nsh-updater.json` into the bundle
  (`<exe dir>/nsh/assets/nsh-updater.json`), which names the GitHub feed, the packaged version
  and the public key. The About tab (`Settings > About > Updates`) shows the update state; the
  app checks silently once at startup and on **Check for updates**; **Download and restart**
  streams the archive on a blocking worker, verifies its SHA-256 and size with
  `nsh_updater::Download`, swaps the installed app with `Installation::install` and calls
  `desktop::restart()`. `job_done`/`renderer_ready` are unrelated — no GPU work is involved.
- `scripts/release-windows.ps1` rebuilds the versioned update archive
  (`nsh-image-viewer-<version>-windows-x86_64.zip`) from the fixed-up staging directory (so it
  includes `vcomp140.dll`, licence texts and the signed exe), then runs
  `nsh update-manifest <archive> --notes RELEASE_NOTES.md --key ..\keys\update.secret --base-url https://github.com/kingfree/nsh-image-viewer/releases/download/v<version> -o .nsh\out`
  producing `latest.json` and `latest.json.sig`. Parameters: `-UpdateKey <path>`, `-Tag vX.Y.Z`,
  `-NotesFile <path>`, `-SkipManifest`.
- Publish a release with these assets: the portable `nsh-image-viewer.zip`, the versioned
  updater archive, `nsh-image-viewer-setup.exe`, `latest.json` and `latest.json.sig`
  (draft/prerelease releases are ignored by clients):

  ```sh
  gh release create v4.0.0 --repo kingfree/nsh-image-viewer --title "nsh-image-viewer v4.0.0" \
    --notes-file RELEASE_NOTES.md \
    .nsh/out/nsh-image-viewer.zip .nsh/out/nsh-image-viewer-4.0.0-windows-x86_64.zip \
    .nsh/out/nsh-image-viewer-setup.exe .nsh/out/latest.json .nsh/out/latest.json.sig
  ```

  Clients read `https://github.com/kingfree/nsh-image-viewer/releases/latest/download/latest.json`.
  To offer a later version, bump `version` in `nsh.json`, re-run the release script (updating
  `RELEASE_NOTES.md`) and create the next `vX.Y.Z` release.

## Verified packaged-app behaviour

Tested on Windows 11 x64 at 200% DPI with the packaged exe (and again after zip extraction
and installer install), using `PrintWindow` screenshots and a folder of two images
(`1.png` = app icon, `2.jpg` = `assets/screenshot.jpg`):

| Check | Result |
|---|---|
| Window + GPU canvas | Opens at 1213×836 logical (2426×1671 physical), title localized, image rendered by `siv-render` |
| Launch with folder argument | Scans and shows `1 / 2  1.png  2.3 KB  605%  FIT  0°  256×256  [静态]` (zh-CN system locale) |
| Keyboard next / prev | `Right` → `2 / 2  2.jpg  739.1 KB  65%  FIT  0°  3840×2064`; `Left` → back to `1 / 2` (click the window first if another app holds the foreground; `SetForegroundWindow` from a script does not bypass Windows' foreground lock) |
| Settings file location | `<exe dir>\siv_settings.yaml` written ~0.4 s after the first action (`settings_path()` uses `current_exe()`) |
| Settings persistence | `Tab` (OSD off), `Z` (scale mode `original_size`): `show_osd: false`, `scale_mode: original_size` written; after closing and relaunching with no arguments the app resumed `last_image_dir`, loaded the saved scale mode (status `100%  1:1`) and kept the OSD hidden |
| Locale switching | Set `language: en` in `siv_settings.yaml`: title becomes `Simple Image Viewer`, status bar becomes `1 / 2  1.png  2.3 KB  100%  1:1  0°  256×256  [STATIC]`, tray menu in English; default with zh-CN system is `简易图片查看器` with Chinese status strings |
| Single instance | Launching the exe again with `...\imgs\1.png` while it was running: only one process and one visible window remain; the existing window opened `1.png` ("Open file: ...\1.png") and `last_viewed_image` in `siv_settings.yaml` updated. NSH's `singleInstance` is enforced by the release runner; `nsh run` (dev/debug runner) does not enforce it |
| Tray icon + menu | Tray icon uses the app icon (color wheel, in the taskbar overflow flyout by Windows default). Right-click shows `Show Main Window / Settings / Exit` (localized); clicking `Exit` terminated the process. The icon was located with `Shell_NotifyIconGetRect` on the hidden host window (`uID = 1`) |
| Portable copy | Zip extracted to a separate temp directory: exe ran, rendered, and wrote `siv_settings.yaml` into the extracted directory |
| Installer | Silent per-user install to a temp directory produced exe + `nsh/` + `dxcompiler.dll` + `vcomp140.dll` + `unins000.exe`; installed exe ran and wrote settings next to itself; silent uninstall removed the app files and kept `siv_settings.yaml` |
| Runtime DLL resolution | Process module list shows `VCOMP140.DLL` and `dxcompiler.dll` loaded from the package directory; `msvcp_win.dll` is the Windows inbox API set, not the VC++ redistributable |

### Settings path caveat (lead decision)

Upstream keeps `siv_settings.yaml` next to the executable and the port preserves that
(`settings_path()`). This works for the portable zip and for the per-user Inno install
(`%LOCALAPPDATA%\Programs\nsh-image-viewer`, writable by the user), but **not** for a
read-only install location (per-machine install under `Program Files`, MSIX). There
`Settings::save` fails with a warning and settings silently reset every launch. Keeping
upstream compatibility (settings next to exe) vs. moving settings to NSH's per-app storage
under `%APPDATA%\com.nshimageviewer.app` is a product decision; if a Store/MSIX release is
planned, the path has to move or be configurable.

## Refreshing the vcpkg baseline

The native libraries are pinned by `builtin-baseline` in `vcpkg.json`
(currently `9818f30a97c7d9a6e00fc86708cd065773d16ec8`) and built by
`vcpkg-configuration.json` (overlay ports/triplets in `vcpkg-overlays/`, `triplets/`).

1. Update the baseline in `vcpkg.json` (e.g. follow an upstream bump of `builtin-baseline`).
2. Check out the same commit in the vcpkg checkout:
   ```sh
   cd "$VCPKG_ROOT"
   git fetch origin
   git checkout 9818f30a97c7d9a6e00fc86708cd065773d16ec8   # new baseline
   ```
   The vcpkg tool version must not be older than the baseline's version database (otherwise
   vcpkg reports `no version database entry`); update the tool with `git pull` and rebuild
   `vcpkg.exe` if needed.
3. In each worktree: remove `vcpkg_installed/` and run the manifest install again
   (`vcpkg install --triplet x64-windows-static`); commit the `vcpkg.json` change.
4. Rebuild `siv-core` / the runner and re-check the packaged exe's imports and the
   packaged smoke test (a new port version may add DLL dependencies or static-lib link
   flags; add any needed staging step to `release-windows.ps1`).

The binary cache is shared per machine in vcpkg's default binary cache; clearing
`vcpkg_installed/` does not force a rebuild unless the cache misses.

## Known limitations and follow-ups

- **Windows 10 1809 (build 17763)+ x64 only**; Windows 7 is not supported. HDR files are
  decoded/tone-mapped to SDR (8-bit target); no native HDR output.
- **DX12 GPU required**: NSH's GPU view uses wgpu 30 on DX12; without a usable GPU the
  image canvas stays empty (no software fallback).
- **`vcomp140.dll` must be staged** by `release-windows.ps1`; plain `nsh package` output
  is not self-contained and fails on machines without the VC++ 2015–2022 x64
  redistributable. If upstream ever drops LibRaw's `openmp` feature or links a static
  OpenMP runtime, this step can go away.
- **GPL-3.0-only license texts**: the package currently contains the exe and NSH bundle
  only; `LICENSE` / upstream notices and a written offer/source pointer are not copied by
  `nsh package`. Add them to the installer/zip (NSH `assets` land under `nsh/assets`, so
  the installer script or a copy step is needed) before publishing binaries.
- **App display name**: `nsh.json` keeps `"name": "nsh-image-viewer"` (exe, folder, Start
  menu, installer). The window/tray titles come from the app's own i18n
  (`Simple Image Viewer` / `简易图片查看器`). `localizedNames` is ignored on Windows. Rename
  via `name` only if the lead wants the upstream display name everywhere (it changes the
  exe name and install directory).
- **Tray icon in overflow**: Windows puts new tray icons in the overflow flyout by default;
  the app does not force them visible.
- **Build cache quirk**: NSH removes/replaces the runner binary in
  `.nsh/rust-describe/target/runner/` after packaging; a later `nsh package` sometimes
  relinks the fat-LTO runner (~12 min). The artifacts in `.nsh/out` stay intact.
- The generated runner build emits 274 warnings from `siv-core` (dead code ported from
  upstream); they are harmless and unrelated to packaging.
