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
//!         key: TabKey::Item(ItemId::new(1)),
//!         item: Some(ItemId::new(1)),
//!         visible: true,
//!         selected: true,
//!         layout_title: None,
//!     },
//!     TabMemberInfo {
//!         key: TabKey::Item(ItemId::new(2)),
//!         item: Some(ItemId::new(2)),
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
            overflow_button_extent: 24.0,
            spacing: 2.0,
        }
    }
}

/// One visible or partially clipped tab inside [`SolvedTabStrip`].
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedTabItem {
    /// Direct tab key (`Item` or nested `Layout`).
    pub key: TabKey,
    /// Visual ordinal among visible tabs (`0..len`).
    pub ordinal: usize,
    /// Unclipped full tab rectangle.
    pub full_bounds: LogicalRect,
    /// Visible clipped rectangle inside the strip viewport.
    pub visible_bounds: LogicalRect,
    /// Unclipped label text layout rectangle inside `full_bounds` (stable origin even when scrolled off the left edge).
    pub text_layout_bounds: LogicalRect,
    /// Viewport-clipped label text draw/clip rectangle.
    pub text_bounds: LogicalRect,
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
    start: f64,
    width: f64,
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
    /// Visible or partially visible tabs in visual order.
    pub tabs: Vec<SolvedTabItem>,
    /// Tabs completely scrolled outside `viewport`.
    pub hidden_tabs: Vec<TabKey>,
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
}

impl SolvedTabStrip {
    /// Solves a horizontal tab strip inside `header_bounds` for `members`.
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
        let visible_members = members.iter().enumerate().filter(|(_, m)| m.visible);
        let spacing = config.spacing.max(0.0);
        let mut next_start = 0.0;
        let tab_spans: Vec<TabSpan> = visible_members
            .clone()
            .map(|(_, m)| {
                let text_w = measure_label_width(m).max(0.0);
                let close_w = if closable(m) {
                    config.close_button_extent.max(0.0)
                } else {
                    0.0
                };
                let width = (text_w + config.tab_horizontal_padding.max(0.0) + close_w).clamp(
                    config.min_tab_width.max(1.0),
                    config.max_tab_width.max(config.min_tab_width.max(1.0)),
                );
                let span = TabSpan {
                    key: m.key,
                    start: next_start,
                    width,
                };
                next_start += width + spacing;
                span
            })
            .collect();

        let content_width = tab_spans.last().map_or(0.0, |span| span.start + span.width);
        let overflows = content_width > header_bounds.width() + 0.5 && tab_spans.len() > 1;

        let avail_w = header_bounds.width().max(0.0);
        let btn_w = config.overflow_button_extent.max(0.0);
        let full_controls_w = btn_w * 3.0 + spacing * 3.0;
        // Only enable dual scroll buttons when a meaningful slice of tab strip remains visible.
        let min_tab_slice = config.min_tab_width.clamp(16.0, 32.0);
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

        for ((member_ordinal, member), span) in visible_members.zip(&tab_spans) {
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
            let has_close = closable(member) && config.close_button_extent > 0.0;
            let close_w = if has_close {
                config.close_button_extent
            } else {
                0.0
            };
            let close_bounds = if has_close {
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
            let pad = (config.tab_horizontal_padding * 0.5).max(2.0);
            let text_x = match direction {
                LayoutDirection::Ltr => full_bounds.x() + pad,
                LayoutDirection::Rtl => full_bounds.x() + pad + close_w,
            };
            let text_w = (full_bounds.width() - pad * 2.0 - close_w).max(0.0);
            let text_layout_bounds =
                LogicalRect::new(text_x, full_bounds.y(), text_w, full_bounds.height())
                    .unwrap_or(full_bounds);
            let text_bounds = text_layout_bounds
                .intersect(visible_bounds)
                .unwrap_or(visible_bounds);

            tabs.push(SolvedTabItem {
                key: member.key,
                ordinal: member_ordinal,
                full_bounds,
                visible_bounds,
                text_layout_bounds,
                text_bounds,
                close_bounds,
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
            tabs,
            hidden_tabs,
            scroll_backward,
            scroll_forward,
            overflow_menu,
            trailing_space,
            direction,
            tab_spans,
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

    /// Computes the tab insertion index (`0..=total_visible`) corresponding to `point`.
    #[must_use]
    pub fn drop_index_at(&self, point: LogicalPoint) -> usize {
        for tab in &self.tabs {
            let mid = tab.full_bounds.center().x();
            let before = match self.direction {
                LayoutDirection::Ltr => point.x() < mid,
                LayoutDirection::Rtl => point.x() > mid,
            };
            if before {
                return tab.ordinal;
            }
        }
        self.tabs.last().map_or(0, |t| t.ordinal + 1)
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
        let row_h = row_height.max(12.0);
        let pad = padding.max(0.0);
        let visible_members: Vec<&TabMemberInfo> = members.iter().filter(|m| m.visible).collect();
        let content_h = row_h * (visible_members.len() as f64);
        let popup_w = width.max(0.0).min(popup_plane.width());
        let popup_h = (content_h + pad * 2.0)
            .min(max_height.max(row_h))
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
        let viewport = LogicalRect::new(
            bounds.x() + pad.min(bounds.width() * 0.5),
            bounds.y() + pad.min(bounds.height() * 0.5),
            (bounds.width() - pad * 2.0).max(0.0),
            (bounds.height() - pad * 2.0).max(0.0),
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
            key: TabKey::Item(ItemId::new(id)),
            item: Some(ItemId::new(id)),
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
            Some(TabStripHit::TabBody(TabKey::Item(ItemId::new(1))))
        );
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
    fn drop_index_preserves_full_member_ordinal_with_hidden_tabs() {
        let mut hidden = member(1, false);
        hidden.visible = false;
        let members = vec![hidden, member(2, true), member(3, false)];
        let header = LogicalRect::new(0.0, 0.0, 300.0, 30.0).unwrap();
        let strip = SolvedTabStrip::solve(
            header,
            &members,
            0.0,
            LayoutDirection::Ltr,
            TabStripConfig::default(),
            |_| true,
            |_| 80.0,
        );
        assert_eq!(strip.tabs.len(), 2);
        assert_eq!(strip.tabs[0].ordinal, 1);
        assert_eq!(strip.tabs[1].ordinal, 2);
        // Point between visible tab A (ordinal 1) and visible tab B (ordinal 2) must map to model index 2!
        let between = LogicalPoint::new(strip.tabs[0].full_bounds.max().x() - 2.0, 15.0).unwrap();
        assert_eq!(strip.drop_index_at(between), 2);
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
