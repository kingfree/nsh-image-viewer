// SPDX-License-Identifier: GPL-3.0-only
//! Appearance settings tab ("Font & UI"): theme (follow system / light / dark /
//! dark gray), accent color (follow system / presets / custom hex), color style
//! (vibrant / ambient / soft / monochrome), window material (Mica / Mica Alt /
//! Acrylic / solid) and typography (installed-font picker with search and
//! refresh, size presets with a −/+ stepper, live preview sample, reset).
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! `src/components/settings/SettingsAppearanceSection.tsx` (section layout,
//! option chips, accent swatches, custom hex editor, color-style cards,
//! installed-fonts picker, size presets, live preview).

use nsh_core::prelude::*;
use siv_ui::prelude::*;
use siv_ui::theme;

use crate::i18n::tr;
use crate::state::{AppState, ThemeMode};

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

/// Filters installed font families by a case-insensitive substring query
/// (empty query returns every family).
pub fn filter_font_names(fonts: &[String], query: &str) -> Vec<String> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return fonts.to_vec();
    }
    fonts
        .iter()
        .filter(|font| font.to_lowercase().contains(&needle))
        .cloned()
        .collect()
}

fn accent_label_key(accent: Accent) -> &'static str {
    match accent {
        Accent::System => "appearance.accent.system",
        Accent::Blue => "appearance.accent.blue",
        Accent::Purple => "appearance.accent.purple",
        Accent::Green => "appearance.accent.green",
        Accent::Orange => "appearance.accent.orange",
        Accent::Rose => "appearance.accent.rose",
        Accent::Slate => "appearance.accent.slate",
        Accent::Custom => "appearance.accent.custom",
    }
}

fn style_label_key(style: ColorStyle) -> &'static str {
    match style {
        ColorStyle::Vibrant => "appearance.style.vibrant",
        ColorStyle::Ambient => "appearance.style.ambient",
        ColorStyle::Soft => "appearance.style.soft",
        ColorStyle::Monochrome => "appearance.style.monochrome",
    }
}

fn style_desc_key(style: ColorStyle) -> &'static str {
    match style {
        ColorStyle::Vibrant => "appearance.style.vibrant_desc",
        ColorStyle::Ambient => "appearance.style.ambient_desc",
        ColorStyle::Soft => "appearance.style.soft_desc",
        ColorStyle::Monochrome => "appearance.style.monochrome_desc",
    }
}

fn backdrop_label_key(backdrop: WindowBackdrop) -> &'static str {
    match backdrop {
        WindowBackdrop::Window => "appearance.backdrop.mica",
        WindowBackdrop::Sidebar => "appearance.backdrop.mica_alt",
        WindowBackdrop::Popover => "appearance.backdrop.acrylic",
        WindowBackdrop::None => "appearance.backdrop.solid",
    }
}

/// A compact "Interface font" / "Font size" group label above a control.
fn group_label(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || theme::tokens().muted_foreground)
}

/// The live swatch for an accent choice in the active (light or dark) look.
fn swatch_for(state: &AppState, accent: Accent) -> impl Fn() -> Hsla + 'static {
    let s = state.clone();
    move || {
        let swatch = theme::accent_swatch(
            accent,
            &s.custom_accent.get(),
            s.system_accent_hex.get().as_deref(),
        );
        if nsh_core::element::dark() {
            swatch.dark
        } else {
            swatch.light
        }
    }
}

/// The custom accent preview swatch: follows the hex draft while it is a
/// valid color, otherwise shows the applied custom accent.
fn custom_preview(state: &AppState) -> impl Fn() -> Hsla + 'static {
    let s = state.clone();
    move || {
        let draft = s.custom_accent_draft.get();
        let hex = theme::normalize_hex_color(&draft).unwrap_or_else(|| s.custom_accent.get());
        let swatch = theme::accent_swatch(Accent::Custom, &hex, None);
        if nsh_core::element::dark() {
            swatch.dark
        } else {
            swatch.light
        }
    }
}

/// The numeric size the −/+ stepper works from: the current preset (rounded
/// and held to 12–18), or the system text size while following the system.
fn effective_font_size(state: &AppState) -> f32 {
    if state.font_size_follow_system.get() {
        theme::clamp_preset_size(theme::DEFAULT_FONT_SIZE * nsh_core::element::font_scale())
    } else {
        theme::clamp_preset_size(state.font_size.get())
    }
}

fn preview_heading(state: &AppState) -> String {
    let theme_label = tr(&state.locale, state.scheme.get().label_key());
    let accent = state.accent.get();
    let accent_label = match accent {
        Accent::Custom => state.custom_accent.get().to_uppercase(),
        other => tr(&state.locale, accent_label_key(other)),
    };
    let app = tr(&state.locale, "app.title");
    format!("{theme_label} · {accent_label} · {app} 0123456789")
}

fn filtered_fonts(state: &AppState) -> Vec<String> {
    filter_font_names(&state.system_fonts.get(), &state.font_search.get())
}

/// The Appearance tab content.
pub fn appearance_tab(state: AppState) -> impl IntoElement + 'static {
    view()
        .flex_col()
        .gap_4()
        .child(theme_section(state.clone()))
        .child(accent_section(state.clone()))
        .child(style_section(state.clone()))
        .child(backdrop_section(state.clone()))
        .child(typography_section(state))
}

// Section 1: theme preference (follow system / light / dark / dark gray).

fn theme_section(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_desc = state.clone();
    let chips: Vec<ButtonElement> = [
        ThemeMode::System,
        ThemeMode::Light,
        ThemeMode::Dark,
        ThemeMode::DarkGray,
    ]
    .into_iter()
    .map(|mode| {
        let s_label = state.clone();
        let s_sel = state.clone();
        let s_ctl = state.clone();
        choice_chip(
            move || tr(&s_label.locale, mode.label_key()),
            move || s_sel.scheme.get() == mode,
            move || s_ctl.set_scheme(mode),
        )
    })
    .collect();
    settings_section(
        move || tr(&s_title.locale, "appearance.theme.title"),
        view()
            .flex_col()
            .gap_2()
            .child(caption(move || tr(&s_desc.locale, "appearance.theme.desc")))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(chips),
            ),
    )
}

// Section 2: accent color (system row, six preset swatches, custom hex row
// with an inline editor).

fn accent_section(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_desc = state.clone();

    // Follow-system row: swatch dot, label, Windows accent hex (or fallback).
    let s_sys_label = state.clone();
    let s_sys_trail = state.clone();
    let s_sys_sel = state.clone();
    let s_sys_ctl = state.clone();
    let sys_row = swatch_chip(
        swatch_for(&state, Accent::System),
        move || tr(&s_sys_label.locale, "appearance.accent.system"),
        move || match s_sys_trail.system_accent_hex.get() {
            Some(hex) => hex.to_uppercase(),
            None => tr(&s_sys_trail.locale, "appearance.accent.system_fallback"),
        },
        move || s_sys_sel.accent.get() == Accent::System,
        move || s_sys_ctl.set_accent(Accent::System),
    )
    .w_full();

    // Six preset swatches in a wrapping three-column grid.
    let presets: Vec<ButtonElement> = Accent::PRESETS
        .into_iter()
        .map(|accent| {
            let s_label = state.clone();
            let s_sel = state.clone();
            let s_ctl = state.clone();
            swatch_chip(
                swatch_for(&state, accent),
                move || tr(&s_label.locale, accent_label_key(accent)),
                "",
                move || s_sel.accent.get() == accent,
                move || s_ctl.set_accent(accent),
            )
            .style_with(|s| s.w(px(122.0)).min_w(px(0.0)))
        })
        .collect();

    // Custom row: selecting it reveals the hex editor below.
    let s_c_label = state.clone();
    let s_c_trail = state.clone();
    let s_c_sel = state.clone();
    let s_c_ctl = state.clone();
    let s_draft_reset = state.clone();
    let custom_row = swatch_chip(
        swatch_for(&state, Accent::Custom),
        move || tr(&s_c_label.locale, "appearance.accent.custom"),
        move || s_c_trail.custom_accent.get().to_uppercase(),
        move || s_c_sel.accent.get() == Accent::Custom,
        move || {
            // Start from the applied color so the field never keeps stale
            // invalid text from an earlier attempt.
            let applied = s_draft_reset.custom_accent.get_untracked();
            s_c_ctl.custom_accent_draft.set(applied);
            s_c_ctl.set_accent(Accent::Custom);
        },
    )
    .w_full();

    let s_editor = state.clone();
    let s_mono = state.clone();
    let s_mono_loc = state.clone();

    settings_section(
        move || tr(&s_title.locale, "appearance.accent.title"),
        view()
            .flex_col()
            .gap_2()
            .child(caption(move || tr(&s_desc.locale, "appearance.accent.desc")))
            .child(sys_row)
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(presets),
            )
            .child(custom_row)
            .child(when(
                move || s_editor.accent.get() == Accent::Custom,
                move || custom_accent_editor(s_editor.clone()),
            ))
            .child(when(
                move || s_mono.color_style.get() == ColorStyle::Monochrome,
                move || caption(move || tr(&s_mono_loc.locale, "appearance.accent.monochrome_note")),
            )),
    )
}

fn custom_accent_editor(state: AppState) -> impl IntoElement + 'static {
    let s_preview = state.clone();
    let s_draft = state.clone();
    let s_apply = state.clone();
    let s_submit = state.clone();
    let s_cond = state.clone();
    let s_err = state.clone();
    let s_apply_btn_label = state.clone();
    let s_apply_btn = state.clone();
    let s_hint = state.clone();
    view()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(theme::radius_lg())
        .border_1()
        .border_color(move || theme::tokens().border)
        .bg(move || theme::tokens().background)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    view()
                        .size(px(30.0))
                        .flex_shrink_0()
                        .rounded(theme::radius())
                        .border_1()
                        .border_color(move || theme::tokens().border)
                        .bg(custom_preview(&s_preview)),
                )
                .child(
                    text_input(
                        move || s_draft.custom_accent_draft.get(),
                        "#0067C0",
                        ControlSize::Small,
                        move |v| {
                            s_apply.custom_accent_draft.set(v.to_owned());
                            if theme::normalize_hex_color(v).is_some() {
                                s_apply.set_custom_accent(v);
                            }
                        },
                    )
                    .on_submit(move |text: &str| {
                        s_submit.set_custom_accent(text);
                    }),
                )
                .child(button(
                    move || tr(&s_apply_btn_label.locale, "appearance.accent.apply"),
                    ButtonVariant::Secondary,
                    ControlSize::Small,
                    move || {
                        let text = s_apply_btn.custom_accent_draft.get_untracked();
                        s_apply_btn.set_custom_accent(&text);
                    },
                )),
        )
        .child(when(
            move || {
                let draft = s_cond.custom_accent_draft.get();
                let trimmed = draft.trim();
                !trimmed.is_empty() && theme::normalize_hex_color(trimmed).is_none()
            },
            move || error_text(move || tr(&s_err.locale, "appearance.accent.invalid")),
        ))
        .child(caption(move || tr(&s_hint.locale, "appearance.accent.custom_hint")))
}

// Section 3: color style (four selectable cards with a palette preview and a
// description).

fn style_section(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_desc = state.clone();
    let rows: Vec<ButtonElement> = ColorStyle::ALL
        .into_iter()
        .map(|style| {
            let s_t = state.clone();
            let s_d = state.clone();
            let s_sel = state.clone();
            let s_ctl = state.clone();
            option_card(
                move || tr(&s_t.locale, style_label_key(style)),
                move || tr(&s_d.locale, style_desc_key(style)),
                theme::style_swatches(style),
                move || s_sel.color_style.get() == style,
                move || s_ctl.set_color_style(style),
            )
        })
        .collect();
    settings_section(
        move || tr(&s_title.locale, "appearance.style.title"),
        view()
            .flex_col()
            .gap_2()
            .child(caption(move || tr(&s_desc.locale, "appearance.style.desc")))
            .child(view().flex_col().gap_2().children(rows)),
    )
}

// Section 4: window material (Mica / Mica Alt / Acrylic / solid).

fn backdrop_section(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_desc = state.clone();
    let s_hint = state.clone();
    let chips: Vec<ButtonElement> = WindowBackdrop::ALL
        .into_iter()
        .map(|backdrop| {
            let s_label = state.clone();
            let s_sel = state.clone();
            let s_ctl = state.clone();
            choice_chip(
                move || tr(&s_label.locale, backdrop_label_key(backdrop)),
                move || s_sel.window_backdrop.get() == backdrop,
                move || s_ctl.set_window_backdrop(backdrop),
            )
        })
        .collect();
    settings_section(
        move || tr(&s_title.locale, "appearance.backdrop.title"),
        view()
            .flex_col()
            .gap_2()
            .child(caption(move || tr(&s_desc.locale, "appearance.backdrop.desc")))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(chips),
            )
            .child(caption(move || tr(&s_hint.locale, "appearance.backdrop.hint"))),
    )
}

// Section 5: typography (font family chips + installed fonts picker, size
// presets with −/+ stepper, live preview sample and reset).

fn typography_section(state: AppState) -> impl IntoElement + 'static {
    let s_head = state.clone();
    let s_reset = state.clone();
    let s_reset_dis = state.clone();
    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(section_heading(move || tr(&s_head.locale, "appearance.typography.title")))
        .child(
            button(
                move || tr(&s_reset.locale, "appearance.typography.reset"),
                ButtonVariant::Ghost,
                ControlSize::Small,
                move || s_reset.reset_typography(),
            )
            .disabled(move || {
                resolve_family(&s_reset_dis.font_family.get()).is_none()
                    && !s_reset_dis.font_size_follow_system.get()
                    && (s_reset_dis.font_size.get() - theme::DEFAULT_FONT_SIZE).abs() < 0.01
            }),
        );

    let s_desc = state.clone();
    let s_font_label = state.clone();

    // "System default" and "Installed fonts" chips.
    let s_sys = state.clone();
    let s_sys_sel = state.clone();
    let s_sys_ctl = state.clone();
    let sys_chip = choice_chip(
        move || tr(&s_sys.locale, "appearance.typography.system_default"),
        move || resolve_family(&s_sys_sel.font_family.get()).is_none(),
        move || s_sys_ctl.apply_font_family(SYSTEM_DEFAULT_FAMILY),
    );

    let s_browse = state.clone();
    let s_browse_sel = state.clone();
    let s_browse_ctl = state.clone();
    let browse_chip = choice_chip(
        move || {
            let _ = s_browse.locale.get();
            let chevron = if s_browse.font_picker_open.get() { " ▾" } else { " ▸" };
            match resolve_family(&s_browse.font_family.get()) {
                Some(family) => format!("{family}{chevron}"),
                None => format!(
                    "{}{chevron}",
                    tr(&s_browse.locale, "appearance.typography.installed_fonts")
                ),
            }
        },
        move || {
            resolve_family(&s_browse_sel.font_family.get()).is_some()
                || s_browse_sel.font_picker_open.get()
        },
        move || s_browse_ctl.toggle_font_picker(),
    );

    let s_picker = state.clone();
    let picker = when(
        move || s_picker.font_picker_open.get(),
        move || font_picker(s_picker.clone()),
    );

    // Font size header: group label + − / badge / + stepper.
    let s_size_label = state.clone();
    let s_dec = state.clone();
    let s_dec_dis = state.clone();
    let s_dec_loc = state.clone();
    let s_inc = state.clone();
    let s_inc_dis = state.clone();
    let s_inc_loc = state.clone();
    let s_badge = state.clone();
    let size_header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(group_label(move || {
            tr(&s_size_label.locale, "appearance.typography.size_label")
        }))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    icon_button(
                        "−",
                        move || tr(&s_dec_loc.locale, "appearance.typography.decrease"),
                        ButtonVariant::Ghost,
                        ControlSize::Small,
                        move || {
                            let current = effective_font_size(&s_dec);
                            s_dec.set_font_size(
                                (current - 1.0).clamp(theme::MIN_FONT_SIZE, theme::MAX_FONT_SIZE),
                            );
                        },
                    )
                    .disabled(move || effective_font_size(&s_dec_dis) <= theme::MIN_FONT_SIZE),
                )
                .child(badge(
                    move || font_size_badge(&s_badge),
                    BadgeVariant::Neutral,
                    BadgeSize::Small,
                ))
                .child(
                    icon_button(
                        "+",
                        move || tr(&s_inc_loc.locale, "appearance.typography.increase"),
                        ButtonVariant::Ghost,
                        ControlSize::Small,
                        move || {
                            let current = effective_font_size(&s_inc);
                            s_inc.set_font_size(
                                (current + 1.0).clamp(theme::MIN_FONT_SIZE, theme::MAX_FONT_SIZE),
                            );
                        },
                    )
                    .disabled(move || effective_font_size(&s_inc_dis) >= theme::MAX_FONT_SIZE),
                ),
        );

    // Size presets: Follow system + 12/13/14/15/16/18 px.
    let mut size_chips: Vec<ButtonElement> = Vec::new();
    {
        let s_l = state.clone();
        let s_sel = state.clone();
        let s_ctl = state.clone();
        size_chips.push(choice_chip(
            move || tr(&s_l.locale, "appearance.typography.size_system"),
            move || s_sel.font_size_follow_system.get(),
            move || s_ctl.set_font_size_follow_system(),
        ));
    }
    for preset in theme::FONT_SIZE_PRESETS {
        let s_sel = state.clone();
        let s_ctl = state.clone();
        size_chips.push(choice_chip(
            format!("{preset}px"),
            move || {
                !s_sel.font_size_follow_system.get()
                    && (s_sel.font_size.get() - preset as f32).abs() < 0.5
            },
            move || s_ctl.set_font_size(preset as f32),
        ));
    }

    // Live typography preview.
    let s_prev_head = state.clone();
    let s_prev_sample = state.clone();
    let preview = view()
        .flex_col()
        .gap(px(2.0))
        .rounded(theme::radius_lg())
        .border_1()
        .border_color(move || theme::tokens().border)
        .bg(move || theme::tokens().card)
        .px_3()
        .py_2()
        .child(
            text(move || preview_heading(&s_prev_head))
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme::tokens().foreground),
        )
        .child(
            text(move || tr(&s_prev_sample.locale, "appearance.typography.preview_sample"))
                .text_xs()
                .text_color(move || theme::tokens().muted_foreground),
        );

    view()
        .flex_col()
        .gap_3()
        .child(header)
        .child(caption(move || tr(&s_desc.locale, "appearance.typography.desc")))
        .child(
            view()
                .flex_col()
                .gap_2()
                .child(group_label(move || {
                    tr(&s_font_label.locale, "appearance.typography.font_family")
                }))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(sys_chip)
                        .child(browse_chip),
                )
                .child(picker),
        )
        .child(separator(SeparatorOrientation::Horizontal))
        .child(
            view()
                .flex_col()
                .gap_2()
                .child(size_header)
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .children(size_chips),
                ),
        )
        .child(preview)
}

/// The size badge: "System · 125%" while following the OS, "14px · Default"
/// for the default preset, otherwise "16px".
fn font_size_badge(state: &AppState) -> String {
    let _ = state.locale.get();
    if state.font_size_follow_system.get() {
        format!(
            "{} · {:.0}%",
            tr(&state.locale, "appearance.typography.size_system_badge"),
            nsh_core::element::font_scale() * 100.0
        )
    } else {
        let px = state.font_size.get();
        if (px - theme::DEFAULT_FONT_SIZE).abs() < 0.5 {
            format!(
                "{:.0}px · {}",
                px,
                tr(&state.locale, "appearance.typography.size_default_badge")
            )
        } else {
            format!("{px:.0}px")
        }
    }
}

fn picker_message(content: impl IntoReactive<SharedString>) -> impl IntoElement {
    view()
        .h(px(64.0))
        .w_full()
        .items_center()
        .justify_center()
        .child(caption(content))
}

fn font_picker(state: AppState) -> impl IntoElement + 'static {
    let s_query = state.clone();
    let s_count = state.clone();
    let s_count_show = state.clone();
    let s_refresh_label_loc = state.clone();
    let s_refresh_ctl = state.clone();
    let s_refresh_dis = state.clone();

    let toolbar = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(text_input(
            move || s_query.font_search.get(),
            move || tr(&s_query.locale, "appearance.typography.search_placeholder"),
            ControlSize::Small,
            move |v| s_query.font_search.set(v.to_owned()),
        ))
        .child(when(
            move || !s_count_show.system_fonts.get().is_empty(),
            move || {
                let s = s_count.clone();
                badge(
                    move || {
                        let _ = s.locale.get();
                        let count = filtered_fonts(&s).len();
                        rust_i18n::t!("appearance.typography.font_count", count = count).into_owned()
                    },
                    BadgeVariant::Neutral,
                    BadgeSize::Small,
                )
            },
        ))
        .child(
            icon_button(
                "⟳",
                move || tr(&s_refresh_label_loc.locale, "appearance.typography.refresh"),
                ButtonVariant::Ghost,
                ControlSize::Small,
                move || s_refresh_ctl.load_system_fonts(true),
            )
            .disabled(move || s_refresh_dis.system_fonts_loading.get()),
        );

    let s_loading_cond = state.clone();
    let s_loading_loc = state.clone();
    let s_body_cond = state.clone();
    let s_empty_cond = state.clone();
    let s_empty_loc = state.clone();
    let s_list_cond = state.clone();
    let s_list = state.clone();

    let body = view()
        .flex_col()
        .gap_1()
        .child(when(
            move || {
                s_loading_cond.system_fonts_loading.get()
                    && s_loading_cond.system_fonts.get().is_empty()
            },
            move || {
                let s_loc = s_loading_loc.clone();
                picker_message(move || tr(&s_loc.locale, "appearance.typography.loading"))
            },
        ))
        .child(when(
            move || {
                !(s_body_cond.system_fonts_loading.get()
                    && s_body_cond.system_fonts.get().is_empty())
            },
            move || {
                let s_empty_cond = s_empty_cond.clone();
                let s_empty_loc = s_empty_loc.clone();
                let s_list_cond = s_list_cond.clone();
                let s_list = s_list.clone();
                view()
                    .flex_col()
                    .gap_1()
                    .child(when(
                        move || filtered_fonts(&s_empty_cond).is_empty(),
                        move || {
                            let s_loc = s_empty_loc.clone();
                            picker_message(move || {
                                let _ = s_loc.locale.get();
                                let query = s_loc.font_search.get().trim().to_string();
                                rust_i18n::t!(
                                    "appearance.typography.no_match",
                                    query = query
                                )
                                .into_owned()
                            })
                        },
                    ))
                    .child(when(
                        move || !filtered_fonts(&s_list_cond).is_empty(),
                        move || font_list(s_list.clone()),
                    ))
            },
        ));

    view()
        .flex_col()
        .gap_2()
        .p_2()
        .rounded(theme::radius_lg())
        .border_1()
        .border_color(move || theme::tokens().border)
        .bg(move || theme::tokens().card)
        .child(toolbar)
        .child(body)
}
fn font_list(state: AppState) -> impl IntoElement + 'static {
    let s_items = state.clone();
    let s_row = state.clone();
    view()
        .w_full()
        .h(px(168.0))
        .rounded(theme::radius())
        .border_1()
        .border_color(move || theme::tokens().border)
        .bg(move || theme::tokens().background)
        .overflow_hidden()
        .child(scroll_area().child(
            view().flex_col().gap(px(2.0)).p_1().child(each(
                move || filtered_fonts(&s_items),
                |font| font.clone(),
                move |font, _| {
                    let s_sel = s_row.clone();
                    let s_ctl = s_row.clone();
                    font_row(
                        move || font.get(),
                        move || {
                            s_sel
                                .font_family
                                .get()
                                .eq_ignore_ascii_case(&font.get())
                        },
                        move || {
                            let chosen = font.get();
                            s_ctl.apply_font_family(&chosen);
                        },
                    )
                },
            )),
        ))
}

impl AppState {
    /// Applies a font family choice (an installed family or "System Default")
    /// to the document and the appearance tokens.
    pub fn apply_font_family(&self, choice: &str) {
        let stored = match resolve_family(choice) {
            Some(family) => family,
            None => SYSTEM_DEFAULT_FAMILY.to_string(),
        };
        self.font_family.set(stored.clone());
        self.update_settings(|d| d.font_family = stored.clone());
        self.apply_appearance_now();
        log::debug!(target: "app.theme", "font family -> {:?}", stored);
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
        assert_eq!(
            resolve_family("  Microsoft YaHei "),
            Some("Microsoft YaHei".to_string())
        );
    }

    #[test]
    fn font_filter_is_case_insensitive_substring() {
        let fonts = vec![
            "Arial".to_string(),
            "Consolas".to_string(),
            "Microsoft YaHei".to_string(),
            "Segoe UI".to_string(),
        ];
        assert_eq!(filter_font_names(&fonts, ""), fonts);
        assert_eq!(filter_font_names(&fonts, "  "), fonts);
        assert_eq!(
            filter_font_names(&fonts, "CON"),
            vec!["Consolas".to_string()]
        );
        assert_eq!(
            filter_font_names(&fonts, "yahei"),
            vec!["Microsoft YaHei".to_string()]
        );
        assert!(filter_font_names(&fonts, "zzz").is_empty());
    }

    #[test]
    fn every_appearance_choice_has_a_distinct_label_key() {
        let mut accent_keys: Vec<&str> = Accent::ALL.into_iter().map(accent_label_key).collect();
        accent_keys.sort_unstable();
        accent_keys.dedup();
        assert_eq!(accent_keys.len(), Accent::ALL.len());

        let mut style_keys: Vec<&str> = ColorStyle::ALL.into_iter().map(style_label_key).collect();
        style_keys.extend(ColorStyle::ALL.into_iter().map(style_desc_key));
        style_keys.sort_unstable();
        style_keys.dedup();
        assert_eq!(style_keys.len(), ColorStyle::ALL.len() * 2);

        let mut backdrop_keys: Vec<&str> =
            WindowBackdrop::ALL.into_iter().map(backdrop_label_key).collect();
        backdrop_keys.sort_unstable();
        backdrop_keys.dedup();
        assert_eq!(backdrop_keys.len(), WindowBackdrop::ALL.len());
    }

    #[test]
    fn all_four_themes_have_label_keys() {
        let keys: Vec<&str> = [
            ThemeMode::System,
            ThemeMode::Light,
            ThemeMode::Dark,
            ThemeMode::DarkGray,
        ]
        .into_iter()
        .map(ThemeMode::label_key)
        .collect();
        assert_eq!(
            keys,
            vec!["theme.system", "theme.light", "theme.dark", "theme.dark_gray"]
        );
    }
}