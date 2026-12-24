// SPDX-License-Identifier: GPL-3.0-only
//! "Set as desktop wallpaper" dialog (upstream `src/ui/dialogs/wallpaper.rs`) wired to
//! `siv_extras::wallpaper`: monitor probe + current wallpaper read on a worker when the
//! dialog opens, and `plan_with_target` / `execute_plan` on a worker when the user
//! confirms ("All monitors" or a single monitor).

use std::path::Path;

use nsh_core::element::blocking;
use nsh_core::prelude::*;
use siv_extras::wallpaper::{
    MonitorInfo, WallpaperMode, WallpaperTarget, current_wallpaper, execute_plan, plan_with_target,
    probe_monitors,
};
use siv_ui::prelude::*;
use siv_ui::theme::tokens;

use crate::dialogs::{AlertAction, AlertState, DialogId};
use crate::i18n::tr;
use crate::state::AppState;

/// One probed monitor as shown in the target select.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorView {
    /// 0-based position in the probed list (for the "Monitor N" label).
    pub index: usize,
    /// `MonitorInfo::id` (passed back as `WallpaperTarget::Monitor`).
    pub id: String,
    pub label: String,
    pub description: String,
    pub width: u32,
    pub height: u32,
}

impl MonitorView {
    pub fn from_info(index: usize, info: &MonitorInfo) -> Self {
        Self {
            index,
            id: info.id.clone(),
            label: info.label.clone(),
            description: info.description.clone(),
            width: info.width,
            height: info.height,
        }
    }

    /// Localized select title: "Monitor N — W × H — description".
    pub fn title(&self, locale: &Signal<&'static str>) -> String {
        let _ = locale.get();
        rust_i18n::t!(
            "wallpaper.target_monitor",
            index = (self.index + 1).to_string(),
            width = self.width.to_string(),
            height = self.height.to_string(),
            desc = self.description.as_str()
        )
        .into_owned()
    }
}

/// Wallpaper fitting modes as (stable id, locale key), in upstream order.
/// "crop" is upstream's name for Fill (`WallpaperMode::parse("Crop") == Fill`);
/// "per_monitor" applies a position to every monitor through IDesktopWallpaper.
pub fn mode_items() -> Vec<(&'static str, &'static str)> {
    vec![
        ("crop", "wallpaper.crop"),
        ("fit", "wallpaper.fit"),
        ("stretch", "wallpaper.stretch"),
        ("tile", "wallpaper.tile"),
        ("center", "wallpaper.center"),
        ("span", "wallpaper.span"),
        ("per_monitor", "wallpaper.per_monitor"),
    ]
}

/// The dialog's (mode id, target id) select values → extras mode + target.
/// Unknown mode ids fall back to Fill; "all" / empty means every monitor.
pub fn resolve_choice(mode: &str, target: &str) -> (WallpaperMode, WallpaperTarget) {
    let mode = WallpaperMode::parse(mode).unwrap_or(WallpaperMode::Fill);
    let target = if target.is_empty() || target == "all" {
        WallpaperTarget::AllMonitors
    } else {
        WallpaperTarget::Monitor(target.to_string())
    };
    (mode, target)
}

impl AppState {
    /// Opens the wallpaper dialog for the current image and probes monitors +
    /// the current system wallpaper on a worker.
    pub fn open_wallpaper_dialog(&self) {
        self.wallpaper_mode.set("crop".to_string());
        self.wallpaper_target.set("all".to_string());
        self.wallpaper_monitors.set(Vec::new());
        self.wallpaper_current.set(None);
        self.wallpaper_busy.set(false);
        self.open_dialog(DialogId::Wallpaper);
        let state = self.clone();
        self.spawn_task(async move {
            let probed = blocking(|| (probe_monitors(), current_wallpaper())).await;
            if state.dialog.get_untracked() != Some(DialogId::Wallpaper) {
                // The dialog was closed meanwhile: keep the monitors for the next open.
            }
            if let Ok((monitors, current)) = probed {
                let views: Vec<MonitorView> = monitors
                    .iter()
                    .enumerate()
                    .map(|(i, info)| MonitorView::from_info(i, info))
                    .collect();
                state.wallpaper_monitors.set(views);
                state.wallpaper_current.set(current);
            }
        });
    }

    /// Applies the chosen wallpaper on a worker: resolves the mode/target, builds
    /// the plan with `plan_with_target`, executes it and reports `describe`.
    /// Failures open an alert. The chosen path is the current image.
    pub fn submit_wallpaper(&self) {
        let _ = self.locale.get();
        let Some(path) = self.file_path.get_untracked().map(std::path::PathBuf::from) else {
            self.note("No image selected");
            self.close_dialog();
            return;
        };
        if self.wallpaper_busy.get_untracked() {
            return;
        }
        let mode = self.wallpaper_mode.get_untracked();
        let target = self.wallpaper_target.get_untracked();
        let image_size = self.resolution.get_untracked().unwrap_or((0, 0));
        self.close_dialog();
        self.wallpaper_busy.set(true);
        self.note(tr(&self.locale, "wallpaper.applying"));
        let state = self.clone();
        self.spawn_task(async move {
            let (mode, target) = resolve_choice(&mode, &target);
            let worker_path = path.clone();
            let result = blocking(move || -> Result<Vec<String>, String> {
                let monitors = if matches!(target, WallpaperTarget::AllMonitors) {
                    Vec::new()
                } else {
                    probe_monitors()
                };
                let plan = plan_with_target(mode, &target, &monitors, image_size);
                let lines = plan.describe(&worker_path);
                match execute_plan(&worker_path, &plan) {
                    Ok(()) => Ok(lines),
                    Err(err) => Err(err.to_string()),
                }
            })
            .await;
            state.wallpaper_busy.set(false);
            let _ = state.locale.get();
            match result {
                Ok(Ok(lines)) if !lines.is_empty() => {
                    let message = lines.join(" · ");
                    log::info!(target: "app.wallpaper", "wallpaper applied: {message}");
                    state.note(message);
                }
                Ok(Ok(_)) => state.note(tr(&state.locale, "wallpaper.applied")),
                Ok(Err(message)) => state.wallpaper_failed(message),
                Err(err) => state.wallpaper_failed(format!("wallpaper worker failed: {err}")),
            }
        });
    }

    fn wallpaper_failed(&self, message: String) {
        let _ = self.locale.get();
        log::warn!(target: "app.wallpaper", "wallpaper failed: {message}");
        self.show_alert(AlertState {
            title: tr(&self.locale, "wallpaper.failed_title"),
            message,
            confirm_label: tr(&self.locale, "btn.ok"),
            cancel_label: None,
            destructive: false,
            action: AlertAction::None,
        });
    }
}

/// The wallpaper modal.
pub fn wallpaper_dialog(state: AppState) -> impl IntoElement + 'static {
    let s_title = state.clone();
    let s_close = state.clone();
    let s_cancel = state.clone();
    let s_ok = state.clone();
    let s_ok_busy = state.clone();
    let s_path = state.clone();
    let s_res = state.clone();
    let s_mode = state.clone();
    let s_mode_items = state.clone();
    let s_current = state.clone();
    let s_loading = state.clone();
    let s_target_wrap = state.clone();
    let s_hint = state.clone();

    let _ = state.locale.get();
    let mode_options = mode_items()
        .into_iter()
        .map(|(id, key)| SelectItem::new(id, tr(&state.locale, key)))
        .collect::<Vec<_>>();

    modal_dialog()
        .title(move || tr(&s_title.locale, "wallpaper.title"))
        .width(540.0)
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
                    .busy(move || s_ok_busy.wallpaper_busy.get())
                    .disabled({
                        let s = state.clone();
                        move || s.file_path.get().is_none() || s.wallpaper_busy.get()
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
                .child(
                    view()
                        .flex_col()
                        .gap_1()
                        .child(caption(move || tr(&s_current.locale, "wallpaper.current")))
                        .child(
                            text(move || match s_current.wallpaper_current.get() {
                                Some(path) => path,
                                None => tr(&s_current.locale, "wallpaper.loading"),
                            })
                            .text_xs()
                            .text_color(move || tokens().muted_foreground)
                            .number_of_lines(2),
                        ),
                )
                .child(setting_row(
                    move || tr(&s_mode.locale, "wallpaper.mode"),
                    select(
                        mode_options,
                        move || Some(SharedString::from(s_mode.wallpaper_mode.get())),
                        tr(&s_mode.locale, "wallpaper.crop"),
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
                    move || tr(&s_target_wrap.locale, "wallpaper.target"),
                    dynamic(move || {
                        let s = s_target_wrap.clone();
                        let monitors = s.wallpaper_monitors.get();
                        let mut options = vec![SelectItem::new(
                            "all",
                            tr(&s.locale, "wallpaper.target_all"),
                        )];
                        for monitor in &monitors {
                            options.push(SelectItem::new(
                                monitor.id.clone(),
                                monitor.title(&s.locale),
                            ));
                        }
                        let width = if monitors.is_empty() { 190.0 } else { 320.0 };
                        select(
                            options,
                            move || Some(SharedString::from(s.wallpaper_target.get())),
                            tr(&s.locale, "wallpaper.target_all"),
                            move || tr(&s.locale, "wallpaper.target"),
                            ControlSize::Small,
                            move |v| {
                                if let Some(v) = v {
                                    s.wallpaper_target.set(v.to_string());
                                }
                            },
                        )
                        .w(px(width))
                    }),
                ))
                .child(when(
                    move || s_loading.wallpaper_monitors.get().is_empty(),
                    move || {
                        let s = s_loading.clone();
                        caption(move || tr(&s.locale, "wallpaper.monitor_seam"))
                    },
                ))
                .child(caption(move || tr(&s_hint.locale, "wallpaper.backend_hint"))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seven_layout_modes_in_upstream_order_plus_per_monitor() {
        let ids: Vec<&str> = mode_items().into_iter().map(|(id, _)| id).collect();
        assert_eq!(
            ids,
            vec!["crop", "fit", "stretch", "tile", "center", "span", "per_monitor"]
        );
        assert!(mode_items().iter().all(|(_, key)| key.starts_with("wallpaper.")));
    }

    #[test]
    fn choice_resolves_mode_and_target() {
        assert_eq!(resolve_choice("crop", "all"), (WallpaperMode::Fill, WallpaperTarget::AllMonitors));
        assert_eq!(resolve_choice("Crop", ""), (WallpaperMode::Fill, WallpaperTarget::AllMonitors));
        assert_eq!(resolve_choice("fill", "all"), (WallpaperMode::Fill, WallpaperTarget::AllMonitors));
        assert_eq!(resolve_choice("fit", "all"), (WallpaperMode::Fit, WallpaperTarget::AllMonitors));
        assert_eq!(resolve_choice("span", "all"), (WallpaperMode::Span, WallpaperTarget::AllMonitors));
        assert_eq!(resolve_choice("tile", "all"), (WallpaperMode::Tile, WallpaperTarget::AllMonitors));
        assert_eq!(
            resolve_choice("per_monitor", "\\?\\DISPLAY#ABC#1"),
            (WallpaperMode::PerMonitor, WallpaperTarget::Monitor("\\?\\DISPLAY#ABC#1".into()))
        );
        // Unknown ids fall back to Fill, never panic.
        assert_eq!(resolve_choice("bogus", "all").0, WallpaperMode::Fill);
    }

    #[test]
    fn monitor_view_builds_from_info() {
        let info = MonitorInfo {
            id: "DISPLAY1".into(),
            label: "Monitor 1".into(),
            description: "DELL U2720Q".into(),
            width: 3840,
            height: 2160,
        };
        let view = MonitorView::from_info(0, &info);
        assert_eq!(view.id, "DISPLAY1");
        assert_eq!(view.width, 3840);
        assert_eq!(view.height, 2160);
        assert_eq!(view.index, 0);
    }

}
