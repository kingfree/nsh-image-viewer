// SPDX-License-Identifier: GPL-3.0-only
//! Drag-and-drop of files and folders onto the window (Explorer / other apps):
//! `file:` URI decoding, drop resolution, the `AppState` drop handlers and the
//! drop feedback overlay.
//!
//! Windows note: OLE drag-and-drop is refused by the OS when the drag source and
//! the drop target run at different integrity levels (an elevated viewer cannot
//! accept drags from a normal Explorer, and vice versa). The app cannot change
//! that; the drop simply never arrives.

use std::path::{Path, PathBuf};

use nsh_core::element::blocking;
use nsh_core::prelude::*;
use siv_ui::theme::tokens;

use crate::i18n::tr;
use crate::state::AppState;

/// What a drop asks the viewer to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropAction {
    /// A dropped directory wins: open it as the gallery (with the user's
    /// recursive-scan setting).
    OpenFolder(PathBuf, bool),
    /// A single dropped image: show it at once and scan its folder in the
    /// background (the existing `open_file` behaviour).
    OpenFile(PathBuf),
    /// Several dropped images: open the gallery folder and make the first
    /// dropped image current. The pair is `(file, folder)`: `folder` is the
    /// shared folder of the dropped images, or the first image's folder when
    /// they come from different folders.
    OpenFileWithFolder(PathBuf, PathBuf),
    /// Nothing usable was dropped (no folder, no supported image file).
    None,
}

/// Decodes one dropped URI into a local path.
///
/// Accepts `file:` URIs (scheme in any case): percent-encoded UTF-8 is
/// decoded (`%20`, CJK names, ...), `file:///C:/dir/a.jpg` and
/// `file://localhost/C:/dir/a.jpg` become drive paths, `file://server/share/x`
/// becomes the UNC path `\\server\share\x` (also `file:////server/share/x`).
/// Plain absolute Windows paths (`C:\dir\a.jpg`, `C:/dir/a.jpg`,
/// `\\server\share\a.jpg`) are accepted as-is for platforms that deliver
/// paths instead of URIs. Anything else (web links, other schemes, relative
/// paths, undecodable bytes) is `None`.
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let uri = uri.trim();
    if uri.is_empty() {
        return None;
    }
    let Some(rest) = uri
        .get(..5)
        .filter(|scheme| scheme.eq_ignore_ascii_case("file:"))
        .map(|_| &uri[5..])
    else {
        // Not a `file:` URI: keep a plain absolute path for platforms that
        // hand over paths directly.
        return is_plain_absolute_path(uri).then(|| PathBuf::from(uri));
    };
    // A query or fragment is not part of the path; `#` and `?` in real names
    // arrive percent-encoded.
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    // Authority after `//`: empty for `file:///C:/...`, `localhost`, a UNC
    // host, or (malformed but seen in the wild) a bare drive `file://C:/...`.
    let (authority, raw_path) = match rest.strip_prefix("//") {
        Some(after) => match after.find('/') {
            Some(slash) => (&after[..slash], &after[slash..]),
            None => (after, ""),
        },
        None => ("", rest),
    };
    let path = percent_decode(raw_path)?;
    if path.is_empty() {
        return None;
    }
    if authority.is_empty() || authority.eq_ignore_ascii_case("localhost") {
        return local_path(&path);
    }
    let host = percent_decode(authority)?;
    if is_drive_letter(&host) {
        // `file://C:/dir/a.jpg`
        return local_path(&format!("{host}{path}"));
    }
    // `file://server/share/a.jpg` -> `\\server\share\a.jpg`
    let tail = path.trim_start_matches('/');
    if host.is_empty() || tail.is_empty() {
        return None;
    }
    Some(platform_path(&format!("//{host}/{tail}")))
}

/// Decodes a `file:` URI's path part: `/C:/dir/a.jpg` -> `C:\dir\a.jpg`.
fn local_path(decoded: &str) -> Option<PathBuf> {
    // `file:////server/share/x`: an empty authority with a network path.
    if let Some(rest) = decoded.strip_prefix("//") {
        let rest = rest.trim_start_matches('/');
        return (!rest.is_empty()).then(|| platform_path(&format!("//{rest}")));
    }
    if is_drive_rooted(decoded) {
        // `/C:/dir/a.jpg` -> `C:/dir/a.jpg`
        return Some(platform_path(&decoded[1..]));
    }
    if decoded.starts_with('/') {
        // On Unix-like systems a local file URI is a plain absolute path (but
        // `/` alone is not a file); on Windows a local `file:` path always
        // starts with a drive or `//`.
        return (!cfg!(windows) && decoded.len() > 1).then(|| PathBuf::from(decoded));
    }
    // `file:C:/dir/a.jpg` (no authority, no root slash).
    is_plain_absolute_path(decoded).then(|| platform_path(decoded))
}

/// Turns forward-slash URI separators into the platform's (backslashes on
/// Windows).
fn platform_path(slashed: &str) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(slashed.replace('/', "\\"))
    } else {
        PathBuf::from(slashed)
    }
}

/// `C:`, `c:` — an ASCII drive letter and a colon.
fn is_drive_letter(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// `/C:/` or `/C:\` at the start of a URI path (a bare `/C:` has no root).
fn is_drive_rooted(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 4
        && b[0] == b'/'
        && b[1].is_ascii_alphabetic()
        && b[2] == b':'
        && (b[3] == b'/' || b[3] == b'\\')
}

/// Whether `s` is already an absolute local path (not a URI).
fn is_plain_absolute_path(s: &str) -> bool {
    let b = s.as_bytes();
    if cfg!(windows) {
        (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
            || s.starts_with("\\\\")
            || s.starts_with("//")
    } else {
        s.starts_with('/')
    }
}

/// Percent-decodes `input` as UTF-8. `+` stays a plus (it is only a space in
/// form encoding); a `%` not followed by two hex digits stays literal; bytes
/// that do not form UTF-8 make the whole URI undecodable (`None`).
fn percent_decode(input: &str) -> Option<String> {
    if !input.contains('%') {
        return Some(input.to_string());
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// Resolves what a drop of `paths` (in the order the platform reported them)
/// should open, using the user's `recursive` scan setting for folders.
///
/// * A dropped directory wins over files (the first directory in the list):
///   it becomes the gallery.
/// * Unsupported files and missing paths are ignored.
/// * One supported image is opened as a file (its folder is scanned in the
///   background, the image stays current).
/// * Several supported images open the first dropped one with its folder as
///   the gallery (`OpenFileWithFolder`); images from other folders do not
///   replace the first image.
/// * Nothing usable leaves `DropAction::None`.
pub fn resolve_drop(paths: &[PathBuf], recursive: bool) -> DropAction {
    // A dropped directory wins, wherever it sits in the list.
    if let Some(dir) = paths.iter().find(|path| path.is_dir()) {
        return DropAction::OpenFolder(dir.clone(), recursive);
    }
    let mut images = paths.iter().filter(|path| is_supported_image(path));
    let Some(first) = images.next() else {
        return DropAction::None;
    };
    let first = first.clone();
    if images.next().is_none() {
        return DropAction::OpenFile(first);
    }
    // Several images: the first one's folder is the gallery and that image is
    // current (when all of them share a folder, that is the shared folder).
    match first
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
    {
        Some(folder) => DropAction::OpenFileWithFolder(first, folder),
        None => DropAction::OpenFile(first),
    }
}

/// Whether `path` is a file the scanner would list: supported image extension,
/// a regular file of at least `MIN_IMAGE_FILE_BYTES` and not an offline cloud
/// placeholder (same rules as `siv_core::scanner`).
fn is_supported_image(path: &Path) -> bool {
    let Some(ext) = path.extension() else {
        return false;
    };
    if !siv_core::scanner::is_supported_extension(ext) {
        return false;
    }
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() >= siv_core::constants::MIN_IMAGE_FILE_BYTES => {
            !siv_core::scanner::is_offline(path)
        }
        _ => false,
    }
}

impl AppState {
    /// A drag of local files or folders entered the window: show the drop
    /// overlay when at least one offered URI is a local path. Web links can
    /// never be opened here, so they keep the overlay hidden.
    pub fn on_file_drag_enter(&self, event: &FileDragEvent) {
        let accepts = event.uris.iter().any(|uri| file_uri_to_path(uri).is_some());
        if accepts != self.file_drag_active.get_untracked() {
            self.file_drag_active.set(accepts);
        }
    }

    /// The drag left the window or was cancelled: hide the drop overlay.
    pub fn on_file_drag_leave(&self) {
        if self.file_drag_active.get_untracked() {
            self.file_drag_active.set(false);
        }
    }

    /// Files or folders were dropped on the window: hide the overlay, decode
    /// the `file:` URIs and resolve the drop on a blocking worker (a dropped
    /// network folder can take a while to answer `is_dir`), then open it on
    /// the engine thread.
    pub fn on_file_drop(&self, event: &FileDropEvent) {
        self.file_drag_active.set(false);
        let paths: Vec<PathBuf> = event
            .uris
            .iter()
            .filter_map(|uri| file_uri_to_path(uri))
            .collect();
        // A newer drop supersedes an older one still resolving on a worker.
        let generation = self.drop_gen.get().wrapping_add(1);
        self.drop_gen.set(generation);
        if paths.is_empty() {
            log::info!(
                target: "app.drop",
                "drop ignored: no local file paths in {} uri(s), {} link(s)",
                event.uris.len(),
                event.links.len()
            );
            self.note_unsupported_drop();
            return;
        }
        let recursive = self.recursive.get_untracked();
        let state = self.clone();
        self.spawn_task(async move {
            let action = blocking(move || resolve_drop(&paths, recursive))
                .await
                .unwrap_or(DropAction::None);
            if state.drop_gen.get() != generation {
                return;
            }
            state.apply_drop_action(action);
        });
    }

    /// Opens what a resolved drop asked for, or reports in the status bar that
    /// nothing usable was dropped.
    pub fn apply_drop_action(&self, action: DropAction) {
        log::info!(target: "app.drop", "drop resolved to {action:?}");
        match action {
            // The dropped folder becomes the gallery; `open_folder` reads the
            // live recursive setting.
            DropAction::OpenFolder(folder, _recursive) => self.open_folder(folder, "drop"),
            // One image: shown at once, its folder scanned in the background.
            DropAction::OpenFile(file) => self.open_file(file, "drop"),
            // Several images: the folder is the gallery and the first dropped
            // image becomes current. `open_file` shows it at once and scans
            // its parent folder in the background keeping it current; when the
            // folder differs, open it first.
            DropAction::OpenFileWithFolder(file, folder) => {
                if file.parent() != Some(folder.as_path()) {
                    self.open_folder(folder, "drop");
                }
                self.open_file(file, "drop");
            }
            DropAction::None => self.note_unsupported_drop(),
        }
    }

    fn note_unsupported_drop(&self) {
        self.note(tr(&self.locale, "drop.unsupported"));
    }
}

/// The drop feedback overlay: a translucent scrim over the whole window with a
/// centered card saying that releasing opens the files, plus the supported
/// kinds. It takes no pointer input, so it never interferes with the drag.
pub fn drop_overlay(state: AppState) -> impl IntoElement + 'static {
    let s_hint = state.clone();
    let s_sub = state;
    view()
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .right(px(0.0))
        .bottom(px(0.0))
        .flex_col()
        .items_center()
        .justify_center()
        .p_6()
        .bg(move || tokens().overlay)
        .pointer_events(PointerEvents::None)
        .child(
            view()
                .flex_col()
                .items_center()
                .gap_2()
                .w(px(420.0))
                .max_w(relative(0.86))
                .px_6()
                .py_7()
                .rounded(px(tokens().radius_xl))
                .border_2()
                .border_color(move || tokens().primary)
                .bg(move || tokens().hud_bg)
                .shadow_lg()
                .child(
                    text(move || tr(&s_hint.locale, "drop.hint"))
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || tokens().hud_foreground),
                )
                .child(
                    text(move || tr(&s_sub.locale, "drop.hint_sub"))
                        .text_sm()
                        .text_color(move || tokens().hud_muted),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Platform-shaped path: backslashes on Windows, forward slashes elsewhere.
    fn p(win: &str, unix: &str) -> PathBuf {
        PathBuf::from(if cfg!(windows) { win } else { unix })
    }

    #[test]
    fn decodes_file_uris_with_drive_letters() {
        assert_eq!(
            file_uri_to_path("file:///C:/dir/a.jpg"),
            Some(p(r"C:\dir\a.jpg", "C:/dir/a.jpg"))
        );
        assert_eq!(
            file_uri_to_path("file:///d:/Photos/1.png"),
            Some(p(r"d:\Photos\1.png", "d:/Photos/1.png"))
        );
        // Scheme case is not significant.
        assert_eq!(
            file_uri_to_path("FILE:///C:/dir/a.jpg"),
            Some(p(r"C:\dir\a.jpg", "C:/dir/a.jpg"))
        );
        // `file:/C:/...`, `file:C:/...` and the malformed drive-authority form.
        for uri in [
            "file:/C:/dir/a.jpg",
            "file:C:/dir/a.jpg",
            "file://C:/dir/a.jpg",
            "file://localhost/C:/dir/a.jpg",
            "file://LOCALHOST/C:/dir/a.jpg",
        ] {
            assert_eq!(
                file_uri_to_path(uri),
                Some(p(r"C:\dir\a.jpg", "C:/dir/a.jpg")),
                "{uri}"
            );
        }
        // Trailing slash on a folder URI still names the folder.
        assert_eq!(
            file_uri_to_path("file:///C:/My%20Pictures/"),
            Some(p(r"C:\My Pictures\", "C:/My Pictures/"))
        );
    }

    #[test]
    fn decodes_percent_encoded_spaces_cjk_and_reserved_characters() {
        // Spaces.
        assert_eq!(
            file_uri_to_path("file:///C:/My%20Pictures/a%20b.jpg"),
            Some(p(r"C:\My Pictures\a b.jpg", "C:/My Pictures/a b.jpg"))
        );
        // CJK names, as `url::Url::from_file_path` encodes them (UTF-8 bytes).
        assert_eq!(
            file_uri_to_path("file:///D:/%E5%9B%BE%E7%89%87/%E6%B5%8B%E8%AF%95.jpg"),
            Some(p(r"D:\图片\测试.jpg", "D:/图片/测试.jpg"))
        );
        // A literal (already decoded) CJK URI and mixed encoded/plain text.
        assert_eq!(
            file_uri_to_path("file:///D:/图片/测试.jpg"),
            Some(p(r"D:\图片\测试.jpg", "D:/图片/测试.jpg"))
        );
        assert_eq!(
            file_uri_to_path("file:///C:/a%23b/c%253d/d%25.jpg"),
            Some(p(r"C:\a#b\c%3d\d%.jpg", "C:/a#b/c%3d/d%.jpg"))
        );
        // A plus in a path is a plus, not a space.
        assert_eq!(
            file_uri_to_path("file:///C:/a+b.jpg"),
            Some(p(r"C:\a+b.jpg", "C:/a+b.jpg"))
        );
        // A query or fragment is not part of the path.
        assert_eq!(
            file_uri_to_path("file:///C:/a.jpg?size=2#top"),
            Some(p(r"C:\a.jpg", "C:/a.jpg"))
        );
    }

    #[test]
    fn decodes_unc_hosts_to_unc_paths() {
        assert_eq!(
            file_uri_to_path("file://server/share/a%20b.jpg"),
            Some(p(r"\\server\share\a b.jpg", "//server/share/a b.jpg"))
        );
        assert_eq!(
            file_uri_to_path("file://fileserver/Photos/%E5%9B%BE.jpg"),
            Some(p(r"\\fileserver\Photos\图.jpg", "//fileserver/Photos/图.jpg"))
        );
        assert_eq!(
            file_uri_to_path("file:////server/share/a.jpg"),
            Some(p(r"\\server\share\a.jpg", "//server/share/a.jpg"))
        );
    }

    #[test]
    fn passes_plain_absolute_windows_paths_through() {
        for path in [
            r"C:\dir\a.jpg",
            "C:/dir/a.jpg",
            r"\\server\share\a b.jpg",
            "//server/share/a b.jpg",
        ] {
            assert_eq!(file_uri_to_path(path), Some(PathBuf::from(path)), "{path}");
        }
    }

    #[test]
    fn rejects_non_file_uris_and_unusable_strings() {
        for uri in [
            "",
            "   ",
            "https://example.com/a.jpg",
            "http://example.com/a.jpg",
            "ftp://example.com/a.jpg",
            "mailto:someone@example.com",
            "javascript:alert(1)",
            "file:",
            "file://",
            "file:///",
            "file://server",
            "file://server/",
            "relative/a.jpg",
            "C:relative.jpg",
            "file:///C:",
        ] {
            assert_eq!(file_uri_to_path(uri), None, "{uri}");
        }
        // Undecodable UTF-8 is not guessed at.
        assert_eq!(file_uri_to_path("file:///C:/%FF%FE.jpg"), None);
        // A malformed percent escape stays literal; the rest still decodes.
        assert_eq!(
            file_uri_to_path("file:///C:/100%25%zz.jpg"),
            Some(p(r"C:\100%%zz.jpg", "C:/100%%zz.jpg"))
        );
    }

    /// A unique scratch directory removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let base = std::env::temp_dir().join(format!(
                "siv-drop-{name}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&base).unwrap();
            Self(base)
        }

        fn dir(&self, rel: &str) -> PathBuf {
            let dir = self.0.join(rel);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        /// An image file big enough for the scanner's minimum size.
        fn image(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::write(&path, vec![0u8; 64]).unwrap();
            path
        }

        fn text(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::write(&path, b"not an image, just text").unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn empty_and_unsupported_drops_open_nothing() {
        let scratch = Scratch::new("unsupported");
        let txt = scratch.text("note.txt");
        let missing = scratch.0.join("missing.png");
        let tiny = scratch.0.join("tiny.png");
        std::fs::write(&tiny, b"abc").unwrap();
        let no_ext = scratch.text("README");

        assert_eq!(resolve_drop(&[], false), DropAction::None);
        assert_eq!(resolve_drop(&[txt.clone()], false), DropAction::None);
        assert_eq!(resolve_drop(&[missing.clone()], false), DropAction::None);
        assert_eq!(resolve_drop(&[tiny], false), DropAction::None);
        assert_eq!(resolve_drop(&[no_ext], false), DropAction::None);
        assert_eq!(
            resolve_drop(&[txt.clone(), missing.clone()], true),
            DropAction::None
        );
    }

    #[test]
    fn a_single_supported_image_opens_as_a_file() {
        let scratch = Scratch::new("single");
        let img = scratch.image("cat.png");
        let txt = scratch.text("notes.txt");

        assert_eq!(
            resolve_drop(&[img.clone()], false),
            DropAction::OpenFile(img.clone())
        );
        // Unsupported files are ignored, whatever their position.
        assert_eq!(
            resolve_drop(&[txt.clone(), img.clone()], false),
            DropAction::OpenFile(img.clone())
        );
        assert_eq!(
            resolve_drop(&[img.clone(), txt], true),
            DropAction::OpenFile(img)
        );
    }

    #[test]
    fn several_images_open_the_first_with_its_folder_as_gallery() {
        let scratch = Scratch::new("several");
        let folder_a = scratch.dir("a");
        let folder_b = scratch.dir("b");
        let one = scratch.image("a/1.png");
        let two = scratch.image("a/2.jpg");
        let other = scratch.image("b/3.png");

        // Same folder: the first dropped image, the shared folder.
        assert_eq!(
            resolve_drop(&[one.clone(), two.clone()], false),
            DropAction::OpenFileWithFolder(one.clone(), folder_a.clone())
        );
        // Drop order decides the current image.
        assert_eq!(
            resolve_drop(&[two.clone(), one.clone()], false),
            DropAction::OpenFileWithFolder(two.clone(), folder_a.clone())
        );
        // Different folders: still the first dropped image and its folder.
        assert_eq!(
            resolve_drop(&[other.clone(), one.clone()], false),
            DropAction::OpenFileWithFolder(other.clone(), folder_b.clone())
        );
        assert_eq!(
            resolve_drop(&[one.clone(), other.clone()], false),
            DropAction::OpenFileWithFolder(one.clone(), folder_a.clone())
        );
        // An unsupported file in the list does not turn one image into several.
        let txt = scratch.text("a/readme.txt");
        assert_eq!(
            resolve_drop(&[one.clone(), txt], false),
            DropAction::OpenFile(one)
        );
    }

    #[test]
    fn a_dropped_directory_wins_and_uses_the_recursive_setting() {
        let scratch = Scratch::new("folder");
        let folder_a = scratch.dir("album");
        let folder_b = scratch.dir("other");
        let _inside = scratch.image("album/1.png");
        let img = scratch.image("loose.jpg");

        assert_eq!(
            resolve_drop(&[folder_a.clone()], false),
            DropAction::OpenFolder(folder_a.clone(), false)
        );
        assert_eq!(
            resolve_drop(&[folder_a.clone()], true),
            DropAction::OpenFolder(folder_a.clone(), true)
        );
        // A directory wins even when an image comes first in the list.
        assert_eq!(
            resolve_drop(&[img.clone(), folder_a.clone()], true),
            DropAction::OpenFolder(folder_a.clone(), true)
        );
        // The first directory in the list wins.
        assert_eq!(
            resolve_drop(&[img.clone(), folder_b.clone(), folder_a.clone()], false),
            DropAction::OpenFolder(folder_b, false)
        );
        // A folder beats unsupported files and missing paths.
        let txt = scratch.text("notes.txt");
        let missing = scratch.0.join("gone");
        assert_eq!(
            resolve_drop(&[txt, missing, folder_a.clone()], false),
            DropAction::OpenFolder(folder_a, false)
        );
    }

    #[test]
    fn unsupported_extension_rejects_even_large_files() {
        let scratch = Scratch::new("ext");
        // A large text file with an image-like name prefix is still not an image.
        let fake = scratch.0.join("fake.png.txt");
        std::fs::write(&fake, vec![0u8; 4096]).unwrap();
        assert_eq!(resolve_drop(&[fake], false), DropAction::None);
    }
}
