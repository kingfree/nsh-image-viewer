// SPDX-License-Identifier: GPL-3.0-only
//! File copy / cut target dialog (upstream `src/ui/dialogs/file_copy_cut.rs`).
//!
//! The dialog picks a target directory (remembered in
//! `Settings::last_copy_cut_dir`) and an overwrite flag. The actual copy /
//! move (upstream `src/app/rendering/file_ops.rs`) lives in `siv-extras`;
//! [copy_cut_seam] is the single hook that will call it.

use std::path::{Path, PathBuf};

use nsh_core::element::{file_dialog, spawn};
use nsh_core::prelude::*;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::dialogs::DialogId;
use crate::i18n::tr;
use crate::state::AppState;

/// Why a typed target directory cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetError {
    Empty,
    NotADirectory,
}

/// Validates the typed target directory. A path that does not exist yet is
/// allowed (the file-ops backend creates it, upstream `err_create_dir`); an
/// existing file is rejected.
pub fn validate_target(input: &str) -> Result<PathBuf, TargetError> {
    let text = input.trim();
    if text.is_empty() {
        return Err(TargetError::Empty);
    }
    let path = PathBuf::from(text);
    if path.exists() && !path.is_dir() {
        return Err(TargetError::NotADirectory);
    }
    Ok(path)
}

/// The file-operations seam. Returns the status-bar message to show.
///
/// When `siv-extras` lands its file-ops module this function is the only
/// place that changes: copy/move `src` into `dir` respecting `overwrite`.
pub fn copy_cut_seam(src: &Path, dir: &Path, overwrite: bool, cut: bool) -> Result<String, String> {
    log::info!(
        target: "app.fileops",
        "file ops seam (not wired yet): {} {:?} -> {:?} overwrite={}",
        if cut { "cut" } else { "copy" },
        src,
        dir,
        overwrite
    );
    Err(format!(
        "{}: {} -> {} (file operations arrive with siv-extras)",
        if cut { "Cut" } else { "Copy" },
        src.display(),
        dir.display()
    ))
}

/// The delete seam used by the Delete / Shift+Delete actions and the context
/// menu. Returns the status-bar message to show.
pub fn delete_current(path: Option<&str>, permanent: bool) -> String {
    match path {
        Some(path) => {
            log::info!(
                target: "app.fileops",
                "delete seam (not wired yet): {} {:?}",
                if permanent { "permanently delete" } else { "move to recycle bin" },
                path
            );
            format!(
                "{} is not available yet (file operations arrive with siv-extras)",
                if permanent { "Permanent delete" } else { "Delete" }
            )
        }
        None => "No image selected".to_string(),
    }
}

impl AppState {
    /// Opens the Copy-to / Cut-to dialog with the remembered target folder.
    pub fn open_copy_cut_dialog(&self, cut: bool) {
        let start = self
            .settings
            .get_untracked()
            .last_copy_cut_dir
            .or_else(|| self.last_image_dir.borrow().clone())
            .or_else(|| self.settings.get_untracked().last_image_dir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.copy_cut_dir.set(start);
        self.copy_cut_overwrite.set(false);
        self.copy_cut_error.set(None);
        self.open_dialog(if cut { DialogId::CutTo } else { DialogId::CopyTo });
    }

    /// Shows the folder picker and writes the chosen directory into the
    /// dialog's target field.
    pub fn browse_copy_cut_dir(&self) {
        let state = self.clone();
        let title = tr(&self.locale, "file_copy_cut.prompt");
        let start = self.copy_cut_dir.get_untracked();
        spawn(async move {
            let mut dialog = file_dialog().title(title);
            if !start.trim().is_empty() && Path::new(start.trim()).is_dir() {
                dialog = dialog.directory(PathBuf::from(start.trim()));
            }
            match dialog.open_folder().await {
                Ok(Some(path)) => {
                    state.copy_cut_dir.set(path.to_string_lossy().into_owned());
                    state.copy_cut_error.set(None);
                }
                Ok(None) => {}
                Err(err) => state.note(format!("Folder picker failed: {err}")),
            }
        });
    }

    /// Validates the target, remembers it in the settings document and runs
    /// the file-ops seam. The dialog closes on success or on a seam miss.
    pub fn submit_copy_cut(&self, cut: bool) {
        let _ = self.copy_cut_dir.get_untracked();
        let dir = match validate_target(&self.copy_cut_dir.get_untracked()) {
            Ok(dir) => dir,
            Err(error) => {
                let key = match error {
                    TargetError::Empty => "file_copy_cut.err_empty_path",
                    TargetError::NotADirectory => "file_copy_cut.err_not_a_directory",
                };
                self.copy_cut_error.set(Some(tr(&self.locale, key)));
                return;
            }
        };
        let source = self.file_path.get_untracked().map(PathBuf::from);
        let overwrite = self.copy_cut_overwrite.get_untracked();
        self.update_settings(|s| {
            s.last_copy_cut_dir = Some(dir.clone());
        });
        self.close_dialog();
        match source {
            Some(src) => match copy_cut_seam(&src, &dir, overwrite, cut) {
                Ok(message) => self.note(message),
                Err(message) => self.note(message),
            },
            None => self.note("No image selected"),
        }
    }
}

/// The Copy-to / Cut-to modal.
pub fn copy_cut_dialog(state: AppState, cut: bool) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_desc = state.clone();
    let s_close = state.clone();
    let s_cancel = state.clone();
    let s_ok = state.clone();
    let s_ok_folder = state.clone();
    let s_dir = state.clone();
    let s_browse = state.clone();
    let s_seam = state.clone();
    let s_overwrite = state.clone();
    let s_err_cond = state.clone();
    let s_err = state.clone();

    modal_dialog()
        .title(move || {
            tr(
                &s_title.locale,
                if cut {
                    "file_copy_cut.title_cut"
                } else {
                    "file_copy_cut.title_copy"
                },
            )
        })
        .description(move || s_desc.file_name.get().map(SharedString::from))
        .width(460.0)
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
                .child(button(
                    move || tr(&s_ok.locale, "btn.ok"),
                    ButtonVariant::Primary,
                    ControlSize::Medium,
                    move || s_ok.submit_copy_cut(cut),
                )),
        )
        .child(
            view()
                .flex_col()
                .gap_3()
                .child(label(move || tr(&s_dir.locale, "file_copy_cut.prompt")))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            text_input(
                                move || s_dir.copy_cut_dir.get(),
                                "/path/to/folder",
                                ControlSize::Medium,
                                move |v| s_dir.set_copy_cut_dir(v),
                            )
                            .auto_focus(true)
                            .on_submit(move |_text: &str| s_ok_folder.submit_copy_cut(cut)),
                        )
                        .child(button(
                            move || tr(&s_browse.locale, "file_copy_cut.browse"),
                            ButtonVariant::Secondary,
                            ControlSize::Medium,
                            move || s_browse.browse_copy_cut_dir(),
                        )),
                )
                .child(
                    checkbox(
                        move || s_overwrite.copy_cut_overwrite.get(),
                        move || tr(&s_overwrite.locale, "file_copy_cut.overwrite_if_exists"),
                        move |on| s_overwrite.copy_cut_overwrite.set(on),
                    ),
                )
                .child(when(
                    move || s_err_cond.copy_cut_error.get().is_some(),
                    move || {
                        let s_inner = s_err.clone();
                        error_text(move || s_inner.copy_cut_error.get().unwrap_or_default())
                    },
                ))
                .child(
                    view()
                        .p_2()
                        .rounded(px(tokens().radius_sm))
                        .bg(move || tokens().muted)
                        .child(caption(move || tr(&s_seam.locale, "file_copy_cut.seam_hint"))),
                ),
        )
}

impl AppState {
    fn set_copy_cut_dir(&self, value: &str) {
        if self.copy_cut_dir.get_untracked() != value {
            self.copy_cut_dir.set(value.to_owned());
        }
        if self.copy_cut_error.get_untracked().is_some() {
            self.copy_cut_error.set(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_must_not_be_empty_or_a_file() {
        assert_eq!(validate_target("   "), Err(TargetError::Empty));
        let dir = std::env::temp_dir();
        assert!(validate_target(&dir.to_string_lossy()).is_ok());
        let file = dir.join("siv-copy-cut-test-file.txt");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(
            validate_target(&file.to_string_lossy()),
            Err(TargetError::NotADirectory)
        );
        let _ = std::fs::remove_file(&file);
        let missing = dir.join("siv-copy-cut-missing-dir");
        assert!(validate_target(&missing.to_string_lossy()).is_ok());
    }

    #[test]
    fn seam_reports_pending_backend() {
        let res = copy_cut_seam(Path::new("a.jpg"), Path::new("out"), false, false);
        assert!(res.unwrap_err().contains("siv-extras"));
        assert!(delete_current(None, false).contains("No image"));
        assert!(delete_current(Some("a.jpg"), true).contains("siv-extras"));
    }
}