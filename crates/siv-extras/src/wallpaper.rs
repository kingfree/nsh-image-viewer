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
    /// (useful for logs and for asserting plans in tests).
    pub fn describe(&self, path: &Path) -> Vec<String> {
        let path = path.display();
        match &self.call {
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
        }
    }
}

/// Plan a wallpaper change for `mode` across all monitors.
///
/// Pure: performs no system calls. Rules (mirroring the upstream dialog):
///
/// * `Fill` / `Fit` / `Stretch` / `Tile` / `Center` → global `wallpaper` call.
/// * `Span` → global `Span` with 2+ monitors; with 0–1 monitors it degrades to
///   `Fill` (`degraded = true`) because spanning one monitor is meaningless.
/// * `PerMonitor` → `IDesktopWallpaper` `Fill` position on every monitor; with
///   no monitor list (probe unavailable) it degrades to a global `Fill`.
pub fn plan(mode: WallpaperMode, monitors: &[MonitorInfo], image_size: (u32, u32)) -> WallpaperPlan {
    plan_with_target(mode, &WallpaperTarget::AllMonitors, monitors, image_size)
}

/// Plan a wallpaper change for a specific monitor target (upstream
/// `WallpaperTarget`). A single-monitor target always uses the per-monitor
/// Windows call; `Span` on one monitor degrades to `Fill`.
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

    match (mode, target) {
        (WallpaperMode::PerMonitor, _) => {
            if monitors.is_empty() {
                WallpaperPlan {
                    requested_mode: mode,
                    call: WallpaperCall::Global {
                        mode: WallpaperCrateMode::Crop,
                    },
                    degraded: true,
                    upscaled: false,
                    image_size,
                }
            } else {
                let all: Vec<&MonitorInfo> = monitors.iter().collect();
                WallpaperPlan {
                    requested_mode: mode,
                    call: WallpaperCall::PerMonitor {
                        position: WindowsPosition::Fill,
                        monitor_ids: monitors.iter().map(|m| m.id.clone()).collect(),
                    },
                    degraded: false,
                    upscaled: upscaled_for(&all),
                    image_size,
                }
            }
        }
        (mode, WallpaperTarget::Monitor(id)) => {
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
        (WallpaperMode::Span, WallpaperTarget::AllMonitors) => {
            if monitors.len() > 1 {
                let all: Vec<&MonitorInfo> = monitors.iter().collect();
                WallpaperPlan {
                    requested_mode: mode,
                    call: WallpaperCall::Global {
                        mode: WallpaperCrateMode::Span,
                    },
                    degraded: false,
                    upscaled: upscaled_for(&all),
                    image_size,
                }
            } else {
                let all: Vec<&MonitorInfo> = monitors.iter().collect();
                WallpaperPlan {
                    requested_mode: mode,
                    call: WallpaperCall::Global {
                        mode: WallpaperCrateMode::Crop,
                    },
                    degraded: true,
                    upscaled: upscaled_for(&all),
                    image_size,
                }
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

/// Probe the monitor list for the wallpaper dialog. On non-Windows targets, or
/// when COM / `IDesktopWallpaper` is unavailable, returns an empty list.
///
/// adapted from upstream `probe_windows_wallpaper_targets`
/// (src/ui/dialogs/wallpaper.rs).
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

#[cfg(target_os = "windows")]
fn probe_windows_monitors() -> Vec<MonitorInfo> {
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
    use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
    use windows::core::PWSTR;

    let Ok(_com) = siv_core::wic::ComGuard::new() else {
        return Vec::new();
    };

    unsafe {
        let mut monitors = Vec::new();
        let result = (|| -> windows::core::Result<()> {
            let desktop: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)?;
            let count = desktop.GetMonitorDevicePathCount()?;
            for i in 0..count {
                let id: PWSTR = desktop.GetMonitorDevicePathAt(i)?;
                let id_string = id.to_string()?;
                let rect =
                    desktop.GetMonitorRECT(&windows::core::HSTRING::from(&id_string))?;
                let w = (rect.right - rect.left).max(0) as u32;
                let h = (rect.bottom - rect.top).max(0) as u32;
                let desc = windows_monitor_desc_from_rect(rect)
                    .unwrap_or_else(|| windows_monitor_desc_from_id(&id_string));
                let label = format!("Monitor {} ({}×{}) — {}", i + 1, w, h, desc);
                monitors.push(MonitorInfo {
                    id: id_string,
                    label,
                    description: desc,
                    width: w,
                    height: h,
                });
            }
            Ok(())
        })();
        if result.is_err() {
            return Vec::new();
        }
        monitors
    }
}

#[cfg(target_os = "windows")]
fn windows_monitor_desc_from_id(id: &str) -> String {
    let trimmed = id.trim_matches(char::from(0));
    let last = trimmed.rsplit('#').next().unwrap_or(trimmed);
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
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
    use windows::Win32::UI::Shell::{
        DESKTOP_WALLPAPER_POSITION, DWPOS_CENTER, DWPOS_FILL, DWPOS_FIT, DWPOS_SPAN,
        DWPOS_STRETCH, DWPOS_TILE, DesktopWallpaper, IDesktopWallpaper,
    };
    use windows::core::HSTRING;

    let _com = siv_core::wic::ComGuard::new().map_err(|e| format!("CoInitializeEx failed: {e}"))?;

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
        let ids: Vec<String> = if monitor_ids.is_empty() {
            // Enumerate when the caller did not pass a cached monitor list.
            let count = desktop
                .GetMonitorDevicePathCount()
                .map_err(|e| format!("GetMonitorDevicePathCount failed: {e}"))?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                let id = desktop
                    .GetMonitorDevicePathAt(i)
                    .map_err(|e| format!("GetMonitorDevicePathAt failed: {e}"))?;
                out.push(
                    id.to_string()
                        .map_err(|e| format!("Monitor ID UTF-16 conversion failed: {e}"))?,
                );
            }
            out
        } else {
            monitor_ids.to_vec()
        };

        if ids.is_empty() {
            return Err("no monitors reported by IDesktopWallpaper".to_string());
        }
        for id in &ids {
            let id_h = HSTRING::from(id.as_str());
            desktop
                .SetWallpaper(&id_h, &path_h)
                .map_err(|e| format!("SetWallpaper failed: {e}"))?;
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
    fn windows_position_mapping() {
        assert_eq!(WindowsPosition::from_mode(WallpaperMode::Fill), WindowsPosition::Fill);
        assert_eq!(WindowsPosition::from_mode(WallpaperMode::PerMonitor), WindowsPosition::Fill);
        assert_eq!(WindowsPosition::from_mode(WallpaperMode::Center), WindowsPosition::Center);
        assert_eq!(WindowsPosition::from_mode(WallpaperMode::Span), WindowsPosition::Span);
        assert_eq!(WindowsPosition::Fill.as_str(), "Fill");
    }
}