// SPDX-License-Identifier: GPL-3.0-only
//! On-screen overlays: the OSD stack drawn over the image (text helpers are
//! in crate::text: osd_text, osd_hint, osd_error), the status bar and the
//! bottom music HUD container.

use nsh_base::{SliderValue, slider as base_slider};
use nsh_core::prelude::*;

use crate::button::{ButtonVariant, icon_button};
use crate::motion;
use crate::theme::tokens;

/// An overlay layer anchored to the bottom-left of the image canvas for OSD
/// lines (file name, zoom, HDR line, errors). It takes no presses, so the
/// canvas below keeps its drag, wheel and selection input.
pub fn osd_layer() -> View {
    view()
        .absolute()
        .left(px(0.0))
        .bottom(px(0.0))
        .p_3()
        .flex_col()
        .items_start()
        .gap_1()
        .pointer_events(PointerEvents::None)
}

/// The bottom status bar strip: status bar background, top hairline, text-xs
/// muted text, 24 pt minimum height, leading and trailing slots.
pub fn status_bar(left: impl IntoElement, right: impl IntoElement) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .w_full()
        .min_h(px(24.0))
        .px_3()
        .py_1()
        .flex_shrink_0()
        .bg(move || tokens().statusbar)
        .border_t_1()
        .border_color(move || tokens().border)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .min_w(px(0.0))
                .child(left),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .child(right),
        )
}

fn clock(seconds: f64) -> String {
    let total = if seconds.is_finite() && seconds > 0.0 {
        seconds.floor() as u64
    } else {
        0
    };
    format!("{}:{:02}", total / 60, total % 60)
}

/// The bottom music HUD: track title, transport controls (previous, rewind,
/// play / pause, forward, next) and a seek bar between the elapsed and total
/// time. Upstream's compact floating bar: 400 pt wide, rounded-lg, translucent
/// hud background with a teal hairline. Position it where the app wants
/// (upstream: bottom centre, 100 pt above the bottom edge).
#[allow(clippy::too_many_arguments)]
pub fn hud(
    title: impl IntoReactive<SharedString>,
    position: impl IntoReactive<f64>,
    duration: impl IntoReactive<f64>,
    playing: impl IntoReactive<bool>,
    on_seek: impl Fn(f64) + 'static,
    on_prev: impl Fn() + 'static,
    on_rewind: impl Fn() + 'static,
    on_toggle_play: impl Fn() + 'static,
    on_forward: impl Fn() + 'static,
    on_next: impl Fn() + 'static,
) -> impl IntoElement {
    let title_p = Prop::<SharedString>::from(title.into_reactive());
    let pos_p = Prop::<f64>::from(position.into_reactive());
    let dur_p = Prop::<f64>::from(duration.into_reactive());
    let playing_p = Prop::<bool>::from(playing.into_reactive());
    let seek_slider = base_slider()
        .min(0.0)
        .max(move || dur_p.get().max(0.0))
        .step(0.1)
        .value(move || {
            Some(SliderValue::from(
                pos_p.get().clamp(0.0, dur_p.get().max(0.0)),
            ))
        })
        .accessibility_label("Seek")
        .on_change(move |next: &SliderValue| on_seek(next.start()))
        .flex_1()
        .flex_row()
        .items_center()
        .track_style(|s| {
            s.flex_1()
                .min_w(px(48.0))
                .h(px(16.0))
                .flex_row()
                .items_center()
                .justify_center()
        })
        .indicator_style(|s| {
            s.h(px(3.0))
                .rounded_full()
                .bg(move || tokens().hud_muted.opacity(0.4))
        })
        .range_style(move |s| {
            s.h_full()
                .rounded_full()
                .bg(move || tokens().accent_2)
                .transition_colors()
                .duration(motion::INSTANT)
                .ease_out()
        })
        .thumb_style(|s| {
            s.size(px(10.0))
                .rounded_full()
                .bg(move || tokens().accent_2)
                .border_2()
                .border_color(move || tokens().hud_bg)
                .transition_transform()
                .duration(motion::FAST)
                .ease_bezier(0.22, 1.0, 0.36, 1.0)
        })
        .thumb_class("hover:scale-110 focus-visible:ring-2 focus-visible:ring-ring");
    let transport = view()
        .flex_row()
        .items_center()
        .gap_0()
        .child(icon_button(
            "|◀",
            "Previous track",
            ButtonVariant::Ghost,
            crate::ControlSize::Small,
            on_prev,
        ))
        .child(icon_button(
            "◀◀",
            "Rewind",
            ButtonVariant::Ghost,
            crate::ControlSize::Small,
            on_rewind,
        ))
        .child(icon_button(
            move || if playing_p.get() { "❚❚" } else { "▶" },
            move || if playing_p.get() { "Pause" } else { "Play" },
            ButtonVariant::Ghost,
            crate::ControlSize::Small,
            on_toggle_play,
        ))
        .child(icon_button(
            "▶▶",
            "Fast forward",
            ButtonVariant::Ghost,
            crate::ControlSize::Small,
            on_forward,
        ))
        .child(icon_button(
            "▶|",
            "Next track",
            ButtonVariant::Ghost,
            crate::ControlSize::Small,
            on_next,
        ));
    view()
        .w(px(400.0))
        .max_w(relative(0.94))
        .flex_col()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(px(tokens().radius_lg))
        .border_1()
        .border_color(move || tokens().accent_2.opacity(0.35))
        .bg(move || tokens().hud_bg)
        .shadow_lg()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    text("♪")
                        .text_xs()
                        .text_color(move || tokens().accent_2)
                        .select_none(),
                )
                .child(
                    text(move || title_p.get())
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(move || tokens().accent_2)
                        .flex_1()
                        .min_w(px(0.0))
                        .number_of_lines(1)
                        .truncate()
                        .whitespace_nowrap(),
                )
                .child(
                    text(move || if playing_p.get() { "Playing" } else { "Paused" })
                        .text_xs()
                        .text_color(move || tokens().hud_muted)
                        .flex_shrink_0(),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(transport)
                .child(
                    text(move || clock(pos_p.get()))
                        .text_xs()
                        .text_color(move || tokens().hud_muted)
                        .tabular_nums()
                        .flex_shrink_0(),
                )
                .child(seek_slider)
                .child(
                    text(move || clock(dur_p.get()))
                        .text_xs()
                        .text_color(move || tokens().hud_muted)
                        .tabular_nums()
                        .flex_shrink_0(),
                ),
        )
}
