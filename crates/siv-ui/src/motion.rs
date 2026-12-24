// SPDX-License-Identifier: GPL-3.0-only
//! Motion tokens (durations, easings, distances, scales) and the presets the
//! styled controls use. Everything here is applied through NSH's native
//! transitions and motions, which honour the user's reduced-motion setting:
//! style transitions jump to their end state and entering motions land at
//! their final frame when reduced motion is on.

use nsh_core::element::StyleRefinement;
use nsh_core::prelude::*;

/// Hover wash, a colour change (the design guide's instant).
pub const INSTANT: f32 = 120.0;
/// A press, a control's state change (fast).
pub const FAST: f32 = 180.0;
/// Moving into place: a menu leaving, a selection sliding (base).
pub const BASE: f32 = 240.0;
/// Reveals: a menu or dialog opening, a pop (slow).
pub const SLOW: f32 = 360.0;
/// Unhurried entrances: a list's wave (slower).
pub const SLOWER: f32 = 500.0;

/// Soft settle for presses: cubic-bezier(0.22, 1, 0.36, 1).
pub const EASE_SOFT_SETTLE: Easing = Easing::Bezier(0.22, 1.0, 0.36, 1.0);
/// Entering curve (ease-out, expo-like): fast arrival, quiet ending.
pub const EASE_ENTER: Easing = Easing::Bezier(0.16, 1.0, 0.3, 1.0);
/// Standard between-two-places curve.
pub const EASE_IN_OUT: Easing = Easing::Bezier(0.65, 0.0, 0.35, 1.0);

/// A small rise (a label moving into place).
pub const DISTANCE_SM: f32 = 4.0;
/// A popup sliding toward its trigger.
pub const DISTANCE_MD: f32 = 8.0;
/// Items entering a list.
pub const DISTANCE_LG: f32 = 16.0;
/// A dialog rising into place.
pub const DIALOG_RISE: f32 = 10.0;

/// Press scale of buttons.
pub const PRESS_SCALE: f32 = 0.97;
/// Press scale of icon buttons.
pub const PRESS_SCALE_ICON: f32 = 0.95;
/// Scale an entering dialog or popup starts from.
pub const ENTER_SCALE: f32 = 0.97;

/// Hover wash on rows and menu items: colours, INSTANT, ease-out.
pub fn hover_colors<S: Styled>(s: S) -> S {
    s.transition_colors().duration(INSTANT).ease_out()
}

/// Control feedback (buttons, tabs, inputs): all animatable properties,
/// FAST, soft settle.
pub fn control<S: Styled>(s: S) -> S {
    s.transition()
        .duration(FAST)
        .ease_bezier(0.22, 1.0, 0.36, 1.0)
}

/// A switch or check track changing colour: FAST, ease-out.
pub fn toggle_track<S: Styled>(s: S) -> S {
    s.transition_colors().duration(FAST).ease_out()
}

/// A switch thumb travelling: transform, FAST, soft settle.
pub fn toggle_thumb<S: Styled>(s: S) -> S {
    s.transition_transform()
        .duration(FAST)
        .ease_bezier(0.22, 1.0, 0.36, 1.0)
}

/// Popup surfaces (menus, selects, tooltips, popovers): opacity, colours and
/// transform over BASE with ease-out. NSH runs one transition clock per
/// surface, so opening and leaving share BASE (the open travels the full
/// distance, the exit fades quickly).
pub fn popup<S: Styled>(s: S) -> S {
    s.transition().duration(BASE).ease_out()
}

/// First frame of a popup: transparent, 0.97 scale (used as
/// popup_starting_style together with [popup]).
pub fn popup_enter(s: StyleRefinement) -> StyleRefinement {
    s.opacity(0.0).scale(ENTER_SCALE)
}

/// Last frame of a leaving popup: transparent, 0.97 scale (used as
/// popup_ending_style together with [popup]).
pub fn popup_exit(s: StyleRefinement) -> StyleRefinement {
    s.opacity(0.0).scale(ENTER_SCALE)
}

/// A surface rising into place: fades in, rises by distance points and
/// settles from 0.97 scale, over SLOW with EASE_ENTER. Use with
/// motion().entering(..) and bind_motion(..); reduced motion lands on the
/// final frame at once.
pub fn rise_in(distance: f32) -> MotionSpec {
    let timing = KeyframeTiming::new(SLOW).easing(EASE_ENTER);
    MotionSpec::new(timing)
        .values(MotionChannel::Opacity, [0.0, 1.0])
        .values(MotionChannel::TranslateY, [distance, 0.0])
        .values(MotionChannel::Scale, [ENTER_SCALE, 1.0])
}

/// A plain fade: opacity over FAST with ease-out.
pub fn fade_in(duration_ms: f32) -> MotionSpec {
    let timing = KeyframeTiming::new(duration_ms).easing(Easing::EaseOut);
    MotionSpec::new(timing).values(MotionChannel::Opacity, [0.0, 1.0])
}

/// A dialog or alert dialog rising into place (SLOW, 10 pt, 0.97 scale).
pub fn dialog_in() -> MotionSpec {
    rise_in(DIALOG_RISE)
}
