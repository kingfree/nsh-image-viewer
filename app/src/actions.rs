// SPDX-License-Identifier: GPL-3.0-only
//! Application-level actions dispatched from input, menus and the tray.
//!
//! Ported from upstream `src/app/input/actions.rs` (`AppAction`) plus the
//! music transport actions the shell needs. `Quit` is unconditional here:
//! the root view captures all keys (`KeyCapture::All`), so the platform's
//! native Ctrl+Q quit no longer runs and the app maps it itself.

/// One user-level intent. Handlers never do I/O; they mutate state, push a
/// render command through the canvas seam, or start async work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppAction {
    Next,
    Prev,
    First,
    Last,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleSettings,
    ToggleFullscreen,
    ToggleScaleMode,
    ToggleOSD,
    RotateCW,
    RotateCCW,
    HdrExposureUp,
    HdrExposureDown,
    Delete,
    PermanentDelete,
    Print,
    ToggleGoto,
    ToggleAutoSwitch,
    RefreshFileList,
    Quit,
    SelectPixelRegion,
    ExitFullscreen,
    CopyTo,
    CutTo,
    ToggleTray,
    PickDirectory,
    ToggleDirectoryTreeNav,
    /// Toggle the embedded directory-tree sidebar (Ctrl+T; same as the legacy
    /// `ToggleDirectoryTreeNav` action id from the hotkey config).
    ToggleDirectoryTree,
    /// Background music: previous track / file.
    MusicPrev,
    /// Background music: play/pause.
    MusicPlayPause,
    /// Background music: next track / file.
    MusicNext,
}

impl AppAction {
    /// Stable name for logs, status messages and tests.
    pub const fn name(self) -> &'static str {
        match self {
            AppAction::Next => "Next",
            AppAction::Prev => "Prev",
            AppAction::First => "First",
            AppAction::Last => "Last",
            AppAction::ZoomIn => "ZoomIn",
            AppAction::ZoomOut => "ZoomOut",
            AppAction::ZoomReset => "ZoomReset",
            AppAction::ToggleSettings => "ToggleSettings",
            AppAction::ToggleFullscreen => "ToggleFullscreen",
            AppAction::ToggleScaleMode => "ToggleScaleMode",
            AppAction::ToggleOSD => "ToggleOSD",
            AppAction::RotateCW => "RotateCW",
            AppAction::RotateCCW => "RotateCCW",
            AppAction::HdrExposureUp => "HdrExposureUp",
            AppAction::HdrExposureDown => "HdrExposureDown",
            AppAction::Delete => "Delete",
            AppAction::PermanentDelete => "PermanentDelete",
            AppAction::Print => "Print",
            AppAction::ToggleGoto => "ToggleGoto",
            AppAction::ToggleAutoSwitch => "ToggleAutoSwitch",
            AppAction::RefreshFileList => "RefreshFileList",
            AppAction::Quit => "Quit",
            AppAction::SelectPixelRegion => "SelectPixelRegion",
            AppAction::ExitFullscreen => "ExitFullscreen",
            AppAction::CopyTo => "CopyTo",
            AppAction::CutTo => "CutTo",
            AppAction::ToggleTray => "ToggleTray",
            AppAction::PickDirectory => "PickDirectory",
            AppAction::ToggleDirectoryTreeNav => "ToggleDirectoryTreeNav",
            AppAction::ToggleDirectoryTree => "ToggleDirectoryTree",
            AppAction::MusicPrev => "MusicPrev",
            AppAction::MusicPlayPause => "MusicPlayPause",
            AppAction::MusicNext => "MusicNext",
        }
    }
}
