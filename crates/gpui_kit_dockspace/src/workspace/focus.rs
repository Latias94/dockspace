//! Surface focus, keyboard tab actions, and structural occlusion.

use std::collections::BTreeMap;

use dockspace::{
    CloseOutcome, ItemId, LogicalRect, NodeId, SolvedPane, SurfaceId, SurfaceLayout, TabKey,
};
use gpui::{App, Bounds, Context, FocusHandle, Pixels, Point, Window};

use crate::multiview_bridge::logical_to_bounds;

use super::{DockWorkspace, compute_occlusion_bounds, tab_close_scope};

#[derive(Default)]
pub(super) struct SurfaceFocus {
    pub(super) node: Option<NodeId>,
    focusable_tabs: Vec<NodeId>,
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
                layout
                    .all_tabs()
                    .filter(|tabs| tabs.root == pane.root)
                    .filter_map(|tabs| match tabs.selected {
                        Some(TabKey::Layout(node))
                            if self.dockspace.items_in_node(node).contains(&pane.item) =>
                        {
                            Some(tabs.node)
                        }
                        _ => None,
                    })
                    .last()
            })
            .unwrap_or(pane.node)
    }

    pub(crate) fn focused_item(
        &self,
        surface: SurfaceId,
        window: &Window,
        cx: &App,
    ) -> Option<ItemId> {
        let layout = self.last_layouts.get(&surface)?;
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
        let layout = self.last_layouts.get(&surface)?;
        let focus = self.focused_nodes.get(&surface)?;
        if let Some(focused) = window.focused(cx) {
            for (owner, handle) in &focus.handles {
                if handle.contains(&focused, window) {
                    return match *owner {
                        FocusOwner::Pane(item) => layout
                            .all_panes()
                            .find(|pane| {
                                pane.item == item
                                    && pane_is_visible(layout, pane, &focus.focusable_tabs)
                            })
                            .map(|pane| self.pane_focus_node(layout, pane)),
                        FocusOwner::TabBar(node) => {
                            focus.focusable_tabs.contains(&node).then_some(node)
                        }
                    };
                }
            }
        }
        let node = focus
            .node
            .filter(|&node| focus_node_is_visible(layout, node, &focus.focusable_tabs))?;
        Some(
            layout
                .all_panes()
                .find(|pane| pane.node == node && pane.tabs_node.is_none())
                .map_or(node, |pane| self.pane_focus_node(layout, pane)),
        )
    }

    fn focused_tabs_node(&self, surface: SurfaceId, window: &Window, cx: &App) -> Option<NodeId> {
        let node = self.focused_node(surface, window, cx)?;
        self.last_layouts
            .get(&surface)?
            .all_tabs()
            .any(|tabs| tabs.node == node)
            .then_some(node)
    }

    fn cyclable_tabs_node(&self, surface: SurfaceId, window: &Window, cx: &App) -> Option<NodeId> {
        let node = self.focused_node(surface, window, cx)?;
        let items = self.dockspace.items_in_node(node);
        let layout = self.last_layouts.get(&surface)?;
        let focus = self.focused_nodes.get(&surface)?;
        // The solver visits an enclosing tab bar before the selected layout's child bars.
        layout
            .all_tabs()
            .filter(|tabs| {
                focus.focusable_tabs.contains(&tabs.node)
                    && (tabs.node == node
                        || tabs
                            .selected
                            .and_then(TabKey::layout_node)
                            .is_some_and(|child| {
                                let descendants = self.dockspace.items_in_node(child);
                                items.iter().any(|item| descendants.contains(item))
                            }))
                    && self
                        .dockspace
                        .tabs_members(tabs.node)
                        .is_some_and(|members| {
                            members
                                .iter()
                                .filter(|member| member.visible)
                                .take(2)
                                .count()
                                == 2
                        })
            })
            .last()
            .map(|tabs| tabs.node)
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
        focus.focusable_tabs = solved.focusable_tabs_nodes();
        if self.dockspace.active_drag_source().is_none() {
            focus.node = focus
                .node
                .filter(|&node| focus_node_is_visible(solved, node, &focus.focusable_tabs));
        }
        focus.handles.retain(|owner, _| match *owner {
            FocusOwner::Pane(item) => solved.all_panes().any(|pane| {
                pane.item == item && pane_is_visible(solved, pane, &focus.focusable_tabs)
            }),
            FocusOwner::TabBar(node) => {
                focus.focusable_tabs.contains(&node)
                    && solved
                        .all_tabs()
                        .any(|tabs| tabs.node == node && tabs.header_bounds.is_some())
            }
        });
    }

    pub(super) fn note_tabs_focused(&mut self, tabs_node: NodeId, key: TabKey) {
        let surface = match key {
            TabKey::Item(item) => self.dockspace.item_location(item).map(|loc| loc.surface),
            TabKey::Layout(sub) => self
                .dockspace
                .items_in_node(sub)
                .first()
                .and_then(|&item| self.dockspace.item_location(item).map(|loc| loc.surface)),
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
        let Some(node) = self.cyclable_tabs_node(surface, window, cx) else {
            return false;
        };
        let previous = self.dockspace.tabs_members(node).and_then(|members| {
            members
                .into_iter()
                .find(|member| member.selected)
                .map(|member| member.key)
        });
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
        let Some((node, member)) = self
            .focused_tabs_node(surface, window, cx)
            .and_then(|node| {
                self.dockspace
                    .tabs_members(node)?
                    .into_iter()
                    .find(|member| member.visible && member.selected)
                    .map(|member| (node, member))
            })
        else {
            return false;
        };
        let executed = match self.request_close(tab_close_scope(member.key), window, cx) {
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
        let Some(layout) = self.last_layouts.get(&surface) else {
            return Vec::new();
        };
        let origin = self.surface_origin(surface).unwrap_or_default();
        compute_occlusion_bounds(layout, origin)
    }
}

pub(super) fn has_focus_area(rect: LogicalRect) -> bool {
    rect.width() > 0.5 && rect.height() > 0.5
}

fn focus_node_is_visible(layout: &SurfaceLayout, node: NodeId, tabs: &[NodeId]) -> bool {
    tabs.contains(&node)
        || layout
            .all_panes()
            .any(|pane| pane.node == node && pane_is_visible(layout, pane, tabs))
}

fn pane_is_visible(layout: &SurfaceLayout, pane: &SolvedPane, tabs: &[NodeId]) -> bool {
    if let Some(node) = pane.tabs_node {
        return tabs.contains(&node);
    }
    let clip = if let Some(frame) = layout
        .contained
        .iter()
        .find(|frame| frame.root == pane.root)
    {
        frame.clip_bounds
    } else if let Some(dock) = layout.edge_docks.iter().find(|dock| dock.root == pane.root) {
        if !dock.open || dock.auto_collapsed {
            return false;
        }
        dock.bounds
    } else {
        layout.main_bounds
    };
    let owner = super::root_owner(layout, Some(pane.root));
    pane.clip_bounds.intersect(clip).is_some_and(|rect| {
        has_focus_area(rect) && !layout.is_rect_fully_occluded_by_upper_layers(rect, owner)
    })
}

pub(crate) fn item_is_visible_in_layout(
    layout: &SurfaceLayout,
    item: ItemId,
    container: NodeId,
) -> bool {
    let tabs = layout.focusable_tabs_nodes();
    if let Some(pane) = layout.all_panes().find(|pane| pane.item == item) {
        return pane_is_visible(layout, pane, &tabs);
    }
    if layout.all_tabs().any(|group| group.node == container) {
        return tabs.contains(&container);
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
    if let Some(main) = &layout.main {
        push_tree_handles(main, layout.main_bounds);
    }
    for dock in &layout.edge_docks {
        if dock.open
            && let Some(tree) = &dock.tree
        {
            push_tree_handles(tree, dock.bounds);
        }
    }
    for fl in &layout.contained {
        push_tree_handles(&fl.tree, fl.clip_bounds);
    }

    rects
}
