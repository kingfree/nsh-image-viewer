// SPDX-License-Identifier: GPL-3.0-only
//! Appearance preferences and palette math: theme preference (system / light /
//! dark / dark gray), accent color (system / presets / custom hex), color style
//! (vibrant / ambient / soft / monochrome), window backdrop and typography
//! preferences.
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! `src/ui/themes.ts` (`buildExplorerTheme`, accent presets, custom accent
//! derivation, surface tinting, monochrome palette, hex normalization) and
//! `src/ui/typography.ts` (font size presets and normalization), mapped onto
//! Simple Image Viewer's semantic token names (`background`, `card`, `muted`,
//! `accent`, `ring`, `accent-2`, viewer roles ...).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use nsh_base::Theme;
use nsh_core::color::Hsla;
use nsh_core::element::AdaptiveColor;

use crate::theme::Scheme;

/// Default custom accent (`#0067c0`, Windows blue).
pub const DEFAULT_CUSTOM_ACCENT_HEX: &str = "#0067c0";

/// Default interface font size in points (NSH `text-sm` at scale 1.0).
pub const DEFAULT_FONT_SIZE: f32 = 14.0;
/// Smallest preset font size in points (and the − stepper bound).
pub const MIN_FONT_SIZE: f32 = 12.0;
/// Largest preset font size in points (and the + stepper bound).
pub const MAX_FONT_SIZE: f32 = 18.0;
/// Largest accepted persisted interface size in points (older settings allowed
/// 12–32) — applied as a scale relative to [DEFAULT_FONT_SIZE].
pub const MAX_UI_FONT_SIZE: f32 = 32.0;
/// Font size presets offered by the Font & size section.
pub const FONT_SIZE_PRESETS: [u32; 6] = [12, 13, 14, 15, 16, 18];

/// The color styles: how the accent blends into surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorStyle {
    /// Clean neutral surfaces with vivid, high-clarity accent tokens.
    #[default]
    Vibrant,
    /// Accent tint infused softly across surfaces, toolbar and borders.
    Ambient,
    /// Muted, low-glare accents with gentle tonal warmth.
    Soft,
    /// Pure minimalist grayscale with monochrome highlights.
    Monochrome,
}

impl ColorStyle {
    /// Every style in display order.
    pub const ALL: [ColorStyle; 4] = [
        ColorStyle::Vibrant,
        ColorStyle::Ambient,
        ColorStyle::Soft,
        ColorStyle::Monochrome,
    ];

    /// The persisted value (`vibrant` / `ambient` / `soft` / `monochrome`).
    pub fn as_str(self) -> &'static str {
        match self {
            ColorStyle::Vibrant => "vibrant",
            ColorStyle::Ambient => "ambient",
            ColorStyle::Soft => "soft",
            ColorStyle::Monochrome => "monochrome",
        }
    }

    /// Parses a persisted value (unknown values become [ColorStyle::Vibrant]).
    pub fn parse(value: &str) -> ColorStyle {
        match value.trim().to_ascii_lowercase().as_str() {
            "ambient" => ColorStyle::Ambient,
            "soft" => ColorStyle::Soft,
            "monochrome" => ColorStyle::Monochrome,
            _ => ColorStyle::Vibrant,
        }
    }

    /// Whether `value` is a known persisted style.
    pub fn is_valid(value: &str) -> bool {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "vibrant" | "ambient" | "soft" | "monochrome"
        )
    }
}

/// The accent color preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Accent {
    /// Follow the Windows accent color (falls back to blue when unknown).
    #[default]
    System,
    Blue,
    Purple,
    Green,
    Orange,
    Rose,
    Slate,
    /// A custom `#rrggbb` color picked by the user.
    Custom,
}

impl Accent {
    /// Every accent choice in display order (the presets follow [Accent::System]).
    pub const ALL: [Accent; 8] = [
        Accent::System,
        Accent::Blue,
        Accent::Purple,
        Accent::Green,
        Accent::Orange,
        Accent::Rose,
        Accent::Slate,
        Accent::Custom,
    ];

    /// The six preset accents (no system / custom).
    pub const PRESETS: [Accent; 6] = [
        Accent::Blue,
        Accent::Purple,
        Accent::Green,
        Accent::Orange,
        Accent::Rose,
        Accent::Slate,
    ];

    /// The persisted value (`system` / `blue` / ... / `custom`).
    pub fn as_str(self) -> &'static str {
        match self {
            Accent::System => "system",
            Accent::Blue => "blue",
            Accent::Purple => "purple",
            Accent::Green => "green",
            Accent::Orange => "orange",
            Accent::Rose => "rose",
            Accent::Slate => "slate",
            Accent::Custom => "custom",
        }
    }

    /// Parses a persisted value; unknown values fall back to [Accent::System].
    pub fn parse(value: &str) -> Accent {
        match value.trim().to_ascii_lowercase().as_str() {
            "blue" => Accent::Blue,
            "purple" => Accent::Purple,
            "green" => Accent::Green,
            "orange" => Accent::Orange,
            "rose" => Accent::Rose,
            "slate" => Accent::Slate,
            "custom" => Accent::Custom,
            _ => Accent::System,
        }
    }

    /// Whether `value` names an accent.
    pub fn is_valid(value: &str) -> bool {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "system" | "blue" | "purple" | "green" | "orange" | "rose" | "slate" | "custom"
        )
    }
}

/// The window material behind the app shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WindowBackdrop {
    /// Solid window background (no system material).
    #[default]
    None,
    /// Mica: the desktop wallpaper tinted as a window background.
    Window,
    /// Mica Alt: the stronger tabbed/sidebar variant.
    Sidebar,
    /// Acrylic: a frosted blur of what is behind the window.
    Popover,
}

impl WindowBackdrop {
    /// Every backdrop choice in display order (Mica, Mica Alt, Acrylic, Solid).
    pub const ALL: [WindowBackdrop; 4] = [
        WindowBackdrop::Window,
        WindowBackdrop::Sidebar,
        WindowBackdrop::Popover,
        WindowBackdrop::None,
    ];

    /// The persisted value (`none` / `window` / `sidebar` / `popover`).
    pub fn as_str(self) -> &'static str {
        match self {
            WindowBackdrop::None => "none",
            WindowBackdrop::Window => "window",
            WindowBackdrop::Sidebar => "sidebar",
            WindowBackdrop::Popover => "popover",
        }
    }

    /// Parses a persisted value; unknown values become [WindowBackdrop::None].
    pub fn parse(value: &str) -> WindowBackdrop {
        match value.trim().to_ascii_lowercase().as_str() {
            "window" => WindowBackdrop::Window,
            "sidebar" => WindowBackdrop::Sidebar,
            "popover" => WindowBackdrop::Popover,
            _ => WindowBackdrop::None,
        }
    }

    /// Whether the material shows through translucent shell surfaces.
    pub fn is_translucent(self) -> bool {
        self != WindowBackdrop::None
    }
}

/// The font size preference: follow the system text scale, or a point size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FontSize {
    /// The preset size in points (12–32 applied; 12–18 stepped).
    Px(f32),
    /// Follow the OS text scale (NSH `set_font_scale(None)`).
    System,
}

impl Default for FontSize {
    fn default() -> Self {
        FontSize::Px(DEFAULT_FONT_SIZE)
    }
}

impl FontSize {
    /// From persisted settings (`font_size` + `font_size_follow_system`).
    pub fn from_settings(font_size: f32, follow_system: bool) -> FontSize {
        if follow_system || !font_size.is_finite() || font_size <= 0.0 {
            FontSize::System
        } else {
            FontSize::Px(font_size)
        }
    }

    /// The numeric preset size this preference shows (rounded and held to
    /// 12–18 for the stepper; 14 while following the system).
    pub fn numeric(self, current_scale: f32) -> u32 {
        let px = match self {
            FontSize::System => DEFAULT_FONT_SIZE * current_scale,
            FontSize::Px(px) => px,
        };
        clamp_preset_size(px) as u32
    }
}

/// Rounds a point size to a stepper value in the VeloFiles preset range 12–18.
pub fn clamp_preset_size(size: f32) -> f32 {
    if !size.is_finite() {
        return DEFAULT_FONT_SIZE;
    }
    size.round().clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
}

/// Holds an applied size to the supported range 12–32 px (older persisted
/// settings could be up to 32); non-finite values become the default 14.
pub fn clamp_ui_size(size: f32) -> f32 {
    if !size.is_finite() || size <= 0.0 {
        DEFAULT_FONT_SIZE
    } else {
        size.clamp(MIN_FONT_SIZE, MAX_UI_FONT_SIZE)
    }
}

/// The font scale for a preference (relative to the 14 pt default), or `None`
/// to follow the system text size.
pub fn font_scale_for(pref: FontSize) -> Option<f32> {
    match pref {
        FontSize::System => None,
        FontSize::Px(px) => Some(clamp_ui_size(px) / DEFAULT_FONT_SIZE),
    }
}

/// Everything the appearance runtime needs to build the design tokens.
#[derive(Debug, Clone, PartialEq)]
pub struct Appearance {
    /// Theme preference: system (follow OS) / light / dark / dark gray.
    pub scheme: Scheme,
    /// Accent color source.
    pub accent: Accent,
    /// Custom accent `#rrggbb` (used when `accent == Custom`).
    pub custom_hex: String,
    /// Color style.
    pub style: ColorStyle,
    /// Window material behind the shell; translucent surfaces for any
    /// non-[WindowBackdrop::None] value.
    pub backdrop: WindowBackdrop,
    /// The Windows accent color `#rrggbb` when known (read from the registry
    /// on a worker); `None` falls back to the blue preset.
    pub system_accent_hex: Option<String>,
    /// `font-sans` override; `None` keeps the platform UI font.
    pub font_family: Option<String>,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            scheme: Scheme::Dark,
            accent: Accent::System,
            custom_hex: DEFAULT_CUSTOM_ACCENT_HEX.to_string(),
            style: ColorStyle::Vibrant,
            backdrop: WindowBackdrop::None,
            system_accent_hex: None,
            font_family: None,
        }
    }
}

impl Appearance {
    /// Whether translucent shell surfaces are active.
    pub fn is_translucent(&self) -> bool {
        self.backdrop.is_translucent()
    }
}

/// Every colour token the appearance palette sets (the same names as
/// `theme.json`).
pub const TOKEN_NAMES: [&str; 51] = [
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

// ---------------------------------------------------------------------------
// Base palettes (VeloFiles BASE_LIGHT / BASE_DARK / DARK_GRAY_SURFACE mapped
// onto our token names; the viewer-only roles pick values that sit with them).
// ---------------------------------------------------------------------------

type Map = BTreeMap<&'static str, String>;

fn map_of(entries: &[(&'static str, &'static str)]) -> Map {
    entries
        .iter()
        .map(|(k, v)| (*k, (*v).to_string()))
        .collect()
}

const LIGHT_BASE: &[(&str, &str)] = &[
    ("background", "#f3f3f3"),
    ("foreground", "#1b1b1b"),
    ("card", "#ffffff"),
    ("card-foreground", "#1b1b1b"),
    ("popover", "#fcfcfc"),
    ("popover-foreground", "#1b1b1b"),
    ("primary", "#0067c0"),
    ("primary-foreground", "#ffffff"),
    ("secondary", "#eaeaea"),
    ("secondary-foreground", "#1b1b1b"),
    ("muted", "#e8e8e8"),
    ("muted-foreground", "#5d5d5d"),
    ("accent", "#e3eef9"),
    ("accent-foreground", "#1b1b1b"),
    ("destructive", "#c42b1c"),
    ("destructive-foreground", "#ffffff"),
    ("border", "#e0e0e0"),
    ("input", "#d6d6d6"),
    ("ring", "#0067c0"),
    ("accent-2", "#0f766e"),
    ("header", "#f3f3f3"),
    ("toolbar", "#e5e5e5"),
    ("statusbar", "#eaeaea"),
    ("hint-icon", "#d6d6d6"),
    ("hint-text", "#7a7a7a"),
    ("osd-shadow", "rgba(255, 255, 255, 0.90)"),
    ("osd-bg", "rgba(252, 252, 252, 0.78)"),
    ("hud-bg", "rgba(252, 252, 252, 0.92)"),
    ("icon", "#3b4252"),
    ("icon-muted", "#7c828d"),
    ("debug", "#b45309"),
    ("overlay", "rgba(0, 0, 0, 0.32)"),
    ("scrollbar", "rgba(27, 27, 27, 0.20)"),
    ("scrollbar-hover", "rgba(27, 27, 27, 0.38)"),
    ("success", "#0f7b0f"),
    ("warning", "#9d5d00"),
];

const DARK_BASE: &[(&str, &str)] = &[
    ("background", "#1c1c1c"),
    ("foreground", "#f3f3f3"),
    ("card", "#232323"),
    ("card-foreground", "#f3f3f3"),
    ("popover", "#2b2b2b"),
    ("popover-foreground", "#f3f3f3"),
    ("primary", "#60cdff"),
    ("primary-foreground", "#000000"),
    ("secondary", "#2f2f2f"),
    ("secondary-foreground", "#f3f3f3"),
    ("muted", "#2d2d2d"),
    ("muted-foreground", "#a1a1a1"),
    ("accent", "#283a4a"),
    ("accent-foreground", "#f3f3f3"),
    ("destructive", "#ff6b6b"),
    ("destructive-foreground", "#1a0909"),
    ("border", "#333333"),
    ("input", "#3d3d3d"),
    ("ring", "#60cdff"),
    ("accent-2", "#2dd4bf"),
    ("header", "#1c1c1c"),
    ("toolbar", "#2c2c2c"),
    ("statusbar", "#242424"),
    ("hint-icon", "#3a3a3a"),
    ("hint-text", "#8f8f8f"),
    ("osd-shadow", "rgba(0, 0, 0, 0.85)"),
    ("osd-bg", "rgba(28, 28, 28, 0.62)"),
    ("hud-bg", "rgba(35, 35, 35, 0.90)"),
    ("icon", "#d6d6d6"),
    ("icon-muted", "#808080"),
    ("debug", "#f5be4f"),
    ("overlay", "rgba(0, 0, 0, 0.60)"),
    ("scrollbar", "rgba(255, 255, 255, 0.22)"),
    ("scrollbar-hover", "rgba(255, 255, 255, 0.40)"),
    ("success", "#6ccb5f"),
    ("warning", "#fce100"),
];

/// Arke-inspired softer slate-gray dark surfaces (VeloFiles DARK_GRAY_SURFACE).
const DARK_GRAY_SURFACE: &[(&str, &str)] = &[
    ("background", "#26282c"),
    ("foreground", "#f0f2f5"),
    ("card", "#2f3237"),
    ("card-foreground", "#f0f2f5"),
    ("popover", "#383c42"),
    ("popover-foreground", "#f0f2f5"),
    ("secondary", "#3b3f46"),
    ("secondary-foreground", "#f0f2f5"),
    ("muted", "#363a40"),
    ("muted-foreground", "#adb3bc"),
    ("border", "#434850"),
    ("input", "#4d525b"),
    ("header", "#26282c"),
    ("toolbar", "#373b42"),
    ("statusbar", "#2b2d32"),
    ("hint-icon", "#464b53"),
    ("hint-text", "#9aa1ab"),
    ("osd-bg", "rgba(38, 40, 44, 0.62)"),
    ("hud-bg", "rgba(47, 50, 55, 0.90)"),
    ("icon", "#d0d5dc"),
    ("icon-muted", "#8f96a1"),
];

/// Accent preset: swatches and the tokens it overrides in each appearance.
pub struct AccentPreset {
    /// Which preset this is.
    pub accent: Accent,
    /// Swatch shown in light appearance.
    pub swatch_light: &'static str,
    /// Swatch shown in dark appearance.
    pub swatch_dark: &'static str,
    light: &'static [(&'static str, &'static str)],
    dark: &'static [(&'static str, &'static str)],
}

const PRESET_BLUE: AccentPreset = AccentPreset {
    accent: Accent::Blue,
    swatch_light: "#0067c0",
    swatch_dark: "#60cdff",
    light: &[
        ("primary", "#0067c0"),
        ("primary-foreground", "#ffffff"),
        ("accent", "#e3eef9"),
        ("ring", "#0067c0"),
    ],
    dark: &[
        ("primary", "#60cdff"),
        ("primary-foreground", "#000000"),
        ("accent", "#283a4a"),
        ("ring", "#60cdff"),
    ],
};

const PRESET_PURPLE: AccentPreset = AccentPreset {
    accent: Accent::Purple,
    swatch_light: "#6d28d9",
    swatch_dark: "#a78bfa",
    light: &[
        ("primary", "#6d28d9"),
        ("primary-foreground", "#ffffff"),
        ("accent", "#ede9fe"),
        ("ring", "#6d28d9"),
    ],
    dark: &[
        ("primary", "#a78bfa"),
        ("primary-foreground", "#0f0a1a"),
        ("accent", "#352c4a"),
        ("ring", "#a78bfa"),
    ],
};

const PRESET_GREEN: AccentPreset = AccentPreset {
    accent: Accent::Green,
    swatch_light: "#15803d",
    swatch_dark: "#4ade80",
    light: &[
        ("primary", "#15803d"),
        ("primary-foreground", "#ffffff"),
        ("accent", "#dcfce7"),
        ("ring", "#15803d"),
    ],
    dark: &[
        ("primary", "#4ade80"),
        ("primary-foreground", "#052e16"),
        ("accent", "#1f3b2c"),
        ("ring", "#4ade80"),
    ],
};

const PRESET_ORANGE: AccentPreset = AccentPreset {
    accent: Accent::Orange,
    swatch_light: "#c2410c",
    swatch_dark: "#fb923c",
    light: &[
        ("primary", "#c2410c"),
        ("primary-foreground", "#ffffff"),
        ("accent", "#ffedd5"),
        ("ring", "#c2410c"),
    ],
    dark: &[
        ("primary", "#fb923c"),
        ("primary-foreground", "#1c0d04"),
        ("accent", "#452e20"),
        ("ring", "#fb923c"),
    ],
};

const PRESET_ROSE: AccentPreset = AccentPreset {
    accent: Accent::Rose,
    swatch_light: "#be123c",
    swatch_dark: "#fb7185",
    light: &[
        ("primary", "#be123c"),
        ("primary-foreground", "#ffffff"),
        ("accent", "#ffe4e6"),
        ("ring", "#be123c"),
    ],
    dark: &[
        ("primary", "#fb7185"),
        ("primary-foreground", "#1f080d"),
        ("accent", "#45262e"),
        ("ring", "#fb7185"),
    ],
};

const PRESET_SLATE: AccentPreset = AccentPreset {
    accent: Accent::Slate,
    swatch_light: "#334155",
    swatch_dark: "#cbd5e1",
    light: &[
        ("primary", "#334155"),
        ("primary-foreground", "#ffffff"),
        ("accent", "#e2e8f0"),
        ("ring", "#334155"),
    ],
    dark: &[
        ("primary", "#cbd5e1"),
        ("primary-foreground", "#0f172a"),
        ("accent", "#363e49"),
        ("ring", "#cbd5e1"),
    ],
};

/// Every accent preset, in display order.
pub const ACCENT_PRESETS: [&AccentPreset; 6] = [
    &PRESET_BLUE,
    &PRESET_PURPLE,
    &PRESET_GREEN,
    &PRESET_ORANGE,
    &PRESET_ROSE,
    &PRESET_SLATE,
];

fn preset_of(accent: Accent) -> Option<&'static AccentPreset> {
    ACCENT_PRESETS.iter().copied().find(|p| p.accent == accent)
}

/// VeloFiles' MONOCHROME_ACCENT: grayscale highlights whatever the accent.
const MONOCHROME_LIGHT: &[(&str, &str)] = &[
    ("primary", "#18181b"),
    ("primary-foreground", "#ffffff"),
    ("accent", "#e4e4e7"),
    ("accent-foreground", "#18181b"),
    ("ring", "#27272a"),
];
const MONOCHROME_DARK: &[(&str, &str)] = &[
    ("primary", "#f4f4f5"),
    ("primary-foreground", "#09090b"),
    ("accent", "#323236"),
    ("accent-foreground", "#f4f4f5"),
    ("ring", "#e4e4e7"),
];

/// Surface tinting tables for Ambient and Soft (VeloFiles' tintLightSurfaces /
/// tintDarkSurfaces mapped onto our token names: their `sidebar` is our
/// `header` and their `sidebar-accent` is our `toolbar`).
const TINT_LIGHT: &[(&str, f64)] = &[
    ("background", 0.085),
    ("header", 0.105),
    ("card", 0.035),
    ("popover", 0.045),
    ("secondary", 0.12),
    ("muted", 0.11),
    ("muted-foreground", 0.06),
    ("toolbar", 0.14),
    ("border", 0.16),
    ("input", 0.16),
];
const TINT_DARK: &[(&str, f64)] = &[
    ("background", 0.105),
    ("header", 0.125),
    ("card", 0.095),
    ("popover", 0.115),
    ("secondary", 0.145),
    ("muted", 0.125),
    ("muted-foreground", 0.08),
    ("toolbar", 0.16),
    ("border", 0.19),
    ("input", 0.19),
];

/// Shell surface tokens that become translucent over a Mica / Acrylic backdrop.
/// `canvas` is the image area behind the photo (Windows Photos-style frosted
/// translucency); it is slightly clearer than the shell so the material shows.
const BACKDROP_ALPHA: &[(&str, f64)] = &[
    ("background", 0.72),
    ("card", 0.84),
    ("popover", 0.96),
    ("header", 0.55),
    ("toolbar", 0.66),
    ("statusbar", 0.60),
    ("muted", 0.62),
    ("secondary", 0.70),
    ("canvas", 0.62),
];

// ---------------------------------------------------------------------------
// Color math (verbatim port of VeloFiles' helpers; f64 like JS numbers).
// ---------------------------------------------------------------------------

/// Validates and normalizes `#RGB` / `#RRGGBB` to lowercase `#rrggbb`.
pub fn normalize_hex_color(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.first() != Some(&b'#') {
        return None;
    }
    let hex = &trimmed[1..];
    if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = String::from("#");
        for ch in hex.chars() {
            let lower = ch.to_ascii_lowercase();
            out.push(lower);
            out.push(lower);
        }
        return Some(out);
    }
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(format!("#{}", hex.to_ascii_lowercase()));
    }
    None
}

fn hex_to_rgb(hex: &str) -> (f64, f64, f64) {
    let n = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0);
    (
        ((n >> 16) & 255) as f64,
        ((n >> 8) & 255) as f64,
        (n & 255) as f64,
    )
}

fn rgb_to_hex(r: f64, g: f64, b: f64) -> String {
    let clamp = |v: f64| v.round().clamp(0.0, 255.0) as u32;
    format!("#{:02x}{:02x}{:02x}", clamp(r), clamp(g), clamp(b))
}

fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let (rn, gn, bn) = (r / 255.0, g / 255.0, b / 255.0);
    let max = rn.max(gn).max(bn);
    let min = rn.min(gn).min(bn);
    let l = (max + min) / 2.0;
    if max == min {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == rn {
        (gn - bn) / d + if gn < bn { 6.0 } else { 0.0 }
    } else if max == gn {
        (bn - rn) / d + 2.0
    } else {
        (rn - gn) / d + 4.0
    };
    (h / 6.0, s, l)
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    if s == 0.0 {
        let v = (l * 255.0).round();
        return (v, v, v);
    }
    let hue2rgb = |p: f64, q: f64, mut t: f64| -> f64 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 1.0 / 2.0 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    (
        (hue2rgb(p, q, h + 1.0 / 3.0) * 255.0).round(),
        (hue2rgb(p, q, h) * 255.0).round(),
        (hue2rgb(p, q, h - 1.0 / 3.0) * 255.0).round(),
    )
}

fn relative_luminance(r: f64, g: f64, b: f64) -> f64 {
    let lin = |c: f64| {
        let v = c / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

fn contrast_ratio(lum_a: f64, lum_b: f64) -> f64 {
    let hi = lum_a.max(lum_b);
    let lo = lum_a.min(lum_b);
    (hi + 0.05) / (lo + 0.05)
}

fn pick_contrasting_foreground(hex: &str, dark_text: &str, light_text: &str) -> String {
    let (r, g, b) = hex_to_rgb(hex);
    let lum = relative_luminance(r, g, b);
    let (dr, dg, db) = hex_to_rgb(dark_text);
    let (lr, lg, lb) = hex_to_rgb(light_text);
    let dark_lum = relative_luminance(dr, dg, db);
    let light_lum = relative_luminance(lr, lg, lb);
    if contrast_ratio(lum, light_lum) >= contrast_ratio(lum, dark_lum) {
        light_text.to_string()
    } else {
        dark_text.to_string()
    }
}

fn mix_hex(base_hex: &str, tint_hex: &str, ratio: f64) -> String {
    let (br, bg, bb) = hex_to_rgb(base_hex);
    let (tr, tg, tb) = hex_to_rgb(tint_hex);
    rgb_to_hex(
        br + (tr - br) * ratio,
        bg + (tg - bg) * ratio,
        bb + (tb - bb) * ratio,
    )
}

fn fmt_alpha(a: f64) -> String {
    let s = format!("{a:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

fn with_alpha(hex: &str, alpha: f64) -> String {
    let (r, g, b) = hex_to_rgb(hex);
    format!(
        "rgba({}, {}, {}, {})",
        r.round() as i64,
        g.round() as i64,
        b.round() as i64,
        fmt_alpha(alpha)
    )
}

/// Derived accent tokens for a light and a dark appearance.
#[derive(Debug, Clone, PartialEq)]
pub struct DerivedAccentPalette {
    /// Swatch shown in light appearance.
    pub swatch_light: String,
    /// Swatch shown in dark appearance.
    pub swatch_dark: String,
    /// Light-appearance overrides.
    pub light: Map,
    /// Dark-appearance overrides.
    pub dark: Map,
}

/// Derives WCAG-friendly light and dark accent tokens from a `#rrggbb` accent
/// color (VeloFiles `deriveAccentPaletteFromHex`): darkens bright colors for
/// light surfaces and lightens deep colors for dark surfaces.
pub fn derive_accent_palette_from_hex(
    raw_hex: &str,
    dark_surface_base: &str,
) -> DerivedAccentPalette {
    let normalized = normalize_hex_color(raw_hex)
        .unwrap_or_else(|| ACCENT_PRESETS[0].swatch_light.to_string());
    let (r, g, b) = hex_to_rgb(&normalized);
    let (h, s, l) = rgb_to_hsl(r, g, b);
    let base_lum = relative_luminance(r, g, b);

    // Light surface primary: keep medium-dark colors, darken bright/yellow/cyan.
    let mut light_primary = normalized.clone();
    if base_lum > 0.24 || l > 0.46 {
        let mut target_l = l.min(0.42);
        for _ in 0..8 {
            let (cr, cg, cb) = hsl_to_rgb(h, s, target_l);
            light_primary = rgb_to_hex(cr, cg, cb);
            if contrast_ratio(relative_luminance(cr, cg, cb), 1.0) >= 4.5 || target_l <= 0.24 {
                break;
            }
            target_l -= 0.03;
        }
    }
    let light_primary_fg = pick_contrasting_foreground(&light_primary, "#111111", "#ffffff");
    let light_accent = mix_hex("#ffffff", &normalized, 0.14);

    // Dark surface primary: lighten deep colors so icons, links and rings pop.
    let mut dark_primary = normalized.clone();
    if base_lum < 0.28 || l < 0.62 {
        let mut target_l = l.max(0.66);
        let target_s = if s > 0.85 { 0.85 } else { s };
        for _ in 0..8 {
            let (cr, cg, cb) = hsl_to_rgb(h, target_s, target_l);
            dark_primary = rgb_to_hex(cr, cg, cb);
            if contrast_ratio(relative_luminance(cr, cg, cb), 0.015) >= 6.0 || target_l >= 0.82 {
                break;
            }
            target_l += 0.025;
        }
    }
    let dark_primary_fg = pick_contrasting_foreground(&dark_primary, "#000000", "#ffffff");
    let dark_accent = mix_hex(dark_surface_base, &normalized, 0.24);

    let mut light = Map::new();
    light.insert("primary", light_primary.clone());
    light.insert("primary-foreground", light_primary_fg);
    light.insert("accent", light_accent);
    light.insert("ring", light_primary.clone());
    let mut dark = Map::new();
    dark.insert("primary", dark_primary.clone());
    dark.insert("primary-foreground", dark_primary_fg);
    dark.insert("accent", dark_accent);
    dark.insert("ring", dark_primary.clone());

    DerivedAccentPalette {
        swatch_light: light_primary,
        swatch_dark: dark_primary,
        light,
        dark,
    }
}

fn soften_hex(raw_hex: &str) -> String {
    let normalized = normalize_hex_color(raw_hex)
        .unwrap_or_else(|| ACCENT_PRESETS[0].swatch_light.to_string());
    let (r, g, b) = hex_to_rgb(&normalized);
    let (h, s, l) = rgb_to_hsl(r, g, b);
    let soft_s = (s * 0.46).min(0.38);
    let soft_l = l.clamp(0.36, 0.56);
    let (sr, sg, sb) = hsl_to_rgb(h, soft_s, soft_l);
    rgb_to_hex(sr, sg, sb)
}

fn ambient_tint_seed(raw_hex: &str) -> String {
    let normalized = normalize_hex_color(raw_hex)
        .unwrap_or_else(|| ACCENT_PRESETS[0].swatch_light.to_string());
    let (r, g, b) = hex_to_rgb(&normalized);
    let (h, s, _) = rgb_to_hsl(r, g, b);
    // Clamp saturation and normalize lightness so neon / very dark colors
    // still give cohesive surface tints in both appearances.
    let clamped_s = s.clamp(0.12, 0.72);
    let (tr, tg, tb) = hsl_to_rgb(h, clamped_s, 0.5);
    rgb_to_hex(tr, tg, tb)
}

fn tint_surfaces(
    base: &Map,
    table: &[(&'static str, f64)],
    tint_hex: &str,
    strength: f64,
) -> Map {
    let mut out = base.clone();
    for (key, ratio) in table {
        if let Some(value) = base.get(key) {
            out.insert(key, mix_hex(value, tint_hex, ratio * strength));
        }
    }
    out
}

/// Resolves the raw `#rrggbb` seed for the selected accent source.
pub fn resolve_accent_seed_hex(
    accent: Accent,
    system_accent_hex: Option<&str>,
    custom_accent_hex: Option<&str>,
) -> String {
    match accent {
        Accent::System => normalize_hex_color(system_accent_hex.unwrap_or(""))
            .unwrap_or_else(|| ACCENT_PRESETS[0].swatch_light.to_string()),
        Accent::Custom => normalize_hex_color(custom_accent_hex.unwrap_or(""))
            .unwrap_or_else(|| DEFAULT_CUSTOM_ACCENT_HEX.to_string()),
        other => preset_of(other)
            .unwrap_or(&PRESET_BLUE)
            .swatch_light
            .to_string(),
    }
}

fn luminance_of(hex: &str) -> f64 {
    let (r, g, b) = hex_to_rgb(hex);
    relative_luminance(r, g, b)
}

/// Filled-control hover / pressed shades: light fills deepen, dark fills
/// brighten a touch then deepen.
fn hover_active(fill: &str) -> (String, String) {
    if luminance_of(fill) > 0.35 {
        (
            mix_hex(fill, "#ffffff", 0.14),
            mix_hex(fill, "#000000", 0.10),
        )
    } else {
        (
            mix_hex(fill, "#000000", 0.10),
            mix_hex(fill, "#000000", 0.20),
        )
    }
}

/// The palette for both appearances: `(light, dark)` token maps.
pub fn build_palette(
    scheme: Scheme,
    accent: Accent,
    system_accent_hex: Option<&str>,
    custom_accent_hex: Option<&str>,
    style: ColorStyle,
    translucent: bool,
) -> (Map, Map) {
    let mut dark_base_raw = map_of(DARK_BASE);
    if scheme == Scheme::DarkGray {
        for (k, v) in DARK_GRAY_SURFACE {
            dark_base_raw.insert(k, (*v).to_string());
        }
    }
    let seed_hex = resolve_accent_seed_hex(accent, system_accent_hex, custom_accent_hex);

    let mut light_base = map_of(LIGHT_BASE);
    let mut dark_base = dark_base_raw.clone();
    let mut palette_light = Map::new();
    let mut palette_dark = Map::new();

    match style {
        ColorStyle::Monochrome => {
            for (k, v) in MONOCHROME_LIGHT {
                palette_light.insert(k, (*v).to_string());
            }
            for (k, v) in MONOCHROME_DARK {
                palette_dark.insert(k, (*v).to_string());
            }
        }
        ColorStyle::Soft => {
            let soft_seed = soften_hex(&seed_hex);
            let tint = ambient_tint_seed(&soft_seed);
            light_base = tint_surfaces(&light_base, TINT_LIGHT, &tint, 0.35);
            dark_base = tint_surfaces(&dark_base_raw, TINT_DARK, &tint, 0.35);
            let derived = derive_accent_palette_from_hex(
                &soft_seed,
                dark_base.get("card").map(String::as_str).unwrap_or("#232323"),
            );
            palette_light = derived.light;
            palette_dark = derived.dark;
            let light_card = light_base.get("card").cloned().unwrap_or_default();
            let dark_card = dark_base.get("card").cloned().unwrap_or_default();
            palette_light.insert("accent", mix_hex(&light_card, &soft_seed, 0.11));
            palette_dark.insert("accent", mix_hex(&dark_card, &soft_seed, 0.18));
        }
        ColorStyle::Ambient => {
            let tint = ambient_tint_seed(&seed_hex);
            light_base = tint_surfaces(&light_base, TINT_LIGHT, &tint, 1.0);
            dark_base = tint_surfaces(&dark_base_raw, TINT_DARK, &tint, 1.0);
            let preset = if accent != Accent::System && accent != Accent::Custom {
                preset_of(accent)
            } else {
                None
            };
            let dark_card = dark_base.get("card").cloned().unwrap_or_default();
            if let Some(preset) = preset {
                for (k, v) in preset.light {
                    palette_light.insert(k, (*v).to_string());
                }
                for (k, v) in preset.dark {
                    palette_dark.insert(k, (*v).to_string());
                }
            } else {
                let derived = derive_accent_palette_from_hex(&seed_hex, &dark_card);
                palette_light = derived.light;
                palette_dark = derived.dark;
            }
            let light_card = light_base.get("card").cloned().unwrap_or_default();
            palette_light.insert("accent", mix_hex(&light_card, &seed_hex, 0.17));
            palette_dark.insert("accent", mix_hex(&dark_card, &seed_hex, 0.28));
        }
        ColorStyle::Vibrant => {
            let dark_surface = dark_base_raw
                .get("card")
                .cloned()
                .unwrap_or_else(|| "#232323".to_string());
            let derived = match accent {
                Accent::System => normalize_hex_color(system_accent_hex.unwrap_or(""))
                    .map(|hex| derive_accent_palette_from_hex(&hex, &dark_surface)),
                Accent::Custom => Some(derive_accent_palette_from_hex(
                    &normalize_hex_color(custom_accent_hex.unwrap_or(""))
                        .unwrap_or_else(|| DEFAULT_CUSTOM_ACCENT_HEX.to_string()),
                    &dark_surface,
                )),
                _ => None,
            };
            if let Some(derived) = derived {
                palette_light = derived.light;
                palette_dark = derived.dark;
            } else {
                let preset = preset_of(accent).unwrap_or(&PRESET_BLUE);
                for (k, v) in preset.light {
                    palette_light.insert(k, (*v).to_string());
                }
                for (k, v) in preset.dark {
                    palette_dark.insert(k, (*v).to_string());
                }
            }
        }
    }

    let light = finish_palette(&light_base, &palette_light, false, translucent);
    let dark = finish_palette(&dark_base, &palette_dark, true, translucent);
    (light, dark)
}

fn finish_palette(base: &Map, palette: &Map, dark: bool, translucent: bool) -> Map {
    let mut m = base.clone();
    for (k, v) in palette {
        m.insert(k, v.clone());
    }
    let get = |m: &Map, k: &str| m.get(k).cloned().unwrap_or_default();
    let destructive = get(&m, "destructive");
    m.insert(
        "danger",
        if dark {
            mix_hex(&destructive, "#ffffff", 0.28)
        } else {
            destructive.clone()
        },
    );
    let primary = get(&m, "primary");
    let (ph, pa) = hover_active(&primary);
    m.insert("primary-hover", ph);
    m.insert("primary-active", pa);
    let (dh, da) = hover_active(&destructive);
    m.insert("destructive-hover", dh);
    m.insert("destructive-active", da);
    let secondary = get(&m, "secondary");
    if dark {
        m.insert("secondary-hover", mix_hex(&secondary, "#ffffff", 0.06));
        m.insert("secondary-active", mix_hex(&secondary, "#ffffff", 0.12));
    } else {
        m.insert("secondary-hover", mix_hex(&secondary, "#000000", 0.04));
        m.insert("secondary-active", mix_hex(&secondary, "#000000", 0.08));
    }
    m.insert("selection", with_alpha(&primary, if dark { 0.35 } else { 0.22 }));
    let background = get(&m, "background");
    let foreground = get(&m, "foreground");
    let muted_fg = get(&m, "muted-foreground");
    let border = get(&m, "border");
    m.insert("canvas", background);
    m.insert("osd-text", foreground.clone());
    m.insert("osd-hint", muted_fg.clone());
    m.insert("hud-foreground", foreground);
    m.insert("hud-muted", muted_fg);
    m.insert("tile-border", border);
    let primary = get(&m, "primary");
    m.insert("tile-selected", primary);
    if translucent {
        for (key, alpha) in BACKDROP_ALPHA {
            let value = get(&m, key);
            m.insert(key, with_alpha(&value, *alpha));
        }
    }
    m
}

/// The light and dark token maps for `appearance` (see [build_palette]).
pub fn palette_for(appearance: &Appearance) -> (Map, Map) {
    build_palette(
        appearance.scheme,
        appearance.accent,
        appearance.system_accent_hex.as_deref(),
        Some(appearance.custom_hex.as_str()),
        appearance.style,
        appearance.is_translucent(),
    )
}

fn parse_color(value: &str) -> Option<Hsla> {
    value.parse::<Hsla>().ok()
}

fn adaptive(light: &str, dark: &str) -> Option<AdaptiveColor> {
    Some(AdaptiveColor {
        light: parse_color(light)?,
        dark: parse_color(dark)?,
    })
}

/// Builds the complete token theme for `appearance` on top of `base`
/// (geometry and any tokens not in [TOKEN_NAMES] come from `base`).
pub fn build_theme(appearance: &Appearance, base: &Theme) -> Theme {
    let (light, dark) = palette_for(appearance);
    let mut theme = base.clone();
    for name in TOKEN_NAMES {
        let (Some(l), Some(d)) = (light.get(name), dark.get(name)) else {
            continue;
        };
        if let Some(color) = adaptive(l, d) {
            theme.set_color(name, color);
        }
    }
    if let Some(family) = appearance
        .font_family
        .as_deref()
        .map(str::trim)
        .filter(|f| !f.is_empty())
    {
        theme.set_font("font-sans", family.to_string());
    }
    theme
}

/// The swatch color (adaptive light / dark) for an accent choice, as shown in
/// the accent picker.
pub fn accent_swatch(
    accent: Accent,
    custom_hex: &str,
    system_accent_hex: Option<&str>,
) -> AdaptiveColor {
    let preset_fallback = || {
        (
            PRESET_BLUE.swatch_light.to_string(),
            PRESET_BLUE.swatch_dark.to_string(),
        )
    };
    let (light, dark) = match accent {
        Accent::System => match normalize_hex_color(system_accent_hex.unwrap_or("")) {
            Some(hex) => {
                let p = derive_accent_palette_from_hex(&hex, "#232323");
                (p.swatch_light, p.swatch_dark)
            }
            None => preset_fallback(),
        },
        Accent::Custom => {
            let hex = normalize_hex_color(custom_hex)
                .unwrap_or_else(|| DEFAULT_CUSTOM_ACCENT_HEX.to_string());
            let p = derive_accent_palette_from_hex(&hex, "#232323");
            (p.swatch_light, p.swatch_dark)
        }
        other => {
            let p = preset_of(other).unwrap_or(&PRESET_BLUE);
            (p.swatch_light.to_string(), p.swatch_dark.to_string())
        }
    };
    adaptive(&light, &dark).unwrap_or(AdaptiveColor::TRANSPARENT)
}

/// The swatch for a color style card preview: `[background, accent, primary]`.
pub fn style_swatches(style: ColorStyle) -> [AdaptiveColor; 3] {
    let accent = match style {
        ColorStyle::Monochrome => Accent::System,
        _ => Accent::Blue,
    };
    let (l, d) = build_palette(Scheme::Dark, accent, None, None, style, false);
    let pick = |key: &str| -> AdaptiveColor {
        adaptive(
            l.get(key).map(String::as_str).unwrap_or("#000000"),
            d.get(key).map(String::as_str).unwrap_or("#000000"),
        )
        .unwrap_or(AdaptiveColor::TRANSPARENT)
    };
    [pick("background"), pick("accent"), pick("primary")]
}

/// The in-memory base theme parsed once from `theme.json`.
pub fn base_theme() -> &'static Theme {
    static BASE: LazyLock<Theme> = LazyLock::new(|| {
        Theme::from_json(crate::theme::THEME_JSON).expect("siv-ui theme.json is a valid theme")
    });
    &BASE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map_get<'a>(map: &'a Map, key: &str) -> &'a str {
        map.get(key)
            .unwrap_or_else(|| panic!("missing token {key}"))
            .as_str()
    }

    #[test]
    fn normalize_hex_handles_short_long_and_invalid() {
        assert_eq!(normalize_hex_color("#ABC").as_deref(), Some("#aabbcc"));
        assert_eq!(normalize_hex_color(" #0067C0 ").as_deref(), Some("#0067c0"));
        assert_eq!(normalize_hex_color("#fff").as_deref(), Some("#ffffff"));
        assert_eq!(normalize_hex_color("0067c0"), None);
        assert_eq!(normalize_hex_color("#12345"), None);
        assert_eq!(normalize_hex_color("#gggggg"), None);
        assert_eq!(normalize_hex_color(""), None);
    }

    #[test]
    fn persisted_values_parse_with_fallbacks() {
        assert_eq!(Accent::parse("purple"), Accent::Purple);
        assert_eq!(Accent::parse(" CUSTOM "), Accent::Custom);
        assert_eq!(Accent::parse("nonsense"), Accent::System);
        assert!(Accent::is_valid("rose"));
        assert!(!Accent::is_valid("pink"));
        assert_eq!(ColorStyle::parse("soft"), ColorStyle::Soft);
        assert_eq!(ColorStyle::parse("??"), ColorStyle::Vibrant);
        assert_eq!(WindowBackdrop::parse("sidebar"), WindowBackdrop::Sidebar);
        assert_eq!(WindowBackdrop::parse("mica"), WindowBackdrop::None);
        assert!(WindowBackdrop::Window.is_translucent());
        assert!(!WindowBackdrop::None.is_translucent());
        for a in Accent::ALL {
            assert_eq!(Accent::parse(a.as_str()), a);
        }
        for s in ColorStyle::ALL {
            assert_eq!(ColorStyle::parse(s.as_str()), s);
            assert!(ColorStyle::is_valid(s.as_str()));
        }
        for b in WindowBackdrop::ALL {
            assert_eq!(WindowBackdrop::parse(b.as_str()), b);
        }
    }

    #[test]
    fn font_size_presets_and_clamps_follow_typography_model() {
        assert_eq!(FONT_SIZE_PRESETS, [12, 13, 14, 15, 16, 18]);
        assert_eq!(DEFAULT_FONT_SIZE, 14.0);
        assert_eq!(clamp_preset_size(11.0), 12.0);
        assert_eq!(clamp_preset_size(13.6), 14.0);
        assert_eq!(clamp_preset_size(25.0), 18.0);
        assert_eq!(clamp_preset_size(f32::NAN), 14.0);
        assert_eq!(font_scale_for(FontSize::System), None);
        assert_eq!(font_scale_for(FontSize::Px(14.0)), Some(1.0));
        assert!((font_scale_for(FontSize::Px(18.0)).unwrap() - 18.0 / 14.0).abs() < 1e-6);
        // Older persisted values beyond the preset range still apply (to 32).
        assert!((font_scale_for(FontSize::Px(28.0)).unwrap() - 2.0).abs() < 1e-6);
        assert!((font_scale_for(FontSize::Px(60.0)).unwrap() - 32.0 / 14.0).abs() < 1e-6);
        assert_eq!(FontSize::from_settings(14.0, true), FontSize::System);
        assert_eq!(FontSize::from_settings(0.0, false), FontSize::System);
        assert_eq!(FontSize::from_settings(16.0, false), FontSize::Px(16.0));
        assert_eq!(FontSize::System.numeric(1.25), 18);
        assert_eq!(FontSize::Px(20.0).numeric(1.0), 18);
    }

    #[test]
    fn accent_seed_resolution() {
        assert_eq!(
            resolve_accent_seed_hex(Accent::System, Some("#1179BE"), None),
            "#1179be"
        );
        assert_eq!(
            resolve_accent_seed_hex(Accent::System, None, None),
            "#0067c0"
        );
        assert_eq!(
            resolve_accent_seed_hex(Accent::Custom, None, Some("#E11D48")),
            "#e11d48"
        );
        assert_eq!(
            resolve_accent_seed_hex(Accent::Custom, None, Some("bogus")),
            DEFAULT_CUSTOM_ACCENT_HEX
        );
        assert_eq!(
            resolve_accent_seed_hex(Accent::Purple, Some("#1179be"), None),
            "#6d28d9"
        );
    }

    #[test]
    fn derive_accent_palette_matches_velofiles_examples() {
        // A deep color stays itself in light and lightens for dark surfaces.
        let blue = derive_accent_palette_from_hex("#0067c0", "#232323");
        assert_eq!(map_get(&blue.light, "primary"), "#0067c0");
        assert_eq!(map_get(&blue.light, "primary-foreground"), "#ffffff");
        assert_eq!(map_get(&blue.dark, "primary-foreground"), "#000000");
        assert_eq!(map_get(&blue.dark, "ring"), map_get(&blue.dark, "primary"));
        assert_eq!(
            map_get(&blue.light, "accent"),
            mix_hex("#ffffff", "#0067c0", 0.14)
        );
        assert_eq!(
            map_get(&blue.dark, "accent"),
            mix_hex("#232323", "#0067c0", 0.24)
        );
        // A bright yellow is darkened for light surfaces.
        let yellow = derive_accent_palette_from_hex("#FFEB3B", "#232323");
        let lp = map_get(&yellow.light, "primary");
        assert_ne!(lp, "#ffeb3b");
        assert!(luminance_of(lp) < 0.25, "light primary {lp} should be darkened");
        assert_eq!(map_get(&yellow.light, "primary-foreground"), "#ffffff");
        assert_ne!(map_get(&yellow.dark, "primary"), "#ffeb3b");
        // Invalid hex falls back to the blue swatch.
        let fallback = derive_accent_palette_from_hex("nope", "#232323");
        assert_eq!(fallback.swatch_light, blue.swatch_light);
        // The dark surface base feeds the dark accent wash.
        let gray = derive_accent_palette_from_hex("#0067c0", "#2f3237");
        assert_eq!(
            map_get(&gray.dark, "accent"),
            mix_hex("#2f3237", "#0067c0", 0.24)
        );
    }

    #[test]
    fn derived_accents_keep_primary_text_readable() {
        for accent in Accent::PRESETS {
            for style in ColorStyle::ALL {
                let (light, dark) = build_palette(Scheme::Dark, accent, None, None, style, false);
                for (map, is_dark) in [(&light, false), (&dark, true)] {
                    let fg = parse_color(map_get(map, "primary-foreground")).unwrap();
                    let bg = parse_color(map_get(map, "primary")).unwrap();
                    let ratio = contrast_ratio(fg.luminance() as f64, bg.luminance() as f64);
                    assert!(
                        ratio >= 4.4,
                        "{accent:?} {style:?} dark={is_dark}: contrast {ratio:.2}"
                    );
                }
            }
        }
        for hex in [
            "#1179be", "#e11d48", "#ffeb3b", "#00ff00", "#111111", "#f97316", "#8b5cf6",
        ] {
            for style in [ColorStyle::Vibrant, ColorStyle::Ambient, ColorStyle::Soft] {
                let (light, dark) =
                    build_palette(Scheme::Dark, Accent::Custom, None, Some(hex), style, false);
                for (map, is_dark) in [(&light, false), (&dark, true)] {
                    let fg = parse_color(map_get(map, "primary-foreground")).unwrap();
                    let bg = parse_color(map_get(map, "primary")).unwrap();
                    assert!(
                        contrast_ratio(fg.luminance() as f64, bg.luminance() as f64) >= 4.4,
                        "{hex} {style:?} dark={is_dark}"
                    );
                }
            }
        }
    }

    #[test]
    fn vibrant_presets_and_monochrome_override_primary() {
        let (light, dark) =
            build_palette(Scheme::Dark, Accent::Blue, None, None, ColorStyle::Vibrant, false);
        assert_eq!(map_get(&dark, "primary"), "#60cdff");
        assert_eq!(map_get(&light, "primary"), "#0067c0");
        assert_eq!(map_get(&light, "background"), "#f3f3f3");
        assert_eq!(map_get(&dark, "background"), "#1c1c1c");

        let (_, purple_dark) =
            build_palette(Scheme::Dark, Accent::Purple, None, None, ColorStyle::Vibrant, false);
        assert_eq!(map_get(&purple_dark, "primary"), "#a78bfa");
        assert_eq!(map_get(&purple_dark, "accent"), "#352c4a");

        // Monochrome ignores accent and uses grayscale highlights.
        let (mono_light, mono_dark) = build_palette(
            Scheme::Dark,
            Accent::Rose,
            Some("#1179be"),
            Some("#e11d48"),
            ColorStyle::Monochrome,
            false,
        );
        assert_eq!(map_get(&mono_light, "primary"), "#18181b");
        assert_eq!(map_get(&mono_dark, "primary"), "#f4f4f5");
        assert_eq!(map_get(&mono_light, "accent-foreground"), "#18181b");
        assert_eq!(map_get(&mono_dark, "accent-foreground"), "#f4f4f5");
        assert_eq!(map_get(&mono_dark, "accent"), "#323236");
        assert_eq!(map_get(&mono_dark, "ring"), "#e4e4e7");
    }

    #[test]
    fn dark_gray_uses_the_softer_slate_surfaces() {
        let (light, dark) =
            build_palette(Scheme::DarkGray, Accent::Blue, None, None, ColorStyle::Vibrant, false);
        assert_eq!(map_get(&dark, "background"), "#26282c");
        assert_eq!(map_get(&dark, "card"), "#2f3237");
        assert_eq!(map_get(&dark, "popover"), "#383c42");
        assert_eq!(map_get(&dark, "border"), "#434850");
        assert_eq!(map_get(&dark, "header"), "#26282c");
        assert_eq!(map_get(&dark, "toolbar"), "#373b42");
        // The light half is the same light palette.
        let (plain_light, _) =
            build_palette(Scheme::Dark, Accent::Blue, None, None, ColorStyle::Vibrant, false);
        assert_eq!(light, plain_light);
        // Monochrome on dark gray keeps the gray surfaces.
        let (_, mono_gray) =
            build_palette(Scheme::DarkGray, Accent::Blue, None, None, ColorStyle::Monochrome, false);
        assert_eq!(map_get(&mono_gray, "background"), "#26282c");
        assert_eq!(map_get(&mono_gray, "primary"), "#f4f4f5");
    }

    #[test]
    fn system_and_custom_accents_derive_from_their_seed() {
        let (light, dark) =
            build_palette(Scheme::Dark, Accent::System, Some("#1179be"), None, ColorStyle::Vibrant, false);
        let derived = derive_accent_palette_from_hex("#1179be", "#232323");
        assert_eq!(map_get(&light, "primary"), map_get(&derived.light, "primary"));
        assert_eq!(map_get(&dark, "primary"), map_get(&derived.dark, "primary"));
        // Without a system accent, blue is used.
        let (_, fallback_dark) =
            build_palette(Scheme::Dark, Accent::System, None, None, ColorStyle::Vibrant, false);
        assert_eq!(map_get(&fallback_dark, "primary"), "#60cdff");
        // Custom uses the custom hex, not the system one.
        let (_, custom_dark) = build_palette(
            Scheme::Dark,
            Accent::Custom,
            Some("#1179be"),
            Some("#e11d48"),
            ColorStyle::Vibrant,
            false,
        );
        let rose = derive_accent_palette_from_hex("#e11d48", "#232323");
        assert_eq!(map_get(&custom_dark, "primary"), map_get(&rose.dark, "primary"));
    }

    #[test]
    fn ambient_and_soft_tint_surfaces_but_vibrant_and_monochrome_do_not() {
        let (v_light, v_dark) =
            build_palette(Scheme::Dark, Accent::Purple, None, None, ColorStyle::Vibrant, false);
        let (a_light, a_dark) =
            build_palette(Scheme::Dark, Accent::Purple, None, None, ColorStyle::Ambient, false);
        assert_ne!(a_light.get("background"), v_light.get("background"));
        assert_ne!(a_dark.get("background"), v_dark.get("background"));
        assert_ne!(a_dark.get("border"), v_dark.get("border"));
        assert_ne!(a_dark.get("card"), v_dark.get("card"));
        assert_eq!(map_get(&v_dark, "card"), "#232323");
        // Ambient accents are tinted washes over the tinted card.
        assert_eq!(
            map_get(&a_dark, "accent"),
            mix_hex(map_get(&a_dark, "card"), "#6d28d9", 0.28)
        );
        assert_eq!(
            map_get(&a_light, "accent"),
            mix_hex(map_get(&a_light, "card"), "#6d28d9", 0.17)
        );
        // Ambient keeps the preset's primary; Soft derives from the softened seed.
        assert_eq!(map_get(&a_dark, "primary"), "#a78bfa");
        let (s_light, s_dark) =
            build_palette(Scheme::Dark, Accent::Purple, None, None, ColorStyle::Soft, false);
        let soft = derive_accent_palette_from_hex(&soften_hex("#6d28d9"), map_get(&s_dark, "card"));
        assert_eq!(map_get(&s_dark, "primary"), map_get(&soft.dark, "primary"));
        assert_eq!(map_get(&s_light, "primary"), map_get(&soft.light, "primary"));
        assert_ne!(s_dark.get("background"), a_dark.get("background"));
        // Monochrome surfaces stay neutral.
        let (m_light, m_dark) =
            build_palette(Scheme::Dark, Accent::Purple, None, None, ColorStyle::Monochrome, false);
        assert_eq!(m_light.get("background"), v_light.get("background"));
        assert_eq!(m_dark.get("background"), v_dark.get("background"));
    }

    #[test]
    fn derived_roles_track_primary_and_surfaces() {
        let (light, dark) =
            build_palette(Scheme::Dark, Accent::Green, None, None, ColorStyle::Vibrant, false);
        for (map, dark_mode) in [(&light, false), (&dark, true)] {
            assert_eq!(map.get("canvas"), map.get("background"));
            assert_eq!(map.get("osd-text"), map.get("foreground"));
            assert_eq!(map.get("osd-hint"), map.get("muted-foreground"));
            assert_eq!(map.get("hud-foreground"), map.get("foreground"));
            assert_eq!(map.get("hud-muted"), map.get("muted-foreground"));
            assert_eq!(map.get("tile-border"), map.get("border"));
            assert_eq!(map.get("tile-selected"), map.get("primary"));
            let expected_danger = if dark_mode {
                mix_hex(map_get(map, "destructive"), "#ffffff", 0.28)
            } else {
                map_get(map, "destructive").to_string()
            };
            assert_eq!(map_get(map, "danger"), expected_danger);
            assert!(map_get(map, "selection").starts_with("rgba("));
        }
        assert_eq!(
            map_get(&light, "selection"),
            with_alpha(map_get(&light, "primary"), 0.22)
        );
        assert_eq!(
            map_get(&dark, "selection"),
            with_alpha(map_get(&dark, "primary"), 0.35)
        );
        // Hover states move away from the fill and pressed further.
        assert_ne!(dark.get("primary-hover"), dark.get("primary"));
        assert_ne!(dark.get("primary-active"), dark.get("primary-hover"));
        assert_ne!(dark.get("secondary-hover"), dark.get("secondary"));
        assert_ne!(dark.get("secondary-active"), dark.get("secondary-hover"));
        assert_ne!(dark.get("destructive-hover"), dark.get("destructive"));
        assert_eq!(
            map_get(&dark, "primary-hover"),
            mix_hex("#4ade80", "#ffffff", 0.14)
        );
    }

    #[test]
    fn translucent_backdrop_folds_alpha_into_shell_surfaces_and_canvas() {
        let (light, dark) =
            build_palette(Scheme::Dark, Accent::Blue, None, None, ColorStyle::Vibrant, true);
        for map in [&light, &dark] {
            for key in [
                "background",
                "canvas",
                "card",
                "popover",
                "header",
                "toolbar",
                "statusbar",
                "muted",
                "secondary",
            ] {
                assert!(
                    map_get(map, key).starts_with("rgba("),
                    "{key} should be translucent"
                );
            }
            // Text, borders and accents stay opaque.
            for key in ["foreground", "border", "primary", "input"] {
                assert!(
                    map_get(map, key).starts_with('#'),
                    "{key} should stay opaque"
                );
            }
        }
        assert_eq!(
            map_get(&dark, "canvas"),
            with_alpha("#1c1c1c", 0.62)
        );
        assert_eq!(
            map_get(&light, "canvas"),
            with_alpha("#f3f3f3", 0.62)
        );
        assert_eq!(
            map_get(&dark, "background"),
            with_alpha("#1c1c1c", 0.72)
        );
        assert_eq!(map_get(&dark, "header"), with_alpha("#1c1c1c", 0.55));
        assert_eq!(map_get(&light, "background"), with_alpha("#f3f3f3", 0.72));
        let (opaque_light, _) =
            build_palette(Scheme::Dark, Accent::Blue, None, None, ColorStyle::Vibrant, false);
        assert_eq!(map_get(&opaque_light, "background"), "#f3f3f3");
    }

    #[test]
    fn swatches_follow_the_accent_source() {
        let blue = accent_swatch(Accent::Blue, "#e11d48", None);
        assert_eq!(blue.light.to_hex().to_lowercase(), "#0067c0");
        let system = accent_swatch(Accent::System, "#e11d48", Some("#1179be"));
        assert_ne!(system.light, blue.light);
        let fallback = accent_swatch(Accent::System, "#e11d48", None);
        assert_eq!(fallback.light, blue.light);
        let custom = accent_swatch(Accent::Custom, "#e11d48", None);
        assert_eq!(
            custom.light.to_hex().to_lowercase(),
            derive_accent_palette_from_hex("#e11d48", "#232323").swatch_light
        );
        let styles = style_swatches(ColorStyle::Monochrome);
        assert_eq!(styles[2].light.to_hex().to_lowercase(), "#18181b");
        let ambient = style_swatches(ColorStyle::Ambient);
        assert_ne!(ambient[0].light, style_swatches(ColorStyle::Vibrant)[0].light);
    }
}