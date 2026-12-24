// SPDX-License-Identifier: GPL-3.0-only
//! Desktop wallpaper service: layout modes, a pure `plan` function and the
//! thin `wallpaper` / Windows `IDesktopWallpaper` executor.
//!
//! adapted from upstream src/ui/dialogs/wallpaper.rs (mode list, global set via
//! the `wallpaper` crate, Windows per-monitor `IDesktopWallpaper` path and
//! monitor probing). nsh-image-viewer: egui-free, with a pure `plan()` so mode
//! selection and degradation rules are unit-testable without touching the real
//! desktop wallpaper.

use std::fmt;
use std::path::{Path, PathBuf};

/// Wallpaper fitting / target modes offered by the UI.
///
/// `Fill` is upstream's "Crop" (`wallpaper::Mode::Crop`, Windows `DWPOS_FILL`);
/// `PerMonitor` applies the same layout to every monitor through
/// `IDesktopWallpaper` (one wallpaper per monitor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WallpaperMode {
    Fill,
    Fit,
    Stretch,
    Tile,
    Center,
    Span,
    PerMonitor,
}

impl WallpaperMode {
    /// All modes in dialog order.
    pub const ALL: [WallpaperMode; 7] = [
        WallpaperMode::Fill,
        WallpaperMode::Fit,
        WallpaperMode::Stretch,
        WallpaperMode::Tile,
        WallpaperMode::Center,
        WallpaperMode::Span,
        WallpaperMode::PerMonitor,
    ];

    /// Parse a mode name. Accepts the upstream strings (`Crop`, `Fit`,
    /// `Stretch`, `Tile`, `Center`, `Span`), this service's `Fill` /
    /// `PerMonitor`, case-insensitively.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "fill" | "crop" => Some(WallpaperMode::Fill),
            "fit" => Some(WallpaperMode::Fit),
            "stretch" => Some(WallpaperMode::Stretch),
            "tile" => Some(WallpaperMode::Tile),
            "center" => Some(WallpaperMode::Center),
            "span" => Some(WallpaperMode::Span),
            "permonitor" | "per-monitor" | "per_monitor" => Some(WallpaperMode::PerMonitor),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            WallpaperMode::Fill => "Fill",
            WallpaperMode::Fit => "Fit",
            WallpaperMode::Stretch => "Stretch",
            WallpaperMode::Tile => "Tile",
            WallpaperMode::Center => "Center",
            WallpaperMode::Span => "Span",
            WallpaperMode::PerMonitor => "PerMonitor",
        }
    }

    /// Mode understood by the `wallpaper` crate for the global call
    /// (`PerMonitor` falls back to `Crop` = Fill).
    pub fn crate_mode(self) -> WallpaperCrateMode {
        match self {
            WallpaperMode::Fill | WallpaperMode::PerMonitor => WallpaperCrateMode::Crop,
            WallpaperMode::Fit => WallpaperCrateMode::Fit,
            WallpaperMode::Stretch => WallpaperCrateMode::Stretch,
            WallpaperMode::Tile => WallpaperCrateMode::Tile,
            WallpaperMode::Center => WallpaperCrateMode::Center,
            WallpaperMode::Span => WallpaperCrateMode::Span,
        }
    }

    /// Mode position for `IDesktopWallpaper::SetPosition`.
    pub fn windows_position(self) -> WindowsPosition {
        WindowsPosition::from_mode(self)
    }
}

/// `wallpaper::Mode` mirror (kept crate-independent so plans are testable and
/// comparable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WallpaperCrateMode {
    Crop,
    Fit,
    Stretch,
    Tile,
    Center,
    Span,
}

impl WallpaperCrateMode {
    pub fn to_wallpaper_crate(self) -> wallpaper::Mode {
        match self {
            WallpaperCrateMode::Crop => wallpaper::Mode::Crop,
            WallpaperCrateMode::Fit => wallpaper::Mode::Fit,
            WallpaperCrateMode::Stretch => wallpaper::Mode::Stretch,
            WallpaperCrateMode::Tile => wallpaper::Mode::Tile,
            WallpaperCrateMode::Center => wallpaper::Mode::Center,
            WallpaperCrateMode::Span => wallpaper::Mode::Span,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            WallpaperCrateMode::Crop => "Crop",
            WallpaperCrateMode::Fit => "Fit",
            WallpaperCrateMode::Stretch => "Stretch",
            WallpaperCrateMode::Tile => "Tile",
            WallpaperCrateMode::Center => "Center",
            WallpaperCrateMode::Span => "Span",
        }
    }
}

/// `DESKTOP_WALLPAPER_POSITION` mirror for the per-monitor Windows path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowsPosition {
    Center,
    Fill,
    Fit,
    Span,
    Stretch,
    Tile,
}

impl WindowsPosition {
    pub fn from_mode(mode: WallpaperMode) -> Self {
        match mode {
            WallpaperMode::Fill | WallpaperMode::PerMonitor => WindowsPosition::Fill,
            WallpaperMode::Fit => WindowsPosition::Fit,
            WallpaperMode::Stretch => WindowsPosition::Stretch,
            WallpaperMode::Tile => WindowsPosition::Tile,
            WallpaperMode::Center => WindowsPosition::Center,
            WallpaperMode::Span => WindowsPosition::Span,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            WindowsPosition::Center => "Center",
            WindowsPosition::Fill => "Fill",
            WindowsPosition::Fit => "Fit",
            WindowsPosition::Span => "Span",
            WindowsPosition::Stretch => "Stretch",
            WindowsPosition::Tile => "Tile",
        }
    }
}

/// One desktop monitor as reported by `IDesktopWallpaper`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo {
    /// `IDesktopWallpaper::GetMonitorDevicePathAt` device path (stable id).
    pub id: String,
    /// Human-readable label, e.g. `Monitor 1 (1920×1080) — Dell U2720Q`.
    pub label: String,
    /// Monitor description (GDI `DeviceString` or the device-path tail).
    pub description: String,
    pub width: u32,
    pub height: u32,
}

impl MonitorInfo {
    /// `true` when `id` is an `IDesktopWallpaper` monitor device path (usable with
    /// `IDesktopWallpaper::SetWallpaper`). `false` for ids from the
    /// `EnumDisplayMonitors` fallback (GDI names like `\\.\DISPLAY1`), which can
    /// only be targeted through the global `wallpaper` call.
    pub fn supports_per_monitor(&self) -> bool {
        is_desktop_wallpaper_id(&self.id)
    }
}

/// Is `id` an `IDesktopWallpaper` monitor device path (e.g.
/// `\\?\DISPLAY#XMD00EA#5&...#{...}`), as opposed to a GDI device name
/// (`\\.\DISPLAY1`) produced by the `EnumDisplayMonitors` fallback or the
/// pseudo entries Windows 11 lists alongside real monitors?
pub fn is_desktop_wallpaper_id(id: &str) -> bool {
    let id = id.trim_matches('\0').trim();
    !id.is_empty()
        && !id.starts_with(r"\\.\")
        && !id.eq_ignore_ascii_case("legacy_monitor_001")
}

/// Which monitors a wallpaper request targets (upstream dialog radio list).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WallpaperTarget {
    AllMonitors,
    Monitor(String),
}

/// The concrete system call(s) a plan resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WallpaperCall {
    /// `wallpaper::set_mode(mode)` + `wallpaper::set_from_path(path)` applied
    /// to the whole desktop.
    Global { mode: WallpaperCrateMode },
    /// `IDesktopWallpaper::SetPosition(position)` +
    /// `SetWallpaper(monitor_id, path)` for each listed monitor.
    PerMonitor {
        position: WindowsPosition,
        monitor_ids: Vec<String>,
    },
}

/// Pure result of planning a wallpaper change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WallpaperPlan {
    /// Mode the user asked for.
    pub requested_mode: WallpaperMode,
    /// Call that will be executed.
    pub call: WallpaperCall,
    /// `true` when the requested mode could not be honored as-is (e.g. `Span`
    /// with fewer than two monitors, or `PerMonitor` without a monitor list)
    /// and was degraded to Fill.
    pub degraded: bool,
    /// `true` when the image is smaller than at least one target monitor in
    /// either dimension (the desktop will scale it up).
    pub upscaled: bool,
    /// Image size used for planning (0×0 when unknown).
    pub image_size: (u32, u32),
}

impl WallpaperPlan {
    /// Human-readable list of system operations this plan will perform
    /// (useful for logs and for asserting plans in tests). Degraded plans
    /// append a final `degraded: …` line explaining the fallback.
    pub fn describe(&self, path: &Path) -> Vec<String> {
        let path = path.display();
        let mut ops = match &self.call {
            WallpaperCall::Global { mode } => vec![
                format!("wallpaper::set_mode({})", mode.as_str()),
                format!("wallpaper::set_from_path({path})"),
            ],
            WallpaperCall::PerMonitor {
                position,
                monitor_ids,
            } => {
                let mut ops = vec![format!(
                    "IDesktopWallpaper::SetPosition({})",
                    position.as_str()
                )];
                for id in monitor_ids {
                    ops.push(format!("IDesktopWallpaper::SetWallpaper({id}, {path})"));
                }
                ops
            }
        };
        if self.degraded {
            ops.push(format!("degraded: {}", self.degradation_note()));
        }
        ops
    }

    /// Why the plan was degraded (only meaningful when `degraded` is true).
    fn degradation_note(&self) -> String {
        match &self.call {
            WallpaperCall::Global { mode } => match (self.requested_mode, mode) {
                (WallpaperMode::Span, WallpaperCrateMode::Crop) => {
                    "span needs two or more monitors; using the all-monitors global Fill call"
                        .to_string()
                }
                (WallpaperMode::Span, _) => {
                    "monitor device path unavailable for a single-monitor span; using the all-monitors global Span call"
                        .to_string()
                }
                (WallpaperMode::PerMonitor, _) => {
                    "no IDesktopWallpaper monitor device paths (EnumDisplayMonitors fallback only); using the all-monitors global Fill call"
                        .to_string()
                }
                (_, _) => format!(
                    "monitor device path unavailable (EnumDisplayMonitors fallback only); using the all-monitors global {} call",
                    mode.as_str()
                ),
            },
            WallpaperCall::PerMonitor { position, .. } => format!(
                "span is not available on a single monitor; using the {} position",
                position.as_str()
            ),
        }
    }
}

/// Plan a wallpaper change for `mode` across all monitors.
///
/// Pure: performs no system calls. Rules:
///
/// * `Fill` / `Fit` / `Stretch` / `Tile` / `Center` → global `wallpaper` call.
/// * `Span` → global `Span` with 2+ monitors; with 0–1 monitors it degrades to
///   `Fill` (`degraded = true`) because spanning one monitor is meaningless.
/// * `PerMonitor` → `IDesktopWallpaper` `Fill` position on every monitor whose
///   id is a desktop-wallpaper device path; with no usable monitor list
///   (probe unavailable or GDI-only `EnumDisplayMonitors` fallback) it degrades
///   to a global `Fill` call.
pub fn plan(mode: WallpaperMode, monitors: &[MonitorInfo], image_size: (u32, u32)) -> WallpaperPlan {
    plan_with_target(mode, &WallpaperTarget::AllMonitors, monitors, image_size)
}

/// Plan a wallpaper change for a specific monitor target (upstream
/// `WallpaperTarget`). A monitor whose id is an `IDesktopWallpaper` device path
/// uses the per-monitor Windows call (`Span` on one monitor degrades to the
/// `Fill` position). A monitor id from the `EnumDisplayMonitors` fallback
/// (`\\.\DISPLAYn`) cannot be passed to `SetWallpaper`, so the plan degrades to
/// the all-monitors global call and flags `degraded` (reported by `describe`).
pub fn plan_with_target(
    mode: WallpaperMode,
    target: &WallpaperTarget,
    monitors: &[MonitorInfo],
    image_size: (u32, u32),
) -> WallpaperPlan {
    let known_size = image_size.0 > 0 && image_size.1 > 0;
    let upscaled_for = |selected: &[&MonitorInfo]| {
        known_size
            && selected
                .iter()
                .any(|m| image_size.0 < m.width || image_size.1 < m.height)
    };
    // Global mode for a fallback: Span needs 2+ monitors, otherwise keep `mode`.
    let global_mode = |mode: WallpaperMode, monitor_count: usize| -> (WallpaperCrateMode, bool) {
        if mode == WallpaperMode::Span && monitor_count <= 1 {
            (WallpaperCrateMode::Crop, true)
        } else {
            (mode.crate_mode(), false)
        }
    };

    match (mode, target) {
        (WallpaperMode::PerMonitor, _) => {
            let all: Vec<&MonitorInfo> = monitors.iter().collect();
            let usable: Vec<&MonitorInfo> = monitors
                .iter()
                .filter(|m| m.supports_per_monitor())
                .collect();
            if usable.is_empty() {
                WallpaperPlan {
                    requested_mode: mode,
                    call: WallpaperCall::Global {
                        mode: WallpaperCrateMode::Crop,
                    },
                    degraded: true,
                    upscaled: upscaled_for(&all),
                    image_size,
                }
            } else {
                WallpaperPlan {
                    requested_mode: mode,
                    call: WallpaperCall::PerMonitor {
                        position: WindowsPosition::Fill,
                        monitor_ids: usable.iter().map(|m| m.id.clone()).collect(),
                    },
                    degraded: usable.len() != monitors.len(),
                    upscaled: upscaled_for(&all),
                    image_size,
                }
            }
        }
        (mode, WallpaperTarget::Monitor(id)) => {
            if !is_desktop_wallpaper_id(id) {
                // GDI device name from the EnumDisplayMonitors fallback: there is
                // no IDesktopWallpaper monitor_id to pass to SetWallpaper.
                let all: Vec<&MonitorInfo> = monitors.iter().collect();
                let (call_mode, _span_degraded) = global_mode(mode, monitors.len());
                WallpaperPlan {
                    requested_mode: mode,
                    call: WallpaperCall::Global { mode: call_mode },
                    // Always degraded: the single-monitor target was not honored.
                    degraded: true,
                    upscaled: upscaled_for(&all),
                    image_size,
                }
            } else {
                let selected: Vec<&MonitorInfo> = monitors.iter().filter(|m| &m.id == id).collect();
                let degraded = mode == WallpaperMode::Span;
                WallpaperPlan {
                    requested_mode: mode,
                    call: WallpaperCall::PerMonitor {
                        // Span is meaningless on a single monitor → Fill position.
                        position: if degraded {
                            WindowsPosition::Fill
                        } else {
                            WindowsPosition::from_mode(mode)
                        },
                        monitor_ids: vec![id.clone()],
                    },
                    degraded,
                    upscaled: upscaled_for(&selected),
                    image_size,
                }
            }
        }
        (WallpaperMode::Span, WallpaperTarget::AllMonitors) => {
            let all: Vec<&MonitorInfo> = monitors.iter().collect();
            let (call_mode, degraded) = global_mode(WallpaperMode::Span, monitors.len());
            WallpaperPlan {
                requested_mode: mode,
                call: WallpaperCall::Global { mode: call_mode },
                degraded,
                upscaled: upscaled_for(&all),
                image_size,
            }
        }
        (mode, WallpaperTarget::AllMonitors) => {
            let all: Vec<&MonitorInfo> = monitors.iter().collect();
            WallpaperPlan {
                requested_mode: mode,
                call: WallpaperCall::Global {
                    mode: mode.crate_mode(),
                },
                degraded: false,
                upscaled: upscaled_for(&all),
                image_size,
            }
        }
    }
}
/// What can go wrong when actually changing the desktop wallpaper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WallpaperError {
    /// The image path does not exist (or cannot be resolved).
    NotFound(PathBuf),
    /// The global `wallpaper` crate call failed.
    GlobalFailed(String),
    /// Per-monitor apply failed and the global fallback failed too.
    PerMonitorFailed {
        per_monitor: String,
        global: Option<String>,
    },
}

impl fmt::Display for WallpaperError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WallpaperError::NotFound(p) => write!(f, "wallpaper image not found: {}", p.display()),
            WallpaperError::GlobalFailed(e) => write!(f, "failed to set wallpaper: {e}"),
            WallpaperError::PerMonitorFailed {
                per_monitor,
                global,
            } => match global {
                Some(g) => write!(f, "per-monitor wallpaper failed ({per_monitor}); fallback failed too: {g}"),
                None => write!(f, "per-monitor wallpaper failed ({per_monitor})"),
            },
        }
    }
}

impl std::error::Error for WallpaperError {}

/// Current desktop wallpaper path (display only; `None` if unavailable).
pub fn current_wallpaper() -> Option<String> {
    wallpaper::get().ok().filter(|s| !s.is_empty())
}

/// Probe the monitor list for the wallpaper dialog.
///
/// adapted from upstream `probe_windows_wallpaper_targets`
/// (src/ui/dialogs/wallpaper.rs). Windows: COM is initialised on the calling
/// thread (STA preferred, existing apartment accepted), then
/// `IDesktopWallpaper` is queried; pseudo entries Windows 11 lists alongside
/// real monitors (`legacy_monitor_001`, empty ids, entries whose
/// `GetMonitorRECT` fails) are skipped individually instead of failing the
/// whole probe. If no real `IDesktopWallpaper` monitor is available, the probe
/// falls back to `EnumDisplayMonitors` + `GetMonitorInfoW`; those entries carry
/// GDI device names (`\\.\DISPLAY1`) and `MonitorInfo::supports_per_monitor()`
/// is `false` for them, so plans degrade to the all-monitors global call.
/// Non-Windows targets return an empty list. Blocking (COM); call on a worker.
pub fn probe_monitors() -> Vec<MonitorInfo> {
    #[cfg(target_os = "windows")]
    {
        probe_windows_monitors()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// Thread-local COM initialisation for the wallpaper service.
///
/// nsh-image-viewer: `IDesktopWallpaper` is an apartment-aware COM object and
/// must be created on a thread that has called `CoInitializeEx`. Prefer STA
/// (`COINIT_APARTMENTTHREADED`, what Explorer and the shell use for the
/// wallpaper API); if the thread already has an apartment
/// (`RPC_E_CHANGED_MODE`, e.g. an MTA NSH worker or an already-initialised
/// UI thread) reuse it. Falls back to MTA if STA cannot be initialised.
#[cfg(target_os = "windows")]
struct ComInit {
    should_uninitialize: bool,
}

#[cfg(target_os = "windows")]
impl ComInit {
    fn new() -> Result<Self, String> {
        use windows::Win32::Foundation::S_FALSE;
        use windows::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx,
        };
        use windows::core::HRESULT;

        const RPC_E_CHANGED_MODE: HRESULT = HRESULT(0x8001_0106_u32 as i32);
        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if hr.is_ok() {
                return Ok(Self {
                    should_uninitialize: hr != S_FALSE,
                });
            }
            if hr == RPC_E_CHANGED_MODE {
                return Ok(Self {
                    should_uninitialize: false,
                });
            }
            let hr_mta = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr_mta.is_ok() {
                return Ok(Self {
                    should_uninitialize: hr_mta != S_FALSE,
                });
            }
            if hr_mta == RPC_E_CHANGED_MODE {
                return Ok(Self {
                    should_uninitialize: false,
                });
            }
            Err(format!(
                "CoInitializeEx failed (STA {hr:?}, MTA {hr_mta:?})"
            ))
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for ComInit {
    fn drop(&mut self) {
        if self.should_uninitialize {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

/// Pure filter/normalizer for one `IDesktopWallpaper` monitor entry.
///
/// Windows 11 lists pseudo entries in `IDesktopWallpaper` alongside real
/// monitors (a `legacy_monitor_001` placeholder and an empty-id entry on this
/// machine); `GetMonitorRECT` fails for both, and the upstream probe treated
/// that as a total failure (0 monitors). Entries without a usable id or
/// without a positive rect are skipped individually instead.
fn idw_entry_to_monitor(
    id: &str,
    rect: Option<(i32, i32, i32, i32)>,
    description: Option<String>,
    index: usize,
) -> Option<MonitorInfo> {
    let id = id.trim_matches('\0').trim();
    if !is_desktop_wallpaper_id(id) {
        return None;
    }
    let (left, top, right, bottom) = rect?;
    let width = (right - left).max(0) as u32;
    let height = (bottom - top).max(0) as u32;
    if width == 0 || height == 0 {
        return None;
    }
    let description = description
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| windows_monitor_desc_from_id(id));
    let label = format!("Monitor {} ({}×{}) — {}", index, width, height, description);
    Some(MonitorInfo {
        id: id.to_string(),
        label,
        description,
        width,
        height,
    })
}

/// `IDesktopWallpaper` probe: returns every real monitor (usable device path +
/// valid rect). Empty when COM / the shell object is unavailable.
#[cfg(target_os = "windows")]
fn probe_desktop_wallpaper_monitors() -> Vec<MonitorInfo> {
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
    use windows::core::HSTRING;

    // Keep the apartment guard alive for the whole COM session below; a
    // temporary `if let Err(..) = ComInit::new()` would call CoUninitialize
    // before CoCreateInstance and every call would fail.
    let _com = match ComInit::new() {
        Ok(com) => com,
        Err(e) => {
            log::warn!("[wallpaper] COM init failed: {e}");
            return Vec::new();
        }
    };

    unsafe {
        let desktop: IDesktopWallpaper = match CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL) {
            Ok(desktop) => desktop,
            Err(e) => {
                log::warn!("[wallpaper] CoCreateInstance(DesktopWallpaper) failed: {e}");
                return Vec::new();
            }
        };
        let count = match desktop.GetMonitorDevicePathCount() {
            Ok(count) => count,
            Err(e) => {
                log::warn!("[wallpaper] GetMonitorDevicePathCount failed: {e}");
                return Vec::new();
            }
        };

        let mut monitors = Vec::new();
        for i in 0..count {
            let id_ptr = match desktop.GetMonitorDevicePathAt(i) {
                Ok(id) => id,
                Err(e) => {
                    log::debug!("[wallpaper] GetMonitorDevicePathAt({i}) failed: {e}");
                    continue;
                }
            };
            let id_string = id_ptr.to_string().unwrap_or_default();
            // COM allocated the string; free it after copying.
            if !id_ptr.0.is_null() {
                CoTaskMemFree(Some(id_ptr.0 as *const core::ffi::c_void));
            }
            let rect = match desktop.GetMonitorRECT(&HSTRING::from(id_string.as_str())) {
                Ok(rect) => rect,
                Err(e) => {
                    log::debug!(
                        "[wallpaper] skipping IDesktopWallpaper entry {id_string:?}: GetMonitorRECT failed: {e}"
                    );
                    continue;
                }
            };
            let desc = windows_monitor_desc_from_rect(rect)
                .unwrap_or_else(|| windows_monitor_desc_from_id(&id_string));
            let index = monitors.len() + 1;
            if let Some(info) = idw_entry_to_monitor(
                &id_string,
                Some((rect.left, rect.top, rect.right, rect.bottom)),
                Some(desc),
                index,
            ) {
                monitors.push(info);
            }
        }
        monitors
    }
}

/// Fallback probe: `EnumDisplayMonitors` + `GetMonitorInfoW` (rect from
/// `rcMonitor`, device name `\\.\DISPLAYn`, description from
/// `EnumDisplayDevicesW`). Ids returned here are GDI device names, not
/// `IDesktopWallpaper` device paths; `is_desktop_wallpaper_id` is `false` for
/// them and plans using them degrade to the all-monitors global call.
///
/// adapted from upstream `probe_windows_wallpaper_targets` monitor
/// description code (src/ui/dialogs/wallpaper.rs) and the `MONITORINFOEXW`
/// pattern used upstream before calling `IDesktopWallpaper`.
#[cfg(target_os = "windows")]
fn probe_gdi_monitors() -> Vec<MonitorInfo> {
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR,
        MONITORINFOEXW,
    };
    use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
    use windows::core::{BOOL, PCWSTR};

    struct Collect {
        monitors: Vec<MonitorInfo>,
    }

    unsafe extern "system" fn enum_proc(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        unsafe {
            let out = &mut *(lparam.0 as *mut Collect);
            let mut info = MONITORINFOEXW {
                monitorInfo: windows::Win32::Graphics::Gdi::MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
                    ..Default::default()
                },
                ..Default::default()
            };
            if !GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _ as *mut _).as_bool() {
                return BOOL(1);
            }
            let raw_device = String::from_utf16_lossy(&info.szDevice);
            let device = raw_device.trim_matches(char::from(0)).trim().to_string();
            let r = info.monitorInfo.rcMonitor;
            let width = (r.right - r.left).max(0) as u32;
            let height = (r.bottom - r.top).max(0) as u32;
            if device.is_empty() || width == 0 || height == 0 {
                return BOOL(1);
            }
            let mut dd = DISPLAY_DEVICEW {
                cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            let mut description = String::new();
            if EnumDisplayDevicesW(PCWSTR(info.szDevice.as_ptr()), 0, &mut dd, 0).as_bool() {
                let raw = String::from_utf16_lossy(&dd.DeviceString);
                description = raw.trim_matches(char::from(0)).trim().to_string();
            }
            if description.is_empty() {
                description = device.clone();
            }
            let primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
            let index = out.monitors.len() + 1;
            let suffix = if primary { " (Primary)" } else { "" };
            let label = format!(
                "Monitor {} ({}×{}) — {}{}",
                index, width, height, description, suffix
            );
            out.monitors.push(MonitorInfo {
                id: device,
                label,
                description,
                width,
                height,
            });
        }
        BOOL(1)
    }

    let mut collect = Collect {
        monitors: Vec::new(),
    };
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_proc),
            LPARAM(&mut collect as *mut Collect as isize),
        );
    }
    collect.monitors
}

#[cfg(target_os = "windows")]
fn probe_windows_monitors() -> Vec<MonitorInfo> {
    let monitors = probe_desktop_wallpaper_monitors();
    if !monitors.is_empty() {
        return monitors;
    }
    log::debug!(
        "[wallpaper] IDesktopWallpaper probe returned no usable monitors; falling back to EnumDisplayMonitors"
    );
    probe_gdi_monitors()
}

/// Tail of a device path used as the monitor description when GDI gives none
/// (skips the `{interface-guid}` segment). e.g.
/// `\\?\DISPLAY#XMD00EA#5&174d2491&0&UID284#{...}` → `5&174d2491&0&UID284`.
fn windows_monitor_desc_from_id(id: &str) -> String {
    let trimmed = id.trim_matches(char::from(0));
    let last = trimmed
        .rsplit('#')
        .find(|seg| !seg.is_empty() && !seg.starts_with('{'))
        .unwrap_or(trimmed);
    if last.is_empty() {
        "Unknown".to_string()
    } else {
        last.to_string()
    }
}
#[cfg(target_os = "windows")]
fn windows_monitor_desc_from_rect(rect: windows::Win32::Foundation::RECT) -> Option<String> {
    use windows::Win32::Graphics::Gdi::{
        DISPLAY_DEVICEW, EnumDisplayDevicesW, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST,
        MONITORINFOEXW, MonitorFromRect,
    };
    use windows::core::PCWSTR;

    unsafe {
        let hmonitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
        if hmonitor.is_invalid() {
            return None;
        }
        let mut info = MONITORINFOEXW {
            monitorInfo: windows::Win32::Graphics::Gdi::MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        if !GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut _ as *mut _).as_bool() {
            return None;
        }

        let mut dd = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        let ok = EnumDisplayDevicesW(PCWSTR(info.szDevice.as_ptr()), 0, &mut dd, 0);
        if !ok.as_bool() {
            return None;
        }
        let raw = String::from_utf16_lossy(&dd.DeviceString);
        let name = raw.trim_matches(char::from(0)).trim().to_string();
        if name.is_empty() { None } else { Some(name) }
    }
}

/// Parse the image dimensions used for `upscaled` planning (0×0 if unknown).
fn probe_image_size(path: &Path) -> (u32, u32) {
    image::ImageReader::open(path)
        .ok()
        .and_then(|r| r.with_guessed_format().ok())
        .and_then(|r| r.into_dimensions().ok())
        .unwrap_or((0, 0))
}

/// Set `path` as the desktop wallpaper using `mode`.
///
/// Blocking (COM + registry + `SystemParametersInfo`): call from a worker
/// thread. Probes monitors and the image size, calls [`plan`], then executes
/// the plan. A failing per-monitor call falls back to the global `wallpaper`
/// crate call (Fill), exactly like upstream.
pub fn apply(path: &Path, mode: WallpaperMode) -> Result<WallpaperPlan, WallpaperError> {
    if !path.exists() {
        return Err(WallpaperError::NotFound(path.to_path_buf()));
    }
    let monitors = probe_monitors();
    let size = probe_image_size(path);
    let plan = plan(mode, &monitors, size);
    execute_plan(path, &plan)?;
    Ok(plan)
}

/// Execute a previously computed plan. Blocking; public so the caller can
/// apply a plan built from cached monitor info.
pub fn execute_plan(path: &Path, plan: &WallpaperPlan) -> Result<(), WallpaperError> {
    if !path.exists() {
        return Err(WallpaperError::NotFound(path.to_path_buf()));
    }
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let path_str = abs.to_string_lossy().into_owned();
    match &plan.call {
        WallpaperCall::Global { mode } => apply_global(mode.to_wallpaper_crate(), &path_str),
        WallpaperCall::PerMonitor {
            position,
            monitor_ids,
        } => match apply_per_monitor(&path_str, *position, monitor_ids) {
            Ok(()) => Ok(()),
            Err(per_monitor) => {
                // nsh-image-viewer: upstream falls back to a global set when the
                // per-monitor COM call fails.
                log::warn!(
                    "[wallpaper] per-monitor apply failed ({per_monitor}); falling back to global Fill"
                );
                match apply_global(wallpaper::Mode::Crop, &path_str) {
                    Ok(()) => Ok(()),
                    Err(global) => Err(WallpaperError::PerMonitorFailed {
                        per_monitor,
                        global: Some(global.to_string()),
                    }),
                }
            }
        },
    }
}

fn apply_global(mode: wallpaper::Mode, path_str: &str) -> Result<(), WallpaperError> {
    wallpaper::set_mode(mode).map_err(|e| WallpaperError::GlobalFailed(e.to_string()))?;
    wallpaper::set_from_path(path_str).map_err(|e| WallpaperError::GlobalFailed(e.to_string()))?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn apply_per_monitor(
    path_str: &str,
    position: WindowsPosition,
    monitor_ids: &[String],
) -> Result<(), String> {
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::{
        DESKTOP_WALLPAPER_POSITION, DWPOS_CENTER, DWPOS_FILL, DWPOS_FIT, DWPOS_SPAN,
        DWPOS_STRETCH, DWPOS_TILE, DesktopWallpaper, IDesktopWallpaper,
    };
    use windows::core::HSTRING;

    let _com = ComInit::new()?;

    unsafe {
        let desktop: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)
            .map_err(|e| format!("CoCreateInstance failed: {e}"))?;

        let pos: DESKTOP_WALLPAPER_POSITION = match position {
            WindowsPosition::Center => DWPOS_CENTER,
            WindowsPosition::Fill => DWPOS_FILL,
            WindowsPosition::Fit => DWPOS_FIT,
            WindowsPosition::Span => DWPOS_SPAN,
            WindowsPosition::Stretch => DWPOS_STRETCH,
            WindowsPosition::Tile => DWPOS_TILE,
        };
        desktop
            .SetPosition(pos)
            .map_err(|e| format!("SetPosition failed: {e}"))?;

        let path_h = HSTRING::from(path_str);
        // Only IDesktopWallpaper device paths can be passed to SetWallpaper; a
        // stale or GDI-fallback id is dropped here so execute_plan falls back to
        // the global wallpaper call instead of failing with E_INVALIDARG.
        let ids: Vec<String> = if monitor_ids.is_empty() {
            // Enumerate when the caller did not pass a cached monitor list.
            let count = desktop
                .GetMonitorDevicePathCount()
                .map_err(|e| format!("GetMonitorDevicePathCount failed: {e}"))?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                let id_ptr = desktop
                    .GetMonitorDevicePathAt(i)
                    .map_err(|e| format!("GetMonitorDevicePathAt failed: {e}"))?;
                let id = id_ptr.to_string().unwrap_or_default();
                if !id_ptr.0.is_null() {
                    CoTaskMemFree(Some(id_ptr.0 as *const core::ffi::c_void));
                }
                if id.trim().is_empty() {
                    continue;
                }
                // Skip pseudo entries (legacy_monitor_001 etc.) whose rect fails.
                if desktop
                    .GetMonitorRECT(&HSTRING::from(id.as_str()))
                    .is_err()
                {
                    continue;
                }
                out.push(id);
            }
            out
        } else {
            monitor_ids
                .iter()
                .filter(|id| is_desktop_wallpaper_id(id))
                .cloned()
                .collect()
        };

        if ids.is_empty() {
            return Err("no IDesktopWallpaper monitor device paths available".to_string());
        }
        for id in &ids {
            let id_h = HSTRING::from(id.as_str());
            desktop
                .SetWallpaper(&id_h, &path_h)
                .map_err(|e| format!("SetWallpaper({id}) failed: {e}"))?;
        }
        Ok(())
    }
}
#[cfg(not(target_os = "windows"))]
fn apply_per_monitor(
    _path_str: &str,
    _position: WindowsPosition,
    _monitor_ids: &[String],
) -> Result<(), String> {
    Err("per-monitor wallpaper is Windows-only".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitors() -> Vec<MonitorInfo> {
        vec![
            MonitorInfo {
                id: r"\\?\DISPLAY#DEL1234#5&abc&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
                    .to_string(),
                label: "Monitor 1 (1920×1080) — Dell".to_string(),
                description: "Dell".to_string(),
                width: 1920,
                height: 1080,
            },
            MonitorInfo {
                id: r"\\?\DISPLAY#GSM5678#5&def&0&UID4353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
                    .to_string(),
                label: "Monitor 2 (2560×1440) — LG".to_string(),
                description: "LG".to_string(),
                width: 2560,
                height: 1440,
            },
        ]
    }

    #[test]
    fn global_modes_plan_global_calls() {
        let ms = monitors();
        for (mode, crate_mode) in [
            (WallpaperMode::Fill, WallpaperCrateMode::Crop),
            (WallpaperMode::Fit, WallpaperCrateMode::Fit),
            (WallpaperMode::Stretch, WallpaperCrateMode::Stretch),
            (WallpaperMode::Tile, WallpaperCrateMode::Tile),
            (WallpaperMode::Center, WallpaperCrateMode::Center),
            (WallpaperMode::Span, WallpaperCrateMode::Span),
        ] {
            let p = plan(mode, &ms, (4000, 3000));
            assert_eq!(p.requested_mode, mode);
            assert_eq!(p.call, WallpaperCall::Global { mode: crate_mode });
            assert!(!p.degraded, "{mode:?}");
            assert!(!p.upscaled, "{mode:?}");
        }
    }

    #[test]
    fn fill_accepts_upstream_crop_spelling() {
        assert_eq!(WallpaperMode::parse("Crop"), Some(WallpaperMode::Fill));
        assert_eq!(WallpaperMode::parse("Fill"), Some(WallpaperMode::Fill));
        assert_eq!(WallpaperMode::parse("fill"), Some(WallpaperMode::Fill));
        assert_eq!(WallpaperMode::parse("PerMonitor"), Some(WallpaperMode::PerMonitor));
        assert_eq!(WallpaperMode::parse("per-monitor"), Some(WallpaperMode::PerMonitor));
        assert_eq!(WallpaperMode::parse("bogus"), None);
        for m in WallpaperMode::ALL {
            assert_eq!(WallpaperMode::parse(m.as_str()), Some(m));
        }
        // The wallpaper crate mode mapping mirrors upstream str_to_mode.
        assert!(matches!(
            WallpaperMode::Fill.crate_mode().to_wallpaper_crate(),
            wallpaper::Mode::Crop
        ));
        assert!(matches!(
            WallpaperMode::Span.crate_mode().to_wallpaper_crate(),
            wallpaper::Mode::Span
        ));
    }

    #[test]
    fn span_requires_two_monitors() {
        let ms = monitors();
        let two = plan(WallpaperMode::Span, &ms, (4000, 3000));
        assert_eq!(
            two.call,
            WallpaperCall::Global {
                mode: WallpaperCrateMode::Span
            }
        );
        assert!(!two.degraded);

        let one = plan(WallpaperMode::Span, &ms[..1], (4000, 3000));
        assert_eq!(
            one.call,
            WallpaperCall::Global {
                mode: WallpaperCrateMode::Crop
            }
        );
        assert!(one.degraded);
        assert_eq!(one.requested_mode, WallpaperMode::Span);

        let none = plan(WallpaperMode::Span, &[], (4000, 3000));
        assert_eq!(
            none.call,
            WallpaperCall::Global {
                mode: WallpaperCrateMode::Crop
            }
        );
        assert!(none.degraded);
    }

    #[test]
    fn per_monitor_plan_targets_every_monitor_with_fill_position() {
        let ms = monitors();
        let p = plan(WallpaperMode::PerMonitor, &ms, (4000, 3000));
        assert_eq!(
            p.call,
            WallpaperCall::PerMonitor {
                position: WindowsPosition::Fill,
                monitor_ids: vec![ms[0].id.clone(), ms[1].id.clone()],
            }
        );
        assert!(!p.degraded);

        // No monitors (probe unavailable) → degrade to global Fill.
        let none = plan(WallpaperMode::PerMonitor, &[], (4000, 3000));
        assert_eq!(
            none.call,
            WallpaperCall::Global {
                mode: WallpaperCrateMode::Crop
            }
        );
        assert!(none.degraded);
    }

    #[test]
    fn single_monitor_target_uses_position_for_mode() {
        let ms = monitors();
        let target = WallpaperTarget::Monitor(ms[1].id.clone());
        for (mode, position) in [
            (WallpaperMode::Fill, WindowsPosition::Fill),
            (WallpaperMode::Fit, WindowsPosition::Fit),
            (WallpaperMode::Stretch, WindowsPosition::Stretch),
            (WallpaperMode::Tile, WindowsPosition::Tile),
            (WallpaperMode::Center, WindowsPosition::Center),
        ] {
            let p = plan_with_target(mode, &target, &ms, (4000, 3000));
            assert_eq!(
                p.call,
                WallpaperCall::PerMonitor {
                    position,
                    monitor_ids: vec![ms[1].id.clone()],
                },
                "{mode:?}"
            );
            assert!(!p.degraded);
        }
        // Span is meaningless on one monitor → Fill position, flagged degraded.
        let span = plan_with_target(WallpaperMode::Span, &target, &ms, (4000, 3000));
        assert_eq!(
            span.call,
            WallpaperCall::PerMonitor {
                position: WindowsPosition::Fill,
                monitor_ids: vec![ms[1].id.clone()],
            }
        );
        assert!(span.degraded);
    }

    #[test]
    fn upscaled_flag_compares_image_to_monitor_size() {
        let ms = monitors();
        // Smaller than the 2560×1440 monitor.
        assert!(plan(WallpaperMode::Fill, &ms, (1920, 1080)).upscaled);
        // Large enough for both.
        assert!(!plan(WallpaperMode::Fill, &ms, (3840, 2160)).upscaled);
        // Unknown size never reports upscaling.
        assert!(!plan(WallpaperMode::Fill, &ms, (0, 0)).upscaled);
        // Single-monitor target only compares against that monitor.
        let target = WallpaperTarget::Monitor(ms[0].id.clone());
        let p = plan_with_target(WallpaperMode::Fit, &target, &ms, (1920, 1080));
        assert!(!p.upscaled);
    }

    #[test]
    fn describe_lists_system_calls() {
        let ms = monitors();
        let path = Path::new(r"C:\pics\wall.jpg");
        let g = plan(WallpaperMode::Fit, &ms, (4000, 3000));
        let ops = g.describe(path);
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0], "wallpaper::set_mode(Fit)");
        assert!(ops[1].contains("set_from_path"));
        assert!(ops[1].contains("wall.jpg"));

        let pm = plan(WallpaperMode::PerMonitor, &ms, (4000, 3000));
        let ops = pm.describe(path);
        assert_eq!(ops.len(), 3);
        assert_eq!(ops[0], "IDesktopWallpaper::SetPosition(Fill)");
        assert!(ops[1].contains(&ms[0].id));
        assert!(ops[2].contains(&ms[1].id));
    }

    #[test]
    fn apply_missing_file_does_not_touch_wallpaper() {
        // Exercises the early validation path only; never reaches the OS API.
        let missing = std::env::temp_dir().join("siv-extras-tests/no-such-wallpaper.jpg");
        let err = apply(&missing, WallpaperMode::Center).unwrap_err();
        assert_eq!(err, WallpaperError::NotFound(missing));
        let plan = plan(WallpaperMode::Center, &[], (0, 0));
        let err = execute_plan(
            Path::new(r"C:\siv-extras-tests\does-not-exist-wallpaper.jpg"),
            &plan,
        )
        .unwrap_err();
        assert!(matches!(err, WallpaperError::NotFound(_)));
    }

    #[test]
    fn desktop_wallpaper_id_detection() {
        assert!(is_desktop_wallpaper_id(
            r"\\?\DISPLAY#XMD00EA#5&174d2491&0&UID284#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}"
        ));
        assert!(is_desktop_wallpaper_id("DISPLAY1"));
        assert!(!is_desktop_wallpaper_id(r"\\.\DISPLAY1"));
        assert!(!is_desktop_wallpaper_id(""));
        assert!(!is_desktop_wallpaper_id("   "));
        assert!(!is_desktop_wallpaper_id("legacy_monitor_001"));
        assert!(!is_desktop_wallpaper_id("LEGACY_MONITOR_001"));
    }

    #[test]
    fn idw_entry_filtering_skips_pseudo_and_empty_entries() {
        // Real monitor entry (device path + rect + GDI description).
        let m = idw_entry_to_monitor(
            r"\\?\DISPLAY#XMD00EA#5&174d2491&0&UID284#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}",
            Some((0, 0, 3840, 2160)),
            Some("Generic PnP Monitor".to_string()),
            1,
        )
        .unwrap();
        assert_eq!((m.width, m.height), (3840, 2160));
        assert_eq!(m.description, "Generic PnP Monitor");
        assert_eq!(m.label, "Monitor 1 (3840×2160) — Generic PnP Monitor");
        assert!(m.supports_per_monitor());

        // Windows 11 pseudo entries: legacy monitor whose GetMonitorRECT fails
        // (rect None) and the empty-id entry; both are skipped, not fatal.
        assert!(idw_entry_to_monitor("legacy_monitor_001", None, None, 1).is_none());
        assert!(idw_entry_to_monitor("legacy_monitor_001", Some((0, 0, 100, 100)), None, 1).is_none());
        assert!(idw_entry_to_monitor("", Some((0, 0, 100, 100)), None, 1).is_none());
        assert!(idw_entry_to_monitor("   ", Some((0, 0, 100, 100)), None, 1).is_none());
        // Zero-sized rect is rejected.
        assert!(idw_entry_to_monitor(r"\\?\DISPLAY#A#1#{x}", Some((10, 10, 10, 10)), None, 1).is_none());
        assert!(idw_entry_to_monitor(r"\\?\DISPLAY#A#1#{x}", Some((10, 10, 0, 5)), None, 1).is_none());

        // Missing description falls back to the device-path tail without the guid.
        let m2 = idw_entry_to_monitor(
            r"\\?\DISPLAY#ABC#5&def&0&UID1#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}",
            Some((-1920, 0, 0, 1080)),
            None,
            2,
        )
        .unwrap();
        assert_eq!(m2.description, "5&def&0&UID1");
        assert_eq!(m2.label, "Monitor 2 (1920×1080) — 5&def&0&UID1");
        assert_eq!((m2.width, m2.height), (1920, 1080));
        // Empty description is treated like a missing one.
        let m3 = idw_entry_to_monitor(
            r"\\?\DISPLAY#ABC#5&def&0&UID1#{g}",
            Some((0, 0, 800, 600)),
            Some("  ".into()),
            3,
        )
        .unwrap();
        assert_eq!(m3.description, "5&def&0&UID1");
    }

    fn gdi_monitors() -> Vec<MonitorInfo> {
        vec![
            MonitorInfo {
                id: r"\\.\DISPLAY1".to_string(),
                label: "Monitor 1 (1920×1080) — Intel UHD (Primary)".to_string(),
                description: "Intel UHD".to_string(),
                width: 1920,
                height: 1080,
            },
            MonitorInfo {
                id: r"\\.\DISPLAY2".to_string(),
                label: "Monitor 2 (2560×1440) — Dell".to_string(),
                description: "Dell".to_string(),
                width: 2560,
                height: 1440,
            },
        ]
    }

    #[test]
    fn gdi_fallback_monitors_degrade_to_global_calls() {
        let ms = gdi_monitors();
        assert!(ms.iter().all(|m| !m.supports_per_monitor()));

        // PerMonitor without any IDesktopWallpaper device path → global Fill, degraded.
        let p = plan(WallpaperMode::PerMonitor, &ms, (4000, 3000));
        assert_eq!(p.call, WallpaperCall::Global { mode: WallpaperCrateMode::Crop });
        assert!(p.degraded);
        let ops = p.describe(Path::new(r"C:\pics\wall.jpg"));
        assert_eq!(ops.len(), 3, "{ops:?}");
        assert!(ops[2].starts_with("degraded:"), "{ops:?}");
        assert!(ops[2].contains("IDesktopWallpaper"), "{ops:?}");
        assert!(ops[2].contains("global Fill"), "{ops:?}");

        // Single-monitor target with a GDI id → all-monitors global call with the
        // requested layout, degraded, and explained in describe().
        let target = WallpaperTarget::Monitor(ms[0].id.clone());
        for (mode, crate_mode, label) in [
            // describe() names the wallpaper-crate mode (Fill is spelled Crop there).
            (WallpaperMode::Fill, WallpaperCrateMode::Crop, "Crop"),
            (WallpaperMode::Fit, WallpaperCrateMode::Fit, "Fit"),
            (WallpaperMode::Stretch, WallpaperCrateMode::Stretch, "Stretch"),
            (WallpaperMode::Tile, WallpaperCrateMode::Tile, "Tile"),
            (WallpaperMode::Center, WallpaperCrateMode::Center, "Center"),
        ] {
            let p = plan_with_target(mode, &target, &ms, (4000, 3000));
            assert_eq!(p.call, WallpaperCall::Global { mode: crate_mode }, "{mode:?}");
            assert!(p.degraded, "{mode:?}");
            let ops = p.describe(Path::new(r"C:\pics\wall.jpg"));
            assert_eq!(ops.len(), 3, "{mode:?}: {ops:?}");
            assert!(ops[2].contains("degraded"), "{ops:?}");
            assert!(ops[2].contains("monitor device path unavailable"), "{ops:?}");
            assert!(ops[2].contains(label), "{ops:?}");
        }

        // Span on a GDI target: with two monitors → global Span, still degraded
        // (the single-monitor target could not be honored); with one → global Fill.
        let p = plan_with_target(WallpaperMode::Span, &target, &ms, (2000, 1500));
        assert_eq!(p.call, WallpaperCall::Global { mode: WallpaperCrateMode::Span });
        assert!(p.degraded);
        let ops = p.describe(Path::new(r"C:\pics\wall.jpg"));
        assert_eq!(ops.len(), 3);
        assert!(ops[2].contains("monitor device path unavailable"), "{ops:?}");
        let p = plan_with_target(WallpaperMode::Span, &target, &ms[..1], (2000, 1500));
        assert_eq!(p.call, WallpaperCall::Global { mode: WallpaperCrateMode::Crop });
        assert!(p.degraded);

        // All-monitors Span over two fallback monitors is a normal global Span.
        let p = plan(WallpaperMode::Span, &ms, (2000, 1500));
        assert_eq!(p.call, WallpaperCall::Global { mode: WallpaperCrateMode::Span });
        assert!(!p.degraded);
        assert_eq!(p.describe(Path::new("w.jpg")).len(), 2);

        // Mixed list: only the usable device path is passed to SetWallpaper.
        let mut mixed = monitors();
        mixed.push(ms[0].clone());
        let p = plan(WallpaperMode::PerMonitor, &mixed, (4000, 3000));
        assert_eq!(
            p.call,
            WallpaperCall::PerMonitor {
                position: WindowsPosition::Fill,
                monitor_ids: vec![monitors()[0].id.clone(), monitors()[1].id.clone()],
            }
        );
        assert!(p.degraded, "one fallback monitor was skipped");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn probe_reports_monitors_on_plain_and_spawned_threads() {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};

        let system_monitors = unsafe { GetSystemMetrics(SM_CMONITORS) };
        let plain = probe_monitors();
        let spawned = std::thread::spawn(probe_monitors).join().unwrap();
        println!("GetSystemMetrics(SM_CMONITORS) = {system_monitors}");
        for m in &plain {
            println!(
                "  monitor id={:?} {}x{} desc={:?} label={:?} per_monitor={}",
                m.id,
                m.width,
                m.height,
                m.description,
                m.label,
                m.supports_per_monitor()
            );
        }
        println!("  current_wallpaper = {:?}", current_wallpaper());

        // Deterministic regardless of which apartment the calling thread had.
        assert_eq!(plain, spawned, "plain thread and std::thread::spawn worker probes disagree");
        if system_monitors > 0 {
            assert!(
                !plain.is_empty(),
                "GetSystemMetrics(SM_CMONITORS) = {system_monitors} but probe_monitors() returned 0 monitors"
            );
            for m in &plain {
                assert!(!m.id.is_empty(), "{m:?}");
                assert!(m.width > 0 && m.height > 0, "{m:?}");
                assert!(m.label.starts_with("Monitor "), "{m:?}");
                assert!(!m.description.is_empty(), "{m:?}");
                assert!(m.label.contains(&format!("{}×{}", m.width, m.height)), "{m:?}");
            }
        }

        // When IDesktopWallpaper device paths are available, PerMonitor plans use them
        // (dry-run only: plan never touches the real wallpaper).
        let usable: Vec<&MonitorInfo> = plain.iter().filter(|m| m.supports_per_monitor()).collect();
        if !usable.is_empty() {
            let p = plan(WallpaperMode::PerMonitor, &plain, (1920, 1080));
            match &p.call {
                WallpaperCall::PerMonitor { position, monitor_ids } => {
                    assert_eq!(*position, WindowsPosition::Fill);
                    assert_eq!(
                        monitor_ids,
                        &usable.iter().map(|m| m.id.clone()).collect::<Vec<_>>()
                    );
                    assert_eq!(p.degraded, usable.len() != plain.len());
                    let ops = p.describe(Path::new(r"C:\pics\wall.jpg"));
                    assert_eq!(ops.len(), 1 + monitor_ids.len() + usize::from(p.degraded));
                }
                other => panic!("expected PerMonitor plan for usable device paths, got {other:?}"),
            }
            // A single-monitor target on the probed device path plans a SetWallpaper call.
            let target = WallpaperTarget::Monitor(usable[0].id.clone());
            let p = plan_with_target(WallpaperMode::Fit, &target, &plain, (1920, 1080));
            assert_eq!(
                p.call,
                WallpaperCall::PerMonitor {
                    position: WindowsPosition::Fit,
                    monitor_ids: vec![usable[0].id.clone()],
                }
            );
            assert!(!p.degraded);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn probe_works_on_preinitialized_mta_thread() {
        // The NSH blocking pool / WIC workers initialise COM as MTA: ComInit must
        // accept RPC_E_CHANGED_MODE and still probe the same monitors.
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
        let handle = std::thread::spawn(|| unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let monitors = probe_monitors();
            CoUninitialize();
            (hr, monitors)
        });
        let (hr, monitors) = handle.join().unwrap();
        assert!(hr.is_ok(), "CoInitializeEx(MTA) failed: {hr:?}");
        assert_eq!(
            monitors,
            probe_monitors(),
            "probe on an MTA-initialised worker differs from a plain thread"
        );
    }

    #[test]
    fn current_wallpaper_query_is_read_only() {
        // Read-only display query; Some(..) must be a non-empty path.
        if let Some(current) = current_wallpaper() {
            assert!(!current.trim().is_empty());
        }
    }

    #[test]
    fn windows_position_mapping() {
        assert_eq!(WindowsPosition::from_mode(WallpaperMode::Fill), WindowsPosition::Fill);
        assert_eq!(WindowsPosition::from_mode(WallpaperMode::PerMonitor), WindowsPosition::Fill);
        assert_eq!(WindowsPosition::from_mode(WallpaperMode::Center), WindowsPosition::Center);
        assert_eq!(WindowsPosition::from_mode(WallpaperMode::Span), WindowsPosition::Span);
        assert_eq!(WindowsPosition::Fill.as_str(), "Fill");
    }
}