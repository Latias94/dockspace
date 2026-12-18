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

use dockspace::{LayoutDirection, LogicalPoint, LogicalRect, TabKey, TabMemberInfo};

mod header;
pub use header::{HeaderActionId, HeaderActionSlot, SolvedHeaderAction};
use header::{HeaderBand, horizontal_slice};

/// Sizing parameters for solving a horizontal tab strip inside a container's `header_bounds`.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct TabStripConfig {
    /// Minimum width allocated to each tab in logical points.
    pub min_tab_width: f64,
    /// Maximum width allocated to each tab in logical points.
    pub max_tab_width: f64,
    /// Horizontal padding added around each measured tab label.
    pub tab_horizontal_padding: f64,
    /// Width of each tab's close button (`0.0` disables close button slots).
    pub close_button_extent: f64,
    /// Reserve close button space even when `closable` returns `false` for a tab.
    ///
    /// Keeps tab and label bounds stable if the host only enables the button on hover.
    /// Set this to `false` to reclaim that space on tabs without a close button.
    pub reserve_close_slot: bool,
    /// Width of each overflow control button (`ScrollBackward`, `ScrollForward`, `TabListMenu`).
    pub overflow_button_extent: f64,
    /// Horizontal spacing between adjacent tabs and overflow controls.
    pub spacing: f64,
    /// Space on the inward side of each visible header action, in logical points.
    pub action_spacing: f64,
}

impl Default for TabStripConfig {
    fn default() -> Self {
        Self {
            min_tab_width: 72.0,
            max_tab_width: 220.0,
            tab_horizontal_padding: 20.0,
            close_button_extent: 18.0,
            reserve_close_slot: true,
            overflow_button_extent: 24.0,
            spacing: 2.0,
            action_spacing: 0.0,
        }
    }
}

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

/// One visible or partially clipped tab inside [`SolvedTabStrip`].
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedTabItem {
    /// Direct tab key (`Item` or nested `Layout`).
    pub key: TabKey,
    /// Original ordinal in the full `members` slice, including hidden members.
    pub ordinal: usize,
    /// Unclipped full tab rectangle.
    pub full_bounds: LogicalRect,
    /// Visible clipped rectangle inside the strip viewport.
    pub visible_bounds: LogicalRect,
    /// Label layout rectangle inside `full_bounds`, with an origin that scrolls with the tab.
    pub text_layout_bounds: LogicalRect,
    /// Viewport-clipped label rectangle, with zero width when the label is fully clipped.
    pub text_bounds: LogicalRect,
    /// Viewport-clipped trailing slot for status or close chrome, when allocated.
    pub trailing_slot_bounds: Option<LogicalRect>,
    /// Optional close button rectangle when visible and closable.
    pub close_bounds: Option<LogicalRect>,
    /// Whether this tab is currently selected.
    pub selected: bool,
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

// Unscrolled horizontal geometry in logical flow order, including offscreen tabs.
#[derive(Clone, Debug, PartialEq)]
struct TabSpan {
    key: TabKey,
    ordinal: usize,
    start: f64,
    width: f64,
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
        let min_width = nonnegative_finite(config.min_tab_width).max(1.0);
        let max_width = nonnegative_finite(config.max_tab_width).max(min_width);
        let spacing = nonnegative_finite(config.spacing);
        let horizontal_padding = nonnegative_finite(config.tab_horizontal_padding);
        let close_inset = effective_close_inset(horizontal_padding);
        let pad = (horizontal_padding * 0.5).max(2.0);
        let close_extent = nonnegative_finite(config.close_button_extent);
        let close_slot_width = |closable| {
            if closable || config.reserve_close_slot {
                close_extent
            } else {
                0.0
            }
        };
        let visible_members = members.iter().enumerate().filter(|(_, m)| m.visible);
        let mut next_start = 0.0;
        let mut tab_spans: Vec<TabSpan> = visible_members
            .clone()
            .map(|(ordinal, m)| {
                let text_w = nonnegative_finite(measure_label_width(m));
                let closable = closable(m);
                let close_w = close_slot_width(closable);
                let width = (text_w + horizontal_padding + close_w).clamp(min_width, max_width);
                let span = TabSpan {
                    key: m.key,
                    ordinal,
                    start: next_start,
                    width,
                    closable,
                };
                next_start = (next_start + width + spacing).min(f64::MAX);
                span
            })
            .collect();

        let mut content_width = tab_spans
            .last()
            .map_or(0.0, |span| (span.start + span.width).min(f64::MAX));
        let btn_w = nonnegative_finite(config.overflow_button_extent);
        let min_tab_slice = min_width.clamp(16.0, 32.0);
        let menu_reserve = if tab_spans.len() > 1 { btn_w } else { 0.0 };
        let mut band = HeaderBand::new(header_bounds, direction);
        let (leading_actions, trailing_actions, hidden_actions) = band.place_actions(
            leading_actions,
            trailing_actions,
            nonnegative_finite(config.action_spacing),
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
            let close_w = close_slot_width(span.closable);
            let trailing_slot_bounds = if close_w > 0.0 {
                let cx = match direction {
                    LayoutDirection::Ltr => full_bounds.max().x() - close_w - close_inset,
                    LayoutDirection::Rtl => full_bounds.x() + close_inset,
                };
                LogicalRect::new(cx, full_bounds.y(), close_w, full_bounds.height())
                    .ok()
                    .and_then(|r| r.intersect(visible_bounds))
            } else {
                None
            };
            let left = full_bounds.x();
            let right = full_bounds.max().x();
            let text_layout_bounds = match direction {
                LayoutDirection::Ltr => {
                    let start = (left + pad).min(right);
                    horizontal_slice(full_bounds, start, (right - close_w - pad).max(start))
                }
                LayoutDirection::Rtl => {
                    let start = (right - pad).max(left);
                    horizontal_slice(full_bounds, (left + pad + close_w).min(start), start)
                }
            };
            let text_bounds = text_layout_bounds.clamp_to(visible_bounds);

            tabs.push(SolvedTabItem {
                key: member.key,
                ordinal: span.ordinal,
                full_bounds,
                visible_bounds,
                text_layout_bounds,
                text_bounds,
                trailing_slot_bounds,
                close_bounds: trailing_slot_bounds.filter(|_| span.closable),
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

        Self {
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
        let viewport_w = self.viewport.width();
        let leading_offset = span.start;
        let trailing_offset = span.start + span.width - viewport_w;
        if viewport_w == 0.0 || !trailing_offset.is_finite() {
            return self.scroll_offset;
        }

        // Either edge can be the lower scroll limit when a tab is wider than the viewport.
        self.scroll_offset
            .clamp(
                leading_offset.min(trailing_offset),
                leading_offset.max(trailing_offset),
            )
            .clamp(0.0, self.max_scroll_offset)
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
            if tab.close_bounds.is_some_and(|r| r.contains(point)) {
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

/// One row inside an overflow tab-list popup menu.
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedPopupRow {
    /// Associated tab key.
    pub key: TabKey,
    /// Row index (`0..len`).
    pub ordinal: usize,
    /// Row draw rectangle.
    pub bounds: LogicalRect,
    /// Clipped visible hit rectangle.
    pub visible_bounds: Option<LogicalRect>,
    /// Whether this row is currently selected.
    pub selected: bool,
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
        let row_h = nonnegative_finite(row_height).max(12.0);
        let pad = nonnegative_finite(padding);
        let visible_members: Vec<&TabMemberInfo> = members.iter().filter(|m| m.visible).collect();
        let content_h = (row_h * (visible_members.len() as f64)).min(f64::MAX);
        let popup_w = nonnegative_finite(width).min(popup_plane.width());
        let desired_h = (content_h + pad * 2.0)
            .min(nonnegative_finite(max_height).max(row_h))
            .min(popup_plane.height());

        let preferred_x = match direction {
            LayoutDirection::Ltr => anchor.max().x() - popup_w,
            LayoutDirection::Rtl => anchor.x(),
        };
        let x = preferred_x.clamp(
            popup_plane.x(),
            (popup_plane.max().x() - popup_w).max(popup_plane.x()),
        );
        let top = popup_plane.y();
        let bottom = popup_plane.max().y();
        let below_y = anchor.max().y().clamp(top, bottom);
        let above_y = anchor.y().clamp(top, bottom);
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
        let scroll_offset = if scroll_offset.is_finite() {
            scroll_offset.clamp(0.0, max_scroll_offset)
        } else {
            0.0
        };

        let mut rows = Vec::with_capacity(visible_members.len());
        for (ordinal, member) in visible_members.iter().enumerate() {
            let ry = viewport.y() + (ordinal as f64) * row_h - scroll_offset;
            let row_bounds =
                LogicalRect::new(viewport.x(), ry, viewport.width(), row_h).unwrap_or(viewport);
            rows.push(SolvedPopupRow {
                key: member.key,
                ordinal,
                bounds: row_bounds,
                visible_bounds: row_bounds.intersect(viewport),
                selected: member.selected,
            });
        }

        Self {
            bounds,
            viewport,
            scroll_offset,
            max_scroll_offset,
            rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::ItemId;

    fn member(id: u64, selected: bool) -> TabMemberInfo {
        TabMemberInfo {
            key: TabKey::Item(ItemId::try_from(id).unwrap()),
            item: Some(ItemId::try_from(id).unwrap()),
            layout_title: None,
            visible: true,
            selected,
        }
    }

    #[test]
    fn actions_retain_priority_then_input_order_and_preserve_menu_access() {
        use HeaderActionId::{Float, PaneMenu, Pin, Zoom};
        let members = [member(1, true), member(2, false)];
        let config = TabStripConfig {
            action_spacing: 2.0,
            ..TabStripConfig::default()
        };
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let solve = |width, pin_priority| {
                SolvedTabStrip::solve_with_actions(
                    LogicalRect::new(5.1, 6.0, width, 24.0).unwrap(),
                    &members,
                    0.0,
                    direction,
                    config,
                    &[
                        HeaderActionSlot::new(Zoom, 20.0, 2),
                        HeaderActionSlot::new(Pin, 20.0, pin_priority),
                    ],
                    &[
                        HeaderActionSlot::new(Float, 20.0, 2),
                        HeaderActionSlot::new(PaneMenu, 20.0, 2),
                    ],
                    |_| true,
                    |_| 10.0,
                )
            };
            let tied = solve(100.0, 2);
            assert_eq!(tied.hidden_actions, [Float, PaneMenu]);
            assert_eq!(tied.leading_actions[0].id, Zoom);
            assert_eq!(tied.leading_actions[1].id, Pin);
            assert_eq!(tied.trailing_actions, []);
            assert!((tied.viewport.width() - 32.0).abs() < 1e-12);
            assert_eq!(tied.action_bounds(Float), None);
            assert_eq!(solve(100.0, 1).trailing_actions[0].id, Float);
            let priority = solve(100.0, 3);
            assert_eq!(priority.hidden_actions, [Float, PaneMenu]);
            assert_eq!(priority.leading_actions[1].id, Pin);
            assert_eq!(priority.trailing_actions, []);
            let reduced = solve(160.0, 2);
            assert_eq!(reduced.hidden_actions, []);
            assert!(reduced.overflow_menu.is_some());
            assert!(reduced.scroll_backward.is_none());
            for width in [0.25, 12.0, 24.0, 55.0, 64.1] {
                let strip = solve(width, 3);
                assert_eq!(strip.hidden_actions.len(), 4);
                let menu = strip.overflow_menu.unwrap();
                assert!((menu.width() - width.min(24.0)).abs() < 1e-12);
                assert_eq!(strip.drop_hit_at(menu.center()), TabStripDropHit::Blocked);
            }
        }
    }

    #[test]
    fn first_valid_action_wins_and_lone_tab_uses_the_remaining_width() {
        use HeaderActionId::{Float, PaneMenu, Pin, Zoom};
        let members = [
            member(1, true),
            TabMemberInfo {
                visible: false,
                ..member(2, false)
            },
        ];
        let header = LogicalRect::new(10.0, 20.0, 100.0, 24.0).unwrap();
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let mut measured = Vec::new();
            let strip = SolvedTabStrip::solve_with_actions(
                header,
                &members,
                999.0,
                direction,
                TabStripConfig {
                    action_spacing: f64::NAN,
                    ..TabStripConfig::default()
                },
                &[
                    HeaderActionSlot::new(Float, 0.0, 1),
                    HeaderActionSlot::new(Pin, -1.0, 1),
                    HeaderActionSlot::new(PaneMenu, f64::INFINITY, 1),
                    HeaderActionSlot::new(Zoom, 20.0, 1),
                ],
                &[
                    HeaderActionSlot::new(Zoom, 80.0, 255),
                    HeaderActionSlot::new(Pin, f64::NAN, 1),
                    HeaderActionSlot::new(PaneMenu, 24.0, 1),
                ],
                |_| true,
                |member| {
                    measured.push(member.key);
                    300.0
                },
            );
            assert_eq!(measured, [members[0].key]);
            assert_eq!(strip.hidden_actions, []);
            assert_eq!(strip.leading_actions.len(), 1);
            assert_eq!(strip.trailing_actions.len(), 1);
            assert!((strip.action_bounds(Zoom).unwrap().width() - 20.0).abs() < f64::EPSILON);
            assert!((strip.viewport.width() - 56.0).abs() < f64::EPSILON);
            assert_eq!(strip.tabs[0].full_bounds, strip.viewport);
            assert!(strip.overflow_menu.is_none());
            assert_eq!(strip.drop_hit_at(header.max()), TabStripDropHit::Outside);
            let close = strip.tabs[0].close_bounds.unwrap().center();
            assert_eq!(
                strip.drop_hit_at(close),
                TabStripDropHit::Gap {
                    index: 2,
                    hovered: Some(members[0].key),
                }
            );
        }
    }

    #[test]
    fn strip_overflow_emits_controls_and_hit_tests() {
        let header = LogicalRect::new(0.0, 0.0, 220.0, 30.0).unwrap();
        let members = vec![
            member(1, true),
            member(2, false),
            member(3, false),
            member(4, false),
        ];
        let strip = SolvedTabStrip::solve(
            header,
            &members,
            0.0,
            LayoutDirection::Ltr,
            TabStripConfig::default(),
            |_| true,
            |_| 80.0,
        );
        assert!(strip.max_scroll_offset > 0.0);
        assert!(strip.overflow_menu.is_some());
        let menu_center = strip.overflow_menu.unwrap().center();
        assert_eq!(strip.hit_test(menu_center), Some(TabStripHit::OverflowMenu));
        let first_tab = &strip.tabs[0];
        assert_eq!(
            strip.hit_test(first_tab.text_bounds.center()),
            Some(TabStripHit::TabBody(TabKey::Item(ItemId::const_new::<1>())))
        );
    }

    #[test]
    fn close_slot_keeps_width_and_label_bounds_stable_on_hover() {
        let header = LogicalRect::new(0.0, 0.0, 400.0, 30.0).unwrap();
        let members = [member(1, true)];
        let config = TabStripConfig {
            reserve_close_slot: true,
            ..TabStripConfig::default()
        };
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let solve = |config, close_visible| {
                SolvedTabStrip::solve(
                    header,
                    &members,
                    0.0,
                    direction,
                    config,
                    |_| close_visible,
                    |_| 100.0,
                )
            };
            let hidden = solve(config, false);
            let shown = solve(config, true);
            assert_eq!(hidden.tabs[0].full_bounds, shown.tabs[0].full_bounds);
            assert_eq!(
                hidden.tabs[0].text_layout_bounds,
                shown.tabs[0].text_layout_bounds
            );
            let close = shown.tabs[0].close_bounds.unwrap();
            assert_eq!(hidden.tabs[0].close_bounds, None);
            assert_eq!(hidden.tabs[0].trailing_slot_bounds, Some(close));
            assert_eq!(shown.tabs[0].trailing_slot_bounds, Some(close));
            assert_eq!(
                hidden.hit_test(close.center()),
                Some(TabStripHit::TabBody(members[0].key))
            );
            assert_eq!(
                shown.hit_test(close.center()),
                Some(TabStripHit::TabClose(members[0].key))
            );

            let compact = TabStripConfig {
                reserve_close_slot: false,
                ..config
            };
            assert_eq!(solve(compact, true).tabs, shown.tabs);
            let compact = solve(compact, false);
            assert_eq!(compact.tabs[0].trailing_slot_bounds, None);
            assert!(
                (shown.tabs[0].full_bounds.width()
                    - compact.tabs[0].full_bounds.width()
                    - config.close_button_extent)
                    .abs()
                    < f64::EPSILON
            );
        }
    }

    #[test]
    fn overflow_cues_follow_logical_scroll_order_in_ltr_and_rtl() {
        let members = [
            member(1, true),
            member(2, false),
            member(3, false),
            member(4, false),
        ];
        let config = TabStripConfig::default();
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            for (width, offset, backward, forward, hidden) in [
                (550.0, 110.0, false, false, 0),
                (220.0, 0.0, false, true, 2),
                (220.0, 0.5, false, true, 2),
                (220.0, 110.0, true, true, 1),
                (220.0, 335.5, true, false, 2),
                (220.0, 1_000.0, true, false, 2),
            ] {
                let header = LogicalRect::new(0.0, 0.0, width, 30.0).unwrap();
                let strip = SolvedTabStrip::solve(
                    header,
                    &members,
                    offset,
                    direction,
                    config,
                    |_| true,
                    |_| 80.0,
                );
                assert_eq!(strip.can_scroll_backward, backward);
                assert_eq!(strip.can_scroll_forward, forward);
                assert_eq!(strip.overflow_count, hidden);
                assert_eq!(strip.overflow_count, strip.hidden_tabs.len());
            }
        }
    }

    #[test]
    fn narrow_headers_preserve_in_bounds_overflow_menu_and_popup_caps_width() {
        let members = vec![member(1, true), member(2, false), member(3, false)];
        for dir in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            for width in [0.0, 40.0, 60.0] {
                let header = LogicalRect::new(0.0, 0.0, width, 30.0).unwrap();
                let strip = SolvedTabStrip::solve(
                    header,
                    &members,
                    0.0,
                    dir,
                    TabStripConfig::default(),
                    |_| true,
                    |_| 90.0,
                );
                if width > 0.0 {
                    let menu = strip.overflow_menu.expect("overflow menu preserved");
                    assert!(menu.x() >= header.x() - 1e-6);
                    assert!(menu.max().x() <= header.max().x() + 1e-6);
                    assert_eq!(
                        strip.hit_test(menu.center()),
                        Some(TabStripHit::OverflowMenu)
                    );
                }
                let plane = LogicalRect::new(0.0, 0.0, width.max(1.0), 120.0).unwrap();
                let anchor = strip.overflow_menu.unwrap_or(header);
                let popup =
                    SolvedPopupMenu::solve(anchor, plane, &members, 24.0, 120.0, 180.0, 4.0, 0.0);
                assert!(
                    popup.bounds.width() <= plane.width() + 1e-6,
                    "popup width {} exceeded plane width {}",
                    popup.bounds.width(),
                    plane.width()
                );
            }
        }
    }

    #[test]
    fn drop_index_preserves_full_member_gaps_when_hidden_or_scrolled() {
        let mut members: Vec<_> = (1..=7).map(|id| member(id, false)).collect();
        for index in [0, 2, 4, 6] {
            members[index].visible = false;
        }
        let config = TabStripConfig {
            overflow_button_extent: 0.0,
            spacing: 0.0,
            reserve_close_slot: false,
            ..TabStripConfig::default()
        };
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            for (width, scroll, gaps) in [
                (
                    300.0,
                    0.0,
                    vec![(5.0, 1), (55.0, 3), (135.0, 5), (215.0, 7)],
                ),
                (60.0, 70.0, vec![(5.0, 3), (55.0, 5)]),
                (60.0, 180.0, vec![(5.0, 5), (55.0, 7)]),
            ] {
                let header = LogicalRect::new(10.0, 20.0, width, 30.0).unwrap();
                let strip = SolvedTabStrip::solve(
                    header,
                    &members,
                    scroll,
                    direction,
                    config,
                    |_| false,
                    |_| 60.0,
                );
                for (offset, gap) in gaps {
                    let x = match direction {
                        LayoutDirection::Ltr => header.x() + offset,
                        LayoutDirection::Rtl => header.max().x() - offset,
                    };
                    assert_eq!(
                        strip.drop_index_at(LogicalPoint::new(x, 35.0).unwrap()),
                        gap
                    );
                }
            }
        }
        for member in &mut members {
            member.visible = false;
        }
        let header = LogicalRect::new(0.0, 0.0, 300.0, 30.0).unwrap();
        let strip = SolvedTabStrip::solve(
            header,
            &members,
            0.0,
            LayoutDirection::Ltr,
            config,
            |_| false,
            |_| 0.0,
        );
        assert_eq!(strip.drop_index_at(header.center()), members.len());
        assert_eq!(
            strip.drop_hit_at(header.center()),
            TabStripDropHit::Gap {
                index: members.len(),
                hovered: None,
            }
        );
    }

    #[test]
    fn strip_and_popup_sanitize_nonfinite_measurements() {
        let members = [member(1, true), member(2, false)];
        let header = LogicalRect::new(10.0, 10.0, 150.0, 30.0).unwrap();
        let plane = LogicalRect::new(0.0, 0.0, 180.0, 120.0).unwrap();
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let strip = SolvedTabStrip::solve(
                header,
                &members,
                value,
                LayoutDirection::Rtl,
                TabStripConfig {
                    min_tab_width: value,
                    max_tab_width: value,
                    spacing: value,
                    action_spacing: value,
                    tab_horizontal_padding: value,
                    close_button_extent: value,
                    overflow_button_extent: value,
                    reserve_close_slot: true,
                },
                |_| true,
                |_| value,
            );
            assert_eq!(strip.tabs.len(), 2);
            assert!(
                strip
                    .tabs
                    .iter()
                    .all(|tab| (tab.full_bounds.width() - 1.0).abs() < f64::EPSILON
                        && tab.close_bounds.is_none())
            );
            assert!(strip.max_scroll_offset.is_finite());
            let popup = SolvedPopupMenu::solve_in_direction(
                header,
                plane,
                &members,
                value,
                value,
                value,
                value,
                value,
                LayoutDirection::Rtl,
            );
            assert_eq!(
                popup.bounds,
                LogicalRect::new(header.x(), header.max().y(), 0.0, 12.0).unwrap()
            );
            assert!(popup.max_scroll_offset.is_finite());
        }
    }

    #[test]
    fn text_layout_bounds_preserves_unclipped_origin_when_scrolled_off_left_edge() {
        let members = vec![member(1, true), member(2, false), member(3, false)];
        let header = LogicalRect::new(0.0, 0.0, 200.0, 30.0).unwrap();
        let strip = SolvedTabStrip::solve(
            header,
            &members,
            40.0,
            LayoutDirection::Ltr,
            TabStripConfig::default(),
            |_| true,
            |_| 90.0,
        );
        let first = &strip.tabs[0];
        assert!(first.full_bounds.x() < strip.viewport.x());
        assert!(
            first.text_layout_bounds.x() < strip.viewport.x(),
            "text_layout_bounds must retain unclipped left origin ({:?} vs viewport {:?})",
            first.text_layout_bounds,
            strip.viewport
        );
        assert!(
            first.text_bounds.x() >= strip.viewport.x() - 1e-6,
            "text_bounds must remain clamped to viewport"
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn tab_strip_config_serde_roundtrip_and_partial_defaults() {
        let custom = TabStripConfig {
            min_tab_width: 64.0,
            max_tab_width: 180.0,
            tab_horizontal_padding: 16.0,
            close_button_extent: 20.0,
            reserve_close_slot: false,
            overflow_button_extent: 22.0,
            spacing: 4.0,
            action_spacing: 3.0,
        };
        let json = serde_json::to_string(&custom).expect("serialize TabStripConfig");
        let parsed: TabStripConfig =
            serde_json::from_str(&json).expect("deserialize TabStripConfig");
        assert_eq!(parsed, custom);

        let partial: TabStripConfig =
            serde_json::from_str(r#"{"min_tab_width": 96.0, "reserve_close_slot": false}"#)
                .expect("deserialize partial TabStripConfig");
        assert_eq!(
            partial,
            TabStripConfig {
                min_tab_width: 96.0,
                reserve_close_slot: false,
                ..TabStripConfig::default()
            }
        );
    }
}
