# Directory-tree model contract (`siv-tree` ↔ app)

Status: round 1 (headless tree model). GPL-3.0-only.

`crates/siv-tree` is the headless port of upstream Simple Image Viewer's directory-tree
logic (`src/app/directory_tree/{mod,namespace,node_store,sort,visibility,keyboard_nav,workers}.rs`,
the tree-state parts of `app.rs` and `domains.rs`, plus the Places loader from `app.rs`).
It has no egui / NSH / GPU dependencies and does no rendering. It owns the shell-namespace
node arena, lazy children scans, Places roots, selection / reveal, keyboard navigation,
sorting, visibility filtering, the flattened visible-row snapshot and `OpenFolder` intents.

The app owns the UI (embedded sidebar tree / detached tree window), focus, hotkeys, panel
layout and persistence; the viewer owns the opened folder (`ViewerCommand::OpenFolder`).

## Threading model

| Thread | Work |
|---|---|
| Engine thread (app task) | `TreeModel::new`, `handle`, `pump`, `snapshot`, `take_open_request`. Cheap and non-blocking: no `read_dir`, no Places enumeration, no blocking channel waits. |
| `siv-tree-children` worker | One bounded request channel → reads one directory listing at a time (through short-lived `siv-tree-read-dir-N` helper threads with a 30 s timeout), sends a result and calls the coalesced `wake`. |
| `siv-tree-places` worker | Detached thread running `siv_core::directory_tree_places::load()` (Shell/COM enumeration on Windows); sends one result and wakes. |
| read_dir helper threads | Up to 4 concurrent OS `read_dir` calls; a timed-out helper is orphaned (its slot is recycled when it exits) and duplicate reads of the same path are rejected while in flight. |

`TreeModel` is `Send` and meant to live behind a mutex in the engine thread's state.
Workers never touch model state; they only send `ChildrenResult` / Places results and call
`wake`. `Drop` signals shutdown, drops the channels and leaves detached threads to exit on
their own (a hung network `read_dir` / Shell enumeration never blocks teardown).

```rust
use std::sync::Arc;
use siv_tree::*;

let wake = Arc::new(move || app.wake_engine()); // called from worker threads
let mut tree = TreeModel::new(
    TreeConfig::new(wake)                 // places = true: loads Desktop/Documents/.../drives/Network
        .with_images_only(false)
        .with_sort(TreeSortColumn::Name, true),
);

// Engine-thread task (woken by `wake`):
tree.handle(TreeCommand::LoadPlaces);     // optional when config.places == true (starts in new)
tree.handle(TreeCommand::Expand(path));   // queues a worker scan on first expand
let changed = tree.pump();                // drains worker results, applies lazy scans / refresh
let snap = tree.snapshot();               // push rows into signals for painting
if let Some(req) = tree.take_open_request() {
    // app forwards to ViewerCommand::OpenFolder { path: req.fs_path, recursive: false }
}

// Pointer/keyboard handlers on the tree (only while the tree has keyboard focus):
tree.handle(TreeCommand::Select(row.path.clone()));
tree.handle(TreeCommand::Key(TreeKey::Right));
tree.handle(TreeCommand::Refresh(None));  // F5
```

## Configuration — `TreeConfig`

| Field | Meaning |
|---|---|
| `wake: Arc<dyn Fn() + Send + Sync>` | Worker→engine wake callback. Called at most once per pending wake (a shared flag set by workers, cleared by `pump` before draining); must be cheap and thread-safe. |
| `places: bool` | Start `siv_core::directory_tree_places::load()` on a worker thread in `new` (non-blocking). |
| `images_only: bool` | Initial `TreeFilter::images_only`. |
| `show_hidden: bool` | Initial `TreeFilter::show_hidden`. |
| `sort_column`, `sort_ascending` | Initial `TreeSort` (default `Name` ascending). |
| `root: Option<PathBuf>` | Optional filesystem folder shown as a top-level tree root through its mount/share ancestor chain **before** Places load (upstream pre-Places bootstrap display root). With `places = true` the custom root is replaced when Places are applied. |
| `max_nodes: usize` | Node arena cap (0 → `MAX_DIRECTORY_TREE_NODES` = 8192, upstream value). |

Helpers: `TreeConfig::new(wake)` (`places = true`), `TreeConfig::noop_wake()`
(`places = false`, no-op wake — tests / externally driven Places), `.with_places(bool)`,
`.with_images_only(bool)`, `.with_show_hidden(bool)`, `.with_sort(column, ascending)`,
`.with_root(path)`, `.with_max_nodes(n)`. `Default` = `noop_wake()`.

## Commands — `TreeCommand`

All are cheap and non-blocking; state changes happen synchronously in `handle`. Any change
marks the model dirty, so the next `pump` returns `true`. Most path-taking commands accept
either a tree namespace key (`TreeRow::path`) or a filesystem path (`TreeRow::fs_path`);
a filesystem path is mapped through the namespace rules below.

| Command | Behaviour |
|---|---|
| `LoadPlaces` | Start the Places load worker when not loaded/loading. No-op otherwise. |
| `Expand(path)` | Set `expanded = true`; when children are neither loaded nor loading, queue a worker scan (`loading = true`). |
| `Collapse(path)` | Set `expanded = false`. Cancels a pending scan for that node (`loading = false`, request id invalidated, cancel flag set); cached children are kept so a re-expand is instant. Selection is unchanged. |
| `Toggle(path)` | Collapse if expanded, else Expand. |
| `Select(path)` | Select a folder: updates `selected` / `selected_fs`, reveals and expands ancestors (queueing their scans if needed), expands and lazily loads the node, and pushes an `OpenRequest` (upstream `SelectDirectory` loads the folder in the viewer). On a Places sentinel (This PC / Network) it only toggles expansion and emits **no** open request. |
| `Activate(path)` | Choose a folder (double-click / Enter): same behaviour as `Select` (select + reveal + expand + `OpenRequest`; sentinel toggles). |
| `Refresh(Some(path))` | F5 on a node: `expanded = true`, clears the cached child list, cancels any pending scan and rescans children on the worker thread. Selection and expansion are kept. If the path resolves to This PC / Network, re-runs the Places loader instead (curated children are not `read_dir` output). |
| `Refresh(None)` | Same for the selected node (or the node mapped from `selected_fs`). |
| `SetSort { column, ascending }` | Updates `TreeSort` and re-sorts every loaded child list in place (stable; see Sorting). |
| `SetFilter { images_only, show_hidden }` | Updates the visibility filter; no rescans. |
| `Key(TreeKey::{Left, Right, Up, Down, Refresh})` | Keyboard navigation relative to the current selection (see below). No-op when nothing is selected. |

### Open requests

`take_open_request(&mut self) -> Option<OpenRequest>` pops the FIFO queue of
`OpenRequest { namespace_path, fs_path }`. Requests are emitted by:

- `Select` / `Activate` of a non-sentinel folder;
- keyboard `MoveTo` (Left/Up/Down/Right-into-loaded-child) of a non-sentinel folder;
- deferred `Right` first-child selection once the scan finishes;
- **not** by a Places reload: applying Places re-reveals the existing selection without
  emitting an open request.

The app forwards `fs_path` to `ViewerCommand::OpenFolder { path, recursive: false }` and
decides persistence (`settings.tree_nav_selected_dir` / `tree_nav_selected_namespace_path`
← `snapshot.selected_fs` / `snapshot.selected`).

## Keyboard navigation (`TreeKey`)

Matches the upstream `resolve_folder_tree_key` / README_CN 目录树 table:

| Key | Behaviour |
|---|---|
| `Left` | Parent node of the selected node (`MoveTo` + open request). No-op at a top-level root. |
| `Right` | If the node is expanded and children are loaded: select its first *visible* child (no-op when none). Otherwise expand it and select the first visible child immediately when children are already cached, or keep a pending first-child selection and select the child (with open request) when the worker scan finishes. |
| `Up` | Previous visible sibling in the same parent, else the parent. Top-level roots are siblings; at the first root: no-op. |
| `Down` | Next visible sibling, else the parent's next visible sibling ("uncle"). At the last root / last sibling with no uncle: no-op. |
| `Refresh` (F5) | `Refresh(Some(current))` — refresh children of the current node, keeping selection. |

Details kept from upstream:

- Moving to a Places sentinel (This PC / Network) toggles its expansion instead of selecting
  it; sentinels are never `selected`. Consequently `Right` on the selected last root (when
  `Down` reaches the sentinel) toggles the sentinel and leaves the selection unchanged.
- A pending first-child selection is cancelled when the user selects a different node or the
  node loads with no visible children / an error.
- Sibling order follows the active sort; filtered-out (hidden / images-only) nodes are skipped.
- Navigation uses the currently selected node; without a selection `Key` is a no-op.
- `Left` / `Up` / `Down` to a regular folder select it and therefore emit an open request
  (upstream `SelectDirectory` → `load_directory`).

## `pump()`

`pump(&mut self) -> bool` never blocks:

1. clears the wake coalescing flag (so any worker completion during the pump wakes again);
2. drains the Places result (if any): applies it via `initialize_places` (generation bump,
   node reset to Places roots, in-flight scans cancelled) and re-reveals the selection;
3. drains up to 256 children results: applies load/refresh results, ignores stale
   generation / cancelled / superseded request ids, then consumes a pending first-child
   selection (selecting it emits an open request). If more results are queued, it calls
   `notify` so the engine pumps again;
4. retries deferred child requests (requests that hit the bounded request channel are kept
   in a FIFO queue, never dropped);
5. returns `true` iff anything changed since the previous `pump` (including commands handled
   via `handle`). The first `pump` after `new` returns `true`.

**No timers** are required: rescan scheduling is push-based via the worker `wake`.

## Snapshot — `TreeSnapshot` / `TreeRow`

`snapshot(&self) -> TreeSnapshot` is rebuilt lazily only when the model revision changed
and then cloned (O(rows)); plain data, no workers or locks needed by the UI.

`TreeSnapshot`:

- `revision: u64` — bumped on every change.
- `rows: Vec<TreeRow>` — visible rows in display order: DFS over top-level roots, expanded
  nodes only, filter applied.
- `selected: Option<PathBuf>` — selected namespace key; `selected_fs: Option<PathBuf>`.
- `roots: Vec<PathBuf>` — top-level namespace keys in order: before Places loaded the
  custom/pre-Places root(s); after Places: known folders in Places order, This PC, and
  Network last when visible.
- `sort: TreeSort`, `filter: TreeFilter`.
- `places_loaded`, `places_loading`, `places_error: Option<String>`, `network_visible`,
  `workers_available`, `any_loading: bool`.
- helpers `row_for_path(path)` / `row_index_for_path(path)` (match namespace key or fs path).

`TreeRow` (index is the row's position in `rows`):

| Field | Meaning |
|---|---|
| `index: usize` | 0-based row index in the flattened snapshot. |
| `path: PathBuf` | Shell namespace key (`\\\\?\\siv-tree/...`), used in commands. |
| `fs_path: PathBuf` | On-disk / UNC browse path (namespace key for sentinels). |
| `name: String` | Display label: Places label for known folders / This PC / Network, UNC `server\\share` for shares, folder name otherwise. |
| `depth: usize` | Nesting depth (roots 0). |
| `kind: TreeNodeKind` | `ThisPc`, `Place(KnownFolderKind)`, `Drive`, `Network` (sentinel or share root), `Folder`. |
| `expanded: bool` | Children shown. |
| `has_children: bool` | Expand chevron: sentinels always `true`; otherwise `loading || !children_loaded || any visible child` (upstream `directory_tree_node_expandable`). |
| `selected: bool` | Row is the selected node. |
| `loading: bool` | Worker scan pending. |
| `error: Option<String>` | Last scan error; the UI may paint a second error row beneath the node like upstream. |

There are **no thumbnail fields**: strip previews / image-list thumbnails are out of scope
(see TODO). Hidden/error nodes still participate in keyboard navigation only when visible.

## Namespace keys (`siv_tree::namespace`, public)

All node keys are shell-style namespace paths with `/` separators (upstream
`namespace.rs`, ported verbatim):

- sentinels: `\\\\?\\siv-tree/ThisPC`, `\\\\?\\siv-tree/Network` (`is_places_sentinel_namespace_path`)
- known folders: `\\\\?\\siv-tree/KnownFolder/<Kind>` (`siv_core::directory_tree_places::types::known_folder_namespace_path`)
- drives / mounts: `\\\\?\\siv-tree/Mount/<percent-encoded fs root>`
- UNC shares: `\\\\?\\siv-tree/Network/Share/<percent-encoded share>`

Public helpers: `normalize_tree_namespace_path`, `is_tree_namespace_path`,
`is_mount_namespace_path`, `is_network_share_namespace_path`,
`is_places_sentinel_namespace_path`, `is_this_pc_namespace_path`,
`is_network_namespace_path`, `this_pc_namespace_path`, `network_namespace_path`,
`drive_mount_namespace_path`, `network_share_namespace_path`, `namespace_child_path`,
`namespace_ancestor_chain`, `fs_path_for_mount_namespace`,
`fs_path_for_known_folder_namespace`, `fs_path_for_network_share_namespace`,
`namespace_path_ancestor_chain`, `directory_display_name`, `unc_share_root`,
`unc_share_display_name`, `volume_root_for_path`. Root constants
`THIS_PC_NAMESPACE_PATH` / `NETWORK_NAMESPACE_PATH` are re-exported at the crate root.

Filesystem → namespace priority (upstream `namespace_path_for_fs_path`): deepest known
folder prefix, UNC share root, deepest Places drive root, then (before Places load) the
heuristic volume root (`volume_root_for_path`), then Unix `/` when it is a Places drive.
`Select(fs_path)` of a folder outside all roots on Windows still works pre-Places through
the volume root (e.g. `C:\\` → `Mount/C%3A%5C/...` chain); on other paths without a
volume root it is ignored.

## Sorting (`siv_tree::sort`, public)

`TreeSortColumn::{Name, Size, Modified}`, `TreeSort { column, ascending }` (root
re-exports). Default: `Name` ascending.

- `Name`: case-insensitive Unicode lowercase comparison (upstream uses Win32
  `CompareStringOrdinal` on Windows / `CFStringCompare` on macOS; using the lowercase
  fallback everywhere is a documented simplification — ordering may differ slightly for
  exotic non-ASCII names).
- `Modified`: Unix seconds from the directory entry metadata; missing timestamps sort
  last in ascending order.
- `Size`: directory entry `len()` captured by the worker. Directory sizes are not
  meaningful on most filesystems (often 0 on Windows/NTFS); kept because upstream's image
  list offers the column and the generic sorter is shared.
- Stability: primary key mirrored when descending; ties broken by original index
  (ascending: left before right; descending: right before left), so descending is an exact
  mirror of ascending (upstream `image_list_sort_order` behaviour, verified by test).
- The worker returns entries sorted by name; `apply_children_result` and `SetSort` sort
  children with the active `TreeSort`. Because children are kept sorted in the arena,
  keyboard siblings, reveal chains and snapshots all see the same order.
- `sort::sort_order(len, column, ascending, names, sizes, modified) -> Vec<usize>` is the
  reusable generic sorter for the future image list (upstream `sort.rs` port).

Deviation: upstream sorted folder children by raw path (`children.sort()` on `PathBuf`)
and had no tree-column UI; here folder children default to name ascending and `SetSort`
sorts the tree as well.

## Visibility & filtering (`TreeFilter`, `siv_tree::visibility`)

Upstream rules ported in the model:

- Worker scans list **subdirectories only**, skipping symlinks, traversal boundaries
  (junctions / reparse links via `siv_core::scanner::skip_directory_traversal_entry`) and
  non-browsable system folders (`$RECYCLE.BIN`, `System Volume Information`,
  `$WINDOWS.~BT`, `$WINDOWS.~WS`, `Config.Msi`).
- Upstream shows hidden folders (it has no hidden filter) → `TreeFilter::show_hidden`
  defaults to `true`. Setting it to `false` hides `Folder` nodes marked hidden by the
  worker (`.name` prefix, or Windows `FILE_ATTRIBUTE_HIDDEN`), including their subtrees
  and hiding children of hidden ancestors.
- Places roots, drives, network entries and shares (`TreeNodeKind::is_structural()`) are
  always shown.
- `images_only` (new NSH filter, default `false`; upstream has no folder image filter):
  a `Folder` is shown iff its scanned subtree is not known to be image-free. The worker
  sets `contains_images` when a folder directly contains files whose extension
  `siv_core::scanner::is_supported_extension` accepts. Unscanned folders (or folders with
  an unscanned descendant) are provisionally visible so they can be expanded; once a folder
  and all its loaded descendants are scanned with no images it disappears. Filtering never
  clears expansion state or selection.
- Node cap: 8192 nodes; a scan that hits the cap leaves `children_loaded = false` and sets
  the error `"Directory tree node limit reached"` so a re-expand can retry (upstream
  behaviour).

`visibility.rs` upstream is actually repaint-range culling, not folder filtering; its pure
predicates are ported as public helpers for the app UI wave:
`row_range_intersects_visible(visible, start, end, cap)`,
`appended_rows_affect_visible(prev, new, visible, cap)`,
`folder_children_load_affects_visible(visible_range, places_loaded, node_row_index, scroll_to_selected)`,
with `BOOTSTRAP_FOLDER_VISIBLE_ROW_CAP = 32` / `BOOTSTRAP_STRIP_VISIBLE_ROW_CAP = 64`.

## Workers, channels, cancellation

- Request channel bounded 64 (engine → worker), result channel bounded 64 (worker → engine).
  Requests that find the request channel full are queued in the model (`deferred_requests`)
  and retried each `pump`; results that cannot be delivered within 5 s are dropped with a
  warning (worker also aborts sends on shutdown).
- Request coalescing: pending requests are deduplicated by namespace path, latest wins
  (upstream `coalesce_children_requests`).
- `read_dir` runs in a helper thread with a 30 s timeout, at most 4 helper reads in flight
  process-wide, and a process-wide in-flight path set that rejects duplicate reads with
  `"Directory is already being read"` (upstream `workers.rs` timeout/guard port). The worker
  retries a busy read up to 40 × 5 ms (so two models in one process, or a refresh racing a
  finishing helper, do not surface a spurious busy error) before reporting it.
- Cancellation is three-layered:
  1. per-node `request_id` — only a result whose id matches the node's current loading
     request is applied (collapse, refresh, re-expand invalidate the old id);
  2. per-request `AtomicBool` cancel token — collapse/refresh/reload set it; the worker
     skips a cancelled request before reading and drops the result without waking if it was
     cancelled while reading;
  3. Places reload bumps `generation`, which invalidates every in-flight result.
- Scan result fields: subdirectory paths/names, directory-entry modified time, entry size,
  hidden flag, and parent `contains_images`. Worker-side sorting is by name.
- Places loading spawns a detached thread per request wrapping
  `siv_core::directory_tree_places::load()` in `catch_unwind`; it stores
  `known_folders`, `drives`, optional `network_locations`, labels. After apply, the saved
  selection is re-mapped/re-revealed and its ancestors reloaded.
- Wake coalescing: workers share one `flagged` atomic; `notify` calls the wake callback only
  when the flag transitions false→true; `pump` clears it at the start.
- Error messages are plain English (upstream used rust_i18n keys); Places labels and known
  folder display names still come localized from `siv-core`.

## Ported vs simplified / omitted

Ported (upstream references):

- `namespace.rs` → `src/namespace.rs` (verbatim logic + browse display / UNC / volume-root
  helpers moved from `ui.rs`).
- `node_store.rs` → `src/node_store.rs` (arena, path index, cap, swap-remove retain;
  `TreeNode` payload extended with metadata, hidden, contains_images, request_id).
- `sort.rs` → `src/sort.rs` (generic name/size/modified order, missing-modified-last,
  mirror tie-break; locale comparison simplified to lowercase compare).
- `visibility.rs` → `src/visibility.rs` (pure predicates).
- `keyboard_nav.rs` → `src/keyboard_nav.rs` (resolver outcomes; egui key reading and command
  sending moved into the model).
- `workers.rs` → `src/workers.rs` (children loop, coalescing, timeout helper pool,
  in-flight path guard, send timeout; added cancellation tokens, child metadata,
  contains_images, Places loader thread, file-level scan details in `ChildEntry`).
- `mod.rs` tree state → `src/model.rs`: commands (`ToggleExpanded`, `SelectDirectory`,
  `RefreshChildren`, `ExpandTowardFirstChild`), `initialize_places`,
  `reset_interrupted_children_loads`, `ensure_network_visible`,
  `ensure_network_share_mounted`, `take_pending_first_child_selection`,
  `expand_namespace_node`, `refresh_children`, `apply_children_result`,
  `reveal_selected_namespace`, `link_revealed_selection_to_parents`,
  `namespace_path_for_fs_path`, `fs_path_for_namespace_node`,
  `filter_children_for_places_mounts`, `set_custom_root` (pre-Places root).
- `app.rs` → Places load/apply, command handling for tree commands, pending first-child
  selection after results; `domains.rs` snapshot publish → on-demand cached
  `TreeSnapshot`.

Simplified / adapted (approved deviations):

- Single `TreeSnapshot` (built lazily when the revision changes) instead of upstream's
  `ArcSwap` tree/list/preview snapshots + `DirectoryTreeView`/`DirectoryTreeUiChrome` UI
  staging; no scroll flags, panel widths, window placement, or publish coalescing.
- `TreeNodeKind::Drive` / `Network` (share) only for actual mount/share roots; upstream's
  `is_mount_namespace_path` prefix test paints every descendant of a drive with a drive
  icon. Descendants are `Folder` here.
- `Refresh` on This PC / Network re-runs the Places loader (upstream tried to `read_dir` the
  namespace path, which cannot succeed). Places reload preserves the sentinels' expanded
  state.
- Sorting defaults to name ascending and applies to tree children (upstream children sorted
  by raw path, no tree sort UI).
- `TreeFilter` (`images_only` new; `show_hidden` defaults to upstream behaviour).
- Places labels fall back to `"Network"` / no-op `"This PC"` if Places were never loaded.
- Error strings are English constants instead of rust_i18n lookups.

## Out of scope this round (TODO)

| Area | Upstream pointer | Notes |
|---|---|---|
| Thumbnails / strip previews (GPU textures, decode probes, per-frame budgets) | `src/app/directory_tree/strip_previews/{mod,gpu,poll,schedule,checks}.rs`, `src/app/directory_tree_strip_cache.rs` (~5.6k lines) | Rendering/GPU wave + app. `siv-core` already has `loader/decode/directory_tree_thumb`. |
| egui UI: folder tree painting, image list rows, headers, splitters, detached window | `src/app/directory_tree/ui.rs` (~2k lines), `view.rs` (`DirectoryTreeView`, `DirectoryTreeUiChrome`), `src/app/directory_tree_strip_cache.rs` | App wave with `siv-ui`: sidebar tree, detached window, drag, focus, wheel blocking, context menu, hotkey chords. |
| Image list pane of tree mode (file rows, preview layout, metadata worker, list selection, in-list sorting keys) | `DirectoryTreeListState` / `DirectoryTreeFileRow` in `src/app/directory_tree/mod.rs`, `domains.rs`, `workers.rs` (`directory_tree_metadata_worker_loop`, `FileMetadataRequest`), list parts of `ui.rs`/`app.rs`, `sort.rs::image_list_sort_indicator_fields` | App wave; `sort::sort_order` and `visibility` helpers are ready for it. Upstream's "image-only" list filtering is the viewer's folder scan, not part of the tree. |
| Settings persistence (selected dir + namespace, panel widths, window placement, preview settings) | `Settings::{tree_nav_selected_dir, tree_nav_selected_namespace_path, directory_tree_*}` in `crates/siv-core/src/settings.rs`, `app.rs` persist functions | App wave: restore via `TreeCommand::Select(saved_fs)` (or persisted namespace key) and persist `snapshot.selected_fs` / `snapshot.selected`. |
| Multi-browser alias display, pre-Places `pre_places_folder_display_root` details | `view.rs::pre_places_folder_display_root`, `tests.rs` reveal/alias cases | Model keeps distinct namespace keys per parent (known folder vs mount alias), reveal, place-mount dedupe and UNC mounting; snapshot roots cover the pre-Places display root. |

## Tests

- `cargo test -p siv-tree`: 46 unit tests (namespace, sort, visibility, keyboard_nav,
  workers, model) + 2 integration tests in `tests/integration.rs`:
  - sorting (name/size/modified asc/desc, tie mirror, missing modified last);
  - visibility (hidden, images_only with provisional unknown, filter re-enable);
  - expand/collapse, lazy load, refresh keeping selection, stale generation/request ids,
    cancellation on collapse and worker-error rows;
  - keyboard navigation (Left/Right/Up/Down/F5, deferred first child, sentinel toggle,
    filtered siblings skipped);
  - open-request FIFO emission, Places initialize, network/UNC share mounting, node cap;
  - worker coalescing, duplicate in-flight read rejection, real temp-tree scan with pump
    loop until loaded (and real missing-folder error).
- Not covered automatically: a real `siv_core::directory_tree_places::load()` run (Shell
  enumeration is slow/environment-dependent); the Places worker is exercised indirectly by
  the sentinel-refresh unit test (spawn + loading state).
