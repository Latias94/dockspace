//! Unified synchronous docking controller ([`Dockspace`]).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::close::{
    CloseDecision, CloseManager, CloseOutcome, CloseResolution, CloseScope, EvaluatedClose,
    ResolvedAction,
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
    ExternalDragPreview, ExternalDragState, TabDropSlot, can_drag_source, can_float_source,
    clamp_floating_bounds, resolve_surface_drop, step_active_drag, to_external_target,
    update_dwell_timer,
};
use crate::layout::{
    LayoutMetrics, ResolvedGridShape, SolvedOverlay, SurfaceLayout, solve_surface,
};
use crate::model::{
    DockLayout, EdgeDockSpec, ItemLocation, RootAllocation, SurfaceKind, TabMemberInfo,
    ViewportPlacement, ZoomTarget,
};
#[cfg(feature = "serde")]
use crate::persistence::{DockDocument, ItemKeyMap, RestoreReport, UnknownKeyPolicy};
use crate::policy::{DockPolicy, LayoutConfig};
use crate::resize::{
    ActiveResize, ActiveResizeTarget, SplitterAdjustment, SplitterRange, apply_edge_dock_resize,
    apply_junction_delta, apply_splitter_adjustment, apply_splitter_delta,
    compute_floating_resized_bounds, query_splitter_range, restore_weights_snapshot,
};
use crate::tree::{
    ContainedFloating, EdgeDock, Node, NodeKind, Root, Surface, TabEntry, WorkspaceTree,
};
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

    /// Returns the monotonic structural version (advances on durable layout edits).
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

    /// Exports the committed logical layout, using pre-gesture geometry during a resize.
    ///
    /// Transient interaction states — active drag gestures, active resize gestures, and temporary
    /// [`ZoomTarget`] maximization — are intentionally excluded from the returned durable [`DockLayout`].
    #[must_use]
    pub fn to_layout(&self) -> DockLayout {
        if let Some(resize) = &self.active_resize {
            let mut committed = self.tree.clone();
            resize.restore(&mut committed);
            committed.to_layout()
        } else {
            self.tree.to_layout()
        }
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
        let old_popouts: BTreeMap<SurfaceId, Option<ViewportPlacement>> = self
            .tree
            .surfaces
            .values()
            .filter(|s| s.kind == SurfaceKind::PopOut)
            .map(|s| (s.id, s.viewport_placement))
            .collect();
        let new_tree = WorkspaceTree::from_layout_with_counters(
            layout,
            self.tree.next_id(),
            self.tree.next_item_gen(),
        )?;
        let new_popouts: Vec<(SurfaceId, Option<ViewportPlacement>, Option<String>)> = new_tree
            .surfaces
            .values()
            .filter(|s| s.kind == SurfaceKind::PopOut)
            .map(|s| {
                let title = s
                    .main_root
                    .and_then(|rid| new_tree.roots.get(&rid))
                    .and_then(|r| r.title.clone());
                (s.id, s.viewport_placement, title)
            })
            .collect();
        let new_popout_ids: BTreeSet<SurfaceId> =
            new_popouts.iter().map(|(sid, _, _)| *sid).collect();

        // Gesture cancellation exclusively closes any active provisional ghost surface once.
        self.cancel_all_gestures();
        self.close.clear();
        #[cfg(feature = "motion")]
        {
            self.motion = MotionTracker::default();
        }
        self.tree = new_tree;
        self.bump_layout_version();

        for &sid in old_popouts.keys() {
            if !new_popout_ids.contains(&sid) {
                self.effects.push(DockEffect::CloseSurface { surface: sid });
            }
        }
        for (sid, placement, title) in new_popouts {
            if let Some(&prev_placement) = old_popouts.get(&sid) {
                if let Some(next_placement) = placement
                    && prev_placement != Some(next_placement)
                {
                    self.effects.push(DockEffect::UpdateSurfacePlacement {
                        surface: sid,
                        placement: next_placement,
                    });
                }
            } else {
                self.effects.push(DockEffect::OpenSurface {
                    surface: sid,
                    placement,
                    title,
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
        let popouts: Vec<(SurfaceId, Option<ViewportPlacement>, Option<String>)> = self
            .tree
            .surfaces
            .values()
            .filter(|s| s.kind == SurfaceKind::PopOut)
            .map(|s| {
                let title = s
                    .main_root
                    .and_then(|rid| self.tree.roots.get(&rid))
                    .and_then(|r| r.title.clone());
                (s.id, s.viewport_placement, title)
            })
            .collect();
        for (surface, placement, title) in popouts {
            self.effects.push(DockEffect::OpenSurface {
                surface,
                placement,
                title,
            });
        }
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

    /// Returns the open extent of an edge dock, if present.
    #[must_use]
    pub fn edge_dock_size(&self, surface: SurfaceId, side: DockSide) -> Option<f64> {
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
        self.close.has_pending()
    }

    /// Returns the earliest armed dwell-to-activate-tab deadline across internal and external drags.
    #[must_use]
    pub fn next_timer_deadline(&self) -> Option<Duration> {
        let d1 = self
            .active_drag
            .as_ref()
            .and_then(|d| d.dwell.map(|t| t.deadline));
        let d2 = self
            .external_drag
            .as_ref()
            .and_then(|d| d.dwell.map(|t| t.deadline));
        match (d1, d2) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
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
        layout.overlay = self.overlay_for_surface(surface);
        Ok(layout)
    }

    /// Solves layout for `surface` and advances optional [`MotionFrame`] interpolation trajectories.
    ///
    /// When `motion` is `None`, or while direct resizing is active, settles geometry immediately.
    pub fn solve_frame(
        &mut self,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
        #[cfg(feature = "motion")] motion: Option<MotionFrame>,
    ) -> Result<SurfaceLayout, DockError> {
        let solved = self.solve(surface, bounds, direction, metrics);
        #[cfg(feature = "motion")]
        if motion.is_none() || solved.is_err() {
            self.settle_surface_motion(surface);
        }
        #[cfg_attr(not(feature = "motion"), allow(unused_mut))]
        let mut layout = solved?;
        self.last_surface_bounds.insert(surface, bounds);

        #[cfg(feature = "motion")]
        if let Some(frame) = motion {
            let direct = self
                .active_resize
                .as_ref()
                .is_some_and(|resize| resize.surface() == surface);
            let drop_preview_scope = self
                .active_drag
                .as_ref()
                .and_then(|drag| match drag.target {
                    Some(crate::interaction::DragTarget::Node {
                        surface: s, node, ..
                    }) if s == surface => Some(crate::layout::GuideClusterScope::LocalNode(node)),
                    Some(crate::interaction::DragTarget::RootEdge {
                        surface: s, root, ..
                    }) if s == surface => Some(crate::layout::GuideClusterScope::OuterRoot(root)),
                    _ => None,
                });
            let result = self.motion.animate(
                &mut layout,
                &self.tree,
                &self.policy,
                &self.config,
                metrics,
                frame,
                direct,
                drop_preview_scope,
            );
            if result.is_err() {
                self.settle_surface_motion(surface);
            }
            result?;
        }

        Ok(layout)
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

    fn overlay_for_surface(&self, surface: SurfaceId) -> Option<SolvedOverlay> {
        if let Some(drag) = &self.active_drag
            && drag.hovered_surface == Some(surface)
        {
            let floating_preview = match drag.target {
                Some(DragTarget::ContainedFloat {
                    surface: s, bounds, ..
                }) if s == surface => Some(bounds),
                _ => None,
            };
            let drop_preview = if floating_preview.is_some() {
                None
            } else {
                drag.preview_rect
            };
            return Some(SolvedOverlay {
                guide_clusters: drag.active_guides.clone(),
                drop_preview,
                floating_preview,
                tab_gap: drag.tab_gap,
                is_external_drag: false,
            });
        }
        if let Some(ext) = &self.external_drag
            && ext.surface == surface
        {
            return Some(ext.overlay.clone());
        }
        None
    }

    // -------------------------------------------------------------------------
    // Direct Semantic Commands
    // -------------------------------------------------------------------------

    /// Selects a direct tab inside `tabs_node` and emits [`DockEffect::FocusItem`] for its
    /// active item so clicking tabs cleanly transfers keyboard focus.
    pub fn select_tab(&mut self, tabs_node: NodeId, key: TabKey) -> Result<bool, DockError> {
        self.select_tab_internal(tabs_node, key, true)
    }

    fn select_tab_internal(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        emit_focus: bool,
    ) -> Result<bool, DockError> {
        let changed = self.tree.select_tab(tabs_node, key)?;
        if emit_focus {
            let focus_item = match key {
                TabKey::Item(item) => Some(item),
                TabKey::Layout(sub) => {
                    let mut active = Vec::new();
                    self.tree.collect_active_node_items(sub, &mut active);
                    active.into_iter().next()
                }
            };
            if let Some(item) = focus_item
                && let Some(loc) = self.tree.item_location(item)
                && loc.active
            {
                self.effects.push(DockEffect::FocusItem {
                    surface: loc.surface,
                    item,
                });
            }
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

    /// Atomically activates every enclosing layout tab (and opens any collapsed edge dock) for `item`.
    pub fn activate_item(&mut self, item: ItemId) -> Result<bool, DockError> {
        let changed = self.tree.activate_item(item)?;
        if let Some(loc) = self.tree.item_location(item) {
            self.effects.push(DockEffect::FocusItem {
                surface: loc.surface,
                item,
            });
        }
        if changed {
            self.events.push(DockEvent::ItemActivated { item });
            self.bump_layout_version();
        }
        Ok(changed)
    }

    /// Reorders a direct tab inside `tabs_node` to `new_index`.
    pub fn reorder_tab(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        new_index: usize,
    ) -> Result<bool, DockError> {
        if self.policy.locked || !self.policy.allow_docking {
            return Err(DockError::PolicyRejected("reordering is disabled"));
        }
        let changed = self.tree.reorder_tab(tabs_node, key, new_index)?;
        if changed {
            self.bump_layout_version();
        }
        Ok(changed)
    }

    /// Inserts a brand-new `item` into an existing target node (`Tabs` or `Pane`) at `zone` (or `tab_index`).
    pub fn add_item(
        &mut self,
        item: ItemId,
        target_node: NodeId,
        zone: DropZone,
        tab_index: Option<usize>,
    ) -> Result<(), DockError> {
        if self.tree.item_location(item).is_some() {
            return Err(DockError::DuplicateItem(item));
        }
        if !self.tree.nodes.contains_key(&target_node) {
            return Err(DockError::UnknownNode(target_node));
        }
        let mut staged = self.tree.clone();
        staged.register_item_generation(item);
        let pane_node = staged.alloc_node_id()?;
        staged.nodes.insert(
            pane_node,
            Node {
                id: pane_node,
                kind: NodeKind::Pane { item },
            },
        );
        staged.dock_node_into_target(pane_node, None, target_node, zone, tab_index, true, true)?;
        let report = staged.normalize();
        self.tree = staged;
        self.emit_normalize_report(report);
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
        if self.tree.item_location(item).is_some() {
            return Err(DockError::DuplicateItem(item));
        }
        let mut staged = self.tree.clone();
        staged.register_item_generation(item);
        let pane_node = staged.alloc_node_id()?;
        staged.nodes.insert(
            pane_node,
            Node {
                id: pane_node,
                kind: NodeKind::Pane { item },
            },
        );
        staged.dock_node_at_root_edge(pane_node, root, side, true)?;
        let report = staged.normalize();
        self.tree = staged;
        self.emit_normalize_report(report);
        self.bump_layout_version();
        Ok(())
    }

    /// Programmatically removes `item` immediately (bypassing interactive close confirmation),
    /// returning `Ok(false)` when `item` is not present.
    pub fn remove_item(&mut self, item: ItemId) -> Result<bool, DockError> {
        if self.tree.item_location(item).is_none() {
            return Ok(false);
        }
        self.cancel_all_gestures();
        let report = self.tree.remove_item(item)?;
        self.emit_normalize_report(report);
        self.events
            .push(DockEvent::ItemsClosed { items: vec![item] });
        self.bump_layout_version();
        Ok(true)
    }

    /// Atomically swaps the positions of two non-overlapping nodes `a` and `b` in place,
    /// preserving weights, containers, and panel identities (ideal for Pair side-swap).
    pub fn swap_nodes(&mut self, a: NodeId, b: NodeId) -> Result<(), DockError> {
        if self.policy.locked || !self.policy.allow_docking {
            return Err(DockError::PolicyRejected("docking is disabled"));
        }
        let mut staged = self.tree.clone();
        staged.swap_nodes(a, b)?;
        let report = staged.normalize();
        self.tree = staged;
        self.emit_normalize_report(report);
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
        if self.policy.locked || !self.policy.allow_docking {
            return Err(DockError::PolicyRejected("docking is disabled"));
        }
        self.validate_drag_source(source)?;
        let mut staged = self.tree.clone();
        let (payload_node, _) = Self::detach_drag_source_from(&mut staged, source)?;
        let wrap_pane = !matches!(source, DragSource::Pane(_));
        staged.dock_node_at_root_edge(payload_node, target_root, side, wrap_pane)?;
        let report = staged.normalize();
        self.tree = staged;
        self.emit_normalize_report(report);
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
        if self.tree.item_location(item).is_some() {
            return Err(DockError::DuplicateItem(item));
        }
        let surf = self.tree.persistent_surface(surface)?;
        if surf.main_root.is_some() {
            return Err(DockError::InvalidMove(
                "surface already has a main root; use add_item targeting an existing node",
            ));
        }
        let [tabs_id, root_id] = self.tree.alloc_ids()?;
        let tabs_id = NodeId::new(tabs_id);
        let root_id = RootId::new(root_id);
        self.tree.nodes.insert(
            tabs_id,
            Node {
                id: tabs_id,
                kind: NodeKind::Tabs {
                    children: vec![TabEntry {
                        key: TabKey::Item(item),
                        layout_title: None,
                    }],
                    selected: 0,
                    mru: vec![TabKey::Item(item)],
                    central: true,
                },
            },
        );
        self.tree.roots.insert(
            root_id,
            Root {
                id: root_id,
                node: tabs_id,
                allocation: RootAllocation::Weighted,
                title: None,
            },
        );
        if let Some(s) = self.tree.surfaces.get_mut(&surface) {
            s.main_root = Some(root_id);
        }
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
        if self.tree.item_location(item).is_some() {
            return Err(DockError::DuplicateItem(item));
        }
        self.tree.persistent_surface(surface)?;
        let [tabs_id, root_id, fl_id] = self.tree.alloc_ids()?;
        let tabs_id = NodeId::new(tabs_id);
        let root_id = RootId::new(root_id);
        let fl_id = FloatingId::new(fl_id);
        self.tree.register_item_generation(item);
        self.tree.nodes.insert(
            tabs_id,
            Node {
                id: tabs_id,
                kind: NodeKind::Tabs {
                    children: vec![TabEntry {
                        key: TabKey::Item(item),
                        layout_title: None,
                    }],
                    selected: 0,
                    mru: vec![TabKey::Item(item)],
                    central: false,
                },
            },
        );
        self.tree.roots.insert(
            root_id,
            Root {
                id: root_id,
                node: tabs_id,
                allocation: RootAllocation::Weighted,
                title,
            },
        );
        if let Some(surf) = self.tree.surfaces.get_mut(&surface) {
            surf.contained.push(ContainedFloating {
                id: fl_id,
                root: root_id,
                bounds,
            });
        }
        self.events.push(DockEvent::FloatingUpdated {
            surface,
            floating: fl_id,
            bounds,
        });
        self.bump_layout_version();
        Ok(fl_id)
    }

    /// Moves an existing docked `source` into a new contained floating window on `surface`.
    pub fn float_source(
        &mut self,
        source: DragSource,
        surface: SurfaceId,
        bounds: LogicalRect,
        title: Option<String>,
    ) -> Result<FloatingId, DockError> {
        if self.policy.locked || !self.policy.allow_contained_floating {
            return Err(DockError::PolicyRejected("contained floating is disabled"));
        }
        self.tree.persistent_surface(surface)?;
        self.validate_drag_source(source)?;
        if !can_float_source(&self.tree, &self.policy, source) {
            return Err(DockError::PolicyRejected(
                "item policy forbids floating this source",
            ));
        }
        let mut staged = self.tree.clone();
        let (payload_node, extracted_title) = Self::detach_drag_source_from(&mut staged, source)?;
        let placed = if matches!(source, DragSource::Pane(_)) {
            payload_node
        } else {
            staged.ensure_dockable_split_child(payload_node)?
        };
        let root_id = staged.alloc_root_id()?;
        staged.roots.insert(
            root_id,
            Root {
                id: root_id,
                node: placed,
                allocation: RootAllocation::Weighted,
                title: title.or(extracted_title),
            },
        );
        let fl_id = staged.alloc_floating_id()?;
        if let Some(surf) = staged.surfaces.get_mut(&surface) {
            surf.contained.push(ContainedFloating {
                id: fl_id,
                root: root_id,
                bounds,
            });
        }
        let report = staged.normalize();
        self.tree = staged;
        self.emit_normalize_report(report);
        self.events.push(DockEvent::FloatingUpdated {
            surface,
            floating: fl_id,
            bounds,
        });
        self.bump_layout_version();
        Ok(fl_id)
    }

    /// Shows or hides `item` without removing its layout slot or split weights.
    ///
    /// Like [`Self::add_item`] and [`Self::remove_item`], this is a host-level lifecycle operation
    /// (for example hot plugin toggling or revocation) and remains permitted when [`DockPolicy::locked`]
    /// disables user dragging/resizing.
    pub fn set_item_visibility(&mut self, item: ItemId, visible: bool) -> Result<bool, DockError> {
        if self.tree.item_location(item).is_none() {
            return Err(DockError::UnknownItem(item));
        }
        let currently_visible = !self.tree.hidden_items.contains(&item);
        if currently_visible == visible {
            return Ok(false);
        }
        if visible {
            self.tree.hidden_items.remove(&item);
        } else {
            self.tree.hidden_items.insert(item);
        }
        let report = self.tree.normalize();
        self.emit_normalize_report(report);
        self.events
            .push(DockEvent::ItemVisibilityChanged { item, visible });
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

        let mut staged = self.tree.clone();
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
        let report = staged.normalize();
        self.tree = staged;
        self.emit_normalize_report(report);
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
        self.tree.persistent_surface(surface)?;
        let current = self.is_edge_dock_open(surface, side);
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
        self.bump_layout_version();
        Ok(())
    }

    /// Temporarily maximizes `target` across `surface` (non-destructive; never persisted).
    pub fn zoom(&mut self, surface: SurfaceId, target: ZoomTarget) -> Result<(), DockError> {
        if !self.policy.allow_zoom {
            return Err(DockError::PolicyRejected("zoom is disabled"));
        }
        if let ZoomTarget::Item(item) = target
            && !self.policy.can_zoom_item(item)
        {
            return Err(DockError::PolicyRejected("item policy forbids zoom"));
        }
        self.tree.persistent_surface(surface)?;
        if !self.tree.zoom_target_is_valid(surface, target) {
            return Err(DockError::InvalidLayout(
                "zoom target does not exist on surface",
            ));
        }
        if let Some(surf) = self.tree.surfaces.get_mut(&surface) {
            if surf.zoomed == Some(target) {
                return Ok(());
            }
            surf.zoomed = Some(target);
            self.events.push(DockEvent::ZoomChanged {
                surface,
                target: Some(target),
            });
        }
        Ok(())
    }

    /// Exits temporary zoom on `surface`.
    pub fn unzoom(&mut self, surface: SurfaceId) -> Result<bool, DockError> {
        self.tree.persistent_surface(surface)?;
        let Some(surf) = self.tree.surfaces.get_mut(&surface) else {
            return Err(DockError::UnknownSurface(surface));
        };
        if surf.zoomed.take().is_some() {
            self.events.push(DockEvent::ZoomChanged {
                surface,
                target: None,
            });
            Ok(true)
        } else {
            Ok(false)
        }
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
        let bounds = item.bounds;
        surf.contained.push(item);
        self.events.push(DockEvent::FloatingUpdated {
            surface,
            floating,
            bounds,
        });
        Ok(true)
    }

    /// Updates a contained floating presentation's outer logical rectangle.
    pub fn set_floating_bounds(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        bounds: LogicalRect,
    ) -> Result<(), DockError> {
        self.tree.persistent_surface(surface)?;
        let Some(surf) = self.tree.surfaces.get_mut(&surface) else {
            return Err(DockError::UnknownSurface(surface));
        };
        let Some(fl) = surf.contained.iter_mut().find(|f| f.id == floating) else {
            return Err(DockError::UnknownFloating(floating));
        };
        fl.bounds = bounds;
        self.events.push(DockEvent::FloatingUpdated {
            surface,
            floating,
            bounds,
        });
        self.bump_layout_version();
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Programmatic Multi-Window Pop-Out & Dock-Back (Zero-Fork Multiview)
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
        if self.policy.locked || !self.policy.allow_multiview {
            return Err(DockError::PolicyRejected("multiview pop-out is disabled"));
        }
        self.validate_drag_source(source)?;
        if !can_float_source(&self.tree, &self.policy, source) {
            return Err(DockError::PolicyRejected(
                "item policy forbids floating or popping out this source",
            ));
        }
        let mut staged = self.tree.clone();
        let (payload_node, extracted_title) = Self::detach_drag_source_from(&mut staged, source)?;
        let placed = if matches!(source, DragSource::Pane(_)) {
            payload_node
        } else {
            staged.ensure_dockable_split_child(payload_node)?
        };
        let title = window_title.or(extracted_title);
        let root_id = staged.alloc_root_id()?;
        staged.roots.insert(
            root_id,
            Root {
                id: root_id,
                node: placed,
                allocation: RootAllocation::Weighted,
                title: title.clone(),
            },
        );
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
        let report = staged.normalize();
        self.tree = staged;
        self.emit_normalize_report(report);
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
        if self.policy.locked || !self.policy.allow_docking {
            return Err(DockError::PolicyRejected("docking is disabled"));
        }
        let surf = self.tree.persistent_surface(surface)?;
        if surf.kind == SurfaceKind::Main {
            return Err(DockError::InvalidMove(
                "cannot dock back the primary main surface",
            ));
        }
        let Some(main_root) = surf.main_root else {
            return Err(DockError::InvalidMove("pop-out surface has no main root"));
        };
        let payload_node = self
            .tree
            .roots
            .get(&main_root)
            .ok_or(DockError::UnknownRoot(main_root))?
            .node;
        let (target_surface, _) = self
            .tree
            .find_surface_and_root_of_node(target_node)
            .ok_or(DockError::UnknownNode(target_node))?;
        if target_surface == surface {
            return Err(DockError::InvalidMove("cannot dock a surface into itself"));
        }
        self.tree.persistent_surface(target_surface)?;
        if !surf.edge_docks.is_empty() || !surf.contained.is_empty() {
            return Err(DockError::InvalidMove(
                "cannot dock back a pop-out with multiple roots",
            ));
        }
        let mut staged = self.tree.clone();
        staged.detach_node_from_parent(payload_node)?;
        staged.dock_node_into_target(payload_node, None, target_node, zone, None, true, true)?;
        let report = staged.normalize();
        self.tree = staged;
        self.emit_normalize_report(report);
        self.bump_layout_version();
        Ok(())
    }

    /// Docks a pop-out OS window surface back into the primary surface's main layout.
    ///
    /// Prefers merging into the primary surface's central tab anchor (or main root) when allowed
    /// by policy, falling back to splitting on the right edge or filling a vacant main surface.
    pub fn dock_back_to_primary(&mut self, surface: SurfaceId) -> Result<(), DockError> {
        if self.policy.locked || !self.policy.allow_docking {
            return Err(DockError::PolicyRejected("docking is disabled"));
        }
        let primary = self.primary_surface();
        if surface == primary {
            return Err(DockError::InvalidMove(
                "cannot dock back the primary main surface",
            ));
        }
        let surf = self.tree.persistent_surface(surface)?;
        let Some(main_root) = surf.main_root else {
            return Err(DockError::InvalidMove("pop-out surface has no main root"));
        };
        if !surf.edge_docks.is_empty() || !surf.contained.is_empty() {
            return Err(DockError::InvalidMove(
                "cannot dock back a pop-out with multiple roots",
            ));
        }
        let payload_node = self
            .tree
            .roots
            .get(&main_root)
            .ok_or(DockError::UnknownRoot(main_root))?
            .node;
        let primary_main_root = self.tree.persistent_surface(primary)?.main_root;
        self.cancel_all_gestures();

        let mut staged = self.tree.clone();
        if let Some(target_root) = primary_main_root {
            let main_node = staged
                .roots
                .get(&target_root)
                .ok_or(DockError::UnknownRoot(target_root))?
                .node;
            let anchor = find_central_tabs(&staged, main_node).unwrap_or(main_node);
            let zone = if matches!(
                staged.nodes.get(&anchor).map(|n| &n.kind),
                Some(NodeKind::Tabs { .. })
            ) && crate::interaction::can_drop_at_center(&staged, &self.policy, anchor)
            {
                DropZone::Center
            } else if crate::interaction::can_split_node(&staged, &self.policy, anchor) {
                DropZone::Right
            } else {
                return Err(DockError::PolicyRejected(
                    "docking policy forbids both center merge and split on main anchor",
                ));
            };
            staged.detach_node_from_parent(payload_node)?;
            staged.dock_node_into_target(payload_node, None, anchor, zone, None, true, true)?;
        } else {
            staged.detach_node_from_parent(payload_node)?;
            let new_root = staged.alloc_root_id()?;
            staged.roots.insert(
                new_root,
                Root {
                    id: new_root,
                    node: payload_node,
                    title: None,
                    allocation: RootAllocation::default(),
                },
            );
            if let Some(s) = staged.surfaces.get_mut(&primary) {
                s.main_root = Some(new_root);
            }
        }
        let report = staged.normalize();
        self.tree = staged;
        self.emit_normalize_report(report);
        self.bump_layout_version();
        Ok(())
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
        if self.policy.locked || !self.policy.allow_docking {
            return Err(DockError::PolicyRejected("docking is disabled"));
        }
        let surf = self.tree.persistent_surface(surface)?;
        let main_root = surf.main_root;
        let fl_root = surf
            .contained
            .iter()
            .find(|f| f.id == floating)
            .ok_or(DockError::UnknownFloating(floating))?
            .root;
        let payload_node = self
            .tree
            .roots
            .get(&fl_root)
            .ok_or(DockError::UnknownRoot(fl_root))?
            .node;
        self.cancel_all_gestures();

        let mut staged = self.tree.clone();
        let source = DragSource::Floating(floating);
        if let Some((target_node, zone)) = target {
            let (target_surface, target_root) = staged
                .find_surface_and_root_of_node(target_node)
                .ok_or(DockError::UnknownNode(target_node))?;
            if target_root == fl_root {
                return Err(DockError::InvalidMove(
                    "cannot dock a floating frame into itself",
                ));
            }
            self.validate_class_affinity(source, target_node)?;
            if zone == DropZone::Center {
                self.validate_center_drop(target_node)?;
            } else {
                self.validate_split_drop(target_node)?;
            }
            staged.persistent_surface(target_surface)?;
            staged.detach_node_from_parent(payload_node)?;
            staged.dock_node_into_target(
                payload_node,
                None,
                target_node,
                zone,
                None,
                true,
                true,
            )?;
        } else if let Some(main_root) = main_root {
            let main_node = staged
                .roots
                .get(&main_root)
                .ok_or(DockError::UnknownRoot(main_root))?
                .node;
            let anchor = find_central_tabs(&staged, main_node).unwrap_or(main_node);
            self.validate_class_affinity(source, anchor)?;
            let zone = if matches!(
                staged.nodes.get(&anchor).map(|n| &n.kind),
                Some(NodeKind::Tabs { .. })
            ) && crate::interaction::can_drop_at_center(&staged, &self.policy, anchor)
            {
                DropZone::Center
            } else if crate::interaction::can_split_node(&staged, &self.policy, anchor) {
                DropZone::Right
            } else {
                return Err(DockError::PolicyRejected(
                    "docking policy forbids both center merge and split on main anchor",
                ));
            };
            staged.detach_node_from_parent(payload_node)?;
            staged.dock_node_into_target(payload_node, None, anchor, zone, None, true, true)?;
        } else {
            staged.detach_node_from_parent(payload_node)?;
            let new_root = staged.alloc_root_id()?;
            staged.roots.insert(
                new_root,
                Root {
                    id: new_root,
                    node: payload_node,
                    title: None,
                    allocation: RootAllocation::default(),
                },
            );
            if let Some(s) = staged.surfaces.get_mut(&surface) {
                s.main_root = Some(new_root);
            }
        }
        let report = staged.normalize();
        self.tree = staged;
        self.emit_normalize_report(report);
        self.bump_layout_version();
        Ok(())
    }

    /// Recovers all roots from a failed pop-out to the primary surface and retires the pop-out.
    ///
    /// A recovered main root fills a vacant main area or docks beside the primary main root.
    /// Edge docks keep their side when free and join the existing drawer on a shared side.
    /// Contained floats keep their IDs, bounds, and relative stacking order. This host
    /// recovery operation remains available when interactive docking is disabled.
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
        let mut staged = self.tree.clone();
        if let Some(resize) = &self.active_resize {
            resize.restore(&mut staged);
        }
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
                staged.dock_node_at_root_edge(node, existing_root, DockSide::Right, false)?;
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
                staged.dock_node_at_root_edge(node, existing.root, append_side, false)?;
            } else {
                destination.edge_docks.insert(side, dock);
            }
        }
        destination.contained.extend(failed.contained);
        staged.surfaces.insert(primary, destination);
        let mut report = staged.normalize();
        report.retired_surfaces.push(failed_surface);
        self.cancel_resize();
        self.tree = staged;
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
        self.tree.persistent_surface(surface)?;
        let Some(surf) = self.tree.surfaces.get_mut(&surface) else {
            return Err(DockError::UnknownSurface(surface));
        };
        surf.viewport_placement = Some(match surf.viewport_placement {
            Some(mut existing) => {
                existing.bounds = outer_bounds;
                existing
            }
            None => ViewportPlacement::physical(outer_bounds),
        });
        Ok(())
    }

    /// Updates a pop-out surface's full cross-platform DPI-aware [`ViewportPlacement`].
    pub fn record_viewport_placement(
        &mut self,
        surface: SurfaceId,
        placement: ViewportPlacement,
    ) -> Result<(), DockError> {
        placement.validate()?;
        self.tree.persistent_surface(surface)?;
        let Some(surf) = self.tree.surfaces.get_mut(&surface) else {
            return Err(DockError::UnknownSurface(surface));
        };
        surf.viewport_placement = Some(placement);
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
            EvaluatedClose::Vetoed => Ok(CloseOutcome::Vetoed),
            EvaluatedClose::Immediate { items } => {
                let closed = self.execute_close(scope, &items);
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
                let closed_items = self.execute_close(scope, &items);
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

    fn execute_close(&mut self, scope: CloseScope, items: &[ItemId]) -> Vec<ItemId> {
        let mut actually_closed = Vec::new();
        for &item in items {
            if self.tree.item_location(item).is_some()
                && let Ok(report) = self.tree.remove_item(item)
            {
                actually_closed.push(item);
                self.emit_normalize_report(report);
            }
        }
        // If closing a pop-out surface directly and it still exists ONLY because of empty shells,
        // verify it has ZERO surviving items before retiring it!
        if let CloseScope::Surface(sid) = scope
            && self
                .tree
                .surfaces
                .get(&sid)
                .is_some_and(|s| s.kind == SurfaceKind::PopOut)
        {
            let mut remaining_items = Vec::new();
            if let Some(surf) = self.tree.surfaces.get(&sid) {
                for rid in WorkspaceTree::surface_roots(surf) {
                    if let Some(root) = self.tree.roots.get(&rid) {
                        self.tree
                            .collect_node_items(root.node, &mut remaining_items);
                    }
                }
            }
            if remaining_items.is_empty() {
                if let Some(surf) = self.tree.surfaces.remove(&sid) {
                    if let Some(rid) = surf.main_root {
                        self.tree.roots.remove(&rid);
                    }
                    for dock in surf.edge_docks.values() {
                        self.tree.roots.remove(&dock.root);
                    }
                    for fl in surf.contained {
                        self.tree.roots.remove(&fl.root);
                    }
                }
                let report = self.tree.normalize();
                self.emit_normalize_report(report);
                self.emit_surface_closed(sid);
            }
        }
        // If closing an already-empty non-main root (e.g. a floating root), retire it cleanly.
        if let CloseScope::Root(rid) = scope
            && let Some(root) = self.tree.roots.get(&rid)
        {
            let mut remaining = Vec::new();
            self.tree.collect_node_items(root.node, &mut remaining);
            let is_primary_main = self
                .tree
                .surfaces
                .get(&self.tree.primary_surface)
                .is_some_and(|s| s.main_root == Some(rid));
            if remaining.is_empty() && !is_primary_main {
                for surf in self.tree.surfaces.values_mut() {
                    if surf.main_root == Some(rid) {
                        surf.main_root = None;
                    }
                    surf.edge_docks.retain(|_, d| d.root != rid);
                    let before = surf.contained.len();
                    surf.contained.retain(|f| f.root != rid);
                    if surf.contained.len() != before {
                        // Event emitted cleanly below via normalize/events if needed.
                    }
                }
                self.tree.roots.remove(&rid);
                let report = self.tree.normalize();
                self.emit_normalize_report(report);
            }
        }
        if !actually_closed.is_empty() {
            self.events.push(DockEvent::ItemsClosed {
                items: actually_closed.clone(),
            });
            self.bump_layout_version();
        }
        actually_closed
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
        let target_node = match splitter {
            SplitterId::Split { node, .. } | SplitterId::GridTrack { node, .. } => node,
        };
        // If an active interactive resize already touched `target_node`, drop its stale gesture baseline
        // while leaving unrelated gestures (e.g. on another root) untouched.
        let conflicts_with_active = match &self.active_resize {
            Some(ActiveResize::Splitter {
                splitter: active_sp,
                initial_weights,
                ..
            }) => {
                let active_node = match active_sp {
                    SplitterId::Split { node, .. } | SplitterId::GridTrack { node, .. } => *node,
                };
                active_node == target_node || initial_weights.contains_key(&target_node)
            }
            Some(ActiveResize::Junction {
                junction,
                initial_weights,
                ..
            }) => {
                initial_weights.contains_key(&target_node)
                    || junction.arms.iter().any(|arm| match arm {
                        SplitterId::Split { node, .. } | SplitterId::GridTrack { node, .. } => {
                            *node == target_node
                        }
                    })
            }
            _ => false,
        };
        if conflicts_with_active {
            self.active_resize = None;
        }

        let changed = apply_splitter_adjustment(
            &mut self.tree,
            &self.policy,
            &self.config,
            surface,
            splitter,
            adjustment,
            surface_bounds,
            direction,
            metrics,
        )?;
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
        self.cancel_all_gestures();
        let layout = self.solve(surface, surface_bounds, direction, metrics)?;
        let solved = layout
            .all_splitters()
            .find(|s| s.id == splitter)
            .ok_or(DockError::UnknownSplitter(splitter))?;
        if !solved.operable {
            return Err(DockError::PolicyRejected("splitter is not operable"));
        }
        let mut frozen_grids = BTreeMap::new();
        if let Some(m) = &layout.main {
            frozen_grids.extend(&m.grid_shapes);
        }
        for fl in &layout.contained {
            frozen_grids.extend(&fl.tree.grid_shapes);
        }
        for d in &layout.edge_docks {
            if let Some(t) = &d.tree {
                frozen_grids.extend(&t.grid_shapes);
            }
        }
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
        self.cancel_all_gestures();
        let layout = self.solve(surface, surface_bounds, direction, metrics)?;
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
        let mut frozen_grids = BTreeMap::new();
        if let Some(m) = &layout.main {
            frozen_grids.extend(&m.grid_shapes);
        }
        for fl in &layout.contained {
            frozen_grids.extend(&fl.tree.grid_shapes);
        }
        for d in &layout.edge_docks {
            if let Some(t) = &d.tree {
                frozen_grids.extend(&t.grid_shapes);
            }
        }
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
        self.tree.persistent_surface(surface)?;
        let Some(dock) = self
            .tree
            .surfaces
            .get(&surface)
            .and_then(|s| s.edge_docks.get(&side))
        else {
            return Err(DockError::InvalidLayout("edge dock not present"));
        };
        let initial_stored_size = dock.size;
        let started_open = dock.open;
        let layout = self.solve(surface, surface_bounds, direction, metrics)?;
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
        self.tree.persistent_surface(surface)?;
        let initial_bounds = self
            .tree
            .surfaces
            .get(&surface)
            .and_then(|s| s.contained.iter().find(|f| f.id == floating))
            .ok_or(DockError::UnknownFloating(floating))?
            .bounds;
        self.cancel_all_gestures();
        let _ = self.bring_floating_to_front(surface, floating);
        self.active_resize = Some(ActiveResize::FloatingMove {
            surface,
            floating,
            origin,
            initial_bounds,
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
            .tree
            .surfaces
            .get(&surface)
            .and_then(|s| s.contained.iter().find(|f| f.id == floating))
            .ok_or(DockError::UnknownFloating(floating))?
            .bounds;
        self.cancel_all_gestures();
        let _ = self.bring_floating_to_front(surface, floating);
        self.active_resize = Some(ActiveResize::FloatingResize {
            surface,
            floating,
            edge,
            origin,
            initial_bounds,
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
                initial_bounds,
            } => {
                let dx = pointer.x() - origin.x();
                let dy = pointer.y() - origin.y();
                let new_bounds = initial_bounds.translate(dx, dy);
                match new_bounds {
                    Ok(mut nb) => {
                        if let Some(&sb) = self.last_surface_bounds.get(surface) {
                            nb = clamp_floating_bounds(nb, sb, self.config.floating_title_height);
                        }
                        if let Some(fl) = self
                            .tree
                            .surfaces
                            .get_mut(surface)
                            .and_then(|s| s.contained.iter_mut().find(|f| f.id == *floating))
                        {
                            fl.bounds = nb;
                            Ok(true)
                        } else {
                            Ok(false)
                        }
                    }
                    Err(e) => Err(e.into()),
                }
            }
            ActiveResize::FloatingResize {
                surface,
                floating,
                edge,
                origin,
                initial_bounds,
            } => {
                let dx = pointer.x() - origin.x();
                let dy = pointer.y() - origin.y();
                let new_bounds = compute_floating_resized_bounds(
                    *initial_bounds,
                    *edge,
                    dx,
                    dy,
                    self.config.minimum_floating_size.width(),
                    self.config.minimum_floating_size.height(),
                );
                match new_bounds {
                    Ok(nb) => {
                        if let Some(fl) = self
                            .tree
                            .surfaces
                            .get_mut(surface)
                            .and_then(|s| s.contained.iter_mut().find(|f| f.id == *floating))
                        {
                            fl.bounds = nb;
                            Ok(true)
                        } else {
                            Ok(false)
                        }
                    }
                    Err(e) => Err(e),
                }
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

    /// Starts an interactive docking drag for `source` (a tab, tab group, root, or floating frame).
    pub fn begin_drag(
        &mut self,
        source: DragSource,
        source_surface: SurfaceId,
        grab_offset: LogicalPoint,
        floating_size: Option<(f64, f64)>,
    ) -> Result<(), DockError> {
        if self.policy.locked || !self.policy.allow_docking {
            return Err(DockError::PolicyRejected("docking drag is disabled"));
        }
        self.tree.persistent_surface(source_surface)?;
        self.validate_drag_source(source)?;
        self.cancel_all_gestures();
        // Settle in-flight structural layout/drawer motion so drag hit-testing and painted
        // geometry always agree on the very first drag frame.
        #[cfg(feature = "motion")]
        self.settle_surface_motion(source_surface);

        let size = floating_size.unwrap_or((360.0, 260.0));
        self.active_drag = Some(ActiveDrag {
            source,
            grab_offset,
            floating_size: size,
            hovered_surface: Some(source_surface),
            modifiers: DragModifiers::default(),
            target: None,
            preview_rect: None,
            active_guides: Vec::new(),
            tab_gap: None,
            dwell: None,
            #[cfg(feature = "multiview")]
            provisional: None,
        });
        Ok(())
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

    /// Fires any elapsed dwell-to-activate-tab timers across internal or external drags,
    /// re-verifying surface membership and committing through [`Self::select_tab`] so version & events advance cleanly.
    pub fn poll_timers(&mut self, now: Duration) -> bool {
        let mut fired = false;
        let drag_dwell = self.active_drag.as_mut().and_then(|drag| {
            let dwell = drag.dwell?;
            if now >= dwell.deadline {
                drag.dwell = None;
                Some((drag.hovered_surface, dwell))
            } else {
                None
            }
        });
        if let Some((hovered_surface, dwell)) = drag_dwell {
            let matches_surface = hovered_surface.is_some_and(|hs| {
                self.tree
                    .find_surface_and_root_of_node(dwell.tabs_node)
                    .is_some_and(|(s, _)| s == hs)
            });
            if matches_surface
                && self
                    .select_tab_internal(dwell.tabs_node, dwell.tab, false)
                    .unwrap_or(false)
            {
                fired = true;
            }
        }
        let ext_dwell = self.external_drag.as_mut().and_then(|ext| {
            let dwell = ext.dwell?;
            if now >= dwell.deadline {
                ext.dwell = None;
                Some((ext.surface, dwell))
            } else {
                None
            }
        });
        if let Some((ext_surface, dwell)) = ext_dwell {
            let matches_surface = self
                .tree
                .find_surface_and_root_of_node(dwell.tabs_node)
                .is_some_and(|(s, _)| s == ext_surface);
            if matches_surface
                && self
                    .select_tab_internal(dwell.tabs_node, dwell.tab, false)
                    .unwrap_or(false)
            {
                fired = true;
            }
        }
        fired
    }

    /// Commits the active docking drag at its current resolved target atomically,
    /// re-validating live policy and target reachability before detaching the source.
    #[allow(clippy::too_many_lines)]
    pub fn commit_drag(&mut self) -> Result<DragCommitOutcome, DockError> {
        let Some(drag) = self.active_drag.take() else {
            return Ok(DragCommitOutcome::NoOp);
        };
        #[cfg(feature = "multiview")]
        let provisional_placement = drag
            .provisional
            .as_ref()
            .and_then(|p| self.tree.surfaces.get(&p.surface))
            .and_then(|s| s.viewport_placement);
        self.cleanup_provisional(&drag);
        let Some(target) = drag.target else {
            return Ok(DragCommitOutcome::NoOp);
        };
        if self.policy.locked {
            return Err(DockError::PolicyRejected("layout is locked"));
        }
        self.validate_drag_source(drag.source)?;
        let merge_tabs = !drag.modifiers.preserve_group_as_layout_tab;
        let wrap_pane = !matches!(drag.source, DragSource::Pane(_));

        match target {
            DragTarget::TabGap {
                surface,
                tabs_node,
                index,
            } => {
                if !self.policy.allow_docking {
                    return Err(DockError::PolicyRejected("docking is disabled"));
                }
                self.validate_node_drop(surface, tabs_node)?;
                // Same-container single-tab reorder fast path (adjust gap index when shifting right!).
                if let DragSource::Tab { tabs, key } = drag.source
                    && tabs == tabs_node
                {
                    let old_index = match self.tree.nodes.get(&tabs_node).map(|n| &n.kind) {
                        Some(NodeKind::Tabs { children, .. }) => {
                            children.iter().position(|e| e.key == key)
                        }
                        _ => None,
                    };
                    let target_idx = match old_index {
                        Some(old) if index > old => index - 1,
                        _ => index,
                    };
                    let changed = self.tree.reorder_tab(tabs_node, key, target_idx)?;
                    if changed {
                        self.bump_layout_version();
                    }
                    return Ok(DragCommitOutcome::Docked);
                }
                self.validate_center_drop(tabs_node)?;
                self.validate_class_affinity(drag.source, tabs_node)?;
                let mut staged = self.tree.clone();
                let (payload, title) = Self::detach_drag_source_from(&mut staged, drag.source)?;
                staged.dock_node_into_target(
                    payload,
                    title,
                    tabs_node,
                    DropZone::Center,
                    Some(index),
                    merge_tabs,
                    wrap_pane,
                )?;
                let report = staged.normalize();
                self.tree = staged;
                self.emit_normalize_report(report);
                self.bump_layout_version();
                Ok(DragCommitOutcome::Docked)
            }
            DragTarget::Node {
                surface,
                node,
                zone,
            } => {
                if !self.policy.allow_docking {
                    return Err(DockError::PolicyRejected("docking is disabled"));
                }
                self.validate_node_drop(surface, node)?;
                self.validate_class_affinity(drag.source, node)?;
                if zone == DropZone::Center {
                    self.validate_center_drop(node)?;
                } else {
                    self.validate_split_drop(node)?;
                }
                let mut staged = self.tree.clone();
                let (payload, title) = Self::detach_drag_source_from(&mut staged, drag.source)?;
                staged.dock_node_into_target(
                    payload, title, node, zone, None, merge_tabs, wrap_pane,
                )?;
                let report = staged.normalize();
                self.tree = staged;
                self.emit_normalize_report(report);
                self.bump_layout_version();
                Ok(DragCommitOutcome::Docked)
            }
            DragTarget::RootEdge {
                surface,
                root,
                side,
            } => {
                if !self.policy.allow_docking {
                    return Err(DockError::PolicyRejected("docking is disabled"));
                }
                if !self.policy.allow_split {
                    return Err(DockError::PolicyRejected("splitting is disabled"));
                }
                let target = self.tree.persistent_surface(surface)?;
                if !WorkspaceTree::surface_roots(target).any(|id| id == root) {
                    return Err(DockError::UnknownRoot(root));
                }
                self.validate_root_class_affinity(drag.source, root)?;
                let mut staged = self.tree.clone();
                let (payload, _) = Self::detach_drag_source_from(&mut staged, drag.source)?;
                staged.dock_node_at_root_edge(payload, root, side, wrap_pane)?;
                let report = staged.normalize();
                self.tree = staged;
                self.emit_normalize_report(report);
                self.bump_layout_version();
                Ok(DragCommitOutcome::Docked)
            }
            DragTarget::EmptySurface { surface } => {
                if !self.policy.allow_docking {
                    return Err(DockError::PolicyRejected("docking is disabled"));
                }
                if self.tree.persistent_surface(surface)?.main_root.is_some() {
                    return Err(DockError::InvalidMove("drop surface is no longer empty"));
                }
                let mut staged = self.tree.clone();
                let (payload, title) = Self::detach_drag_source_from(&mut staged, drag.source)?;
                let placed = if wrap_pane {
                    staged.ensure_dockable_split_child(payload)?
                } else {
                    payload
                };
                let root_id = staged.alloc_root_id()?;
                staged.roots.insert(
                    root_id,
                    Root {
                        id: root_id,
                        node: placed,
                        allocation: RootAllocation::Weighted,
                        title,
                    },
                );
                if let Some(surf) = staged.surfaces.get_mut(&surface) {
                    surf.main_root = Some(root_id);
                }
                let report = staged.normalize();
                self.tree = staged;
                self.emit_normalize_report(report);
                self.bump_layout_version();
                Ok(DragCommitOutcome::Docked)
            }
            DragTarget::ContainedFloat { surface, bounds } => {
                if !self.policy.allow_contained_floating {
                    return Err(DockError::PolicyRejected("contained floating is disabled"));
                }
                let target = self.tree.persistent_surface(surface)?;
                if !can_float_source(&self.tree, &self.policy, drag.source) {
                    return Err(DockError::PolicyRejected(
                        "item policy forbids floating this source",
                    ));
                }
                if let DragSource::Floating(fid) = drag.source
                    && target.contained.iter().any(|f| f.id == fid)
                {
                    self.set_floating_bounds(surface, fid, bounds)?;
                    self.bring_floating_to_front(surface, fid)?;
                    return Ok(DragCommitOutcome::Floated(fid));
                }
                self.float_source(drag.source, surface, bounds, None)
                    .map(DragCommitOutcome::Floated)
            }
            #[cfg(feature = "multiview")]
            DragTarget::NativeTearOff { outer_bounds, .. } => {
                let placement = provisional_placement
                    .unwrap_or_else(|| ViewportPlacement::physical(outer_bounds));
                let popped = self.pop_out_with_placement(drag.source, Some(placement), None)?;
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
        let prev_target = None;
        let (target, preview, guides, tab_gap) = resolve_surface_drop(
            &self.tree,
            &self.policy,
            &self.config,
            &layout,
            local_pos,
            tab_slot,
            prev_target,
            None,
            true,
        );
        let mut dwell = self.external_drag.as_ref().and_then(|e| e.dwell);
        let next_timer = update_dwell_timer(&self.tree, &self.config, &mut dwell, tab_slot, now);
        let external_target = target.and_then(to_external_target);
        let overlay = SolvedOverlay {
            guide_clusters: guides,
            drop_preview: preview,
            floating_preview: None,
            tab_gap,
            is_external_drag: true,
        };
        self.external_drag = Some(ExternalDragState {
            surface,
            target: external_target,
            overlay: overlay.clone(),
            dwell,
        });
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

    fn validate_node_drop(&self, surface: SurfaceId, node: NodeId) -> Result<(), DockError> {
        let target = self.tree.persistent_surface(surface)?;
        if !WorkspaceTree::surface_roots(target).any(|id| self.tree.root_contains_node(id, node)) {
            return Err(DockError::UnknownNode(node));
        }
        Ok(())
    }

    fn validate_center_drop(&self, node: NodeId) -> Result<(), DockError> {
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

    fn validate_drag_source(&self, source: DragSource) -> Result<(), DockError> {
        match source {
            DragSource::Pane(node) => {
                let Some(Node {
                    kind: NodeKind::Pane { .. },
                    ..
                }) = self.tree.nodes.get(&node)
                else {
                    return Err(DockError::UnknownNode(node));
                };
                if self.tree.find_surface_and_root_of_node(node).is_none() {
                    return Err(DockError::UnknownNode(node));
                }
            }
            DragSource::Tab { tabs, key } => {
                let Some(Node {
                    kind: NodeKind::Tabs { children, .. },
                    ..
                }) = self.tree.nodes.get(&tabs)
                else {
                    return Err(DockError::UnknownNode(tabs));
                };
                if !children.iter().any(|e| e.key == key) {
                    return Err(DockError::InvalidLayout("dragged tab key not in container"));
                }
            }
            DragSource::Tabs(node) => {
                let Some(Node {
                    kind: NodeKind::Tabs { .. },
                    ..
                }) = self.tree.nodes.get(&node)
                else {
                    return Err(DockError::UnknownNode(node));
                };
            }
            DragSource::Root(root) => {
                if !self.tree.roots.contains_key(&root) {
                    return Err(DockError::UnknownRoot(root));
                }
            }
            DragSource::Floating(fid) => {
                let exists = self
                    .tree
                    .surfaces
                    .values()
                    .any(|s| s.contained.iter().any(|f| f.id == fid));
                if !exists {
                    return Err(DockError::UnknownFloating(fid));
                }
            }
        }
        if !can_drag_source(&self.tree, &self.policy, source) {
            return Err(DockError::PolicyRejected("item is not draggable"));
        }
        Ok(())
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
                let title = root.title.clone();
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
                let title = root.title.clone();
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
