// SPDX-License-Identifier: GPL-3.0-only
//! Menus: a data-driven context menu and dropdown menu over nsh_base's
//! context_menu / menu / menu_item / submenu / menu_separator. Items carry
//! an optional icon glyph, label, shortcut text, disabled, danger and checked
//! state, separators and cascading submenus. nsh_base owns placement,
//! keyboard navigation, dismissal and the menu roles.

use std::rc::Rc;

use nsh_base::{
    ContextMenuElement, MenuElement, MenuItemElement, context_menu as base_context_menu,
    menu as base_menu, menu_item, menu_separator, submenu,
};
use nsh_core::element::StyleRefinement;
use nsh_core::prelude::*;

use crate::motion;
use crate::primitives::popup_surface;
use crate::theme::tokens;

/// One command in a menu.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuAction {
    /// Stable id reported to the menu's on_select.
    pub id: SharedString,
    /// Visible label (sentence case).
    pub label: SharedString,
    /// Optional plain-glyph icon shown in the fixed leading slot.
    pub icon: Option<&'static str>,
    /// Shortcut text shown right-aligned (already formatted for the platform,
    /// e.g. from nsh_core's key_label).
    pub shortcut: Option<SharedString>,
    /// Not selectable; dimmed, with no hover response.
    pub disabled: bool,
    /// Destructive command: danger text and a danger wash on hover/focus.
    pub danger: bool,
    /// Some(true) / Some(false) makes it a checkable item; None is a plain item.
    pub checked: Option<bool>,
}

impl MenuAction {
    /// A plain item with id and label.
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            shortcut: None,
            disabled: false,
            danger: false,
            checked: None,
        }
    }
    /// Leading glyph icon.
    pub fn icon(mut self, glyph: &'static str) -> Self {
        self.icon = Some(glyph);
        self
    }
    /// Shortcut text.
    pub fn shortcut(mut self, keys: impl Into<SharedString>) -> Self {
        self.shortcut = Some(keys.into());
        self
    }
    /// Disabled item.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    /// Destructive command.
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }
    /// Checkable item with its state.
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }
}

/// An entry of a menu.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuEntry {
    /// A command.
    Item(MenuAction),
    /// A hairline between groups of commands.
    Separator,
    /// A group under one row: cascades beside the row on desktops (a sheet
    /// in place on phones). The trigger ends in a chevron.
    Submenu {
        /// Trigger row label.
        label: SharedString,
        /// Optional trigger glyph icon.
        icon: Option<&'static str>,
        /// Nested entries.
        items: Vec<MenuEntry>,
    },
}

impl MenuEntry {
    /// A separator entry.
    pub fn separator() -> Self {
        MenuEntry::Separator
    }
}

fn popup_style(s: StyleRefinement) -> StyleRefinement {
    motion::popup(popup_surface(s).min_w(px(200.0)).max_w(px(320.0)))
}

fn row_frame<T: Styled>(row: T) -> T {
    row.flex_row()
        .items_center()
        .gap_2()
        .min_h(px(28.0))
        .px_2()
        .py_1()
        .rounded(px(tokens().radius_sm))
        .text_sm()
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
}

fn row_states<T: Styled + ComponentBuilder>(row: T, danger: bool) -> T {
    let row = row.text_color(move || {
        if danger {
            tokens().danger
        } else {
            tokens().foreground
        }
    });
    let row = if danger {
        row.focus(|s| s.bg(move || tokens().danger.opacity(0.12)))
            .hover(|s| s.bg(move || tokens().danger.opacity(0.12)))
    } else {
        row.focus(|s| s.bg(move || tokens().accent))
            .hover(|s| s.bg(move || tokens().accent))
    };
    row.active(|s| s.bg(move || tokens().muted))
        .disabled_style(|s| s.opacity(0.45))
}

fn row_content(
    icon: Option<&'static str>,
    checked: Option<bool>,
    label: SharedString,
    shortcut: Option<SharedString>,
    trailing_glyph: Option<&'static str>,
    danger: bool,
) -> Vec<AnyElement> {
    let mut cells: Vec<AnyElement> = Vec::with_capacity(4);
    let mark = match checked {
        Some(true) => "✓",
        Some(false) => "",
        None => icon.unwrap_or(""),
    };
    let mark_color = checked.map(|_| tokens().accent_2);
    let mark_el = text(mark)
        .text_xs()
        .w(px(16.0))
        .flex_shrink_0()
        .text_center()
        .select_none();
    let mark_el = match mark_color {
        Some(color) => mark_el.text_color(move || color),
        None => mark_el,
    };
    cells.push(mark_el.into_element());
    cells.push(
        text(label)
            .text_sm()
            .flex_1()
            .min_w(px(0.0))
            .number_of_lines(1)
            .whitespace_nowrap()
            .into_element(),
    );
    if let Some(shortcut) = shortcut {
        cells.push(
            text(shortcut)
                .text_xs()
                .text_color(move || tokens().muted_foreground)
                .tabular_nums()
                .flex_shrink_0()
                .select_none()
                .into_element(),
        );
    }
    if let Some(glyph) = trailing_glyph {
        cells.push(
            text(glyph)
                .text_xs()
                .text_color(move || tokens().muted_foreground)
                .flex_shrink_0()
                .select_none()
                .into_element(),
        );
    }
    let _ = danger;
    cells
}

fn build_entries(entries: Vec<MenuEntry>, on_select: Rc<dyn Fn(SharedString)>) -> Vec<AnyElement> {
    let mut out: Vec<AnyElement> = Vec::with_capacity(entries.len());
    for entry in entries {
        match entry {
            MenuEntry::Separator => {
                out.push(
                    menu_separator()
                        .h(px(1.0))
                        .my_1()
                        .mx_1()
                        .bg(move || tokens().border)
                        .into_element(),
                );
            }
            MenuEntry::Item(action) => {
                let MenuAction {
                    id,
                    label,
                    icon,
                    shortcut,
                    disabled,
                    danger,
                    checked,
                } = action;
                let select = on_select.clone();
                let select_id = id.clone();
                let item: MenuItemElement = row_states(
                    row_frame(menu_item().disabled(disabled).destructive(danger)),
                    danger,
                )
                .checked(checked)
                .on_select(move || select(select_id.clone()));
                let children = row_content(icon, checked, label, shortcut, None, danger);
                out.push(item.children(children).into_element());
            }
            MenuEntry::Submenu { label, icon, items } => {
                let select = on_select.clone();
                let trigger = row_states(row_frame(menu_item()), false);
                let children = row_content(icon, None, label, None, Some("▸"), false);
                let sub = submenu()
                    .trigger(trigger.children(children))
                    .children(build_entries(items, select));
                out.push(sub.into_element());
            }
        }
    }
    out
}

/// A context menu: right-click (desktop), long press (touch), Shift+F10 or
/// the Menu key on the trigger opens it at the pointer. entries are data;
/// choosing an item calls on_select with its id.
pub fn context_menu(
    trigger: impl IntoElement,
    entries: Vec<MenuEntry>,
    on_select: impl Fn(SharedString) + 'static,
) -> ContextMenuElement {
    let on_select: Rc<dyn Fn(SharedString)> = Rc::new(on_select);
    let items = build_entries(entries, on_select);
    base_context_menu()
        .offset(px(4.0))
        .popup_style(popup_style)
        .popup_starting_style(motion::popup_enter)
        .popup_ending_style(motion::popup_exit)
        .trigger(trigger)
        .children(items)
}

/// A dropdown menu opened by pressing its trigger (toolbar overflow, a
/// "More" button). entries are data; choosing an item calls on_select with
/// its id.
pub fn dropdown_menu(
    trigger: impl IntoElement,
    entries: Vec<MenuEntry>,
    on_select: impl Fn(SharedString) + 'static,
) -> MenuElement {
    let on_select: Rc<dyn Fn(SharedString)> = Rc::new(on_select);
    let items = build_entries(entries, on_select);
    base_menu()
        .offset(px(4.0))
        .popup_style(popup_style)
        .popup_starting_style(motion::popup_enter)
        .popup_ending_style(motion::popup_exit)
        .trigger(trigger)
        .children(items)
}
