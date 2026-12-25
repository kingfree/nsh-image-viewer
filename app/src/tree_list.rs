// SPDX-License-Identifier: GPL-3.0-only
//! Image list pane for the directory tree: the selected folder's image files with
//! thumbnail previews, sortable Name / Size / Modified columns and click-to-open.
//!
//! Data flow: selecting a folder in the tree (`TreeSnapshot.selected_fs`, see
//! `tree_ui::publish_tree`) starts `request_image_list`: the directory is read on a blocking
//! worker (`read_image_entries`, same supported-extension / size / offline rules as the
//! viewer's scanner) and the result is sorted on the engine thread with
//! `siv_tree::sort::sort_order`. A generation counter drops stale listings when the folder
//! changes. Thumbnails come from `thumbs::ThumbHub`: the virtual list reports its viewable
//! rows (`on_viewable_items_change`), only those rows request thumbnail jobs, and finished
//! thumbnails arrive through `AppState::pump_thumbs`.
//!
//! Interaction: a row click (or ↑/↓/Home/End/Enter while the list has keyboard focus) opens
//! that image: `ViewerCommand::SelectIndex` when the viewer already shows this folder with
//! the same file count, else `AppState::open_file` (which opens the image at once and keeps it
//! current when the parent scan finishes). The row matching the viewer's current file is
//! highlighted.
//!
//! Layout: embedded sidebar = compact stacked rows below the folder tree; detached window =
//! columns beside the tree (name / size / modified on one line). Header clicks reuse
//! `tree_ui::next_sort` (active column flips, another column sorts ascending).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use nsh_core::element::{ImageSrc, KeyEvent, PressEvent, ViewableItems, blocking, list};
use nsh_core::prelude::*;
use siv_tree::sort::sort_order;
use siv_tree::TreeSortColumn;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;
use siv_viewer::ViewerCommand;

use crate::i18n::tr;
use crate::state::AppState;
use crate::thumbs::{self, ThumbHub, ThumbKey, ThumbSlot};
use crate::tree_ui::next_sort;

/// Height of one image-list row in points (40 pt thumbnail box + 4 pt padding).
pub const IMAGE_ROW_HEIGHT: f32 = 48.0;
/// Thumbnail box edge in points.
pub const THUMB_BOX_PT: f32 = 40.0;
/// Width of the size column in the detached (columns) layout, points.
pub const SIZE_COLUMN_PT: f32 = 60.0;
/// Width of the modified-time column in the detached (columns) layout, points.
pub const MODIFIED_COLUMN_PT: f32 = 112.0;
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

// ---------------------------------------------------------------------------
// Pure model helpers (unit-tested)
// ---------------------------------------------------------------------------

/// One image file row of the list (folders are excluded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageEntry {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub modified_unix: Option<i64>,
}

impl ImageEntry {
    /// Thumbnail cache key for the requested pixel size.
    pub fn thumb_key(&self, max_px: u32) -> ThumbKey {
        ThumbKey {
            path: self.path.clone(),
            size: self.size,
            modified_unix: self.modified_unix,
            max_px,
        }
    }
}

/// Active image-list sort state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageListSort {
    pub column: TreeSortColumn,
    pub ascending: bool,
}

impl Default for ImageListSort {
    fn default() -> Self {
        Self {
            column: TreeSortColumn::Name,
            ascending: true,
        }
    }
}

/// Signal state of the image list pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageListState {
    /// Folder currently listed (the tree's `selected_fs`).
    pub dir: Option<PathBuf>,
    /// Sorted image rows (shared so row bindings clone cheaply).
    pub entries: Rc<[ImageEntry]>,
    /// Listing worker is reading the folder.
    pub loading: bool,
    /// Read error from the listing worker.
    pub error: Option<String>,
    /// Active sort (kept across folder changes; default Name ascending).
    pub sort: ImageListSort,
}

impl Default for ImageListState {
    fn default() -> Self {
        Self {
            dir: None,
            entries: Rc::from(Vec::new()),
            loading: false,
            error: None,
            sort: ImageListSort::default(),
        }
    }
}

/// Visual form of a row's thumbnail cell.
pub enum ThumbDisplay {
    /// Decoded thumbnail pixels from the worker cache.
    Ready(ImageSrc),
    /// Neutral format badge placeholder (non-raster format or undecodable file).
    Badge(String),
    /// Raster thumbnail requested or about to be requested (skeleton cell).
    Loading,
}

/// Reads the image files of `dir` (folders excluded). Runs on a blocking worker.
///
/// Mirrors the viewer scanner's per-file rules: supported extension
/// (`siv_core::scanner::is_supported_extension`), a regular file, at least
/// `MIN_IMAGE_FILE_BYTES`, not an offline/cloud placeholder. Paired RAW/PSD+JPEG filtering is
/// not applied here: the list shows every image file of the folder (the row click falls back
/// to `open_file` when the viewer's list length differs).
pub fn read_image_entries(dir: &Path) -> Result<Vec<ImageEntry>, String> {
    let read = std::fs::read_dir(dir).map_err(|err| err.to_string())?;
    let mut entries = Vec::new();
    for entry in read.flatten() {
        let file_name = entry.file_name();
        let name_path = Path::new(&file_name);
        let Some(ext) = name_path.extension() else {
            continue;
        };
        if !siv_core::scanner::is_supported_extension(ext) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let size = meta.len();
        if size < siv_core::constants::MIN_IMAGE_FILE_BYTES {
            continue;
        }
        let path = entry.path();
        if siv_core::scanner::is_offline(&path) {
            continue;
        }
        let modified_unix = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs() as i64);
        entries.push(ImageEntry {
            path,
            name: file_name.to_string_lossy().into_owned(),
            size,
            modified_unix,
        });
    }
    Ok(entries)
}

/// Sorts `entries` in place order using the shared siv-tree comparator (default: Name
/// ascending; ties keep a stable original-index order mirrored for descending).
pub fn sort_entries(entries: &mut Vec<ImageEntry>, sort: ImageListSort) {
    let names: Vec<String> = entries.iter().map(|entry| entry.name.clone()).collect();
    let sizes: Vec<u64> = entries.iter().map(|entry| entry.size).collect();
    let modified: Vec<Option<i64>> = entries.iter().map(|entry| entry.modified_unix).collect();
    let order = sort_order(entries.len(), sort.column, sort.ascending, &names, &sizes, &modified);
    let mut slots: Vec<Option<ImageEntry>> = entries.drain(..).map(Some).collect();
    entries.extend(order.into_iter().filter_map(|index| slots.get_mut(index).and_then(Option::take)));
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

/// Comparable form of a path: forward slashes → backslashes, `\\?\` prefix removed
/// (`\\?\UNC\server` → `\\server`), trailing separators trimmed (drive roots kept) and
/// lower-cased on Windows. Used for folder identity and current-image highlight.
pub fn normalize_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let rest = raw.strip_prefix(r"\\?\UNC\").map(|unc| format!("\\\\{unc}"));
    let base: &str = rest.as_deref().unwrap_or(&raw);
    let mut out = base.strip_prefix(r"\\?\").unwrap_or(base).to_string();
    if cfg!(windows) {
        out = out.replace('/', "\\");
    }
    while out.len() > 3 && out.ends_with(['\\', '/']) {
        out.pop();
    }
    if cfg!(windows) {
        out = out.to_lowercase();
    }
    out
}

/// Whether two paths name the same location (see [`normalize_path`]).
pub fn same_path(a: &Path, b: &Path) -> bool {
    normalize_path(a) == normalize_path(b)
}

/// Index the viewer's folder list gives `entries[index]`: the viewer sorts its scanned list
/// by full path (`siv-viewer` `ScanTarget::Open`: `path.cmp`), independent of the image
/// list's Name / Size / Modified sort. Returns `None` for an out-of-range index.
pub fn viewer_index_in_path_order(entries: &[ImageEntry], index: usize) -> Option<usize> {
    let entry = entries.get(index)?;
    Some(entries.iter().filter(|other| other.path < entry.path).count())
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
    /// from the folder currently shown in the image list.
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
        let next = {
            let mut next = self.image_list.with_untracked(|list| list.clone());
            next.dir = Some(dir.clone());
            next.entries = Rc::from(Vec::new());
            next.loading = true;
            next.error = None;
            next
        };
        self.image_list.set(next);
        let state = self.clone();
        let worker_dir = dir.clone();
        self.spawn_task(async move {
            let result = blocking(move || read_image_entries(&worker_dir))
                .await
                .unwrap_or_else(|err| Err(format!("listing worker failed: {err}")));
            if state.image_list_gen.get() != generation {
                return;
            }
            state.finish_image_list(dir, result);
        });
    }

    /// Applies a listing result on the engine thread: sorts, publishes and requests
    /// thumbnails for the visible rows.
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
    }

    /// Sort-header click: flips the active column, or sorts a new column ascending; keeps the
    /// listing and re-orders the rows in place.
    pub fn click_image_sort_column(&self, clicked: TreeSortColumn) {
        let (sort, entries) = self
            .image_list
            .with_untracked(|list| (list.sort, list.entries.clone()));
        let (column, ascending) = next_sort(sort.column, sort.ascending, clicked);
        let next_sort = ImageListSort { column, ascending };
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
    }

    /// Re-lists the currently shown folder (F5): viewer refresh and list refresh both call this.
    pub fn refresh_image_list(&self) {
        let dir = self.image_list.with_untracked(|list| list.dir.clone());
        if let Some(dir) = dir {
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
    /// the list reported its first viewable range). Cheap to call repeatedly: cached, pending
    /// and non-raster rows are skipped.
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
        let mut hub = self.thumbs.borrow_mut();
        for index in first..=end {
            let Some(entry) = entries.get(index) else {
                continue;
            };
            if thumbs::thumb_supported(&entry.path) {
                hub.request(entry.thumb_key(max_px));
            }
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
            .with_untracked(|list| list.entries.iter().position(|entry| same_path(&entry.path, current)))
    }

    /// Takes keyboard focus for the image list (click on a row). Embedded sidebars move DOM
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

    /// Opens row `index`: `SelectIndex` with the row's index in the viewer's own list (path
    /// order, see [`viewer_index_in_path_order`]) when the viewer already lists this folder
    /// with the same count (keeps zoom/view, transitions and the image cache), otherwise
    /// `open_file` (opens the image immediately and keeps it current once the parent folder
    /// scan finishes).
    pub fn open_image_list_entry(&self, index: usize, entry: &ImageEntry) {
        let (dir, entries) = self
            .image_list
            .with_untracked(|list| (list.dir.clone(), list.entries.clone()));
        let len = entries.len();
        if index >= len {
            return;
        }
        let viewer_on_list = match (dir.as_deref(), self.folder.get_untracked().as_deref()) {
            (Some(list_dir), Some(viewer_dir)) => same_path(list_dir, Path::new(viewer_dir)),
            _ => false,
        };
        let same_gallery = viewer_on_list
            && self.total.get_untracked() == len
            && !self.scanning.get_untracked()
            && !self.refresh_scanning.get_untracked();
        if same_gallery
            && let Some(viewer_index) = viewer_index_in_path_order(&entries, index)
        {
            if viewer_index != self.index.get_untracked() {
                self.send_command(ViewerCommand::SelectIndex(viewer_index));
            }
            return;
        }
        self.open_file(entry.path.clone(), "image list");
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

    /// Key handling while the image list has keyboard focus: ↑/↓/Home/End open the previous
    /// / next / first / last row (wrapping like upstream), Enter opens the current row, F5
    /// refreshes the listing. Returns true when the key was consumed.
    pub fn on_image_list_key_event(&self, event: &KeyEvent) -> bool {
        if !self.image_list_focused.get_untracked() {
            return false;
        }
        if event.modifiers.ctrl || event.modifiers.alt || event.modifiers.cmd {
            return false;
        }
        let name = event.key.as_str();
        let entries = self.image_list.with_untracked(|list| list.entries.clone());
        let len = entries.len();
        match name {
            "F5" => {
                self.refresh_image_list();
                true
            }
            _ if len == 0 => false,
            "ArrowUp" => {
                let current = self.current_image_list_row();
                let next = match current {
                    Some(index) => (index + len - 1) % len,
                    None => 0,
                };
                self.open_image_list_entry(next, &entries[next]);
                true
            }
            "ArrowDown" => {
                let current = self.current_image_list_row();
                let next = match current {
                    Some(index) => (index + 1) % len,
                    None => 0,
                };
                self.open_image_list_entry(next, &entries[next]);
                true
            }
            "Home" => {
                self.open_image_list_entry(0, &entries[0]);
                true
            }
            "End" => {
                self.open_image_list_entry(len - 1, &entries[len - 1]);
                true
            }
            "Enter" => {
                let index = self.current_image_list_row().unwrap_or(0).min(len - 1);
                self.open_image_list_entry(index, &entries[index]);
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

/// The image list pane: title bar ("Images" + count / loading), sort header (Name / Size /
/// Modified + direction toggle) and the virtualized thumbnail rows with loading / empty /
/// error placeholders. Used below the embedded folder tree and beside the detached tree.
pub fn image_list_panel(state: AppState, mode: ImageListMode, list_ref: ElementRef) -> impl IntoElement + 'static {
    let s_count = state.clone();
    let s_rows = state.clone();
    let s_keys = state.clone();
    let s_view = state.clone();
    let s_empty = state.clone();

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

/// Title strip of the image list: "Images" + row count, or "Loading…" while the folder is
/// being read (mirrors the folder tree's title strip).
fn image_list_title_bar(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_count = state.clone();
    let s_loading = state.clone();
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
                .child(strong(move || tr(&s_title.locale, "tree.images")))
                .child(when(
                    move || {
                        let list = s_count.image_list.get();
                        !list.loading && list.error.is_none() && !list.entries.is_empty()
                    },
                    move || {
                        let s = s_count.clone();
                        caption(move || s.image_list.with(|list| list.entries.len().to_string()))
                    },
                )),
        )
        .child(when(
            move || s_loading.image_list.get().loading,
            move || {
                let s = s_loading.clone();
                caption(move || tr(&s.locale, "tree.loading"))
            },
        ))
}

/// Sort header: Name / Size / Modified buttons (active column selected, click toggles the
/// direction) with an asc/desc arrow button. Compact layout mirrors the folder tree's sort
/// header; columns layout uses the row's column widths (`THUMB_BOX_PT` spacer, flexible
/// name, fixed size / modified columns) so headers sit directly over their values.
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
            let column_button = |label_key: &'static str, target: TreeSortColumn, s_btn: AppState| {
                button(
                    move || {
                        let base = crate::context_menu::plain_label(&tr(&s_btn.locale, label_key));
                        if columns {
                            // Columns layout: the active column carries its direction glyph.
                            if sort.column == target {
                                let glyph = if sort.ascending { "▴" } else { "▾" };
                                return format!("{base} {glyph}");
                            }
                        }
                        base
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
                    .child(column_button("tree.sort_name", TreeSortColumn::Name, s_inner.clone()).flex_1().min_w(px(0.0)))
                    .child(column_button("tree.sort_size", TreeSortColumn::Size, s_inner.clone()).w(px(SIZE_COLUMN_PT)).flex_shrink_0())
                    .child(column_button("tree.sort_modified", TreeSortColumn::Modified, s_inner.clone()).w(px(MODIFIED_COLUMN_PT)).flex_shrink_0())
                    .into_element();
            }
            let s_dir = s_inner.clone();
            let column = sort.column;
            let (asc_glyph, asc_label) = if sort.ascending {
                ("▴", "Sort ascending (click for descending)")
            } else {
                ("▾", "Sort descending (click for ascending)")
            };
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .w_full()
                .child(column_button("tree.sort_name", TreeSortColumn::Name, s_inner.clone()).flex_1())
                .child(column_button("tree.sort_size", TreeSortColumn::Size, s_inner.clone()).flex_1())
                .child(column_button("tree.sort_modified", TreeSortColumn::Modified, s_inner.clone()).flex_1())
                .child(icon_button(asc_glyph, asc_label, ButtonVariant::Ghost, ControlSize::Small, move || {
                    s_dir.click_image_sort_column(column);
                }))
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
        .child(caption(move || tr(&s_hint.locale, "tree.empty_hint").clone()))
        .into_element()
}

/// Current thumbnail cell for `entry`: reads `thumb_rev` so the row rebuilds when a worker
/// result lands. Non-raster formats always show their format badge; raster rows show the
/// decoded thumbnail once cached, else a loading skeleton.
fn thumb_display(state: &AppState, entry: &ImageEntry) -> ThumbDisplay {
    let _ = state.thumb_rev.get();
    if !thumbs::thumb_supported(&entry.path) {
        return ThumbDisplay::Badge(thumbs::format_badge_for_path(&entry.path));
    }
    let key = entry.thumb_key(current_thumb_px());
    let slot = state.thumbs.borrow_mut().get(&key);
    match slot {
        Some(ThumbSlot::Ready(src)) => ThumbDisplay::Ready(src),
        Some(ThumbSlot::Badge(text)) => ThumbDisplay::Badge(text),
        None => ThumbDisplay::Loading,
    }
}

/// One image row: 40 pt thumbnail cell (decoded preview / format badge / loading skeleton),
/// file name, size and modified time. The row of the viewer's current image is highlighted.
/// Rows are composed from `siv_ui` typography helpers and `tokens()` only (the thumbnail box
/// needs children, which `siv_ui::list_row` does not take).
fn image_row_view(state: AppState, entry: ImageEntry, index: usize, mode: ImageListMode) -> impl IntoElement + 'static {
    let embedded = matches!(mode, ImageListMode::Compact);
    let selected = state
        .file_path
        .get()
        .is_some_and(|current| same_path(Path::new(&current), &entry.path));
    let display = thumb_display(&state, &entry);
    let name = entry.name.clone();
    let size_text = format_size(entry.size);
    let modified_text = format_modified(entry.modified_unix);
    let caption_text = format!("{size_text} · {modified_text}");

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
        ThumbDisplay::Badge(badge_text) => thumb_box.child(
            text(badge_text)
                .text_xs()
                .text_color(move || tokens().muted_foreground)
                .select_none(),
        ),
        ThumbDisplay::Loading => thumb_box.child(
            text("…")
                .text_xs()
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
            .into_element(),
    };

    let s_press = state.clone();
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
        .child(thumb_box)
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, size: u64, modified: Option<i64>) -> ImageEntry {
        ImageEntry {
            path: PathBuf::from(format!("C:/pics/{name}")),
            name: name.to_string(),
            size,
            modified_unix: modified,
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
    fn viewer_index_follows_path_order_not_list_sort() {
        // Displayed in size order, while the viewer sorts by full path.
        let entries = vec![
            entry("b.png", 30, None),
            entry("c.png", 10, None),
            entry("a.png", 20, None),
        ];
        let mapped: Vec<usize> = (0..entries.len())
            .map(|i| viewer_index_in_path_order(&entries, i).unwrap())
            .collect();
        // a.png is path index 0, b.png 1, c.png 2.
        assert_eq!(mapped, vec![1, 2, 0]);
        assert_eq!(viewer_index_in_path_order(&entries, 3), None);
    }

    #[test]
    fn default_sort_is_name_ascending() {
        let sort = ImageListSort::default();
        assert_eq!(sort.column, TreeSortColumn::Name);
        assert!(sort.ascending);
    }

    #[test]
    fn read_entries_filters_folders_non_images_and_tiny_files() {
        let dir = temp_dir("read");
        // Supported images (>= MIN_IMAGE_FILE_BYTES, 12 bytes).
        std::fs::write(dir.join("b.png"), vec![0u8; 64]).unwrap();
        std::fs::write(dir.join("A.JPG"), vec![0u8; 128]).unwrap();
        std::fs::write(dir.join("c.webp"), vec![0u8; 20]).unwrap();
        std::fs::write(dir.join("d.tiff"), vec![0u8; 40]).unwrap();
        // Excluded: a folder named like an image, a text file, a tiny image, no extension.
        std::fs::create_dir_all(dir.join("folder.png")).unwrap();
        std::fs::write(dir.join("notes.txt"), vec![b'x'; 100]).unwrap();
        std::fs::write(dir.join("tiny.png"), vec![0u8; 4]).unwrap();
        std::fs::write(dir.join("noext"), vec![0u8; 100]).unwrap();

        let mut entries = read_image_entries(&dir).unwrap();
        sort_entries(&mut entries, ImageListSort::default());
        assert_eq!(names(&entries), vec!["A.JPG", "b.png", "c.webp", "d.tiff"]);
        let a = &entries[0];
        assert_eq!(a.size, 128);
        assert!(a.modified_unix.is_some());
        assert_eq!(a.path, dir.join("A.JPG"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_entries_reports_missing_folder_as_error() {
        let missing = std::env::temp_dir().join(format!("siv-tree-list-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&missing);
        assert!(read_image_entries(&missing).is_err());
    }

    #[test]
    fn sort_by_name_size_and_modified_both_directions() {
        let mut rows = vec![
            entry("beta.png", 300, Some(100)),
            entry("Alpha.png", 100, Some(300)),
            entry("gamma.png", 200, None),
        ];
        // Name ascending: case-insensitive.
        sort_entries(&mut rows, ImageListSort { column: TreeSortColumn::Name, ascending: true });
        assert_eq!(names(&rows), vec!["Alpha.png", "beta.png", "gamma.png"]);
        // Name descending is the exact mirror.
        sort_entries(&mut rows, ImageListSort { column: TreeSortColumn::Name, ascending: false });
        assert_eq!(names(&rows), vec!["gamma.png", "beta.png", "Alpha.png"]);
        // Size ascending / descending.
        sort_entries(&mut rows, ImageListSort { column: TreeSortColumn::Size, ascending: true });
        assert_eq!(names(&rows), vec!["Alpha.png", "gamma.png", "beta.png"]);
        sort_entries(&mut rows, ImageListSort { column: TreeSortColumn::Size, ascending: false });
        assert_eq!(names(&rows), vec!["beta.png", "gamma.png", "Alpha.png"]);
        // Modified ascending: missing timestamp last; descending mirrors it.
        sort_entries(&mut rows, ImageListSort { column: TreeSortColumn::Modified, ascending: true });
        assert_eq!(names(&rows), vec!["beta.png", "Alpha.png", "gamma.png"]);
        sort_entries(&mut rows, ImageListSort { column: TreeSortColumn::Modified, ascending: false });
        assert_eq!(names(&rows), vec!["gamma.png", "Alpha.png", "beta.png"]);
    }

    #[test]
    fn sort_ties_keep_stable_index_order() {
        let mut rows = vec![
            entry("c.png", 10, Some(1)),
            entry("a.png", 10, Some(1)),
            entry("b.png", 10, Some(1)),
        ];
        sort_entries(&mut rows, ImageListSort { column: TreeSortColumn::Size, ascending: true });
        assert_eq!(names(&rows), vec!["c.png", "a.png", "b.png"]);
        sort_entries(&mut rows, ImageListSort { column: TreeSortColumn::Size, ascending: false });
        assert_eq!(names(&rows), vec!["b.png", "a.png", "c.png"]);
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
        let mut a = entry("photo.png", 10, Some(1));
        a.path = PathBuf::from(r"\\?\C:\Pics\photo.png");
        let mut b = entry("photo.png", 10, Some(1));
        b.path = PathBuf::from(r"C:/pics/PHOTO.PNG");
        let c = entry("other.png", 10, Some(1));
        assert_eq!(entry_identity(&a), entry_identity(&b));
        assert_ne!(entry_identity(&a), entry_identity(&c));
    }
}
