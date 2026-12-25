// SPDX-License-Identifier: GPL-3.0-only
//! Canvas context menu driven by `siv_core::context_menu::ContextMenuConfigFile`.
//!
//! The menu opens at the pointer through NSH's native `popup_menu_at` (the
//! GPU canvas reports right clicks with a page position, which a
//! trigger-based `siv_ui::context_menu` cannot express). Entry order,
//! visibility, separators and custom `%1` commands come from the validated
//! config; built-in actions call the same handlers as the hotkeys, and
//! custom commands run on a worker thread through
//! `siv_core::context_menu::ContextMenuCommand::spawn_for_image`.
//!
//! The pure editing helpers (`move_entry`, `remove_entry`, `CtxEditor`, ...)
//! are shared with the Context Menu settings tab.

use std::path::PathBuf;

use nsh_core::element::desktop::MenuItem;
use nsh_core::element::{blocking, set_clipboard_text, spawn};
use siv_core::context_menu::model::{
    CommandTemplate, ContextMenuCommand, ContextMenuConfigFile, ContextMenuEntry,
    ContextMenuItemKind, builtin_descriptor,
};
use siv_core::context_menu::validate::validate_context_menu_config;
use siv_core::hotkeys::model::action_id_to_str;

use crate::actions::AppAction;
use crate::dialogs::{AlertAction, AlertState};
use crate::i18n::tr;
use crate::keys::app_action_for_hotkey;
use crate::state::AppState;

/// Strips the leading emoji / symbol glyph and surrounding spaces from an
/// upstream menu label ("📋 Copy Full Path" -> "Copy Full Path"). The native
/// menu draws plain text; the design system avoids emoji-presentation glyphs.
pub fn plain_label(label: &str) -> String {
    // Only ASCII letters/digits and CJK/kana/hangul count as word characters:
    // Unicode symbol letters such as U+2139 (ℹ INFORMATION SOURCE, which
    // Rust classifies as alphabetic) must still be stripped as icon glyphs.
    let is_word = |c: char| {
        c.is_ascii_alphanumeric()
            || matches!(
                c as u32,
                0x3040..=0x30FF | 0x3400..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF
            )
    };
    let start = label
        .char_indices()
        .find(|(_, c)| is_word(*c))
        .map(|(index, _)| index)
        .unwrap_or(0);
    label[start..].trim().to_string()
}

// ---------------------------------------------------------------------------
// Context-menu config editing (pure helpers + unit tests)
// ---------------------------------------------------------------------------

/// Which kind of editable (non-builtin) entry the editor is creating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtxEditorKind {
    Custom,
    Separator,
}

/// How a custom command is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtxCommandKind {
    Executable,
    CommandLine,
}

/// Inline add/edit form for a custom or separator entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CtxEditor {
    /// `Some(index)` when editing an existing draft entry, `None` when adding.
    pub index: Option<usize>,
    pub kind: CtxEditorKind,
    pub label: String,
    pub command_kind: CtxCommandKind,
    pub executable: String,
    pub template: String,
}

impl CtxEditor {
    pub fn new_custom() -> Self {
        Self {
            index: None,
            kind: CtxEditorKind::Custom,
            label: String::new(),
            command_kind: CtxCommandKind::Executable,
            executable: String::new(),
            template: String::new(),
        }
    }

    pub fn new_separator() -> Self {
        Self {
            index: None,
            kind: CtxEditorKind::Separator,
            label: String::new(),
            command_kind: CtxCommandKind::Executable,
            executable: String::new(),
            template: String::new(),
        }
    }

    /// Editor prefilled from an existing custom / separator entry.
    pub fn from_entry(index: usize, entry: &ContextMenuEntry) -> Option<Self> {
        match entry.kind {
            ContextMenuItemKind::Separator => Some(Self {
                index: Some(index),
                ..Self::new_separator()
            }),
            ContextMenuItemKind::Custom => {
                let (command_kind, executable, template) = match entry.command.as_ref()? {
                    ContextMenuCommand::Executable { path } => {
                        (CtxCommandKind::Executable, path.clone(), String::new())
                    }
                    ContextMenuCommand::CommandLine { template } => {
                        (CtxCommandKind::CommandLine, String::new(), template.template.clone())
                    }
                };
                Some(Self {
                    index: Some(index),
                    kind: CtxEditorKind::Custom,
                    label: entry.label.clone(),
                    command_kind,
                    executable,
                    template,
                })
            }
            ContextMenuItemKind::Builtin => None,
        }
    }

    /// Builds the config entry; `None` when the form is incomplete (empty
    /// custom label or invalid / empty command).
    pub fn to_entry(&self) -> Option<ContextMenuEntry> {
        match self.kind {
            CtxEditorKind::Separator => Some(ContextMenuEntry::separator()),
            CtxEditorKind::Custom => {
                let label = self.label.trim();
                if label.is_empty() {
                    return None;
                }
                let command = match self.command_kind {
                    CtxCommandKind::Executable => {
                        let path = self.executable.trim().to_string();
                        if path.is_empty() {
                            return None;
                        }
                        ContextMenuCommand::Executable { path }
                    }
                    CtxCommandKind::CommandLine => {
                        let template = self.template.trim().to_string();
                        if template.is_empty() {
                            return None;
                        }
                        let command = ContextMenuCommand::CommandLine {
                            template: CommandTemplate::new(template),
                        };
                        if !command.is_valid() {
                            return None;
                        }
                        command
                    }
                };
                if !command.is_valid() {
                    return None;
                }
                Some(ContextMenuEntry {
                    kind: ContextMenuItemKind::Custom,
                    enabled: true,
                    builtin_id: None,
                    label: label.to_string(),
                    command: Some(command),
                })
            }
        }
    }
}

/// Moves the entry at `index` by `delta` (-1 up, +1 down). Returns whether it
/// moved.
pub fn move_entry(config: &mut ContextMenuConfigFile, index: usize, delta: isize) -> bool {
    let len = config.items.len();
    if index >= len {
        return false;
    }
    let Some(target) = index.checked_add_signed(delta) else {
        return false;
    };
    if target >= len {
        return false;
    }
    config.items.swap(index, target);
    true
}

/// Removes the entry at `index`. Built-in entries cannot be removed (disable
/// them instead; validation would restore them anyway).
pub fn remove_entry(config: &mut ContextMenuConfigFile, index: usize) -> bool {
    let Some(entry) = config.items.get(index) else {
        return false;
    };
    if entry.kind == ContextMenuItemKind::Builtin {
        return false;
    }
    config.items.remove(index);
    true
}

/// Sets the enabled flag of a built-in entry.
pub fn set_entry_enabled(config: &mut ContextMenuConfigFile, index: usize, enabled: bool) -> bool {
    let Some(entry) = config.items.get_mut(index) else {
        return false;
    };
    if entry.kind == ContextMenuItemKind::Builtin && entry.enabled != enabled {
        entry.enabled = enabled;
        return true;
    }
    false
}

/// Applies an editor form: replaces the entry at `editor.index` when it points
/// at an editable entry, else appends.
pub fn apply_editor(config: &mut ContextMenuConfigFile, editor: &CtxEditor) -> bool {
    let Some(entry) = editor.to_entry() else {
        return false;
    };
    match editor.index {
        Some(index) if config.items.get(index).is_some_and(|e| e.kind != ContextMenuItemKind::Builtin) => {
            config.items[index] = entry;
            true
        }
        _ => {
            config.items.push(entry);
            true
        }
    }
}

/// The label a built-in entry shows (localized, emoji stripped).
pub fn builtin_label(locale: &nsh_core::element::Signal<&'static str>, id: &str) -> String {
    match builtin_descriptor(id) {
        Some(desc) => plain_label(&tr(locale, desc.label_key)),
        None => tr(locale, "context_menu.unknown_builtin"),
    }
}

/// The label of any config entry for the settings list / the menu.
pub fn entry_label(locale: &nsh_core::element::Signal<&'static str>, entry: &ContextMenuEntry) -> String {
    match entry.kind {
        ContextMenuItemKind::Builtin => builtin_label(locale, entry.builtin_id.as_deref().unwrap_or("")),
        ContextMenuItemKind::Separator => tr(locale, "context_menu.separator"),
        ContextMenuItemKind::Custom => {
            let label = entry.label.trim();
            if label.is_empty() {
                tr(locale, "context_menu.type_custom")
            } else {
                label.to_string()
            }
        }
    }
}

/// Current keyboard chord bound to a hotkey action, formatted for the menu's
/// shortcut column. Wheel/mouse chords and other chords NSH cannot render are
/// skipped (picking the next keyboard chord of the binding, if any).
impl AppState {
    pub fn hotkey_shortcut_for(&self, action_id: &str) -> Option<String> {
        let config = self.hotkey_config.get_untracked();
        config
            .bindings
            .iter()
            .find(|b| b.action_id == action_id && b.enabled)
            .and_then(|b| {
                b.keys
                    .iter()
                    .find_map(|k| crate::keys::menu_shortcut_text(k))
            })
    }

    /// Copies the current image file to the clipboard as CF_HDROP (Explorer paste /
    /// Ctrl+V) through `clipboard_files::copy_file_to_clipboard`.
    pub fn copy_current_file_to_clipboard(&self) {
        let Some(path) = self.file_path.get_untracked() else {
            self.note("No image selected");
            return;
        };
        match crate::clipboard_files::copy_file_to_clipboard(std::path::Path::new(&path)) {
            Ok(()) => self.note(format!("File copied to clipboard: {path}")),
            Err(message) => {
                log::warn!(target: "app.clipboard", "copy file failed: {message}");
                self.note(format!("Copy file failed: {message}"));
            }
        }
    }

    /// Copies the current image path to the clipboard.
    pub fn copy_current_path(&self) {
        match self.file_path.get_untracked() {
            Some(path) => {
                let _ = set_clipboard_text(path);
                self.note("Path copied to clipboard");
            }
            None => self.note("No image selected"),
        }
    }

    /// Replaces the live context-menu config with a validated copy and
    /// persists it on a worker thread.
    pub fn apply_ctx_config(&self, config: ContextMenuConfigFile) {
        let validated = validate_context_menu_config(&config).config;
        self.ctx_config.set(validated.clone());
        self.ctx_draft.set(validated.clone());
        self.ctx_editor.set(None);
        let state = self.clone();
        spawn(async move {
            let result = blocking(move || {
                siv_core::context_menu::io::save_context_menu_file(&validated)
            })
            .await;
            match result {
                Ok(Ok(())) => log::debug!(target: "app.ctxmenu", "context menu config saved"),
                Ok(Err(err)) => {
                    log::warn!(target: "app.ctxmenu", "saving context menu config failed: {err}");
                    state.note(format!("Saving context menu config failed: {err}"));
                }
                Err(err) => {
                    log::warn!(target: "app.ctxmenu", "context menu save task failed: {err}");
                }
            }
        });
    }
}

// ---------------------------------------------------------------------------
// The live popup menu
// ---------------------------------------------------------------------------

/// Builds the popup items from the live config, at the time the menu opens.
pub fn build_menu_items(state: &AppState) -> Vec<MenuItem> {
    let _ = state.locale.get();
    let config = state.ctx_config.get_untracked();
    let mut items: Vec<MenuItem> = Vec::new();
    let mut last_was_separator = true; // suppress leading separators

    for entry in &config.items {
        if !entry.enabled {
            continue;
        }
        match entry.kind {
            ContextMenuItemKind::Separator => {
                if !last_was_separator {
                    items.push(MenuItem::separator());
                    last_was_separator = true;
                }
            }
            ContextMenuItemKind::Builtin => {
                if let Some(id) = entry.builtin_id.as_deref()
                    && let Some(item) = builtin_menu_item(state, id)
                {
                    items.push(item);
                    last_was_separator = false;
                }
            }
            ContextMenuItemKind::Custom => {
                if let Some(item) = custom_menu_item(state, entry) {
                    items.push(item);
                    last_was_separator = false;
                }
            }
        }
    }

    // Quit is always reachable from the context menu, like the tray menu.
    if !last_was_separator {
        items.push(MenuItem::separator());
    }
    {
        let s = state.clone();
        let label = tr(&state.locale, "tray.quit");
        items.push(MenuItem::new(label).on_select(move || s.quit_app("Quit (context menu)")));
    }
    items
}

fn shortcut_builder(state: &AppState, item: MenuItem, action_id: &str) -> MenuItem {
    match state.hotkey_shortcut_for(action_id) {
        Some(keys) => item.shortcut(&keys),
        None => item,
    }
}

fn builtin_menu_item(state: &AppState, id: &str) -> Option<MenuItem> {
    let locale = state.locale;
    let label = entry_label(&locale, &ContextMenuEntry::builtin(id, true));
    let plain = MenuItem::new(label);
    let desc = builtin_descriptor(id);
    let action_id = desc
        .and_then(|d| d.hotkey_action)
        .map(action_id_to_str)
        .unwrap_or("");

    // Items that act on the current image: disabled while no image is loaded.
    let has_image = state.file_path.get_untracked().is_some();

    let item = match id {
        "copy_path" => {
            let s = state.clone();
            plain.on_select(move || s.copy_current_path())
        }
        "copy_file" => {
            let s = state.clone();
            plain.on_select(move || s.copy_current_file_to_clipboard())
        }
        "copy_to" => {
            let s = state.clone();
            plain.on_select(move || s.dispatch(AppAction::CopyTo))
        }
        "cut_to" => {
            let s = state.clone();
            plain.on_select(move || s.dispatch(AppAction::CutTo))
        }
        "view_exif" => {
            let s = state.clone();
            plain.on_select(move || s.open_exif_dialog())
        }
        "view_xmp" => {
            let s = state.clone();
            plain.on_select(move || s.open_xmp_dialog())
        }
        "set_wallpaper" => {
            let s = state.clone();
            plain.on_select(move || s.open_wallpaper_dialog())
        }
        "print_current" => {
            let s = state.clone();
            plain.on_select(move || s.dispatch(AppAction::Print))
        }
        "print_visible" => {
            let s = state.clone();
            plain.on_select(move || s.start_print(true))
        }
        "toggle_fullscreen" => {
            let s = state.clone();
            plain
                .checked(state.fullscreen.get_untracked())
                .on_select(move || s.dispatch(AppAction::ToggleFullscreen))
        }
        "toggle_osd" => {
            let s = state.clone();
            plain
                .checked(state.osd_visible.get_untracked())
                .on_select(move || s.dispatch(AppAction::ToggleOSD))
        }
        "toggle_directory_tree_nav" => {
            let s = state.clone();
            plain
                .checked(state.tree_open.get_untracked())
                .on_select(move || s.dispatch(AppAction::ToggleDirectoryTreeNav))
        }
        "toggle_slideshow" => {
            let s = state.clone();
            plain
                .checked(state.slideshow_running.get_untracked())
                .on_select(move || s.dispatch(AppAction::ToggleAutoSwitch))
        }
        "music_prev" => {
            let s = state.clone();
            plain.on_select(move || s.dispatch(AppAction::MusicPrev))
        }
        "music_play_pause" => {
            let s = state.clone();
            plain.on_select(move || s.dispatch(AppAction::MusicPlayPause))
        }
        "music_next" => {
            let s = state.clone();
            plain.on_select(move || s.dispatch(AppAction::MusicNext))
        }
        _ => {
            let app_action = desc
                .and_then(|d| d.hotkey_action)
                .and_then(app_action_for_hotkey)?;
            let s = state.clone();
            plain.on_select(move || s.dispatch(app_action))
        }
    };
    let no_fullscreen = id == "exit_fullscreen" && !state.fullscreen.get_untracked();
    let item = if (builtin_requires_image(id) && !has_image) || no_fullscreen {
        item.disabled(true)
    } else {
        item
    };
    // Hotkey-model actions show the user's current chord; shell shortcuts
    // outside the model (background music) show their fixed default chord.
    let shortcut = if action_id.is_empty() {
        match id {
            "music_prev" => crate::keys::default_menu_shortcut_for(AppAction::MusicPrev),
            "music_play_pause" => {
                crate::keys::default_menu_shortcut_for(AppAction::MusicPlayPause)
            }
            "music_next" => crate::keys::default_menu_shortcut_for(AppAction::MusicNext),
            _ => None,
        }
    } else {
        state.hotkey_shortcut_for(action_id)
    };
    Some(match shortcut {
        Some(keys) => item.shortcut(&keys),
        None => item,
    })
}

/// Built-in context-menu items that need a loaded image: they are shown disabled
/// when the viewer has no current image (empty folder, nothing opened yet, or
/// after the last image was removed). View/app items (fullscreen, settings, OSD,
/// quit) stay available without an image.
pub fn builtin_requires_image(id: &str) -> bool {
    matches!(
        id,
        "prev_image"
            | "next_image"
            | "first_image"
            | "last_image"
            | "copy_path"
            | "copy_file"
            | "copy_to"
            | "cut_to"
            | "view_exif"
            | "view_xmp"
            | "goto_image"
            | "zoom_in"
            | "zoom_out"
            | "zoom_reset"
            | "toggle_scale_mode"
            | "rotate_ccw"
            | "rotate_cw"
            | "hdr_exposure_up"
            | "hdr_exposure_down"
            | "delete_to_recycle_bin"
            | "permanent_delete"
            | "print_current"
            | "print_visible"
            | "set_wallpaper"
            | "toggle_slideshow"
            | "select_pixel_region"
    )
}

fn custom_menu_item(state: &AppState, entry: &ContextMenuEntry) -> Option<MenuItem> {
    let command = entry.command.clone()?;
    if !command.is_valid() {
        return None;
    }
    let label = entry_label(&state.locale, entry);
    let state = state.clone();
    let file_path = state.file_path.get_untracked().map(PathBuf::from);
    let no_image = file_path.is_none();
    Some(MenuItem::new(label).disabled(no_image).on_select(move || {
        let Some(path) = file_path.clone() else {
            state.note("No image selected");
            return;
        };
        let state_task = state.clone();
        let command = command.clone();
        spawn(async move {
            let result = blocking(move || command.spawn_for_image(&path)).await;
            if let Err(error) = result {
                let _ = state_task.locale.get();
                state_task.show_alert(AlertState {
                    title: rust_i18n::t!("context_menu.command_failed_title").into_owned(),
                    message: rust_i18n::t!("context_menu.command_failed_msg", error = error).into_owned(),
                    confirm_label: rust_i18n::t!("btn.ok").into_owned(),
                    cancel_label: None,
                    destructive: false,
                    action: AlertAction::None,
                });
            }
        });
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use siv_core::context_menu::model::default_context_menu_config_file;

    #[test]
    fn plain_label_strips_upstream_emoji_prefixes() {
        assert_eq!(plain_label("📋 Copy Full Path"), "Copy Full Path");
        assert_eq!(plain_label(" Set Wallpaper "), "Set Wallpaper");
        assert_eq!(plain_label("↺ Rotate 90° CCW"), "Rotate 90° CCW");
        assert_eq!(plain_label("⛶ Fullscreen"), "Fullscreen");
        assert_eq!(plain_label("ℹ 查看 EXIF 信息"), "查看 EXIF 信息");
        assert_eq!(plain_label("普通标签"), "普通标签");
    }

    #[test]
    fn move_entry_swaps_within_bounds() {
        let mut config = default_context_menu_config_file();
        let first = config.items[0].clone();
        let second = config.items[1].clone();
        assert!(move_entry(&mut config, 0, 1));
        assert_eq!(config.items[0], second);
        assert_eq!(config.items[1], first);
        assert!(!move_entry(&mut config, 0, -1));
        assert!(!move_entry(&mut config, 999, 1));
        let len = config.items.len();
        assert!(!move_entry(&mut config, len - 1, 1));
    }

    #[test]
    fn builtin_entries_cannot_be_removed_but_can_be_disabled() {
        let mut config = default_context_menu_config_file();
        let len = config.items.len();
        assert!(!remove_entry(&mut config, 0));
        assert_eq!(config.items.len(), len);
        assert!(set_entry_enabled(&mut config, 0, false));
        assert!(!config.items[0].enabled);
        assert!(!set_entry_enabled(&mut config, 0, false));
    }

    #[test]
    fn editor_adds_separator_and_custom_entries() {
        let mut config = default_context_menu_config_file();
        let len = config.items.len();
        let sep = CtxEditor::new_separator();
        assert!(apply_editor(&mut config, &sep));
        assert_eq!(config.items.len(), len + 1);
        assert_eq!(config.items[len].kind, ContextMenuItemKind::Separator);

        let mut custom = CtxEditor::new_custom();
        assert!(custom.to_entry().is_none(), "empty custom form is rejected");
        custom.label = "  Open with Tool  ".into();
        custom.executable = "C:/Tools/tool.exe".into();
        assert!(apply_editor(&mut config, &custom));
        assert_eq!(config.items.len(), len + 2);
        let entry = &config.items[len + 1];
        assert_eq!(entry.label, "Open with Tool");
        assert_eq!(
            entry.command,
            Some(ContextMenuCommand::Executable {
                path: "C:/Tools/tool.exe".into()
            })
        );
    }

    #[test]
    fn command_line_editor_applies_template_and_round_trips() {
        let mut custom = CtxEditor::new_custom();
        custom.label = "Run".into();
        custom.command_kind = CtxCommandKind::CommandLine;
        custom.template = "tool.exe %1".into();
        let entry = custom.to_entry().unwrap();
        assert_eq!(
            entry.command,
            Some(ContextMenuCommand::CommandLine {
                template: CommandTemplate::new("tool.exe %1".into())
            })
        );
        let mut config = default_context_menu_config_file();
        let len = config.items.len();
        assert!(apply_editor(&mut config, &custom));
        let round = CtxEditor::from_entry(len, &config.items[len]).unwrap();
        assert_eq!(round, CtxEditor { index: Some(len), ..custom });
    }

    #[test]
    fn editing_an_entry_replaces_it_in_place() {
        let mut config = default_context_menu_config_file();
        let mut custom = CtxEditor::new_custom();
        custom.label = "One".into();
        custom.executable = "a.exe".into();
        apply_editor(&mut config, &custom);
        let index = config.items.len() - 1;
        let mut edit = CtxEditor::from_entry(index, &config.items[index]).unwrap();
        edit.label = "Two".into();
        let old_len = config.items.len();
        assert!(apply_editor(&mut config, &edit));
        assert_eq!(config.items.len(), old_len);
        assert_eq!(config.items[index].label, "Two");
        assert!(remove_entry(&mut config, index));

        // Built-in indices are never overwritten by the editor.
        let top = config.items[0].clone();
        let mut editor = CtxEditor::new_separator();
        let before = config.items.len();
        editor.index = Some(0);
        assert!(apply_editor(&mut config, &editor));
        assert_eq!(config.items.len(), before + 1);
        assert_eq!(config.items[0], top);
    }
}