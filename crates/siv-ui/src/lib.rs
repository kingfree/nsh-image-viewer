// SPDX-License-Identifier: GPL-3.0-only
//! The viewer's own styled UI layer and design tokens.
//!
//! nsh_base supplies behaviour without a look; this crate is where the
//! viewer's look lives: semantic theme tokens (theme.json, installed at
//! runtime through nsh_core::set_tokens) and styled controls built on
//! nsh_base. Features compose these controls and never style nsh_base parts
//! or write raw colours themselves. The design system is documented in
//! docs/DESIGN.md in the repository.

pub mod appearance;
pub mod button;
pub mod choice;
pub mod dialog;
pub mod input;
pub mod list;
pub mod menu;
pub mod motion;
pub mod osd;
pub mod primitives;
pub mod select;
pub mod settings_panel;
pub mod slider;
pub mod tabs;
pub mod text;
pub mod theme;
pub mod toggle;

use crate::theme::{CONTROL_MD, CONTROL_SM};

/// Crate marker.
pub const UI_LAYER: &str = "siv-ui";

/// Control size scale: one size drives height, padding, text size, icon size
/// and radius together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControlSize {
    /// Compact: 24 pt minimum height, text-xs (12 pt), small radius.
    Small,
    /// Default: 30 pt minimum height, text-sm (14 pt), control radius.
    #[default]
    Medium,
}

impl ControlSize {
    /// Minimum control height in points.
    pub const fn height(self) -> f32 {
        match self {
            ControlSize::Small => CONTROL_SM,
            ControlSize::Medium => CONTROL_MD,
        }
    }
}

/// Everything a screen needs from the design system.
pub mod prelude {
    pub use crate::ControlSize;
    pub use crate::button::{ButtonVariant, button, button_with_icon, icon_button};
    pub use crate::choice::{choice_chip, color_dot, font_row, option_card, swatch_chip};
    pub use crate::dialog::{alert_dialog, modal_dialog};
    pub use crate::input::{number_input, text_input, text_input_uncontrolled};
    pub use crate::list::{list_row, list_row_meta, tree_row};
    pub use crate::menu::{MenuAction, MenuEntry, context_menu, dropdown_menu};
    pub use crate::osd::{hud, osd_layer, status_bar};
    pub use crate::primitives::{
        BadgeSize, BadgeVariant, IconSize, ProgressKind, SeparatorOrientation, badge, icon,
        install_scrollbars, popup_surface, progress_bar, scroll_area, scrollbar_theme, separator,
        tip,
    };
    pub use crate::select::{combobox, select};
    pub use crate::settings_panel::{
        setting_row, setting_row_help, settings_panel, settings_section,
    };
    pub use crate::slider::slider;
    pub use crate::tabs::{tabs, vertical_tabs};
    pub use crate::text::{
        caption, error_text, heading, label, muted, osd_error, osd_hint, osd_text, section_heading,
        shortcut, strong, title,
    };
    pub use crate::theme::{self, Accent, Appearance, ColorStyle, FontSize, Scheme, WindowBackdrop};
    pub use crate::toggle::{checkbox, checkbox_with_indeterminate, switch};
    pub use nsh_base::{ButtonElement, SelectItem};
}
