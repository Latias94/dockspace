//! Discrete resize commands and interactive resize or move sessions.

use std::collections::BTreeMap;

use super::{Dockspace, RevisionChanges};
use crate::error::DockError;
use crate::events::DockEvent;
use crate::geometry::{Axis, DockSide, LayoutDirection, LogicalPoint, LogicalRect, ResizeEdge};
use crate::ids::{FloatingId, JunctionId, SplitterId, SurfaceId};
use crate::layout::{FrozenLayout, LayoutMetrics, SurfaceLayout, solve_surface};
use crate::resize::{
    ActiveResize, ActiveResizeTarget, SplitterAdjustment, SplitterRange, apply_edge_dock_resize,
    apply_junction_delta, apply_splitter_adjustment, apply_splitter_delta,
    compute_floating_resized_bounds, query_splitter_range, record_node_weights_if_absent,
    restore_weights_snapshot, weights_changed_from_snapshot,
};
use crate::tree::WorkspaceTree;

impl Dockspace {
    /// Equalizes adjacent tracks for every arm of one canonical junction in a single commit.
    pub fn equalize_junction(
        &mut self,
        surface: SurfaceId,
        junction: impl std::borrow::Borrow<JunctionId>,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
    ) -> Result<bool, DockError> {
        let junction = junction.borrow();
        self.tree.persistent_surface(surface)?;
        if !self.policy.allow_resizing {
            return Err(DockError::PolicyRejected("resizing is disabled"));
        }
        let conflicts = junction
            .arms
            .iter()
            .any(|&arm| self.resize_conflicts_with_splitter(surface, arm));
        let mut staged = if conflicts {
            self.committed_tree_clone()
        } else {
            self.tree.clone()
        };
        let layout = self.solve_committed_resize(&staged, surface, bounds, direction, metrics)?;
        let solved = layout
            .all_junctions()
            .find(|j| &j.id == junction)
            .ok_or(DockError::InvalidLayout("unknown or noncanonical junction"))?;
        if !solved.operable {
            return Err(DockError::PolicyRejected("junction is not operable"));
        }
        let mut snapshot = BTreeMap::new();
        for &arm in &junction.arms {
            let divider = layout
                .all_splitters()
                .find(|s| s.id == arm && s.root == junction.root)
                .ok_or(DockError::UnknownSplitter(arm))?;
            if !divider.operable {
                return Err(DockError::PolicyRejected("junction arm is not operable"));
            }
            let node = match arm {
                SplitterId::Split { node, .. } | SplitterId::GridTrack { node, .. } => node,
            };
            record_node_weights_if_absent(&mut snapshot, &staged, node);
        }
        for &arm in &junction.arms {
            crate::resize::equalize_weights(&mut staged, &layout, arm, false)?;
        }
        if conflicts {
            self.cancel_resize();
        }
        if !weights_changed_from_snapshot(&staged, &snapshot) {
            return Ok(false);
        }
        self.tree = staged;
        self.discard_drop_target(surface);
        self.bump_revalidated_revision(RevisionChanges::GEOMETRY | RevisionChanges::DURABLE);
        Ok(true)
    }

    /// Returns whether a splitter, junction, edge-dock, or floating resize/move gesture is active.
    #[must_use]
    pub const fn is_resizing(&self) -> bool {
        self.active_resize.is_some()
    }

    /// Returns the target of the current resize or floating move gesture, if any.
    pub fn active_resize_target(&self) -> Option<ActiveResizeTarget> {
        self.active_resize.as_ref().map(ActiveResize::target)
    }

    /// Applies a keyboard or accessibility [`SplitterAdjustment`] to `splitter`.
    pub fn adjust_splitter(
        &mut self,
        surface: SurfaceId,
        splitter: SplitterId,
        adjustment: SplitterAdjustment,
        surface_bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
    ) -> Result<bool, DockError> {
        self.tree.persistent_surface(surface)?;
        let conflicts = self.resize_conflicts_with_splitter(surface, splitter);
        let mut staged = if conflicts {
            self.committed_tree_clone()
        } else {
            self.tree.clone()
        };
        let changed = apply_splitter_adjustment(
            &mut staged,
            &self.policy,
            &self.config,
            surface,
            splitter,
            adjustment,
            surface_bounds,
            direction,
            metrics,
        )?;
        if conflicts {
            self.cancel_resize();
        }
        if !changed {
            return Ok(false);
        }
        self.tree = staged;
        self.discard_drop_target(surface);
        self.bump_revalidated_revision(RevisionChanges::GEOMETRY | RevisionChanges::DURABLE);
        Ok(true)
    }

    /// Queries the feasible `[min, max]` normalized range for `splitter`.
    pub fn splitter_range(
        &self,
        surface: SurfaceId,
        splitter: SplitterId,
        surface_bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
    ) -> Result<SplitterRange, DockError> {
        query_splitter_range(
            &self.tree,
            &self.policy,
            &self.config,
            surface,
            splitter,
            surface_bounds,
            direction,
            metrics,
        )
    }

    /// Starts an interactive split/grid divider drag (freezing Auto Grid shapes for the gesture).
    pub fn begin_splitter_resize(
        &mut self,
        surface: SurfaceId,
        splitter: SplitterId,
        origin: LogicalPoint,
        surface_bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
    ) -> Result<(), DockError> {
        if !self.policy.allow_resizing {
            return Err(DockError::PolicyRejected("resizing is disabled"));
        }
        self.tree.persistent_surface(surface)?;
        let layout = self.solve_committed_resize(
            &self.committed_tree(),
            surface,
            surface_bounds,
            direction,
            metrics,
        )?;
        let solved = layout
            .all_splitters()
            .find(|s| s.id == splitter)
            .ok_or(DockError::UnknownSplitter(splitter))?;
        if !solved.operable {
            return Err(DockError::PolicyRejected("splitter is not operable"));
        }
        self.cancel_all_gestures();
        self.bump_gesture_generation();
        self.active_resize = Some(ActiveResize::Splitter {
            surface,
            splitter,
            axis: solved.axis,
            origin,
            direction,
            surface_bounds,
            initial_weights: BTreeMap::new(),
            scratch: Box::default(),
            frozen: FrozenLayout::capture(&layout, &self.tree.surfaces[&surface], &self.config),
        });
        Ok(())
    }

    /// Starts an interactive atomic 2-axis junction drag (validating the junction is currently solved & operable).
    pub fn begin_junction_resize(
        &mut self,
        surface: SurfaceId,
        junction: JunctionId,
        origin: LogicalPoint,
        surface_bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
    ) -> Result<(), DockError> {
        if !self.policy.allow_resizing {
            return Err(DockError::PolicyRejected("resizing is disabled"));
        }
        self.tree.persistent_surface(surface)?;
        let layout = self.solve_committed_resize(
            &self.committed_tree(),
            surface,
            surface_bounds,
            direction,
            metrics,
        )?;
        let solved =
            layout
                .all_junctions()
                .find(|j| j.id == junction)
                .ok_or(DockError::InvalidLayout(
                    "junction does not exist in solved surface layout",
                ))?;
        if !solved.operable {
            return Err(DockError::PolicyRejected("junction is not operable"));
        }
        self.cancel_all_gestures();
        self.bump_gesture_generation();
        self.active_resize = Some(ActiveResize::Junction {
            surface,
            junction,
            origin,
            direction,
            surface_bounds,
            initial_weights: BTreeMap::new(),
            scratch: Box::default(),
            frozen: FrozenLayout::capture(&layout, &self.tree.surfaces[&surface], &self.config),
        });
        Ok(())
    }

    /// Starts resizing a collapsible edge dock, capturing both its displayed extent and stored reopen width.
    pub fn begin_edge_dock_resize(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        origin: LogicalPoint,
        surface_bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
    ) -> Result<(), DockError> {
        if !self.policy.allow_resizing {
            return Err(DockError::PolicyRejected("resizing is disabled"));
        }
        let committed = self.committed_tree();
        let dock = committed
            .persistent_surface(surface)?
            .edge_docks
            .get(&side)
            .ok_or(DockError::InvalidLayout("edge dock not present"))?;
        let initial_stored_size = dock.size;
        let started_open = dock.open;
        let layout =
            self.solve_committed_resize(&committed, surface, surface_bounds, direction, metrics)?;
        if layout.auto_collapsed_edge_docks.contains(&side) {
            return Err(DockError::PolicyRejected(
                "automatically collapsed edge dock",
            ));
        }
        let initial_displayed_extent = layout
            .edge_docks
            .iter()
            .find(|d| d.side == side)
            .map_or(initial_stored_size, |d| d.bounds.axis_extent(side.axis()));
        self.cancel_all_gestures();
        self.bump_gesture_generation();
        self.active_resize = Some(ActiveResize::EdgeDock {
            surface,
            side,
            direction,
            surface_bounds,
            origin,
            initial_stored_size,
            initial_displayed_extent,
            started_open,
            scratch: Box::default(),
        });
        Ok(())
    }

    /// Starts moving a contained floating frame by its title bar.
    /// A background frame is raised immediately, emitting [`DockEvent::FloatingRaised`] and
    /// advancing version, Z-order and durable counters. Geometry advances only when new bounds
    /// are committed. Cancelling the gesture keeps the raise.
    pub fn begin_floating_move(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        origin: LogicalPoint,
    ) -> Result<(), DockError> {
        if !self.policy.allow_resizing {
            return Err(DockError::PolicyRejected("resizing is disabled"));
        }
        self.tree.persistent_surface(surface)?;
        let initial_bounds = self
            .floating_bounds(surface, floating)
            .ok_or(DockError::UnknownFloating(floating))?;
        let initial_displayed_bounds =
            self.displayed_floating_bounds_for(surface, floating, initial_bounds)?;
        self.cancel_all_gestures();
        self.bring_floating_to_front(surface, floating)?;
        self.bump_gesture_generation();
        self.active_resize = Some(ActiveResize::FloatingMove {
            surface,
            floating,
            origin,
            initial_bounds,
            initial_displayed_bounds,
        });
        Ok(())
    }

    /// Starts resizing a contained floating frame by one of its 8 edges/corners.
    /// A background frame is raised immediately, emitting [`DockEvent::FloatingRaised`] and
    /// advancing version, Z-order and durable counters. Geometry advances only when new bounds
    /// are committed. Cancelling the gesture keeps the raise.
    pub fn begin_floating_resize(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        edge: ResizeEdge,
        origin: LogicalPoint,
    ) -> Result<(), DockError> {
        if !self.policy.allow_resizing {
            return Err(DockError::PolicyRejected("resizing is disabled"));
        }
        self.tree.persistent_surface(surface)?;
        let initial_bounds = self
            .floating_bounds(surface, floating)
            .ok_or(DockError::UnknownFloating(floating))?;
        let initial_displayed_bounds =
            self.displayed_floating_bounds_for(surface, floating, initial_bounds)?;
        self.cancel_all_gestures();
        self.bring_floating_to_front(surface, floating)?;
        self.bump_gesture_generation();
        self.active_resize = Some(ActiveResize::FloatingResize {
            surface,
            floating,
            edge,
            origin,
            initial_bounds,
            initial_displayed_bounds,
        });
        Ok(())
    }

    /// Updates the currently active splitter, junction, edge dock, or floating transform drag.
    pub fn update_resize(
        &mut self,
        pointer: LogicalPoint,
        metrics: &dyn LayoutMetrics,
    ) -> Result<bool, DockError> {
        let surface = self
            .active_resize
            .as_ref()
            .ok_or(DockError::GestureConflict("no active resize session"))?
            .surface();
        if !self.policy.allow_resizing {
            return Err(DockError::PolicyRejected("resizing is disabled"));
        }
        self.tree.persistent_surface(surface)?;
        self.config.surface_padding.validate()?;
        let mut active = self.active_resize.take().expect("checked active resize");
        // Only split and junction updates rewind to the gesture origin. Keep the
        // live weights of touched nodes in case measurement or a later arm fails.

        let mut restored_preview = false;
        if let ActiveResize::Splitter {
            initial_weights,
            scratch,
            ..
        }
        | ActiveResize::Junction {
            initial_weights,
            scratch,
            ..
        } = &mut active
        {
            for &node in initial_weights.keys() {
                scratch.save_preview(&self.tree, node);
            }
            // A zero delta can still move the preview back to the origin.
            restored_preview = self
                .external_drag
                .as_ref()
                .is_some_and(|drag| drag.viewport.surface == surface)
                && weights_changed_from_snapshot(&self.tree, initial_weights);
            restore_weights_snapshot(&mut self.tree, initial_weights);
        }
        let result = match &mut active {
            ActiveResize::Splitter {
                surface,
                splitter,
                axis,
                origin,
                direction,
                surface_bounds,
                initial_weights,
                frozen,
                scratch,
            } => {
                let raw_delta = match axis {
                    Axis::Horizontal => pointer.x() - origin.x(),
                    Axis::Vertical => pointer.y() - origin.y(),
                };
                let delta = if *axis == Axis::Horizontal && *direction == LayoutDirection::Rtl {
                    -raw_delta
                } else {
                    raw_delta
                };
                apply_splitter_delta(
                    &mut self.tree,
                    &self.policy,
                    &self.config,
                    *surface,
                    *splitter,
                    delta,
                    *surface_bounds,
                    *direction,
                    metrics,
                    frozen,
                    Some(initial_weights),
                    scratch,
                )
            }
            ActiveResize::Junction {
                surface,
                junction,
                origin,
                direction,
                surface_bounds,
                initial_weights,
                frozen,
                scratch,
            } => {
                let dx_raw = pointer.x() - origin.x();
                let dx = if *direction == LayoutDirection::Rtl {
                    -dx_raw
                } else {
                    dx_raw
                };
                let dy = pointer.y() - origin.y();
                match apply_junction_delta(
                    &mut self.tree,
                    &self.policy,
                    &self.config,
                    *surface,
                    junction,
                    dx,
                    dy,
                    *surface_bounds,
                    *direction,
                    metrics,
                    frozen,
                    initial_weights,
                    scratch,
                ) {
                    // Initial weights were already restored before solving the junction.
                    Ok(None) => {
                        self.discard_drop_target(*surface);
                        #[cfg(feature = "motion")]
                        self.settle_surface_motion(*surface);
                        return Ok(false);
                    }
                    Ok(Some(changed)) => Ok(changed),
                    Err(error) => Err(error),
                }
            }
            ActiveResize::EdgeDock {
                surface,
                side,
                direction,
                surface_bounds,
                origin,
                initial_stored_size,
                initial_displayed_extent,
                started_open,
                scratch,
            } => apply_edge_dock_resize(
                &mut self.tree,
                &self.policy,
                &self.config,
                *surface,
                *side,
                *direction,
                *surface_bounds,
                *origin,
                *initial_stored_size,
                *initial_displayed_extent,
                *started_open,
                pointer,
                metrics,
                scratch,
            ),
            ActiveResize::FloatingMove {
                surface,
                floating,
                origin,
                initial_bounds,
                ..
            } if pointer == *origin => {
                Ok(self.write_floating_bounds(*surface, *floating, *initial_bounds))
            }
            ActiveResize::FloatingMove {
                surface,
                floating,
                origin,
                initial_displayed_bounds,
                ..
            } => {
                let dx = pointer.x() - origin.x();
                let dy = pointer.y() - origin.y();
                let title_height = self.query_floating_title_height(*surface, *floating, metrics);
                initial_displayed_bounds
                    .translate(dx, dy)
                    .map_err(DockError::from)
                    .and_then(|bounds| {
                        self.clamped_floating_bounds_with_title_height(
                            *surface,
                            bounds,
                            title_height,
                        )
                    })
                    .map(|bounds| self.write_floating_bounds(*surface, *floating, bounds))
            }
            ActiveResize::FloatingResize {
                surface,
                floating,
                edge,
                origin,
                initial_bounds,
                initial_displayed_bounds,
                ..
            } => {
                let dx = if edge.affects_left() || edge.affects_right() {
                    pointer.x() - origin.x()
                } else {
                    0.0
                };
                let dy = if edge.affects_top() || edge.affects_bottom() {
                    pointer.y() - origin.y()
                } else {
                    0.0
                };
                if dx == 0.0 && dy == 0.0 {
                    Ok(*initial_bounds)
                } else {
                    let title_height =
                        self.query_floating_title_height(*surface, *floating, metrics);
                    self.padded_surface_bounds(*surface).and_then(|padded| {
                        compute_floating_resized_bounds(
                            *initial_displayed_bounds,
                            *edge,
                            dx,
                            dy,
                            padded,
                            &self.config,
                            title_height,
                        )
                    })
                }
                .map(|bounds| self.write_floating_bounds(*surface, *floating, bounds))
            }
        };
        if result.is_err()
            && matches!(
                active,
                ActiveResize::Splitter { .. } | ActiveResize::Junction { .. }
            )
        {
            // Restore newly touched nodes first, then the previous preview.
            active.restore(&mut self.tree);
            if let ActiveResize::Splitter { scratch, .. } | ActiveResize::Junction { scratch, .. } =
                &active
            {
                restore_weights_snapshot(&mut self.tree, &scratch.preview);
            }
        }
        self.active_resize = Some(active);
        if result
            .as_ref()
            .is_ok_and(|&changed| changed || restored_preview)
        {
            self.discard_drop_target(surface);
        }
        result
    }

    /// Commits the active resize/move gesture and emits durable layout notifications.
    pub fn commit_resize(&mut self) -> Result<bool, DockError> {
        let Some(active) = self.active_resize.take() else {
            return Ok(false);
        };
        let surface = active.surface();
        self.discard_drop_target(surface);
        #[cfg(feature = "motion")]
        self.settle_surface_motion(surface);
        match active {
            ActiveResize::EdgeDock {
                surface,
                side,
                started_open,
                initial_stored_size,
                ..
            } => {
                let now_open = self.is_edge_dock_open(surface, side);
                if now_open == started_open
                    && self.edge_dock_size(surface, side) == Some(initial_stored_size)
                {
                    return Ok(true);
                }
                if now_open != started_open {
                    self.events.push(DockEvent::EdgeDockToggled {
                        surface,
                        side,
                        open: now_open,
                    });
                }
            }
            ActiveResize::FloatingMove {
                surface,
                floating,
                initial_bounds,
                ..
            }
            | ActiveResize::FloatingResize {
                surface,
                floating,
                initial_bounds,
                ..
            } => {
                let bounds = self
                    .floating_bounds(surface, floating)
                    .ok_or(DockError::UnknownFloating(floating))?;
                if bounds == initial_bounds {
                    return Ok(true);
                }
                self.commit_floating_reference(surface, floating);
                self.events.push(DockEvent::FloatingUpdated {
                    surface,
                    floating,
                    bounds,
                });
            }
            ActiveResize::Splitter {
                initial_weights, ..
            }
            | ActiveResize::Junction {
                initial_weights, ..
            } => {
                if !weights_changed_from_snapshot(&self.tree, &initial_weights) {
                    return Ok(true);
                }
            }
        }
        self.bump_revalidated_revision(RevisionChanges::GEOMETRY | RevisionChanges::DURABLE);
        Ok(true)
    }

    /// Restores pre-gesture bounds, weights and edge dock state. A floating raise committed
    /// at gesture start remains in effect, including its Z-order, durable and version increments.
    /// Cancellation leaves the geometry counter unchanged.
    pub fn cancel_resize(&mut self) -> bool {
        let Some(active) = self.active_resize.take() else {
            return false;
        };
        active.restore(&mut self.tree);
        self.discard_drop_target(active.surface());
        #[cfg(feature = "motion")]
        self.settle_surface_motion(active.surface());
        true
    }

    pub(super) fn cancel_resize_on_surface(&mut self, surface: SurfaceId) -> bool {
        if self
            .active_resize
            .as_ref()
            .is_some_and(|resize| resize.surface() == surface)
        {
            return self.cancel_resize();
        }
        false
    }

    pub(super) fn cancel_resize_in_root(
        &mut self,
        surface: SurfaceId,
        root: crate::RootId,
    ) -> bool {
        let conflicts = match &self.active_resize {
            Some(ActiveResize::Splitter {
                surface: owner,
                splitter,
                ..
            }) if *owner == surface => {
                let node = match *splitter {
                    SplitterId::Split { node, .. } | SplitterId::GridTrack { node, .. } => node,
                };
                self.tree.find_surface_and_root_of_node(node) == Some((surface, root))
            }
            Some(ActiveResize::Junction {
                surface: owner,
                junction,
                ..
            }) if *owner == surface => junction.root == root,
            _ => false,
        };
        if conflicts {
            return self.cancel_resize();
        }
        false
    }

    pub(super) fn cancel_inactive_tree_resize(&mut self, surface: SurfaceId) -> bool {
        let splitter_node = |id: SplitterId| match id {
            SplitterId::Split { node, .. } | SplitterId::GridTrack { node, .. } => node,
        };
        let node_is_active = |node: crate::NodeId| -> bool {
            let Some(surf) = self.tree.surfaces.get(&surface) else {
                return false;
            };
            match surf.zoomed {
                Some(crate::ZoomTarget::Item(_)) => false,
                Some(crate::ZoomTarget::Node(zoom_node)) => {
                    self.tree.is_node_active_in_root(zoom_node, node)
                }
                Some(crate::ZoomTarget::Root(zoom_root)) => self
                    .tree
                    .roots
                    .get(&zoom_root)
                    .is_some_and(|root| self.tree.is_node_active_in_root(root.node, node)),
                None => self
                    .tree
                    .find_surface_and_root_of_node(node)
                    .and_then(|(s, root)| (s == surface).then_some(root))
                    .is_some_and(|root_id| {
                        let drawer_open = surf
                            .edge_docks
                            .values()
                            .find(|dock| dock.root == root_id)
                            .is_none_or(|dock| dock.open);
                        drawer_open
                            && self.tree.roots.get(&root_id).is_some_and(|root| {
                                self.tree.is_node_active_in_root(root.node, node)
                            })
                    }),
            }
        };
        let is_active = match &self.active_resize {
            Some(ActiveResize::Splitter {
                surface: owner,
                splitter,
                ..
            }) if *owner == surface => node_is_active(splitter_node(*splitter)),
            Some(ActiveResize::Junction {
                surface: owner,
                junction,
                ..
            }) if *owner == surface => {
                !junction.arms.is_empty()
                    && junction
                        .arms
                        .iter()
                        .all(|arm| node_is_active(splitter_node(*arm)))
            }
            _ => return false,
        };
        if !is_active {
            return self.cancel_resize();
        }
        false
    }

    pub(super) fn active_frozen_layout(&self, surface: SurfaceId) -> Option<&FrozenLayout> {
        match &self.active_resize {
            Some(
                ActiveResize::Splitter {
                    surface: owner,
                    frozen,
                    ..
                }
                | ActiveResize::Junction {
                    surface: owner,
                    frozen,
                    ..
                },
            ) if *owner == surface => Some(frozen),
            _ => None,
        }
    }

    fn solve_committed_resize(
        &self,
        tree: &WorkspaceTree,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
    ) -> Result<SurfaceLayout, DockError> {
        solve_surface(
            tree,
            &self.policy,
            &self.config,
            surface,
            bounds,
            direction,
            metrics,
            &FrozenLayout::default(),
        )
    }

    fn resize_conflicts_with_splitter(&self, surface: SurfaceId, splitter: SplitterId) -> bool {
        let node_of = |id| match id {
            SplitterId::Split { node, .. } | SplitterId::GridTrack { node, .. } => node,
        };
        let root_of = |id| self.tree.find_surface_and_root_of_node(node_of(id));
        // A splitter can also update its descendants' weights. Gestures on the same root
        // share geometry and must use the committed baseline for a discrete adjustment.
        match &self.active_resize {
            Some(ActiveResize::Splitter {
                splitter: active, ..
            }) => root_of(splitter).is_some_and(|root| root_of(*active) == Some(root)),
            Some(ActiveResize::Junction { junction, .. }) => {
                root_of(splitter) == Some((surface, junction.root))
            }
            Some(ActiveResize::EdgeDock {
                surface: active, ..
            }) => surface == *active,
            Some(
                ActiveResize::FloatingMove {
                    surface: active,
                    floating,
                    ..
                }
                | ActiveResize::FloatingResize {
                    surface: active,
                    floating,
                    ..
                },
            ) => root_of(splitter).is_some_and(|(sid, root)| {
                (sid == *active) && self.floating_root(*active, *floating) == Some(root)
            }),
            None => false,
        }
    }
}
