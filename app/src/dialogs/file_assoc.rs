// SPDX-License-Identifier: GPL-3.0-only
//! Windows file-association checklist dialog (upstream
//! `src/ui/dialogs/file_assoc.rs`).
//!
//! The format list comes from `siv_core::formats::get_registry()` (loaded on
//! a worker at boot). Registering / removing the registry entries through
//! `siv-extras` lands in a later wave; [register_associations] and
//! [unregister_associations] are the hooks.

use siv_core::formats::{FormatGroup, get_registry};
use nsh_core::prelude::*;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::dialogs::DialogId;
use crate::i18n::tr;
use crate::state::AppState;

/// One image format offered in the association checklist.
#[derive(Debug, Clone, PartialEq)]
pub struct FormatRow {
    pub extension: String,
    pub group: FormatGroup,
    pub description: String,
}

/// Snapshots the format registry into plain rows (called on a worker thread
/// at boot: constructing the registry discovers camera RAW extensions).
pub fn load_format_rows() -> Vec<FormatRow> {
    let registry = get_registry().read();
    let mut rows: Vec<FormatRow> = registry
        .formats
        .iter()
        .map(|f| FormatRow {
            extension: f.extension.clone(),
            group: f.group,
            description: f.description.clone(),
        })
        .collect();
    rows.sort_by(|a, b| a.extension.cmp(&b.extension));
    rows
}

/// The locale key of a format group heading.
pub fn group_label_key(group: FormatGroup) -> &'static str {
    match group {
        FormatGroup::Standard => "win.group_standard",
        FormatGroup::Pro => "win.group_pro",
        FormatGroup::WicSystem => "win.group_wic_system",
        FormatGroup::WicRaw => "win.group_wic_raw",
        FormatGroup::Others => "win.group_others",
    }
}

/// The groups in upstream display order.
pub const GROUPS: &[FormatGroup] = &[
    FormatGroup::Standard,
    FormatGroup::Pro,
    FormatGroup::WicSystem,
    FormatGroup::WicRaw,
    FormatGroup::Others,
];

/// Checks / unchecks `ext` in the selection list.
pub fn set_extension_selected(selected: &mut Vec<String>, ext: &str, on: bool) {
    selected.retain(|e| !e.eq_ignore_ascii_case(ext));
    if on {
        selected.push(ext.to_string());
    }
}

/// File-association backend seam: registers `extensions` with Windows.
/// Returns the status-bar / alert message to show.
pub fn register_associations(extensions: &[String]) -> Result<String, String> {
    log::info!(
        target: "app.assoc",
        "association seam (not wired yet): register {} formats: {}",
        extensions.len(),
        extensions.join(",")
    );
    Err("File association backend arrives with siv-extras (not registered)".to_string())
}

/// File-association backend seam: removes all associations created by the app.
pub fn unregister_associations() -> String {
    log::warn!(target: "app.assoc", "association seam (not wired yet): unregister all");
    "File association backend arrives with siv-extras (nothing removed)".to_string()
}

impl AppState {
    /// Opens the association checklist dialog (pre-selecting every format the
    /// first time the list arrives).
    pub fn open_file_assoc_dialog(&self) {
        if self.assoc_selected.get_untracked().is_empty()
            && !self.formats.get_untracked().is_empty()
            && !self.assoc_touched.get_untracked()
        {
            self.assoc_selected.set(
                self.formats
                    .get_untracked()
                    .into_iter()
                    .map(|f| f.extension)
                    .collect(),
            );
        }
        self.open_dialog(DialogId::FileAssoc);
    }

    /// Calls the association seam with the checked formats and closes the
    /// dialog.
    pub fn submit_file_assoc(&self) {
        let extensions = self.assoc_selected.get_untracked();
        self.close_dialog();
        if extensions.is_empty() {
            return;
        }
        match register_associations(&extensions) {
            Ok(message) | Err(message) => self.note(message),
        }
    }
}

/// The file-association checklist modal.
pub fn file_assoc_dialog(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_close = state.clone();
    let s_cancel = state.clone();
    let s_apply = state.clone();
    let s_all = state.clone();
    let s_none = state.clone();
    let formats = state.formats.get_untracked();

    let mut groups = view().flex_col().gap_3();
    for group in GROUPS {
        let rows: Vec<FormatRow> = formats
            .iter()
            .filter(|f| f.group == *group)
            .cloned()
            .collect();
        if rows.is_empty() {
            continue;
        }
        let s_locale = state.clone();
        let mut flow = view().flex_row().flex_wrap().gap_x(px(12.0)).gap_y(px(4.0));
        for row in rows {
            let s_checked = state.clone();
            let s_change = state.clone();
            let ext_a = row.extension.clone();
            let ext_b = row.extension.clone();
            let ext_c = row.extension.clone();
            flow = flow.child(
                checkbox(
                    move || {
                        s_checked
                            .assoc_selected
                            .get()
                            .iter()
                            .any(|e| e.eq_ignore_ascii_case(&ext_a))
                    },
                    format!(".{}", row.extension),
                    move |on| {
                        let mut next = s_change.assoc_selected.get_untracked();
                        set_extension_selected(&mut next, &ext_b, on);
                        s_change.assoc_touched.set(true);
                        s_change.assoc_selected.set(next);
                    },
                )
                .accessibility_label(ext_c),
            );
        }
        groups = groups.child(
            view()
                .flex_col()
                .gap_1()
                .child(section_heading(move || tr(&s_locale.locale, group_label_key(*group))))
                .child(flow),
        );
    }

    modal_dialog()
        .title(move || crate::context_menu::plain_label(&tr(&s_title.locale, "win.assoc_dialog_title")))
        .width(500.0)
        .on_close(move || s_close.close_dialog())
        .footer(
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .gap_2()
                .child(button(
                    move || tr(&s_cancel.locale, "btn.cancel"),
                    ButtonVariant::Secondary,
                    ControlSize::Medium,
                    move || s_cancel.close_dialog(),
                ))
                .child(
                    button(
                        move || {
                            let _ = s_apply.locale.get();
                            let count = s_apply.assoc_selected.get().len();
                            crate::context_menu::plain_label(&rust_i18n::t!("win.apply_formats", count = count))
                        },
                        ButtonVariant::Primary,
                        ControlSize::Medium,
                        move || s_apply.submit_file_assoc(),
                    )
                    .disabled({
                        let s = state.clone();
                        move || s.assoc_selected.get().is_empty()
                    }),
                ),
        )
        .child(
            view()
                .flex_col()
                .gap_3()
                .child(
                    muted(move || tr(&s_all.locale, "win.assoc_dialog_msg"))
                        .text_sm(),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(button(
                            move || crate::context_menu::plain_label(&tr(&s_all.locale, "btn.select_all")),
                            ButtonVariant::Outline,
                            ControlSize::Small,
                            move || {
                                let all: Vec<String> = s_all
                                    .formats
                                    .get_untracked()
                                    .into_iter()
                                    .map(|f| f.extension)
                                    .collect();
                                s_all.assoc_touched.set(true);
                                s_all.assoc_selected.set(all);
                            },
                        ))
                        .child(button(
                            move || crate::context_menu::plain_label(&tr(&s_none.locale, "btn.deselect_all")),
                            ButtonVariant::Outline,
                            ControlSize::Small,
                            move || {
                                s_none.assoc_touched.set(true);
                                s_none.assoc_selected.set(Vec::new());
                            },
                        )),
                )
                .child(crate::dialogs::scroll_box(
                    250.0,
                    view()
                        .p_2()
                        .rounded(px(tokens().radius))
                        .border_1()
                        .border_color(move || tokens().border)
                        .bg(move || tokens().card)
                        .child(groups),
                ))
                .child(
                    view()
                        .p_2()
                        .rounded(px(tokens().radius_sm))
                        .bg(move || tokens().muted)
                        .child(caption(move || tr(&s_title.locale, "win.assoc_seam_hint"))),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_map_to_upstream_locale_keys() {
        assert_eq!(group_label_key(FormatGroup::Standard), "win.group_standard");
        assert_eq!(group_label_key(FormatGroup::Pro), "win.group_pro");
        assert_eq!(group_label_key(FormatGroup::WicSystem), "win.group_wic_system");
        assert_eq!(group_label_key(FormatGroup::WicRaw), "win.group_wic_raw");
        assert_eq!(group_label_key(FormatGroup::Others), "win.group_others");
        assert_eq!(GROUPS.len(), 5);
    }

    #[test]
    fn selection_toggle_adds_and_removes_case_insensitively() {
        let mut sel = vec!["png".to_string(), "jpg".to_string()];
        set_extension_selected(&mut sel, "PNG", false);
        assert_eq!(sel, vec!["jpg".to_string()]);
        set_extension_selected(&mut sel, "png", true);
        assert_eq!(sel.len(), 2);
        set_extension_selected(&mut sel, "png", true);
        assert_eq!(sel.len(), 2);
    }

    #[test]
    fn seams_report_pending_backend() {
        assert!(register_associations(&["png".into()]).unwrap_err().contains("siv-extras"));
        assert!(unregister_associations().contains("siv-extras"));
    }
}