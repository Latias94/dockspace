//! Ownership, visibility, and active-item queries over the workspace tree.

use super::{NodeKind, Surface, TabEntry, WorkspaceTree};
use crate::error::DockError;
use crate::ids::{FloatingId, ItemId, NodeId, RootId, SurfaceId, TabKey};
use crate::model::{ItemLocation, SurfaceKind, TabMemberInfo, ZoomTarget};
use std::ops::ControlFlow;

impl WorkspaceTree {
    pub(crate) fn persistent_surface(&self, id: SurfaceId) -> Result<&Surface, DockError> {
        let surface = self
            .surfaces
            .get(&id)
            .ok_or(DockError::UnknownSurface(id))?;
        if surface.kind == SurfaceKind::Provisional {
            return Err(DockError::InvalidLayout(
                "cannot target provisional surface",
            ));
        }
        Ok(surface)
    }

    pub(crate) fn zoom_target_is_valid(&self, surface_id: SurfaceId, target: ZoomTarget) -> bool {
        let Some(surface) = self.surfaces.get(&surface_id) else {
            return false;
        };
        match target {
            ZoomTarget::Node(node_id) => {
                self.has_active_node_item(node_id)
                    && Self::surface_roots(surface).any(|rid| self.root_contains_node(rid, node_id))
            }
            ZoomTarget::Item(item_id) => {
                if self.is_item_hidden(item_id) {
                    return false;
                }
                Self::surface_roots(surface).any(|rid| {
                    self.roots.get(&rid).is_some_and(|r| {
                        self.find_item_in_node(
                            surface_id, rid, None, r.node, item_id, true, None, None,
                        )
                        .is_some()
                    })
                })
            }
            ZoomTarget::Root(root_id) => {
                Self::surface_roots(surface).any(|rid| rid == root_id)
                    && self
                        .roots
                        .get(&root_id)
                        .is_some_and(|r| self.has_active_node_item(r.node))
            }
        }
    }

    pub(crate) fn has_active_node_item(&self, node_id: NodeId) -> bool {
        let Some(node) = self.nodes.get(&node_id) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { item } => !self.is_item_hidden(*item),
            NodeKind::Tabs {
                children, selected, ..
            } => match self.active_tab_key(children, *selected) {
                Some(TabKey::Item(_)) => true,
                Some(TabKey::Layout(sub)) => self.has_active_node_item(sub),
                None => false,
            },
            NodeKind::Split { children, .. } => {
                children.iter().any(|c| self.has_active_node_item(c.node))
            }
            NodeKind::Grid { children, .. } => {
                children.iter().any(|&c| self.has_active_node_item(c))
            }
        }
    }

    pub(crate) fn surface_roots(surface: &Surface) -> impl Iterator<Item = RootId> + '_ {
        surface
            .main_root
            .into_iter()
            .chain(surface.edge_docks.values().map(|d| d.root))
            .chain(surface.contained.iter().map(|f| f.root))
    }

    pub(crate) fn root_contains_node(&self, root_id: RootId, target: NodeId) -> bool {
        let Some(root) = self.roots.get(&root_id) else {
            return false;
        };
        self.node_contains_node(root.node, target)
    }

    pub(crate) fn node_contains_node(&self, ancestor: NodeId, target: NodeId) -> bool {
        if ancestor == target {
            return true;
        }
        let Some(node) = self.nodes.get(&ancestor) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { .. } => false,
            NodeKind::Tabs { children, .. } => children.iter().any(|entry| match entry.key {
                TabKey::Item(_) => false,
                TabKey::Layout(sub) => self.node_contains_node(sub, target),
            }),
            NodeKind::Split { children, .. } => children
                .iter()
                .any(|c| self.node_contains_node(c.node, target)),
            NodeKind::Grid { children, .. } => {
                children.iter().any(|c| self.node_contains_node(*c, target))
            }
        }
    }

    pub(crate) fn is_item_hidden(&self, item: ItemId) -> bool {
        self.hidden_items.contains(&item) || self.placeholder_hidden_items.contains(&item)
    }

    pub(crate) fn is_tab_key_visible(&self, key: TabKey) -> bool {
        self.is_tab_key_visible_with(key, &|item| self.is_item_hidden(item))
    }

    pub(super) fn is_tab_key_visible_with(
        &self,
        key: TabKey,
        is_hidden: &impl Fn(ItemId) -> bool,
    ) -> bool {
        match key {
            TabKey::Item(item) => !is_hidden(item),
            TabKey::Layout(sub) => self.is_node_visible_with(sub, is_hidden),
        }
    }

    pub(crate) fn active_tab_key(&self, children: &[TabEntry], selected: usize) -> Option<TabKey> {
        children
            .get(selected)
            .filter(|entry| self.is_tab_key_visible(entry.key))
            .or_else(|| {
                children
                    .iter()
                    .find(|entry| self.is_tab_key_visible(entry.key))
            })
            .map(|entry| entry.key)
    }

    pub(crate) fn is_node_visible(&self, node_id: NodeId) -> bool {
        self.is_node_visible_with(node_id, &|item| self.is_item_hidden(item))
    }

    fn is_node_visible_with(&self, node_id: NodeId, is_hidden: &impl Fn(ItemId) -> bool) -> bool {
        let Some(node) = self.nodes.get(&node_id) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { item } => !is_hidden(*item),
            NodeKind::Tabs {
                children, central, ..
            } => {
                (*central && children.is_empty())
                    || children
                        .iter()
                        .any(|e| self.is_tab_key_visible_with(e.key, is_hidden))
            }
            NodeKind::Split { children, .. } => children
                .iter()
                .any(|c| self.is_node_visible_with(c.node, is_hidden)),
            NodeKind::Grid { children, .. } => children
                .iter()
                .any(|&c| self.is_node_visible_with(c, is_hidden)),
        }
    }

    pub(crate) fn node_contains_central(&self, node_id: NodeId) -> bool {
        let Some(node) = self.nodes.get(&node_id) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { .. } => false,
            NodeKind::Tabs {
                children, central, ..
            } => {
                *central
                    || children.iter().any(|e| match e.key {
                        TabKey::Item(_) => false,
                        TabKey::Layout(sub) => self.node_contains_central(sub),
                    })
            }
            NodeKind::Split { children, .. } => {
                children.iter().any(|c| self.node_contains_central(c.node))
            }
            NodeKind::Grid { children, .. } => {
                children.iter().any(|c| self.node_contains_central(*c))
            }
        }
    }

    /// Collects all items in visual preorder under `node_id` (including hidden and inactive tabs).
    pub(crate) fn collect_node_items(&self, node_id: NodeId, out: &mut Vec<ItemId>) {
        let _ = self.visit_node_items(node_id, &mut |item| {
            out.push(item);
            ControlFlow::<()>::Continue(())
        });
    }

    pub(crate) fn visit_node_items<B>(
        &self,
        node_id: NodeId,
        f: &mut impl FnMut(ItemId) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let Some(node) = self.nodes.get(&node_id) else {
            return ControlFlow::Continue(());
        };
        match &node.kind {
            NodeKind::Pane { item } => f(*item),
            NodeKind::Tabs { children, .. } => {
                children.iter().try_for_each(|entry| match entry.key {
                    TabKey::Item(item) => f(item),
                    TabKey::Layout(sub) => self.visit_node_items(sub, f),
                })
            }
            NodeKind::Split { children, .. } => children
                .iter()
                .try_for_each(|child| self.visit_node_items(child.node, f)),
            NodeKind::Grid { children, .. } => children
                .iter()
                .try_for_each(|&child| self.visit_node_items(child, f)),
        }
    }

    /// Collects only currently visible & active items under `node_id`.
    pub(crate) fn visit_active_node<B>(
        &self,
        node: NodeId,
        f: &mut impl FnMut(ItemId) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let Some(node) = self.nodes.get(&node) else {
            return ControlFlow::Continue(());
        };
        match &node.kind {
            NodeKind::Pane { item } if !self.is_item_hidden(*item) => f(*item),
            NodeKind::Pane { .. } => ControlFlow::Continue(()),
            NodeKind::Tabs {
                children, selected, ..
            } => match self.active_tab_key(children, *selected) {
                Some(TabKey::Item(id)) => f(id),
                Some(TabKey::Layout(id)) => self.visit_active_node(id, f),
                None => ControlFlow::Continue(()),
            },
            NodeKind::Split { children, .. } => children
                .iter()
                .try_for_each(|child| self.visit_active_node(child.node, f)),
            NodeKind::Grid { children, .. } => children
                .iter()
                .try_for_each(|&child| self.visit_active_node(child, f)),
        }
    }

    pub(crate) fn is_node_active_in_root(&self, current: NodeId, target: NodeId) -> bool {
        if current == target {
            return true;
        }
        let Some(node) = self.nodes.get(&current) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { .. } => false,
            NodeKind::Tabs {
                children, selected, ..
            } => match self.active_tab_key(children, *selected) {
                Some(TabKey::Layout(sub)) => self.is_node_active_in_root(sub, target),
                _ => false,
            },
            NodeKind::Split { children, .. } => children
                .iter()
                .any(|child| self.is_node_active_in_root(child.node, target)),
            NodeKind::Grid { children, .. } => children
                .iter()
                .any(|&child| self.is_node_active_in_root(child, target)),
        }
    }

    pub(crate) fn collect_focusable_tabs(&self, node_id: NodeId, out: &mut Vec<NodeId>) {
        let Some(node) = self.nodes.get(&node_id) else {
            return;
        };
        match &node.kind {
            NodeKind::Pane { .. } => {}
            NodeKind::Tabs {
                children, selected, ..
            } => {
                if let Some(key) = self.active_tab_key(children, *selected) {
                    out.push(node_id);
                    if let TabKey::Layout(sub) = key {
                        self.collect_focusable_tabs(sub, out);
                    }
                }
            }
            NodeKind::Split { children, .. } => {
                for child in children {
                    self.collect_focusable_tabs(child.node, out);
                }
            }
            NodeKind::Grid { children, .. } => {
                for &child in children {
                    self.collect_focusable_tabs(child, out);
                }
            }
        }
    }

    pub(crate) fn all_items(&self) -> Vec<ItemId> {
        let mut out = Vec::new();
        for surface in self.surfaces.values() {
            for rid in Self::surface_roots(surface) {
                if let Some(root) = self.roots.get(&rid) {
                    self.collect_node_items(root.node, &mut out);
                }
            }
        }
        out
    }

    pub(crate) fn active_items_on_surface(&self, surface_id: SurfaceId) -> Vec<ItemId> {
        let mut out = Vec::new();
        let _ = self.visit_active(surface_id, &mut |item| {
            out.push(item);
            ControlFlow::<()>::Continue(())
        });
        out
    }
    pub(crate) fn visit_active<B>(
        &self,
        surface_id: SurfaceId,
        f: &mut impl FnMut(ItemId) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let Some(surface) = self.surfaces.get(&surface_id) else {
            return ControlFlow::Continue(());
        };
        if let Some(zoom) = surface.zoomed {
            return match zoom {
                ZoomTarget::Item(item) if self.zoom_target_is_valid(surface_id, zoom) => f(item),
                ZoomTarget::Node(n) => self.visit_active_node(n, f),
                ZoomTarget::Root(id) => self
                    .roots
                    .get(&id)
                    .map_or(ControlFlow::Continue(()), |root| {
                        self.visit_active_node(root.node, f)
                    }),
                ZoomTarget::Item(_) => ControlFlow::Continue(()),
            };
        }
        surface
            .edge_docks
            .values()
            .filter(|d| d.open)
            .map(|d| d.root)
            .chain(surface.main_root)
            .chain(surface.contained.iter().map(|fl| fl.root))
            .filter_map(|id| self.roots.get(&id))
            .try_for_each(|root| self.visit_active_node(root.node, f))
    }

    /// Finds the exact location and active status of `item`.
    ///
    /// `active` matches `active_items_on_surface` and `solve_surface` identically, including when zoomed.
    pub(crate) fn item_location(&self, target: ItemId) -> Option<ItemLocation> {
        for surface in self.surfaces.values() {
            let zoom_node = match surface.zoomed {
                Some(ZoomTarget::Node(zn)) => Some(zn),
                _ => None,
            };
            let zoom_item = match surface.zoomed {
                Some(ZoomTarget::Item(zi)) => Some(zi),
                _ => None,
            };
            let root_active = |rid: RootId, default_open: bool| -> bool {
                match surface.zoomed {
                    None => default_open,
                    Some(ZoomTarget::Root(zr)) => zr == rid,
                    Some(ZoomTarget::Node(_) | ZoomTarget::Item(_)) => false,
                }
            };
            // Main root
            if let Some(rid) = surface.main_root
                && let Some(root) = self.roots.get(&rid)
                && let Some(loc) = self.find_item_in_node(
                    surface.id,
                    rid,
                    None,
                    root.node,
                    target,
                    root_active(rid, true),
                    zoom_node,
                    zoom_item,
                )
            {
                return Some(loc);
            }
            // Edge docks
            for dock in surface.edge_docks.values() {
                if let Some(root) = self.roots.get(&dock.root)
                    && let Some(loc) = self.find_item_in_node(
                        surface.id,
                        dock.root,
                        None,
                        root.node,
                        target,
                        root_active(dock.root, dock.open),
                        zoom_node,
                        zoom_item,
                    )
                {
                    return Some(loc);
                }
            }
            // Contained floats
            for fl in &surface.contained {
                if let Some(root) = self.roots.get(&fl.root)
                    && let Some(loc) = self.find_item_in_node(
                        surface.id,
                        fl.root,
                        Some(fl.id),
                        root.node,
                        target,
                        root_active(fl.root, true),
                        zoom_node,
                        zoom_item,
                    )
                {
                    return Some(loc);
                }
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn find_item_in_node(
        &self,
        surface: SurfaceId,
        root: RootId,
        floating: Option<FloatingId>,
        node_id: NodeId,
        target: ItemId,
        branch_active: bool,
        zoom_node: Option<NodeId>,
        zoom_item: Option<ItemId>,
    ) -> Option<ItemLocation> {
        let node = self.nodes.get(&node_id)?;
        let visible = !self.is_item_hidden(target);
        // Entering the zoomed node activates presentation for it and its active descendants,
        // matching `active_items_on_surface` and `solve_surface`.
        let effective_active = if zoom_node == Some(node_id) {
            true
        } else {
            branch_active
        };
        let child_zoom = if zoom_node == Some(node_id) {
            None
        } else {
            zoom_node
        };
        match &node.kind {
            NodeKind::Pane { item } if *item == target => Some(ItemLocation {
                surface,
                root,
                floating,
                node: node_id,
                tab_index: None,
                visible,
                active: visible && (zoom_item == Some(target) || effective_active),
            }),
            NodeKind::Pane { .. } => None,
            NodeKind::Tabs {
                children, selected, ..
            } => {
                let effective_sel = self.active_tab_key(children, *selected);
                for (idx, entry) in children.iter().enumerate() {
                    let is_selected = effective_sel == Some(entry.key);
                    match entry.key {
                        TabKey::Item(item) if item == target => {
                            return Some(ItemLocation {
                                surface,
                                root,
                                floating,
                                node: node_id,
                                tab_index: Some(idx),
                                visible,
                                active: visible
                                    && (zoom_item == Some(target)
                                        || (effective_active && is_selected)),
                            });
                        }
                        TabKey::Layout(sub) => {
                            if let Some(loc) = self.find_item_in_node(
                                surface,
                                root,
                                floating,
                                sub,
                                target,
                                effective_active && is_selected,
                                child_zoom,
                                zoom_item,
                            ) {
                                return Some(loc);
                            }
                        }
                        TabKey::Item(_) => {}
                    }
                }
                None
            }
            NodeKind::Split { children, .. } => children.iter().find_map(|c| {
                self.find_item_in_node(
                    surface,
                    root,
                    floating,
                    c.node,
                    target,
                    effective_active,
                    child_zoom,
                    zoom_item,
                )
            }),
            NodeKind::Grid { children, .. } => children.iter().find_map(|c| {
                self.find_item_in_node(
                    surface,
                    root,
                    floating,
                    *c,
                    target,
                    effective_active,
                    child_zoom,
                    zoom_item,
                )
            }),
        }
    }

    pub(crate) fn find_surface_and_root_of_node(
        &self,
        target: NodeId,
    ) -> Option<(SurfaceId, RootId)> {
        for surface in self.surfaces.values() {
            for rid in Self::surface_roots(surface) {
                if self.root_contains_node(rid, target) {
                    return Some((surface.id, rid));
                }
            }
        }
        None
    }

    pub(crate) fn parent_node(&self, child: NodeId) -> Option<NodeId> {
        self.nodes.values().find_map(|node| {
            let is_parent = match &node.kind {
                NodeKind::Pane { .. } => false,
                NodeKind::Tabs { children, .. } => children
                    .iter()
                    .any(|entry| entry.key == TabKey::Layout(child)),
                NodeKind::Split { children, .. } => {
                    children.iter().any(|entry| entry.node == child)
                }
                NodeKind::Grid { children, .. } => children.contains(&child),
            };
            is_parent.then_some(node.id)
        })
    }

    /// Zero-allocation check for whether `key` is a direct pinned tab in any `Tabs` container.
    pub(crate) fn is_tab_key_pinned(&self, key: TabKey) -> bool {
        self.nodes.values().any(|node| {
            let NodeKind::Tabs { children, .. } = &node.kind else {
                return false;
            };
            children
                .iter()
                .take_while(|entry| entry.pinned)
                .any(|entry| entry.key == key)
        })
    }

    /// Zero-allocation recursive check for whether `node_id` or any descendant `Tabs` container
    /// holds a pinned direct tab.
    pub(crate) fn node_has_pinned_tab(&self, node_id: NodeId) -> bool {
        let Some(node) = self.nodes.get(&node_id) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { .. } => false,
            NodeKind::Tabs { children, .. } => children.iter().any(|entry| {
                entry.pinned
                    || match entry.key {
                        TabKey::Item(_) => false,
                        TabKey::Layout(sub) => self.node_has_pinned_tab(sub),
                    }
            }),
            NodeKind::Split { children, .. } => children
                .iter()
                .any(|child| self.node_has_pinned_tab(child.node)),
            NodeKind::Grid { children, .. } => children
                .iter()
                .any(|&child| self.node_has_pinned_tab(child)),
        }
    }

    pub(crate) fn node_has_at_most_one_item(&self, node_id: NodeId) -> bool {
        let mut count = 0usize;
        self.visit_node_items(node_id, &mut |_| {
            count += 1;
            if count >= 2 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .is_continue()
    }

    fn node_has_item_outside(&self, node_id: NodeId, excluded: NodeId) -> bool {
        if node_id == excluded {
            return false;
        }
        let Some(node) = self.nodes.get(&node_id) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { .. } => true,
            NodeKind::Tabs { children, .. } => children.iter().any(|entry| match entry.key {
                TabKey::Item(_) => true,
                TabKey::Layout(sub) => self.node_has_item_outside(sub, excluded),
            }),
            NodeKind::Split { children, .. } => children
                .iter()
                .any(|child| self.node_has_item_outside(child.node, excluded)),
            NodeKind::Grid { children, .. } => children
                .iter()
                .any(|&child| self.node_has_item_outside(child, excluded)),
        }
    }

    /// Zero-allocation ancestor walk checking whether `item` is the sole surviving item inside a
    /// pinned `TabKey::Layout` ancestor.
    pub(crate) fn item_is_sole_item_of_pinned_layout(&self, item: ItemId) -> bool {
        let Some(loc) = self.item_location(item) else {
            return false;
        };
        let mut current = loc.node;
        while let Some(parent) = self.parent_node(current) {
            if let Some(NodeKind::Tabs { children, .. }) = self.nodes.get(&parent).map(|n| &n.kind)
                && children
                    .iter()
                    .take_while(|entry| entry.pinned)
                    .any(|entry| entry.key == TabKey::Layout(current))
                && self.node_has_at_most_one_item(current)
            {
                return true;
            }
            current = parent;
        }
        false
    }

    pub(crate) fn node_empties_pinned_layout(&self, node_id: NodeId) -> bool {
        if !self.nodes.contains_key(&node_id) {
            return false;
        }
        let mut current = node_id;
        while let Some(parent) = self.parent_node(current) {
            if let Some(NodeKind::Tabs { children, .. }) = self.nodes.get(&parent).map(|n| &n.kind)
                && children
                    .iter()
                    .take_while(|entry| entry.pinned)
                    .any(|entry| entry.key == TabKey::Layout(current))
                && !self.node_has_item_outside(current, node_id)
            {
                return true;
            }
            current = parent;
        }
        false
    }

    pub(crate) fn interactive_close_root_block_reason(
        &self,
        scope: crate::close::CloseScope,
    ) -> Option<&'static str> {
        match scope {
            crate::close::CloseScope::Surface(surface) if surface == self.primary_surface => {
                Some("cannot close the primary surface or its main root")
            }
            crate::close::CloseScope::Root(root)
                if self
                    .surfaces
                    .get(&self.primary_surface)
                    .and_then(|surface| surface.main_root)
                    == Some(root) =>
            {
                Some("cannot close the primary surface or its main root")
            }
            _ => None,
        }
    }

    /// Returns the interactive-close rejection reason when `scope` is blocked by tab pinning.
    /// `CloseScope::Root` and `CloseScope::Surface` are intentionally exempt so floating windows,
    /// pop-out windows, and application shutdown can close pinned tabs cleanly.
    pub(crate) fn interactive_close_pin_block_reason(
        &self,
        scope: crate::close::CloseScope,
    ) -> Option<&'static str> {
        match scope {
            crate::close::CloseScope::Item(item) => {
                if self.is_tab_key_pinned(TabKey::Item(item)) {
                    Some("cannot close a pinned tab")
                } else if self.item_is_sole_item_of_pinned_layout(item) {
                    Some("cannot close the last item of a pinned layout tab")
                } else {
                    None
                }
            }
            crate::close::CloseScope::Node(node) => {
                if self.is_tab_key_pinned(TabKey::Layout(node)) || self.node_has_pinned_tab(node) {
                    Some("cannot close a pinned tab")
                } else if self.node_empties_pinned_layout(node) {
                    Some("cannot close the last item of a pinned layout tab")
                } else {
                    None
                }
            }
            crate::close::CloseScope::Root(_) | crate::close::CloseScope::Surface(_) => None,
        }
    }

    pub(crate) fn tabs_members(&self, node_id: NodeId) -> Option<Vec<TabMemberInfo>> {
        let mut members = Vec::new();
        self.write_tab_members_into(node_id, &mut members, &mut Vec::new())?;
        Some(members)
    }
    pub(crate) fn write_tab_members_into(
        &self,
        node_id: NodeId,
        out: &mut Vec<TabMemberInfo>,
        pool: &mut Vec<String>,
    ) -> Option<()> {
        let NodeKind::Tabs {
            children, selected, ..
        } = &self.nodes.get(&node_id)?.kind
        else {
            return None;
        };
        let active = self.active_tab_key(children, *selected);
        for m in out.iter_mut().rev() {
            if let Some(title) = m.layout_title.take() {
                pool.push(title);
            }
        }
        out.clear();
        for entry in children {
            let layout_title = entry.layout_title.as_ref().map(|source| {
                let mut title = pool.pop().unwrap_or_default();
                title.clone_from(source);
                title
            });
            out.push(TabMemberInfo {
                key: entry.key,
                item: entry.key.item(),
                layout_title,
                visible: self.is_tab_key_visible(entry.key),
                selected: active == Some(entry.key),
                pinned: entry.pinned,
            });
        }
        Some(())
    }

    pub(crate) fn has_bare_pane_outside_tabs(&self, node_id: NodeId) -> bool {
        let Some(node) = self.nodes.get(&node_id) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { .. } => true,
            NodeKind::Tabs { .. } => false,
            NodeKind::Split { children, .. } => children
                .iter()
                .any(|child| self.has_bare_pane_outside_tabs(child.node)),
            NodeKind::Grid { children, .. } => children
                .iter()
                .any(|&child| self.has_bare_pane_outside_tabs(child)),
        }
    }
}
