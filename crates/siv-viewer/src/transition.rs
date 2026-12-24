// SPDX-License-Identifier: GPL-3.0-only
//! Navigation transition state machine: Idle → Pending (target not render-ready yet, old image
//! held on screen) → Running (renderer plays the two-texture transition) → Idle on
//! `transition_end` or the fallback tick.
//!
//! Upstream drew transitions on the UI thread every frame (`src/app/rendering/transitions.rs`,
//! `compute_transition_params`); here the renderer owns the animation and reports completion
//! with the `transition_end` event (see docs/CONTRACT-render.md). Ported rules:
//! `should_start_transition_immediately` / `navigation_is_forward` (wrap-around direction) and
//! the setting clamp. Duration is clamped to 50..=2000 ms per the viewer plan (upstream's
//! settings allow up to 10 s for its UI slider).

use crate::sink::RenderSink;
use siv_render::{
    ImageId, RenderCmd, TransitionStart, TransitionStyle as RenderTransitionStyle,
};
use std::time::{Duration, Instant};

/// Minimum transition duration accepted by [`crate::ViewerCommand::SetTransition`].
pub const TRANSITION_MS_MIN: u32 = 50;
/// Maximum transition duration accepted by this controller (plan §3.2: 50–2000 ms).
pub const TRANSITION_MS_MAX: u32 = 2000;
/// Default transition duration when settings carry none (upstream `default_transition_ms`).
pub const DEFAULT_TRANSITION_MS: u32 = 800;
/// Extra time after the nominal duration before [`crate::ViewerCommand::TransitionTick`]
/// force-finishes a running transition whose `transition_end` event never arrived.
pub const TRANSITION_GRACE: Duration = Duration::from_millis(250);

/// Clamp a transition duration to [`TRANSITION_MS_MIN`, `TRANSITION_MS_MAX`].
pub fn clamp_transition_ms(ms: u32) -> u32 {
    ms.clamp(TRANSITION_MS_MIN, TRANSITION_MS_MAX)
}

/// Upstream settings `TransitionStyle` → renderer `TransitionStyle`.
pub fn render_transition_style(style: siv_core::settings::TransitionStyle) -> RenderTransitionStyle {
    use siv_core::settings::TransitionStyle as Core;
    match style {
        Core::None => RenderTransitionStyle::None,
        Core::Fade => RenderTransitionStyle::Fade,
        Core::ZoomFade => RenderTransitionStyle::ZoomFade,
        Core::Slide => RenderTransitionStyle::Slide,
        Core::Push => RenderTransitionStyle::Push,
        Core::PageFlip => RenderTransitionStyle::PageFlip,
        Core::Ripple => RenderTransitionStyle::Ripple,
        Core::Curtain => RenderTransitionStyle::Curtain,
        Core::Random => RenderTransitionStyle::Random,
    }
}

/// Renderer `TransitionStyle` → upstream settings `TransitionStyle`.
pub fn core_transition_style(style: RenderTransitionStyle) -> siv_core::settings::TransitionStyle {
    use siv_core::settings::TransitionStyle as Core;
    match style {
        RenderTransitionStyle::None => Core::None,
        RenderTransitionStyle::Fade => Core::Fade,
        RenderTransitionStyle::ZoomFade => Core::ZoomFade,
        RenderTransitionStyle::Slide => Core::Slide,
        RenderTransitionStyle::Push => Core::Push,
        RenderTransitionStyle::PageFlip => Core::PageFlip,
        RenderTransitionStyle::Ripple => Core::Ripple,
        RenderTransitionStyle::Curtain => Core::Curtain,
        RenderTransitionStyle::Random => Core::Random,
    }
}

/// Upstream `navigation_is_forward` / `transition_direction_is_next`: forward when the target
/// is reached in fewer-or-equal forward steps (so Prev wraps backward and Last is backward from
/// the first image).
pub fn navigation_is_forward(current_index: usize, target_index: usize, total: usize) -> bool {
    if total == 0 || current_index == target_index {
        return true;
    }
    let forward_steps = (target_index + total - current_index) % total;
    let backward_steps = (current_index + total - target_index) % total;
    forward_steps <= backward_steps
}

/// Snapshot view of the transition state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionInfo {
    /// A transition is playing on the renderer.
    pub active: bool,
    /// Waiting for the target image before starting (old image held on screen).
    pub pending: bool,
    pub style: RenderTransitionStyle,
    pub from: Option<ImageId>,
    pub to: Option<ImageId>,
    pub forward: bool,
    pub duration_ms: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TransitionPhase {
    Idle,
    /// Target image is not render-ready yet; `from` is held on screen (`from_size` is its
    /// logical size for the hold scene).
    Pending {
        target_index: usize,
        from: Option<ImageId>,
        from_size: Option<[u32; 2]>,
        style: RenderTransitionStyle,
        forward: bool,
        duration_ms: u32,
    },
    /// The renderer is playing the transition; `from` and `to` must stay GPU-resident.
    Running {
        target_index: usize,
        from: Option<ImageId>,
        to: ImageId,
        style: RenderTransitionStyle,
        forward: bool,
        duration_ms: u32,
        started: Instant,
    },
}

/// Transition configuration + phase. Owned by `ViewerCore`.
#[derive(Debug, Clone)]
pub struct TransitionState {
    /// Style used for the next navigation.
    pub style: RenderTransitionStyle,
    /// Duration used for the next navigation (clamped 50..=2000 ms).
    pub duration_ms: u32,
    pub phase: TransitionPhase,
    /// GPU image ids dropped from the asset cache while pinned by a transition; they are
    /// dropped on the GPU when the transition ends.
    orphan_gpu_ids: Vec<ImageId>,
}

impl Default for TransitionState {
    fn default() -> Self {
        Self::new(RenderTransitionStyle::None, DEFAULT_TRANSITION_MS)
    }
}

impl TransitionState {
    pub fn new(style: RenderTransitionStyle, duration_ms: u32) -> Self {
        Self {
            style,
            duration_ms: clamp_transition_ms(duration_ms),
            phase: TransitionPhase::Idle,
            orphan_gpu_ids: Vec::new(),
        }
    }

    /// Update style/duration for later navigations. Does not affect a running transition.
    pub fn configure(&mut self, style: RenderTransitionStyle, duration_ms: u32) {
        self.style = style;
        self.duration_ms = clamp_transition_ms(duration_ms);
    }

    pub fn is_idle(&self) -> bool {
        matches!(self.phase, TransitionPhase::Idle)
    }

    pub fn is_pending(&self) -> bool {
        matches!(self.phase, TransitionPhase::Pending { .. })
    }

    pub fn is_running(&self) -> bool {
        matches!(self.phase, TransitionPhase::Running { .. })
    }

    pub fn is_active(&self) -> bool {
        !self.is_idle()
    }

    /// Target index of a pending transition (if any).
    pub fn pending_target(&self) -> Option<usize> {
        match &self.phase {
            TransitionPhase::Pending { target_index, .. } => Some(*target_index),
            _ => None,
        }
    }

    /// Running transition's target index (if any).
    pub fn running_target(&self) -> Option<usize> {
        match &self.phase {
            TransitionPhase::Running { target_index, .. } => Some(*target_index),
            _ => None,
        }
    }

    /// Image ids that must stay GPU-resident because the transition (current or pending)
    /// references them as outgoing (or incoming, while running).
    pub fn pins(&self) -> Vec<ImageId> {
        let mut pins = Vec::new();
        match &self.phase {
            TransitionPhase::Idle => {}
            TransitionPhase::Pending { from, .. } => pins.extend(from.iter().copied()),
            TransitionPhase::Running { from, to, .. } => {
                pins.extend(from.iter().copied());
                pins.push(*to);
            }
        }
        pins
    }

    /// Remember a GPU image that must be dropped once the transition finishes.
    pub fn queue_orphan(&mut self, id: ImageId) {
        if !self.orphan_gpu_ids.contains(&id) {
            self.orphan_gpu_ids.push(id);
        }
    }

    /// Drop orphan ids whose asset is no longer pinned (e.g. after cancelling a pending
    /// transition). Returns the ids to push as `RenderCmd::DropImage`.
    pub fn take_released_orphans(&mut self) -> Vec<ImageId> {
        let pins = self.pins();
        let mut released = Vec::new();
        self.orphan_gpu_ids.retain(|id| {
            if pins.contains(id) {
                true
            } else {
                released.push(*id);
                false
            }
        });
        released
    }

    /// Set a pending transition (target index is remapped by the caller when the file list
    /// changes; `cancel_pending` handles vanished targets).
    pub fn set_pending(
        &mut self,
        target_index: usize,
        from: Option<ImageId>,
        from_size: Option<[u32; 2]>,
        style: RenderTransitionStyle,
        forward: bool,
        duration_ms: u32,
    ) {
        self.phase = TransitionPhase::Pending {
            target_index,
            from,
            from_size,
            style,
            forward,
            duration_ms: clamp_transition_ms(duration_ms),
        };
    }

    /// Push `StartTransition` through `sink` and enter the Running phase. The caller must
    /// already have pushed the target `SetScene`. Returns false (and leaves the state idle)
    /// when the style is `None`.
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        &mut self,
        sink: &dyn RenderSink,
        from: Option<ImageId>,
        to: ImageId,
        target_index: usize,
        forward: bool,
        style: RenderTransitionStyle,
        duration_ms: u32,
        now: Instant,
    ) -> bool {
        if style == RenderTransitionStyle::None {
            self.phase = TransitionPhase::Idle;
            return false;
        }
        let duration_ms = clamp_transition_ms(duration_ms);
        sink.push(RenderCmd::StartTransition(
            TransitionStart::new(style, from, Some(to))
                .with_forward(forward)
                .with_duration_ms(duration_ms),
        ));
        self.phase = TransitionPhase::Running {
            target_index,
            from,
            to,
            style,
            forward,
            duration_ms,
            started: now,
        };
        true
    }

    /// Ask the renderer to abandon a running transition (style None, 0 ms completes on the
    /// next frame and emits `transition_end`). Used when a navigation happens without a new
    /// transition while the renderer still animates the old one.
    pub fn push_cancel_to_renderer(&self, sink: &dyn RenderSink) {
        sink.push(RenderCmd::StartTransition(
            TransitionStart::new(RenderTransitionStyle::None, None, None).with_duration_ms(0),
        ));
    }

    /// Reset to Idle and return every orphan id for immediate GPU drop.
    pub fn reset(&mut self) -> Vec<ImageId> {
        self.phase = TransitionPhase::Idle;
        std::mem::take(&mut self.orphan_gpu_ids)
    }

    /// Nominal end of a running transition (`started + duration`).
    pub fn nominal_deadline(&self) -> Option<Instant> {
        match &self.phase {
            TransitionPhase::Running {
                started,
                duration_ms,
                ..
            } => Some(*started + Duration::from_millis(u64::from(*duration_ms))),
            _ => None,
        }
    }

    /// When the app should call `TransitionTick` if no `transition_end` arrived:
    /// nominal deadline + [`TRANSITION_GRACE`].
    pub fn tick_deadline(&self) -> Option<Instant> {
        self.nominal_deadline().map(|d| d + TRANSITION_GRACE)
    }

    /// True when the running transition is past its deadline + grace.
    pub fn is_overdue(&self, now: Instant) -> bool {
        self.tick_deadline().is_some_and(|d| now >= d)
    }

    pub fn info(&self) -> TransitionInfo {
        match &self.phase {
            TransitionPhase::Idle => TransitionInfo {
                active: false,
                pending: false,
                style: self.style,
                from: None,
                to: None,
                forward: true,
                duration_ms: self.duration_ms,
            },
            TransitionPhase::Pending {
                from,
                style,
                forward,
                duration_ms,
                ..
            } => TransitionInfo {
                active: false,
                pending: true,
                style: *style,
                from: *from,
                to: None,
                forward: *forward,
                duration_ms: *duration_ms,
            },
            TransitionPhase::Running {
                from,
                to,
                style,
                forward,
                duration_ms,
                ..
            } => TransitionInfo {
                active: true,
                pending: false,
                style: *style,
                from: *from,
                to: Some(*to),
                forward: *forward,
                duration_ms: *duration_ms,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sink::RecordingSink;

    #[test]
    fn duration_and_settings_clamp() {
        assert_eq!(clamp_transition_ms(0), 50);
        assert_eq!(clamp_transition_ms(49), 50);
        assert_eq!(clamp_transition_ms(50), 50);
        assert_eq!(clamp_transition_ms(800), 800);
        assert_eq!(clamp_transition_ms(2000), 2000);
        assert_eq!(clamp_transition_ms(10_000), 2000);
        let mut state = TransitionState::new(RenderTransitionStyle::Fade, 5);
        assert_eq!(state.duration_ms, 50);
        state.configure(RenderTransitionStyle::Push, 99_999);
        assert_eq!(state.duration_ms, 2000);
        assert_eq!(state.style, RenderTransitionStyle::Push);
        assert!(state.is_idle());
        assert_eq!(state.pins(), Vec::<ImageId>::new());
    }

    #[test]
    fn style_conversions_round_trip() {
        use siv_core::settings::TransitionStyle as Core;
        for style in [
            Core::None,
            Core::Fade,
            Core::ZoomFade,
            Core::Slide,
            Core::Push,
            Core::PageFlip,
            Core::Ripple,
            Core::Curtain,
            Core::Random,
        ] {
            assert_eq!(core_transition_style(render_transition_style(style)), style);
        }
        for style in [
            RenderTransitionStyle::None,
            RenderTransitionStyle::Fade,
            RenderTransitionStyle::ZoomFade,
            RenderTransitionStyle::Slide,
            RenderTransitionStyle::Push,
            RenderTransitionStyle::PageFlip,
            RenderTransitionStyle::Ripple,
            RenderTransitionStyle::Curtain,
            RenderTransitionStyle::Random,
        ] {
            assert_eq!(render_transition_style(core_transition_style(style)), style);
        }
    }

    #[test]
    fn direction_wraps_like_upstream() {
        assert!(navigation_is_forward(0, 1, 5));
        assert!(!navigation_is_forward(1, 0, 5));
        // Wrap-around: last → first is forward, first → last is backward.
        assert!(navigation_is_forward(4, 0, 5));
        assert!(!navigation_is_forward(0, 4, 5));
        // Tie (even count, opposite side) counts as forward.
        assert!(navigation_is_forward(0, 3, 6));
        assert!(navigation_is_forward(2, 2, 5));
        assert!(navigation_is_forward(0, 1, 0));
    }

    #[test]
    fn begin_pushes_start_transition_and_runs_until_reset() {
        let sink = RecordingSink::new();
        let mut state = TransitionState::new(RenderTransitionStyle::Fade, 800);
        let t0 = Instant::now();
        assert!(state.begin(
            &sink,
            Some(10),
            20,
            1,
            true,
            RenderTransitionStyle::Slide,
            300,
            t0
        ));
        assert!(state.is_running());
        assert_eq!(state.pins(), vec![10, 20]);
        assert_eq!(state.nominal_deadline(), Some(t0 + Duration::from_millis(300)));
        assert_eq!(
            state.tick_deadline(),
            Some(t0 + Duration::from_millis(300) + TRANSITION_GRACE)
        );
        assert!(!state.is_overdue(t0 + Duration::from_millis(300)));
        assert!(state.is_overdue(t0 + Duration::from_millis(300) + TRANSITION_GRACE));
        let info = state.info();
        assert!(info.active && !info.pending);
        assert_eq!(info.style, RenderTransitionStyle::Slide);
        assert_eq!((info.from, info.to), (Some(10), Some(20)));
        assert_eq!(info.duration_ms, 300);
        assert_eq!(sink.len(), 1);
        match &sink.snapshot()[0] {
            RenderCmd::StartTransition(start) => {
                assert_eq!(start.style, RenderTransitionStyle::Slide);
                assert_eq!(start.from, Some(10));
                assert_eq!(start.to, Some(20));
                assert!(start.forward);
                assert_eq!(start.duration_ms, 300);
            }
            other => panic!("unexpected command: {other:?}"),
        }
        // Pinned images evicted while running become orphans and are dropped on reset;
        // an unpinned orphan is released immediately.
        state.queue_orphan(10);
        state.queue_orphan(99);
        assert_eq!(state.take_released_orphans(), vec![99]);
        state.push_cancel_to_renderer(&sink);
        let released = state.reset();
        assert_eq!(released, vec![10]);
        assert!(state.is_idle());
        assert!(matches!(
            &sink.snapshot()[1],
            RenderCmd::StartTransition(start)
                if start.style == RenderTransitionStyle::None && start.duration_ms == 0
        ));
    }

    #[test]
    fn begin_with_none_style_stays_idle_and_pending_pins_from() {
        let sink = RecordingSink::new();
        let mut state = TransitionState::new(RenderTransitionStyle::None, 800);
        let t0 = Instant::now();
        assert!(!state.begin(
            &sink,
            Some(1),
            2,
            1,
            true,
            RenderTransitionStyle::None,
            800,
            t0
        ));
        assert!(state.is_idle());
        assert!(sink.is_empty());

        state.set_pending(3, Some(7), Some([100, 50]), RenderTransitionStyle::Ripple, false, 9999);
        assert!(state.is_pending());
        assert_eq!(state.pending_target(), Some(3));
        assert_eq!(state.pins(), vec![7]);
        let info = state.info();
        assert!(info.pending && !info.active);
        assert_eq!(info.from, Some(7));
        assert_eq!(info.to, None);
        assert_eq!(info.duration_ms, 2000, "pending duration is clamped");
        assert!(!info.forward);
        // Cancelling pending releases pinned orphans through take_released_orphans.
        state.queue_orphan(7);
        state.set_pending(4, None, None, RenderTransitionStyle::Fade, true, 100);
        assert_eq!(state.take_released_orphans(), vec![7]);
    }
}
