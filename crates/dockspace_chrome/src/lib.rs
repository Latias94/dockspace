//! Pure-math horizontal tab strip, overflow controls, and tab-list popup solver.
//!
//! Measure custom tabs once with [`MeasuredTabStrip`] or supply native widget bounds
//! to [`NativeTabStrip`]. Both support clipped hit testing and full member gap indices.
//! [`ChromeSurfaceState`] arbitrates presented geometry without handling input events.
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
//!         pinned: false,
//!         layout_title: None,
//!     },
//!     TabMemberInfo {
//!         key: TabKey::Item(ItemId::const_new::<2>()),
//!         item: Some(ItemId::const_new::<2>()),
//!         visible: true,
//!         selected: false,
//!         pinned: false,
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

pub mod a11y;
pub mod color;
mod config;
mod header;
mod labels;
mod native;
mod navigation;
mod scroll;
pub mod theme;
pub use color::{
    HexColorError, Srgba8, format_css_hex, format_css_hex_rgba, hsla_to_srgba8, is_dark_hsla,
    is_dark_srgb, parse_css_hex, prefer_dark_ink_over, srgba8_to_hsla,
};
pub use native::{NativeRevealIntent, NativeTabSlot, NativeTabStrip, NativeTabStripInput};
pub use navigation::PopupNavigation;
pub use scroll::{AutoScrollConfig, AutoScrollStep};
pub use theme::{
    TabIndicatorPlacement, TabIndicatorScope, TabShape, sanitize_bounded_f32, sanitize_bounded_f64,
    sanitize_non_negative_or_default_f32,
};
mod popup;
mod slots;
mod surface;
mod visual;
pub use config::{TabStripConfig, TabStripConfigPatch};
pub use header::{
    EdgeStripHit, HeaderActionId, HeaderActionSlot, SolvedEdgeStrip, SolvedHeader,
    SolvedHeaderAction, SolvedSurfaceFallback,
};
use header::{HeaderBand, horizontal_slice};
pub use labels::DockLabels;
pub use popup::{
    PopupHorizontalAlign, PopupMenuConfig, PopupMenuHit, PopupMenuRequest, PopupPlacementRequest,
    PopupRowMeasurement, SolvedPopupMenu, SolvedPopupPlacement, SolvedPopupRow,
    solve_popup_placement,
};
pub use slots::{
    ContentSlotSpec, SolvedContentSlots, SolvedSlot, reveal_scroll_offset, solve_content_slots,
};
pub use surface::{
    ChromeSurfaceState, OverflowPopup, SurfaceHit, SurfaceHitKind, SurfaceHitOptions,
};
pub use visual::{
    composite_srgb_over, concentric_inner_radius, expand_hit_bounds_in_band,
    expand_hit_bounds_in_band_into, prefer_dark_ink_on_srgb, relative_luminance_srgb,
};

const fn nonnegative_finite(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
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
    /// Replaces invalid dimensions with zero and enforces size minima.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.label_width = nonnegative_finite(self.label_width);
        self.leading_extent = nonnegative_finite(self.leading_extent);
        self.status_extent = nonnegative_finite(self.status_extent);
        self
    }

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
    /// Whether this tab is pinned at the leading edge of its container.
    pub pinned: bool,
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
    pinned: bool,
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
    drop_target: Option<(SurfaceId, NodeId)>,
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

    /// Measures each visible member once and retains intrinsic dimensions for later projections.
    #[must_use]
    pub fn measure(
        self,
        measure: impl FnMut(&TabMemberInfo) -> TabMeasurement,
    ) -> MeasuredTabStrip {
        MeasuredTabStrip::from_measurements(self.members, measure)
            .with_config(self.config)
            .with_actions(self.leading_actions, self.trailing_actions)
    }

    /// Measures each visible member once, including those scrolled out of view.
    #[must_use]
    pub fn solve(self, measure: impl FnMut(&TabMemberInfo) -> TabMeasurement) -> SolvedTabStrip {
        self.measure(measure)
            .reproject(self.header_bounds, self.scroll_offset, self.direction)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct MeasuredTab {
    ordinal: usize,
    key: TabKey,
    selected: bool,
    pinned: bool,
    input: TabMeasurement,
}

/// Intrinsic measurements and member identities independent of the current viewport.
/// Measure again when members, selection, labels or host metrics change.
#[derive(Clone, Debug, PartialEq)]
pub struct MeasuredTabStrip {
    members: Vec<MeasuredTab>,
    member_count: usize,
    config: TabStripConfig,
    actions: header::ActionBudget,
}

#[derive(Default)]
struct ProjectionBuffers {
    actions: header::Actions,
    tabs: Vec<SolvedTabItem>,
    hidden_tabs: Vec<TabKey>,
    spans: Vec<TabSpan>,
}

impl MeasuredTabStrip {
    /// Captures each visible member once, retaining original ordinals and the full member count.
    #[must_use]
    pub fn from_measurements(
        members: &[TabMemberInfo],
        mut measure: impl FnMut(&TabMemberInfo) -> TabMeasurement,
    ) -> Self {
        Self {
            members: members
                .iter()
                .enumerate()
                .filter(|(_, m)| m.visible)
                .map(|(ordinal, m)| {
                    let mut input = measure(m).normalized();
                    if m.pinned {
                        input.closable = false;
                    }
                    MeasuredTab {
                        ordinal,
                        key: m.key,
                        selected: m.selected,
                        pinned: m.pinned,
                        input,
                    }
                })
                .collect(),
            member_count: members.len(),
            config: TabStripConfig::default(),
            actions: header::ActionBudget::default(),
        }
    }

    /// Changes the spacing and sizing policy without remeasuring labels.
    #[must_use]
    pub fn with_config(mut self, config: TabStripConfig) -> Self {
        self.config = config.normalized();
        self
    }

    /// Replaces the action budget without remeasuring labels.
    #[must_use]
    pub fn with_actions(
        mut self,
        leading: &[HeaderActionSlot],
        trailing: &[HeaderActionSlot],
    ) -> Self {
        self.actions = header::ActionBudget::new(leading, trailing);
        self
    }

    /// Projects into a new header at a logical scroll offset.
    #[must_use]
    pub fn reproject(
        &self,
        header: LogicalRect,
        offset: f64,
        direction: LayoutDirection,
    ) -> SolvedTabStrip {
        self.project(header, offset, direction, ProjectionBuffers::default())
    }

    /// Reuses every output vector and preserves the output's bound drop target.
    pub fn reproject_into(
        &self,
        header: LogicalRect,
        offset: f64,
        direction: LayoutDirection,
        out: &mut SolvedTabStrip,
    ) {
        use std::mem::take;
        let buffers = ProjectionBuffers {
            actions: header::Actions {
                leading: take(&mut out.leading_actions),
                trailing: take(&mut out.trailing_actions),
                hidden: take(&mut out.hidden_actions),
            },
            tabs: take(&mut out.tabs),
            hidden_tabs: take(&mut out.hidden_tabs),
            spans: take(&mut out.tab_spans),
        };
        let target = out.drop_target;
        *out = self.project(header, offset, direction, buffers);
        out.drop_target = target;
    }

    fn project(
        &self,
        header_bounds: LogicalRect,
        scroll_offset: f64,
        direction: LayoutDirection,
        buffers: ProjectionBuffers,
    ) -> SolvedTabStrip {
        let ProjectionBuffers {
            mut actions,
            mut tabs,
            mut hidden_tabs,
            spans: mut tab_spans,
        } = buffers;
        let config = self.config;
        let min_width = config.min_tab_width;
        let spacing = config.spacing;
        let horizontal_padding = config.tab_horizontal_padding;
        let close_inset = effective_close_inset(horizontal_padding);
        let pad = (horizontal_padding * 0.5).max(2.0);
        let spaced = |width: f64, gap: f64| if width > 0.0 { width + gap } else { 0.0 };
        let mut next_start = 0.0;
        tab_spans.clear();
        tab_spans.extend(self.members.iter().map(|m| {
            let input = m.input;
            let closable = input.closable && !m.pinned;
            let leading = input.leading_extent;
            let status = input.status_extent;
            let trailing = if closable
                || input.reserve_trailing_slot
                || (!m.pinned && config.reserve_close_slot)
            {
                config.close_button_extent
            } else {
                0.0
            };
            let (tab_min, tab_max) = if m.pinned {
                match (config.pinned_min_tab_width, config.pinned_max_tab_width) {
                    (Some(lo), Some(hi)) => (lo, hi.max(lo)),
                    (Some(lo), None) => (lo, config.max_tab_width.max(lo)),
                    (None, Some(hi)) => (min_width.min(hi), hi),
                    (None, None) => (min_width, config.max_tab_width),
                }
            } else {
                (min_width, config.max_tab_width)
            };
            let width = (input.label_width
                + horizontal_padding
                + spaced(leading, config.leading_slot_spacing)
                + spaced(status, config.status_slot_spacing)
                + trailing)
                .clamp(tab_min, tab_max);
            let span = TabSpan {
                key: m.key,
                ordinal: m.ordinal,
                start: next_start,
                width,
                leading,
                status,
                trailing,
                closable,
                pinned: m.pinned,
            };
            next_start = (next_start + width + spacing).min(f64::MAX);
            span
        }));

        let mut content_width = tab_spans
            .last()
            .map_or(0.0, |span| (span.start + span.width).min(f64::MAX));
        let btn_w = config.overflow_button_extent;
        let min_tab_slice = min_width.clamp(16.0, 32.0);
        let menu_reserve = if tab_spans.len() > 1 { btn_w } else { 0.0 };
        let mut band = HeaderBand::new(header_bounds, direction);
        self.actions.place(
            &mut band,
            config.action_spacing,
            content_width.min(min_tab_slice + menu_reserve),
            &mut actions,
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
        let scroll_offset = nonnegative_finite(scroll_offset).min(max_scroll_offset);
        tabs.clear();
        hidden_tabs.clear();
        for (member, span) in self.members.iter().zip(&tab_spans) {
            let w = span.width;
            let cursor = span.start - scroll_offset;
            let x = match direction {
                LayoutDirection::Ltr => viewport.x() + cursor,
                LayoutDirection::Rtl => viewport.max().x() - cursor - w,
            };
            let Ok(full_bounds) = LogicalRect::new(x, viewport.y(), w, viewport.height()) else {
                hidden_tabs.push(member.key);
                continue;
            };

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
                pinned: span.pinned,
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
            leading_actions: actions.leading,
            trailing_actions: actions.trailing,
            hidden_actions: actions.hidden,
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
            member_count: self.member_count,
            drop_target: None,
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
        if self.max_scroll_offset <= 0.0 {
            return 0.0;
        }
        scroll::edge_factor(viewport, point, self.direction, edge_extent)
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

    /// Binds the model identity needed by [`Self::drop_hit_at_clipped`].
    #[must_use]
    pub fn with_drop_target(mut self, surface: SurfaceId, tabs: NodeId) -> Self {
        self.drop_target = Some((surface, tabs));
        self
    }

    /// Returns a model slot only for a gap on a bound strip. Use [`Self::classify_drop_clipped`]
    /// for unbound geometry or to distinguish blocked chrome from an outside point.
    #[must_use]
    pub fn drop_hit_at_clipped(
        &self,
        point: LogicalPoint,
        clip: LogicalRect,
    ) -> Option<TabDropSlot> {
        let (surface, tabs) = self.drop_target?;
        match self.drop_slot_at_clipped(surface, tabs, point, clip) {
            TabDropHit::Gap(slot) => Some(slot),
            TabDropHit::Outside | TabDropHit::Blocked => None,
        }
    }

    /// Resolves a drop slot, omitting the selected tab from dwell activation.
    #[must_use]
    pub fn drop_slot_at(
        &self,
        surface: SurfaceId,
        tabs: NodeId,
        point: LogicalPoint,
    ) -> TabDropHit {
        self.drop_slot_at_clipped(surface, tabs, point, self.header_bounds)
    }

    /// Resolves a clipped drop with an explicit target and separate blocked/outside results.
    #[must_use]
    pub fn drop_slot_at_clipped(
        &self,
        surface: SurfaceId,
        tabs: NodeId,
        point: LogicalPoint,
        clip: LogicalRect,
    ) -> TabDropHit {
        match self.classify_drop_clipped(point, clip) {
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
        self.hit_test_clipped(point, self.header_bounds)
    }

    /// Clips the entire header and requires the original close center to remain visible.
    #[must_use]
    pub fn hit_test_clipped(&self, point: LogicalPoint, clip: LogicalRect) -> Option<TabStripHit> {
        if !clip.contains(point) || !self.header_bounds.contains(point) {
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
            if tab.close_slot().is_some_and(|slot| {
                clip.contains(slot.center()) && slot.hit_bounds().is_some_and(|r| r.contains(point))
            }) {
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
        self.classify_drop_clipped(point, self.header_bounds)
    }

    /// Applies the host clip to the header before excluding action and overflow bands.
    #[must_use]
    pub fn classify_drop_clipped(&self, point: LogicalPoint, clip: LogicalRect) -> TabStripDropHit {
        if !clip.contains(point) || !self.header_bounds.contains(point) {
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
