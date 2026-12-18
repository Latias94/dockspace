use std::{cmp::Reverse, collections::BTreeSet};

use crate::{ContentSlotSpec, SolvedContentSlots, nonnegative_finite, solve_content_slots};
use dockspace::{DockSide, LayoutDirection, LogicalPoint, LogicalRect};

/// Stable identity of a host-provided header button, independent of flow direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HeaderActionId {
    /// Close the current pane or window.
    Close,
    /// Open the list of tabs.
    TabList,
    /// Toggle a pane's zoom state.
    Zoom,
    /// Open the pane's action menu.
    PaneMenu,
    /// Toggle pinning.
    Pin,
    /// Collapse an open drawer.
    CollapseDrawer,
    /// Float the pane within the current window.
    Float,
    /// Move the pane to a separate window.
    PopOut,
    /// Return the pane to its dock.
    DockBack,
    /// An application-defined action with a host-assigned identifier.
    Custom(u32),
}

/// Requested space for one action in a header.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeaderActionSlot {
    /// Action to render and hit-test.
    pub id: HeaderActionId,
    /// Width in logical points. Non-positive and non-finite widths are ignored.
    pub width: f64,
    /// Higher values survive longer when the header is too narrow.
    pub priority: u8,
}

impl HeaderActionSlot {
    /// Requests a button of `width` logical points with the given retention priority.
    #[must_use]
    pub const fn new(id: HeaderActionId, width: f64, priority: u8) -> Self {
        Self {
            id,
            width,
            priority,
        }
    }
}

/// A header action that survived width budgeting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolvedHeaderAction {
    /// Identity supplied by the host.
    pub id: HeaderActionId,
    /// Full-height render and hit-test rectangle inside the header.
    pub bounds: LogicalRect,
}

pub(super) fn horizontal_slice(rect: LogicalRect, left: f64, right: f64) -> LogicalRect {
    LogicalRect::from_min_max(
        LogicalPoint::new(left, rect.y()).expect("finite left edge"),
        LogicalPoint::new(right, rect.max().y()).expect("finite right edge"),
    )
    .expect("ordered edges within the rectangle")
}

pub(super) struct HeaderBand {
    bounds: LogicalRect,
    direction: LayoutDirection,
    start: f64,
    end: f64,
}

impl HeaderBand {
    pub(super) fn new(bounds: LogicalRect, direction: LayoutDirection) -> Self {
        Self {
            bounds,
            direction,
            start: 0.0,
            end: bounds.width(),
        }
    }

    pub(super) fn width(&self) -> f64 {
        self.end - self.start
    }

    fn slice(&self, start: f64, end: f64) -> LogicalRect {
        let left = self.bounds.x();
        let right = self.bounds.max().x();
        let position = |offset: f64| match self.direction {
            LayoutDirection::Ltr if offset >= self.bounds.width() => right,
            LayoutDirection::Rtl if offset >= self.bounds.width() => left,
            LayoutDirection::Ltr => (left + offset).min(right),
            LayoutDirection::Rtl => (right - offset).max(left),
        };
        let first = position(start);
        let last = position(end);
        horizontal_slice(self.bounds, first.min(last), first.max(last))
    }

    pub(super) fn remaining(&self) -> LogicalRect {
        self.slice(self.start, self.end)
    }

    fn take_leading(&mut self, width: f64, spacing: f64) -> LogicalRect {
        let split = (self.start + width).min(self.end);
        let bounds = self.slice(self.start, split);
        self.start = (split + spacing).min(self.end);
        bounds
    }

    pub(super) fn take_trailing(&mut self, width: f64, spacing: f64) -> LogicalRect {
        let split = (self.end - width).max(self.start);
        let bounds = self.slice(split, self.end);
        self.end = (split - spacing).max(self.start);
        bounds
    }

    pub(super) fn place_actions(
        &mut self,
        leading: &[HeaderActionSlot],
        trailing: &[HeaderActionSlot],
        spacing: f64,
        reserved: f64,
    ) -> (
        Vec<SolvedHeaderAction>,
        Vec<SolvedHeaderAction>,
        Vec<HeaderActionId>,
    ) {
        let mut seen = BTreeSet::new();
        let mut slots = Vec::new();
        let mut leading_count = 0;
        for (index, slot) in leading.iter().chain(trailing).enumerate() {
            if slot.width.is_finite() && slot.width > 0.0 && seen.insert(slot.id) {
                leading_count += usize::from(index < leading.len());
                slots.push((slots.len(), slot));
            }
        }
        slots.sort_by_key(|&(index, slot)| (Reverse(slot.priority), index));

        let mut budget = (self.width() - reserved).max(0.0);
        let keep = slots
            .iter()
            .take_while(|(_, slot)| {
                budget -= slot.width + spacing;
                budget >= 0.0
            })
            .count();
        let hidden = slots.drain(keep..).map(|(_, slot)| slot.id).collect();
        slots.sort_unstable_by_key(|&(index, _)| index);
        let split = slots.partition_point(|&(index, _)| index < leading_count);
        let leading_actions = slots[..split]
            .iter()
            .map(|(_, slot)| SolvedHeaderAction {
                id: slot.id,
                bounds: self.take_leading(slot.width, spacing),
            })
            .collect();
        let mut trailing_actions: Vec<_> = slots[split..]
            .iter()
            .rev()
            .map(|(_, slot)| SolvedHeaderAction {
                id: slot.id,
                bounds: self.take_trailing(slot.width, spacing),
            })
            .collect();
        trailing_actions.reverse();
        (leading_actions, trailing_actions, hidden)
    }
}

/// A standalone title bar with priority-budgeted actions on either side of its content.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SolvedHeader {
    /// Entire title bar.
    pub bounds: LogicalRect,
    /// Space remaining for title content.
    pub content_bounds: LogicalRect,
    /// Retained leading actions in input order.
    pub leading_actions: Vec<SolvedHeaderAction>,
    /// Retained trailing actions in input order.
    pub trailing_actions: Vec<SolvedHeaderAction>,
    /// Actions omitted for lack of space, in retention priority order.
    pub hidden_actions: Vec<HeaderActionId>,
    /// Logical flow direction.
    pub direction: LayoutDirection,
}

impl SolvedHeader {
    /// Reserves title space, then retains actions in descending priority order.
    #[must_use]
    pub fn solve(
        bounds: LogicalRect,
        direction: LayoutDirection,
        action_spacing: f64,
        min_content_width: f64,
        leading_actions: &[HeaderActionSlot],
        trailing_actions: &[HeaderActionSlot],
    ) -> Self {
        let mut band = HeaderBand::new(bounds, direction);
        let (leading_actions, trailing_actions, hidden_actions) = band.place_actions(
            leading_actions,
            trailing_actions,
            nonnegative_finite(action_spacing),
            nonnegative_finite(min_content_width),
        );
        Self {
            bounds,
            content_bounds: band.remaining(),
            leading_actions,
            trailing_actions,
            hidden_actions,
            direction,
        }
    }

    fn actions(&self) -> impl Iterator<Item = &SolvedHeaderAction> {
        self.leading_actions.iter().chain(&self.trailing_actions)
    }

    /// Returns the rectangle of a retained action.
    #[must_use]
    pub fn action_bounds(&self, id: HeaderActionId) -> Option<LogicalRect> {
        self.actions().find(|a| a.id == id).map(|a| a.bounds)
    }

    /// Clips a retained action to a host clip.
    #[must_use]
    pub fn visible_action_bounds(
        &self,
        id: HeaderActionId,
        clip: LogicalRect,
    ) -> Option<LogicalRect> {
        self.action_bounds(id).and_then(|r| r.intersect(clip))
    }

    /// Finds the action under a point, ignoring spacing and title content.
    #[must_use]
    pub fn hit_test(&self, point: LogicalPoint) -> Option<HeaderActionId> {
        self.actions()
            .find(|a| a.bounds.contains(point))
            .map(|a| a.id)
    }

    /// Lays out title content between the retained actions.
    #[must_use]
    pub fn content_slots(&self, clip: LogicalRect, spec: ContentSlotSpec) -> SolvedContentSlots {
        solve_content_slots(self.content_bounds, clip, self.direction, spec)
    }
}

/// Action at a point in a collapsed edge strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeStripHit {
    /// Switch the dock mode.
    ModeToggle,
    /// Expand the strip.
    Expand,
}

/// A collapsed dock with an optional trailing mode switch.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct SolvedEdgeStrip {
    /// Entire strip.
    pub bounds: LogicalRect,
    /// Expand hit area excluding the mode button and its gap.
    pub expand_bounds: LogicalRect,
    /// Label and icon area.
    pub content_bounds: LogicalRect,
    /// Mode toggle when enabled and fully accommodated.
    pub mode_bounds: Option<LogicalRect>,
    /// Physical dock edge after direction resolution.
    pub physical_side: DockSide,
    /// Flow direction for horizontal strips.
    pub direction: LayoutDirection,
}

impl SolvedEdgeStrip {
    /// Places the mode toggle at the logical end of horizontal strips and bottom of vertical strips.
    /// Omits the toggle if it would leave fewer than 16 logical points for expansion.
    #[must_use]
    pub fn solve(
        bounds: LogicalRect,
        physical_side: DockSide,
        direction: LayoutDirection,
        allow_mode_change: bool,
        mode_extent: f64,
        spacing: f64,
    ) -> Self {
        const MIN_EXPAND_EXTENT: f64 = 16.0;
        let extent = nonnegative_finite(mode_extent);
        let gap = nonnegative_finite(spacing);
        let length = bounds.axis_extent(physical_side.axis().cross());
        let (expand_bounds, mode_bounds) =
            if !allow_mode_change || extent <= 0.0 || extent + gap + MIN_EXPAND_EXTENT > length {
                (bounds, None)
            } else {
                match physical_side {
                    DockSide::Top | DockSide::Bottom => {
                        let mut band = HeaderBand::new(bounds, direction);
                        let mode = band.take_trailing(extent, gap);
                        (band.remaining(), Some(mode))
                    }
                    DockSide::Left | DockSide::Right => {
                        let split = (bounds.max().y() - extent).max(bounds.y());
                        let end = (split - gap).max(bounds.y());
                        let mode = LogicalRect::from_min_max(
                            LogicalPoint::new(bounds.x(), split).expect("finite split"),
                            bounds.max(),
                        )
                        .expect("mode inside strip");
                        let expand = LogicalRect::from_min_max(
                            bounds.min(),
                            LogicalPoint::new(bounds.max().x(), end).expect("finite end"),
                        )
                        .expect("expand inside strip");
                        (expand, Some(mode))
                    }
                }
            };
        Self {
            bounds,
            expand_bounds,
            content_bounds: expand_bounds,
            mode_bounds,
            physical_side,
            direction,
        }
    }

    /// Checks the mode switch before the expand target.
    #[must_use]
    pub fn hit_test(&self, point: LogicalPoint) -> Option<EdgeStripHit> {
        if self.mode_bounds.is_some_and(|r| r.contains(point)) {
            Some(EdgeStripHit::ModeToggle)
        } else {
            self.expand_bounds
                .contains(point)
                .then_some(EdgeStripHit::Expand)
        }
    }
}
