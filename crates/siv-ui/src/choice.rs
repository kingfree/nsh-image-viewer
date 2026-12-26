// SPDX-License-Identifier: GPL-3.0-only
//! Choice controls for settings pickers: selectable chips, swatch rows,
//! option cards, font rows and colour dots, built on `nsh_base::button` with
//! theme tokens. Used by the Appearance tab (theme, accent, color style,
//! window material, font family and size presets) and reusable elsewhere.

use nsh_base::{ButtonElement, button as base_button};
use nsh_core::prelude::*;

use crate::motion;
use crate::theme::tokens;

/// A small round colour swatch (14 pt) with a hairline ring.
pub fn color_dot(color: impl IntoReactive<Hsla>) -> impl IntoElement {
    let color_p = Prop::<Hsla>::from(color.into_reactive());
    view()
        .size(px(14.0))
        .flex_shrink_0()
        .rounded_full()
        .border_1()
        .border_color(move || tokens().border)
        .bg(move || AdaptiveColor::from(color_p.get()))
}

fn check_mark(selected: Prop<bool>) -> impl IntoElement {
    when(
        move || selected.get(),
        move || {
            text("✓")
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || tokens().primary)
                .flex_shrink_0()
                .select_none()
        },
    )
}

fn chip_surface(b: ButtonElement, selected: Prop<bool>) -> ButtonElement {
    motion::hover_colors(
        b.min_h(px(30.0))
            .flex_row()
            .items_center()
            .gap_2()
            .px(px(10.0))
            .py(px(2.0))
            .rounded(px(tokens().radius))
            .border_1()
            .border_color(move || {
                if selected.get() {
                    tokens().primary
                } else {
                    tokens().border
                }
            })
            .bg(move || {
                if selected.get() {
                    tokens().accent
                } else {
                    tokens().card
                }
            })
            .hover(move |s| {
                s.bg(move || {
                    if selected.get() {
                        tokens().accent
                    } else {
                        tokens().muted
                    }
                })
            })
            .active(move |s| s.bg(move || tokens().muted).scale(motion::PRESS_SCALE))
            .focus_visible(|s| {
                s.outline(px(2.0))
                    .outline_color(move || tokens().ring)
                    .outline_offset(px(2.0))
            })
            .disabled_style(|s| s.opacity(0.45))
            .text_color(move || {
                if selected.get() {
                    tokens().foreground
                } else {
                    tokens().muted_foreground
                }
            }),
    )
}

/// A compact selectable chip (theme, window material, font family and size
/// presets): card fill with a hairline border at rest; the selected chip gets
/// the accent wash, a primary border and foreground text.
pub fn choice_chip(
    label: impl IntoReactive<SharedString>,
    selected: impl IntoReactive<bool>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let label_p = Prop::<SharedString>::from(label.into_reactive());
    let sel = Prop::<bool>::from(selected.into_reactive());
    let b = chip_surface(
        base_button().on_press(on_press).selected(move || sel.get()),
        sel,
    );
    b.child(
        text(move || label_p.get())
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .text_color(move || {
                if sel.get() {
                    tokens().foreground
                } else {
                    tokens().muted_foreground
                }
            }),
    )
}

/// A full-width selectable row with a leading colour dot, a label, a trailing
/// value (hex code or hint) and a check mark when selected (accent choices).
pub fn swatch_chip(
    dot_color: impl IntoReactive<Hsla>,
    label: impl IntoReactive<SharedString>,
    trailing: impl IntoReactive<SharedString>,
    selected: impl IntoReactive<bool>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let label_p = Prop::<SharedString>::from(label.into_reactive());
    let trailing_p = Prop::<SharedString>::from(trailing.into_reactive());
    let sel = Prop::<bool>::from(selected.into_reactive());
    let b = chip_surface(
        base_button().on_press(on_press).selected(move || sel.get()),
        sel,
    );
    b.child(color_dot(dot_color))
        .child(
            text(move || label_p.get())
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .flex_1()
                .min_w(px(0.0))
                .number_of_lines(1)
                .truncate()
                .text_color(move || {
                    if sel.get() {
                        tokens().foreground
                    } else {
                        tokens().muted_foreground
                    }
                }),
        )
        .child(
            text(move || trailing_p.get())
                .text_xs()
                .text_color(move || tokens().muted_foreground)
                .tabular_nums()
                .flex_shrink_0(),
        )
        .child(check_mark(sel))
}

/// A selectable card with a three-dot palette preview, a title, a description
/// line and a trailing check mark when selected (color styles).
pub fn option_card(
    title: impl IntoReactive<SharedString>,
    description: impl IntoReactive<SharedString>,
    swatches: [AdaptiveColor; 3],
    selected: impl IntoReactive<bool>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let title_p = Prop::<SharedString>::from(title.into_reactive());
    let desc_p = Prop::<SharedString>::from(description.into_reactive());
    let sel = Prop::<bool>::from(selected.into_reactive());
    let dot = |color: AdaptiveColor| {
        view()
            .size(px(10.0))
            .flex_shrink_0()
            .rounded_full()
            .border_1()
            .border_color(move || tokens().border)
            .bg(move || color)
    };
    let preview = view()
        .flex_row()
        .items_center()
        .gap(px(3.0))
        .flex_shrink_0()
        .child(dot(swatches[0]))
        .child(dot(swatches[1]))
        .child(dot(swatches[2]));
    motion::hover_colors(
        base_button()
            .on_press(on_press)
            .selected(move || sel.get())
            .w_full()
            .flex_row()
            .items_center()
            .gap_3()
            .min_h(px(44.0))
            .px_3()
            .py_2()
            .rounded(px(tokens().radius_lg))
            .border_1()
            .border_color(move || {
                if sel.get() {
                    tokens().primary
                } else {
                    tokens().border
                }
            })
            .bg(move || {
                if sel.get() {
                    tokens().accent
                } else {
                    tokens().card
                }
            })
            .hover(move |s| {
                s.bg(move || {
                    if sel.get() {
                        tokens().accent
                    } else {
                        tokens().muted
                    }
                })
            })
            .active(|s| s.bg(move || tokens().muted).scale(motion::PRESS_SCALE))
            .focus_visible(|s| {
                s.outline(px(2.0))
                    .outline_color(move || tokens().ring)
                    .outline_offset(px(2.0))
            })
            .disabled_style(|s| s.opacity(0.45)),
    )
    .child(preview)
    .child(
        view()
            .flex_col()
            .gap(px(2.0))
            .flex_1()
            .min_w(px(0.0))
            .child(
                text(move || title_p.get())
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || tokens().foreground),
            )
            .child(
                text(move || desc_p.get())
                    .text_xs()
                    .text_color(move || tokens().muted_foreground),
            ),
    )
    .child(check_mark(sel))
}

/// A row in the installed-fonts list: the family name set in that family,
/// a trailing "Aa 中文" specimen and a check mark when selected. Hover and
/// selected states follow the list-row conventions (inset focus ring).
pub fn font_row(
    family: impl IntoReactive<SharedString>,
    selected: impl IntoReactive<bool>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let family_p = Prop::<SharedString>::from(family.into_reactive());
    let sel = Prop::<bool>::from(selected.into_reactive());
    motion::hover_colors(
        base_button()
            .on_press(on_press)
            .selected(move || sel.get())
            .w_full()
            .flex_row()
            .items_center()
            .gap_2()
            .min_h(px(28.0))
            .px_2()
            .py_1()
            .rounded(px(tokens().radius_sm))
            .bg(move || {
                if sel.get() {
                    tokens().accent
                } else {
                    AdaptiveColor::TRANSPARENT
                }
            })
            .hover(|s| s.bg(move || tokens().muted))
            .active(|s| s.bg(move || tokens().accent))
            .focus_visible(|s| {
                s.outline(px(2.0))
                    .outline_color(move || tokens().ring)
                    .outline_offset(px(-2.0))
            })
            .text_color(move || tokens().foreground),
    )
    .child(
        text(move || family_p.get())
            .font_family(move || family_p.get())
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .flex_1()
            .min_w(px(0.0))
            .number_of_lines(1)
            .truncate()
            .text_color(move || tokens().foreground),
    )
    .child(
        text("Aa 中文")
            .font_family(move || family_p.get())
            .text_xs()
            .text_color(move || tokens().muted_foreground)
            .flex_shrink_0(),
    )
    .child(check_mark(sel))
}