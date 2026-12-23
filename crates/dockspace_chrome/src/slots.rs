use crate::{horizontal_slice, nonnegative_finite};
use dockspace::{LayoutDirection, LogicalPoint, LogicalRect};

/// Geometry anchored to the owning item, with independent viewport clipping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolvedSlot {
    /// Layout rectangle before viewport clipping.
    pub layout_bounds: LogicalRect,
    /// Visible intersection, absent when completely clipped.
    pub visible_bounds: Option<LogicalRect>,
}

impl SolvedSlot {
    /// Whether any part of this slot is visible.
    #[must_use]
    pub const fn is_visible(&self) -> bool {
        self.visible_bounds.is_some()
    }

    /// Stable center for positioning icons even when only a sliver is visible.
    #[must_use]
    pub fn center(&self) -> LogicalPoint {
        self.layout_bounds.center()
    }

    /// Whether the visible portion contains the original icon center.
    #[must_use]
    pub fn center_visible(&self) -> bool {
        self.hit_bounds().is_some()
    }

    /// Whether the original icon center survives an additional host clip.
    #[must_use]
    pub fn is_center_visible_in(&self, clip: LogicalRect) -> bool {
        self.clipped_to(clip)
            .is_some_and(|v| v.contains(self.center()))
    }

    /// Visible hit area for an action that requires its icon center to be visible.
    #[must_use]
    pub fn hit_bounds(&self) -> Option<LogicalRect> {
        self.visible_bounds.filter(|v| v.contains(self.center()))
    }

    /// Clips the visible portion to an additional host clip.
    #[must_use]
    pub fn clipped_to(&self, clip: LogicalRect) -> Option<LogicalRect> {
        self.visible_bounds.and_then(|v| v.intersect(clip))
    }
}

/// Direction-aware slots for a tab, popup row, or title bar.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct SolvedContentSlots {
    /// Leading icon or checkmark.
    pub leading: Option<SolvedSlot>,
    /// Flexible label, possibly collapsed to zero width.
    pub text: SolvedSlot,
    /// Independent indicator or badge.
    pub status: Option<SolvedSlot>,
    /// Trailing action or shared status indicator.
    pub trailing: Option<SolvedSlot>,
}

/// Horizontal content measurements in logical points. Defaults to a full-width label.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ContentSlotSpec {
    /// Inset before the leading icon or label.
    pub leading_padding: f64,
    /// Space beyond the label and status, in addition to the trailing extent.
    pub trailing_padding: f64,
    /// Width of the leading icon.
    pub leading_extent: f64,
    /// Gap after a present leading icon.
    pub leading_spacing: f64,
    /// Width of the independent indicator.
    pub status_extent: f64,
    /// Gap before a present indicator.
    pub status_spacing: f64,
    /// Width of the trailing slot.
    pub trailing_extent: f64,
    /// Distance from the trailing edge to the trailing slot.
    pub trailing_inset: f64,
}

impl ContentSlotSpec {
    /// Replaces invalid dimensions with zero and enforces size minima.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.leading_padding = nonnegative_finite(self.leading_padding);
        self.trailing_padding = nonnegative_finite(self.trailing_padding);
        self.leading_extent = nonnegative_finite(self.leading_extent);
        self.leading_spacing = nonnegative_finite(self.leading_spacing);
        self.status_extent = nonnegative_finite(self.status_extent);
        self.status_spacing = nonnegative_finite(self.status_spacing);
        self.trailing_extent = nonnegative_finite(self.trailing_extent);
        self.trailing_inset = nonnegative_finite(self.trailing_inset);
        self
    }

    /// Sets the two logical edge paddings.
    #[must_use]
    pub const fn with_padding(mut self, leading_padding: f64, trailing_padding: f64) -> Self {
        self.leading_padding = leading_padding;
        self.trailing_padding = trailing_padding;
        self
    }

    /// Sets the icon width and following gap.
    #[must_use]
    pub const fn with_leading(mut self, leading_extent: f64, leading_spacing: f64) -> Self {
        self.leading_extent = leading_extent;
        self.leading_spacing = leading_spacing;
        self
    }

    /// Sets the indicator width and preceding gap.
    #[must_use]
    pub const fn with_status(mut self, status_extent: f64, status_spacing: f64) -> Self {
        self.status_extent = status_extent;
        self.status_spacing = status_spacing;
        self
    }

    /// Sets the trailing width and inset.
    #[must_use]
    pub const fn with_trailing(mut self, trailing_extent: f64, trailing_inset: f64) -> Self {
        self.trailing_extent = trailing_extent;
        self.trailing_inset = trailing_inset;
        self
    }
}

/// Allocates trailing chrome first, then the leading icon, status and flexible label.
/// Negative and non-finite measurements consume no space. Clipping never moves a slot.
#[must_use]
pub fn solve_content_slots(
    full_bounds: LogicalRect,
    clip_bounds: LogicalRect,
    direction: LayoutDirection,
    spec: ContentSlotSpec,
) -> SolvedContentSlots {
    let spec = spec.normalized();
    let slot = |layout_bounds: LogicalRect| SolvedSlot {
        layout_bounds,
        visible_bounds: layout_bounds.intersect(clip_bounds),
    };
    let left = full_bounds.x();
    let right = full_bounds.max().x();
    let extent = spec.trailing_extent;
    let inset = spec.trailing_inset;
    let trailing = if extent > 0.0 {
        let x = match direction {
            LayoutDirection::Ltr => right - extent - inset,
            LayoutDirection::Rtl => left + inset,
        };
        LogicalRect::new(x, full_bounds.y(), extent, full_bounds.height())
            .ok()
            .and_then(|r| r.intersect(full_bounds))
            .map(slot)
    } else {
        None
    };

    // Keep the original tab arithmetic, including the collapse point at the leading pad.
    // A custom inset can exceed the padding, so also respect the actual button edge.
    let before = spec.leading_padding;
    let after = spec.trailing_padding;
    let ltr = direction == LayoutDirection::Ltr;
    let (mut lo, mut hi) = if ltr {
        let start = (left + before).min(right);
        let limit = (right - extent - after).min(trailing.map_or(right, |s| s.layout_bounds.x()));
        (start, limit.max(start))
    } else {
        let start = (right - before).max(left);
        let limit =
            (left + after + extent).max(trailing.map_or(left, |s| s.layout_bounds.max().x()));
        (limit.min(start), start)
    };
    let mut take = |from_left: bool, width: f64, gap: f64| {
        if width == 0.0 || lo >= hi {
            return None;
        }
        let bounds = if from_left {
            let end = (lo + width).min(hi);
            let bounds = horizontal_slice(full_bounds, lo, end);
            lo = (end + gap).min(hi);
            bounds
        } else {
            let start = (hi - width).max(lo);
            let bounds = horizontal_slice(full_bounds, start, hi);
            hi = (start - gap).max(lo);
            bounds
        };
        Some(slot(bounds))
    };
    let leading = take(ltr, spec.leading_extent, spec.leading_spacing);
    let status = take(!ltr, spec.status_extent, spec.status_spacing);
    SolvedContentSlots {
        leading,
        text: slot(horizontal_slice(full_bounds, lo, hi)),
        status,
        trailing,
    }
}

/// Returns the nearest legal offset that reveals an item or fills the viewport with it.
/// An oversized item already covering the viewport stays put. Invalid or empty spans
/// leave the sanitized offset unchanged.
#[must_use]
pub fn reveal_scroll_offset(
    item_start: f64,
    item_extent: f64,
    viewport_extent: f64,
    current_offset: f64,
    max_scroll_offset: f64,
) -> f64 {
    let max = nonnegative_finite(max_scroll_offset);
    let current = nonnegative_finite(current_offset).min(max);
    let end_offset = item_start + item_extent - viewport_extent;
    if !end_offset.is_finite() || item_extent <= 0.0 || viewport_extent <= 0.0 {
        return current;
    }
    current
        .clamp(item_start.min(end_offset), item_start.max(end_offset))
        .clamp(0.0, max)
}
