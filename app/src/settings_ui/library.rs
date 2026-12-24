// SPDX-License-Identifier: GPL-3.0-only
//! Library settings tab (upstream `src/ui/settings/library.rs`): folder
//! picker, recursive scan, preload, RAW/PSD+JPEG pair handling, gallery
//! folder behaviour and resume-on-startup.

use siv_core::settings::PairedJpegHandling;
use nsh_core::prelude::*;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::actions::AppAction;
use crate::dialogs::{AlertAction, AlertState};
use crate::i18n::tr;
use crate::settings_ui::clean;
use crate::state::AppState;
use siv_viewer::ViewerCommand;

pub fn library_tab(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let s_folder = state.clone();
    let s_pick = state.clone();
    let s_refresh = state.clone();
    let s_count = state.clone();
    let s_status = state.clone();
    let s_rec = state.clone();
    let s_rec_label = state.clone();
    let s_preload = state.clone();
    let s_raw_label = state.clone();
    let s_raw_help = state.clone();
    let s_raw = state.clone();
    let s_raw_ctl = state.clone();
    let s_psd_label = state.clone();
    let s_psd = state.clone();
    let s_psd_ctl = state.clone();
    let s_hint = state.clone();
    let s_keep = state.clone();
    let s_resume = state.clone();

    view()
        .flex_col()
        .gap_4()
        .child(settings_section(
            move || tr(&s.locale, "section.directory"),
            view()
                .flex_col()
                .gap_3()
                .child(
                    view()
                        .flex_col()
                        .gap_1()
                        .child(caption(move || tr(&s_folder.locale, "library.current_folder")))
                        .child(
                            view()
                                .p_2()
                                .rounded(px(tokens().radius_sm))
                                .bg(move || tokens().muted)
                                .child(
                                    label(move || {
                                        s_folder.folder.get().unwrap_or_else(|| {
                                            tr(&s_folder.locale, "label.no_dir")
                                        })
                                    })
                                    .text_xs()
                                    .text_color(move || tokens().muted_foreground),
                                ),
                        )
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(button(
                                    move || clean(&s_pick.locale, "library.choose_folder"),
                                    ButtonVariant::Secondary,
                                    ControlSize::Small,
                                    move || s_pick.pick_directory(),
                                ))
                                .child(button(
                                    move || clean(&s_refresh.locale, "library.refresh"),
                                    ButtonVariant::Outline,
                                    ControlSize::Small,
                                    move || s_refresh.dispatch(AppAction::RefreshFileList),
                                )),
                        )
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap_x(px(12.0))
                                .gap_y(px(2.0))
                                .child(caption(move || {
                                    let _ = s_count.locale.get();
                                    rust_i18n::t!("library.image_count", count = s_count.total.get())
                                        .into_owned()
                                }))
                                .child(caption(move || {
                                    let _ = s_status.locale.get();
                                    let key = if s_status.scanning.get() || s_status.refresh_scanning.get() {
                                        "library.scanning"
                                    } else if s_status.total.get() == 0 {
                                        "library.scan_no_directory"
                                    } else {
                                        "library.scan_idle"
                                    };
                                    tr(&s_status.locale, key)
                                })),
                        ),
                )
                .child(setting_row_help(
                    move || tr(&s_rec_label.locale, "label.recursive_scan"),
                    move || tr(&s_rec_label.locale, "hint.recursive_scan"),
                    switch(
                        move || s_rec.recursive.get(),
                        "",
                        move |on| s_rec.request_recursive(on),
                    )
                    .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "label.recursive_scan")))
                    }),
                )),
        ))
        .child(settings_section(
            move || tr(&s.locale, "section.library_browsing"),
            view()
                .flex_col()
                .gap_2()
                .child(setting_row_help(
                    move || tr(&s_preload.locale, "label.enable_preload"),
                    move || tr(&s_preload.locale, "hint.enable_preload"),
                    switch(
                        move || s_preload.settings.with(|doc| doc.preload),
                        "",
                        move |on| {
                            s_preload.update_settings(|doc| doc.preload = on);
                            s_preload.send_command(ViewerCommand::SetPreload(on));
                        },
                    )
                    .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "label.enable_preload")))
                    }),
                ))
                .child(setting_row_help(
                    move || tr(&s_raw_label.locale, "label.paired_raw_jpeg_handling"),
                    move || tr(&s_raw_help.locale, "library.paired_restart_hint"),
                    select(
                        paired_items(&state.locale, false),
                        move || Some(SharedString::from(paired_value(s_raw.settings.with(|d| d.paired_raw_jpeg_handling)))),
                        "Show both",
                        move || tr(&s_raw_label.locale, "label.paired_raw_jpeg_handling"),
                        ControlSize::Small,
                        move |v| {
                            if let Some(handling) = paired_from_value(v.as_deref()) {
                                s_raw_ctl.update_settings(|doc| doc.paired_raw_jpeg_handling = handling);
                            }
                        },
                    )
                    .w(px(170.0)),
                ))
                .child(setting_row(
                    move || tr(&s_psd_label.locale, "label.paired_psd_jpeg_handling"),
                    select(
                        paired_items(&state.locale, true),
                        move || Some(SharedString::from(paired_value(s_psd.settings.with(|d| d.paired_psd_jpeg_handling)))),
                        "Show both",
                        move || tr(&s_psd_label.locale, "label.paired_psd_jpeg_handling"),
                        ControlSize::Small,
                        move |v| {
                            if let Some(handling) = paired_from_value(v.as_deref()) {
                                s_psd_ctl.update_settings(|doc| doc.paired_psd_jpeg_handling = handling);
                            }
                        },
                    )
                    .w(px(170.0)),
                ))
                .child(
                    view()
                        .p_2()
                        .rounded(px(tokens().radius_sm))
                        .bg(move || tokens().muted)
                        .child(caption(move || tr(&s_hint.locale, "library.paired_restart_hint"))),
                )
                .child(setting_row(
                    move || tr(&s_keep.locale, "label.keep_gallery_dir_on_double_click"),
                    switch(
                        move || s_keep.settings.with(|d| d.keep_gallery_dir_on_double_click),
                        "",
                        move |on| {
                            s_keep.update_settings(|doc| doc.keep_gallery_dir_on_double_click = on);
                        },
                    )
                    .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "label.keep_gallery_dir_on_double_click")))
                    }),
                ))
                .child(setting_row_help(
                    move || tr(&s_resume.locale, "label.resume_last"),
                    move || tr(&s_resume.locale, "hint.resume_last"),
                    switch(
                        move || s_resume.settings.with(|d| d.resume_last_image),
                        "",
                        move |on| {
                            s_resume.update_settings(|doc| doc.resume_last_image = on);
                        },
                    )
                    .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "label.resume_last")))
                    }),
                )),
        ))
}

fn paired_items(locale: &Signal<&'static str>, psd: bool) -> Vec<SelectItem> {
    let mut items = vec![
        SelectItem::new("both", tr(locale, "paired_raw_jpeg.show_both")),
        SelectItem::new("jpeg", tr(locale, "paired_raw_jpeg.skip_jpeg")),
    ];
    let primary_key = if psd {
        "paired_psd_jpeg.skip_psd"
    } else {
        "paired_raw_jpeg.skip_raw"
    };
    items.push(SelectItem::new("primary", tr(locale, primary_key)));
    items
}

/// Stable select value of a pairing mode ("both" / "jpeg" / "primary").
pub fn paired_value(mode: PairedJpegHandling) -> &'static str {
    match mode {
        PairedJpegHandling::ShowBoth => "both",
        PairedJpegHandling::SkipJpeg => "jpeg",
        PairedJpegHandling::SkipPrimary => "primary",
    }
}

/// Parses a select value back into a pairing mode.
pub fn paired_from_value(value: Option<&str>) -> Option<PairedJpegHandling> {
    Some(match value? {
        "both" => PairedJpegHandling::ShowBoth,
        "jpeg" => PairedJpegHandling::SkipJpeg,
        "primary" => PairedJpegHandling::SkipPrimary,
        _ => return None,
    })
}

impl AppState {
    /// Recursive scan switch handler: turning it on asks for confirmation
    /// first (upstream `win.confirm_recursive_*`), turning it off is direct.
    pub fn request_recursive(&self, on: bool) {
        if !on {
            self.set_recursive(false);
            return;
        }
        if self.recursive.get_untracked() {
            return;
        }
        let _ = self.locale.get();
        self.show_alert(AlertState {
            title: rust_i18n::t!("win.confirm_recursive_title").into_owned(),
            message: rust_i18n::t!("win.confirm_recursive_msg").into_owned(),
            confirm_label: rust_i18n::t!("btn.ok").into_owned(),
            cancel_label: Some(rust_i18n::t!("btn.cancel").into_owned()),
            destructive: false,
            action: AlertAction::EnableRecursive,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_values_round_trip() {
        for mode in [
            PairedJpegHandling::ShowBoth,
            PairedJpegHandling::SkipJpeg,
            PairedJpegHandling::SkipPrimary,
        ] {
            let value = paired_value(mode);
            assert_eq!(paired_from_value(Some(value)), Some(mode));
        }
        assert_eq!(paired_from_value(Some("nope")), None);
        assert_eq!(paired_from_value(None), None);
    }
}