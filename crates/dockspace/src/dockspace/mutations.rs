//! Semantic edits to tabs, items, nodes, edge docks, and zoom.

use std::collections::BTreeSet;

use super::{Dockspace, RevisionChanges};
use crate::error::DockError;
use crate::events::{DockEffect, DockEvent};
use crate::geometry::{DockSide, DropZone};
use crate::ids::{ItemId, NodeId, RootId, SurfaceId, TabKey};
use crate::interaction::{DragSource, can_split_root, collect_source_items};
use crate::model::{DockNode, EdgeDockMode, EdgeDockSpec, ZoomTarget};
#[cfg(doc)]
use crate::policy::DockPolicy;
use crate::resize::{ActiveResize, ActiveResizeTarget};
use crate::tree::{EdgeDock, NodeKind, Root, WorkspaceTree};

fn effective_active_tabs(
    tree: &WorkspaceTree,
) -> impl Iterator<Item = (NodeId, Option<TabKey>)> + '_ {
    tree.nodes
        .iter()
        .filter_map(|(&id, node)| match &node.kind {
            NodeKind::Tabs {
                children, selected, ..
            } => Some((id, tree.active_tab_key(children, *selected))),
            _ => None,
        })
}

impl Dockspace {
    /// Selects a direct tab inside `tabs_node` and emits [`DockEffect::FocusItem`] for its
    /// active item so clicking tabs cleanly transfers keyboard focus.
    pub fn select_tab(&mut self, tabs_node: NodeId, key: TabKey) -> Result<bool, DockError> {
        self.select_tab_internal(tabs_node, key, true)
    }

    /// Moves selection by `delta` visible tabs, wrapping in either direction.
    /// Returns the selected tab, or `None` when the container has no visible members.
    pub fn cycle_tab(
        &mut self,
        tabs_node: NodeId,
        delta: isize,
    ) -> Result<Option<TabKey>, DockError> {
        let node = self
            .tree
            .nodes
            .get(&tabs_node)
            .ok_or(DockError::UnknownNode(tabs_node))?;
        let NodeKind::Tabs {
            children, selected, ..
        } = &node.kind
        else {
            return Err(DockError::InvalidLayout(
                "target node is not a Tabs container",
            ));
        };
        let visible: Vec<_> = children
            .iter()
            .map(|entry| entry.key)
            .filter(|&key| self.tree.is_tab_key_visible(key))
            .collect();
        if visible.is_empty() {
            return Ok(None);
        }
        let current = self.tree.active_tab_key(children, *selected);
        let index = visible
            .iter()
            .position(|&key| Some(key) == current)
            .unwrap_or(0);
        let offset = delta
            .rem_euclid(visible.len().cast_signed())
            .cast_unsigned();
        let key = visible[(index + offset) % visible.len()];
        if Some(key) != current {
            self.select_tab(tabs_node, key)?;
        }
        Ok(Some(key))
    }

    pub(super) fn select_tab_internal(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        emit_focus: bool,
    ) -> Result<bool, DockError> {
        let changed = self.tree.select_tab(tabs_node, key)?;
        if changed && let Some((surface, _)) = self.tree.find_surface_and_root_of_node(tabs_node) {
            self.cancel_inactive_tree_resize(surface);
            if self
                .zoomed(surface)
                .is_some_and(|target| !self.zoom_target_permitted(surface, target))
            {
                self.clear_zoom(surface);
            } else {
                // A dwell activates the contents below an accepted gap, so the pointer can
                // still be over the same header after the transition.
                self.revalidate_drag_targets(surface, (!emit_focus).then_some(tabs_node));
            }
        }
        if emit_focus && let Some(item) = self.active_tab_item(key) {
            self.request_focus_if_active(item);
        }
        if changed {
            self.events.push(DockEvent::TabSelected {
                node: tabs_node,
                tab: key,
            });
            self.bump_revalidated_revision(RevisionChanges::GEOMETRY | RevisionChanges::DURABLE);
        }
        Ok(changed)
    }

    fn active_tab_item(&self, key: TabKey) -> Option<ItemId> {
        match key {
            TabKey::Item(item) => Some(item),
            TabKey::Layout(sub) => self
                .tree
                .visit_active_node(sub, &mut std::ops::ControlFlow::Break)
                .break_value(),
        }
    }

    /// Atomically activates every enclosing layout tab (and opens any collapsed edge dock) for `item`.
    /// Exits zoom on the owning surface when it excludes `item`.
    pub fn activate_item(&mut self, item: ItemId) -> Result<bool, DockError> {
        self.tree
            .item_generation(item)
            .ok_or(DockError::UnknownItem(item))?;
        if self.tree.is_item_hidden(item) {
            return Err(DockError::ItemHidden(item));
        }
        let pre_loc = self
            .tree
            .item_location(item)
            .ok_or(DockError::UnknownItem(item))?;
        let opens_closed_drawer = self.tree.surfaces[&pre_loc.surface]
            .edge_docks
            .values()
            .any(|dock| dock.root == pre_loc.root && !dock.open);
        if opens_closed_drawer {
            self.cancel_resize_on_surface(pre_loc.surface);
        } else if let Some(ActiveResize::EdgeDock { surface, side, .. }) = &self.active_resize
            && pre_loc.surface == *surface
            && self.tree.surfaces[surface]
                .edge_docks
                .get(side)
                .is_some_and(|dock| dock.root == pre_loc.root)
        {
            self.cancel_resize();
        }
        let tree_changed = self.tree.activate_item(item)?;
        let loc = self
            .tree
            .item_location(item)
            .ok_or(DockError::UnknownItem(item))?;
        if tree_changed {
            self.cancel_inactive_tree_resize(loc.surface);
        }
        let zoom_cleared = (!loc.active
            || self
                .zoomed(loc.surface)
                .is_some_and(|t| !self.zoom_target_permitted(loc.surface, t)))
            && self.clear_zoom(loc.surface);
        let changed = tree_changed || zoom_cleared;
        if changed {
            self.discard_drop_target(loc.surface);
            self.events.push(DockEvent::ItemActivated { item });
            self.bump_revalidated_revision(
                RevisionChanges::GEOMETRY
                    | if tree_changed {
                        RevisionChanges::DURABLE
                    } else {
                        RevisionChanges::NONE
                    },
            );
        }
        self.request_focus_if_active(item);
        Ok(changed)
    }

    fn request_focus_if_active(&mut self, item: ItemId) {
        if let Some(loc) = self.tree.item_location(item)
            && loc.visible
            && loc.active
        {
            self.effects.push(DockEffect::FocusItem {
                surface: loc.surface,
                item,
            });
        }
    }

    /// Reveals a hidden item, activates its enclosing tabs or edge dock, and requests focus.
    /// Returns whether visibility, selection, the open state of a drawer, or zoom changed.
    pub fn reveal_and_activate_item(&mut self, item: ItemId) -> Result<bool, DockError> {
        self.try_transaction(|staged| {
            let revealed = staged.set_item_visibility(item, true)?;
            Ok(staged.activate_item(item)? || revealed)
        })
    }

    /// Reveals and activates `item` and zooms it on its owning surface in one transaction.
    pub fn reveal_and_zoom_item(&mut self, item: ItemId) -> Result<(), DockError> {
        self.try_transaction(|staged| {
            staged.validate_item_zoom(item)?;
            let surface = staged
                .item_location(item)
                .ok_or(DockError::UnknownItem(item))?
                .surface;
            staged.set_item_visibility(item, true)?;
            staged.activate_item(item)?;
            staged.zoom(surface, ZoomTarget::Item(item))
        })
    }

    /// Reorders a direct tab inside `tabs_node` to `new_index`.
    pub fn reorder_tab(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        new_index: usize,
    ) -> Result<bool, DockError> {
        self.can_drag(DragSource::Tab {
            tabs: tabs_node,
            key,
        })?;
        let mut staged = self.committed_tree_clone();
        let reordered = staged.reorder_tab(tabs_node, key, new_index)?;
        if reordered {
            let changes = self.commit_structural_tree(staged);
            self.bump_revision(changes);
        }
        Ok(reordered)
    }

    /// Sets whether a direct tab in `tabs` is pinned at the leading edge of its container.
    ///
    /// Rejects with [`DockError::PolicyRejected`] when [`DockPolicy::locked`] is `true`.
    /// When the tab already has the requested pin state, this is an idempotent no-op with
    /// zero revision changes and zero emitted events.
    pub fn set_tab_pinned(
        &mut self,
        tabs: NodeId,
        key: TabKey,
        pinned: bool,
    ) -> Result<(), DockError> {
        self.detach_aborted_transaction();
        let Some(node) = self.tree.nodes.get(&tabs) else {
            return Err(DockError::UnknownNode(tabs));
        };
        let NodeKind::Tabs { children, .. } = &node.kind else {
            return Err(DockError::InvalidLayout(
                "target node is not a Tabs container",
            ));
        };
        if !children.iter().any(|entry| entry.key == key) {
            return Err(DockError::InvalidLayout(
                "tab key not found in Tabs container",
            ));
        }
        let surface = self.surface_of_node(tabs)?;
        self.tree.persistent_surface(surface)?;
        if self.policy.locked {
            return Err(DockError::PolicyRejected("workspace is locked"));
        }
        let visible = self.tree.is_tab_key_visible(key);
        if !self.tree.set_tab_pinned(tabs, key, pinned)? {
            return Ok(());
        }
        self.cancel_inactive_tree_resize(surface);
        let zoom_cleared = self
            .zoomed(surface)
            .is_some_and(|target| !self.zoom_target_permitted(surface, target))
            && self.clear_zoom(surface);
        self.close.discard_stale(&self.tree, &self.policy);
        self.discard_drop_target(surface);
        let changes = if visible || zoom_cleared {
            RevisionChanges::GEOMETRY | RevisionChanges::DURABLE
        } else {
            RevisionChanges::DURABLE
        };
        self.events.push(DockEvent::TabPinnedChanged {
            node: tabs,
            tab: key,
            pinned,
        });
        self.bump_revalidated_revision(changes);
        Ok(())
    }

    /// Pins a direct tab at the leading edge of `tabs`.
    pub fn pin_tab(&mut self, tabs: NodeId, key: TabKey) -> Result<(), DockError> {
        self.set_tab_pinned(tabs, key, true)
    }

    /// Unpins a direct tab in `tabs`.
    pub fn unpin_tab(&mut self, tabs: NodeId, key: TabKey) -> Result<(), DockError> {
        self.set_tab_pinned(tabs, key, false)
    }

    /// Checks whether a visible tab can be split from a container with at least two visible tabs.
    pub fn can_split_tab(&self, tabs_node: NodeId, key: TabKey) -> Result<(), DockError> {
        self.validate_tab_split(tabs_node, key).map(|_| ())
    }

    /// Moves a tab beside its current container in the given split direction and requests focus.
    /// Both containers stay in the same root. Invalid moves leave the workspace untouched.
    /// If the source container or one of its descendants was zoomed, the same edit exits zoom
    /// to reveal the new split.
    pub fn split_tab(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        zone: DropZone,
    ) -> Result<bool, DockError> {
        if zone == DropZone::Center {
            return Err(DockError::InvalidMove(
                "splitting a tab requires a directional drop zone",
            ));
        }
        let surface = self.validate_tab_split(tabs_node, key)?;
        let source = DragSource::Tab {
            tabs: tabs_node,
            key,
        };
        let focus_item = self.active_tab_item(key);
        let staged = self.stage_source_move_into_node(source, tabs_node, zone, None, true)?;
        let zoomed_node = match self.zoomed(surface) {
            Some(ZoomTarget::Node(node)) => Some(node),
            Some(ZoomTarget::Item(item)) => self.item_location(item).map(|loc| loc.node),
            _ => None,
        };
        let changes =
            if zoomed_node.is_some_and(|node| self.tree.node_contains_node(tabs_node, node)) {
                self.commit_dock_edit_revealing_payload(staged, surface, focus_item.as_slice())?
            } else {
                self.commit_structural_edit(staged)?
            };
        self.bump_revision(changes);
        if let Some(item) = focus_item {
            self.effects.push(DockEffect::FocusItem { surface, item });
        }
        Ok(true)
    }

    /// Inserts a brand-new `item` at `zone` in an existing target node, or at `tab_index` in `Tabs`.
    /// A center insertion into a grid adds a new tabbed cell if the grid has room.
    pub fn add_item(
        &mut self,
        item: ItemId,
        target_node: NodeId,
        zone: DropZone,
        tab_index: Option<usize>,
    ) -> Result<(), DockError> {
        let (mut staged, pane_node) = self.stage_item_insertion(item, DockNode::pane(item))?;
        staged.dock_node_into_target(pane_node, None, target_node, zone, tab_index, true, true)?;
        let changes = self.commit_structural_edit(staged)?;
        self.bump_revision(changes);
        Ok(())
    }

    /// Inserts a brand-new `item` along a root's outer edge (`side`).
    pub fn add_item_at_root_edge(
        &mut self,
        item: ItemId,
        root: RootId,
        side: DockSide,
    ) -> Result<(), DockError> {
        let (mut staged, pane_node) = self.stage_item_insertion(item, DockNode::pane(item))?;
        staged.dock_node_at_root_edge(pane_node, None, root, side, true)?;
        let changes = self.commit_structural_edit(staged)?;
        self.bump_revision(changes);
        Ok(())
    }

    /// Programmatically removes `item` immediately (bypassing interactive close confirmation),
    /// returning `Ok(false)` when `item` is not present.
    pub fn remove_item(&mut self, item: ItemId) -> Result<bool, DockError> {
        if self.tree.item_location(item).is_none() {
            return Ok(false);
        }
        self.execute_close(&[item])?;
        Ok(true)
    }

    /// Programmatically removes a set of application-owned items in one structural edit.
    ///
    /// Like [`Self::remove_item`], this intentionally bypasses interactive close confirmation.
    /// Absent items and duplicates are skipped while preserving first-seen input order.
    /// Removing all items of a fixed-grid row or column compacts the remaining grid tracks once,
    /// matching `UnknownKeyPolicy::Prune` restoration.
    pub fn remove_items(
        &mut self,
        items: impl IntoIterator<Item = ItemId>,
    ) -> Result<Vec<ItemId>, DockError> {
        let mut seen = std::collections::HashSet::new();
        let present: Vec<_> = items
            .into_iter()
            .filter(|&id| self.tree.item_generation(id).is_some() && seen.insert(id))
            .collect();
        self.execute_close(&present)
    }

    /// Atomically swaps the positions of two non-overlapping nodes `a` and `b` in place,
    /// preserving weights, containers, and panel identities (ideal for Pair side-swap).
    pub fn swap_nodes(&mut self, a: NodeId, b: NodeId) -> Result<(), DockError> {
        self.validate_docking()?;
        let location_a = self
            .tree
            .find_surface_and_root_of_node(a)
            .ok_or(DockError::UnknownNode(a))?;
        let location_b = self
            .tree
            .find_surface_and_root_of_node(b)
            .ok_or(DockError::UnknownNode(b))?;
        let group_a = self.items_in_node(a);
        let group_b = self.items_in_node(b);
        if group_a.is_empty()
            || group_b.is_empty()
            || !group_a
                .iter()
                .chain(&group_b)
                .all(|&item| self.policy.can_drag_item(item))
        {
            return Err(DockError::PolicyRejected("item is not draggable"));
        }
        if (location_a != location_b || self.tree.parent_node(a) != self.tree.parent_node(b))
            && !self.policy.can_dock_item_groups(&group_a, &group_b)
        {
            return Err(DockError::PolicyRejected(
                "docking class affinity forbids swapping these nodes",
            ));
        }
        if a == b {
            return Ok(());
        }
        let mut staged = self.committed_tree_clone();
        staged.swap_nodes(a, b)?;
        let changes = self.commit_structural_edit(staged)?;
        self.bump_revision(changes);
        Ok(())
    }

    /// Moves an existing `source` to an outer edge (`side`) of `target_root` atomically.
    pub fn dock_source_at_root_edge(
        &mut self,
        source: DragSource,
        target_root: RootId,
        side: DockSide,
    ) -> Result<(), DockError> {
        self.can_drag(source)?;
        if !self.policy.allow_split {
            return Err(DockError::PolicyRejected("splitting is disabled"));
        }
        if !self.tree.roots.contains_key(&target_root) {
            return Err(DockError::UnknownRoot(target_root));
        }
        if !can_split_root(&self.tree, &self.policy, target_root) {
            return Err(DockError::PolicyRejected("policy forbids split drop"));
        }
        self.validate_root_class_affinity(source, target_root)?;
        let mut staged = self.committed_tree_clone();
        let (payload_node, title) = Self::detach_drag_source_from(&mut staged, source)?;
        let wrap_pane = !matches!(source, DragSource::Pane(_));
        staged.dock_node_at_root_edge(payload_node, title, target_root, side, wrap_pane)?;
        let exit_zoom = staged
            .surfaces
            .values()
            .find(|surface| {
                surface.zoomed.is_some_and(|target| {
                    target != ZoomTarget::Root(target_root)
                        || !self.zoom_target_permitted_in(&staged, surface.id, target)
                }) && WorkspaceTree::surface_roots(surface).any(|root| root == target_root)
            })
            .map(|surface| surface.id);
        let changes = if let Some(surface) = exit_zoom {
            let moved_items = collect_source_items(&self.tree, source);
            self.commit_dock_edit_revealing_payload(staged, surface, &moved_items)?
        } else {
            self.commit_structural_edit(staged)?
        };
        self.bump_revision(changes);
        Ok(())
    }

    /// Inserts a brand-new `item` as the main central `Tabs` root of an empty `surface`
    /// (`main_root == None`), returning the newly created `Tabs` container [`NodeId`].
    ///
    /// Fails with [`DockError::DuplicateItem`] if `item` already exists, [`DockError::UnknownSurface`]
    /// if `surface` is not a persistent surface, or [`DockError::InvalidMove`] if `surface` already
    /// has a main root.
    pub fn add_item_to_empty_surface(
        &mut self,
        item: ItemId,
        surface: SurfaceId,
    ) -> Result<NodeId, DockError> {
        let (mut staged, tabs_id) =
            self.stage_item_insertion(item, DockNode::central_tabs([item]))?;
        if staged.persistent_surface(surface)?.main_root.is_some() {
            return Err(DockError::InvalidMove(
                "surface already has a main root; use add_item targeting an existing node",
            ));
        }
        staged.install_main_root(surface, tabs_id, None)?;
        let changes = self.commit_structural_edit(staged)?;
        self.effects.push(DockEffect::FocusItem { surface, item });
        self.bump_revision(changes);
        Ok(tabs_id)
    }

    /// Shows or hides `item` without removing its layout slot or split weights.
    ///
    /// Like [`Self::add_item`] and [`Self::remove_item`], this is a host-level lifecycle operation
    /// (for example hot plugin toggling or revocation) and remains permitted when [`DockPolicy::locked`]
    /// disables user dragging/resizing.
    /// Setting visibility explicitly replaces any temporary hide from document restoration.
    /// Returns `true` when effective visibility or its persisted intent changes.
    pub fn set_item_visibility(&mut self, item: ItemId, visible: bool) -> Result<bool, DockError> {
        self.detach_aborted_transaction();
        let loc = self
            .tree
            .item_location(item)
            .ok_or(DockError::UnknownItem(item))?;
        let visibility_changed = loc.visible != visible;
        if !visibility_changed && !self.tree.placeholder_hidden_items.contains(&item) {
            return Ok(false);
        }
        self.cancel_resize();
        // A hidden selection may fall back to a different MRU tab during normalization.
        let previous_tabs =
            (!visibility_changed).then(|| effective_active_tabs(&self.tree).collect::<Vec<_>>());
        self.tree.placeholder_hidden_items.remove(&item);
        if visible {
            self.tree.hidden_items.remove(&item);
        } else {
            self.tree.hidden_items.insert(item);
        }
        let report = self.tree.normalize()?;
        let retired_floatings = !report.retired_floatings.is_empty();
        let normalize_affected_geometry = (self
            .zoomed(loc.surface)
            .is_some_and(|t| !self.zoom_target_permitted(loc.surface, t))
            && self.clear_zoom(loc.surface))
            || retired_floatings
            || !report.unzoomed_surfaces.is_empty()
            || !report.retired_surfaces.is_empty();
        let mut changes = RevisionChanges::DURABLE;
        let selection_changed =
            previous_tabs.is_some_and(|previous| effective_active_tabs(&self.tree).ne(previous));
        if visibility_changed || normalize_affected_geometry || selection_changed {
            changes = changes | RevisionChanges::GEOMETRY;
        }
        if retired_floatings {
            changes = changes | RevisionChanges::Z_ORDER;
        }
        self.close.discard_stale(&self.tree, &self.policy);
        self.emit_normalize_report(report);
        self.discard_drop_target(loc.surface);
        if !visible
            && self.active_drag.as_ref().is_some_and(|drag| {
                collect_source_items(&self.tree, drag.source)
                    .into_iter()
                    .all(|item| self.tree.is_item_hidden(item))
            })
        {
            self.cancel_drag();
        }
        if visibility_changed {
            self.events
                .push(DockEvent::ItemVisibilityChanged { item, visible });
        }
        self.bump_revalidated_revision(changes);
        Ok(true)
    }

    /// Installs or replaces a collapsible edge dock on `surface`, validating limits and root ID uniqueness atomically.
    pub fn set_edge_dock(
        &mut self,
        surface: SurfaceId,
        spec: EdgeDockSpec,
    ) -> Result<(), DockError> {
        self.tree.persistent_surface(surface)?;
        spec.validate()?;
        let clamped_size = spec.clamped_size();

        let prev_root = self
            .tree
            .surfaces
            .get(&surface)
            .and_then(|s| s.edge_docks.get(&spec.side))
            .map(|d| d.root);

        // Forbid colliding with any existing root ID other than the edge dock being replaced on this exact side.
        if self.tree.roots.contains_key(&spec.root.id) && prev_root != Some(spec.root.id) {
            return Err(DockError::DuplicateRoot(spec.root.id));
        }

        let mut staged = self.committed_tree_clone();
        let mut seen: BTreeSet<ItemId> = staged.all_items().into_iter().collect();
        if let Some(old_rid) = prev_root
            && let Some(root) = staged.roots.get(&old_rid)
        {
            let mut old_items = Vec::new();
            staged.collect_node_items(root.node, &mut old_items);
            for i in old_items {
                seen.remove(&i);
            }
        }
        let new_node = staged.insert_node_decl(spec.root.node, &mut seen)?;
        let root_id = spec.root.id;
        staged.reserve_id(root_id.get());

        // Retire old edge dock root if replaced by a different RootId.
        if let Some(old_rid) = prev_root
            && old_rid != root_id
        {
            staged.roots.remove(&old_rid);
        }

        staged.roots.insert(
            root_id,
            Root {
                id: root_id,
                node: new_node,
                allocation: spec.root.allocation,
                title: spec.root.title,
            },
        );
        if let Some(surf) = staged.surfaces.get_mut(&surface) {
            surf.edge_docks.insert(
                spec.side,
                EdgeDock {
                    mode: spec.mode,
                    allow_mode_change: spec.allow_mode_change,
                    side: spec.side,
                    root: root_id,
                    open: spec.open,
                    collapsible: spec.collapsible,
                    size: clamped_size,
                    min_size: spec.min_size,
                    max_size: spec.max_size,
                    collapsed_strip_extent: spec.collapsed_strip_extent,
                    auto_collapse_below_main_min: spec.auto_collapse_below_main_min,
                },
            );
        }
        let changes = self.commit_structural_edit(staged)?;
        self.bump_revision(changes);
        Ok(())
    }

    /// Returns the current presentation for an existing drawer.
    pub fn edge_dock_mode(&self, surface: SurfaceId, side: DockSide) -> Option<EdgeDockMode> {
        Some(
            self.tree
                .surfaces
                .get(&surface)?
                .edge_docks
                .get(&side)?
                .mode,
        )
    }

    /// Returns whether the drawer can switch between docked and island modes.
    #[must_use]
    pub fn can_change_edge_dock_mode(&self, surface: SurfaceId, side: DockSide) -> bool {
        self.tree
            .persistent_surface(surface)
            .ok()
            .and_then(|surface| surface.edge_docks.get(&side))
            .is_some_and(|dock| dock.can_change_mode(&self.policy))
    }

    /// Changes a drawer's presentation and invalidates gestures tied to the old geometry.
    pub fn set_edge_dock_mode(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        mode: EdgeDockMode,
    ) -> Result<bool, DockError> {
        let dock = self
            .tree
            .persistent_surface(surface)?
            .edge_docks
            .get(&side)
            .ok_or(DockError::InvalidLayout("edge dock not present"))?;
        if dock.mode == mode {
            return Ok(false);
        }
        if !dock.can_change_mode(&self.policy) {
            return Err(DockError::PolicyRejected(
                "edge dock mode change is disabled",
            ));
        }
        if self
            .active_resize
            .as_ref()
            .is_some_and(|resize| resize.surface() == surface)
        {
            self.cancel_resize();
        }
        self.tree
            .surfaces
            .get_mut(&surface)
            .expect("validated surface")
            .edge_docks
            .get_mut(&side)
            .expect("validated drawer")
            .mode = mode;
        self.discard_drop_target(surface);
        self.events.push(DockEvent::EdgeDockModeChanged {
            surface,
            side,
            mode,
        });
        self.bump_revalidated_revision(RevisionChanges::GEOMETRY | RevisionChanges::DURABLE);
        Ok(true)
    }

    /// Switches between a reserved drawer and an island.
    pub fn toggle_edge_dock_mode(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
    ) -> Result<EdgeDockMode, DockError> {
        let mode = match self
            .tree
            .persistent_surface(surface)?
            .edge_docks
            .get(&side)
            .ok_or(DockError::InvalidLayout("edge dock not present"))?
            .mode
        {
            EdgeDockMode::Docked => EdgeDockMode::Island,
            EdgeDockMode::Island => EdgeDockMode::Docked,
        };
        self.set_edge_dock_mode(surface, side, mode)?;
        Ok(mode)
    }

    /// Toggles a collapsible edge dock and supersedes a resize of that dock.
    /// Returns its new open state.
    pub fn toggle_edge_dock(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
    ) -> Result<bool, DockError> {
        if !self.policy.allow_edge_dock_toggle {
            return Err(DockError::PolicyRejected("edge dock toggle is disabled"));
        }
        let dock = self
            .tree
            .persistent_surface(surface)?
            .edge_docks
            .get(&side)
            .ok_or(DockError::InvalidLayout("edge dock not present"))?;
        if dock.open && !dock.collapsible {
            return Ok(true);
        }
        let open = !dock.open;
        self.set_edge_dock_open(surface, side, open)?;
        Ok(open)
    }

    fn commit_edge_dock_open(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        open: bool,
    ) -> Result<(), DockError> {
        self.cancel_resize_on_surface(surface);
        let dock = self
            .tree
            .surfaces
            .get_mut(&surface)
            .and_then(|s| s.edge_docks.get_mut(&side))
            .ok_or(DockError::InvalidLayout("edge dock not present"))?;
        dock.open = open;
        self.discard_drop_target(surface);
        self.events.push(DockEvent::EdgeDockToggled {
            surface,
            side,
            open,
        });
        self.bump_revalidated_revision(RevisionChanges::GEOMETRY | RevisionChanges::DURABLE);
        Ok(())
    }

    /// Sets an edge dock's open state explicitly, returning `true` if the state changed.
    pub fn set_edge_dock_open(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        open: bool,
    ) -> Result<bool, DockError> {
        let dock = self
            .tree
            .persistent_surface(surface)?
            .edge_docks
            .get(&side)
            .ok_or(DockError::InvalidLayout("edge dock not present"))?;
        let resizing_from = match &self.active_resize {
            Some(ActiveResize::EdgeDock {
                surface: owner,
                side: edge,
                started_open,
                ..
            }) if (*owner, *edge) == (surface, side) => Some(*started_open),
            _ => None,
        };
        let committed_open = resizing_from.unwrap_or(dock.open);
        if committed_open == open {
            if resizing_from.is_some() {
                self.cancel_resize();
            }
            return Ok(false);
        }
        if !self.policy.allow_edge_dock_toggle {
            return Err(DockError::PolicyRejected("edge dock toggle is disabled"));
        }
        if !open && !dock.collapsible {
            return Ok(false);
        }
        self.commit_edge_dock_open(surface, side, open)?;
        Ok(true)
    }

    /// Sets an edge dock's open logical extent, superseding a resize of that dock.
    pub fn set_edge_dock_size(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        extent: f64,
    ) -> Result<(), DockError> {
        if !extent.is_finite() || extent < 0.0 {
            return Err(DockError::InvalidLayout(
                "edge dock size must be finite and non-negative",
            ));
        }
        let dock = self
            .tree
            .persistent_surface(surface)?
            .edge_docks
            .get(&side)
            .ok_or(DockError::InvalidLayout("edge dock not present"))?;
        let clamped = EdgeDockSpec::clamp_extent(extent, dock.min_size, dock.max_size);
        let committed_size = self.edge_dock_size(surface, side);
        if self.active_resize_target() == Some(ActiveResizeTarget::EdgeDock { surface, side }) {
            self.cancel_resize();
        }
        if committed_size == Some(clamped) {
            return Ok(());
        }
        self.cancel_resize_on_surface(surface);
        let dock = self
            .tree
            .surfaces
            .get_mut(&surface)
            .and_then(|s| s.edge_docks.get_mut(&side))
            .ok_or(DockError::InvalidLayout("edge dock not present"))?;
        dock.size = clamped;
        self.discard_drop_target(surface);
        self.bump_revalidated_revision(RevisionChanges::GEOMETRY | RevisionChanges::DURABLE);
        Ok(())
    }

    /// Checks whether `target` can be zoomed on `surface` under the current layout and policy.
    pub fn can_zoom(&self, surface: SurfaceId, target: ZoomTarget) -> Result<(), DockError> {
        self.validate_zoom_enabled()?;
        self.tree.persistent_surface(surface)?;
        if !self.tree.zoom_target_is_valid(surface, target) {
            return Err(DockError::InvalidLayout(
                "zoom target does not exist on surface",
            ));
        }
        let node = match target {
            ZoomTarget::Item(item) => return self.validate_item_zoom(item),
            ZoomTarget::Node(node) => node,
            ZoomTarget::Root(root) => {
                self.tree
                    .roots
                    .get(&root)
                    .ok_or(DockError::UnknownRoot(root))?
                    .node
            }
        };
        if !self.policy.can_zoom_node(&self.tree, node) {
            return Err(DockError::PolicyRejected("item policy forbids zoom"));
        }
        Ok(())
    }

    fn check_active_node_zoom(
        &self,
        node: NodeId,
        allow_item: &mut impl FnMut(ItemId) -> bool,
    ) -> Result<(), DockError> {
        let mut nonempty = false;
        let flow = self.tree.visit_active_node(node, &mut |item| {
            nonempty = true;
            if allow_item(item) {
                std::ops::ControlFlow::Continue(())
            } else {
                std::ops::ControlFlow::Break(())
            }
        });
        if !nonempty {
            return Err(DockError::InvalidLayout("zoom target has no open items"));
        }
        if flow.is_break() {
            return Err(DockError::PolicyRejected("host panel forbids zoom"));
        }
        Ok(())
    }

    /// Checks whether `target` can be zoomed on `surface` under both core policy and a host-level
    /// per-item `allow_item` predicate (zero allocations).
    ///
    /// - Evaluates the exact set of active visible items displayed when `target` is zoomed:
    ///   for every `Tabs` container (recursively across nested layout tabs), checks only the
    ///   currently active tab — never rejecting due to inactive sibling tabs. To check a specific
    ///   (possibly unselected) tab before [`Self::zoom_tab`], use [`Self::can_zoom_tab_with`].
    /// - Hidden items are skipped when evaluating `allow_item`, and a target with zero open active
    ///   items is rejected.
    pub fn can_zoom_with(
        &self,
        surface: SurfaceId,
        target: ZoomTarget,
        mut allow_item: impl FnMut(ItemId) -> bool,
    ) -> Result<(), DockError> {
        self.can_zoom(surface, target)?;
        let node = match target {
            ZoomTarget::Item(item) => {
                if !allow_item(item) {
                    return Err(DockError::PolicyRejected("host panel forbids zoom"));
                }
                return Ok(());
            }
            ZoomTarget::Node(node) => node,
            ZoomTarget::Root(root) => {
                self.tree
                    .roots
                    .get(&root)
                    .ok_or(DockError::UnknownRoot(root))?
                    .node
            }
        };
        self.check_active_node_zoom(node, &mut allow_item)
    }

    /// Checks whether a specific visible tab `key` inside `tabs` can be selected and zoomed on
    /// `surface` under the current layout and core policy (zero allocations).
    pub fn can_zoom_tab(
        &self,
        surface: SurfaceId,
        tabs: NodeId,
        key: TabKey,
    ) -> Result<(), DockError> {
        self.can_zoom_tab_with(surface, tabs, key, |_| true)
    }

    /// Checks whether a specific visible tab `key` inside `tabs` can be selected and zoomed on
    /// `surface` under both core policy and a host-level per-item `allow_item` predicate (zero
    /// allocations, skipping hidden items and inactive nested tabs).
    pub fn can_zoom_tab_with(
        &self,
        surface: SurfaceId,
        tabs: NodeId,
        key: TabKey,
        mut allow_item: impl FnMut(ItemId) -> bool,
    ) -> Result<(), DockError> {
        self.validate_zoom_enabled()?;
        self.tree.persistent_surface(surface)?;
        if self
            .tree
            .find_surface_and_root_of_node(tabs)
            .is_none_or(|(s, _)| s != surface)
        {
            return Err(DockError::InvalidLayout(
                "zoom target does not exist on surface",
            ));
        }
        let Some(NodeKind::Tabs { children, .. }) =
            self.tree.nodes.get(&tabs).map(|node| &node.kind)
        else {
            return Err(DockError::InvalidLayout("zoom target is not a tabs node"));
        };
        if !children.iter().any(|m| m.key == key) || !self.tree.is_tab_key_visible(key) {
            return Err(DockError::InvalidLayout(
                "tab key is not a visible member of tabs node",
            ));
        }
        match key {
            TabKey::Item(item) => {
                self.validate_item_zoom(item)?;
                if !allow_item(item) {
                    return Err(DockError::PolicyRejected("host panel forbids zoom"));
                }
                Ok(())
            }
            TabKey::Layout(sub) => {
                let mut has_items = false;
                let mut host_denied = false;
                let result = self.tree.visit_active_node(sub, &mut |item| {
                    has_items = true;
                    if !self.policy.can_zoom_item(item) {
                        return std::ops::ControlFlow::Break(());
                    }
                    host_denied = host_denied || !allow_item(item);
                    std::ops::ControlFlow::Continue(())
                });
                if !has_items {
                    return Err(DockError::InvalidLayout("zoom target has no open items"));
                }
                if result.is_break() {
                    return Err(DockError::PolicyRejected("item policy forbids zoom"));
                }
                if host_denied {
                    return Err(DockError::PolicyRejected("host panel forbids zoom"));
                }
                Ok(())
            }
        }
    }

    /// Atomically selects `key` (if it is not already selected) inside `tabs` and zooms
    /// [`ZoomTarget::Node`]`(tabs)` on `surface`.
    ///
    /// Validates the target before changing selection and
    /// coalesces the revision update into a single [`DockEvent::LayoutChanged`] when both
    /// selection and zoom change.
    pub fn zoom_tab(
        &mut self,
        surface: SurfaceId,
        tabs: NodeId,
        key: TabKey,
    ) -> Result<(), DockError> {
        self.detach_aborted_transaction();
        self.can_zoom_tab(surface, tabs, key)?;
        let tab_changed = self.tree.select_tab(tabs, key)?;
        let target = ZoomTarget::Node(tabs);
        let zoom_changed = self
            .tree
            .surfaces
            .get(&surface)
            .expect("validated surface")
            .zoomed
            != Some(target);
        if tab_changed || zoom_changed {
            self.cancel_resize_on_surface(surface);
            self.tree
                .surfaces
                .get_mut(&surface)
                .expect("validated surface")
                .zoomed = Some(target);
            self.discard_drop_target(surface);
            if tab_changed {
                self.events.push(DockEvent::TabSelected {
                    node: tabs,
                    tab: key,
                });
            }
            if zoom_changed {
                self.events.push(DockEvent::ZoomChanged {
                    surface,
                    target: Some(target),
                });
            }
            let changes = if tab_changed {
                RevisionChanges::GEOMETRY | RevisionChanges::DURABLE
            } else {
                RevisionChanges::GEOMETRY
            };
            self.bump_revalidated_revision(changes);
        }
        Ok(())
    }

    /// Returns whether `surface` currently has a zoom target that can be cleared.
    #[must_use]
    pub fn can_unzoom(&self, surface: SurfaceId) -> bool {
        self.tree
            .persistent_surface(surface)
            .is_ok_and(|s| s.zoomed.is_some())
    }

    /// Temporarily maximizes `target` across `surface`. Zoom is excluded from persistence.
    pub fn zoom(&mut self, surface: SurfaceId, target: ZoomTarget) -> Result<(), DockError> {
        self.can_zoom(surface, target)?;
        let already_zoomed = self
            .tree
            .surfaces
            .get(&surface)
            .ok_or(DockError::UnknownSurface(surface))?
            .zoomed
            == Some(target);
        if !already_zoomed {
            self.cancel_resize_on_surface(surface);
            self.tree
                .surfaces
                .get_mut(&surface)
                .ok_or(DockError::UnknownSurface(surface))?
                .zoomed = Some(target);
            self.discard_drop_target(surface);
            self.events.push(DockEvent::ZoomChanged {
                surface,
                target: Some(target),
            });
            self.bump_revalidated_revision(RevisionChanges::GEOMETRY);
        }
        Ok(())
    }

    /// Exits temporary zoom on `surface`.
    pub fn unzoom(&mut self, surface: SurfaceId) -> Result<bool, DockError> {
        self.tree.persistent_surface(surface)?;
        let changed = self.clear_zoom(surface);
        if changed {
            self.bump_revalidated_revision(RevisionChanges::GEOMETRY);
        }
        Ok(changed)
    }

    pub(super) fn zoom_target_permitted(&self, surface: SurfaceId, target: ZoomTarget) -> bool {
        self.zoom_target_permitted_in(&self.tree, surface, target)
    }

    pub(super) fn zoom_target_permitted_in(
        &self,
        tree: &WorkspaceTree,
        surface: SurfaceId,
        target: ZoomTarget,
    ) -> bool {
        // Disabling new zoom gestures does not revoke an existing zoom.
        tree.zoom_target_is_valid(surface, target)
            && match target {
                ZoomTarget::Item(item) => self.policy.item_zoomable(item),
                ZoomTarget::Node(node) => self.policy.node_zoomable(tree, node),
                ZoomTarget::Root(root) => tree
                    .roots
                    .get(&root)
                    .is_some_and(|r| self.policy.node_zoomable(tree, r.node)),
            }
    }

    pub(super) fn clear_zoom(&mut self, surface: SurfaceId) -> bool {
        let has_zoom = self
            .tree
            .surfaces
            .get(&surface)
            .is_some_and(|s| s.zoomed.is_some());
        if !has_zoom {
            return false;
        }
        self.cancel_resize_on_surface(surface);
        let changed = self
            .tree
            .surfaces
            .get_mut(&surface)
            .is_some_and(|s| s.zoomed.take().is_some());
        if changed {
            self.discard_drop_target(surface);
            self.events.push(DockEvent::ZoomChanged {
                surface,
                target: None,
            });
        }
        changed
    }

    /// Toggles zoom for `target` on `surface`.
    pub fn toggle_zoom(
        &mut self,
        surface: SurfaceId,
        target: ZoomTarget,
    ) -> Result<bool, DockError> {
        if self.zoomed(surface) == Some(target) {
            self.unzoom(surface)?;
            Ok(false)
        } else {
            self.zoom(surface, target)?;
            Ok(true)
        }
    }

    pub(super) fn commit_dock_edit_revealing_payload(
        &mut self,
        mut staged: WorkspaceTree,
        surface: SurfaceId,
        moved_items: &[ItemId],
    ) -> Result<RevisionChanges, DockError> {
        let unzoomed = staged
            .surfaces
            .get_mut(&surface)
            .is_some_and(|target| target.zoomed.take().is_some());
        let report = staged.normalize()?;
        let mut visible = None;
        for &item in moved_items {
            if let Some(loc) = staged.item_location(item) {
                if loc.active {
                    visible = None;
                    break;
                }
                if loc.visible && visible.is_none() {
                    visible = Some(item);
                }
            }
        }
        if let Some(item) = visible {
            staged.activate_item(item)?;
        }
        let changes = self.commit_structural_tree(staged);
        self.emit_normalize_report(report);
        if unzoomed {
            self.events.push(DockEvent::ZoomChanged {
                surface,
                target: None,
            });
        }
        Ok(changes)
    }

    pub(super) fn stage_item_insertion(
        &self,
        item: ItemId,
        node: DockNode,
    ) -> Result<(WorkspaceTree, NodeId), DockError> {
        if self.tree.item_location(item).is_some() {
            return Err(DockError::DuplicateItem(item));
        }
        let mut staged = self.committed_tree_clone();
        let node = staged.insert_node_decl(node, &mut BTreeSet::new())?;
        Ok((staged, node))
    }

    fn validate_zoom_enabled(&self) -> Result<(), DockError> {
        if !self.policy.allow_zoom {
            return Err(DockError::PolicyRejected("zoom is disabled"));
        }
        Ok(())
    }

    fn validate_item_zoom(&self, item: ItemId) -> Result<(), DockError> {
        self.validate_zoom_enabled()?;
        if !self.policy.can_zoom_item(item) {
            return Err(DockError::PolicyRejected("item policy forbids zoom"));
        }
        Ok(())
    }

    fn validate_tab_split(&self, tabs_node: NodeId, key: TabKey) -> Result<SurfaceId, DockError> {
        let source = DragSource::Tab {
            tabs: tabs_node,
            key,
        };
        let surface = self.validate_drag_source(source)?;
        let NodeKind::Tabs { children, .. } = &self.tree.nodes[&tabs_node].kind else {
            return Err(DockError::UnknownNode(tabs_node));
        };
        if !self.tree.is_tab_key_visible(key) {
            return Err(DockError::InvalidMove("cannot split a hidden tab"));
        }
        if children
            .iter()
            .filter(|entry| self.tree.is_tab_key_visible(entry.key))
            .take(2)
            .count()
            < 2
        {
            return Err(DockError::InvalidMove(
                "splitting requires at least two visible tabs",
            ));
        }
        self.validate_class_affinity(source, tabs_node)?;
        self.validate_split_drop(tabs_node)?;
        Ok(surface)
    }
}
