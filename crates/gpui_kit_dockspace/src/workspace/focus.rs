//! Surface focus, keyboard tab actions, and structural occlusion.

use std::collections::BTreeMap;

use dockspace::{
    CloseOutcome, ItemId, LogicalRect, NodeId, SolvedPane, SurfaceId, SurfaceLayout, TabKey,
};
use gpui::{App, Bounds, Context, FocusHandle, Pixels, Point, Window};

use crate::multiview_bridge::logical_to_bounds;

use super::{DockWorkspace, compute_occlusion_bounds};
use dockspace_host::{
    actions::DockAction,
    focus::{FocusCommand, FocusIntent, FocusNavigator},
};

#[derive(Default)]
pub(super) struct SurfaceFocus {
    pub(super) node: Option<NodeId>,
    handles: BTreeMap<FocusOwner, FocusHandle>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum FocusOwner {
    Pane(ItemId),
    TabBar(NodeId),
}

impl DockWorkspace {
    pub(crate) fn ownership_focus_handle(
        &mut self,
        surface: SurfaceId,
        owner: FocusOwner,
        cx: &App,
    ) -> FocusHandle {
        self.focused_nodes
            .entry(surface)
            .or_default()
            .handles
            .entry(owner)
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    fn pane_focus_node(&self, layout: &SurfaceLayout, pane: &SolvedPane) -> NodeId {
        pane.tabs_node
            .or_else(|| {
                self.dockspace
                    .enclosing_tabs(layout, pane.node)
                    .first()
                    .copied()
            })
            .unwrap_or(pane.node)
    }

    pub(crate) fn focused_item(
        &self,
        surface: SurfaceId,
        window: &Window,
        cx: &App,
    ) -> Option<ItemId> {
        let layout = self.last_layout(surface)?;
        let focus = self.focused_nodes.get(&surface)?;
        if let Some(focused) = window.focused(cx) {
            for (owner, handle) in &focus.handles {
                if handle.contains(&focused, window) {
                    return match owner {
                        FocusOwner::Pane(item) => Some(*item),
                        FocusOwner::TabBar(_) => None,
                    };
                }
            }
        }
        let node = focus.node?;
        layout
            .all_panes()
            .find(|pane| pane.node == node || pane.tabs_node == Some(node))
            .map(|pane| pane.item)
    }

    /// Returns the visible node targeted by dockspace shortcuts in the given surface window.
    /// A focused pane inside a layout tab resolves to its enclosing tabs container.
    #[must_use]
    pub fn focused_node(&self, surface: SurfaceId, window: &Window, cx: &App) -> Option<NodeId> {
        let layout = self.last_layout(surface)?;
        let focus = self.focused_nodes.get(&surface)?;
        if let Some(focused) = window.focused(cx) {
            for (owner, handle) in &focus.handles {
                if handle.contains(&focused, window) {
                    return match *owner {
                        FocusOwner::Pane(item) => layout
                            .pane(item)
                            .filter(|_| layout.is_pane_focusable(item))
                            .map(|pane| self.pane_focus_node(layout, pane)),
                        FocusOwner::TabBar(node) => layout.is_tabs_focusable(node).then_some(node),
                    };
                }
            }
        }
        let node = focus
            .node
            .filter(|&node| focus_node_is_visible(layout, node))?;
        Some(
            layout
                .all_panes()
                .find(|pane| pane.node == node && pane.tabs_node.is_none())
                .map_or(node, |pane| self.pane_focus_node(layout, pane)),
        )
    }

    fn focus_intent(
        &self,
        surface: SurfaceId,
        command: FocusCommand,
        window: &Window,
        cx: &App,
    ) -> Option<FocusIntent> {
        let node = self.focused_node(surface, window, cx)?;
        FocusNavigator {
            core: &self.dockspace,
            layout: self.last_layout(surface)?,
        }
        .resolve(Some(node), command)
    }

    fn resolve_navigation_intent(
        &self,
        surface: SurfaceId,
        command: FocusCommand,
        window: &Window,
        cx: &App,
    ) -> Option<FocusIntent> {
        FocusNavigator {
            core: &self.dockspace,
            layout: self.last_layout(surface)?,
        }
        .resolve(self.focused_node(surface, window, cx), command)
    }

    fn region_focus_handle(
        &self,
        surface: SurfaceId,
        node: NodeId,
        window: &Window,
        cx: &App,
    ) -> Option<FocusHandle> {
        let layout = self.last_layout(surface)?;
        let active_item = layout
            .all_panes()
            .find(|pane| pane.node == node || pane.tabs_node == Some(node))
            .map(|pane| pane.item)
            .or_else(|| self.dockspace.selected_tab(node).and_then(TabKey::item));
        if let Some(item) = active_item {
            if let Some(handle) = self
                .panels
                .get(&item)
                .and_then(|panel| panel.focus_handle(cx))
                .filter(|handle| handle.is_rendered(window))
            {
                return Some(handle);
            }
            if let Some(handle) = self
                .focused_nodes
                .get(&surface)
                .and_then(|focus| focus.handles.get(&FocusOwner::Pane(item)))
                .filter(|handle| handle.is_rendered(window))
            {
                return Some(handle.clone());
            }
        }
        self.focused_nodes
            .get(&surface)
            .and_then(|focus| focus.handles.get(&FocusOwner::TabBar(node)))
            .filter(|handle| handle.is_rendered(window))
            .cloned()
    }

    fn apply_region_focus(
        &mut self,
        surface: SurfaceId,
        command: FocusCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.ensure_bound_core(cx);
        let Some(FocusIntent::FocusRegion {
            node,
            raise_floating,
            ..
        }) = self.resolve_navigation_intent(surface, command, window, cx)
        else {
            return false;
        };
        if let Some(floating) = raise_floating {
            let _ = self.dockspace.bring_floating_to_front(surface, floating);
        }
        self.focused_nodes.entry(surface).or_default().node = Some(node);
        let focus_target = self.region_focus_handle(surface, node, window, cx);
        if !window.has_active_prompt() {
            if let Some(target) = focus_target {
                window.focus(&target, cx);
            } else if let Some(scope) = self
                .window_record(surface)
                .and_then(|record| record.focus_scope.clone())
                .filter(|scope| scope.is_rendered(window))
            {
                window.focus(&scope, cx);
            } else if window.focused(cx).is_some_and(|focused| {
                self.focused_nodes.get(&surface).is_some_and(|focus| {
                    focus
                        .handles
                        .values()
                        .any(|handle| handle.contains(&focused, window))
                })
            }) {
                window.blur(cx);
            }
        }
        self.sync_and_notify(cx);
        true
    }

    fn apply_tab_focus_command(
        &mut self,
        surface: SurfaceId,
        command: FocusCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.ensure_bound_core(cx);
        let focused = self.focused_node(surface, window, cx);
        let Some(last) = self.last_layout(surface) else {
            return false;
        };
        let target_node = FocusNavigator {
            core: &self.dockspace,
            layout: last,
        }
        .target(focused);
        let mut synced_layout;
        let layout = if let Some(node) = target_node
            && let Some(tabs) = last.tabs(node)
            && let Some(live_selected) = self.dockspace.selected_tab(node)
            && tabs.selected != Some(live_selected)
        {
            synced_layout = last.clone();
            sync_layout_selected_tab(&mut synced_layout, node, live_selected);
            &synced_layout
        } else {
            last
        };
        let Some(FocusIntent::Action(DockAction::SelectTab(node, key))) = FocusNavigator {
            core: &self.dockspace,
            layout,
        }
        .resolve(focused, command) else {
            return false;
        };
        self.select_tab(node, key, window, cx).unwrap_or(false)
    }

    /// Cycles keyboard focus forward to the next top-level region on `surface` (`F6`).
    pub fn focus_next_region(
        &mut self,
        surface: SurfaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.apply_region_focus(surface, FocusCommand::FocusNextRegion, window, cx)
    }

    /// Cycles keyboard focus backward to the previous top-level region on `surface` (`Shift+F6`).
    pub fn focus_prev_region(
        &mut self,
        surface: SurfaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.apply_region_focus(surface, FocusCommand::FocusPrevRegion, window, cx)
    }

    /// Selects the visible tab physically to the left in the focused tab group on `surface`,
    /// respecting [`dockspace::LayoutDirection::Rtl`].
    pub fn focus_tab_left(
        &mut self,
        surface: SurfaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.apply_tab_focus_command(surface, FocusCommand::FocusTabLeft, window, cx)
    }

    /// Selects the visible tab physically to the right in the focused tab group on `surface`,
    /// respecting [`dockspace::LayoutDirection::Rtl`].
    pub fn focus_tab_right(
        &mut self,
        surface: SurfaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.apply_tab_focus_command(surface, FocusCommand::FocusTabRight, window, cx)
    }

    /// Selects the first visible tab in logical order in the focused tab group on `surface`.
    pub fn focus_first_tab(
        &mut self,
        surface: SurfaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.apply_tab_focus_command(surface, FocusCommand::FocusFirstTab, window, cx)
    }

    /// Selects the last visible tab in logical order in the focused tab group on `surface`.
    pub fn focus_last_tab(
        &mut self,
        surface: SurfaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.apply_tab_focus_command(surface, FocusCommand::FocusLastTab, window, cx)
    }

    /// Projects the most recently presented layout of `surface` into `out`, reusing its arena
    /// capacity for zero-allocation steady-state updates.
    ///
    /// Because native `gpui-component` chrome does not maintain a retained
    /// [`dockspace_chrome::ChromeSurfaceState`], this projection passes `None` for chrome state
    /// while populating the full layout tree (surface, regions, tab lists, tabs with
    /// selected/pinned state, floating title bars, and panes).
    ///
    /// Returns `true` when `surface` has a current presented layout, or clears `out` and
    /// returns `false` otherwise.
    pub fn a11y_tree_into(&self, surface: SurfaceId, out: &mut crate::a11y::A11yTree) -> bool {
        let Some(layout) = self.last_layout(surface) else {
            out.clear();
            return false;
        };
        out.project_into(&self.dockspace, layout, None);
        true
    }

    pub(crate) fn focus_pane(&mut self, surface: SurfaceId, node: NodeId, cx: &mut Context<Self>) {
        let focus = self.focused_nodes.entry(surface).or_default();
        if focus.node == Some(node) {
            return;
        }
        focus.node = Some(node);
        cx.notify();
    }

    pub(super) fn prune_focus_for_layout(&mut self, surface: SurfaceId, solved: &SurfaceLayout) {
        let focus = self.focused_nodes.entry(surface).or_default();
        if self.dockspace.active_drag_source().is_none() {
            focus.node = focus
                .node
                .filter(|&node| focus_node_is_visible(solved, node));
        }
        focus.handles.retain(|owner, _| match *owner {
            FocusOwner::Pane(item) => solved.is_pane_focusable(item),
            FocusOwner::TabBar(node) => {
                solved.is_tabs_focusable(node)
                    && solved
                        .tabs(node)
                        .is_some_and(|tabs| tabs.header_bounds.is_some())
            }
        });
    }

    pub(super) fn note_tabs_focused(&mut self, tabs_node: NodeId, key: TabKey) {
        let surface = match key {
            TabKey::Item(item) => self.dockspace.item_location(item).map(|loc| loc.surface),
            TabKey::Layout(sub) => self
                .dockspace
                .node_location(sub)
                .map(|(surface, _)| surface),
        };
        if let Some(surface) = surface {
            self.focused_nodes.entry(surface).or_default().node = Some(tabs_node);
        }
    }

    pub(crate) fn cycle_focused_tab(
        &mut self,
        surface: SurfaceId,
        delta: isize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.ensure_bound_core(cx);
        let command = if delta < 0 {
            FocusCommand::FocusPrevTab
        } else {
            FocusCommand::FocusNextTab
        };
        let Some(FocusIntent::Cycle(node, delta)) = self.focus_intent(surface, command, window, cx)
        else {
            return false;
        };
        let previous = self.dockspace.selected_tab(node);
        let Ok(Some(key)) = self.dockspace.cycle_tab(node, delta) else {
            return false;
        };
        if Some(key) == previous {
            return false;
        }
        self.focused_nodes.entry(surface).or_default().node = Some(node);
        self.reveal_tab_in_scroll(node, key);
        self.sync_and_notify(cx);
        true
    }

    pub(crate) fn close_focused_tab(
        &mut self,
        surface: SurfaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.ensure_bound_core(cx);
        let (node, scope) = match self.focus_intent(surface, FocusCommand::CloseFocused, window, cx)
        {
            Some(FocusIntent::Action(DockAction::CloseTab(node, key))) => (node, key.close_scope()),
            Some(FocusIntent::Action(DockAction::Close(scope))) => {
                let Some(node) = self.focused_node(surface, window, cx) else {
                    return false;
                };
                (node, scope)
            }
            _ => return false,
        };
        let executed = match self.request_interactive_close(scope, window, cx) {
            Ok(CloseOutcome::Pending(_)) => true,
            Ok(CloseOutcome::Closed { items }) => !items.is_empty(),
            _ => false,
        };
        if executed {
            self.focused_nodes.entry(surface).or_default().node = Some(node);
        }
        executed
    }

    /// Returns structural occlusion rectangles in window coordinates for `surface` (contained
    /// floating frames, open/collapsed edge docks, active drag overlays, and operable splitters/junctions).
    ///
    /// Designed for host canvases (e.g. PDF/ink/selection overlays) that maintain per-frame
    /// pointer/render exclusion tables. Inside [`Self::on_layout_solved`] callbacks, call the pure
    /// [`compute_occlusion_bounds`] helper directly without re-borrowing [`DockWorkspace`].
    #[must_use]
    pub fn occlusion_bounds(&self, surface: SurfaceId) -> Vec<Bounds<Pixels>> {
        let Some(layout) = self.last_layout(surface) else {
            return Vec::new();
        };
        let origin = self.surface_origin(surface).unwrap_or_default();
        compute_occlusion_bounds(layout, origin)
    }
}

pub(super) fn has_focus_area(rect: LogicalRect) -> bool {
    rect.width() > 0.5 && rect.height() > 0.5
}

fn sync_tree_selected_tab(tree: &mut dockspace::SolvedTree, node: NodeId, selected: TabKey) {
    if let Some(tabs) = tree.tabs.iter_mut().find(|tabs| tabs.node == node) {
        tabs.selected = Some(selected);
        for member in &mut tabs.members {
            member.selected = member.key == selected;
        }
    }
}

fn sync_layout_selected_tab(layout: &mut SurfaceLayout, node: NodeId, selected: TabKey) {
    if let Some(main) = &mut layout.main {
        sync_tree_selected_tab(main, node, selected);
    }
    for dock in &mut layout.edge_docks {
        if let Some(tree) = &mut dock.tree {
            sync_tree_selected_tab(tree, node, selected);
        }
    }
    for frame in &mut layout.contained {
        sync_tree_selected_tab(&mut frame.tree, node, selected);
    }
}

fn focus_node_is_visible(layout: &SurfaceLayout, node: NodeId) -> bool {
    layout.is_tabs_focusable(node)
        || layout.all_panes().any(|pane| {
            pane.node == node
                && pane.tabs_node.is_none()
                && layout.is_pane_content_visible(pane.item)
        })
}

pub(crate) fn item_is_visible_in_layout(
    layout: &SurfaceLayout,
    item: ItemId,
    container: NodeId,
) -> bool {
    if layout.pane(item).is_some() {
        return layout.is_pane_focusable(item);
    }
    if layout.tabs(container).is_some() {
        return layout.is_tabs_focusable(container);
    }
    true
}

pub(super) fn collect_occlusion_bounds(
    layout: &SurfaceLayout,
    origin: Point<Pixels>,
) -> Vec<Bounds<Pixels>> {
    let mut rects = Vec::new();

    for fl in &layout.contained {
        rects.push(logical_to_bounds(fl.clip_bounds, origin));
    }
    for dock in &layout.edge_docks {
        if dock.open {
            rects.push(logical_to_bounds(dock.bounds, origin));
        } else if let Some(strip) = dock.collapsed_strip_bounds {
            rects.push(logical_to_bounds(strip, origin));
        }
        if let Some(handle) = dock.resize_handle {
            rects.push(logical_to_bounds(handle, origin));
        }
    }
    if layout.overlay.is_some() {
        rects.push(logical_to_bounds(layout.bounds, origin));
    }
    let mut push_tree_handles = |tree: &dockspace::SolvedTree, clip: LogicalRect| {
        for sp in &tree.splitters {
            if sp.operable
                && let Some(visible) = sp.hit_bounds.intersect(clip)
            {
                rects.push(logical_to_bounds(visible, origin));
            }
        }
        for j in &tree.junctions {
            if j.operable
                && let Some(visible) = j.hit_bounds.intersect(clip)
            {
                rects.push(logical_to_bounds(visible, origin));
            }
        }
    };
    for layer in layout.layers() {
        if let Some(tree) = layer.tree {
            push_tree_handles(tree, layer.clip_bounds);
        }
    }
    rects
}
