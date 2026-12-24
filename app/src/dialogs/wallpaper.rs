// SPDX-License-Identifier: GPL-3.0-only
//! "Set as desktop wallpaper" dialog (upstream `src/ui/dialogs/wallpaper.rs`).
//!
//! The layout choices and per-monitor target shell mirror upstream. Reading
//! the current system wallpaper, probing monitors and setting the wallpaper
//! come from `siv-extras` (Windows IDesktopWallpaper) in a later wave; the
//! seam functions below are the only hooks.

use std::path::Path;

use nsh_core::prelude::*;
use siv_ui::prelude::*;

use crate::dialogs::DialogId;
use crate::i18n::tr;
use crate::state::AppState;

/// Wallpaper fitting modes as (stable id, locale key), in upstream order.
pub fn mode_items() -> Vec<(&'static str, &'static str)> {
    vec![
        ("crop", "wallpaper.crop"),
        ("fit", "wallpaper.fit"),
        ("stretch", "wallpaper.stretch"),
        ("tile", "wallpaper.tile"),
        ("center", "wallpaper.center"),
        ("span", "wallpaper.span"),
    ]
}

/// Monitor list seam: upstream probes the system monitors (and whether
/// per-monitor wallpaper is supported). Empty until `siv-extras` provides it.
pub fn probe_monitors() -> Vec<String> {
    Vec::new()
}

/// Wallpaper backend seam: applies `image` with `mode` to `target` ("all" or
/// a monitor id). Returns the status-bar message to show.
pub fn set_wallpaper_seam(image: &Path, mode: &str, target: &str) -> Result<String, String> {
    log::info!(
        target: "app.wallpaper",
        "wallpaper seam (not wired yet): {:?} mode={} target={}",
        image,
        mode,
        target
    );
    Err("Wallpaper backend arrives with siv-extras (not applied)".to_string())
}

impl AppState {
    /// Opens the wallpaper dialog for the current image.
    pub fn open_wallpaper_dialog(&self) {
        self.wallpaper_mode.set("crop".to_string());
        self.wallpaper_target.set("all".to_string());
        self.wallpaper_monitors.set(probe_monitors());
        self.open_dialog(DialogId::Wallpaper);
    }

    /// Applies the chosen wallpaper (seam until siv-extras lands) and closes
    /// the dialog.
    pub fn submit_wallpaper(&self) {
        let Some(path) = self.file_path.get_untracked() else {
            self.note("No image selected");
            self.close_dialog();
            return;
        };
        let mode = self.wallpaper_mode.get_untracked();
        let target = self.wallpaper_target.get_untracked();
        self.close_dialog();
        match set_wallpaper_seam(Path::new(&path), &mode, &target) {
            Ok(message) | Err(message) => self.note(message),
        }
    }
}

/// The wallpaper modal.
pub fn wallpaper_dialog(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_close = state.clone();
    let s_cancel = state.clone();
    let s_ok = state.clone();
    let s_path = state.clone();
    let s_res = state.clone();
    let s_mode = state.clone();
    let s_mode_items = state.clone();
    let s_target = state.clone();
    let s_monitors = state.clone();
    let s_hint = state.clone();

    let _ = state.locale.get();
    let mode_options = mode_items()
        .into_iter()
        .map(|(id, key)| SelectItem::new(id, tr(&state.locale, key)))
        .collect::<Vec<_>>();
    let mut target_options = vec![SelectItem::new("all", tr(&state.locale, "wallpaper.target_all"))];
    for (index, monitor) in state.wallpaper_monitors.get_untracked().into_iter().enumerate() {
        let title = rust_i18n::t!(
            "wallpaper.target_monitor",
            index = (index + 1).to_string(),
            width = "—",
            height = "—",
            desc = monitor.as_str()
        )
        .into_owned();
        target_options.push(SelectItem::new(monitor, title));
    }

    modal_dialog()
        .title(move || tr(&s_title.locale, "wallpaper.title"))
        .width(520.0)
        .on_close(move || s_close.close_dialog())
        .footer(
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .gap_2()
                .child(button(
                    move || tr(&s_cancel.locale, "btn.cancel"),
                    ButtonVariant::Secondary,
                    ControlSize::Medium,
                    move || s_cancel.close_dialog(),
                ))
                .child(
                    button(
                        move || tr(&s_ok.locale, "btn.set_wallpaper").trim().to_string(),
                        ButtonVariant::Primary,
                        ControlSize::Medium,
                        move || s_ok.submit_wallpaper(),
                    )
                    .disabled({
                        let s = state.clone();
                        move || s.file_path.get().is_none()
                    }),
                ),
        )
        .child(
            view()
                .flex_col()
                .gap_3()
                .child(setting_row(
                    move || tr(&s_path.locale, "wallpaper.new_path"),
                    caption(move || {
                        s_path
                            .file_name
                            .get()
                            .unwrap_or_else(|| "—".to_string())
                    }),
                ))
                .child(setting_row(
                    move || tr(&s_res.locale, "wallpaper.resolution"),
                    caption(move || match s_res.resolution.get() {
                        Some((w, h)) => format!("{w} × {h}"),
                        None => "— × —".to_string(),
                    }),
                ))
                .child(setting_row(
                    move || tr(&s_mode.locale, "wallpaper.mode"),
                    select(
                        mode_options,
                        move || Some(SharedString::from(s_mode.wallpaper_mode.get())),
                        "Crop",
                        move || tr(&s_mode_items.locale, "wallpaper.mode"),
                        ControlSize::Small,
                        move |v| {
                            if let Some(v) = v {
                                s_mode.wallpaper_mode.set(v.to_string());
                            }
                        },
                    )
                    .w(px(190.0)),
                ))
                .child(setting_row(
                    move || tr(&s_target.locale, "wallpaper.target"),
                    select(
                        target_options,
                        move || Some(SharedString::from(s_target.wallpaper_target.get())),
                        move || tr(&s_target.locale, "wallpaper.target_all"),
                        move || tr(&s_target.locale, "wallpaper.target"),
                        ControlSize::Small,
                        move |v| {
                            if let Some(v) = v {
                                s_target.wallpaper_target.set(v.to_string());
                            }
                        },
                    )
                    .w(px(190.0)),
                ))
                .child(when(move || s_monitors.wallpaper_monitors.get().is_empty(), move || {
                    let s = s_monitors.clone();
                    caption(move || tr(&s.locale, "wallpaper.monitor_seam"))
                }))
                .child(caption(move || tr(&s_hint.locale, "wallpaper.backend_seam"))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_layout_modes_in_upstream_order() {
        let ids: Vec<&str> = mode_items().into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, vec!["crop", "fit", "stretch", "tile", "center", "span"]);
    }

    #[test]
    fn seam_reports_pending_backend() {
        assert!(probe_monitors().is_empty());
        let err = set_wallpaper_seam(Path::new("a.jpg"), "crop", "all").unwrap_err();
        assert!(err.contains("siv-extras"));
    }
}