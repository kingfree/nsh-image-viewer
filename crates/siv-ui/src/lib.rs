//! The app's own styled UI layer and design tokens.
//!
//! `nsh_base` supplies behaviour without a look; this crate is where the
//! viewer's look lives (semantic theme tokens + styled controls such as
//! buttons, inputs, selects, switches, dialogs and menus). Features compose
//! these controls and never style `nsh_base` parts themselves.
//!
//! Skeleton milestone: version marker only; the design system lands next.

/// Crate marker used by the skeleton until the design system lands.
pub const UI_LAYER: &str = "siv-ui skeleton";
