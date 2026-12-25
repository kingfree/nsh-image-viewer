// SPDX-License-Identifier: GPL-3.0-only
//! About settings tab: app name, version, GPL-3.0-only notice, upstream
//! attribution and links (port of upstream `src/ui/settings/about.rs`).

use nsh_core::element::open_url;
use nsh_core::prelude::*;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::i18n::tr;
use crate::state::AppState;
use crate::updater::UpdatePhase;

/// Upstream project page.
pub const UPSTREAM_URL: &str = "https://github.com/z16166/SimpleImageViewer";
/// GPL-3.0 license text.
pub const LICENSE_URL: &str = "https://www.gnu.org/licenses/gpl-3.0.html";

pub fn about_tab(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let s_ver = state.clone();
    let s_copy = state.clone();
    let s_license = state.clone();
    let s_upstream = state.clone();
    let s_open_up = state.clone();
    let s_open_lic = state.clone();

    view()
        .flex_col()
        .gap_4()
        .child(
            view()
                .flex_col()
                .gap_1()
                .child(heading(move || tr(&s.locale, "app.title")))
                .child(label(move || {
                    let _ = s_ver.locale.get();
                    rust_i18n::t!("about.version", version = env!("CARGO_PKG_VERSION")).into_owned()
                }))
                .child(muted(move || tr(&s_copy.locale, "about.copyright"))),
        )
        .child(settings_section(
            move || tr(&s_license.locale, "about.license_section"),
            view()
                .flex_col()
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(badge("GPL-3.0-only", BadgeVariant::Outline, BadgeSize::Medium))
                        .child(caption(move || tr(&s_license.locale, "about.license_id"))),
                )
                .child(
                    view()
                        .p_3()
                        .rounded(px(tokens().radius))
                        .border_1()
                        .border_color(move || tokens().border)
                        .bg(move || tokens().muted)
                        .child(
                            muted(move || tr(&s_license.locale, "about.license_notice"))
                                .text_xs(),
                        ),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(button_with_icon(
                            "ⓘ",
                            move || tr(&s_open_up.locale, "about.open_upstream"),
                            ButtonVariant::Secondary,
                            ControlSize::Small,
                            move || {
                                let _ = open_url(UPSTREAM_URL);
                            },
                        ))
                        .child(button_with_icon(
                            "ⓘ",
                            move || tr(&s_open_lic.locale, "about.open_license"),
                            ButtonVariant::Outline,
                            ControlSize::Small,
                            move || {
                                let _ = open_url(LICENSE_URL);
                            },
                        )),
                )
                .child(caption(move || format!("{UPSTREAM_URL} · {LICENSE_URL}"))),
        ))
        .child(settings_section(
            move || tr(&s_upstream.locale, "about.upstream_section"),
            view()
                .flex_col()
                .gap_2()
                .child(muted(move || tr(&s_upstream.locale, "about.upstream")).text_sm())
                .child(caption(move || tr(&s_upstream.locale, "about.nsh_note"))),
        ))
        .child(updates_section(state.clone()))
}

/// The update status line for the current phase (`crate::updater`).
fn update_status_text(s: &AppState) -> String {
    match s.updater.phase.get() {
        UpdatePhase::Idle | UpdatePhase::Unavailable => tr(&s.locale, "update.unavailable"),
        UpdatePhase::Checking => tr(&s.locale, "update.checking"),
        UpdatePhase::UpToDate => tr(&s.locale, "update.up_to_date"),
        UpdatePhase::Available => rust_i18n::t!(
            "update.available",
            version = s.updater.available_version.get()
        )
        .into_owned(),
        UpdatePhase::Downloading => {
            rust_i18n::t!("update.downloading", percent = format!("{:.0}", s.updater.progress.get()))
                .into_owned()
        }
        UpdatePhase::Installing => tr(&s.locale, "update.installing"),
        UpdatePhase::Error => rust_i18n::t!(
            "update.error",
            error = s.updater.error.get().unwrap_or_default()
        )
        .into_owned(),
    }
}

/// In-app update controls (About tab): status, release notes, progress bar,
/// "Check for updates" and "Download and restart" (or "Open download page").
fn updates_section(state: AppState) -> impl IntoElement + 'static {
    let s_status = state.clone();
    let s_notes_show = state.clone();
    let s_notes = state.clone();
    let s_bar = state.clone();
    let s_pct = state.clone();
    let s_check = state.clone();
    let s_action = state.clone();
    let s_action2 = state.clone();
    let s_kind = state.clone();
    let s_sec = state.clone();
    let s_note = state.clone();

    settings_section(
        move || tr(&s_sec.locale, "update.section"),
        view()
            .flex_col()
            .gap_3()
            .child(muted(move || update_status_text(&s_status)).text_sm())
            .child(when(
                move || {
                    s_notes_show.updater.phase.get() == UpdatePhase::Available
                        && !s_notes_show.updater.notes.get().is_empty()
                },
                move || {
                    let s = s_notes.clone();
                    view()
                        .p_3()
                        .rounded(px(tokens().radius))
                        .border_1()
                        .border_color(move || tokens().border)
                        .bg(move || tokens().muted)
                        .child(muted(move || s.updater.notes.get()).text_xs())
                },
            ))
            .child(when(
                move || s_bar.updater.phase.get() == UpdatePhase::Downloading,
                move || {
                    let s = s_bar.clone();
                    let sp = s_pct.clone();
                    view()
                        .flex_col()
                        .gap_1()
                        .child(progress_bar(
                            move || sp.updater.progress.get(),
                            ProgressKind::Determinate,
                            None,
                        ))
                        .child(caption(move || {
                            rust_i18n::t!(
                                "update.downloading",
                                percent = format!("{:.0}", s.updater.progress.get())
                            )
                            .into_owned()
                        }))
                },
            ))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(button_with_icon(
                        "⟳",
                        move || tr(&s_check.locale, "update.check"),
                        ButtonVariant::Secondary,
                        ControlSize::Small,
                        move || s_check.updater_check(true),
                    ))
                    .child(when(
                        move || {
                            s_kind.updater.phase.get() == UpdatePhase::Available
                                && s_kind.updater.can_install.get()
                        },
                        move || {
                            let s = s_action.clone();
                            button_with_icon(
                                "⬇",
                                move || tr(&s.locale, "update.download_restart"),
                                ButtonVariant::Primary,
                                ControlSize::Small,
                                move || s.updater_download_and_install(),
                            )
                        },
                    ))
                    .child(when(
                        move || {
                            s_kind.updater.phase.get() == UpdatePhase::Available
                                && !s_kind.updater.can_install.get()
                        },
                        move || {
                            let s = s_action2.clone();
                            button_with_icon(
                                "↗",
                                move || tr(&s.locale, "update.open_page"),
                                ButtonVariant::Primary,
                                ControlSize::Small,
                                move || s.updater_open_download_page(),
                            )
                        },
                    )),
            )
            .child(caption(move || tr(&s_note.locale, "update.auto_note"))),
    )
}