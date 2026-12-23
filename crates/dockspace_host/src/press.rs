//! Presented-frame capture shared by native and custom widgets.
use crate::session::SessionStamp;
use dockspace::LogicalPoint;
use std::time::Duration;

/// Distance threshold in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SlopMetric {
    /// Maximum axis travel.
    Chebyshev(f64),
    /// Radial travel.
    Euclidean(f64),
}

impl SlopMetric {
    /// Whether the pointer has crossed the drag threshold.
    ///
    /// Zero or negative thresholds require strictly positive pointer movement so stationary
    /// clicks never misclassify as drags; `NaN` falls back to the default 5pt threshold.
    pub fn crossed(self, start: LogicalPoint, end: LogicalPoint) -> bool {
        let dx = (end.x() - start.x()).abs();
        let dy = (end.y() - start.y()).abs();
        let (dist, threshold) = match self {
            Self::Chebyshev(d) => (dx.max(dy), d),
            Self::Euclidean(d) => (dx.hypot(dy), d),
        };
        if threshold.is_nan() {
            dist >= 5.0
        } else if threshold <= 0.0 {
            dist > 0.0
        } else {
            dist >= threshold
        }
    }
}

/// When to deliver a middle click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MiddleClickTrigger {
    /// Fire once at pointer down.
    OnPress,
    /// Require a matching up on the captured target.
    OnRelease,
}

/// Toolkit interaction conventions.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PressPolicy {
    /// Drag threshold.
    pub slop: SlopMetric,
    /// Middle button timing.
    pub middle: MiddleClickTrigger,
    /// Maximum interval for synthetic double clicks.
    pub double_click_interval: Duration,
}

impl Default for PressPolicy {
    fn default() -> Self {
        Self {
            slop: SlopMetric::Euclidean(5.0),
            middle: MiddleClickTrigger::OnRelease,
            double_click_interval: Duration::from_millis(400),
        }
    }
}

/// The identity of a presented input layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PressContext {
    /// Current installation and surface lifetime.
    pub stamp: SessionStamp,
    /// Popup generation. Include closed generations if the popup can open and close between samples.
    pub popup: Option<u64>,
}

/// Captured button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    /// Select, drag or invoke.
    Primary,
    /// Close a tab.
    Middle,
}

/// Pointer observation in one monotonic time domain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerSample {
    /// Surface-local pointer position.
    pub point: LogicalPoint,
    /// Caller time.
    pub now: Duration,
}

/// Result of a capture transition. Targets always come from pointer down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PressOutcome<T> {
    /// No operation yet, or capture cancelled.
    None,
    /// Matching primary release.
    Click(T),
    /// Matching repeated press.
    DoubleClick(T),
    /// Middle action at the configured trigger.
    Middle(T),
    /// Drag handoff with the original press point.
    Drag(T, LogicalPoint),
}

struct Capture<T> {
    target: T,
    button: Button,
    start: PointerSample,
    draggable: bool,
}

/// Owns pointer capture and click history. Hand off active drags to the core once.
pub struct PressTracker<T> {
    policy: PressPolicy,
    context: Option<PressContext>,
    capture: Option<Capture<T>>,
    last: Option<(T, PointerSample)>,
}

impl<T: PartialEq + Clone> PressTracker<T> {
    /// Start idle.
    pub fn new(policy: PressPolicy) -> Self {
        Self {
            policy,
            context: None,
            capture: None,
            last: None,
        }
    }

    /// Cancel on focus loss or keyboard takeover.
    pub fn cancel(&mut self) {
        self.capture = None;
        self.last = None;
    }

    /// Invalidate both capture and click history at a generation change.
    pub fn sync(&mut self, ctx: PressContext) {
        if self.context != Some(ctx) {
            self.cancel();
            self.context = Some(ctx);
        }
    }

    /// Original target, including a pending close button.
    pub fn captured(&self) -> Option<&T> {
        self.capture.as_ref().map(|c| &c.target)
    }

    /// Most recent successful primary click in this context.
    pub fn last_click(&self) -> Option<&T> {
        self.last.as_ref().map(|(target, _)| target)
    }

    /// Target, position and timestamp of the last matching primary release.
    /// The next press consumes this history for double-click recognition.
    pub fn last_release(&self) -> Option<(&T, PointerSample)> {
        self.last.as_ref().map(|(target, sample)| (target, *sample))
    }

    /// Whether a primary press at `sample` on `target` would qualify as a double click
    /// against the currently retained click history (covering both native and synthetic counts).
    #[must_use]
    pub fn would_double_click(
        &self,
        target: &T,
        sample: PointerSample,
        click_count: Option<u32>,
    ) -> bool {
        let repeated = self.last.as_ref().is_some_and(|(old, p)| {
            old == target
                && !self.policy.slop.crossed(p.point, sample.point)
                && sample
                    .now
                    .checked_sub(p.now)
                    .is_some_and(|d| d < self.policy.double_click_interval)
        });
        click_count.map_or(repeated, |n| {
            n == 2 && self.last.as_ref().is_none_or(|(old, _)| old == target)
        })
    }

    /// Supply native click count when available. Otherwise use synthetic timing.
    pub fn press(
        &mut self,
        ctx: PressContext,
        target: T,
        button: Button,
        sample: PointerSample,
        click_count: Option<u32>,
        draggable: bool,
    ) -> PressOutcome<T> {
        self.sync(ctx);
        self.capture = None;
        let previous = self.last.take();
        if button == Button::Middle {
            if self.policy.middle == MiddleClickTrigger::OnPress {
                return PressOutcome::Middle(target);
            }
        } else {
            let repeated = previous.as_ref().is_some_and(|(old, p)| {
                *old == target
                    && !self.policy.slop.crossed(p.point, sample.point)
                    && sample
                        .now
                        .checked_sub(p.now)
                        .is_some_and(|d| d < self.policy.double_click_interval)
            });
            if click_count.map_or(repeated, |n| {
                n == 2 && previous.as_ref().is_none_or(|(old, _)| *old == target)
            }) {
                return PressOutcome::DoubleClick(target);
            }
        }
        self.capture = Some(Capture {
            target,
            button,
            start: sample,
            draggable,
        });
        PressOutcome::None
    }

    /// Start a pending drag once. Travel cancels a button press even if the pointer returns.
    pub fn motion(&mut self, ctx: PressContext, point: LogicalPoint) -> PressOutcome<T> {
        self.sync(ctx);
        if let Some(c) = self
            .capture
            .take_if(|c| self.policy.slop.crossed(c.start.point, point))
            && c.draggable
            && c.button == Button::Primary
        {
            return PressOutcome::Drag(c.target, c.start.point);
        }
        PressOutcome::None
    }

    /// Compare with the current hit, never dispatch to a replacement hit.
    pub fn release(
        &mut self,
        ctx: PressContext,
        hit: Option<&T>,
        button: Button,
        sample: PointerSample,
    ) -> PressOutcome<T> {
        self.sync(ctx);
        let Some(c) = self.capture.take_if(|c| c.button == button) else {
            return PressOutcome::None;
        };
        if self.policy.slop.crossed(c.start.point, sample.point) || hit != Some(&c.target) {
            return PressOutcome::None;
        }
        if button == Button::Middle {
            return PressOutcome::Middle(c.target);
        }
        self.last = Some((c.target.clone(), sample));
        PressOutcome::Click(c.target)
    }
}
