//! Contained floating frames and durable pop-out surfaces.

use std::collections::BTreeMap;

use super::Dockspace;
use crate::error::DockError;
use crate::events::{DockEffect, DockEvent};
use crate::geometry::{Axis, DockSide, DropZone, LogicalRect, PhysicalRect};
use crate::ids::{FloatingId, ItemId, NodeId, RootId, SurfaceId, TabKey};
use crate::interaction::{
    ActiveDrag, DragSource, can_float_source, can_split_root, clamp_floating_bounds,
    constrain_floating_position,
};
use crate::model::{DockNode, SurfaceKind, ViewportPlacement};
use crate::resize::{ActiveResize, ActiveResizeTarget};
use crate::tree::{NodeKind, Surface, WorkspaceTree};

impl Dockspace {
    /// Returns all contained floating frame IDs on `surface` in Z-order (bottom to frontmost).
    #[must_use]
    pub fn contained_floatings(&self, surface: SurfaceId) -> Vec<FloatingId> {
        self.tree
            .surfaces
            .get(&surface)
            .map_or_else(Vec::new, |s| s.contained.iter().map(|f| f.id).collect())
    }

    /// Resolves the [`FloatingId`] owning `root` on `surface`, or `None` if `root` is not a contained float.
    #[must_use]
    pub fn floating_id_for_root(&self, surface: SurfaceId, root: RootId) -> Option<FloatingId> {
        self.tree
            .surfaces
            .get(&surface)
            .and_then(|s| s.contained.iter().find(|f| f.root == root).map(|f| f.id))
    }

    /// Returns the root ID inside a contained floating frame on `surface`.
    #[must_use]
    pub fn floating_root(&self, surface: SurfaceId, floating: FloatingId) -> Option<RootId> {
        self.tree.surfaces.get(&surface).and_then(|s| {
            s.contained
                .iter()
                .find(|f| f.id == floating)
                .map(|f| f.root)
        })
    }

    /// Returns the committed surface-local logical bounds of a contained floating frame on `surface`.
    #[must_use]
    pub fn floating_bounds(&self, surface: SurfaceId, floating: FloatingId) -> Option<LogicalRect> {
        if let Some(
            ActiveResize::FloatingMove {
                surface: sid,
                floating: fid,
                initial_bounds,
                ..
            }
            | ActiveResize::FloatingResize {
                surface: sid,
                floating: fid,
                initial_bounds,
                ..
            },
        ) = &self.active_resize
            && (*sid, *fid) == (surface, floating)
        {
            return Some(*initial_bounds);
        }
        self.tree.surfaces.get(&surface).and_then(|s| {
            s.contained
                .iter()
                .find(|f| f.id == floating)
                .map(|f| f.bounds)
        })
    }

    /// Checks whether `source` can move into a contained floating frame.
    pub fn can_float(&self, source: DragSource) -> Result<(), DockError> {
        if !self.policy.allow_contained_floating {
            return Err(DockError::PolicyRejected("contained floating is disabled"));
        }
        self.validate_float_source(source)
    }

    /// Checks whether `source` can move into a managed pop-out window.
    pub fn can_pop_out(&self, source: DragSource) -> Result<(), DockError> {
        if !self.policy.allow_multiview {
            return Err(DockError::PolicyRejected("multiview pop-out is disabled"));
        }
        self.validate_float_source(source)
    }

    /// Inserts a brand-new `item` into a new contained floating window on `surface`.
    pub fn add_floating_item(
        &mut self,
        item: ItemId,
        surface: SurfaceId,
        bounds: LogicalRect,
        title: Option<String>,
    ) -> Result<FloatingId, DockError> {
        let (mut staged, tabs_id) = self.stage_item_insertion(item, DockNode::tabs([item]))?;
        staged.persistent_surface(surface)?;
        let bounds = self.clamped_floating_bounds(surface, bounds)?;
        let floating = staged.install_floating(surface, tabs_id, bounds, title)?;
        self.commit_structural_edit(staged)?;
        self.events.push(DockEvent::FloatingUpdated {
            surface,
            floating,
            bounds,
        });
        self.bump_layout_version();
        Ok(floating)
    }

    /// Moves an existing docked `source` into a new contained floating window on `surface`.
    pub fn float_source(
        &mut self,
        source: DragSource,
        surface: SurfaceId,
        bounds: LogicalRect,
        title: Option<String>,
    ) -> Result<FloatingId, DockError> {
        self.can_float(source)?;
        self.tree.persistent_surface(surface)?;
        let bounds = self.clamped_floating_bounds(surface, bounds)?;
        let mut staged = self.committed_tree_clone();
        let (payload_node, extracted_title) = Self::detach_drag_source_from(&mut staged, source)?;
        let placed = if matches!(source, DragSource::Pane(_)) {
            payload_node
        } else {
            staged.ensure_dockable_split_child(payload_node, extracted_title.clone())?
        };
        let floating =
            staged.install_floating(surface, placed, bounds, title.or(extracted_title))?;
        self.commit_dock_edit_revealing_payload(staged, surface, &[])?;
        self.events.push(DockEvent::FloatingUpdated {
            surface,
            floating,
            bounds,
        });
        self.bump_layout_version();
        Ok(floating)
    }

    /// Brings a contained floating presentation to the front of its surface's Z-order.
    pub fn bring_floating_to_front(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
    ) -> Result<bool, DockError> {
        self.tree.persistent_surface(surface)?;
        let bounds = self
            .floating_bounds(surface, floating)
            .ok_or(DockError::UnknownFloating(floating))?;
        let Some(surf) = self.tree.surfaces.get_mut(&surface) else {
            return Err(DockError::UnknownSurface(surface));
        };
        let Some(idx) = surf.contained.iter().position(|f| f.id == floating) else {
            return Err(DockError::UnknownFloating(floating));
        };
        if idx + 1 == surf.contained.len() {
            return Ok(false);
        }
        let item = surf.contained.remove(idx);
        surf.contained.push(item);
        self.discard_drop_target(surface);
        self.events.push(DockEvent::FloatingUpdated {
            surface,
            floating,
            bounds,
        });
        self.bump_layout_version();
        Ok(true)
    }

    /// Commits new outer bounds, applying the configured minimum and keeping the title bar
    /// reachable when surface bounds are known. Cancels a move or resize of the same frame.
    pub fn set_floating_bounds(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        bounds: LogicalRect,
    ) -> Result<(), DockError> {
        let target = self.tree.persistent_surface(surface)?;
        if !target.contained.iter().any(|frame| frame.id == floating) {
            return Err(DockError::UnknownFloating(floating));
        }
        let bounds = self.clamped_floating_bounds(surface, bounds)?;
        if self.active_resize_target() == Some(ActiveResizeTarget::Floating { surface, floating }) {
            self.cancel_resize();
        }
        self.write_floating_bounds(surface, floating, bounds);
        self.discard_drop_target(surface);
        self.events.push(DockEvent::FloatingUpdated {
            surface,
            floating,
            bounds,
        });
        self.bump_layout_version();
        Ok(())
    }

    /// Moves `source` into a brand-new managed pop-out OS surface and emits [`DockEffect::OpenSurface`].
    pub fn pop_out(
        &mut self,
        source: DragSource,
        preferred_bounds: Option<PhysicalRect>,
        window_title: Option<String>,
    ) -> Result<SurfaceId, DockError> {
        self.pop_out_with_placement(
            source,
            preferred_bounds.map(ViewportPlacement::physical),
            window_title,
        )
    }

    /// Moves `source` into a brand-new managed pop-out OS surface using a full DPI-aware
    /// [`ViewportPlacement`] and emits [`DockEffect::OpenSurface`].
    pub fn pop_out_with_placement(
        &mut self,
        source: DragSource,
        preferred_placement: Option<ViewportPlacement>,
        window_title: Option<String>,
    ) -> Result<SurfaceId, DockError> {
        if let Some(placement) = preferred_placement {
            placement.validate()?;
        }
        self.can_pop_out(source)?;
        let mut staged = self.committed_tree_clone();
        let (payload_node, extracted_title) = Self::detach_drag_source_from(&mut staged, source)?;
        let placed = if matches!(source, DragSource::Pane(_)) {
            payload_node
        } else {
            staged.ensure_dockable_split_child(payload_node, extracted_title.clone())?
        };
        let title = window_title.or(extracted_title);
        let root_id = staged.insert_weighted_root(placed, title.clone())?;
        let surface_id = staged.alloc_surface_id()?;
        staged.surfaces.insert(
            surface_id,
            Surface {
                id: surface_id,
                kind: SurfaceKind::PopOut,
                main_root: Some(root_id),
                edge_docks: BTreeMap::new(),
                contained: Vec::new(),
                zoomed: None,
                viewport_placement: preferred_placement,
            },
        );
        self.commit_structural_edit(staged)?;
        self.events.push(DockEvent::SurfaceOpened {
            surface: surface_id,
        });
        self.effects.push(DockEffect::OpenSurface {
            surface: surface_id,
            placement: preferred_placement,
            title,
        });
        self.bump_layout_version();
        Ok(surface_id)
    }

    /// Checks whether a single-root pop-out can dock into the primary surface's main area.
    pub fn can_dock_back(&self, surface: SurfaceId) -> Result<(), DockError> {
        self.validate_dock_back_to_primary(surface).map(|_| ())
    }

    /// Checks whether a single-root pop-out can dock at the specified node and drop zone.
    pub fn can_dock_back_into(
        &self,
        surface: SurfaceId,
        target_node: NodeId,
        zone: DropZone,
    ) -> Result<(), DockError> {
        self.validate_dock_back_into(surface, target_node, zone)
            .map(|_| ())
    }

    /// Docks a single-root pop-out into `target_node` on another surface and closes the pop-out.
    ///
    /// A pop-out with edge docks or contained floats must be recovered with
    /// [`Self::recover_surface_to_primary`] or have its extra roots moved out first.
    pub fn dock_back(
        &mut self,
        surface: SurfaceId,
        target_node: NodeId,
        zone: DropZone,
    ) -> Result<(), DockError> {
        let (payload_node, destination) =
            self.validate_dock_back_into(surface, target_node, zone)?;
        self.dock_payload_back(payload_node, destination, Some((target_node, zone)))
    }

    /// Docks a pop-out OS window surface back into the primary surface's main layout.
    ///
    /// Prefers merging into the primary surface's central tab anchor (or main root) when allowed
    /// by policy, falling back to splitting on the right edge or filling a vacant main surface.
    pub fn dock_back_to_primary(&mut self, surface: SurfaceId) -> Result<(), DockError> {
        let (payload_node, target) = self.validate_dock_back_to_primary(surface)?;
        self.dock_payload_back(payload_node, self.primary_surface(), target)
    }

    /// Docks a contained floating frame back into `surface`'s main layout (or into `target` if supplied).
    ///
    /// When `target` is `None`, prefers merging into the surface's central tab anchor (or main root)
    /// when allowed by policy, falling back to splitting on the right edge or filling a vacant main area.
    pub fn dock_floating_back(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        target: Option<(NodeId, DropZone)>,
    ) -> Result<(), DockError> {
        let source = DragSource::Floating(floating);
        self.can_drag(source)?;
        let float_root = self
            .floating_root(surface, floating)
            .ok_or(DockError::UnknownFloating(floating))?;
        let payload_node = self
            .tree
            .roots
            .get(&float_root)
            .ok_or(DockError::UnknownRoot(float_root))?
            .node;
        let (destination, target) = if let Some((node, zone)) = target {
            let (destination, root) = self
                .tree
                .find_surface_and_root_of_node(node)
                .ok_or(DockError::UnknownNode(node))?;
            self.tree.persistent_surface(destination)?;
            if root == float_root {
                return Err(DockError::InvalidMove(
                    "cannot dock a floating frame into itself",
                ));
            }
            self.validate_dock_target(source, node, zone)?;
            (destination, Some((node, zone)))
        } else {
            (surface, self.preferred_main_dock_target(source, surface)?)
        };
        self.dock_payload_back(payload_node, destination, target)
    }

    /// Recovers all roots from a failed pop-out to the primary surface and retires the pop-out.
    ///
    /// A recovered main root fills a vacant main area or docks beside the primary main root.
    /// Edge docks keep their side when free and join the existing drawer on a shared side.
    /// Contained floats keep their IDs, bounds, and relative stacking order. Hosts can use this
    /// emergency recovery operation to preserve content when a window fails, bypassing docking policy.
    pub fn recover_surface_to_primary(
        &mut self,
        failed_surface: SurfaceId,
    ) -> Result<(), DockError> {
        let failed = self.tree.persistent_surface(failed_surface)?;
        if failed.kind != SurfaceKind::PopOut {
            return Err(DockError::InvalidMove(
                "cannot recover the primary surface into itself",
            ));
        }
        let primary = self.primary_surface();
        let mut staged = self.committed_tree_clone();
        let Some(failed) = staged.surfaces.remove(&failed_surface) else {
            return Err(DockError::UnknownSurface(failed_surface));
        };
        let mut destination = staged.persistent_surface(primary)?.clone();
        if let Some(recovered_root) = failed.main_root {
            if let Some(existing_root) = destination.main_root {
                let node = staged
                    .roots
                    .get(&recovered_root)
                    .ok_or(DockError::UnknownRoot(recovered_root))?
                    .node;
                staged.dock_node_at_root_edge(node, None, existing_root, DockSide::Right, false)?;
            } else {
                destination.main_root = Some(recovered_root);
            }
        }
        for (side, dock) in failed.edge_docks {
            if let Some(existing) = destination.edge_docks.get(&side) {
                let node = staged
                    .roots
                    .get(&dock.root)
                    .ok_or(DockError::UnknownRoot(dock.root))?
                    .node;
                let append_side = match side.axis() {
                    Axis::Horizontal => DockSide::Bottom,
                    Axis::Vertical => DockSide::Right,
                };
                staged.dock_node_at_root_edge(node, None, existing.root, append_side, false)?;
            } else {
                destination.edge_docks.insert(side, dock);
            }
        }
        destination.contained.extend(failed.contained);
        staged.surfaces.insert(primary, destination);
        let mut report = staged.normalize()?;
        report.retired_surfaces.push(failed_surface);
        self.commit_tree(staged);
        self.emit_normalize_report(report);
        self.bump_layout_version();
        Ok(())
    }

    /// Updates a pop-out surface's persisted desktop bounds, preserving existing coordinate space,
    /// scale factor, and presentation state when already recorded.
    pub fn record_viewport_bounds(
        &mut self,
        surface: SurfaceId,
        outer_bounds: PhysicalRect,
    ) -> Result<(), DockError> {
        let mut placement = self
            .tree
            .persistent_surface(surface)?
            .viewport_placement
            .unwrap_or_else(|| ViewportPlacement::physical(outer_bounds));
        placement.bounds = outer_bounds;
        self.record_viewport_placement(surface, placement)
    }

    /// Updates a pop-out surface's full cross-platform DPI-aware [`ViewportPlacement`].
    pub fn record_viewport_placement(
        &mut self,
        surface: SurfaceId,
        placement: ViewportPlacement,
    ) -> Result<(), DockError> {
        placement.validate()?;
        self.tree.persistent_surface(surface)?;
        let surf = self
            .tree
            .surfaces
            .get_mut(&surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        if surf.viewport_placement != Some(placement) {
            surf.viewport_placement = Some(placement);
            self.events
                .push(DockEvent::ViewportPlacementChanged { surface, placement });
        }
        Ok(())
    }

    /// Returns the recorded [`ViewportPlacement`] for `surface`, if any.
    #[must_use]
    pub fn surface_viewport_placement(&self, surface: SurfaceId) -> Option<ViewportPlacement> {
        self.tree
            .surfaces
            .get(&surface)
            .filter(|s| s.kind != SurfaceKind::Provisional)
            .and_then(|s| s.viewport_placement)
    }

    /// Emits [`DockEffect::OpenSurface`] for every durable pop-out surface currently in the workspace.
    ///
    /// Useful right after constructing [`Dockspace::from_layout`] from a persisted multi-window
    /// layout so host adapters open all restored pop-out OS windows cleanly.
    pub fn emit_open_pop_out_effects(&mut self) {
        self.effects.extend(
            pop_out_surfaces(&self.tree).map(|(surface, placement, title)| {
                DockEffect::OpenSurface {
                    surface,
                    placement,
                    title: title.map(str::to_owned),
                }
            }),
        );
    }

    fn validate_dock_back_source(&self, surface: SurfaceId) -> Result<(RootId, NodeId), DockError> {
        self.validate_docking()?;
        let popout = self.tree.persistent_surface(surface)?;
        if popout.kind == SurfaceKind::Main {
            return Err(DockError::InvalidMove(
                "cannot dock back the primary main surface",
            ));
        }
        let root = popout
            .main_root
            .ok_or(DockError::InvalidMove("pop-out surface has no main root"))?;
        if !popout.edge_docks.is_empty() || !popout.contained.is_empty() {
            return Err(DockError::InvalidMove(
                "cannot dock back a pop-out with multiple roots",
            ));
        }
        self.can_drag(DragSource::Root(root))?;
        let payload = self
            .tree
            .roots
            .get(&root)
            .ok_or(DockError::UnknownRoot(root))?
            .node;
        Ok((root, payload))
    }

    fn validate_dock_back_into(
        &self,
        surface: SurfaceId,
        node: NodeId,
        zone: DropZone,
    ) -> Result<(NodeId, SurfaceId), DockError> {
        let (root, payload) = self.validate_dock_back_source(surface)?;
        let destination = self.surface_of_node(node)?;
        if destination == surface {
            return Err(DockError::InvalidMove("cannot dock a surface into itself"));
        }
        self.tree.persistent_surface(destination)?;
        self.validate_dock_target(DragSource::Root(root), node, zone)?;
        Ok((payload, destination))
    }

    fn validate_dock_back_to_primary(
        &self,
        surface: SurfaceId,
    ) -> Result<(NodeId, Option<(NodeId, DropZone)>), DockError> {
        let (root, payload) = self.validate_dock_back_source(surface)?;
        let target =
            self.preferred_main_dock_target(DragSource::Root(root), self.primary_surface())?;
        Ok((payload, target))
    }

    fn preferred_main_dock_target(
        &self,
        source: DragSource,
        destination: SurfaceId,
    ) -> Result<Option<(NodeId, DropZone)>, DockError> {
        let Some(root) = self.tree.persistent_surface(destination)?.main_root else {
            return Ok(None);
        };
        let main_node = self
            .tree
            .roots
            .get(&root)
            .ok_or(DockError::UnknownRoot(root))?
            .node;
        let anchor = find_central_tabs(&self.tree, main_node).unwrap_or(main_node);
        self.validate_class_affinity(source, anchor)?;
        let anchor_kind = self.tree.nodes.get(&anchor).map(|n| &n.kind);
        if matches!(anchor_kind, Some(NodeKind::Tabs { .. }))
            && self.validate_center_drop(anchor).is_ok()
        {
            return Ok(Some((anchor, DropZone::Center)));
        }
        if matches!(anchor_kind, Some(NodeKind::Grid { .. })) {
            // Automatic dock-back can split the whole grid root at its outer edge.
            if !can_split_root(&self.tree, &self.policy, root) {
                return Err(DockError::PolicyRejected("policy forbids split drop"));
            }
        } else {
            self.validate_split_drop(anchor)?;
        }
        Ok(Some((anchor, DropZone::Right)))
    }

    fn dock_payload_back(
        &mut self,
        payload: NodeId,
        destination: SurfaceId,
        target: Option<(NodeId, DropZone)>,
    ) -> Result<(), DockError> {
        let mut staged = self.committed_tree_clone();
        let mut moved_items = Vec::new();
        staged.collect_node_items(payload, &mut moved_items);
        let root_title = staged
            .roots
            .values()
            .find(|r| r.node == payload)
            .and_then(|r| r.title.clone());
        let layout_title = staged.layout_title_for_root_payload(payload, root_title.clone());
        staged.detach_node_from_parent(payload)?;
        if let Some((node, zone)) = target {
            staged.dock_node_into_target(payload, layout_title, node, zone, None, true, true)?;
        } else {
            let placed = staged.ensure_dockable_split_child(payload, layout_title)?;
            staged.install_main_root(destination, placed, root_title)?;
        }
        self.commit_dock_edit_revealing_payload(staged, destination, &moved_items)?;
        self.bump_layout_version();
        Ok(())
    }

    pub(super) fn displayed_floating_bounds(
        &self,
        surface: SurfaceId,
        bounds: LogicalRect,
    ) -> Result<LogicalRect, DockError> {
        constrain_floating_position(
            bounds,
            self.last_surface_bounds.get(&surface).copied(),
            &self.config,
        )
    }

    pub(super) fn clamped_floating_bounds(
        &self,
        surface: SurfaceId,
        bounds: LogicalRect,
    ) -> Result<LogicalRect, DockError> {
        clamp_floating_bounds(
            bounds,
            self.last_surface_bounds.get(&surface).copied(),
            &self.config,
        )
    }

    pub(super) fn write_floating_bounds(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        bounds: LogicalRect,
    ) -> bool {
        if let Some(frame) = self
            .tree
            .surfaces
            .get_mut(&surface)
            .and_then(|s| s.contained.iter_mut().find(|f| f.id == floating))
        {
            frame.bounds = bounds;
            return true;
        }
        false
    }

    fn validate_float_source(&self, source: DragSource) -> Result<(), DockError> {
        self.can_drag(source)?;
        if !can_float_source(&self.tree, &self.policy, source) {
            return Err(DockError::PolicyRejected(
                "item policy forbids floating or popping out this source",
            ));
        }
        Ok(())
    }

    #[cfg_attr(not(feature = "multiview"), allow(clippy::unused_self))]
    pub(super) fn cleanup_provisional(&mut self, drag: &ActiveDrag) {
        #[cfg(feature = "multiview")]
        if let Some(prov) = drag.provisional {
            self.tree.surfaces.remove(&prov.surface);
            self.last_surface_bounds.remove(&prov.surface);
            #[cfg(feature = "motion")]
            self.settle_surface_motion(prov.surface);
            self.effects.push(DockEffect::CloseSurface {
                surface: prov.surface,
            });
        }
        #[cfg(not(feature = "multiview"))]
        let _ = drag;
    }
}

pub(super) fn surface_title<'a>(tree: &'a WorkspaceTree, surface: &Surface) -> Option<&'a str> {
    surface
        .main_root
        .and_then(|root| tree.roots.get(&root))?
        .title
        .as_deref()
}

pub(super) fn pop_out_surfaces(
    tree: &WorkspaceTree,
) -> impl Iterator<Item = (SurfaceId, Option<ViewportPlacement>, Option<&str>)> {
    tree.surfaces
        .values()
        .filter(|s| s.kind == SurfaceKind::PopOut)
        .map(|s| (s.id, s.viewport_placement, surface_title(tree, s)))
}

fn find_central_tabs(tree: &WorkspaceTree, node_id: NodeId) -> Option<NodeId> {
    let node = tree.nodes.get(&node_id)?;
    match &node.kind {
        NodeKind::Tabs { central: true, .. } => Some(node_id),
        NodeKind::Tabs { children, .. } => children.iter().find_map(|entry| match entry.key {
            TabKey::Layout(sub) => find_central_tabs(tree, sub),
            TabKey::Item(_) => None,
        }),
        NodeKind::Split { children, .. } => children
            .iter()
            .find_map(|child| find_central_tabs(tree, child.node)),
        NodeKind::Grid { children, .. } => children
            .iter()
            .find_map(|&child| find_central_tabs(tree, child)),
        NodeKind::Pane { .. } => None,
    }
}
