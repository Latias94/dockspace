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
    /// Accepts only finite, strictly positive widths.
    #[must_use]
    pub const fn try_new(id: HeaderActionId, width: f64, priority: u8) -> Option<Self> {
        if width.is_finite() && width > 0.0 {
            Some(Self::new(id, width, priority))
        } else {
            None
        }
    }

    /// An action that consumes no space and does not shadow another occurrence.
    #[must_use]
    pub const fn disabled(id: HeaderActionId, priority: u8) -> Self {
        Self::new(id, 0.0, priority)
    }

    /// Canonicalizes invalid widths and both signed zeros to a disabled action.
    #[must_use]
    pub const fn normalized(self) -> Self {
        match Self::try_new(self.id, self.width, self.priority) {
            Some(slot) => slot,
            None => Self::disabled(self.id, self.priority),
        }
    }

    /// Floating title actions in display order. Pass zero for unavailable actions.
    #[must_use]
    pub const fn floating_header(dock_back: f64, pop_out: f64, menu: f64, close: f64) -> [Self; 4] {
        use HeaderActionId::{Close, DockBack, PaneMenu, PopOut};
        [
            Self::new(DockBack, dock_back, 2).normalized(),
            Self::new(PopOut, pop_out, 1).normalized(),
            Self::new(PaneMenu, menu, 4).normalized(),
            Self::new(Close, close, 3).normalized(),
        ]
    }

    /// Drawer controls for a tab header. Pass zero for unavailable controls.
    #[must_use]
    pub const fn drawer_header(collapse: f64, mode: f64) -> [Self; 2] {
        [
            Self::new(HeaderActionId::CollapseDrawer, collapse, 90).normalized(),
            Self::new(HeaderActionId::Pin, mode, 80).normalized(),
        ]
    }

    /// Budget a separate pill only for drawer controls missing from the header.
    #[must_use]
    pub fn drawer_fallback_pill(
        collapse: f64,
        mode: f64,
        strip: &crate::SolvedTabStrip,
    ) -> [Self; 2] {
        Self::drawer_header(collapse, mode).map(|slot| {
            if strip.action_bounds(slot.id).is_some() {
                Self::disabled(slot.id, slot.priority)
            } else {
                slot
            }
        })
    }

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
}

// Rank once per measurement. Resizing only changes the retained prefix.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ActionBudget {
    slots: Vec<(HeaderActionSlot, usize)>,
    priority_order: Vec<usize>,
    leading_count: usize,
}

#[derive(Default)]
pub(super) struct Actions {
    pub leading: Vec<SolvedHeaderAction>,
    pub trailing: Vec<SolvedHeaderAction>,
    pub hidden: Vec<HeaderActionId>,
}

impl ActionBudget {
    pub fn new(leading: &[HeaderActionSlot], trailing: &[HeaderActionSlot]) -> Self {
        let mut seen = BTreeSet::new();
        let mut budget = Self::default();
        for (i, slot) in leading.iter().chain(trailing).enumerate() {
            let slot = slot.normalized();
            if slot.width > 0.0 && seen.insert(slot.id) {
                budget.leading_count += usize::from(i < leading.len());
                budget.priority_order.push(budget.slots.len());
                budget.slots.push((slot, 0));
            }
        }
        budget
            .priority_order
            .sort_unstable_by_key(|&i| (Reverse(budget.slots[i].0.priority), i));
        for (rank, &i) in budget.priority_order.iter().enumerate() {
            budget.slots[i].1 = rank;
        }
        budget
    }

    pub fn place(&self, band: &mut HeaderBand, spacing: f64, reserved: f64, out: &mut Actions) {
        let mut budget = (band.width() - reserved).max(0.0);
        let keep = self
            .priority_order
            .iter()
            .take_while(|&&i| {
                budget -= self.slots[i].0.width + spacing;
                budget >= 0.0
            })
            .count();
        out.hidden.clear();
        out.hidden.extend(
            self.priority_order[keep..]
                .iter()
                .map(|&i| self.slots[i].0.id),
        );
        out.leading.clear();
        out.trailing.clear();
        let (leading, trailing) = self.slots.split_at(self.leading_count);
        for &(slot, rank) in leading {
            if rank < keep {
                out.leading.push(SolvedHeaderAction {
                    id: slot.id,
                    bounds: band.take_leading(slot.width, spacing),
                });
            }
        }
        for &(slot, rank) in trailing.iter().rev() {
            if rank < keep {
                out.trailing.push(SolvedHeaderAction {
                    id: slot.id,
                    bounds: band.take_trailing(slot.width, spacing),
                });
            }
        }
        out.trailing.reverse();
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
        let mut actions = Actions::default();
        ActionBudget::new(leading_actions, trailing_actions).place(
            &mut band,
            nonnegative_finite(action_spacing),
            nonnegative_finite(min_content_width),
            &mut actions,
        );
        Self {
            bounds,
            content_bounds: band.remaining(),
            leading_actions: actions.leading,
            trailing_actions: actions.trailing,
            hidden_actions: actions.hidden,
            direction,
        }
    }

    pub(super) fn actions(&self) -> impl Iterator<Item = &SolvedHeaderAction> {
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

/// Priority-budgeted Restore and Dock Back controls for a headerless zoomed surface.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SolvedSurfaceFallback {
    /// Underlying priority-budgeted header layout in the top-trailing corner.
    pub header: SolvedHeader,
    /// Combined visible pill rectangle spanning all retained buttons, clamped to `main_bounds`.
    pub pill_bounds: LogicalRect,
    /// Visible bounds of the Zoom / Restore action alone, if retained.
    pub unzoom_bounds: Option<LogicalRect>,
    /// Visible bounds of the `DockBack` action alone, if retained.
    pub dock_back_bounds: Option<LogicalRect>,
}

impl SolvedSurfaceFallback {
    /// Places the controls in the top trailing corner of the main area.
    /// Restore takes precedence when two minimum-width buttons cannot fit.
    /// Pass only the returned unzoom bounds to the surface fallback hit test.
    #[must_use]
    pub fn solve(
        layout: &dockspace::SurfaceLayout,
        height: f64,
        button_width: f64,
        min_button_width: f64,
        has_dock_back: bool,
        has_unzoom: bool,
    ) -> Option<Self> {
        let main = layout.main_bounds;
        if (!has_dock_back && !has_unzoom) || main.width() <= 0.0 || main.height() <= 0.0 {
            return None;
        }
        let height = nonnegative_finite(height).min(main.height());
        let button_width = nonnegative_finite(button_width);
        if height <= 0.0 || button_width <= 0.0 {
            return None;
        }
        let count = if has_dock_back && has_unzoom {
            2.0
        } else {
            1.0
        };
        let width = (button_width * count).min(main.width());
        let max_y = (main.y() + height).min(main.max().y());
        let rect = match layout.direction {
            LayoutDirection::Ltr => {
                let x = (main.max().x() - width).max(main.x());
                LogicalRect::from_min_max(
                    LogicalPoint::new(x, main.y()).ok()?,
                    LogicalPoint::new(main.max().x(), max_y).ok()?,
                )
                .ok()?
            }
            LayoutDirection::Rtl => {
                let max_x = (main.x() + width).min(main.max().x());
                LogicalRect::from_min_max(
                    LogicalPoint::new(main.x(), main.y()).ok()?,
                    LogicalPoint::new(max_x, max_y).ok()?,
                )
                .ok()?
            }
        };
        let min_width = nonnegative_finite(min_button_width)
            .min(button_width)
            .min(rect.width());
        let two_fit = has_dock_back && has_unzoom && min_width * 2.0 <= main.width();
        let slot_width = if two_fit {
            (rect.width() / 2.0).min(button_width)
        } else {
            (rect.width() / count).clamp(min_width, button_width)
        };
        let width_for = |enabled| if enabled { slot_width } else { 0.0 };
        let slots = [
            HeaderActionSlot::new(HeaderActionId::DockBack, width_for(has_dock_back), 1),
            HeaderActionSlot::new(HeaderActionId::Zoom, width_for(has_unzoom), 2),
        ];
        let header = SolvedHeader::solve(rect, layout.direction, 0.0, 0.0, &[], &slots);
        let unzoom_bounds = header.visible_action_bounds(HeaderActionId::Zoom, main);
        let dock_back_bounds = header.visible_action_bounds(HeaderActionId::DockBack, main);
        let pill_bounds = [unzoom_bounds, dock_back_bounds]
            .into_iter()
            .flatten()
            .reduce(|a, b| horizontal_slice(a, a.x().min(b.x()), a.max().x().max(b.max().x())))?;
        Some(Self {
            header,
            pill_bounds,
            unzoom_bounds,
            dock_back_bounds,
        })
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
