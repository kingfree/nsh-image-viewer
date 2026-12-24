// SPDX-License-Identifier: GPL-3.0-only
//! Headless directory-tree model (`TreeModel`).
//!
//! Adapted from upstream `src/app/directory_tree/mod.rs` (tree state, commands, children
//! request/result application, Places initialization, selection/reveal), the state parts of
//! `app.rs` (event processing, Places apply) and `domains.rs` (snapshot publish). The egui
//! view/chrome (`ui.rs`, `view.rs`), image list and strip previews are out of scope.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use crossbeam_channel::{Receiver, Sender, TryRecvError, TrySendError};
use parking_lot::Mutex;
use siv_core::directory_tree_places::{DirectoryTreePlaces, KnownFolderEntry};
use siv_core::path_location::is_unc_path;

use crate::keyboard_nav::{self, NavInput, NavOutcome};
use crate::namespace;
use crate::node_store::{DirectoryTreeNodeArena, InsertNodeError, TreeNode};
use crate::sort::{self, TreeSort, TreeSortColumn};
use crate::workers::{self, ChildEntry, ChildrenRequest, ChildrenResult, Waker};
use crate::{
    MAX_DIRECTORY_TREE_NODES, MAX_DIRECTORY_TREE_REVEAL_DEPTH, OpenRequest, TreeCommand,
    TreeConfig, TreeFilter, TreeKey, TreeRow, TreeSnapshot, TreeNodeKind,
};

/// Max worker results applied in one `pump` call (the rest wake another pump).
const MAX_RESULTS_PER_PUMP: usize = 256;
const NODES_CAP_ERROR: &str = "Directory tree node limit reached";

struct SnapshotCache {
    revision: Option<u64>,
    snapshot: TreeSnapshot,
}

/// Headless directory-tree model. Lives on the engine thread behind a mutex.
pub struct TreeModel {
    // --- configuration -----------------------------------------------------------------
    max_nodes: usize,
    sort: TreeSort,
    filter: TreeFilter,

    // --- tree state (upstream `DirectoryTreeTreeState`) ----------------------------------
    nodes: DirectoryTreeNodeArena,
    places_loaded: bool,
    places_loading: bool,
    places_error: Option<String>,
    workers_available: bool,
    known_folders: Vec<KnownFolderEntry>,
    /// Places drive mount roots (filesystem paths); avoids duplicating drive subtrees.
    places_drive_roots: HashSet<PathBuf>,
    /// UNC share roots shown under Network (filesystem paths).
    network_share_roots: HashSet<PathBuf>,
    network_label: String,
    network_visible: bool,
    /// Extra top-level roots requested before Places load (config `root`).
    custom_roots: Vec<PathBuf>,
    selected_fs_path: Option<PathBuf>,
    /// Tree-node key last selected in the folder pane (distinct from `selected_fs_path`
    /// when aliases share a filesystem path).
    selected_namespace_path: Option<PathBuf>,
    /// Namespace node awaiting selection of its first child after an asynchronous load.
    pending_select_first_child_of: Option<PathBuf>,
    /// Bumped when Places reload, invalidating all in-flight children results.
    generation: u64,

    // --- workers -------------------------------------------------------------------------
    request_tx: Option<Sender<ChildrenRequest>>,
    result_rx: Receiver<ChildrenResult>,
    shutdown: Arc<AtomicBool>,
    deferred_requests: VecDeque<ChildrenRequest>,
    next_request_id: u64,
    /// Latest scheduled request per namespace node: `(request_id, cancel_token)`.
    pending_cancels: HashMap<PathBuf, (u64, Arc<AtomicBool>)>,
    places_rx: Option<Receiver<Result<DirectoryTreePlaces, String>>>,
    waker: Waker,

    // --- output --------------------------------------------------------------------------
    open_requests: VecDeque<OpenRequest>,
    revision: u64,
    unreported_change: bool,
    snapshot_cache: Mutex<SnapshotCache>,
}

impl TreeModel {
    /// Create the model and spawn its worker thread (non-blocking). With `config.places`
    /// set, the Places load starts immediately on a detached worker thread.
    pub fn new(config: TreeConfig) -> Self {
        let TreeConfig {
            wake,
            places,
            images_only,
            show_hidden,
            sort_column,
            sort_ascending,
            root,
            max_nodes,
        } = config;
        let waker = Waker::new(wake);
        let (request_tx, result_rx, shutdown) = workers::spawn_children_worker(waker.clone());
        let workers_available = request_tx.is_some();
        let mut model = Self {
            max_nodes: if max_nodes == 0 {
                MAX_DIRECTORY_TREE_NODES
            } else {
                max_nodes
            },
            sort: TreeSort {
                column: sort_column,
                ascending: sort_ascending,
            },
            filter: TreeFilter {
                images_only,
                show_hidden,
            },
            nodes: DirectoryTreeNodeArena::new(),
            places_loaded: false,
            places_loading: false,
            places_error: None,
            workers_available,
            known_folders: Vec::new(),
            places_drive_roots: HashSet::new(),
            network_share_roots: HashSet::new(),
            network_label: String::new(),
            network_visible: false,
            custom_roots: Vec::new(),
            selected_fs_path: None,
            selected_namespace_path: None,
            pending_select_first_child_of: None,
            generation: 0,
            request_tx,
            result_rx,
            shutdown,
            deferred_requests: VecDeque::new(),
            next_request_id: 0,
            pending_cancels: HashMap::new(),
            places_rx: None,
            waker,
            open_requests: VecDeque::new(),
            revision: 0,
            unreported_change: true,
            snapshot_cache: Mutex::new(SnapshotCache {
                revision: None,
                snapshot: empty_snapshot(),
            }),
        };
        if let Some(root) = root {
            model.set_custom_root(root);
        }
        if places {
            model.request_places_load(false);
        }
        model
    }

    /// Handle a command (cheap, non-blocking). Any state change marks the model dirty so the
    /// next `pump` returns `true`.
    pub fn handle(&mut self, cmd: TreeCommand) {
        match cmd {
            TreeCommand::LoadPlaces => self.request_places_load(false),
            TreeCommand::Expand(path) => {
                if let Some(ns) = self.resolve_existing_key(&path) {
                    self.expand_key(&ns);
                }
            }
            TreeCommand::Collapse(path) => {
                if let Some(ns) = self.resolve_existing_key(&path) {
                    self.collapse_key(&ns);
                }
            }
            TreeCommand::Toggle(path) => {
                if let Some(ns) = self.resolve_existing_key(&path) {
                    self.toggle_key(&ns);
                }
            }
            TreeCommand::Select(path) | TreeCommand::Activate(path) => self.select_path(&path),
            TreeCommand::Refresh(target) => match target {
                Some(path) => {
                    if let Some(ns) = self.resolve_existing_key(&path) {
                        self.refresh_key(&ns);
                    }
                }
                None => self.refresh_selected(),
            },
            TreeCommand::SetSort { column, ascending } => self.set_sort(column, ascending),
            TreeCommand::SetFilter {
                images_only,
                show_hidden,
            } => self.set_filter(images_only, show_hidden),
            TreeCommand::Key(key) => self.handle_key(key),
        }
    }

    /// Drain worker results non-blockingly and apply lazy scans / refresh / Places reloads.
    /// Returns `true` when anything changed since the last `pump` (including commands handled
    /// via `handle`).
    pub fn pump(&mut self) -> bool {
        self.waker.reset();

        if let Some(rx) = self.places_rx.as_ref() {
            match rx.try_recv() {
                Ok(result) => {
                    self.places_rx = None;
                    match result {
                        Ok(places) => self.apply_places(places),
                        Err(err) => {
                            self.places_loading = false;
                            self.places_error = Some(err);
                            self.mark_dirty();
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.places_rx = None;
                    self.places_loading = false;
                    self.places_error = Some("Places loader exited unexpectedly".to_string());
                    self.mark_dirty();
                }
            }
        }

        let mut drained = 0usize;
        while drained < MAX_RESULTS_PER_PUMP {
            match self.result_rx.try_recv() {
                Ok(result) => {
                    drained += 1;
                    let namespace_path = result.namespace_path.clone();
                    if self.apply_children_result(result).is_some()
                        && let Some((child_ns, child_fs)) =
                            self.take_pending_first_child_selection(&namespace_path)
                    {
                        self.select_resolved(&child_ns, child_fs);
                    }
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        if drained == MAX_RESULTS_PER_PUMP && !self.result_rx.is_empty() {
            // More results are waiting; ask the engine to pump again.
            self.waker.notify();
        }

        let deferred = std::mem::take(&mut self.deferred_requests);
        for request in deferred {
            self.dispatch(request);
        }

        std::mem::take(&mut self.unreported_change)
    }

    /// Current snapshot (cached until the model changes).
    pub fn snapshot(&self) -> TreeSnapshot {
        let revision = self.revision;
        let mut cache = self.snapshot_cache.lock();
        if cache.revision != Some(revision) {
            cache.snapshot = self.build_snapshot();
            cache.revision = Some(revision);
        }
        cache.snapshot.clone()
    }

    /// Take the next `OpenFolder` intent emitted by `Select` / `Activate` / keyboard
    /// navigation / deferred first-child selection. The app forwards `fs_path` to
    /// `ViewerCommand::OpenFolder`.
    pub fn take_open_request(&mut self) -> Option<OpenRequest> {
        self.open_requests.pop_front()
    }

    fn mark_dirty(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.unreported_change = true;
    }

    fn dispatch(&mut self, request: ChildrenRequest) {
        let namespace_path = request.namespace_path.clone();
        let Some(tx) = self.request_tx.as_ref() else {
            self.mark_request_failed(&namespace_path, workers::ERR_WORKERS_UNAVAILABLE);
            return;
        };
        match tx.try_send(request) {
            Ok(()) => {}
            Err(TrySendError::Full(request)) => self.deferred_requests.push_back(request),
            Err(TrySendError::Disconnected(_)) => {
                self.request_tx = None;
                self.workers_available = false;
                self.mark_request_failed(&namespace_path, workers::ERR_WORKERS_UNAVAILABLE);
            }
        }
    }

    fn mark_request_failed(&mut self, namespace_path: &Path, error: &str) {
        if let Some((_, token)) = self.pending_cancels.remove(namespace_path) {
            token.store(true, AtomicOrdering::Release);
        }
        if let Some(node) = self.nodes.get_mut(namespace_path) {
            node.loading = false;
            node.request_id = 0;
            node.error = Some(error.to_string());
        }
        self.mark_dirty();
    }

    /// Mark `ns` loading (if not loaded / loading) and build a request with a fresh id and
    /// cancel token. Any previous pending token for `ns` is cancelled.
    fn start_children_load(&mut self, ns: &Path) -> Option<ChildrenRequest> {
        let fs_path = {
            let node = self.nodes.get_mut(ns)?;
            if node.children_loaded || node.loading {
                return None;
            }
            node.loading = true;
            node.error = None;
            node.request_id = 0;
            node.fs_path.clone()
        };
        self.next_request_id = self.next_request_id.wrapping_add(1);
        if self.next_request_id == 0 {
            self.next_request_id = 1;
        }
        let request_id = self.next_request_id;
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some((_, old)) = self
            .pending_cancels
            .insert(ns.to_path_buf(), (request_id, cancel.clone()))
        {
            old.store(true, AtomicOrdering::Release);
        }
        if let Some(node) = self.nodes.get_mut(ns) {
            node.request_id = request_id;
        }
        Some(ChildrenRequest {
            namespace_path: ns.to_path_buf(),
            fs_path,
            generation: self.generation,
            request_id,
            cancel,
        })
    }

    fn expand_key(&mut self, ns: &Path) {
        let should_load = {
            let Some(node) = self.nodes.get_mut(ns) else {
                return;
            };
            node.expanded = true;
            !node.children_loaded && !node.loading
        };
        if should_load {
            if let Some(request) = self.start_children_load(ns) {
                self.dispatch(request);
            }
        }
        self.mark_dirty();
    }

    fn collapse_key(&mut self, ns: &Path) {
        let changed = {
            let Some(node) = self.nodes.get_mut(ns) else {
                return;
            };
            if !node.expanded {
                return;
            }
            node.expanded = false;
            if node.loading {
                node.loading = false;
                node.request_id = 0;
                true
            } else {
                false
            }
        };
        if changed {
            if let Some((_, token)) = self.pending_cancels.remove(ns) {
                token.store(true, AtomicOrdering::Release);
            }
        }
        self.mark_dirty();
    }

    fn toggle_key(&mut self, ns: &Path) {
        let Some(expanded) = self.nodes.get(ns).map(|node| node.expanded) else {
            return;
        };
        if expanded {
            self.collapse_key(ns);
        } else {
            self.expand_key(ns);
        }
    }

    fn refresh_key(&mut self, ns: &Path) {
        if namespace::is_places_sentinel_namespace_path(ns) {
            // Curated children come from Places, not read_dir: re-enumerate Places instead.
            self.request_places_load(true);
            return;
        }
        {
            let Some(node) = self.nodes.get_mut(ns) else {
                return;
            };
            node.expanded = true;
            node.children_loaded = false;
            node.children.clear();
            node.error = None;
            node.loading = false;
            node.request_id = 0;
        }
        if let Some((_, token)) = self.pending_cancels.remove(ns) {
            token.store(true, AtomicOrdering::Release);
        }
        if let Some(request) = self.start_children_load(ns) {
            self.dispatch(request);
        }
        self.mark_dirty();
    }

    fn refresh_selected(&mut self) {
        let Some(ns) = self
            .selected_namespace_path
            .clone()
            .or_else(|| {
                self.selected_fs_path
                    .as_ref()
                    .and_then(|fs| self.namespace_path_for_fs_path(fs))
            })
        else {
            return;
        };
        if self.nodes.contains_key(&ns) {
            self.refresh_key(&ns);
        }
    }

    fn begin_expand_toward_first_child(&mut self, ns: &Path) {
        if !self.nodes.contains_key(ns) {
            return;
        }
        self.pending_select_first_child_of = Some(ns.to_path_buf());
        self.mark_dirty();
        let (need_load, ready) = {
            let Some(node) = self.nodes.get_mut(ns) else {
                return;
            };
            node.expanded = true;
            (
                !node.children_loaded && !node.loading,
                node.children_loaded && !node.loading,
            )
        };
        if need_load {
            if let Some(request) = self.start_children_load(ns) {
                self.dispatch(request);
            }
        }
        if ready {
            if let Some((child_ns, child_fs)) = self.take_pending_first_child_selection(ns) {
                self.select_resolved(&child_ns, child_fs);
            }
        }
    }

    /// Consume a deferred first-child selection once its matching namespace finishes loading.
    fn take_pending_first_child_selection(
        &mut self,
        loaded_namespace: &Path,
    ) -> Option<(PathBuf, PathBuf)> {
        let pending_matches = self
            .pending_select_first_child_of
            .as_ref()
            .is_some_and(|pending| pending.as_os_str() == loaded_namespace.as_os_str());
        if !pending_matches {
            return None;
        }
        let still_selected = self
            .selected_namespace_path
            .as_ref()
            .is_some_and(|selected| selected.as_os_str() == loaded_namespace.as_os_str());
        if !still_selected {
            self.pending_select_first_child_of = None;
            return None;
        }
        let first_child = self
            .nodes
            .get(loaded_namespace)
            .and_then(|node| {
                node.children
                    .iter()
                    .find(|child| self.row_visible(child))
                    .cloned()
            });
        self.pending_select_first_child_of = None;
        let first_child = first_child?;
        if namespace::is_places_sentinel_namespace_path(&first_child) {
            return None;
        }
        let fs_path = self
            .nodes
            .get(&first_child)
            .map(|node| node.fs_path.clone())
            .unwrap_or_else(|| first_child.clone());
        Some((first_child, fs_path))
    }

    fn select_path(&mut self, path: &Path) {
        let normalized = namespace::normalize_tree_namespace_path(path.to_path_buf());
        if namespace::is_places_sentinel_namespace_path(&normalized) {
            if self.nodes.contains_key(&normalized) {
                self.toggle_key(&normalized);
            }
            return;
        }
        let (ns, fs) = if namespace::is_tree_namespace_path(&normalized) {
            if let Some(node) = self.nodes.get(&normalized) {
                (normalized.clone(), node.fs_path.clone())
            } else if let Some(fs) = self.fs_path_for_namespace_node(&normalized) {
                (normalized.clone(), fs)
            } else {
                return;
            }
        } else {
            let mapped = self.namespace_path_for_fs_path(&normalized).or_else(|| {
                self.nodes
                    .iter()
                    .find(|(_, node)| node.fs_path == normalized)
                    .map(|(key, _)| key.clone())
            });
            match mapped {
                Some(ns) => (ns, normalized.clone()),
                None => return,
            }
        };
        self.select_resolved(&ns, fs);
    }

    /// Select a resolved namespace node: update selection, reveal ancestors, expand/load the
    /// node, and emit an open request.
    fn select_resolved(&mut self, ns: &Path, fs: PathBuf) {
        let normalized = namespace::normalize_tree_namespace_path(ns.to_path_buf());
        if namespace::is_places_sentinel_namespace_path(&normalized) {
            self.toggle_key(&normalized);
            return;
        }
        self.set_selected_namespace_node(normalized.clone(), fs.clone());
        self.reveal_selected();
        self.expand_key(&normalized);
        self.open_requests.push_back(OpenRequest {
            namespace_path: normalized,
            fs_path: fs,
        });
        self.mark_dirty();
    }

    fn set_selected_namespace_node(&mut self, namespace_path: PathBuf, dir: PathBuf) {
        let namespace_path = namespace::normalize_tree_namespace_path(namespace_path);
        if self
            .pending_select_first_child_of
            .as_ref()
            .is_some_and(|pending| pending.as_os_str() != namespace_path.as_os_str())
        {
            self.pending_select_first_child_of = None;
        }
        if is_unc_path(&dir) {
            self.ensure_network_visible();
            if let Some(share_root) = namespace::unc_share_root(&dir) {
                self.ensure_network_share_mounted(&share_root);
            }
        }
        self.selected_fs_path = Some(dir.clone());
        self.selected_namespace_path = Some(namespace_path.clone());
        let display_name = self
            .known_folders
            .iter()
            .find(|entry| entry.fs_path == dir && entry.namespace_path == namespace_path)
            .map(|entry| entry.display_name.clone())
            .unwrap_or_else(|| namespace::directory_display_name(&dir));
        let max_nodes = self.max_nodes;
        let _ = self.nodes.or_insert_with(namespace_path, max_nodes, || {
            TreeNode::pending(display_name, dir)
        });
        self.mark_dirty();
    }

    fn reveal_and_expand_selection(&mut self) {
        self.reveal_selected();
        let target = self.selected_namespace_path.clone().or_else(|| {
            self.selected_fs_path
                .as_ref()
                .and_then(|fs| self.namespace_path_for_fs_path(fs))
        });
        if let Some(ns) = target {
            if self.nodes.contains_key(&ns) {
                self.expand_key(&ns);
            }
        }
    }

    /// Expand ancestors on the selection's namespace chain (queueing child loads for unloaded
    /// ancestors) and ensure the selected leaf node exists, mirroring upstream
    /// `reveal_selected_namespace`.
    fn reveal_selected(&mut self) {
        let Some(selected_tree_key) = self.selected_namespace_path.clone().or_else(|| {
            self.selected_fs_path
                .as_ref()
                .and_then(|dir| self.namespace_path_for_fs_path(dir))
        }) else {
            return;
        };
        let mut chain = namespace::namespace_path_ancestor_chain(&selected_tree_key);
        if chain.is_empty() {
            if self.nodes.contains_key(&selected_tree_key) {
                chain.push(selected_tree_key.clone());
            } else {
                return;
            }
        }
        if chain.len() > MAX_DIRECTORY_TREE_REVEAL_DEPTH {
            chain.truncate(MAX_DIRECTORY_TREE_REVEAL_DEPTH);
        }
        let selected_tree_key = chain.last().cloned().unwrap_or(selected_tree_key);

        if should_expand_this_pc_for_namespace_path(&selected_tree_key, &self.known_folders) {
            if let Some(node) = self
                .nodes
                .get_mut(&namespace::this_pc_namespace_path())
            {
                node.expanded = true;
            }
        }
        if let Some(selected_browse) = self.selected_fs_path.clone() {
            if is_unc_path(&selected_browse) {
                self.ensure_network_visible();
                if let Some(share_root) = namespace::unc_share_root(&selected_browse) {
                    self.ensure_network_share_mounted(&share_root);
                }
                if let Some(node) = self.nodes.get_mut(&namespace::network_namespace_path()) {
                    node.expanded = true;
                }
            }
        }

        let max_nodes = self.max_nodes;
        let mut requests: Vec<ChildrenRequest> = Vec::new();
        let mut reveal_chain_ok = true;
        for path in chain.iter().take(chain.len().saturating_sub(1)) {
            if namespace::is_places_sentinel_namespace_path(path) {
                continue;
            }
            let Some(browse) = self
                .fs_path_for_namespace_node(path)
                .or_else(|| self.nodes.get(path).map(|node| node.fs_path.clone()))
            else {
                reveal_chain_ok = false;
                break;
            };
            let display = namespace::directory_display_name(&browse);
            if self
                .nodes
                .or_insert_with(path.clone(), max_nodes, || TreeNode::pending(display, browse))
                .is_err()
            {
                reveal_chain_ok = false;
                break;
            }
            let should_load = {
                let Some(node) = self.nodes.get_mut(path) else {
                    reveal_chain_ok = false;
                    break;
                };
                node.expanded = true;
                !node.children_loaded && !node.loading
            };
            if should_load {
                if let Some(request) = self.start_children_load(path) {
                    requests.push(request);
                }
            }
        }

        let leaf_fs = self
            .fs_path_for_namespace_node(&selected_tree_key)
            .or_else(|| self.selected_fs_path.clone())
            .unwrap_or_else(|| selected_tree_key.clone());
        let leaf_display = self
            .known_folders
            .iter()
            .find(|entry| entry.namespace_path == selected_tree_key)
            .map(|entry| entry.display_name.clone())
            .unwrap_or_else(|| namespace::directory_display_name(&leaf_fs));
        let _ = self
            .nodes
            .or_insert_with(selected_tree_key.clone(), max_nodes, || {
                TreeNode::pending(leaf_display, leaf_fs)
            });

        if reveal_chain_ok {
            self.link_revealed_selection_to_parents(&selected_tree_key, &chain);
        }
        for request in requests {
            self.dispatch(request);
        }
        self.mark_dirty();
    }

    /// Ensure expanded, loaded ancestors list each child on the reveal chain for UI rendering.
    fn link_revealed_selection_to_parents(&mut self, selected_tree_key: &Path, chain: &[PathBuf]) {
        let selected_is_known_folder = self
            .known_folders
            .iter()
            .any(|entry| entry.namespace_path == selected_tree_key);
        let mut touched: Vec<PathBuf> = Vec::new();
        for window in chain.windows(2) {
            let parent_key = &window[0];
            let child_key = &window[1];
            if namespace::is_places_sentinel_namespace_path(parent_key) {
                continue;
            }
            if namespace::is_this_pc_namespace_path(parent_key)
                && (selected_is_known_folder
                    && child_key.as_os_str() == selected_tree_key.as_os_str()
                    || self
                        .known_folders
                        .iter()
                        .any(|entry| entry.namespace_path == *child_key))
            {
                continue;
            }
            let Some(parent) = self.nodes.get_mut(parent_key) else {
                continue;
            };
            if parent.expanded
                && parent.children_loaded
                && !parent
                    .children
                    .iter()
                    .any(|child| child.as_os_str() == child_key.as_os_str())
            {
                parent.children.push(child_key.clone());
                touched.push(parent_key.clone());
            }
        }
        if !touched.is_empty() {
            for key in &touched {
                dedupe_children(&mut self.nodes, key);
                sort_arena_children(&mut self.nodes, key, self.sort);
            }
            self.mark_dirty();
        }
    }

    fn resolve_existing_key(&self, path: &Path) -> Option<PathBuf> {
        let normalized = namespace::normalize_tree_namespace_path(path.to_path_buf());
        if self.nodes.contains_key(&normalized) {
            return Some(normalized);
        }
        if namespace::is_tree_namespace_path(&normalized) {
            return None;
        }
        if let Some(mapped) = self.namespace_path_for_fs_path(&normalized) {
            if self.nodes.contains_key(&mapped) {
                return Some(mapped);
            }
        }
        self.nodes
            .iter()
            .find(|(_, node)| node.fs_path == normalized)
            .map(|(key, _)| key.clone())
    }

    // --- Places ------------------------------------------------------------------------------

    fn request_places_load(&mut self, force: bool) {
        if self.places_rx.is_some() {
            return;
        }
        if !force && (self.places_loaded || self.places_loading) {
            return;
        }
        self.places_loading = true;
        self.places_error = None;
        self.mark_dirty();
        match workers::spawn_places_loader(self.waker.clone()) {
            Ok(rx) => self.places_rx = Some(rx),
            Err(err) => {
                self.places_loading = false;
                self.places_error = Some(err);
            }
        }
    }

    fn apply_places(&mut self, places: DirectoryTreePlaces) {
        self.places_loading = false;
        self.places_error = None;
        self.initialize_places(places);

        let saved_fs = self.selected_fs_path.clone();
        if let Some(fs) = saved_fs {
            if is_unc_path(&fs) {
                self.ensure_network_visible();
                if let Some(share) = namespace::unc_share_root(&fs) {
                    self.ensure_network_share_mounted(&share);
                }
            }
            match self.namespace_path_for_fs_path(&fs) {
                Some(ns) => self.set_selected_namespace_node(ns, fs),
                None => {
                    self.selected_namespace_path = None;
                }
            }
        } else if let Some(ns) = self.selected_namespace_path.clone() {
            if !self.nodes.contains_key(&ns) {
                self.selected_namespace_path = None;
            }
        }
        self.reveal_and_expand_selection();
        self.mark_dirty();
    }

    fn upsert_node(&mut self, path: PathBuf, node: TreeNode) {
        let max_nodes = self.max_nodes;
        let fallback = node.clone();
        match self.nodes.or_insert_with(path.clone(), max_nodes, || fallback) {
            Ok(existing) => *existing = node,
            Err(InsertNodeError::CapReached) => {
                log::warn!("[Tree] Node cap reached inserting {}", path.display());
            }
            Err(InsertNodeError::IdOverflow) => {
                log::error!("[Tree] Node arena id overflow inserting {}", path.display());
            }
        }
    }

    /// Reset tree nodes to Places roots (known folders, This PC + drives, optional Network),
    /// bumping the generation so in-flight scans are discarded.
    fn initialize_places(&mut self, places: DirectoryTreePlaces) {
        self.generation = self.generation.wrapping_add(1);
        for (_, (_, token)) in self.pending_cancels.drain() {
            token.store(true, AtomicOrdering::Release);
        }
        self.deferred_requests.clear();
        self.places_loaded = true;
        let DirectoryTreePlaces {
            known_folders,
            drives,
            network_locations,
            this_pc_label,
            network_label,
        } = places;
        self.known_folders = known_folders;
        self.network_label = network_label;
        self.network_visible = false;
        self.places_drive_roots = drives.iter().map(|drive| drive.fs_path.clone()).collect();
        self.network_share_roots = network_locations
            .iter()
            .map(|entry| entry.fs_path.clone())
            .collect();

        let mut valid_keys: HashSet<PathBuf> = HashSet::new();
        let max_nodes = self.max_nodes;

        // This PC / Places sentinel with drive roots.
        let this_pc = namespace::this_pc_namespace_path();
        let drive_namespace_paths: Vec<PathBuf> = drives
            .iter()
            .map(|drive| namespace::drive_mount_namespace_path(&drive.fs_path))
            .collect();
        let this_pc_expanded = self.nodes.get(&this_pc).is_some_and(|node| node.expanded);
        let mut this_pc_node = TreeNode::curated(
            this_pc_label,
            namespace::this_pc_namespace_path(),
            true,
            drive_namespace_paths,
        );
        this_pc_node.expanded = this_pc_expanded;
        self.upsert_node(this_pc.clone(), this_pc_node);
        valid_keys.insert(this_pc);

        for entry in self.known_folders.clone() {
            valid_keys.insert(entry.namespace_path.clone());
            self.upsert_node(
                entry.namespace_path.clone(),
                TreeNode::curated(
                    entry.display_name.clone(),
                    entry.fs_path.clone(),
                    false,
                    Vec::new(),
                ),
            );
        }

        for drive in drives {
            let namespace_path = namespace::drive_mount_namespace_path(&drive.fs_path);
            valid_keys.insert(namespace_path.clone());
            if let Some(existing) = self.nodes.get(&namespace_path) {
                for child in &existing.children {
                    valid_keys.insert(child.clone());
                }
            }
            let _ = self
                .nodes
                .or_insert_with(namespace_path, max_nodes, || {
                    TreeNode::pending(drive.display_name, drive.fs_path)
                });
        }

        if !network_locations.is_empty() {
            let network = namespace::network_namespace_path();
            let network_children: Vec<PathBuf> = network_locations
                .iter()
                .map(|entry| namespace::network_share_namespace_path(&entry.fs_path))
                .collect();
            self.network_visible = true;
            valid_keys.insert(network.clone());
            let network_expanded = self.nodes.get(&network).is_some_and(|node| node.expanded);
            let mut network_node = TreeNode::curated(
                self.network_label.clone(),
                namespace::network_namespace_path(),
                true,
                network_children,
            );
            network_node.expanded = network_expanded;
            self.upsert_node(network.clone(), network_node);
            sort_arena_children(&mut self.nodes, &network, self.sort);
            for entry in network_locations {
                let namespace_path = namespace::network_share_namespace_path(&entry.fs_path);
                valid_keys.insert(namespace_path.clone());
                let _ = self
                    .nodes
                    .or_insert_with(namespace_path, max_nodes, || {
                        TreeNode::pending(entry.display_name, entry.fs_path)
                    });
            }
        }

        self.nodes.retain(|key| valid_keys.contains(key));
        self.reset_interrupted_children_loads();
        if let Some(pending) = self.pending_select_first_child_of.clone() {
            if !self.nodes.get(&pending).is_some_and(|node| node.loading) {
                self.pending_select_first_child_of = None;
            }
        }
        self.mark_dirty();
    }

    /// After a generation bump, invalidate cached directory listings so reveal reloads from disk.
    fn reset_interrupted_children_loads(&mut self) {
        let paths: Vec<PathBuf> = self.nodes.iter().map(|(path, _)| path.clone()).collect();
        for path in paths {
            if namespace::is_places_sentinel_namespace_path(&path)
                || namespace::is_this_pc_namespace_path(&path)
            {
                continue;
            }
            // Network children are curated from Places, not read_dir.
            if namespace::is_network_namespace_path(&path) {
                continue;
            }
            if let Some(node) = self.nodes.get_mut(&path) {
                node.loading = false;
                node.request_id = 0;
                node.children_loaded = false;
                node.children.clear();
                node.error = None;
            }
        }
        self.mark_dirty();
    }

    fn ensure_network_visible(&mut self) {
        let network = namespace::network_namespace_path();
        if self.network_visible && self.nodes.contains_key(&network) {
            return;
        }
        self.network_visible = true;
        if !self.nodes.contains_key(&network) {
            let label = if self.network_label.is_empty() {
                "Network".to_string()
            } else {
                self.network_label.clone()
            };
            self.upsert_node(
                network,
                TreeNode::curated(label, namespace::network_namespace_path(), true, Vec::new()),
            );
        }
        self.mark_dirty();
    }

    fn ensure_network_share_mounted(&mut self, share_root: &Path) {
        self.ensure_network_visible();
        let share_path = share_root.to_path_buf();
        let share_tree = namespace::network_share_namespace_path(&share_path);
        self.network_share_roots.insert(share_path.clone());
        let network = namespace::network_namespace_path();
        let mut added = false;
        if let Some(net) = self.nodes.get_mut(&network) {
            if !net
                .children
                .iter()
                .any(|child| child.as_os_str() == share_tree.as_os_str())
            {
                net.children.push(share_tree.clone());
                added = true;
            }
        }
        if added {
            dedupe_children(&mut self.nodes, &network);
            sort_arena_children(&mut self.nodes, &network, self.sort);
        }
        let max_nodes = self.max_nodes;
        let share_name = namespace::unc_share_display_name(&share_path);
        let _ = self.nodes.or_insert_with(share_tree, max_nodes, || {
            TreeNode::pending(share_name, share_path)
        });
        self.mark_dirty();
    }

    fn known_folder_for_fs_path(&self, path: &Path) -> Option<&KnownFolderEntry> {
        self.known_folders
            .iter()
            .filter(|entry| path == entry.fs_path.as_path() || path.starts_with(&entry.fs_path))
            .max_by_key(|entry| entry.fs_path.components().count())
    }

    fn places_mount_root_for_path(&self, path: &Path) -> Option<PathBuf> {
        self.places_drive_roots
            .iter()
            .filter(|root| path == root.as_path() || path.starts_with(root.as_path()))
            .max_by_key(|root| root.components().count())
            .cloned()
    }

    fn fs_path_for_namespace_node(&self, tree: &Path) -> Option<PathBuf> {
        if namespace::is_this_pc_namespace_path(tree) {
            return Some(namespace::this_pc_namespace_path());
        }
        if namespace::is_network_namespace_path(tree) {
            return Some(namespace::network_namespace_path());
        }
        if let Some(browse) = namespace::fs_path_for_known_folder_namespace(
            tree,
            self.known_folders
                .iter()
                .map(|entry| (entry.namespace_path.clone(), entry.fs_path.clone())),
        ) {
            return Some(browse);
        }
        if let Some(browse) = namespace::fs_path_for_mount_namespace(
            tree,
            self.places_drive_roots.iter().cloned(),
        ) {
            return Some(browse);
        }
        namespace::fs_path_for_network_share_namespace(
            tree,
            self.network_share_roots.iter().cloned(),
        )
    }

    /// Map a filesystem path to a namespace key when no persisted branch is available.
    ///
    /// Priority: known folder, UNC share, deepest Places mount root, then (before Places
    /// load) heuristic volume root, then Unix root `/` when it is a Places drive.
    fn namespace_path_for_fs_path(&self, dir: &Path) -> Option<PathBuf> {
        let max_depth = MAX_DIRECTORY_TREE_REVEAL_DEPTH;
        if let Some(entry) = self.known_folder_for_fs_path(dir) {
            let chain = namespace::namespace_ancestor_chain(
                &entry.namespace_path,
                &entry.fs_path,
                dir,
                max_depth,
            );
            return chain.last().cloned().or(Some(entry.namespace_path.clone()));
        }
        if is_unc_path(dir)
            && let Some(share) = namespace::unc_share_root(dir)
        {
            let share_tree = namespace::network_share_namespace_path(&share);
            let chain = namespace::namespace_ancestor_chain(&share_tree, &share, dir, max_depth);
            return chain.last().cloned().or(Some(share_tree));
        }
        if let Some(mount_root) = self.places_mount_root_for_path(dir) {
            let mount_tree = namespace::drive_mount_namespace_path(&mount_root);
            let chain = namespace::namespace_ancestor_chain(&mount_tree, &mount_root, dir, max_depth);
            return chain.last().cloned().or(Some(mount_tree));
        }
        if !self.places_loaded
            && let Some(mount_root) = namespace::volume_root_for_path(dir)
        {
            let mount_tree = namespace::drive_mount_namespace_path(&mount_root);
            let chain = namespace::namespace_ancestor_chain(&mount_tree, &mount_root, dir, max_depth);
            return chain.last().cloned().or(Some(mount_tree));
        }
        if self
            .places_drive_roots
            .iter()
            .any(|root| root.as_os_str() == std::ffi::OsStr::new("/"))
        {
            let root = PathBuf::from("/");
            let root_tree = namespace::drive_mount_namespace_path(&root);
            let chain = namespace::namespace_ancestor_chain(&root_tree, &root, dir, max_depth);
            return chain.last().cloned().or(Some(root_tree));
        }
        None
    }

    fn filter_children_for_places_mounts(&self, children: Vec<ChildEntry>) -> Vec<ChildEntry> {
        // Complements Places loading: when expanding a filesystem parent, omit mount roots
        // that already appear as Places shortcuts under This PC or Network.
        children
            .into_iter()
            .filter(|child| {
                !self.places_drive_roots.contains(&child.path)
                    && !self.network_share_roots.contains(&child.path)
            })
            .collect()
    }

    // --- custom root (pre-Places bootstrap) --------------------------------------------------

    fn set_custom_root(&mut self, root_fs: PathBuf) {
        let (chain_root_fs, chain) = match self.namespace_path_for_fs_path(&root_fs) {
            Some(ns) => {
                let chain = namespace::namespace_path_ancestor_chain(&ns);
                let first_fs = chain
                    .first()
                    .and_then(|first| self.fs_path_for_namespace_node(first))
                    .or_else(|| {
                        let volume = namespace::volume_root_for_path(&root_fs)?;
                        let root_ns = namespace::drive_mount_namespace_path(&volume);
                        let mount_chain = namespace::namespace_path_ancestor_chain(&root_ns);
                        (mount_chain.first() == chain.first()).then_some(volume)
                    });
                match first_fs {
                    Some(fs) if !chain.is_empty() => (fs, chain),
                    _ => return,
                }
            }
            None => {
                let Some(volume) = namespace::volume_root_for_path(&root_fs) else {
                    return;
                };
                let root_ns = namespace::drive_mount_namespace_path(&volume);
                let chain = namespace::namespace_ancestor_chain(
                    &root_ns,
                    &volume,
                    &root_fs,
                    MAX_DIRECTORY_TREE_REVEAL_DEPTH,
                );
                (volume, chain)
            }
        };
        if chain.is_empty() {
            return;
        }
        let root_key = chain[0].clone();
        if !self
            .custom_roots
            .iter()
            .any(|root| root.as_os_str() == root_key.as_os_str())
        {
            self.custom_roots.push(root_key);
        }
        let mut chain_fs: Vec<PathBuf> = vec![chain_root_fs.clone()];
        let mut current = chain_root_fs;
        if let Ok(relative) = root_fs.strip_prefix(&chain_fs[0]) {
            for component in relative.components() {
                current.push(component);
                chain_fs.push(current.clone());
            }
        }
        let max_nodes = self.max_nodes;
        let mut requests: Vec<ChildrenRequest> = Vec::new();
        for (index, path) in chain.iter().enumerate() {
            let is_leaf = index + 1 == chain.len();
            let fs = if is_leaf {
                root_fs.clone()
            } else {
                chain_fs
                    .get(index)
                    .cloned()
                    .or_else(|| self.fs_path_for_namespace_node(path))
                    .unwrap_or_else(|| path.clone())
            };
            let display = namespace::directory_display_name(&fs);
            let _ = self
                .nodes
                .or_insert_with(path.clone(), max_nodes, || TreeNode::pending(display, fs));
            let should_load = {
                let Some(node) = self.nodes.get_mut(path) else {
                    continue;
                };
                if !is_leaf {
                    node.expanded = true;
                }
                !node.children_loaded && !node.loading
            };
            if should_load {
                if let Some(request) = self.start_children_load(path) {
                    requests.push(request);
                }
            }
        }
        for request in requests {
            self.dispatch(request);
        }
        self.mark_dirty();
    }

    // --- sort / filter -----------------------------------------------------------------------

    fn set_sort(&mut self, column: TreeSortColumn, ascending: bool) {
        let next = TreeSort { column, ascending };
        self.sort = next;
        // Always re-sort loaded child lists (cheap; keeps order authoritative even if a list
        // was modified outside the worker path).
        let keys: Vec<PathBuf> = self.nodes.iter().map(|(path, _)| path.clone()).collect();
        for key in keys {
            sort_arena_children(&mut self.nodes, &key, next);
        }
        self.mark_dirty();
    }

    fn set_filter(&mut self, images_only: bool, show_hidden: bool) {
        let next = TreeFilter {
            images_only,
            show_hidden,
        };
        if next == self.filter {
            return;
        }
        self.filter = next;
        self.mark_dirty();
    }

    // --- children results --------------------------------------------------------------------

    /// Apply a worker result. Returns `Some(namespace_path)` when the result was accepted
    /// (Ok or Err) and the node is no longer loading; `None` for stale/cancelled results.
    fn apply_children_result(&mut self, result: ChildrenResult) -> Option<PathBuf> {
        let namespace_path = result.namespace_path.clone();
        if let Some((request_id, _)) = self.pending_cancels.get(&namespace_path) {
            if *request_id == result.request_id {
                self.pending_cancels.remove(&namespace_path);
            }
        }
        let matches = self
            .nodes
            .get(&namespace_path)
            .is_some_and(|node| node.loading && node.request_id == result.request_id);
        if result.generation != self.generation {
            if matches {
                if let Some(node) = self.nodes.get_mut(&namespace_path) {
                    node.loading = false;
                    node.request_id = 0;
                }
                self.mark_dirty();
            }
            return None;
        }
        if !matches {
            return None;
        }

        match result.result {
            Ok(listing) => {
                let Some(parent_fs) = self
                    .nodes
                    .get(&namespace_path)
                    .map(|node| node.fs_path.clone())
                else {
                    return None;
                };
                let entries = self.filter_children_for_places_mounts(listing.children);
                let mut cap_reached = false;
                let mut loaded_children: Vec<PathBuf> = Vec::with_capacity(entries.len());
                for child in &entries {
                    let child_tree =
                        namespace::namespace_child_path(&namespace_path, &parent_fs, &child.path);
                    match self
                        .nodes
                        .or_insert_with(child_tree.clone(), self.max_nodes, || {
                            TreeNode::scanned(
                                child.name.clone(),
                                child.path.clone(),
                                child.modified_unix,
                                child.size_bytes,
                                child.hidden,
                            )
                        }) {
                        Ok(node) => {
                            if node.modified_unix.is_none() {
                                node.modified_unix = child.modified_unix;
                            }
                            if node.size_bytes == 0 {
                                node.size_bytes = child.size_bytes;
                            }
                            if child.hidden {
                                node.hidden = true;
                            }
                            if node.display_name.is_empty() {
                                node.display_name = child.name.clone();
                            }
                            loaded_children.push(child_tree);
                        }
                        Err(InsertNodeError::CapReached) => {
                            cap_reached = true;
                            break;
                        }
                        Err(InsertNodeError::IdOverflow) => {
                            log::error!("[Tree] Node arena id overflow loading children");
                            cap_reached = true;
                            break;
                        }
                    }
                }
                {
                    let Some(node) = self.nodes.get_mut(&namespace_path) else {
                        return None;
                    };
                    node.loading = false;
                    node.request_id = 0;
                    // Cap is a global arena limit; leave children_loaded false so re-expand retries.
                    node.children_loaded = !cap_reached;
                    node.contains_images = listing.contains_images;
                    node.children = loaded_children;
                    node.error = if cap_reached {
                        Some(NODES_CAP_ERROR.to_string())
                    } else {
                        None
                    };
                }
                dedupe_children(&mut self.nodes, &namespace_path);
                sort_arena_children(&mut self.nodes, &namespace_path, self.sort);
                self.mark_dirty();
                Some(namespace_path)
            }
            Err(err) => {
                if let Some(node) = self.nodes.get_mut(&namespace_path) {
                    node.loading = false;
                    node.request_id = 0;
                    node.children_loaded = true;
                    node.children.clear();
                    node.error = Some(err);
                }
                self.mark_dirty();
                Some(namespace_path)
            }
        }
    }

    // --- keyboard ------------------------------------------------------------------------------

    fn handle_key(&mut self, key: TreeKey) {
        let Some(current) = self.selected_namespace_path.clone() else {
            return;
        };
        if !self.nodes.contains_key(&current) {
            return;
        }
        let roots = self.top_level_roots();
        let outcome = {
            let visible = |path: &Path| self.row_visible(path);
            keyboard_nav::resolve_tree_key(
                &NavInput {
                    nodes: &self.nodes,
                    roots: &roots,
                    visible: &visible,
                },
                &current,
                key,
            )
        };
        match outcome {
            NavOutcome::Noop => {}
            NavOutcome::MoveTo(path) => {
                if namespace::is_places_sentinel_namespace_path(&path) {
                    self.toggle_key(&path);
                } else if let Some(fs) = self.nodes.get(&path).map(|node| node.fs_path.clone()) {
                    self.select_resolved(&path, fs);
                }
            }
            NavOutcome::ExpandTowardFirstChild(path) => {
                self.begin_expand_toward_first_child(&path);
            }
            NavOutcome::RefreshChildren(path) => self.refresh_key(&path),
        }
    }

    // --- visibility / rows / snapshot -----------------------------------------------------------

    fn top_level_roots(&self) -> Vec<PathBuf> {
        if self.places_loaded {
            let mut roots: Vec<PathBuf> = self
                .known_folders
                .iter()
                .map(|entry| entry.namespace_path.clone())
                .collect();
            roots.push(namespace::this_pc_namespace_path());
            if self.network_visible {
                roots.push(namespace::network_namespace_path());
            }
            return roots;
        }
        let mut roots = self.custom_roots.clone();
        if let Some(selected) = self.selected_namespace_path.as_ref() {
            let chain = namespace::namespace_path_ancestor_chain(selected);
            if let Some(root) = chain.first() {
                if (namespace::is_mount_root_namespace_path(root)
                    || namespace::is_network_share_root_namespace_path(root))
                    && !roots.iter().any(|r| r.as_os_str() == root.as_os_str())
                {
                    roots.push(root.clone());
                }
            }
        }
        roots
    }

    fn node_kind(&self, path: &Path) -> TreeNodeKind {
        if namespace::is_this_pc_namespace_path(path) {
            return TreeNodeKind::ThisPc;
        }
        if namespace::is_network_namespace_path(path) {
            return TreeNodeKind::Network;
        }
        if let Some(entry) = self
            .known_folders
            .iter()
            .find(|entry| entry.namespace_path == path)
        {
            return TreeNodeKind::Place(entry.kind);
        }
        if namespace::is_mount_root_namespace_path(path) {
            return TreeNodeKind::Drive;
        }
        if namespace::is_network_share_root_namespace_path(path) {
            return TreeNodeKind::Network;
        }
        if self
            .nodes
            .get(&namespace::this_pc_namespace_path())
            .is_some_and(|node| node.children.iter().any(|child| child == path))
        {
            return TreeNodeKind::Drive;
        }
        TreeNodeKind::Folder
    }

    /// Whether the node's subtree is known to be able to contain image files. Unscanned
    /// folders return `true` (unknown) so `images_only` can still show and expand them.
    fn may_have_images(&self, path: &Path) -> bool {
        let Some(node) = self.nodes.get(path) else {
            return false;
        };
        if node.contains_images {
            return true;
        }
        if !node.children_loaded {
            return true;
        }
        node.children.iter().any(|child| self.may_have_images(child))
    }

    fn row_visible(&self, path: &Path) -> bool {
        let Some(node) = self.nodes.get(path) else {
            return false;
        };
        if self.node_kind(path).is_structural() {
            return true;
        }
        if !self.filter.show_hidden && node.hidden {
            return false;
        }
        if self.filter.images_only && !self.may_have_images(path) {
            return false;
        }
        true
    }

    fn push_visible_rows(&self, path: &Path, depth: usize, rows: &mut Vec<TreeRow>) {
        let Some(node) = self.nodes.get(path) else {
            return;
        };
        if !self.row_visible(path) {
            return;
        }
        let kind = self.node_kind(path);
        let has_children = if namespace::is_places_sentinel_namespace_path(path) {
            true
        } else {
            node.loading
                || !node.children_loaded
                || node.children.iter().any(|child| self.row_visible(child))
        };
        let selected = self
            .selected_namespace_path
            .as_ref()
            .is_some_and(|selected| selected.as_os_str() == path.as_os_str());
        rows.push(TreeRow {
            index: rows.len(),
            path: path.to_path_buf(),
            fs_path: node.fs_path.clone(),
            name: node.display_name.clone(),
            depth,
            kind,
            expanded: node.expanded,
            has_children,
            selected,
            loading: node.loading,
            error: node.error.clone(),
        });
        if node.expanded {
            for child in &node.children {
                self.push_visible_rows(child, depth + 1, rows);
            }
        }
    }

    fn build_snapshot(&self) -> TreeSnapshot {
        let roots = self.top_level_roots();
        let mut rows = Vec::new();
        for root in &roots {
            self.push_visible_rows(root, 0, &mut rows);
        }
        TreeSnapshot {
            revision: self.revision,
            rows,
            selected: self.selected_namespace_path.clone(),
            selected_fs: self.selected_fs_path.clone(),
            roots,
            sort: self.sort,
            filter: self.filter,
            places_loaded: self.places_loaded,
            places_loading: self.places_loading,
            places_error: self.places_error.clone(),
            network_visible: self.network_visible,
            workers_available: self.workers_available,
            any_loading: self.nodes.iter().any(|(_, node)| node.loading),
        }
    }
}

impl Drop for TreeModel {
    fn drop(&mut self) {
        self.shutdown.store(true, AtomicOrdering::Release);
        for (_, (_, token)) in self.pending_cancels.drain() {
            token.store(true, AtomicOrdering::Release);
        }
        // Dropping the request/receiver halves lets the worker threads exit on their own
        // (detached: a hung read_dir / Shell enumeration must not block model teardown).
        self.request_tx = None;
        self.places_rx = None;
    }
}

fn empty_snapshot() -> TreeSnapshot {
    TreeSnapshot {
        revision: 0,
        rows: Vec::new(),
        selected: None,
        selected_fs: None,
        roots: Vec::new(),
        sort: TreeSort::default(),
        filter: TreeFilter::show_all(),
        places_loaded: false,
        places_loading: false,
        places_error: None,
        network_visible: false,
        workers_available: true,
        any_loading: false,
    }
}

fn dedupe_children(nodes: &mut DirectoryTreeNodeArena, parent: &Path) {
    let Some(node) = nodes.get_mut(parent) else {
        return;
    };
    let mut seen: HashSet<PathBuf> = HashSet::new();
    node.children.retain(|path| seen.insert(path.clone()));
}

/// Re-sort a node's child list in place using the active sort settings. Keys come from the
/// child nodes (display name, directory entry size / modified time).
fn sort_arena_children(nodes: &mut DirectoryTreeNodeArena, parent: &Path, sort: TreeSort) {
    let Some(parent_node) = nodes.get(parent) else {
        return;
    };
    let children = parent_node.children.clone();
    if children.len() <= 1 {
        return;
    }
    let mut names = Vec::with_capacity(children.len());
    let mut sizes = Vec::with_capacity(children.len());
    let mut modified = Vec::with_capacity(children.len());
    for child in &children {
        match nodes.get(child) {
            Some(node) => {
                names.push(node.display_name.clone());
                sizes.push(node.size_bytes);
                modified.push(node.modified_unix);
            }
            None => {
                names.push(sort::file_name_sort_key(child));
                sizes.push(0);
                modified.push(None);
            }
        }
    }
    let order = sort::sort_order(
        children.len(),
        sort.column,
        sort.ascending,
        &names,
        &sizes,
        &modified,
    );
    let sorted: Vec<PathBuf> = order.into_iter().map(|index| children[index].clone()).collect();
    if let Some(parent_node) = nodes.get_mut(parent) {
        parent_node.children = sorted;
    }
}

fn should_expand_this_pc_for_namespace_path(tree: &Path, known_folders: &[KnownFolderEntry]) -> bool {
    if namespace::is_places_sentinel_namespace_path(tree)
        || namespace::is_network_share_namespace_path(tree)
    {
        return false;
    }
    if known_folders
        .iter()
        .any(|entry| tree == entry.namespace_path || tree.starts_with(&entry.namespace_path))
    {
        return false;
    }
    namespace::is_mount_root_namespace_path(tree)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sort::TreeSortColumn;
    use siv_core::directory_tree_places::types::{
        DriveEntry, KnownFolderKind, known_folder_namespace_path,
    };

    fn synthetic_places() -> DirectoryTreePlaces {
        let docs = std::env::temp_dir().join("siv-tree-synthetic-docs");
        let pics = std::env::temp_dir().join("siv-tree-synthetic-pics");
        let drive = std::env::temp_dir().join("siv-tree-synthetic-drive");
        DirectoryTreePlaces {
            known_folders: vec![
                KnownFolderEntry {
                    kind: KnownFolderKind::Documents,
                    display_name: "Documents".to_string(),
                    namespace_path: known_folder_namespace_path(KnownFolderKind::Documents),
                    fs_path: docs,
                },
                KnownFolderEntry {
                    kind: KnownFolderKind::Pictures,
                    display_name: "Pictures".to_string(),
                    namespace_path: known_folder_namespace_path(KnownFolderKind::Pictures),
                    fs_path: pics,
                },
            ],
            drives: vec![DriveEntry {
                display_name: "Data (D:)".to_string(),
                fs_path: drive,
            }],
            network_locations: Vec::new(),
            this_pc_label: "This PC".to_string(),
            network_label: "Network".to_string(),
        }
    }

    /// Model with synthetic Places applied (no real Places load) and no filesystem I/O.
    fn model_with_synthetic_places() -> TreeModel {
        let mut model = TreeModel::new(TreeConfig::noop_wake());
        model.apply_places(synthetic_places());
        model.unreported_change = false;
        model
    }

    fn drive_key(model: &TreeModel) -> PathBuf {
        namespace::drive_mount_namespace_path(
            &model.places_drive_roots.iter().next().cloned().unwrap(),
        )
    }

    /// Insert a synthetic loaded folder node with children (no worker scan involved).
    fn insert_loaded(
        model: &mut TreeModel,
        parent: &Path,
        name: &str,
        children: &[&str],
        contains_images: bool,
    ) -> PathBuf {
        let parent_fs = model.nodes.get(parent).map(|n| n.fs_path.clone()).unwrap();
        let child_fs = parent_fs.join(name);
        let child_ns = namespace::namespace_child_path(parent, &parent_fs, &child_fs);
        let mut node = TreeNode::scanned(name, child_fs.clone(), Some(100), 0, false);
        node.children_loaded = true;
        node.contains_images = contains_images;
        node.expanded = true;
        let mut child_keys = Vec::new();
        for child_name in children {
            let leaf_fs = child_fs.join(child_name);
            let ns = namespace::namespace_child_path(&child_ns, &child_fs, &leaf_fs);
            let mut leaf = TreeNode::scanned(*child_name, leaf_fs, Some(100), 0, false);
            leaf.children_loaded = true;
            model
                .nodes
                .or_insert_with(ns.clone(), 1024, || leaf)
                .unwrap();
            child_keys.push(ns);
        }
        node.children = child_keys;
        model
            .nodes
            .or_insert_with(child_ns.clone(), 1024, || node.clone())
            .unwrap();
        if let Some(parent_node) = model.nodes.get_mut(parent) {
            parent_node.children_loaded = true;
            parent_node.expanded = true;
            if !parent_node
                .children
                .iter()
                .any(|c| c.as_os_str() == child_ns.as_os_str())
            {
                parent_node.children.push(child_ns.clone());
            }
        }
        sort_arena_children(&mut model.nodes, parent, model.sort);
        child_ns
    }

    #[test]
    fn places_initialize_builds_roots_and_kinds() {
        let model = model_with_synthetic_places();
        let snap = model.snapshot();
        assert!(snap.places_loaded);
        assert_eq!(snap.roots.len(), 3); // Documents, Pictures, This PC
        assert_eq!(snap.rows.len(), 3);
        assert_eq!(snap.rows[0].name, "Documents");
        assert_eq!(
            snap.rows[0].kind,
            TreeNodeKind::Place(KnownFolderKind::Documents)
        );
        assert_eq!(snap.rows[0].depth, 0);
        assert_eq!(snap.rows[1].kind, TreeNodeKind::Place(KnownFolderKind::Pictures));
        assert_eq!(snap.rows[2].kind, TreeNodeKind::ThisPc);
        assert_eq!(snap.rows[2].name, "This PC");
        assert!(!snap.network_visible);
        assert_eq!(snap.rows[2].index, 2);
    }

    #[test]
    fn expand_and_collapse_toggle_this_pc_drives() {
        let mut model = model_with_synthetic_places();
        let this_pc = namespace::this_pc_namespace_path();
        model.handle(TreeCommand::Expand(this_pc.clone()));
        let snap = model.snapshot();
        assert!(
            snap.rows
                .iter()
                .any(|r| r.kind == TreeNodeKind::ThisPc && r.expanded)
        );
        let drive = snap
            .rows
            .iter()
            .find(|r| r.kind == TreeNodeKind::Drive)
            .expect("drive row");
        assert_eq!(drive.name, "Data (D:)");
        assert_eq!(drive.depth, 1);

        model.handle(TreeCommand::Toggle(this_pc.clone()));
        let snap = model.snapshot();
        assert!(!snap.rows.iter().any(|r| r.kind == TreeNodeKind::Drive));
    }

    #[test]
    fn collapse_cancels_inflight_load_and_ignores_stale_result() {
        let mut model = model_with_synthetic_places();
        let docs = model.known_folders[0].namespace_path.clone();
        model.handle(TreeCommand::Expand(docs.clone()));
        let snap = model.snapshot();
        let row = snap.row_for_path(&docs).unwrap();
        assert!(row.loading);
        let node = model.nodes.get(&docs).unwrap().clone();
        assert!(node.request_id != 0);
        // Collapse while loading: cancels the in-flight request.
        model.handle(TreeCommand::Collapse(docs.clone()));
        let snap = model.snapshot();
        let row = snap.row_for_path(&docs).unwrap();
        assert!(!row.loading);
        assert!(!row.expanded);
        assert!(!snap.any_loading);
        // Late result with the old request id must be ignored.
        let applied = model.apply_children_result(ChildrenResult {
            namespace_path: docs.clone(),
            generation: model.generation,
            request_id: node.request_id,
            result: Ok(workers::ChildrenListing {
                children: vec![ChildEntry {
                    path: model.known_folders[0].fs_path.join("child"),
                    name: "child".to_string(),
                    modified_unix: None,
                    size_bytes: 0,
                    hidden: false,
                }],
                contains_images: false,
            }),
        });
        assert!(applied.is_none());
        assert!(!model.snapshot().rows.iter().any(|r| r.name == "child"));
    }

    #[test]
    fn refresh_keeps_selection_and_replaces_children() {
        let mut model = model_with_synthetic_places();
        let docs = model.known_folders[0].namespace_path.clone();
        let docs_fs = model.known_folders[0].fs_path.clone();
        model.selected_namespace_path = Some(docs.clone());
        model.selected_fs_path = Some(docs_fs.clone());
        let folder = insert_loaded(&mut model, &docs, "Albums", &["old"], true);
        model.mark_dirty();
        assert!(model.snapshot().rows.iter().any(|r| r.name == "old"));

        model.handle(TreeCommand::Refresh(Some(folder.clone())));
        let snap = model.snapshot();
        assert_eq!(snap.selected, Some(docs.clone()));
        assert_eq!(snap.selected_fs, Some(docs_fs));
        let row = snap.row_for_path(&folder).unwrap();
        assert!(row.loading);
        // Old children are cleared immediately while the rescan is pending.
        assert!(!snap.rows.iter().any(|r| r.name == "old"));

        let request_id = model.nodes.get(&folder).unwrap().request_id;
        let new_child_fs = model.nodes.get(&folder).unwrap().fs_path.join("new");
        let applied = model.apply_children_result(ChildrenResult {
            namespace_path: folder.clone(),
            generation: model.generation,
            request_id,
            result: Ok(workers::ChildrenListing {
                children: vec![ChildEntry {
                    path: new_child_fs.clone(),
                    name: "new".to_string(),
                    modified_unix: Some(5),
                    size_bytes: 0,
                    hidden: false,
                }],
                contains_images: true,
            }),
        });
        assert_eq!(applied, Some(folder.clone()));
        let snap = model.snapshot();
        assert_eq!(snap.selected, Some(docs));
        assert!(snap.rows.iter().any(|r| r.name == "new"));
        assert!(!snap.rows.iter().any(|r| r.name == "old"));
    }

    #[test]
    fn stale_generation_result_is_ignored() {
        let mut model = model_with_synthetic_places();
        let docs = model.known_folders[0].namespace_path.clone();
        model.handle(TreeCommand::Expand(docs.clone()));
        let node = model.nodes.get(&docs).unwrap().clone();
        model.generation += 1;
        let applied = model.apply_children_result(ChildrenResult {
            namespace_path: docs.clone(),
            generation: model.generation - 1,
            request_id: node.request_id,
            result: Ok(workers::ChildrenListing {
                children: Vec::new(),
                contains_images: true,
            }),
        });
        assert!(applied.is_none());
        assert!(!model.nodes.get(&docs).unwrap().loading);
        assert!(!model.nodes.get(&docs).unwrap().children_loaded);
    }

    #[test]
    fn sort_by_name_size_modified_ascending_and_descending() {
        let mut model = model_with_synthetic_places();
        let docs = model.known_folders[0].namespace_path.clone();
        let docs_fs = model.nodes.get(&docs).unwrap().fs_path.clone();
        for (name, size, modified) in [
            ("beta", 30u64, 10i64),
            ("Alpha", 10, 30),
            ("gamma", 20, 20),
        ] {
            let fs = docs_fs.join(name);
            let ns = namespace::namespace_child_path(&docs, &docs_fs, &fs);
            let node = TreeNode::scanned(name, fs, Some(modified), size, false);
            model.nodes.or_insert_with(ns.clone(), 1024, || node).unwrap();
            model.nodes.get_mut(&docs).unwrap().children.push(ns);
        }
        {
            let docs_node = model.nodes.get_mut(&docs).unwrap();
            docs_node.children_loaded = true;
            docs_node.expanded = true;
        }
        model.handle(TreeCommand::SetSort {
            column: TreeSortColumn::Name,
            ascending: true,
        });
        let names = |model: &TreeModel| -> Vec<String> {
            model
                .snapshot()
                .rows
                .iter()
                .filter(|r| r.depth == 1)
                .map(|r| r.name.clone())
                .collect()
        };
        assert_eq!(names(&model), vec!["Alpha", "beta", "gamma"]);
        model.handle(TreeCommand::SetSort {
            column: TreeSortColumn::Name,
            ascending: false,
        });
        assert_eq!(names(&model), vec!["gamma", "beta", "Alpha"]);
        model.handle(TreeCommand::SetSort {
            column: TreeSortColumn::Modified,
            ascending: true,
        });
        assert_eq!(names(&model), vec!["beta", "gamma", "Alpha"]);
        model.handle(TreeCommand::SetSort {
            column: TreeSortColumn::Size,
            ascending: false,
        });
        assert_eq!(names(&model), vec!["beta", "gamma", "Alpha"]);
        assert_eq!(
            model.snapshot().sort,
            TreeSort {
                column: TreeSortColumn::Size,
                ascending: false
            }
        );
    }

    #[test]
    fn visibility_filter_hides_hidden_and_image_empty_folders() {
        let mut model = model_with_synthetic_places();
        let docs = model.known_folders[0].namespace_path.clone();
        let docs_fs = model.known_folders[0].fs_path.clone();
        let hidden_fs = docs_fs.join(".hidden");
        let hidden_ns = namespace::namespace_child_path(&docs, &docs_fs, &hidden_fs);
        model
            .nodes
            .or_insert_with(hidden_ns.clone(), 1024, || {
                TreeNode::scanned(".hidden", hidden_fs.clone(), None, 0, true)
            })
            .unwrap();
        let noimg = insert_loaded(&mut model, &docs, "NoImages", &["sub"], false);
        let _with_img = insert_loaded(&mut model, &docs, "WithImages", &["sub"], true);
        model.nodes.get_mut(&docs).unwrap().children.push(hidden_ns.clone());
        sort_arena_children(&mut model.nodes, &docs, model.sort);
        model.mark_dirty();

        let depth_one = |model: &TreeModel| -> Vec<String> {
            model
                .snapshot()
                .rows
                .iter()
                .filter(|r| r.depth == 1)
                .map(|r| r.name.clone())
                .collect()
        };
        // Default (show_hidden = true, images_only = false): all folders visible.
        assert_eq!(
            depth_one(&model),
            vec![".hidden", "NoImages", "WithImages"]
        );

        model.handle(TreeCommand::SetFilter {
            images_only: false,
            show_hidden: false,
        });
        assert_eq!(depth_one(&model), vec!["NoImages", "WithImages"]);

        // images_only: NoImages has a loaded subtree without images -> hidden; WithImages visible.
        model.handle(TreeCommand::SetFilter {
            images_only: true,
            show_hidden: true,
        });
        assert_eq!(depth_one(&model), vec![".hidden", "WithImages"]);
        assert!(!model.snapshot().rows.iter().any(|r| r.path == noimg));

        // Unscanned folders stay provisionally visible.
        let unscanned_fs = docs_fs.join("Unknown");
        let unscanned_ns = namespace::namespace_child_path(&docs, &docs_fs, &unscanned_fs);
        model
            .nodes
            .or_insert_with(unscanned_ns.clone(), 1024, || {
                TreeNode::pending("Unknown", unscanned_fs)
            })
            .unwrap();
        model.nodes.get_mut(&docs).unwrap().children.push(unscanned_ns);
        sort_arena_children(&mut model.nodes, &docs, model.sort);
        model.mark_dirty();
        assert!(model.snapshot().rows.iter().any(|r| r.name == "Unknown"));

        // Turning images_only off restores NoImages.
        model.handle(TreeCommand::SetFilter {
            images_only: false,
            show_hidden: true,
        });
        assert!(depth_one(&model).contains(&"NoImages".to_string()));
    }

    #[test]
    fn keyboard_right_expands_and_selects_first_child_after_load() {
        let mut model = model_with_synthetic_places();
        let this_pc = namespace::this_pc_namespace_path();
        // Select on a Places sentinel toggles expansion and emits no open request.
        model.handle(TreeCommand::Select(this_pc.clone()));
        assert!(model.take_open_request().is_none());
        assert!(model.nodes.get(&this_pc).unwrap().expanded);
        assert!(model.selected_namespace_path.is_none());

        // Select the drive row: selects, expands, loads and emits an open request.
        let drive_key = drive_key(&model);
        let drive_fs = model.nodes.get(&drive_key).unwrap().fs_path.clone();
        model.handle(TreeCommand::Select(drive_key.clone()));
        assert_eq!(model.selected_namespace_path, Some(drive_key.clone()));
        let open = model.take_open_request().unwrap();
        assert_eq!(open.fs_path, drive_fs);
        assert_eq!(open.namespace_path, drive_key);
        assert!(model.nodes.get(&drive_key).unwrap().expanded);

        // Loading in flight: Right keeps pending and does not move yet.
        model.handle(TreeCommand::Key(TreeKey::Right));
        assert_eq!(model.selected_namespace_path, Some(drive_key.clone()));
        assert_eq!(model.pending_select_first_child_of, Some(drive_key.clone()));

        // Worker result with one child: pending selection selects the child and emits open.
        let request_id = model.nodes.get(&drive_key).unwrap().request_id;
        let child_fs = drive_fs.join("Photos");
        let applied = model.apply_children_result(ChildrenResult {
            namespace_path: drive_key.clone(),
            generation: model.generation,
            request_id,
            result: Ok(workers::ChildrenListing {
                children: vec![ChildEntry {
                    path: child_fs.clone(),
                    name: "Photos".to_string(),
                    modified_unix: None,
                    size_bytes: 0,
                    hidden: false,
                }],
                contains_images: true,
            }),
        });
        let loaded_ns = applied.unwrap();
        let (child_ns, selected_fs) = model
            .take_pending_first_child_selection(&loaded_ns)
            .expect("first child selected");
        assert_eq!(selected_fs, child_fs);
        model.select_resolved(&child_ns, selected_fs.clone());
        let open = model.take_open_request().unwrap();
        assert_eq!(open.fs_path, child_fs);
        assert_eq!(model.selected_namespace_path, Some(child_ns));
    }

    #[test]
    fn keyboard_right_on_loaded_node_selects_first_child_immediately() {
        let mut model = model_with_synthetic_places();
        let docs = model.known_folders[0].namespace_path.clone();
        let docs_fs = model.known_folders[0].fs_path.clone();
        let sub = insert_loaded(&mut model, &docs, "sub", &[], true);
        // Collapse the loaded node while keeping its cached children.
        model.nodes.get_mut(&docs).unwrap().expanded = false;
        model.selected_namespace_path = Some(docs.clone());
        model.selected_fs_path = Some(docs_fs.clone());
        model.mark_dirty();
        assert_eq!(model.nodes.get(&docs).unwrap().request_id, 0);
        // Right on a loaded-but-collapsed node expands it and enters the first child without
        // any worker scan.
        model.handle(TreeCommand::Key(TreeKey::Right));
        assert_eq!(model.selected_namespace_path, Some(sub.clone()));
        let open = model.take_open_request().unwrap();
        assert_eq!(open.fs_path, docs_fs.join("sub"));
        assert!(model.nodes.get(&docs).unwrap().expanded);
    }

    #[test]
    fn keyboard_navigation_moves_between_siblings_and_parent() {
        let mut model = model_with_synthetic_places();
        let docs = model.known_folders[0].namespace_path.clone();
        let pics = model.known_folders[1].namespace_path.clone();
        let pics_fs = model.known_folders[1].fs_path.clone();
        model.handle(TreeCommand::Select(docs.clone()));
        assert_eq!(model.selected_namespace_path, Some(docs.clone()));
        let _ = model.take_open_request();

        // Down: next sibling root.
        model.handle(TreeCommand::Key(TreeKey::Down));
        assert_eq!(model.selected_namespace_path, Some(pics.clone()));
        let open = model.take_open_request().unwrap();
        assert_eq!(open.fs_path, pics_fs);
        // Up: previous sibling root.
        model.handle(TreeCommand::Key(TreeKey::Up));
        assert_eq!(model.selected_namespace_path, Some(docs.clone()));
        let _ = model.take_open_request();
        // Left on a top-level root: no-op.
        model.handle(TreeCommand::Key(TreeKey::Left));
        assert_eq!(model.selected_namespace_path, Some(docs.clone()));
        let _ = model.take_open_request();
        // Down from the last selectable root reaches the This PC sentinel: upstream toggles
        // the sentinel's expansion instead of selecting it, so the selection stays on Pictures.
        model.handle(TreeCommand::Key(TreeKey::Down));
        model.handle(TreeCommand::Key(TreeKey::Down));
        assert_eq!(model.selected_namespace_path, Some(pics.clone()));
        let _ = model.take_open_request();
        let this_pc = namespace::this_pc_namespace_path();
        assert!(model.nodes.get(&this_pc).unwrap().expanded);
        // Down again on Pictures still targets the sentinel and toggles it back closed.
        model.handle(TreeCommand::Key(TreeKey::Down));
        assert_eq!(model.selected_namespace_path, Some(pics.clone()));
        assert!(!model.nodes.get(&this_pc).unwrap().expanded);

        // No selection -> Key is a no-op.
        let mut empty = TreeModel::new(TreeConfig::noop_wake());
        empty.handle(TreeCommand::Key(TreeKey::Down));
        assert!(empty.snapshot().selected.is_none());
    }

    #[test]
    fn select_by_fs_path_maps_known_folder_and_emits_open_request() {
        let mut model = model_with_synthetic_places();
        let docs_fs = model.known_folders[0].fs_path.clone();
        model.handle(TreeCommand::Select(docs_fs.clone()));
        let docs_ns = model.known_folders[0].namespace_path.clone();
        assert_eq!(model.selected_namespace_path, Some(docs_ns.clone()));
        assert_eq!(model.snapshot().selected_fs, Some(docs_fs.clone()));
        let open = model.take_open_request().unwrap();
        assert_eq!(open.namespace_path, docs_ns);
        assert_eq!(open.fs_path, docs_fs);
    }

    #[test]
    fn refresh_none_uses_selection() {
        let mut model = model_with_synthetic_places();
        let docs = model.known_folders[0].namespace_path.clone();
        model.selected_namespace_path = Some(docs.clone());
        model.selected_fs_path = Some(model.known_folders[0].fs_path.clone());
        insert_loaded(&mut model, &docs, "Albums", &[], true);
        model.handle(TreeCommand::Refresh(None));
        assert!(model.nodes.get(&docs).unwrap().loading);
        assert_eq!(model.selected_namespace_path, Some(docs.clone()));
    }

    #[test]
    fn snapshot_children_stay_in_sync_with_node_cap() {
        let mut model = TreeModel::new(TreeConfig::noop_wake().with_max_nodes(4));
        model.apply_places(synthetic_places());
        assert_eq!(model.nodes.len(), 4);
        let this_pc = namespace::this_pc_namespace_path();
        model.expand_key(&this_pc);
        let drive_key = model.nodes.get(&this_pc).unwrap().children[0].clone();
        model.expand_key(&drive_key);
        let request_id = model.nodes.get(&drive_key).unwrap().request_id;
        let drive_fs = model.nodes.get(&drive_key).unwrap().fs_path.clone();
        model.apply_children_result(ChildrenResult {
            namespace_path: drive_key.clone(),
            generation: model.generation,
            request_id,
            result: Ok(workers::ChildrenListing {
                children: vec![ChildEntry {
                    path: drive_fs.join("child"),
                    name: "child".to_string(),
                    modified_unix: None,
                    size_bytes: 0,
                    hidden: false,
                }],
                contains_images: false,
            }),
        });
        let node = model.nodes.get(&drive_key).unwrap();
        assert!(!node.children_loaded);
        assert!(node.error.as_deref().unwrap().contains("limit"));
    }

    #[test]
    fn open_request_queue_is_fifo_and_pump_reports_commands() {
        let mut model = model_with_synthetic_places();
        // No worker I/O here: pump reporting is checked with pure state commands so it is
        // deterministic (worker scans complete at arbitrary times).
        assert!(!model.pump());
        model.handle(TreeCommand::SetFilter {
            images_only: true,
            show_hidden: true,
        });
        assert!(model.pump());
        assert!(!model.pump());
        model.handle(TreeCommand::SetSort {
            column: TreeSortColumn::Size,
            ascending: false,
        });
        assert!(model.pump());
        assert!(!model.pump());

        let docs = model.known_folders[0].namespace_path.clone();
        let pics = model.known_folders[1].namespace_path.clone();
        model.handle(TreeCommand::Select(docs.clone()));
        model.handle(TreeCommand::Activate(pics.clone()));
        let first = model.take_open_request().unwrap();
        let second = model.take_open_request().unwrap();
        assert_eq!(first.namespace_path, docs);
        assert_eq!(second.namespace_path, pics);
        assert!(model.take_open_request().is_none());
    }

    #[test]
    fn wake_is_coalesced_until_pump_resets() {
        use std::sync::atomic::AtomicUsize;
        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let mut config = TreeConfig::noop_wake().with_places(false);
        config.wake = Arc::new(move || {
            counter.fetch_add(1, AtomicOrdering::SeqCst);
        });
        let mut model = TreeModel::new(config);
        model.waker.notify();
        model.waker.notify();
        model.waker.notify();
        assert_eq!(wakes.load(AtomicOrdering::SeqCst), 1);
        // pump resets the flag before draining, so a later notify wakes again.
        let _ = model.pump();
        model.waker.notify();
        assert_eq!(wakes.load(AtomicOrdering::SeqCst), 2);
    }

    #[test]
    fn network_visible_and_share_mounted_for_unc_selection() {
        let mut model = model_with_synthetic_places();
        model.ensure_network_visible();
        assert!(model.snapshot().network_visible);
        assert_eq!(model.snapshot().roots.len(), 4);
        let share = PathBuf::from(r"\\server\share");
        model.ensure_network_share_mounted(&share);
        let share_ns = namespace::network_share_namespace_path(&share);
        let network_ns = namespace::network_namespace_path();
        model.expand_key(&network_ns);
        let snap = model.snapshot();
        let net = snap.row_for_path(&network_ns).unwrap();
        assert!(net.has_children);
        assert!(
            snap.rows
                .iter()
                .any(|r| r.path == share_ns && r.kind == TreeNodeKind::Network && r.name == r"server\share")
        );
        // Collapsing the network root keeps its mounted share cached.
        model.collapse_key(&network_ns);
        assert!(!model.snapshot().rows.iter().any(|r| r.path == share_ns));
    }

    #[test]
    fn refresh_on_sentinel_requests_places_reload_without_clearing_selection() {
        let mut model = model_with_synthetic_places();
        let this_pc = namespace::this_pc_namespace_path();
        let docs = model.known_folders[0].namespace_path.clone();
        model.selected_namespace_path = Some(docs.clone());
        model.handle(TreeCommand::Refresh(Some(this_pc.clone())));
        let snap = model.snapshot();
        assert!(snap.places_loading);
        // Nodes stay visible while Places reloads on the worker thread.
        assert!(snap.places_loaded);
        assert!(snap.row_for_path(&docs).is_some());
        assert!(model.places_rx.is_some());
        // Dropping the model detaches the loader; the result is simply discarded.
    }
}
