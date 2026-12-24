// SPDX-License-Identifier: GPL-3.0-only
//! List and tree rows: compact 28 pt rows with a full-width hover wash, a
//! persistent selected fill and an inset focus ring (so a scrolling,
//! clipping ancestor never hides keyboard focus). Built on nsh_base::button
//! for the rows and nsh_base::icon_button-like ghost buttons for the tree
//! twisties.

use nsh_base::{ButtonElement, button as base_button};
use nsh_core::prelude::*;

use crate::button::{ButtonVariant, icon_button};
use crate::motion;
use crate::theme::tokens;

/// Indentation per tree level, in points (one spacing step times four).
pub const TREE_INDENT: f32 = 16.0;
/// Height of a list or tree row in points.
pub const ROW_HEIGHT: f32 = 28.0;

fn row_surface<T: Styled + ComponentBuilder>(row: T) -> T {
    motion::hover_colors(
        row.flex_row()
            .items_center()
            .gap_2()
            .min_h(px(ROW_HEIGHT))
            .px_2()
            .py_1()
            .rounded(px(tokens().radius_sm))
            .text_sm()
            .bg(move || AdaptiveColor::TRANSPARENT)
            .hover(|s| s.bg(move || tokens().accent))
            .active(|s| s.bg(move || tokens().muted))
            .focus_visible(|s| {
                s.outline(px(2.0))
                    .outline_color(move || tokens().ring)
                    .outline_offset(px(-2.0))
            })
            .disabled_style(|s| s.opacity(0.45))
            .text_color(move || tokens().foreground),
    )
}

/// A selectable list row (a file in the library list, a place in the
/// sidebar): optional leading glyph, label, full-width hover/selected fill.
pub fn list_row(
    label: impl IntoReactive<SharedString>,
    leading: Option<&'static str>,
    selected: impl IntoReactive<bool>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    list_row_meta(label, None, leading, selected, on_press)
}

/// A list row with a trailing metadata caption (count, shortcut, size).
pub fn list_row_meta(
    label: impl IntoReactive<SharedString>,
    meta: Option<&'static str>,
    leading: Option<&'static str>,
    selected: impl IntoReactive<bool>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let label_p = Prop::<SharedString>::from(label.into_reactive());
    let sel_p = Prop::<bool>::from(selected.into_reactive());
    let row = row_surface(base_button().on_press(on_press))
        .selected(move || sel_p.get())
        .selected_style(|s| s.bg(move || tokens().accent))
        .w_full()
        .child(
            text(leading.unwrap_or(""))
                .text_xs()
                .text_color(move || {
                    if sel_p.get() {
                        tokens().foreground
                    } else {
                        tokens().icon_muted
                    }
                })
                .w(px(16.0))
                .text_center()
                .flex_shrink_0()
                .select_none(),
        )
        .child(
            text(move || label_p.get())
                .flex_1()
                .min_w(px(0.0))
                .number_of_lines(1)
                .whitespace_nowrap(),
        );
    match meta {
        Some(meta) => row.child(
            text(meta)
                .text_xs()
                .text_color(move || tokens().muted_foreground)
                .tabular_nums()
                .flex_shrink_0(),
        ),
        None => row,
    }
}

/// A tree row (directory tree, scene tree): indented by depth levels, a
/// twisty toggles children, and selecting the label row calls on_press.
/// The row is focusable and answers Enter / Space.
pub fn tree_row(
    label: impl IntoReactive<SharedString>,
    depth: usize,
    has_children: bool,
    expanded: bool,
    selected: impl IntoReactive<bool>,
    on_toggle: impl Fn() + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let label_p = Prop::<SharedString>::from(label.into_reactive());
    let sel_p = Prop::<bool>::from(selected.into_reactive());
    let glyph = if expanded { "▾" } else { "▸" };
    let twisty = if has_children {
        Some(icon_button(
            glyph,
            if expanded { "Collapse" } else { "Expand" },
            ButtonVariant::Ghost,
            crate::ControlSize::Small,
            on_toggle,
        ))
    } else {
        None
    };
    let row = row_surface(base_button().on_press(on_press))
        .selected(move || sel_p.get())
        .selected_style(|s| s.bg(move || tokens().accent))
        .flex_1()
        .min_w(px(0.0))
        .child(
            text(move || label_p.get())
                .flex_1()
                .min_w(px(0.0))
                .number_of_lines(1)
                .truncate()
                .whitespace_nowrap(),
        );
    let mut line = view()
        .flex_row()
        .items_center()
        .gap_1()
        .w_full()
        .pl(px(4.0 + depth as f32 * TREE_INDENT));
    if let Some(twisty) = twisty {
        line = line.child(twisty);
    } else {
        line = line.child(view().w(px(24.0)).flex_shrink_0());
    }
    line.child(row)
}
