// SPDX-License-Identifier: GPL-3.0-only
//! Animation playback state (GIF / APNG / WebP / HDR animation): current frame, per-frame
//! delays and the next-frame deadline.
//!
//! Ported from upstream `AnimationPlayback` (`src/app/types.rs`) and
//! `next_animation_repaint_after` (`src/app/image_management/display_mode.rs`). Upstream
//! uploaded every frame as its own texture; here frames share one `ImageId` and the current
//! frame is re-uploaded on each `AnimationTick` (the bridge's replacement upload keeps the
//! previous texture visible until the new rows are written).

use std::sync::Arc;
use std::time::{Duration, Instant};

/// Default frame delay (upstream `DEFAULT_ANIMATION_DELAY_MS` = 100 ms).
pub const DEFAULT_FRAME_DELAY_MS: u64 = siv_core::constants::DEFAULT_ANIMATION_DELAY_MS as u64;
/// Delays at or below this are replaced by the default (upstream
/// `MIN_ANIMATION_DELAY_THRESHOLD_MS` = 10 ms).
pub const MIN_FRAME_DELAY_MS: u64 = siv_core::constants::MIN_ANIMATION_DELAY_THRESHOLD_MS as u64;

/// Clamp a decoded frame delay the same way the loader does: `<= 10 ms` (or zero) → 100 ms.
pub fn clamp_frame_delay(delay: Duration) -> Duration {
    if delay <= Duration::from_millis(MIN_FRAME_DELAY_MS) {
        Duration::from_millis(DEFAULT_FRAME_DELAY_MS)
    } else {
        delay
    }
}

/// Playback state of the currently displayed animated image.
#[derive(Debug, Clone)]
pub struct AnimationState {
    /// Index in the file list this animation belongs to.
    pub index: usize,
    /// Currently displayed frame.
    pub frame: usize,
    /// Total frame count.
    pub frame_count: usize,
    /// Per-frame display duration (clamped with [`clamp_frame_delay`]).
    pub delays: Arc<Vec<Duration>>,
    /// When the current frame started displaying.
    pub frame_started: Instant,
}

impl AnimationState {
    /// Create playback at frame 0 starting at `now`. Returns `None` when there are no frames.
    pub fn new(
        index: usize,
        delays: Arc<Vec<Duration>>,
        now: Instant,
    ) -> Option<Self> {
        let frame_count = delays.len();
        if frame_count == 0 {
            return None;
        }
        Some(Self {
            index,
            frame: 0,
            frame_count,
            delays,
            frame_started: now,
        })
    }

    /// Display duration of the current frame.
    pub fn frame_delay(&self) -> Duration {
        self.delays
            .get(self.frame)
            .copied()
            .map(clamp_frame_delay)
            .unwrap_or_else(|| Duration::from_millis(DEFAULT_FRAME_DELAY_MS))
    }

    /// When the current frame should be replaced by the next one.
    pub fn deadline(&self) -> Instant {
        self.frame_started + self.frame_delay()
    }

    /// Time until the next frame is due at `now` (zero when already due).
    pub fn remaining(&self, now: Instant) -> Duration {
        self.deadline().saturating_duration_since(now)
    }

    /// True when playback actually advances (more than one frame).
    pub fn is_playing(&self) -> bool {
        self.frame_count > 1
    }

    /// Advance the current frame while its deadline has passed. The frame start keeps the
    /// remainder of elapsed time so playback does not drift; a long stall skips frames but is
    /// resynced to `now` after a full loop. Returns the new frame index when it changed.
    pub fn advance(&mut self, now: Instant) -> Option<usize> {
        if self.frame_count <= 1 || now < self.deadline() {
            return None;
        }
        let start_frame = self.frame;
        let mut guard = 0usize;
        while now >= self.deadline() && guard <= self.frame_count {
            self.frame_started += self.frame_delay();
            self.frame = (self.frame + 1) % self.frame_count;
            guard += 1;
        }
        if now >= self.deadline() {
            // More than one full loop behind: jump to a fresh frame boundary.
            self.frame_started = now;
        }
        if self.frame != start_frame {
            Some(self.frame)
        } else {
            None
        }
    }

    /// Restart playback at frame 0 at `now`.
    pub fn restart(&mut self, now: Instant) {
        self.frame = 0;
        self.frame_started = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delays(ms: &[u64]) -> Arc<Vec<Duration>> {
        Arc::new(ms.iter().map(|ms| Duration::from_millis(*ms)).collect())
    }

    #[test]
    fn delay_clamping_matches_loader_defaults() {
        assert_eq!(clamp_frame_delay(Duration::ZERO), Duration::from_millis(100));
        assert_eq!(clamp_frame_delay(Duration::from_millis(10)), Duration::from_millis(100));
        assert_eq!(clamp_frame_delay(Duration::from_millis(11)), Duration::from_millis(11));
        assert_eq!(clamp_frame_delay(Duration::from_millis(250)), Duration::from_millis(250));
    }

    #[test]
    fn new_returns_none_without_frames() {
        assert!(AnimationState::new(0, Arc::new(Vec::new()), Instant::now()).is_none());
        let single = AnimationState::new(3, delays(&[40, 80]), Instant::now()).unwrap();
        assert_eq!(single.frame_count, 2);
        assert_eq!(single.frame, 0);
        assert!(single.is_playing());
        assert!(!AnimationState::new(0, delays(&[40]), Instant::now()).unwrap().is_playing());
    }

    #[test]
    fn advance_respects_frame_deadline_and_keeps_remainder() {
        let t0 = Instant::now();
        let mut anim = AnimationState::new(0, delays(&[100, 50, 200]), t0).unwrap();
        let deadline = anim.deadline();
        assert_eq!(deadline, t0 + Duration::from_millis(100));
        assert_eq!(anim.advance(t0 + Duration::from_millis(99)), None);
        // 30 ms late: frame 1 starts at the old deadline, 30 ms already consumed.
        assert_eq!(anim.advance(t0 + Duration::from_millis(130)), Some(1));
        assert_eq!(anim.frame, 1);
        assert_eq!(anim.deadline(), t0 + Duration::from_millis(150));
        assert_eq!(anim.remaining(t0 + Duration::from_millis(130)), Duration::from_millis(20));
        // Not yet due for frame 2.
        assert_eq!(anim.advance(t0 + Duration::from_millis(149)), None);
        assert_eq!(anim.advance(t0 + Duration::from_millis(150)), Some(2));
        assert_eq!(anim.advance(t0 + Duration::from_millis(350)), Some(0));
        assert_eq!(anim.frame, 0);
        assert_eq!(anim.deadline(), t0 + Duration::from_millis(450));
    }

    #[test]
    fn long_stall_skips_frames_and_resyncs() {
        let t0 = Instant::now();
        let mut anim = AnimationState::new(0, delays(&[100, 100, 100]), t0).unwrap();
        let now = t0 + Duration::from_millis(1000);
        let frame = anim.advance(now);
        assert!(frame.is_some());
        assert!(anim.deadline() > now, "resynced to now");
        assert!(anim.deadline() <= now + Duration::from_millis(100));
        anim.restart(now);
        assert_eq!(anim.frame, 0);
        assert_eq!(anim.frame_started, now);
    }

    #[test]
    fn single_frame_or_unclamped_delays_never_spin() {
        let t0 = Instant::now();
        // Zero delay is clamped to 100 ms so advance cannot loop forever.
        let mut anim = AnimationState::new(0, delays(&[0, 0]), t0).unwrap();
        assert_eq!(anim.advance(t0 + Duration::from_millis(100)), Some(1));
        assert_eq!(anim.deadline(), t0 + Duration::from_millis(200));
        let mut single = AnimationState::new(0, delays(&[10]), t0).unwrap();
        assert_eq!(single.advance(t0 + Duration::from_secs(5)), None);
    }
}
