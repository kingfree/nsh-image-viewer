# siv-extras — contract (API, threading, verification)

`crates/siv-extras` holds headless platform & integration services for the NSH viewer.
No NSH / egui / wgpu code lives here. Ported from upstream's egui-free parts (GPL-3.0-only,
`// adapted from upstream src/...` notes on every ported function).

## Threading contract

| Work | Call from | Blocking? |
|---|---|---|
| `metadata::read_exif_rows`, `read_xmp`, `read_xmp_rows` | worker (`blocking`/std thread) | yes: file I/O, EXIF/XMP parse |
| `pixel::PixelSource::sample`, formatting helpers, `validate_region`, `screen_to_image`, `image_to_screen` | engine/UI thread | no (in-memory) |
| `pixel::PixelSource::extract_region` | worker for large/tiled sources | in-memory copy; cheap for static RGBA |
| `ops::*` (delete / copy / move) | worker | yes: FS, recycle bin, cross-volume copy |
| `ops::validate_target_dir` | engine/UI thread | no |
| `wallpaper::plan`, `plan_with_target`, `WallpaperMode::parse`, `describe` | engine/UI thread | no, pure |
| `wallpaper::apply`, `execute_plan`, `probe_monitors`, `current_wallpaper` | worker | yes: COM, registry, `SystemParametersInfo` |
| `print::plan`, `build_job`, `PrintHandle::try_result`, `is_busy` | engine/UI thread | no |
| `print::print_image` / `print_visible_region` / `print_tiled` | engine/UI thread (spawns worker) | no |
| `print::PrintHandle::wait` | worker (or tests) | yes |
| `assoc::plan`, `normalize_extensions`, `status`, `supported_types` | any thread | `status`/`supported_types` do read-only HKCU reads (fast) |
| `assoc::register`, `unregister` | worker | yes: HKCU writes/deletes |

All service types are `Send` (outcomes, plans, handles, rows). `PixelSource` is `Send + Sync`.
Nothing here spawns a thread except `print` (inside `siv_core::print::spawn_print_job`).

## 1. `siv_extras::metadata`

```rust
pub enum TagGroup { File, Exif, Gps, Interop, Xmp }          // .label() -> "File" | "EXIF" | ...
pub struct TagRow { pub group: TagGroup, pub key: String, pub label: String, pub value: String }
pub enum MetadataError { Io(std::io::Error), NoExifData, NoXmpData, Parse(String) }  // Display + Error
pub struct XmpMetadata { pub rows: Vec<TagRow>, pub xml: String }

pub fn read_exif_rows(path: &Path) -> Result<Vec<TagRow>, MetadataError>;
pub fn read_xmp(path: &Path) -> Result<XmpMetadata, MetadataError>;
pub fn read_xmp_rows(path: &Path) -> Result<Vec<TagRow>, MetadataError>;
pub fn xmp_label(key: &str) -> String;
```

* EXIF: `kamadak-exif` `read_from_container` (JPEG APP1, PNG `eXIf`, TIFF, HEIF, WebP, …), rows sorted by a
  priority table: `File.Dimensions` (header probe via `image`), then friendly EXIF labels (Artist, Copyright,
  Software, Date taken / digitized / file date, camera make/model, lens make/model/serial, exposure time,
  aperture, ISO, exposure program/mode/bias, metering, flash, white balance, focal length, 35 mm equivalent,
  image width/height, orientation, color space, resolution, EXIF version), then composed GPS rows
  (`GPS latitude` / `GPS longitude` as `31.230278° N`, `GPS altitude` as `123.4 m`), then remaining GPS and
  unknown tags in parser order. ASCII values are unquoted; Orientation is `"<n> — <prose>"` (upstream).
  Thumbnail-strip tags (`In::THUMBNAIL`) are skipped. Empty EXIF → `Err(NoExifData)`.
* XMP: `xmpkit::XmpFile` (same crate/features as upstream) → `meta.serialize()`; if xmpkit cannot open the
  container, a raw `<x:xmpmeta>` / `<rdf:RDF>` packet is scanned from the file bytes (32 MB cap). The XML is
  walked with `quick-xml` 0.42 like upstream `extract_xmp`; repeated `rdf:li` values collapse into one row
  joined by `" | "`. Keys are the cleaned dotted paths (`dc:creator`, `xmp:CreatorTool`, `tiff:Make`, …),
  labels are friendly (`Creator`, `Creator tool`, `Camera make`, …), unknown properties keep their
  qualified leaf name (`photoshop:City`). `xml` is returned for the dialog's "Copy XML".
* `read_xmp` also works for files without EXIF; missing file → `Io`.

## 2. `siv_extras::pixel`

```rust
pub struct Pixel { pub r: u8, pub g: u8, pub b: u8, pub a: u8 }   // hex(), hex_rgb(), bytes_hex(), decimal(), normalized()
pub enum PixelError { TooLarge { width, height }, BadBufferLength { expected, actual } }
pub struct RegionGrid { pub x0, pub y0, pub width, pub height: u32, pub pixels: Vec<[u8; 4]> } // get(), rows(), to_hex_lines()
pub trait PixelSource: Send + Sync {
    fn dimensions(&self) -> (u32, u32);
    fn sample(&self, x: u32, y: u32) -> Option<Pixel>;
    fn extract_region(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> RegionGrid; // half-open [x0,x1)×[y0,y1)
}
pub type SharedPixelSource = Arc<dyn PixelSource>;
pub struct RgbaImageSource { /* Arc<Vec<u8>> RGBA8 */ }  // new(), from_vec(), width(), height(), pixels(), shared_pixels(), into_shared()
pub struct RegionRect { pub x0, pub y0, pub x1, pub y1: u32 }  // half-open; width(), height()
pub enum RegionError { Empty, TooLarge { w, h } }
pub fn validate_region(x0, y0, x1, y1, max_dim: u32) -> Result<RegionRect, RegionError>; // inclusive drag corners → half-open

pub fn screen_to_image(screen_pos: Pos2, display_rect: Rect, rotation_steps: i32, img_w: u32, img_h: u32) -> Option<(u32, u32)>;
pub fn image_to_screen(img_pos: (u32, u32), display_rect: Rect, rotation_steps: i32, img_w: u32, img_h: u32) -> Pos2;

pub struct PixelReadout { pub x: u32, pub y: u32, pub pixel: Option<Pixel> } // hover_text(), detail_text()
pub fn format_hover_text(x, y, pixel: Option<Pixel>) -> String;    // upstream OSD: "X: {x:<5} Y: {y:<5}\nRGBA: RR GG BB AA" ("…" if None)
pub fn format_hover_detail(x, y, pixel: Option<Pixel>) -> String;  // "X: 12, Y: 34 — #RRGGBBAA (r, g, b, a) — normalized (…)"
pub fn format_region_summary(grid: &RegionGrid) -> String;         // "Region W×H at (x0, y0) — N pixels" / "Region: empty"
pub fn format_region_text(grid: &RegionGrid) -> String;            // summary + one hex row per line
```

* Geometry types are `siv_core::geom::{Pos2, Rect}`. `RgbaImageSource` implements `Arc` forwarding so
  `Arc<dyn PixelSource>` is itself a `PixelSource`.
* `extract_region` uses exclusive `x1`/`y1`; out-of-bounds pixels stay zero-filled; empty/inverted rect →
  empty grid. `RegionGrid::x0/y0` record the requested origin.
* **Adaptation note (siv-core gap):** `siv_core::pixel_inspector::PixelDataSource` is `pub(crate)` and
  `sample_hover_pixel` / `extract_region` take it, so those two cannot be called from another crate.
  `screen_to_image_coord` / `image_to_screen_coord` are delegated to siv-core; sampling, region extraction and
  `validate_region` carry the same upstream logic locally. If core later exports `PixelDataSource` (or a
  constructor + public `validate_pixel_region`), `RgbaImageSource` can delegate again without API change.

## 3. `siv_extras::ops`

```rust
pub enum FileOpKind { Delete, Copy, Move }
pub enum DeleteMode { RecycleBin, Permanent }
pub enum FileOpError { CreateDirFailed(String), InvalidSource, SourceNotFound, TargetFileExists,
    CopyFailed(String), MoveFailed(String), RemoveSourceFailed(String), TrashFailed(String),
    DeleteFailed(String), SamePath }
pub enum FileOpOutcome {
    Deleted   { path: PathBuf, permanent: bool },
    Copied    { src: PathBuf, dest: PathBuf, overwritten: bool },
    Moved     { src: PathBuf, dest: PathBuf, overwritten: bool, cross_volume: bool },
    Unchanged { src: PathBuf, dest: PathBuf, operation: FileOpKind },   // source == destination file
    Failed    { operation: FileOpKind, path: PathBuf, error: FileOpError },
}  // is_ok(), error(), kind(), dest()  — all sync, blocking

pub fn delete_to_trash(path: &Path) -> FileOpOutcome;   // trash::delete
pub fn delete_permanent(path: &Path) -> FileOpOutcome;  // std::fs::remove_file
pub fn delete_with(path: &Path, mode: DeleteMode) -> FileOpOutcome;
pub fn copy_file_to_dir(src: &Path, target_dir: &Path, overwrite: bool) -> FileOpOutcome;
pub fn move_file_to_dir(src: &Path, target_dir: &Path, overwrite: bool) -> FileOpOutcome;
pub enum TargetDirError { EmptyPath, NotADirectory }
pub fn validate_target_dir(input: &str) -> Result<PathBuf, TargetDirError>;  // upstream try_confirm rules
```

* Missing source → `Failed { SourceNotFound }` (copy/move check before creating `target_dir`; deletes check
  before calling trash).
* Same-path (canonical path equality, also via `..`): `Unchanged`, never truncates the file, regardless of
  `overwrite` — upstream's code would have hit `TargetFileExists` or let `fs::copy` touch itself.
* Copy: `create_dir_all(target_dir)`, refuse existing destination unless `overwrite`; a directory occupying
  the destination name is always `TargetFileExists`.
* Move: remove existing destination when overwriting → `fs::rename`; if rename fails, copy + remove source
  (`cross_volume = true`). Copy failure cleans up the partial destination. `RemoveSourceFailed` leaves both
  copies (caller decides rollback/notice).
* Upstream's `DELETE_FLUSH_DELAY` / `CUT_FLUSH_DELAY` sleeps belong to the caller (it must drop mmap/texture
  handles first); this service does not sleep.
* Error messages are English descriptions; localized text (`file_copy_cut.err_*` keys) stays in the app.

## 4. `siv_extras::wallpaper`

```rust
pub enum WallpaperMode { Fill, Fit, Stretch, Tile, Center, Span, PerMonitor } // ALL, parse(), as_str(), crate_mode(), windows_position()
pub enum WallpaperCrateMode { Crop, Fit, Stretch, Tile, Center, Span }        // to_wallpaper_crate(), as_str()
pub enum WindowsPosition { Center, Fill, Fit, Span, Stretch, Tile }           // from_mode(), as_str()
pub struct MonitorInfo { pub id, pub label, pub description: String, pub width: u32, pub height: u32 }
impl MonitorInfo { pub fn supports_per_monitor(&self) -> bool }               // == is_desktop_wallpaper_id(&self.id)
pub fn is_desktop_wallpaper_id(id: &str) -> bool;                             // \\?\DISPLAY#… device path vs \\.\DISPLAYn / pseudo ids
pub enum WallpaperTarget { AllMonitors, Monitor(String) }
pub enum WallpaperCall { Global { mode: WallpaperCrateMode }, PerMonitor { position: WindowsPosition, monitor_ids: Vec<String> } }
pub struct WallpaperPlan { pub requested_mode, pub call, pub degraded: bool, pub upscaled: bool, pub image_size: (u32,u32) } // describe(&Path) -> Vec<String>
pub enum WallpaperError { NotFound(PathBuf), GlobalFailed(String), PerMonitorFailed { per_monitor: String, global: Option<String> } }

pub fn plan(mode: WallpaperMode, monitors: &[MonitorInfo], image_size: (u32, u32)) -> WallpaperPlan;  // PURE
pub fn plan_with_target(mode, target: &WallpaperTarget, monitors, image_size) -> WallpaperPlan;       // PURE
pub fn probe_monitors() -> Vec<MonitorInfo>;          // IDesktopWallpaper, EnumDisplayMonitors fallback; empty on non-Windows
pub fn current_wallpaper() -> Option<String>;         // wallpaper::get() (read-only; needs no COM)
pub fn apply(path: &Path, mode: WallpaperMode) -> Result<WallpaperPlan, WallpaperError>; // probes + plan + executes (blocking)
pub fn execute_plan(path: &Path, plan: &WallpaperPlan) -> Result<(), WallpaperError>;
```

### Monitor probe (Windows; fixed in round 2)

* COM is initialised on the **calling thread** by a local `ComInit` guard: `CoInitializeEx(None,
  COINIT_APARTMENTTHREADED)` first; `RPC_E_CHANGED_MODE` is accepted (thread already has an apartment, e.g. an
  MTA NSH worker or an initialised UI thread); MTA is retried if STA cannot be initialised. `CoUninitialize`
  runs only when this guard actually initialised the apartment, and the guard stays alive for the whole COM
  session (the first version dropped it before `CoCreateInstance`).
* `IDesktopWallpaper` is queried through `CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)`,
  `GetMonitorDevicePathCount`, `GetMonitorDevicePathAt` (COM string freed with `CoTaskMemFree`) and
  `GetMonitorRECT`. **Windows 11 lists pseudo entries next to real monitors** on this machine:
  `legacy_monitor_001` and an empty-id entry, both with a failing `GetMonitorRECT` (E_FAIL). The old
  all-or-nothing probe treated the first failure as a total probe failure → 0 monitors. Entries are now
  filtered one by one (`idw_entry_to_monitor`): usable device-path id, rect present, positive width/height;
  empty / pseudo / zero-size entries are skipped, real monitors kept.
* If no real `IDesktopWallpaper` monitor is available (COM failure or zero usable entries), the probe falls
  back to `EnumDisplayMonitors` + `GetMonitorInfoW` + `EnumDisplayDevicesW`: `id` = GDI device name
  (`\\.\DISPLAYn`), rect = `rcMonitor`, description = GDI device string, primary monitor label gets a
  ` (Primary)` suffix. These ids have `supports_per_monitor() == false` (`is_desktop_wallpaper_id` rejects
  `\\.\…` names and `legacy_monitor_001`; it accepts `\\?\DISPLAY#…` device paths and fixture-style ids such
  as `DISPLAY1`).
* `label` format: `Monitor <n> (<w>×<h>) — <description>` (n is 1-based among returned real monitors).
  Description falls back to the device-path tail without the `{interface-guid}`.
* The probe gives the same result on a plain test thread, a `std::thread::spawn` worker and a pre-initialised
  MTA worker (tests assert equality). On this Windows 11 machine (`SM_CMONITORS = 1`): one
  `IDesktopWallpaper` monitor — id
  `\\?\DISPLAY#XMD00EA#5&174d2491&0&UID284#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}`, rect 0,0–3840,2160
  (3840×2160), description `Generic PnP Monitor`, `supports_per_monitor() == true`.
* `current_wallpaper()` (`wallpaper::get()`, registry + `SystemParametersInfo`) was verified after the fix:
  it returned the active Bing wallpaper path; it never needed COM.

### Plan rules

* `Fill/Fit/Stretch/Tile/Center` → global `wallpaper` call (`Fill` maps to `wallpaper::Mode::Crop` =
  `DWPOS_FILL`, same as upstream `str_to_mode`; `parse` also accepts upstream `"Crop"`).
* `Span` → global `Span` only when 2+ monitors; with 0–1 monitors it degrades to global `Fill`
  (`degraded = true`).
* `PerMonitor` → `IDesktopWallpaper::SetPosition(Fill)` + `SetWallpaper` for every monitor whose id is a
  usable device path. With no usable monitor (empty list or GDI-only `EnumDisplayMonitors` fallback) it
  degrades to global `Fill`. If only some monitors are usable, only the usable ids are planned and
  `degraded = true`.
* A `Monitor(id)` target with a usable device path → `PerMonitor` call with that position (`Span` on one
  monitor → position `Fill`, `degraded = true`). A `Monitor(id)` target with a GDI fallback id
  (`\\.\DISPLAYn`) cannot be passed to `SetWallpaper`: it degrades to the all-monitors global call with the
  requested layout (`Span` → `Fill` when fewer than 2 monitors) and `degraded = true`.
* `upscaled` = image smaller than a target monitor in either dimension (unknown 0×0 size never upscales).
* `WallpaperPlan::describe(path)` lists the planned system calls and, when `degraded`, appends one final
  `degraded: …` line explaining the fallback (`span needs two or more monitors…`, `no IDesktopWallpaper
  monitor device paths (EnumDisplayMonitors fallback only)…`, `monitor device path unavailable…`, or
  `span is not available on a single monitor…`). The app's `submit_wallpaper` joins `describe` into its
  status note, so the fallback is visible to the user.

### Execution

Global = `wallpaper::set_mode` then `set_from_path`. Per-monitor = local `ComInit` (STA preferred) + COM
`IDesktopWallpaper`: ids are filtered again (empty ids, entries whose rect fails, GDI ids dropped); if none
remain the call fails so `execute_plan`'s global fallback runs (`Fill`), like upstream; only if both fail →
`PerMonitorFailed`. `apply` checks the path exists before any OS call.

### App compatibility (`app/src/dialogs/wallpaper.rs`, read-only check)

The app imports `MonitorInfo`, `WallpaperMode`, `WallpaperTarget`, `current_wallpaper`, `execute_plan`,
`plan_with_target`, `probe_monitors`; it reads `MonitorInfo::{id,label,description,width,height}` (fields
are copied into `MonitorView`), builds `MonitorInfo` only in a test fixture (`id: "DISPLAY1"` →
treated as usable), and calls `plan_with_target(mode, &target, &monitors, image_size)`, `plan.describe(&path)`
and `execute_plan(&path, &plan)`. `resolve_choice` relies on `WallpaperMode::parse` / `WallpaperTarget`.
No struct field was added or removed; additions are `is_desktop_wallpaper_id`,
`MonitorInfo::supports_per_monitor` and the `degraded:` line in `describe` for degraded plans.
## 5. `siv_extras::print`

```rust
pub use siv_core::print::{PrintJob, PrintMode as CorePrintMode};
pub enum PrintMode { Full, VisibleRegion }            // to_core() -> CorePrintMode::FullImage / VisibleArea
pub enum PrintPlan { SystemPrintOriginal, TempJpegSystemPrint, TempPdfOpen }
pub struct PrintHandle { /* busy Arc<AtomicBool>, rx, cached result */ }  // is_busy(), try_result() non-blocking, wait() blocking (result cached)

pub fn plan(mode: PrintMode, ext: &str, is_opaque: bool, is_tiled: bool) -> PrintPlan;  // PURE, mirrors siv_core::print fast paths
pub fn spawn_job(job: PrintJob) -> PrintHandle;
pub fn print_image(path: impl AsRef<Path>, mode: PrintMode) -> PrintHandle;   // spawns worker
pub fn print_visible_region(path: impl AsRef<Path>, crop_rect_pixels: [u32; 4]) -> PrintHandle;
pub fn print_tiled(path, tile_pixel_buffer: Arc<Vec<u8>>, full_width, full_height, mode, crop_rect_pixels: Option<[u32;4]>) -> PrintHandle;
pub fn build_job(path: PathBuf, mode: PrintMode) -> PrintJob;                 // no thread
```

The actual work is upstream's `siv_core::print::spawn_print_job`: Windows `ShellExecuteW("print")` native
wizard fast path for full non-tiled JPEG and opaque PNG/BMP/TIFF/GIF; otherwise flatten alpha to white /
crop / downsample tiled buffer → temporary JPEG q95 → system print wizard. Non-Windows builds a 300 DPI PDF
(`printpdf`) and opens it (`open -a Preview` / `xdg-open`). Caller computes the visible crop rect
(`[x, y, w, h]` original pixels) like upstream `print_image`; tile downsampling happens on the worker.
`PrintHandle` results: `Ok(())` on success, `Err(message)` on failure (upstream `Option<String>` mapped).
`try_result` caches the first result so repeated polls stay stable.

## 6. `siv_extras::assoc` (Windows only, `#[cfg(target_os = "windows")]`)

```rust
pub const APP_ID: &str = "SimpleImageViewer.Viewer";
pub const FRIENDLY_NAME: &str = "Simple Image Viewer";
pub const APP_DESCRIPTION: &str = "A high-performance image viewer.";
pub const LEGACY_EXE_NAME: &str = "SimpleImageViewer.exe";
pub const TEST_SCRATCH_ROOT: &str = r"Software\nsh-image-viewer-test";

pub struct AssocLayout { pub prog_id, pub capabilities, pub capabilities_root, pub registered_applications,
                         pub classes_prefix, pub legacy_application: String }   // production(), scratch(root)
pub struct RegistryWrite { pub key: String, pub name: String, pub data: String }
pub struct RegistryValueDelete { pub key: String, pub name: String }
pub struct AssocPlan { pub extensions: Vec<String>, pub writes: Vec<RegistryWrite>,
                       pub key_deletes: Vec<String>, pub value_deletes: Vec<RegistryValueDelete> } // writes_for(), value()
pub enum AssocError { CurrentExe(String), Registry { key: String, message: String } }

pub fn normalize_extensions(exts: &[String]) -> Vec<String>;          // trim, strip dots, lower, dedupe, ".ext"
pub fn plan_for(exe: &Path, exts: &[String]) -> AssocPlan;            // PURE, production layout
pub fn plan(exts: &[String]) -> AssocPlan;                            // PURE, current_exe()
pub fn register(exts: &[String]) -> Result<(), AssocError>;           // HKCU writes (blocking)
pub fn unregister(exts: &[String]) -> Result<(), AssocError>;         // only our keys/values

pub struct ExtensionStatus { pub ext: String, pub supported_type, pub file_association,
                             pub open_with_progid, pub legacy_supported_type: bool }  // is_registered()
pub struct AssocStatus { pub prog_id_registered, pub capabilities_registered, pub registered_application,
                         pub legacy_registered: bool, pub extensions: Vec<ExtensionStatus> }  // is_registered()
pub fn status(exts: &[String]) -> AssocStatus;                        // READ-ONLY query (production)
pub fn supported_types() -> Vec<String>;                              // READ-ONLY list
```

Register plan (all under HKCU, no admin, upstream paths + additions):

| # | Key | Values |
|---|---|---|
| 1 | `Software\Classes\SimpleImageViewer.Viewer` | `""` = friendly name; `DefaultIcon` `""` = `"<exe>",0`; `shell\open\command` `""` = `"<exe>" "%1"` |
| 2 | `Software\SimpleImageViewer\Capabilities` | `ApplicationName`, `ApplicationDescription`; `FileAssociations\.ext` = ProgID; **`SupportedTypes\.ext` = `""`** |
| 3 | `Software\RegisteredApplications` | `Simple Image Viewer` = `Software\SimpleImageViewer\Capabilities` |
| 4 | `Software\Classes\.ext\OpenWithProgids` | `SimpleImageViewer.Viewer` = `""` |
| 5 | `Software\Classes\Applications\SimpleImageViewer.exe` | `FriendlyAppName`; `shell\open\command`; **`SupportedTypes\.ext` = `""`** |

Unregister removes only `ProgID`, `Software\SimpleImageViewer`, legacy `Applications\SimpleImageViewer.exe`
trees, the `RegisteredApplications` value `Simple Image Viewer`, and our ProgID value under each extension's
`OpenWithProgids` (leaves other apps' values untouched, like upstream which iterates the format registry for
extensions — callers pass the extension list here). `status` returns one `ExtensionStatus` per requested
extension (`supported_type`, `file_association`, `open_with_progid`, `legacy_supported_type`).

Test isolation: tests never use production layout for writes. `AssocLayout::scratch(TEST_SCRATCH_ROOT)` maps
every key under `Software\nsh-image-viewer-test` (with capabilities at `…\App\Capabilities` so unregister does
not delete the scratch harness keys); a drop guard removes the whole scratch tree and a static mutex
serializes the two scratch tests.

## Verification status (Windows 11, VS 2022)

Commands: `cargo check -p siv-extras` and `cargo test -p siv-extras` (63 tests, all pass).
`siv-core` is built with default features (its `hdr` modules need the native bindings even though extras only
uses print/pixel/format helpers); the worktree has `vcpkg_installed` + `3rdparty/monkey-sdk` installed per
`AGENTS.md`.

| Service | Exercised by tests | Compile-only / not exercised |
|---|---|---|
| metadata | Real hand-built JPEG (EXIF APP1 + XMP APP1) and PNG (eXIf + iTXt XMP) files: friendly labels/order, GPS composites, PNG EXIF, missing file, no-EXIF, no-XMP, XMP row wrapper, raw-packet fallback, label mapping | HEIF/TIFF/WebP/PSD/GIF containers (xmpkit/exif paths), unusual EXIF types |
| pixel | Synthetic 4×3 RGBA buffer: constructor validation, sample in/out of bounds, `Arc<dyn PixelSource>`, half-open extraction, clipping/zero fill, empty/inverted, hex/dec/normalized/hover/region formatting, upstream `validate_region` cases, core screen mapping | Tiled/dynamic sources (caller implements `PixelSource`) |
| ops | Temp dirs: copy (new dir, exists, overwrite, missing, same-path incl. `..`), move (rename, overwrite, exists, missing, same-path, forced copy+delete fallback), permanent delete, missing deletes, `validate_target_dir`, display strings | `delete_to_trash` success path (not run: would write to the real Recycle Bin) |
| wallpaper | Pure plans for all modes, Crop→Fill parsing, Span with 0/1/2 monitors, PerMonitor all/none, single-monitor targets + Span degradation, upscaled flag, `describe` (incl. `degraded:` line), missing-file `apply`/`execute_plan` early return without OS call; **live `probe_monitors()` on a plain thread, a spawned worker and a pre-initialised MTA worker** (same result; 1 IDesktopWallpaper monitor 3840×2160 on this machine); `IDesktopWallpaper` pseudo-entry filtering (`legacy_monitor_001`, empty id, failed rect, zero-size rect); GDI-fallback monitor ids degrade PerMonitor / single-monitor targets to global calls and report it in `describe`; read-only `current_wallpaper()`; per-monitor plan dry-run with the probed device path | Real wallpaper writes: `wallpaper::set_mode` / `set_from_path` and `IDesktopWallpaper::SetPosition` / `SetWallpaper` (+ global fallback) were not invoked — tests never change the user's wallpaper. `EnumDisplayMonitors` fallback path is unit-tested via `idw_entry_to_monitor` / GDI-shaped `MonitorInfo` plans, not forced live (the live probe used IDesktopWallpaper on this machine) |
| print | `plan` decision table (JPEG/opaque PNG/BMP/TIFF/GIF fast path, alpha, visible region, tiled, EXR, webp, unknown ext), job builders, missing `.png` job through the real worker (`wait`, cached `try_result`, busy flag clears, no dialog) | Real print wizard / PDF export with a readable image (would open a system print dialog) |
| assoc | Pure plan for production layout (all 5 upstream sections, SupportedTypes, delete targets, normalization, current exe); scratch-key roundtrip (register → status → idempotent register → partial status → unregister → unregister), other-app value preservation, production `status`/`supported_types` read-only | Writes to real production HKCU association keys (`register`/`unregister` with production layout were not run) |

## Gaps / decisions for the lead

1. **siv-core pixel API is private**: `PixelDataSource`, `sample_hover_pixel`, `extract_region`,
   `validate_pixel_region` are `pub(crate)` in `crates/siv-core/src/pixel_inspector.rs`. Extras duplicates the
   static-buffer sampling/extraction/validation logic and only delegates screen↔image mapping. Making
   `PixelDataSource` public (or adding a `Static` constructor wrapper) would let extras drop the duplicate.
2. **siv-core default features**: `siv-core` does not compile with `default-features = false` (hdr modules
   reference `libavif_sys` etc. unconditionally), so `siv-extras` depends on it with default features; the
   extras build therefore pulls the native decode stack. If that is undesirable, core should gate the hdr
   natives properly, or extras can drop the `siv-core` dependency for pixel/print duplication.
3. **Wallpaper mode naming**: the mission lists `Fill` while upstream's dialog uses `"Crop"`; extras exposes
   `WallpaperMode::Fill` with `parse("Crop") == Some(Fill)`, `crate_mode() == Crop`, `WindowsPosition::Fill`.
   `PerMonitor` is a mode (applies to every monitor via `IDesktopWallpaper`); `WallpaperTarget` is also
   available through `plan_with_target` for the upstream per-monitor radio list.
4. **`Cargo.lock`** gained new entries (xmpkit 0.1.6 + quick-xml 0.40.1, quick-xml 0.42.0, trash 5.4.2,
   wallpaper 3.2.0 + old dirs 1.0.5/winreg 0.9, winreg 0.56.0, plus `siv-extras`); no existing entry was
   removed or downgraded.
5. English error text and `TagRow` labels are not localized here; the app maps keys/messages to `locales/*.yaml`.
6. **Wallpaper probe round 2 (fixed)**: the app saw 0 monitors because upstream's `probe_windows_wallpaper_targets`
   closure aborted on the first error: Windows 11's `IDesktopWallpaper` lists `legacy_monitor_001` and an
   empty-id pseudo entry whose `GetMonitorRECT` fails (E_FAIL), after the real monitor. The probe now
   initialises COM on the calling thread (STA preferred, existing apartment accepted, guard kept alive for
   the session — noted because the first draft dropped it before `CoCreateInstance`), skips pseudo entries
   individually, frees COM monitor strings, and falls back to `EnumDisplayMonitors` when no usable
   `IDesktopWallpaper` monitor exists. Remaining caveat: on a machine where only the GDI fallback is
   available, `SetWallpaper` per-monitor is not possible with those ids, so every per-monitor/single-monitor
   target degrades to the all-monitors global `wallpaper` call and says so in `describe`; and real
   wallpaper application (global or `IDesktopWallpaper::SetWallpaper`) is still unverified by tests because
   it would change the user's desktop.