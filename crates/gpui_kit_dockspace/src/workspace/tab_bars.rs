//! Tab strip geometry, drop slots, and scrolling for live surfaces.

use dockspace::{
    DragSource, LayoutDirection, LogicalPoint, LogicalRect, NodeId, SolvedTabs, SurfaceHitOwner,
    SurfaceId, TabDropSlot, TabKey,
};
use gpui::{App, Bounds, Context, Hitbox, Pixels, ScrollHandle, Window, point, px};

use crate::multiview_bridge::logical_to_bounds;

use super::{DockWorkspace, ExternalDragPointer, SurfaceInstance};

use dockspace_chrome::{
    AutoScrollConfig, AutoScrollStep, NativeTabSlot, NativeTabStrip, NativeTabStripInput,
    TabStripDropHit,
};
use dockspace_host::timing::FrameDemand;
use std::time::Duration;

#[derive(Clone, Debug)]
pub(crate) struct MeasuredTabBar {
    pub(crate) node: NodeId,
    pub(crate) selected: Option<TabKey>,
    pub(crate) owner: SurfaceHitOwner,
    pub(crate) header_local: LogicalRect,
    pub(crate) tabs: Vec<NativeTabSlot>,
    pub(crate) direction: LayoutDirection,
    viewport: LogicalRect,
    strip: NativeTabStrip,
    needs_slot_resample: bool,
    estimated: Option<(f64, Vec<usize>, usize)>,
    pub(crate) rtl_leading_children: usize,
}

pub(super) enum TabSlotHit {
    Gap(TabDropSlot),
    NeedsResample,
    Blocked,
    Outside,
}

impl MeasuredTabBar {
    pub(crate) fn measured(
        tabs: &SolvedTabs,
        owner: SurfaceHitOwner,
        header: LogicalRect,
        suffix: Option<LogicalRect>,
        slots: Vec<NativeTabSlot>,
        direction: LayoutDirection,
        order: (Option<bool>, usize),
    ) -> Self {
        let mut left = header.x();
        let mut right = header.max().x();
        if let Some(suffix) = suffix {
            if suffix.center().x() >= header.center().x() {
                right = suffix.x();
            } else {
                left = suffix.max().x();
            }
        }
        let viewport = LogicalRect::new(left, header.y(), (right - left).max(0.0), header.height())
            .unwrap_or(header);
        let visible_ordinals: Vec<_> = tabs
            .members
            .iter()
            .enumerate()
            .filter_map(|(i, m)| m.visible.then_some(i))
            .collect();
        // Custom skins can opt out of native tab measurement entirely. Their
        // suffix-only headers keep the public estimated-caret contract.
        let estimated = (slots.is_empty() && order.0.is_none() && !visible_ordinals.is_empty())
            .then(|| {
                let available = viewport.width() * if suffix.is_none() { 0.75 } else { 1.0 };
                (
                    (available / visible_ordinals.len() as f64).clamp(48.0, 180.0),
                    visible_ordinals.clone(),
                    tabs.members.len(),
                )
            });
        let strip = NativeTabStrip::from_slots(NativeTabStripInput {
            header,
            viewport,
            slots: &slots,
            visible_ordinals: &visible_ordinals,
            member_count: tabs.members.len(),
            direction,
            rendered_direction: order.0.map(|rtl| {
                if rtl {
                    LayoutDirection::Rtl
                } else {
                    LayoutDirection::Ltr
                }
            }),
            blocked_regions: suffix.as_slice(),
        });
        Self {
            node: tabs.node,
            selected: tabs.selected,
            owner,
            header_local: header,
            tabs: slots,
            direction,
            viewport,
            strip,
            rtl_leading_children: order.1,
            needs_slot_resample: false,
            estimated,
        }
    }

    fn physically_rtl(&self) -> bool {
        self.strip.direction() == LayoutDirection::Rtl
    }

    fn resolve_slot(&self, surface: SurfaceId, local: LogicalPoint) -> TabSlotHit {
        if self.needs_slot_resample && self.header_local.contains(local) {
            return TabSlotHit::NeedsResample;
        }
        if let Some((width, ordinals, count)) = &self.estimated
            && self.viewport.contains(local)
        {
            let distance = if self.physically_rtl() {
                self.viewport.max().x() - local.x()
            } else {
                local.x() - self.viewport.x()
            };
            let index = ordinals
                .get((distance / width).round() as usize)
                .copied()
                .unwrap_or(*count);
            return TabSlotHit::Gap(TabDropSlot {
                surface,
                tabs_node: self.node,
                index,
                hovered_tab: None,
            });
        }
        match self.strip.drop_hit_at(local) {
            TabStripDropHit::Outside => TabSlotHit::Outside,
            TabStripDropHit::Blocked => TabSlotHit::Blocked,
            TabStripDropHit::Gap { index, hovered } => TabSlotHit::Gap(TabDropSlot {
                surface,
                tabs_node: self.node,
                index,
                hovered_tab: hovered.filter(|key| Some(*key) != self.selected),
            }),
        }
    }

    pub(crate) fn gap_x(&self, index: usize) -> Option<Pixels> {
        let x = if let Some((width, ordinals, _)) = &self.estimated {
            let d = width * ordinals.partition_point(|&ordinal| ordinal < index) as f64;
            if self.physically_rtl() {
                self.viewport.max().x() - d
            } else {
                self.viewport.x() + d
            }
        } else {
            self.strip.gap_x(index)?
        };
        let inset = (self.viewport.width() * 0.5).min(3.0);
        Some(px(x.clamp(
            self.viewport.x() + inset,
            (self.viewport.max().x() - inset).max(self.viewport.x() + inset),
        ) as f32))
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
        let origin = self.surface_origin(surface)?;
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
        cx: &mut Context<Self>,
    ) {
        if self.matches_window(instance, window)
            && let Some(record) = self.window_record_mut(instance)
        {
            record.drop_hitboxes = drop_hitboxes;
            self.measured_tab_bars.insert(instance.surface(), bars);
            self.validate_tab_targets(instance, cx);
        }
    }

    pub(super) fn auto_scroll_tab_bar_at(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        local: LogicalPoint,
        now: Duration,
    ) -> bool {
        let Some(handle) = self.tab_scroll_handles.get(&node) else {
            return false;
        };
        let Some(bar) = self
            .measured_tab_bars
            .get_mut(&surface)
            .and_then(|bars| bars.iter_mut().find(|bar| bar.node == node))
        else {
            return false;
        };
        let config = AutoScrollConfig {
            edge_extent: 28.0,
            points_per_second: 1000.0,
            ..AutoScrollConfig::default()
        };
        let dt = self.scroll_sample.filter(|(n, _)| *n == node).map_or(
            config.wake_interval,
            |(_, time)| {
                let elapsed = now.saturating_sub(time);
                if elapsed.is_zero() {
                    config.wake_interval
                } else {
                    elapsed.min(config.wake_interval * 3)
                }
            },
        );
        let cur = handle.offset();
        // GPUI offsets are physical distances from the left, even for reversed children.
        let step: AutoScrollStep = config.step(
            bar.viewport,
            local,
            LayoutDirection::Ltr,
            -f64::from(cur.x),
            f64::from(handle.max_offset().x),
            dt,
        );
        self.scroll_sample = step.next_wake.map(|_| (node, now));
        let next = px(-step.next_offset as f32);
        let changed = step.needs_slot_resample && next != cur.x;
        self.scroll_demand = FrameDemand {
            animate: false,
            next_deadline: step
                .next_wake
                .or(changed.then_some(config.wake_interval))
                .map(|dt| now.saturating_add(dt)),
            resample_pointer: changed,
        };
        if changed {
            handle.set_offset(point(next, cur.y));
            bar.needs_slot_resample = true;
        }
        changed
    }

    // A custom header may supply a more accurate gap than the estimated caret.
    // Never override measured slots, occluding controls, or a pending resample.
    pub(super) fn external_tab_slot_at(
        &self,
        pointer: ExternalDragPointer,
        local: LogicalPoint,
    ) -> TabSlotHit {
        let surface = pointer.instance.surface();
        let hit = self.tab_slot_at(surface, local, None);
        let Some(slot) = pointer.tab_slot.filter(|slot| slot.surface == surface) else {
            return hit;
        };
        match (&hit, self.measured_tab_bar(surface, slot.tabs_node)) {
            (TabSlotHit::Gap(gap), Some(bar))
                if gap.tabs_node == slot.tabs_node && bar.estimated.is_some() => {}
            (TabSlotHit::Outside, None) => {}
            _ => return hit,
        }
        if let Some(layout) = self.last_layout(surface)
            && let Some(tabs) = layout.tabs(slot.tabs_node)
            && slot.index <= tabs.members.len()
            && let Some(owner) = layout.owner_for_root(tabs.root)
            && layout.topmost_hit_owner(local) == Some(owner)
            && layout
                .visible_header_bounds(tabs.node)
                .is_some_and(|header| header.contains(local))
        {
            TabSlotHit::Gap(slot)
        } else {
            hit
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
