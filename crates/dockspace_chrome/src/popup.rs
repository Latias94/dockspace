use crate::{
    ContentSlotSpec, SolvedContentSlots, SolvedSlot, nonnegative_finite, reveal_scroll_offset,
    solve_content_slots,
};
use dockspace::{LayoutDirection, LogicalPoint, LogicalRect, TabKey, TabMemberInfo};

/// Logical anchor edge to align with the same edge of a popup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopupHorizontalAlign {
    /// Align the logical end edges.
    #[default]
    Trailing,
    /// Align the logical start edges.
    Leading,
}

/// Placement inputs for arbitrary content, including menus with variable-height rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PopupPlacementRequest {
    /// Control invoking the popup.
    pub anchor: LogicalRect,
    /// Available screen area in the anchor's coordinate space.
    pub popup_plane: LogicalRect,
    /// Total unscrolled content height, excluding outer padding.
    pub content_height: f64,
    /// Preferred outer width.
    pub width: f64,
    /// Maximum height, subject to the minimum row height and plane.
    pub max_height: f64,
    /// Preferred inset on each edge.
    pub padding: f64,
    /// Smallest usable row height, at least one logical point.
    pub min_row_height: f64,
    /// Preferred gap between the anchor and popup.
    pub anchor_gap: f64,
    /// Flow direction for horizontal alignment.
    pub direction: LayoutDirection,
    /// Edge of the anchor to align to.
    pub horizontal_align: PopupHorizontalAlign,
}

impl PopupPlacementRequest {
    /// Replaces invalid dimensions with zero and enforces size minima.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.min_row_height = nonnegative_finite(self.min_row_height).max(1.0);
        self.content_height = nonnegative_finite(self.content_height);
        self.width = nonnegative_finite(self.width);
        self.max_height = nonnegative_finite(self.max_height).max(self.min_row_height);
        self.padding = nonnegative_finite(self.padding);
        self.anchor_gap = nonnegative_finite(self.anchor_gap);
        self
    }

    /// Starts an LTR placement with the default tab-list width, padding and height limit.
    #[must_use]
    pub fn new(anchor: LogicalRect, popup_plane: LogicalRect, content_height: f64) -> Self {
        let config = PopupMenuConfig::default();
        Self {
            anchor,
            popup_plane,
            content_height,
            width: config.width,
            max_height: config.max_height,
            padding: config.padding,
            min_row_height: PopupMenuConfig::MIN_ROW_HEIGHT,
            anchor_gap: config.anchor_gap,
            direction: LayoutDirection::Ltr,
            horizontal_align: config.horizontal_align,
        }
    }
}

/// Frame and scroll budget for an anchored popup.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolvedPopupPlacement {
    /// Outer rectangle within the plane.
    pub bounds: LogicalRect,
    /// Content viewport after per-axis padding reduction.
    pub viewport: LogicalRect,
    /// Largest vertical content offset.
    pub max_scroll_offset: f64,
}

/// Prefers below, then above, then scrolling on the larger side. The popup may
/// cover the anchor only when neither side has room for a single minimum row.
#[must_use]
pub fn solve_popup_placement(request: PopupPlacementRequest) -> SolvedPopupPlacement {
    let PopupPlacementRequest {
        anchor,
        popup_plane,
        content_height: content_h,
        width,
        max_height,
        padding: pad,
        min_row_height: row_h,
        anchor_gap,
        direction,
        horizontal_align,
    } = request.normalized();
    let popup_w = width.min(popup_plane.width());
    let desired_h = (content_h + pad * 2.0)
        .min(max_height)
        .min(popup_plane.height());

    let preferred_x = match (direction, horizontal_align) {
        (LayoutDirection::Ltr, PopupHorizontalAlign::Trailing)
        | (LayoutDirection::Rtl, PopupHorizontalAlign::Leading) => anchor.max().x() - popup_w,
        _ => anchor.x(),
    };
    let x = preferred_x.clamp(
        popup_plane.x(),
        (popup_plane.max().x() - popup_w).max(popup_plane.x()),
    );
    let top = popup_plane.y();
    let bottom = popup_plane.max().y();
    let below_y = anchor.max().y().clamp(top, bottom);
    let above_y = anchor.y().clamp(top, bottom);
    // Preserve the requested gap when either side fits. Otherwise spend only
    // surplus space on the gap before resorting to scrolling or anchor overlap.
    let spare = (bottom - below_y).max(above_y - top) - desired_h;
    let gap = anchor_gap.min(spare.max(0.0));
    let below_y = (below_y + gap).min(bottom);
    let above_y = (above_y - gap).max(top);
    let space_below = bottom - below_y;
    let space_above = above_y - top;
    let below = |height: f64| (below_y, (below_y + height).min(bottom));
    let above = |height: f64| ((above_y - height).max(top), above_y);
    let (min_y, max_y) = if desired_h <= space_below + 1e-6 {
        below(desired_h)
    } else if desired_h <= space_above + 1e-6 {
        above(desired_h)
    } else if space_below.max(space_above) >= row_h {
        if space_below >= space_above {
            below(desired_h.min(space_below))
        } else {
            above(desired_h.min(space_above))
        }
    } else {
        let min_y = (above_y - desired_h).clamp(top, (bottom - desired_h).max(top));
        (min_y, (min_y + desired_h).min(bottom))
    };
    let bounds = LogicalRect::from_min_max(
        LogicalPoint::new(x, min_y).expect("clamped popup origin"),
        LogicalPoint::new((x + popup_w).min(popup_plane.max().x()), max_y)
            .expect("clamped popup end"),
    )
    .expect("ordered popup edges inside the plane");
    // Reduce each inset independently to leave room for a row on tight planes.
    let pad_x = pad.min((bounds.width() - 1.0).max(0.0) * 0.5);
    let pad_y = pad.min((bounds.height() - row_h).max(0.0) * 0.5);
    let viewport = LogicalRect::new(
        bounds.x() + pad_x,
        bounds.y() + pad_y,
        bounds.width() - pad_x * 2.0,
        bounds.height() - pad_y * 2.0,
    )
    .unwrap_or(bounds)
    .clamp_to(bounds);
    let max_scroll_offset = (content_h - viewport.height()).max(0.0);
    SolvedPopupPlacement {
        bounds,
        viewport,
        max_scroll_offset,
    }
}

/// Fixed-height tab-list sizing and row content spacing in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PopupMenuConfig {
    /// Uniform height, with a minimum of 12 points.
    pub row_height: f64,
    /// Preferred outer width.
    pub width: f64,
    /// Preferred height limit.
    pub max_height: f64,
    /// Outer frame padding per edge.
    pub padding: f64,
    /// Logical edge to align with the anchor.
    pub horizontal_align: PopupHorizontalAlign,
    /// Preferred vertical distance to the anchor.
    pub anchor_gap: f64,
    /// Inset at each horizontal edge of the row content.
    pub row_horizontal_padding: f64,
    /// Gap after a leading icon.
    pub leading_slot_spacing: f64,
    /// Gap before a status indicator.
    pub status_slot_spacing: f64,
    /// Distance from the trailing edge to the trailing button.
    pub trailing_inset: f64,
}

impl PopupMenuConfig {
    /// Replaces invalid dimensions with zero and enforces size minima.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.row_height = nonnegative_finite(self.row_height).max(Self::MIN_ROW_HEIGHT);
        self.width = nonnegative_finite(self.width);
        self.max_height = nonnegative_finite(self.max_height).max(self.row_height);
        self.padding = nonnegative_finite(self.padding);
        self.anchor_gap = nonnegative_finite(self.anchor_gap);
        self.row_horizontal_padding = nonnegative_finite(self.row_horizontal_padding);
        self.leading_slot_spacing = nonnegative_finite(self.leading_slot_spacing);
        self.status_slot_spacing = nonnegative_finite(self.status_slot_spacing);
        self.trailing_inset = nonnegative_finite(self.trailing_inset);
        self
    }

    /// Minimum tab-list row height used by both the request and legacy solvers.
    pub const MIN_ROW_HEIGHT: f64 = 12.0;
}

impl Default for PopupMenuConfig {
    fn default() -> Self {
        Self {
            row_height: 26.0,
            width: 220.0,
            max_height: 260.0,
            padding: 4.0,
            horizontal_align: PopupHorizontalAlign::Trailing,
            anchor_gap: 0.0,
            row_horizontal_padding: 8.0,
            leading_slot_spacing: 4.0,
            status_slot_spacing: 4.0,
            trailing_inset: 4.0,
        }
    }
}

/// Optional chrome for a single popup row. Zero extents omit the corresponding slot.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PopupRowMeasurement {
    /// Leading icon width.
    pub leading_extent: f64,
    /// Independent indicator width.
    pub status_extent: f64,
    /// Trailing button or indicator width.
    pub trailing_extent: f64,
    /// Enables close hit-testing in the trailing slot.
    pub closable: bool,
}

impl PopupRowMeasurement {
    /// Replaces invalid dimensions with zero and enforces size minima.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.leading_extent = nonnegative_finite(self.leading_extent);
        self.status_extent = nonnegative_finite(self.status_extent);
        self.trailing_extent = nonnegative_finite(self.trailing_extent);
        self
    }
}

/// Inputs for placing and measuring a tab-list popup.
#[derive(Clone, Copy, Debug)]
pub struct PopupMenuRequest<'a> {
    anchor: LogicalRect,
    popup_plane: LogicalRect,
    members: &'a [TabMemberInfo],
    direction: LayoutDirection,
    config: PopupMenuConfig,
    scroll_offset: f64,
}

impl<'a> PopupMenuRequest<'a> {
    /// Starts an unscrolled LTR popup aligned to the trailing edge.
    #[must_use]
    pub fn new(
        anchor: LogicalRect,
        popup_plane: LogicalRect,
        members: &'a [TabMemberInfo],
    ) -> Self {
        Self {
            anchor,
            popup_plane,
            members,
            direction: LayoutDirection::Ltr,
            config: PopupMenuConfig::default(),
            scroll_offset: 0.0,
        }
    }

    /// Sets logical flow direction.
    #[must_use]
    pub const fn direction(mut self, direction: LayoutDirection) -> Self {
        self.direction = direction;
        self
    }

    /// Sets the requested scroll offset.
    #[must_use]
    pub const fn scroll_offset(mut self, scroll_offset: f64) -> Self {
        self.scroll_offset = scroll_offset;
        self
    }

    /// Sets popup sizing and spacing.
    #[must_use]
    pub const fn config(mut self, config: PopupMenuConfig) -> Self {
        self.config = config;
        self
    }

    /// Solves plain label rows without optional chrome.
    #[must_use]
    pub fn solve(self) -> SolvedPopupMenu {
        self.solve_with(|_| PopupRowMeasurement::default())
    }

    /// Measures optional chrome once per visible member in original member order.
    #[must_use]
    pub fn solve_with(
        self,
        mut measure: impl FnMut(&TabMemberInfo) -> PopupRowMeasurement,
    ) -> SolvedPopupMenu {
        let config = self.config.normalized();
        let visible = self.members.iter().enumerate().filter(|(_, m)| m.visible);
        let count = visible.clone().count();
        let row_height = config.row_height;
        let SolvedPopupPlacement {
            bounds,
            viewport,
            max_scroll_offset,
        } = solve_popup_placement(PopupPlacementRequest {
            anchor: self.anchor,
            popup_plane: self.popup_plane,
            content_height: (row_height * count as f64).min(f64::MAX),
            width: config.width,
            max_height: config.max_height,
            padding: config.padding,
            min_row_height: row_height,
            anchor_gap: config.anchor_gap,
            direction: self.direction,
            horizontal_align: config.horizontal_align,
        });
        let scroll_offset = nonnegative_finite(self.scroll_offset).min(max_scroll_offset);
        let mut rows = Vec::with_capacity(count);
        for (row_index, (member_ordinal, member)) in visible.enumerate() {
            let y = viewport.y() + row_index as f64 * row_height - scroll_offset;
            let input = measure(member).normalized();
            let pad = config.row_horizontal_padding;
            let spec = ContentSlotSpec::default()
                .with_padding(pad, pad)
                .with_leading(input.leading_extent, config.leading_slot_spacing)
                .with_status(input.status_extent, config.status_slot_spacing)
                .with_trailing(input.trailing_extent, config.trailing_inset);
            let (bounds, visible_bounds, slots) =
                if let Ok(rect) = LogicalRect::new(viewport.x(), y, viewport.width(), row_height) {
                    (
                        rect,
                        rect.intersect(viewport),
                        solve_content_slots(rect, viewport, self.direction, spec),
                    )
                } else {
                    let fallback =
                        LogicalRect::new(viewport.x(), viewport.y(), 0.0, 0.0).unwrap_or(viewport);
                    (
                        fallback,
                        None,
                        solve_content_slots(fallback, fallback, self.direction, spec),
                    )
                };
            rows.push(SolvedPopupRow {
                key: member.key,
                member_ordinal,
                row_index,
                bounds,
                visible_bounds,
                slots,
                closable: input.closable && !member.pinned,
                selected: member.selected,
                pinned: member.pinned,
            });
        }
        SolvedPopupMenu {
            bounds,
            viewport,
            scroll_offset,
            max_scroll_offset,
            rows,
            row_height,
        }
    }
}

/// One row inside an overflow tab-list popup menu.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SolvedPopupRow {
    /// Associated tab key.
    pub key: TabKey,
    /// Original member position, including hidden members.
    pub member_ordinal: usize,
    /// Position in the menu after filtering hidden members.
    pub row_index: usize,
    /// Layout and clipped geometry for row content.
    pub slots: SolvedContentSlots,
    /// Whether the trailing slot acts as a close button.
    pub closable: bool,
    /// Row draw rectangle.
    pub bounds: LogicalRect,
    /// Clipped visible hit rectangle.
    pub visible_bounds: Option<LogicalRect>,
    /// Whether this row is currently selected.
    pub selected: bool,
    /// Whether this row's tab is pinned at the leading edge of its container.
    pub pinned: bool,
}

impl SolvedPopupRow {
    /// Trailing slot when enabled as a close button.
    #[must_use]
    pub const fn close_slot(&self) -> Option<SolvedSlot> {
        if self.closable {
            self.slots.trailing
        } else {
            None
        }
    }

    /// Visible close button hit area.
    #[must_use]
    pub fn close_bounds(&self) -> Option<LogicalRect> {
        self.close_slot().as_ref().and_then(SolvedSlot::hit_bounds)
    }
}

/// Hit target within a popup menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupMenuHit {
    /// Select the associated tab.
    RowBody(TabKey),
    /// Close the associated tab.
    RowClose(TabKey),
}

/// Solved geometry for an overflow tab-list popup menu anchored to `anchor`.
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedPopupMenu {
    /// Outer popup frame rectangle clamped inside `popup_plane`.
    pub bounds: LogicalRect,
    /// Inner row viewport rectangle.
    pub viewport: LogicalRect,
    /// Clamped vertical scroll offset.
    pub scroll_offset: f64,
    /// Maximum vertical scroll offset.
    pub max_scroll_offset: f64,
    /// Ordered menu rows.
    pub rows: Vec<SolvedPopupRow>,
    row_height: f64,
}

impl SolvedPopupMenu {
    /// Solves popup menu bounds and row rectangles using left-to-right alignment.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn solve(
        anchor: LogicalRect,
        popup_plane: LogicalRect,
        members: &[TabMemberInfo],
        row_height: f64,
        width: f64,
        max_height: f64,
        padding: f64,
        scroll_offset: f64,
    ) -> Self {
        Self::solve_in_direction(
            anchor,
            popup_plane,
            members,
            row_height,
            width,
            max_height,
            padding,
            scroll_offset,
            LayoutDirection::Ltr,
        )
    }

    /// Solves a popup below (or above) `anchor`, aligning their trailing edges
    /// in the given direction and clamping the final placement to `popup_plane`.
    /// If neither side fits the full menu, the larger side gets a scrolling
    /// viewport (below wins ties). Only a plane with less than one row of space
    /// on both sides permits overlap with the anchor.
    /// Non-finite dimensions are treated as zero before applying the minimum row height.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn solve_in_direction(
        anchor: LogicalRect,
        popup_plane: LogicalRect,
        members: &[TabMemberInfo],
        row_height: f64,
        width: f64,
        max_height: f64,
        padding: f64,
        scroll_offset: f64,
        direction: LayoutDirection,
    ) -> Self {
        PopupMenuRequest::new(anchor, popup_plane, members)
            .direction(direction)
            .config(PopupMenuConfig {
                row_height,
                width,
                max_height,
                padding,
                ..PopupMenuConfig::default()
            })
            .scroll_offset(scroll_offset)
            .solve()
    }

    /// Looks up a member even when its row is scrolled out of view.
    #[must_use]
    pub fn row(&self, key: TabKey) -> Option<&SolvedPopupRow> {
        self.rows.iter().find(|r| r.key == key)
    }

    /// Rows intersecting the viewport, in menu order.
    pub fn visible_rows(&self) -> impl Iterator<Item = &SolvedPopupRow> {
        self.rows.iter().filter(|r| r.visible_bounds.is_some())
    }

    /// Hit-tests the close button before the body of each visible row.
    #[must_use]
    pub fn hit_test(&self, point: LogicalPoint) -> Option<PopupMenuHit> {
        if !self.viewport.contains(point) {
            return None;
        }
        self.visible_rows().find_map(|row| {
            if row.close_bounds().is_some_and(|r| r.contains(point)) {
                Some(PopupMenuHit::RowClose(row.key))
            } else if row.visible_bounds.is_some_and(|r| r.contains(point)) {
                Some(PopupMenuHit::RowBody(row.key))
            } else {
                None
            }
        })
    }

    /// Minimal offset for revealing a row, stable even for sub-row viewports.
    #[must_use]
    pub fn ensure_row_visible(&self, key: TabKey) -> f64 {
        self.row(key).map_or(self.scroll_offset, |row| {
            reveal_scroll_offset(
                row.row_index as f64 * self.row_height,
                self.row_height,
                self.viewport.height(),
                self.scroll_offset,
                self.max_scroll_offset,
            )
        })
    }
}
