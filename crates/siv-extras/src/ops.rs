// SPDX-License-Identifier: GPL-3.0-only
//! File operations service: recycle-bin / permanent delete, copy and move
//! (cut) of a file into a target directory.
//!
//! adapted from upstream src/app/rendering/file_ops.rs (delete / copy / cut
//! bodies), src/app/types.rs (`FileOpError`) and src/ui/dialogs/file_copy_cut.rs
//! (`try_confirm` validation). nsh-image-viewer: every function here blocks on
//! file I/O and is meant to be called from a worker thread; outcomes are plain
//! values the engine thread can map to status text / rollback.

use std::fmt;
use std::path::{Path, PathBuf};

/// Which operation produced a [`FileOpOutcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileOpKind {
    Delete,
    Copy,
    Move,
}

impl FileOpKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FileOpKind::Delete => "delete",
            FileOpKind::Copy => "copy",
            FileOpKind::Move => "move",
        }
    }
}

/// How a delete should remove the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeleteMode {
    /// Move to the OS recycle bin / trash (`trash` crate).
    RecycleBin,
    /// Unlink permanently (`std::fs::remove_file`).
    Permanent,
}

/// Failure detail of a file operation.
///
/// adapted from upstream `FileOpError` (src/app/types.rs); `SourceNotFound`
/// and `SamePath` are explicit outcomes of this service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOpError {
    /// `create_dir_all(target_dir)` failed.
    CreateDirFailed(String),
    /// The source path has no file name.
    InvalidSource,
    /// The source file does not exist.
    SourceNotFound,
    /// Destination already exists and overwrite was not requested.
    TargetFileExists,
    /// `std::fs::copy` failed.
    CopyFailed(String),
    /// `std::fs::rename` and the copy fallback failed.
    MoveFailed(String),
    /// Copy fallback succeeded but removing the source failed.
    RemoveSourceFailed(String),
    /// `trash::delete` failed.
    TrashFailed(String),
    /// Permanent delete failed.
    DeleteFailed(String),
    /// Source and destination resolve to the same file.
    SamePath,
}

impl fmt::Display for FileOpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileOpError::CreateDirFailed(e) => write!(f, "failed to create target directory: {e}"),
            FileOpError::InvalidSource => write!(f, "invalid source path"),
            FileOpError::SourceNotFound => write!(f, "source file does not exist"),
            FileOpError::TargetFileExists => write!(f, "target file already exists"),
            FileOpError::CopyFailed(e) => write!(f, "failed to copy file: {e}"),
            FileOpError::MoveFailed(e) => write!(f, "failed to move file: {e}"),
            FileOpError::RemoveSourceFailed(e) => {
                write!(f, "moved file but failed to remove the source: {e}")
            }
            FileOpError::TrashFailed(e) => write!(f, "failed to move file to recycle bin: {e}"),
            FileOpError::DeleteFailed(e) => write!(f, "failed to delete file: {e}"),
            FileOpError::SamePath => write!(f, "source and target are the same file"),
        }
    }
}

impl std::error::Error for FileOpError {}

/// Result of a file operation, safe to send back to the engine thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOpOutcome {
    Deleted {
        path: PathBuf,
        permanent: bool,
    },
    Copied {
        src: PathBuf,
        dest: PathBuf,
        overwritten: bool,
    },
    Moved {
        src: PathBuf,
        dest: PathBuf,
        overwritten: bool,
        /// `true` when the same-volume `rename` failed and the move went
        /// through the copy + remove-source fallback.
        cross_volume: bool,
    },
    /// Source and destination are the same file; nothing was written.
    Unchanged {
        src: PathBuf,
        dest: PathBuf,
        operation: FileOpKind,
    },
    Failed {
        operation: FileOpKind,
        /// Source (or target for delete) path the operation was attempted on.
        path: PathBuf,
        error: FileOpError,
    },
}

impl FileOpOutcome {
    pub fn is_ok(&self) -> bool {
        !matches!(self, FileOpOutcome::Failed { .. })
    }

    pub fn error(&self) -> Option<&FileOpError> {
        match self {
            FileOpOutcome::Failed { error, .. } => Some(error),
            _ => None,
        }
    }

    pub fn kind(&self) -> FileOpKind {
        match self {
            FileOpOutcome::Deleted { .. } => FileOpKind::Delete,
            FileOpOutcome::Copied { .. } => FileOpKind::Copy,
            FileOpOutcome::Moved { .. } => FileOpKind::Move,
            FileOpOutcome::Unchanged { operation, .. } => *operation,
            FileOpOutcome::Failed { operation, .. } => *operation,
        }
    }

    /// Destination path for copy / move outcomes (`None` otherwise).
    pub fn dest(&self) -> Option<&Path> {
        match self {
            FileOpOutcome::Copied { dest, .. }
            | FileOpOutcome::Moved { dest, .. }
            | FileOpOutcome::Unchanged { dest, .. } => Some(dest),
            _ => None,
        }
    }
}

fn failed(operation: FileOpKind, path: &Path, error: FileOpError) -> FileOpOutcome {
    FileOpOutcome::Failed {
        operation,
        path: path.to_path_buf(),
        error,
    }
}

/// Do `src` and `dest` refer to the same file? Compares canonical paths when
/// both exist (handles case-insensitive Windows paths and `..`/symlinks).
fn same_file(src: &Path, dest: &Path) -> bool {
    if let (Ok(a), Ok(b)) = (std::fs::canonicalize(src), std::fs::canonicalize(dest)) {
        return a == b;
    }
    src == dest
}

/// Delete `path` to the recycle bin (Windows Recycle Bin / freedesktop trash /
/// macOS Trash). Blocking; run on a worker thread.
pub fn delete_to_trash(path: &Path) -> FileOpOutcome {
    delete_with(path, DeleteMode::RecycleBin)
}

/// Permanently delete `path` (`remove_file`). Blocking.
pub fn delete_permanent(path: &Path) -> FileOpOutcome {
    delete_with(path, DeleteMode::Permanent)
}

/// Delete `path` using `mode`. Blocking.
///
/// adapted from upstream `delete_current_image` (src/app/rendering/file_ops.rs):
/// `trash::delete` for the recycle bin, `std::fs::remove_file` for permanent
/// delete (upstream's pre-delete handle flush sleeps stay with the caller).
pub fn delete_with(path: &Path, mode: DeleteMode) -> FileOpOutcome {
    let permanent = mode == DeleteMode::Permanent;
    if !path.exists() {
        return failed(FileOpKind::Delete, path, FileOpError::SourceNotFound);
    }
    let result = match mode {
        DeleteMode::RecycleBin => trash::delete(path).map_err(|e| FileOpError::TrashFailed(e.to_string())),
        DeleteMode::Permanent => std::fs::remove_file(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                FileOpError::SourceNotFound
            } else {
                FileOpError::DeleteFailed(e.to_string())
            }
        }),
    };
    match result {
        Ok(()) => FileOpOutcome::Deleted {
            path: path.to_path_buf(),
            permanent,
        },
        Err(error) => failed(FileOpKind::Delete, path, error),
    }
}

/// Resolve `src` + `target_dir` into the destination path and check the
/// same-file / existence rules shared by copy and move.
fn resolve_destination(
    operation: FileOpKind,
    src: &Path,
    target_dir: &Path,
    overwrite: bool,
) -> Result<Destination, FileOpOutcome> {
    if !src.exists() {
        return Err(failed(operation, src, FileOpError::SourceNotFound));
    }
    let Some(filename) = src.file_name() else {
        return Err(failed(operation, src, FileOpError::InvalidSource));
    };
    let dest = target_dir.join(filename);
    if same_file(src, &dest) {
        return Ok(Destination::Unchanged(dest));
    }
    let dest_exists = dest.exists();
    if dest_exists && !overwrite {
        return Err(failed(operation, src, FileOpError::TargetFileExists));
    }
    if dest.is_dir() {
        // A directory occupies the destination name; never remove it.
        return Err(failed(operation, src, FileOpError::TargetFileExists));
    }
    Ok(Destination::Proceed {
        dest,
        overwritten: dest_exists,
    })
}

enum Destination {
    Unchanged(PathBuf),
    Proceed { dest: PathBuf, overwritten: bool },
}

/// Copy `src` into `target_dir` (creating the directory if needed). Blocking.
///
/// adapted from upstream `copy_current_image_to`
/// (src/app/rendering/file_ops.rs).
///
/// * Source missing → `Failed { SourceNotFound }`.
/// * Destination exists and `overwrite == false` → `Failed { TargetFileExists }`.
/// * `src` already lives in `target_dir` → `Unchanged` (never truncates itself).
pub fn copy_file_to_dir(src: &Path, target_dir: &Path, overwrite: bool) -> FileOpOutcome {
    let (dest, overwritten) = match resolve_destination(FileOpKind::Copy, src, target_dir, overwrite) {
        Ok(Destination::Unchanged(dest)) => {
            return FileOpOutcome::Unchanged {
                src: src.to_path_buf(),
                dest,
                operation: FileOpKind::Copy,
            };
        }
        Ok(Destination::Proceed { dest, overwritten }) => (dest, overwritten),
        Err(outcome) => return outcome,
    };

    if let Err(e) = std::fs::create_dir_all(target_dir) {
        return failed(FileOpKind::Copy, src, FileOpError::CreateDirFailed(e.to_string()));
    }
    match std::fs::copy(src, &dest) {
        Ok(_) => FileOpOutcome::Copied {
            src: src.to_path_buf(),
            dest,
            overwritten,
        },
        Err(e) => failed(FileOpKind::Copy, src, FileOpError::CopyFailed(e.to_string())),
    }
}

/// Move (cut) `src` into `target_dir` (creating the directory if needed).
/// Blocking.
///
/// adapted from upstream `cut_current_image_to`
/// (src/app/rendering/file_ops.rs): tries `std::fs::rename` first and falls
/// back to copy + remove-source for cross-volume moves.
///
/// * Source missing → `Failed { SourceNotFound }`.
/// * Destination exists and `overwrite == false` → `Failed { TargetFileExists }`.
/// * `src` already lives in `target_dir` → `Unchanged`.
pub fn move_file_to_dir(src: &Path, target_dir: &Path, overwrite: bool) -> FileOpOutcome {
    move_file_to_dir_impl(src, target_dir, overwrite, false)
}

fn move_file_to_dir_impl(
    src: &Path,
    target_dir: &Path,
    overwrite: bool,
    force_copy_fallback: bool,
) -> FileOpOutcome {
    let (dest, overwritten) = match resolve_destination(FileOpKind::Move, src, target_dir, overwrite) {
        Ok(Destination::Unchanged(dest)) => {
            return FileOpOutcome::Unchanged {
                src: src.to_path_buf(),
                dest,
                operation: FileOpKind::Move,
            };
        }
        Ok(Destination::Proceed { dest, overwritten }) => (dest, overwritten),
        Err(outcome) => return outcome,
    };

    if let Err(e) = std::fs::create_dir_all(target_dir) {
        return failed(FileOpKind::Move, src, FileOpError::CreateDirFailed(e.to_string()));
    }

    if overwritten
        && let Err(e) = std::fs::remove_file(&dest)
    {
        return failed(FileOpKind::Move, src, FileOpError::MoveFailed(e.to_string()));
    }

    let renamed = if force_copy_fallback {
        false
    } else {
        std::fs::rename(src, &dest).is_ok()
    };

    if renamed {
        return FileOpOutcome::Moved {
            src: src.to_path_buf(),
            dest,
            overwritten,
            cross_volume: false,
        };
    }

    // Cross-volume / cross-device fallback: copy then remove the source.
    if let Err(e) = std::fs::copy(src, &dest) {
        let _ = std::fs::remove_file(&dest); // drop a possible partial copy
        return failed(FileOpKind::Move, src, FileOpError::MoveFailed(e.to_string()));
    }
    if let Err(e) = std::fs::remove_file(src) {
        return failed(
            FileOpKind::Move,
            src,
            FileOpError::RemoveSourceFailed(e.to_string()),
        );
    }
    FileOpOutcome::Moved {
        src: src.to_path_buf(),
        dest,
        overwritten,
        cross_volume: true,
    }
}

/// Validation errors for the copy/cut target directory input field.
///
/// adapted from upstream `ValidationError` in src/ui/dialogs/file_copy_cut.rs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetDirError {
    EmptyPath,
    NotADirectory,
}

impl fmt::Display for TargetDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TargetDirError::EmptyPath => write!(f, "path is empty"),
            TargetDirError::NotADirectory => write!(f, "path is not a directory"),
        }
    }
}

impl std::error::Error for TargetDirError {}

/// Validate the target directory typed by the user (upstream `try_confirm`):
/// empty input is rejected, an existing *file* is rejected, everything else
/// (existing directory or not-yet-existing path) is accepted.
pub fn validate_target_dir(input: &str) -> Result<PathBuf, TargetDirError> {
    let target = input.trim();
    if target.is_empty() {
        return Err(TargetDirError::EmptyPath);
    }
    let path = Path::new(target);
    if path.is_file() {
        return Err(TargetDirError::NotADirectory);
    }
    Ok(PathBuf::from(target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let base = std::env::temp_dir().join("siv-extras-tests");
            std::fs::create_dir_all(&base).unwrap();
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("ops-{}-{}-{}", std::process::id(), n, tag));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn file(&self, rel: &str, content: &[u8]) -> PathBuf {
            let p = self.path.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&p, content).unwrap();
            p
        }

        fn sub(&self, rel: &str) -> PathBuf {
            self.path.join(rel)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn copy_creates_target_dir_and_copies() {
        let t = TempDir::new("copy_ok");
        let src = t.file("a/src.bin", b"hello");
        let target = t.sub("out/nested");
        let outcome = copy_file_to_dir(&src, &target, false);
        let dest = target.join("src.bin");
        assert_eq!(
            outcome,
            FileOpOutcome::Copied {
                src: src.clone(),
                dest: dest.clone(),
                overwritten: false
            }
        );
        assert!(outcome.is_ok());
        assert_eq!(outcome.kind(), FileOpKind::Copy);
        assert_eq!(outcome.dest(), Some(dest.as_path()));
        assert_eq!(std::fs::read(&dest).unwrap(), b"hello");
        assert_eq!(std::fs::read(&src).unwrap(), b"hello");
    }

    #[test]
    fn copy_refuses_existing_target_without_overwrite() {
        let t = TempDir::new("copy_exists");
        let src = t.file("a/src.bin", b"new");
        let target = t.sub("out");
        let dest = t.file("out/src.bin", b"old");
        let outcome = copy_file_to_dir(&src, &target, false);
        assert_eq!(
            outcome,
            FileOpOutcome::Failed {
                operation: FileOpKind::Copy,
                path: src.clone(),
                error: FileOpError::TargetFileExists
            }
        );
        assert_eq!(outcome.error(), Some(&FileOpError::TargetFileExists));
        assert_eq!(std::fs::read(&dest).unwrap(), b"old");
    }

    #[test]
    fn copy_overwrites_existing_target_when_requested() {
        let t = TempDir::new("copy_overwrite");
        let src = t.file("a/src.bin", b"new");
        let target = t.sub("out");
        let dest = t.file("out/src.bin", b"old");
        let outcome = copy_file_to_dir(&src, &target, true);
        assert_eq!(
            outcome,
            FileOpOutcome::Copied {
                src: src.clone(),
                dest: dest.clone(),
                overwritten: true
            }
        );
        assert_eq!(std::fs::read(&dest).unwrap(), b"new");
    }

    #[test]
    fn copy_missing_source_fails_without_creating_target_dir() {
        let t = TempDir::new("copy_missing");
        let src = t.sub("nope/missing.bin");
        let target = t.sub("never-created");
        let outcome = copy_file_to_dir(&src, &target, false);
        assert_eq!(
            outcome,
            FileOpOutcome::Failed {
                operation: FileOpKind::Copy,
                path: src.clone(),
                error: FileOpError::SourceNotFound
            }
        );
        assert!(!target.exists());
    }

    #[test]
    fn copy_same_path_is_unchanged_and_preserves_content() {
        let t = TempDir::new("copy_same");
        let src = t.file("dir/src.bin", b"precious data");
        let dir = t.sub("dir");
        for overwrite in [false, true] {
            let outcome = copy_file_to_dir(&src, &dir, overwrite);
            assert_eq!(
                outcome,
                FileOpOutcome::Unchanged {
                    src: src.clone(),
                    dest: src.clone(),
                    operation: FileOpKind::Copy
                }
            );
            assert!(outcome.is_ok());
            assert_eq!(std::fs::read(&src).unwrap(), b"precious data");
        }
        // Same file reached through a non-canonical path (`dir/../dir`).
        let indirect = dir.join("..").join("dir");
        let outcome = copy_file_to_dir(&src, &indirect, true);
        assert!(matches!(outcome, FileOpOutcome::Unchanged { .. }), "{outcome:?}");
        assert_eq!(std::fs::read(&src).unwrap(), b"precious data");
    }

    #[test]
    fn move_within_volume_renames() {
        let t = TempDir::new("move_ok");
        let src = t.file("a/src.bin", b"payload");
        let target = t.sub("b");
        let outcome = move_file_to_dir(&src, &target, false);
        let dest = target.join("src.bin");
        assert_eq!(
            outcome,
            FileOpOutcome::Moved {
                src: src.clone(),
                dest: dest.clone(),
                overwritten: false,
                cross_volume: false
            }
        );
        assert!(!src.exists());
        assert_eq!(std::fs::read(&dest).unwrap(), b"payload");
    }

    #[test]
    fn move_overwrite_replaces_target() {
        let t = TempDir::new("move_overwrite");
        let src = t.file("a/src.bin", b"fresh");
        let target = t.sub("b");
        let dest = t.file("b/src.bin", b"stale");
        let outcome = move_file_to_dir(&src, &target, true);
        assert_eq!(
            outcome,
            FileOpOutcome::Moved {
                src: src.clone(),
                dest: dest.clone(),
                overwritten: true,
                cross_volume: false
            }
        );
        assert!(!src.exists());
        assert_eq!(std::fs::read(&dest).unwrap(), b"fresh");
    }

    #[test]
    fn move_refuses_existing_target_without_overwrite() {
        let t = TempDir::new("move_exists");
        let src = t.file("a/src.bin", b"fresh");
        let target = t.sub("b");
        let dest = t.file("b/src.bin", b"stale");
        let outcome = move_file_to_dir(&src, &target, false);
        assert_eq!(
            outcome,
            FileOpOutcome::Failed {
                operation: FileOpKind::Move,
                path: src.clone(),
                error: FileOpError::TargetFileExists
            }
        );
        assert!(src.exists());
        assert_eq!(std::fs::read(&dest).unwrap(), b"stale");
    }

    #[test]
    fn move_missing_source_fails() {
        let t = TempDir::new("move_missing");
        let src = t.sub("missing.bin");
        let target = t.sub("b");
        let outcome = move_file_to_dir(&src, &target, true);
        assert_eq!(
            outcome,
            FileOpOutcome::Failed {
                operation: FileOpKind::Move,
                path: src,
                error: FileOpError::SourceNotFound
            }
        );
    }

    #[test]
    fn move_same_path_is_unchanged() {
        let t = TempDir::new("move_same");
        let src = t.file("dir/src.bin", b"stay");
        let dir = t.sub("dir");
        for overwrite in [false, true] {
            let outcome = move_file_to_dir(&src, &dir, overwrite);
            assert_eq!(
                outcome,
                FileOpOutcome::Unchanged {
                    src: src.clone(),
                    dest: src.clone(),
                    operation: FileOpKind::Move
                }
            );
            assert!(src.exists());
            assert_eq!(std::fs::read(&src).unwrap(), b"stay");
        }
    }

    #[test]
    fn move_copy_fallback_when_rename_fails() {
        // Simulates the cross-volume path: rename fails, copy + remove runs.
        let t = TempDir::new("move_fallback");
        let src = t.file("a/src.bin", b"across volumes");
        let target = t.sub("b");
        let outcome = move_file_to_dir_impl(&src, &target, false, true);
        let dest = target.join("src.bin");
        assert_eq!(
            outcome,
            FileOpOutcome::Moved {
                src: src.clone(),
                dest: dest.clone(),
                overwritten: false,
                cross_volume: true
            }
        );
        assert!(!src.exists());
        assert_eq!(std::fs::read(&dest).unwrap(), b"across volumes");
    }

    #[test]
    fn permanent_delete_removes_file() {
        let t = TempDir::new("delete_perm");
        let file = t.file("gone.bin", b"x");
        let outcome = delete_permanent(&file);
        assert_eq!(
            outcome,
            FileOpOutcome::Deleted {
                path: file.clone(),
                permanent: true
            }
        );
        assert!(!file.exists());
    }

    #[test]
    fn delete_missing_source_is_reported_for_both_modes() {
        let t = TempDir::new("delete_missing");
        let missing = t.sub("nope.bin");
        for outcome in [
            delete_permanent(&missing),
            delete_to_trash(&missing),
            delete_with(&missing, DeleteMode::RecycleBin),
        ] {
            assert_eq!(
                outcome,
                FileOpOutcome::Failed {
                    operation: FileOpKind::Delete,
                    path: missing.clone(),
                    error: FileOpError::SourceNotFound
                }
            );
        }
    }

    #[test]
    fn validate_target_dir_cases() {
        assert_eq!(validate_target_dir("   "), Err(TargetDirError::EmptyPath));
        assert_eq!(validate_target_dir(""), Err(TargetDirError::EmptyPath));
        let t = TempDir::new("validate");
        let file = t.file("a.txt", b"x");
        assert_eq!(
            validate_target_dir(&file.to_string_lossy()),
            Err(TargetDirError::NotADirectory)
        );
        let dir = t.sub("dir");
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(validate_target_dir(&format!("  {}  ", dir.display())), Ok(dir));
        let future = t.sub("future-dir");
        assert_eq!(validate_target_dir(&future.to_string_lossy()), Ok(future));
    }

    #[test]
    fn display_messages_are_human_readable() {
        assert!(FileOpError::TargetFileExists.to_string().contains("already exists"));
        assert!(FileOpError::SourceNotFound.to_string().contains("does not exist"));
        assert_eq!(FileOpKind::Move.as_str(), "move");
        assert_eq!(TargetDirError::EmptyPath.to_string(), "path is empty");
    }
}