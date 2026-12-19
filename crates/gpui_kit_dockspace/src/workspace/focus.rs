//! Surface focus, keyboard tab actions, and structural occlusion.

use std::collections::BTreeMap;

use dockspace::{
    CloseOutcome, ItemId, LogicalRect, NodeId, SolvedPane, SurfaceId, SurfaceLayout, TabKey,
};
use gpui::{App, Bounds, Context, FocusHandle, Pixels, Point, Window};

use crate::multiview_bridge::logical_to_bounds;

use super::{DockWorkspace, compute_occlusion_bounds};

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

    fn focused_tabs_node(&self, surface: SurfaceId, window: &Window, cx: &App) -> Option<NodeId> {
        let node = self.focused_node(surface, window, cx)?;
        self.last_layouts
            .get(&surface)?
            .tabs(node)
            .map(|tabs| tabs.node)
    }

    fn cyclable_tabs_node(&self, surface: SurfaceId, window: &Window, cx: &App) -> Option<NodeId> {
        let node = self.focused_node(surface, window, cx)?;
        self.dockspace
            .cyclable_tabs_node(self.last_layout(surface)?, node)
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
        self.ensure_bound_core(cx);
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
        self.ensure_bound_core(cx);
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
        let executed = match self.request_close(member.key.close_scope(), window, cx) {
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
    let owners = std::iter::once(dockspace::SurfaceHitOwner::Main)
        .chain(
            layout
                .edge_docks
                .iter()
                .map(dockspace::SolvedEdgeDock::owner),
        )
        .chain(
            layout
                .contained
                .iter()
                .map(|frame| dockspace::SurfaceHitOwner::Floating(frame.id)),
        );
    for owner in owners {
        if let (Some(tree), Some(clip)) = (layout.owner_tree(owner), layout.owner_clip(owner)) {
            push_tree_handles(tree, clip);
        }
    }

    rects
}
