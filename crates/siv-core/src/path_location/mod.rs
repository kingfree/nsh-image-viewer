// Simple Image Viewer - A high-performance, cross-platform image viewer
// Copyright (C) 2024-2026 Simple Image Viewer Contributors
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.

//! Helpers for classifying file paths by storage location (local vs remote).

use std::path::Path;
use std::sync::OnceLock;

#[cfg(windows)]
mod windows;

/// Set `SIV_FORCE_REMOTE_PATHS=1` to apply the remote/NAS profile (buffered
/// sequential reads, smaller prefetch window) to every path, e.g. for testing
/// or for a locally mounted NAS volume reported as a fixed disk.
fn force_remote_paths() -> bool {
    static FORCED: OnceLock<bool> = OnceLock::new();
    *FORCED.get_or_init(|| {
        std::env::var_os("SIV_FORCE_REMOTE_PATHS")
            .is_some_and(|value| !value.is_empty() && value != "0")
    })
}

/// Returns true when `path` uses a UNC prefix (`\\server\share\...`).
pub fn is_unc_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(
            path.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
        )
    }
    #[cfg(not(windows))]
    {
        let text = path.to_string_lossy();
        text.starts_with(r"\\") || text.starts_with("//")
    }
}

/// Returns true when the file is on a remote/network location.
///
/// UNC paths (including `\\?\UNC\...`) are always remote. On Windows, mapped
/// network drive letters are detected separately in the platform-specific module.
/// `SIV_FORCE_REMOTE_PATHS=1` forces the remote profile for every path.
pub fn is_remote_path(path: &Path) -> bool {
    if force_remote_paths() {
        return true;
    }
    if is_unc_path(path) {
        return true;
    }

    #[cfg(windows)]
    {
        windows::is_mapped_remote_drive(path)
    }

    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
mod tests;