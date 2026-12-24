// SPDX-License-Identifier: GPL-3.0-only
//! Select and Combobox: themed wrappers over nsh_base::select and
//! nsh_base::combobox (keyboard, typeahead, popup placement and dismissal
//! stay in nsh_base; the surface, trigger and item look are the viewer's).

use nsh_base::{
    ComboboxElement, SelectElement, SelectEntry, SelectItem, SelectValue,
    combobox as base_combobox, select as base_select,
};
use nsh_core::element::StyleRefinement;
use nsh_core::prelude::*;

use crate::ControlSize;
use crate::motion;
use crate::primitives::popup_surface;
use crate::theme::tokens;

/// Classes for the list rows of a select / combobox. Base draws the rows, so
/// their states are reached by class names that read theme tokens.
const ITEM_CLASS: &str = "rounded-sm px-2 py-1.5 text-sm text-popover-foreground focus:bg-accent focus:text-accent-foreground selected:bg-accent selected:font-medium disabled:opacity-40";

/// A single-choice select. items are value/title pairs; value is the chosen
/// value or None; the trigger shows the chosen title or the placeholder.
pub fn select(
    items: Vec<SelectItem>,
    value: impl IntoReactive<Option<SharedString>>,
    placeholder: impl IntoReactive<SharedString>,
    accessible_label: impl IntoReactive<SharedString>,
    size: ControlSize,
    on_change: impl Fn(Option<SharedString>) + 'static,
) -> SelectElement {
    let value_p = Prop::<Option<SharedString>>::from(value.into_reactive());
    let placeholder_p = Prop::<SharedString>::from(placeholder.into_reactive());
    let label_p = Prop::<SharedString>::from(accessible_label.into_reactive());
    let titles: Vec<(String, String)> = items
        .iter()
        .map(|item| (item.value.to_string(), item.title.to_string()))
        .collect();
    let h = size.height();
    let (pad_x, radius) = match size {
        ControlSize::Small => (8.0, tokens().radius_sm),
        ControlSize::Medium => (12.0, tokens().radius),
    };
    let trigger = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(h))
        .px(px(pad_x))
        .py(px(4.0))
        .rounded(px(radius))
        .border_1()
        .border_color(move || tokens().input)
        .bg(move || tokens().card)
        .hover(|s| s.border_color(move || tokens().ring.opacity(0.6)))
        .focus(|s| {
            s.border_color(move || tokens().ring)
                .outline(px(2.0))
                .outline_color(move || tokens().ring.opacity(0.35))
                .outline_offset(px(0.0))
        })
        .disabled_style(|s| s.opacity(0.5))
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .child(
            text(move || match value_p.get() {
                Some(v) => titles
                    .iter()
                    .find(|(val, _)| val.as_str() == v.as_ref())
                    .map(|(_, title)| title.clone())
                    .unwrap_or_else(|| v.to_string()),
                None => placeholder_p.get().to_string(),
            })
            .flex_1()
            .min_w(px(0.0))
            .number_of_lines(1)
            .truncate()
            .text_color(move || {
                if value_p.get().is_some() {
                    tokens().foreground
                } else {
                    tokens().muted_foreground
                }
            }),
        )
        .child(
            text("▾")
                .text_xs()
                .text_color(move || tokens().muted_foreground)
                .flex_shrink_0()
                .select_none(),
        );
    let trigger = match size {
        ControlSize::Small => trigger.text_xs(),
        ControlSize::Medium => trigger.text_sm(),
    };
    let el = base_select()
        .items(items)
        .value(move || SelectValue::from(value_p.get()))
        .on_change(move |next: &Option<SharedString>| on_change(next.clone()))
        .accessibility_label(move || label_p.get())
        .offset(px(4.0))
        .popup_style(|s| motion::popup(popup_surface(s)))
        .popup_starting_style(motion::popup_enter)
        .popup_ending_style(motion::popup_exit)
        .item_class(ITEM_CLASS)
        .render_item(|item: &SelectEntry| text(item.title.clone()).text_sm())
        .trigger(trigger);
    el
}

/// A combobox: an editable field that filters its items; with
/// .multiple(true) on the result it picks several. value is the chosen
/// values (empty for none).
pub fn combobox(
    items: Vec<SelectItem>,
    value: impl IntoReactive<Vec<SharedString>>,
    placeholder: impl IntoReactive<SharedString>,
    accessible_label: impl IntoReactive<SharedString>,
    size: ControlSize,
    on_change: impl Fn(Vec<SharedString>) + 'static,
) -> ComboboxElement {
    let value_p = Prop::<Vec<SharedString>>::from(value.into_reactive());
    let placeholder_p = Prop::<SharedString>::from(placeholder.into_reactive());
    let label_p = Prop::<SharedString>::from(accessible_label.into_reactive());
    let h = size.height();
    let (pad_x, radius) = match size {
        ControlSize::Small => (8.0, tokens().radius_sm),
        ControlSize::Medium => (12.0, tokens().radius),
    };
    base_combobox()
        .items(items)
        .value(move || Some(value_p.get()))
        .placeholder(move || Some(placeholder_p.get()))
        .accessibility_label(move || label_p.get())
        .on_change(move |next: &Vec<SharedString>| on_change(next.clone()))
        .cleanable(true)
        .offset(px(4.0))
        .popup_style(|s| motion::popup(popup_surface(s)))
        .popup_starting_style(motion::popup_enter)
        .popup_ending_style(motion::popup_exit)
        .item_class(ITEM_CLASS)
        .render_item(|item: &SelectEntry| text(item.title.clone()).text_sm())
        .input_style(move |s: StyleRefinement| {
            let s = s
                .min_h(px(h))
                .px(px(pad_x))
                .py(px(4.0))
                .rounded(px(radius))
                .border_1()
                .border_color(move || tokens().input)
                .bg(move || tokens().card)
                .text_color(move || tokens().foreground)
                .placeholder_color(move || tokens().muted_foreground)
                .caret_color(move || tokens().primary)
                .selection_color(move || tokens().selection)
                .transition_colors()
                .duration(motion::INSTANT)
                .ease_out();
            match size {
                ControlSize::Small => s.text_xs(),
                ControlSize::Medium => s.text_sm(),
            }
        })
        .input_class("focus:border-ring disabled:opacity-50")
}
