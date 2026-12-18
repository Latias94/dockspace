//! Pure-math horizontal tab strip, overflow controls, and tab-list popup solver.
//!
//! UI frameworks that already ship rich native tab bars and popup menus (such as `gpui-kit`)
//! should NOT depend on this crate — they render tabs natively inside [`dockspace::SolvedTabs::header_bounds`].
//! Hosts without native tab strip widgets (such as `egui_dockspace`, `ratatui`, or custom WGPU
//! immediate-mode UIs) opt into `dockspace_chrome` for deterministic tab scrolling, clipping,
//! close-button hit-testing, LTR/RTL mirroring, overflow popups, and drop-slot resolution.
//!
//! # Quickstart
//!
//! ```
//! use dockspace::{ItemId, LayoutDirection, LogicalRect, TabKey, TabMemberInfo};
//! use dockspace_chrome::{SolvedTabStrip, TabStripConfig};
//!
//! let members = [
//!     TabMemberInfo {
//!         key: TabKey::Item(ItemId::const_new::<1>()),
//!         item: Some(ItemId::const_new::<1>()),
//!         visible: true,
//!         selected: true,
//!         layout_title: None,
//!     },
//!     TabMemberInfo {
//!         key: TabKey::Item(ItemId::const_new::<2>()),
//!         item: Some(ItemId::const_new::<2>()),
//!         visible: true,
//!         selected: false,
//!         layout_title: None,
//!     },
//! ];
//! let header = LogicalRect::new(0.0, 0.0, 320.0, 28.0).expect("header");
//! let strip = SolvedTabStrip::solve(
//!     header,
//!     &members,
//!     0.0,
//!     LayoutDirection::Ltr,
//!     TabStripConfig::default(),
//!     |_| true,
//!     |_| 64.0,
//! );
//! assert_eq!(strip.tabs.len(), 2);
//! assert!(strip.overflow_menu.is_none());
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use dockspace::{
    LayoutDirection, LogicalPoint, LogicalRect, NodeId, SurfaceId, TabDropSlot, TabKey,
    TabMemberInfo,
};

mod config;
mod header;
mod popup;
mod slots;
pub use config::{TabStripConfig, TabStripConfigPatch};
pub use header::{
    EdgeStripHit, HeaderActionId, HeaderActionSlot, SolvedEdgeStrip, SolvedHeader,
    SolvedHeaderAction,
};
use header::{HeaderBand, horizontal_slice};
pub use popup::{
    PopupHorizontalAlign, PopupMenuConfig, PopupMenuHit, PopupMenuRequest, PopupPlacementRequest,
    PopupRowMeasurement, SolvedPopupMenu, SolvedPopupPlacement, SolvedPopupRow,
    solve_popup_placement,
};
pub use slots::{
    ContentSlotSpec, SolvedContentSlots, SolvedSlot, reveal_scroll_offset, solve_content_slots,
};

const fn nonnegative_finite(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Returns the trailing inset for a close or status slot in logical points.
/// Non-finite padding follows the same zero-padding fallback as the strip solver.
#[must_use]
pub const fn effective_close_inset(tab_horizontal_padding: f64) -> f64 {
    (nonnegative_finite(tab_horizontal_padding) * 0.25).clamp(2.0, 4.0)
}

/// Per-tab measurements supplied to [`TabStripRequest::solve`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TabMeasurement {
    /// Label width excluding chrome and padding.
    pub label_width: f64,
    /// Optional leading icon width.
    pub leading_extent: f64,
    /// Optional independent indicator width.
    pub status_extent: f64,
    /// Enables close hit-testing in the trailing slot.
    pub closable: bool,
    /// Reserves trailing chrome even for a non-closable tab.
    pub reserve_trailing_slot: bool,
}

impl TabMeasurement {
    /// Measures a label with no additional chrome.
    #[must_use]
    pub const fn new(label_width: f64) -> Self {
        Self {
            label_width,
            leading_extent: 0.0,
            status_extent: 0.0,
            closable: false,
            reserve_trailing_slot: false,
        }
    }

    /// Sets the leading icon width.
    #[must_use]
    pub const fn with_leading(mut self, leading_extent: f64) -> Self {
        self.leading_extent = leading_extent;
        self
    }

    /// Sets the independent indicator width.
    #[must_use]
    pub const fn with_status(mut self, status_extent: f64) -> Self {
        self.status_extent = status_extent;
        self
    }

    /// Enables or disables the close button.
    #[must_use]
    pub const fn with_closable(mut self, closable: bool) -> Self {
        self.closable = closable;
        self
    }

    /// Sets per-tab trailing space reservation.
    #[must_use]
    pub const fn with_reserve_trailing_slot(mut self, reserve_trailing_slot: bool) -> Self {
        self.reserve_trailing_slot = reserve_trailing_slot;
        self
    }
}

/// One visible or partially clipped tab inside [`SolvedTabStrip`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SolvedTabItem {
    /// Direct tab key (`Item` or nested `Layout`).
    pub key: TabKey,
    /// Original ordinal in the full `members` slice, including hidden members.
    pub ordinal: usize,
    /// Unclipped full tab rectangle.
    pub full_bounds: LogicalRect,
    /// Visible clipped rectangle inside the strip viewport.
    pub visible_bounds: LogicalRect,
    /// Layout and clipped content geometry.
    pub slots: SolvedContentSlots,
    /// Whether the trailing slot acts as a close button.
    pub closable: bool,
    /// Whether this tab is currently selected.
    pub selected: bool,
}

impl SolvedTabItem {
    /// Layout and visibility of the leading slot.
    #[must_use]
    pub const fn leading_slot(&self) -> Option<SolvedSlot> {
        self.slots.leading
    }

    /// Layout and visibility of the label slot.
    #[must_use]
    pub const fn label_slot(&self) -> SolvedSlot {
        self.slots.text
    }

    /// Layout and visibility of the status slot.
    #[must_use]
    pub const fn status_slot(&self) -> Option<SolvedSlot> {
        self.slots.status
    }

    /// Layout and visibility of the trailing slot.
    #[must_use]
    pub const fn trailing_slot(&self) -> Option<SolvedSlot> {
        self.slots.trailing
    }

    /// Full label rectangle anchored to this tab.
    #[must_use]
    pub const fn text_layout_bounds(&self) -> LogicalRect {
        self.slots.text.layout_bounds
    }

    /// Clipped label rectangle, retaining a positioned empty rectangle if fully clipped.
    #[must_use]
    pub fn text_bounds(&self) -> LogicalRect {
        self.text_layout_bounds().clamp_to(self.visible_bounds)
    }

    /// Visible portion of the leading slot.
    #[must_use]
    pub fn leading_slot_bounds(&self) -> Option<LogicalRect> {
        self.slots.leading.and_then(|s| s.visible_bounds)
    }

    /// Visible portion of the status slot.
    #[must_use]
    pub fn status_slot_bounds(&self) -> Option<LogicalRect> {
        self.slots.status.and_then(|s| s.visible_bounds)
    }

    /// Paint bounds of the trailing slot, including slivers without a visible center.
    #[must_use]
    pub fn trailing_slot_bounds(&self) -> Option<LogicalRect> {
        self.slots.trailing.and_then(|s| s.visible_bounds)
    }

    /// Trailing slot when enabled as a close button.
    #[must_use]
    pub const fn close_slot(&self) -> Option<SolvedSlot> {
        if self.closable {
            self.slots.trailing
        } else {
            None
        }
    }

    /// Visible close button hit area, available only while the slot center is visible.
    #[must_use]
    pub fn close_bounds(&self) -> Option<LogicalRect> {
        self.close_slot().and_then(|s| s.hit_bounds())
    }
}

/// Hit-test outcome inside a [`SolvedTabStrip`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStripHit {
    /// Clicked or hovered a host-provided header button.
    Action(HeaderActionId),
    /// Clicked or hovered a tab's body.
    TabBody(TabKey),
    /// Clicked or hovered a tab's close button.
    TabClose(TabKey),
    /// Clicked the scroll-backward overflow button.
    ScrollBackward,
    /// Clicked the scroll-forward overflow button.
    ScrollForward,
    /// Clicked the overflow tab-list menu opener.
    OverflowMenu,
    /// Clicked empty trailing space in the strip (whole-group drag region).
    EmptySpace,
}

/// Drop targeting result for a pointer over a tab strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStripDropHit {
    /// A valid insertion gap in the tab viewport.
    Gap {
        /// Insertion index in the original member slice, including hidden members.
        index: usize,
        /// Visible tab under the pointer, including its close slot, if any.
        hovered: Option<TabKey>,
    },
    /// Header chrome or spacing outside the viewport blocks insertion.
    Blocked,
    /// The pointer is outside the header.
    Outside,
}

/// Drop result ready to pass to the dockspace interaction model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabDropHit {
    /// Outside the header.
    Outside,
    /// Inside the header but outside the tab viewport.
    Blocked,
    /// A valid insertion slot with an optional inactive hover target.
    Gap(TabDropSlot),
}

// Unscrolled horizontal geometry in logical flow order, including offscreen tabs.
#[derive(Clone, Debug, PartialEq)]
struct TabSpan {
    key: TabKey,
    ordinal: usize,
    start: f64,
    width: f64,
    leading: f64,
    status: f64,
    trailing: f64,
    closable: bool,
}

/// Solved horizontal tab strip layout ready for rendering and hit-testing.
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedTabStrip {
    /// Complete header rectangle.
    pub header_bounds: LogicalRect,
    /// Visible leading actions in input order, from the edge toward the tabs.
    pub leading_actions: Vec<SolvedHeaderAction>,
    /// Visible trailing actions in input order, from the tabs toward the edge.
    pub trailing_actions: Vec<SolvedHeaderAction>,
    /// Valid actions hidden for lack of space, in retention priority order.
    pub hidden_actions: Vec<HeaderActionId>,
    /// Clipped tab scrolling viewport inside `header_bounds`.
    pub viewport: LogicalRect,
    /// Clamped horizontal scroll offset (`0.0..=max_scroll_offset`).
    pub scroll_offset: f64,
    /// Maximum scroll offset (`0.0` when all tabs fit without overflow).
    pub max_scroll_offset: f64,
    /// Whether the strip can scroll toward the first tab.
    pub can_scroll_backward: bool,
    /// Whether the strip can scroll toward the last tab.
    pub can_scroll_forward: bool,
    /// Visible or partially visible tabs in visual order.
    pub tabs: Vec<SolvedTabItem>,
    /// Tabs completely scrolled outside `viewport`.
    pub hidden_tabs: Vec<TabKey>,
    /// Number of tabs completely scrolled outside `viewport`.
    pub overflow_count: usize,
    /// Scroll-backward button rectangle when overflowed.
    pub scroll_backward: Option<LogicalRect>,
    /// Scroll-forward button rectangle when overflowed.
    pub scroll_forward: Option<LogicalRect>,
    /// Overflow tab-list menu button rectangle when overflowed.
    pub overflow_menu: Option<LogicalRect>,
    /// Empty trailing space after the last tab (useful for group dragging).
    pub trailing_space: Option<LogicalRect>,
    /// Effective flow direction.
    pub direction: LayoutDirection,
    tab_spans: Vec<TabSpan>,
    member_count: usize,
}

/// Inputs for a single horizontal strip layout pass.
#[derive(Clone, Copy, Debug)]
pub struct TabStripRequest<'a> {
    header_bounds: LogicalRect,
    members: &'a [TabMemberInfo],
    direction: LayoutDirection,
    scroll_offset: f64,
    config: TabStripConfig,
    leading_actions: &'a [HeaderActionSlot],
    trailing_actions: &'a [HeaderActionSlot],
}

impl<'a> TabStripRequest<'a> {
    /// Starts an unscrolled LTR strip without header actions.
    #[must_use]
    pub fn new(header_bounds: LogicalRect, members: &'a [TabMemberInfo]) -> Self {
        Self {
            header_bounds,
            members,
            direction: LayoutDirection::Ltr,
            scroll_offset: 0.0,
            config: TabStripConfig::default(),
            leading_actions: &[],
            trailing_actions: &[],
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

    /// Sets sizing and spacing.
    #[must_use]
    pub const fn config(mut self, config: TabStripConfig) -> Self {
        self.config = config;
        self
    }

    /// Sets leading header actions.
    #[must_use]
    pub const fn leading_actions(mut self, leading_actions: &'a [HeaderActionSlot]) -> Self {
        self.leading_actions = leading_actions;
        self
    }

    /// Sets trailing header actions.
    #[must_use]
    pub const fn trailing_actions(mut self, trailing_actions: &'a [HeaderActionSlot]) -> Self {
        self.trailing_actions = trailing_actions;
        self
    }

    /// Measures each visible member once, including those scrolled out of view.
    #[must_use]
    pub fn solve(
        self,
        mut measure: impl FnMut(&TabMemberInfo) -> TabMeasurement,
    ) -> SolvedTabStrip {
        let Self {
            header_bounds,
            members,
            direction,
            scroll_offset,
            config,
            leading_actions,
            trailing_actions,
        } = self;
        let config = config.normalized();
        let min_width = config.min_tab_width;
        let spacing = config.spacing;
        let horizontal_padding = config.tab_horizontal_padding;
        let close_inset = effective_close_inset(horizontal_padding);
        let pad = (horizontal_padding * 0.5).max(2.0);
        let spaced = |width: f64, gap: f64| if width > 0.0 { width + gap } else { 0.0 };
        let visible_members = members.iter().enumerate().filter(|(_, m)| m.visible);
        let mut next_start = 0.0;
        let mut tab_spans: Vec<TabSpan> = visible_members
            .clone()
            .map(|(ordinal, m)| {
                let input = measure(m);
                let leading = nonnegative_finite(input.leading_extent);
                let status = nonnegative_finite(input.status_extent);
                let trailing =
                    if input.closable || input.reserve_trailing_slot || config.reserve_close_slot {
                        config.close_button_extent
                    } else {
                        0.0
                    };
                let width = (nonnegative_finite(input.label_width)
                    + horizontal_padding
                    + spaced(leading, config.leading_slot_spacing)
                    + spaced(status, config.status_slot_spacing)
                    + trailing)
                    .clamp(min_width, config.max_tab_width);
                let span = TabSpan {
                    key: m.key,
                    ordinal,
                    start: next_start,
                    width,
                    leading,
                    status,
                    trailing,
                    closable: input.closable,
                };
                next_start = (next_start + width + spacing).min(f64::MAX);
                span
            })
            .collect();

        let mut content_width = tab_spans
            .last()
            .map_or(0.0, |span| (span.start + span.width).min(f64::MAX));
        let btn_w = config.overflow_button_extent;
        let min_tab_slice = min_width.clamp(16.0, 32.0);
        let menu_reserve = if tab_spans.len() > 1 { btn_w } else { 0.0 };
        let mut band = HeaderBand::new(header_bounds, direction);
        let (leading_actions, trailing_actions, hidden_actions) = band.place_actions(
            leading_actions,
            trailing_actions,
            config.action_spacing,
            content_width.min(min_tab_slice + menu_reserve),
        );
        let middle_width = band.width();
        if let [only] = tab_spans.as_mut_slice() {
            only.width = only.width.min(band.remaining().width());
            content_width = only.width;
        }
        let overflows = content_width > middle_width + 0.5 && tab_spans.len() > 1;
        let (scroll_backward, scroll_forward, overflow_menu) =
            if overflows && btn_w > 0.0 && middle_width > 0.0 {
                if middle_width >= (btn_w + spacing) * 3.0 + min_tab_slice {
                    let menu = band.take_trailing(btn_w, spacing);
                    let forward = band.take_trailing(btn_w, spacing);
                    let backward = band.take_trailing(btn_w, spacing);
                    (Some(backward), Some(forward), Some(menu))
                } else {
                    (None, None, Some(band.take_trailing(btn_w, 0.0)))
                }
            } else {
                (None, None, None)
            };

        let viewport = band.remaining();
        let viewport_w = viewport.width();

        let max_scroll_offset = (content_width - viewport_w).max(0.0);
        let scroll_offset = if scroll_offset.is_finite() {
            scroll_offset.clamp(0.0, max_scroll_offset)
        } else {
            0.0
        };

        let mut tabs = Vec::with_capacity(tab_spans.len());
        let mut hidden_tabs = Vec::new();

        for ((_, member), span) in visible_members.zip(&tab_spans) {
            let w = span.width;
            let cursor = span.start - scroll_offset;
            let x = match direction {
                LayoutDirection::Ltr => viewport.x() + cursor,
                LayoutDirection::Rtl => viewport.max().x() - cursor - w,
            };
            let full_bounds =
                LogicalRect::new(x, viewport.y(), w, viewport.height()).unwrap_or(viewport);

            let Some(visible_bounds) = full_bounds.intersect(viewport) else {
                hidden_tabs.push(member.key);
                continue;
            };
            let spec = ContentSlotSpec::default()
                .with_padding(pad, pad)
                .with_leading(span.leading, config.leading_slot_spacing)
                .with_status(span.status, config.status_slot_spacing)
                .with_trailing(span.trailing, close_inset);
            tabs.push(SolvedTabItem {
                key: member.key,
                ordinal: span.ordinal,
                full_bounds,
                visible_bounds,
                slots: solve_content_slots(full_bounds, viewport, direction, spec),
                closable: span.closable,
                selected: member.selected,
            });
        }

        let trailing_space = if !overflows && content_width < viewport_w {
            Some(match direction {
                LayoutDirection::Ltr => horizontal_slice(
                    viewport,
                    (viewport.x() + content_width).min(viewport.max().x()),
                    viewport.max().x(),
                ),
                LayoutDirection::Rtl => horizontal_slice(
                    viewport,
                    viewport.x(),
                    (viewport.max().x() - content_width).max(viewport.x()),
                ),
            })
        } else {
            None
        };

        SolvedTabStrip {
            header_bounds,
            leading_actions,
            trailing_actions,
            hidden_actions,
            viewport,
            scroll_offset,
            max_scroll_offset,
            can_scroll_backward: scroll_offset > 0.5,
            can_scroll_forward: scroll_offset + 0.5 < max_scroll_offset,
            tabs,
            overflow_count: hidden_tabs.len(),
            hidden_tabs,
            scroll_backward,
            scroll_forward,
            overflow_menu,
            trailing_space,
            direction,
            tab_spans,
            member_count: members.len(),
        }
    }
}

impl SolvedTabStrip {
    /// Solves a horizontal tab strip inside `header_bounds` for `members`.
    /// Non-finite measurements are treated as zero before applying the minimum tab width.
    #[must_use]
    pub fn solve<F>(
        header_bounds: LogicalRect,
        members: &[TabMemberInfo],
        scroll_offset: f64,
        direction: LayoutDirection,
        config: TabStripConfig,
        closable: impl Fn(&TabMemberInfo) -> bool,
        measure_label_width: F,
    ) -> Self
    where
        F: FnMut(&TabMemberInfo) -> f64,
    {
        Self::solve_with_actions(
            header_bounds,
            members,
            scroll_offset,
            direction,
            config,
            &[],
            &[],
            closable,
            measure_label_width,
        )
    }

    /// Solves a strip with actions in logical order on either side of the tabs and controls.
    ///
    /// The first valid occurrence of each ID wins, scanning leading actions first.
    /// Narrow headers retain actions by descending priority, breaking ties in input
    /// order (leading before trailing). Overflow menus take precedence over actions.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn solve_with_actions<F>(
        header_bounds: LogicalRect,
        members: &[TabMemberInfo],
        scroll_offset: f64,
        direction: LayoutDirection,
        config: TabStripConfig,
        leading_actions: &[HeaderActionSlot],
        trailing_actions: &[HeaderActionSlot],
        closable: impl Fn(&TabMemberInfo) -> bool,
        mut measure_label_width: F,
    ) -> Self
    where
        F: FnMut(&TabMemberInfo) -> f64,
    {
        TabStripRequest::new(header_bounds, members)
            .scroll_offset(scroll_offset)
            .direction(direction)
            .config(config)
            .leading_actions(leading_actions)
            .trailing_actions(trailing_actions)
            .solve(|m| TabMeasurement::new(measure_label_width(m)).with_closable(closable(m)))
    }

    /// Returns the scroll offset to use in the next [`Self::solve`] to reveal `key`.
    ///
    /// Moves the viewport by the smallest amount needed to show the entire tab,
    /// or to fill the viewport with the tab when it is too wide to fit. Offsets
    /// follow logical tab order in either flow direction, including tabs that
    /// are currently scrolled completely out of view.
    ///
    /// Returns the current offset for absent or invisible members and empty viewports.
    #[must_use]
    pub fn ensure_tab_visible(&self, key: TabKey) -> f64 {
        let Some(span) = self.tab_spans.iter().find(|span| span.key == key) else {
            return self.scroll_offset;
        };
        reveal_scroll_offset(
            span.start,
            span.width,
            self.viewport.width(),
            self.scroll_offset,
            self.max_scroll_offset,
        )
    }

    /// Returns the bounds of a visible header action, or `None` for absent or hidden IDs.
    #[must_use]
    pub fn action_bounds(&self, id: HeaderActionId) -> Option<LogicalRect> {
        self.leading_actions
            .iter()
            .chain(&self.trailing_actions)
            .find(|action| action.id == id)
            .map(|action| action.bounds)
    }

    /// Clips an action to the host's visible region.
    #[must_use]
    pub fn visible_action_bounds(
        &self,
        id: HeaderActionId,
        clip: LogicalRect,
    ) -> Option<LogicalRect> {
        self.action_bounds(id).and_then(|r| r.intersect(clip))
    }

    fn side_band(&self, left: bool) -> Option<LogicalRect> {
        let header = self.header_bounds;
        let (start, end) = if left {
            (header.x(), self.viewport.x())
        } else {
            (self.viewport.max().x(), header.max().x())
        };
        (end > start).then(|| horizontal_slice(header, start, end))
    }

    /// Header area before the viewport, including action spacing.
    #[must_use]
    pub fn leading_band(&self) -> Option<LogicalRect> {
        self.side_band(self.direction == LayoutDirection::Ltr)
    }

    /// Header area after the viewport, including overflow controls and spacing.
    #[must_use]
    pub fn trailing_band(&self) -> Option<LogicalRect> {
        self.side_band(self.direction == LayoutDirection::Rtl)
    }

    /// Signed scroll speed in logical order, ranging from -1 at the leading edge to
    /// +1 at the trailing edge. Each ramp occupies at most a quarter of the viewport.
    #[must_use]
    pub fn edge_scroll_factor(&self, point: LogicalPoint, edge_extent: f64) -> f64 {
        self.edge_scroll_factor_clipped(point, self.viewport, edge_extent)
    }

    /// Computes the logical scroll ramps at the edges of the viewport visible inside the host clip.
    #[must_use]
    pub fn edge_scroll_factor_clipped(
        &self,
        point: LogicalPoint,
        clip: LogicalRect,
        edge_extent: f64,
    ) -> f64 {
        let Some(viewport) = self.viewport.intersect(clip) else {
            return 0.0;
        };
        let zone = nonnegative_finite(edge_extent).min(viewport.width() * 0.25);
        if zone <= 0.0 || self.max_scroll_offset <= 0.0 || !viewport.contains(point) {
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
        match self.direction {
            LayoutDirection::Ltr => factor,
            LayoutDirection::Rtl => -factor,
        }
    }

    /// Viewport-clamped position in full member order. Indices beyond the end gap return None.
    #[must_use]
    pub fn gap_x(&self, index: usize) -> Option<f64> {
        let v = self.viewport;
        if index > self.member_count || v.width() <= 0.0 {
            return None;
        }
        let next = self.tab_spans.partition_point(|span| span.ordinal < index);
        let position = match self.tab_spans.get(next) {
            Some(span) => span.start,
            None => self
                .tab_spans
                .last()
                .map_or(0.0, |span| span.start + span.width),
        };
        let x = match self.direction {
            LayoutDirection::Ltr => v.x() + position - self.scroll_offset,
            LayoutDirection::Rtl => v.max().x() - (position - self.scroll_offset),
        };
        Some(x.clamp(v.x(), v.max().x()))
    }

    /// Insertion marker kept within the viewport even at the first and last gaps.
    #[must_use]
    pub fn gap_bounds(&self, index: usize, thickness: f64, inset_y: f64) -> Option<LogicalRect> {
        let x = self.gap_x(index)?;
        let v = self.viewport;
        let t = nonnegative_finite(thickness).min(v.width());
        if t <= 0.0 || v.height() <= 0.0 {
            return None;
        }
        let left = (x - t * 0.5).clamp(v.x(), (v.max().x() - t).max(v.x()));
        let iy = nonnegative_finite(inset_y).min((v.height() - 1.0).max(0.0) * 0.5);
        LogicalRect::new(left, v.y() + iy, t, v.height() - 2.0 * iy)
            .ok()
            .map(|r| r.clamp_to(v))
    }

    /// Resolves a drop slot, omitting the selected tab from dwell activation.
    #[must_use]
    pub fn drop_slot_at(
        &self,
        surface: SurfaceId,
        tabs: NodeId,
        point: LogicalPoint,
    ) -> TabDropHit {
        match self.drop_hit_at(point) {
            TabStripDropHit::Outside => TabDropHit::Outside,
            TabStripDropHit::Blocked => TabDropHit::Blocked,
            TabStripDropHit::Gap { index, hovered } => TabDropHit::Gap(TabDropSlot {
                surface,
                tabs_node: tabs,
                index,
                hovered_tab: hovered.filter(|key| {
                    self.tabs
                        .iter()
                        .find(|t| t.key == *key)
                        .is_some_and(|t| !t.selected)
                }),
            }),
        }
    }

    /// Hit-tests `point` against header actions, tabs, close buttons, controls, and empty space.
    #[must_use]
    pub fn hit_test(&self, point: LogicalPoint) -> Option<TabStripHit> {
        if !self.header_bounds.contains(point) {
            return None;
        }
        if let Some(action) = self
            .leading_actions
            .iter()
            .chain(&self.trailing_actions)
            .find(|action| action.bounds.contains(point))
        {
            return Some(TabStripHit::Action(action.id));
        }
        if self.scroll_backward.is_some_and(|r| r.contains(point)) {
            return Some(TabStripHit::ScrollBackward);
        }
        if self.scroll_forward.is_some_and(|r| r.contains(point)) {
            return Some(TabStripHit::ScrollForward);
        }
        if self.overflow_menu.is_some_and(|r| r.contains(point)) {
            return Some(TabStripHit::OverflowMenu);
        }
        for tab in &self.tabs {
            if tab.close_bounds().is_some_and(|r| r.contains(point)) {
                return Some(TabStripHit::TabClose(tab.key));
            }
            if tab.visible_bounds.contains(point) {
                return Some(TabStripHit::TabBody(tab.key));
            }
        }
        Some(TabStripHit::EmptySpace)
    }

    /// Resolves a drop only inside the viewport, excluding actions and overflow controls.
    /// Use [`Self::drop_index_at`] when only the projected gap index is needed.
    #[must_use]
    pub fn drop_hit_at(&self, point: LogicalPoint) -> TabStripDropHit {
        if !self.header_bounds.contains(point) {
            return TabStripDropHit::Outside;
        }
        if !self.viewport.contains(point) {
            return TabStripDropHit::Blocked;
        }
        let hovered = self
            .tabs
            .iter()
            .find(|tab| tab.visible_bounds.contains(point))
            .map(|tab| tab.key);
        TabStripDropHit::Gap {
            index: self.drop_index_at(point),
            hovered,
        }
    }

    /// Returns a gap index in the original `members` slice (`0..=members.len()`).
    ///
    /// The gap precedes the next tab whose midpoint follows the pointer in logical flow order,
    /// including tabs outside the scrolled viewport. Hidden members keep their original indices.
    /// Past the final midpoint or when every member is hidden, the gap appends after all members.
    #[must_use]
    pub fn drop_index_at(&self, point: LogicalPoint) -> usize {
        let offset = match self.direction {
            LayoutDirection::Ltr => point.x() - self.viewport.x(),
            LayoutDirection::Rtl => self.viewport.max().x() - point.x(),
        };
        let position = offset.clamp(0.0, self.viewport.width()) + self.scroll_offset;
        let index = self
            .tab_spans
            .partition_point(|tab| (tab.start + tab.width * 0.5).min(f64::MAX) <= position);
        self.tab_spans
            .get(index)
            .map_or(self.member_count, |tab| tab.ordinal)
    }
}

#[cfg(test)]
mod tests;
