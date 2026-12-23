//! Geometry captured from a native tab widget in surface-local coordinates.
use crate::{TabStripDropHit, TabStripHit};
use dockspace::{LayoutDirection, LogicalPoint, LogicalRect, TabKey, resolve_tab_gap_index};

/// A mounted native tab, including its unclipped close button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeTabSlot {
    /// Stable member identity.
    pub key: TabKey,
    /// Index in the full model, including hidden members.
    pub ordinal: usize,
    /// Unclipped bounds used for insertion midpoints.
    pub full_bounds: LogicalRect,
    /// Portion painted by the native widget.
    pub visible_bounds: LogicalRect,
    /// Whether the close button is enabled.
    pub closable: bool,
    /// Original close bounds before host clipping.
    pub close_bounds: Option<LogicalRect>,
}

/// A single native measurement pass. All rectangles use the same coordinate system.
#[derive(Clone, Copy, Debug)]
pub struct NativeTabStripInput<'a> {
    /// Header including suffix and other controls.
    pub header: LogicalRect,
    /// Actual scrolling region excluding control bands.
    pub viewport: LogicalRect,
    /// Mounted tab geometry.
    pub slots: &'a [NativeTabSlot],
    /// Model-visible members including those currently unmounted.
    pub visible_ordinals: &'a [usize],
    /// Number of members including hidden members.
    pub member_count: usize,
    /// Requested logical direction.
    pub direction: LayoutDirection,
    /// Physical widget direction when fewer than two distinct midpoints are available.
    pub rendered_direction: Option<LayoutDirection>,
    /// Additional controls or suffix rectangles taking precedence over tabs.
    pub blocked_regions: &'a [LogicalRect],
}

/// A request for the widget to reveal a member and report new geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeRevealIntent {
    /// Full member ordinal.
    pub ordinal: usize,
    /// Index among visible members in logical order, including unmounted ones.
    pub visible_index: usize,
}

/// Owned snapshot of native geometry, valid until the widget scrolls or relayouts.
#[derive(Clone, Debug, PartialEq)]
pub struct NativeTabStrip {
    header: LogicalRect,
    viewport: Option<LogicalRect>,
    slots: Vec<NativeTabSlot>,
    visible: Vec<usize>,
    midpoints: Vec<(usize, f64)>,
    missing_spans: Vec<std::ops::Range<f64>>,
    member_count: usize,
    direction: LayoutDirection,
    blocked: Vec<LogicalRect>,
}

fn logical_x(direction: LayoutDirection, x: f64) -> f64 {
    match direction {
        LayoutDirection::Ltr => x,
        LayoutDirection::Rtl => -x,
    }
}

impl NativeTabStrip {
    /// Clips slots without moving their insertion midpoints or close centers.
    #[must_use]
    pub fn from_slots(input: NativeTabStripInput<'_>) -> Self {
        let viewport = input.viewport.intersect(input.header);
        let mut visible = input.visible_ordinals.to_vec();
        visible.retain(|&i| i < input.member_count);
        visible.sort_unstable();
        visible.dedup();
        let mut slots: Vec<_> = input
            .slots
            .iter()
            .copied()
            .filter_map(|mut slot| {
                visible.binary_search(&slot.ordinal).ok()?;
                slot.visible_bounds = slot
                    .visible_bounds
                    .intersect(slot.full_bounds)?
                    .intersect(viewport?)?;
                Some(slot)
            })
            .collect();
        slots.sort_unstable_by_key(|s| s.ordinal);
        slots.dedup_by_key(|s| s.ordinal);
        // A toolkit may physically reverse the children independently of its flow flag.
        let direction = match slots.as_slice() {
            [first, .., last] if first.full_bounds.center().x() > last.full_bounds.center().x() => {
                LayoutDirection::Rtl
            }
            [first, .., last] if first.full_bounds.center().x() < last.full_bounds.center().x() => {
                LayoutDirection::Ltr
            }
            _ => input.rendered_direction.unwrap_or(input.direction),
        };
        let mut midpoints: Vec<_> = slots
            .iter()
            .map(|s| (s.ordinal, logical_x(direction, s.full_bounds.center().x())))
            .collect();
        let mut missing_spans = Vec::new();
        if midpoints.windows(2).any(|pair| pair[0].1 >= pair[1].1) {
            // A folded strip has no reliable ordering for a midpoint search.
            midpoints.clear();
        } else {
            for pair in midpoints.windows(2) {
                let next = visible.partition_point(|&ordinal| ordinal <= pair[0].0);
                if visible.get(next) != Some(&pair[1].0) {
                    missing_spans.push(pair[0].1..pair[1].1);
                }
            }
        }
        Self {
            header: input.header,
            viewport,
            slots,
            visible,
            midpoints,
            missing_spans,
            member_count: input.member_count,
            direction,
            blocked: input.blocked_regions.to_vec(),
        }
    }

    /// Physical direction used to reflect gap and scrolling coordinates.
    #[must_use]
    pub const fn direction(&self) -> LayoutDirection {
        self.direction
    }

    fn blocked_at(&self, point: LogicalPoint) -> bool {
        !self.viewport.is_some_and(|v| v.contains(point))
            || self.blocked.iter().any(|r| r.contains(point))
    }

    /// Tests the sampled viewport. Native controls remain owned by the widget.
    #[must_use]
    pub fn hit_test(&self, point: LogicalPoint) -> Option<TabStripHit> {
        self.hit_test_clipped(point, self.header)
    }

    /// Tests the painted tab body and close center against an additional host clip.
    #[must_use]
    pub fn hit_test_clipped(&self, point: LogicalPoint, clip: LogicalRect) -> Option<TabStripHit> {
        if !clip.contains(point)
            || self.blocked_at(point)
            || (self.slots.is_empty() && !self.visible.is_empty())
        {
            return None;
        }
        let Some(slot) = self.slots.iter().find(|s| s.visible_bounds.contains(point)) else {
            return Some(TabStripHit::EmptySpace);
        };
        if slot.closable
            && let Some(close) = slot.close_bounds
            && close.contains(point)
            && slot.visible_bounds.contains(close.center())
            && clip.contains(close.center())
            && !self.blocked_at(close.center())
        {
            return Some(TabStripHit::TabClose(slot.key));
        }
        Some(TabStripHit::TabBody(slot.key))
    }

    /// Resolves the insertion gap or blocks targeting until native positions are available.
    #[must_use]
    pub fn drop_hit_at(&self, point: LogicalPoint) -> TabStripDropHit {
        self.drop_hit_at_clipped(point, self.header)
    }

    /// Classifies the entire clipped header, including suffix controls outside the viewport.
    #[must_use]
    pub fn drop_hit_at_clipped(&self, point: LogicalPoint, clip: LogicalRect) -> TabStripDropHit {
        if !self.header.contains(point) || !clip.contains(point) {
            return TabStripDropHit::Outside;
        }
        let position = logical_x(self.direction, point.x());
        if self.blocked_at(point)
            || self.midpoints.is_empty()
            || self
                .missing_spans
                .iter()
                .any(|span| span.contains(&position))
        {
            return TabStripDropHit::Blocked;
        }
        let index =
            resolve_tab_gap_index(self.member_count, &self.visible, &self.midpoints, position);
        let hovered = self
            .slots
            .iter()
            .find(|s| s.visible_bounds.contains(point))
            .map(|s| s.key);
        TabStripDropHit::Gap { index, hovered }
    }

    /// Clamps the caret to the viewport. Requires a mounted neighbor of this gap.
    #[must_use]
    pub fn gap_x(&self, index: usize) -> Option<f64> {
        let viewport = self.viewport?;
        if self.midpoints.is_empty() || index > self.member_count {
            return None;
        }
        let next = self.visible.partition_point(|&i| i < index);
        let mounted = |i| {
            let ordinal = self.visible.get(i)?;
            self.slots
                .iter()
                .find(|s| s.ordinal == *ordinal)
                .map(|s| s.full_bounds)
        };
        let rtl = self.direction == LayoutDirection::Rtl;
        let x = if let Some(r) = mounted(next) {
            if rtl { r.max().x() } else { r.x() }
        } else {
            let r = mounted(next.checked_sub(1)?)?;
            if rtl { r.x() } else { r.max().x() }
        };
        Some(x.clamp(viewport.x(), viewport.max().x()))
    }

    /// Requests native reveal by model ordinal without extrapolating unmounted widths.
    #[must_use]
    pub fn reveal_intent(&self, ordinal: usize) -> Option<NativeRevealIntent> {
        let visible_index = self.visible.binary_search(&ordinal).ok()?;
        Some(NativeRevealIntent {
            ordinal,
            visible_index,
        })
    }
}
