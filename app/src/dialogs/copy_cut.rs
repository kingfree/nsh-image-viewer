// SPDX-License-Identifier: GPL-3.0-only
//! File copy / cut target dialog (upstream `src/ui/dialogs/file_copy_cut.rs`) and the
//! file-operation workers (upstream `src/app/rendering/file_ops.rs`), backed by
//! `siv_extras::ops` (`copy_file_to_dir`, `move_file_to_dir`, `delete_with`).
//!
//! The dialog picks a target directory (remembered in `Settings::last_copy_cut_dir`)
//! and an overwrite flag. The pure `CopyCutDraft` / `FileOpReport` helpers hold the
//! dialog state and the outcome→message mapping so they can be unit-tested without
//! touching the file system; the workers only run from user actions.

use std::path::{Path, PathBuf};
use std::time::Duration;

use nsh_core::element::{blocking, file_dialog};
use nsh_core::prelude::*;
use siv_extras::ops::{
    DeleteMode, FileOpError, FileOpOutcome, copy_file_to_dir, delete_with, move_file_to_dir,
};
use siv_ui::prelude::*;
use siv_ui::theme::tokens;
use siv_viewer::ViewerCommand;

use crate::dialogs::DialogId;
use crate::i18n::tr;
use crate::state::AppState;

/// Upstream `DELETE_FLUSH_DELAY`: lets the OS release handles before a delete.
pub const DELETE_FLUSH_DELAY: Duration = Duration::from_millis(20);
/// Upstream `CUT_FLUSH_DELAY`: lets the OS release handles before a move.
pub const CUT_FLUSH_DELAY: Duration = Duration::from_millis(50);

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

/// A validated copy / cut request for the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOpRequest {
    pub src: PathBuf,
    pub dir: PathBuf,
    pub overwrite: bool,
    pub cut: bool,
}

/// Pure state of the Copy-to / Cut-to dialog (target field, overwrite flag, cut).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyCutDraft {
    pub src: Option<PathBuf>,
    pub dir_input: String,
    pub overwrite: bool,
    pub cut: bool,
}

/// Result of validating the dialog draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyCutSubmit {
    Ready(FileOpRequest),
    NoSource,
    Invalid(TargetError),
}

impl CopyCutDraft {
    /// Initial target text: the remembered copy/cut dir, else the gallery dir.
    pub fn initial_dir_input(last_copy_cut_dir: Option<&Path>, last_image_dir: Option<&Path>) -> String {
        last_copy_cut_dir
            .or(last_image_dir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Validates the draft into a worker request.
    pub fn validate(&self) -> CopyCutSubmit {
        let dir = match validate_target(&self.dir_input) {
            Ok(dir) => dir,
            Err(error) => return CopyCutSubmit::Invalid(error),
        };
        match &self.src {
            Some(src) => CopyCutSubmit::Ready(FileOpRequest {
                src: src.clone(),
                dir,
                overwrite: self.overwrite,
                cut: self.cut,
            }),
            None => CopyCutSubmit::NoSource,
        }
    }
}

/// The locale key and optional `err` detail for a file-op error.
pub fn file_op_error_message(error: &FileOpError) -> String {
    let detail = |e: &String| e.clone();
    match error {
        FileOpError::CreateDirFailed(e) => rust_i18n::t!("file_copy_cut.err_create_dir", err = detail(e)).into_owned(),
        FileOpError::InvalidSource => rust_i18n::t!("file_copy_cut.err_invalid_source").into_owned(),
        FileOpError::SourceNotFound => rust_i18n::t!("file_copy_cut.err_source_not_found").into_owned(),
        FileOpError::TargetFileExists => rust_i18n::t!("file_copy_cut.err_target_exists").into_owned(),
        FileOpError::CopyFailed(e) => rust_i18n::t!("file_copy_cut.err_copy_failed", err = detail(e)).into_owned(),
        FileOpError::MoveFailed(e) => rust_i18n::t!("file_copy_cut.err_move_failed", err = detail(e)).into_owned(),
        FileOpError::RemoveSourceFailed(e) => {
            rust_i18n::t!("file_copy_cut.err_remove_source", err = detail(e)).into_owned()
        }
        FileOpError::TrashFailed(e) | FileOpError::DeleteFailed(e) => {
            rust_i18n::t!("file_copy_cut.err_delete_failed", err = detail(e)).into_owned()
        }
        FileOpError::SamePath => rust_i18n::t!("file_copy_cut.err_same_path").into_owned(),
    }
}

/// What a finished copy / cut / delete should do, as plain data (testable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOpEffect {
    /// Show this status note only.
    Note(String),
    /// Remove `path` from the viewer list, send `FilesChanged`, then note.
    RemoveAndNote { path: PathBuf, note: String },
    /// Show a failure alert (title + message).
    Alert { title: String, message: String },
}

/// Maps a `siv_extras::ops::FileOpOutcome` of a copy/cut/delete to the UI effect.
/// `cut` selects the cut messages; `delete` marks a delete operation.
pub fn effect_for_outcome(outcome: &FileOpOutcome, cut: bool, delete: bool) -> FileOpEffect {
    let name = |p: &Path| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.display().to_string())
    };
    match outcome {
        FileOpOutcome::Copied { dest, overwritten, .. } => FileOpEffect::Note(
            if *overwritten {
                format!("{} (overwritten: {})", rust_i18n::t!("status.copy_success"), name(dest))
            } else {
                format!("{}: {}", rust_i18n::t!("status.copy_success"), name(dest))
            },
        ),
        FileOpOutcome::Moved { dest, cross_volume, .. } => FileOpEffect::RemoveAndNote {
            path: match outcome {
                FileOpOutcome::Moved { src, .. } => src.clone(),
                _ => dest.clone(),
            },
            note: if *cross_volume {
                format!("{} (copied across volumes): {}", rust_i18n::t!("status.cut_success"), name(dest))
            } else {
                format!("{}: {}", rust_i18n::t!("status.cut_success"), name(dest))
            },
        },
        FileOpOutcome::Deleted { path, permanent } => FileOpEffect::RemoveAndNote {
            path: path.clone(),
            note: if *permanent {
                format!("Permanently deleted: {}", name(path))
            } else {
                format!("Moved to Recycle Bin: {}", name(path))
            },
        },
        FileOpOutcome::Unchanged { src, .. } => FileOpEffect::Note(format!(
            "{}: source and target are the same file ({})",
            if delete { "Delete" } else if cut { "Cut" } else { "Copy" },
            name(src)
        )),
        FileOpOutcome::Failed { error, operation, .. } => {
            let operation_word = match (delete, cut, operation) {
                (true, _, _) => "Delete",
                (_, true, _) => "Cut",
                (_, false, siv_extras::ops::FileOpKind::Move) => "Cut",
                _ => "Copy",
            };
            let detail = file_op_error_message(error);
            let message = if delete {
                detail.clone()
            } else if cut {
                rust_i18n::t!("file_copy_cut.cut_failed_msg", error = detail).into_owned()
            } else {
                rust_i18n::t!("file_copy_cut.copy_failed_msg", error = detail).into_owned()
            };
            FileOpEffect::Alert {
                title: format!("{}: {operation_word}", rust_i18n::t!("file_copy_cut.error_title")),
                message,
            }
        }
    }
}

impl AppState {
    /// Opens the Copy-to / Cut-to dialog with the remembered target folder.
    pub fn open_copy_cut_dialog(&self, cut: bool) {
        let doc = self.settings.with_untracked(|d| d.clone());
        let start = CopyCutDraft::initial_dir_input(
            doc.last_copy_cut_dir
                .as_deref()
                .or(doc.last_image_dir.as_deref()),
            self.last_image_dir.borrow().as_deref(),
        );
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
        self.spawn_task(async move {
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

    /// Validates the target, remembers it in the settings document and starts the
    /// worker copy / move. Input errors stay in the dialog as an error line.
    pub fn submit_copy_cut(&self, cut: bool) {
        let draft = CopyCutDraft {
            src: self.file_path.get_untracked().map(PathBuf::from),
            dir_input: self.copy_cut_dir.get_untracked(),
            overwrite: self.copy_cut_overwrite.get_untracked(),
            cut,
        };
        match draft.validate() {
            CopyCutSubmit::Invalid(error) => {
                let key = match error {
                    TargetError::Empty => "file_copy_cut.err_empty_path",
                    TargetError::NotADirectory => "file_copy_cut.err_not_a_directory",
                };
                self.copy_cut_error.set(Some(tr(&self.locale, key)));
            }
            CopyCutSubmit::NoSource => {
                self.close_dialog();
                self.note("No image selected");
            }
            CopyCutSubmit::Ready(request) => {
                self.update_settings(|s| {
                    s.last_copy_cut_dir = Some(request.dir.clone());
                });
                self.close_dialog();
                self.start_copy_cut(request);
            }
        }
    }

    /// Spawns the copy / move worker (`siv_extras::ops`). A successful cut removes
    /// the source from the viewer list (`RemoveFile` + `FilesChanged`); failures
    /// open an alert. Only one file operation runs at a time.
    pub fn start_copy_cut(&self, request: FileOpRequest) {
        let _ = self.locale.get();
        if self.file_op_busy.get_untracked() {
            self.note("A file operation is already running");
            return;
        }
        self.file_op_busy.set(true);
        let state = self.clone();
        let worker_request = request.clone();
        let label = if request.cut { "Cutting" } else { "Copying" };
        self.note(format!("{label}: {}…", request.src.display()));
        self.spawn_task(async move {
            let req = worker_request.clone();
            let result = blocking(move || {
                let delay = if req.cut { CUT_FLUSH_DELAY } else { Duration::ZERO };
                if !delay.is_zero() {
                    std::thread::sleep(delay);
                }
                if req.cut {
                    move_file_to_dir(&req.src, &req.dir, req.overwrite)
                } else {
                    copy_file_to_dir(&req.src, &req.dir, req.overwrite)
                }
            })
            .await;
            state.file_op_busy.set(false);
            let outcome = match result {
                Ok(outcome) => outcome,
                Err(err) => {
                    state.show_alert(crate::dialogs::AlertState {
                        title: rust_i18n::t!("file_copy_cut.error_title").into_owned(),
                        message: format!("File operation worker failed: {err}"),
                        confirm_label: rust_i18n::t!("btn.ok").into_owned(),
                        cancel_label: None,
                        destructive: false,
                        action: crate::dialogs::AlertAction::None,
                    });
                    return;
                }
            };
            state.apply_file_op_effect(effect_for_outcome(&outcome, request.cut, false));
        });
    }

    /// Deletes the current image on a worker (`siv_extras::ops::delete_with`):
    /// Recycle Bin for Delete (after the confirm alert), Permanent for Shift+Delete
    /// (no confirmation, upstream). On success the viewer drops the file
    /// (`RemoveFile` + `FilesChanged`); failures open an alert.
    pub fn delete_current(&self, permanent: bool) {
        let _ = self.locale.get();
        let Some(path) = self.file_path.get_untracked().map(PathBuf::from) else {
            self.note("No image selected");
            return;
        };
        if self.file_op_busy.get_untracked() {
            self.note("A file operation is already running");
            return;
        }
        self.file_op_busy.set(true);
        self.note(format!(
            "{}: {}…",
            if permanent { "Deleting permanently" } else { "Moving to Recycle Bin" },
            path.display()
        ));
        let state = self.clone();
        self.spawn_task(async move {
            let target = path.clone();
            let mode = if permanent { DeleteMode::Permanent } else { DeleteMode::RecycleBin };
            let result = blocking(move || {
                // Give the renderer / loader a moment to release the file's handles
                // (upstream DELETE_FLUSH_DELAY).
                std::thread::sleep(DELETE_FLUSH_DELAY);
                delete_with(&target, mode)
            })
            .await;
            state.file_op_busy.set(false);
            let outcome = match result {
                Ok(outcome) => outcome,
                Err(err) => {
                    state.show_alert(crate::dialogs::AlertState {
                        title: rust_i18n::t!("file_copy_cut.error_title").into_owned(),
                        message: format!("Delete worker failed: {err}"),
                        confirm_label: rust_i18n::t!("btn.ok").into_owned(),
                        cancel_label: None,
                        destructive: false,
                        action: crate::dialogs::AlertAction::None,
                    });
                    return;
                }
            };
            state.apply_file_op_effect(effect_for_outcome(&outcome, false, true));
        });
    }

    /// Applies a file-op effect on the engine thread: notes, viewer removal or alert.
    pub fn apply_file_op_effect(&self, effect: FileOpEffect) {
        let _ = self.locale.get();
        match effect {
            FileOpEffect::Note(note) => self.note(note),
            FileOpEffect::RemoveAndNote { path, note } => {
                self.send_command(ViewerCommand::RemoveFile(path));
                self.send_command(ViewerCommand::FilesChanged);
                let remaining = self.total.get_untracked().saturating_sub(1);
                if remaining == 0 {
                    self.note(rust_i18n::t!("file_copy_cut.no_images_left").into_owned());
                } else {
                    self.note(note);
                }
            }
            FileOpEffect::Alert { title, message } => self.show_alert(crate::dialogs::AlertState {
                title,
                message,
                confirm_label: rust_i18n::t!("btn.ok").into_owned(),
                cancel_label: None,
                destructive: false,
                action: crate::dialogs::AlertAction::None,
            }),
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
                )),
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
    fn draft_validates_source_and_target() {
        let dir = std::env::temp_dir();
        let mut draft = CopyCutDraft {
            src: Some(PathBuf::from("C:/pics/a.jpg")),
            dir_input: format!(" {} ", dir.display()),
            overwrite: true,
            cut: true,
        };
        match draft.validate() {
            CopyCutSubmit::Ready(req) => {
                assert_eq!(req.src, PathBuf::from("C:/pics/a.jpg"));
                assert_eq!(req.dir, dir);
                assert!(req.overwrite);
                assert!(req.cut);
            }
            other => panic!("expected ready, got {other:?}"),
        }
        draft.dir_input = "  ".into();
        assert_eq!(draft.validate(), CopyCutSubmit::Invalid(TargetError::Empty));
        draft.dir_input = dir.to_string_lossy().into_owned();
        draft.src = None;
        assert_eq!(draft.validate(), CopyCutSubmit::NoSource);
    }

    #[test]
    fn initial_dir_prefers_remembered_copy_dir() {
        let remembered = Path::new("C:/out");
        let gallery = Path::new("C:/pics");
        assert_eq!(
            CopyCutDraft::initial_dir_input(Some(remembered), Some(gallery)),
            "C:/out"
        );
        assert_eq!(CopyCutDraft::initial_dir_input(None, Some(gallery)), "C:/pics");
        assert_eq!(CopyCutDraft::initial_dir_input(None, None), "");
    }

    #[test]
    fn outcomes_map_to_notes_removal_and_alerts() {
        // Asserts English copy; serialise with the other tests that change the
        // process-global rust-i18n locale (i18n / audio / hotkeys tests).
        let _guard = crate::i18n::LOCALE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        rust_i18n::set_locale("en");
        let src = PathBuf::from("C:/pics/a.jpg");
        let dest = PathBuf::from("C:/out/a.jpg");
        match effect_for_outcome(
            &FileOpOutcome::Copied { src: src.clone(), dest: dest.clone(), overwritten: false },
            false,
            false,
        ) {
            FileOpEffect::Note(note) => assert!(note.contains("a.jpg"), "{note}"),
            other => panic!("unexpected {other:?}"),
        }
        match effect_for_outcome(
            &FileOpOutcome::Moved {
                src: src.clone(),
                dest: dest.clone(),
                overwritten: false,
                cross_volume: false,
            },
            true,
            false,
        ) {
            FileOpEffect::RemoveAndNote { path, note } => {
                assert_eq!(path, src);
                assert!(note.contains("a.jpg"), "{note}");
            }
            other => panic!("unexpected {other:?}"),
        }
        match effect_for_outcome(
            &FileOpOutcome::Deleted { path: src.clone(), permanent: false },
            false,
            true,
        ) {
            FileOpEffect::RemoveAndNote { path, note } => {
                assert_eq!(path, src);
                assert!(note.contains("Recycle Bin") || note.contains("a.jpg"), "{note}");
            }
            other => panic!("unexpected {other:?}"),
        }
        match effect_for_outcome(
            &FileOpOutcome::Failed {
                operation: siv_extras::ops::FileOpKind::Copy,
                path: src.clone(),
                error: FileOpError::TargetFileExists,
            },
            false,
            false,
        ) {
            FileOpEffect::Alert { title, message } => {
                assert!(title.contains("Operation Failed"), "{title}");
                assert!(!message.is_empty());
            }
            other => panic!("unexpected {other:?}"),
        }
        // Same-path is a note, never an alert or a removal.
        match effect_for_outcome(
            &FileOpOutcome::Unchanged {
                src: src.clone(),
                dest: src.clone(),
                operation: siv_extras::ops::FileOpKind::Move,
            },
            true,
            false,
        ) {
            FileOpEffect::Note(note) => assert!(note.contains("same file"), "{note}"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn error_messages_cover_every_file_op_error() {
        for error in [
            FileOpError::CreateDirFailed("denied".into()),
            FileOpError::InvalidSource,
            FileOpError::SourceNotFound,
            FileOpError::TargetFileExists,
            FileOpError::CopyFailed("io".into()),
            FileOpError::MoveFailed("io".into()),
            FileOpError::RemoveSourceFailed("io".into()),
            FileOpError::TrashFailed("io".into()),
            FileOpError::DeleteFailed("io".into()),
            FileOpError::SamePath,
        ] {
            let message = file_op_error_message(&error);
            assert!(!message.is_empty());
            assert!(!message.contains("file_copy_cut."), "untranslated key: {message}");
        }
    }
}