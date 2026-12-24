// SPDX-License-Identifier: GPL-3.0-only
//! Music HUD overlay: the siv-ui floating bar (`siv_ui::osd::hud`) at the
//! canvas' bottom centre, bound to the audio service's signals. Visibility is
//! the audio service's 5 s idle auto-hide (`audio.inner.hud_visible`); the
//! wrapper lets pointer input through everywhere except the card itself.

use nsh_core::prelude::*;
use siv_ui::osd::hud;

use crate::audio::{AudioCommand, STEP_SECONDS};
use crate::state::AppState;

/// Height of the HUD strip above the canvas' bottom edge (upstream offsets
/// the 400 pt bar 100 pt above the bottom centre).
const HUD_BOTTOM: f32 = 64.0;

/// The music HUD layer for the GPU view (mounted next to the OSD overlay).
pub fn hud_overlay(state: &AppState) -> impl IntoElement + 'static {
    let s_visible = state.clone();
    let state = state.clone();
    view()
        .absolute()
        .left(px(0.0))
        .right(px(0.0))
        .bottom(px(HUD_BOTTOM))
        .flex_row()
        .justify_center()
        .pointer_events(PointerEvents::None)
        .child(when(
            move || s_visible.audio.inner.hud_visible.get(),
            move || {
                let title = state.audio.inner.title.clone();
                let pos_ms = state.audio.inner.pos_ms.clone();
                let dur_ms = state.audio.inner.dur_ms.clone();
                let playing = state.audio.inner.playing.clone();

                let s_seek = state.clone();
                let s_prev = state.clone();
                let s_rewind = state.clone();
                let s_toggle = state.clone();
                let s_forward = state.clone();
                let s_next = state.clone();

                view()
                    .pointer_events(PointerEvents::Auto)
                    .child(hud(
                        move || SharedString::from(title.get()),
                        move || pos_ms.get() as f64 / 1000.0,
                        move || dur_ms.get() as f64 / 1000.0,
                        move || playing.get(),
                        move |seconds| s_seek.send_audio(AudioCommand::Seek(seconds)),
                        move || s_prev.send_audio(AudioCommand::PrevSmart),
                        move || s_rewind.audio_step(-STEP_SECONDS),
                        move || s_toggle.send_audio(AudioCommand::TogglePlayPause),
                        move || s_forward.audio_step(STEP_SECONDS),
                        move || s_next.send_audio(AudioCommand::NextFile),
                    ))
            },
        ))
}