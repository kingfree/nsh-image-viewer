// SPDX-License-Identifier: GPL-3.0-only
//! Browser navigation bar (top of the image-list / browser column in the embedded sidebar
//! and the detached "Directories" window): Back / Forward / Up / Refresh toolbar,
//! Explorer-style breadcrumb of the viewer's current folder, editable path input with
//! folder autocomplete (worker scan + Tab completion) and suggestion list.
//!
//! Ported/adapted from VeloFiles (https://github.com/shixiaozhong/VeloFiles, MIT):
//! `src/components/AddressBar.tsx` (breadcrumb + inline path editing), `src/pathAutocomplete.ts`
//! (draft parsing, ranking, Tab completion — pure logic lives in `siv-browser::path`) and
//! `goBack`/`goForward`/`goUp`/`refresh` in `src/store/actionsHistory.ts` / `actionsCore.ts`
//! (history stack in `siv-browser::history`).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use nsh_core::element::desktop::popup_menu_at;
use nsh_core::element::{KeyEvent, PressEvent, blocking};
use nsh_core::prelude::*;
use siv_browser::path::{
    PathSuggestion, ParsedPathDraft, SuggestionKind, compute_breadcrumb_layout,
    compute_tab_completion, filter_drive_and_recent_suggestions, friendly_path, parse_path_draft,
    path_segments, rank_folder_names, resolve_path_draft,
};
use siv_browser::NavHistory;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::i18n::tr;
use crate::state::AppState;
use siv_tree::{TreeNodeKind, TreeSnapshot};

/// Maximum number of autocomplete suggestions shown under the path input.
const MAX_SUGGESTIONS: usize = 10;

/// Creates the navigation history for `AppState::new`.
pub fn new_nav_history() -> Rc<std::cell::RefCell<NavHistory>> {
    Rc::new(std::cell::RefCell::new(NavHistory::new()))
}

impl AppState {
    /// The folder the viewer currently shows (the source of truth for the breadcrumb).
    pub fn browser_current_dir(&self) -> Option<PathBuf> {
        self.folder.get_untracked().map(PathBuf::from)
    }

    pub fn nav_can_back(&self) -> bool {
        self.nav_history.borrow().can_back()
    }

    pub fn nav_can_forward(&self) -> bool {
        self.nav_history.borrow().can_forward()
    }

    fn bump_nav_rev(&self) {
        self.nav_rev.update(|rev| *rev = rev.wrapping_add(1));
    }

    /// Navigates the viewer to an existing folder (breadcrumb click, Up, suggestion pick).
    /// History is updated by `pump_browser` when the viewer's folder changes. Returns
    /// whether the folder was opened; a path to an image file opens that image instead.
    pub fn nav_open_path(&self, path: PathBuf, source: &str) -> bool {
        if path.is_dir() {
            self.cancel_nav_edit();
            self.open_folder(path, source);
            true
        } else if path.is_file() && siv_browser::entries::is_image_name(&path.to_string_lossy()) {
            self.cancel_nav_edit();
            self.open_file(path, source);
            true
        } else {
            false
        }
    }

    /// Toolbar Back (also Alt+Left / mouse Back): opens the previous history entry. Missing
    /// folders are dropped from the history and skipped.
    pub fn nav_back(&self) {
        let mut target: Option<PathBuf> = None;
        {
            let mut history = self.nav_history.borrow_mut();
            while let Some(previous) = history.back() {
                let path = PathBuf::from(&previous);
                if path.is_dir() {
                    target = Some(path);
                    break;
                }
                // Drop the dead entry and restore the cursor to where it was.
                let dead = history.index();
                history.remove_at(dead);
                // remove_at keeps the cursor on the entry that was after it; step back again.
            }
        }
        self.bump_nav_rev();
        match target {
            Some(path) => self.open_folder(path, "history back"),
            None => self.note("No earlier folder in history"),
        }
    }

    /// Toolbar Forward (also Alt+Right / mouse Forward).
    pub fn nav_forward(&self) {
        let mut target: Option<PathBuf> = None;
        {
            let mut history = self.nav_history.borrow_mut();
            while let Some(next) = history.forward() {
                let path = PathBuf::from(&next);
                if path.is_dir() {
                    target = Some(path);
                    break;
                }
                let dead = history.index();
                history.remove_at(dead);
            }
        }
        self.bump_nav_rev();
        match target {
            Some(path) => self.open_folder(path, "history forward"),
            None => self.note("No later folder in history"),
        }
    }

    /// Toolbar Up / Backspace: opens the parent folder (no-op at a drive / share root).
    pub fn nav_up(&self) {
        let Some(current) = self.browser_current_dir() else {
            return;
        };
        let Some(parent) = current.parent() else {
            return;
        };
        // `C:\`.parent() is None; `\\server\share`.parent() is None. Guard equal paths.
        if parent.as_os_str().is_empty() || siv_browser::same_path_key(parent) == siv_browser::same_path_key(&current) {
            return;
        }
        self.open_folder(parent.to_path_buf(), "address bar up");
    }

    /// Toolbar Refresh: refreshes the viewer gallery, the image list and the selected tree
    /// node (F5 semantics).
    pub fn nav_refresh(&self) {
        self.dispatch(crate::actions::AppAction::RefreshFileList);
        self.handle_tree_command(siv_tree::TreeCommand::Refresh(None));
    }

    /// Starts inline path editing: the draft is the current folder path with all text
    /// selected (NSH input's select-on-focus), suggestions cleared.
    pub fn begin_nav_edit(&self) {
        let draft = self
            .browser_current_dir()
            .map(|dir| friendly_path(&dir))
            .unwrap_or_default();
        let len = draft.chars().count() as u32;
        self.nav_select.set((0, len));
        self.nav_error.set(None);
        self.nav_suggestions.set(Rc::from(Vec::new()));
        self.nav_suggest_index.set(-1);
        if !self.nav_editing.get_untracked() {
            self.nav_editing.set(true);
        }
        // Prime the suggestion scan with the current folder path so the dropdown shows
        // matching sibling folders immediately (the typed folder name is the prefix).
        if !draft.is_empty() {
            self.on_nav_draft_change(&draft);
        } else {
            self.nav_draft.set(draft);
        }
    }

    /// Leaves inline path editing without navigating (Escape, outside navigation).
    pub fn cancel_nav_edit(&self) {
        if self.nav_editing.get_untracked() {
            self.nav_editing.set(false);
        }
        if self.nav_error.get_untracked().is_some() {
            self.nav_error.set(None);
        }
        self.nav_suggestions.set(Rc::from(Vec::new()));
        self.nav_suggest_index.set(-1);
        self.nav_draft_gen.set(self.nav_draft_gen.get().wrapping_add(1));
    }

    /// Commits the path input: resolves the draft (selected suggestion first, then the
    /// typed text) and navigates; an unknown path keeps the input open with an error line.
    pub fn commit_nav_edit(&self, raw: &str) {
        if !self.nav_editing.get_untracked() {
            return;
        }
        let suggestions = self.nav_suggestions.get_untracked();
        let selected = self.nav_suggest_index.get_untracked();
        let picked = if selected >= 0 {
            suggestions.get(selected as usize).map(|s| s.path.clone())
        } else {
            None
        };
        let current = self.browser_current_dir().unwrap_or_else(|| PathBuf::from("."));
        let target = match picked {
            Some(path) => Some(path),
            None => resolve_path_draft(raw, &current),
        };
        let Some(target) = target else {
            self.cancel_nav_edit();
            return;
        };
        if target.is_dir() {
            self.nav_editing.set(false);
            self.nav_error.set(None);
            self.nav_suggestions.set(Rc::from(Vec::new()));
            self.nav_suggest_index.set(-1);
            self.nav_draft_gen.set(self.nav_draft_gen.get().wrapping_add(1));
            self.open_folder(target, "address bar");
        } else if target.is_file() {
            self.nav_editing.set(false);
            self.nav_error.set(None);
            self.nav_suggestions.set(Rc::from(Vec::new()));
            self.nav_suggest_index.set(-1);
            self.nav_draft_gen.set(self.nav_draft_gen.get().wrapping_add(1));
            self.open_file(target, "address bar");
        } else {
            self.nav_error.set(Some(
                rust_i18n::t!("browser.path_not_found", path = target.display().to_string()).into_owned(),
            ));
        }
    }

    /// Path input text changed: stores the draft and scans suggestions on a blocking worker
    /// (parent folder listing or drives + recent folders). Stale scans are dropped by the
    /// generation counter.
    pub fn on_nav_draft_change(&self, text: &str) {
        if self.nav_draft.get_untracked() != text {
            self.nav_draft.set(text.to_string());
        }
        if self.nav_error.get_untracked().is_some() {
            self.nav_error.set(None);
        }
        self.nav_suggest_index.set(-1);
        let generation = self.nav_draft_gen.get().wrapping_add(1);
        self.nav_draft_gen.set(generation);
        let parsed = parse_path_draft(text);
        if text.trim().is_empty() {
            self.nav_suggestions.set(Rc::from(Vec::new()));
            return;
        }
        let drives_and_recents: Vec<PathSuggestion> = match &parsed {
            ParsedPathDraft::Drives { prefix } => {
                let snapshot = self.tree_snapshot.get_untracked();
                let drives = drives_from_snapshot(snapshot.as_ref());
                let recents: Vec<String> = {
                    let history = self.nav_history.borrow();
                    history
                        .entries()
                        .iter()
                        .rev()
                        .filter(|entry| !siv_browser::same_path_key(Path::new(entry)).is_empty())
                        .cloned()
                        .collect()
                };
                filter_drive_and_recent_suggestions(&drives, &recents, prefix, MAX_SUGGESTIONS)
            }
            ParsedPathDraft::Dir { .. } => Vec::new(),
        };
        if matches!(parsed, ParsedPathDraft::Drives { .. }) {
            self.nav_suggestions.set(Rc::from(drives_and_recents));
            return;
        }
        let state = self.clone();
        let draft_for_worker = text.to_string();
        self.spawn_task(async move {
            let suggestions = blocking(move || scan_suggestions(&draft_for_worker)).await.unwrap_or_default();
            if state.nav_draft_gen.get() != generation || !state.nav_editing.get_untracked() {
                return;
            }
            state.nav_suggestions.set(Rc::from(suggestions));
        });
    }

    /// Moves the suggestion highlight (`ArrowDown` = +1, `ArrowUp` = -1), wrapping through
    /// "no selection" (-1) .. last suggestion.
    pub fn step_nav_suggestion(&self, delta: i32) {
        let len = self.nav_suggestions.get_untracked().len() as i32;
        if len == 0 {
            self.nav_suggest_index.set(-1);
            return;
        }
        let current = self.nav_suggest_index.get_untracked();
        let next = (current + delta).rem_euclid(len + 1);
        // rem_euclid maps the "no selection" slot to `len`; normalise it to -1.
        let next = if next >= len { -1 } else { next };
        self.nav_suggest_index.set(next);
    }

    /// Tab: completes the draft from the suggestions (highlighted pick, shared prefix or
    /// first suggestion), ready to continue typing into the matched folder.
    pub fn apply_nav_tab_completion(&self) {
        let draft = self.nav_draft.get_untracked();
        let suggestions = self.nav_suggestions.get_untracked();
        let selected = self.nav_suggest_index.get_untracked();
        let selected = (selected >= 0).then_some(selected as usize);
        if let Some(next) = compute_tab_completion(&draft, &suggestions, selected) {
            self.on_nav_draft_change(&next);
            // Continue typing at the end of the completed folder.
            let end = next.chars().count() as u32;
            self.nav_select.set((end, end));
        }
    }

    /// Picks a suggestion row from the dropdown (click or Enter on the highlighted one).
    pub fn accept_nav_suggestion(&self, index: usize) {
        let Some(suggestion) = self.nav_suggestions.get_untracked().get(index).cloned() else {
            return;
        };
        self.nav_editing.set(false);
        self.nav_error.set(None);
        self.nav_suggestions.set(Rc::from(Vec::new()));
        self.nav_suggest_index.set(-1);
        self.nav_draft_gen.set(self.nav_draft_gen.get().wrapping_add(1));
        if suggestion.kind == SuggestionKind::Folder && !suggestion.path.is_dir() {
            self.note(format!("Folder no longer exists: {}", suggestion.path.display()));
            return;
        }
        if suggestion.path.is_dir() {
            self.open_folder(suggestion.path, "address bar suggestion");
        }
    }

    /// Key handling while the path input is being edited (called from `on_key_event` before
    /// hotkeys so typing never triggers viewer shortcuts). Returns true when consumed
    /// (always true while editing: characters belong to the input).
    pub fn on_nav_edit_key_event(&self, event: &KeyEvent) -> bool {
        if !self.nav_editing.get_untracked() {
            return false;
        }
        let name = event.key.as_str();
        match name {
            "Escape" => self.cancel_nav_edit(),
            "Enter" => {
                let draft = self.nav_draft.get_untracked();
                self.commit_nav_edit(&draft);
            }
            "Tab" => self.apply_nav_tab_completion(),
            "ArrowDown" => self.step_nav_suggestion(1),
            "ArrowUp" => self.step_nav_suggestion(-1),
            _ => {}
        }
        true
    }
}

/// Drives exposed by the Places tree snapshot: `(label, mount path)`.
fn drives_from_snapshot(snapshot: Option<&TreeSnapshot>) -> Vec<(String, String)> {
    snapshot
        .map(|snap| {
            snap.rows
                .iter()
                .filter(|row| row.kind == TreeNodeKind::Drive)
                .map(|row| (row.name.clone(), friendly_path(&row.fs_path)))
                .collect()
        })
        .unwrap_or_default()
}

/// Blocking worker part of autocomplete: lists the draft's parent folder and ranks its
/// sub-folders against the typed prefix; a path that is itself a folder offers that folder.
pub fn scan_suggestions(draft: &str) -> Vec<PathSuggestion> {
    let parsed = parse_path_draft(draft);
    let ParsedPathDraft::Dir { dir, prefix } = parsed else {
        return Vec::new();
    };
    let dir_path = PathBuf::from(&dir);
    let Ok(read) = std::fs::read_dir(&dir_path) else {
        return Vec::new();
    };
    let folders: Vec<(String, PathBuf)> = read
        .flatten()
        .filter(|entry| entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false))
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path()))
        .collect();
    rank_folder_names(&folders, &prefix, MAX_SUGGESTIONS)
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// The navigation bar: toolbar row (Back / Forward / Up / Refresh + breadcrumb or path
/// input), optional suggestion dropdown while editing and an error line for unknown paths.
/// Sits at the top of the image-list / browser column in the embedded sidebar and the
/// detached window.
pub fn navigation_bar(state: AppState) -> impl IntoElement + 'static {
    let width: Signal<f32> = signal(0.0);
    let s_back = state.clone();
    let s_fwd = state.clone();
    let s_up = state.clone();
    let s_refresh = state.clone();
    let s_bc_hide = state.clone();
    let s_breadcrumb = state.clone();
    let s_input_hide = state.clone();
    let s_auto_focus = state.clone();
    let s_draft = state.clone();
    let s_select = state.clone();
    let s_placeholder = state.clone();
    let s_change = state.clone();
    let s_submit = state.clone();
    let s_keypress = state.clone();
    let s_sugg_cond = state.clone();
    // Element ref of the path input: the edit button focuses it after the input is shown
    // (auto_focus follows the edit state, but a mouse press on the button would otherwise
    // keep the button focused).
    let input_ref = element_ref();
    let s_sugg_list = state.clone();
    let s_sugg_keys = state.clone();
    let s_err_cond = state.clone();
    let s_err_text = state.clone();

    let toolbar = view()
        .flex_row()
        .items_center()
        .gap_1()
        .w_full()
        .px_2()
        .py_1()
        .flex_shrink_0()
        .child(dynamic(move || {
            let _ = s_back.nav_rev.get();
            let can_back = s_back.nav_can_back();
            let s_click = s_back.clone();
            icon_button("‹", tr(&s_back.locale, "browser.back"), ButtonVariant::Ghost, ControlSize::Small, move || {
                s_click.nav_back()
            })
            .disabled(!can_back)
        }))
        .child(dynamic(move || {
            let _ = s_fwd.nav_rev.get();
            let can_forward = s_fwd.nav_can_forward();
            let s_click = s_fwd.clone();
            icon_button("›", tr(&s_fwd.locale, "browser.forward"), ButtonVariant::Ghost, ControlSize::Small, move || {
                s_click.nav_forward()
            })
            .disabled(!can_forward)
        }))
        .child({
            let s_click = s_up.clone();
            icon_button("↑", tr(&s_up.locale, "browser.up"), ButtonVariant::Ghost, ControlSize::Small, move || {
                s_click.nav_up()
            })
        })
        .child({
            let s_click = s_refresh.clone();
            icon_button("⟳", tr(&s_refresh.locale, "browser.refresh"), ButtonVariant::Ghost, ControlSize::Small, move || {
                s_click.nav_refresh()
            })
        })
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(0.0))
                .h(px(26.0))
                .px(px(4.0))
                .rounded(px(tokens().radius_sm))
                .border_1()
                .border_color(move || tokens().input)
                .bg(move || tokens().card)
                .overflow_hidden()
                // The breadcrumb and the path input are both kept mounted (only one is
                // visible) so the controlled input always shows the fresh draft text when
                // inline editing starts again and auto-focus follows the edit state.
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .style_when(move || s_bc_hide.nav_editing.get(), |style| style.hidden())
                        .child(breadcrumb_trail(s_breadcrumb.clone(), width)),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .style_when(move || !s_input_hide.nav_editing.get(), |style| style.hidden())
                        .child(
                            text_input(
                                move || s_draft.nav_draft.get(),
                                move || tr(&s_placeholder.locale, "browser.path_placeholder"),
                                ControlSize::Small,
                                move |value| s_change.on_nav_draft_change(value),
                            )
                            .element_ref(&input_ref)
                            .auto_focus(move || s_auto_focus.nav_editing.get())
                            .select_text_on_focus(true)
                            .selected_range(move || s_select.nav_select.get())
                            .on_submit(move |text: &str| s_submit.commit_nav_edit(text))
                            .on_key_press(move |key: &str| {
                                if key == "Escape" {
                                    s_keypress.cancel_nav_edit();
                                }
                            }),
                        ),
                ),
        )
        // Inline path editing trigger (Ctrl+L / Alt+D in the browser panel do the same).
        .child({
            let s_edit = state.clone();
            let focus_ref = input_ref;
            icon_button(
                "✎",
                move || tr(&s_edit.locale, "browser.edit_path"),
                ButtonVariant::Ghost,
                ControlSize::Small,
                move || {
                    s_edit.begin_nav_edit();
                    let r = focus_ref.clone();
                    s_edit.spawn_task(async move {
                        nsh_core::element::next_frame().await;
                        r.focus();
                    });
                },
            )
        });

    view()
        .flex_col()
        .w_full()
        .flex_shrink_0()
        .bg(move || tokens().card)
        .border_b_1()
        .border_color(move || tokens().border)
        .child(toolbar)
        .child(when(
            move || {
                s_sugg_cond.nav_editing.get() && !s_sugg_cond.nav_suggestions.get().is_empty()
            },
            move || {
                let s = s_sugg_list.clone();
                let s_click = s_sugg_keys.clone();
                dynamic(move || -> AnyElement {
                    let suggestions = s.nav_suggestions.get();
                    let selected = s.nav_suggest_index.get();
                    let mut col = view()
                        .flex_col()
                        .w_full()
                        .flex_shrink_0()
                        .max_h(px(220.0))
                        .overflow_hidden()
                        .px_1()
                        .py_1()
                        .gap(px(1.0))
                        .border_b_1()
                        .border_color(move || tokens().border)
                        .bg(move || tokens().popover);
                    for (index, suggestion) in suggestions.iter().enumerate() {
                        let glyph = match suggestion.kind {
                            SuggestionKind::Folder => "▣",
                            SuggestionKind::Drive => "▭",
                            SuggestionKind::Recent => "◷",
                        };
                        let label_text = suggestion.label.clone();
                        // Drives and recent folders carry a detail line (mount / full path);
                        // folder suggestions show just their name to stay readable in the
                        // narrow sidebar.
                        let detail_text = if suggestion.kind == SuggestionKind::Folder {
                            None
                        } else {
                            Some(
                                suggestion
                                    .detail
                                    .clone()
                                    .unwrap_or_else(|| friendly_path(&suggestion.path)),
                            )
                        };
                        let is_selected = selected == index as i32;
                        let s_press = s_click.clone();
                        let mut row = view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .w_full()
                            .h(px(26.0))
                            .px_2()
                            .flex_shrink_0()
                            .rounded(px(tokens().radius_sm))
                            .cursor(Cursor::Pointer)
                            .bg(move || {
                                if is_selected { tokens().accent } else { AdaptiveColor::TRANSPARENT }
                            })
                            .hover(|style| style.bg(move || tokens().accent))
                            .on_press(move |_: &PressEvent| s_press.accept_nav_suggestion(index))
                            .child(
                                text(glyph)
                                    .text_xs()
                                    .text_color(move || tokens().muted_foreground)
                                    .select_none(),
                            )
                            .child(
                                text(label_text)
                                    .text_xs()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .min_w(px(0.0))
                                    .text_color(move || tokens().foreground),
                            );
                        if let Some(detail_text) = detail_text {
                            row = row.child(
                                view().flex_1().min_w(px(0.0)).overflow_hidden().flex_row().justify_end().child(
                                    caption(move || detail_text.clone())
                                        .whitespace_nowrap()
                                        .truncate(),
                                ),
                            );
                        }
                        col = col.child(row);
                    }
                    col.into_element()
                })
            },
        ))
        .child(when(
            move || s_err_cond.nav_error.get().is_some(),
            move || {
                let s = s_err_text.clone();
                view().px_3().py_1().child(error_text(move || s.nav_error.get().unwrap_or_default()))
            },
        ))
}

/// The Explorer-style breadcrumb of the viewer's current folder. Long paths collapse their
/// leading ancestors behind an overflow button ("…") that lists them in a popup menu.
fn breadcrumb_trail(state: AppState, width: Signal<f32>) -> impl IntoElement + 'static {
    let s_content = state.clone();
    let s_render = state.clone();
    view()
        .flex_row()
        .items_center()
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .overflow_hidden()
        .on_layout(move |bounds: &Bounds<Points>| {
            let w = bounds.size.width.0;
            if w.is_finite() && (w - width.get_untracked()).abs() >= 1.0 {
                width.set(w);
            }
        })
        .child(dynamic(move || -> AnyElement {
            let _ = s_render.locale.get();
            let w = width.get();
            let folder = s_content.folder.get();
            let Some(folder) = folder.filter(|f| !f.is_empty()) else {
                let s = s_content.clone();
                return view()
                    .flex_row()
                    .items_center()
                    .px_1()
                    .child(caption(move || tr(&s.locale, "browser.no_folder")))
                    .into_element();
            };
            let segments = path_segments(Path::new(&folder));
            let layout = compute_breadcrumb_layout(&segments, w);
            let mut row = view().flex_row().items_center().min_w(px(0.0)).overflow_hidden();

            if !layout.hidden.is_empty() {
                let hidden = layout.hidden.clone();
                let s_overflow = s_content.clone();
                row = row.child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_shrink_0()
                        .child(
                            caption(move || "›".to_string())
                                .text_color(move || tokens().muted_foreground)
                                .select_none(),
                        )
                        .child({
                            icon_button("…", tr(&s_content.locale, "browser.hidden_folders"), ButtonVariant::Ghost, ControlSize::Small, move || {
                                let s_pick = s_overflow.clone();
                                let items: Vec<nsh_core::element::desktop::MenuItem> = hidden
                                    .iter()
                                    .map(|segment| {
                                        let s_item = s_pick.clone();
                                        let path = segment.path.clone();
                                        nsh_core::element::desktop::MenuItem::new(segment.label.clone()).on_select(move || {
                                            s_item.nav_open_path(path.clone(), "address bar overflow");
                                        })
                                    })
                                    .collect();
                                drop(popup_menu_at(items, popup_anchor()));
                            })
                        }),
                );
            }

            for item in &layout.visible {
                let segment = &segments[item.index];
                let label = segment.label.clone();
                let path = segment.path.clone();
                let is_current = item.is_current;
                let text_width = item.max_text_width;
                let s_click = s_content.clone();
                row = row.child(
                    view()
                        .flex_row()
                        .items_center()
                        .min_w(px(0.0))
                        .flex_shrink(1.0)
                        .child(
                            caption(move || "›".to_string())
                                .text_color(move || tokens().muted_foreground)
                                .select_none(),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .h(px(24.0))
                                .min_w(px(0.0))
                                .max_w(px(text_width + 16.0))
                                .px_2()
                                .rounded(px(tokens().radius_sm))
                                .cursor(Cursor::Pointer)
                                .overflow_hidden()
                                .hover(|style| style.bg(move || tokens().accent))
                                .on_press(move |_: &PressEvent| {
                                    s_click.nav_open_path(path.clone(), "breadcrumb");
                                })
                                .child(
                                    text(label)
                                        .text_xs()
                                        .font_weight(if is_current { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                        .whitespace_nowrap()
                                        .truncate()
                                        .text_color(move || {
                                            if is_current { tokens().foreground } else { tokens().muted_foreground }
                                        }),
                                ),
                        ),
                );
            }
            row.into_element()
        }))
}

/// Anchor used for the breadcrumb overflow popup (the pointer is not available in a
/// keyboard/button activation, so the menu opens at a fixed offset from the top-left of
/// the window when no pointer position is recorded).
fn popup_anchor() -> nsh_core::geometry::Point<nsh_core::geometry::Points> {
    nsh_core::geometry::Point {
        x: nsh_core::geometry::Points(140.0),
        y: nsh_core::geometry::Points(90.0),
    }
}

/// One-line summary of the navigation state for the detached window title / tests.
pub fn history_summary(state: &AppState) -> String {
    let history = state.nav_history.borrow();
    format!("{}/{}", history.index() + 1, history.entries().len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use siv_tree::{TreeFilter, TreeRow, TreeSnapshot, TreeSort, TreeSortColumn};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "siv-browser-nav-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scan_suggestions_ranks_subfolders_of_the_typed_parent() {
        let dir = temp_dir("scan");
        for name in ["Alpha", "alphabet", "Beta", "Gamma", "Delta"] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
        }
        std::fs::write(dir.join("file-al.txt"), b"x").unwrap();
        let base = dir.to_string_lossy().to_string();

        // Prefix match first, then substring matches, natural order.
        let found = scan_suggestions(&format!("{base}\\al"));
        let labels: Vec<&str> = found.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, vec!["Alpha", "alphabet"]);
        assert!(found.iter().all(|s| s.kind == SuggestionKind::Folder));

        let substring = scan_suggestions(&format!("{base}\\a"));
        let labels: Vec<&str> = substring.iter().map(|s| s.label.as_str()).collect();
        // Prefix matches (Alpha, alphabet) before contains matches (Beta, Delta, Gamma).
        assert_eq!(labels, vec!["Alpha", "alphabet", "Beta", "Delta", "Gamma"]);

        // Empty prefix lists every folder, files are never suggested.
        let all = scan_suggestions(&format!("{base}\\"));
        assert_eq!(all.len(), 5);
        assert!(all.iter().all(|s| s.label != "file-al.txt"));

        // No separator yet: drive mode has no folder suggestions from the filesystem.
        assert!(scan_suggestions("C").is_empty());
        // Missing parent folder: no suggestions, no panic.
        assert!(scan_suggestions(&format!("{base}\\does-not-exist\\x")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn drives_from_snapshot_reads_only_drive_rows() {
        let row = |kind: TreeNodeKind, name: &str, fs: &str| TreeRow {
            index: 0,
            path: PathBuf::from(r"\\?\siv-tree\row"),
            fs_path: PathBuf::from(fs),
            name: name.to_string(),
            depth: 1,
            kind,
            expanded: false,
            has_children: false,
            selected: false,
            loading: false,
            error: None,
        };
        let snapshot = TreeSnapshot {
            revision: 1,
            rows: vec![
                row(TreeNodeKind::ThisPc, "This PC", r"\\?\siv-tree\ThisPc"),
                row(TreeNodeKind::Drive, "Local Disk (C:)", r"C:\"),
                row(TreeNodeKind::Drive, "Data (D:)", r"D:\"),
                row(TreeNodeKind::Folder, "Pictures", r"C:\Users\mei\Pictures"),
            ],
            selected: None,
            selected_fs: None,
            roots: vec![],
            sort: TreeSort { column: TreeSortColumn::Name, ascending: true },
            filter: TreeFilter::show_all(),
            places_loaded: true,
            places_loading: false,
            places_error: None,
            network_visible: true,
            workers_available: true,
            any_loading: false,
        };
        let drives = drives_from_snapshot(Some(&snapshot));
        assert_eq!(
            drives,
            vec![
                ("Local Disk (C:)".to_string(), r"C:\".to_string()),
                ("Data (D:)".to_string(), r"D:\".to_string()),
            ]
        );
        assert!(drives_from_snapshot(None).is_empty());
    }
}
