// SPDX-License-Identifier: GPL-3.0-only
//! Slider: a labelled horizontal slider with a formatted current value,
//! built on nsh_base::slider (pointer drag, keyboard arrows, Home/End,
//! Page Up/Down and screen-reader increment).

use nsh_base::{SliderValue, slider as base_slider};
use nsh_core::prelude::*;

use crate::motion;
use crate::theme::tokens;

/// A labelled slider row from min to max by step. format renders the value
/// shown at the end of the row (for example |v| format!("{v:.0}%")).
pub fn slider(
    label: impl IntoReactive<SharedString>,
    value: impl IntoReactive<f64>,
    min: f64,
    max: f64,
    step: f64,
    format: fn(f64) -> String,
    disabled: impl IntoReactive<bool>,
    on_change: impl Fn(f64) + 'static,
) -> impl IntoElement {
    let label_p = Prop::<SharedString>::from(label.into_reactive());
    let value_p = Prop::<f64>::from(value.into_reactive());
    let disabled_p = Prop::<bool>::from(disabled.into_reactive());
    let control = base_slider()
        .min(min)
        .max(max)
        .step(step)
        .disabled(move || disabled_p.get())
        .value(move || Some(SliderValue::from(value_p.get())))
        .on_change(move |next: &SliderValue| on_change(next.start()))
        .accessibility_label(move || label_p.get())
        .flex_1()
        .flex_row()
        .items_center()
        .gap_2()
        .min_h(px(24.0))
        .disabled_style(|s| s.opacity(0.5))
        .track_style(|s| {
            s.flex_1()
                .min_w(px(48.0))
                .h(px(20.0))
                .flex_row()
                .items_center()
                .justify_center()
        })
        .indicator_style(|s| {
            s.h(px(4.0))
                .rounded_full()
                .bg(move || tokens().muted)
                .border_1()
                .border_color(move || tokens().border)
        })
        .range_style(move |s| {
            s.h_full()
                .rounded_full()
                .bg(move || tokens().primary)
                .transition_colors()
                .duration(motion::INSTANT)
                .ease_out()
        })
        .thumb_style(|s| {
            s.size(px(14.0))
                .rounded_full()
                .bg(move || tokens().primary)
                .border_2()
                .border_color(move || tokens().card)
                .shadow_sm()
                .transition_transform()
                .duration(motion::FAST)
                .ease_bezier(0.22, 1.0, 0.36, 1.0)
        })
        .thumb_class(
            "hover:scale-110 active:scale-105 focus-visible:ring-2 focus-visible:ring-ring",
        )
        .child(
            text(move || format(value_p.get()))
                .text_xs()
                .text_color(move || tokens().muted_foreground)
                .tabular_nums()
                .min_w(px(40.0))
                .text_right()
                .flex_shrink_0(),
        );
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .w_full()
        .child(
            text(move || label_p.get())
                .text_sm()
                .text_color(move || tokens().foreground)
                .flex_shrink_0(),
        )
        .child(control)
}
