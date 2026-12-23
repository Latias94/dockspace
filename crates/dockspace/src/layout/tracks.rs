//! Track extents and splitter geometry shared by splits and grids.

use super::SolvedSplitter;
use crate::error::DockError;
use crate::geometry::{Axis, LogicalPoint, LogicalRect, scaled_sum, weight_share};
use crate::ids::{NodeId, RootId, SplitterId};
use crate::policy::{LayoutConfig, PaneOverflowPolicy};

/// Shared placement math for split tracks and both Grid axes.
#[derive(Clone, Copy)]
pub(super) struct TrackLayout {
    bounds: LogicalRect,
    axis: Axis,
    pub(super) separator: f64,
    pub(super) available: f64,
    compress: bool,
    pub(super) gaps_clipped: bool,
    hit_extent: f64,
    draw_thickness: f64,
}

impl TrackLayout {
    pub(super) fn new(
        bounds: LogicalRect,
        axis: Axis,
        count: usize,
        config: &LayoutConfig,
    ) -> Self {
        let span = bounds.axis_extent(axis);
        let gaps = count.saturating_sub(1) as f64;
        let compress = config.overflow_policy == PaneOverflowPolicy::Compress;
        let preferred = config.nominal_separator();
        let separator = if compress && gaps > 0.0 {
            preferred.min(span / gaps)
        } else {
            preferred
        };
        Self {
            bounds,
            axis,
            separator,
            available: (span - separator * gaps).max(0.0),
            compress,
            gaps_clipped: separator < preferred,
            hit_extent: config.splitter_hit_extent.max(separator).min(f64::MAX),
            draw_thickness: config.visual_splitter_thickness(separator),
        }
    }

    pub(super) fn origin(self) -> f64 {
        match self.axis {
            Axis::Horizontal => self.bounds.x(),
            Axis::Vertical => self.bounds.y(),
        }
    }

    pub(super) fn rect(self, start: f64, extent: f64) -> Result<LogicalRect, DockError> {
        let rect = match self.axis {
            Axis::Horizontal => layout_rect(start, self.bounds.y(), extent, self.bounds.height())?,
            Axis::Vertical => layout_rect(self.bounds.x(), start, self.bounds.width(), extent)?,
        };
        Ok(if self.compress {
            rect.clamp_to(self.bounds)
        } else {
            rect
        })
    }

    pub(super) fn divider(self, position: f64) -> Result<(LogicalRect, LogicalRect), DockError> {
        let pad = (self.hit_extent - self.separator) * 0.5;
        Ok((
            self.rect(
                position + (self.separator - self.draw_thickness) * 0.5,
                self.draw_thickness,
            )?,
            self.rect((position - pad).max(-f64::MAX), self.hit_extent)?,
        ))
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn grid_track_rects(
    tracks: TrackLayout,
    extents: &[f64],
    reverse: bool,
    node: NodeId,
    root: RootId,
    operable: bool,
    splitters: &mut Vec<SolvedSplitter>,
    rects: &mut [LogicalRect],
) -> Result<(), DockError> {
    let ordered = |position| {
        if reverse {
            extents.len() - 1 - position
        } else {
            position
        }
    };

    let mut cursor = tracks.origin();
    for position in 0..extents.len() {
        let index = ordered(position);
        let before_bounds = tracks.rect(cursor, extents[index])?;
        rects[index] = before_bounds;
        cursor = (cursor + extents[index]).min(f64::MAX);
        if position + 1 < extents.len() {
            let next = ordered(position + 1);
            let (draw_bounds, hit_bounds) = tracks.divider(cursor)?;
            cursor = (cursor + tracks.separator).min(f64::MAX);
            splitters.push(SolvedSplitter {
                id: SplitterId::GridTrack {
                    node,
                    axis: tracks.axis,
                    index: index.min(next),
                },
                root,
                axis: tracks.axis,
                draw_bounds,
                hit_bounds,
                before_bounds,
                after_bounds: tracks.rect(cursor, extents[next])?,
                operable,
            });
        }
    }
    Ok(())
}

/// Zero-allocation stack fast path of [`solve_track_extents`] for 2-way splits.
pub(super) fn solve_track_extents_two(
    available: f64,
    weights: [f64; 2],
    mins: [f64; 2],
    maxs: [Option<f64>; 2],
    prefer_central: Option<usize>,
    overflow: PaneOverflowPolicy,
) -> ([f64; 2], bool) {
    let available = available.max(0.0);
    let eff = [
        {
            let m = mins[0].max(0.0);
            maxs[0].map_or(m, |mx| m.min(mx.max(0.0)))
        },
        {
            let m = mins[1].max(0.0);
            maxs[1].map_or(m, |mx| m.min(mx.max(0.0)))
        },
    ];
    let min_total = scaled_sum(eff.into_iter());
    let infeasible = min_total.is_some_and(|(scale, sum)| sum > (available + 1e-6) / scale);
    if infeasible {
        return match overflow {
            PaneOverflowPolicy::Clip => (eff, true),
            PaneOverflowPolicy::Compress => {
                (eff.map(|m| available * weight_share(m, min_total, 2)), true)
            }
        };
    }

    let w0 = weights[0].max(0.0);
    let w1 = weights[1].max(0.0);
    let weight_sum = scaled_sum([w0, w1].into_iter());
    let raw0 = available * weight_share(w0, weight_sum, 2);
    let raw1 = available * weight_share(w1, weight_sum, 2);
    let mut extents = [
        raw0.clamp(eff[0], maxs[0].unwrap_or(f64::INFINITY)),
        raw1.clamp(eff[1], maxs[1].unwrap_or(f64::INFINITY)),
    ];

    for _ in 0..4 {
        let mut delta = available - (extents[0] + extents[1]);
        if !delta.is_finite() || delta.abs() <= 1e-7 {
            break;
        }
        let can_move = |i: usize, d: f64, exts: [f64; 2]| -> bool {
            if d > 0.0 {
                maxs[i].is_none_or(|mx| exts[i] < mx - 1e-9)
            } else {
                exts[i] > eff[i] + 1e-9
            }
        };
        if let Some(ci) = prefer_central
            && can_move(ci, delta, extents)
        {
            let hi = maxs[ci].unwrap_or(f64::INFINITY);
            let next = (extents[ci] + delta).clamp(eff[ci], hi);
            delta -= next - extents[ci];
            extents[ci] = next;
            if delta.abs() <= 1e-7 {
                break;
            }
        }
        let m0 = can_move(0, delta, extents);
        let m1 = can_move(1, delta, extents);
        if !m0 && !m1 {
            break;
        }
        let free_w = scaled_sum(
            [(w0, m0), (w1, m1)]
                .into_iter()
                .filter_map(|(w, can_move)| (can_move && w > 0.0).then_some(w)),
        );
        let free_n = usize::from(m0) + usize::from(m1);
        let mut progressed = false;
        for (i, eligible) in [(0, m0), (1, m1)] {
            if !eligible {
                continue;
            }
            let wi = if i == 0 { w0 } else { w1 };
            let share = weight_share(wi, free_w, free_n);
            let hi = maxs[i].unwrap_or(f64::INFINITY);
            let next = (extents[i] + delta * share).clamp(eff[i], hi);
            if (next - extents[i]).abs() > 1e-12 {
                progressed = true;
            }
            extents[i] = next;
        }
        if !progressed {
            break;
        }
    }

    (extents, false)
}

/// Solves N weighted tracks within `available` space subject to per-track `mins` and optional `maxs`.
///
/// Returns `(extents, infeasible)`, where `infeasible` is `true` whenever `sum(mins) > available`
/// (whether under [`PaneOverflowPolicy::Clip`] or [`PaneOverflowPolicy::Compress`]).
pub(super) fn solve_track_extents(
    available: f64,
    weights: &[f64],
    limits: &[Limit],
    prefer_central: Option<usize>,
    overflow: PaneOverflowPolicy,
    extents: &mut [f64],
) -> bool {
    let n = weights.len();
    let available = available.max(0.);
    let min = |i: usize| {
        let m = limits[i].min.max(0.);
        limits[i].max.map_or(m, |mx| m.min(mx.max(0.)))
    };

    // Overflow-safe check for `sum(effective_mins) > available + 1e-6` even when inputs approach `f64::MAX`.
    let min_total = scaled_sum((0..n).map(min));
    let infeasible = min_total.is_some_and(|(scale, sum)| sum > (available + 1e-6) / scale);

    if infeasible {
        for (i, extent) in extents.iter_mut().enumerate() {
            *extent = match overflow {
                PaneOverflowPolicy::Clip => min(i),
                PaneOverflowPolicy::Compress => available * weight_share(min(i), min_total, n),
            };
        }
        return true;
    }
    let weight_sum = scaled_sum(weights.iter().copied().map(|w| w.max(0.0)));
    for (i, extent) in extents.iter_mut().enumerate() {
        let raw = available * weight_share(weights[i], weight_sum, n);
        *extent = raw.clamp(min(i), limits[i].max.unwrap_or(f64::INFINITY));
    }

    // Direction-aware redistribution: tracks clamped at `min` remain eligible to GROW when `delta > 0`,
    // and tracks clamped at `max` remain eligible to SHRINK when `delta < 0`.
    for _ in 0..=(n * 2 + 2) {
        let current_sum: f64 = extents.iter().sum();
        let mut delta = available - current_sum;
        if !delta.is_finite() || delta.abs() <= 1e-7 {
            break;
        }

        let can_move = |i: usize, d: f64, exts: &[f64]| -> bool {
            if d > 0.0 {
                limits[i].max.is_none_or(|mx| exts[i] < mx - 1e-9)
            } else {
                exts[i] > min(i) + 1e-9
            }
        };

        // PreferCentral absorbs surplus or yields deficit first if it has capacity in `delta`'s direction.
        if let Some(ci) = prefer_central
            && can_move(ci, delta, extents)
        {
            let hi = limits[ci].max.unwrap_or(f64::INFINITY);
            let next = (extents[ci] + delta).clamp(min(ci), hi);
            let used = next - extents[ci];
            extents[ci] = next;
            delta -= used;
            if delta.abs() <= 1e-7 {
                break;
            }
        }

        let eligible = (0..n).filter(|&i| can_move(i, delta, extents));
        let free_count = eligible.clone().count();
        if free_count == 0 {
            break;
        }
        let free_weight_sum = scaled_sum(eligible.map(|i| weights[i].max(0.0)));
        let mut any_progress = false;
        for i in 0..n {
            if !can_move(i, delta, extents) {
                continue;
            }
            let share = weight_share(weights[i], free_weight_sum, free_count);
            let hi = limits[i].max.unwrap_or(f64::INFINITY);
            let next = (extents[i] + delta * share).clamp(min(i), hi);
            if (next - extents[i]).abs() > 1e-12 {
                any_progress = true;
            }
            extents[i] = next;
        }
        if !any_progress {
            break;
        }
    }

    false
}

/// Saturates an overhanging layout endpoint at the largest representable coordinate.
/// Clip can place whole tracks beyond the viewport even with valid, finite minimum sizes.
pub(super) fn layout_rect(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<LogicalRect, DockError> {
    Ok(LogicalRect::from_min_max(
        LogicalPoint::new(x, y)?,
        LogicalPoint::new((x + width).min(f64::MAX), (y + height).min(f64::MAX))?,
    )?)
}

#[derive(Clone, Copy, Default)]
pub(super) struct Limit {
    pub min: f64,
    pub max: Option<f64>,
    seen: bool,
}
impl Limit {
    pub fn include(&mut self, min: f64, max: Option<f64>) {
        self.min = self.min.max(min);
        self.max = if self.seen {
            self.max.zip(max).map(|(a, b)| a.max(b))
        } else {
            max
        }
        .map(|v| v.max(self.min));
        self.seen = true;
    }
}
