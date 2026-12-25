// SPDX-License-Identifier: GPL-3.0-only
//! The settings panel shell: a floating modal panel (roomy 820 pt wide so
//! setting rows and every hotkey row — label, chord badges, buttons — fit on
//! one line; title bar with a close button, a 150 pt vertical tab sidebar and
//! a scrollable content column), plus the compact setting row and section
//! helpers the 10 settings pages are built from.
//!
//! Mount it inside when(open, ..) like nsh_base::dialog; leaving it out (or
//! Escape / backdrop press / the close button calling on_close) closes it.

use std::rc::Rc;

use nsh_base::dialog as base_dialog;
use nsh_core::prelude::*;

use crate::button::{ButtonVariant, icon_button};
use crate::motion;
use crate::primitives::scroll_area;
use crate::tabs::vertical_tabs;
use crate::text;
use crate::theme::tokens;

/// Default panel width in points. Wider than upstream's 580 pt so the hotkey
/// rows (label + chord badges + buttons) and the settings rows stay on one line.
pub const SETTINGS_WIDTH: f32 = 820.0;
/// Default panel height in points (fits the ten settings tabs with room to breathe).
pub const SETTINGS_HEIGHT: f32 = 540.0;
/// Width of the tab sidebar in points.
pub const SETTINGS_SIDEBAR_WIDTH: f32 = 150.0;

/// The settings panel: title bar, vertical tab list, scrollable content.
/// tabs are (id, label) pairs; selected is the current tab id; content is
/// the element for the panel (use bindings such as when(move || selected.get() == ..)
/// inside it, or a view that reads the same signal). The panel fills the
/// window with a dim scrim and owns focus until closed.
pub fn settings_panel<T: Clone + PartialEq + 'static>(
    title: impl IntoReactive<SharedString>,
    tabs: Vec<(T, SharedString)>,
    selected: impl IntoReactive<T>,
    on_select: impl Fn(T) + 'static,
    on_close: impl Fn() + 'static,
    content: impl IntoElement + 'static,
) -> impl IntoElement {
    let title_p = Prop::<SharedString>::from(title.into_reactive());
    let selected_p = Prop::<T>::from(selected.into_reactive());
    let on_close: Rc<dyn Fn()> = Rc::new(on_close);
    let dialog_close = {
        let close = on_close.clone();
        move |_e: &()| close()
    };
    let backdrop_close = {
        let close = on_close.clone();
        move || close()
    };
    let close_button = {
        let close = on_close.clone();
        icon_button(
            "✕",
            "Close settings",
            ButtonVariant::Ghost,
            crate::ControlSize::Small,
            move || close(),
        )
    };
    let tab_list = vertical_tabs(tabs, selected_p, on_select, "Settings sections");
    let enter = motion().entering(motion::dialog_in());
    let scrim = motion().entering(motion::fade_in(motion::FAST));
    base_dialog()
        .label(move || title_p.get())
        .on_cancel(dialog_close)
        .child(
            view()
                .absolute()
                .inset(px(0.0))
                .flex_col()
                .items_center()
                .justify_center()
                .p_4()
                .child(
                    view()
                        .absolute()
                        .inset(px(0.0))
                        .bg(move || tokens().overlay)
                        .bind_motion(&scrim)
                        .on_press(backdrop_close),
                )
                .child(
                    view()
                        .style_with(move |s| s.w(px(SETTINGS_WIDTH * font_scale().clamp(1.0, 1.3))))
                        .min_w(px(0.0))
                        .max_w(relative(0.96))
                        .h(px(SETTINGS_HEIGHT))
                        .max_h(relative(0.94))
                        .flex_col()
                        .rounded(px(tokens().radius_xl))
                        .border_1()
                        .border_color(move || tokens().border)
                        .bg(move || tokens().card)
                        .shadow_lg()
                        .overflow_hidden()
                        .bind_motion(&enter)
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .min_h(px(40.0))
                                .px_4()
                                .py_1()
                                .flex_shrink_0()
                                .bg(move || tokens().header)
                                .border_b_1()
                                .border_color(move || tokens().border)
                                .child(
                                    text(move || title_p.get())
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(move || tokens().foreground)
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .number_of_lines(1)
                                        .truncate(),
                                )
                                .child(close_button),
                        )
                        .child(
                            view()
                                .flex_row()
                                .flex_1()
                                .min_h(px(0.0))
                                .child(
                                    view()
                                        .style_with(move |s| {
                                            s.w(px(SETTINGS_SIDEBAR_WIDTH
                                                * font_scale().clamp(1.0, 1.7)))
                                        })
                                        .flex_shrink_0()
                                        .h_full()
                                        .py_2()
                                        .px_1()
                                        .border_r_1()
                                        .border_color(move || tokens().border)
                                        .child(tab_list),
                                )
                                .child(
                                    view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(
                                        scroll_area()
                                            .child(view().p_4().gap_4().flex_col().child(content)),
                                    ),
                                ),
                        ),
                ),
        )
}

/// A settings section: teal eyebrow heading and its controls with a gap.
pub fn settings_section(
    title: impl IntoReactive<SharedString>,
    children: impl IntoElement,
) -> impl IntoElement {
    view()
        .flex_col()
        .gap_2()
        .child(text::section_heading(title))
        .child(children)
}

/// Width of the control column in [`setting_row`] / [`setting_row_help`] (points).
pub const SETTING_CONTROL_COLUMN: f32 = 220.0;

/// One setting row that fills the whole line: label on the left, control in the
/// fixed-width right-aligned column (so listed settings line up in a grid), 32 pt
/// minimum height.
pub fn setting_row(
    title: impl IntoReactive<SharedString>,
    control: impl IntoElement,
) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_x(px(16.0))
        .min_h(px(32.0))
        .w_full()
        .child(
            text(title)
                .text_sm()
                .text_color(move || tokens().foreground)
                .flex_1(),
        )
        .child(
            view()
                .w(px(SETTING_CONTROL_COLUMN))
                .flex_shrink_0()
                .flex_row()
                .justify_end()
                .child(control),
        )
}

/// A setting row with a help note: the setting itself fills one line (label +
/// control as in [`setting_row`]), the note follows on its own full-width line
/// below it.
pub fn setting_row_help(
    title: impl IntoReactive<SharedString>,
    help: impl IntoReactive<SharedString>,
    control: impl IntoElement,
) -> impl IntoElement {
    view()
        .flex_col()
        .gap(px(2.0))
        .w_full()
        .py_1()
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_x(px(16.0))
                .min_h(px(32.0))
                .w_full()
                .child(
                    text(title)
                        .text_sm()
                        .text_color(move || tokens().foreground)
                        .flex_1(),
                )
                .child(
                    view()
                        .w(px(SETTING_CONTROL_COLUMN))
                        .flex_shrink_0()
                        .flex_row()
                        .justify_end()
                        .child(control),
                ),
        )
        .child(
            text(help)
                .text_xs()
                .text_color(move || tokens().muted_foreground)
                .w_full(),
        )
}
