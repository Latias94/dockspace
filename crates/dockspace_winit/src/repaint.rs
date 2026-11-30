use std::{collections::HashMap, hash::Hash};

use web_time::Instant;
use winit::event_loop::ControlFlow;

/// Retains the earliest requested repaint deadline for one host window.
///
/// Capture an absolute deadline when a repaint is requested, before sending it
/// through an event-loop proxy. Applying the original delay after event delivery
/// would postpone repainting by the queue's latency.
#[derive(Clone, Debug, Default)]
pub struct RepaintScheduler {
    requested: Option<Instant>,
    not_before: Option<Instant>,
}

impl RepaintScheduler {
    /// Requests a repaint no later than this absolute deadline.
    pub fn request(&mut self, deadline: Instant) {
        self.requested = Some(
            self.requested
                .map_or(deadline, |current| current.min(deadline)),
        );
    }

    /// Paces scheduled work until `deadline` without scheduling a repaint by itself.
    ///
    /// A host may still draw immediately in response to a window event.
    pub fn defer_until(&mut self, deadline: Instant) {
        self.not_before = Some(deadline);
    }

    /// Removes recovery pacing while preserving the outstanding request, if any.
    pub fn resume(&mut self) {
        self.not_before = None;
    }

    /// Reports whether recovery pacing still blocks a frame at `now`.
    #[must_use]
    pub fn is_deferred(&self, now: Instant) -> bool {
        self.not_before.is_some_and(|deadline| now < deadline)
    }

    /// Returns the earliest outstanding deadline, suitable for `ControlFlow::WaitUntil`.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.requested.map(|requested| {
            self.not_before
                .map_or(requested, |not_before| requested.max(not_before))
        })
    }

    /// Consumes an expired deadline once, returning whether a repaint is due.
    #[must_use]
    pub fn take_due(&mut self, now: Instant) -> bool {
        if self.deadline().is_some_and(|deadline| deadline <= now) {
            self.requested = None;
            true
        } else {
            false
        }
    }

    /// Clears requests satisfied by this frame, preserving future deadlines.
    ///
    /// Call this before running the UI so requests emitted by that run remain pending.
    pub fn frame_started(&mut self, now: Instant) {
        if self.requested.is_some_and(|deadline| deadline <= now) {
            self.requested = None;
        }
    }
}

/// Tracks independent repaint deadlines and recovery pacing for application windows.
#[derive(Clone, Debug)]
pub struct MultiWindowRepaintScheduler<K> {
    windows: HashMap<K, RepaintScheduler>,
}

impl<K> Default for MultiWindowRepaintScheduler<K> {
    fn default() -> Self {
        Self {
            windows: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash + Copy> MultiWindowRepaintScheduler<K> {
    /// Returns the scheduler for a window, creating an idle entry if needed.
    pub fn for_window(&mut self, window: K) -> &mut RepaintScheduler {
        self.windows.entry(window).or_default()
    }

    /// Forgets a closed window and any of its pending work.
    pub fn remove(&mut self, window: K) {
        self.windows.remove(&window);
    }

    /// Returns the earliest effective repaint deadline across the windows.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.windows
            .values()
            .filter_map(RepaintScheduler::deadline)
            .min()
    }

    /// Returns `WaitUntil` for the earliest deadline, or `Wait` when idle.
    #[must_use]
    pub fn control_flow(&self) -> ControlFlow {
        self.deadline()
            .map_or(ControlFlow::Wait, ControlFlow::WaitUntil)
    }

    /// Yields due windows in unspecified order, consuming each request as it is yielded.
    pub fn take_due(&mut self, now: Instant) -> impl Iterator<Item = K> + '_ {
        self.windows
            .iter_mut()
            .filter_map(move |(&window, scheduler)| scheduler.take_due(now).then_some(window))
    }
}
