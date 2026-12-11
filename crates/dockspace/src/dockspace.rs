//! Unified synchronous docking controller ([`Dockspace`]).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::close::{
    CloseDecision, CloseManager, CloseOutcome, ClosePlan, CloseResolution, CloseScope,
    EvaluatedClose, ResolvedAction,
};
use crate::error::DockError;
use crate::events::{DockEffect, DockEvent};
use crate::geometry::{
    Axis, DockSide, DropZone, LayoutDirection, LogicalPoint, LogicalRect, PhysicalRect, ResizeEdge,
};
use crate::ids::{
    CloseToken, FloatingId, ItemId, JunctionId, NodeId, RootId, SplitterId, SurfaceId, TabKey,
};
use crate::interaction::{
    ActiveDrag, DragCommitOutcome, DragModifiers, DragSource, DragStatus, DragTarget, DragUpdate,
    DragViewport, DwellTimer, ExternalDragPreview, ExternalDragState, TabDropSlot, can_drag_source,
    can_drop_into_tab_gap, can_float_source, can_split_root, clamp_floating_bounds,
    collect_source_items, constrain_floating_position, drag_local_sample, resolve_surface_drop,
    step_active_drag, tab_header_enabled, to_external_target, update_dwell_timer,
};
use crate::layout::{
    LayoutMetrics, ResolvedGridShape, SolvedOverlay, SurfaceLayout, solve_surface,
};
use crate::model::{
    DockLayout, DockNode, EdgeDockSpec, ItemLocation, SurfaceKind, TabMemberInfo,
    ViewportPlacement, ZoomTarget,
};
#[cfg(feature = "serde")]
use crate::persistence::{DockDocument, ItemKeyMap, RestoreReport, UnknownKeyPolicy};
use crate::policy::{DockPolicy, LayoutConfig};
use crate::resize::{
    ActiveResize, ActiveResizeTarget, SplitterAdjustment, SplitterRange, apply_edge_dock_resize,
    apply_junction_delta, apply_splitter_adjustment, apply_splitter_delta,
    collect_layout_grid_shapes, compute_floating_resized_bounds, query_splitter_range,
    restore_weights_snapshot,
};
use crate::tree::{EdgeDock, NodeKind, Root, Surface, WorkspaceTree};
#[cfg(feature = "motion")]
use crate::{layout::MotionTracker, motion::MotionFrame};

/// Complete renderer-neutral docking workspace controller.
///
/// `Dockspace` owns layout topology, sizing constraints, active interactive gestures,
/// deferred close approval plans, optional motion trajectories, and multiview surface state.
/// Hosts supply container metrics, forward semantic intents, render [`SurfaceLayout`], and
/// execute drained [`DockEffect`]s.
#[derive(Clone, Debug)]
pub struct Dockspace {
    version: u64,
    tree: WorkspaceTree,
    policy: DockPolicy,
    config: LayoutConfig,
    close: CloseManager,
    active_drag: Option<ActiveDrag>,
    active_resize: Option<ActiveResize>,
    external_drag: Option<ExternalDragState>,
    #[cfg(feature = "motion")]
    motion: MotionTracker,
    last_surface_bounds: BTreeMap<SurfaceId, LogicalRect>,
    events: Vec<DockEvent>,
    effects: Vec<DockEffect>,
}

impl Dockspace {
    /// Creates a new workspace from a declarative [`DockLayout`] and [`DockPolicy`].
    pub fn from_layout(layout: DockLayout, policy: DockPolicy) -> Result<Self, DockError> {
        Self::from_layout_with_config(layout, policy, LayoutConfig::default())
    }

    /// Creates a new workspace with explicit [`LayoutConfig`].
    pub fn from_layout_with_config(
        layout: DockLayout,
        policy: DockPolicy,
        config: LayoutConfig,
    ) -> Result<Self, DockError> {
        let tree = WorkspaceTree::from_layout(layout)?;
        Ok(Self {
            version: 1,
            tree,
            policy,
            config,
            close: CloseManager::default(),
            active_drag: None,
            active_resize: None,
            external_drag: None,
            #[cfg(feature = "motion")]
            motion: MotionTracker::default(),
            last_surface_bounds: BTreeMap::new(),
            events: Vec::new(),
            effects: Vec::new(),
        })
    }

    /// Returns the monotonic version of the workspace layout and presentation state.
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// Borrows the current [`DockPolicy`].
    #[must_use]
    pub const fn policy(&self) -> &DockPolicy {
        &self.policy
    }

    /// Mutably borrows [`DockPolicy`] to adjust permissions dynamically.
    pub fn policy_mut(&mut self) -> &mut DockPolicy {
        &mut self.policy
    }

    /// Borrows the current [`LayoutConfig`].
    #[must_use]
    pub const fn config(&self) -> &LayoutConfig {
        &self.config
    }

    /// Mutably borrows [`LayoutConfig`].
    pub fn config_mut(&mut self) -> &mut LayoutConfig {
        &mut self.config
    }

    /// Drains all committed [`DockEvent`]s since the last drain.
    pub fn drain_events(&mut self) -> Vec<DockEvent> {
        std::mem::take(&mut self.events)
    }

    /// Drains all pending [`DockEffect`]s for the host to execute (e.g. open/close/move OS windows).
    pub fn drain_effects(&mut self) -> Vec<DockEffect> {
        std::mem::take(&mut self.effects)
    }

    /// Applies a compound edit atomically, including its events, effects, and gesture changes.
    ///
    /// The closure receives a staged workspace. Returning an error discards its changes.
    pub fn try_transaction<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, DockError>,
    ) -> Result<T, DockError> {
        let mut staged = self.clone();
        let value = f(&mut staged)?;
        *self = staged;
        Ok(value)
    }

    /// Exports the committed logical layout, using pre-gesture geometry during a resize.
    ///
    /// Transient interaction states — active drag gestures, active resize gestures, and temporary
    /// [`ZoomTarget`] maximization — are intentionally excluded from the returned durable [`DockLayout`].
    #[must_use]
    pub fn to_layout(&self) -> DockLayout {
        self.committed_tree().to_layout()
    }

    /// Replaces the workspace layout atomically, cancelling active gestures and pending closes,
    /// preserving monotonic node IDs, and emitting minimal diff effects for durable pop-out surfaces.
    pub fn reset_layout(&mut self, layout: DockLayout) -> Result<(), DockError> {
        if layout
            .surfaces
            .first()
            .is_none_or(|s| s.id != self.tree.primary_surface)
        {
            return Err(DockError::InvalidLayout(
                "primary surface id does not match workspace main surface",
            ));
        }
        let new_tree = WorkspaceTree::from_layout_with_counters(
            layout,
            self.tree.next_id(),
            self.tree.next_item_gen(),
        )?;
        // Gesture cancellation exclusively closes any active provisional ghost surface once.
        self.cancel_all_gestures();
        self.close.clear();
        #[cfg(feature = "motion")]
        {
            self.motion = MotionTracker::default();
        }
        let old_tree = std::mem::replace(&mut self.tree, new_tree);
        self.bump_layout_version();

        for sid in pop_out_surfaces(&old_tree).map(|(sid, _, _)| sid) {
            if !self.tree.surfaces.contains_key(&sid) {
                self.last_surface_bounds.remove(&sid);
                self.effects.push(DockEffect::CloseSurface { surface: sid });
            }
        }
        for (sid, placement, title) in pop_out_surfaces(&self.tree) {
            if let Some(old_surface) = old_tree.surfaces.get(&sid) {
                if let Some(next_placement) = placement
                    && old_surface.viewport_placement != Some(next_placement)
                {
                    self.effects.push(DockEffect::UpdateSurfacePlacement {
                        surface: sid,
                        placement: next_placement,
                    });
                }
                if surface_title(&old_tree, old_surface) != title {
                    self.effects.push(DockEffect::UpdateSurfaceTitle {
                        surface: sid,
                        title: title.map(str::to_owned),
                    });
                }
            } else {
                self.effects.push(DockEffect::OpenSurface {
                    surface: sid,
                    placement,
                    title: title.map(str::to_owned),
                });
            }
        }
        Ok(())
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

    // -------------------------------------------------------------------------
    // Queries
    // -------------------------------------------------------------------------

    /// Returns all surface IDs (excluding transient provisional tear-off surfaces).
    #[must_use]
    pub fn surfaces(&self) -> Vec<SurfaceId> {
        self.tree
            .surfaces
            .values()
            .filter(|s| s.kind != SurfaceKind::Provisional)
            .map(|s| s.id)
            .collect()
    }

    /// Returns the classification of `surface`, if it exists.
    #[must_use]
    pub fn surface_kind(&self, surface: SurfaceId) -> Option<SurfaceKind> {
        self.tree.surfaces.get(&surface).map(|s| s.kind)
    }

    /// Returns every application item owned by the workspace (including hidden and inactive tabs).
    #[must_use]
    pub fn all_items(&self) -> Vec<ItemId> {
        self.tree.all_items()
    }

    /// Returns currently active & visible items on `surface`.
    #[must_use]
    pub fn active_items(&self, surface: SurfaceId) -> Vec<ItemId> {
        self.tree.active_items_on_surface(surface)
    }

    /// Returns tab groups with visible members in model layout order for pane cycling.
    ///
    /// Traverses open edge docks, the main tree, then contained floats back to front.
    /// Visits only the active branch of a layout tab and respects surface zoom.
    /// Use [`SurfaceLayout::focusable_tabs_nodes`] to account for frame geometry,
    /// such as edge docks temporarily auto-collapsed to make room for the main area.
    pub fn focusable_tabs_nodes(&self, surface: SurfaceId) -> Vec<NodeId> {
        let Ok(surface) = self.tree.persistent_surface(surface) else {
            return Vec::new();
        };
        let mut nodes = Vec::new();
        if let Some(zoom) = surface.zoomed {
            let node = match zoom {
                ZoomTarget::Node(node) => Some(node),
                ZoomTarget::Root(root) => self.tree.roots.get(&root).map(|root| root.node),
                ZoomTarget::Item(_) => None,
            };
            if let Some(node) = node {
                self.tree.collect_focusable_tabs(node, &mut nodes);
            }
            return nodes;
        }
        let roots = surface
            .edge_docks
            .values()
            .filter(|dock| dock.open)
            .map(|dock| dock.root)
            .chain(surface.main_root)
            .chain(surface.contained.iter().map(|frame| frame.root));
        for root in roots {
            if let Some(root) = self.tree.roots.get(&root) {
                self.tree.collect_focusable_tabs(root.node, &mut nodes);
            }
        }
        nodes
    }

    /// Returns every application item currently hosted inside container `node` (empty if unknown).
    #[must_use]
    pub fn items_in_node(&self, node: NodeId) -> Vec<ItemId> {
        let mut items = Vec::new();
        if self.tree.nodes.contains_key(&node) {
            self.tree.collect_node_items(node, &mut items);
        }
        items
    }

    /// Returns all items in `root`, including inactive and hidden items (empty if unknown).
    pub fn items_in_root(&self, root: RootId) -> Vec<ItemId> {
        self.tree
            .roots
            .get(&root)
            .map_or_else(Vec::new, |root| self.items_in_node(root.node))
    }

    /// Returns the exact location and visibility/active state of `item`.
    #[must_use]
    pub fn item_location(&self, item: ItemId) -> Option<ItemLocation> {
        self.tree.item_location(item)
    }

    /// Returns whether `item` is present in the workspace and currently visible (not hidden).
    #[must_use]
    pub fn is_item_open(&self, item: ItemId) -> bool {
        self.tree.item_location(item).is_some_and(|loc| loc.visible)
    }

    /// Returns the main root ID on `surface`, or `None` if `surface` is unknown or currently empty.
    #[must_use]
    pub fn main_root(&self, surface: SurfaceId) -> Option<RootId> {
        self.tree.surfaces.get(&surface).and_then(|s| s.main_root)
    }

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

    /// Returns ordered members of a `Tabs` container.
    #[must_use]
    pub fn tabs_members(&self, tabs_node: NodeId) -> Option<Vec<TabMemberInfo>> {
        self.tree.tabs_members(tabs_node)
    }

    /// Returns the currently active zoom target on `surface`, if any.
    #[must_use]
    pub fn zoomed(&self, surface: SurfaceId) -> Option<ZoomTarget> {
        self.tree.surfaces.get(&surface).and_then(|s| s.zoomed)
    }

    /// Returns whether an edge dock on `(surface, side)` is currently open.
    #[must_use]
    pub fn is_edge_dock_open(&self, surface: SurfaceId, side: DockSide) -> bool {
        self.tree
            .surfaces
            .get(&surface)
            .and_then(|s| s.edge_docks.get(&side))
            .is_some_and(|d| d.open)
    }

    /// Returns whether an edge dock exists on `(surface, side)`.
    #[must_use]
    pub fn has_edge_dock(&self, surface: SurfaceId, side: DockSide) -> bool {
        self.tree
            .surfaces
            .get(&surface)
            .is_some_and(|s| s.edge_docks.contains_key(&side))
    }

    /// Returns the committed reopen extent of an edge dock, if present.
    #[must_use]
    pub fn edge_dock_size(&self, surface: SurfaceId, side: DockSide) -> Option<f64> {
        if let Some(ActiveResize::EdgeDock {
            surface: sid,
            side: dock_side,
            initial_stored_size,
            ..
        }) = &self.active_resize
            && (*sid, *dock_side) == (surface, side)
        {
            return Some(*initial_stored_size);
        }
        self.tree
            .surfaces
            .get(&surface)
            .and_then(|s| s.edge_docks.get(&side))
            .map(|d| d.size)
    }

    /// Returns whether any interactive drag or resize gesture is currently in progress.
    #[must_use]
    pub const fn has_active_gesture(&self) -> bool {
        self.active_drag.is_some() || self.active_resize.is_some()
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

    /// Returns whether an internal docking drag gesture is active.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.active_drag.is_some()
    }

    /// Returns the active internal drag source, if a drag is in progress.
    #[must_use]
    pub fn active_drag_source(&self) -> Option<DragSource> {
        self.active_drag.as_ref().map(|d| d.source)
    }

    /// Returns whether any asynchronous close approval plan is still pending.
    #[must_use]
    pub fn has_pending_closes(&self) -> bool {
        self.close
            .live_plans(&self.tree, &self.policy)
            .next()
            .is_some()
    }

    /// Returns whether `token` can still be resolved under the current layout and close policy.
    #[must_use]
    pub fn is_close_token_valid(&self, token: CloseToken) -> bool {
        self.close.is_token_valid(&self.tree, &self.policy, token)
    }

    /// Returns the live pending close plans with their outstanding approval tokens.
    #[must_use]
    pub fn pending_close_plans(&self) -> Vec<ClosePlan> {
        self.close.live_plans(&self.tree, &self.policy).collect()
    }

    /// Returns the earliest armed dwell-to-activate-tab deadline across internal and external drags.
    #[must_use]
    pub fn next_timer_deadline(&self) -> Option<Duration> {
        self.live_drag_dwell()
            .into_iter()
            .chain(self.live_external_dwell())
            .map(|(_, timer)| timer.deadline())
            .min()
    }

    // -------------------------------------------------------------------------
    // Pure & Animated Layout Solving
    // -------------------------------------------------------------------------

    /// Pure read-only static layout solve for `surface` (zero mutation, zero motion interpolation).
    pub fn solve(
        &self,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
    ) -> Result<SurfaceLayout, DockError> {
        let frozen = self.active_frozen_grids();
        let mut layout = solve_surface(
            &self.tree,
            &self.policy,
            &self.config,
            surface,
            bounds,
            direction,
            metrics,
            frozen,
        )?;
        layout.overlay = self.overlay_for_surface(&layout);
        Ok(layout)
    }

    /// Solves and records a static frame for `surface`, settling any in-flight surface motion.
    pub fn solve_frame(
        &mut self,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
    ) -> Result<SurfaceLayout, DockError> {
        #[cfg(feature = "motion")]
        self.settle_surface_motion(surface);
        let layout = self.solve(surface, bounds, direction, metrics)?;
        self.record_frame(&layout);
        Ok(layout)
    }

    /// Solves and records a frame for `surface`, advancing optional [`MotionFrame`] trajectories.
    ///
    /// Passing `None` is equivalent to [`Self::solve_frame`]. Direct resizing settles layout
    /// geometry immediately.
    #[cfg(feature = "motion")]
    pub fn solve_frame_animated(
        &mut self,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
        motion: Option<MotionFrame>,
    ) -> Result<SurfaceLayout, DockError> {
        use crate::layout::GuideClusterScope;

        let Some(frame) = motion else {
            return self.solve_frame(surface, bounds, direction, metrics);
        };
        self.sample_dwell_timers(frame.now);
        let solved =
            self.solve(surface, bounds, direction, metrics)
                .and_then(|mut layout| {
                    let direct = self
                        .active_resize
                        .as_ref()
                        .is_some_and(|resize| resize.surface() == surface);
                    let drop_preview_scope = self.active_drag.as_ref().and_then(|drag| match drag
                        .target
                    {
                        Some(DragTarget::Node {
                            surface: target,
                            node,
                            ..
                        }) if target == surface => Some(GuideClusterScope::LocalNode(node)),
                        Some(DragTarget::RootEdge {
                            surface: target,
                            root,
                            ..
                        }) if target == surface => Some(GuideClusterScope::OuterRoot(root)),
                        _ => None,
                    });
                    self.record_frame(&layout);
                    self.motion.animate(
                        &mut layout,
                        &self.tree,
                        &self.policy,
                        &self.config,
                        metrics,
                        frame,
                        direct,
                        drop_preview_scope,
                    )?;
                    Ok(layout)
                });
        if solved.is_err() {
            self.settle_surface_motion(surface);
        }
        solved
    }

    fn record_frame(&mut self, layout: &SurfaceLayout) {
        self.last_surface_bounds
            .insert(layout.surface, layout.bounds);
        let viewport = DragViewport::from(layout);
        if let Some(drag) = &mut self.active_drag
            && drag
                .viewport
                .is_some_and(|old| old.surface == viewport.surface && old != viewport)
        {
            drag.clear_target();
        }
        if self.external_drag.as_ref().is_some_and(|drag| {
            drag.viewport.surface == viewport.surface && drag.viewport != viewport
        }) {
            self.external_drag = None;
        }
        let gap_is_clipped = |overlay: &SolvedOverlay| {
            overlay
                .tab_gap
                .is_some_and(|gap| !layout.has_visible_tab_header(gap.tabs_node))
        };
        if let Some(drag) = &mut self.active_drag
            && drag.viewport == Some(viewport)
            && gap_is_clipped(&drag.overlay)
        {
            drag.invalidate_target();
        }
        if let Some(drag) = &mut self.external_drag
            && drag.viewport == viewport
            && gap_is_clipped(&drag.overlay)
        {
            drag.invalidate_target();
        }
        self.prune_dwell_timers(Some(layout));
    }

    /// Resets layout and overlay motion on all surfaces. The next frame starts at solved geometry.
    #[cfg(feature = "motion")]
    pub fn settle_motion(&mut self) {
        self.motion = MotionTracker::default();
    }

    /// Resets layout and overlay motion on one surface. The next frame starts at solved geometry.
    #[cfg(feature = "motion")]
    pub fn settle_surface_motion(&mut self, surface: SurfaceId) {
        self.motion.clear_surface(surface);
    }

    fn active_frozen_grids(&self) -> &BTreeMap<NodeId, ResolvedGridShape> {
        static EMPTY: BTreeMap<NodeId, ResolvedGridShape> = BTreeMap::new();
        match &self.active_resize {
            Some(
                ActiveResize::Splitter { frozen_grids, .. }
                | ActiveResize::Junction { frozen_grids, .. },
            ) => frozen_grids,
            _ => &EMPTY,
        }
    }

    fn overlay_for_surface(&self, layout: &SurfaceLayout) -> Option<SolvedOverlay> {
        let viewport = DragViewport::from(layout);
        let (mut overlay, dwell) = if let Some(drag) = &self.active_drag
            && drag.viewport == Some(viewport)
        {
            (drag.overlay.clone(), self.live_drag_dwell())
        } else if let Some(ext) = &self.external_drag
            && ext.viewport == viewport
        {
            (ext.overlay.clone(), self.live_external_dwell())
        } else {
            return None;
        };
        if let Some(gap) = &mut overlay.tab_gap {
            if !layout.has_visible_tab_header(gap.tabs_node) {
                return Some(SolvedOverlay {
                    drop_allowed: false,
                    is_external_drag: overlay.is_external_drag,
                    ..SolvedOverlay::default()
                });
            }
            if let Some(header) = layout
                .all_tabs()
                .find(|tabs| tabs.node == gap.tabs_node)
                .and_then(|tabs| tabs.header_bounds)
            {
                gap.header_bounds = header;
            }
        }
        overlay.hovered_tab_dwell = dwell
            .filter(|(_, timer)| layout.has_visible_tab_header(timer.tabs_node))
            .map(|(_, timer)| timer.indicator());
        Some(overlay)
    }

    // -------------------------------------------------------------------------
    // Direct Semantic Commands
    // -------------------------------------------------------------------------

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

    fn select_tab_internal(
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
            self.bump_layout_version();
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
        self.bump_layout_version();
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

    /// Toggles a collapsible edge dock open or closed, returning its new open state.
    pub fn toggle_edge_dock(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
    ) -> Result<bool, DockError> {
        if !self.policy.allow_edge_dock_toggle {
            return Err(DockError::PolicyRejected("edge dock toggle is disabled"));
        }
        self.tree.persistent_surface(surface)?;
        let Some(surf) = self.tree.surfaces.get_mut(&surface) else {
            return Err(DockError::UnknownSurface(surface));
        };
        let Some(dock) = surf.edge_docks.get_mut(&side) else {
            return Err(DockError::InvalidLayout("edge dock not present"));
        };
        if dock.open && !dock.collapsible {
            return Ok(true);
        }
        dock.open = !dock.open;
        let open = dock.open;
        self.discard_drop_target(surface);
        self.events.push(DockEvent::EdgeDockToggled {
            surface,
            side,
            open,
        });
        self.bump_layout_version();
        Ok(open)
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
            return Ok(false);
        }
        let next = self.toggle_edge_dock(surface, side)?;
        Ok(next != current)
    }

    /// Sets an edge dock's open logical extent.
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
        self.tree.persistent_surface(surface)?;
        let Some(surf) = self.tree.surfaces.get_mut(&surface) else {
            return Err(DockError::UnknownSurface(surface));
        };
        let Some(dock) = surf.edge_docks.get_mut(&side) else {
            return Err(DockError::InvalidLayout("edge dock not present"));
        };
        let clamped = dock.max_size.map_or(extent.max(dock.min_size), |m| {
            extent.clamp(dock.min_size, m)
        });
        dock.size = clamped;
        self.discard_drop_target(surface);
        self.bump_layout_version();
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
            self.bump_layout_version();
        }
        Ok(())
    }

    /// Exits temporary zoom on `surface`.
    pub fn unzoom(&mut self, surface: SurfaceId) -> Result<bool, DockError> {
        self.tree.persistent_surface(surface)?;
        let changed = self.clear_zoom(surface);
        if changed {
            self.bump_layout_version();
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

    // -------------------------------------------------------------------------
    // Programmatic Multi-Window Pop-Out & Dock-Back
    // -------------------------------------------------------------------------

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

    // -------------------------------------------------------------------------
    // Async Deferred Close Approval
    // -------------------------------------------------------------------------

    /// Requests closing `scope` (item, tabs node, floating root, or pop-out surface).
    pub fn request_close(&mut self, scope: CloseScope) -> Result<CloseOutcome, DockError> {
        if let CloseScope::Surface(surface) = scope {
            self.tree.persistent_surface(surface)?;
        }
        match self.close.evaluate(&self.tree, &self.policy, scope)? {
            EvaluatedClose::Existing(plan) => Ok(CloseOutcome::Pending(plan)),
            EvaluatedClose::Vetoed => Ok(CloseOutcome::Vetoed),
            EvaluatedClose::Immediate { items } => {
                let closed = self.execute_close(&items)?;
                Ok(CloseOutcome::Closed { items: closed })
            }
            EvaluatedClose::Pending(plan) => {
                self.events.push(DockEvent::ClosePending {
                    request: plan.request_id,
                    items: plan.pending_items.iter().map(|i| i.item).collect(),
                });
                Ok(CloseOutcome::Pending(plan))
            }
        }
    }

    /// Resolves one [`CloseToken`] from a pending [`crate::ClosePlan`].
    pub fn resolve_close(&mut self, token: CloseToken, decision: CloseDecision) -> CloseResolution {
        match self
            .close
            .resolve(&self.tree, &self.policy, token, decision)
        {
            ResolvedAction::Stale => CloseResolution::Stale,
            ResolvedAction::Waiting {
                request_id,
                remaining,
            } => CloseResolution::Waiting {
                request_id,
                remaining,
            },
            ResolvedAction::Cancelled { request_id } => {
                self.events.push(DockEvent::CloseCancelled {
                    request: request_id,
                });
                CloseResolution::Cancelled { request_id }
            }
            ResolvedAction::Execute {
                request_id,
                scope,
                items,
            } => {
                let Ok(closed_items) = self.execute_close(&items) else {
                    return CloseResolution::Stale;
                };
                let closed_surface = match scope {
                    CloseScope::Surface(sid) if !self.tree.surfaces.contains_key(&sid) => Some(sid),
                    _ => None,
                };
                CloseResolution::Completed {
                    request_id,
                    closed_items,
                    closed_surface,
                }
            }
        }
    }

    fn execute_close(&mut self, items: &[ItemId]) -> Result<Vec<ItemId>, DockError> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let mut staged = self.committed_tree_clone();
        for &item in items {
            staged.remove_item(item)?;
        }
        self.commit_structural_edit(staged)?;
        let items = items.to_vec();
        self.events.push(DockEvent::ItemsClosed {
            items: items.clone(),
        });
        self.bump_layout_version();
        Ok(items)
    }

    // -------------------------------------------------------------------------
    // Discrete & Interactive Resizing
    // -------------------------------------------------------------------------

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
            self.commit_tree(staged);
        } else if changed {
            self.tree = staged;
        }
        if changed {
            self.bump_layout_version();
        }
        Ok(changed)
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
        let frozen_grids = collect_layout_grid_shapes(&layout, &BTreeMap::new());
        self.cancel_all_gestures();
        self.active_resize = Some(ActiveResize::Splitter {
            surface,
            splitter,
            axis: solved.axis,
            origin,
            direction,
            surface_bounds,
            initial_weights: BTreeMap::new(),
            frozen_grids,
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
        let frozen_grids = collect_layout_grid_shapes(&layout, &BTreeMap::new());
        self.cancel_all_gestures();
        self.active_resize = Some(ActiveResize::Junction {
            surface,
            junction,
            origin,
            direction,
            surface_bounds,
            initial_weights: BTreeMap::new(),
            frozen_grids,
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
        let initial_displayed_extent = layout
            .edge_docks
            .iter()
            .find(|d| d.side == side)
            .map_or(initial_stored_size, |d| d.bounds.axis_extent(side.axis()));
        self.cancel_all_gestures();
        self.active_resize = Some(ActiveResize::EdgeDock {
            surface,
            side,
            direction,
            surface_bounds,
            origin,
            initial_stored_size,
            initial_displayed_extent,
            started_open,
        });
        Ok(())
    }

    /// Starts moving a contained floating frame by its title bar.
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
        let initial_displayed_bounds = self.displayed_floating_bounds(surface, initial_bounds)?;
        self.cancel_all_gestures();
        let _ = self.bring_floating_to_front(surface, floating);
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
        let initial_displayed_bounds = self.displayed_floating_bounds(surface, initial_bounds)?;
        self.cancel_all_gestures();
        let _ = self.bring_floating_to_front(surface, floating);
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
        let Some(mut active) = self.active_resize.take() else {
            return Err(DockError::GestureConflict("no active resize session"));
        };
        let result = match &mut active {
            ActiveResize::Splitter {
                surface,
                splitter,
                axis,
                origin,
                direction,
                surface_bounds,
                initial_weights,
                frozen_grids,
            } => {
                restore_weights_snapshot(&mut self.tree, initial_weights);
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
                    frozen_grids,
                    Some(initial_weights),
                )
            }
            ActiveResize::Junction {
                surface,
                junction,
                origin,
                direction,
                surface_bounds,
                initial_weights,
                frozen_grids,
            } => {
                restore_weights_snapshot(&mut self.tree, initial_weights);
                let dx_raw = pointer.x() - origin.x();
                let dx = if *direction == LayoutDirection::Rtl {
                    -dx_raw
                } else {
                    dx_raw
                };
                let dy = pointer.y() - origin.y();
                apply_junction_delta(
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
                    frozen_grids,
                    initial_weights,
                )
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
            ),
            ActiveResize::FloatingMove {
                surface,
                floating,
                origin,
                initial_displayed_bounds,
                ..
            } => {
                let dx = pointer.x() - origin.x();
                let dy = pointer.y() - origin.y();
                initial_displayed_bounds
                    .translate(dx, dy)
                    .map_err(DockError::from)
                    .and_then(|bounds| self.clamped_floating_bounds(*surface, bounds))
                    .map(|bounds| self.write_floating_bounds(*surface, *floating, bounds))
            }
            ActiveResize::FloatingResize {
                surface,
                floating,
                edge,
                origin,
                initial_displayed_bounds,
                ..
            } => {
                let dx = pointer.x() - origin.x();
                let dy = pointer.y() - origin.y();
                compute_floating_resized_bounds(
                    *initial_displayed_bounds,
                    *edge,
                    dx,
                    dy,
                    self.last_surface_bounds.get(surface).copied(),
                    &self.config,
                )
                .map(|bounds| self.write_floating_bounds(*surface, *floating, bounds))
            }
        };
        self.active_resize = Some(active);
        result
    }

    /// Commits the active resize/move gesture and emits durable layout notifications.
    pub fn commit_resize(&mut self) -> Result<bool, DockError> {
        let Some(active) = self.active_resize.take() else {
            return Ok(false);
        };
        #[cfg(feature = "motion")]
        self.settle_surface_motion(active.surface());
        match active {
            ActiveResize::EdgeDock {
                surface,
                side,
                started_open,
                ..
            } => {
                let now_open = self.is_edge_dock_open(surface, side);
                if now_open != started_open {
                    self.events.push(DockEvent::EdgeDockToggled {
                        surface,
                        side,
                        open: now_open,
                    });
                }
                self.bump_layout_version();
            }
            ActiveResize::FloatingMove {
                surface, floating, ..
            }
            | ActiveResize::FloatingResize {
                surface, floating, ..
            } => {
                if let Some(bounds) = self
                    .tree
                    .surfaces
                    .get(&surface)
                    .and_then(|s| s.contained.iter().find(|f| f.id == floating))
                    .map(|f| f.bounds)
                {
                    self.events.push(DockEvent::FloatingUpdated {
                        surface,
                        floating,
                        bounds,
                    });
                }
                self.bump_layout_version();
            }
            ActiveResize::Splitter { .. } | ActiveResize::Junction { .. } => {
                self.bump_layout_version();
            }
        }
        Ok(true)
    }

    /// Cancels the active resize/move gesture and restores exact pre-gesture geometry/weights.
    pub fn cancel_resize(&mut self) -> bool {
        let Some(active) = self.active_resize.take() else {
            return false;
        };
        active.restore(&mut self.tree);
        #[cfg(feature = "motion")]
        self.settle_surface_motion(active.surface());
        true
    }

    // -------------------------------------------------------------------------
    // Intent-Driven Drag-and-Drop & External Data Drag
    // -------------------------------------------------------------------------

    /// Checks whether `source` can begin an interactive docking drag.
    pub fn can_drag(&self, source: DragSource) -> Result<(), DockError> {
        self.validate_drag_source(source).map(|_| ())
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

    /// Starts a docking drag and returns the surface that owns `source`.
    /// Any explicit floating size must have finite, strictly positive dimensions.
    pub fn begin_drag(
        &mut self,
        source: DragSource,
        grab_offset: LogicalPoint,
        floating_size: Option<(f64, f64)>,
    ) -> Result<SurfaceId, DockError> {
        let source_surface = self.validate_drag_source(source)?;
        let size = floating_size.unwrap_or((360.0, 260.0));
        if !size.0.is_finite() || !size.1.is_finite() || size.0 <= 0.0 || size.1 <= 0.0 {
            return Err(DockError::InvalidLayout(
                "drag floating size must be finite and positive",
            ));
        }
        self.cancel_all_gestures();
        // Settle in-flight motion so drag hit-testing and painted geometry agree.
        #[cfg(feature = "motion")]
        self.settle_surface_motion(source_surface);
        self.active_drag = Some(ActiveDrag {
            source,
            grab_offset,
            floating_size: size,
            viewport: None,
            modifiers: DragModifiers::default(),
            target: None,
            overlay: SolvedOverlay {
                drop_allowed: false,
                ..SolvedOverlay::default()
            },
            dwell: None,
            #[cfg(feature = "multiview")]
            provisional: None,
        });
        Ok(source_surface)
    }

    /// Commits an active floating-frame move and starts a docking drag for the frame atomically.
    pub fn transition_floating_move_to_drag(
        &mut self,
        grab_offset: LogicalPoint,
        floating_size: Option<(f64, f64)>,
    ) -> Result<SurfaceId, DockError> {
        self.try_transaction(|staged| {
            let Some(ActiveResize::FloatingMove { floating, .. }) = staged.active_resize else {
                return Err(DockError::GestureConflict("no active floating move"));
            };
            staged.commit_resize()?;
            staged.begin_drag(DragSource::Floating(floating), grab_offset, floating_size)
        })
    }

    /// Updates an active docking drag with the latest pointer/desktop observation.
    pub fn update_drag(
        &mut self,
        update: &DragUpdate,
        metrics: &dyn LayoutMetrics,
    ) -> Result<DragStatus, DockError> {
        let Some(mut drag) = self.active_drag.take() else {
            return Err(DockError::GestureConflict("no active drag session"));
        };
        let result = step_active_drag(
            &mut self.tree,
            &self.policy,
            &self.config,
            &mut drag,
            update,
            metrics,
        );
        if let Ok(status) = &result {
            drag.modifiers = update.modifiers;
            if let Some((surface, _, bounds)) = drag_local_sample(update) {
                self.last_surface_bounds.insert(surface, bounds);
            }
            self.effects.extend(status.effects.iter().cloned());
        } else {
            drag.clear_target();
            #[cfg(feature = "multiview")]
            if update.desktop.is_none() {
                drag.hide_provisional(&mut self.effects);
            }
        }
        self.active_drag = Some(drag);
        result
    }

    /// Fires elapsed dwell-to-activate-tab timers after rechecking visibility and live drop policy.
    /// Dwell selection advances layout version and events without changing keyboard focus.
    pub fn poll_timers(&mut self, now: Duration) -> bool {
        self.sample_dwell_timers(now);
        let internal = self
            .active_drag
            .as_mut()
            .and_then(|drag| drag.dwell.take_if(|timer| now >= timer.deadline()));
        let internal_fired = internal.is_some_and(|timer| {
            self.select_tab_internal(timer.tabs_node, timer.tab, false)
                .unwrap_or(false)
        });
        let external = self
            .external_drag
            .as_mut()
            .and_then(|drag| drag.dwell.take_if(|timer| now >= timer.deadline()));
        let external_fired = external.is_some_and(|timer| {
            self.select_tab_internal(timer.tabs_node, timer.tab, false)
                .unwrap_or(false)
        });
        internal_fired || external_fired
    }

    fn sample_dwell_timers(&mut self, now: Duration) {
        self.prune_dwell_timers(None);
        if let Some(timer) = self
            .active_drag
            .as_mut()
            .and_then(|drag| drag.dwell.as_mut())
        {
            timer.sample(now);
        }
        if let Some(timer) = self
            .external_drag
            .as_mut()
            .and_then(|drag| drag.dwell.as_mut())
        {
            timer.sample(now);
        }
    }

    fn live_drag_dwell(&self) -> Option<(SurfaceId, DwellTimer)> {
        let drag = self.active_drag.as_ref()?;
        let timer = drag.dwell?;
        let surface = drag.viewport?.surface;
        (!drag.modifiers.suppress_docking
            && drag.overlay.drop_allowed
            && can_drag_source(&self.tree, &self.policy, drag.source)
            && self.dwell_target_is_valid(surface, timer, Some(drag.source)))
        .then_some((surface, timer))
    }

    fn live_external_dwell(&self) -> Option<(SurfaceId, DwellTimer)> {
        let drag = self.external_drag.as_ref()?;
        let timer = drag.dwell?;
        let surface = drag.viewport.surface;
        (drag.overlay.drop_allowed && self.dwell_target_is_valid(surface, timer, None))
            .then_some((surface, timer))
    }

    fn dwell_target_is_valid(
        &self,
        surface: SurfaceId,
        timer: DwellTimer,
        source: Option<DragSource>,
    ) -> bool {
        timer.can_activate(&self.tree, &self.policy, self.zoomed(surface))
            && can_drop_into_tab_gap(&self.tree, &self.policy, source, timer.tabs_node)
            && self
                .focusable_tabs_nodes(surface)
                .contains(&timer.tabs_node)
    }

    fn prune_dwell_timers(&mut self, layout: Option<&SurfaceLayout>) {
        let visible_in_frame = |&(surface, timer): &(SurfaceId, DwellTimer)| {
            layout.is_none_or(|layout| {
                layout.surface != surface || layout.has_visible_tab_header(timer.tabs_node)
            })
        };
        let internal = self.live_drag_dwell().filter(visible_in_frame);
        if let Some(drag) = &mut self.active_drag {
            drag.dwell = internal.map(|(_, timer)| timer);
        }
        let external = self.live_external_dwell().filter(visible_in_frame);
        if let Some(drag) = &mut self.external_drag {
            drag.dwell = external.map(|(_, timer)| timer);
        }
    }

    /// Commits the active docking drag at its current resolved target atomically,
    /// re-validating live policy and target reachability before detaching the source.
    #[allow(clippy::too_many_lines)]
    pub fn commit_drag(&mut self) -> Result<DragCommitOutcome, DockError> {
        let Some(drag) = &self.active_drag else {
            return Ok(DragCommitOutcome::NoOp);
        };
        let Some(target) = drag.target else {
            self.cancel_all_gestures();
            return Ok(DragCommitOutcome::NoOp);
        };
        let source = drag.source;
        self.can_drag(source)?;
        let merge_tabs = !drag.modifiers.preserve_group_as_layout_tab;

        match target {
            DragTarget::TabGap {
                surface,
                tabs_node,
                index,
            } => {
                if let DragSource::Tab { tabs, key } = source
                    && tabs == tabs_node
                {
                    self.validate_node_drop(surface, tabs_node)?;
                    let mut staged = self.committed_tree_clone();
                    let old_index = match staged.nodes.get(&tabs).map(|n| &n.kind) {
                        Some(NodeKind::Tabs { children, .. }) => {
                            children.iter().position(|entry| entry.key == key)
                        }
                        _ => None,
                    };
                    let index = if old_index.is_some_and(|old| index > old) {
                        index - 1
                    } else {
                        index
                    };
                    let changed = staged.reorder_tab(tabs, key, index)?;
                    self.commit_tree(staged);
                    if changed {
                        self.bump_layout_version();
                    }
                    return Ok(DragCommitOutcome::Docked);
                }
                self.commit_node_drop(
                    source,
                    surface,
                    tabs_node,
                    DropZone::Center,
                    Some(index),
                    merge_tabs,
                )
            }
            DragTarget::Node {
                surface,
                node,
                zone,
            } => self.commit_node_drop(source, surface, node, zone, None, merge_tabs),
            DragTarget::RootEdge {
                surface,
                root,
                side,
            } => {
                let target = self.tree.persistent_surface(surface)?;
                if !WorkspaceTree::surface_roots(target).any(|id| id == root) {
                    return Err(DockError::UnknownRoot(root));
                }
                self.dock_source_at_root_edge(source, root, side)?;
                Ok(DragCommitOutcome::Docked)
            }
            DragTarget::EmptySurface { surface } => {
                if self.tree.persistent_surface(surface)?.main_root.is_some() {
                    return Err(DockError::InvalidMove("drop surface is no longer empty"));
                }
                let mut staged = self.committed_tree_clone();
                let (payload, title) = Self::detach_drag_source_from(&mut staged, source)?;
                let placed = if matches!(source, DragSource::Pane(_)) {
                    payload
                } else {
                    staged.ensure_dockable_split_child(payload, title.clone())?
                };
                staged.install_main_root(surface, placed, title)?;
                self.commit_structural_edit(staged)?;
                self.bump_layout_version();
                Ok(DragCommitOutcome::Docked)
            }
            DragTarget::ContainedFloat { surface, bounds } => {
                let target = self.tree.persistent_surface(surface)?;
                if let DragSource::Floating(floating) = source
                    && let Some(index) = target.contained.iter().position(|f| f.id == floating)
                {
                    self.can_float(source)?;
                    let bounds = self.clamped_floating_bounds(surface, bounds)?;
                    let mut staged = self.committed_tree_clone();
                    let surf = staged
                        .surfaces
                        .get_mut(&surface)
                        .ok_or(DockError::UnknownSurface(surface))?;
                    let mut frame = surf.contained.remove(index);
                    frame.bounds = bounds;
                    surf.contained.push(frame);
                    self.commit_tree(staged);
                    self.events.push(DockEvent::FloatingUpdated {
                        surface,
                        floating,
                        bounds,
                    });
                    self.bump_layout_version();
                    return Ok(DragCommitOutcome::Floated(floating));
                }
                self.float_source(source, surface, bounds, None)
                    .map(DragCommitOutcome::Floated)
            }
            #[cfg(feature = "multiview")]
            DragTarget::NativeTearOff { outer_bounds, .. } => {
                let placement = drag
                    .provisional
                    .and_then(|p| self.tree.surfaces.get(&p.surface))
                    .and_then(|s| s.viewport_placement)
                    .unwrap_or_else(|| ViewportPlacement::physical(outer_bounds));
                let popped = self.pop_out_with_placement(source, Some(placement), None)?;
                self.effects
                    .push(DockEffect::ActivateSurface { surface: popped });
                Ok(DragCommitOutcome::PoppedOut(popped))
            }
        }
    }

    /// Cancels an active docking drag, leaving the workspace untouched and closing any provisional preview.
    pub fn cancel_drag(&mut self) -> bool {
        let Some(drag) = self.active_drag.take() else {
            return false;
        };
        self.cleanup_provisional(&drag);
        true
    }

    fn discard_drop_target(&mut self, surface: SurfaceId) {
        self.revalidate_drag_targets(surface, None);
    }

    fn revalidate_drag_targets(&mut self, surface: SurfaceId, dwell_tabs: Option<NodeId>) {
        let retained_gap = dwell_tabs.filter(|&node| {
            tab_header_enabled(&self.tree, &self.policy, node, self.zoomed(surface))
                && self.focusable_tabs_nodes(surface).contains(&node)
        });
        let keep_gap = |overlay: &SolvedOverlay, source| {
            retained_gap.is_some_and(|node| {
                overlay.tab_gap.is_some_and(|gap| gap.tabs_node == node)
                    && can_drop_into_tab_gap(&self.tree, &self.policy, source, node)
            })
        };
        if let Some(drag) = &mut self.active_drag
            && drag.viewport.is_some_and(|v| v.surface == surface)
        {
            if keep_gap(&drag.overlay, Some(drag.source)) {
                drag.dwell = None;
            } else {
                drag.invalidate_target();
            }
        }
        if let Some(drag) = &mut self.external_drag
            && drag.viewport.surface == surface
        {
            if keep_gap(&drag.overlay, None) {
                drag.dwell = None;
            } else {
                drag.invalidate_target();
            }
        }
    }

    /// Queries 5-way `DropGuides` & dwell-to-activate-tab for an external data drag (`AnyDrag`),
    /// without mutating workspace topology.
    #[allow(clippy::too_many_arguments)]
    pub fn update_external_drag(
        &mut self,
        surface: SurfaceId,
        local_pos: LogicalPoint,
        surface_bounds: LogicalRect,
        direction: LayoutDirection,
        tab_slot: Option<TabDropSlot>,
        metrics: &dyn LayoutMetrics,
        now: Duration,
    ) -> Result<ExternalDragPreview, DockError> {
        let previous = self.external_drag.take();
        self.tree.persistent_surface(surface)?;
        let empty_frozen = BTreeMap::new();
        let layout = solve_surface(
            &self.tree,
            &self.policy,
            &self.config,
            surface,
            surface_bounds,
            direction,
            metrics,
            &empty_frozen,
        )?;
        let viewport = DragViewport::from(&layout);
        let mut dwell = previous
            .filter(|drag| drag.viewport == viewport)
            .and_then(|drag| drag.dwell);
        let (target, mut overlay) = resolve_surface_drop(
            &self.tree,
            &self.policy,
            &self.config,
            &layout,
            local_pos,
            tab_slot,
            None,
            None,
            true,
        );
        let next_timer =
            update_dwell_timer(&self.tree, &self.config, &mut dwell, target, tab_slot, now);
        let external_target = target.and_then(to_external_target);
        overlay.is_external_drag = true;
        self.external_drag = Some(ExternalDragState {
            viewport,
            target: external_target,
            overlay: overlay.clone(),
            dwell,
        });
        overlay.hovered_tab_dwell = dwell.map(DwellTimer::indicator);
        Ok(ExternalDragPreview {
            target: external_target,
            overlay,
            next_timer,
        })
    }

    /// Clears any active external data drag overlay and returns the last resolved target.
    pub fn clear_external_drag(&mut self) -> Option<crate::interaction::ExternalDropTarget> {
        self.external_drag.take().and_then(|e| e.target)
    }

    /// Cancels all active internal drags, resizes, and external drag overlays.
    pub fn cancel_all_gestures(&mut self) {
        self.cancel_drag();
        self.cancel_resize();
        self.external_drag = None;
    }

    // -------------------------------------------------------------------------
    // Persistence (`feature = "serde"`)
    // -------------------------------------------------------------------------

    /// Captures a durable [`DockDocument`] using external item keys in `keys`.
    #[cfg(feature = "serde")]
    pub fn save_document(
        &self,
        keys: &ItemKeyMap,
        app_version: Option<u32>,
    ) -> Result<DockDocument, DockError> {
        DockDocument::from_layout(&self.to_layout(), keys, app_version)
    }

    /// Restores a [`DockDocument`], updating `keys` atomically only on success and returning a [`RestoreReport`].
    #[cfg(feature = "serde")]
    pub fn load_document(
        &mut self,
        document: DockDocument,
        keys: &mut ItemKeyMap,
        is_known: impl FnMut(&crate::persistence::ExternalKey) -> bool,
    ) -> Result<RestoreReport, DockError> {
        self.load_document_with_policy(document, keys, UnknownKeyPolicy::KeepVisible, is_known)
    }

    /// Restores a [`DockDocument`] with an explicit [`UnknownKeyPolicy`], leaving `keys` untouched if restoration fails.
    #[cfg(feature = "serde")]
    pub fn load_document_with_policy(
        &mut self,
        document: DockDocument,
        keys: &mut ItemKeyMap,
        unknown_policy: UnknownKeyPolicy,
        is_known: impl FnMut(&crate::persistence::ExternalKey) -> bool,
    ) -> Result<RestoreReport, DockError> {
        let mut staged_keys = keys.clone();
        let (layout, report) =
            document.into_layout_with_policy(&mut staged_keys, unknown_policy, is_known)?;
        self.reset_layout(layout)?;
        *keys = staged_keys;
        Ok(report)
    }

    // -------------------------------------------------------------------------
    // Internal helpers
    // -------------------------------------------------------------------------

    fn committed_tree_clone(&self) -> WorkspaceTree {
        let mut tree = self.tree.clone();
        if let Some(resize) = &self.active_resize {
            resize.restore(&mut tree);
        }
        tree
    }

    fn committed_tree(&self) -> Cow<'_, WorkspaceTree> {
        if self.active_resize.is_some() {
            Cow::Owned(self.committed_tree_clone())
        } else {
            Cow::Borrowed(&self.tree)
        }
    }

    fn commit_tree(&mut self, mut staged: WorkspaceTree) {
        self.cancel_all_gestures();
        // The staged tree may still contain the provisional surface just closed by cancellation.
        staged
            .surfaces
            .retain(|_, surface| surface.kind != SurfaceKind::Provisional);
        self.tree = staged;
    }

    fn commit_structural_edit(&mut self, mut staged: WorkspaceTree) -> Result<(), DockError> {
        let report = staged.normalize()?;
        self.commit_tree(staged);
        self.emit_normalize_report(report);
        Ok(())
    }

    fn commit_dock_edit_revealing_payload(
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

    fn stage_item_insertion(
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

    fn displayed_floating_bounds(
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

    fn clamped_floating_bounds(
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

    fn write_floating_bounds(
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
            &BTreeMap::new(),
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

    fn commit_node_drop(
        &mut self,
        source: DragSource,
        surface: SurfaceId,
        node: NodeId,
        zone: DropZone,
        index: Option<usize>,
        merge_tabs: bool,
    ) -> Result<DragCommitOutcome, DockError> {
        self.validate_node_drop(surface, node)?;
        self.validate_dock_target(source, node, zone)?;
        let staged = self.stage_source_move_into_node(source, node, zone, index, merge_tabs)?;
        let exit_zoom = match self.zoomed(surface) {
            Some(ZoomTarget::Item(_)) => true,
            Some(ZoomTarget::Node(target)) => target == node && zone != DropZone::Center,
            _ => false,
        };
        if exit_zoom {
            let moved_items = collect_source_items(&self.tree, source);
            self.commit_dock_edit_revealing_payload(staged, surface, &moved_items)?;
        } else {
            self.commit_structural_edit(staged)?;
        }
        self.bump_layout_version();
        Ok(DragCommitOutcome::Docked)
    }

    fn stage_source_move_into_node(
        &self,
        source: DragSource,
        node: NodeId,
        zone: DropZone,
        index: Option<usize>,
        merge_tabs: bool,
    ) -> Result<WorkspaceTree, DockError> {
        let mut staged = self.committed_tree_clone();
        let (payload, title) = Self::detach_drag_source_from(&mut staged, source)?;
        let wrap_pane = !matches!(source, DragSource::Pane(_));
        staged.dock_node_into_target(payload, title, node, zone, index, merge_tabs, wrap_pane)?;
        Ok(staged)
    }

    fn validate_node_drop(&self, surface: SurfaceId, node: NodeId) -> Result<(), DockError> {
        let target = self.tree.persistent_surface(surface)?;
        if !WorkspaceTree::surface_roots(target).any(|id| self.tree.root_contains_node(id, node)) {
            return Err(DockError::UnknownNode(node));
        }
        Ok(())
    }

    fn validate_center_drop(&self, node: NodeId) -> Result<(), DockError> {
        if !matches!(
            self.tree.nodes.get(&node).map(|n| &n.kind),
            Some(NodeKind::Pane { .. } | NodeKind::Tabs { .. } | NodeKind::Grid { .. })
        ) {
            return Err(DockError::InvalidMove(
                "center drop requires a Tabs, Pane, or Grid target",
            ));
        }
        if !crate::interaction::can_drop_at_center(&self.tree, &self.policy, node) {
            return Err(DockError::PolicyRejected("policy forbids center drop"));
        }
        Ok(())
    }

    fn validate_split_drop(&self, node: NodeId) -> Result<(), DockError> {
        if !crate::interaction::can_split_node(&self.tree, &self.policy, node) {
            return Err(DockError::PolicyRejected("policy forbids split drop"));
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

    fn validate_dock_target(
        &self,
        source: DragSource,
        node: NodeId,
        zone: DropZone,
    ) -> Result<(), DockError> {
        self.validate_class_affinity(source, node)?;
        if zone == DropZone::Center {
            self.validate_center_drop(node)
        } else {
            self.validate_split_drop(node)
        }
    }

    fn validate_class_affinity(&self, source: DragSource, node: NodeId) -> Result<(), DockError> {
        if !crate::interaction::can_dock_source_onto_node(
            &self.tree,
            &self.policy,
            Some(source),
            node,
        ) {
            return Err(DockError::PolicyRejected(
                "docking class affinity forbids dropping here",
            ));
        }
        Ok(())
    }

    fn validate_root_class_affinity(
        &self,
        source: DragSource,
        root: RootId,
    ) -> Result<(), DockError> {
        if !crate::interaction::can_dock_source_onto_root(
            &self.tree,
            &self.policy,
            Some(source),
            root,
        ) {
            return Err(DockError::PolicyRejected(
                "docking class affinity forbids dropping on this root",
            ));
        }
        Ok(())
    }

    fn validate_docking(&self) -> Result<(), DockError> {
        if self.policy.locked || !self.policy.allow_docking {
            return Err(DockError::PolicyRejected("docking is disabled"));
        }
        Ok(())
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

    fn validate_drag_source(&self, source: DragSource) -> Result<SurfaceId, DockError> {
        self.validate_docking()?;
        let surface = match source {
            DragSource::Pane(node) => {
                if !matches!(
                    self.tree.nodes.get(&node).map(|n| &n.kind),
                    Some(NodeKind::Pane { .. })
                ) {
                    return Err(DockError::UnknownNode(node));
                }
                self.surface_of_node(node)?
            }
            DragSource::Tab { tabs, key } => {
                let Some(NodeKind::Tabs { children, .. }) =
                    self.tree.nodes.get(&tabs).map(|n| &n.kind)
                else {
                    return Err(DockError::UnknownNode(tabs));
                };
                if !children.iter().any(|entry| entry.key == key) {
                    return Err(DockError::InvalidLayout("dragged tab key not in container"));
                }
                self.surface_of_node(tabs)?
            }
            DragSource::Tabs(node) => {
                if !matches!(
                    self.tree.nodes.get(&node).map(|n| &n.kind),
                    Some(NodeKind::Tabs { .. })
                ) {
                    return Err(DockError::UnknownNode(node));
                }
                self.surface_of_node(node)?
            }
            DragSource::Root(root) => self
                .tree
                .surfaces
                .values()
                .find(|s| WorkspaceTree::surface_roots(s).any(|id| id == root))
                .map(|s| s.id)
                .ok_or(DockError::UnknownRoot(root))?,
            DragSource::Floating(floating) => self
                .tree
                .surfaces
                .values()
                .find(|s| s.contained.iter().any(|f| f.id == floating))
                .map(|s| s.id)
                .ok_or(DockError::UnknownFloating(floating))?,
        };
        self.tree.persistent_surface(surface)?;
        if !can_drag_source(&self.tree, &self.policy, source) {
            return Err(DockError::PolicyRejected("item is not draggable"));
        }
        Ok(surface)
    }

    fn surface_of_node(&self, node: NodeId) -> Result<SurfaceId, DockError> {
        self.tree
            .find_surface_and_root_of_node(node)
            .map(|(surface, _)| surface)
            .ok_or(DockError::UnknownNode(node))
    }

    fn detach_drag_source_from(
        tree: &mut WorkspaceTree,
        source: DragSource,
    ) -> Result<(NodeId, Option<String>), DockError> {
        match source {
            DragSource::Pane(node) | DragSource::Tabs(node) => {
                if !tree.nodes.contains_key(&node) {
                    return Err(DockError::UnknownNode(node));
                }
                tree.detach_node_from_parent(node)?;
                Ok((node, None))
            }
            DragSource::Tab { key, .. } => tree.detach_tab_key(key),
            DragSource::Root(root_id) => {
                let root = tree
                    .roots
                    .get(&root_id)
                    .ok_or(DockError::UnknownRoot(root_id))?;
                let node = root.node;
                let title = tree.layout_title_for_root_payload(node, root.title.clone());
                tree.detach_node_from_parent(node)?;
                Ok((node, title))
            }
            DragSource::Floating(fid) => {
                let root_id = tree
                    .surfaces
                    .values()
                    .flat_map(|s| s.contained.iter())
                    .find(|f| f.id == fid)
                    .map(|f| f.root)
                    .ok_or(DockError::UnknownFloating(fid))?;
                let root = tree
                    .roots
                    .get(&root_id)
                    .ok_or(DockError::UnknownRoot(root_id))?;
                let node = root.node;
                let title = tree.layout_title_for_root_payload(node, root.title.clone());
                tree.detach_node_from_parent(node)?;
                Ok((node, title))
            }
        }
    }

    #[cfg_attr(not(feature = "multiview"), allow(clippy::unused_self))]
    fn cleanup_provisional(&mut self, drag: &ActiveDrag) {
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

    fn emit_normalize_report(&mut self, report: crate::tree::NormalizeReport) {
        for (surface, floating) in report.retired_floatings {
            self.events
                .push(DockEvent::FloatingRetired { surface, floating });
        }
        for surface in report.unzoomed_surfaces {
            self.events.push(DockEvent::ZoomChanged {
                surface,
                target: None,
            });
        }
        for surface in report.retired_surfaces {
            self.emit_surface_closed(surface);
        }
    }

    fn emit_surface_closed(&mut self, surface: SurfaceId) {
        self.last_surface_bounds.remove(&surface);
        #[cfg(feature = "motion")]
        self.settle_surface_motion(surface);
        self.events.push(DockEvent::SurfaceClosed { surface });
        self.effects.push(DockEffect::CloseSurface { surface });
    }

    fn bump_layout_version(&mut self) {
        self.prune_dwell_timers(None);
        self.version = self.version.saturating_add(1);
        self.events.push(DockEvent::LayoutChanged {
            version: self.version,
        });
    }

    /// Returns the workspace's explicit primary main surface ID.
    #[must_use]
    pub const fn primary_surface(&self) -> SurfaceId {
        self.tree.primary_surface
    }
}

fn surface_title<'a>(tree: &'a WorkspaceTree, surface: &Surface) -> Option<&'a str> {
    surface
        .main_root
        .and_then(|root| tree.roots.get(&root))?
        .title
        .as_deref()
}

fn pop_out_surfaces(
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
