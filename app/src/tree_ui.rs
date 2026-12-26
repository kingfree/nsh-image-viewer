// SPDX-License-Identifier: GPL-3.0-only
//! Directory tree UI: the engine-thread `siv_tree::TreeModel` bridged to app signals
//! with the same wake → pump → snapshot pattern as the viewer, plus the embedded
//! sidebar (left of the canvas, resizable, toggleable) and the detached tree window.
//!
//! Threading: `TreeModel` lives behind `Rc<RefCell<Option<..>>>` on the engine thread;
//! its worker threads (Places loader, read_dir workers) only call the shared wake
//! channel. `AppState::pump_tree` drains worker results and open requests, publishes
//! the flattened snapshot into `tree_snapshot` and forwards `OpenRequest::fs_path` to
//! `ViewerCommand::OpenFolder`.
//!
//! Image list pane: the selected folder's images with thumbnail previews live in
//! `tree_list.rs` (model, sorting, rows, keyboard) and `thumbs.rs` (worker decode pool +
//! LRU cache). The embedded sidebar stacks it below the folder tree; the detached window
//! shows it in a column beside the tree (resizable split). `publish_tree` feeds the tree's
//! `selected_fs` into `tree_list::sync_image_list_with_selection`.
//!
//! TODO(thumbnails): non-raster formats (TIFF/AVIF/HEIF/JXL/EXR/HDR/PSD/RAW) show a neutral
//! format badge this wave instead of upstream's `directory_tree_strip_cache` GPU previews.
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! per-place sidebar glyphs (`file_icons::place_glyph`), Up / Back / Forward / copy-path
//! shortcuts and the Explorer context menu on tree folders (`shell_menu.rs`).

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use nsh_core::element::desktop::{current_window, open_window, window};
use nsh_core::element::{KeyEvent, PressEvent, list};
use nsh_core::prelude::*;
use siv_tree::{
    TreeCommand, TreeConfig, TreeKey, TreeModel, TreeRow, TreeSnapshot, TreeNodeKind,
    TreeSortColumn,
};
use siv_ui::list::{ROW_HEIGHT, TREE_INDENT};
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::actions::AppAction;
use crate::i18n::tr;
use crate::keys::{Key, KeyChord, MOD_NONE};
use crate::state::AppState;

/// Default embedded sidebar width in points.
pub const TREE_WIDTH_DEFAULT: f32 = 260.0;
/// Narrowest embedded sidebar width in points.
pub const TREE_WIDTH_MIN: f32 = 180.0;
/// Widest embedded sidebar width in points.
pub const TREE_WIDTH_MAX: f32 = 520.0;
/// Glyph lane + twisty button width in a tree row (points).
const TREE_GLYPH_LANE: f32 = 24.0;
/// Thickness of the sidebar's drag-to-resize divider (points).
const DIVIDER_WIDTH: f32 = 5.0;

// ---------------------------------------------------------------------------
// Pure display helpers (unit-tested)
// ---------------------------------------------------------------------------

/// Plain-glyph icon for a tree row's kind (the design system's glyph family,
/// no emoji-presentation glyphs).
pub fn node_kind_glyph(kind: TreeNodeKind) -> &'static str {
    // Per-place glyphs (Desktop / Documents / Pictures / Downloads / Music / Videos /
    // Profile) ported from VeloFiles' sidebar icons (see `file_icons::place_glyph`).
    crate::file_icons::place_glyph(kind)
}

/// Display label of a row (kind glyph + name).
pub fn row_display_label(row: &TreeRow) -> String {
    format!("{}  {}", node_kind_glyph(row.kind), row.name)
}

/// Second line painted under a row: a loading caption while its worker scan is
/// pending, else the last scan error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowSecondLine {
    Loading,
    Error(String),
}

/// The second line for `row`, if any.
pub fn row_second_line(row: &TreeRow) -> Option<RowSecondLine> {
    if row.loading {
        return Some(RowSecondLine::Loading);
    }
    row.error
        .as_ref()
        .filter(|message| !message.is_empty())
        .map(|message| RowSecondLine::Error(message.clone()))
}

/// Twisty glyph for a row: loading dots while a scan is pending, else the
/// expanded / collapsed chevron.
pub fn chevron_glyph(row: &TreeRow) -> &'static str {
    if row.loading {
        "…"
    } else if row.expanded {
        "▾"
    } else {
        "▸"
    }
}

/// Sort header click: clicking the active column flips its direction, clicking
/// another column sorts by it ascending.
pub fn next_sort(column: TreeSortColumn, ascending: bool, clicked: TreeSortColumn) -> (TreeSortColumn, bool) {
    if clicked == column {
        (column, !ascending)
    } else {
        (clicked, true)
    }
}

/// Maps a key name to the tree keyboard command (`TreeKey`): arrows + F5.
pub fn tree_key_for(name: &str) -> Option<TreeKey> {
    Some(match name {
        "ArrowLeft" | "Left" => TreeKey::Left,
        "ArrowRight" | "Right" => TreeKey::Right,
        "ArrowUp" | "Up" => TreeKey::Up,
        "ArrowDown" | "Down" => TreeKey::Down,
        "F5" => TreeKey::Refresh,
        _ => return None,
    })
}

/// Row identity for the virtualized list (stable across insertions).
pub fn row_identity(row: &TreeRow) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    row.path.hash(&mut hasher);
    hasher.finish()
}

/// Flattens the snapshot's rows into display data (pure; used by tests and
/// to derive summary counts for the header).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowDisplay {
    pub identity: u64,
    pub label: String,
    pub indent: usize,
    pub chevron: Option<&'static str>,
    pub selected: bool,
    pub second_line: Option<RowSecondLine>,
}

/// Display projection of a snapshot (one entry per visible row).
pub fn project_rows(snapshot: &TreeSnapshot) -> Vec<RowDisplay> {
    snapshot
        .rows
        .iter()
        .map(|row| RowDisplay {
            identity: row_identity(row),
            label: row_display_label(row),
            indent: row.depth,
            chevron: row.has_children.then(|| chevron_glyph(row)),
            selected: row.selected,
            second_line: row_second_line(row),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Engine-thread model lifecycle (AppState impl)
// ---------------------------------------------------------------------------

impl AppState {
    /// Creates the directory-tree model (`TreeConfig::new(wake)` starts the Places
    /// loader on a worker thread) and publishes the first snapshot. Called once at
    /// startup from `AppState::start_viewer`.
    pub fn init_tree(&self) {
        let tx = self.wake_tx.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = tx.send(());
        });
        let doc = self.settings.with_untracked(|d| d.clone());
        // Restore the persisted sidebar state (open + width).
        self.tree_open.set(doc.show_directory_tree_nav);
        self.tree_width.set(
            doc.directory_tree_embedded_panel_width
                .filter(|w| w.is_finite())
                .map(|w| w.clamp(TREE_WIDTH_MIN, TREE_WIDTH_MAX))
                .unwrap_or(TREE_WIDTH_DEFAULT),
        );
        // After Places load the tree starts from the gallery directory when one is
        // restored (upstream pre-Places bootstrap root), else the Places roots.
        let mut config = TreeConfig::new(wake)
            .with_images_only(false)
            .with_show_hidden(true);
        if let Some(dir) = self.last_image_dir.borrow().clone().filter(|d| d.is_dir()) {
            config = config.with_root(dir);
        }
        let model = TreeModel::new(config);
        *self.tree_model.borrow_mut() = Some(model);
        self.publish_tree();
        let _ = doc;
    }

    /// Engine-thread tree pump: drains worker results, forwards open requests to
    /// the viewer (`OpenFolder` with the recursive setting) and publishes a new
    /// snapshot when the model changed. Non-blocking; called from the shared wake
    /// pump task (before the viewer's own pump, regardless of viewer boot state).
    pub fn pump_tree(&self) {
        let (changed, requests) = {
            let mut slot = self.tree_model.borrow_mut();
            let Some(model) = slot.as_mut() else {
                return;
            };
            let changed = model.pump();
            let mut requests = Vec::new();
            while let Some(request) = model.take_open_request() {
                requests.push(request);
            }
            (changed, requests)
        };
        for request in requests {
            log::info!(target: "app.tree", "open folder request: {}", request.fs_path.display());
            self.open_folder(request.fs_path, "directory tree");
        }
        if changed {
            self.publish_tree();
        }
    }

    /// Copies the model's current snapshot and loading/error state into signals
    /// (only writes signals whose value changed). A changed selection is persisted
    /// to `Settings::tree_nav_selected_dir` / `tree_nav_selected_namespace_path`.
    pub fn publish_tree(&self) {
        let Some(snapshot) = ({
            let slot = self.tree_model.borrow();
            slot.as_ref().map(|model| model.snapshot())
        }) else {
            return;
        };
        let busy = snapshot.any_loading || snapshot.places_loading;
        let error = snapshot
            .places_error
            .clone()
            .or_else(|| snapshot.rows.iter().find_map(|row| row.error.clone()));
        if self.tree_busy.get_untracked() != busy {
            self.tree_busy.set(busy);
        }
        if self.tree_error.get_untracked() != error {
            self.tree_error.set(error);
        }
        let selection_changed = self.tree_snapshot.with_untracked(|previous| {
            previous.as_ref().and_then(|s| s.selected.clone()) != snapshot.selected
        });
        let selected_fs = snapshot.selected_fs.clone();
        let selected_namespace = snapshot.selected.clone();
        if self.tree_snapshot.with_untracked(|previous| previous.as_ref() != Some(&snapshot)) {
            self.tree_snapshot.set(Some(snapshot));
        }
        if selection_changed {
            self.update_settings(|settings| {
                settings.tree_nav_selected_dir = selected_fs.clone();
                settings.tree_nav_selected_namespace_path = selected_namespace;
            });
            // Image list pane follows a changed tree selection (lists it on a worker when the
            // selection moved to another folder). Other snapshot updates (loading flags,
            // expanded children) leave the list alone so address-bar navigation away from the
            // tree's selected folder is not reverted.
            self.sync_image_list_with_selection(selected_fs.as_deref());
        }
    }

    /// Hands a `TreeCommand` to the model and republishes the snapshot at once, so
    /// selection / expansion highlight reacts in the same handler; worker results
    /// arrive through the wake channel.
    pub fn handle_tree_command(&self, command: TreeCommand) {
        let handled = {
            let mut slot = self.tree_model.borrow_mut();
            match slot.as_mut() {
                Some(model) => {
                    model.handle(command);
                    true
                }
                None => false,
            }
        };
        if !handled {
            return;
        }
        let _ = self.wake_tx.send(());
        self.pump_tree();
    }

    /// Spawns a `TreeCommand` through the model without reading open requests back
    /// (used by keyboard handlers that go through `handle_tree_command`).
    pub fn tree_command(&self, command: TreeCommand) {
        self.handle_tree_command(command);
    }

    /// Toggles the embedded directory-tree sidebar (Ctrl+T / status-bar button /
    /// close button) and persists `Settings::show_directory_tree_nav`.
    pub fn toggle_tree(&self) {
        let next = !self.tree_open.get_untracked();
        self.tree_open.set(next);
        if !next && self.tree_focused.get_untracked() {
            self.tree_focused.set(false);
            self.image_list_focused.set(false);
            self.root_ref.focus();
        }
        self.update_settings(|settings| settings.show_directory_tree_nav = next);
        self.note(if next {
            "Directory tree shown (Ctrl+T)"
        } else {
            "Directory tree hidden (Ctrl+T)"
        });
    }

    /// Persists the current sidebar width (`directory_tree_embedded_panel_width`).
    pub fn persist_tree_width(&self) {
        let width = self.tree_width.get_untracked();
        self.update_settings(|settings| settings.directory_tree_embedded_panel_width = Some(width));
    }

    /// Takes keyboard focus for the folder tree (click on a row / the tree list).
    pub fn focus_tree(&self) {
        if !self.tree_focused.get_untracked() {
            self.tree_focused.set(true);
        }
        if self.image_list_focused.get_untracked() {
            self.image_list_focused.set(false);
        }
        if self.tree_open.get_untracked() {
            self.tree_list_ref.focus();
        }
    }

    /// Leaves the tree panel's keyboard focus (folder tree and image list) back to the
    /// image canvas root.
    pub fn leave_tree_focus(&self) {
        if self.image_list_focused.get_untracked() {
            self.image_list_focused.set(false);
        }
        if self.tree_focused.get_untracked() {
            self.tree_focused.set(false);
            self.root_ref.focus();
        }
    }

    /// Key handling while the tree panel has focus: when the image list has focus its own
    /// keys run first (↑/↓/Home/End/Enter/F5, see `tree_list.rs`); otherwise arrows / F5 →
    /// `TreeCommand::Key`, Esc → leave the tree. Returns true when the key was consumed.
    pub fn on_tree_key_event(&self, event: &KeyEvent) -> bool {
        let name = event.key.as_str();
        // Navigation bar shortcuts (VeloFiles actionsHistory / ExplorerKeymaps): Alt+Left /
        // Alt+Right = back / forward, Alt+Up = up; they work in the tree and in the list.
        if event.modifiers.alt && !event.modifiers.ctrl && !event.modifiers.cmd && !event.modifiers.shift {
            match name {
                "ArrowLeft" => {
                    self.nav_back();
                    return true;
                }
                "ArrowRight" => {
                    self.nav_forward();
                    return true;
                }
                "ArrowUp" => {
                    self.nav_up();
                    return true;
                }
                _ => {}
            }
        }
        // Ctrl+C copies the focused browser path (list image / selected tree folder);
        // Ctrl+L / Alt+D focus the editable address bar (VeloFiles "edit path" shortcut).
        if event.modifiers.ctrl && !event.modifiers.alt && !event.modifiers.cmd {
            if name.eq_ignore_ascii_case("c") {
                self.copy_browser_path_to_clipboard();
                return true;
            }
            if name.eq_ignore_ascii_case("l") {
                self.begin_nav_edit();
                return true;
            }
            return false;
        }
        if event.modifiers.alt
            && !event.modifiers.ctrl
            && !event.modifiers.cmd
            && !event.modifiers.shift
            && name.eq_ignore_ascii_case("d")
        {
            self.begin_nav_edit();
            return true;
        }
        if event.modifiers.alt || event.modifiers.cmd {
            return false;
        }
        if name == "Escape" {
            self.leave_tree_focus();
            return true;
        }
        if self.image_list_focused.get_untracked() {
            // Unhandled keys (e.g. Left/Right) fall through to the root hotkeys instead of
            // moving the folder tree selection while the image list owns the keyboard.
            return self.on_image_list_key_event(event);
        }
        // Backspace = Up (VeloFiles goUp shortcut) in the folder tree.
        if name == "Backspace" {
            self.nav_up();
            return true;
        }
        if let Some(key) = tree_key_for(name) {
            self.handle_tree_command(TreeCommand::Key(key));
            return true;
        }
        if name == "Enter" {
            if let Some(selected) = self
                .tree_snapshot
                .with_untracked(|snap| snap.as_ref().and_then(|s| s.selected.clone()))
            {
                self.handle_tree_command(TreeCommand::Activate(selected));
                return true;
            }
        }
        false
    }

    /// Ctrl+C in the browser panel: copies the focused path as text — the list row of the
    /// viewer's current image while the list has focus, else the tree's selected folder.
    pub fn copy_browser_path_to_clipboard(&self) {
        let list_path = if self.image_list_focused.get_untracked() {
            self.current_image_list_row().and_then(|index| {
                self.image_list
                    .with_untracked(|list| list.entries.get(index).map(|entry| entry.path.clone()))
            })
        } else {
            None
        };
        let path = list_path.or_else(|| {
            self.tree_snapshot
                .with_untracked(|snap| snap.as_ref().and_then(|s| s.selected_fs.clone()))
        });
        match path {
            Some(path) => {
                let text = path.to_string_lossy().into_owned();
                let _ = nsh_core::element::set_clipboard_text(&text);
                self.note("Path copied to clipboard");
            }
            None => self.note("No path to copy"),
        }
    }

    /// Sort-header click: applies `TreeCommand::SetSort` with the next sort state.
    pub fn click_tree_sort_column(&self, clicked: TreeSortColumn) {
        let (column, ascending) = self
            .tree_snapshot
            .with_untracked(|snap| {
                snap.as_ref()
                    .map(|s| (s.sort.column, s.sort.ascending))
                    .unwrap_or((TreeSortColumn::Name, true))
            });
        let (column, ascending) = next_sort(column, ascending, clicked);
        self.handle_tree_command(TreeCommand::SetSort { column, ascending });
    }

    /// Opens the directory tree in its own desktop window (NSH `open_window`),
    /// bound to the same snapshot signals and the same engine-thread `TreeModel`;
    /// one window per id ("directory-tree"), reopening focuses the existing one.
    pub fn open_tree_window(&self) {
        let _ = self.locale.get();
        let state = self.clone();
        let title = tr(&self.locale, "tree.window_title");
        let opened = open_window(
            window()
                .id("directory-tree")
                .kind(nsh_core::desktop::WindowKind::Normal)
                .title(title)
                .default_size(size(px(720.0), px(500.0)))
                .restore_bounds(true)
                .content(move || detached_tree_window(state.clone())),
        );
        match opened {
            Some(win) => {
                win.focus();
                self.note("Directory tree opened in its own window");
            }
            None => self.note("Could not open the directory tree window (desktop only)"),
        }
    }
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// The embedded sidebar plus its resize divider (left of the canvas). The parent
/// row gives it `h_full`; the canvas beside it takes the remaining width.
pub fn embedded_sidebar(state: AppState) -> impl IntoElement + 'static {
    let width_state = state.clone();
    let tree_state = state.clone();
    let list_state = state.clone();
    let s_aux = state.clone();
    let tree_ref = state.tree_list_ref;
    let list_ref = state.image_list_ref;
    view()
        .flex_row()
        .h_full()
        .flex_shrink_0()
        .on_aux_click(move |event: &AuxClickEvent| s_aux.on_browser_aux_click(event.button))
        .child(
            view()
                .flex_col()
                .h_full()
                .w(move || px(width_state.tree_width.get().clamp(TREE_WIDTH_MIN, TREE_WIDTH_MAX)))
                .flex_shrink_0()
                .bg(move || tokens().card)
                .border_r_1()
                .border_color(move || tokens().border)
                .overflow_hidden()
                // Folder tree on top; the selected folder's image list with thumbnails
                // below (its own header + sort row, compact rows for the narrow sidebar).
                .child(
                    view()
                        .flex_col()
                        .w_full()
                        .flex_1()
                        .min_h(px(0.0))
                        .child(tree_panel(tree_state, true, tree_ref)),
                )
                .child(
                    view()
                        .flex_col()
                        .w_full()
                        .flex_1()
                        .min_h(px(0.0))
                        .border_t_1()
                        .border_color(move || tokens().border)
                        .child(crate::tree_list::image_list_panel(
                            list_state,
                            crate::tree_list::ImageListMode::Compact,
                            list_ref,
                        )),
                ),
        )
        .child(resize_divider(state))
}

/// The sidebar's drag-to-resize divider. NSH has no splitter dependency in the
/// app; the divider tracks the press x in its own `on_mouse_move` while the left
/// button is held (mirrors the canvas pan drag) and clamps to 180–520 pt.
fn resize_divider(state: AppState) -> impl IntoElement + 'static {
    let s_down = state.clone();
    let s_move = state.clone();
    let s_up = state.clone();
    view()
        .w(px(DIVIDER_WIDTH))
        .h_full()
        .flex_shrink_0()
        .cursor(Cursor::ColResize)
        .hover(|style| style.bg(move || tokens().accent))
        .on_press_down(move |event: &PressEvent| {
            s_down
                .tree_drag
                .set(Some((s_down.tree_width.get_untracked(), event.position.x.0)));
        })
        .on_mouse_move(move |event: &MouseEvent| {
            let Some((start_width, start_x)) = s_move.tree_drag.get() else {
                return;
            };
            if event.pressed_button != Some(MouseButton::Left) {
                s_move.tree_drag.set(None);
                s_move.persist_tree_width();
                return;
            }
            let width = (start_width + (event.position.x.0 - start_x))
                .clamp(TREE_WIDTH_MIN, TREE_WIDTH_MAX);
            if (width - s_move.tree_width.get_untracked()).abs() > 0.01 {
                s_move.tree_width.set(width);
            }
        })
        .on_press_up(move |_: &PressEvent| {
            if s_up.tree_drag.replace(None).is_some() {
                s_up.persist_tree_width();
            }
        })
}

/// The directory tree panel body: title bar (detach / close), sort header (Name /
/// Size / Modified + asc/desc toggle), loading / error line and the virtualized
/// row list. Used by the embedded sidebar and the detached window.
pub fn tree_panel(state: AppState, embedded: bool, list_ref: ElementRef) -> impl IntoElement + 'static {
    let s_focus = state.clone();
    let s_empty = state.clone();
    let s_count = state.clone();
    let s_keys = state.clone();
    let s_row = state.clone();
    let s_error = state.clone();

    let rows_list = list(
        move || {
            s_count
                .tree_snapshot
                .with(|snapshot| snapshot.as_ref().map(|s| s.rows.len()).unwrap_or(0))
        },
        move |at| {
            let s = s_row.clone();
            dynamic(move || -> AnyElement {
                let index = at.index();
                let snapshot = s.tree_snapshot.get();
                let Some(row) = snapshot.as_ref().and_then(|snap| snap.rows.get(index)).cloned() else {
                    return view().into_element();
                };
                tree_row_view(s.clone(), row).into_element()
            })
        },
    )
    .key_at(move |index| {
        s_keys.tree_snapshot.with(|snapshot| {
            snapshot
                .as_ref()
                .and_then(|s| s.rows.get(index))
                .map(row_identity)
                .unwrap_or(index as u64)
        })
    })
    .estimated_item_size(px(ROW_HEIGHT + 2.0))
    .content_padding(px(4.0))
    .empty(
        view()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .child(label(move || tr(&s_empty.locale, "tree.empty")).text_color(move || tokens().muted_foreground))
            .child(caption(move || tr(&s_empty.locale, "tree.empty_hint"))),
    )
    .flex_grow(1.0)
    .flex_shrink(1.0)
    .min_h(px(0.0));

    view()
        .flex_col()
        .w_full()
        .h_full()
        .min_h(px(0.0))
        .child(tree_title_bar(state.clone(), embedded))
        .child(tree_sort_header(state.clone()))
        .child(when(
            move || s_error.tree_error.get().is_some(),
            move || {
                let s = s_error.clone();
                view().px_3().pb_1().child(error_text(move || {
                    s.tree_error.get().unwrap_or_default()
                }))
            },
        ))
        .child(
            view()
                .flex_col()
                .w_full()
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_h(px(0.0))
                .element_ref(&list_ref)
                .focusable(true)
                .on_focus(move || {
                    if !s_focus.tree_focused.get_untracked() {
                        s_focus.tree_focused.set(true);
                    }
                })
                .child(rows_list),
        )
}

/// Title strip: "Directories" + busy indicator; embedded mode adds "open in
/// window" and "hide" icon buttons.
fn tree_title_bar(state: AppState, embedded: bool) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_busy = state.clone();
    let s_detach = state.clone();
    let s_close = state.clone();
    let s_refresh = state.clone();
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .w_full()
        .h(px(32.0))
        .px_3()
        .flex_shrink_0()
        .border_b_1()
        .border_color(move || tokens().border)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(strong(move || tr(&s_title.locale, "tree.title")))
                .child(when(
                    move || s_busy.tree_busy.get(),
                    move || {
                        let s = s_busy.clone();
                        caption(move || tr(&s.locale, "tree.loading"))
                    },
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child({
                    let s_btn = s_refresh.clone();
                    icon_button("⟳", move || tr(&s_btn.locale, "browser.refresh_tree"), ButtonVariant::Ghost, ControlSize::Small, move || {
                        s_btn.handle_tree_command(TreeCommand::Refresh(None));
                    })
                })
                .child(when(move || embedded, move || {
                    let s_btn = s_detach.clone();
                    icon_button("⧉", "Open in new window", ButtonVariant::Ghost, ControlSize::Small, move || {
                        s_btn.open_tree_window();
                    })
                }))
                .child(when(move || embedded, move || {
                    let s_btn = s_close.clone();
                    icon_button("✕", "Hide directory tree", ButtonVariant::Ghost, ControlSize::Small, move || {
                        s_btn.toggle_tree();
                    })
                })),
        )
}

/// Sort header: Name / Size / Modified buttons (the active column is selected)
/// and an ascending/descending toggle. Rebuilds through `dynamic` when the sort
/// changes.
fn tree_sort_header(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    view()
        .w_full()
        .px_2()
        .py_1()
        .flex_shrink_0()
        .border_b_1()
        .border_color(move || tokens().border)
        .child(dynamic(move || {
            let s_inner = s.clone();
            let (column, ascending) = s_inner
                .tree_snapshot
                .get()
                .map(|snap| (snap.sort.column, snap.sort.ascending))
                .unwrap_or((TreeSortColumn::Name, true));
            let _ = s_inner.locale.get();
            let column_button = |label_key: &'static str, target: TreeSortColumn, s_btn: AppState| {
                button(
                    move || crate::context_menu::plain_label(&tr(&s_btn.locale, label_key)),
                    ButtonVariant::Ghost,
                    ControlSize::Small,
                    move || s_btn.click_tree_sort_column(target),
                )
                .selected(column == target)
            };
            let s_dir = s_inner.clone();
            let (asc_glyph, asc_label) = if ascending {
                ("▴", "Sort ascending (click for descending)")
            } else {
                ("▾", "Sort descending (click for ascending)")
            };
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .w_full()
                .child(column_button("tree.sort_name", TreeSortColumn::Name, s_inner.clone()).flex_1())
                .child(column_button("tree.sort_size", TreeSortColumn::Size, s_inner.clone()).flex_1())
                .child(column_button("tree.sort_modified", TreeSortColumn::Modified, s_inner.clone()).flex_1())
                .child(icon_button(asc_glyph, asc_label, ButtonVariant::Ghost, ControlSize::Small, move || {
                    s_dir.click_tree_sort_column(column);
                }))
        }))
}

/// One row: indented twisty (chevron / loading / spacer), kind glyph, label
/// button (`list_row` selected fill + hover), optional second line for loading or
/// scan errors. Built inside a `dynamic` so cell recycling and snapshot changes
/// rebuild it from the row data (no per-row signals).
///
/// Composition note: `siv_ui::tree_row` has no leading kind-icon lane, so the row
/// is composed from its primitives (`icon_button` twisty + `list_row` label with
/// the selected fill) and `siv_ui::list::{TREE_INDENT, ROW_HEIGHT}`; colours come
/// from `tokens()` only.
fn tree_row_view(state: AppState, row: TreeRow) -> impl IntoElement + 'static {
    let depth = row.depth;
    let selected = row.selected;
    let kind_glyph = node_kind_glyph(row.kind);
    let label_text = row.name.clone();
    let second = row_second_line(&row);
    let path_select = row.path.clone();
    let path_toggle = row.path.clone();
    let path_icon = row.path.clone();

    let twisty: AnyElement = if row.has_children {
        let glyph = chevron_glyph(&row);
        let accessible = if row.expanded { "Collapse" } else { "Expand" };
        let s_press = state.clone();
        icon_button(glyph, accessible, ButtonVariant::Ghost, ControlSize::Small, move || {
            s_press.focus_tree();
            s_press.handle_tree_command(TreeCommand::Toggle(path_toggle.clone()));
        })
        .into_element()
    } else {
        view()
            .w(px(TREE_GLYPH_LANE))
            .h(px(ROW_HEIGHT))
            .flex_shrink_0()
            .into_element()
    };

    let s_focus_icon = state.clone();
    let s_press = state.clone();
    let row_line = view()
        .flex_row()
        .items_center()
        .gap_1()
        .w_full()
        .pl(px(4.0 + depth as f32 * TREE_INDENT))
        .child(twisty)
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_center()
                .w(px(20.0))
                .flex_shrink_0()
                .child(
                    text(kind_glyph)
                        .text_base()
                        .text_color(move || tokens().icon_muted)
                        .select_none(),
                ),
        )
        .child(
            list_row(
                label_text,
                None,
                selected,
                move || {
                    s_press.focus_tree();
                    // Selecting a folder loads it in the viewer and expands/reveals it
                    // (upstream SelectDirectory); Places sentinels only toggle.
                    s_press.handle_tree_command(TreeCommand::Select(path_select.clone()));
                },
            )
            .flex_1()
            .min_w(px(0.0)),
        );

    let mut column = view().flex_col().w_full().child(row_line);
    if let Some(second) = second {
        let indent = 4.0 + depth as f32 * TREE_INDENT + TREE_GLYPH_LANE + 20.0 + 8.0;
        let line: AnyElement = match second {
            RowSecondLine::Loading => {
                let s_loading = state.clone();
                view()
                    .child(caption(move || tr(&s_loading.locale, "tree.loading")))
                    .into_element()
            }
            RowSecondLine::Error(message) => error_text(move || message.clone()).into_element(),
        };
        column = column.child(
            view()
                .flex_row()
                .items_center()
                .w_full()
                .pl(px(indent))
                .pb(px(2.0))
                .child(line)
                .on_press(move |_: &PressEvent| {
                    s_focus_icon.handle_tree_command(TreeCommand::Toggle(path_icon.clone()));
                }),
        );
    }
    // Right-click on a folder opens the native Explorer context menu for that folder
    // (with "Set as gallery folder" / "Open in Explorer" / "Copy path" appended). Places
    // sentinels (This PC / Network) have no filesystem path and show the viewer menu instead.
    let menuable = row.kind != TreeNodeKind::ThisPc && row.path != row.fs_path;
    let menu_path = row.fs_path;
    let s_menu = state.clone();
    column.on_context_menu(move |event: &ContextMenuEvent| {
        if !menuable {
            return;
        }
        let extended = event.modifiers.shift;
        s_menu.open_path_context_menu(menu_path.clone(), false, extended, event.page_position);
    })
}

/// Detached directory-tree window content: its own focusable root capturing keys
/// for tree navigation (arrows / F5) and F1 for settings.
pub fn detached_tree_window(state: AppState) -> impl IntoElement + 'static {
    let root_ref = element_ref();
    let tree_ref = element_ref();
    let list_ref = element_ref();
    let s_focus = state.clone();
    let s_key = state.clone();
    let s_f1 = state.clone();
    let focus_state = state.clone();
    // Folder-tree column width of the detached split (points, drag-resizable, local to this
    // window like upstream's splitter; the embedded sidebar width stays persisted separately).
    let split_width: Signal<f32> = signal(crate::tree_list::DETACHED_TREE_WIDTH_DEFAULT);
    let split_drag: Rc<Cell<Option<(f32, f32)>>> = Rc::new(Cell::new(None));
    let tree_state = state.clone();
    let list_state = state.clone();
    let s_aux = state.clone();
    spawn(async move {
        nsh_core::element::next_frame().await;
        root_ref.focus();
        focus_state.tree_focused.set(true);
    });
    view()
        .size_full()
        .flex_col()
        .bg(move || tokens().background)
        .text_color(move || tokens().foreground)
        .element_ref(&root_ref)
        .focusable(true)
        .capture_keys(KeyCapture::All)
        .on_aux_click(move |event: &AuxClickEvent| s_aux.on_browser_aux_click(event.button))
        .on_press(move |_: &PressEvent| {
            s_focus.tree_focused.set(true);
        })
        .on_key_down(move |event: &KeyEvent| {
            if event.key.as_str() == "Escape" {
                s_key.tree_focused.set(false);
                s_key.image_list_focused.set(false);
                return;
            }
            if s_key.on_tree_key_event(event) {
                return;
            }
            if let Some(chord) = KeyChord::from_key_event(event)
                && chord == KeyChord::key(MOD_NONE, Key::F(1))
            {
                s_f1.dispatch(AppAction::ToggleSettings);
            }
        })
        // Tree column on the left, image list (columns layout) on the right, drag divider
        // between them (upstream detached window: folder tree + image file list side by side).
        .child(
            view()
                .flex_row()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .child(
                    view()
                        .flex_col()
                        .h_full()
                        .flex_shrink_0()
                        .w(move || px(split_width.get()))
                        .border_r_1()
                        .border_color(move || tokens().border)
                        .overflow_hidden()
                        .child(tree_panel(tree_state, false, tree_ref)),
                )
                .child(detached_split_divider(split_width, split_drag))
                .child(
                    view()
                        .flex_col()
                        .h_full()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(crate::tree_list::image_list_panel(
                            list_state,
                            crate::tree_list::ImageListMode::Columns,
                            list_ref,
                        )),
                ),
        )
}

/// Drag-to-resize divider of the detached window's tree / list split (local width signal; not
/// persisted, mirroring the embedded sidebar's `resize_divider` interaction).
fn detached_split_divider(
    width: Signal<f32>,
    drag: Rc<Cell<Option<(f32, f32)>>>,
) -> impl IntoElement + 'static {
    let d_down = drag.clone();
    let d_move = drag.clone();
    let d_up = drag;
    view()
        .w(px(DIVIDER_WIDTH))
        .h_full()
        .flex_shrink_0()
        .cursor(Cursor::ColResize)
        .hover(|style| style.bg(move || tokens().accent))
        .on_press_down(move |event: &PressEvent| {
            d_down.set(Some((width.get_untracked(), event.position.x.0)));
        })
        .on_mouse_move(move |event: &MouseEvent| {
            let Some((start_width, start_x)) = d_move.get() else {
                return;
            };
            if event.pressed_button != Some(MouseButton::Left) {
                d_move.set(None);
                return;
            }
            let next = (start_width + (event.position.x.0 - start_x)).clamp(
                crate::tree_list::DETACHED_TREE_WIDTH_MIN,
                crate::tree_list::DETACHED_TREE_WIDTH_MAX,
            );
            if (next - width.get_untracked()).abs() > 0.01 {
                width.set(next);
            }
        })
        .on_press_up(move |_: &PressEvent| {
            d_up.set(None);
        })
}

/// The status-bar button that toggles the embedded directory tree (same action
/// as Ctrl+T; the label follows the open state).
pub fn tree_toggle_button(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let s_press = state.clone();
    icon_button(
        "▤",
        "Toggle directory tree (Ctrl+T)",
        ButtonVariant::Ghost,
        ControlSize::Small,
        move || s_press.toggle_tree(),
    )
    .selected(move || s.tree_open.get())
}

#[cfg(test)]
mod tests {
    use super::*;
    use siv_core::directory_tree_places::types::KnownFolderKind;
    use siv_tree::{TreeFilter, TreeSort};

    fn row(kind: TreeNodeKind, depth: usize) -> TreeRow {
        TreeRow {
            index: 0,
            path: PathBuf::from("\\\\?\\siv-tree/Test/row"),
            fs_path: PathBuf::from("C:/Test/row"),
            name: "row".into(),
            depth,
            kind,
            expanded: false,
            has_children: false,
            selected: false,
            loading: false,
            error: None,
        }
    }

    #[test]
    fn kind_glyphs_are_distinct_plain_symbols() {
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
        let glyphs: Vec<&str> = kinds.iter().map(|k| node_kind_glyph(*k)).collect();
        // Every place / root kind has its own glyph (VeloFiles sidebar icon set).
        let unique: std::collections::HashSet<&str> = glyphs.iter().copied().collect();
        assert_eq!(unique.len(), kinds.len(), "{glyphs:?}");
        assert!(glyphs.iter().all(|g| !g.is_empty() && g.chars().count() <= 2));
    }

    #[test]
    fn row_label_depth_chevron_and_second_line() {
        let mut r = row(TreeNodeKind::Folder, 2);
        r.name = "Photos".into();
        assert_eq!(row_display_label(&r), format!("{}  Photos", node_kind_glyph(TreeNodeKind::Folder)));
        assert_eq!(chevron_glyph(&r), "▸");
        assert_eq!(row_second_line(&r), None);
        r.has_children = true;
        r.expanded = true;
        assert_eq!(chevron_glyph(&r), "▾");
        r.loading = true;
        assert_eq!(chevron_glyph(&r), "…");
        assert_eq!(row_second_line(&r), Some(RowSecondLine::Loading));
        r.loading = false;
        r.error = Some("Access denied".into());
        assert_eq!(row_second_line(&r), Some(RowSecondLine::Error("Access denied".into())));
        r.error = Some(String::new());
        assert_eq!(row_second_line(&r), None);
    }

    #[test]
    fn sort_click_toggles_active_column_and_resets_new_column_ascending() {
        assert_eq!(next_sort(TreeSortColumn::Name, true, TreeSortColumn::Name), (TreeSortColumn::Name, false));
        assert_eq!(next_sort(TreeSortColumn::Name, false, TreeSortColumn::Name), (TreeSortColumn::Name, true));
        assert_eq!(next_sort(TreeSortColumn::Name, false, TreeSortColumn::Size), (TreeSortColumn::Size, true));
        assert_eq!(next_sort(TreeSortColumn::Modified, false, TreeSortColumn::Name), (TreeSortColumn::Name, true));
    }

    #[test]
    fn key_names_map_to_tree_keys() {
        assert_eq!(tree_key_for("ArrowLeft"), Some(TreeKey::Left));
        assert_eq!(tree_key_for("ArrowRight"), Some(TreeKey::Right));
        assert_eq!(tree_key_for("ArrowUp"), Some(TreeKey::Up));
        assert_eq!(tree_key_for("ArrowDown"), Some(TreeKey::Down));
        assert_eq!(tree_key_for("F5"), Some(TreeKey::Refresh));
        assert_eq!(tree_key_for("Enter"), None);
        assert_eq!(tree_key_for("a"), None);
    }

    #[test]
    fn project_rows_flattens_snapshot_rows_in_order() {
        let mut a = row(TreeNodeKind::ThisPc, 0);
        a.index = 0;
        a.name = "This PC".into();
        a.has_children = true;
        a.expanded = true;
        let mut b = row(TreeNodeKind::Drive, 1);
        b.index = 1;
        b.path = PathBuf::from("\\\\?\\siv-tree/Mount/C%3A%5C");
        b.name = "Local Disk (C:)".into();
        b.has_children = true;
        b.expanded = true;
        b.selected = true;
        let mut c = row(TreeNodeKind::Folder, 2);
        c.index = 2;
        c.path = PathBuf::from("\\\\?\\siv-tree/Mount/C%3A%5C/Photos");
        c.name = "Photos".into();
        c.has_children = true;
        c.loading = true;
        let snapshot = TreeSnapshot {
            revision: 3,
            rows: vec![a, b, c],
            selected: Some(PathBuf::from("\\\\?\\siv-tree/Mount/C%3A%5C")),
            selected_fs: Some(PathBuf::from("C:/")),
            roots: vec![],
            sort: TreeSort { column: TreeSortColumn::Name, ascending: true },
            filter: TreeFilter::show_all(),
            places_loaded: true,
            places_loading: false,
            places_error: None,
            network_visible: true,
            workers_available: true,
            any_loading: true,
        };
        let display = project_rows(&snapshot);
        assert_eq!(display.len(), 3);
        assert_eq!(display[0].indent, 0);
        assert_eq!(display[0].chevron, Some("▾"));
        assert_eq!(display[1].indent, 1);
        assert!(display[1].selected);
        assert_eq!(display[1].chevron, Some("▾"));
        assert_eq!(display[2].indent, 2);
        assert_eq!(display[2].chevron, Some("…"));
        assert_eq!(display[2].second_line, Some(RowSecondLine::Loading));
        // Distinct identities per row path.
        assert_ne!(display[0].identity, display[1].identity);
        assert_ne!(display[1].identity, display[2].identity);
        // Identity is stable for the same path.
        assert_eq!(display[2].identity, row_identity(&snapshot.rows[2]));
    }
}