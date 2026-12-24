// SPDX-License-Identifier: GPL-3.0-only
//! About settings tab: app name, version, GPL-3.0-only notice, upstream
//! attribution and links (port of upstream `src/ui/settings/about.rs`).

use nsh_core::element::open_url;
use nsh_core::prelude::*;
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::i18n::tr;
use crate::settings_ui::seam_note;
use crate::state::AppState;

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
        .child(seam_note("meta.seam_generic", state))
}