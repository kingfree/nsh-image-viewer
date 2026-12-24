// SPDX-License-Identifier: GPL-3.0-only
//! Sort order and comparison helpers.
//!
//! Adapted from upstream `src/app/directory_tree/sort.rs`:
//! - upstream sorts the image list by name/size/modified with locale comparison and a
//!   stable original-index tie-break (descending is an exact mirror of ascending);
//! - here the generic `sort_order` is shared by the folder tree (children sorted by the
//!   active column) and available to the future image list / app UI wave.
//!
//! Simplification: no Win32 `CompareStringOrdinal` / macOS `CFStringCompare`; names are
//! compared case-insensitively via Unicode lowercase (upstream's non-Windows fallback).

use std::cmp::Ordering;
use std::path::Path;

/// Sortable list/tree columns (upstream `ImageListSortColumn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TreeSortColumn {
    #[default]
    Name,
    Size,
    Modified,
}

/// Active tree sort state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeSort {
    pub column: TreeSortColumn,
    pub ascending: bool,
}

impl Default for TreeSort {
    fn default() -> Self {
        Self {
            column: TreeSortColumn::Name,
            ascending: true,
        }
    }
}

/// Case-insensitive name comparison (upstream non-Windows fallback).
pub fn compare_names(left: &str, right: &str) -> Ordering {
    left.to_lowercase().cmp(&right.to_lowercase())
}

/// Compare optional Unix timestamps; missing timestamps sort **last** in ascending order.
pub fn compare_optional_unix_time(left: Option<i64>, right: Option<i64>) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => left.cmp(&right),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// File-name sort key for a path.
pub fn file_name_sort_key(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Sort order for `len` items given per-item keys.
///
/// Returns original indices in sorted order. The primary key is mirrored when `ascending`
/// is false; ties are broken by original index (ascending: left before right; descending:
/// right before left), so the descending order is an exact mirror of the ascending order
/// (upstream `image_list_sort_order`).
pub fn sort_order(
    len: usize,
    column: TreeSortColumn,
    ascending: bool,
    names: &[String],
    sizes: &[u64],
    modified: &[Option<i64>],
) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    order.sort_by(|&left, &right| {
        let ordering = match column {
            TreeSortColumn::Name => match (names.get(left), names.get(right)) {
                (Some(left_name), Some(right_name)) => compare_names(left_name, right_name),
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Less,
                (Some(_), None) => Ordering::Greater,
            },
            TreeSortColumn::Size => sizes
                .get(left)
                .copied()
                .unwrap_or(0)
                .cmp(&sizes.get(right).copied().unwrap_or(0)),
            TreeSortColumn::Modified => compare_optional_unix_time(
                modified.get(left).copied().flatten(),
                modified.get(right).copied().flatten(),
            ),
        };
        let primary = if ascending {
            ordering
        } else {
            ordering.reverse()
        };
        primary.then_with(|| {
            if ascending {
                left.cmp(&right)
            } else {
                right.cmp(&left)
            }
        })
    });
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn name_sort_is_case_insensitive() {
        let keys = names(&["beta", "Alpha", "gamma"]);
        let order = sort_order(3, TreeSortColumn::Name, true, &keys, &[], &[]);
        assert_eq!(order, vec![1, 0, 2]);
    }

    #[test]
    fn missing_modified_sorts_last_ascending() {
        assert_eq!(compare_optional_unix_time(Some(10), None), Ordering::Less);
        assert_eq!(compare_optional_unix_time(None, Some(10)), Ordering::Greater);
        let modified = vec![Some(5), None, Some(1)];
        let keys = names(&["a", "b", "c"]);
        let order = sort_order(3, TreeSortColumn::Modified, true, &keys, &[0; 3], &modified);
        assert_eq!(order, vec![2, 0, 1]);
    }

    #[test]
    fn size_sort_orders_and_desc_mirrors_asc_with_ties() {
        let keys: Vec<String> = (0..15).map(|i| format!("item_{i:02}")).collect();
        let sizes = vec![100u64; 15];
        let modified = vec![Some(1_700_000_000i64); 15];
        let asc = sort_order(15, TreeSortColumn::Modified, true, &keys, &sizes, &modified);
        let asc_paths: Vec<String> = asc.iter().map(|&i| keys[i].clone()).collect();
        let desc = sort_order(15, TreeSortColumn::Modified, false, &asc_paths, &sizes, &modified);
        // Descending on the ascending order is an exact mirror of the ascending order.
        assert_eq!(desc, (0..15).rev().collect::<Vec<_>>());

        let sizes2 = vec![3u64, 1, 2];
        let keys2 = names(&["a", "b", "c"]);
        assert_eq!(
            sort_order(3, TreeSortColumn::Size, true, &keys2, &sizes2, &[]),
            vec![1, 2, 0]
        );
        assert_eq!(
            sort_order(3, TreeSortColumn::Size, false, &keys2, &sizes2, &[]),
            vec![0, 2, 1]
        );
    }

    #[test]
    fn file_name_sort_key_returns_last_component() {
        assert_eq!(file_name_sort_key(Path::new(r"C:\dir\Photo.JPG")), "Photo.JPG");
    }
}
