// Simple Image Viewer - A high-performance, cross-platform image viewer
// Copyright (C) 2024-2026 Simple Image Viewer Contributors
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.

use crate::hotkeys::model::HotkeyActionId;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const CONTEXT_MENU_FILE_NAME: &str = "siv_context_menu.yaml";
pub const CONTEXT_MENU_FILE_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinActionSource {
    ExistingContextMenuOnly,
    HotkeyAction(HotkeyActionId),
    /// Keyboard shortcut implemented by the app shell outside the persisted
    /// hotkey model (background music transport), named by its app action.
    ShellShortcut(&'static str),
}

#[derive(Debug, Clone, Copy)]
pub struct ContextMenuBuiltinDescriptor {
    pub id: &'static str,
    pub label_key: &'static str,
    #[allow(dead_code)]
    pub source: BuiltinActionSource,
    #[allow(dead_code)]
    pub hotkey_action: Option<HotkeyActionId>,
    pub default_enabled: bool,
}

const fn existing_builtin(
    id: &'static str,
    label_key: &'static str,
) -> ContextMenuBuiltinDescriptor {
    ContextMenuBuiltinDescriptor {
        id,
        label_key,
        source: BuiltinActionSource::ExistingContextMenuOnly,
        hotkey_action: None,
        default_enabled: true,
    }
}

const fn hotkey_builtin(
    id: &'static str,
    label_key: &'static str,
    action: HotkeyActionId,
) -> ContextMenuBuiltinDescriptor {
    ContextMenuBuiltinDescriptor {
        id,
        label_key,
        source: BuiltinActionSource::HotkeyAction(action),
        hotkey_action: Some(action),
        default_enabled: true,
    }
}

const fn shell_builtin(
    id: &'static str,
    label_key: &'static str,
    action: &'static str,
) -> ContextMenuBuiltinDescriptor {
    ContextMenuBuiltinDescriptor {
        id,
        label_key,
        source: BuiltinActionSource::ShellShortcut(action),
        hotkey_action: None,
        default_enabled: true,
    }
}

/// Default menu layout, in logical groups (browse -> view -> file -> tools ->
/// background music -> app). Every keyboard-launchable action is present and
/// enabled out of the box so the mouse can reach it; separators sit between
/// groups. The Context Menu settings tab can still hide or reorder entries.
pub const CONTEXT_MENU_DEFAULT_GROUPS: &[&[&str]] = &[
    // Browse / navigation.
    &[
        "prev_image",
        "next_image",
        "first_image",
        "last_image",
        "goto_image",
    ],
    // View / zoom / transform / display.
    &[
        "zoom_in",
        "zoom_out",
        "zoom_reset",
        "toggle_scale_mode",
        "rotate_ccw",
        "rotate_cw",
        "hdr_exposure_down",
        "hdr_exposure_up",
        "toggle_osd",
        "toggle_fullscreen",
        "exit_fullscreen",
    ],
    // File / clipboard / print / metadata.
    &[
        "copy_path",
        "copy_file",
        "copy_to",
        "cut_to",
        "delete_to_recycle_bin",
        "permanent_delete",
        "print_current",
        "print_visible",
        "set_wallpaper",
        "view_exif",
        "view_xmp",
    ],
    // Tools: folder, tree, refresh, slideshow, pixel region, tray.
    &[
        "pick_directory",
        "toggle_directory_tree_nav",
        "refresh_file_list",
        "toggle_slideshow",
        "select_pixel_region",
        "toggle_tray",
    ],
    // Background music transport (app-level shortcuts outside the hotkey model).
    &["music_prev", "music_play_pause", "music_next"],
    // App.
    &["open_settings"],
];

/// Every built-in entry, in the default logical order.
pub const CONTEXT_MENU_BUILTINS: &[ContextMenuBuiltinDescriptor] = &[
    // Browse / navigation.
    hotkey_builtin("prev_image", "hotkeys.action.prev_image", HotkeyActionId::PrevImage),
    hotkey_builtin("next_image", "hotkeys.action.next_image", HotkeyActionId::NextImage),
    hotkey_builtin("first_image", "hotkeys.action.first_image", HotkeyActionId::FirstImage),
    hotkey_builtin("last_image", "hotkeys.action.last_image", HotkeyActionId::LastImage),
    hotkey_builtin("goto_image", "ctx.goto_image", HotkeyActionId::ToggleGoto),
    // View / zoom / transform / display.
    hotkey_builtin("zoom_in", "hotkeys.action.zoom_in", HotkeyActionId::ZoomIn),
    hotkey_builtin("zoom_out", "hotkeys.action.zoom_out", HotkeyActionId::ZoomOut),
    hotkey_builtin("zoom_reset", "hotkeys.action.zoom_reset", HotkeyActionId::ZoomReset),
    hotkey_builtin("toggle_scale_mode", "hotkeys.action.toggle_scale_mode", HotkeyActionId::ToggleScaleMode),
    hotkey_builtin("rotate_ccw", "ctx.rotate_ccw", HotkeyActionId::RotateCcw),
    hotkey_builtin("rotate_cw", "ctx.rotate_cw", HotkeyActionId::RotateCw),
    hotkey_builtin("hdr_exposure_down", "hotkeys.action.hdr_exposure_down", HotkeyActionId::HdrExposureDown),
    hotkey_builtin("hdr_exposure_up", "hotkeys.action.hdr_exposure_up", HotkeyActionId::HdrExposureUp),
    hotkey_builtin("toggle_osd", "hotkeys.action.toggle_osd", HotkeyActionId::ToggleOsd),
    hotkey_builtin("toggle_fullscreen", "hotkeys.action.toggle_fullscreen", HotkeyActionId::ToggleFullscreen),
    hotkey_builtin("exit_fullscreen", "hotkeys.action.exit_fullscreen", HotkeyActionId::ExitFullscreen),
    // File / clipboard / print / metadata.
    existing_builtin("copy_path", "ctx.copy_path"),
    existing_builtin("copy_file", "ctx.copy_file"),
    hotkey_builtin("copy_to", "ctx.copy_to", HotkeyActionId::CopyTo),
    hotkey_builtin("cut_to", "ctx.cut_to", HotkeyActionId::CutTo),
    hotkey_builtin("delete_to_recycle_bin", "hotkeys.action.delete_to_recycle_bin", HotkeyActionId::DeleteToRecycleBin),
    hotkey_builtin("permanent_delete", "hotkeys.action.permanent_delete", HotkeyActionId::PermanentDelete),
    hotkey_builtin("print_current", "ctx.print_full", HotkeyActionId::PrintCurrent),
    existing_builtin("print_visible", "ctx.print_visible"),
    existing_builtin("set_wallpaper", "ctx.set_wallpaper"),
    existing_builtin("view_exif", "ctx.view_exif"),
    existing_builtin("view_xmp", "ctx.view_xmp"),
    // Tools: folder, tree, refresh, slideshow, pixel region, tray.
    hotkey_builtin("pick_directory", "hotkeys.action.pick_directory", HotkeyActionId::PickDirectory),
    hotkey_builtin("toggle_directory_tree_nav", "hotkeys.action.toggle_directory_tree_nav", HotkeyActionId::ToggleDirectoryTreeNav),
    hotkey_builtin("refresh_file_list", "hotkeys.action.refresh_file_list", HotkeyActionId::RefreshFileList),
    hotkey_builtin("toggle_slideshow", "hotkeys.action.toggle_slideshow", HotkeyActionId::ToggleSlideshow),
    hotkey_builtin("select_pixel_region", "hotkeys.action.select_pixel_region", HotkeyActionId::SelectPixelRegion),
    hotkey_builtin("toggle_tray", "hotkeys.action.toggle_tray", HotkeyActionId::ToggleTray),
    // Background music transport.
    shell_builtin("music_prev", "ctx.music_prev", "MusicPrev"),
    shell_builtin("music_play_pause", "ctx.music_play_pause", "MusicPlayPause"),
    shell_builtin("music_next", "ctx.music_next", "MusicNext"),
    // App.
    hotkey_builtin("open_settings", "hotkeys.action.toggle_settings", HotkeyActionId::ToggleSettings),
];

pub fn builtin_descriptors() -> &'static [ContextMenuBuiltinDescriptor] {
    CONTEXT_MENU_BUILTINS
}

pub fn builtin_descriptor(id: &str) -> Option<&'static ContextMenuBuiltinDescriptor> {
    CONTEXT_MENU_BUILTINS.iter().find(|desc| desc.id == id)
}

#[cfg(test)]
pub fn hotkey_actions_allowed_in_context_menu() -> Vec<HotkeyActionId> {
    // Every persisted hotkey action is reachable from the context menu; Quit
    // is handled separately (always appended at the bottom of the menu).
    let mut actions: Vec<HotkeyActionId> = crate::hotkeys::model::all_action_descriptors()
        .iter()
        .map(|d| d.id)
        .collect();
    #[cfg(not(target_os = "windows"))]
    actions.retain(|id| !matches!(id, HotkeyActionId::Quit));
    actions
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ContextMenuItemKind {
    Builtin,
    Separator,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextMenuConfigFile {
    #[serde(default = "default_context_menu_file_version")]
    pub version: u32,
    #[serde(default)]
    pub items: Vec<ContextMenuEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextMenuEntry {
    pub kind: ContextMenuItemKind,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub builtin_id: Option<String>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub command: Option<ContextMenuCommand>,
}

impl ContextMenuEntry {
    pub fn builtin(id: &str, enabled: bool) -> Self {
        Self {
            kind: ContextMenuItemKind::Builtin,
            enabled,
            builtin_id: Some(id.to_string()),
            label: String::new(),
            command: None,
        }
    }

    pub fn separator() -> Self {
        Self {
            kind: ContextMenuItemKind::Separator,
            enabled: true,
            builtin_id: None,
            label: String::new(),
            command: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditableContextMenuEntryKind {
    Separator,
    Custom,
}

#[derive(Debug, Clone)]
pub struct EditableContextMenuEntry {
    pub kind: EditableContextMenuEntryKind,
    pub label: String,
    pub command: ContextMenuCommand,
}

impl Default for EditableContextMenuEntry {
    fn default() -> Self {
        Self {
            kind: EditableContextMenuEntryKind::Custom,
            label: String::new(),
            command: ContextMenuCommand::Executable {
                path: String::new(),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ContextMenuCommand {
    Executable { path: String },
    CommandLine { template: CommandTemplate },
}

impl Default for ContextMenuCommand {
    fn default() -> Self {
        Self::Executable {
            path: String::new(),
        }
    }
}

impl ContextMenuCommand {
    pub fn command_line_for_image(&self, image_path: &Path) -> Option<String> {
        let image = quote_arg(&path_to_string(image_path));
        match self {
            Self::Executable { path } => {
                let exe = path.trim();
                (!exe.is_empty()).then(|| format!("{} {}", quote_arg(exe), image))
            }
            Self::CommandLine { template } => template.command_line_for_image(image_path),
        }
    }

    pub fn is_valid(&self) -> bool {
        match self {
            Self::Executable { path } => !path.trim().is_empty(),
            Self::CommandLine { template } => template.is_valid(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommandTemplate {
    pub template: String,
}

impl CommandTemplate {
    pub fn new(template: String) -> Self {
        Self { template }
    }

    pub fn command_line_for_image(&self, image_path: &Path) -> Option<String> {
        let template = self.template.trim();
        if !self.is_valid() {
            return None;
        }
        let quoted_image = quote_arg(&path_to_string(image_path));
        if template.contains("\"%1\"") {
            Some(template.replace("\"%1\"", &quoted_image))
        } else {
            Some(template.replace("%1", &quoted_image))
        }
    }

    pub fn is_valid(&self) -> bool {
        let template = self.template.trim();
        !template.is_empty() && template.contains("%1")
    }
}

pub fn default_context_menu_config_file() -> ContextMenuConfigFile {
    let mut items = Vec::new();
    for (group_index, group) in CONTEXT_MENU_DEFAULT_GROUPS.iter().enumerate() {
        if group_index > 0 {
            items.push(ContextMenuEntry::separator());
        }
        for id in *group {
            let enabled = builtin_descriptor(id).map(|d| d.default_enabled).unwrap_or(true);
            items.push(ContextMenuEntry::builtin(id, enabled));
        }
    }
    ContextMenuConfigFile {
        version: CONTEXT_MENU_FILE_VERSION,
        items,
    }
}

pub fn default_context_menu_file_version() -> u32 {
    CONTEXT_MENU_FILE_VERSION
}

fn default_true() -> bool {
    true
}

pub(crate) fn path_to_string(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

pub fn quote_arg(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        let inner = &trimmed[1..trimmed.len() - 1];
        format!("\"{}\"", inner.replace('"', "\\\""))
    } else {
        format!("\"{}\"", trimmed.replace('"', "\\\""))
    }
}
