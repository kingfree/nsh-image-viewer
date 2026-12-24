// SPDX-License-Identifier: GPL-3.0-only
//! The ten-tab settings panel, built from `siv_ui` controls and bound to the
//! app state / `ViewerCore` commands (port of upstream `src/ui/settings/*`).
//!
//! Every tab is mounted once inside `siv_ui::settings_panel` and hidden with
//! `style_when` when another tab is selected, so scroll position and drafts
//! survive tab switches. Mutations go through `AppState::update_settings`
//! (queues the background YAML saver) or `ViewerCommand`s; no I/O runs on the
//! engine thread.

pub mod about;
pub mod appearance;
pub mod context_menu;
pub mod hotkeys;
pub mod language;
pub mod library;
pub mod music;
pub mod slideshow;
pub mod system;
pub mod viewing;

use nsh_core::prelude::*;
use siv_ui::prelude::*;

use crate::i18n::tr;
use crate::state::AppState;

/// The ten settings tabs, in sidebar order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsTab {
    Library,
    Display,
    Slideshow,
    Music,
    Appearance,
    Hotkeys,
    ContextMenu,
    Language,
    System,
    About,
}

/// Strips a leading emoji / symbol glyph from an upstream label
/// ("📁 Pick" -> "Pick"); the design system avoids emoji-presentation glyphs.
pub fn clean(locale: &Signal<&'static str>, key: &str) -> String {
    crate::context_menu::plain_label(&tr(locale, key))
}

/// The settings panel modal (mounted in `when(settings_open, ..)`).
pub fn settings_panel_view(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let locale = state.locale;
    let _ = locale.get(); // resolve tab labels for the locale active at open
    let tabs = vec![
        (SettingsTab::Library, SharedString::from(tr(&locale, "settings_tab.library"))),
        (SettingsTab::Display, SharedString::from(tr(&locale, "settings_tab.viewing"))),
        (SettingsTab::Slideshow, SharedString::from(tr(&locale, "settings_tab.slideshow"))),
        (SettingsTab::Music, SharedString::from(tr(&locale, "settings_tab.music"))),
        (SettingsTab::Appearance, SharedString::from(tr(&locale, "settings_tab.appearance"))),
        (SettingsTab::Hotkeys, SharedString::from(tr(&locale, "settings_tab.hotkeys"))),
        (SettingsTab::ContextMenu, SharedString::from(tr(&locale, "settings_tab.context_menu"))),
        (SettingsTab::Language, SharedString::from(tr(&locale, "settings_tab.language"))),
        (SettingsTab::System, SharedString::from(tr(&locale, "settings_tab.system"))),
        (SettingsTab::About, SharedString::from(tr(&locale, "settings_tab.about"))),
    ];

    let s_title = state.clone();
    let s_close = state.clone();
    let s_select = state.clone();
    let s_capture = state.clone();
    let s_tab = state.clone();

    let content = view()
        .flex_col()
        .gap_4()
        // While the Hotkeys tab waits for a chord, key events inside the
        // dialog layer are routed to the capture instead of the focused
        // control (the root view's capture handler may not see modal keys).
        .capture_keys(KeyCapture::All)
        .on_key_down(move |event: &KeyEvent| {
            s_capture.capture_hotkey_event(event);
        })
        .child(tab_slot(s_tab.clone(), SettingsTab::Library, library::library_tab(state.clone())))
        .child(tab_slot(s_tab.clone(), SettingsTab::Display, viewing::display_tab(state.clone())))
        .child(tab_slot(s_tab.clone(), SettingsTab::Slideshow, slideshow::slideshow_tab(state.clone())))
        .child(tab_slot(s_tab.clone(), SettingsTab::Music, music::music_tab(state.clone())))
        .child(tab_slot(s_tab.clone(), SettingsTab::Appearance, appearance::appearance_tab(state.clone())))
        .child(tab_slot(s_tab.clone(), SettingsTab::Hotkeys, hotkeys::hotkeys_tab(state.clone())))
        .child(tab_slot(s_tab.clone(), SettingsTab::ContextMenu, context_menu::context_menu_tab(state.clone())))
        .child(tab_slot(s_tab.clone(), SettingsTab::Language, language::language_tab(state.clone())))
        .child(tab_slot(s_tab.clone(), SettingsTab::System, system::system_tab(state.clone())))
        .child(tab_slot(s_tab.clone(), SettingsTab::About, about::about_tab(state.clone())));

    settings_panel(
        move || tr(&s_title.locale, "settings.title"),
        tabs,
        move || s.select_tab_value(),
        move |tab| s_select.select_tab(tab),
        move || s_close.close_settings(),
        content,
    )
}

fn tab_slot(state: AppState, tab: SettingsTab, child: impl IntoElement + 'static) -> impl IntoElement + 'static {
    let s = state.clone();
    view()
        .flex_col()
        .gap_4()
        .style_when(move || s.settings_tab.get() != tab, |style| style.hidden())
        .child(child)
}

impl AppState {
    fn select_tab_value(&self) -> SettingsTab {
        self.settings_tab.get()
    }

    /// Switches the visible settings tab.
    pub fn select_tab(&self, tab: SettingsTab) {
        self.settings_tab.set(tab);
        if self.hotkey_capture.get_untracked().is_some() && tab != SettingsTab::Hotkeys {
            self.hotkey_capture.set(None);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn finished_tabs_do_not_show_the_stale_seam_note() {
        // Metadata, audio, wallpaper, print, file ops and associations are wired
        // to siv-extras; the Language / About tabs must not claim they are seams.
        for source in [include_str!("language.rs"), include_str!("about.rs")] {
            assert!(!source.contains("seam_note"));
            assert!(!source.contains("meta.seam_generic"));
        }
    }
}
