// SPDX-License-Identifier: GPL-3.0-only
//! nsh-image-viewer: egui-free subset of upstream `src/theme.rs`.
//!
//! `settings.rs` persists `AppTheme` in `siv_settings.yaml`; the rest of the palette /
//! visuals live in the UI layer (upstream `src/theme.rs`, ported by the app/ui roles).

use serde::{Deserialize, Serialize};

/// The user-visible theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AppTheme {
    /// Deep-dark purple theme (original style).
    #[default]
    Dark,
    /// Clean light theme.
    Light,
    /// Follows the OS dark/light preference. Falls back to Dark on
    /// non-Windows platforms (where detection is not yet implemented).
    System,
    /// Softer slate-gray dark palette (ported from VeloFiles "dark-gray").
    #[serde(alias = "dark-gray")]
    DarkGray,
}
