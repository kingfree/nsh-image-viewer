// SPDX-License-Identifier: GPL-3.0-only
//! Browser list pane for the directory tree: the selected folder's sub-folders and image
//! files with thumbnail previews, Explorer-style Name / Size / Modified / Type columns,
//! folders + images vs images only mode, hidden/system filter, type icons, click-to-open
//! and click-folder-to-enter, and the Windows shell context menu on right-click.
//!
//! Data flow: selecting a folder in the tree (`TreeSnapshot.selected_fs`, see
//! `tree_ui::publish_tree`) calls `request_image_list`: the folder is listed on a blocking
//! worker with `siv_browser::read_browser_entries` and sorted on the engine thread with
//! `siv_browser::sort_entries` (folders first, natural name order). A generation counter
//! drops stale listings. Thumbnails come from `thumbs::ThumbHub`: the virtual list reports
//! its viewable rows, only image rows request jobs, and finished thumbnails arrive
//! through `AppState::pump_thumbs`.
//!
//! Interaction: an image row click (or ↑/↓/Home/End/Enter while the list has keyboard
//! focus) opens that image; a folder row click enters the folder (viewer + tree selection).
//! Backspace / Alt+↑ go up, Alt+←/→ and the mouse Back/Forward buttons navigate the
//! browser history (browser_nav.rs). Right-click opens the native Explorer context menu
//! with "Open image in viewer" / "Set as gallery folder" / "Open in Explorer" / "Copy path"
//! appended (shell_menu.rs).
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! `src/components/FileListView.tsx`, `FileColumnsView.tsx`, `FileEntryIcon.tsx`,
//! `src/format.ts` (sorting, kind labels), `src/store/actionsShell.ts` (shell menu entry).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use nsh_core::element::{AuxClickButton, ImageSrc, KeyEvent, PressEvent, ViewableItems, blocking, list};
use nsh_core::prelude::*;
use siv_browser::entries::{
    BrowserEntry, BrowserSort, BrowserSortColumn, ListFilter, ListMode, next_sort, sort_entries,
};
use siv_browser::FileKind;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;
use siv_viewer::ViewerCommand;

pub use siv_browser::path::{normalize_path, same_path};
use crate::i18n::tr;
use crate::state::AppState;
use crate::thumbs::{self, ThumbHub, ThumbKey, ThumbSlot};

/// Height of one browser-list row in points (40 pt thumbnail box + 4 pt padding).
pub const IMAGE_ROW_HEIGHT: f32 = 48.0;
/// Thumbnail box edge in points.
pub const THUMB_BOX_PT: f32 = 40.0;
/// Width of the size column in the detached (columns) layout, points.
pub const SIZE_COLUMN_PT: f32 = 64.0;
/// Width of the modified-time column in the detached (columns) layout, points.
pub const MODIFIED_COLUMN_PT: f32 = 120.0;
/// Width of the type column in the detached (columns) layout, points.
pub const TYPE_COLUMN_PT: f32 = 84.0;
/// Content padding of the virtual list, points.
const LIST_PAD_PT: f32 = 4.0;
/// Default width of the folder-tree column in the detached window, points.
pub const DETACHED_TREE_WIDTH_DEFAULT: f32 = 220.0;
/// Narrowest folder-tree column in the detached window, points.
pub const DETACHED_TREE_WIDTH_MIN: f32 = 120.0;
/// Widest folder-tree column in the detached window, points.
pub const DETACHED_TREE_WIDTH_MAX: f32 = 420.0;
/// Rows requested for thumbnails before the list reports its viewable range.
const INITIAL_THUMB_ROWS: usize = 8;

/// One row of the browser list (sub-folder or image file). Alias of the headless model type.
pub type ImageEntry = BrowserEntry;

/// Active browser-list sort state (alias kept for existing call sites / tests).
pub type ImageListSort = BrowserSort;

/// Thumbnail cache key of an image row for the requested pixel size.
pub fn entry_thumb_key(entry: &ImageEntry, max_px: u32) -> ThumbKey {
    ThumbKey {
        path: entry.path.clone(),
        size: entry.size,
        modified_unix: entry.modified_unix,
        max_px,
    }
}

/// Signal state of the browser list pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageListState {
    /// Folder currently listed (the tree's `selected_fs`).
    pub dir: Option<PathBuf>,
    /// Sorted visible rows (shared so row bindings clone cheaply).
    pub entries: Rc<[ImageEntry]>,
    /// Listing worker is reading the folder.
    pub loading: bool,
    /// Read error from the listing worker.
    pub error: Option<String>,
    /// Active sort (kept across folder changes; default Name ascending).
    pub sort: ImageListSort,
    /// Folders + images (default) or images only.
    pub mode: ListMode,
    /// Show files / folders with the Hidden or System attribute.
    pub show_hidden: bool,
}

impl Default for ImageListState {
    fn default() -> Self {
        Self {
            dir: None,
            entries: Rc::from(Vec::new()),
            loading: false,
            error: None,
            sort: ImageListSort::default(),
            mode: ListMode::FoldersAndImages,
            show_hidden: false,
        }
    }
}

impl ImageListState {
    /// Visibility filter currently applied by the list.
    pub fn filter(&self) -> ListFilter {
        ListFilter {
            mode: self.mode,
            show_hidden: self.show_hidden,
        }
    }
}

/// Visual form of a row's leading 40 pt tile.
pub enum ThumbDisplay {
    /// Decoded thumbnail pixels from the worker cache.
    Ready(ImageSrc),
    /// Sub-folder tile glyph.
    Folder,
    /// Neutral format badge placeholder (non-raster image format or undecodable file).
    Badge(String),
    /// Raster thumbnail requested or about to be requested (skeleton cell).
    Loading,
}

/// Size column text ("4.7 KB"); empty files are filtered out before this, but 0 stays valid.
pub fn format_size(bytes: u64) -> String {
    crate::osd::format_file_size(bytes)
}

/// Modified column text: local date-time "YYYY-MM-DD HH:MM", or "-" when unknown.
pub fn format_modified(unix: Option<i64>) -> String {
    let Some(seconds) = unix else {
        return "-".into();
    };
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
        use windows::Win32::System::Time::FileTimeToSystemTime;
        // FILETIME ticks (100 ns) since 1601-01-01; Unix epoch offset in seconds.
        const EPOCH_DIFF_SECS: i128 = 11_644_473_600;
        let Some(ticks) = (i128::from(seconds) + EPOCH_DIFF_SECS).checked_mul(10_000_000) else {
            return "-".into();
        };
        if ticks < 0 || ticks > i128::from(u64::MAX) {
            return "-".into();
        }
        let ticks = ticks as u64;
        let utc = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut local = FILETIME::default();
        let mut st = SYSTEMTIME::default();
        // SAFETY: plain Win32 value conversions on stack pointers; both return BOOL results.
        unsafe {
            if FileTimeToLocalFileTime(&utc, &mut local).is_err() {
                return "-".into();
            }
            if FileTimeToSystemTime(&local, &mut st).is_err() {
                return "-".into();
            }
        }
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute
        )
    }
    #[cfg(not(windows))]
    {
        // Civil date from Unix days (UTC) for non-Windows builds.
        let days = seconds.div_euclid(86_400);
        let rem = seconds.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            year,
            month,
            day,
            rem / 3600,
            (rem % 3600) / 60
        )
    }
}

#[cfg(not(windows))]
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// Index the viewer's folder list gives `entries[index]`: the viewer sorts its scanned list
/// by natural file-name order (same as the browser's default order; `siv-viewer` `ScanTarget::Open`), and it only contains image
/// files, so folders are skipped. Returns `None` for a folder or out-of-range index.
pub fn viewer_index_in_image_list_order(entries: &[ImageEntry], index: usize) -> Option<usize> {
    let entry = entries.get(index)?;
    if !entry.is_image {
        return None;
    }
    // The viewer gallery is kept in the browser list's current display order
    // (see `AppState::sync_viewer_order_with_image_list`), so the viewer index
    // is simply the number of image rows before this row.
    Some(entries[..index].iter().filter(|other| other.is_image).count())
}

/// Index of the next / previous image row starting from `from` (exclusive), skipping
/// folders; wraps around. `None` when the list has no image rows.
pub fn next_image_row(entries: &[ImageEntry], from: Option<usize>, forward: bool) -> Option<usize> {
    let len = entries.len();
    if len == 0 || !entries.iter().any(|entry| entry.is_image) {
        return None;
    }
    let start = match from {
        Some(index) => index,
        None => {
            return if forward {
                entries.iter().position(|entry| entry.is_image)
            } else {
                entries.iter().rposition(|entry| entry.is_image)
            };
        }
    };
    let mut cursor = start;
    for _ in 0..len {
        cursor = if forward { (cursor + 1) % len } else { (cursor + len - 1) % len };
        if entries[cursor].is_image {
            return Some(cursor);
        }
    }
    None
}

/// First / last image row index.
pub fn edge_image_row(entries: &[ImageEntry], last: bool) -> Option<usize> {
    if last {
        entries.iter().rposition(|entry| entry.is_image)
    } else {
        entries.iter().position(|entry| entry.is_image)
    }
}

/// Stable row identity for the virtualized list (hash of the normalized path).
pub fn entry_identity(entry: &ImageEntry) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    normalize_path(&entry.path).hash(&mut hasher);
    hasher.finish()
}

/// Thumbnail pixel size for the current display pixel ratio.
pub fn current_thumb_px() -> u32 {
    thumbs::thumb_px_for_ratio(nsh_core::element::pixel_ratio())
}

// ---------------------------------------------------------------------------
// Engine-thread model lifecycle (AppState impl)
// ---------------------------------------------------------------------------

impl AppState {
    /// Creates the thumbnail hub (worker pool + LRU cache). Called once from `AppState::new`.
    pub(crate) fn new_thumb_hub(wake: std::sync::Arc<dyn Fn() + Send + Sync>) -> Rc<std::cell::RefCell<ThumbHub>> {
        Rc::new(std::cell::RefCell::new(ThumbHub::new(wake)))
    }

    /// Called from `tree_ui::publish_tree`: lists the tree's selected folder when it differs
    /// from the folder currently shown in the browser list.
    pub fn sync_image_list_with_selection(&self, selected_fs: Option<&Path>) {
        let Some(dir) = selected_fs else {
            return;
        };
        let same = self
            .image_list
            .with_untracked(|list| list.dir.as_deref().is_some_and(|current| same_path(current, dir)));
        if !same {
            self.request_image_list(dir.to_path_buf());
        }
    }

    /// Starts (or restarts) listing `dir` on a blocking worker. Stale results of an earlier
    /// folder are dropped by the generation counter; pending/queued thumbnails of the previous
    /// listing are cancelled (finished thumbnails stay cached).
    pub fn request_image_list(&self, dir: PathBuf) {
        let generation = self.image_list_gen.get().wrapping_add(1);
        self.image_list_gen.set(generation);
        self.thumbs.borrow_mut().cancel_all();
        let (filter, next) = {
            let mut next = self.image_list.with_untracked(|list| list.clone());
            next.dir = Some(dir.clone());
            next.entries = Rc::from(Vec::new());
            next.loading = true;
            next.error = None;
            (next.filter(), next)
        };
        self.image_list.set(next);
        let state = self.clone();
        let worker_dir = dir.clone();
        self.spawn_task(async move {
            let result = blocking(move || siv_browser::read_browser_entries(&worker_dir, filter))
                .await
                .unwrap_or_else(|err| Err(format!("listing worker failed: {err}")));
            if state.image_list_gen.get() != generation {
                return;
            }
            state.finish_image_list(dir, result);
        });
    }

    /// Keeps the viewer gallery's wheel/navigation order in sync with the image list's
    /// displayed order (natural name, or the user-selected sort column/direction, and the
    /// hidden/system filter). Cheap no-op when the orders already match.
    pub fn sync_viewer_order_with_image_list(&self) {
        if self.scanning.get_untracked() || self.refresh_scanning.get_untracked() {
            return;
        }
        let (dir, loading, entries) = self
            .image_list
            .with_untracked(|list| (list.dir.clone(), list.loading, list.entries.clone()));
        if loading || entries.is_empty() {
            return;
        }
        let Some(dir) = dir else {
            return;
        };
        let Some(folder) = self.folder.get_untracked() else {
            return;
        };
        if !same_path(&dir, Path::new(&folder)) {
            return;
        }
        let desired: Vec<PathBuf> = entries
            .iter()
            .filter(|entry| entry.is_image)
            .map(|entry| entry.path.clone())
            .collect();
        if desired.is_empty() {
            return;
        }
        let needs_reorder = {
            // apply_snapshot can run while the caller still holds a shared borrow
            // of the viewer slot (startup); never panic on a re-entrant call.
            let Ok(slot) = self.viewer.try_borrow() else {
                return;
            };
            let Some(core) = slot.as_ref() else {
                return;
            };
            let files = core.files();
            if files.len() <= 1 {
                return;
            }
            let file_set: std::collections::HashSet<&Path> =
                files.iter().map(|path| path.as_path()).collect();
            let mut seen: std::collections::HashSet<&Path> =
                std::collections::HashSet::with_capacity(files.len());
            let mut expected: Vec<&Path> = Vec::with_capacity(files.len());
            for path in &desired {
                if file_set.contains(path.as_path()) && seen.insert(path.as_path()) {
                    expected.push(path.as_path());
                }
            }
            for path in &files {
                if seen.insert(path.as_path()) {
                    expected.push(path.as_path());
                }
            }
            expected.len() != files.len()
                || expected
                    .iter()
                    .zip(files.iter())
                    .any(|(ordered, current)| *ordered != current.as_path())
        };
        if needs_reorder {
            self.send_command(ViewerCommand::ReorderFiles(desired));
        }
    }

    /// Applies a listing result on the engine thread: filters (hidden/system), sorts,
    /// publishes and requests thumbnails for the visible rows.
    fn finish_image_list(&self, dir: PathBuf, result: Result<Vec<ImageEntry>, String>) {
        let same_dir = self
            .image_list
            .with_untracked(|list| list.dir.as_deref().is_some_and(|current| same_path(current, &dir)));
        if !same_dir {
            return;
        }
        let sort = self.image_list.with_untracked(|list| list.sort);
        let next = self.image_list.with_untracked(|list| {
            let mut next = list.clone();
            next.loading = false;
            match result {
                Ok(mut entries) => {
                    if !next.show_hidden {
                        entries.retain(|entry| !entry.is_hidden_or_system());
                    }
                    sort_entries(&mut entries, sort);
                    next.entries = Rc::from(entries);
                    next.error = None;
                }
                Err(err) => {
                    next.entries = Rc::from(Vec::new());
                    next.error = Some(err);
                }
            }
            next
        });
        self.image_list.set(next);
        self.ensure_visible_thumbs();
        self.sync_viewer_order_with_image_list();
    }

    /// Sort-header click: flips the active column, or sorts a new column ascending; keeps the
    /// listing and re-orders the rows in place (folders first, natural name order).
    pub fn click_image_sort_column(&self, clicked: BrowserSortColumn) {
        let (sort, entries) = self
            .image_list
            .with_untracked(|list| (list.sort, list.entries.clone()));
        let next_sort = next_sort(sort, clicked);
        if next_sort == sort {
            return;
        }
        let mut sorted = entries.to_vec();
        sort_entries(&mut sorted, next_sort);
        self.image_list.update(|list| {
            list.sort = next_sort;
            list.entries = Rc::from(sorted);
        });
        self.ensure_visible_thumbs();
        self.sync_viewer_order_with_image_list();
    }

    /// Toggles the list between "folders + images" and "images only" and re-lists the
    /// current folder on a worker.
    pub fn toggle_image_list_mode(&self) {
        let dir = self.image_list.with_untracked(|list| list.dir.clone());
        self.image_list.update(|list| list.mode = list.mode.toggled());
        if let Some(dir) = dir {
            self.request_image_list(dir);
        }
    }

    /// Toggles showing files/folders with the Hidden or System attribute and re-lists.
    pub fn toggle_image_list_hidden(&self) {
        let dir = self.image_list.with_untracked(|list| list.dir.clone());
        self.image_list.update(|list| list.show_hidden = !list.show_hidden);
        if let Some(dir) = dir {
            self.request_image_list(dir);
        }
    }

    /// Re-lists the currently shown folder (F5, watcher, after shell verbs).
    pub fn refresh_image_list(&self) {
        let dir = self.image_list.with_untracked(|list| list.dir.clone());
        if let Some(dir) = dir {
            siv_core::dir_cache::invalidate_dir(&dir);
            self.request_image_list(dir);
        }
    }

    /// Viewable rows reported by the virtual list: remembers the index range and requests
    /// thumbnails for those rows only.
    pub fn on_image_list_viewable(&self, viewable: Option<(usize, usize)>) {
        if self.image_list_visible.get_untracked() != viewable {
            self.image_list_visible.set(viewable);
        }
        self.ensure_visible_thumbs();
    }

    /// Requests thumbnail jobs for the rows currently in view (plus the first few rows before
    /// the list reported its first viewable range). Cheap to call repeatedly: cached, pending,
    /// folder and non-raster rows are skipped.
    pub fn ensure_visible_thumbs(&self) {
        let entries = self.image_list.with_untracked(|list| list.entries.clone());
        if entries.is_empty() {
            return;
        }
        let last = entries.len() - 1;
        let (first, end) = match self.image_list_visible.get_untracked() {
            Some((first, end)) => (first.min(last), end.min(last)),
            None => (0, last.min(INITIAL_THUMB_ROWS.saturating_sub(1))),
        };
        if first > end {
            return;
        }
        let max_px = current_thumb_px();
        let mut visible_keys = std::collections::HashSet::new();
        for index in first..=end {
            let Some(entry) = entries.get(index) else {
                continue;
            };
            if entry.is_image && thumbs::thumb_supported(&entry.path) {
                visible_keys.insert(entry_thumb_key(entry, max_px));
            }
        }
        let mut hub = self.thumbs.borrow_mut();
        // Fast scrolling through a large folder: drop queued work for rows
        // that are no longer visible instead of decoding every passed row.
        hub.retain_visible(&visible_keys);
        for key in visible_keys {
            hub.request(key);
        }
    }

    /// Engine-thread thumbnail pump: drains worker results into the LRU cache, bumps
    /// `thumb_rev` (rows rebuild with their thumbnail) and retries deferred visible rows.
    /// Non-blocking; called from the shared wake pump task.
    pub fn pump_thumbs(&self) {
        let (inserted, more) = self.thumbs.borrow_mut().poll();
        if inserted > 0 {
            self.thumb_rev.update(|rev| *rev = rev.wrapping_add(1));
        }
        if more {
            let _ = self.wake_tx.send(());
        }
        self.ensure_visible_thumbs();
    }

    /// Index of the row showing the viewer's current image, if the viewer is inside the list.
    pub fn current_image_list_row(&self) -> Option<usize> {
        let current = self.file_path.get_untracked()?;
        let current = Path::new(&current);
        self.image_list
            .with_untracked(|list| list.entries.iter().position(|entry| !entry.is_dir && same_path(&entry.path, current)))
    }

    /// Takes keyboard focus for the browser list (click on a row). Embedded sidebars move DOM
    /// focus to the list wrapper; the detached window's root already owns the keys.
    pub fn focus_image_list(&self, embedded: bool) {
        if !self.tree_focused.get_untracked() {
            self.tree_focused.set(true);
        }
        if !self.image_list_focused.get_untracked() {
            self.image_list_focused.set(true);
        }
        if embedded {
            self.image_list_ref.focus();
        }
    }

    /// Opens row `index`: `SelectIndex` with the row's ordinal among image rows
    /// (the viewer gallery follows the browser's displayed order, see
    /// [`viewer_index_in_image_list_order`]) when the viewer already lists this folder with
    /// the same image count (keeps zoom/view, transitions and the image cache), otherwise
    /// `open_file`. Folder rows enter that folder instead.
    pub fn open_image_list_entry(&self, index: usize, entry: &ImageEntry) {
        if entry.is_dir {
            self.enter_image_list_folder(&entry.path);
            return;
        }
        let (dir, entries) = self
            .image_list
            .with_untracked(|list| (list.dir.clone(), list.entries.clone()));
        if index >= entries.len() || !entry.is_image {
            return;
        }
        let image_count = entries.iter().filter(|row| row.is_image).count();
        let viewer_on_list = match (dir.as_deref(), self.folder.get_untracked().as_deref()) {
            (Some(list_dir), Some(viewer_dir)) => same_path(list_dir, Path::new(viewer_dir)),
            _ => false,
        };
        let same_gallery = viewer_on_list
            && self.total.get_untracked() == image_count
            && !self.scanning.get_untracked()
            && !self.refresh_scanning.get_untracked();
        if same_gallery
            && let Some(viewer_index) = viewer_index_in_image_list_order(&entries, index)
        {
            if viewer_index != self.index.get_untracked() {
                self.send_command(ViewerCommand::SelectIndex(viewer_index));
            }
            return;
        }
        self.open_file(entry.path.clone(), "image list");
    }

    /// Enters a sub-folder from a folder row: opens it in the viewer and selects / reveals
    /// it in the folder tree (which also lists it in this browser pane).
    pub fn enter_image_list_folder(&self, dir: &Path) {
        if !dir.is_dir() {
            self.note(format!("Folder no longer exists: {}", dir.display()));
            self.refresh_image_list();
            return;
        }
        self.open_folder(dir.to_path_buf(), "image list folder");
        self.handle_tree_command(siv_tree::TreeCommand::Select(dir.to_path_buf()));
        self.focus_tree();
    }

    /// Opens row `index` by entry clone (pointer handler).
    fn activate_image_list_row(&self, index: usize, embedded: bool) {
        self.focus_image_list(embedded);
        let entry = self
            .image_list
            .with_untracked(|list| list.entries.get(index).cloned());
        if let Some(entry) = entry {
            self.open_image_list_entry(index, &entry);
        }
    }

    /// Mouse Back / Forward buttons (aux click) while the browser pane has focus.
    pub fn on_browser_aux_click(&self, button: AuxClickButton) {
        match button {
            AuxClickButton::Back => self.nav_back(),
            AuxClickButton::Forward => self.nav_forward(),
            _ => {}
        }
    }

    /// Key handling while the browser list has keyboard focus: ↑/↓/Home/End move through
    /// image rows (folders are skipped and wrap like upstream), Enter opens the current
    /// image, F5 refreshes, Backspace goes up to the parent folder. Returns true when the
    /// key was consumed.
    pub fn on_image_list_key_event(&self, event: &KeyEvent) -> bool {
        if !self.image_list_focused.get_untracked() {
            return false;
        }
        if event.modifiers.ctrl || event.modifiers.alt || event.modifiers.cmd {
            return false;
        }
        let name = event.key.as_str();
        let entries = self.image_list.with_untracked(|list| list.entries.clone());
        match name {
            "F5" => {
                self.refresh_image_list();
                true
            }
            "Backspace" => {
                self.nav_up();
                true
            }
            "ArrowUp" => {
                if let Some(next) = next_image_row(&entries, self.current_image_list_row(), false) {
                    self.open_image_list_entry(next, &entries[next]);
                }
                true
            }
            "ArrowDown" => {
                if let Some(next) = next_image_row(&entries, self.current_image_list_row(), true) {
                    self.open_image_list_entry(next, &entries[next]);
                }
                true
            }
            "Home" => {
                if let Some(next) = edge_image_row(&entries, false) {
                    self.open_image_list_entry(next, &entries[next]);
                }
                true
            }
            "End" => {
                if let Some(next) = edge_image_row(&entries, true) {
                    self.open_image_list_entry(next, &entries[next]);
                }
                true
            }
            "Enter" => {
                let index = match self.current_image_list_row() {
                    Some(index) => index,
                    None => match edge_image_row(&entries, false) {
                        Some(index) => index,
                        None => {
                            // No image rows: Enter on the only folder (if any) enters it.
                            match entries.iter().position(|entry| entry.is_dir) {
                                Some(index) => {
                                    self.enter_image_list_folder(&entries[index].path);
                                    return true;
                                }
                                None => return false,
                            }
                        }
                    },
                };
                if let Some(entry) = entries.get(index).cloned() {
                    self.open_image_list_entry(index, &entry);
                }
                true
            }
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// Row layout variant: compact stacked rows in the embedded sidebar, full columns beside the
/// tree in the detached window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageListMode {
    Compact,
    Columns,
}

/// The browser pane: navigation bar (top), title bar ("Images" + count + folder/hidden
/// toggles), sort header (Name / Size / Modified / Type + direction) and the virtualized
/// rows with loading / empty / error placeholders.
pub fn image_list_panel(state: AppState, mode: ImageListMode, list_ref: ElementRef) -> impl IntoElement + 'static {
    let s_count = state.clone();
    let s_rows = state.clone();
    let s_keys = state.clone();
    let s_view = state.clone();
    let s_empty = state.clone();
    let s_aux = state.clone();

    let rows = list(
        move || s_count.image_list.with(|list| list.entries.len()),
        move |at| {
            let s = s_rows.clone();
            dynamic(move || -> AnyElement {
                let index = at.index();
                let entries = s.image_list.get().entries;
                let Some(entry) = entries.get(index).cloned() else {
                    return view().into_element();
                };
                image_row_view(s.clone(), entry, index, mode).into_element()
            })
        },
    )
    .key_at(move |index| {
        s_keys
            .image_list
            .with(|list| list.entries.get(index).map(entry_identity).unwrap_or(index as u64))
    })
    .estimated_item_size(px(IMAGE_ROW_HEIGHT))
    .content_padding(px(LIST_PAD_PT))
    .on_viewable_items_change(move |items: &ViewableItems| {
        s_view.on_image_list_viewable(items.viewable);
    })
    .empty(dynamic(move || empty_list_view(s_empty.clone())))
    .flex_grow(1.0)
    .flex_shrink(1.0)
    .min_h(px(0.0));

    view()
        .flex_col()
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        // Mouse Back / Forward buttons navigate the browser history from anywhere in the pane.
        .on_aux_click(move |event: &AuxClickEvent| s_aux.on_browser_aux_click(event.button))
        // Navigation bar: Back / Forward / Up / Refresh + breadcrumb / path input.
        .child(crate::browser_nav::navigation_bar(state.clone()))
        .child(image_list_title_bar(state.clone()))
        .child(image_list_sort_header(state, mode))
        .child(
            view()
                .flex_col()
                .w_full()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_h(px(0.0))
                .element_ref(&list_ref)
                .focusable(true)
                .child(rows),
        )
}

/// Title strip of the browser list: "Images" + row count (image count + folder count), the
/// "Folders + images" toggle, the "Show hidden files" toggle and a loading caption.
fn image_list_title_bar(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_count = state.clone();
    let s_loading = state.clone();
    let s_mode = state.clone();
    let s_hidden = state.clone();
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .w_full()
        .h(px(32.0))
        .px_3()
        .flex_shrink_0()
        .border_b_1()
        .border_color(move || tokens().border)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w(px(0.0))
                .child(strong(move || tr(&s_title.locale, "browser.title")))
                .child(when(
                    move || {
                        let list = s_count.image_list.get();
                        !list.loading && list.error.is_none() && !list.entries.is_empty()
                    },
                    move || {
                        let s = s_count.clone();
                        caption(move || {
                            let list = s.image_list.get();
                            let folders = list.entries.iter().filter(|entry| entry.is_dir).count();
                            let images = list.entries.len() - folders;
                            if folders > 0 {
                                rust_i18n::t!("browser.count_with_folders", images = images, folders = folders).into_owned()
                            } else {
                                format!("{images}")
                            }
                        })
                        .tabular_nums()
                        .whitespace_nowrap()
                    },
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(when(
                    move || s_loading.image_list.get().loading,
                    move || {
                        let s = s_loading.clone();
                        caption(move || tr(&s.locale, "tree.loading"))
                    },
                ))
                .child(
                    icon_button(
                        "▣",
                        move || tr(&s_mode.locale, "browser.toggle_folders"),
                        ButtonVariant::Ghost,
                        ControlSize::Small,
                        {
                            let s = s_mode.clone();
                            move || s.toggle_image_list_mode()
                        },
                    )
                    .selected(move || s_mode.image_list.get().mode == ListMode::FoldersAndImages)
                )
                .child(
                    icon_button(
                        "◑",
                        move || tr(&s_hidden.locale, "browser.toggle_hidden"),
                        ButtonVariant::Ghost,
                        ControlSize::Small,
                        {
                            let s = s_hidden.clone();
                            move || s.toggle_image_list_hidden()
                        },
                    )
                    .selected(move || s_hidden.image_list.get().show_hidden),
                ),
        )
}

/// Sort header: Name / Size / Modified (+ Type in the columns layout) buttons with the active
/// column selected and its direction glyph; clicking the active column flips the direction.
fn image_list_sort_header(state: AppState, mode: ImageListMode) -> impl IntoElement + 'static {
    let s = state.clone();
    let columns = matches!(mode, ImageListMode::Columns);
    view()
        .w_full()
        .px_2()
        .py_1()
        .flex_shrink_0()
        .border_b_1()
        .border_color(move || tokens().border)
        .child(dynamic(move || -> AnyElement {
            let s_inner = s.clone();
            let sort = s_inner.image_list.get().sort;
            let _ = s_inner.locale.get();
            let column_button = |label_key: &'static str, target: BrowserSortColumn, s_btn: AppState| {
                button(
                    move || {
                        let base = crate::context_menu::plain_label(&tr(&s_btn.locale, label_key));
                        if sort.column == target {
                            let glyph = if sort.ascending { "▴" } else { "▾" };
                            format!("{base} {glyph}")
                        } else {
                            base
                        }
                    },
                    ButtonVariant::Ghost,
                    ControlSize::Small,
                    move || s_btn.click_image_sort_column(target),
                )
                .selected(sort.column == target)
            };
            if columns {
                return view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .px_1()
                    .child(view().w(px(THUMB_BOX_PT)).flex_shrink_0())
                    .child(column_button("tree.sort_name", BrowserSortColumn::Name, s_inner.clone()).flex_1().min_w(px(0.0)))
                    .child(column_button("tree.sort_size", BrowserSortColumn::Size, s_inner.clone()).w(px(SIZE_COLUMN_PT)).flex_shrink_0())
                    .child(column_button("tree.sort_modified", BrowserSortColumn::Modified, s_inner.clone()).w(px(MODIFIED_COLUMN_PT)).flex_shrink_0())
                    .child(column_button("browser.sort_type", BrowserSortColumn::Type, s_inner.clone()).w(px(TYPE_COLUMN_PT)).flex_shrink_0())
                    .into_element();
            }
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .w_full()
                .child(column_button("tree.sort_name", BrowserSortColumn::Name, s_inner.clone()).flex_1())
                .child(column_button("tree.sort_size", BrowserSortColumn::Size, s_inner.clone()).flex_1())
                .child(column_button("tree.sort_modified", BrowserSortColumn::Modified, s_inner.clone()).flex_1())
                .child(column_button("browser.sort_type", BrowserSortColumn::Type, s_inner.clone()).flex_1())
                .into_element()
        }))
}

/// Empty-state cell (shown while the list has no rows): pick-a-folder hint, loading caption,
/// read error or "No images in this folder".
fn empty_list_view(state: AppState) -> AnyElement {
    let list = state.image_list.get();
    if list.dir.is_none() {
        let s = state.clone();
        return view()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .child(caption(move || tr(&s.locale, "tree.list_pick_folder")))
            .into_element();
    }
    if list.loading {
        let s = state.clone();
        return view()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .child(caption(move || tr(&s.locale, "tree.list_loading")))
            .into_element();
    }
    if let Some(error) = list.error.clone() {
        let s = state.clone();
        return view()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .child(error_text(move || {
                let _ = s.locale.get();
                rust_i18n::t!("tree.list_read_failed", err = error.as_str()).into_owned()
            }))
            .into_element();
    }
    let s_label = state.clone();
    let s_hint = state.clone();
    view()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .p_4()
        .child(
            label(move || tr(&s_label.locale, "tree.list_empty"))
                .text_color(move || tokens().muted_foreground),
        )
        .child(caption(move || tr(&s_hint.locale, "tree.list_empty_hint")))
        .into_element()
}

/// Current leading tile for `entry`: folders show the folder glyph, non-raster image
/// formats their format badge, raster images the decoded thumbnail once cached (else a
/// loading skeleton). Reads `thumb_rev` so the row rebuilds when a worker result lands.
fn thumb_display(state: &AppState, entry: &ImageEntry) -> ThumbDisplay {
    if entry.is_dir {
        return ThumbDisplay::Folder;
    }
    let _ = state.thumb_rev.get();
    if !thumbs::thumb_supported(&entry.path) {
        return ThumbDisplay::Badge(thumbs::format_badge_for_path(&entry.path));
    }
    let key = entry_thumb_key(entry, current_thumb_px());
    let slot = state.thumbs.borrow_mut().get(&key);
    match slot {
        Some(ThumbSlot::Ready(src)) => ThumbDisplay::Ready(src),
        Some(ThumbSlot::Badge(text)) => ThumbDisplay::Badge(text),
        None => ThumbDisplay::Loading,
    }
}

/// One browser row: 40 pt tile (thumbnail / format badge / folder glyph / skeleton), name,
/// size, modified time and type. The row of the viewer's current image is highlighted;
/// right-click opens the native Explorer context menu for the row's path.
fn image_row_view(state: AppState, entry: ImageEntry, index: usize, mode: ImageListMode) -> impl IntoElement + 'static {
    let embedded = matches!(mode, ImageListMode::Compact);
    let selected = !entry.is_dir
        && state
            .file_path
            .get()
            .is_some_and(|current| same_path(Path::new(&current), &entry.path));
    let display = thumb_display(&state, &entry);
    let name = entry.name.clone();
    let is_dir = entry.is_dir;
    let type_text = crate::file_icons::type_label_text(&state.locale, &entry);
    let size_text = if is_dir { "—".to_string() } else { format_size(entry.size) };
    let modified_text = format_modified(entry.modified_unix);
    let caption_text = if is_dir {
        format!("{type_text} · {modified_text}")
    } else {
        format!("{size_text} · {modified_text}")
    };

    let thumb_box = view()
        .flex_row()
        .items_center()
        .justify_center()
        .w(px(THUMB_BOX_PT))
        .h(px(THUMB_BOX_PT))
        .flex_shrink_0()
        .rounded(px(tokens().radius_sm))
        .bg(move || tokens().muted)
        .border_1()
        .border_color(move || {
            if selected {
                tokens().tile_selected
            } else {
                tokens().tile_border
            }
        })
        .overflow_hidden();
    let thumb_box = match display {
        ThumbDisplay::Ready(src) => {
            thumb_box.child(image(src).w_full().h_full().object_fit(ResizeMode::Contain))
        }
        ThumbDisplay::Folder => thumb_box.child(
            text(FileKind::Folder.glyph())
                .text_lg()
                .text_color(move || tokens().muted_foreground)
                .select_none(),
        ),
        ThumbDisplay::Badge(badge_text) => thumb_box.child(
            text(badge_text)
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || tokens().muted_foreground)
                .select_none(),
        ),
        ThumbDisplay::Loading => thumb_box.child(
            text("…")
                .text_base()
                .text_color(move || tokens().icon_muted)
                .select_none(),
        ),
    };

    let body: AnyElement = match mode {
        ImageListMode::Compact => {
            view()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .justify_center()
                .child(
                    text(name)
                        .text_sm()
                        .number_of_lines(1)
                        .whitespace_nowrap()
                        .truncate()
                        .text_color(move || tokens().foreground),
                )
                .child(
                    caption(move || caption_text.clone())
                        .tabular_nums()
                        .whitespace_nowrap()
                        .truncate(),
                )
                .into_element()
        }
        ImageListMode::Columns => view()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_1()
            .min_w(px(0.0))
            .child(
                text(name)
                    .text_sm()
                    .number_of_lines(1)
                    .whitespace_nowrap()
                    .truncate()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_color(move || tokens().foreground),
            )
            .child(
                view().w(px(SIZE_COLUMN_PT)).flex_shrink_0().flex_row().justify_end().child(
                    caption(move || size_text.clone())
                        .tabular_nums()
                        .whitespace_nowrap(),
                ),
            )
            .child(
                view()
                    .w(px(MODIFIED_COLUMN_PT))
                    .flex_shrink_0()
                    .flex_row()
                    .justify_end()
                    .child(
                        caption(move || modified_text.clone())
                            .tabular_nums()
                            .whitespace_nowrap(),
                    ),
            )
            .child(
                view()
                    .w(px(TYPE_COLUMN_PT))
                    .flex_shrink_0()
                    .flex_row()
                    .justify_end()
                    .overflow_hidden()
                    .child(
                        caption(move || type_text.clone())
                            .whitespace_nowrap()
                            .truncate(),
                    ),
            )
            .into_element(),
    };

    let s_press = state.clone();
    let s_menu = state.clone();
    let row_path = entry.path.clone();
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .w_full()
        .h(px(IMAGE_ROW_HEIGHT))
        .px_2()
        .rounded(px(tokens().radius_sm))
        .cursor(Cursor::Pointer)
        .bg(move || {
            if selected {
                tokens().accent
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .hover(|style| style.bg(move || tokens().accent))
        .on_press(move |_: &PressEvent| {
            s_press.activate_image_list_row(index, embedded);
        })
        .on_context_menu(move |event: &ContextMenuEvent| {
            // Point the browser list at this row's folder first (selection feedback), then
            // open the native Explorer shell menu for the row's path.
            let extended = event.modifiers.shift;
            s_menu.open_path_context_menu(row_path.clone(), false, extended, event.page_position);
        })
        .child(thumb_box)
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(name: &str, size: u64, modified: Option<i64>) -> ImageEntry {
        ImageEntry {
            path: PathBuf::from(format!("C:/pics/{name}")),
            name: name.to_string(),
            is_dir: false,
            is_image: true,
            size,
            modified_unix: modified,
            hidden: false,
            system: false,
            kind: FileKind::from_name(name, false),
        }
    }

    fn dir(name: &str) -> ImageEntry {
        ImageEntry {
            path: PathBuf::from(format!("C:/pics/{name}")),
            name: name.to_string(),
            is_dir: true,
            is_image: false,
            size: 0,
            modified_unix: Some(1_700_000_000),
            hidden: false,
            system: false,
            kind: FileKind::Folder,
        }
    }

    fn names(entries: &[ImageEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "siv-tree-list-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn viewer_index_follows_image_list_order_and_skips_folders() {
        // Displayed with a folder first, then images in size order; the viewer gallery
        // follows this displayed image order and has no folders.
        let entries = vec![
            dir("alpha"),
            img("b.png", 30, None),
            img("c.png", 10, None),
            img("a.png", 20, None),
        ];
        let mapped: Vec<Option<usize>> = (0..entries.len())
            .map(|i| viewer_index_in_image_list_order(&entries, i))
            .collect();
        // b.png, c.png, a.png are viewer indices 0, 1, 2; the folder has no viewer index.
        assert_eq!(mapped, vec![None, Some(0), Some(1), Some(2)]);
        assert_eq!(viewer_index_in_image_list_order(&entries, 99), None);
    }

    #[test]
    fn image_navigation_skips_folders_and_wraps() {
        let entries = vec![dir("Sub"), img("a.png", 1, None), dir("Sub2"), img("b.png", 1, None), dir("Sub3")];
        assert_eq!(next_image_row(&entries, Some(1), true), Some(3));
        assert_eq!(next_image_row(&entries, Some(3), true), Some(1));
        assert_eq!(next_image_row(&entries, Some(1), false), Some(3));
        assert_eq!(next_image_row(&entries, None, true), Some(1));
        assert_eq!(next_image_row(&entries, None, false), Some(3));
        assert_eq!(edge_image_row(&entries, false), Some(1));
        assert_eq!(edge_image_row(&entries, true), Some(3));
        let folders_only = vec![dir("A"), dir("B")];
        assert_eq!(next_image_row(&folders_only, None, true), None);
        assert_eq!(edge_image_row(&folders_only, false), None);
    }

    #[test]
    fn default_sort_is_name_ascending_with_folders_and_hidden_off() {
        let state = ImageListState::default();
        assert_eq!(state.sort, BrowserSort { column: BrowserSortColumn::Name, ascending: true });
        assert_eq!(state.mode, ListMode::FoldersAndImages);
        assert!(!state.show_hidden);
        assert_eq!(state.filter(), ListFilter { mode: ListMode::FoldersAndImages, show_hidden: false });
    }

    #[test]
    fn read_entries_lists_folders_and_images_filters_mode_and_hidden() {
        let dir = temp_dir("read");
        std::fs::write(dir.join("b.png"), vec![0u8; 64]).unwrap();
        std::fs::write(dir.join("A.JPG"), vec![0u8; 128]).unwrap();
        std::fs::write(dir.join("c.webp"), vec![0u8; 20]).unwrap();
        std::fs::write(dir.join("d.tiff"), vec![0u8; 40]).unwrap();
        // Excluded: a text file, a tiny image, no extension.
        std::fs::write(dir.join("notes.txt"), vec![b'x'; 100]).unwrap();
        std::fs::write(dir.join("tiny.png"), vec![0u8; 4]).unwrap();
        std::fs::write(dir.join("noext"), vec![0u8; 100]).unwrap();
        std::fs::create_dir_all(dir.join("folder.png")).unwrap();

        let mut entries = siv_browser::read_browser_entries(
            &dir,
            ListFilter { mode: ListMode::FoldersAndImages, show_hidden: false },
        )
        .unwrap();
        sort_entries(&mut entries, ImageListSort::default());
        // Folder first (folders precede files), then images in natural name order.
        assert_eq!(names(&entries), vec!["folder.png", "A.JPG", "b.png", "c.webp", "d.tiff"]);
        assert!(entries[0].is_dir && entries[0].kind == FileKind::Folder);
        let a = &entries[1];
        assert_eq!(a.size, 128);
        assert!(a.is_image && a.kind == FileKind::Image);
        assert!(a.modified_unix.is_some());

        let only_images = siv_browser::read_browser_entries(
            &dir,
            ListFilter { mode: ListMode::ImagesOnly, show_hidden: false },
        )
        .unwrap();
        assert_eq!(only_images.len(), 4);
        assert!(only_images.iter().all(|e| !e.is_dir && e.is_image));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_entries_reports_missing_folder_as_error() {
        let missing = std::env::temp_dir().join(format!("siv-tree-list-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&missing);
        assert!(siv_browser::read_browser_entries(&missing, ListFilter::default()).is_err());
    }

    #[test]
    fn sort_by_name_size_modified_and_type_both_directions() {
        let mut rows = vec![
            img("beta.png", 300, Some(100)),
            img("Alpha.png", 100, Some(300)),
            dir("Sub"),
            img("gamma.png", 200, None),
        ];
        // Name ascending: folder first, then case-insensitive natural order.
        sort_entries(&mut rows, ImageListSort { column: BrowserSortColumn::Name, ascending: true });
        assert_eq!(names(&rows), vec!["Sub", "Alpha.png", "beta.png", "gamma.png"]);
        // Name descending is the mirror: files first, folder last.
        sort_entries(&mut rows, ImageListSort { column: BrowserSortColumn::Name, ascending: false });
        assert_eq!(names(&rows), vec!["gamma.png", "beta.png", "Alpha.png", "Sub"]);
        // Size ascending / descending (folder first ascending, last descending).
        sort_entries(&mut rows, ImageListSort { column: BrowserSortColumn::Size, ascending: true });
        assert_eq!(names(&rows), vec!["Sub", "Alpha.png", "gamma.png", "beta.png"]);
        sort_entries(&mut rows, ImageListSort { column: BrowserSortColumn::Size, ascending: false });
        assert_eq!(names(&rows), vec!["beta.png", "gamma.png", "Alpha.png", "Sub"]);
        // Modified ascending: missing timestamp last among files; descending mirrors.
        sort_entries(&mut rows, ImageListSort { column: BrowserSortColumn::Modified, ascending: true });
        assert_eq!(names(&rows), vec!["Sub", "beta.png", "Alpha.png", "gamma.png"]);
        sort_entries(&mut rows, ImageListSort { column: BrowserSortColumn::Modified, ascending: false });
        assert_eq!(names(&rows), vec!["gamma.png", "Alpha.png", "beta.png", "Sub"]);
        // Type: folder first ascending, then by extension (PNG before ... no: all PNG here);
        // tie-break is natural name order.
        let mut typed = vec![img("b.jpg", 1, None), img("a.png", 1, None), dir("Dir"), img("c.jpg", 1, None)];
        sort_entries(&mut typed, ImageListSort { column: BrowserSortColumn::Type, ascending: true });
        assert_eq!(names(&typed), vec!["Dir", "b.jpg", "c.jpg", "a.png"]);
        sort_entries(&mut typed, ImageListSort { column: BrowserSortColumn::Type, ascending: false });
        assert_eq!(names(&typed), vec!["a.png", "b.jpg", "c.jpg", "Dir"]);
    }

    #[test]
    fn size_formatting_uses_binary_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(4_700), "4.6 KB");
        assert_eq!(format_size(1024 * 1024), "1.0 MB");
        assert_eq!(format_size(3 * 1024 * 1024 + 512 * 1024), "3.5 MB");
        assert_eq!(format_size(2 * 1024 * 1024 * 1024), "2.0 GB");
    }

    #[test]
    fn modified_formatting_is_local_datetime_or_dash() {
        assert_eq!(format_modified(None), "-");
        let text = format_modified(Some(1_700_000_000));
        // "YYYY-MM-DD HH:MM" (the exact hour depends on the machine's time zone).
        let bytes = text.as_bytes();
        assert_eq!(text.len(), 16, "{text}");
        for (i, b) in bytes.iter().enumerate() {
            match i {
                4 | 7 => assert_eq!(*b, b'-', "{text}"),
                10 => assert_eq!(*b, b' ', "{text}"),
                13 => assert_eq!(*b, b':', "{text}"),
                _ => assert!(b.is_ascii_digit(), "{text}"),
            }
        }
        assert!(text.starts_with("2023-11-"), "{text}");
    }

    #[test]
    fn path_normalisation_matches_case_slashes_and_prefixes() {
        assert!(same_path(Path::new("C:/Photos/"), Path::new(r"c:\photos")));
        assert!(same_path(Path::new(r"\\?\C:\Users\alice\Pics"), Path::new(r"C:\USERS\ALICE\Pics\")));
        assert!(same_path(
            Path::new(r"\\?\UNC\server\share\dir"),
            Path::new(r"\\SERVER\Share\dir")
        ));
        assert!(!same_path(Path::new("C:/Photos/a.png"), Path::new("C:/Photos/b.png")));
        assert_eq!(normalize_path(Path::new("C:/")), normalize_path(Path::new(r"c:\")));
    }

    #[test]
    fn row_identity_is_stable_across_path_spelling() {
        let mut a = img("photo.png", 10, Some(1));
        a.path = PathBuf::from(r"\\?\C:\Pics\photo.png");
        let mut b = img("photo.png", 10, Some(1));
        b.path = PathBuf::from(r"C:/pics/PHOTO.PNG");
        let c = img("other.png", 10, Some(1));
        assert_eq!(entry_identity(&a), entry_identity(&b));
        assert_ne!(entry_identity(&a), entry_identity(&c));
    }
}
