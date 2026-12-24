// SPDX-License-Identifier: GPL-3.0-only
//! Selection controls: Checkbox (checked / unchecked / indeterminate) and
//! Switch (an immediate on/off setting), built on nsh_base::checkbox and
//! nsh_base::switch.

use nsh_base::{CheckboxElement, SwitchElement, checkbox as base_checkbox, switch as base_switch};
use nsh_core::element::StyleRefinement;
use nsh_core::prelude::*;

use crate::motion;
use crate::theme::tokens;

/// A checkbox with a label and an optional indeterminate state (for a
/// "select all" over a partial selection).
pub fn checkbox(
    checked: impl IntoReactive<bool>,
    label: impl IntoReactive<SharedString>,
    on_change: impl Fn(bool) + 'static,
) -> CheckboxElement {
    checkbox_with_indeterminate(checked, false, label, on_change)
}

/// A checkbox that can also show the indeterminate (mixed) state.
pub fn checkbox_with_indeterminate(
    checked: impl IntoReactive<bool>,
    indeterminate: impl IntoReactive<bool>,
    label: impl IntoReactive<SharedString>,
    on_change: impl Fn(bool) + 'static,
) -> CheckboxElement {
    let checked_p = Prop::<bool>::from(checked.into_reactive());
    let ind_p = Prop::<bool>::from(indeterminate.into_reactive());
    let label_p = Prop::<SharedString>::from(label.into_reactive());
    base_checkbox()
        .checked(move || checked_p.get())
        .indeterminate(move || ind_p.get())
        .on_change(move |next: &bool| on_change(*next))
        .flex_row()
        .items_center()
        .gap_2()
        .min_h(px(24.0))
        .self_start()
        .rounded(px(tokens().radius_sm))
        .focus_visible(|s| {
            s.outline(px(2.0))
                .outline_color(move || tokens().ring)
                .outline_offset(px(2.0))
        })
        .disabled_style(|s| s.opacity(0.5))
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .indicator_style(|s| {
            let s = s
                .size(px(16.0))
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_center()
                .rounded(px(tokens().radius_sm))
                .border_1()
                .border_color(move || tokens().input)
                .bg(move || tokens().card)
                .checked(|s| {
                    s.bg(move || tokens().primary)
                        .border_color(move || tokens().primary)
                })
                .indeterminate(|s| {
                    s.bg(move || tokens().primary)
                        .border_color(move || tokens().primary)
                })
                .transition_colors()
                .duration(motion::FAST)
                .ease_out();
            s
        })
        .indicator(
            text(move || {
                if ind_p.get() {
                    "–"
                } else if checked_p.get() {
                    "✓"
                } else {
                    ""
                }
            })
            .text_xs()
            .font_weight(FontWeight::BOLD)
            .text_color(move || tokens().primary_foreground)
            .select_none(),
        )
        .child(
            text(move || label_p.get())
                .text_sm()
                .text_color(move || tokens().foreground),
        )
}

/// A switch: a setting that takes effect at once. The track and thumb travel
/// with the press (transform over FAST, soft settle).
pub fn switch(
    checked: impl IntoReactive<bool>,
    label: impl IntoReactive<SharedString>,
    on_change: impl Fn(bool) + 'static,
) -> SwitchElement {
    let checked_p = Prop::<bool>::from(checked.into_reactive());
    let label_p = Prop::<SharedString>::from(label.into_reactive());
    let track = move |s: StyleRefinement| {
        s.w(px(36.0))
            .h(px(20.0))
            .p(px(2.0))
            .flex_shrink_0()
            .rounded_full()
            .bg(move || tokens().muted)
            .border_1()
            .border_color(move || tokens().border)
            .checked(move |s| {
                s.bg(move || tokens().primary)
                    .border_color(move || tokens().primary)
            })
            .transition_colors()
            .duration(motion::FAST)
            .ease_out()
    };
    let thumb = move |s: StyleRefinement| {
        s.size(px(14.0))
            .rounded_full()
            .bg(move || tokens().background)
            .shadow_sm()
            .checked(move |s| s.translate_x(px(16.0)))
            .transition_transform()
            .duration(motion::FAST)
            .ease_bezier(0.22, 1.0, 0.36, 1.0)
    };
    base_switch()
        .checked(move || checked_p.get())
        .on_change(move |next: &bool| on_change(*next))
        .flex_row()
        .items_center()
        .gap_2()
        .min_h(px(24.0))
        .self_start()
        .rounded_full()
        .focus_visible(|s| {
            s.outline(px(2.0))
                .outline_color(move || tokens().ring)
                .outline_offset(px(2.0))
        })
        .disabled_style(|s| s.opacity(0.5))
        .track_style(track)
        .thumb_style(thumb)
        .child(
            text(move || label_p.get())
                .text_sm()
                .text_color(move || tokens().foreground),
        )
}
