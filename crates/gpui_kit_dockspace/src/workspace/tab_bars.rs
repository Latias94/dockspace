//! Tab strip geometry, drop slots, and scrolling for live surfaces.

use dockspace::{
    FloatingId, LayoutDirection, LogicalPoint, LogicalRect, NodeId, SolvedTabs, SurfaceId,
    TabDropSlot, TabKey,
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
    pub(crate) floating_owner: Option<FloatingId>,
    pub(crate) header_local: LogicalRect,
    pub(crate) suffix_local: Option<LogicalRect>,
    pub(crate) tabs: Vec<MeasuredLocalTab>,
    pub(crate) visible_ordinals: Vec<usize>,
    pub(crate) direction: LayoutDirection,
    pub(crate) rendered_rtl: Option<bool>,
    pub(crate) rtl_leading_children: usize,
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

    pub(crate) fn resolve_slot(
        &self,
        surface: SurfaceId,
        local_pos: LogicalPoint,
    ) -> Option<TabDropSlot> {
        if !self.header_local.contains(local_pos) {
            return None;
        }
        if self
            .suffix_local
            .is_some_and(|suffix| suffix.contains(local_pos))
        {
            return None;
        }

        if !self.tabs.is_empty() {
            let hovered_tab = self
                .tabs
                .iter()
                .find(|t| t.visible_bounds.contains(local_pos))
                .and_then(|t| (!t.selected).then_some(t.key));
            let rtl = self.physically_rtl();
            let mut index = self.tabs.last().map_or(0, |t| t.ordinal + 1);
            for tab in &self.tabs {
                let mid = tab.bounds.center().x();
                let before = if rtl {
                    local_pos.x() > mid
                } else {
                    local_pos.x() < mid
                };
                if before {
                    index = tab.ordinal;
                    break;
                }
            }
            return Some(TabDropSlot {
                surface,
                tabs_node: self.node,
                index,
                hovered_tab,
            });
        }

        // The fallback estimates a gap in visible screen order, then translates it back to
        // the model's full member indices. Hidden tabs still occupy their original indices.
        let last = *self.visible_ordinals.last()?;
        let (min_x, max_x) = self.tab_viewport_x_range();
        let available = max_x - min_x;
        let width = if self.suffix_local.is_none() {
            available * 0.75
        } else {
            available
        };
        let tab_width = (width / self.visible_ordinals.len() as f64).clamp(48.0, 180.0);
        let distance = if self.physically_rtl() {
            max_x - local_pos.x()
        } else {
            local_pos.x() - min_x
        };
        let gap = (distance.max(0.0) / tab_width).round() as usize;
        let index = self.visible_ordinals.get(gap).copied().unwrap_or(last + 1);
        Some(TabDropSlot {
            surface,
            tabs_node: self.node,
            index,
            hovered_tab: None,
        })
    }

    pub(crate) fn measured_gap_x(&self, index: usize) -> Option<Pixels> {
        if self.tabs.is_empty() {
            return None;
        }
        let rtl = self.physically_rtl();
        let x = self
            .tabs
            .iter()
            .find(|t| t.ordinal == index)
            .map(|t| {
                if rtl {
                    t.bounds.max().x()
                } else {
                    t.bounds.x()
                }
            })
            .or_else(|| {
                self.tabs.last().map(|t| {
                    if rtl {
                        t.bounds.x()
                    } else {
                        t.bounds.max().x()
                    }
                })
            })?;
        let (min_x, max_x) = self.tab_viewport_x_range();
        let clamped = x.clamp(min_x, (max_x - 3.0).max(min_x));
        Some(px(clamped as f32))
    }
}

fn resolve_tab_slot_in_bars(
    surface: SurfaceId,
    local_pos: LogicalPoint,
    floating_owner: Option<FloatingId>,
    bars: &[MeasuredTabBar],
) -> Option<TabDropSlot> {
    bars.iter()
        .filter(|tb| tb.floating_owner == floating_owner)
        .find_map(|tb| tb.resolve_slot(surface, local_pos))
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
        let Some((surface, tabs)) = self.last_layouts.iter().find_map(|(&surface, frame)| {
            frame
                .all_tabs()
                .find(|tabs| tabs.node == tabs_node)
                .map(|tabs| (surface, tabs))
        }) else {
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
        &self,
        surface: SurfaceId,
        tabs: &SolvedTabs,
        new_order: Option<(bool, usize)>,
    ) {
        let previous = self.measured_tab_bar(surface, tabs.node);
        let old_order = previous.map(|bar| (bar.physically_rtl(), bar.rtl_leading_children));
        if let Some(key) = tabs.selected
            && previous.is_none_or(|bar| {
                bar.selected != Some(key)
                    || bar.direction != self.direction
                    || (new_order.is_some() && new_order != old_order)
                    || tabs
                        .header_bounds
                        .is_some_and(|bounds| bounds.width() + 0.5 < bar.header_local.width())
            })
        {
            self.scroll_to_tab(tabs, key, new_order.or(old_order));
        }
    }

    fn scroll_to_tab(&self, tabs: &SolvedTabs, key: TabKey, order: Option<(bool, usize)>) {
        let Some(handle) = self.tab_scroll_handles.get(&tabs.node) else {
            return;
        };
        let mut visible = tabs.members.iter().filter(|member| member.visible);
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
    ) -> Option<TabDropSlot> {
        let floating = self
            .last_layouts
            .get(&surface)?
            .contained
            .iter()
            .rev()
            .find(|frame| !self.is_dragged_floating(frame.id) && frame.clip_bounds.contains(local))
            .map(|frame| frame.id);
        resolve_tab_slot_in_bars(
            surface,
            local,
            floating,
            self.measured_tab_bars.get(&surface)?,
        )
    }
}
