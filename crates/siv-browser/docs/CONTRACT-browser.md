# File-browser model contract (`siv-browser` ↔ app)

Status: round 1 (VeloFiles-inspired directory browser). GPL-3.0-only.
Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT).

`crates/siv-browser` is the headless model behind the app's directory-browser pane
(embedded sidebar + detached "Directories" window). It has no NSH / GPU / UI dependency:
pure logic plus one `ReadDirectoryChangesW` worker thread.

| Module | Content | VeloFiles source |
|---|---|---|
| `path` | `path_segments` (drive / UNC / relative), `compute_breadcrumb_layout` (Explorer overflow), `parse_path_draft`, `rank_folder_names`, `filter_drive_and_recent_suggestions`, `compute_tab_completion`, `resolve_path_draft`, `same_path_key` / `normalize_path` | `src/pathAutocomplete.ts`, `computeBreadcrumbLayout` in `src/components/AddressBar.tsx`, `folderTitleFromPath` in `src/format.ts` |
| `history` | `NavHistory` back/forward stack (truncate on push, cap 128, remove dead entries) | `src/store/actionsHistory.ts` |
| `icons` | `FileKind::from_name` + plain glyph + locale key, `TypeLabel` ("PNG File" / category / Folder) | `fileIconForEntry` / `kindLabel` in `src/format.ts` |
| `entries` | `BrowserEntry` (folder or image, hidden/system flags, kind), `read_browser_entries` (blocking; folders + images or images only, viewer scanner rules for images), `sort_entries` (folders first ascending / last descending, natural name, Size / Modified / Type), `natural_cmp`, `ListMode` / `ListFilter` | `sortEntries` / `compareNatural` in `src/format.ts`, listing + attributes in `ext/explorer-fs` |
| `watch` | `WatchDebounce` (pure: 350 ms quiet period, 1.5 s max delay), `DirWatcher` (overlapped `ReadDirectoryChangesW`, manual-reset stop event + `CancelIoEx`, worker thread) | `ext/explorer-fs/src/watch.rs`, `src/store/directoryWatch.ts` |

## App integration

| App file | Role |
|---|---|
| `app/src/browser_nav.rs` | Navigation bar UI (Back/Forward/Up/Refresh, breadcrumb with overflow popup, path input + suggestion dropdown, edit button), nav commands (`nav_back` / `nav_forward` / `nav_up` / `nav_refresh` / `begin_nav_edit` / `commit_nav_edit` / `on_nav_draft_change` / `on_nav_edit_key_event`), worker autocomplete scan |
| `app/src/browser_watch.rs` | `pump_browser` (called from `pump_and_sync`): pushes the viewer's folder into `NavHistory`, starts/stops `DirWatcher` for the shown folder, debounces dirty events with a background timer and refreshes the image list + selected tree node |
| `app/src/file_icons.rs` | Place glyphs / labels (`TreeNodeKind` → glyph), localized Type-column text |
| `app/src/shell_menu.rs` | Native Explorer context menu on a dedicated STA worker (`IContextMenu` + `IContextMenu2/3` hook via a hidden owner window + `TrackPopupMenuEx`), browser commands appended with ids `0xE000..0xE003`, fallback NSH popup menu |
| `app/src/tree_list.rs` | Browser list pane: `ImageListState` (rows, sort, mode, show_hidden), `read_browser_entries` worker, filter/sort, thumbnails for images only, folder rows enter the folder, right-click shell menu |
| `app/src/tree_ui.rs` | Tree panel (per-place glyphs, refresh button, right-click shell menu), keyboard handling (Alt+Left/Right/Up, Backspace = Up, Ctrl+C copy path, Ctrl+L / Alt+D edit path), embedded sidebar / detached window |
| `crates/siv-tree` | Unchanged: places / drives / network tree model |

## Threading

- Engine thread: `pump_browser`, nav state updates, list filter/sort, `HandleMenuOutcome` — all non-blocking.
- Listing worker: `blocking(read_browser_entries)` with a generation counter (stale results dropped).
- Autocomplete worker: `blocking(scan_suggestions)` with a draft generation counter.
- Watcher thread (`siv-browser-watch`): `ReadDirectoryChangesW` overlapped read, wakes the engine
  through the shared `wake_tx`; dropped/stopped on folder change (stop event + `CancelIoEx`).
- Shell menu worker: fresh STA thread per menu with `OleInitialize`, a hidden owner window and the
  modal `TrackPopupMenuEx` loop; the outcome returns through `spawn_task` → `finish_shell_menu`.

## Keyboard map (browser panel focused)

| Key | Action |
|---|---|
| ↑ / ↓ / Home / End | previous / next / first / last image row (folders skipped, wraps) |
| Enter | open the current image (or the first folder when the list has no images; tree: activate selected folder) |
| ← / → | tree: parent / expand-first-child |
| Backspace | up to parent folder (tree or list) |
| Alt+Left / Alt+Right / Alt+Up | history back / forward / up |
| Mouse Back / Forward | history back / forward |
| F5 | refresh list (list focus) / selected tree node (tree focus) + viewer refresh via toolbar/nav |
| Ctrl+C | copy focused path as text (list image row or selected tree folder) |
| Ctrl+L / Alt+D | edit the path in the address bar |
| Tab / ↑ / ↓ (while editing) | complete / step suggestions |
| Enter / Esc (while editing) | navigate / cancel editing |
| Esc (browser focus) | leave the browser keyboard focus |
| Delete / Shift+Delete | unchanged viewer semantics: deletes the viewer's current image (confirm / permanent) |

## Tests

- `cargo test -p siv-browser`: 32 tests (path segments, breadcrumb overflow, draft parsing,
  suggestion ranking, Tab completion, draft resolution, history stack, icon/type mapping,
  natural sort + folders-first, filter, listing with attributes, debounce, live watcher).
- `cargo test -p nsh-app-nsh-image-viewer`: browser list sorting/filter/navigation, nav
  autocomplete scan, drives-from-snapshot, shell-menu action/id mapping, place glyphs, locale keys.
