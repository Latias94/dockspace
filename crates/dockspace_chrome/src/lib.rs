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

/// Sizing parameters for solving a horizontal tab strip inside a container's `header_bounds`.
#[derive(Clone, Copy, Debug, PartialEq)]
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
        }
    }
}

fn nonnegative_finite(value: f64) -> f64 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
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
        mut measure_label_width: F,
    ) -> Self
    where
        F: FnMut(&TabMemberInfo) -> f64,
    {
        let min_width = nonnegative_finite(config.min_tab_width).max(1.0);
        let max_width = nonnegative_finite(config.max_tab_width).max(min_width);
        let spacing = nonnegative_finite(config.spacing);
        let horizontal_padding = nonnegative_finite(config.tab_horizontal_padding);
        let close_extent = nonnegative_finite(config.close_button_extent);
        let close_slot_width = |closable| {
            if closable || config.reserve_close_slot {
                close_extent
            } else {
                0.0
            }
        };
        let avail_w = header_bounds.width();
        let visible_members = members.iter().enumerate().filter(|(_, m)| m.visible);
        let lone_tab = visible_members.clone().take(2).count() == 1;
        let mut next_start = 0.0;
        let tab_spans: Vec<TabSpan> = visible_members
            .clone()
            .map(|(ordinal, m)| {
                let text_w = nonnegative_finite(measure_label_width(m));
                let closable = closable(m);
                let close_w = close_slot_width(closable);
                let width = (text_w + horizontal_padding + close_w).clamp(min_width, max_width);
                // A lone tab has no overflow controls. Keep its trailing close button reachable.
                let width = if lone_tab { width.min(avail_w) } else { width };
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

        let content_width = tab_spans
            .last()
            .map_or(0.0, |span| (span.start + span.width).min(f64::MAX));
        let overflows = content_width > header_bounds.width() + 0.5 && tab_spans.len() > 1;

        let btn_w = nonnegative_finite(config.overflow_button_extent);
        let full_controls_w = btn_w * 3.0 + spacing * 3.0;
        // Only enable dual scroll buttons when a meaningful slice of tab strip remains visible.
        let min_tab_slice = min_width.clamp(16.0, 32.0);
        let (scroll_backward, scroll_forward, overflow_menu, controls_total) =
            if overflows && btn_w > 0.0 && avail_w > 0.0 {
                let h = header_bounds.height();
                let y = header_bounds.y();
                if avail_w >= full_controls_w + min_tab_slice {
                    let origin_x = match direction {
                        LayoutDirection::Ltr => header_bounds.max().x() - full_controls_w + spacing,
                        LayoutDirection::Rtl => header_bounds.x(),
                    };
                    let b0 = LogicalRect::new(origin_x, y, btn_w, h).ok();
                    let b1 = LogicalRect::new(origin_x + btn_w + spacing, y, btn_w, h).ok();
                    let b2 = LogicalRect::new(origin_x + (btn_w + spacing) * 2.0, y, btn_w, h).ok();
                    (b0, b1, b2, full_controls_w)
                } else {
                    // Narrow header: prioritize an in-bounds overflow menu button before scroll buttons.
                    let menu_w = btn_w.min(avail_w);
                    let menu_x = match direction {
                        LayoutDirection::Ltr => header_bounds.max().x() - menu_w,
                        LayoutDirection::Rtl => header_bounds.x(),
                    };
                    let menu_rect = LogicalRect::new(menu_x, y, menu_w, h).ok();
                    (None, None, menu_rect, menu_w)
                }
            } else {
                (None, None, None, 0.0)
            };

        let viewport_w = (avail_w - controls_total).max(0.0);
        let viewport = match direction {
            LayoutDirection::Ltr => LogicalRect::new(
                header_bounds.x(),
                header_bounds.y(),
                viewport_w,
                header_bounds.height(),
            )
            .unwrap_or(header_bounds),
            LayoutDirection::Rtl => LogicalRect::new(
                header_bounds.x() + controls_total,
                header_bounds.y(),
                viewport_w,
                header_bounds.height(),
            )
            .unwrap_or(header_bounds),
        };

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
                    LayoutDirection::Ltr => full_bounds.max().x() - close_w - 4.0,
                    LayoutDirection::Rtl => full_bounds.x() + 4.0,
                };
                LogicalRect::new(cx, full_bounds.y(), close_w, full_bounds.height())
                    .ok()
                    .and_then(|r| r.intersect(visible_bounds))
            } else {
                None
            };
            let pad = (horizontal_padding * 0.5).max(2.0);
            let tab_w = full_bounds.width();
            let text_start = pad.min(tab_w);
            let text_end = (tab_w - pad - close_w).max(text_start);
            let text_x = match direction {
                LayoutDirection::Ltr => full_bounds.x() + text_start,
                LayoutDirection::Rtl => full_bounds.max().x() - text_end,
            };
            let text_layout_bounds = LogicalRect::new(
                text_x.clamp(full_bounds.x(), full_bounds.max().x()),
                full_bounds.y(),
                text_end - text_start,
                full_bounds.height(),
            )
            .unwrap_or(full_bounds)
            .clamp_to(full_bounds);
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
            let rem = viewport_w - content_width;
            let tx = match direction {
                LayoutDirection::Ltr => viewport.x() + content_width,
                LayoutDirection::Rtl => viewport.x(),
            };
            LogicalRect::new(tx, viewport.y(), rem, viewport.height()).ok()
        } else {
            None
        };

        Self {
            header_bounds,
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

    /// Hit-tests `point` against tabs, close buttons, overflow controls, and trailing space.
    #[must_use]
    pub fn hit_test(&self, point: LogicalPoint) -> Option<TabStripHit> {
        if !self.header_bounds.contains(point) {
            return None;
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
        let popup_h = (content_h + pad * 2.0)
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
        let below_y = anchor.max().y();
        let y = if below_y + popup_h <= popup_plane.max().y() {
            below_y
        } else {
            anchor.y() - popup_h
        }
        .clamp(
            popup_plane.y(),
            (popup_plane.max().y() - popup_h).max(popup_plane.y()),
        );
        let bounds = LogicalRect::new(x, y, popup_w, popup_h)
            .unwrap_or(popup_plane)
            .clamp_to(popup_plane);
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
}
