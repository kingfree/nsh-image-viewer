// SPDX-License-Identifier: GPL-3.0-only
//! Tabs: a segmented control (horizontal) and the settings sidebar list
//! (vertical), built on nsh_base::tabs / nsh_base::tab. The selection
//! indicator is one view that slides natively to the chosen tab (spring,
//! instant under reduced motion); arrow keys, Home / End and the tablist
//! roles come from nsh_base.

use nsh_base::{tab, tabs as base_tabs};
use nsh_core::geometry::Axis;
use nsh_core::prelude::*;

use crate::motion;
use crate::theme::tokens;

/// A segmented control: one rounded track with a single sliding selection
/// fill. options are (id, label) pairs; the caller owns which id is selected
/// and shows the matching panel.
pub fn tabs<T: Clone + PartialEq + 'static>(
    options: Vec<(T, SharedString)>,
    selected: impl IntoReactive<T>,
    on_change: impl Fn(T) + 'static,
    accessibility_label: &'static str,
) -> impl IntoElement {
    let selected = Prop::<T>::from(selected.into_reactive());
    let on_change = std::rc::Rc::new(on_change);
    let mut list = base_tabs()
        .orientation(Axis::Horizontal)
        .accessibility_label(accessibility_label)
        .flex_row()
        .self_start()
        .flex_shrink_0()
        .gap_1()
        .p_1()
        .rounded(px(tokens().radius_lg))
        .border_1()
        .border_color(move || tokens().border)
        .bg(move || tokens().muted)
        .indicator_style(|s| {
            s.top(px(4.0))
                .bottom(px(4.0))
                .rounded(px(tokens().radius_sm))
                .bg(move || tokens().card)
                .shadow_sm()
        });
    for (id, label) in options {
        let sel = selected;
        let change = on_change.clone();
        let id_for_press = id.clone();
        let id_for_sel = id.clone();
        let id_for_text = id.clone();
        let item = tab()
            .selected(move || sel.get() == id_for_sel)
            .on_press(move |_: &()| change(id_for_press.clone()))
            .flex_row()
            .items_center()
            .justify_center()
            .min_h(px(24.0))
            .px_3()
            .rounded(px(tokens().radius_sm))
            .focus_visible(|s| {
                s.outline(px(2.0))
                    .outline_color(move || tokens().ring)
                    .outline_offset(px(2.0))
            })
            .transition_colors()
            .duration(motion::FAST)
            .ease_out()
            .child(
                text(move || label.clone())
                    .text_sm()
                    .whitespace_nowrap()
                    .text_color(move || {
                        if sel.get() == id_for_text {
                            tokens().foreground
                        } else {
                            tokens().muted_foreground
                        }
                    }),
            );
        list = list.child(item);
    }
    list
}

/// A vertical list of tabs for a settings sidebar: rows stacked in one
/// column with a tinted sliding selection fill. Arrow Up / Down, Home / End
/// and the tablist roles come from nsh_base.
pub fn vertical_tabs<T: Clone + PartialEq + 'static>(
    options: Vec<(T, SharedString)>,
    selected: impl IntoReactive<T>,
    on_change: impl Fn(T) + 'static,
    accessibility_label: &'static str,
) -> impl IntoElement {
    let selected = Prop::<T>::from(selected.into_reactive());
    let on_change = std::rc::Rc::new(on_change);
    let mut list = base_tabs()
        .orientation(Axis::Vertical)
        .accessibility_label(accessibility_label)
        .flex_col()
        .w_full()
        .gap(px(2.0))
        .p_1()
        .indicator_style(|s| {
            s.left(px(4.0))
                .right(px(4.0))
                .rounded(px(tokens().radius_sm))
                .bg(move || tokens().accent_2.opacity(0.16))
                .border_1()
                .border_color(move || tokens().accent_2.opacity(0.35))
        });
    for (id, label) in options {
        let sel = selected;
        let change = on_change.clone();
        let id_for_press = id.clone();
        let id_for_sel = id.clone();
        let id_for_text = id.clone();
        let item = tab()
            .selected(move || sel.get() == id_for_sel)
            .on_press(move |_: &()| change(id_for_press.clone()))
            .flex_row()
            .items_center()
            .justify_start()
            .w_full()
            .min_h(px(32.0))
            .px_3()
            .py_1()
            .rounded(px(tokens().radius_sm))
            .focus_visible(|s| {
                s.outline(px(2.0))
                    .outline_color(move || tokens().ring)
                    .outline_offset(px(2.0))
            })
            .transition_colors()
            .duration(motion::FAST)
            .ease_out()
            .child(
                text(move || label.clone())
                    .text_sm()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_color(move || {
                        if sel.get() == id_for_text {
                            tokens().foreground
                        } else {
                            tokens().muted_foreground
                        }
                    }),
            );
        list = list.child(item);
    }
    list
}
