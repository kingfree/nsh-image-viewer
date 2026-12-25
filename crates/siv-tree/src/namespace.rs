// SPDX-License-Identifier: GPL-3.0-only
//! Shell-style namespace paths for the directory tree (`\\?\siv-tree/...`).
//!
//! Adapted from upstream `src/app/directory_tree/namespace.rs` (GPL-3.0-only,
//! Simple Image Viewer Contributors): egui-free module made public, plus directory name /
//! UNC / volume-root helpers moved here from upstream `ui.rs` so the model does not depend
//! on the UI module.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub const THIS_PC_NAMESPACE_PATH: &str = r"\\?\siv-tree/ThisPC";
pub const NETWORK_NAMESPACE_PATH: &str = r"\\?\siv-tree/Network";

const VERBATIM_NAMESPACE_PREFIX: &str = r"\\?\";
const CANONICAL_TREE_PREFIX: &str = r"\\?\siv-tree/";
const MOUNT_PREFIX_FORWARD: &str = r"\\?\siv-tree/Mount/";
const NETWORK_SHARE_PREFIX_FORWARD: &str = r"\\?\siv-tree/Network/Share/";

/// Namespace key for the "This PC" / "Places" sentinel root.
pub fn this_pc_namespace_path() -> PathBuf {
    PathBuf::from(THIS_PC_NAMESPACE_PATH)
}

/// Namespace key for the "Network" sentinel root.
pub fn network_namespace_path() -> PathBuf {
    PathBuf::from(NETWORK_NAMESPACE_PATH)
}

pub fn is_this_pc_namespace_path(path: &Path) -> bool {
    path.as_os_str() == OsStr::new(THIS_PC_NAMESPACE_PATH)
}

pub fn is_network_namespace_path(path: &Path) -> bool {
    path.as_os_str() == OsStr::new(NETWORK_NAMESPACE_PATH)
}

/// Canonicalize shell namespace keys so `/` separates components on every OS.
///
/// Windows treats `\\` as a separator; on Unix it is a literal byte inside one
/// component, which breaks ancestor walks and mount/known-folder root detection.
pub fn normalize_tree_namespace_path(path: PathBuf) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path;
    };
    if !text.starts_with(VERBATIM_NAMESPACE_PREFIX) {
        return path;
    }
    let mut rest = text[VERBATIM_NAMESPACE_PREFIX.len()..].replace('\\', "/");
    while rest.contains("//") {
        rest = rest.replace("//", "/");
    }
    PathBuf::from(format!("{VERBATIM_NAMESPACE_PREFIX}{rest}"))
}

fn namespace_join(parent: &Path, segment: &OsStr) -> PathBuf {
    let parent = normalize_tree_namespace_path(parent.to_path_buf());
    let mut text = parent.to_string_lossy().into_owned();
    if !text.ends_with('/') {
        text.push('/');
    }
    text.push_str(&segment.to_string_lossy());
    normalize_tree_namespace_path(PathBuf::from(text))
}

pub fn is_tree_namespace_path(path: &Path) -> bool {
    normalize_tree_namespace_path(path.to_path_buf())
        .to_str()
        .is_some_and(|text| text.starts_with(VERBATIM_NAMESPACE_PREFIX))
}

pub fn is_mount_namespace_path(path: &Path) -> bool {
    normalize_tree_namespace_path(path.to_path_buf())
        .to_str()
        .is_some_and(|text| text.starts_with(MOUNT_PREFIX_FORWARD))
}

pub fn is_network_share_namespace_path(path: &Path) -> bool {
    normalize_tree_namespace_path(path.to_path_buf())
        .to_str()
        .is_some_and(|text| text.starts_with(NETWORK_SHARE_PREFIX_FORWARD))
}

pub fn is_places_sentinel_namespace_path(path: &Path) -> bool {
    let path = normalize_tree_namespace_path(path.to_path_buf());
    path.as_os_str() == OsStr::new(THIS_PC_NAMESPACE_PATH)
        || path.as_os_str() == OsStr::new(NETWORK_NAMESPACE_PATH)
}

fn namespace_path_segments(path: &Path) -> Option<Vec<String>> {
    let path = normalize_tree_namespace_path(path.to_path_buf());
    let text = path.to_str()?;
    let rest = text.strip_prefix(CANONICAL_TREE_PREFIX)?;
    Some(
        rest.split('/')
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// Whether `path` is a canonical Places root key: `Mount/<id>` (drive/mount root) or
/// `Network/Share/<id>` (UNC share root), not a descendant of one.
pub(crate) fn is_mount_root_namespace_path(path: &Path) -> bool {
    namespace_path_segments(path).is_some_and(|segments| {
        segments.len() == 2 && segments[0] == "Mount"
    })
}

pub(crate) fn is_network_share_root_namespace_path(path: &Path) -> bool {
    namespace_path_segments(path).is_some_and(|segments| {
        segments.len() == 3 && segments[0] == "Network" && segments[1] == "Share"
    })
}

/// Percent-encode a mount filesystem path into a single namespace segment.
///
/// Uses the OS byte representation of the path (not lossy UTF-8) so non-ASCII paths stay unique.
fn encode_mount_id(mount_fs_path: &Path) -> String {
    let mut result = String::with_capacity(mount_fs_path.as_os_str().len().saturating_mul(3));
    for &byte in mount_fs_path.as_os_str().as_encoded_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                result.push(byte as char);
            }
            b' ' => result.push_str("%20"),
            b'%' => result.push_str("%25"),
            b'\\' => result.push_str("%5C"),
            b'/' => result.push_str("%2F"),
            b':' => result.push_str("%3A"),
            _ => {
                let _ = write!(result, "%{byte:02X}");
            }
        }
    }
    result
}

/// Namespace key for a Places drive / mount entry.
pub fn drive_mount_namespace_path(mount_fs_path: &Path) -> PathBuf {
    normalize_tree_namespace_path(PathBuf::from(format!(
        "{CANONICAL_TREE_PREFIX}Mount/{}",
        encode_mount_id(mount_fs_path)
    )))
}

/// Namespace key for a UNC share root under Network.
pub fn network_share_namespace_path(share_fs_path: &Path) -> PathBuf {
    normalize_tree_namespace_path(PathBuf::from(format!(
        "{CANONICAL_TREE_PREFIX}Network/Share/{}",
        encode_mount_id(share_fs_path)
    )))
}

fn fs_path_for_namespace_tree(
    tree: &Path,
    roots: impl IntoIterator<Item = (PathBuf, PathBuf)>,
) -> Option<PathBuf> {
    let tree_segments = namespace_path_segments(tree)?;
    let mut best: Option<(usize, PathBuf)> = None;
    for (namespace_root, fs_root) in roots {
        let namespace_root = normalize_tree_namespace_path(namespace_root);
        let Some(root_segments) = namespace_path_segments(&namespace_root) else {
            continue;
        };
        if tree_segments.len() < root_segments.len() {
            continue;
        }
        if tree_segments[..root_segments.len()] != root_segments[..] {
            continue;
        }
        let mut browse = fs_root.clone();
        for segment in &tree_segments[root_segments.len()..] {
            browse.push(segment);
        }
        let depth = fs_root.components().count();
        if best.as_ref().is_none_or(|(d, _)| depth > *d) {
            best = Some((depth, browse));
        }
    }
    best.map(|(_, browse)| browse)
}

pub fn fs_path_for_network_share_namespace(
    tree: &Path,
    share_roots: impl IntoIterator<Item = PathBuf>,
) -> Option<PathBuf> {
    fs_path_for_namespace_tree(
        tree,
        share_roots
            .into_iter()
            .map(|share| (network_share_namespace_path(&share), share)),
    )
}

/// Extend a namespace parent using browse-path segments from `parent_browse` to `child_browse`.
pub fn namespace_child_path(
    parent_namespace: &Path,
    parent_fs_path: &Path,
    child_fs_path: &Path,
) -> PathBuf {
    let parent_namespace = normalize_tree_namespace_path(parent_namespace.to_path_buf());
    if let Ok(relative) = child_fs_path.strip_prefix(parent_fs_path) {
        let mut namespace = parent_namespace;
        for component in relative.components() {
            namespace = namespace_join(&namespace, component.as_os_str());
        }
        return namespace;
    }
    // Fallback: `read_dir` children are normally direct subdirectories of `parent_fs_path`.
    // Junctions or unusual layouts may share a file_name; callers should prefer the prefix path.
    if child_fs_path.as_os_str().is_empty() {
        return parent_namespace;
    }
    if let Some(name) = child_fs_path.file_name()
        && !name.is_empty()
    {
        return namespace_join(&parent_namespace, name);
    }
    let mut namespace = parent_namespace;
    for component in child_fs_path.components() {
        namespace = namespace_join(&namespace, component.as_os_str());
    }
    namespace
}

/// Build namespace ancestor chain from mount/known-folder/share root to `target_fs_path`.
pub fn namespace_ancestor_chain(
    root_namespace: &Path,
    root_fs_path: &Path,
    target_fs_path: &Path,
    max_depth: usize,
) -> Vec<PathBuf> {
    let root_namespace = normalize_tree_namespace_path(root_namespace.to_path_buf());
    if target_fs_path == root_fs_path {
        return vec![root_namespace];
    }
    let Ok(relative) = target_fs_path.strip_prefix(root_fs_path) else {
        return vec![root_namespace];
    };

    let mut chain = vec![root_namespace.clone()];
    let mut namespace = root_namespace;
    for component in relative.components() {
        if chain.len() >= max_depth {
            break;
        }
        namespace = namespace_join(&namespace, component.as_os_str());
        chain.push(namespace.clone());
    }
    chain
}

pub fn fs_path_for_mount_namespace(
    tree: &Path,
    mount_roots: impl IntoIterator<Item = PathBuf>,
) -> Option<PathBuf> {
    // Safe when `mount_roots` is empty: the inner walk finds no prefix match and returns None.
    fs_path_for_namespace_tree(
        tree,
        mount_roots
            .into_iter()
            .map(|mount| (drive_mount_namespace_path(&mount), mount)),
    )
}

pub fn fs_path_for_known_folder_namespace(
    tree: &Path,
    known_roots: impl IntoIterator<Item = (PathBuf, PathBuf)>,
) -> Option<PathBuf> {
    fs_path_for_namespace_tree(tree, known_roots)
}

fn is_partial_namespace_prefix(segments: &[String]) -> bool {
    match segments.first().map(String::as_str) {
        Some("Mount") | Some("KnownFolder") => segments.len() == 1,
        Some("Network") => segments.len() <= 2,
        _ => false,
    }
}

/// Namespace ancestor chain from a mount/known-folder/share root down to `tree`.
///
/// `\\?\\siv-tree/ThisPC` (a sentinel root) yields `[ThisPC]`.
pub fn namespace_path_ancestor_chain(tree: &Path) -> Vec<PathBuf> {
    let Some(segments) = namespace_path_segments(tree) else {
        return Vec::new();
    };
    if segments.is_empty() {
        return Vec::new();
    }
    if segments.len() == 1 && (segments[0] == "ThisPC" || segments[0] == "Network") {
        return vec![normalize_tree_namespace_path(tree.to_path_buf())];
    }
    let mut chain = Vec::with_capacity(segments.len());
    for len in 1..=segments.len() {
        if is_partial_namespace_prefix(&segments[..len]) {
            continue;
        }
        chain.push(namespace_path_from_segment_strings(&segments[..len]));
    }
    chain
}

fn namespace_path_from_segment_strings(segments: &[String]) -> PathBuf {
    PathBuf::from(format!("{CANONICAL_TREE_PREFIX}{}", segments.join("/")))
}

// --- Browse-path display helpers (adapted from upstream ui.rs) -----------------------------

/// Display label for a plain filesystem path (last component, else the full path).
pub fn directory_display_name(path: &Path) -> String {
    if is_places_sentinel_namespace_path(path) {
        return String::new();
    }
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// UNC share root `\\\\server\\share` for a UNC path, if it has one.
pub fn unc_share_root(path: &Path) -> Option<PathBuf> {
    if !siv_core::path_location::is_unc_path(path) {
        return None;
    }
    let text = path.to_string_lossy();
    let trimmed = text.trim_start_matches(r"\\").trim_start_matches("//");
    let mut parts = trimmed.split(['\\', '/']).filter(|part| !part.is_empty());
    let server = parts.next()?;
    let share = parts.next()?;
    Some(PathBuf::from(format!(r"\\{server}\{share}")))
}

/// Display label for a UNC share root (`server\\share`).
pub fn unc_share_display_name(share_root: &Path) -> String {
    let text = share_root.to_string_lossy();
    text.trim_start_matches(r"\\")
        .trim_start_matches("//")
        .to_string()
}

/// Heuristic volume / mount root that contains `path` (used before Places are loaded).
pub fn volume_root_for_path(path: &Path) -> Option<PathBuf> {
    if let Some(share_root) = unc_share_root(path) {
        return Some(share_root);
    }

    #[cfg(target_os = "windows")]
    {
        let text = path.to_string_lossy();
        let bytes = text.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
            return Some(PathBuf::from(format!("{}:\\", bytes[0] as char)));
        }
        None
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(rest) = path.strip_prefix("/Volumes")
            && let Some(name) = rest.components().next()
        {
            return Some(PathBuf::from("/Volumes").join(name.as_os_str()));
        }
        if path.has_root() {
            return Some(PathBuf::from("/"));
        }
        return None;
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(rest) = path.strip_prefix("/run/media")
            && let Some(first) = rest.components().next()
        {
            return Some(PathBuf::from("/run/media").join(first.as_os_str()));
        }
        for prefix in ["/media", "/mnt"] {
            if let Ok(rest) = path.strip_prefix(prefix)
                && let Some(name) = rest.components().next()
            {
                return Some(PathBuf::from(prefix).join(name.as_os_str()));
            }
        }
        if path.has_root() {
            return Some(PathBuf::from("/"));
        }
        return None;
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    path.parent().map(|parent| parent.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_and_root_mount_have_distinct_namespace_keys() {
        let root = drive_mount_namespace_path(Path::new("/"));
        let happy = drive_mount_namespace_path(Path::new("/run/media/happy"));
        assert_ne!(root, happy);
        assert!(is_mount_namespace_path(&root));
        assert!(is_mount_namespace_path(&happy));
        assert!(is_mount_root_namespace_path(&root));
        assert!(!is_mount_root_namespace_path(&namespace_child_path(
            &happy,
            Path::new("/run/media/happy"),
            Path::new("/run/media/happy/CDROM")
        )));
    }

    #[test]
    fn encode_mount_id_escapes_percent_space_and_backslash() {
        let encoded = encode_mount_id(Path::new("/mnt/a%2Fb"));
        assert!(encoded.contains("%25"));
        assert_ne!(
            encode_mount_id(Path::new("/mnt/a%2Fb")),
            encode_mount_id(Path::new("/mnt/a/b"))
        );
        assert!(encode_mount_id(Path::new("/mnt/my photos")).contains("%20"));
    }

    #[test]
    fn namespace_child_path_fallback_skips_empty_segment() {
        let parent = drive_mount_namespace_path(Path::new("/run/media/happy"));
        assert_eq!(
            namespace_child_path(&parent, Path::new("/run/media/happy"), Path::new("")),
            parent,
        );
    }

    #[test]
    fn namespace_path_ancestor_chain_walks_namespace_parents() {
        let mount = drive_mount_namespace_path(Path::new("/run/media/happy"));
        let cdrom = namespace_child_path(
            &mount,
            Path::new("/run/media/happy"),
            &PathBuf::from("/run/media/happy/CDROM"),
        );
        let custom = namespace_child_path(
            &cdrom,
            &PathBuf::from("/run/media/happy/CDROM"),
            &PathBuf::from("/run/media/happy/CDROM/custom"),
        );
        let chain = namespace_path_ancestor_chain(&custom);
        assert_eq!(chain, vec![mount, cdrom, custom]);
    }

    #[test]
    fn normalize_tree_namespace_path_splits_legacy_backslashes() {
        let legacy = PathBuf::from(r"\\?\siv-tree\Mount\%2Frun%2Fmedia%2Fhappy\CDROM\custom");
        let custom = namespace_child_path(
            &namespace_child_path(
                &drive_mount_namespace_path(Path::new("/run/media/happy")),
                Path::new("/run/media/happy"),
                &PathBuf::from("/run/media/happy/CDROM"),
            ),
            &PathBuf::from("/run/media/happy/CDROM"),
            &PathBuf::from("/run/media/happy/CDROM/custom"),
        );
        let normalized = normalize_tree_namespace_path(legacy);
        assert_eq!(normalized, custom);
        let chain = namespace_path_ancestor_chain(&normalized);
        assert_eq!(chain.len(), 3, "{chain:?}");
    }

    #[test]
    fn sentinel_ancestor_chain_is_itself() {
        let chain = namespace_path_ancestor_chain(Path::new(THIS_PC_NAMESPACE_PATH));
        assert_eq!(chain, vec![this_pc_namespace_path()]);
        assert!(is_places_sentinel_namespace_path(&this_pc_namespace_path()));
        assert!(is_places_sentinel_namespace_path(&network_namespace_path()));
    }

    #[test]
    fn fs_path_for_mount_namespace_resolves_when_root_matches() {
        let mount_root = PathBuf::from(r"C:\");
        let mount = drive_mount_namespace_path(&mount_root);
        let child = namespace_child_path(&mount, &mount_root, &PathBuf::from(r"C:\Photos"));
        assert_eq!(
            fs_path_for_mount_namespace(&child, [mount_root]).as_deref(),
            Some(Path::new(r"C:\Photos"))
        );
        assert!(
            fs_path_for_mount_namespace(&mount, std::iter::empty::<PathBuf>()).is_none()
        );
    }

    #[test]
    fn unc_share_root_extracts_server_and_share() {
        assert_eq!(
            unc_share_root(Path::new(r"\\server\share\folder\img.png")),
            Some(PathBuf::from(r"\\server\share"))
        );
        assert_eq!(unc_share_display_name(Path::new(r"\\server\share")), r"server\share");
        assert_eq!(unc_share_root(Path::new(r"C:\folder")), None);
    }

    #[cfg(windows)]
    #[test]
    fn volume_root_for_path_finds_drive_root() {
        assert_eq!(
            volume_root_for_path(Path::new(r"c:\Users\alice\Pictures")),
            Some(PathBuf::from(r"c:\"))
        );
        assert_eq!(
            volume_root_for_path(Path::new(r"\\srv\share\dir")),
            Some(PathBuf::from(r"\\srv\share"))
        );
    }
}
