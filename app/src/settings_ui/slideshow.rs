// SPDX-License-Identifier: GPL-3.0-only
//! Slideshow settings tab (upstream `src/ui/settings/slideshow.rs`, the
//! auto-advance card): enabled, interval 0.5 s - 1 h, loop vs stop at end,
//! random order. All bindings go through `ViewerCommand::SetSlideshow`.

use nsh_core::prelude::*;
use siv_ui::prelude::*;
use siv_viewer::{SetSlideshow, ViewerCommand};

use crate::i18n::tr;
use crate::state::AppState;

/// The lowest / highest slideshow interval in seconds (upstream 0.5 s - 1 h).
pub const INTERVAL_MIN_SECS: f64 = 0.5;
pub const INTERVAL_MAX_SECS: f64 = 3600.0;

/// Formats the interval shown next to the slider.
pub fn format_interval(seconds: f64) -> String {
    if seconds >= 60.0 {
        let total = seconds.round() as u64;
        format!("{}:{:02}", total / 60, total % 60)
    } else {
        format!("{seconds:.1} s")
    }
}

pub fn slideshow_tab(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let s_enable = state.clone();
    let s_enable_ctl = state.clone();
    let s_interval = state.clone();
    let s_interval_ctl = state.clone();
    let s_loop = state.clone();
    let s_loop_ctl = state.clone();
    let s_random = state.clone();
    let s_random_ctl = state.clone();
    let s_note = state.clone();

    view()
        .flex_col()
        .gap_4()
        .child(settings_section(
            move || tr(&s.locale, "section.slideshow"),
            view()
                .flex_col()
                .gap_2()
                .child(setting_row(
                    move || tr(&s_enable.locale, "label.auto_advance"),
                    switch(
                        move || s_enable.settings.with(|d| d.auto_switch),
                        "",
                        move |on| {
                            s_enable_ctl.update_settings(|d| d.auto_switch = on);
                            s_enable_ctl
                                .send_command(ViewerCommand::SetSlideshow(SetSlideshow::enabled(on)));
                        },
                    )
                    .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "label.auto_advance")))
                    }),
                ))
                .child(slider(
                    move || tr(&s_interval.locale, "label.interval_sec"),
                    move || s_interval.settings.with(|d| d.auto_switch_interval as f64),
                    INTERVAL_MIN_SECS,
                    INTERVAL_MAX_SECS,
                    0.5,
                    format_interval,
                    false,
                    move |v| {
                        let v = v.clamp(INTERVAL_MIN_SECS, INTERVAL_MAX_SECS) as f32;
                        s_interval_ctl.update_settings(|d| d.auto_switch_interval = v);
                        let enabled = s_interval_ctl.settings.with(|d| d.auto_switch);
                        s_interval_ctl.send_command(ViewerCommand::SetSlideshow(SetSlideshow {
                            enabled,
                            interval_secs: Some(v),
                            loop_enabled: Some(s_interval_ctl.slideshow_loop.get_untracked()),
                            random_order: None,
                        }));
                    },
                ))
                .child(setting_row_help(
                    move || tr(&s_loop.locale, "label.loop_slideshow"),
                    move || tr(&s_loop.locale, "hint.loop_slideshow"),
                    switch(
                        move || s_loop.slideshow_loop.get(),
                        "",
                        move |on| {
                            s_loop_ctl.slideshow_loop.set(on);
                            let enabled = s_loop_ctl.settings.with(|d| d.auto_switch);
                            s_loop_ctl.send_command(ViewerCommand::SetSlideshow(SetSlideshow {
                                enabled,
                                interval_secs: None,
                                loop_enabled: Some(on),
                                random_order: None,
                            }));
                        },
                    )
                    .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "label.loop_slideshow")))
                    }),
                ))
                .child(setting_row(
                    move || tr(&s_random.locale, "label.random_slideshow_order"),
                    switch(
                        move || s_random.settings.with(|d| d.random_slideshow_order),
                        "",
                        move |on| {
                            s_random_ctl.update_settings(|d| d.random_slideshow_order = on);
                            let enabled = s_random_ctl.settings.with(|d| d.auto_switch);
                            s_random_ctl.send_command(ViewerCommand::SetSlideshow(SetSlideshow {
                                enabled,
                                interval_secs: None,
                                loop_enabled: None,
                                random_order: Some(on),
                            }));
                        },
                    )
                    .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "label.random_slideshow_order")))
                    }),
                )),
        ))
        .child(caption(move || tr(&s_note.locale, "hint.slideshow")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_format_switches_to_minutes_past_sixty_seconds() {
        assert_eq!(format_interval(0.5), "0.5 s");
        assert_eq!(format_interval(5.0), "5.0 s");
        assert_eq!(format_interval(59.5), "59.5 s");
        assert_eq!(format_interval(60.0), "1:00");
        assert_eq!(format_interval(3600.0), "60:00");
    }
}