// SPDX-License-Identifier: GPL-3.0-only
//! File-kind classification, plain-glyph icons and type-column labels for the browser list.
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! `fileIconFor`, `fileIconForEntry` and `kindLabel` in `src/format.ts`.
//! VeloFiles draws Lucide vector icons; this port uses the design system's plain-glyph
//! family (no emoji-presentation glyphs) as pure, testable mappings.

use std::path::Path;

/// Semantic file category of a browser row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    Folder,
    Image,
    Video,
    Audio,
    Archive,
    Document,
    Markdown,
    Spreadsheet,
    Code,
    Script,
    Config,
    Database,
    Font,
    Lock,
    Executable,
    Generic,
}

impl FileKind {
    /// Classifies a file (or folder) from its name and whether it is a directory.
    pub fn from_name(name: &str, is_dir: bool) -> Self {
        if is_dir {
            return FileKind::Folder;
        }
        let lower = name.to_lowercase();
        let ext = Path::new(&lower)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("");
        if lower.starts_with(".git") {
            return FileKind::Code;
        }
        if ext == "lock" || lower.ends_with("-lock.json") || lower.ends_with("-lock.yaml") {
            return FileKind::Lock;
        }
        match ext {
            "" => FileKind::Generic,
            // Viewer-supported image extensions (JPEG, PNG, TIFF, RAW, PSD, JXL, ...).
            ext if crate::entries::is_image_extension(ext) => FileKind::Image,
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "mpg" | "mpeg" | "ts"
            | "mts" | "m2ts" | "3gp" | "ogv" | "rmvb" | "vob" | "asf" | "m2v" | "divx" => FileKind::Video,
            "mp3" | "flac" | "wav" | "ogg" | "aac" | "m4a" | "wma" | "ape" | "opus" | "aiff" | "aif"
            | "mid" | "midi" | "cue" | "mka" | "dsf" | "dff" | "alac" => FileKind::Audio,
            "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "iso" | "cab"
            | "lz" | "lzma" | "3mf" | "wim" | "arj" | "lzh" | "rar5" | "tar.gz" => FileKind::Archive,
            "json" | "jsonc" | "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" | "env" | "properties"
            | "reg" | "inf" => FileKind::Config,
            "sh" | "bash" | "zsh" | "ps1" | "psm1" | "bat" | "cmd" | "vbs" => FileKind::Script,
            "py" | "pyw" | "rb" | "pl" | "lua" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx"
            | "rs" | "c" | "h" | "cc"
            | "cpp" | "cxx" | "hpp" | "hh" | "cs" | "java" | "kt" | "kts" | "go" | "swift" | "php"
            | "html" | "htm" | "css" | "scss" | "sass" | "less" | "vue" | "svelte" | "zig" | "nim" => FileKind::Code,
            "md" | "mdx" | "rst" => FileKind::Markdown,
            "csv" | "tsv" | "xls" | "xlsx" | "xlsm" | "ods" | "numbers" => FileKind::Spreadsheet,
            "db" | "sqlite" | "sqlite3" | "mdb" | "accdb" | "ldb" | "mdf" | "ndf" => FileKind::Database,
            "ttf" | "otf" | "woff" | "woff2" | "eot" | "fon" | "ttc" => FileKind::Font,
            "exe" | "msi" | "lnk" | "com" | "scr" | "dll" | "sys" | "appref-ms" | "url" | "msix"
            | "appx" | "jar" | "apk" => FileKind::Executable,
            "pdf" | "doc" | "docx" | "rtf" | "odt" | "ppt" | "pptx" | "odp" | "txt" | "log" | "nfo"
            | "epub" | "mobi" | "chm" | "tex" => FileKind::Document,
            _ => FileKind::Generic,
        }
    }

    /// Plain-glyph icon for this kind (the design system's symbol family).
    pub fn glyph(self) -> &'static str {
        match self {
            FileKind::Folder => "▣",
            FileKind::Image => "▦",
            FileKind::Video => "▶",
            FileKind::Audio => "♪",
            FileKind::Archive => "◫",
            FileKind::Document => "▤",
            FileKind::Markdown => "¶",
            FileKind::Spreadsheet => "▩",
            FileKind::Code => "‹›",
            FileKind::Script => ">_",
            FileKind::Config => "⚙",
            FileKind::Database => "◉",
            FileKind::Font => "A",
            FileKind::Lock => "⊘",
            FileKind::Executable => "▸",
            FileKind::Generic => "▫",
        }
    }

    /// i18n key of the category label (all four `locales/*.yaml` files carry them).
    pub fn label_key(self) -> &'static str {
        match self {
            FileKind::Folder => "browser.kind.folder",
            FileKind::Image => "browser.kind.image",
            FileKind::Video => "browser.kind.video",
            FileKind::Audio => "browser.kind.audio",
            FileKind::Archive => "browser.kind.archive",
            FileKind::Document => "browser.kind.document",
            FileKind::Markdown => "browser.kind.markdown",
            FileKind::Spreadsheet => "browser.kind.spreadsheet",
            FileKind::Code => "browser.kind.code",
            FileKind::Script => "browser.kind.script",
            FileKind::Config => "browser.kind.config",
            FileKind::Database => "browser.kind.database",
            FileKind::Font => "browser.kind.font",
            FileKind::Lock => "browser.kind.lock",
            FileKind::Executable => "browser.kind.executable",
            FileKind::Generic => "browser.kind.file",
        }
    }
}

/// What the Type column shows for a row: Windows Explorer style — "PNG File" for files with
/// an extension, the category label otherwise, "Folder" for directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeLabel {
    Folder,
    ExtFile(String),
    Kind(FileKind),
}

impl TypeLabel {
    pub fn for_name(name: &str, is_dir: bool) -> Self {
        if is_dir {
            return TypeLabel::Folder;
        }
        let ext = Path::new(name)
            .extension()
            .and_then(|ext| ext.to_str())
            .filter(|ext| !ext.is_empty());
        match ext {
            Some(ext) => TypeLabel::ExtFile(ext.to_uppercase()),
            None => TypeLabel::Kind(FileKind::from_name(name, false)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn glyphs_are_distinct_plain_symbols() {
        let kinds = [
            FileKind::Folder, FileKind::Image, FileKind::Video, FileKind::Audio, FileKind::Archive,
            FileKind::Document, FileKind::Markdown, FileKind::Spreadsheet, FileKind::Code,
            FileKind::Script, FileKind::Config, FileKind::Database, FileKind::Font, FileKind::Lock,
            FileKind::Executable, FileKind::Generic,
        ];
        let glyphs: HashSet<&str> = kinds.iter().map(|k| k.glyph()).collect();
        assert_eq!(glyphs.len(), kinds.len(), "glyphs must be distinct per kind");
        for kind in kinds {
            assert!(!kind.glyph().is_empty());
            assert!(kind.glyph().chars().count() <= 2, "{:?}", kind.glyph());
            assert!(kind.label_key().starts_with("browser.kind."));
        }
        let keys: HashSet<&str> = kinds.iter().map(|k| k.label_key()).collect();
        assert_eq!(keys.len(), kinds.len());
    }

    #[test]
    fn classifies_folders_and_common_file_types() {
        assert_eq!(FileKind::from_name("Pictures", true), FileKind::Folder);
        assert_eq!(FileKind::from_name("photo.JPG", false), FileKind::Image);
        assert_eq!(FileKind::from_name("scan.tiff", false), FileKind::Image);
        assert_eq!(FileKind::from_name("DSC_0001.NEF", false), FileKind::Image);
        assert_eq!(FileKind::from_name("clip.mp4", false), FileKind::Video);
        assert_eq!(FileKind::from_name("song.flac", false), FileKind::Audio);
        assert_eq!(FileKind::from_name("pack.zip", false), FileKind::Archive);
        assert_eq!(FileKind::from_name("notes.md", false), FileKind::Markdown);
        assert_eq!(FileKind::from_name("data.csv", false), FileKind::Spreadsheet);
        assert_eq!(FileKind::from_name("main.rs", false), FileKind::Code);
        assert_eq!(FileKind::from_name("run.ps1", false), FileKind::Script);
        assert_eq!(FileKind::from_name("Cargo.toml", false), FileKind::Config);
        assert_eq!(FileKind::from_name("library.db", false), FileKind::Database);
        assert_eq!(FileKind::from_name("arial.ttf", false), FileKind::Font);
        assert_eq!(FileKind::from_name("Cargo.lock", false), FileKind::Lock);
        assert_eq!(FileKind::from_name("package-lock.json", false), FileKind::Lock);
        assert_eq!(FileKind::from_name("setup.exe", false), FileKind::Executable);
        assert_eq!(FileKind::from_name("report.pdf", false), FileKind::Document);
        assert_eq!(FileKind::from_name("README", false), FileKind::Generic);
        assert_eq!(FileKind::from_name(".gitignore", false), FileKind::Code);
        assert_eq!(FileKind::from_name("archive.tar.gz", false), FileKind::Archive);
    }

    #[test]
    fn type_labels_follow_explorer_style() {
        assert_eq!(TypeLabel::for_name("Folder", true), TypeLabel::Folder);
        assert_eq!(TypeLabel::for_name("photo.png", false), TypeLabel::ExtFile("PNG".into()));
        assert_eq!(TypeLabel::for_name("README", false), TypeLabel::Kind(FileKind::Generic));
        assert_eq!(TypeLabel::for_name("a.JpG", false), TypeLabel::ExtFile("JPG".into()));
    }
}
