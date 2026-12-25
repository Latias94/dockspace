//! Combine frame work and absolute deadlines in the caller's monotonic time domain.
use crate::session::SessionStamp;
use std::time::Duration;

/// Default dwell before showing a hovered resize handle.
pub const DEFAULT_HOVER_REVEAL_DELAY: Duration = Duration::from_millis(130);

/// Visible target and scheduling information after a hover sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoverRevealUpdate<Target> {
    /// Target to highlight now.
    pub revealed: Option<Target>,
    /// Absolute time to sample again while waiting.
    pub next_deadline: Option<Duration>,
    /// Whether the visible highlight changed.
    pub changed: bool,
}

/// Delays a hover highlight using only monotonic timestamps supplied by the caller.
#[derive(Clone, Debug)]
pub struct HoverRevealTimer<Target> {
    delay: Duration,
    hovered: Option<Target>,
    deadline: Option<Duration>,
}

impl<Target> Default for HoverRevealTimer<Target> {
    fn default() -> Self {
        Self::new(DEFAULT_HOVER_REVEAL_DELAY)
    }
}

impl<Target> HoverRevealTimer<Target> {
    /// Creates an idle timer. A zero delay reveals immediately.
    pub const fn new(delay: Duration) -> Self {
        Self {
            delay,
            hovered: None,
            deadline: None,
        }
    }

    /// Returns the visible target, if the delay has elapsed on an update.
    pub fn revealed(&self) -> Option<&Target> {
        self.hovered.as_ref().filter(|_| self.deadline.is_none())
    }

    /// Clears a pending or visible hover and reports whether either existed.
    pub fn reset(&mut self) -> bool {
        self.deadline = None;
        self.hovered.take().is_some()
    }

    /// Schedules one wake while pending and requests a frame if the sample is overdue.
    pub fn into_frame_demand(&self, now: Duration) -> FrameDemand {
        FrameDemand {
            animate: self.deadline.is_some_and(|deadline| now >= deadline),
            next_deadline: self.deadline,
            resample_pointer: false,
        }
    }

    /// Samples the current target. Moving between targets starts a fresh delay.
    pub fn update(&mut self, hovered: Option<Target>, now: Duration) -> HoverRevealUpdate<Target>
    where
        Target: PartialEq + Clone,
    {
        let mut changed = false;
        if self.hovered != hovered {
            changed = self.revealed().is_some();
            self.deadline = hovered.as_ref().map(|_| now.saturating_add(self.delay));
            self.hovered = hovered;
        }
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.deadline = None;
            changed = true;
        }
        HoverRevealUpdate {
            revealed: self.revealed().cloned(),
            next_deadline: self.deadline,
            changed,
        }
    }
}

/// Independent reasons to schedule work. Dwell continues with animation disabled.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameDemand {
    /// Request another animation frame.
    pub animate: bool,
    /// Earliest absolute timer deadline.
    pub next_deadline: Option<Duration>,
    /// Discard stale slot verdicts until fresh pointer geometry arrives.
    pub resample_pointer: bool,
}

impl FrameDemand {
    /// Collect layout motion and dwell separately, including on motion-free builds.
    pub fn from_frame(core: &dockspace::Dockspace, layout: &dockspace::SurfaceLayout) -> Self {
        Self {
            animate: layout.motion_active,
            next_deadline: core.next_timer_deadline(),
            resample_pointer: false,
        }
    }

    /// Combine independent work without postponing a deadline.
    #[must_use]
    pub fn merge(self, other: Self) -> Self {
        Self {
            animate: self.animate || other.animate,
            resample_pointer: self.resample_pointer || other.resample_pointer,
            next_deadline: self
                .next_deadline
                .into_iter()
                .chain(other.next_deadline)
                .min(),
        }
    }

    /// Translate a relative scroll delay into an absolute deadline.
    #[cfg(feature = "chrome")]
    #[cfg_attr(docsrs, doc(cfg(feature = "chrome")))]
    pub fn scroll(now: Duration, step: dockspace_chrome::AutoScrollStep) -> Self {
        Self {
            animate: false,
            next_deadline: step.next_wake.map(|dt| now.saturating_add(dt)),
            resample_pointer: step.needs_slot_resample,
        }
    }

    /// Capture the pending timer for a particular window lifetime.
    pub fn timer(self, stamp: SessionStamp) -> Option<FrameTimer> {
        Some(FrameTimer {
            stamp,
            deadline: self.next_deadline?,
        })
    }
}

/// A wakeup bound to a session, instance and deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameTimer {
    stamp: SessionStamp,
    deadline: Duration,
}

impl FrameTimer {
    /// Reject callbacks from replaced windows and cancelled or rearmed timers.
    pub fn due(self, current: SessionStamp, demand: FrameDemand, now: Duration) -> bool {
        self.stamp == current && demand.next_deadline == Some(self.deadline) && now >= self.deadline
    }
}
