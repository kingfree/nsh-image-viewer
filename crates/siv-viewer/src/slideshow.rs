// SPDX-License-Identifier: GPL-3.0-only
//! Slideshow (upstream "auto switch") state: enabled/paused, interval, loop, random order and
//! the next-switch deadline.
//!
//! Ported from upstream `src/app/input/actions.rs::check_auto_switch`,
//! `src/app/input/mod.rs::{AutoSwitchStep, auto_switch_step}` and
//! `src/app/image_management/navigation.rs::shuffle_slideshow_order_to_first` (shuffle the
//! file list, restart at index 0 and mark the order ready).

use crate::snapshot::SlideshowInfo;
use siv_core::settings::Settings;
use std::time::{Duration, Instant};

/// Minimum slideshow interval in seconds (upstream settings range 0.5..=300 for UI; 3600 max
/// from the drag value).
pub const MIN_INTERVAL_SECS: f32 = 0.5;
pub const MAX_INTERVAL_SECS: f32 = 3600.0;

/// [`crate::ViewerCommand::SetSlideshow`] payload: enable/disable and optional setting updates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SetSlideshow {
    pub enabled: bool,
    pub interval_secs: Option<f32>,
    pub loop_enabled: Option<bool>,
    pub random_order: Option<bool>,
}

impl SetSlideshow {
    /// Enable/disable with the current interval/loop/random settings.
    pub fn enabled(enabled: bool) -> Self {
        Self {
            enabled,
            interval_secs: None,
            loop_enabled: None,
            random_order: None,
        }
    }
}

/// Upstream `AutoSwitchStep` plus the loop toggle of this controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoSwitchStep {
    /// Nothing to do (single image, loop disabled at the last image).
    Stop,
    NavigateTo(usize),
    /// Random order exhausted / not built yet: shuffle the list and restart at index 0.
    ShuffleToFirst,
}

/// Decide the next slideshow step (upstream `auto_switch_step` with an added `loop_enabled`).
pub fn auto_switch_step(
    image_count: usize,
    current_index: usize,
    random_order: bool,
    random_order_ready: bool,
    loop_enabled: bool,
) -> AutoSwitchStep {
    if image_count <= 1 {
        return AutoSwitchStep::Stop;
    }
    if random_order && !random_order_ready {
        return AutoSwitchStep::ShuffleToFirst;
    }
    let last = image_count - 1;
    if current_index >= last {
        if random_order {
            return AutoSwitchStep::ShuffleToFirst;
        }
        if !loop_enabled {
            return AutoSwitchStep::Stop;
        }
    }
    AutoSwitchStep::NavigateTo((current_index + 1) % image_count)
}

/// Slideshow state owned by `ViewerCore`.
#[derive(Debug, Clone)]
pub struct SlideshowState {
    pub enabled: bool,
    pub paused: bool,
    pub interval: Duration,
    pub loop_enabled: bool,
    pub random: bool,
    /// True once a random order was shuffled for the current pass.
    pub order_ready: bool,
    /// Loop disabled and the last image was reached.
    pub stopped: bool,
    pub last_switch: Instant,
}

impl SlideshowState {
    pub fn from_settings(settings: &Settings, now: Instant) -> Self {
        Self {
            enabled: settings.auto_switch,
            paused: false,
            interval: Duration::from_secs_f32(settings.auto_switch_interval.clamp(
                MIN_INTERVAL_SECS,
                MAX_INTERVAL_SECS,
            )),
            loop_enabled: true,
            random: settings.random_slideshow_order,
            order_ready: false,
            stopped: false,
            last_switch: now,
        }
    }

    /// Apply a [`SetSlideshow`] command. Returns whether anything changed.
    pub fn configure(&mut self, set: SetSlideshow, now: Instant) -> bool {
        let before = (
            self.enabled,
            self.interval,
            self.loop_enabled,
            self.random,
            self.paused,
            self.stopped,
        );
        let was_enabled = self.enabled;
        self.enabled = set.enabled;
        if let Some(secs) = set.interval_secs
            && secs.is_finite()
        {
            self.interval = Duration::from_secs_f32(secs.clamp(MIN_INTERVAL_SECS, MAX_INTERVAL_SECS));
        }
        if let Some(loop_enabled) = set.loop_enabled {
            self.loop_enabled = loop_enabled;
        }
        if let Some(random) = set.random_order
            && random != self.random
        {
            self.random = random;
            self.order_ready = false;
        }
        if self.enabled != was_enabled {
            // Upstream UI: toggling auto advance resets the paused flag.
            self.paused = false;
            self.stopped = false;
            self.last_switch = now;
        }
        let now_state = (
            self.enabled,
            self.interval,
            self.loop_enabled,
            self.random,
            self.paused,
            self.stopped,
        );
        if now_state != before {
            if !self.enabled {
                self.paused = false;
            }
            // Any manual change restarts the interval from now.
            self.last_switch = now;
            self.stopped = false;
            true
        } else {
            false
        }
    }

    /// Reset the interval timer (called on every navigation, upstream `last_switch_time`).
    pub fn mark_switched(&mut self, now: Instant) {
        self.last_switch = now;
        self.stopped = false;
    }

    /// When the app should call `SlideshowTick`, if a switch is pending.
    pub fn next_deadline(&self) -> Option<Instant> {
        if !self.enabled || self.paused || self.stopped {
            return None;
        }
        Some(self.last_switch + self.interval)
    }

    pub fn info(&self) -> SlideshowInfo {
        SlideshowInfo {
            enabled: self.enabled,
            paused: self.paused,
            interval_ms: self.interval.as_millis() as u64,
            random: self.random,
            loop_enabled: self.loop_enabled,
            order_ready: self.order_ready,
        }
    }
}

/// Deterministic Fisher–Yates permutation for `n` items: `new[i] = old[order[i]]`.
/// Uses SplitMix64 so tests can seed it.
pub fn shuffle_order(n: usize, seed: u64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..n).collect();
    let mut state = seed;
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    for i in (1..n).rev() {
        let j = (next() % (i as u64 + 1)) as usize;
        order.swap(i, j);
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_switch_loops_at_end_when_random_is_disabled() {
        assert_eq!(auto_switch_step(5, 1, false, false, true), AutoSwitchStep::NavigateTo(2));
        assert_eq!(auto_switch_step(5, 4, false, false, true), AutoSwitchStep::NavigateTo(0));
        assert_eq!(auto_switch_step(1, 0, false, false, true), AutoSwitchStep::Stop);
        assert_eq!(auto_switch_step(0, 0, false, false, true), AutoSwitchStep::Stop);
    }

    #[test]
    fn auto_switch_stops_at_end_when_loop_disabled() {
        assert_eq!(auto_switch_step(5, 3, false, false, false), AutoSwitchStep::NavigateTo(4));
        assert_eq!(auto_switch_step(5, 4, false, false, false), AutoSwitchStep::Stop);
        // Random mode still reshuffles a new pass at the end even without loop.
        assert_eq!(auto_switch_step(5, 4, true, true, true), AutoSwitchStep::ShuffleToFirst);
    }

    #[test]
    fn random_auto_switch_reshuffles_before_next_loop() {
        assert_eq!(auto_switch_step(5, 0, true, false, true), AutoSwitchStep::ShuffleToFirst);
        assert_eq!(auto_switch_step(5, 0, true, true, true), AutoSwitchStep::NavigateTo(1));
        assert_eq!(auto_switch_step(5, 4, true, true, true), AutoSwitchStep::ShuffleToFirst);
    }

    #[test]
    fn configure_updates_settings_and_restarts_interval() {
        let t0 = Instant::now();
        let mut settings = Settings::default();
        settings.auto_switch = false;
        let mut state = SlideshowState::from_settings(&settings, t0);
        assert!(!state.enabled);
        assert_eq!(state.next_deadline(), None);
        let t1 = t0 + Duration::from_secs(1);
        assert!(state.configure(
            SetSlideshow {
                enabled: true,
                interval_secs: Some(2.0),
                loop_enabled: Some(false),
                random_order: Some(true),
            },
            t1
        ));
        assert!(state.enabled && state.random && !state.loop_enabled && !state.order_ready);
        assert_eq!(state.interval, Duration::from_secs(2));
        assert_eq!(state.next_deadline(), Some(t1 + Duration::from_secs(2)));
        // Interval clamps; non-finite values are ignored.
        state.configure(
            SetSlideshow {
                enabled: true,
                interval_secs: Some(0.01),
                loop_enabled: None,
                random_order: None,
            },
            t1,
        );
        assert_eq!(state.interval, Duration::from_millis(500));
        let before = state.interval;
        state.configure(
            SetSlideshow {
                enabled: true,
                interval_secs: Some(f32::NAN),
                loop_enabled: None,
                random_order: None,
            },
            t1,
        );
        assert_eq!(state.interval, before);
        // Same configuration is a no-op.
        assert!(!state.configure(SetSlideshow::enabled(true), t1));
        // Disabling stops the deadline.
        assert!(state.configure(SetSlideshow::enabled(false), t1));
        assert_eq!(state.next_deadline(), None);
        let info = state.info();
        assert!(!info.enabled);
        assert_eq!(info.interval_ms, 500);
    }

    #[test]
    fn shuffle_is_a_permutation_and_seeded() {
        let a = shuffle_order(10, 1234);
        let b = shuffle_order(10, 1234);
        assert_eq!(a, b);
        let mut sorted = a.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..10).collect::<Vec<_>>());
        assert_eq!(shuffle_order(1, 7), vec![0]);
        assert_eq!(shuffle_order(0, 7), Vec::<usize>::new());
        let c = shuffle_order(10, 9999);
        assert_ne!(a, c);
    }
}
