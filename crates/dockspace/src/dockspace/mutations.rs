//! Semantic edits to tabs, items, nodes, edge docks, and zoom.

use std::collections::BTreeSet;

use super::Dockspace;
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
            if self
                .zoomed(surface)
                .is_some_and(|target| !self.tree.zoom_target_is_valid(surface, target))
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
            self.bump_revalidated_layout_version();
        }
        Ok(changed)
    }

    fn active_tab_item(&self, key: TabKey) -> Option<ItemId> {
        match key {
            TabKey::Item(item) => Some(item),
            TabKey::Layout(sub) => {
                let mut active = Vec::new();
                self.tree.collect_active_node_items(sub, &mut active);
                active.into_iter().next()
            }
        }
    }

    /// Atomically activates every enclosing layout tab (and opens any collapsed edge dock) for `item`.
    /// Exits zoom on the owning surface when it excludes `item`.
    pub fn activate_item(&mut self, item: ItemId) -> Result<bool, DockError> {
        let mut changed = self.tree.activate_item(item)?;
        if let Some(loc) = self.tree.item_location(item) {
            if !loc.active {
                changed |= self.clear_zoom(loc.surface);
            }
            if changed {
                self.discard_drop_target(loc.surface);
            }
        }
        self.request_focus_if_active(item);
        if changed {
            self.events.push(DockEvent::ItemActivated { item });
            self.bump_layout_version();
        }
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
        let changed = staged.reorder_tab(tabs_node, key, new_index)?;
        if changed {
            self.commit_tree(staged);
            self.bump_layout_version();
        }
        Ok(changed)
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
        if zoomed_node.is_some_and(|node| self.tree.node_contains_node(tabs_node, node)) {
            self.commit_dock_edit_revealing_payload(staged, surface, focus_item.as_slice())?;
        } else {
            self.commit_structural_edit(staged)?;
        }
        self.bump_layout_version();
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
        self.commit_structural_edit(staged)?;
        self.bump_layout_version();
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
        self.commit_structural_edit(staged)?;
        self.bump_layout_version();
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
        self.commit_structural_edit(staged)?;
        self.bump_layout_version();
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
                surface
                    .zoomed
                    .is_some_and(|target| target != ZoomTarget::Root(target_root))
                    && WorkspaceTree::surface_roots(surface).any(|root| root == target_root)
            })
            .map(|surface| surface.id);
        if let Some(surface) = exit_zoom {
            let moved_items = collect_source_items(&self.tree, source);
            self.commit_dock_edit_revealing_payload(staged, surface, &moved_items)?;
        } else {
            self.commit_structural_edit(staged)?;
        }
        self.bump_layout_version();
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
        self.commit_structural_edit(staged)?;
        self.effects.push(DockEffect::FocusItem { surface, item });
        self.bump_layout_version();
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
        let loc = self
            .tree
            .item_location(item)
            .ok_or(DockError::UnknownItem(item))?;
        if loc.visible == visible && !self.tree.placeholder_hidden_items.contains(&item) {
            return Ok(false);
        }
        self.cancel_resize();
        self.tree.placeholder_hidden_items.remove(&item);
        if visible {
            self.tree.hidden_items.remove(&item);
        } else {
            self.tree.hidden_items.insert(item);
        }
        let report = self.tree.normalize()?;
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
        if loc.visible != visible {
            self.events
                .push(DockEvent::ItemVisibilityChanged { item, visible });
        }
        self.bump_revalidated_layout_version();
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
                    size: spec.size.max(spec.min_size),
                    min_size: spec.min_size,
                    max_size: spec.max_size,
                    collapsed_strip_extent: spec.collapsed_strip_extent,
                    auto_collapse_below_main_min: spec.auto_collapse_below_main_min,
                },
            );
        }
        self.commit_structural_edit(staged)?;
        self.bump_layout_version();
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
        self.bump_revalidated_layout_version();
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
        self.commit_edge_dock_open(surface, side, open)?;
        Ok(open)
    }

    fn commit_edge_dock_open(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        open: bool,
    ) -> Result<(), DockError> {
        if self.active_resize_target() == Some(ActiveResizeTarget::EdgeDock { surface, side }) {
            self.cancel_resize();
        }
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
        self.bump_revalidated_layout_version();
        Ok(())
    }

    /// Sets an edge dock's open state explicitly, returning `true` if the state changed.
    pub fn set_edge_dock_open(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        open: bool,
    ) -> Result<bool, DockError> {
        let surf = self.tree.persistent_surface(surface)?;
        let current = surf
            .edge_docks
            .get(&side)
            .ok_or(DockError::InvalidLayout("edge dock not present"))?
            .open;
        if current == open {
            // The explicit state can match the resize preview while changing the committed state.
            if !matches!(self.active_resize, Some(ActiveResize::EdgeDock {
                surface: resizing_surface, side: resizing_side, started_open, ..
            }) if (resizing_surface, resizing_side) == (surface, side) && started_open != open)
            {
                return Ok(false);
            }
            if !self.policy.allow_edge_dock_toggle {
                return Err(DockError::PolicyRejected("edge dock toggle is disabled"));
            }
            self.commit_edge_dock_open(surface, side, open)?;
            return Ok(true);
        }
        let next = self.toggle_edge_dock(surface, side)?;
        Ok(next != current)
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
        let clamped = dock.max_size.map_or(extent.max(dock.min_size), |m| {
            extent.clamp(dock.min_size, m)
        });
        if self.active_resize_target() == Some(ActiveResizeTarget::EdgeDock { surface, side }) {
            self.cancel_resize();
        }
        let dock = self
            .tree
            .surfaces
            .get_mut(&surface)
            .and_then(|s| s.edge_docks.get_mut(&side))
            .ok_or(DockError::InvalidLayout("edge dock not present"))?;
        dock.size = clamped;
        self.discard_drop_target(surface);
        self.bump_revalidated_layout_version();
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
        let surf = self
            .tree
            .surfaces
            .get_mut(&surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        if surf.zoomed != Some(target) {
            surf.zoomed = Some(target);
            self.discard_drop_target(surface);
            self.events.push(DockEvent::ZoomChanged {
                surface,
                target: Some(target),
            });
            self.bump_revalidated_layout_version();
        }
        Ok(())
    }

    /// Exits temporary zoom on `surface`.
    pub fn unzoom(&mut self, surface: SurfaceId) -> Result<bool, DockError> {
        self.tree.persistent_surface(surface)?;
        let changed = self.clear_zoom(surface);
        if changed {
            self.bump_revalidated_layout_version();
        }
        Ok(changed)
    }

    fn clear_zoom(&mut self, surface: SurfaceId) -> bool {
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
    ) -> Result<(), DockError> {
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
        self.commit_tree(staged);
        self.emit_normalize_report(report);
        if unzoomed {
            self.events.push(DockEvent::ZoomChanged {
                surface,
                target: None,
            });
        }
        Ok(())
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
