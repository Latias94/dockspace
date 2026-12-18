//! Tab strip geometry, drop slots, and scrolling for live surfaces.

use dockspace::{
    DragSource, LayoutDirection, LogicalPoint, LogicalRect, NodeId, SolvedTabs, SurfaceHitOwner,
    SurfaceId, TabDropSlot, TabKey,
};
use gpui::{App, Bounds, Context, Hitbox, Pixels, ScrollHandle, Window, point, px};

use crate::multiview_bridge::logical_to_bounds;

use super::{DockWorkspace, SurfaceInstance};

#[derive(Clone, Copy, Debug)]
pub(crate) struct MeasuredLocalTab {
    pub(crate) key: TabKey,
    pub(crate) ordinal: usize,
    pub(crate) selected: bool,
    pub(crate) bounds: LogicalRect,
    pub(crate) visible_bounds: LogicalRect,
}

#[derive(Clone, Debug)]
pub(crate) struct MeasuredTabBar {
    pub(crate) node: NodeId,
    pub(crate) selected: Option<TabKey>,
    pub(crate) owner: SurfaceHitOwner,
    pub(crate) header_local: LogicalRect,
    pub(crate) suffix_local: Option<LogicalRect>,
    pub(crate) tabs: Vec<MeasuredLocalTab>,
    pub(crate) member_count: usize,
    pub(crate) visible_ordinals: Vec<usize>,
    pub(crate) direction: LayoutDirection,
    pub(crate) rendered_rtl: Option<bool>,
    pub(crate) rtl_leading_children: usize,
}

pub(super) enum TabSlotHit {
    Gap(TabDropSlot),
    Blocked,
    Outside,
}

impl MeasuredTabBar {
    fn physically_rtl(&self) -> bool {
        if self.tabs.len() >= 2 {
            self.tabs[0].bounds.center().x() > self.tabs[self.tabs.len() - 1].bounds.center().x()
        } else if let Some(rtl) = self.rendered_rtl {
            rtl
        } else {
            self.direction == LayoutDirection::Rtl
        }
    }

    fn tab_viewport_x_range(&self) -> (f64, f64) {
        let mut min_x = self.header_local.x();
        let mut max_x = self.header_local.max().x();
        if let Some(suffix) = self.suffix_local {
            if suffix.center().x() >= self.header_local.center().x() {
                max_x = max_x.min(suffix.x());
            } else {
                min_x = min_x.max(suffix.max().x());
            }
        }
        (min_x, max_x.max(min_x))
    }

    fn resolve_slot(&self, surface: SurfaceId, local_pos: LogicalPoint) -> TabSlotHit {
        if !self.header_local.contains(local_pos) {
            return TabSlotHit::Outside;
        }
        if self
            .suffix_local
            .is_some_and(|suffix| (suffix.x()..suffix.max().x()).contains(&local_pos.x()))
        {
            return TabSlotHit::Blocked;
        }

        if !self.tabs.is_empty() {
            let hovered_tab = self
                .tabs
                .iter()
                .find(|t| t.visible_bounds.contains(local_pos))
                .and_then(|t| (!t.selected).then_some(t.key));
            let rtl = self.physically_rtl();
            // Measured bounds are unclipped and sorted by model ordinal. Reflect the
            // physical axis once so equality advances past the midpoint in either direction.
            let logical = |x: f64| if rtl { -x } else { x };
            let mounted_midpoints: Vec<_> = self
                .tabs
                .iter()
                .map(|tab| (tab.ordinal, logical(tab.bounds.center().x())))
                .collect();
            let index = dockspace::resolve_tab_gap_index(
                self.member_count,
                &self.visible_ordinals,
                &mounted_midpoints,
                logical(local_pos.x()),
            );
            return TabSlotHit::Gap(TabDropSlot {
                surface,
                tabs_node: self.node,
                index,
                hovered_tab,
            });
        }

        // The fallback estimates a gap in visible screen order, then translates it back to
        // the model's full member indices. Hidden tabs still occupy their original indices.
        if self.visible_ordinals.is_empty() {
            return TabSlotHit::Outside;
        }
        let (min_x, max_x) = self.tab_viewport_x_range();
        let distance = if self.physically_rtl() {
            max_x - local_pos.x()
        } else {
            local_pos.x() - min_x
        };
        let gap = (distance.max(0.0) / self.estimated_tab_width()).round() as usize;
        let index = self
            .visible_ordinals
            .get(gap)
            .copied()
            .unwrap_or(self.member_count);
        TabSlotHit::Gap(TabDropSlot {
            surface,
            tabs_node: self.node,
            index,
            hovered_tab: None,
        })
    }

    fn estimated_tab_width(&self) -> f64 {
        let (left, right) = self.tab_viewport_x_range();
        let width = (right - left)
            * if self.suffix_local.is_none() {
                0.75
            } else {
                1.0
            };
        (width / self.visible_ordinals.len().max(1) as f64).clamp(48.0, 180.0)
    }

    pub(crate) fn measured_gap_x(&self, index: usize) -> Pixels {
        let (left, right) = self.tab_viewport_x_range();
        let rtl = self.physically_rtl();
        let x = if let Some(next) = self.tabs.iter().find(|t| t.ordinal >= index) {
            if rtl {
                next.bounds.max().x()
            } else {
                next.bounds.x()
            }
        } else if let Some(last) = self.tabs.last() {
            if rtl {
                last.bounds.x()
            } else {
                last.bounds.max().x()
            }
        } else {
            let count = self
                .visible_ordinals
                .partition_point(|&ordinal| ordinal < index);
            let distance = count as f64 * self.estimated_tab_width();
            if rtl {
                right - distance
            } else {
                left + distance
            }
        };
        let inset = ((right - left) * 0.5).min(3.0);
        px(x.clamp(left + inset, (right - inset).max(left + inset)) as f32)
    }
}

impl DockWorkspace {
    /// Returns the last painted window-space bounds of `key` inside `tabs_node` on `surface`,
    /// when measured by the active [`DockChromeSkin`](crate::DockChromeSkin)'s [`crate::TabSlotRecorder`].
    #[must_use]
    pub fn measured_tab_bounds(
        &self,
        surface: SurfaceId,
        tabs_node: NodeId,
        key: TabKey,
    ) -> Option<Bounds<Pixels>> {
        let origin = self.surface_origin(surface).unwrap_or_default();
        self.measured_tab_bars
            .get(&surface)?
            .iter()
            .find(|bar| bar.node == tabs_node)?
            .tabs
            .iter()
            .find(|tab| tab.key == key)
            .map(|tab| logical_to_bounds(tab.visible_bounds, origin))
    }

    pub(super) fn reveal_tab_in_scroll(&self, tabs_node: NodeId, key: TabKey) {
        let Some((surface, tabs)) = self
            .last_layouts
            .iter()
            .find_map(|(&surface, frame)| frame.tabs(tabs_node).map(|tabs| (surface, tabs)))
        else {
            return;
        };
        let order = self
            .measured_tab_bar(surface, tabs_node)
            .map(|bar| (bar.physically_rtl(), bar.rtl_leading_children));
        self.scroll_to_tab(tabs, key, order);
    }

    pub(super) fn measured_tab_bar(
        &self,
        surface: SurfaceId,
        node: NodeId,
    ) -> Option<&MeasuredTabBar> {
        self.measured_tab_bars
            .get(&surface)?
            .iter()
            .find(|bar| bar.node == node)
    }

    pub(crate) fn reveal_selected_tab_for_prepaint(
        &mut self,
        surface: SurfaceId,
        tabs: &SolvedTabs,
        new_order: Option<(bool, usize)>,
    ) {
        let Some(key) = tabs.selected else {
            return;
        };
        let (old_order, arm_rtl, clear_rtl, should_reveal) = {
            let previous = self.measured_tab_bar(surface, tabs.node);
            let old_order = previous.map(|bar| (bar.physically_rtl(), bar.rtl_leading_children));
            let arm_rtl = new_order.is_some_and(|(rtl, _)| rtl)
                && previous.is_none_or(|bar| !bar.physically_rtl());
            let clear_rtl = new_order.is_some_and(|(rtl, _)| !rtl);
            let should_reveal = previous.is_none_or(|bar| {
                bar.selected != Some(key)
                    || bar.direction != self.direction
                    || (new_order.is_some() && new_order != old_order)
                    || tabs
                        .header_bounds
                        .is_some_and(|bounds| bounds.width() + 0.5 < bar.header_local.width())
            });
            (old_order, arm_rtl, clear_rtl, should_reveal)
        };
        if arm_rtl {
            self.rtl_initial_reveal.insert(tabs.node, key);
        } else if clear_rtl {
            self.rtl_initial_reveal.remove(&tabs.node);
        }
        if should_reveal {
            self.scroll_to_tab(tabs, key, new_order.or(old_order));
        }
    }

    pub(crate) fn finish_rtl_initial_reveal(
        &mut self,
        tabs: &SolvedTabs,
        new_order: Option<(bool, usize)>,
        had_layout: bool,
        offset_before: Pixels,
        scroll_handle: &ScrollHandle,
        window: &mut Window,
    ) {
        if !had_layout {
            return;
        }
        let Some(initial_key) = self.rtl_initial_reveal.remove(&tabs.node) else {
            return;
        };
        if tabs.selected == Some(initial_key)
            && new_order.is_some_and(|(rtl, _)| rtl)
            && offset_before == px(0.0)
            && scroll_handle.offset().x != offset_before
        {
            self.scroll_to_tab(tabs, initial_key, new_order);
            window.refresh();
        }
    }

    fn scroll_to_tab(&self, tabs: &SolvedTabs, key: TabKey, order: Option<(bool, usize)>) {
        let Some(handle) = self.tab_scroll_handles.get(&tabs.node) else {
            return;
        };
        let mut visible = tabs.visible_members();
        if let Some(index) = visible.position(|member| member.key == key) {
            let child = match order {
                Some((true, leading)) => leading.saturating_add(visible.count()),
                _ => index,
            };
            handle.scroll_to_item(child);
        }
    }

    pub(super) fn tab_bar_is_rtl(&self, tabs_node: NodeId, cx: &App) -> bool {
        self.measured_tab_bars
            .values()
            .flatten()
            .find(|bar| bar.node == tabs_node)
            .map_or_else(
                || {
                    self.direction == LayoutDirection::Rtl
                        || gpui_kit::base::LayoutDirection::global(cx).is_rtl()
                },
                MeasuredTabBar::physically_rtl,
            )
    }

    pub(crate) const fn hovered_tab(&self) -> Option<(NodeId, TabKey)> {
        self.hovered_tab
    }

    pub(crate) fn set_hovered_tab(
        &mut self,
        node: NodeId,
        key: TabKey,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let target = Some((node, key));
        if hovered {
            if self.hovered_tab != target {
                self.hovered_tab = target;
                cx.notify();
            }
        } else if self.hovered_tab == target {
            self.hovered_tab = None;
            cx.notify();
        }
    }

    pub(crate) fn tab_scroll_handle(&mut self, node: NodeId) -> ScrollHandle {
        self.tab_scroll_handles.entry(node).or_default().clone()
    }

    pub(crate) fn record_surface_hitboxes(
        &mut self,
        instance: SurfaceInstance,
        window: &Window,
        drop_hitboxes: Vec<Hitbox>,
        bars: Vec<MeasuredTabBar>,
    ) {
        if self.matches_window(instance, window)
            && let Some(record) = self.windows.windows.get_mut(&instance)
        {
            record.drop_hitboxes = drop_hitboxes;
            self.measured_tab_bars.insert(instance.surface, bars);
            self.validate_tab_targets(instance);
        }
    }

    pub(super) fn auto_scroll_tab_bar_at(
        &self,
        surface: SurfaceId,
        node: NodeId,
        local: LogicalPoint,
    ) {
        let Some(handle) = self.tab_scroll_handles.get(&node) else {
            return;
        };
        let max_scroll = handle.max_offset().x;
        if max_scroll <= px(0.5) {
            return;
        }
        let Some(bar) = self
            .measured_tab_bars
            .get(&surface)
            .and_then(|bars| bars.iter().find(|b| b.node == node))
        else {
            return;
        };
        let (min_x, max_x) = bar.tab_viewport_x_range();
        let edge_zone = 28.0_f64.min((max_x - min_x) * 0.25);
        if edge_zone <= 2.0 {
            return;
        }
        let cur = handle.offset();
        let step = px(16.0);
        if local.x() < min_x + edge_zone {
            let next_x = (cur.x + step).min(px(0.0));
            if next_x != cur.x {
                handle.set_offset(point(next_x, cur.y));
            }
        } else if local.x() > max_x - edge_zone {
            let next_x = (cur.x - step).max(-max_scroll);
            if next_x != cur.x {
                handle.set_offset(point(next_x, cur.y));
            }
        }
    }

    pub(super) fn tab_slot_at(
        &self,
        surface: SurfaceId,
        local: LogicalPoint,
        excluded: Option<DragSource>,
    ) -> TabSlotHit {
        let Some(owner) = self
            .last_layouts
            .get(&surface)
            .and_then(|layout| match excluded {
                Some(source) => layout.hit_owner_excluding(local, source),
                None => layout.topmost_hit_owner(local),
            })
        else {
            return TabSlotHit::Outside;
        };
        self.measured_tab_bars
            .get(&surface)
            .into_iter()
            .flatten()
            .filter(|bar| bar.owner == owner)
            .map(|bar| bar.resolve_slot(surface, local))
            .find(|hit| !matches!(hit, TabSlotHit::Outside))
            .unwrap_or(TabSlotHit::Outside)
    }
}
