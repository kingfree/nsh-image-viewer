// SPDX-License-Identifier: GPL-3.0-only
//! Visible-range checks so off-screen rows and folder loads can skip repaints.
//!
//! Adapted from upstream `src/app/directory_tree/visibility.rs`: the pure range predicates
//! are kept as public helpers for the app UI wave (egui `Ui` / chrome state is not ported).
//! The upstream file decides *when to repaint*, not which folders exist; folder show/hide
//! rules live in the model (`TreeFilter`, hidden traversal entries, node cap).

/// Max rows that can affect the viewport before a visible range is published (folder tree).
pub const BOOTSTRAP_FOLDER_VISIBLE_ROW_CAP: usize = 32;
/// Max image-list rows that can affect the viewport during bootstrap scan (upstream
/// `BOOTSTRAP_STRIP_VISIBLE_ROW_CAP`).
pub const BOOTSTRAP_STRIP_VISIBLE_ROW_CAP: usize = 64;

/// Whether row indices `[row_start, row_end)` overlap the last published visible range.
pub fn row_range_intersects_visible(
    visible: Option<(usize, usize)>,
    row_start: usize,
    row_end: usize,
    bootstrap_cap: usize,
) -> bool {
    debug_assert!(row_start <= row_end);
    let Some((vis_start, vis_end)) = visible else {
        return row_start < bootstrap_cap;
    };
    row_start < vis_end && vis_start < row_end
}

/// Whether appended rows require a viewport repaint during an active scan.
pub fn appended_rows_affect_visible(
    previous_row_count: usize,
    new_row_count: usize,
    visible: Option<(usize, usize)>,
    bootstrap_cap: usize,
) -> bool {
    if new_row_count <= previous_row_count {
        return new_row_count != previous_row_count;
    }
    if previous_row_count == 0 {
        return true;
    }
    row_range_intersects_visible(
        visible,
        previous_row_count,
        new_row_count,
        bootstrap_cap,
    )
}

/// Whether a folder-children load at flat row `node_row_index` affects visible folder rows.
///
/// `node_row_index` is the row index of the loading node in the flattened tree, or `None`
/// when it is not currently displayed (collapsed or filtered out).
pub fn folder_children_load_affects_visible(
    visible_row_range: Option<(usize, usize)>,
    places_loaded: bool,
    node_row_index: Option<usize>,
    scroll_to_selected: bool,
) -> bool {
    if scroll_to_selected {
        return true;
    }
    if !places_loaded {
        return node_row_index.is_none_or(|index| index < BOOTSTRAP_FOLDER_VISIBLE_ROW_CAP);
    }
    let Some(node_index) = node_row_index else {
        return false;
    };
    row_range_intersects_visible(
        visible_row_range,
        node_index,
        node_index.saturating_add(1),
        BOOTSTRAP_FOLDER_VISIBLE_ROW_CAP,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_range_overlap() {
        assert!(row_range_intersects_visible(Some((10, 20)), 15, 16, 32));
        assert!(!row_range_intersects_visible(Some((10, 20)), 20, 21, 32));
        assert!(!row_range_intersects_visible(Some((10, 20)), 5, 10, 32));
        assert!(row_range_intersects_visible(None, 31, 32, 32));
        assert!(!row_range_intersects_visible(None, 32, 33, 32));
    }

    #[test]
    fn appended_rows_affect_visible_only_when_in_viewport() {
        assert!(appended_rows_affect_visible(0, 1, Some((100, 120)), 64));
        assert!(appended_rows_affect_visible(60, 70, Some((65, 80)), 64));
        assert!(!appended_rows_affect_visible(60, 70, Some((0, 30)), 64));
        assert!(!appended_rows_affect_visible(30, 30, None, 64));
        assert!(appended_rows_affect_visible(30, 20, None, 64));
    }

    #[test]
    fn folder_load_visible_rules() {
        assert!(folder_children_load_affects_visible(None, true, Some(5), true));
        assert!(folder_children_load_affects_visible(None, false, None, false));
        assert!(folder_children_load_affects_visible(None, false, Some(31), false));
        assert!(!folder_children_load_affects_visible(None, false, Some(32), false));
        assert!(folder_children_load_affects_visible(Some((10, 20)), true, Some(15), false));
        assert!(!folder_children_load_affects_visible(Some((10, 20)), true, None, false));
        assert!(!folder_children_load_affects_visible(Some((10, 20)), true, Some(25), false));
    }
}
