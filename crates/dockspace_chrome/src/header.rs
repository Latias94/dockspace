use std::{cmp::Reverse, collections::BTreeSet};

use dockspace::{LayoutDirection, LogicalPoint, LogicalRect};

/// Stable identity of a host-provided header button, independent of flow direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HeaderActionId {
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
        let count = slots.len();
        slots.sort_by_key(|&(index, slot)| {
            let depth = if index < leading_count {
                index
            } else {
                count - 1 - index
            };
            (Reverse(slot.priority), depth)
        });

        let mut budget = (self.width() - reserved).max(0.0);
        let keep = slots
            .iter()
            .take_while(|(_, slot)| {
                budget -= slot.width + spacing;
                budget >= 0.0
            })
            .count();
        let hidden = slots.drain(keep..).rev().map(|(_, slot)| slot.id).collect();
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
