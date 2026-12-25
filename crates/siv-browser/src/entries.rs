// SPDX-License-Identifier: GPL-3.0-only
//! Directory listing for the file-browser pane: folders + images (or images only), hidden /
//! system attribute handling, natural Explorer-style sorting with folders first, and the
//! pure filter/sort helpers.
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! `sortEntries` / `compareNatural` in `src/format.ts`, listing and hidden/system
//! attribute metadata in `ext/explorer-fs/src/lib.rs` / `types.rs`.

use std::cmp::Ordering;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::icons::{FileKind, TypeLabel};

/// Whether the lower-case extension belongs to a viewer-supported image format.
pub fn is_image_extension(ext_lower: &str) -> bool {
    siv_core::scanner::is_supported_extension(OsStr::new(ext_lower))
}

/// Whether the file name has a viewer-supported image extension.
pub fn is_image_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| is_image_extension(&ext.to_lowercase()))
}

/// Which rows the browser list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListMode {
    /// Sub-folders of the listed folder plus its image files (Explorer-like browsing).
    #[default]
    FoldersAndImages,
    /// Only the image files (the viewer's gallery contents).
    ImagesOnly,
}

impl ListMode {
    pub fn toggled(self) -> Self {
        match self {
            ListMode::FoldersAndImages => ListMode::ImagesOnly,
            ListMode::ImagesOnly => ListMode::FoldersAndImages,
        }
    }
}

/// Visibility filter of the browser list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ListFilter {
    pub mode: ListMode,
    /// Show files and folders with the Hidden or System attribute.
    pub show_hidden: bool,
}

/// Sort column of the browser list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserSortColumn {
    Name,
    Size,
    Modified,
    Type,
}

/// Active browser-list sort state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserSort {
    pub column: BrowserSortColumn,
    pub ascending: bool,
}

impl Default for BrowserSort {
    fn default() -> Self {
        Self {
            column: BrowserSortColumn::Name,
            ascending: true,
        }
    }
}

/// Click on a column header: the active column flips direction, another column sorts
/// ascending.
pub fn next_sort(current: BrowserSort, clicked: BrowserSortColumn) -> BrowserSort {
    if clicked == current.column {
        BrowserSort {
            column: current.column,
            ascending: !current.ascending,
        }
    } else {
        BrowserSort {
            column: clicked,
            ascending: true,
        }
    }
}

/// One row of the browser list: a sub-folder or an image file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    /// True for viewer-supported image files (false for folders; non-images are not listed).
    pub is_image: bool,
    pub size: u64,
    pub modified_unix: Option<i64>,
    pub hidden: bool,
    pub system: bool,
    pub kind: FileKind,
}

impl BrowserEntry {
    pub fn is_hidden_or_system(&self) -> bool {
        self.hidden || self.system
    }

    /// Type-column label of the row.
    pub fn type_label(&self) -> TypeLabel {
        TypeLabel::for_name(&self.name, self.is_dir)
    }
}

/// Natural, case-insensitive comparison: digit runs compare numerically, letters compare
/// lower-cased first with the original spelling as the tie-breaker.
///
/// Ported from VeloFiles `compareNatural` (Intl.Collator numeric) without a locale
/// dependency.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut left = a.chars().peekable();
    let mut right = b.chars().peekable();
    loop {
        match (left.peek().copied(), right.peek().copied()) {
            (None, None) => break,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(l), Some(r)) => {
                if l.is_ascii_digit() && r.is_ascii_digit() {
                    let mut lnum = String::new();
                    while let Some(c) = left.peek().copied().filter(char::is_ascii_digit) {
                        lnum.push(c);
                        left.next();
                    }
                    let mut rnum = String::new();
                    while let Some(c) = right.peek().copied().filter(char::is_ascii_digit) {
                        rnum.push(c);
                        right.next();
                    }
                    let ltrim = lnum.trim_start_matches('0');
                    let rtrim = rnum.trim_start_matches('0');
                    let ord = ltrim.len().cmp(&rtrim.len()).then_with(|| ltrim.cmp(rtrim));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                } else {
                    left.next();
                    right.next();
                    let ord = lower_char(l).cmp(&lower_char(r));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
            }
        }
    }
    // Case- and zero-padding-insensitive tie-break for deterministic ordering.
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

fn lower_char(c: char) -> char {
    let mut lower = c.to_lowercase();
    lower.next().unwrap_or(c)
}

/// Whether `entry` passes the visibility filter.
pub fn filter_allows(entry: &BrowserEntry, filter: ListFilter) -> bool {
    if entry.is_dir {
        if filter.mode == ListMode::ImagesOnly {
            return false;
        }
    } else if !entry.is_image {
        return false;
    }
    filter.show_hidden || !entry.is_hidden_or_system()
}

/// Applies `filter` to `entries` (keeps order).
pub fn filter_entries(entries: &[BrowserEntry], filter: ListFilter) -> Vec<BrowserEntry> {
    entries.iter().filter(|entry| filter_allows(entry, filter)).cloned().collect()
}

fn type_sort_key(entry: &BrowserEntry) -> String {
    if entry.is_dir {
        String::new()
    } else {
        entry.name.rsplit_once('.').map(|(_, ext)| ext.to_uppercase()).unwrap_or_default()
    }
}

fn compare_entries(a: &BrowserEntry, b: &BrowserEntry, sort: BrowserSort) -> Ordering {
    let factor = if sort.ascending { Ordering::Less } else { Ordering::Greater };
    let flip = |ord: Ordering| match ord {
        Ordering::Less => factor,
        Ordering::Greater => factor.reverse(),
        Ordering::Equal => Ordering::Equal,
    };
    // Explorer: folders precede files when ascending and follow them when descending.
    if a.is_dir != b.is_dir {
        return if a.is_dir { factor } else { factor.reverse() };
    }
    let primary = match sort.column {
        BrowserSortColumn::Name => natural_cmp(&a.name, &b.name),
        BrowserSortColumn::Size => a.size.cmp(&b.size),
        BrowserSortColumn::Modified => match (a.modified_unix, b.modified_unix) {
            (Some(x), Some(y)) => x.cmp(&y),
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (None, None) => Ordering::Equal,
        },
        BrowserSortColumn::Type => natural_cmp(&type_sort_key(a), &type_sort_key(b)),
    };
    let primary = flip(primary);
    if primary != Ordering::Equal {
        return primary;
    }
    // Ties (and the Name column) always fall back to natural name ascending.
    natural_cmp(&a.name, &b.name).then_with(|| a.path.cmp(&b.path))
}

/// Sorts `entries` in place: folders first when ascending (last when descending), the
/// selected column in the requested direction, natural name order for ties.
///
/// Ported from VeloFiles `sortEntries` (MIT).
pub fn sort_entries(entries: &mut [BrowserEntry], sort: BrowserSort) {
    entries.sort_by(|a, b| compare_entries(a, b, sort));
}

#[cfg(windows)]
fn attributes_of(meta: &std::fs::Metadata) -> (bool, bool) {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
    let attrs = meta.file_attributes();
    (
        attrs & FILE_ATTRIBUTE_HIDDEN != 0,
        attrs & FILE_ATTRIBUTE_SYSTEM != 0,
    )
}

#[cfg(not(windows))]
fn attributes_of(_meta: &std::fs::Metadata) -> (bool, bool) {
    (false, false)
}

fn modified_unix(meta: &std::fs::Metadata) -> Option<i64> {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
}

/// Reads `dir` into browser rows (folders + images, or images only depending on
/// `filter.mode`; hidden/system rows are kept and flagged, [`filter_entries`] hides them).
///
/// Image files obey the viewer scanner's rules: supported extension, regular file, at least
/// `MIN_IMAGE_FILE_BYTES`, not an offline/cloud placeholder. Runs on a blocking worker.
pub fn read_browser_entries(dir: &Path, filter: ListFilter) -> Result<Vec<BrowserEntry>, String> {
    let read = std::fs::read_dir(dir).map_err(|err| err.to_string())?;
    let mut entries = Vec::new();
    for entry in read.flatten() {
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy().into_owned();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let path = entry.path();
        let (hidden, system) = attributes_of(&meta);
        let modified = modified_unix(&meta);
        if meta.is_dir() {
            if filter.mode == ListMode::ImagesOnly {
                continue;
            }
            entries.push(BrowserEntry {
                path,
                name,
                is_dir: true,
                is_image: false,
                size: 0,
                modified_unix: modified,
                hidden,
                system,
                kind: FileKind::Folder,
            });
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let is_image = is_image_name(&name);
        if !is_image {
            // The browser pane only lists images (plus folders); other file kinds are
            // classified by `file_icons` for future columns but not scanned here.
            continue;
        }
        let size = meta.len();
        if size < siv_core::constants::MIN_IMAGE_FILE_BYTES {
            continue;
        }
        if siv_core::scanner::is_offline_metadata(&meta) {
            continue;
        }
        entries.push(BrowserEntry {
            path,
            name: name.clone(),
            is_dir: false,
            is_image: true,
            size,
            modified_unix: modified,
            hidden,
            system,
            kind: FileKind::from_name(&name, false),
        });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool, size: u64, modified: Option<i64>) -> BrowserEntry {
        BrowserEntry {
            path: PathBuf::from(r"C:\pics").join(name),
            name: name.to_string(),
            is_dir,
            is_image: !is_dir,
            size,
            modified_unix: modified,
            hidden: false,
            system: false,
            kind: if is_dir { FileKind::Folder } else { FileKind::from_name(name, false) },
        }
    }

    fn names(entries: &[BrowserEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    fn sort(names_in: &[&str], column: BrowserSortColumn, ascending: bool) -> Vec<String> {
        let mut rows: Vec<BrowserEntry> = names_in
            .iter()
            .map(|name| entry(name, name.ends_with('/'), name.len() as u64 * 10, Some(name.len() as i64)))
            .collect();
        let mut rows2: Vec<BrowserEntry> = rows.drain(..).map(|mut e| { e.name = e.name.trim_end_matches('/').to_string(); e }).collect();
        sort_entries(&mut rows2, BrowserSort { column, ascending });
        rows2.into_iter().map(|e| e.name).collect()
    }

    #[test]
    fn natural_cmp_orders_numbers_numerically_and_ignores_case() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("file10", "file2"), Ordering::Greater);
        assert_eq!(natural_cmp("Alpha", "alpha"), Ordering::Less);
        assert_eq!(natural_cmp("img001", "img2"), Ordering::Less);
        assert_eq!(natural_cmp("img02", "img2"), Ordering::Less); // tie-break: "img02" < "img2"
        assert_eq!(natural_cmp("a", "b"), Ordering::Less);
        assert_eq!(natural_cmp("b", "a10"), Ordering::Greater);
    }

    #[test]
    fn folders_come_first_ascending_and_last_descending() {
        assert_eq!(
            sort(&["beta.png", "Zeta/", "alpha.png", "apple/"], BrowserSortColumn::Name, true),
            vec!["apple", "Zeta", "alpha.png", "beta.png"]
        );
        assert_eq!(
            sort(&["beta.png", "Zeta/", "alpha.png", "apple/"], BrowserSortColumn::Name, false),
            vec!["beta.png", "alpha.png", "Zeta", "apple"]
        );
        // Natural numeric order.
        assert_eq!(
            sort(&["img10.png", "img2.png", "img1.png"], BrowserSortColumn::Name, true),
            vec!["img1.png", "img2.png", "img10.png"]
        );
    }

    #[test]
    fn size_modified_and_type_columns_sort_with_folder_rule() {
        assert_eq!(
            sort(&["a.png", "folder/", "ccc.png"], BrowserSortColumn::Size, true),
            vec!["folder", "a.png", "ccc.png"]
        );
        assert_eq!(
            sort(&["a.png", "folder/", "ccc.png"], BrowserSortColumn::Size, false),
            vec!["ccc.png", "a.png", "folder"]
        );
        // Modified: by name length in the fixture (1, 3, 7 chars).
        assert_eq!(
            sort(&["a.png", "folder/", "ccc.png"], BrowserSortColumn::Modified, true),
            vec!["folder", "a.png", "ccc.png"]
        );
        // Type: folder first, then extension groups; descending mirrors.
        assert_eq!(
            sort(&["b.txt", "a.png", "folder/", "c.jpg"], BrowserSortColumn::Type, true),
            vec!["folder", "c.jpg", "a.png", "b.txt"]
        );
        assert_eq!(
            sort(&["b.txt", "a.png", "folder/", "c.jpg"], BrowserSortColumn::Type, false),
            vec!["b.txt", "a.png", "c.jpg", "folder"]
        );
    }

    #[test]
    fn next_sort_flips_active_column_and_resets_new_columns() {
        let sort = BrowserSort::default();
        assert_eq!(next_sort(sort, BrowserSortColumn::Name), BrowserSort { column: BrowserSortColumn::Name, ascending: false });
        assert_eq!(next_sort(sort, BrowserSortColumn::Size), BrowserSort { column: BrowserSortColumn::Size, ascending: true });
        assert_eq!(
            next_sort(BrowserSort { column: BrowserSortColumn::Type, ascending: false }, BrowserSortColumn::Name),
            BrowserSort { column: BrowserSortColumn::Name, ascending: true }
        );
    }

    #[test]
    fn filters_hide_folders_in_images_only_mode_and_hidden_rows() {
        let mut folder = entry("Sub", true, 0, None);
        let image = entry("a.png", false, 100, None);
        let mut hidden_image = entry("secret.png", false, 100, None);
        hidden_image.hidden = true;
        let mut system_image = entry("desktop.ini", false, 100, None);
        system_image.system = true;
        let hidden_folder = {
            let mut f = entry("HiddenDir", true, 0, None);
            f.hidden = true;
            f
        };
        let all = vec![folder.clone(), image.clone(), hidden_image.clone(), system_image.clone(), hidden_folder.clone()];

        let shown_default = filter_entries(&all, ListFilter { mode: ListMode::FoldersAndImages, show_hidden: false });
        assert_eq!(names(&shown_default), vec!["Sub", "a.png"]);

        let shown_hidden = filter_entries(&all, ListFilter { mode: ListMode::FoldersAndImages, show_hidden: true });
        assert_eq!(names(&shown_hidden).len(), 5);

        let images_only = filter_entries(&all, ListFilter { mode: ListMode::ImagesOnly, show_hidden: false });
        assert_eq!(names(&images_only), vec!["a.png"]);

        folder.hidden = false;
        assert!(filter_allows(&folder, ListFilter { mode: ListMode::FoldersAndImages, show_hidden: false }));
        assert!(!filter_allows(&folder, ListFilter { mode: ListMode::ImagesOnly, show_hidden: true }));
        assert_eq!(ListMode::default().toggled(), ListMode::ImagesOnly);
        assert_eq!(ListMode::ImagesOnly.toggled(), ListMode::FoldersAndImages);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "siv-browser-entries-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn read_lists_folders_and_images_and_flags_attributes() {
        let dir = temp_dir("read");
        std::fs::write(dir.join("b.png"), vec![0u8; 64]).unwrap();
        std::fs::write(dir.join("A.JPG"), vec![0u8; 128]).unwrap();
        std::fs::write(dir.join("notes.txt"), vec![b'x'; 100]).unwrap();
        std::fs::write(dir.join("tiny.png"), vec![0u8; 4]).unwrap();
        std::fs::create_dir_all(dir.join("Sub")).unwrap();
        std::fs::create_dir_all(dir.join("folder.png")).unwrap();

        let filter = ListFilter { mode: ListMode::FoldersAndImages, show_hidden: false };
        let mut entries = read_browser_entries(&dir, filter).unwrap();
        sort_entries(&mut entries, BrowserSort::default());
        let listed: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(listed.len(), 4, "{listed:?}");
        assert!(listed.contains(&"A.JPG") && listed.contains(&"b.png"));
        assert!(listed.contains(&"Sub") && listed.contains(&"folder.png"));
        // Folders first: "folder.png" and "Sub" name-sorted before the two image files.
        assert!(entries[0].is_dir && entries[1].is_dir);
        assert!(!entries[2].is_dir && entries[3].is_dir == false);
        let (jpg, png) = (entries.iter().find(|e| e.name == "A.JPG").unwrap(), entries.iter().find(|e| e.name == "b.png").unwrap());
        assert_eq!(jpg.size, 128);
        assert!(jpg.is_image && jpg.kind == FileKind::Image);
        assert!(png.modified_unix.is_some());
        assert!(!jpg.hidden && !jpg.system);

        // Images-only mode drops folders.
        let only_images = read_browser_entries(&dir, ListFilter { mode: ListMode::ImagesOnly, show_hidden: false }).unwrap();
        assert_eq!(only_images.len(), 2);
        assert!(only_images.iter().all(|e| !e.is_dir && e.is_image));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_missing_folder_is_an_error() {
        let missing = std::env::temp_dir().join(format!("siv-browser-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&missing);
        assert!(read_browser_entries(&missing, ListFilter::default()).is_err());
    }
}
