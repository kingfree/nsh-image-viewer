// SPDX-License-Identifier: GPL-3.0-only
//! Path helpers: breadcrumb segments + Explorer-style collapsing layout, path-draft parsing,
//! folder suggestion ranking, Tab completion and draft resolution.
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! `src/pathAutocomplete.ts`, `folderTitleFromPath` in `src/format.ts` and
//! `computeBreadcrumbLayout` in `src/components/AddressBar.tsx`.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use crate::entries::natural_cmp;

/// Strips the Win32 verbatim prefix (`\\?\` / `\\?\UNC\`), converts `/` to `\` on
/// Windows and trims trailing separators (drive / UNC roots kept).
pub fn friendly_path_str(raw: &str) -> String {
    let unc = raw.strip_prefix(r"\\?\UNC\").map(|rest| format!(r"\\{rest}"));
    let base = unc.as_deref().unwrap_or(raw);
    let stripped = base.strip_prefix(r"\\?\").unwrap_or(base);
    let mut out = if cfg!(windows) {
        stripped.replace('/', "\\")
    } else {
        stripped.to_string()
    };
    if out.is_empty() {
        return out;
    }
    // Trim trailing separators unless the whole string is a root.
    while out.len() > 1 && (out.ends_with('\\') || out.ends_with('/')) {
        let is_drive_root = cfg!(windows)
            && out.len() == 3
            && out.as_bytes()[1] == b':'
            && out.ends_with('\\');
        let is_unc_share_root = out.matches('\\').count() <= 4
            && out.starts_with(r"\\")
            && !out.starts_with(r"\\?\")
            && out.ends_with('\\')
            && out[2..].trim_end_matches('\\').matches('\\').count() < 2;
        if is_drive_root || is_unc_share_root {
            // `C:\` and `\\server\share\` keep their separator.
            break;
        }
        out.pop();
    }
    // A bare drive letter (`C:`) becomes `C:\`.
    if cfg!(windows) && out.len() == 2 && out.as_bytes()[1] == b':' {
        out.push('\\');
    }
    // Drive letters are upper-cased (`c:` -> `C:`) so breadcrumbs and history keys agree.
    if cfg!(windows)
        && out.len() >= 2
        && out.as_bytes()[0].is_ascii_lowercase()
        && out.as_bytes()[1] == b':'
    {
        out.replace_range(..1, &out[..1].to_ascii_uppercase());
    }
    out
}

/// Friendly display form of `path` (see [`friendly_path_str`]).
pub fn friendly_path(path: &Path) -> String {
    friendly_path_str(&path.to_string_lossy())
}

/// Comparable key of a path: friendly form, lower-cased on Windows (no trailing slash
/// except roots). Used for folder identity, history dedupe and current-row highlight.
pub fn same_path_key(path: &Path) -> String {
    let friendly = friendly_path(path);
    if cfg!(windows) {
        friendly.to_lowercase()
    } else {
        friendly
    }
}

/// Whether two paths name the same location.
pub fn same_path(a: &Path, b: &Path) -> bool {
    same_path_key(a) == same_path_key(b)
}

/// Comparable form of a path (see [`same_path_key`]): friendly separators, no verbatim
/// prefix, no trailing separator except roots, lower-cased on Windows.
pub fn normalize_path(path: &Path) -> String {
    same_path_key(path)
}

/// One clickable breadcrumb segment of the current folder path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathSegment {
    /// Display label (`C:`, `Users`, `Pictures`, `server\share`, ...).
    pub label: String,
    /// Folder this segment navigates to (ends with a separator for roots).
    pub path: PathBuf,
}

/// Splits `path` into breadcrumb segments from the drive / UNC root down to the folder.
///
/// `C:\Users\mei\Pictures` -> [`C:\` "C:", ...\Users, ...\mei, ...\Pictures];
/// `\\server\share\dir` -> [`\\server\share\` "server\share", ...\dir];
/// a UNC root keeps "\\server\share" as one label.
pub fn path_segments(path: &Path) -> Vec<PathSegment> {
    let friendly = friendly_path(path);
    if friendly.is_empty() {
        return Vec::new();
    }
    let mut segments: Vec<PathSegment> = Vec::new();

    // UNC path: \\server\share\...
    if let Some(rest) = friendly.strip_prefix(r"\\") {
        let mut parts = rest.split('\\').filter(|part| !part.is_empty());
        let server = parts.next().unwrap_or("");
        let share = parts.next();
        let (root_label, root_path) = match share {
            Some(share) => (format!("{server}\\{share}"), format!(r"\\{server}\{share}\")),
            None => (format!(r"\\{server}"), format!(r"\\{server}\")),
        };
        segments.push(PathSegment {
            label: root_label,
            path: PathBuf::from(&root_path),
        });
        let mut current = root_path;
        for part in parts {
            current.push_str(part);
            segments.push(PathSegment {
                label: part.to_string(),
                path: PathBuf::from(&current),
            });
            current.push('\\');
        }
        return segments;
    }

    // Drive path: C:\Users\...
    let bytes = friendly.as_bytes();
    let drive_root = cfg!(windows)
        && bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':';
    let (prefix_len, root_label, mut current) = if drive_root {
        let root = format!("{}:\\", &friendly[..1]);
        (2usize, friendly[..2].to_string(), root)
    } else if let Some(rest) = friendly.strip_prefix('\\') {
        segments.push(PathSegment {
            label: "\\".into(),
            path: PathBuf::from("\\"),
        });
        let rest = rest.to_string();
        let _ = rest;
        (1, String::new(), "\\".to_string())
    } else {
        // Relative path: emit each component as a segment.
        let mut acc = String::new();
        for part in friendly.split(['\\', '/']).filter(|part| !part.is_empty()) {
            if !acc.is_empty() {
                acc.push('\\');
            }
            acc.push_str(part);
            segments.push(PathSegment {
                label: part.to_string(),
                path: PathBuf::from(&acc),
            });
        }
        return segments;
    };

    if !root_label.is_empty() {
        segments.push(PathSegment {
            label: root_label,
            path: PathBuf::from(&current),
        });
    }
    let rest = friendly[prefix_len..].trim_start_matches(['\\', '/']);
    for part in rest.split(['\\', '/']).filter(|part| !part.is_empty()) {
        if !current.ends_with('\\') && !current.ends_with('/') {
            current.push('\\');
        }
        current.push_str(part);
        segments.push(PathSegment {
            label: part.to_string(),
            path: PathBuf::from(format!("{current}\\")),
        });
    }
    // The last segment's path is the folder itself; drop the trailing separator so
    // commands receive the canonical folder path.
    if let Some(last) = segments.last_mut()
        && last.path.to_string_lossy().len() > 3
    {
        let trimmed = last.path.to_string_lossy().trim_end_matches(['\\', '/']).to_string();
        last.path = PathBuf::from(trimmed);
    }
    segments
}

// ---------------------------------------------------------------------------
// Breadcrumb collapsing layout (Explorer style)
// ---------------------------------------------------------------------------

const BREADCRUMB_CHEVRON_W: f32 = 16.0;
const BREADCRUMB_BTN_PAD_W: f32 = 18.0;
const BREADCRUMB_OVERFLOW_BTN_W: f32 = 36.0;
const BREADCRUMB_EDIT_RESERVE_W: f32 = 36.0;

/// One visible breadcrumb segment with its text-width budget.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleBreadcrumb {
    /// Index into the full segment list.
    pub index: usize,
    /// Maximum label width in points; longer labels ellipsize.
    pub max_text_width: f32,
    pub is_current: bool,
}

/// Result of fitting the breadcrumb into a width: leading ancestors that did not fit
/// (collapsed behind an overflow button) and the visible segments.
#[derive(Debug, Clone, PartialEq)]
pub struct BreadcrumbLayout {
    pub hidden: Vec<PathSegment>,
    pub visible: Vec<VisibleBreadcrumb>,
}

/// Rough rendered width of `text` at `font_px` points (`text-xs` breadcrumb labels).
pub fn estimate_text_width(text: &str, font_px: f32) -> f32 {
    let mut width = 0.0f32;
    for ch in text.chars() {
        width += match ch {
            'i' | 'l' | 'I' | 'j' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' | ' ' => 0.32 * font_px,
            'm' | 'w' | 'M' | 'W' => 0.86 * font_px,
            c if (c as u32) >= 0x2E80 => 1.0 * font_px,
            c if c.is_ascii_uppercase() => 0.68 * font_px,
            _ => 0.56 * font_px,
        };
    }
    width
}

/// Windows Explorer-style breadcrumb layout: always keeps the deepest (current) folder
/// visible, packs ancestors right-to-left, and collapses the leading ones that do not fit.
///
/// Ported from VeloFiles `computeBreadcrumbLayout` (MIT).
pub fn compute_breadcrumb_layout(segments: &[PathSegment], container_width: f32) -> BreadcrumbLayout {
    const FONT_PX: f32 = 12.0;
    if segments.is_empty() {
        return BreadcrumbLayout {
            hidden: Vec::new(),
            visible: Vec::new(),
        };
    }
    let available = if container_width > 0.0 { container_width } else { 520.0 };
    let budget = (available - BREADCRUMB_EDIT_RESERVE_W).max(120.0);
    let ancestor_max_text = (budget * 0.34).floor().clamp(64.0, 148.0);
    let current_max_text = (budget * 0.52).floor().clamp(88.0, 220.0);
    let natural_widths: Vec<f32> = segments
        .iter()
        .map(|segment| estimate_text_width(&segment.label, FONT_PX))
        .collect();
    let last_idx = segments.len() - 1;
    let capped_text: Vec<f32> = natural_widths
        .iter()
        .enumerate()
        .map(|(idx, width)| {
            let cap = if idx == last_idx { current_max_text } else { ancestor_max_text };
            width.min(cap)
        })
        .collect();
    let segment_cost = |idx: usize| BREADCRUMB_CHEVRON_W + BREADCRUMB_BTN_PAD_W + capped_text[idx];

    let mut first_visible = last_idx;
    let mut used_width = segment_cost(last_idx);
    for idx in (0..last_idx).rev() {
        let cost = segment_cost(idx);
        let reserve_overflow = if idx > 0 { BREADCRUMB_OVERFLOW_BTN_W } else { 0.0 };
        if used_width + cost + reserve_overflow <= budget {
            used_width += cost;
            first_visible = idx;
        } else {
            break;
        }
    }
    let hidden = segments[..first_visible].to_vec();
    let non_current_used = (if hidden.is_empty() { 0.0 } else { BREADCRUMB_OVERFLOW_BTN_W })
        + (used_width - capped_text[last_idx]);
    let remaining_for_current = (budget - non_current_used).max(64.0);
    let visible = (first_visible..segments.len())
        .map(|idx| {
            let is_current = idx == last_idx;
            let max_text_width = if is_current {
                current_max_text.max(remaining_for_current).min(remaining_for_current)
            } else {
                ancestor_max_text.min(natural_widths[idx])
            };
            VisibleBreadcrumb {
                index: idx,
                max_text_width,
                is_current,
            }
        })
        .collect();
    BreadcrumbLayout { hidden, visible }
}

/// Estimated maximum label width for non-current segments as well (helper for rendering
/// when a label is shorter than the budget).
pub fn breadcrumb_label_width(layout: &BreadcrumbLayout, segments: &[PathSegment], index: usize) -> f32 {
    let natural = estimate_text_width(&segments[index].label, 12.0);
    layout
        .visible
        .iter()
        .find(|item| item.index == index)
        .map(|item| natural.min(item.max_text_width))
        .unwrap_or(natural)
}

// ---------------------------------------------------------------------------
// Path draft parsing + autocomplete (ported from pathAutocomplete.ts, MIT)
// ---------------------------------------------------------------------------

/// Appends a single backslash separator so typing or Tab-completing can continue into
/// children.
pub fn ensure_trailing_sep(path: &str) -> String {
    let clean = path.trim_end_matches(['\\', '/']);
    if clean.is_empty() {
        return "\\".to_string();
    }
    format!("{clean}\\")
}

/// Parsed address-bar draft: either a drive/root prefix (no separator typed yet) or a
/// parent directory plus the child prefix being typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedPathDraft {
    Drives { prefix: String },
    Dir { dir: String, prefix: String },
}

/// Splits the address-bar draft into parent directory + typed child prefix.
pub fn parse_path_draft(raw_draft: &str) -> ParsedPathDraft {
    let normalized = raw_draft.trim_start().replace('/', "\\");
    let Some(last_sep) = normalized.rfind('\\') else {
        return ParsedPathDraft::Drives {
            prefix: normalized.to_lowercase(),
        };
    };
    let raw_dir = &normalized[..last_sep];
    let prefix = normalized[last_sep + 1..].to_string();
    let dir = if raw_dir.len() == 2
        && raw_dir.as_bytes()[1] == b':'
        && raw_dir.as_bytes()[0].is_ascii_alphabetic()
    {
        format!("{raw_dir}\\")
    } else if raw_dir.is_empty() {
        "\\".to_string()
    } else {
        raw_dir.to_string()
    };
    ParsedPathDraft::Dir { dir, prefix }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionKind {
    Folder,
    Drive,
    Recent,
}

/// One address-bar autocomplete suggestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathSuggestion {
    pub label: String,
    pub path: PathBuf,
    pub kind: SuggestionKind,
    pub detail: Option<String>,
}

/// Filters `(name, path)` folders to those matching `prefix`: prefix matches ranked before
/// substring matches, each group in natural name order; at most `limit` results.
pub fn rank_folder_names(folders: &[(String, PathBuf)], prefix: &str, limit: usize) -> Vec<PathSuggestion> {
    let needle = prefix.trim().to_lowercase();
    let mut starts: Vec<&(String, PathBuf)> = Vec::new();
    let mut contains: Vec<&(String, PathBuf)> = Vec::new();
    for folder in folders {
        if needle.is_empty() {
            starts.push(folder);
            continue;
        }
        let lower = folder.0.to_lowercase();
        if lower.starts_with(&needle) {
            starts.push(folder);
        } else if lower.contains(&needle) {
            contains.push(folder);
        }
    }
    let by_name = |a: &&(String, PathBuf), b: &&(String, PathBuf)| -> Ordering {
        natural_cmp(&a.0, &b.0).then_with(|| a.1.cmp(&b.1))
    };
    starts.sort_by(by_name);
    contains.sort_by(by_name);
    starts
        .into_iter()
        .chain(contains)
        .take(limit)
        .map(|(name, path)| PathSuggestion {
            label: name.clone(),
            path: path.clone(),
            kind: SuggestionKind::Folder,
            detail: None,
        })
        .collect()
}

/// Filters mounted drives (`(label, mount)`) and recent folders when no separator has
/// been typed yet.
pub fn filter_drive_and_recent_suggestions(
    drives: &[(String, String)],
    recents: &[String],
    prefix: &str,
    limit: usize,
) -> Vec<PathSuggestion> {
    let needle = prefix.trim().to_lowercase();
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<PathSuggestion> = Vec::new();
    let push_unique = |item: PathSuggestion, out: &mut Vec<PathSuggestion>, seen: &mut Vec<String>| {
        let key = same_path_key(&item.path);
        if seen.contains(&key) {
            return;
        }
        seen.push(key);
        out.push(item);
    };
    for (label, mount) in drives {
        let mount_label = if label.trim().is_empty() { mount.clone() } else { label.clone() };
        if needle.is_empty()
            || mount.to_lowercase().contains(&needle)
            || mount_label.to_lowercase().contains(&needle)
        {
            push_unique(
                PathSuggestion {
                    label: mount_label,
                    path: PathBuf::from(mount),
                    kind: SuggestionKind::Drive,
                    detail: Some(mount.clone()),
                },
                &mut out,
                &mut seen,
            );
        }
        if out.len() >= limit {
            return out;
        }
    }
    for recent in recents {
        let title = Path::new(recent)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| recent.clone());
        if needle.is_empty()
            || recent.to_lowercase().contains(&needle)
            || title.to_lowercase().contains(&needle)
        {
            push_unique(
                PathSuggestion {
                    label: title,
                    path: PathBuf::from(recent),
                    kind: SuggestionKind::Recent,
                    detail: Some(recent.clone()),
                },
                &mut out,
                &mut seen,
            );
        }
        if out.len() >= limit {
            return out;
        }
    }
    out
}

/// Next address-bar draft when the user presses Tab: the highlighted suggestion, the only
/// suggestion, the longest common prefix of matching folders, or the first suggestion.
pub fn compute_tab_completion(
    raw_draft: &str,
    suggestions: &[PathSuggestion],
    selected_index: Option<usize>,
) -> Option<String> {
    let first = suggestions.first()?;
    if let Some(index) = selected_index
        && let Some(picked) = suggestions.get(index)
    {
        return Some(ensure_trailing_sep(&picked.path.to_string_lossy()));
    }
    if suggestions.len() == 1 {
        return Some(ensure_trailing_sep(&first.path.to_string_lossy()));
    }
    if let ParsedPathDraft::Dir { dir, prefix } = parse_path_draft(raw_draft) {
        let prefix_lower = prefix.to_lowercase();
        let matching: Vec<&PathSuggestion> = suggestions
            .iter()
            .filter(|s| s.kind == SuggestionKind::Folder && s.label.to_lowercase().starts_with(&prefix_lower))
            .collect();
        if matching.len() > 1 {
            let first_label = &matching[0].label;
            let mut common_chars = first_label.chars().count();
            let common: String = {
                let mut acc = String::new();
                for (i, ch) in first_label.chars().enumerate() {
                    let all_match = matching[1..].iter().all(|other| {
                        other
                            .label
                            .chars()
                            .nth(i)
                            .is_some_and(|c| c.to_lowercase().eq(ch.to_lowercase()))
                    });
                    if all_match {
                        acc.push(ch);
                    } else {
                        common_chars = i;
                        break;
                    }
                }
                if common_chars == first_label.chars().count() { acc } else { acc }
            };
            if common.chars().count() > prefix.chars().count() {
                return Some(format!("{}{}", ensure_trailing_sep(&dir), common));
            }
        }
    }
    Some(ensure_trailing_sep(&first.path.to_string_lossy()))
}

/// Expands `%VAR%` environment references in a path draft (Windows style).
fn expand_env_vars(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%')
            && end > 0
            && let Ok(value) = std::env::var(&after[..end])
        {
            out.push_str(&value);
            rest = &after[end + 1..];
            continue;
        }
        out.push('%');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Resolves a committed address-bar draft to a path: trims whitespace and quotes, expands
/// `%VAR%`, normalizes separators and resolves relative drafts against `current_dir`.
/// Returns `None` for an empty draft.
pub fn resolve_path_draft(raw: &str, current_dir: &Path) -> Option<PathBuf> {
    let mut text = raw.trim();
    if text.len() >= 2
        && ((text.starts_with('"') && text.ends_with('"')) || (text.starts_with('\'') && text.ends_with('\'')))
    {
        text = &text[1..text.len() - 1];
    }
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let expanded = expand_env_vars(text);
    let normalized = if cfg!(windows) { expanded.replace('/', "\\") } else { expanded };
    let path = PathBuf::from(&normalized);
    if path.is_absolute() || normalized.starts_with(r"\\") || normalized.starts_with('\\') {
        return Some(path);
    }
    Some(current_dir.join(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(segments: &[PathSegment]) -> Vec<&str> {
        segments.iter().map(|s| s.label.as_str()).collect()
    }

    #[test]
    fn drive_path_splits_into_root_and_folders() {
        let segments = path_segments(Path::new(r"C:\Users\mei\Pictures"));
        assert_eq!(labels(&segments), vec!["C:", "Users", "mei", "Pictures"]);
        assert_eq!(segments[0].path, PathBuf::from(r"C:\"));
        assert_eq!(segments[1].path, PathBuf::from(r"C:\Users"));
        assert_eq!(segments[3].path, PathBuf::from(r"C:\Users\mei\Pictures"));
        // Verbatim prefix and forward slashes are normalized.
        assert_eq!(
            path_segments(Path::new(r"\\?\C:\Users\mei\Pictures\")),
            segments
        );
        assert_eq!(
            path_segments(Path::new("c:/Users/mei/Pictures")),
            path_segments(Path::new(r"C:\Users\mei\Pictures"))
        );
    }

    #[test]
    fn drive_root_is_a_single_segment() {
        let segments = path_segments(Path::new(r"C:\"));
        assert_eq!(labels(&segments), vec!["C:"]);
        assert_eq!(segments[0].path, PathBuf::from(r"C:\"));
        let bare = path_segments(Path::new("D:"));
        assert_eq!(labels(&bare), vec!["D:"]);
    }

    #[test]
    fn unc_path_groups_server_and_share() {
        let segments = path_segments(Path::new(r"\\server\share\photos\2026"));
        assert_eq!(labels(&segments), vec![r"server\share", "photos", "2026"]);
        assert_eq!(segments[0].path, PathBuf::from(r"\\server\share\"));
        assert_eq!(segments[2].path, PathBuf::from(r"\\server\share\photos\2026"));
        let verbatim = path_segments(Path::new(r"\\?\UNC\server\share\photos"));
        assert_eq!(labels(&verbatim), vec![r"server\share", "photos"]);
    }

    #[test]
    fn empty_path_has_no_segments() {
        assert!(path_segments(Path::new("")).is_empty());
    }

    #[test]
    fn breadcrumb_layout_keeps_current_and_collapses_leading_ancestors() {
        let segments = path_segments(Path::new(
            r"C:\Users\mei\Documents\Projects\Very Long Folder Name\Another Long Folder\Final Destination Folder",
        ));
        assert_eq!(segments.len(), 8);
        // Wide container: everything visible.
        let wide = compute_breadcrumb_layout(&segments, 2000.0);
        assert!(wide.hidden.is_empty());
        assert_eq!(wide.visible.len(), segments.len());
        assert!(wide.visible.last().unwrap().is_current);
        assert_eq!(wide.visible.last().unwrap().index, 7);
        // Narrow container: leading ancestors collapse, current stays visible.
        let narrow = compute_breadcrumb_layout(&segments, 260.0);
        assert!(!narrow.hidden.is_empty());
        assert!(!narrow.visible.is_empty());
        let last = narrow.visible.last().unwrap();
        assert_eq!(last.index, segments.len() - 1);
        assert!(last.is_current);
        // Visible segments are contiguous and end at the current folder.
        let indices: Vec<usize> = narrow.visible.iter().map(|v| v.index).collect();
        assert_eq!(indices, (segments.len() - narrow.visible.len()..segments.len()).collect::<Vec<_>>());
        assert_eq!(narrow.hidden.len(), segments.len() - narrow.visible.len());
        // Current label budget never exceeds the cap and stays positive.
        assert!(last.max_text_width >= 64.0 && last.max_text_width <= 220.0);
        // Tiny container still keeps the current folder.
        let tiny = compute_breadcrumb_layout(&segments, 40.0);
        assert_eq!(tiny.visible.len(), 1);
        assert_eq!(tiny.hidden.len(), segments.len() - 1);
    }

    #[test]
    fn breadcrumb_layout_of_empty_segments_is_empty() {
        let layout = compute_breadcrumb_layout(&[], 300.0);
        assert!(layout.hidden.is_empty() && layout.visible.is_empty());
    }

    #[test]
    fn parse_path_draft_separates_parent_and_prefix() {
        assert_eq!(
            parse_path_draft(r"C:\Users\me"),
            ParsedPathDraft::Dir { dir: r"C:\Users".into(), prefix: "me".into() }
        );
        assert_eq!(
            parse_path_draft(r"C:\"),
            ParsedPathDraft::Dir { dir: r"C:\".into(), prefix: "".into() }
        );
        assert_eq!(
            parse_path_draft("D:"),
            ParsedPathDraft::Drives { prefix: "d:".into() }
        );
        assert_eq!(
            parse_path_draft(r"\\server\"),
            ParsedPathDraft::Dir { dir: r"\\server".into(), prefix: "".into() }
        );
        assert_eq!(
            parse_path_draft("  c:/Pictures/Pic"),
            ParsedPathDraft::Dir { dir: r"c:\Pictures".into(), prefix: "Pic".into() }
        );
    }

    #[test]
    fn ensure_trailing_sep_appends_one_backslash() {
        assert_eq!(ensure_trailing_sep(r"C:\Users"), r"C:\Users\");
        assert_eq!(ensure_trailing_sep(r"C:\Users\"), r"C:\Users\");
        assert_eq!(ensure_trailing_sep(""), "\\");
        assert_eq!(ensure_trailing_sep("C:"), r"C:\");
    }

    #[test]
    fn folder_suggestions_rank_prefix_before_substring_and_naturally() {
        let folders = vec![
            ("Pictures2".to_string(), PathBuf::from(r"C:\Pictures2")),
            ("My Pictures".to_string(), PathBuf::from(r"C:\My Pictures")),
            ("Pictures10".to_string(), PathBuf::from(r"C:\Pictures10")),
            ("Pictures".to_string(), PathBuf::from(r"C:\Pictures")),
            ("Docs".to_string(), PathBuf::from(r"C:\Docs")),
            ("pictures archive".to_string(), PathBuf::from(r"C:\pictures archive")),
        ];
        let ranked = rank_folder_names(&folders, "pic", 10);
        let labels: Vec<&str> = ranked.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["Pictures", "pictures archive", "Pictures2", "Pictures10", "My Pictures"]
        );
        assert!(ranked.iter().all(|s| s.kind == SuggestionKind::Folder));
        assert_eq!(rank_folder_names(&folders, "pic", 2).len(), 2);
        // Empty prefix lists every folder in natural order.
        let all = rank_folder_names(&folders, "", 10);
        assert_eq!(all.len(), folders.len());
        assert_eq!(all[0].label, "Docs");
    }

    #[test]
    fn drive_and_recent_suggestions_filter_and_dedupe() {
        let drives = vec![
            ("Local Disk (C:)".to_string(), r"C:\".to_string()),
            ("Data (D:)".to_string(), r"D:\".to_string()),
        ];
        let recents = vec![r"C:\".to_string(), r"C:\Users\mei\Pictures".to_string()];
        let all = filter_drive_and_recent_suggestions(&drives, &recents, "", 10);
        assert_eq!(all.len(), 3); // C: deduped
        assert_eq!(all[0].kind, SuggestionKind::Drive);
        assert_eq!(all[2].kind, SuggestionKind::Recent);
        assert_eq!(all[2].label, "Pictures");
        let filtered = filter_drive_and_recent_suggestions(&drives, &recents, "d:", 10);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].label, "Data (D:)");
        let recent_only = filter_drive_and_recent_suggestions(&drives, &recents, "pic", 10);
        assert_eq!(recent_only.len(), 1);
        assert_eq!(recent_only[0].path, PathBuf::from(r"C:\Users\mei\Pictures"));
        assert_eq!(filter_drive_and_recent_suggestions(&drives, &recents, "", 1).len(), 1);
    }

    #[test]
    fn tab_completion_picks_selection_then_common_prefix_then_first() {
        let suggestions = vec![
            PathSuggestion { label: "Pictures".into(), path: PathBuf::from(r"C:\Users\mei\Pictures"), kind: SuggestionKind::Folder, detail: None },
            PathSuggestion { label: "Pictures Archive".into(), path: PathBuf::from(r"C:\Users\mei\Pictures Archive"), kind: SuggestionKind::Folder, detail: None },
            PathSuggestion { label: "Videos".into(), path: PathBuf::from(r"C:\Users\mei\Videos"), kind: SuggestionKind::Folder, detail: None },
        ];
        assert_eq!(
            compute_tab_completion(r"C:\Users\mei\Pi", &suggestions, None),
            Some(r"C:\Users\mei\Pictures".to_string()) // common prefix "Pic" longer than "Pi"
        );
        assert_eq!(
            compute_tab_completion(r"C:\Users\mei\P", &suggestions, None),
            Some(r"C:\Users\mei\Pictures".to_string()) // common prefix "P" is not longer -> first
        );
        assert_eq!(
            compute_tab_completion(r"C:\Users\mei\", &suggestions, Some(2)),
            Some(r"C:\Users\mei\Videos\".to_string())
        );
        assert_eq!(compute_tab_completion("x", &[], None), None);
        let single = [suggestions[0].clone()];
        assert_eq!(
            compute_tab_completion(r"C:\Users\mei\P", &single, None),
            Some(r"C:\Users\mei\Pictures\".to_string())
        );
    }

    #[test]
    fn resolve_draft_handles_quotes_relative_and_env() {
        let cwd = Path::new(r"C:\Work\Gallery");
        assert_eq!(
            resolve_path_draft(r#"  "C:/Users/mei/Pictures"  "#, cwd),
            Some(PathBuf::from(r"C:\Users\mei\Pictures"))
        );
        assert_eq!(resolve_path_draft("photos", cwd), Some(cwd.join("photos")));
        assert_eq!(resolve_path_draft(r"D:\", cwd), Some(PathBuf::from(r"D:\")));
        assert_eq!(resolve_path_draft("   ", cwd), None);
        assert_eq!(resolve_path_draft("''", cwd), None);
        // SAFETY: test-local environment variable, only read by this test.
        unsafe { std::env::set_var("SIV_BROWSER_TEST_VAR", r"C:\SivVar") };
        assert_eq!(
            resolve_path_draft(r"%SIV_BROWSER_TEST_VAR%\pics", cwd),
            Some(PathBuf::from(r"C:\SivVar\pics"))
        );
        // Unknown variables stay literal.
        assert_eq!(
            resolve_path_draft(r"%SIV_NO_SUCH_VAR_4242%\x", cwd),
            Some(cwd.join(r"%SIV_NO_SUCH_VAR_4242%\x"))
        );
    }

    #[test]
    fn friendly_path_and_same_path_key_normalize() {
        assert_eq!(friendly_path_str(r"\\?\C:\Users\Me\"), r"C:\Users\Me");
        assert_eq!(friendly_path_str(r"\\?\UNC\srv\share\dir\"), r"\\srv\share\dir");
        assert_eq!(friendly_path_str(r"C:\"), r"C:\");
        assert!(crate::path::same_path(Path::new(r"C:/Users/Me/"), Path::new(r"c:\users\me")));
        assert!(!crate::path::same_path(Path::new(r"C:\a"), Path::new(r"C:\b")));
    }
}
