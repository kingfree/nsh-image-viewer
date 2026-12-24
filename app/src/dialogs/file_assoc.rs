// SPDX-License-Identifier: GPL-3.0-only
//! Windows file-association checklist dialog (upstream `src/ui/dialogs/file_assoc.rs`)
//! wired to `siv_extras::assoc`.
//!
//! The format list comes from `siv_core::formats::get_registry()` (loaded on a worker at
//! boot). Current association status is read on a worker when the dialog opens
//! (`assoc::status`, read-only HKCU queries); registering / removing runs on a worker
//! only when the user presses Apply / confirms Remove (never from tests).

use siv_core::formats::{FormatGroup, get_registry};
use nsh_core::element::blocking;
use nsh_core::prelude::*;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::dialogs::{AlertAction, AlertState, DialogId};
use crate::i18n::tr;
use crate::state::AppState;

/// One image format offered in the association checklist.
#[derive(Debug, Clone, PartialEq)]
pub struct FormatRow {
    pub extension: String,
    pub group: FormatGroup,
    pub description: String,
}

/// Association status of one extension, as shown next to its checkbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtStatusView {
    /// Dotted, lower-case extension (e.g. `.png`).
    pub extension: String,
    /// Registered with this app (default, Open With or legacy entry present).
    pub registered: bool,
    /// Short human-readable detail: "Default", "Open with", "Supported", or "".
    pub detail: String,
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

/// Maps one `siv_extras::assoc::ExtensionStatus` to the dialog's view row.
#[cfg(target_os = "windows")]
pub fn extension_status_view(status: &siv_extras::assoc::ExtensionStatus) -> ExtStatusView {
    // "Registered" for the checklist = at least one of our entries exists for the
    // extension (a full registration sets all four booleans).
    let registered = status.is_registered()
        || status.file_association
        || status.open_with_progid
        || status.supported_type
        || status.legacy_supported_type;
    let detail = if status.file_association {
        "Default"
    } else if status.open_with_progid {
        "Open with"
    } else if status.supported_type || status.legacy_supported_type {
        "Listed"
    } else {
        ""
    };
    ExtStatusView {
        extension: status.ext.clone(),
        registered,
        detail: detail.to_string(),
    }
}

/// Non-Windows builds have no registry associations: report everything unregistered.
#[cfg(not(target_os = "windows"))]
pub fn status_rows(extensions: &[String]) -> Vec<ExtStatusView> {
    extensions
        .iter()
        .map(|ext| ExtStatusView {
            extension: normalize_dotted(ext),
            registered: false,
            detail: String::new(),
        })
        .collect()
}

/// Read-only association status for `extensions` (`siv_extras::assoc::status`).
#[cfg(target_os = "windows")]
pub fn status_rows(extensions: &[String]) -> Vec<ExtStatusView> {
    let status = siv_extras::assoc::status(extensions);
    status.extensions.iter().map(extension_status_view).collect()
}

/// Adds the leading dot and lower-cases an extension for display.
pub fn normalize_dotted(ext: &str) -> String {
    let trimmed = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    format!(".{trimmed}")
}

/// Worker: registers `extensions` with Windows (HKCU writes via siv-extras).
#[cfg(target_os = "windows")]
pub fn register_associations_worker(extensions: &[String]) -> Result<(), String> {
    siv_extras::assoc::register(extensions).map_err(|err| err.to_string())
}

/// Worker: registers `extensions` (unsupported off Windows).
#[cfg(not(target_os = "windows"))]
pub fn register_associations_worker(_extensions: &[String]) -> Result<(), String> {
    Err("File associations are only available on Windows".to_string())
}

/// Worker: removes this app's associations (HKCU writes via siv-extras).
#[cfg(target_os = "windows")]
pub fn unregister_associations_worker(extensions: &[String]) -> Result<(), String> {
    siv_extras::assoc::unregister(extensions).map_err(|err| err.to_string())
}

/// Worker: removes associations (unsupported off Windows).
#[cfg(not(target_os = "windows"))]
pub fn unregister_associations_worker(_extensions: &[String]) -> Result<(), String> {
    Err("File associations are only available on Windows".to_string())
}

impl AppState {
    /// Opens the association checklist dialog (pre-selecting every format the
    /// first time the list arrives) and queries the current status on a worker.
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
        self.assoc_status.set(None);
        self.open_dialog(DialogId::FileAssoc);
        if !self.assoc_selected.get_untracked().is_empty() {
            self.refresh_assoc_status();
        }
    }

    /// Reads the current association status on a worker (read-only registry queries).
    pub fn refresh_assoc_status(&self) {
        let extensions = self.assoc_selected.get_untracked();
        if extensions.is_empty() {
            self.assoc_status.set(None);
            return;
        }
        let state = self.clone();
        self.spawn_task(async move {
            let exts = extensions.clone();
            let rows = blocking(move || status_rows(&exts)).await.ok();
            if let Some(rows) = rows {
                state.assoc_status.set(Some(rows));
            }
        });
    }

    /// Registers the checked formats on a worker and closes the dialog; on
    /// success shows upstream's "File Association Registered" alert, on failure
    /// an error alert.
    pub fn submit_file_assoc(&self) {
        let extensions = self.assoc_selected.get_untracked();
        let _ = self.locale.get();
        if extensions.is_empty() || self.assoc_busy.get_untracked() {
            return;
        }
        self.close_dialog();
        self.assoc_busy.set(true);
        self.note("Registering file associations…");
        let state = self.clone();
        self.spawn_task(async move {
            let exts = extensions.clone();
            let result = blocking(move || register_associations_worker(&exts)).await;
            state.assoc_busy.set(false);
            let _ = state.locale.get();
            match result {
                Ok(Ok(())) => {
                    state.note(format!(
                        "Registered {} file association(s)",
                        extensions.len()
                    ));
                    state.show_alert(AlertState {
                        title: crate::context_menu::plain_label(&tr(&state.locale, "win.assoc_done_title")),
                        message: tr(&state.locale, "win.assoc_done_msg"),
                        confirm_label: tr(&state.locale, "btn.ok"),
                        cancel_label: None,
                        destructive: false,
                        action: AlertAction::None,
                    });
                }
                Ok(Err(message)) => state.assoc_failed(message),
                Err(err) => state.assoc_failed(format!("association worker failed: {err}")),
            }
        });
    }

    /// Removes this app's associations on a worker (confirm alert action, System
    /// tab). Uses the checked formats, else every listed format.
    pub fn remove_associations(&self) {
        let mut extensions = self.assoc_selected.get_untracked();
        if extensions.is_empty() {
            extensions = self
                .formats
                .get_untracked()
                .into_iter()
                .map(|f| f.extension)
                .collect();
        }
        if extensions.is_empty() || self.assoc_busy.get_untracked() {
            return;
        }
        self.assoc_busy.set(true);
        self.note("Removing file associations…");
        let state = self.clone();
        self.spawn_task(async move {
            let exts = extensions.clone();
            let result = blocking(move || unregister_associations_worker(&exts)).await;
            state.assoc_busy.set(false);
            let _ = state.locale.get();
            match result {
                Ok(Ok(())) => {
                    state.note("File associations removed");
                    state.assoc_status.set(None);
                    // Re-query so the next dialog open shows the cleared status.
                    state.refresh_assoc_status();
                }
                Ok(Err(message)) => state.assoc_failed(message),
                Err(err) => state.assoc_failed(format!("association worker failed: {err}")),
            }
        });
    }

    fn assoc_failed(&self, message: String) {
        let _ = self.locale.get();
        log::warn!(target: "app.assoc", "association operation failed: {message}");
        self.show_alert(AlertState {
            title: crate::context_menu::plain_label(&tr(&self.locale, "win.assoc_failed_title")),
            message,
            confirm_label: tr(&self.locale, "btn.ok"),
            cancel_label: None,
            destructive: false,
            action: AlertAction::None,
        });
    }
}

/// Looks up whether `ext` is registered in the current status rows.
fn is_registered_in(rows: &[ExtStatusView], ext: &str) -> bool {
    let dotted = normalize_dotted(ext);
    rows.iter()
        .any(|row| row.extension.eq_ignore_ascii_case(&dotted) && row.registered)
}

/// Builds the grouped checkbox flow; reads `assoc_status` so a `dynamic` wrapper
/// rebuilds the check marks when the worker's status arrives.
fn format_groups(state: AppState, formats: Vec<FormatRow>) -> impl IntoElement + 'static {
    let _ = state.locale.get();
    let status = state.assoc_status.get().unwrap_or_default();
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
            let registered = is_registered_in(&status, &row.extension);
            let detail = status
                .iter()
                .find(|r| r.extension.eq_ignore_ascii_case(&normalize_dotted(&row.extension)))
                .map(|r| r.detail.clone())
                .unwrap_or_default();
            let mut cell = view().flex_row().items_center().gap_1().child(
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
            if registered {
                let _ = &detail;
                cell = cell.child(
                    caption("✓")
                        .text_color(move || tokens().success)
                        .select_none(),
                );
            }
            flow = flow.child(cell);
        }
        groups = groups.child(
            view()
                .flex_col()
                .gap_1()
                .child(section_heading(move || tr(&s_locale.locale, group_label_key(*group))))
                .child(flow),
        );
    }
    groups
}

/// The file-association checklist modal.
pub fn file_assoc_dialog(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_close = state.clone();
    let s_cancel = state.clone();
    let s_apply = state.clone();
    let s_all = state.clone();
    let s_none = state.clone();
    let s_groups = state.clone();
    let s_summary = state.clone();
    let formats = state.formats.get_untracked();

    modal_dialog()
        .title(move || crate::context_menu::plain_label(&tr(&s_title.locale, "win.assoc_dialog_title")))
        .width(520.0)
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
                        move || s.assoc_selected.get().is_empty() || s.assoc_busy.get()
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
                                s_all.refresh_assoc_status();
                            },
                        ))
                        .child(button(
                            move || crate::context_menu::plain_label(&tr(&s_none.locale, "btn.deselect_all")),
                            ButtonVariant::Outline,
                            ControlSize::Small,
                            move || {
                                s_none.assoc_touched.set(true);
                                s_none.assoc_selected.set(Vec::new());
                                s_none.assoc_status.set(None);
                            },
                        )),
                )
                .child(
                    view()
                        .flex_col()
                        .gap_1()
                        .child(caption(move || {
                            let _ = s_summary.locale.get();
                            match s_summary.assoc_status.get() {
                                None => tr(&s_summary.locale, "win.assoc_status_loading"),
                                Some(rows) => {
                                    let registered = rows.iter().filter(|r| r.registered).count();
                                    rust_i18n::t!(
                                        "win.assoc_status_summary",
                                        registered = registered,
                                        total = rows.len()
                                    )
                                    .into_owned()
                                }
                            }
                        }))
                        .child(crate::dialogs::scroll_box(
                            250.0,
                            view()
                                .p_2()
                                .rounded(px(tokens().radius))
                                .border_1()
                                .border_color(move || tokens().border)
                                .bg(move || tokens().card)
                                .child(dynamic(move || {
                                    let s = s_groups.clone();
                                    let formats = formats.clone();
                                    format_groups(s, formats)
                                })),
                        )),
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
    fn extension_display_and_status_lookup() {
        assert_eq!(normalize_dotted("PNG"), ".png");
        assert_eq!(normalize_dotted(".Jpg"), ".jpg");
        let rows = vec![
            ExtStatusView { extension: ".png".into(), registered: true, detail: "Default".into() },
            ExtStatusView { extension: ".jpg".into(), registered: false, detail: String::new() },
        ];
        assert!(is_registered_in(&rows, "png"));
        assert!(is_registered_in(&rows, "PNG"));
        assert!(!is_registered_in(&rows, "jpg"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn status_view_classifies_default_open_with_and_unregistered() {
        use siv_extras::assoc::ExtensionStatus;
        let base = |file_association: bool, open_with: bool, supported: bool| ExtensionStatus {
            ext: ".png".into(),
            supported_type: supported,
            file_association,
            open_with_progid: open_with,
            legacy_supported_type: false,
        };
        let default = extension_status_view(&base(true, true, true));
        assert!(default.registered);
        assert_eq!(default.detail, "Default");
        let open_with = extension_status_view(&base(false, true, false));
        assert!(open_with.registered);
        assert_eq!(open_with.detail, "Open with");
        let listed = extension_status_view(&base(false, false, true));
        assert!(listed.registered);
        assert_eq!(listed.detail, "Listed");
        let none = extension_status_view(&base(false, false, false));
        assert!(!none.registered);
        assert!(none.detail.is_empty());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn status_rows_are_read_only_and_cover_the_request() {
        let rows = status_rows(&["png".into(), "jpg".into()]);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.extension.starts_with('.')));
    }
}