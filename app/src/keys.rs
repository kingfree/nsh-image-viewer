// SPDX-License-Identifier: GPL-3.0-only
//! Key, wheel and mouse chords, their parser, and the default hotkey table.
//!
//! The app's own plain types keep NSH's event types out of the mapping
//! logic: `KeyChord::from_key_event` / `from_wheel` / `from_mouse` adapt
//! NSH events once, `KeyChord::parse` reads the same chord spellings the
//! hotkey model uses, and `default_action` maps chords to [`AppAction`]s.
//! When the core role ports `siv_core::hotkeys`, the table and parser can
//! be swapped for it without touching the event handlers.

use std::fmt;

use nsh_core::element::{KeyEvent, MouseButton, WheelEvent};
use nsh_core::keymap::Modifiers;

use crate::actions::AppAction;

/// No modifier.
pub const MOD_NONE: u8 = 0;
/// Control (or Command, as upstream's `M_CTRL` collapses them).
pub const MOD_CTRL: u8 = 1;
/// Shift.
pub const MOD_SHIFT: u8 = 2;
/// Alt / Option.
pub const MOD_ALT: u8 = 4;
/// Command / Super / Windows key (kept apart for future per-platform maps).
pub const MOD_CMD: u8 = 8;

/// A keyboard key named by its US-layout position (as NSH's keymap names
/// keys), plus the keys that are not typed characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// A US-layout key's unshifted character: `a`..`z`, `0`..`9`, `=`, `-`, ...
    Char(char),
    Space,
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    Insert,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// `+` (Shift+`=` on US layouts, or the keypad's plus).
    Plus,
    /// `*` (Shift+`8` on US layouts, or the keypad's multiply).
    Star,
    /// F1..F24.
    F(u8),
}

/// What a chord's key is: a key, a wheel notch or a mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChordKey {
    Key(Key),
    WheelUp,
    WheelDown,
    MouseLeft,
    MouseRight,
    MouseMiddle,
}

/// One chord: modifiers (the `MOD_*` bits) plus what was pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyChord {
    pub modifiers: u8,
    pub key: ChordKey,
}

impl KeyChord {
    pub const fn new(modifiers: u8, key: ChordKey) -> Self {
        Self { modifiers, key }
    }

    pub const fn key(modifiers: u8, key: Key) -> Self {
        Self {
            modifiers,
            key: ChordKey::Key(key),
        }
    }

    /// Parses the hotkey model's spelling: modifiers and a key joined by
    /// `+`, e.g. `"ctrl+shift+c"`, `"alt+wheeldown"`, `"f11"`, `"ctrl+0"`,
    /// `"space"`, `"*"`, `"+"`, `"ctrl++"`. Case-insensitive.
    pub fn parse(text: &str) -> Result<Self, String> {
        let raw = text.trim();
        if raw.is_empty() {
            return Err("empty key chord".into());
        }
        let mut modifiers = 0u8;
        let mut rest = raw;
        let key_part;
        loop {
            if rest == "+" {
                key_part = "+";
                break;
            }
            if let Some((head, tail)) = rest.split_once('+') {
                let head = head.trim();
                if head.is_empty() {
                    return Err(format!("invalid key chord {text:?}: empty modifier"));
                }
                let Some(bit) = modifier_bit(head) else {
                    return Err(format!(
                        "invalid key chord {text:?}: {head:?} is not a modifier"
                    ));
                };
                modifiers |= bit;
                rest = tail.trim_start();
                if rest.is_empty() {
                    return Err(format!("invalid key chord {text:?}: missing key"));
                }
                continue;
            }
            key_part = rest.trim();
            break;
        }
        let key = parse_chord_key(key_part)
            .ok_or_else(|| format!("invalid key chord {text:?}: unknown key {key_part:?}"))?;
        Ok(KeyChord { modifiers, key })
    }

    /// Turns an NSH key-down/up event into a chord. `None` for modifier
    /// keys themselves, composing IME transitions and keys the app does not
    /// name.
    pub fn from_key_event(event: &KeyEvent) -> Option<Self> {
        if event.is_composing {
            return None;
        }
        let mut modifiers = mods_mask(&event.modifiers);
        let name = event.key.as_str();
        let key = match named_key(name) {
            Some(key) => key,
            None => key_from_code(event.code.as_str(), name)?,
        };
        // `+` and `*` are typed with Shift on US layouts (and without it on
        // the keypad), but upstream names them as plain chords; keep the
        // key's Shift out of the chord's modifiers.
        if matches!(key, Key::Plus | Key::Star) {
            modifiers &= !MOD_SHIFT;
        }
        Some(KeyChord {
            modifiers,
            key: ChordKey::Key(key),
        })
    }

    /// Turns a wheel event into a wheel chord. Positive `y` scrolls toward
    /// the end (down), as NSH's [`WheelDelta`]; down is Next / ZoomIn /
    /// RotateCW by default, matching upstream's `WheelDown` bindings.
    pub fn from_wheel(event: &WheelEvent) -> Option<Self> {
        let (_, dy) = event.delta.xy();
        if dy == 0.0 {
            return None;
        }
        let key = if dy > 0.0 {
            ChordKey::WheelDown
        } else {
            ChordKey::WheelUp
        };
        Some(KeyChord {
            modifiers: mods_mask(&event.modifiers),
            key,
        })
    }

    /// A mouse-button chord (left/middle/right; back/forward are not
    /// bindable).
    pub fn from_mouse(button: MouseButton, modifiers: &Modifiers) -> Option<Self> {
        let key = match button {
            MouseButton::Left => ChordKey::MouseLeft,
            MouseButton::Right => ChordKey::MouseRight,
            MouseButton::Middle => ChordKey::MouseMiddle,
            _ => return None,
        };
        Some(KeyChord {
            modifiers: mods_mask(modifiers),
            key,
        })
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.modifiers & MOD_CTRL != 0 {
            f.write_str("Ctrl+")?;
        }
        if self.modifiers & MOD_SHIFT != 0 {
            f.write_str("Shift+")?;
        }
        if self.modifiers & MOD_ALT != 0 {
            f.write_str("Alt+")?;
        }
        if self.modifiers & MOD_CMD != 0 {
            f.write_str("Cmd+")?;
        }
        match self.key {
            ChordKey::WheelUp => f.write_str("WheelUp"),
            ChordKey::WheelDown => f.write_str("WheelDown"),
            ChordKey::MouseLeft => f.write_str("MouseLeft"),
            ChordKey::MouseRight => f.write_str("MouseRight"),
            ChordKey::MouseMiddle => f.write_str("MouseMiddle"),
            ChordKey::Key(key) => match key {
                Key::Char(' ') => f.write_str("Space"),
                Key::Char(c) => write!(f, "{}", c.to_ascii_uppercase()),
                Key::Space => f.write_str("Space"),
                Key::Enter => f.write_str("Enter"),
                Key::Escape => f.write_str("Escape"),
                Key::Tab => f.write_str("Tab"),
                Key::Backspace => f.write_str("Backspace"),
                Key::Delete => f.write_str("Delete"),
                Key::Insert => f.write_str("Insert"),
                Key::Up => f.write_str("Up"),
                Key::Down => f.write_str("Down"),
                Key::Left => f.write_str("Left"),
                Key::Right => f.write_str("Right"),
                Key::Home => f.write_str("Home"),
                Key::End => f.write_str("End"),
                Key::PageUp => f.write_str("PageUp"),
                Key::PageDown => f.write_str("PageDown"),
                Key::Plus => f.write_str("+"),
                Key::Star => f.write_str("*"),
                Key::F(n) => write!(f, "F{n}"),
            },
        }
    }
}

/// The unshifted US-layout key that types `c` with Shift, for the punctuation
/// NSH's keystroke parser accepts only in its `shift+<base>` form.
fn shifted_base(c: char) -> Option<char> {
    Some(match c {
        '~' => '`',
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '_' => '-',
        '+' => '=',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        _ => return None,
    })
}

/// Formats a hotkey config chord (the spelling [`KeyChord::parse`] reads, e.g.
/// `"Ctrl+K"`, `"F11"`, `"Shift+?"`) as an NSH keystroke for
/// `MenuItem::shortcut`, or `None` when NSH has no keystroke for it.
///
/// Wheel notches and mouse buttons cannot be NSH keystrokes (`MenuItem::shortcut`
/// panics on `"Ctrl+WheelDown"`), so those chords are simply left out of the
/// menu's shortcut column. Keys NSH spells differently are rewritten: the plus
/// key becomes `plus`, `*` and other shifted punctuation become
/// `shift+<unshifted key>`, and named keys are lowercased.
pub fn menu_shortcut_text(keys: &str) -> Option<String> {
    let chord = KeyChord::parse(keys).ok()?;
    let mut modifiers = chord.modifiers;
    let key = match chord.key {
        ChordKey::WheelUp
        | ChordKey::WheelDown
        | ChordKey::MouseLeft
        | ChordKey::MouseRight
        | ChordKey::MouseMiddle => return None,
        ChordKey::Key(key) => match key {
            Key::Char(' ') | Key::Space => "space".to_owned(),
            Key::Enter => "enter".to_owned(),
            Key::Escape => "escape".to_owned(),
            Key::Tab => "tab".to_owned(),
            Key::Backspace => "backspace".to_owned(),
            Key::Delete => "delete".to_owned(),
            Key::Insert => "insert".to_owned(),
            Key::Up => "up".to_owned(),
            Key::Down => "down".to_owned(),
            Key::Left => "left".to_owned(),
            Key::Right => "right".to_owned(),
            Key::Home => "home".to_owned(),
            Key::End => "end".to_owned(),
            Key::PageUp => "pageup".to_owned(),
            Key::PageDown => "pagedown".to_owned(),
            Key::F(n) => format!("f{n}"),
            // NSH's "plus" is the key that types '=' without Shift.
            Key::Plus | Key::Char('+') => "plus".to_owned(),
            Key::Star | Key::Char('*') => {
                modifiers |= MOD_SHIFT;
                "8".to_owned()
            }
            Key::Char(c) => {
                let c = c.to_ascii_lowercase();
                match shifted_base(c) {
                    Some(base) => {
                        modifiers |= MOD_SHIFT;
                        base.to_string()
                    }
                    None => c.to_string(),
                }
            }
        },
    };
    let mut out = String::new();
    if modifiers & MOD_CTRL != 0 {
        out.push_str("ctrl+");
    }
    if modifiers & MOD_SHIFT != 0 {
        out.push_str("shift+");
    }
    if modifiers & MOD_ALT != 0 {
        out.push_str("alt+");
    }
    if modifiers & MOD_CMD != 0 {
        out.push_str("cmd+");
    }
    out.push_str(&key);
    Some(out)
}

fn modifier_bit(name: &str) -> Option<u8> {
    let lower = name.to_ascii_lowercase();
    Some(match lower.as_str() {
        "ctrl" | "control" => MOD_CTRL,
        "shift" => MOD_SHIFT,
        "alt" | "option" => MOD_ALT,
        "cmd" | "command" | "super" | "win" | "meta" => MOD_CMD,
        "mod" => {
            if cfg!(target_os = "macos") {
                MOD_CMD
            } else {
                MOD_CTRL
            }
        }
        _ => return None,
    })
}

fn parse_chord_key(name: &str) -> Option<ChordKey> {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let chord_key = match lower.as_str() {
        "wheelup" | "mousewheelup" | "mouse wheel up" => ChordKey::WheelUp,
        "wheeldown" | "mousewheeldown" | "mouse wheel down" => ChordKey::WheelDown,
        "mouseleft" | "leftclick" | "mouse left" | "mouse left click" => ChordKey::MouseLeft,
        "mouseright" | "rightclick" | "mouse right" | "mouse right click" => ChordKey::MouseRight,
        "mousemiddle" | "middleclick" | "mouse middle" | "mouse middle click" => {
            ChordKey::MouseMiddle
        }
        _ => ChordKey::Key(parse_key(&lower)?),
    };
    Some(chord_key)
}

fn parse_key(name: &str) -> Option<Key> {
    let lower = name.to_ascii_lowercase();
    let key = match lower.as_str() {
        "space" => Key::Space,
        "enter" | "return" => Key::Enter,
        "escape" | "esc" => Key::Escape,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "insert" | "ins" => Key::Insert,
        "up" | "arrowup" => Key::Up,
        "down" | "arrowdown" => Key::Down,
        "left" | "arrowleft" => Key::Left,
        "right" | "arrowright" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "plus" | "+" => Key::Plus,
        "*" | "star" => Key::Star,
        "minus" => Key::Char('-'),
        "equals" | "equal" => Key::Char('='),
        _ => {
            if let Some(rest) = lower.strip_prefix('f') {
                if let Ok(n) = rest.parse::<u8>() {
                    if (1..=24).contains(&n) {
                        return Some(Key::F(n));
                    }
                }
            }
            let mut chars = name.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            match c {
                '+' => Key::Plus,
                '*' => Key::Star,
                c if c.is_ascii() && !c.is_ascii_control() => Key::Char(c.to_ascii_lowercase()),
                _ => return None,
            }
        }
    };
    Some(key)
}

/// Named keys of an NSH [`KeyEvent`] (DOM `KeyboardEvent.key` spellings).
fn named_key(name: &str) -> Option<Key> {
    Some(match name {
        " " | "Space" => Key::Space,
        "Enter" => Key::Enter,
        "Escape" => Key::Escape,
        "Tab" => Key::Tab,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        "Insert" => Key::Insert,
        "ArrowUp" => Key::Up,
        "ArrowDown" => Key::Down,
        "ArrowLeft" => Key::Left,
        "ArrowRight" => Key::Right,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "+" => Key::Plus,
        "*" => Key::Star,
        _ => return None,
    })
}

/// Maps the physical key (`KeyEvent::code`, DOM `KeyboardEvent.code`
/// spelling: `KeyC`, `Digit0`, `Numpad0`, `F11`, ...) to our key, falling
/// back to the single logical character.
fn key_from_code(code: &str, name: &str) -> Option<Key> {
    // Function keys: from the physical code, or from the logical key when
    // the source carries no code (synthetic input such as SendKeys).
    if let Some(n) = parse_f_key(code).or_else(|| parse_f_key(name)) {
        return Some(Key::F(n));
    }
    if code.len() == 4 && code.starts_with("Key") {
        let c = code.as_bytes()[3] as char;
        if c.is_ascii_uppercase() {
            return Some(Key::Char(c.to_ascii_lowercase()));
        }
    }
    if let Some(digit) = code
        .strip_prefix("Digit")
        .or_else(|| code.strip_prefix("Numpad"))
    {
        if digit.len() == 1 {
            let c = digit.chars().next().unwrap();
            if c.is_ascii_digit() {
                return Some(Key::Char(c));
            }
        }
    }
    let key = match code {
        "Equal" | "NumpadEqual" => Key::Char('='),
        "Minus" | "NumpadSubtract" => Key::Char('-'),
        "NumpadAdd" | "Plus" => Key::Plus,
        "NumpadMultiply" => Key::Star,
        "Slash" | "NumpadDivide" => Key::Char('/'),
        "Comma" | "NumpadComma" => Key::Char(','),
        "Period" | "NumpadDecimal" => Key::Char('.'),
        "Semicolon" => Key::Char(';'),
        "Quote" => Key::Char('\''),
        "BracketLeft" => Key::Char('['),
        "BracketRight" => Key::Char(']'),
        "Backslash" => Key::Char('\\'),
        "Backquote" => Key::Char('`'),
        _ => return key_from_name(name),
    };
    Some(key)
}

/// `F1`..`F24` (either case).
fn parse_f_key(text: &str) -> Option<u8> {
    let rest = text.strip_prefix('F').or_else(|| text.strip_prefix('f'))?;
    if rest.is_empty() || rest.len() > 2 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = rest.parse::<u8>().ok()?;
    (1..=24).contains(&n).then_some(n)
}

fn key_from_name(name: &str) -> Option<Key> {
    let mut chars = name.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    Some(match c {
        '+' => Key::Plus,
        '*' => Key::Star,
        c if c.is_ascii() && !c.is_ascii_control() => Key::Char(c.to_ascii_lowercase()),
        _ => return None,
    })
}

fn mods_mask(m: &Modifiers) -> u8 {
    let mut mask = 0u8;
    if m.ctrl {
        mask |= MOD_CTRL;
    }
    if m.shift {
        mask |= MOD_SHIFT;
    }
    if m.alt {
        mask |= MOD_ALT;
    }
    if m.cmd {
        mask |= MOD_CMD;
    }
    mask
}

/// The upstream default hotkeys (ported from `HOTKEY_MAP` in
/// `src/app/input/mod.rs` and `default_key_chords` in
/// `src/hotkeys/model.rs`, plus README's table). Ctrl+Q maps to Quit on
/// every platform because the root view captures all keys.
pub const DEFAULT_BINDINGS: &[(KeyChord, AppAction)] = &[
    // Navigation.
    (KeyChord::new(MOD_NONE, ChordKey::WheelDown), AppAction::Next),
    (KeyChord::key(MOD_NONE, Key::Right), AppAction::Next),
    (KeyChord::key(MOD_NONE, Key::Down), AppAction::Next),
    (KeyChord::key(MOD_NONE, Key::PageDown), AppAction::Next),
    (KeyChord::new(MOD_NONE, ChordKey::WheelUp), AppAction::Prev),
    (KeyChord::key(MOD_NONE, Key::Left), AppAction::Prev),
    (KeyChord::key(MOD_NONE, Key::Up), AppAction::Prev),
    (KeyChord::key(MOD_NONE, Key::PageUp), AppAction::Prev),
    (KeyChord::key(MOD_NONE, Key::Home), AppAction::First),
    (KeyChord::key(MOD_NONE, Key::End), AppAction::Last),
    // Zoom.
    (KeyChord::new(MOD_CTRL, ChordKey::WheelDown), AppAction::ZoomIn),
    (KeyChord::key(MOD_NONE, Key::Plus), AppAction::ZoomIn),
    (KeyChord::key(MOD_NONE, Key::Char('=')), AppAction::ZoomIn),
    (KeyChord::new(MOD_CTRL, ChordKey::WheelUp), AppAction::ZoomOut),
    (KeyChord::key(MOD_NONE, Key::Char('-')), AppAction::ZoomOut),
    (KeyChord::key(MOD_NONE, Key::Star), AppAction::ZoomReset),
    (KeyChord::key(MOD_CTRL, Key::Char('0')), AppAction::ZoomReset),
    // Panels, fullscreen, scale, OSD.
    (KeyChord::key(MOD_NONE, Key::F(1)), AppAction::ToggleSettings),
    (KeyChord::key(MOD_NONE, Key::F(11)), AppAction::ToggleFullscreen),
    (KeyChord::key(MOD_NONE, Key::Char('f')), AppAction::ToggleFullscreen),
    (KeyChord::key(MOD_NONE, Key::Char('z')), AppAction::ToggleScaleMode),
    (KeyChord::key(MOD_NONE, Key::Tab), AppAction::ToggleOSD),
    // Rotation.
    (KeyChord::key(MOD_CTRL, Key::Right), AppAction::RotateCW),
    (KeyChord::new(MOD_ALT, ChordKey::WheelDown), AppAction::RotateCW),
    (KeyChord::key(MOD_CTRL, Key::Left), AppAction::RotateCCW),
    (KeyChord::new(MOD_ALT, ChordKey::WheelUp), AppAction::RotateCCW),
    // HDR exposure (0.5 EV steps).
    (KeyChord::key(MOD_CTRL, Key::Up), AppAction::HdrExposureUp),
    (KeyChord::key(MOD_CTRL, Key::Down), AppAction::HdrExposureDown),
    // Files and dialogs.
    (KeyChord::key(MOD_NONE, Key::Delete), AppAction::Delete),
    (KeyChord::key(MOD_SHIFT, Key::Delete), AppAction::PermanentDelete),
    (KeyChord::key(MOD_CTRL, Key::Char('p')), AppAction::Print),
    (KeyChord::key(MOD_NONE, Key::Char('g')), AppAction::ToggleGoto),
    (KeyChord::key(MOD_NONE, Key::Space), AppAction::ToggleAutoSwitch),
    (KeyChord::key(MOD_NONE, Key::F(5)), AppAction::RefreshFileList),
    (KeyChord::key(MOD_CTRL, Key::Char('q')), AppAction::Quit),
    (KeyChord::new(MOD_SHIFT, ChordKey::MouseLeft), AppAction::SelectPixelRegion),
    (KeyChord::key(MOD_NONE, Key::Escape), AppAction::ExitFullscreen),
    (
        KeyChord::key(MOD_CTRL | MOD_SHIFT, Key::Char('c')),
        AppAction::CopyTo,
    ),
    (
        KeyChord::key(MOD_CTRL | MOD_SHIFT, Key::Char('x')),
        AppAction::CutTo,
    ),
    (
        KeyChord::key(MOD_CTRL | MOD_SHIFT, Key::Char('t')),
        AppAction::ToggleTray,
    ),
    (KeyChord::key(MOD_CTRL, Key::Char('o')), AppAction::PickDirectory),
    (
        KeyChord::key(MOD_CTRL, Key::Char('t')),
        AppAction::ToggleDirectoryTree,
    ),
    // Background music (the shell's transport actions; not in the persisted
    // upstream hotkey model, so they are merged on top of the user config).
    (
        KeyChord::key(MOD_CTRL | MOD_ALT, Key::Char('p')),
        AppAction::MusicPlayPause,
    ),
    (
        KeyChord::key(MOD_CTRL | MOD_ALT, Key::Left),
        AppAction::MusicPrev,
    ),
    (
        KeyChord::key(MOD_CTRL | MOD_ALT, Key::Right),
        AppAction::MusicNext,
    ),
];

/// The action a chord is bound to by default, if any.
pub fn default_action(chord: KeyChord) -> Option<AppAction> {
    DEFAULT_BINDINGS
        .iter()
        .find(|(bound, _)| *bound == chord)
        .map(|(_, action)| *action)
}

/// Shortcut column text for an app action's default keyboard chord, used by
/// context-menu entries for shell shortcuts outside the persisted hotkey model
/// (background music transport).
pub fn default_menu_shortcut_for(action: AppAction) -> Option<String> {
    DEFAULT_BINDINGS
        .iter()
        .filter(|(_, bound)| *bound == action)
        .filter_map(|(chord, _)| core_chord_string(*chord))
        .find_map(|text| menu_shortcut_text(&text))
}

// ---------------------------------------------------------------------------
// Hotkey-config bridge (siv_core::hotkeys <-> the app's key chords/actions)
// ---------------------------------------------------------------------------

use std::collections::HashMap;

use siv_core::hotkeys::key::Key as CoreKey;
use siv_core::hotkeys::model::{
    HotkeyActionId, HotkeyConfigFile, HotkeyLogicalKey, KeyChord as CoreModelChord,
};
use siv_core::hotkeys::validate::validate_hotkey_config;

/// Maps a persisted hotkey action id to the app's own action.
pub fn app_action_for_hotkey(id: HotkeyActionId) -> Option<AppAction> {
    use HotkeyActionId::*;
    Some(match id {
        NextImage => AppAction::Next,
        PrevImage => AppAction::Prev,
        FirstImage => AppAction::First,
        LastImage => AppAction::Last,
        ZoomIn => AppAction::ZoomIn,
        ZoomOut => AppAction::ZoomOut,
        ZoomReset => AppAction::ZoomReset,
        ToggleSettings => AppAction::ToggleSettings,
        ToggleFullscreen => AppAction::ToggleFullscreen,
        ToggleScaleMode => AppAction::ToggleScaleMode,
        ToggleOsd => AppAction::ToggleOSD,
        RotateCw => AppAction::RotateCW,
        RotateCcw => AppAction::RotateCCW,
        HdrExposureUp => AppAction::HdrExposureUp,
        HdrExposureDown => AppAction::HdrExposureDown,
        DeleteToRecycleBin => AppAction::Delete,
        PermanentDelete => AppAction::PermanentDelete,
        PrintCurrent => AppAction::Print,
        ToggleGoto => AppAction::ToggleGoto,
        ToggleSlideshow => AppAction::ToggleAutoSwitch,
        RefreshFileList => AppAction::RefreshFileList,
        SelectPixelRegion => AppAction::SelectPixelRegion,
        #[cfg(not(target_os = "windows"))]
        Quit => AppAction::Quit,
        ExitFullscreen => AppAction::ExitFullscreen,
        CopyTo => AppAction::CopyTo,
        CutTo => AppAction::CutTo,
        ToggleTray => AppAction::ToggleTray,
        PickDirectory => AppAction::PickDirectory,
        ToggleDirectoryTreeNav => AppAction::ToggleDirectoryTree,
    })
}

/// Canonical hotkey-config spelling of an app chord (what the model's
/// display_string produces: "Ctrl+Shift+C", "Ctrl+Plus", "Asterisk",
/// "WheelDown", "LeftClick"), or None for keys the hotkey model cannot name.
pub fn core_chord_string(chord: KeyChord) -> Option<String> {
    let mut mods = siv_core::hotkeys::key::Modifiers::default();
    mods.ctrl = chord.modifiers & MOD_CTRL != 0 || chord.modifiers & MOD_CMD != 0;
    mods.shift = chord.modifiers & MOD_SHIFT != 0;
    mods.alt = chord.modifiers & MOD_ALT != 0;
    let core = match chord.key {
        ChordKey::WheelUp => CoreModelChord::from_wheel_input(-1.0, mods)?,
        ChordKey::WheelDown => CoreModelChord::from_wheel_input(1.0, mods)?,
        ChordKey::MouseLeft => {
            CoreModelChord::from_pointer_button(siv_core::hotkeys::key::PointerButton::Primary, mods)?
        }
        ChordKey::MouseRight => {
            CoreModelChord::from_pointer_button(siv_core::hotkeys::key::PointerButton::Secondary, mods)?
        }
        ChordKey::MouseMiddle => {
            CoreModelChord::from_pointer_button(siv_core::hotkeys::key::PointerButton::Middle, mods)?
        }
        ChordKey::Key(key) => match key {
            Key::Plus => {
                let mut k = CoreModelChord::from_input_event(CoreKey::Plus, mods);
                // Core names the keypad '+' / logical "+" as Plus through the
                // text fallback; force the canonical "Plus" spelling.
                k.key = HotkeyLogicalKey::Text("+");
                k
            }
            Key::Star => {
                let mut k = CoreModelChord::from_input_event(CoreKey::Equals, mods);
                k.key = HotkeyLogicalKey::Text("*");
                k
            }
            Key::Char(' ') | Key::Space => CoreModelChord::from_input_event(CoreKey::Space, mods),
            Key::Char(c) => CoreModelChord::from_input_event(CoreKey::from_name(&c.to_string())?, mods),
            Key::Enter => CoreModelChord::from_input_event(CoreKey::Enter, mods),
            Key::Escape => CoreModelChord::from_input_event(CoreKey::Escape, mods),
            Key::Tab => CoreModelChord::from_input_event(CoreKey::Tab, mods),
            Key::Backspace => CoreModelChord::from_input_event(CoreKey::Backspace, mods),
            Key::Delete => CoreModelChord::from_input_event(CoreKey::Delete, mods),
            Key::Insert => CoreModelChord::from_input_event(CoreKey::Insert, mods),
            Key::Up => CoreModelChord::from_input_event(CoreKey::ArrowUp, mods),
            Key::Down => CoreModelChord::from_input_event(CoreKey::ArrowDown, mods),
            Key::Left => CoreModelChord::from_input_event(CoreKey::ArrowLeft, mods),
            Key::Right => CoreModelChord::from_input_event(CoreKey::ArrowRight, mods),
            Key::Home => CoreModelChord::from_input_event(CoreKey::Home, mods),
            Key::End => CoreModelChord::from_input_event(CoreKey::End, mods),
            Key::PageUp => CoreModelChord::from_input_event(CoreKey::PageUp, mods),
            Key::PageDown => CoreModelChord::from_input_event(CoreKey::PageDown, mods),
            Key::F(n) => CoreModelChord::from_input_event(CoreKey::from_name(&format!("F{n}"))?, mods),
        },
    };
    Some(core.display_string())
}

fn app_key_from_core(key: CoreKey) -> Option<Key> {
    use CoreKey::*;
    Some(match key {
        ArrowUp => Key::Up,
        ArrowDown => Key::Down,
        ArrowLeft => Key::Left,
        ArrowRight => Key::Right,
        Escape => Key::Escape,
        Tab => Key::Tab,
        Backspace => Key::Backspace,
        Enter => Key::Enter,
        Space => Key::Space,
        Insert => Key::Insert,
        Delete => Key::Delete,
        Home => Key::Home,
        End => Key::End,
        PageUp => Key::PageUp,
        PageDown => Key::PageDown,
        Num0 => Key::Char('0'),
        Num1 => Key::Char('1'),
        Num2 => Key::Char('2'),
        Num3 => Key::Char('3'),
        Num4 => Key::Char('4'),
        Num5 => Key::Char('5'),
        Num6 => Key::Char('6'),
        Num7 => Key::Char('7'),
        Num8 => Key::Char('8'),
        Num9 => Key::Char('9'),
        A => Key::Char('a'),
        B => Key::Char('b'),
        C => Key::Char('c'),
        D => Key::Char('d'),
        E => Key::Char('e'),
        F => Key::Char('f'),
        G => Key::Char('g'),
        H => Key::Char('h'),
        I => Key::Char('i'),
        J => Key::Char('j'),
        K => Key::Char('k'),
        L => Key::Char('l'),
        M => Key::Char('m'),
        N => Key::Char('n'),
        O => Key::Char('o'),
        P => Key::Char('p'),
        Q => Key::Char('q'),
        R => Key::Char('r'),
        S => Key::Char('s'),
        T => Key::Char('t'),
        U => Key::Char('u'),
        V => Key::Char('v'),
        W => Key::Char('w'),
        X => Key::Char('x'),
        Y => Key::Char('y'),
        Z => Key::Char('z'),
        F1 => Key::F(1),
        F2 => Key::F(2),
        F3 => Key::F(3),
        F4 => Key::F(4),
        F5 => Key::F(5),
        F6 => Key::F(6),
        F7 => Key::F(7),
        F8 => Key::F(8),
        F9 => Key::F(9),
        F10 => Key::F(10),
        F11 => Key::F(11),
        F12 => Key::F(12),
        F13 => Key::F(13),
        F14 => Key::F(14),
        F15 => Key::F(15),
        F16 => Key::F(16),
        F17 => Key::F(17),
        F18 => Key::F(18),
        F19 => Key::F(19),
        F20 => Key::F(20),
        F21 => Key::F(21),
        F22 => Key::F(22),
        F23 => Key::F(23),
        F24 => Key::F(24),
        Minus => Key::Char('-'),
        Equals => Key::Char('='),
        Plus => Key::Plus,
        Comma => Key::Char(','),
        Period => Key::Char('.'),
        Slash => Key::Char('/'),
        Semicolon => Key::Char(';'),
        Quote => Key::Char('\''),
        OpenBracket => Key::Char('['),
        CloseBracket => Key::Char(']'),
        Backslash => Key::Char('\\'),
        Backtick => Key::Char('`'),
        _ => return None,
    })
}

/// Converts a hotkey-model chord to the app's chord type.
pub fn app_chord_from_core(chord: &CoreModelChord) -> Option<KeyChord> {
    let mut modifiers = 0u8;
    if chord.modifiers & siv_core::hotkeys::model::MOD_CTRL != 0 {
        modifiers |= MOD_CTRL;
    }
    if chord.modifiers & siv_core::hotkeys::model::MOD_SHIFT != 0 {
        modifiers |= MOD_SHIFT;
    }
    if chord.modifiers & siv_core::hotkeys::model::MOD_ALT != 0 {
        modifiers |= MOD_ALT;
    }
    let key = match chord.key {
        HotkeyLogicalKey::WheelUp => ChordKey::WheelUp,
        HotkeyLogicalKey::WheelDown => ChordKey::WheelDown,
        HotkeyLogicalKey::MouseLeft => ChordKey::MouseLeft,
        HotkeyLogicalKey::MouseRight => ChordKey::MouseRight,
        HotkeyLogicalKey::MouseMiddle => ChordKey::MouseMiddle,
        HotkeyLogicalKey::Text("+") => ChordKey::Key(Key::Plus),
        HotkeyLogicalKey::Text("-") => ChordKey::Key(Key::Char('-')),
        HotkeyLogicalKey::Text("*") => ChordKey::Key(Key::Star),
        HotkeyLogicalKey::Egui(key) => ChordKey::Key(app_key_from_core(key)?),
        _ => return None,
    };
    Some(KeyChord::new(modifiers, key))
}

/// Validates the config and builds the chord -> action lookup the key
/// handlers use. Chords the app cannot represent (media keys, ...) are
/// skipped.
pub fn runtime_map_from_config(config: &HotkeyConfigFile) -> HashMap<KeyChord, AppAction> {
    let validation = validate_hotkey_config(config);
    let mut map = HashMap::new();
    for binding in &validation.runtime_bindings {
        let Some(action) = app_action_for_hotkey(binding.action_id) else {
            continue;
        };
        let Some(chord) = app_chord_from_core(&binding.chord) else {
            continue;
        };
        map.entry(chord).or_insert(action);
    }
    map
}

/// The shell's background-music chords, merged on top of any hotkey config
/// (Ctrl+Alt+P play/pause, Ctrl+Alt+Left previous, Ctrl+Alt+Right next).
pub fn runtime_map_with_music(config: &HotkeyConfigFile) -> HashMap<KeyChord, AppAction> {
    let mut map = runtime_map_from_config(config);
    for (chord, action) in DEFAULT_BINDINGS {
        if matches!(action, AppAction::MusicPrev | AppAction::MusicPlayPause | AppAction::MusicNext) {
            map.entry(*chord).or_insert(*action);
        }
    }
    map
}

/// The default key lookup (built from the persisted hotkey model's defaults,
/// plus the shell's background-music chords).
pub fn default_runtime_map() -> HashMap<KeyChord, AppAction> {
    runtime_map_with_music(&siv_core::hotkeys::model::default_hotkey_config_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::element::{WheelDelta, WheelEvent};
    use nsh_core::geometry::{point, px};

    fn mods(ctrl: bool, shift: bool, alt: bool, cmd: bool) -> Modifiers {
        let mut m = Modifiers::default();
        m.ctrl = ctrl;
        m.shift = shift;
        m.alt = alt;
        m.cmd = cmd;
        m
    }

    fn key_event(key: &str, code: &str, m: Modifiers) -> KeyEvent {
        let mut e = KeyEvent::default();
        e.key = key.to_owned().into();
        e.code = code.to_owned().into();
        e.modifiers = m;
        e
    }

    fn plain() -> Modifiers {
        Modifiers::default()
    }

    #[test]
    fn parser_reads_modifiers_keys_and_wheel() {
        assert_eq!(
            KeyChord::parse("ctrl+shift+c").unwrap(),
            KeyChord::key(MOD_CTRL | MOD_SHIFT, Key::Char('c'))
        );
        assert_eq!(
            KeyChord::parse("Ctrl+Shift+T").unwrap(),
            KeyChord::key(MOD_CTRL | MOD_SHIFT, Key::Char('t'))
        );
        assert_eq!(KeyChord::parse("f11").unwrap(), KeyChord::key(MOD_NONE, Key::F(11)));
        assert_eq!(
            KeyChord::parse("alt+wheeldown").unwrap(),
            KeyChord::new(MOD_ALT, ChordKey::WheelDown)
        );
        assert_eq!(
            KeyChord::parse("wheelup").unwrap(),
            KeyChord::new(MOD_NONE, ChordKey::WheelUp)
        );
        assert_eq!(
            KeyChord::parse("ctrl+0").unwrap(),
            KeyChord::key(MOD_CTRL, Key::Char('0'))
        );
        assert_eq!(KeyChord::parse("space").unwrap(), KeyChord::key(MOD_NONE, Key::Space));
        assert_eq!(KeyChord::parse("*").unwrap(), KeyChord::key(MOD_NONE, Key::Star));
        assert_eq!(KeyChord::parse("+").unwrap(), KeyChord::key(MOD_NONE, Key::Plus));
        assert_eq!(
            KeyChord::parse("ctrl++").unwrap(),
            KeyChord::key(MOD_CTRL, Key::Plus)
        );
        assert!(KeyChord::parse("").is_err());
        assert!(KeyChord::parse("nope+c").is_err());
        assert!(KeyChord::parse("ctrl+").is_err());
        assert!(KeyChord::parse("ctrl+f25").is_err());
    }

    #[test]
    fn key_events_map_to_chords_by_physical_key_and_named_keys() {
        // Arrows and named keys.
        assert_eq!(
            KeyChord::from_key_event(&key_event("ArrowLeft", "ArrowLeft", plain())),
            Some(KeyChord::key(MOD_NONE, Key::Left))
        );
        // Space is reported as " " in a KeyEvent.
        assert_eq!(
            KeyChord::from_key_event(&key_event(" ", "Space", plain())),
            Some(KeyChord::key(MOD_NONE, Key::Space))
        );
        // Ctrl+Shift+C: key is the shifted character, code is physical KeyC.
        assert_eq!(
            KeyChord::from_key_event(&key_event("C", "KeyC", mods(true, true, false, false))),
            Some(KeyChord::key(MOD_CTRL | MOD_SHIFT, Key::Char('c')))
        );
        // F11 and F1.
        assert_eq!(
            KeyChord::from_key_event(&key_event("F11", "F11", plain())),
            Some(KeyChord::key(MOD_NONE, Key::F(11)))
        );
        // Zoom "+" comes with Shift on US layouts but maps as plain Plus.
        assert_eq!(
            KeyChord::from_key_event(&key_event("+", "Equal", mods(false, true, false, false))),
            Some(KeyChord::key(MOD_NONE, Key::Plus))
        );
        assert_eq!(
            KeyChord::from_key_event(&key_event("=", "Equal", plain())),
            Some(KeyChord::key(MOD_NONE, Key::Char('=')))
        );
        assert_eq!(
            KeyChord::from_key_event(&key_event("*", "NumpadMultiply", plain())),
            Some(KeyChord::key(MOD_NONE, Key::Star))
        );
        // Keypad digits work like the main row.
        assert_eq!(
            KeyChord::from_key_event(&key_event("0", "Numpad0", mods(true, false, false, false))),
            Some(KeyChord::key(MOD_CTRL, Key::Char('0')))
        );
        // Synthetic input may carry no physical code: function keys and
        // printable keys still map from the logical key.
        assert_eq!(
            KeyChord::from_key_event(&key_event("F1", "", plain())),
            Some(KeyChord::key(MOD_NONE, Key::F(1)))
        );
        assert_eq!(
            KeyChord::from_key_event(&key_event("F11", "", plain())),
            Some(KeyChord::key(MOD_NONE, Key::F(11)))
        );
        assert_eq!(
            KeyChord::from_key_event(&key_event("F5", "", plain())),
            Some(KeyChord::key(MOD_NONE, Key::F(5)))
        );
        assert_eq!(
            KeyChord::from_key_event(&key_event("-", "", plain())),
            Some(KeyChord::key(MOD_NONE, Key::Char('-')))
        );
        assert_eq!(
            KeyChord::from_key_event(&key_event("NumLock", "", plain())),
            None
        );
        // Modifier keys and composing keys are not chords.
        assert_eq!(
            KeyChord::from_key_event(&key_event("Shift", "ShiftLeft", mods(false, true, false, false))),
            None
        );
        let mut composing = key_event("a", "KeyA", plain());
        composing.is_composing = true;
        assert_eq!(KeyChord::from_key_event(&composing), None);
    }

    #[test]
    fn wheel_direction_and_modifiers_make_wheel_chords() {
        let at = point(px(10.0), px(20.0));
        let wheel = |dy: f32, m: Modifiers| {
            WheelEvent::new(
                at,
                at,
                WheelDelta::Lines(point(0.0_f32, dy)),
                m,
            )
        };
        assert_eq!(
            KeyChord::from_wheel(&wheel(1.0, plain())),
            Some(KeyChord::new(MOD_NONE, ChordKey::WheelDown))
        );
        assert_eq!(
            KeyChord::from_wheel(&wheel(-1.0, plain())),
            Some(KeyChord::new(MOD_NONE, ChordKey::WheelUp))
        );
        assert_eq!(
            KeyChord::from_wheel(&wheel(1.0, mods(true, false, false, false))),
            Some(KeyChord::new(MOD_CTRL, ChordKey::WheelDown))
        );
        assert_eq!(
            KeyChord::from_wheel(&wheel(-2.0, mods(false, false, true, false))),
            Some(KeyChord::new(MOD_ALT, ChordKey::WheelUp))
        );
        assert_eq!(KeyChord::from_wheel(&wheel(0.0, plain())), None);
    }

    #[test]
    fn default_bindings_cover_the_upstream_hotkey_table() {
        let action = |text: &str| {
            let chord = KeyChord::parse(text).unwrap();
            default_action(chord)
        };
        assert_eq!(action("right"), Some(AppAction::Next));
        assert_eq!(action("down"), Some(AppAction::Next));
        assert_eq!(action("pagedown"), Some(AppAction::Next));
        assert_eq!(action("wheeldown"), Some(AppAction::Next));
        assert_eq!(action("left"), Some(AppAction::Prev));
        assert_eq!(action("up"), Some(AppAction::Prev));
        assert_eq!(action("pageup"), Some(AppAction::Prev));
        assert_eq!(action("wheelup"), Some(AppAction::Prev));
        assert_eq!(action("home"), Some(AppAction::First));
        assert_eq!(action("end"), Some(AppAction::Last));
        assert_eq!(action("+"), Some(AppAction::ZoomIn));
        assert_eq!(action("="), Some(AppAction::ZoomIn));
        assert_eq!(action("ctrl+wheeldown"), Some(AppAction::ZoomIn));
        assert_eq!(action("-"), Some(AppAction::ZoomOut));
        assert_eq!(action("ctrl+wheelup"), Some(AppAction::ZoomOut));
        assert_eq!(action("*"), Some(AppAction::ZoomReset));
        assert_eq!(action("ctrl+0"), Some(AppAction::ZoomReset));
        assert_eq!(action("space"), Some(AppAction::ToggleAutoSwitch));
        assert_eq!(action("z"), Some(AppAction::ToggleScaleMode));
        assert_eq!(action("g"), Some(AppAction::ToggleGoto));
        assert_eq!(action("f"), Some(AppAction::ToggleFullscreen));
        assert_eq!(action("f11"), Some(AppAction::ToggleFullscreen));
        assert_eq!(action("f1"), Some(AppAction::ToggleSettings));
        assert_eq!(action("f5"), Some(AppAction::RefreshFileList));
        assert_eq!(action("escape"), Some(AppAction::ExitFullscreen));
        assert_eq!(action("delete"), Some(AppAction::Delete));
        assert_eq!(action("shift+delete"), Some(AppAction::PermanentDelete));
        assert_eq!(action("ctrl+p"), Some(AppAction::Print));
        assert_eq!(action("ctrl+shift+c"), Some(AppAction::CopyTo));
        assert_eq!(action("ctrl+shift+x"), Some(AppAction::CutTo));
        assert_eq!(action("ctrl+shift+t"), Some(AppAction::ToggleTray));
        assert_eq!(action("ctrl+o"), Some(AppAction::PickDirectory));
        assert_eq!(action("ctrl+t"), Some(AppAction::ToggleDirectoryTree));
        assert_eq!(action("ctrl+right"), Some(AppAction::RotateCW));
        assert_eq!(action("alt+wheeldown"), Some(AppAction::RotateCW));
        assert_eq!(action("ctrl+left"), Some(AppAction::RotateCCW));
        assert_eq!(action("alt+wheelup"), Some(AppAction::RotateCCW));
        assert_eq!(action("ctrl+up"), Some(AppAction::HdrExposureUp));
        assert_eq!(action("ctrl+down"), Some(AppAction::HdrExposureDown));
        assert_eq!(action("tab"), Some(AppAction::ToggleOSD));
        assert_eq!(action("ctrl+q"), Some(AppAction::Quit));
        // Unbound chords.
        assert_eq!(action("ctrl+shift+z"), None);
        assert_eq!(action("a"), None);
    }

    #[test]
    fn bindings_are_unique_and_no_two_chords_collide() {
        for (i, (chord, _)) in DEFAULT_BINDINGS.iter().enumerate() {
            for (other, _) in &DEFAULT_BINDINGS[i + 1..] {
                assert_ne!(chord, other, "duplicate default binding: {chord}");
            }
        }
    }

    #[test]
    fn live_runtime_map_covers_every_default_binding() {
        // The key handler uses the map built from the persisted hotkey model
        // (plus the music chords), not DEFAULT_BINDINGS directly: every default
        // README chord must survive that bridge with the same action.
        let map = default_runtime_map();
        let ctrl_q = KeyChord::key(MOD_CTRL, Key::Char('q'));
        for (chord, action) in DEFAULT_BINDINGS {
            // On Windows the upstream hotkey model omits Quit (Alt+F4 closes the
            // window); on_key_event keeps an explicit Ctrl+Q fallback instead.
            if cfg!(target_os = "windows") && *chord == ctrl_q && *action == AppAction::Quit {
                assert_eq!(map.get(chord), None);
                continue;
            }
            assert_eq!(
                map.get(chord),
                Some(action),
                "live hotkey map lost the default binding {chord} -> {}",
                action.name()
            );
        }
    }

    #[test]
    fn runtime_map_maps_shift_delete_to_permanent_delete() {
        let map = default_runtime_map();
        assert_eq!(map.get(&KeyChord::key(MOD_NONE, Key::Delete)), Some(&AppAction::Delete));
        assert_eq!(map.get(&KeyChord::key(MOD_SHIFT, Key::Delete)), Some(&AppAction::PermanentDelete));
        let config = siv_core::hotkeys::model::default_hotkey_config_file();
        let validation = siv_core::hotkeys::validate::validate_hotkey_config(&config);
        let perm = validation.runtime_bindings.iter().find(|b| b.action_id == siv_core::hotkeys::model::HotkeyActionId::PermanentDelete);
        assert!(perm.is_some(), "no runtime binding for PermanentDelete: {:?}", validation.runtime_bindings.iter().map(|b| (b.action_id, b.chord.display_string())).collect::<Vec<_>>());
    }

    #[test]
    fn menu_shortcut_text_skips_wheel_and_mouse_chords() {
        // MenuItem::shortcut panics on these, so they must never reach it.
        assert_eq!(menu_shortcut_text("Ctrl+WheelDown"), None);
        assert_eq!(menu_shortcut_text("Ctrl+WheelUp"), None);
        assert_eq!(menu_shortcut_text("Alt+WheelDown"), None);
        assert_eq!(menu_shortcut_text("WheelUp"), None);
        assert_eq!(menu_shortcut_text("Alt+MouseLeft"), None);
        assert_eq!(menu_shortcut_text("MouseRight"), None);
        assert_eq!(menu_shortcut_text("not a chord"), None);
    }

    #[test]
    fn menu_shortcut_text_emits_keystrokes_nsh_accepts() {
        let cases = [
            ("Ctrl+K", "ctrl+k"),
            ("ctrl+shift+c", "ctrl+shift+c"),
            ("F11", "f11"),
            ("Ctrl+0", "ctrl+0"),
            ("Space", "space"),
            ("Delete", "delete"),
            ("Tab", "tab"),
            ("+", "plus"),
            ("Ctrl++", "ctrl+plus"),
            ("*", "shift+8"),
            ("?", "shift+/"),
            ("Shift+?", "shift+/"),
            ("Ctrl+Shift+?", "ctrl+shift+/"),
            ("Alt+Up", "alt+up"),
            ("Cmd+Shift+T", "shift+cmd+t"),
        ];
        for (input, expected) in cases {
            let text = menu_shortcut_text(input)
                .unwrap_or_else(|| panic!("no menu keystroke for {input:?}"));
            assert_eq!(text, expected, "input {input:?}");
            assert!(
                nsh_core::desktop::Shortcut::parse(&text, false).is_ok(),
                "NSH rejects {text:?} (from {input:?})"
            );
        }
    }

    #[test]
    fn every_default_hotkey_chord_formats_to_a_valid_menu_keystroke() {
        let config = siv_core::hotkeys::model::default_hotkey_config_file();
        for binding in &config.bindings {
            for keys in &binding.keys {
                if let Some(text) = menu_shortcut_text(keys) {
                    assert!(
                        nsh_core::desktop::Shortcut::parse(&text, false).is_ok(),
                        "{} chord {keys:?} -> {text:?} is rejected by NSH",
                        binding.action_id
                    );
                }
            }
        }
    }
}
