# Third-party notices

nsh-image-viewer is distributed under the GNU General Public License v3.0 only
(see `LICENSE`). It is a port of SimpleImageViewer
(https://github.com/z16166/SimpleImageViewer, GPL-3.0-only) to Native Shell (NSH),
and bundles or links the following third-party components:

| Component | Used for | License (upstream) |
|---|---|---|
| SimpleImageViewer (z16166) | Ported core: loader, HDR decode/tone-map, PSD/PSB, scanner, settings, audio, hotkeys, prints | GPL-3.0-only |
| VeloFiles (shixiaozhong, https://github.com/shixiaozhong/VeloFiles) | Appearance settings design and ported palette/typography logic in `siv-ui` and the Appearance tab (themes, accent colors, color styles, window backdrop, font size presets) | MIT |
| Native Shell (NSH) 0.11 crates, nsh-gpu, nsh-engine | UI runtime, GPU views, platform backend | Apache-2.0 |
| wgpu 30 / naga / wgpu-core / wgpu-hal | GPU rendering and compute | MIT / Apache-2.0 |
| libtiff, libwebp, zstd, lzma, lerc, libdeflate, zlib-ng | TIFF / WebP / compression codecs | BSD-style / Zlib / MIT / Apache-2.0 |
| libjpeg-turbo | JPEG / TurboJPEG decode | BSD-3-Clause / IJG / Zlib |
| LibRaw (with OpenMP) | Camera RAW develop and metadata | LGPL-2.1-or-later / GPL (dual) |
| OpenEXR / Imath / OpenJPH / OpenJPEG | OpenEXR / JPEG 2000 codecs | BSD-3-Clause / BSD-2-Clause |
| libavif, dav1d (and its bundled MSYS tools at build time only) | AVIF decode | BSD-2-Clause |
| libheif, libde265, x265 | HEIF/HEIC decode | LGPL-3.0 / GPL-2.0-or-later (x265) |
| libjxl | JPEG XL decode | BSD-3-Clause |
| Little CMS (lcms2) | ICC colour management | MIT |
| Monkey's Audio SDK 13.27 (bundled sources in `3rdparty/monkey-sdk/`) | APE audio decode | Monkey's Audio SDK license (see its `License.txt`) |
| VeloFiles (shixiaozhong, https://github.com/shixiaozhong/VeloFiles, commit 7fd53c2) | Ported/adapted file-browser logic and UI ideas: navigation bar / breadcrumbs / path autocomplete, navigation history, breadcrumb collapsing, file-kind icons and type labels, hidden/system listing and natural sort, Windows shell context menu invocation, `ReadDirectoryChangesW` folder watcher with debounce | MIT |
| MSVC OpenMP runtime (`vcomp140.dll`, staged by `scripts/release-windows.ps1`) | LibRaw OpenMP | Microsoft Visual Studio redistributable terms |
| Rust crates (image, rodio, symphonia, lofty, serde, serde_yaml, kamadak-exif, xmpkit, quick-xml, moka, parking_lot, crossbeam-channel, rayon, jwalk, walkdir, windows, winreg, clipboard, trash, wallpaper, printpdf, fonts, …) | Decoding, metadata, audio, platform access | MIT / Apache-2.0 (dual) or their crate licenses |

`vcpkg.json` pins the native library versions through the upstream baseline
(see `docs/UPSTREAM.md` for the exact baseline). Full license texts for the
Rust crates are available in their packages on crates.io; license texts for the
vcpkg-built libraries are in the vcpkg build trees and in each project's
repository. When redistributing binaries, keep this file together with `LICENSE`.
