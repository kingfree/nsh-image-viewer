// SPDX-License-Identifier: GPL-3.0-only
//! Text fields and the numeric stepper: styled text inputs on nsh_core's
//! input() and a NumberInput on nsh_base::number_input.

use nsh_base::{NumberInputElement, number_input as base_number_input};
use nsh_core::element::{StyleRefinement, input};
use nsh_core::prelude::*;

use crate::ControlSize;
use crate::motion;
use crate::theme::tokens;

fn field_frame(size: ControlSize) -> (f32, f32, f32) {
    let radius = match size {
        ControlSize::Small => tokens().radius_sm,
        ControlSize::Medium => tokens().radius,
    };
    let pad_x = match size {
        ControlSize::Small => 8.0,
        ControlSize::Medium => 12.0,
    };
    (size.height(), pad_x, radius)
}

/// A controlled single-line text field. value is the current text; every
/// keystroke is reported through on_change with the new text.
///
/// The result is the raw Input builder: chain .on_submit(..), .disabled(..),
/// .readonly(..), .auto_focus(true), .element_ref(..) and other nsh_core
/// input methods directly. Size, colours, padding and focus ring are already
/// applied.
pub fn text_input(
    value: impl IntoReactive<String>,
    placeholder: impl IntoReactive<SharedString>,
    size: ControlSize,
    on_change: impl Fn(&str) + 'static,
) -> Input {
    let value_p = Prop::<String>::from(value.into_reactive());
    let placeholder_p = Prop::<SharedString>::from(placeholder.into_reactive());
    let (h, pad_x, radius) = field_frame(size);
    let field = input()
        .value(move || value_p.get())
        .placeholder(move || placeholder_p.get().to_string())
        .on_change(move |text: &str| on_change(text))
        .placeholder_color(move || color(tokens().muted_foreground))
        .caret_color(move || color(tokens().primary))
        .selection_color(move || color(tokens().selection))
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(h))
        .px(px(pad_x))
        .py(px(4.0))
        .rounded(px(radius))
        .border_1()
        .border_color(move || tokens().input)
        .bg(move || tokens().card)
        .text_color(move || tokens().foreground)
        .focus(|s| {
            s.border_color(move || tokens().ring)
                .outline(px(2.0))
                .outline_color(move || tokens().ring.opacity(0.35))
                .outline_offset(px(0.0))
        })
        .disabled_style(|s| s.opacity(0.5))
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out();
    match size {
        ControlSize::Small => field.text_xs(),
        ControlSize::Medium => field.text_sm(),
    }
}

/// An uncontrolled single-line text field holding its own text, starting at
/// default_value. Use .element_ref(..) / .on_submit(..) to read it at commit
/// time (a search box, a rename field read on Return).
pub fn text_input_uncontrolled(
    default_value: impl IntoReactive<String>,
    placeholder: impl IntoReactive<SharedString>,
    size: ControlSize,
) -> Input {
    let placeholder_p = Prop::<SharedString>::from(placeholder.into_reactive());
    let (h, pad_x, radius) = field_frame(size);
    let field = input()
        .default_value(default_value)
        .placeholder(move || placeholder_p.get().to_string())
        .placeholder_color(move || color(tokens().muted_foreground))
        .caret_color(move || color(tokens().primary))
        .selection_color(move || color(tokens().selection))
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(h))
        .px(px(pad_x))
        .py(px(4.0))
        .rounded(px(radius))
        .border_1()
        .border_color(move || tokens().input)
        .bg(move || tokens().card)
        .text_color(move || tokens().foreground)
        .focus(|s| {
            s.border_color(move || tokens().ring)
                .outline(px(2.0))
                .outline_color(move || tokens().ring.opacity(0.35))
                .outline_offset(px(0.0))
        })
        .disabled_style(|s| s.opacity(0.5))
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out();
    match size {
        ControlSize::Small => field.text_xs(),
        ControlSize::Medium => field.text_sm(),
    }
}

/// A numeric stepper: a minus button, the number field, a plus button.
/// value is None while the field is empty; min / max clamp what the user
/// types or steps to. The accessible label names the field for screen
/// readers (use the visible setting label).
pub fn number_input(
    accessible_label: impl IntoReactive<SharedString>,
    value: impl IntoReactive<Option<f64>>,
    min: Option<f64>,
    max: Option<f64>,
    step: f64,
    size: ControlSize,
    on_change: impl Fn(Option<f64>) + 'static,
) -> NumberInputElement {
    let label_p = Prop::<SharedString>::from(accessible_label.into_reactive());
    let value_p = Prop::<Option<f64>>::from(value.into_reactive());
    let (h, pad_x, radius) = field_frame(size);
    let button = move |s: StyleRefinement| {
        s.min_w(px(h))
            .min_h(px(h))
            .flex_shrink_0()
            .flex_row()
            .items_center()
            .justify_center()
            .rounded(px(radius))
            .border_1()
            .border_color(move || tokens().border)
            .bg(move || tokens().card)
            .text_color(move || tokens().foreground)
            .transition_colors()
            .duration(motion::INSTANT)
            .ease_out()
    };
    let el = base_number_input()
        .value(move || value_p.get())
        .min(min)
        .max(max)
        .step(step)
        .accessibility_label(move || label_p.get())
        .on_change(move |v: &Option<f64>| on_change(*v))
        .flex_row()
        .items_center()
        .gap_1()
        .min_h(px(h))
        .disabled_style(|s| s.opacity(0.5))
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out();
    let el = el
        .decrement_button_style(button)
        .increment_button_style(button)
        .decrement_button_class("hover:bg-accent active:bg-muted disabled:opacity-40")
        .increment_button_class("hover:bg-accent active:bg-muted disabled:opacity-40");
    let el = el
        .decrement_button(
            text("−")
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .select_none(),
        )
        .increment_button(
            text("+")
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .select_none(),
        );
    let input_style = move |s: StyleRefinement| {
        let s = s
            .flex_1()
            .min_w(px(48.0))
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
    };
    el.input_style(input_style)
        .input_class("focus:border-ring disabled:opacity-50")
}
