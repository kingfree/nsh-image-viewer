// SPDX-License-Identifier: GPL-3.0-only
//! Language settings tab: the four shipped locales (en, zh-CN, zh-TW,
//! zh-HK) applied through `i18n::apply_locale` + the rust-i18n fallback note.

use nsh_core::prelude::*;
use siv_ui::prelude::*;

use crate::i18n::{LOCALES, tr};
use crate::settings_ui::seam_note;
use crate::state::AppState;

pub fn language_tab(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let s_select_label = state.clone();
    let s_ctl = state.clone();
    let s_current = state.clone();
    let s_fallback = state.clone();
    let s_list = state.clone();

    let items: Vec<SelectItem> = LOCALES
        .iter()
        .map(|(tag, key)| SelectItem::new(*tag, tr(&state.locale, key)))
        .collect();

    view()
        .flex_col()
        .gap_4()
        .child(settings_section(
            move || tr(&s.locale, "section.language"),
            view()
                .flex_col()
                .gap_2()
                .child(setting_row(
                    move || tr(&s_select_label.locale, "settings_tab.language"),
                    select(
                        items,
                        move || Some(SharedString::from(s_current.locale.get())),
                        "English",
                        move || tr(&s_select_label.locale, "section.language"),
                        ControlSize::Small,
                        move |v| {
                            if let Some(tag) = v {
                                s_ctl.set_language(tag.as_str());
                            }
                        },
                    )
                    .w(px(210.0)),
                ))
                .child(caption(move || tr(&s_fallback.locale, "settings.language_fallback")))
                .child(caption(move || {
                    let _ = s_list.locale.get();
                    let tags: Vec<&str> = LOCALES.iter().map(|(tag, _)| *tag).collect();
                    format!("{}: {}", tr(&s_list.locale, "settings.language_shipped"), tags.join(" · "))
                })),
        ))
        .child(seam_note("meta.seam_generic", state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_shipped_locales_have_distinct_tags() {
        let mut tags: Vec<&str> = LOCALES.iter().map(|(tag, _)| *tag).collect();
        assert_eq!(tags.len(), 4);
        tags.sort_unstable();
        tags.dedup();
        assert_eq!(tags.len(), 4);
        assert!(tags.contains(&"en") && tags.contains(&"zh-CN"));
    }
}