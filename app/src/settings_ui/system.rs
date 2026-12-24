// SPDX-License-Identifier: GPL-3.0-only
//! System settings tab (upstream `src/ui/settings/system.rs`): minimize to
//! tray on close and the Windows file-association section. The association
//! backend (registry writes) lands with `siv-extras`; the buttons open the
//! checklist dialog and the confirm alert, which call the seam.

use nsh_core::prelude::*;
use siv_ui::prelude::*;

use crate::dialogs::{AlertAction, AlertState};
use crate::i18n::tr;
use crate::settings_ui::{clean, seam_note};
use crate::state::AppState;

pub fn system_tab(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let s_tray = state.clone();
    let s_hint = state.clone();
    let s_assoc = state.clone();
    let s_remove = state.clone();

    view()
        .flex_col()
        .gap_4()
        .child(settings_section(
            move || tr(&s.locale, "section.system_general"),
            setting_row(
                move || tr(&s_tray.locale, "label.minimize_to_tray_on_close"),
                switch(
                    move || s_tray.close_to_tray.get(),
                    "",
                    move |on| s_tray.set_close_to_tray(on),
                )
                .accessibility_label({
                    let s_lbl = state.clone();
                    move || Some(SharedString::from(tr(&s_lbl.locale, "label.minimize_to_tray_on_close")))
                }),
            ),
        ))
        .child(settings_section(
            move || tr(&s.locale, "section.system_windows"),
            view()
                .flex_col()
                .gap_2()
                .child(muted(move || tr(&s_hint.locale, "win.register_hint")).text_sm())
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(button_with_icon(
                            "⧉",
                            move || clean(&s_assoc.locale, "win.assoc_formats"),
                            ButtonVariant::Primary,
                            ControlSize::Small,
                            move || s_assoc.open_file_assoc_dialog(),
                        ))
                        .child(button_with_icon(
                            "−",
                            move || clean(&s_remove.locale, "win.remove_assoc"),
                            ButtonVariant::Outline,
                            ControlSize::Small,
                            move || remove_assoc_confirm(&s_remove),
                        )),
                )
                .child(seam_note("win.assoc_seam_hint", state)),
        ))
}

fn remove_assoc_confirm(state: &AppState) {
    let _ = state.locale.get();
    state.show_alert(AlertState {
        title: tr(&state.locale, "win.confirm_remove_title"),
        message: tr(&state.locale, "win.confirm_remove_msg"),
        confirm_label: clean(&state.locale, "win.remove_assoc"),
        cancel_label: Some(tr(&state.locale, "btn.cancel")),
        destructive: true,
        action: AlertAction::RemoveAssociations,
    });
}