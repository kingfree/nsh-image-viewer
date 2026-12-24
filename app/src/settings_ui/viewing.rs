// SPDX-License-Identifier: GPL-3.0-only
//! Display settings tab (upstream `src/ui/settings/viewing.rs` + the
//! transition section of `slideshow.rs`): fullscreen, scale mode, OSD, RAW
//! quality / demosaic, PSD hidden-layer strategy, transitions and the
//! HDR gain-map SDR presentation.

use nsh_core::prelude::*;
use siv_core::settings::{
    HdrGainMapSdrDisplayMode, PsdHiddenLayerStrategy, RawDemosaicMode, TransitionStyle as CoreTransition,
};
use siv_ui::prelude::*;
use siv_ui::theme::tokens;
use siv_viewer::ViewerCommand;

use crate::actions::AppAction;
use crate::i18n::tr;
use crate::osd::ScaleMode;
use crate::state::AppState;

/// Stable select value of an upstream transition style.
pub fn transition_value(style: CoreTransition) -> &'static str {
    use CoreTransition::*;
    match style {
        None => "none",
        Fade => "fade",
        ZoomFade => "zoom_fade",
        Slide => "slide",
        Push => "push",
        PageFlip => "page_flip",
        Ripple => "ripple",
        Curtain => "curtain",
        Random => "random",
    }
}

/// Parses a transition select value back into the upstream enum.
pub fn transition_from_value(value: Option<&str>) -> Option<CoreTransition> {
    use CoreTransition::*;
    Some(match value? {
        "none" => None,
        "fade" => Fade,
        "zoom_fade" => ZoomFade,
        "slide" => Slide,
        "push" => Push,
        "page_flip" => PageFlip,
        "ripple" => Ripple,
        "curtain" => Curtain,
        "random" => Random,
        _ => return Option::None,
    })
}

/// Stable select value of a RAW demosaic mode.
pub fn demosaic_value(mode: RawDemosaicMode) -> &'static str {
    match mode {
        RawDemosaicMode::Cpu => "cpu",
        RawDemosaicMode::Gpu => "gpu",
    }
}

/// Parses a demosaic select value.
pub fn demosaic_from_value(value: Option<&str>) -> Option<RawDemosaicMode> {
    Some(match value? {
        "cpu" => RawDemosaicMode::Cpu,
        "gpu" => RawDemosaicMode::Gpu,
        _ => return None,
    })
}

/// Stable select value of a PSD hidden-layer strategy.
pub fn psd_strategy_value(strategy: PsdHiddenLayerStrategy) -> &'static str {
    match strategy {
        PsdHiddenLayerStrategy::Heuristic => "heuristic",
        PsdHiddenLayerStrategy::ShowAllLayers => "show_all_layers",
    }
}

/// Parses a PSD strategy select value.
pub fn psd_strategy_from_value(value: Option<&str>) -> Option<PsdHiddenLayerStrategy> {
    Some(match value? {
        "heuristic" => PsdHiddenLayerStrategy::Heuristic,
        "show_all_layers" => PsdHiddenLayerStrategy::ShowAllLayers,
        _ => return None,
    })
}

/// Stable select value of an HDR gain-map SDR display mode.
pub fn gain_map_value(mode: HdrGainMapSdrDisplayMode) -> &'static str {
    match mode {
        HdrGainMapSdrDisplayMode::EmbeddedSdrMaster => "embedded",
        HdrGainMapSdrDisplayMode::HdrToneMapped => "tone_mapped",
    }
}

/// Parses a gain-map display select value.
pub fn gain_map_from_value(value: Option<&str>) -> Option<HdrGainMapSdrDisplayMode> {
    Some(match value? {
        "embedded" => HdrGainMapSdrDisplayMode::EmbeddedSdrMaster,
        "tone_mapped" => HdrGainMapSdrDisplayMode::HdrToneMapped,
        _ => return None,
    })
}

pub fn display_tab(state: AppState) -> impl IntoElement + 'static {
    let s = state.clone();
    let s_fs = state.clone();
    let s_fs_label = state.clone();
    let s_scale_label = state.clone();
    let s_scale = state.clone();
    let s_scale_ctl = state.clone();
    let s_osd = state.clone();
    let s_raw = state.clone();
    let s_raw_help = state.clone();
    let s_raw_ctl = state.clone();
    let s_dem_label = state.clone();
    let s_dem_help = state.clone();
    let s_dem = state.clone();
    let s_dem_ctl = state.clone();
    let s_psd_label = state.clone();
    let s_psd_help = state.clone();
    let s_psd = state.clone();
    let s_psd_ctl = state.clone();
    let s_hdr_label = state.clone();
    let s_hdr_help = state.clone();
    let s_hdr = state.clone();
    let s_hdr_ctl = state.clone();
    let s_hdr_note = state.clone();
    let s_tr_label = state.clone();
    let s_tr_help = state.clone();
    let s_tr_style = state.clone();
    let s_tr_style_ctl = state.clone();
    let s_tr_ms = state.clone();
    let s_tr_ms_ctl = state.clone();

    view()
        .flex_col()
        .gap_4()
        .child(settings_section(
            move || tr(&s.locale, "section.display"),
            view()
                .flex_col()
                .gap_2()
                .child(setting_row(
                    move || tr(&s_fs_label.locale, "label.fullscreen"),
                    switch(
                        move || s_fs.fullscreen.get(),
                        "",
                        move |on| s_fs.set_fullscreen(on),
                    )
                    .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "label.fullscreen")))
                    }),
                ))
                .child(setting_row(
                    move || tr(&s_scale_label.locale, "label.scale_mode"),
                    select(
                        vec![
                            SelectItem::new("fit", tr(&state.locale, "scale.fit")),
                            SelectItem::new("original", tr(&state.locale, "scale.original")),
                        ],
                        move || {
                            Some(SharedString::from(match s_scale.scale_mode.get() {
                                ScaleMode::Fit => "fit",
                                ScaleMode::OneToOne => "original",
                            }))
                        },
                        "Fit to Window",
                        move || tr(&s_scale_label.locale, "label.scale_mode"),
                        ControlSize::Small,
                        move |v| {
                            let mode = match v.as_deref() {
                                Some("fit") => siv_viewer::ScaleMode::FitToWindow,
                                Some("original") => siv_viewer::ScaleMode::OriginalSize,
                                _ => return,
                            };
                            s_scale_ctl.send_command(ViewerCommand::SetScaleMode(mode));
                        },
                    )
                    .w(px(170.0)),
                ))
                .child(setting_row(
                    move || tr(&s_osd.locale, "label.show_osd"),
                    switch(
                        move || s_osd.osd_visible.get(),
                        "",
                        move |on| {
                            if s_osd.osd_visible.get_untracked() != on {
                                s_osd.dispatch(AppAction::ToggleOSD);
                            }
                        },
                    )
                    .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "label.show_osd")))
                    }),
                ))
                .child(setting_row_help(
                    move || tr(&s_raw.locale, "label.raw_high_quality"),
                    move || tr(&s_raw_help.locale, "hint.raw_high_quality"),
                    switch(
                        move || s_raw.settings.with(|d| d.raw_high_quality),
                        "",
                        move |on| {
                            s_raw_ctl.update_settings(|d| d.raw_high_quality = on);
                            s_raw_ctl.send_command(ViewerCommand::SetRawHighQuality(on));
                        },
                    )
                    .accessibility_label({
                        let s_lbl = state.clone();
                        move || Some(SharedString::from(tr(&s_lbl.locale, "label.raw_high_quality")))
                    }),
                ))
                .child(setting_row_help(
                    move || tr(&s_dem_label.locale, "label.raw_demosaic_mode"),
                    move || tr(&s_dem_help.locale, "hint.raw_demosaic_mode"),
                    select(
                        vec![
                            SelectItem::new("gpu", tr(&state.locale, "demosaic.gpu")),
                            SelectItem::new("cpu", tr(&state.locale, "demosaic.cpu")),
                        ],
                        move || {
                            Some(SharedString::from(demosaic_value(
                                s_dem.settings.with(|d| d.raw_demosaic_mode),
                            )))
                        },
                        "GPU (Compute Shader)",
                        move || tr(&s_dem_label.locale, "label.raw_demosaic_mode"),
                        ControlSize::Small,
                        move |v| {
                            if let Some(mode) = demosaic_from_value(v.as_deref()) {
                                s_dem_ctl.update_settings(|d| d.raw_demosaic_mode = mode);
                                s_dem_ctl.send_command(ViewerCommand::SetRawDemosaicMode(mode));
                            }
                        },
                    )
                    .w(px(190.0)),
                ))
                .child(setting_row_help(
                    move || tr(&s_psd_label.locale, "label.psd_hidden_layer_strategy"),
                    move || tr(&s_psd_help.locale, "hint.psd_hidden_layer_strategy"),
                    select(
                        vec![
                            SelectItem::new("heuristic", tr(&state.locale, "psd_hidden_layer.heuristic")),
                            SelectItem::new(
                                "show_all_layers",
                                tr(&state.locale, "psd_hidden_layer.show_all_layers"),
                            ),
                        ],
                        move || {
                            Some(SharedString::from(psd_strategy_value(
                                s_psd.settings.with(|d| d.psd_hidden_layer_strategy),
                            )))
                        },
                        "Heuristic search",
                        move || tr(&s_psd_label.locale, "label.psd_hidden_layer_strategy"),
                        ControlSize::Small,
                        move |v| {
                            if let Some(strategy) = psd_strategy_from_value(v.as_deref()) {
                                s_psd_ctl.update_settings(|d| d.psd_hidden_layer_strategy = strategy);
                                s_psd_ctl.send_command(ViewerCommand::SetPsdHiddenLayerStrategy(strategy));
                            }
                        },
                    )
                    .w(px(190.0)),
                )),
        ))
        .child(settings_section(
            move || tr(&s.locale, "section.transitions"),
            view()
                .flex_col()
                .gap_2()
                .child(setting_row_help(
                    move || tr(&s_tr_label.locale, "label.style"),
                    move || tr(&s_tr_help.locale, "hint.transition"),
                    select(
                        transition_items(&state.locale),
                        move || {
                            Some(SharedString::from(transition_value(
                                s_tr_style.settings.with(|d| d.transition_style),
                            )))
                        },
                        "None (Instant)",
                        move || tr(&s_tr_label.locale, "label.style"),
                        ControlSize::Small,
                        move |v| {
                            if let Some(style) = transition_from_value(v.as_deref()) {
                                s_tr_style_ctl.update_settings(|d| d.transition_style = style);
                                let ms = s_tr_style_ctl.settings.with(|d| d.transition_ms);
                                s_tr_style_ctl.send_command(ViewerCommand::SetTransition {
                                    style: siv_viewer::render_transition_style(style),
                                    ms,
                                });
                            }
                        },
                    )
                    .w(px(190.0)),
                ))
                .child(setting_row(
                    move || tr(&s_tr_ms.locale, "label.duration"),
                    number_input(
                        move || tr(&s_tr_ms.locale, "label.duration"),
                        move || Some(s_tr_ms.settings.with(|d| d.transition_ms) as f64),
                        Some(50.0),
                        Some(2000.0),
                        50.0,
                        ControlSize::Small,
                        move |v| {
                            let Some(ms) = v else { return };
                            let ms = ms.round().clamp(50.0, 2000.0) as u32;
                            s_tr_ms_ctl.update_settings(|d| d.transition_ms = ms);
                            let style = s_tr_ms_ctl.settings.with(|d| d.transition_style);
                            s_tr_ms_ctl.send_command(ViewerCommand::SetTransition {
                                style: siv_viewer::render_transition_style(style),
                                ms,
                            });
                        },
                    )
                    .w(px(150.0)),
                )),
        ))
        .child(settings_section(
            move || tr(&s.locale, "section.hdr"),
            view()
                .flex_col()
                .gap_2()
                .child(setting_row_help(
                    move || tr(&s_hdr_label.locale, "label.hdr_gain_map_sdr_display"),
                    move || tr(&s_hdr_help.locale, "hint.hdr_gain_map_sdr_display"),
                    select(
                        vec![
                            SelectItem::new("embedded", tr(&state.locale, "hdr_gain_map_sdr.embedded_master")),
                            SelectItem::new("tone_mapped", tr(&state.locale, "hdr_gain_map_sdr.tone_mapped")),
                        ],
                        move || {
                            Some(SharedString::from(gain_map_value(
                                s_hdr.settings.with(|d| d.hdr_gain_map_sdr_display),
                            )))
                        },
                        "Embedded SDR master",
                        move || tr(&s_hdr_label.locale, "label.hdr_gain_map_sdr_display"),
                        ControlSize::Small,
                        move |v| {
                            if let Some(mode) = gain_map_from_value(v.as_deref()) {
                                s_hdr_ctl.update_settings(|d| d.hdr_gain_map_sdr_display = mode);
                                s_hdr_ctl.send_command(ViewerCommand::SetHdrGainMapSdrDisplay(mode));
                            }
                        },
                    )
                    .w(px(190.0)),
                ))
                .child(
                    view()
                        .p_2()
                        .rounded(px(tokens().radius_sm))
                        .bg(move || tokens().muted)
                        .child(caption(move || tr(&s_hdr_note.locale, "settings.hdr_sdr_only"))),
                ),
        ))
}

fn transition_items(locale: &Signal<&'static str>) -> Vec<SelectItem> {
    use CoreTransition::*;
    [
        (None, "transition.none"),
        (Fade, "transition.fade"),
        (ZoomFade, "transition.zoom_fade"),
        (Slide, "transition.slide"),
        (Push, "transition.push"),
        (PageFlip, "transition.page_flip"),
        (Ripple, "transition.ripple"),
        (Curtain, "transition.curtain"),
        (Random, "transition.random"),
    ]
    .into_iter()
    .map(|(style, key)| SelectItem::new(transition_value(style), tr(locale, key)))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transition_values_round_trip() {
        for style in [
            CoreTransition::None,
            CoreTransition::Fade,
            CoreTransition::ZoomFade,
            CoreTransition::Slide,
            CoreTransition::Push,
            CoreTransition::PageFlip,
            CoreTransition::Ripple,
            CoreTransition::Curtain,
            CoreTransition::Random,
        ] {
            assert_eq!(transition_from_value(Some(transition_value(style))), Some(style));
        }
        assert_eq!(transition_from_value(Some("nope")), None);
        assert_eq!(transition_from_value(None), None);
    }

    #[test]
    fn demosaic_psd_and_gain_map_values_round_trip() {
        for mode in [RawDemosaicMode::Cpu, RawDemosaicMode::Gpu] {
            assert_eq!(demosaic_from_value(Some(demosaic_value(mode))), Some(mode));
        }
        for s in [PsdHiddenLayerStrategy::Heuristic, PsdHiddenLayerStrategy::ShowAllLayers] {
            assert_eq!(psd_strategy_from_value(Some(psd_strategy_value(s))), Some(s));
        }
        for m in [
            HdrGainMapSdrDisplayMode::EmbeddedSdrMaster,
            HdrGainMapSdrDisplayMode::HdrToneMapped,
        ] {
            assert_eq!(gain_map_from_value(Some(gain_map_value(m))), Some(m));
        }
        assert_eq!(demosaic_from_value(Some("x")), None);
        assert_eq!(psd_strategy_from_value(Some("x")), None);
        assert_eq!(gain_map_from_value(Some("x")), None);
    }
}