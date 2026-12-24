// SPDX-License-Identifier: GPL-3.0-only
//! Font & UI settings tab (upstream `src/ui/settings/appearance.rs`): theme
//! (dark / light / follow system), interface text size 12-32 px, interface
//! font family and the rust-i18n hook.
//!
//! NSH 0.11 has no system-font enumeration API, so the family picker offers
//! a short list of families known on Windows plus a free-text custom family
//! (any installed family works through siv-ui's font-sans token).

use nsh_core::prelude::*;
use siv_ui::prelude::*;
use siv_ui::theme;

use crate::i18n::tr;
use crate::state::{AppState, ThemeMode};

/// Families offered by the picker (besides "System Default"): (value, label).
pub const KNOWN_FAMILIES: &[(&str, &str)] = &[
    ("Segoe UI", "Segoe UI"),
    ("Microsoft YaHei", "Microsoft YaHei"),
    ("SimSun", "SimSun"),
    ("Consolas", "Consolas"),
    ("Cascadia Mono", "Cascadia Mono"),
    ("Arial", "Arial"),
];

/// The `font_family` settings value that selects the platform UI font.
pub const SYSTEM_DEFAULT_FAMILY: &str = "System Default";

/// Applies a family choice to the settings document / siv-ui: "System
/// Default" (or empty) restores the platform UI font.
pub fn resolve_family(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(SYSTEM_DEFAULT_FAMILY) {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub fn appearance_tab(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let s_theme = state.clone();
    let s_theme_ctl = state.clone();
    let s_size_label = state.clone();
    let s_size = state.clone();
    let s_size_ctl = state.clone();
    let s_size_hint = state.clone();
    let s_font_label = state.clone();
    let s_font = state.clone();
    let s_font_ctl = state.clone();
    let s_custom = state.clone();
    let s_custom_ctl = state.clone();
    let s_custom_enter = state.clone();
    let s_gap = state.clone();

    let theme_options = vec![
        (ThemeMode::Dark, SharedString::from(tr(&state.locale, "theme.dark"))),
        (ThemeMode::Light, SharedString::from(tr(&state.locale, "theme.light"))),
        (ThemeMode::System, SharedString::from(tr(&state.locale, "theme.system"))),
    ];

    let mut family_items = vec![SelectItem::new(
        SYSTEM_DEFAULT_FAMILY,
        tr(&state.locale, "label.system_default"),
    )];
    for (value, label) in KNOWN_FAMILIES {
        family_items.push(SelectItem::new(*value, *label));
    }

    view()
        .flex_col()
        .gap_4()
        .child(settings_section(
            move || tr(&s.locale, "section.theme"),
            setting_row(
                move || tr(&s_theme.locale, "label.theme"),
                tabs(
                    theme_options,
                    move || s_theme.scheme.get(),
                    move |next| s_theme_ctl.set_scheme(next),
                    "Theme",
                ),
            ),
        ))
        .child(settings_section(
            move || tr(&s.locale, "section.font"),
            view()
                .flex_col()
                .gap_2()
                .child(slider(
                    move || tr(&s_size_label.locale, "label.interface_size"),
                    move || s_size.font_size.get() as f64,
                    theme::UI_SIZE_MIN as f64,
                    theme::UI_SIZE_MAX as f64,
                    1.0,
                    |v| format!("{v:.0} px"),
                    false,
                    move |v| {
                        let px = (v as f32).clamp(theme::UI_SIZE_MIN, theme::UI_SIZE_MAX);
                        s_size_ctl.font_size.set(px);
                        s_size_ctl.update_settings(|d| d.font_size = px);
                    },
                ))
                .child(caption(move || tr(&s_size_hint.locale, "settings.ui_scale_hint")))
                .child(setting_row(
                    move || tr(&s_font_label.locale, "label.interface_font"),
                    select(
                        family_items,
                        move || {
                            let current = s_font.font_family.get();
                            let known = current == SYSTEM_DEFAULT_FAMILY
                                || KNOWN_FAMILIES.iter().any(|(v, _)| *v == current);
                            Some(SharedString::from(if known {
                                current
                            } else {
                                SYSTEM_DEFAULT_FAMILY.to_string()
                            }))
                        },
                        "System Default",
                        move || tr(&s_font_label.locale, "label.interface_font"),
                        ControlSize::Small,
                        move |v| {
                            let choice = v.map(|v| v.to_string()).unwrap_or_else(|| SYSTEM_DEFAULT_FAMILY.to_string());
                            s_font_ctl.apply_font_family(&choice);
                        },
                    )
                    .w(px(190.0)),
                ))
                .child(setting_row(
                    move || tr(&s_custom.locale, "settings.custom_font"),
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            text_input(
                                move || s_custom.font_family_draft.get(),
                                move || tr(&s_custom.locale, "settings.font_custom_placeholder"),
                                ControlSize::Small,
                                move |v| s_custom.font_family_draft.set(v.to_owned()),
                            )
                            .w(px(170.0))
                            .on_submit(move |text: &str| s_custom_enter.apply_font_family(text)),
                        )
                        .child(button(
                            move || tr(&s_custom_ctl.locale, "settings.font_apply"),
                            ButtonVariant::Secondary,
                            ControlSize::Small,
                            move || {
                                let text = s_custom_ctl.font_family_draft.get_untracked();
                                s_custom_ctl.apply_font_family(&text);
                            },
                        )),
                ))
                .child(caption(move || tr(&s_gap.locale, "settings.font_gap"))),
        ))
}

impl AppState {
    /// Applies a font family choice (known value, "System Default" or a
    /// custom installed family) to the document and the siv-ui font token.
    pub fn apply_font_family(&self, choice: &str) {
        let stored = match resolve_family(choice) {
            Some(family) => family,
            None => SYSTEM_DEFAULT_FAMILY.to_string(),
        };
        self.font_family.set(stored.clone());
        self.update_settings(|d| d.font_family = stored.clone());
        let state = self.clone();
        // Re-applying the theme tokens is a cheap queued core action; keep it
        // off the handler's critical path anyway.
        nsh_core::element::spawn(async move {
            let family = resolve_family(&stored);
            siv_ui::theme::set_font_family(family.as_deref());
            log::debug!(target: "app.theme", "font family -> {:?}", family);
            let _ = state;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_default_and_blank_mean_platform_font() {
        assert_eq!(resolve_family("System Default"), None);
        assert_eq!(resolve_family("  "), None);
        assert_eq!(resolve_family("system default"), None);
        assert_eq!(resolve_family("Consolas"), Some("Consolas".to_string()));
        assert_eq!(resolve_family("  Microsoft YaHei "), Some("Microsoft YaHei".to_string()));
    }

    #[test]
    fn known_families_are_unique() {
        let mut values: Vec<&str> = KNOWN_FAMILIES.iter().map(|(v, _)| *v).collect();
        values.sort_unstable();
        values.dedup();
        assert_eq!(values.len(), KNOWN_FAMILIES.len());
    }
}