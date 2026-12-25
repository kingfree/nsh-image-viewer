// SPDX-License-Identifier: GPL-3.0-only
//! Semantic design tokens for the viewer: the dark and light palettes, plus
//! runtime helpers to install the theme, switch scheme, scale text and pick
//! a font family.
//!
//! The palette lives in theme.json (shadcn cssVars format, read by
//! nsh_base::Theme::from_json) and is installed with nsh_core's set_tokens.
//! nsh_base::theme() then carries every token, so Tailwind classes such as
//! bg-accent or text-muted-foreground and the typed style closures both
//! follow the active appearance (light / dark / system) natively.
//!
//! App code reads tokens through [tokens]: tokens().primary,
//! tokens().canvas, tokens().radius. Raw colour values appear only in
//! theme.json.

use std::cell::RefCell;

use nsh_core::element::{AdaptiveColor, Tokens as CoreTokens};
use nsh_core::geometry::{Points, px};
use nsh_core::platform::Appearance as NshAppearance;
use nsh_core::prelude::*;

pub use crate::appearance::{
    ACCENT_PRESETS, Accent, AccentPreset, Appearance, ColorStyle, DEFAULT_CUSTOM_ACCENT_HEX,
    DEFAULT_FONT_SIZE, FONT_SIZE_PRESETS, FontSize, MAX_FONT_SIZE, MAX_UI_FONT_SIZE, MIN_FONT_SIZE,
    WindowBackdrop, accent_swatch, base_theme, build_theme, clamp_preset_size, clamp_ui_size,
    derive_accent_palette_from_hex, font_scale_for, normalize_hex_color, resolve_accent_seed_hex,
    style_swatches,
};

/// The viewer's theme file (shadcn cssVars): upstream SimpleImageViewer's
/// dark and light palettes mapped onto semantic roles, plus viewer roles
/// (canvas, OSD, HUD, tiles, icons, selection).
pub const THEME_JSON: &str = include_str!("theme.json");

/// Smallest interface text size preset in points (12).
pub const UI_SIZE_MIN: f32 = MIN_FONT_SIZE;
/// Default interface text size in points (14 = NSH `text-sm` at scale 1.0).
pub const UI_SIZE_DEFAULT: f32 = DEFAULT_FONT_SIZE;
/// Largest accepted interface text size in points (older settings allowed 12–32).
pub const UI_SIZE_MAX: f32 = MAX_UI_FONT_SIZE;

/// Height of a small control (buttons, inputs, selects, tabs).
pub const CONTROL_SM: f32 = 24.0;
/// Height of a medium control.
pub const CONTROL_MD: f32 = 30.0;

/// The user-visible theme preference (persisted to siv_settings.yaml as
/// dark / light / dark_gray / system).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scheme {
    /// Deep dark palette (default).
    #[default]
    Dark,
    /// Clean light palette.
    Light,
    /// Softer slate-gray dark palette (Arke-inspired).
    DarkGray,
    /// Follow the operating system's light / dark preference.
    System,
}

impl Scheme {
    /// The NSH appearance for this scheme (dark gray renders as dark).
    pub fn appearance(self) -> NshAppearance {
        match self {
            Scheme::Dark | Scheme::DarkGray => NshAppearance::Dark,
            Scheme::Light => NshAppearance::Light,
            Scheme::System => NshAppearance::System,
        }
    }

    /// The persisted value (`dark` / `light` / `dark_gray` / `system`).
    pub fn as_str(self) -> &'static str {
        match self {
            Scheme::Dark => "dark",
            Scheme::Light => "light",
            Scheme::DarkGray => "dark_gray",
            Scheme::System => "system",
        }
    }

    /// Parses a persisted value (`dark-gray` and `dark_gray` both accepted);
    /// unknown values become [Scheme::Dark].
    pub fn parse(value: &str) -> Scheme {
        match value.trim().to_ascii_lowercase().as_str() {
            "light" => Scheme::Light,
            "dark-gray" | "dark_gray" | "darkgray" | "dark gray" => Scheme::DarkGray,
            "system" => Scheme::System,
            _ => Scheme::Dark,
        }
    }

    /// Whether this preference names a dark palette (dark or dark gray).
    pub fn is_dark(self) -> bool {
        matches!(self, Scheme::Dark | Scheme::DarkGray)
    }
}

thread_local! {
    /// The appearance most recently applied on this (engine) thread; font and
    /// scheme changes rebuild the token theme from it.
    static CURRENT: RefCell<Appearance> = RefCell::new(Appearance::default());
}

/// The appearance most recently applied through [apply_appearance], [init]
/// or [apply_scheme].
pub fn current_appearance() -> Appearance {
    CURRENT.with(|current| current.borrow().clone())
}

/// Installs the viewer's design tokens from `theme.json` as the first-frame
/// default (idempotent; `nsh.json` also names theme.json so geometry is right
/// before the first build).
pub fn install() {
    let tokens: CoreTokens = base_theme().clone().into_tokens();
    set_tokens(tokens);
}

/// Installs the theme tokens and applies the colour scheme.
pub fn init(scheme: Scheme) {
    install();
    apply_scheme(scheme);
}

/// Installs the token theme for `appearance` and switches the colour scheme.
///
/// The palette is recomputed from the base `theme.json` palette for the
/// scheme (dark / light / dark gray), accent (system / preset / custom hex),
/// color style (vibrant / ambient / soft / monochrome) and window backdrop
/// (translucent shell surfaces over Mica / Acrylic), plus the font family
/// (`font-sans`). Cheap enough for a signal effect: it only builds the token
/// set and posts one core action. Call from the engine thread.
pub fn apply_appearance(appearance: Appearance) {
    CURRENT.with(|current| *current.borrow_mut() = appearance.clone());
    let theme = build_theme(&appearance, base_theme());
    set_tokens(theme.into_tokens());
    set_color_scheme(appearance.scheme.appearance());
}

/// Applies only the colour scheme, keeping the current accent, color style,
/// backdrop and font (kept for existing callers; [apply_appearance] is the
/// full API).
pub fn apply_scheme(scheme: Scheme) {
    let mut appearance = current_appearance();
    appearance.scheme = scheme;
    apply_appearance(appearance);
}

/// Applies the interface text size preference: [FontSize::System] follows the
/// OS text scale (`set_font_scale(None)`); [FontSize::Px] scales relative to
/// the 14 pt default (presets 12–18; older persisted sizes up to 32 still
/// apply).
pub fn apply_font_size(pref: FontSize) {
    set_font_scale(font_scale_for(pref));
}

/// Sets the interface text size in points, held to 12–32 px; `None` follows
/// the user's own text size. Thin wrapper over [apply_font_size].
pub fn set_ui_scale(px: Option<f32>) {
    apply_font_size(match px {
        Some(px) => FontSize::Px(px),
        None => FontSize::System,
    });
}

/// The current interface text size in points.
pub fn ui_scale() -> f32 {
    font_scale() * UI_SIZE_DEFAULT
}

/// Sets the interface font family (`font-sans` token) and rebuilds the
/// appearance tokens. `None` restores the platform UI font. A custom family
/// must be installed on the system or registered with
/// `nsh_core::element::register_font`.
pub fn set_font_family(family: Option<&str>) {
    let mut appearance = current_appearance();
    appearance.font_family = family
        .map(|f| f.trim().to_string())
        .filter(|f| !f.is_empty());
    apply_appearance(appearance);
}
/// The resolved semantic token set for the active theme (see [tokens]).
/// Colours are adaptive: one value per appearance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tokens {
    /// Main app surface.
    pub background: AdaptiveColor,
    /// Text and icons on the main surface.
    pub foreground: AdaptiveColor,
    /// Panels and cards (the settings panel, grouped sections).
    pub card: AdaptiveColor,
    /// Text on cards.
    pub card_foreground: AdaptiveColor,
    /// Menus, popovers, tooltips and dialogs.
    pub popover: AdaptiveColor,
    /// Text on popovers.
    pub popover_foreground: AdaptiveColor,
    /// Principal action, selection emphasis and links.
    pub primary: AdaptiveColor,
    /// Text on primary fills.
    pub primary_foreground: AdaptiveColor,
    /// Primary fill hovered.
    pub primary_hover: AdaptiveColor,
    /// Primary fill pressed.
    pub primary_active: AdaptiveColor,
    /// Quieter filled controls.
    pub secondary: AdaptiveColor,
    /// Text on secondary fills.
    pub secondary_foreground: AdaptiveColor,
    /// Secondary fill hovered.
    pub secondary_hover: AdaptiveColor,
    /// Secondary fill pressed.
    pub secondary_active: AdaptiveColor,
    /// Muted surfaces, tracks and quiet fills.
    pub muted: AdaptiveColor,
    /// Secondary text: hints, captions, placeholders.
    pub muted_foreground: AdaptiveColor,
    /// Hovered or focused rows and menu items.
    pub accent: AdaptiveColor,
    /// Text on accent surfaces.
    pub accent_foreground: AdaptiveColor,
    /// Destructive action fill (use with destructive_foreground).
    pub destructive: AdaptiveColor,
    /// Text on destructive fills.
    pub destructive_foreground: AdaptiveColor,
    /// Destructive fill hovered.
    pub destructive_hover: AdaptiveColor,
    /// Destructive fill pressed.
    pub destructive_active: AdaptiveColor,
    /// Text and icon colour for destructive meaning on surfaces (errors).
    pub danger: AdaptiveColor,
    /// Hairlines between regions.
    pub border: AdaptiveColor,
    /// Borders of inputs, selects and other form fields.
    pub input: AdaptiveColor,
    /// Keyboard focus ring.
    pub ring: AdaptiveColor,
    /// Text selection highlight (theme().selection()).
    pub selection: AdaptiveColor,
    /// Secondary teal accent: section headings, OSD title, HUD accent.
    pub accent_2: AdaptiveColor,
    /// Canvas backdrop behind the image.
    pub canvas: AdaptiveColor,
    /// Header / title bar of panels and custom window bars.
    pub header: AdaptiveColor,
    /// Toolbar strips.
    pub toolbar: AdaptiveColor,
    /// Bottom status bar.
    pub statusbar: AdaptiveColor,
    /// Empty-state hint icon (large glyph).
    pub hint_icon: AdaptiveColor,
    /// Empty-state hint text.
    pub hint_text: AdaptiveColor,
    /// OSD text drawn over the image.
    pub osd_text: AdaptiveColor,
    /// OSD secondary hint text.
    pub osd_hint: AdaptiveColor,
    /// OSD text shadow / halo colour.
    pub osd_shadow: AdaptiveColor,
    /// Translucent backing behind OSD lines.
    pub osd_bg: AdaptiveColor,
    /// Bottom music HUD surface.
    pub hud_bg: AdaptiveColor,
    /// Text on the HUD.
    pub hud_foreground: AdaptiveColor,
    /// Secondary HUD text (times, hints).
    pub hud_muted: AdaptiveColor,
    /// Default icon tint on surfaces.
    pub icon: AdaptiveColor,
    /// Quiet / secondary icon tint.
    pub icon_muted: AdaptiveColor,
    /// Thumbnail tile border.
    pub tile_border: AdaptiveColor,
    /// Selected thumbnail tile.
    pub tile_selected: AdaptiveColor,
    /// Debug / measurement overlay.
    pub debug: AdaptiveColor,
    /// Modal scrim behind dialogs.
    pub overlay: AdaptiveColor,
    /// Scrollbar thumb at rest.
    pub scrollbar: AdaptiveColor,
    /// Scrollbar thumb hovered.
    pub scrollbar_hover: AdaptiveColor,
    /// Success status (badges only).
    pub success: AdaptiveColor,
    /// Warning status (badges only).
    pub warning: AdaptiveColor,
    /// Corner radius of controls and popups, in points.
    pub radius: f32,
    /// Radius of small parts (check boxes, badges, small controls).
    pub radius_sm: f32,
    /// Radius of containers that hold controls.
    pub radius_lg: f32,
    /// Radius of dialogs and large floating panels.
    pub radius_xl: f32,
}

/// The semantic token set for the active theme. Reading it subscribes to
/// theme changes, so .bg(move || tokens().canvas) follows light / dark /
/// system switches with no code running.
pub fn tokens() -> Tokens {
    let theme = nsh_base::theme();
    let fg = theme.foreground;
    let c = |name: &str| theme.color(name).unwrap_or(fg);
    Tokens {
        background: theme.background,
        foreground: theme.foreground,
        card: theme.card,
        card_foreground: theme.card_foreground,
        popover: theme.popover,
        popover_foreground: theme.popover_foreground,
        primary: theme.primary,
        primary_foreground: theme.primary_foreground,
        primary_hover: c("primary-hover"),
        primary_active: c("primary-active"),
        secondary: theme.secondary,
        secondary_foreground: theme.secondary_foreground,
        secondary_hover: c("secondary-hover"),
        secondary_active: c("secondary-active"),
        muted: theme.muted,
        muted_foreground: theme.muted_foreground,
        accent: theme.accent,
        accent_foreground: theme.accent_foreground,
        destructive: theme.destructive,
        destructive_foreground: c("destructive-foreground"),
        destructive_hover: c("destructive-hover"),
        destructive_active: c("destructive-active"),
        danger: c("danger"),
        border: theme.border,
        input: theme.input,
        ring: theme.ring,
        selection: theme.selection(),
        accent_2: c("accent-2"),
        canvas: c("canvas"),
        header: c("header"),
        toolbar: c("toolbar"),
        statusbar: c("statusbar"),
        hint_icon: c("hint-icon"),
        hint_text: c("hint-text"),
        osd_text: c("osd-text"),
        osd_hint: c("osd-hint"),
        osd_shadow: c("osd-shadow"),
        osd_bg: c("osd-bg"),
        hud_bg: c("hud-bg"),
        hud_foreground: c("hud-foreground"),
        hud_muted: c("hud-muted"),
        icon: c("icon"),
        icon_muted: c("icon-muted"),
        tile_border: c("tile-border"),
        tile_selected: c("tile-selected"),
        debug: c("debug"),
        overlay: c("overlay"),
        scrollbar: c("scrollbar"),
        scrollbar_hover: c("scrollbar-hover"),
        success: c("success"),
        warning: c("warning"),
        radius: theme.radius.0,
        radius_sm: theme.number("radius-sm").unwrap_or(4.0),
        radius_lg: theme.number("radius-lg").unwrap_or(8.0),
        radius_xl: theme.number("radius-xl").unwrap_or(12.0),
    }
}

/// The corner radius of controls and popups, in points.
pub fn radius() -> Points {
    px(tokens().radius)
}

/// The radius of small parts (check boxes, badges, small controls).
pub fn radius_sm() -> Points {
    px(tokens().radius_sm)
}

/// The radius of containers that hold controls.
pub fn radius_lg() -> Points {
    px(tokens().radius_lg)
}

/// The radius of dialogs and large floating panels.
pub fn radius_xl() -> Points {
    px(tokens().radius_xl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_base::Theme;

    /// Every colour token the controls read must exist in theme.json; a typo
    /// silently falls back to the wrong colour at run time, so the test lists
    /// them by name.
    const COLOR_TOKENS: &[&str] = &[
        "background",
        "foreground",
        "card",
        "card-foreground",
        "popover",
        "popover-foreground",
        "primary",
        "primary-foreground",
        "primary-hover",
        "primary-active",
        "secondary",
        "secondary-foreground",
        "secondary-hover",
        "secondary-active",
        "muted",
        "muted-foreground",
        "accent",
        "accent-foreground",
        "destructive",
        "destructive-foreground",
        "destructive-hover",
        "destructive-active",
        "danger",
        "border",
        "input",
        "ring",
        "selection",
        "accent-2",
        "canvas",
        "header",
        "toolbar",
        "statusbar",
        "hint-icon",
        "hint-text",
        "osd-text",
        "osd-hint",
        "osd-shadow",
        "osd-bg",
        "hud-bg",
        "hud-foreground",
        "hud-muted",
        "icon",
        "icon-muted",
        "tile-border",
        "tile-selected",
        "debug",
        "overlay",
        "scrollbar",
        "scrollbar-hover",
        "success",
        "warning",
    ];

    #[test]
    fn theme_file_parses_without_left_out_tokens() {
        let (theme, ignored) = Theme::from_json_lenient(THEME_JSON).expect("theme.json is valid");
        assert!(
            ignored.is_empty(),
            "theme.json entries left out: {ignored:?}"
        );
        assert_eq!(theme.radius, px(6.0));
        assert!((theme.number("radius-sm").unwrap() - 4.0).abs() < 1e-4);
        assert!((theme.number("radius-lg").unwrap() - 8.0).abs() < 1e-4);
        assert!((theme.number("radius-xl").unwrap() - 12.0).abs() < 1e-4);
    }

    #[test]
    fn every_semantic_colour_role_is_defined_in_light_and_dark() {
        let theme = Theme::from_json(THEME_JSON).expect("theme.json is valid");
        for name in COLOR_TOKENS {
            theme
                .color(name)
                .unwrap_or_else(|| panic!("theme.json is missing colour token {name}"));
        }
        // The surfaces and foregrounds flip between appearances (on-colour
        // tokens such as primary-foreground may be white in both).
        for name in [
            "background",
            "foreground",
            "card",
            "popover",
            "primary",
            "muted",
            "muted-foreground",
            "accent",
            "destructive",
            "danger",
            "border",
            "input",
            "ring",
            "canvas",
            "osd-text",
            "osd-shadow",
            "hud-bg",
        ] {
            let color = theme.color(name).expect("listed token");
            assert_ne!(
                color.light, color.dark,
                "{name} must differ between light and dark"
            );
        }
    }

    #[test]
    fn scheme_maps_to_nsh_appearance() {
        assert_eq!(Scheme::Dark.appearance(), NshAppearance::Dark);
        assert_eq!(Scheme::Light.appearance(), NshAppearance::Light);
        assert_eq!(Scheme::DarkGray.appearance(), NshAppearance::Dark);
        assert_eq!(Scheme::System.appearance(), NshAppearance::System);
        assert_eq!(Scheme::default(), Scheme::Dark);
        assert!(Scheme::Dark.is_dark() && Scheme::DarkGray.is_dark());
        assert!(!Scheme::Light.is_dark());
        for scheme in [Scheme::Dark, Scheme::Light, Scheme::DarkGray, Scheme::System] {
            assert_eq!(Scheme::parse(scheme.as_str()), scheme);
        }
        assert_eq!(Scheme::parse("dark-gray"), Scheme::DarkGray);
        assert_eq!(Scheme::parse("nonsense"), Scheme::Dark);
    }

    #[test]
    fn theme_json_is_the_default_dark_appearance() {
        // theme.json is the flash-free first frame: it must equal what
        // apply_appearance(Appearance::default()) computes.
        let base = Theme::from_json(THEME_JSON).expect("theme.json is valid");
        let built = build_theme(&Appearance::default(), base_theme());
        for name in COLOR_TOKENS {
            let a = base.color(name).unwrap_or_else(|| panic!("theme.json lacks {name}"));
            let b = built.color(name).unwrap_or_else(|| panic!("built theme lacks {name}"));
            assert_eq!(a, b, "token {name} differs between theme.json and default appearance");
        }
    }

    #[test]
    fn build_theme_applies_appearance_over_the_base_theme() {
        let base = base_theme().clone();
        let appearance = Appearance {
            scheme: Scheme::DarkGray,
            accent: Accent::Rose,
            custom_hex: "#e11d48".to_string(),
            style: ColorStyle::Ambient,
            backdrop: WindowBackdrop::Window,
            system_accent_hex: Some("#1179be".to_string()),
            font_family: Some("Consolas".to_string()),
        };
        let theme = build_theme(&appearance, &base);
        assert_eq!(theme.font("font-sans").as_deref(), Some("Consolas"));
        // Geometry is kept from the base theme.
        assert_eq!(theme.radius, base.radius);
        // Translucent surface over a backdrop, dark-gray surfaces tinted by rose.
        let bg = theme.background;
        assert!(bg.dark.a < 0.99, "background should be translucent over Mica");
        assert!(bg.light.a < 0.99);
        let dark = theme.color("primary").unwrap().dark;
        assert_eq!(
            dark.to_hex().to_lowercase(),
            crate::appearance::build_palette(
                Scheme::DarkGray,
                Accent::Rose,
                None,
                None,
                ColorStyle::Ambient,
                false
            )
            .1
            .get("primary")
            .unwrap()
            .to_lowercase()
        );
        // Font-only change keeps the palette.
        let mut other = appearance.clone();
        other.font_family = None;
        let plain = build_theme(&other, &base);
        assert_eq!(plain.font("font-sans"), None);
        assert_eq!(plain.primary, theme.primary);
        // Every token is present.
        for name in COLOR_TOKENS {
            assert!(theme.color(name).is_some(), "missing {name}");
        }
    }
}
