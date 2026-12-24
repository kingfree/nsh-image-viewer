// SPDX-License-Identifier: GPL-3.0-only
//! nsh-image-viewer: egui/wgpu-free subset of upstream `src/hdr/wsi_probe.rs`.
//!
//! Core's `linux_admission` only needs `WsiHdrSurfaceGates`; the Vulkan/WSI probing
//! that fills it is ported to siv-render.

use super::monitor::HdrMonitorSelection;

/// Swap-chain gates learned from the Vulkan WSI surface probe.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WsiHdrSurfaceGates {
    pub hdr10_st2084_rgb10a2: bool,
    pub extended_srgb_linear_rgba16f: bool,
    /// `A2B10G10R10` + `SRGB_NONLINEAR` — KWin gamma-2.2 electrical offload path.
    pub srgb_nonlinear_rgb10a2: bool,
    /// Set after the first successful `vkGetPhysicalDeviceSurfaceFormatsKHR` probe.
    pub probed: bool,
}

/// Combine Wayland `wp_color_management` metadata with Vulkan WSI surface gates.
#[cfg(target_os = "linux")]
pub fn linux_effective_monitor_selection(
    wp: Option<&HdrMonitorSelection>,
    wsi: WsiHdrSurfaceGates,
) -> Option<HdrMonitorSelection> {
    let mut wp = wp.cloned()?;
    // nsh-image-viewer: upstream refreshes the KDE kscreen state here
    // (`crate::hdr::monitor::refresh_linux_explicit_hdr_state_from_kscreen`), which lives
    // in the monitor/ probe ported with siv-render.
    let admission = crate::hdr::linux_admission::classify_linux_hdr_admission(&wp, wsi);
    let hdr_supported = admission.hdr_supported();
    Some(HdrMonitorSelection {
        hdr_supported,
        native_surface_encoding: admission.native_surface_encoding(),
        hdr_capacity_source: admission.capacity_source(),
        label: wp.label,
        max_luminance_nits: wp.max_luminance_nits,
        max_full_frame_luminance_nits: wp.max_full_frame_luminance_nits,
        max_hdr_capacity: wp.max_hdr_capacity,
        reference_luminance_nits: wp.reference_luminance_nits,
        linux_wp_transfer: wp.linux_wp_transfer,
        linux_wp_primaries: wp.linux_wp_primaries,
        linux_explicit_hdr_state: wp.linux_explicit_hdr_state,
        linux_explicit_hdr_state_source: wp.linux_explicit_hdr_state_source,
    })
}

#[cfg(not(target_os = "linux"))]
pub fn linux_effective_monitor_selection(
    wp: Option<&HdrMonitorSelection>,
    _wsi: WsiHdrSurfaceGates,
) -> Option<HdrMonitorSelection> {
    wp.cloned()
}
