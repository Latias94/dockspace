//! Arena edits for installing roots, activating tabs, and moving or removing nodes.

use std::collections::HashSet;

use super::normalize::restore_selected_after_removal;
use super::{ContainedFloating, Node, NodeKind, Root, SplitChild, TabEntry, WorkspaceTree};
use crate::error::DockError;
use crate::geometry::{Axis, DockSide, DropZone, LogicalRect};
use crate::ids::{FloatingId, ItemId, NodeId, RootId, SurfaceId, TabKey};
use crate::model::RootAllocation;

impl WorkspaceTree {
    pub(crate) fn insert_weighted_root(
        &mut self,
        node: NodeId,
        title: Option<String>,
    ) -> Result<RootId, DockError> {
        let id = self.alloc_root_id()?;
        self.roots.insert(
            id,
            Root {
                id,
                node,
                allocation: RootAllocation::Weighted,
                title,
            },
        );
        Ok(id)
    }

    pub(crate) fn install_main_root(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        title: Option<String>,
    ) -> Result<(), DockError> {
        let root = self.insert_weighted_root(node, title)?;
        let target = self
            .surfaces
            .get_mut(&surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        target.main_root = Some(root);
        Ok(())
    }

    pub(crate) fn install_floating(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        bounds: LogicalRect,
        title: Option<String>,
        work_rect: Option<LogicalRect>,
        dock_return: Option<super::DockReturnAnchor>,
    ) -> Result<FloatingId, DockError> {
        let root = self.insert_weighted_root(node, title)?;
        let id = self.alloc_floating_id()?;
        let target = self
            .surfaces
            .get_mut(&surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        target.contained.push(ContainedFloating {
            work_rect,
            dock_return,
            id,
            root,
            bounds,
        });
        Ok(id)
    }

    /// Selects a direct tab by [`TabKey`] inside `tabs_node`, updating MRU.
    pub(crate) fn select_tab(&mut self, tabs_node: NodeId, key: TabKey) -> Result<bool, DockError> {
        if !self.is_tab_key_visible(key) {
            if let TabKey::Item(item) = key {
                return Err(DockError::ItemHidden(item));
            }
            return Err(DockError::InvalidLayout("target layout tab is hidden"));
        }
        let Some(node) = self.nodes.get_mut(&tabs_node) else {
            return Err(DockError::UnknownNode(tabs_node));
        };
        let NodeKind::Tabs {
            children,
            selected,
            mru,
            ..
        } = &mut node.kind
        else {
            return Err(DockError::InvalidLayout(
                "target node is not a Tabs container",
            ));
        };
        let Some(idx) = children.iter().position(|e| e.key == key) else {
            return Err(DockError::InvalidLayout(
                "tab key not found in Tabs container",
            ));
        };
        let changed = *selected != idx;
        *selected = idx;
        mru.retain(|k| *k != key);
        mru.insert(0, key);
        Ok(changed)
    }

    /// Atomically activates every enclosing layout tab and opens an enclosing edge dock so `item` becomes visible.
    pub(crate) fn activate_item(&mut self, item: ItemId) -> Result<bool, DockError> {
        if self.is_item_hidden(item) {
            return Err(DockError::ItemHidden(item));
        }
        let Some(loc) = self.item_location(item) else {
            return Err(DockError::UnknownItem(item));
        };
        let mut changed = false;
        // Open enclosing edge dock if item resides in a collapsed drawer.
        if let Some(surface) = self.surfaces.get_mut(&loc.surface) {
            for dock in surface.edge_docks.values_mut() {
                if dock.root == loc.root && !dock.open {
                    dock.open = true;
                    changed = true;
                }
            }
        }
        // Walk from root down to `item`, selecting every ancestor Tabs container along the path.
        if let Some(root_node) = self.roots.get(&loc.root).map(|r| r.node) {
            changed |= self.activate_path(root_node, item);
        }
        Ok(changed)
    }

    fn activate_path(&mut self, node_id: NodeId, target: ItemId) -> bool {
        let Some(kind) = self.nodes.get(&node_id).map(|n| n.kind.clone()) else {
            return false;
        };
        match kind {
            NodeKind::Pane { .. } => false,
            NodeKind::Tabs {
                children, selected, ..
            } => {
                for (idx, entry) in children.iter().enumerate() {
                    let matched = match entry.key {
                        TabKey::Item(item) => item == target,
                        TabKey::Layout(sub) => {
                            let mut items = Vec::new();
                            self.collect_node_items(sub, &mut items);
                            items.contains(&target)
                        }
                    };
                    if matched {
                        let mut changed = false;
                        if selected != idx
                            && let Some(Node {
                                kind:
                                    NodeKind::Tabs {
                                        selected: sel, mru, ..
                                    },
                                ..
                            }) = self.nodes.get_mut(&node_id)
                        {
                            *sel = idx;
                            mru.retain(|k| *k != entry.key);
                            mru.insert(0, entry.key);
                            changed = true;
                        }
                        if let TabKey::Layout(sub) = entry.key {
                            changed |= self.activate_path(sub, target);
                        }
                        return changed;
                    }
                }
                false
            }
            NodeKind::Split { children, .. } => {
                let mut changed = false;
                for c in children {
                    changed |= self.activate_path(c.node, target);
                }
                changed
            }
            NodeKind::Grid { children, .. } => {
                let mut changed = false;
                for c in children {
                    changed |= self.activate_path(c, target);
                }
                changed
            }
        }
    }

    /// Reorders a direct tab inside a `Tabs` container to `new_index`, clamping within its pin zone.
    pub(crate) fn reorder_tab(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        new_index: usize,
    ) -> Result<bool, DockError> {
        let Some(node) = self.nodes.get_mut(&tabs_node) else {
            return Err(DockError::UnknownNode(tabs_node));
        };
        let NodeKind::Tabs {
            children, selected, ..
        } = &mut node.kind
        else {
            return Err(DockError::InvalidLayout(
                "target node is not a Tabs container",
            ));
        };
        let Some(old_index) = children.iter().position(|e| e.key == key) else {
            return Err(DockError::InvalidLayout(
                "tab key not found in Tabs container",
            ));
        };
        let pinned_count = super::pinned_prefix_len(children);
        let clamped = if children[old_index].pinned {
            new_index.min(pinned_count.saturating_sub(1))
        } else {
            new_index.clamp(pinned_count, children.len().saturating_sub(1))
        };
        if old_index == clamped {
            return Ok(false);
        }
        let selected_key = children.get(*selected).map(|e| e.key);
        let entry = children.remove(old_index);
        children.insert(clamped, entry);
        if let Some(sk) = selected_key
            && let Some(new_sel) = children.iter().position(|e| e.key == sk)
        {
            *selected = new_sel;
        }
        Ok(true)
    }

    /// Sets the pinned state of a direct tab inside `tabs_node`, maintaining the leading-prefix
    /// partition and preserving `selected_key`. Returns `Ok(true)` if the state changed.
    pub(crate) fn set_tab_pinned(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        pinned: bool,
    ) -> Result<bool, DockError> {
        let Some(node) = self.nodes.get_mut(&tabs_node) else {
            return Err(DockError::UnknownNode(tabs_node));
        };
        let NodeKind::Tabs {
            children, selected, ..
        } = &mut node.kind
        else {
            return Err(DockError::InvalidLayout(
                "target node is not a Tabs container",
            ));
        };
        let Some(old_index) = children.iter().position(|e| e.key == key) else {
            return Err(DockError::InvalidLayout(
                "tab key not found in Tabs container",
            ));
        };
        if children[old_index].pinned == pinned {
            return Ok(false);
        }
        let pinned_count = super::pinned_prefix_len(children);
        let selected_key = children.get(*selected).map(|e| e.key);
        let mut entry = children.remove(old_index);
        entry.pinned = pinned;
        let target_index = if pinned {
            pinned_count
        } else {
            pinned_count.saturating_sub(1)
        };
        children.insert(target_index, entry);
        if let Some(sk) = selected_key
            && let Some(new_sel) = children.iter().position(|e| e.key == sk)
        {
            *selected = new_sel;
        }
        Ok(true)
    }

    /// Detaches an item from its current container without normalizing yet, returning its detached [`NodeId`] (a `Pane` or removed `TabEntry`).
    pub(crate) fn detach_tab_key(
        &mut self,
        key: TabKey,
    ) -> Result<(NodeId, Option<String>), DockError> {
        match key {
            TabKey::Item(item) => {
                let Some(loc) = self.item_location(item) else {
                    return Err(DockError::UnknownItem(item));
                };
                if let Some(Node {
                    kind:
                        NodeKind::Tabs {
                            children,
                            selected,
                            mru,
                            ..
                        },
                    ..
                }) = self.nodes.get_mut(&loc.node)
                    && let Some(idx) = children.iter().position(|e| e.key == TabKey::Item(item))
                {
                    let prev_selected = children.get(*selected).map(|e| e.key);
                    let removed = children.remove(idx);
                    mru.retain(|k| *k != TabKey::Item(item));
                    restore_selected_after_removal(children, selected, mru, prev_selected);
                    let new_pane = self.alloc_node_id()?;
                    self.nodes.insert(
                        new_pane,
                        Node {
                            id: new_pane,
                            kind: NodeKind::Pane { item },
                        },
                    );
                    return Ok((new_pane, removed.layout_title));
                }
                // Bare Pane: replace it in its parent/root by detaching the node itself.
                let pane_node = loc.node;
                self.detach_node_from_parent(pane_node)?;
                Ok((pane_node, None))
            }
            TabKey::Layout(sub_node) => {
                if !self.nodes.contains_key(&sub_node) {
                    return Err(DockError::UnknownNode(sub_node));
                }
                let fallback_title = self
                    .nodes
                    .get(&sub_node)
                    .map(|n| default_layout_title(&n.kind).to_owned());
                let mut title = None;
                for node in self.nodes.values_mut() {
                    if let NodeKind::Tabs {
                        children,
                        selected,
                        mru,
                        ..
                    } = &mut node.kind
                        && let Some(idx) = children
                            .iter()
                            .position(|e| e.key == TabKey::Layout(sub_node))
                    {
                        let prev_selected = children.get(*selected).map(|e| e.key);
                        let removed = children.remove(idx);
                        title = removed.layout_title.or(fallback_title);
                        mru.retain(|k| *k != TabKey::Layout(sub_node));
                        restore_selected_after_removal(children, selected, mru, prev_selected);
                        return Ok((sub_node, title));
                    }
                }
                self.detach_node_from_parent(sub_node)?;
                Ok((sub_node, title.or(fallback_title)))
            }
        }
    }

    /// Detaches a complete container node from its parent or owning root (without deleting its descendants).
    pub(crate) fn detach_node_from_parent(&mut self, target: NodeId) -> Result<(), DockError> {
        // Check if it is a root's top node.
        let matching_roots: Vec<RootId> = self
            .roots
            .values()
            .filter(|r| r.node == target)
            .map(|r| r.id)
            .collect();
        for rid in matching_roots {
            // Replace with an empty non-central Tabs placeholder so normalize() retires the root cleanly.
            let placeholder = self.alloc_node_id()?;
            self.nodes.insert(
                placeholder,
                Node {
                    id: placeholder,
                    kind: NodeKind::Tabs {
                        children: Vec::new(),
                        selected: 0,
                        mru: Vec::new(),
                        central: false,
                    },
                },
            );
            if let Some(root) = self.roots.get_mut(&rid) {
                root.node = placeholder;
            }
        }
        self.unlink_child(target)
    }

    /// Atomically swaps the parent positions of two non-overlapping nodes `a` and `b`,
    /// preserving all split/grid weights and panel identities.
    pub(crate) fn swap_nodes(&mut self, a: NodeId, b: NodeId) -> Result<(), DockError> {
        if !self.nodes.contains_key(&a) || self.find_surface_and_root_of_node(a).is_none() {
            return Err(DockError::UnknownNode(a));
        }
        if !self.nodes.contains_key(&b) || self.find_surface_and_root_of_node(b).is_none() {
            return Err(DockError::UnknownNode(b));
        }
        if a == b {
            return Ok(());
        }
        if self.node_contains_node(a, b) || self.node_contains_node(b, a) {
            return Err(DockError::InvalidMove(
                "cannot swap a node with its own ancestor or descendant",
            ));
        }
        for root in self.roots.values_mut() {
            if root.node == a {
                root.node = b;
            } else if root.node == b {
                root.node = a;
            }
        }
        for node in self.nodes.values_mut() {
            match &mut node.kind {
                NodeKind::Split { children, .. } => {
                    for c in children.iter_mut() {
                        if c.node == a {
                            c.node = b;
                        } else if c.node == b {
                            c.node = a;
                        }
                    }
                }
                NodeKind::Grid { children, .. } => {
                    for c in children.iter_mut() {
                        if *c == a {
                            *c = b;
                        } else if *c == b {
                            *c = a;
                        }
                    }
                }
                NodeKind::Tabs { children, mru, .. } => {
                    for e in children.iter_mut() {
                        if e.key == TabKey::Layout(a) {
                            e.key = TabKey::Layout(b);
                        } else if e.key == TabKey::Layout(b) {
                            e.key = TabKey::Layout(a);
                        }
                    }
                    for k in mru.iter_mut() {
                        if *k == TabKey::Layout(a) {
                            *k = TabKey::Layout(b);
                        } else if *k == TabKey::Layout(b) {
                            *k = TabKey::Layout(a);
                        }
                    }
                }
                NodeKind::Pane { .. } => {}
            }
        }
        Ok(())
    }

    /// Replaces `old_child` with `new_child` in whichever parent container or root directly owns `old_child`.
    pub(crate) fn replace_child_link(&mut self, old_child: NodeId, new_child: NodeId) {
        for root in self.roots.values_mut() {
            if root.node == old_child {
                root.node = new_child;
            }
        }
        for node in self.nodes.values_mut() {
            if node.id == new_child {
                continue;
            }
            match &mut node.kind {
                NodeKind::Split { children, .. } => {
                    for c in children.iter_mut() {
                        if c.node == old_child {
                            c.node = new_child;
                        }
                    }
                }
                NodeKind::Grid { children, .. } => {
                    for c in children.iter_mut() {
                        if *c == old_child {
                            *c = new_child;
                        }
                    }
                }
                NodeKind::Tabs { children, mru, .. } => {
                    for e in children.iter_mut() {
                        if e.key == TabKey::Layout(old_child) {
                            e.key = TabKey::Layout(new_child);
                        }
                    }
                    for k in mru.iter_mut() {
                        if *k == TabKey::Layout(old_child) {
                            *k = TabKey::Layout(new_child);
                        }
                    }
                }
                NodeKind::Pane { .. } => {}
            }
        }
    }

    /// Unlinks items in a single pass. The caller normalizes the tree after all removals.
    pub(crate) fn remove_items(&mut self, items: &[ItemId]) -> Result<(), DockError> {
        if items.is_empty() {
            return Ok(());
        }
        // The generation index includes every item in a committed tree, including hidden tabs.
        for &item in items {
            if !self.item_generations.contains_key(&item) {
                return Err(DockError::UnknownItem(item));
            }
        }
        let removed: HashSet<_> = items.iter().copied().collect();
        let keep_tab = |key: TabKey| key.item().is_none_or(|item| !removed.contains(&item));
        self.nodes.retain(|_, node| {
            match &mut node.kind {
                // Keep vacated parent slots until normalization compacts the entire close batch.
                NodeKind::Pane { item } => return !removed.contains(item),
                NodeKind::Tabs {
                    children,
                    selected,
                    mru,
                    ..
                } => {
                    let prev_selected = children.get(*selected).map(|e| e.key);
                    let previous_len = children.len();
                    children.retain(|entry| keep_tab(entry.key));
                    if children.len() != previous_len {
                        mru.retain(|&key| keep_tab(key));
                        restore_selected_after_removal(children, selected, mru, prev_selected);
                    }
                }
                NodeKind::Split { .. } | NodeKind::Grid { .. } => {}
            }
            true
        });
        for item in removed {
            self.hidden_items.remove(&item);
            self.placeholder_hidden_items.remove(&item);
            self.item_generations.remove(&item);
        }
        Ok(())
    }

    /// Inserts a detached `payload_node` into `target_node` at `zone` (or `tab_index` when merging into `Tabs`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dock_node_into_target(
        &mut self,
        payload_node: NodeId,
        layout_title: Option<String>,
        target_node: NodeId,
        zone: DropZone,
        tab_index: Option<usize>,
        merge_tabs_children: bool,
        wrap_pane_in_tabs: bool,
    ) -> Result<(), DockError> {
        if !self.nodes.contains_key(&target_node)
            || self.find_surface_and_root_of_node(target_node).is_none()
        {
            return Err(DockError::UnknownNode(target_node));
        }
        if self.node_contains_node(payload_node, target_node) {
            return Err(DockError::InvalidMove("cannot dock a node into itself"));
        }
        match zone {
            DropZone::Center => {
                let target_kind = self
                    .nodes
                    .get(&target_node)
                    .ok_or(DockError::UnknownNode(target_node))?
                    .kind
                    .clone();
                match target_kind {
                    NodeKind::Tabs { .. } => {
                        let entries_to_add = self.node_to_tab_entries(
                            payload_node,
                            layout_title,
                            merge_tabs_children,
                        );
                        if let Some(Node {
                            kind:
                                NodeKind::Tabs {
                                    children,
                                    selected,
                                    mru,
                                    ..
                                },
                            ..
                        }) = self.nodes.get_mut(&target_node)
                        {
                            let pinned_count = super::pinned_prefix_len(children);
                            let base = tab_index
                                .unwrap_or(children.len())
                                .clamp(pinned_count, children.len());
                            let mut last_key = None;
                            for (offset, entry) in entries_to_add.into_iter().enumerate() {
                                last_key = Some(entry.key);
                                children.insert(base + offset, entry);
                            }
                            if let Some(sel_key) = last_key {
                                if let Some(pos) = children.iter().position(|e| e.key == sel_key) {
                                    *selected = pos;
                                }
                                mru.retain(|k| *k != sel_key);
                                mru.insert(0, sel_key);
                            }
                        }
                    }
                    NodeKind::Pane { item: target_item } => {
                        let mut entries = vec![TabEntry {
                            key: TabKey::Item(target_item),
                            layout_title: None,
                            pinned: false,
                        }];
                        let added = self.node_to_tab_entries(
                            payload_node,
                            layout_title,
                            merge_tabs_children,
                        );
                        let last_key = added.last().map(|e| e.key);
                        entries.extend(added);
                        let selected = last_key
                            .and_then(|k| entries.iter().position(|e| e.key == k))
                            .unwrap_or(0);
                        let mut mru: Vec<TabKey> = entries.iter().map(|e| e.key).collect();
                        if let Some(k) = last_key {
                            mru.retain(|x| *x != k);
                            mru.insert(0, k);
                        }
                        let new_tabs = self.alloc_node_id()?;
                        self.nodes.insert(
                            new_tabs,
                            Node {
                                id: new_tabs,
                                kind: NodeKind::Tabs {
                                    children: entries,
                                    selected,
                                    mru,
                                    central: false,
                                },
                            },
                        );
                        self.replace_child_link(target_node, new_tabs);
                    }
                    NodeKind::Grid {
                        shape, children, ..
                    } => {
                        if !shape.has_room(children.len()) {
                            return Err(DockError::InvalidMove("grid has no empty cell"));
                        }
                        let placed_payload = if wrap_pane_in_tabs
                            && matches!(
                                self.nodes.get(&payload_node).map(|node| &node.kind),
                                Some(NodeKind::Pane { .. })
                            ) {
                            self.ensure_dockable_split_child(payload_node, layout_title)?
                        } else {
                            payload_node
                        };
                        if let Some(Node {
                            kind: NodeKind::Grid { children, .. },
                            ..
                        }) = self.nodes.get_mut(&target_node)
                        {
                            children.push(placed_payload);
                        }
                    }
                    NodeKind::Split { .. } => {
                        return Err(DockError::InvalidMove(
                            "center drop requires a Tabs, Pane, or Grid target",
                        ));
                    }
                }
            }
            DropZone::Left | DropZone::Right | DropZone::Top | DropZone::Bottom => {
                let axis = match zone {
                    DropZone::Left | DropZone::Right => Axis::Horizontal,
                    DropZone::Top | DropZone::Bottom => Axis::Vertical,
                    DropZone::Center => unreachable!(),
                };
                let before = matches!(zone, DropZone::Left | DropZone::Top);
                let placed_payload = if wrap_pane_in_tabs {
                    self.ensure_dockable_split_child(payload_node, layout_title)?
                } else {
                    payload_node
                };
                let split_id = self.alloc_node_id()?;
                let children = if before {
                    vec![
                        SplitChild {
                            node: placed_payload,
                            weight: 0.5,
                        },
                        SplitChild {
                            node: target_node,
                            weight: 0.5,
                        },
                    ]
                } else {
                    vec![
                        SplitChild {
                            node: target_node,
                            weight: 0.5,
                        },
                        SplitChild {
                            node: placed_payload,
                            weight: 0.5,
                        },
                    ]
                };
                self.nodes.insert(
                    split_id,
                    Node {
                        id: split_id,
                        kind: NodeKind::Split { axis, children },
                    },
                );
                self.replace_child_link(target_node, split_id);
            }
        }
        Ok(())
    }

    /// Splits a root's top node on its outer edge (`side`).
    pub(crate) fn dock_node_at_root_edge(
        &mut self,
        payload_node: NodeId,
        layout_title: Option<String>,
        root_id: RootId,
        side: DockSide,
        wrap_pane_in_tabs: bool,
    ) -> Result<(), DockError> {
        let root_node = self
            .roots
            .get(&root_id)
            .ok_or(DockError::UnknownRoot(root_id))?
            .node;
        if self.node_contains_node(payload_node, root_node) {
            return Err(DockError::InvalidMove("cannot dock a root into itself"));
        }
        let placed = if wrap_pane_in_tabs {
            self.ensure_dockable_split_child(payload_node, layout_title)?
        } else {
            payload_node
        };
        let axis = side.axis();
        let before = matches!(side, DockSide::Left | DockSide::Top);
        let split_id = self.alloc_node_id()?;
        let children = if before {
            vec![
                SplitChild {
                    node: placed,
                    weight: 0.25,
                },
                SplitChild {
                    node: root_node,
                    weight: 0.75,
                },
            ]
        } else {
            vec![
                SplitChild {
                    node: root_node,
                    weight: 0.75,
                },
                SplitChild {
                    node: placed,
                    weight: 0.25,
                },
            ]
        };
        self.nodes.insert(
            split_id,
            Node {
                id: split_id,
                kind: NodeKind::Split { axis, children },
            },
        );
        if let Some(root) = self.roots.get_mut(&root_id) {
            root.node = split_id;
        }
        Ok(())
    }

    /// Returns `title` as a nested layout-tab title only when `node` is a composite layout
    /// rather than a bare single-item `Pane` root whose `DockRoot::title` is merely window chrome.
    pub(crate) fn layout_title_for_root_payload(
        &self,
        node: NodeId,
        title: Option<String>,
    ) -> Option<String> {
        if matches!(
            self.nodes.get(&node).map(|n| &n.kind),
            Some(NodeKind::Pane { .. })
        ) {
            None
        } else {
            title
        }
    }

    pub(crate) fn ensure_dockable_split_child(
        &mut self,
        node_id: NodeId,
        layout_title: Option<String>,
    ) -> Result<NodeId, DockError> {
        let layout_title = layout_title.filter(|t| !t.trim().is_empty());
        let (key, title) = match self.nodes.get(&node_id).map(|n| &n.kind) {
            Some(NodeKind::Pane { item }) if layout_title.is_none() => (TabKey::Item(*item), None),
            Some(NodeKind::Pane { .. }) => (TabKey::Layout(node_id), layout_title),
            Some(kind @ (NodeKind::Split { .. } | NodeKind::Grid { .. })) => {
                let title = layout_title.or_else(|| {
                    self.has_bare_pane_outside_tabs(node_id)
                        .then(|| default_layout_title(kind).to_owned())
                });
                if title.is_none() {
                    return Ok(node_id);
                }
                (TabKey::Layout(node_id), title)
            }
            _ => return Ok(node_id),
        };
        let tabs_id = self.wrap_tab(key, title)?;
        if matches!(key, TabKey::Item(_)) {
            self.nodes.remove(&node_id);
        }
        Ok(tabs_id)
    }

    /// Creates a one-tab container around a detached item or layout tab.
    pub(crate) fn wrap_tab(
        &mut self,
        key: TabKey,
        title: Option<String>,
    ) -> Result<NodeId, DockError> {
        let tabs_id = self.alloc_node_id()?;
        self.nodes.insert(
            tabs_id,
            Node {
                id: tabs_id,
                kind: NodeKind::Tabs {
                    children: vec![TabEntry {
                        key,
                        layout_title: title,
                        pinned: false,
                    }],
                    selected: 0,
                    mru: vec![key],
                    central: false,
                },
            },
        );
        Ok(tabs_id)
    }

    fn node_to_tab_entries(
        &mut self,
        node_id: NodeId,
        layout_title: Option<String>,
        merge_tabs_children: bool,
    ) -> Vec<TabEntry> {
        let Some(kind) = self.nodes.get(&node_id).map(|n| n.kind.clone()) else {
            return Vec::new();
        };
        let layout_title = layout_title.filter(|t| !t.trim().is_empty());
        match kind {
            NodeKind::Pane { item } if layout_title.is_none() => {
                self.nodes.remove(&node_id);
                vec![TabEntry {
                    key: TabKey::Item(item),
                    layout_title: None,
                    pinned: false,
                }]
            }
            NodeKind::Tabs { mut children, .. } if merge_tabs_children => {
                self.nodes.remove(&node_id);
                for entry in &mut children {
                    entry.pinned = false;
                }
                children
            }
            NodeKind::Pane { .. }
            | NodeKind::Tabs { .. }
            | NodeKind::Split { .. }
            | NodeKind::Grid { .. } => {
                let fallback = default_layout_title(&kind);
                let title = layout_title.unwrap_or_else(|| fallback.to_owned());
                vec![TabEntry {
                    key: TabKey::Layout(node_id),
                    layout_title: Some(title),
                    pinned: false,
                }]
            }
        }
    }
}

fn default_layout_title(kind: &NodeKind) -> &'static str {
    match kind {
        NodeKind::Split { .. } => "Split",
        NodeKind::Grid { .. } => "Grid",
        NodeKind::Tabs { .. } => "Tabs",
        NodeKind::Pane { .. } => "Pane",
    }
}
