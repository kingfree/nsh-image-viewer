// SPDX-License-Identifier: GPL-3.0-only
//! Hotkeys settings tab (upstream `src/ui/settings/hotkeys.rs`): one row per
//! action with its current chords, capture-next-chord rebinding, per-action
//! reset, validation/conflict listing and Apply / Restore Defaults.
//!
//! The draft is a `HotkeyConfigFile` signal; Apply validates it with
//! `siv_core::hotkeys::validate_hotkey_config`, blocks on conflicts, rebuilds
//! the runtime chord map and saves `siv_hotkeys.yaml` on a worker thread.
//! Mouse-wheel / mouse-button chords are accepted when they come from an
//! existing config file but are not captured from key events yet (TODO:
//! wheel/button capture on the canvas while capture mode is active).

use nsh_core::element::each;
use nsh_core::prelude::*;
use siv_core::hotkeys::model::{
    ActionDescriptor, HotkeyActionId, HotkeyConfigFile, all_action_descriptors,
};
use siv_core::hotkeys::validate::validate_hotkey_config;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::i18n::tr;
use crate::state::AppState;

/// The chords currently assigned to `action_id` in `config`.
pub fn keys_for(config: &HotkeyConfigFile, action_id: &str) -> Vec<String> {
    config
        .bindings
        .iter()
        .find(|b| b.action_id == action_id && b.enabled)
        .map(|b| b.keys.clone())
        .unwrap_or_default()
}

/// Human-readable conflict lines ("Ctrl+P: Print / Zoom In") plus a warning
/// count line, for the validation summary of `config`. `label` maps an action
/// id to its localized name.
pub fn conflict_lines(
    config: &HotkeyConfigFile,
    label: &dyn Fn(&str) -> String,
    conflict_template: &str,
    warning_template: &str,
) -> Vec<String> {
    let validation = validate_hotkey_config(config);
    let mut lines: Vec<String> = validation
        .conflicts
        .iter()
        .map(|conflict| {
            let actions: Vec<String> = conflict
                .actions
                .iter()
                .map(|a| label(siv_core::hotkeys::model::action_id_to_str(*a)))
                .collect();
            conflict_template
                .replace("{key}", &conflict.key)
                .replace("{actions}", &actions.join(" / "))
        })
        .collect();
    if !validation.warnings.is_empty() {
        lines.push(warning_template.replace("{count}", &validation.warnings.len().to_string()));
    }
    lines
}

/// The display key of a hotkey action (`hotkeys.action.<id>`).
pub fn action_label_key(action_id: &str) -> String {
    format!("hotkeys.action.{action_id}")
}

pub fn hotkeys_tab(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let s_hint = state.clone();
    let s_msg = state.clone();
    let s_err = state.clone();
    let s_conf = state.clone();

    let mut list = view().flex_col();
    for desc in all_action_descriptors() {
        list = list.child(hotkey_row(state.clone(), desc));
    }

    let s_active = state.clone();
    let s_active_hint = state.clone();
    let s_restore = state.clone();
    let s_apply = state.clone();
    let s_tb_sec = state.clone();
    let s_tb = state.clone();
    let s_tb_help = state.clone();
    let s_tb_lbl = state.clone();

    view()
        .flex_col()
        .gap_4()
        .child(settings_section(
            move || tr(&s.locale, "section.hotkeys"),
            view()
                .flex_col()
                .gap_2()
                .child(muted(move || tr(&s_hint.locale, "settings.hotkeys_hint")).text_sm())
                .child(when(move || s_active.hotkey_capture.get().is_some(), move || {
                    let s = s_active_hint.clone();
                    view()
                        .p_2()
                        .rounded(px(tokens().radius_sm))
                        .border_1()
                        .border_color(move || tokens().accent_2.opacity(0.5))
                        .bg(move || tokens().accent_2.opacity(0.12))
                        .child(label(move || tr(&s.locale, "settings.hotkeys_capture_active")).text_xs())
                }))
                .child(when(move || s_msg.hotkey_message.get().is_some(), move || {
                    let s_inner = s_err.clone();
                    let s_ok = s_msg.clone();
                    when(move || s_inner.hotkey_error.get(), move || {
                        let s_e = s_inner.clone();
                        error_text(move || s_e.hotkey_message.get().unwrap_or_default())
                    })
                    .otherwise(move || {
                        let s_o = s_ok.clone();
                        muted(move || s_o.hotkey_message.get().unwrap_or_default()).text_xs()
                    })
                }))
                .child(
                    view()
                        .flex_col()
                        .gap_1()
                        .child(each(
                            move || {
                                let _ = s_conf.locale.get();
                                let label = |id: &str| tr(&s_conf.locale, &action_label_key(id));
                                conflict_lines(
                                    &s_conf.hotkey_draft.get(),
                                    &label,
                                    &tr(&s_conf.locale, "settings.hotkeys_conflict_line"),
                                    &tr(&s_conf.locale, "hotkeys.startup_warnings"),
                                )
                            },
                            |line| line.clone(),
                            |line, _| {
                                view().child(
                                    error_text(move || line.get())
                                        .text_xs(),
                                )
                            },
                        )),
                )
                .child(
                    view()
                        .p_2()
                        .rounded(px(tokens().radius))
                        .border_1()
                        .border_color(move || tokens().border)
                        .bg(move || tokens().card)
                        .child(list),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(button(
                            move || tr(&s_restore.locale, "hotkeys.restore_defaults"),
                            ButtonVariant::Outline,
                            ControlSize::Small,
                            move || s_restore.reset_hotkeys_to_defaults(),
                        ))
                        .child(button(
                            move || tr(&s_apply.locale, "hotkeys.apply"),
                            ButtonVariant::Primary,
                            ControlSize::Small,
                            move || {
                                s_apply.apply_hotkeys_draft();
                            },
                        )),
                ),
        ))
        .child(settings_section(
            move || tr(&s_tb_sec.locale, "titlebar.section"),
            view().flex_col().gap_2().child(setting_row_help(
                move || tr(&s_tb.locale, "titlebar.hide"),
                move || tr(&s_tb_help.locale, "titlebar.hide_help"),
                switch(
                    move || s_tb.hide_title_bar.get(),
                    "",
                    move |on| s_tb.set_hide_title_bar(on),
                )
                .accessibility_label(move || {
                    Some(SharedString::from(tr(&s_tb_lbl.locale, "titlebar.hide")))
                }),
            )),
        ))
}

fn hotkey_row(state: AppState, desc: &'static ActionDescriptor) -> impl IntoElement + 'static {
    let action_id = desc.id;
    let id_str = desc.id_str;
    let s_label = state.clone();
    let s_keys_cond = state.clone();
    let s_keys = state.clone();
    let s_set_cond = state.clone();
    let s_set_label = state.clone();
    let s_set_press = state.clone();
    let s_reset = state.clone();

    // One row per action, never wrapped: the label takes the remaining width
    // (single line, truncated), the chord badges sit in a fixed column, then
    // the Set key button and reset icon.
    view()
        .flex_row()
        .items_center()
        .gap_x(px(8.0))
        .min_h(px(34.0))
        .py_1()
        .px_1()
        .border_b_1()
        .border_color(move || tokens().border)
        .child(
            label(move || tr(&s_label.locale, &action_label_key(id_str)))
                .text_sm()
                .flex_shrink_0()
                .style_with(move |s| {
                    s.w(px(170.0 * font_scale().clamp(1.0, 1.3)))
                })
                .number_of_lines(1)
                .truncate(),
        )
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .justify_end()
                .gap_1()
                .flex_wrap()
                .child(each(
                    move || keys_for(&s_keys.hotkey_draft.get(), id_str),
                    |k| k.clone(),
                    |k, _| {
                        view().child(badge(
                            move || k.get(),
                            BadgeVariant::Neutral,
                            BadgeSize::Small,
                        ))
                    },
                ))
                .child(when(
                    move || keys_for(&s_keys_cond.hotkey_draft.get(), id_str).is_empty(),
                    move || {
                        let s = s_keys_cond.clone();
                        caption(move || tr(&s.locale, "hotkeys.no_keys"))
                    },
                )),
        )
        .child(
            button(
                move || {
                    if s_set_label.hotkey_capture.get() == Some(action_id) {
                        tr(&s_set_label.locale, "hotkeys.capture_cancel")
                    } else {
                        tr(&s_set_label.locale, "hotkeys.set_key")
                    }
                },
                ButtonVariant::Secondary,
                ControlSize::Small,
                move || {
                    if s_set_press.hotkey_capture.get_untracked() == Some(action_id) {
                        s_set_press.hotkey_capture.set(None);
                    } else {
                        s_set_press.begin_hotkey_capture(action_id);
                    }
                },
            )
            .selected(move || s_set_cond.hotkey_capture.get() == Some(action_id)),
        )
        .child(
            view().tooltip(tip(move || tr(&s_reset.locale, "hotkeys.reset_one"))).child(
                icon_button(
                    "↺",
                    move || tr(&s_reset.locale, "hotkeys.reset_one"),
                    ButtonVariant::Ghost,
                    ControlSize::Small,
                    move || s_reset.reset_hotkey_action(action_id),
                ),
            ),
        )
}

/// Action ids that the app's key handlers understand (everything in the
/// persisted model; Quit is platform-conditional).
pub fn is_known_action(id: &str) -> bool {
    siv_core::hotkeys::model::action_id_from_str(id).is_some()
}

/// Helper for tests / other modules: the current draft keys of an action.
pub fn draft_keys(state: AppState, action: HotkeyActionId) -> Vec<String> {
    keys_for(
        &state.hotkey_draft.get_untracked(),
        siv_core::hotkeys::model::action_id_to_str(action),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use siv_core::hotkeys::model::{
        HotkeyBindingEntry, default_hotkey_config_file, HOTKEYS_FILE_VERSION,
    };

    #[test]
    fn keys_for_reads_enabled_entries() {
        let config = default_hotkey_config_file();
        let keys = keys_for(&config, "toggle_settings");
        assert_eq!(keys, vec!["F1".to_string()]);
        assert!(keys_for(&config, "not_an_action").is_empty());
        let mut disabled = config.clone();
        disabled.bindings.push(HotkeyBindingEntry {
            action_id: "cursor".into(),
            keys: vec!["X".into()],
            enabled: false,
            comment: String::new(),
        });
        assert!(keys_for(&disabled, "cursor").is_empty());
    }

    #[test]
    fn conflict_lines_report_duplicate_chords() {
        let config = HotkeyConfigFile {
            version: HOTKEYS_FILE_VERSION,
            bindings: vec![
                HotkeyBindingEntry {
                    action_id: "next_image".into(),
                    keys: vec!["Right".into()],
                    enabled: true,
                    comment: String::new(),
                },
                HotkeyBindingEntry {
                    action_id: "prev_image".into(),
                    keys: vec!["Right".into()],
                    enabled: true,
                    comment: String::new(),
                },
            ],
        };
        let label = |id: &str| -> String {
            match id {
                "next_image" => "Next".to_string(),
                "prev_image" => "Prev".to_string(),
                other => other.to_string(),
            }
        };
        let lines = conflict_lines(&config, &label, "{key}: {actions}", "warnings: {count}");
        assert!(lines.iter().any(|l| l == "Right: Next / Prev"), "lines: {lines:?}");
    }

    #[test]
    fn no_conflicts_for_default_config() {
        let config = default_hotkey_config_file();
        let label = |id: &str| id.to_string();
        let lines = conflict_lines(&config, &label, "C:{key}", "W:{count}");
        assert!(!lines.iter().any(|l| l.starts_with("C:")), "unexpected conflicts: {lines:?}");
    }

    #[test]
    fn action_labels_exist_for_all_descriptors() {
        let _guard = crate::i18n::LOCALE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        rust_i18n::set_locale("en");
        for desc in all_action_descriptors() {
            let key = action_label_key(desc.id_str);
            let text = rust_i18n::t!(key).into_owned();
            assert_ne!(text, key, "missing locale key {key}");
        }
        assert!(is_known_action("toggle_goto"));
        assert!(!is_known_action("nope"));
    }
}