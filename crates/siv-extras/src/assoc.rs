// SPDX-License-Identifier: GPL-3.0-only
//! Windows file-association service (HKCU only, no admin).
//!
//! adapted from upstream src/windows_utils.rs `register_file_associations` /
//! `unregister_file_associations` (ProgID, Application Capabilities,
//! RegisteredApplications, per-extension OpenWithProgids, legacy Applications
//! key). nsh-image-viewer: adds `SupportedTypes` (capabilities + legacy
//! Applications), a pure `plan()` and a read-only `status()` query for the UI;
//! every registry path goes through an `AssocLayout` so tests can run against
//! the scratch key `Software\nsh-image-viewer-test` and never touch real
//! associations.

use std::path::Path;

use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};

/// ProgID written under `Software\Classes` (upstream constant).
pub const APP_ID: &str = "SimpleImageViewer.Viewer";
/// Friendly application name (upstream constant).
pub const FRIENDLY_NAME: &str = "Simple Image Viewer";
/// Capabilities description (upstream text).
pub const APP_DESCRIPTION: &str = "A high-performance image viewer.";
/// Legacy executable key name under `Software\Classes\Applications`.
pub const LEGACY_EXE_NAME: &str = "SimpleImageViewer.exe";
/// Scratch root used by tests; never a real association location.
pub const TEST_SCRATCH_ROOT: &str = r"Software\nsh-image-viewer-test";

/// Registry path set used for register / unregister / status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssocLayout {
    /// `Software\Classes\SimpleImageViewer.Viewer`
    pub prog_id: String,
    /// `Software\SimpleImageViewer\Capabilities`
    pub capabilities: String,
    /// Root that unregister removes for capabilities (`Software\SimpleImageViewer`).
    pub capabilities_root: String,
    /// `Software\RegisteredApplications`
    pub registered_applications: String,
    /// Prefix under which `.{ext}\OpenWithProgids` lives (`Software\Classes`).
    pub classes_prefix: String,
    /// `Software\Classes\Applications\SimpleImageViewer.exe`
    pub legacy_application: String,
}

impl AssocLayout {
    /// Real HKCU association paths (upstream layout).
    pub fn production() -> Self {
        Self {
            prog_id: format!(r"Software\Classes\{}", APP_ID),
            capabilities: r"Software\SimpleImageViewer\Capabilities".to_string(),
            capabilities_root: r"Software\SimpleImageViewer".to_string(),
            registered_applications: r"Software\RegisteredApplications".to_string(),
            classes_prefix: r"Software\Classes".to_string(),
            legacy_application: format!(r"Software\Classes\Applications\{}", LEGACY_EXE_NAME),
        }
    }

    /// Test layout where every key lives under `root`
    /// (e.g. `Software\nsh-image-viewer-test`).
    pub fn scratch(root: &str) -> Self {
        let root = root.trim_end_matches('\\');
        Self {
            prog_id: format!(r"{}\Classes\{}", root, APP_ID),
            // Kept below the scratch root under its own app tree so unregister
            // (which removes capabilities_root) never removes the scratch test
            // harness keys such as RegisteredApplications.
            capabilities: format!(r"{}\App\Capabilities", root),
            capabilities_root: format!(r"{}\App", root),
            registered_applications: format!(r"{}\RegisteredApplications", root),
            classes_prefix: format!(r"{}\Classes", root),
            legacy_application: format!(r"{}\Classes\Applications\{}", root, LEGACY_EXE_NAME),
        }
    }

    fn open_with_progids_key(&self, dot_ext: &str) -> String {
        format!(r"{}\{}\OpenWithProgids", self.classes_prefix, dot_ext)
    }

    fn file_associations_key(&self) -> String {
        format!(r"{}\FileAssociations", self.capabilities)
    }

    fn supported_types_key(&self) -> String {
        format!(r"{}\SupportedTypes", self.capabilities)
    }

    fn legacy_supported_types_key(&self) -> String {
        format!(r"{}\SupportedTypes", self.legacy_application)
    }
}

/// One registry value write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryWrite {
    /// Full key path under HKCU.
    pub key: String,
    /// Value name (`""` = default value).
    pub name: String,
    /// `REG_SZ` data.
    pub data: String,
}

/// One registry value that unregister removes (if present).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryValueDelete {
    pub key: String,
    pub name: String,
}

/// Pure description of everything register / unregister does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssocPlan {
    /// Normalized, unique extensions with a leading dot, lower-case, in input order.
    pub extensions: Vec<String>,
    /// Values written by `register`.
    pub writes: Vec<RegistryWrite>,
    /// Subkey trees deleted by `unregister` (`delete_subkey_all`).
    pub key_deletes: Vec<String>,
    /// Individual values deleted by `unregister`.
    pub value_deletes: Vec<RegistryValueDelete>,
}

impl AssocPlan {
    /// All registry writes for `key` (test/diagnostic helper).
    pub fn writes_for<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a RegistryWrite> {
        self.writes.iter().filter(move |w| w.key == key)
    }

    /// Value data written for `(key, name)`, if any.
    pub fn value(&self, key: &str, name: &str) -> Option<&str> {
        self.writes
            .iter()
            .find(|w| w.key == key && w.name == name)
            .map(|w| w.data.as_str())
    }
}

/// Normalize an extension list: trim, strip leading dots, lower-case, drop
/// empties, dedupe preserving order, then prefix each with a single dot.
pub fn normalize_extensions(extensions: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for ext in extensions {
        let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        if clean.is_empty() || clean.contains(['\\', '/', ' ', '.']) {
            continue;
        }
        let dotted = format!(".{clean}");
        if !out.contains(&dotted) {
            out.push(dotted);
        }
    }
    out
}

/// Build the plan for `exe` and `extensions` using the production layout.
///
/// matched to upstream `register_file_associations` plus the
/// `SupportedTypes` entries (capabilities + legacy Applications key) that
/// Windows uses to populate "Open with" / recommended apps.
pub fn plan_for(exe: &Path, extensions: &[String]) -> AssocPlan {
    plan_for_layout(&AssocLayout::production(), exe, extensions)
}

/// Build the plan using the production layout and the current executable.
pub fn plan(extensions: &[String]) -> AssocPlan {
    let exe = std::env::current_exe().unwrap_or_default();
    plan_for(&exe, extensions)
}

fn plan_for_layout(layout: &AssocLayout, exe: &Path, extensions: &[String]) -> AssocPlan {
    let exts = normalize_extensions(extensions);
    let exe_path = exe.to_string_lossy().to_string();
    let icon = format!("\"{}\",0", exe_path);
    let command = format!("\"{}\" \"%1\"", exe_path);

    let mut writes = Vec::new();
    let mut push = |key: String, name: &str, data: &str| {
        writes.push(RegistryWrite {
            key,
            name: name.to_string(),
            data: data.to_string(),
        });
    };

    // 1. ProgID (upstream step 1).
    push(layout.prog_id.clone(), "", FRIENDLY_NAME);
    push(format!(r"{}\DefaultIcon", layout.prog_id), "", &icon);
    push(
        format!(r"{}\shell\open\command", layout.prog_id),
        "",
        &command,
    );

    // 2. Application Capabilities (upstream step 2) + SupportedTypes.
    push(layout.capabilities.clone(), "ApplicationName", FRIENDLY_NAME);
    push(
        layout.capabilities.clone(),
        "ApplicationDescription",
        APP_DESCRIPTION,
    );
    let file_assoc_key = layout.file_associations_key();
    let supported_key = layout.supported_types_key();
    for ext in &exts {
        push(file_assoc_key.clone(), ext, APP_ID);
        push(supported_key.clone(), ext, "");
    }

    // 3. RegisteredApplications (upstream step 3).
    push(
        layout.registered_applications.clone(),
        FRIENDLY_NAME,
        &layout.capabilities,
    );

    // 4. OpenWithProgids for each extension (upstream step 4).
    for ext in &exts {
        push(layout.open_with_progids_key(ext), APP_ID, "");
    }

    // 5. Legacy Applications key (upstream step 5) + SupportedTypes.
    push(layout.legacy_application.clone(), "FriendlyAppName", FRIENDLY_NAME);
    push(
        format!(r"{}\shell\open\command", layout.legacy_application),
        "",
        &command,
    );
    let legacy_supported_key = layout.legacy_supported_types_key();
    for ext in &exts {
        push(legacy_supported_key.clone(), ext, "");
    }

    // Unregister: remove only our own keys / values.
    let key_deletes = vec![
        layout.prog_id.clone(),
        layout.capabilities_root.clone(),
        layout.legacy_application.clone(),
    ];
    let mut value_deletes = vec![RegistryValueDelete {
        key: layout.registered_applications.clone(),
        name: FRIENDLY_NAME.to_string(),
    }];
    for ext in &exts {
        value_deletes.push(RegistryValueDelete {
            key: layout.open_with_progids_key(ext),
            name: APP_ID.to_string(),
        });
    }

    AssocPlan {
        extensions: exts,
        writes,
        key_deletes,
        value_deletes,
    }
}

/// Error from a registry write/delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssocError {
    /// `std::env::current_exe()` failed.
    CurrentExe(String),
    /// A registry operation failed; carries the key path and OS error text.
    Registry { key: String, message: String },
}

impl std::fmt::Display for AssocError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AssocError::CurrentExe(e) => write!(f, "cannot resolve the application path: {e}"),
            AssocError::Registry { key, message } => {
                write!(f, "registry operation on HKCU\\{key} failed: {message}")
            }
        }
    }
}

impl std::error::Error for AssocError {}

fn reg_err(key: &str, e: impl std::fmt::Display) -> AssocError {
    AssocError::Registry {
        key: key.to_string(),
        message: e.to_string(),
    }
}

/// Register this executable as a handler for `extensions` in HKCU.
///
/// Writes the same ProgID / Capabilities / RegisteredApplications /
/// OpenWithProgids / legacy Applications entries as upstream, plus
/// `SupportedTypes`. Blocking registry I/O: run on a worker thread.
pub fn register(extensions: &[String]) -> Result<(), AssocError> {
    let exe = std::env::current_exe().map_err(|e| AssocError::CurrentExe(e.to_string()))?;
    let plan = plan_for(&exe, extensions);
    apply_register(&AssocLayout::production(), &plan)
}

/// Remove every entry created by `register` for `extensions` (only our own
/// keys and values; other applications are untouched). Blocking.
pub fn unregister(extensions: &[String]) -> Result<(), AssocError> {
    let plan = plan_for(Path::new(""), extensions);
    apply_unregister(&AssocLayout::production(), &plan)
}

fn apply_register(layout: &AssocLayout, plan: &AssocPlan) -> Result<(), AssocError> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let _ = layout; // plan already carries the layout-resolved key paths
    for write in &plan.writes {
        let (key, _) = hkcu
            .create_subkey(&write.key)
            .map_err(|e| reg_err(&write.key, e))?;
        key.set_value(&write.name, &write.data)
            .map_err(|e| reg_err(&write.key, e))?;
    }
    Ok(())
}

fn apply_unregister(layout: &AssocLayout, plan: &AssocPlan) -> Result<(), AssocError> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let _ = layout;
    for key_path in &plan.key_deletes {
        match hkcu.delete_subkey_all(key_path) {
            Ok(()) => {}
            // Already absent is fine (upstream ignores all delete errors too).
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(reg_err(key_path, e)),
        }
    }
    for del in &plan.value_deletes {
        let Ok(key) = hkcu.open_subkey_with_flags(&del.key, KEY_WRITE) else {
            continue;
        };
        let _ = key.delete_value(&del.name);
    }
    Ok(())
}

/// Per-extension registration state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionStatus {
    /// Normalized extension (e.g. `.jpg`).
    pub ext: String,
    /// Present under `Capabilities\SupportedTypes`.
    pub supported_type: bool,
    /// Mapped to our ProgID under `Capabilities\FileAssociations`.
    pub file_association: bool,
    /// Our ProgID listed under `Software\Classes\.ext\OpenWithProgids`.
    pub open_with_progid: bool,
    /// Present under the legacy `Applications\SimpleImageViewer.exe\SupportedTypes`.
    pub legacy_supported_type: bool,
}

impl ExtensionStatus {
    /// Fully registered for this extension.
    pub fn is_registered(&self) -> bool {
        self.supported_type
            && self.file_association
            && self.open_with_progid
            && self.legacy_supported_type
    }
}

/// Read-only registration status for the UI (never writes to the registry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssocStatus {
    /// ProgID key exists with our friendly name.
    pub prog_id_registered: bool,
    /// Capabilities key exists with our application name.
    pub capabilities_registered: bool,
    /// `RegisteredApplications` points our friendly name at our capabilities key.
    pub registered_application: bool,
    /// Legacy `Applications\SimpleImageViewer.exe` key exists.
    pub legacy_registered: bool,
    /// Per-extension details for the queried extension list.
    pub extensions: Vec<ExtensionStatus>,
}

impl AssocStatus {
    /// `true` when every queried extension is fully registered and the app
    /// level entries are present.
    pub fn is_registered(&self) -> bool {
        self.prog_id_registered
            && self.capabilities_registered
            && self.registered_application
            && self.legacy_registered
            && self.extensions.iter().all(ExtensionStatus::is_registered)
    }
}

/// Query the real HKCU association status for `extensions` (read-only).
pub fn status(extensions: &[String]) -> AssocStatus {
    status_for_layout(&AssocLayout::production(), extensions)
}

fn value_equals(hkcu: &RegKey, key: &str, name: &str, expected: &str) -> bool {
    hkcu.open_subkey_with_flags(key, KEY_READ)
        .and_then(|k| k.get_value::<String, _>(name))
        .is_ok_and(|v| v.eq_ignore_ascii_case(expected))
}

fn value_exists(hkcu: &RegKey, key: &str, name: &str) -> bool {
    hkcu.open_subkey_with_flags(key, KEY_READ)
        .and_then(|k| k.get_raw_value(name))
        .is_ok()
}

fn status_for_layout(layout: &AssocLayout, extensions: &[String]) -> AssocStatus {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let exts = normalize_extensions(extensions);

    let prog_id_registered = value_equals(&hkcu, &layout.prog_id, "", FRIENDLY_NAME);
    let capabilities_registered =
        value_equals(&hkcu, &layout.capabilities, "ApplicationName", FRIENDLY_NAME);
    let registered_application = value_equals(
        &hkcu,
        &layout.registered_applications,
        FRIENDLY_NAME,
        &layout.capabilities,
    );
    let legacy_registered =
        value_equals(&hkcu, &layout.legacy_application, "FriendlyAppName", FRIENDLY_NAME);

    let file_assoc_key = layout.file_associations_key();
    let supported_key = layout.supported_types_key();
    let legacy_supported_key = layout.legacy_supported_types_key();

    let extensions = exts
        .iter()
        .map(|ext| {
            let open_with_key = layout.open_with_progids_key(ext);
            ExtensionStatus {
                ext: ext.clone(),
                supported_type: value_exists(&hkcu, &supported_key, ext),
                file_association: value_equals(&hkcu, &file_assoc_key, ext, APP_ID),
                open_with_progid: value_exists(&hkcu, &open_with_key, APP_ID),
                legacy_supported_type: value_exists(&hkcu, &legacy_supported_key, ext),
            }
        })
        .collect();

    AssocStatus {
        prog_id_registered,
        capabilities_registered,
        registered_application,
        legacy_registered,
        extensions,
    }
}

/// Extensions currently listed under `Capabilities\SupportedTypes` in HKCU
/// (read-only; empty when the key does not exist).
pub fn supported_types() -> Vec<String> {
    let layout = AssocLayout::production();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(key) = hkcu.open_subkey_with_flags(layout.supported_types_key(), KEY_READ) else {
        return Vec::new();
    };
    let mut out: Vec<String> = key.enum_values().filter_map(|v| v.ok()).map(|(name, _)| name).collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All scratch tests share the single `Software\nsh-image-viewer-test`
    /// tree and run in parallel by default, so they take this lock.
    static SCRATCH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock_scratch() -> std::sync::MutexGuard<'static, ()> {
        SCRATCH_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Removes the scratch tree on drop so a failed assertion never leaves
    /// test keys behind.
    struct ScratchGuard;
    impl ScratchGuard {
        fn new() -> Self {
            Self::clean();
            Self
        }
        fn clean() {
            let hkcu = RegKey::predef(HKEY_CURRENT_USER);
            let _ = hkcu.delete_subkey_all(TEST_SCRATCH_ROOT);
        }
    }
    impl Drop for ScratchGuard {
        fn drop(&mut self) {
            Self::clean();
        }
    }

    fn scratch_layout() -> AssocLayout {
        AssocLayout::scratch(TEST_SCRATCH_ROOT)
    }

    fn exts(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn normalize_extensions_strips_dedupes_and_lowercases() {
        assert_eq!(
            normalize_extensions(&exts(&["jpg", ".PNG", ".jpg", "", "  jpeg  ", "..tif", "a/b", "x.y"])),
            vec![".jpg", ".png", ".jpeg", ".tif"]
        );
        assert!(normalize_extensions(&[]).is_empty());
    }

    #[test]
    fn production_layout_matches_upstream_paths() {
        let l = AssocLayout::production();
        assert_eq!(l.prog_id, r"Software\Classes\SimpleImageViewer.Viewer");
        assert_eq!(l.capabilities, r"Software\SimpleImageViewer\Capabilities");
        assert_eq!(l.capabilities_root, r"Software\SimpleImageViewer");
        assert_eq!(l.registered_applications, r"Software\RegisteredApplications");
        assert_eq!(l.classes_prefix, r"Software\Classes");
        assert_eq!(
            l.legacy_application,
            r"Software\Classes\Applications\SimpleImageViewer.exe"
        );
        assert_eq!(l.open_with_progids_key(".jpg"), r"Software\Classes\.jpg\OpenWithProgids");
    }

    #[test]
    fn plan_contains_upstream_entries_and_supported_types() {
        let l = AssocLayout::production();
        let exe = Path::new(r"C:\Apps\SimpleImageViewer.exe");
        let plan = plan_for(exe, &exts(&["jpg", ".PNG", "jpg"]));
        assert_eq!(plan.extensions, vec![".jpg", ".png"]);

        let icon = "\"C:\\Apps\\SimpleImageViewer.exe\",0";
        let command = "\"C:\\Apps\\SimpleImageViewer.exe\" \"%1\"";

        // 1. ProgID
        assert_eq!(plan.value(&l.prog_id, ""), Some(FRIENDLY_NAME));
        assert_eq!(plan.value(r"Software\Classes\SimpleImageViewer.Viewer\DefaultIcon", ""), Some(icon));
        assert_eq!(
            plan.value(r"Software\Classes\SimpleImageViewer.Viewer\shell\open\command", ""),
            Some(command)
        );

        // 2. Capabilities + FileAssociations + SupportedTypes
        assert_eq!(plan.value(&l.capabilities, "ApplicationName"), Some(FRIENDLY_NAME));
        assert_eq!(plan.value(&l.capabilities, "ApplicationDescription"), Some(APP_DESCRIPTION));
        assert_eq!(plan.value(r"Software\SimpleImageViewer\Capabilities\FileAssociations", ".jpg"), Some(APP_ID));
        assert_eq!(plan.value(r"Software\SimpleImageViewer\Capabilities\FileAssociations", ".png"), Some(APP_ID));
        assert_eq!(plan.value(r"Software\SimpleImageViewer\Capabilities\SupportedTypes", ".jpg"), Some(""));
        assert_eq!(plan.value(r"Software\SimpleImageViewer\Capabilities\SupportedTypes", ".png"), Some(""));

        // 3. RegisteredApplications
        assert_eq!(
            plan.value(r"Software\RegisteredApplications", FRIENDLY_NAME),
            Some(r"Software\SimpleImageViewer\Capabilities")
        );

        // 4. OpenWithProgids per extension (deduped)
        for ext in &plan.extensions {
            let key = format!(r"Software\Classes\{ext}\OpenWithProgids");
            assert_eq!(plan.value(&key, APP_ID), Some(""));
        }
        assert_eq!(
            plan.writes_for(r"Software\Classes\.jpg\OpenWithProgids").count(),
            1
        );

        // 5. Legacy Applications key + SupportedTypes
        assert_eq!(
            plan.value(r"Software\Classes\Applications\SimpleImageViewer.exe", "FriendlyAppName"),
            Some(FRIENDLY_NAME)
        );
        assert_eq!(
            plan.value(r"Software\Classes\Applications\SimpleImageViewer.exe\shell\open\command", ""),
            Some(command)
        );
        assert_eq!(
            plan.value(r"Software\Classes\Applications\SimpleImageViewer.exe\SupportedTypes", ".jpg"),
            Some("")
        );

        // Unregister targets
        assert_eq!(
            plan.key_deletes,
            vec![
                r"Software\Classes\SimpleImageViewer.Viewer".to_string(),
                r"Software\SimpleImageViewer".to_string(),
                r"Software\Classes\Applications\SimpleImageViewer.exe".to_string(),
            ]
        );
        assert!(plan.value_deletes.contains(&RegistryValueDelete {
            key: r"Software\RegisteredApplications".to_string(),
            name: FRIENDLY_NAME.to_string(),
        }));
        assert!(plan.value_deletes.contains(&RegistryValueDelete {
            key: r"Software\Classes\.png\OpenWithProgids".to_string(),
            name: APP_ID.to_string(),
        }));
        assert_eq!(plan.value_deletes.len(), 1 + plan.extensions.len());
    }

    #[test]
    fn plan_with_current_exe_is_non_empty() {
        let p = plan(&exts(&["jpg"]));
        assert_eq!(p.extensions, vec![".jpg"]);
        assert!(!p.writes.is_empty());
    }

    #[test]
    fn scratch_register_status_unregister_roundtrip() {
        let _lock = lock_scratch();
        let _guard = ScratchGuard::new();
        let layout = scratch_layout();
        assert!(!layout.capabilities_root.starts_with(r"Software\SimpleImageViewer"));
        let exe = Path::new(r"C:\Apps\SimpleImageViewer.exe");
        let list = exts(&["jpg", "png"]);
        let plan = plan_for_layout(&layout, exe, &list);

        // Before: nothing registered in the scratch tree.
        let before = status_for_layout(&layout, &list);
        assert!(!before.is_registered());
        assert!(before.extensions.iter().all(|e| !e.supported_type && !e.open_with_progid));

        apply_register(&layout, &plan).unwrap();
        let during = status_for_layout(&layout, &list);
        assert!(during.is_registered(), "{during:?}");
        assert!(during.prog_id_registered);
        assert!(during.capabilities_registered);
        assert!(during.registered_application);
        assert!(during.legacy_registered);
        for ext in &during.extensions {
            assert!(ext.supported_type && ext.file_association && ext.open_with_progid && ext.legacy_supported_type);
        }

        // Registering is idempotent.
        apply_register(&layout, &plan).unwrap();
        assert!(status_for_layout(&layout, &list).is_registered());

        // Partial status: asking about an extension we did not register.
        let partial = status_for_layout(&layout, &exts(&["jpg", "webp"]));
        assert!(!partial.is_registered());
        assert!(partial.extensions[0].is_registered());
        assert!(!partial.extensions[1].is_registered());

        apply_unregister(&layout, &plan).unwrap();
        let after = status_for_layout(&layout, &list);
        assert!(!after.is_registered(), "{after:?}");
        assert!(!after.prog_id_registered);
        assert!(!after.capabilities_registered);
        assert!(!after.registered_application);
        assert!(!after.legacy_registered);
        assert!(after.extensions.iter().all(|e| !e.supported_type && !e.file_association && !e.open_with_progid));
        // Unregistering twice is harmless.
        apply_unregister(&layout, &plan).unwrap();
    }

    #[test]
    fn scratch_unregister_preserves_other_apps_entries() {
        let _lock = lock_scratch();
        let _guard = ScratchGuard::new();
        let layout = scratch_layout();
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);

        // Another application's entries that share the same keys.
        let (reg_apps, _) = hkcu
            .create_subkey(&layout.registered_applications)
            .unwrap();
        reg_apps
            .set_value("Other Viewer", &"Software\\OtherViewer\\Capabilities")
            .unwrap();
        let (ow, _) = hkcu
            .create_subkey(layout.open_with_progids_key(".jpg"))
            .unwrap();
        ow.set_value("OtherViewer.Viewer", &"").unwrap();

        let list = exts(&["jpg"]);
        let plan = plan_for_layout(&layout, Path::new(r"C:\x\SIV.exe"), &list);
        apply_register(&layout, &plan).unwrap();
        apply_unregister(&layout, &plan).unwrap();

        // Our entries are gone, the other app's remain.
        assert!(!status_for_layout(&layout, &list).is_registered());
        assert_eq!(
            reg_apps.get_value::<String, _>("Other Viewer").unwrap(),
            "Software\\OtherViewer\\Capabilities"
        );
        let ow = hkcu.open_subkey(layout.open_with_progids_key(".jpg")).unwrap();
        assert_eq!(ow.get_value::<String, _>("OtherViewer.Viewer").unwrap(), "");
        assert!(ow.get_value::<String, _>(APP_ID).is_err());
    }

    #[test]
    fn production_status_is_read_only_and_does_not_panic() {
        // Read-only query against the real HKCU tree; writes nothing.
        let s = status(&exts(&["jpg"]));
        // Only sanity-check shape: one entry per requested extension.
        assert_eq!(s.extensions.len(), 1);
        assert_eq!(s.extensions[0].ext, ".jpg");
        let _ = supported_types();
    }
}