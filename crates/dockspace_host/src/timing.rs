//! Combine frame work and absolute deadlines in the caller's monotonic time domain.
use crate::session::SessionStamp;
use std::time::Duration;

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
