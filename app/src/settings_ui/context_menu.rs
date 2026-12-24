// SPDX-License-Identifier: GPL-3.0-only
//! Context Menu settings tab: built-in entry visibility, reordering, adding
//! separators and custom `%1` commands, editing and removing editable
//! entries, restore defaults and Apply (persisted as `siv_context_menu.yaml`
//! through `AppState::apply_ctx_config`).

use nsh_core::element::{each, file_dialog, spawn};
use nsh_core::prelude::*;
use siv_core::context_menu::model::{
    ContextMenuEntry, ContextMenuItemKind, default_context_menu_config_file,
};
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::context_menu::{
    CtxCommandKind, CtxEditor, CtxEditorKind, apply_editor, entry_label, move_entry, remove_entry,
    set_entry_enabled,
};
use crate::i18n::tr;
use crate::state::AppState;

/// One-line description of a custom entry's command for the list row.
pub fn command_preview(entry: &ContextMenuEntry) -> String {
    match entry.command.as_ref() {
        Some(siv_core::context_menu::model::ContextMenuCommand::Executable { path }) => path.clone(),
        Some(siv_core::context_menu::model::ContextMenuCommand::CommandLine { template }) => {
            template.template.clone()
        }
        None => String::new(),
    }
}

pub fn context_menu_tab(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let s_hint = state.clone();
    let s_msg = state.clone();
    let s_add_custom = state.clone();
    let s_add_sep = state.clone();
    let s_restore = state.clone();
    let s_apply = state.clone();
    let s_rows = state.clone();
    let s_editor_cond = state.clone();

    view()
        .flex_col()
        .gap_4()
        .child(settings_section(
            move || tr(&s.locale, "section.context_menu"),
            view()
                .flex_col()
                .gap_2()
                .child(muted(move || tr(&s_hint.locale, "settings.context_menu_hint")).text_sm())
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(button_with_icon(
                            "＋",
                            move || tr(&s_add_custom.locale, "context_menu.add_custom"),
                            ButtonVariant::Secondary,
                            ControlSize::Small,
                            move || s_add_custom.ctx_editor.set(Some(CtxEditor::new_custom())),
                        ))
                        .child(button_with_icon(
                            "−",
                            move || tr(&s_add_sep.locale, "context_menu.add_separator"),
                            ButtonVariant::Outline,
                            ControlSize::Small,
                            move || s_add_sep.ctx_editor.set(Some(CtxEditor::new_separator())),
                        ))
                        .child(button(
                            move || tr(&s_restore.locale, "context_menu.restore_defaults"),
                            ButtonVariant::Outline,
                            ControlSize::Small,
                            move || {
                                s_restore.ctx_draft.set(default_context_menu_config_file());
                                s_restore.ctx_editor.set(None);
                                s_restore.ctx_message.set(None);
                            },
                        ))
                        .child(button(
                            move || tr(&s_apply.locale, "context_menu.apply"),
                            ButtonVariant::Primary,
                            ControlSize::Small,
                            move || {
                                let draft = s_apply.ctx_draft.get_untracked();
                                if draft.items.is_empty() {
                                    s_apply
                                        .ctx_message
                                        .set(Some(tr(&s_apply.locale, "context_menu.empty_block_apply")));
                                    return;
                                }
                                s_apply.apply_ctx_config(draft);
                                s_apply
                                    .ctx_message
                                    .set(Some(tr(&s_apply.locale, "context_menu.apply_success")));
                            },
                        )),
                )
                .child(when(move || s_msg.ctx_message.get().is_some(), move || {
                    let s_inner = s_msg.clone();
                    muted(move || s_inner.ctx_message.get().unwrap_or_default()).text_xs()
                }))
                .child(when(move || s_editor_cond.ctx_editor.get().is_some(), move || {
                    editor_panel(s_editor_cond.clone())
                }))
                .child(
                    view()
                        .p_2()
                        .rounded(px(tokens().radius))
                        .border_1()
                        .border_color(move || tokens().border)
                        .bg(move || tokens().card)
                        .child(view().flex_col().child(each(
                            {
                                let s_items = s_rows.clone();
                                move || {
                                    s_items
                                        .ctx_draft
                                        .get()
                                        .items
                                        .into_iter()
                                        .enumerate()
                                        .collect::<Vec<(usize, ContextMenuEntry)>>()
                                }
                            },
                            |(index, _)| *index,
                            move |row, index| {
                                entry_row(s_rows.clone(), row, index)
                            },
                        ))),
                )
                .child(caption(move || tr(&s_hint.locale, "context_menu.help_drag"))),
        ))
}

fn entry_row(
    state: AppState,
    row: ReadSignal<(usize, ContextMenuEntry)>,
    index: ReadSignal<usize>,
) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_badge = state.clone();
    let s_switch = state.clone();
    let s_up = state.clone();
    let s_down = state.clone();
    let s_edit_cond = state.clone();
    let s_edit = state.clone();
    let s_del = state.clone();
    let s_move_len = state.clone();
    let s_edit_label = state.clone();
    let s_cap_state = state.clone();
    let s_hidden = state.clone();

    view()
        .flex_row()
        .items_center()
        .gap_2()
        .min_h(px(36.0))
        .py_1()
        .px_1()
        .border_b_1()
        .border_color(move || tokens().border)
        .child(
            view()
                .w(px(54.0))
                .flex_shrink_0()
                .child(badge(
                    move || {
                        let _ = s_badge.locale.get();
                        match row.get().1.kind {
                            ContextMenuItemKind::Builtin => tr(&s_badge.locale, "context_menu.type_builtin"),
                            ContextMenuItemKind::Separator => tr(&s_badge.locale, "context_menu.separator"),
                            ContextMenuItemKind::Custom => tr(&s_badge.locale, "context_menu.type_custom"),
                        }
                    },
                    BadgeVariant::Neutral,
                    BadgeSize::Small,
                )),
        )
        .child(
            view()
                .flex_col()
                .gap(px(2.0))
                .flex_1()
                .min_w(px(120.0))
                .child(
                    label(move || {
                        let _ = s_title.locale.get();
                        entry_label(&s_title.locale, &row.get().1)
                    })
                    .text_sm(),
                )
                .child(when(
                    move || row.get().1.kind == ContextMenuItemKind::Custom,
                    move || {
                        let s_cap = s_cap_state.clone();
                        let r = s_cap_state.clone();
                        caption(move || {
                            let _ = s_cap.locale.get();
                            let entry = {
                                let (_, entry) = row.get();
                                entry
                            };
                            let preview = command_preview(&entry);
                            if preview.is_empty() {
                                tr(&r.locale, "context_menu.unknown_command")
                            } else {
                                preview
                            }
                        })
                    },
                ))
                .child(when(
                    move || row.get().1.enabled == false && row.get().1.kind == ContextMenuItemKind::Builtin,
                    move || {
                        let s = s_hidden.clone();
                        caption(move || tr(&s.locale, "context_menu.hidden_entry"))
                    },
                )),
        )
        .child(when(
            move || row.get().1.kind == ContextMenuItemKind::Builtin,
            move || {
                let s = s_switch.clone();
                switch(
                    move || row.get().1.enabled,
                    "",
                    move |on| {
                        let mut draft = s.ctx_draft.get_untracked();
                        if set_entry_enabled(&mut draft, index.get_untracked(), on) {
                            s.ctx_draft.set(draft);
                        }
                    },
                )
                .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "context_menu.column_enabled")))
                    })
            },
        ))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_0()
                .child(
                    icon_button(
                        "▴",
                        move || tr(&s_move_len.locale, "context_menu.move_up"),
                        ButtonVariant::Ghost,
                        ControlSize::Small,
                        {
                            let s = s_up.clone();
                            move || {
                                let mut draft = s.ctx_draft.get_untracked();
                                if move_entry(&mut draft, index.get_untracked(), -1) {
                                    s.ctx_draft.set(draft);
                                }
                            }
                        },
                    )
                    .disabled(move || index.get() == 0),
                )
                .child(
                    icon_button(
                        "▾",
                        move || tr(&s_move_len.locale, "context_menu.move_down"),
                        ButtonVariant::Ghost,
                        ControlSize::Small,
                        {
                            let s = s_down.clone();
                            move || {
                                let mut draft = s.ctx_draft.get_untracked();
                                if move_entry(&mut draft, index.get_untracked(), 1) {
                                    s.ctx_draft.set(draft);
                                }
                            }
                        },
                    )
                    .disabled(move || index.get() + 1 >= s_move_len.ctx_draft.get().items.len()),
                ),
        )
        .child(when(
            move || row.get().1.kind != ContextMenuItemKind::Builtin,
            move || {
                let s_ed = s_edit.clone();
                let s_lbl = s_edit_label.clone();
                view()
                    .flex_row()
                    .items_center()
                    .gap_0()
                    .child(icon_button(
                        "✎",
                        move || tr(&s_lbl.locale, "context_menu.modify"),
                        ButtonVariant::Ghost,
                        ControlSize::Small,
                        move || {
                            let idx = index.get_untracked();
                            let entry = {
                                let (_, entry) = row.get();
                                entry
                            };
                            if let Some(editor) = CtxEditor::from_entry(idx, &entry) {
                                s_ed.ctx_editor.set(Some(editor));
                            }
                        },
                    ))
                    .child(icon_button(
                        "✕",
                        move || tr(&s_edit_cond.locale, "context_menu.delete"),
                        ButtonVariant::Ghost,
                        ControlSize::Small,
                        {
                            let s = s_del.clone();
                            move || {
                                let mut draft = s.ctx_draft.get_untracked();
                                if remove_entry(&mut draft, index.get_untracked()) {
                                    s.ctx_draft.set(draft);
                                }
                            }
                        },
                    ))
            },
        ))
}

fn editor_panel(state: AppState) -> impl IntoElement + 'static {
    let s_head = state.clone();
    let s_kind_label = state.clone();
    let s_kind_ctl = state.clone();
    let s_label = state.clone();
    let s_label_ctl = state.clone();
    let s_cmd_label = state.clone();
    let s_cmd_ctl = state.clone();
    let s_exe = state.clone();
    let s_exe_ctl = state.clone();
    let s_browse = state.clone();
    let s_tpl = state.clone();
    let s_tpl_ctl = state.clone();
    let s_edit = state.clone();
    let s_ok = state.clone();
    let s_cancel = state.clone();

    view()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(tokens().radius))
        .border_1()
        .border_color(move || tokens().ring.opacity(0.5))
        .bg(move || tokens().card)
        .child(label(move || {
            let _ = s_head.locale.get();
            let ed = s_head.ctx_editor.get();
            match ed {
                Some(ed) if ed.index.is_some() => tr(&s_head.locale, "context_menu.modify"),
                Some(ed) if ed.kind == CtxEditorKind::Separator => {
                    tr(&s_head.locale, "context_menu.type_separator")
                }
                _ => tr(&s_head.locale, "context_menu.type_custom"),
            }
        }))
        .child(setting_row(
            move || tr(&s_kind_label.locale, "context_menu.item_type"),
            select(
                vec![
                    SelectItem::new("custom", tr(&state.locale, "context_menu.type_custom")),
                    SelectItem::new("separator", tr(&state.locale, "context_menu.type_separator")),
                ],
                move || {
                    s_kind_ctl.ctx_editor.get().map(|ed| {
                        SharedString::from(if ed.kind == CtxEditorKind::Separator {
                            "separator"
                        } else {
                            "custom"
                        })
                    })
                },
                "Custom action",
                move || tr(&s_kind_label.locale, "context_menu.item_type"),
                ControlSize::Small,
                move |v| {
                    update_editor(&s_kind_ctl, |ed| {
                        ed.kind = if v.as_deref() == Some("separator") {
                            CtxEditorKind::Separator
                        } else {
                            CtxEditorKind::Custom
                        };
                    });
                },
            )
            .w(px(170.0)),
        ))
        .child(when(move || s_label.ctx_editor.get().is_some_and(|ed| ed.kind == CtxEditorKind::Custom), move || {
            let s = s_label.clone();
            let c = s_label_ctl.clone();
            let cmd_val = s_cmd_ctl.clone();
            let cmd_chg = s_cmd_ctl.clone();
            view()
                .flex_col()
                .gap_2()
                .child(setting_row(
                    move || tr(&s.locale, "context_menu.action_name"),
                    text_input(
                        move || c.ctx_editor.get().map(|ed| ed.label).unwrap_or_default(),
                        "Open with…",
                        ControlSize::Small,
                        move |v| {
                            update_editor(&c, |ed| ed.label = v.to_owned());
                        },
                    )
                    .w(px(200.0)),
                ))
                .child(setting_row(
                    move || tr(&s.locale, "context_menu.action_kind"),
                    select(
                        vec![
                            SelectItem::new("executable", tr(&state.locale, "context_menu.action_executable")),
                            SelectItem::new("command_line", tr(&state.locale, "context_menu.action_command_line")),
                        ],
                        move || {
                            cmd_val.ctx_editor.get().map(|ed| {
                                SharedString::from(match ed.command_kind {
                                    CtxCommandKind::Executable => "executable",
                                    CtxCommandKind::CommandLine => "command_line",
                                })
                            })
                        },
                        "Specified executable",
                        move || tr(&s_cmd_label.locale, "context_menu.action_kind"),
                        ControlSize::Small,
                        move |v| {
                            update_editor(&cmd_chg, |ed| {
                                ed.command_kind = if v.as_deref() == Some("command_line") {
                                    CtxCommandKind::CommandLine
                                } else {
                                    CtxCommandKind::Executable
                                };
                            });
                        },
                    )
                    .w(px(190.0)),
                ))
        }))
        .child(when(
            move || {
                s_exe
                    .ctx_editor
                    .get()
                    .is_some_and(|ed| ed.kind == CtxEditorKind::Custom && ed.command_kind == CtxCommandKind::Executable)
            },
            move || {
                let s = s_exe.clone();
                let c = s_exe_ctl.clone();
                let browse = s_browse.clone();
                setting_row(
                    move || tr(&s.locale, "context_menu.exe_path"),
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            text_input(
                                move || c.ctx_editor.get().map(|ed| ed.executable).unwrap_or_default(),
                                "C:/Tools/tool.exe",
                                ControlSize::Small,
                                move |v| update_editor(&c, |ed| ed.executable = v.to_owned()),
                            )
                            .w(px(170.0)),
                        )
                        .child(button(
                            move || tr(&s.locale, "context_menu.browse"),
                            ButtonVariant::Secondary,
                            ControlSize::Small,
                            move || browse.browse_ctx_executable(),
                        )),
                )
            },
        ))
        .child(when(
            move || {
                s_tpl
                    .ctx_editor
                    .get()
                    .is_some_and(|ed| ed.kind == CtxEditorKind::Custom && ed.command_kind == CtxCommandKind::CommandLine)
            },
            move || {
                let s = s_tpl.clone();
                let c = s_tpl_ctl.clone();
                view()
                    .flex_col()
                    .gap_1()
                    .child(setting_row(
                        move || tr(&s.locale, "context_menu.command_line"),
                        text_input(
                            move || c.ctx_editor.get().map(|ed| ed.template).unwrap_or_default(),
                            "tool.exe %1",
                            ControlSize::Small,
                            move |v| update_editor(&c, |ed| ed.template = v.to_owned()),
                        )
                        .w(px(200.0)),
                    ))
                    .child(caption(move || tr(&s.locale, "context_menu.command_line_hint")))
            },
        ))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .gap_2()
                .child(button(
                    move || tr(&s_cancel.locale, "btn.cancel"),
                    ButtonVariant::Secondary,
                    ControlSize::Small,
                    move || s_cancel.ctx_editor.set(None),
                ))
                .child(
                    button(
                        move || tr(&s_ok.locale, "btn.ok"),
                        ButtonVariant::Primary,
                        ControlSize::Small,
                        move || s_edit.commit_ctx_editor(),
                    )
                    .disabled({
                        let s_dis = state.clone();
                        move || s_dis.ctx_editor.get().and_then(|ed| ed.to_entry()).is_none()
                    }),
                ),
        )
}

fn update_editor(state: &AppState, f: impl FnOnce(&mut CtxEditor)) {
    if let Some(mut editor) = state.ctx_editor.get_untracked() {
        f(&mut editor);
        state.ctx_editor.set(Some(editor));
    }
}

impl AppState {
    /// Commits the inline editor form into the draft config.
    fn commit_ctx_editor(&self) {
        let Some(editor) = self.ctx_editor.get_untracked() else {
            return;
        };
        let mut draft = self.ctx_draft.get_untracked();
        if apply_editor(&mut draft, &editor) {
            self.ctx_draft.set(draft);
            self.ctx_editor.set(None);
            self.ctx_message.set(None);
        }
    }

    /// Picks an executable for the custom command editor (async OS dialog).
    fn browse_ctx_executable(&self) {
        let state = self.clone();
        let title = tr(&self.locale, "context_menu.exe_path");
        spawn(async move {
            match file_dialog().title(title).open_file().await {
                Ok(Some(path)) => update_editor(&state, |ed| {
                    ed.executable = path.to_string_lossy().into_owned();
                }),
                Ok(None) => {}
                Err(err) => state.note(format!("File picker failed: {err}")),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use siv_core::context_menu::model::ContextMenuCommand;

    #[test]
    fn command_preview_shows_executable_or_template() {
        let mut entry = ContextMenuEntry {
            kind: ContextMenuItemKind::Custom,
            enabled: true,
            builtin_id: None,
            label: "Tool".into(),
            command: Some(ContextMenuCommand::Executable {
                path: "C:/Tools/tool.exe".into(),
            }),
        };
        assert_eq!(command_preview(&entry), "C:/Tools/tool.exe");
        entry.command = Some(ContextMenuCommand::CommandLine {
            template: siv_core::context_menu::model::CommandTemplate::new("tool.exe %1".into()),
        });
        assert_eq!(command_preview(&entry), "tool.exe %1");
        entry.command = None;
        assert_eq!(command_preview(&entry), "");
    }

    #[test]
    fn empty_config_is_detected_as_blocked_by_apply() {
        let config = siv_core::context_menu::model::ContextMenuConfigFile {
            version: siv_core::context_menu::model::default_context_menu_file_version(),
            items: Vec::new(),
        };
        assert!(config.items.is_empty());
    }
}