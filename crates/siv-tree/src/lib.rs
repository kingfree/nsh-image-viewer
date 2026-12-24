// SPDX-License-Identifier: GPL-3.0-only
//! siv-tree — headless directory-tree model for the embedded sidebar tree and detached tree
//! window of nsh-image-viewer (NSH port of Simple Image Viewer).
//!
//! Ported from upstream `src/app/directory_tree/{mod,namespace,node_store,sort,visibility,
//! keyboard_nav,workers,domains,app}.rs` with no egui / NSH UI code and no rendering.
//! Directory scans and Places discovery run on worker threads; `handle`, `pump` and
//! `snapshot` only touch cached state and channels. See `docs/CONTRACT-tree.md`.

pub mod namespace;
pub mod sort;
pub mod visibility;

mod keyboard_nav;
mod model;
mod node_store;
mod workers;

pub use model::TreeModel;
pub use namespace::{
    NETWORK_NAMESPACE_PATH, THIS_PC_NAMESPACE_PATH, directory_display_name,
    drive_mount_namespace_path, network_share_namespace_path, normalize_tree_namespace_path,
    this_pc_namespace_path,
};
pub use sort::{TreeSort, TreeSortColumn};
use siv_core::directory_tree_places::types::KnownFolderKind;
use std::path::PathBuf;
use std::sync::Arc;

/// Maximum number of tree nodes kept in the arena (upstream `MAX_DIRECTORY_TREE_NODES`).
pub const MAX_DIRECTORY_TREE_NODES: usize = 8192;
/// Maximum ancestor segments expanded in one reveal (upstream `MAX_DIRECTORY_TREE_REVEAL_DEPTH`).
pub const MAX_DIRECTORY_TREE_REVEAL_DEPTH: usize = 512;

/// Static configuration for `TreeModel::new`.
#[derive(Clone)]
pub struct TreeConfig {
    /// Worker→engine wake callback. Called from worker threads (at most once per pending wake,
    /// see `TreeModel::pump`); must be cheap and thread-safe.
    pub wake: Arc<dyn Fn() + Send + Sync>,
    /// Auto-load Places (Desktop/Documents/Pictures/... + This PC drives + Network) on
    /// construction via `siv_core::directory_tree_places::load` on a worker thread.
    /// `TreeConfig::noop_wake()` sets this to `false`.
    pub places: bool,
    /// Initial `TreeFilter::images_only`.
    pub images_only: bool,
    /// Initial `TreeFilter::show_hidden`.
    pub show_hidden: bool,
    /// Initial sort column.
    pub sort_column: TreeSortColumn,
    /// Initial sort direction.
    pub sort_ascending: bool,
    /// Optional filesystem folder shown as a top-level tree root before Places load
    /// (the pre-Places mount/share chain, mirroring upstream's bootstrap display root).
    pub root: Option<PathBuf>,
    /// Node arena cap (0 → `MAX_DIRECTORY_TREE_NODES`).
    pub max_nodes: usize,
}

impl TreeConfig {
    /// Config with Places auto-load enabled.
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            wake,
            places: true,
            images_only: false,
            show_hidden: true,
            sort_column: TreeSortColumn::Name,
            sort_ascending: true,
            root: None,
            max_nodes: MAX_DIRECTORY_TREE_NODES,
        }
    }

    /// Config for tests / headless use: no-op wake and Places auto-load disabled
    /// (send `TreeCommand::LoadPlaces` explicitly if you want real Places).
    pub fn noop_wake() -> Self {
        Self::new(Arc::new(|| {})).with_places(false)
    }

    pub fn with_places(mut self, places: bool) -> Self {
        self.places = places;
        self
    }

    pub fn with_images_only(mut self, images_only: bool) -> Self {
        self.images_only = images_only;
        self
    }

    pub fn with_show_hidden(mut self, show_hidden: bool) -> Self {
        self.show_hidden = show_hidden;
        self
    }

    pub fn with_sort(mut self, column: TreeSortColumn, ascending: bool) -> Self {
        self.sort_column = column;
        self.sort_ascending = ascending;
        self
    }

    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = Some(root.into());
        self
    }

    pub fn with_max_nodes(mut self, max_nodes: usize) -> Self {
        self.max_nodes = max_nodes;
        self
    }
}

impl Default for TreeConfig {
    fn default() -> Self {
        Self::noop_wake()
    }
}

/// Which folders the tree displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TreeFilter {
    /// Show a plain folder only when its scanned subtree is known to contain supported image
    /// files (directly or in a loaded descendant). Folders not scanned yet are provisionally
    /// shown so they can be expanded; Places roots/drives/network entries are always shown.
    /// Upstream has no such filter; default is `false`.
    pub images_only: bool,
    /// Show hidden folders (name starting with `.` or Windows hidden attribute). Default
    /// `true` = upstream rule (upstream lists hidden folders). `false` hides them.
    pub show_hidden: bool,
}

impl TreeFilter {
    pub fn show_all() -> Self {
        Self {
            images_only: false,
            show_hidden: true,
        }
    }
}

/// Keyboard navigation keys (tree focused). See `TreeCommand::Key`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TreeKey {
    /// Parent node (no-op at a top-level root).
    Left,
    /// Expanded + loaded: enter first child; otherwise expand and enter the first child
    /// (immediately if already loaded, after the worker scan finishes otherwise).
    Right,
    /// Previous sibling, else parent.
    Up,
    /// Next sibling, else parent's next sibling.
    Down,
    /// Refresh children of the current node, keeping selection (F5).
    Refresh,
}

/// Engine → model commands. All are cheap and non-blocking; directory I/O is queued to the
/// worker thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeCommand {
    /// Start loading Places (known folders, drives, optional Network) on a worker thread.
    /// No-op when already loaded or loading.
    LoadPlaces,
    /// Expand a node and lazily scan its children. `path` may be a tree namespace key or a
    /// filesystem path that maps to an existing/known node.
    Expand(PathBuf),
    /// Collapse a node. Cancels an in-flight scan for the node (cached children are kept).
    Collapse(PathBuf),
    /// Collapse when expanded, otherwise expand.
    Toggle(PathBuf),
    /// Select a folder: updates selection, emits an `OpenRequest` (upstream `SelectDirectory`
    /// loads the folder in the viewer), expands/reveals the node and loads its children.
    /// A Places sentinel (This PC / Network) toggles expansion and emits no open request.
    /// Accepts a tree namespace key or a filesystem path.
    Select(PathBuf),
    /// Choose a folder (double-click / Enter): same effect as `Select` (select + open request
    /// + expand).
    Activate(PathBuf),
    /// Rescan children of a node (`Some(path)`) or of the selected node (`None`, F5) on the
    /// worker thread; selection and expansion state are kept. On a Places sentinel this
    /// reloads Places instead.
    Refresh(Option<PathBuf>),
    /// Change the child sort column/direction and re-sort all loaded child lists.
    SetSort {
        column: TreeSortColumn,
        ascending: bool,
    },
    /// Change visibility filter.
    SetFilter {
        images_only: bool,
        show_hidden: bool,
    },
    /// Keyboard navigation relative to the current selection.
    Key(TreeKey),
}

/// Request emitted when the user selects/activates a folder; the app forwards
/// `fs_path` to `ViewerCommand::OpenFolder`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRequest {
    pub namespace_path: PathBuf,
    pub fs_path: PathBuf,
}

/// Kind of a tree row (drives the UI icon).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TreeNodeKind {
    /// The "This PC" / "Places" sentinel root.
    ThisPc,
    /// A known folder Places root (Desktop, Documents, Pictures, ...).
    Place(KnownFolderKind),
    /// A drive / mount root under This PC.
    Drive,
    /// The Network sentinel root or a UNC share root under it.
    Network,
    /// An ordinary folder below a Places/share root.
    Folder,
}

impl TreeNodeKind {
    /// Places roots, drives and network entries are always displayed (not filtered out).
    pub fn is_structural(self) -> bool {
        !matches!(self, TreeNodeKind::Folder)
    }
}

/// One flattened visible tree row in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    /// Row index in `TreeSnapshot::rows` (0-based).
    pub index: usize,
    /// Shell namespace key (`\\\\?\\siv-tree/...`), used by commands.
    pub path: PathBuf,
    /// On-disk / UNC browse path.
    pub fs_path: PathBuf,
    /// Label shown in the tree.
    pub name: String,
    /// Nesting depth (top-level roots are 0).
    pub depth: usize,
    /// Icon kind.
    pub kind: TreeNodeKind,
    /// Whether children are currently shown.
    pub expanded: bool,
    /// Whether the expand chevron is drawn (`loading || !children_loaded || has visible children`;
    /// sentinels always report `true`, matching upstream `directory_tree_node_expandable`).
    pub has_children: bool,
    /// Whether this row is the selected node.
    pub selected: bool,
    /// Whether a worker scan for this node's children is pending.
    pub loading: bool,
    /// Last scan error for this node (the UI may paint a second error row, as upstream does).
    pub error: Option<String>,
}

/// Immutable view of the tree for the engine thread's UI push. Rebuilt lazily by
/// `TreeModel::snapshot` only when the model changed; cloning is O(rows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeSnapshot {
    /// Monotonic model revision (bumped on every change).
    pub revision: u64,
    /// Visible rows in display order (DFS, expanded nodes only, filter applied).
    pub rows: Vec<TreeRow>,
    /// Selected node's namespace key.
    pub selected: Option<PathBuf>,
    /// Selected node's filesystem path.
    pub selected_fs: Option<PathBuf>,
    /// Top-level roots in display order.
    pub roots: Vec<PathBuf>,
    pub sort: TreeSort,
    pub filter: TreeFilter,
    pub places_loaded: bool,
    pub places_loading: bool,
    /// Places load failure text, if any.
    pub places_error: Option<String>,
    /// Whether the Network root is shown.
    pub network_visible: bool,
    /// Whether the child-scan worker thread is available.
    pub workers_available: bool,
    /// Whether any node is waiting for a worker scan.
    pub any_loading: bool,
}

impl TreeSnapshot {
    /// Find the visible row for a namespace key or filesystem path.
    pub fn row_for_path(&self, path: &std::path::Path) -> Option<&TreeRow> {
        self.rows
            .iter()
            .find(|row| row.path == path || row.fs_path == path)
    }

    /// Visible row index for a namespace key or filesystem path.
    pub fn row_index_for_path(&self, path: &std::path::Path) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| row.path == path || row.fs_path == path)
    }
}
