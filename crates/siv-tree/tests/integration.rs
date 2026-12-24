// SPDX-License-Identifier: GPL-3.0-only
//! Integration test: drive the real worker scan + pump loop over a temp directory fixture.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use siv_tree::{
    TreeCommand, TreeConfig, TreeFilter, TreeKey, TreeModel, TreeSnapshot, TreeSortColumn,
};

struct TempFixture {
    path: PathBuf,
}

impl TempFixture {
    fn new(tag: &str) -> Self {
        let unique = format!(
            "siv-tree-it-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn dir(&self, rel: &str) -> PathBuf {
        let dir = self.path.join(rel);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn file(&self, rel: &str, bytes: &[u8]) {
        let file = self.path.join(rel);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(file, bytes).unwrap();
    }
}

impl Drop for TempFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn pump_until(
    model: &mut TreeModel,
    what: &str,
    timeout: Duration,
    mut pred: impl FnMut(&TreeSnapshot) -> bool,
) -> TreeSnapshot {
    let deadline = Instant::now() + timeout;
    loop {
        model.pump();
        let snap = model.snapshot();
        if pred(&snap) {
            return snap;
        }
        if Instant::now() > deadline {
            panic!(
                "timed out waiting for {what}; rows: {:#?}",
                snap.rows
                    .iter()
                    .map(|r| (r.name.clone(), r.depth, r.loading, r.expanded))
                    .collect::<Vec<_>>()
            );
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn row_for_fs<'a>(snap: &'a TreeSnapshot, fs: &Path) -> Option<&'a siv_tree::TreeRow> {
    snap.rows.iter().find(|r| r.fs_path == fs)
}

#[test]
fn worker_scans_expand_select_filter_sort_refresh_and_cancel() {
    let fixture = TempFixture::new("main");
    let root = fixture.path.clone();
    fixture.dir("alpha/sub");
    fixture.file("alpha/img1.png", b"png");
    fixture.file("alpha/sub/deep.png", b"png");
    fixture.dir("beta");
    fixture.file("beta/notes.txt", b"txt");
    fixture.dir("gamma");
    fixture.file("gamma/photo.jpg", b"jpg");
    fixture.dir("empty");
    fixture.dir(".hidden_dir");
    fixture.file(".hidden_dir/x.png", b"png");

    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_for_cb = Arc::clone(&wakes);
    let mut config = TreeConfig::noop_wake().with_root(root.clone());
    config.wake = Arc::new(move || {
        wakes_for_cb.fetch_add(1, Ordering::SeqCst);
    });
    let mut model = TreeModel::new(config);
    let timeout = Duration::from_secs(20);

    // 1. The root chain (drive → ... → temp root) is revealed by lazy worker scans.
    let snap = pump_until(&mut model, "root row visible", timeout, |snap| {
        row_for_fs(snap, &root).is_some()
    });
    let root_row = row_for_fs(&snap, &root).cloned().unwrap();
    assert_eq!(root_row.depth > 0, true);
    assert!(!root_row.expanded);
    assert!(root_row.has_children); // not scanned yet → expandable
    assert_eq!(snap.roots.len(), 1);
    assert!(wakes.load(Ordering::SeqCst) > 0);

    // 2. Expanding the root scans its subdirectories on the worker thread.
    model.handle(TreeCommand::Expand(root_row.path.clone()));
    let snap = pump_until(&mut model, "root children loaded", timeout, |snap| {
        snap.row_for_path(&root_row.path)
            .is_some_and(|r| r.expanded && !r.loading && r.has_children)
    });
    let child_names = |snap: &TreeSnapshot, parent: &Path| -> Vec<String> {
        let parent_depth = row_for_fs(snap, parent).map(|r| r.depth);
        let Some(depth) = parent_depth else {
            return Vec::new();
        };
        snap.rows
            .iter()
            .filter(|r| r.depth == depth + 1 && r.fs_path.parent() == Some(parent))
            .map(|r| r.name.clone())
            .collect()
    };
    // Default sort: name ascending, case-insensitive; hidden folder listed (upstream rule).
    assert_eq!(
        child_names(&snap, &root),
        vec![".hidden_dir", "alpha", "beta", "empty", "gamma"]
    );
    let alpha_fs = root.join("alpha");
    let beta_fs = root.join("beta");
    let gamma_fs = root.join("gamma");
    let alpha = row_for_fs(&snap, &alpha_fs).unwrap().clone();
    let beta = row_for_fs(&snap, &beta_fs).unwrap().clone();
    let gamma = row_for_fs(&snap, &gamma_fs).unwrap().clone();
    assert_eq!(alpha.kind, siv_tree::TreeNodeKind::Folder);
    assert_eq!(alpha.depth, root_row.depth + 1);
    assert!(alpha.has_children);
    assert!(beta.has_children); // unscanned → provisionally expandable

    // 3. Selecting a folder emits an open request and lazily loads its children.
    model.handle(TreeCommand::Select(gamma.path.clone()));
    let open = model.take_open_request().expect("select emits open request");
    assert_eq!(open.fs_path, gamma_fs);
    assert_eq!(open.namespace_path, gamma.path);
    let snap = pump_until(&mut model, "gamma scanned", timeout, |snap| {
        snap.row_for_path(&gamma.path)
            .is_some_and(|r| r.expanded && !r.loading && r.selected)
    });
    assert!(!snap.rows.iter().any(|r| r.name == "photo.jpg")); // files are not tree rows
    assert_eq!(snap.selected, Some(gamma.path.clone()));
    assert_eq!(snap.selected_fs.as_deref(), Some(gamma_fs.as_path()));

    // 4. Keyboard navigation: Left moves to parent (and emits open request for it).
    model.handle(TreeCommand::Key(TreeKey::Left));
    let open = model.take_open_request().expect("left opens parent");
    assert_eq!(open.fs_path, root);
    assert_eq!(model.snapshot().selected, Some(root_row.path.clone()));
    // Right on the expanded, loaded root enters its first visible child.
    model.handle(TreeCommand::Key(TreeKey::Right));
    let open = model.take_open_request().expect("right opens first child");
    assert_eq!(open.fs_path, root.join(".hidden_dir"));
    assert_eq!(
        model.snapshot().selected,
        Some(model.snapshot().row_for_path(&root.join(".hidden_dir")).unwrap().path.clone())
    );

    // 5. Refresh keeps selection and replaces children from disk.
    model.handle(TreeCommand::Select(alpha.path.clone()));
    let _ = model.take_open_request();
    pump_until(&mut model, "alpha scanned", timeout, |snap| {
        snap.row_for_path(&alpha.path)
            .is_some_and(|r| r.expanded && !r.loading)
    });
    let snap = model.snapshot();
    assert!(snap.rows.iter().any(|r| r.fs_path == alpha_fs.join("sub")));
    model.handle(TreeCommand::Refresh(Some(alpha.path.clone())));
    let snap = pump_until(&mut model, "alpha refreshed", timeout, |snap| {
        snap.row_for_path(&alpha.path)
            .is_some_and(|r| r.expanded && !r.loading && r.has_children && r.selected)
    });
    assert!(snap.rows.iter().any(|r| r.fs_path == alpha_fs.join("sub")));
    assert_eq!(snap.selected, Some(alpha.path.clone()));
    assert!(model.take_open_request().is_none()); // refresh never opens

    // 6. Cancellation: expand then collapse before pumping; the scan result is discarded.
    model.handle(TreeCommand::Expand(beta.path.clone()));
    model.handle(TreeCommand::Collapse(beta.path.clone()));
    // Wait until the worker has had time to deliver a (now stale) result.
    std::thread::sleep(Duration::from_millis(150));
    for _ in 0..20 {
        model.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    let snap = model.snapshot();
    let beta_row = snap.row_for_path(&beta.path).unwrap();
    assert!(!beta_row.expanded);
    assert!(!beta_row.loading);
    assert!(!snap.rows.iter().any(|r| r.fs_path == beta_fs.join("notes.txt")));
    assert!(!beta_row.has_children || !beta_row.expanded);
    // Selection was untouched by the cancelled expand.
    assert_eq!(snap.selected, Some(alpha.path.clone()));

    // Expanding again reloads and succeeds.
    model.handle(TreeCommand::Expand(beta.path.clone()));
    let snap = pump_until(&mut model, "beta loaded after cancel", timeout, |snap| {
        snap.row_for_path(&beta.path)
            .is_some_and(|r| r.expanded && !r.loading)
    });
    let beta_row = snap.row_for_path(&beta.path).unwrap();
    assert!(!beta_row.has_children); // beta has no subdirectories, only a text file

    // 7. images_only filter: scanned folders without images disappear; roots/ancestors stay.
    model.handle(TreeCommand::SetFilter {
        images_only: true,
        show_hidden: true,
    });
    let snap = model.snapshot();
    let visible = |snap: &TreeSnapshot, fs: &Path| row_for_fs(snap, fs).is_some();
    assert!(!visible(&snap, &beta_fs)); // scanned, no images anywhere in subtree
    assert!(visible(&snap, &root.join("empty"))); // unscanned yet → provisionally visible
    drop(snap);
    model.handle(TreeCommand::SetFilter {
        images_only: false,
        show_hidden: true,
    });
    let snap = model.snapshot();
    assert!(row_for_fs(&snap, &beta_fs).is_some());

    // Scan "empty" so images_only can classify it, then turn the filter on.
    model.handle(TreeCommand::Expand(root.join("empty")));
    pump_until(&mut model, "empty scanned", timeout, |snap| {
        snap.rows
            .iter()
            .find(|r| r.fs_path == root.join("empty"))
            .is_some_and(|r| !r.loading && r.expanded)
    });
    model.handle(TreeCommand::SetFilter {
        images_only: true,
        show_hidden: true,
    });
    let snap = model.snapshot();
    assert!(!row_for_fs(&snap, &beta_fs).is_some());
    assert!(!row_for_fs(&snap, &root.join("empty")).is_some());
    assert!(row_for_fs(&snap, &alpha_fs).is_some()); // contains img1.png directly
    assert!(row_for_fs(&snap, &gamma_fs).is_some()); // contains photo.jpg directly
    // Ancestors are visible even if they hold no direct images, because alpha/gamma count.
    assert!(row_for_fs(&snap, &root).is_some());

    // 8. Filter off: every child (including the hidden.dot folder) is listed again.
    // (The show_hidden filter itself is covered by unit tests: on Windows the temp tree sits
    // under the hidden AppData folder, so hiding hidden ancestors would hide the whole tree.)
    model.handle(TreeCommand::SetFilter {
        images_only: false,
        show_hidden: true,
    });
    let snap = model.snapshot();
    assert!(row_for_fs(&snap, &root.join(".hidden_dir")).is_some());
    assert!(row_for_fs(&snap, &alpha_fs).is_some());
    assert_eq!(model.snapshot().filter, TreeFilter { images_only: false, show_hidden: true });

    // 9. Sorting: descending name order mirrors ascending order.
    model.handle(TreeCommand::SetSort {
        column: TreeSortColumn::Name,
        ascending: false,
    });
    let snap = model.snapshot();
    let names: Vec<String> = snap
        .rows
        .iter()
        .filter(|r| r.fs_path.parent() == Some(root.as_path()))
        .map(|r| r.name.clone())
        .collect();
    assert_eq!(names, vec!["gamma", "empty", "beta", "alpha", ".hidden_dir"]);
    assert_eq!(snap.sort.column, TreeSortColumn::Name);
    assert!(!snap.sort.ascending);

    // 10. Pump is quiet once everything is loaded, and no stray open requests exist.
    let _ = model.pump();
    let changed_again = model.pump();
    if model.snapshot().any_loading {
        // A pending scan may still be in flight; drain it.
        pump_until(&mut model, "idle", timeout, |snap| !snap.any_loading);
    } else {
        assert!(!changed_again);
    }
    assert!(model.take_open_request().is_none());
}

#[test]
fn worker_error_sets_row_error_and_reports_no_children() {
    let fixture = TempFixture::new("err");
    let root = fixture.path.clone();
    fixture.dir("ok");

    let mut model = TreeModel::new(TreeConfig::noop_wake().with_root(root.clone()));
    let timeout = Duration::from_secs(20);
    let snap = pump_until(&mut model, "root row", timeout, |snap| {
        row_for_fs(snap, &root).is_some()
    });
    let root_path = row_for_fs(&snap, &root).unwrap().path.clone();
    model.handle(TreeCommand::Expand(root_path));
    pump_until(&mut model, "root loaded", timeout, |snap| {
        row_for_fs(snap, &root).is_some_and(|r| r.expanded && !r.loading && r.has_children)
    });

    // Select a folder that does not exist on disk: the reveal chain links it under root and
    // the real worker reports a read_dir error on its row.
    let missing = root.join("missing_folder");
    model.handle(TreeCommand::Select(missing.clone()));
    let open = model.take_open_request().expect("select emits open request");
    assert_eq!(open.fs_path, missing);
    let snap = pump_until(&mut model, "missing folder error", timeout, |snap| {
        row_for_fs(snap, &missing).is_some_and(|r| !r.loading && r.error.is_some())
    });
    let row = row_for_fs(&snap, &missing).unwrap();
    assert!(row.error.as_deref().unwrap().starts_with("Failed to read directory"));
    assert!(!row.has_children);
    assert_eq!(row.depth, 1 + row_for_fs(&snap, &root).map(|r| r.depth).unwrap_or(0));
}
