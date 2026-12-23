use crate::nonnegative_finite;
use dockspace::{LayoutDirection, LogicalPoint, LogicalRect};
use std::time::Duration;

/// Linear edge ramp and scheduling parameters for horizontal auto-scroll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoScrollConfig {
    /// Edge ramp width, capped at a quarter of the visible viewport.
    pub edge_extent: f64,
    /// Maximum rate in logical points per second.
    pub points_per_second: f64,
    /// Requested delay between samples while movement is possible.
    pub wake_interval: Duration,
}

impl Default for AutoScrollConfig {
    fn default() -> Self {
        Self {
            edge_extent: 32.0,
            points_per_second: 600.0,
            wake_interval: Duration::from_millis(16),
        }
    }
}

/// One deterministic update. Native hosts must discard old slots after movement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoScrollStep {
    /// Clamped logical scroll position.
    pub next_offset: f64,
    /// Delay until the next sample, absent when idle or at the limit.
    pub next_wake: Option<Duration>,
    /// The offset changed and native hit testing needs fresh measurements.
    pub needs_slot_resample: bool,
}

pub(crate) fn edge_factor(
    viewport: LogicalRect,
    point: LogicalPoint,
    direction: LayoutDirection,
    extent: f64,
) -> f64 {
    let zone = nonnegative_finite(extent).min(viewport.width() * 0.25);
    if zone <= 0.0 || !viewport.contains(point) {
        return 0.0;
    }
    let left = point.x() - viewport.x();
    let right = viewport.max().x() - point.x();
    let factor = if left < zone {
        left / zone - 1.0
    } else if right < zone {
        1.0 - right / zone
    } else {
        0.0
    };
    match direction {
        LayoutDirection::Ltr => factor,
        LayoutDirection::Rtl => -factor,
    }
}

impl AutoScrollConfig {
    /// Advances within the clipped viewport. A zero elapsed time can still request a wake.
    #[must_use]
    pub fn step(
        self,
        viewport: LogicalRect,
        point: LogicalPoint,
        direction: LayoutDirection,
        offset: f64,
        max_offset: f64,
        dt: Duration,
    ) -> AutoScrollStep {
        let speed = edge_factor(viewport, point, direction, self.edge_extent)
            * nonnegative_finite(self.points_per_second);
        let max = nonnegative_finite(max_offset);
        let offset = nonnegative_finite(offset);
        let current = offset.min(max);
        let next_offset = (current + speed * dt.as_secs_f64()).clamp(0.0, max);
        let moving = (speed > 0.0 && next_offset < max) || (speed < 0.0 && next_offset > 0.0);
        AutoScrollStep {
            next_offset,
            next_wake: moving.then_some(self.wake_interval),
            needs_slot_resample: next_offset.to_bits() != offset.to_bits(),
        }
    }
}
