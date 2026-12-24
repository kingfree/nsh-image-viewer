// SPDX-License-Identifier: GPL-3.0-only
//! nsh-image-viewer: egui/wgpu-free subset of upstream `src/hdr/monitor` types.
//!
//! The live monitor probing / selection logic lives in `src/hdr/monitor/` and is ported
//! by the render/app roles. Core modules (settings, loader, linux admission) only need
//! the plain data types below, kept under the upstream `crate::hdr::monitor` path.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HdrNativeSurfaceEncoding {
    LinearScRgb,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    PqHdr10,
    #[allow(dead_code)]
    Gamma22Electrical,
}

/// Transfer function reported by Wayland `wp_color_management` (Linux only).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxWaylandTransferFunction {
    Srgb,
    Gamma22,
    Bt1886,
    CompoundPower24,
    St2084,
    Hlg,
    Unknown,
}

/// Color gamut bucket from Wayland primaries (Linux only).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxWaylandColorPrimaries {
    /// sRGB / BT.709 and other conventional SDR gamuts.
    Narrow,
    /// BT.2020, Display P3, and other wide gamuts reported by Wayland.
    Wide,
    Unknown,
}

/// Explicit Linux desktop HDR output state from a compositor/desktop API.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxExplicitHdrState {
    Enabled,
    Disabled,
    Incapable,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HdrMonitorSelection {
    pub hdr_supported: bool,
    pub label: String,
    pub max_luminance_nits: Option<f32>,
    pub max_full_frame_luminance_nits: Option<f32>,
    pub max_hdr_capacity: Option<f32>,
    pub hdr_capacity_source: Option<&'static str>,
    #[cfg(target_os = "macos")]
    pub current_edr_headroom: Option<f32>,
    pub native_surface_encoding: Option<HdrNativeSurfaceEncoding>,
    pub reference_luminance_nits: Option<f32>,
    pub linux_wp_transfer: Option<LinuxWaylandTransferFunction>,
    pub linux_wp_primaries: Option<LinuxWaylandColorPrimaries>,
    pub linux_explicit_hdr_state: Option<LinuxExplicitHdrState>,
    pub linux_explicit_hdr_state_source: Option<&'static str>,
}

impl HdrMonitorSelection {
    #[cfg(test)]
    pub fn new(label: impl Into<String>, hdr_supported: bool) -> Self {
        Self {
            label: label.into(),
            hdr_supported,
            max_luminance_nits: None,
            max_full_frame_luminance_nits: None,
            max_hdr_capacity: None,
            hdr_capacity_source: None,
            #[cfg(target_os = "macos")]
            current_edr_headroom: None,
            native_surface_encoding: None,
            reference_luminance_nits: None,
            linux_wp_transfer: None,
            linux_wp_primaries: None,
            linux_explicit_hdr_state: None,
            linux_explicit_hdr_state_source: None,
        }
    }
}

pub(crate) const HDR_MONITOR_PROBE_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(750);
