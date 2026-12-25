// SPDX-License-Identifier: GPL-3.0-only
//! File and place icons / type labels for the directory browser: maps `siv_tree::TreeNodeKind`
//! and `siv_browser::FileKind` to the design system's plain-glyph family and localized
//! labels.
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! `quickAccessIcon` / `fileIconForEntry` in `src/format.ts` and the per-kind sidebar
//! icons in `src/components/Sidebar.tsx` / `src/components/sidebar/*`.

use nsh_core::element::Signal;
use siv_browser::icons::TypeLabel;
use siv_browser::BrowserEntry;
use siv_core::directory_tree_places::types::KnownFolderKind;
use siv_tree::TreeNodeKind;

use crate::i18n::tr;

/// Plain-glyph icon for a tree row's kind: distinct glyphs for known folders (Desktop,
/// Documents, Pictures, Downloads, Music, Videos, Profile) and the shell roots.
pub fn place_glyph(kind: TreeNodeKind) -> &'static str {
    match kind {
        TreeNodeKind::ThisPc => "⊞",
        TreeNodeKind::Place(known) => match known {
            KnownFolderKind::Desktop => "▣",
            KnownFolderKind::Documents => "▤",
            KnownFolderKind::Pictures => "▦",
            KnownFolderKind::Downloads => "↓",
            KnownFolderKind::Music => "♪",
            KnownFolderKind::Videos => "▶",
            KnownFolderKind::Profile => "●",
        },
        TreeNodeKind::Drive => "▭",
        TreeNodeKind::Network => "⌁",
        TreeNodeKind::Folder => "▪",
    }
}

/// Accessible label key of a place row's glyph.
pub fn place_label_key(kind: TreeNodeKind) -> &'static str {
    match kind {
        TreeNodeKind::ThisPc => "browser.place.this_pc",
        TreeNodeKind::Place(KnownFolderKind::Desktop) => "browser.place.desktop",
        TreeNodeKind::Place(KnownFolderKind::Documents) => "browser.place.documents",
        TreeNodeKind::Place(KnownFolderKind::Pictures) => "browser.place.pictures",
        TreeNodeKind::Place(KnownFolderKind::Downloads) => "browser.place.downloads",
        TreeNodeKind::Place(KnownFolderKind::Music) => "browser.place.music",
        TreeNodeKind::Place(KnownFolderKind::Videos) => "browser.place.videos",
        TreeNodeKind::Place(KnownFolderKind::Profile) => "browser.place.profile",
        TreeNodeKind::Drive => "browser.place.drive",
        TreeNodeKind::Network => "browser.place.network",
        TreeNodeKind::Folder => "browser.place.folder",
    }
}

/// Localized Type-column text of a browser row ("Folder", "PNG File", ...).
pub fn type_label_text(locale: &Signal<&'static str>, entry: &BrowserEntry) -> String {
    type_label_for_name(locale, &entry.name, entry.is_dir)
}

/// Localized Type-column text from a name + directory flag.
pub fn type_label_for_name(locale: &Signal<&'static str>, name: &str, is_dir: bool) -> String {
    let _ = locale.get();
    match TypeLabel::for_name(name, is_dir) {
        TypeLabel::Folder => tr(locale, "browser.kind.folder"),
        TypeLabel::ExtFile(ext) => rust_i18n::t!("browser.type_ext_file", ext = ext.as_str()).into_owned(),
        TypeLabel::Kind(kind) => tr(locale, kind.label_key()),
    }
}

/// Localized category label of a file kind (for tiles / tooltips).
pub fn kind_label(locale: &Signal<&'static str>, name: &str, is_dir: bool) -> String {
    let _ = locale.get();
    tr(locale, siv_browser::FileKind::from_name(name, is_dir).label_key())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use nsh_core::prelude::*;

    use super::*;

    #[test]
    fn every_place_has_a_distinct_glyph_and_label_key() {
        let kinds = [
            TreeNodeKind::ThisPc,
            TreeNodeKind::Place(KnownFolderKind::Desktop),
            TreeNodeKind::Place(KnownFolderKind::Documents),
            TreeNodeKind::Place(KnownFolderKind::Pictures),
            TreeNodeKind::Place(KnownFolderKind::Downloads),
            TreeNodeKind::Place(KnownFolderKind::Music),
            TreeNodeKind::Place(KnownFolderKind::Videos),
            TreeNodeKind::Place(KnownFolderKind::Profile),
            TreeNodeKind::Drive,
            TreeNodeKind::Network,
            TreeNodeKind::Folder,
        ];
        let glyphs: HashSet<&str> = kinds.iter().map(|k| place_glyph(*k)).collect();
        assert_eq!(glyphs.len(), kinds.len(), "place glyphs must be distinct");
        let keys: HashSet<&str> = kinds.iter().map(|k| place_label_key(*k)).collect();
        assert_eq!(keys.len(), kinds.len());
    }

    #[test]
    fn browser_labels_exist_in_all_four_locales() {
        const EN: &str = include_str!("../../locales/en.yaml");
        const ZH_CN: &str = include_str!("../../locales/zh-CN.yaml");
        const ZH_HK: &str = include_str!("../../locales/zh-HK.yaml");
        const ZH_TW: &str = include_str!("../../locales/zh-TW.yaml");
        assert_eq!(rust_i18n::t!("browser.kind.folder").is_empty(), false);
        let keys = [
            "browser.title", "browser.count_with_folders", "browser.toggle_folders",
            "browser.toggle_hidden", "browser.back", "browser.forward", "browser.up",
            "browser.refresh", "browser.refresh_tree", "browser.no_folder",
            "browser.path_placeholder", "browser.path_not_found", "browser.hidden_folders",
            "browser.sort_type", "browser.menu.open", "browser.menu.open_in_viewer",
            "browser.menu.set_gallery", "browser.menu.open_in_explorer", "browser.menu.copy_path",
            "browser.menu.properties", "browser.type_ext_file", "browser.kind.folder",
            "browser.kind.image", "browser.kind.video", "browser.kind.audio", "browser.kind.archive",
            "browser.kind.document", "browser.kind.markdown", "browser.kind.spreadsheet",
            "browser.kind.code", "browser.kind.script", "browser.kind.config", "browser.kind.database",
            "browser.kind.font", "browser.kind.lock", "browser.kind.executable", "browser.kind.file",
            "browser.place.this_pc", "browser.place.desktop", "browser.place.documents",
            "browser.place.pictures", "browser.place.downloads", "browser.place.music",
            "browser.place.videos", "browser.place.profile", "browser.place.drive",
            "browser.place.network", "browser.place.folder",
        ];
        let mut missing = Vec::new();
        for key in keys {
            let needle = format!("\n{key}:");
            for (name, text) in [("en", EN), ("zh-CN", ZH_CN), ("zh-HK", ZH_HK), ("zh-TW", ZH_TW)] {
                if !text.contains(&needle) {
                    missing.push(format!("{name}:{key}"));
                }
            }
        }
        assert!(missing.is_empty(), "missing locale keys: {missing:?}");
    }
}
