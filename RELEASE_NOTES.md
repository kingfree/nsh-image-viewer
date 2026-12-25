# nsh-image-viewer v4.0.1

## Fixes
- **Cold start with an image (~0.45 s)**: opening an image from Explorer or the command line no longer shows an empty window for about a second. The window opens off-screen without taking focus and is centered on the primary display the moment the GPU canvas has drawn the first image frame (a downscaled/embedded preview when the format offers one); empty folders or failed loads reveal the window immediately. The renderer now compiles only the SDR pipeline needed for the first frame — HDR, transition/snapshot and RAW/PSD/gain-map compute pipelines compile lazily on first use — cutting first-frame GPU setup from ~0.9–1.5 s to ~0.2 s. No background app loses focus while the image loads.
- **Crash on opening the right-click menu**: fixed a panic (`MenuItem::shortcut: invalid keystroke "Ctrl+WheelDown"`) when a hotkey bound to the mouse wheel or to a key NSH spells differently was shown in the menu. Wheel/mouse bindings are now skipped and the next keyboard chord of the action is shown (e.g. `+` for zoom); `*`/`?`/`+` are rewritten to valid NSH keystrokes. v4.0.1 is the first public release (it continues the upstream SimpleImageViewer 3.x line): SimpleImageViewer v3.1.7 ported from egui/eframe to **Native Shell (NSH 0.11, Rust mode)** — GPL-3.0-only.

## Highlights
- **Native NSH UI** (Win32 / Direct2D / DirectWrite): 10-tab settings panel, modal dialogs, config-driven context menu, the app's own auto-hiding title bar option, tray, single instance, i18n (en / zh-CN / zh-TW / zh-HK).
- **Full upstream feature set**: 60+ image formats (JPEG, PNG, GIF, WebP, TIFF, JPEG XL, AVIF, HEIF/HEIC, OpenEXR, Radiance HDR, PSD/PSB with all blend modes, 60+ camera RAW), HDR decoding with SDR tone mapping + EV control, gigapixel tiled rendering, background preload, animations, slideshow, 8 transitions, EXIF/XMP viewer, pixel inspector, wallpaper, printing, file associations, copy/cut, delete (recycle bin / permanent), custom hotkeys and context menu.
- **Custom wgpu 30 renderer** (`siv-render`): SDR/HDR planes, tiled drawing, GPU compute jobs (RAW demosaic, PSD layer blend, ISO/Ultra HDR gain-map compose), 8 WGSL transitions, transition snapshots, HDR tiles, adaptive upload budgets.
- **Background music** (MP3/FLAC/OGG/WAV/AAC/M4A/APE, CUE sheets, m3u): five-key transport bar, car-audio previous-track rule, music HUD with auto-hide, device selection.
- **Directory browser** (ported from VeloFiles, MIT): address bar / breadcrumbs / history, places & drives, file-type icons, worker thumbnails, Windows shell context menu, file-system watch auto-refresh, detached window.
- **VeloFiles-style appearance settings**: theme (system / light / dark / dark gray), accent color (system, 6 presets, custom hex), color styles (vibrant / ambient / soft / monochrome), window material (solid / Mica / Mica Alt / Acrylic), installed font picker and font-size presets.
- **More**: drag files/folders from Explorer onto the window, new gradient app icon, quick functions in the right-click menu (goto, settings, zoom, fit/original, fullscreen — image actions are disabled while no image is loaded), in-app updates (signed manifest, verified download, install & restart), crash reports, background settings saver.
- **Settings layout**: every listed setting fills one row with a fixed-width right-aligned control column; help notes sit on their own line below.
- **Installer**: Start Menu and desktop shortcuts are named 图片查看器 (Simplified Chinese), 圖片查看器 (Traditional Chinese, Taiwan), 圖片檢視器 (Traditional Chinese, Hong Kong/Macau) or Image Viewer (other system languages).

## Notes
- Windows 10 (1809+) / 11 x64 with a DX12 GPU. No native HDR swap-chain output (HDR files are tone-mapped to SDR); Windows 7 is not supported.
- Installer is per-user; the portable zip writes `siv_settings.yaml` next to the executable.
- License: GPL-3.0-only. Based on SimpleImageViewer by z16166 (GPL-3.0-only); file-browser and appearance features adapted from VeloFiles by shixiaozhong (MIT).
