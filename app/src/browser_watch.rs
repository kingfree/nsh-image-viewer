// SPDX-License-Identifier: GPL-3.0-only
//! File-system watch + browser pump: keeps the navigation history aligned with the viewer's
//! current folder, runs a debounced `ReadDirectoryChangesW` watcher on the shown folder and
//! refreshes the image list and the selected tree node when files change.
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! `src/store/directoryWatch.ts` (dirty flags + coalesced refresh) and
//! `ext/explorer-fs/src/watch.rs` / `ext/disk-tree/src/watch.rs` (watcher lifecycle).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use siv_browser::NavHistory;
use siv_browser::watch::DirWatcher;

use crate::state::AppState;

impl AppState {
    /// Engine pump hook (called from `pump_and_sync` on every wake): keeps the navigation
    /// history and the folder watcher aligned with the viewer's current folder, then
    /// delivers debounced file-system changes.
    pub fn pump_browser(&self) {
        self.sync_nav_history();
        // The browser list follows the viewer's current folder (address bar, breadcrumb, Up,
        // Back/Forward, folder row click, tree selection, folder picker or startup restore).
        let folder = self.folder.get_untracked();
        self.sync_image_list_with_selection(folder.as_deref().map(std::path::Path::new));
        self.sync_watch_target();
        self.pump_watch();
    }

    /// Pushes the viewer's current folder into the back/forward history when it changed
    /// (navigation via tree, address bar, folder picker, file open or startup restore).
    fn sync_nav_history(&self) {
        let Some(folder) = self.folder.get_untracked() else {
            return;
        };
        let changed = {
            let mut history = self.nav_history.borrow_mut();
            if history.is_current(&folder) {
                false
            } else {
                history.push(&folder);
                true
            }
        };
        if changed {
            self.nav_rev.update(|rev| *rev = rev.wrapping_add(1));
        }
    }

    /// Starts / stops the folder watcher so it always watches the viewer's current folder.
    fn sync_watch_target(&self) {
        let target = self.folder.get_untracked().map(PathBuf::from);
        let same = {
            let current = self.watch_dir.borrow();
            match (current.as_deref(), target.as_deref()) {
                (Some(a), Some(b)) => siv_browser::same_path_key(a) == siv_browser::same_path_key(b),
                (None, None) => true,
                _ => false,
            }
        };
        if same {
            return;
        }
        // Stop the old watcher (dropping signals its thread to cancel and exit) and clear
        // pending changes / any armed debounce timer.
        *self.watch.borrow_mut() = None;
        self.watch_debounce.borrow_mut().clear();
        self.watch_dirty.store(false, Ordering::Release);
        self.watch_timer.set(self.watch_timer.get().wrapping_add(1));
        *self.watch_dir.borrow_mut() = target.clone();
        let Some(dir) = target else {
            return;
        };
        let dirty = Arc::clone(&self.watch_dirty);
        let tx = self.wake_tx.clone();
        let watcher = DirWatcher::start(&dir, false, move || {
            dirty.store(true, Ordering::Release);
            let _ = tx.send(());
        });
        match watcher {
            Ok(watcher) => *self.watch.borrow_mut() = Some(watcher),
            Err(err) => log::warn!(target: "app.browser.watch", "watching {} failed: {err}", dir.display()),
        }
    }

    /// Engine-thread debounce pump: notes dirty events from the watcher thread, delivers the
    /// change once the quiet period elapsed (or the max delay passed) and arms one background
    /// timer for the remaining delay. Never blocks.
    pub fn pump_watch(&self) {
        if self.watch_dirty.swap(false, Ordering::AcqRel) {
            self.watch_debounce.borrow_mut().note(Instant::now());
        }
        let now = Instant::now();
        let due = self.watch_debounce.borrow_mut().take_due(now);
        if due {
            self.on_watched_folder_changed();
            return;
        }
        let remaining = self.watch_debounce.borrow().remaining(now);
        if let Some(remaining) = remaining {
            let token = self.watch_timer.get().wrapping_add(1);
            self.watch_timer.set(token);
            let state = self.clone();
            self.set_bg_timeout(remaining + Duration::from_millis(15), move || {
                if state.watch_timer.get() != token {
                    return;
                }
                let _ = state.wake_tx.send(());
            });
        }
    }

    /// A watched folder changed: re-list the image list (thumbnails stay cached by
    /// path/size/mtime, so unchanged files do not re-decode) and refresh the selected tree
    /// node's children. Both run on workers; the engine thread only schedules them.
    pub fn on_watched_folder_changed(&self) {
        let Some(dir) = self.watch_dir.borrow().clone() else {
            return;
        };
        log::debug!(target: "app.browser.watch", "folder changed: {}", dir.display());
        // The shared directory listing is stale now.
        siv_core::dir_cache::invalidate_dir(&dir);
        let dir_key = siv_browser::same_path_key(&dir);
        let listing_same = self.image_list.with_untracked(|list| {
            list.dir
                .as_deref()
                .is_some_and(|current| siv_browser::same_path_key(current) == dir_key)
        });
        if listing_same {
            self.refresh_image_list();
        }
        let tree_selected_same = self.tree_snapshot.with_untracked(|snapshot| {
            snapshot
                .as_ref()
                .and_then(|snap| snap.selected_fs.as_deref())
                .is_some_and(|selected| siv_browser::same_path_key(selected) == dir_key)
        });
        if tree_selected_same {
            self.handle_tree_command(siv_tree::TreeCommand::Refresh(None));
        }
    }
}

/// Creates the navigation history for `AppState::new` (kept here so `state.rs` only names
/// one module for the browser runtime pieces).
pub fn new_nav_history() -> std::rc::Rc<std::cell::RefCell<NavHistory>> {
    std::rc::Rc::new(std::cell::RefCell::new(NavHistory::new()))
}
