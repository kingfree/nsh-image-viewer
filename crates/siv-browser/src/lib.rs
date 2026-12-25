// SPDX-License-Identifier: GPL-3.0-only
//! Headless file-browser model for the embedded sidebar and the detached "Directories"
//! window: path breadcrumbs and autocomplete, navigation history, file-kind icons and
//! labels, directory listing (folders + images, hidden/system attributes, natural
//! Explorer-style sort) and a Windows directory watcher with debounced change delivery.
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! `src/pathAutocomplete.ts`, `src/format.ts`, `src/components/AddressBar.tsx`
//! (`computeBreadcrumbLayout`), `src/components/FileEntryIcon.tsx`, `ext/explorer-fs`
//! (listing/metadata) and `ext/explorer-fs/src/watch.rs` (`ReadDirectoryChangesW`).
//! No NSH or UI dependencies: pure logic plus the watcher worker thread.

pub mod entries;
pub mod history;
pub mod icons;
pub mod path;
pub mod watch;

pub use entries::{
    BrowserEntry, BrowserSort, BrowserSortColumn, ListFilter, ListMode, natural_cmp,
    read_browser_entries, sort_entries,
};
pub use history::NavHistory;
pub use icons::{FileKind, TypeLabel};
pub use path::{
    BreadcrumbLayout, ParsedPathDraft, PathSegment, PathSuggestion, SuggestionKind,
    compute_breadcrumb_layout, compute_tab_completion, ensure_trailing_sep,
    filter_drive_and_recent_suggestions, friendly_path, friendly_path_str, parse_path_draft,
    path_segments, rank_folder_names, resolve_path_draft, same_path_key,
};
