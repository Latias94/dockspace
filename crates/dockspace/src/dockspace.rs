//! Unified synchronous docking controller ([`Dockspace`]).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use crate::close::CloseManager;
use crate::error::DockError;
use crate::events::{DockEffect, DockEvent, WorkspaceRevision};
use crate::geometry::{DockSide, LayoutDirection, LogicalRect};
use crate::ids::{FloatingId, ItemId, NodeId, RootId, SurfaceId, WorkspaceInstanceId};
#[cfg(feature = "motion")]
use crate::interaction::DragTarget;
use crate::interaction::{
    ActiveDrag, DragViewport, ExternalDragState, sanitize_floating_title_height,
};
use crate::layout::{
    FloatingChromeQuery, LayoutMetrics, SolveBuffers, SurfaceLayout, solve_surface_into,
};
use crate::model::{DockLayout, ItemLocation, SurfaceKind, TabMemberInfo, ZoomTarget};
use crate::policy::{DockPolicy, LayoutConfig};
use crate::resize::ActiveResize;
use crate::tree::WorkspaceTree;
#[cfg(feature = "motion")]
use crate::{layout::MotionTracker, motion::MotionFrame};

mod close;
mod drag;
pub use drag::StaticDragFrame;
mod multiview;
mod mutations;
mod persistence;
mod queries;
mod resize;
pub use queries::{TabCapabilities, TabGapIdentity, TitleSource};

#[derive(Clone, Copy, PartialEq, Eq)]
struct RevisionChanges(u8);

impl RevisionChanges {
    const NONE: Self = Self(0);
    const GEOMETRY: Self = Self(1);
    const Z_ORDER: Self = Self(2);
    const DURABLE: Self = Self(4);

    fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }

    fn structural(before: &WorkspaceTree, after: &WorkspaceTree) -> Self {
        // BTreeMap gives a stable surface order. Empty surfaces contribute no frames.
        fn floating_stacks(
            tree: &WorkspaceTree,
        ) -> impl Iterator<Item = (SurfaceId, FloatingId)> + '_ {
            tree.surfaces
                .values()
                .filter(|surface| surface.kind != SurfaceKind::Provisional)
                .flat_map(|surface| {
                    surface
                        .contained
                        .iter()
                        .map(move |frame| (surface.id, frame.id))
                })
        }
        let durable_changed = before.to_layout() != after.to_layout();
        let mut changes = Self::GEOMETRY;
        if durable_changed {
            changes = changes | Self::DURABLE;
        }
        if floating_stacks(before).ne(floating_stacks(after)) {
            changes | Self::Z_ORDER
        } else {
            changes
        }
    }
}

impl std::ops::BitOr for RevisionChanges {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

pub(crate) type TxGate = Arc<AtomicU8>;
pub(crate) const STAGED: u8 = 0;
pub(crate) const COMMITTED: u8 = 1;
pub(crate) const ABORTED: u8 = 2;
pub(crate) const DISPLACED: u8 = 3;

struct TxCommitGuard(TxGate);

impl TxCommitGuard {
    fn commit(self) {
        self.0.store(COMMITTED, Ordering::Release);
    }

    fn displace(self) {
        self.0.store(DISPLACED, Ordering::Release);
    }
}

impl Drop for TxCommitGuard {
    fn drop(&mut self) {
        let _ = self
            .0
            .compare_exchange(STAGED, ABORTED, Ordering::Release, Ordering::Relaxed);
    }
}

pub(crate) fn gates_live(captured: &[TxGate], active: Option<&[TxGate]>) -> bool {
    captured
        .iter()
        .all(|gate| match gate.load(Ordering::Acquire) {
            COMMITTED => true,
            STAGED => {
                active.is_none_or(|gates| gates.iter().any(|current| Arc::ptr_eq(current, gate)))
            }
            _ => false,
        })
}

/// Complete renderer-neutral docking workspace controller.
///
/// `Dockspace` owns layout topology, sizing constraints, active interactive gestures,
/// deferred close approval plans, optional motion trajectories, and multiview surface state.
/// Hosts supply container metrics, forward semantic intents, render [`SurfaceLayout`], and
/// execute drained [`DockEffect`]s.
#[derive(Debug)]
pub struct Dockspace {
    instance_id: WorkspaceInstanceId,
    staged_fallback_id: WorkspaceInstanceId,
    reset_generation: u64,
    gesture_generation: u64,
    pub(crate) tx_gates: Vec<TxGate>,
    revision: WorkspaceRevision,
    tree: WorkspaceTree,
    policy: DockPolicy,
    config: LayoutConfig,
    close: CloseManager,
    next_drag_id: Arc<AtomicU64>,
    active_drag: Option<ActiveDrag>,
    active_resize: Option<ActiveResize>,
    external_drag: Option<ExternalDragState>,
    #[cfg(feature = "motion")]
    motion: MotionTracker,
    last_surface_bounds: BTreeMap<SurfaceId, LogicalRect>,
    last_floating_title_heights: BTreeMap<FloatingId, f64>,
    last_surface_floating_title_heights: BTreeMap<SurfaceId, f64>,
    events: Vec<DockEvent>,
    effects: Vec<DockEffect>,
}

/// A clone preserves the presentation and gestures and starts an independent close session.
impl Clone for Dockspace {
    fn clone(&self) -> Self {
        let events = self
            .events
            .iter()
            .filter(|event| keep_session_event(event))
            .cloned()
            .collect();
        self.clone_with_session(
            WorkspaceInstanceId::allocate(),
            Vec::new(),
            CloseManager::default(),
            events,
        )
    }
}

fn keep_session_event(event: &DockEvent) -> bool {
    !matches!(
        event,
        DockEvent::ClosePending { .. } | DockEvent::CloseCancelled { .. }
    )
}

impl Dockspace {
    fn clone_for_transaction(&self) -> Self {
        let mut staged = self.clone_with_session(
            self.instance_id,
            self.tx_gates.clone(),
            self.close.clone(),
            self.events.clone(),
        );
        staged.staged_fallback_id = WorkspaceInstanceId::allocate();
        staged
    }

    fn clone_with_session(
        &self,
        instance_id: WorkspaceInstanceId,
        tx_gates: Vec<TxGate>,
        close: CloseManager,
        events: Vec<DockEvent>,
    ) -> Self {
        Self {
            instance_id,
            staged_fallback_id: instance_id,
            reset_generation: self.reset_generation,
            gesture_generation: self.gesture_generation,
            tx_gates,
            revision: self.revision,
            tree: self.tree.clone(),
            policy: self.policy.clone(),
            config: self.config.clone(),
            close,
            next_drag_id: Arc::clone(&self.next_drag_id),
            active_drag: self.active_drag.clone(),
            active_resize: self.active_resize.clone(),
            external_drag: self.external_drag.clone(),
            #[cfg(feature = "motion")]
            motion: self.motion.clone(),
            last_surface_bounds: self.last_surface_bounds.clone(),
            last_floating_title_heights: self.last_floating_title_heights.clone(),
            last_surface_floating_title_heights: self.last_surface_floating_title_heights.clone(),
            events,
            effects: self.effects.clone(),
        }
    }

    /// Returns the runtime identity shared by this workspace and its transaction stages.
    /// A displaced stage acquires its own identity as soon as its transaction aborts.
    #[must_use]
    pub fn instance_id(&self) -> WorkspaceInstanceId {
        if self.has_aborted_tx_gate() {
            self.staged_fallback_id
        } else {
            self.instance_id
        }
    }

    fn has_aborted_tx_gate(&self) -> bool {
        self.tx_gates
            .iter()
            .any(|gate| matches!(gate.load(Ordering::Acquire), ABORTED | DISPLACED))
    }

    // A stage can escape via mem::replace. Retire its inherited close session lazily,
    // since the guard that observes rollback no longer owns the displaced value.
    pub(crate) fn detach_aborted_transaction(&mut self) {
        if self.has_aborted_tx_gate() {
            self.instance_id = self.staged_fallback_id;
            self.tx_gates.clear();
            self.close = CloseManager::default();
            self.events.retain(keep_session_event);
        }
    }

    /// Starts at one and advances on each successful layout reset or document load.
    pub const fn reset_generation(&self) -> u64 {
        self.reset_generation
    }

    /// Returns the monotonic generation of internal drag and resize gestures.
    ///
    /// Starts at zero and advances on each successful gesture start, [`Self::cancel_all_gestures`]
    /// (including structural tree commits), and layout reset or replacement. A gesture that ends
    /// between two observations still advances the count.
    #[must_use]
    pub const fn gesture_generation(&self) -> u64 {
        self.gesture_generation
    }

    pub(crate) fn bump_gesture_generation(&mut self) {
        self.gesture_generation = self.gesture_generation.saturating_add(1);
    }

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
        let instance_id = WorkspaceInstanceId::allocate();
        Ok(Self {
            instance_id,
            staged_fallback_id: instance_id,
            reset_generation: 1,
            gesture_generation: 0,
            tx_gates: Vec::new(),
            revision: WorkspaceRevision {
                version: 1,
                geometry: 1,
                z_order: 1,
                durable: 1,
            },
            tree,
            policy,
            config,
            close: CloseManager::default(),
            next_drag_id: Arc::new(AtomicU64::new(0)),
            active_drag: None,
            active_resize: None,
            external_drag: None,
            #[cfg(feature = "motion")]
            motion: MotionTracker::default(),
            last_surface_bounds: BTreeMap::new(),
            last_floating_title_heights: BTreeMap::new(),
            last_surface_floating_title_heights: BTreeMap::new(),
            events: Vec::new(),
            effects: Vec::new(),
        })
    }

    /// Returns the monotonic version of the workspace layout and presentation state.
    #[must_use]
    pub const fn version(&self) -> u64 {
        self.revision.version
    }

    /// Returns a snapshot of committed workspace layout and presentation edits.
    /// Changes to external solver inputs through [`Self::config_mut`], [`Self::policy_mut`]
    /// or [`Self::set_policy`] do not advance these counters. Track those inputs separately.
    #[must_use]
    pub const fn revision(&self) -> WorkspaceRevision {
        self.revision
    }

    /// Returns the layout geometry counter. Pure floating raises leave it unchanged.
    #[must_use]
    pub const fn geometry_version(&self) -> u64 {
        self.revision.geometry
    }

    /// Returns the contained floating stack counter.
    #[must_use]
    pub const fn z_order_version(&self) -> u64 {
        self.revision.z_order
    }

    /// Returns the persistence counter, including placement edits that emit no layout change.
    #[must_use]
    pub const fn durable_version(&self) -> u64 {
        self.revision.durable
    }

    /// Borrows the current [`DockPolicy`].
    #[must_use]
    pub const fn policy(&self) -> &DockPolicy {
        &self.policy
    }

    /// Mutably borrows [`DockPolicy`] to adjust permissions dynamically.
    /// Use [`Self::set_policy`] to replace the policy and discard invalidated close plans immediately.
    /// This external solver input can affect the next solve without advancing [`WorkspaceRevision`].
    pub fn policy_mut(&mut self) -> &mut DockPolicy {
        self.detach_aborted_transaction();
        self.close.discard_stale(&self.tree, &self.policy);
        self.close.invalidate_validation_cache();
        &mut self.policy
    }

    /// Replaces the docking policy and discards pending close plans invalidated by it.
    /// This external solver input can affect the next solve without advancing [`WorkspaceRevision`].
    pub fn set_policy(&mut self, policy: DockPolicy) {
        self.detach_aborted_transaction();
        self.policy = policy;
        self.close.discard_stale(&self.tree, &self.policy);
    }

    /// Borrows the current [`LayoutConfig`].
    #[must_use]
    pub const fn config(&self) -> &LayoutConfig {
        &self.config
    }

    /// Mutably borrows [`LayoutConfig`].
    /// This external solver input can affect the next solve without advancing [`WorkspaceRevision`].
    pub fn config_mut(&mut self) -> &mut LayoutConfig {
        self.last_floating_title_heights.clear();
        self.last_surface_floating_title_heights.clear();
        &mut self.config
    }

    /// Drains all committed [`DockEvent`]s since the last drain.
    pub fn drain_events(&mut self) -> Vec<DockEvent> {
        self.detach_aborted_transaction();
        std::mem::take(&mut self.events)
    }

    /// Drains all pending [`DockEffect`]s for the host to execute (e.g. open/close/move OS windows).
    pub fn drain_effects(&mut self) -> Vec<DockEffect> {
        self.detach_aborted_transaction();
        std::mem::take(&mut self.effects)
    }

    /// Applies a compound edit atomically, including its events, effects, and gesture changes.
    ///
    /// The closure receives a staged workspace. Returning an error discards its changes.
    pub fn try_transaction<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, DockError>,
    ) -> Result<T, DockError> {
        self.try_transaction_with_error(f)
    }

    /// Stages a compound edit like [`Self::try_transaction`], preserving the caller's error type.
    pub fn try_transaction_with_error<T, E>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        self.detach_aborted_transaction();
        let mut staged = self.clone_for_transaction();
        let guard = TxCommitGuard(Arc::new(AtomicU8::new(STAGED)));
        staged.tx_gates.push(Arc::clone(&guard.0));
        let value = f(&mut staged)?;
        // A replacement workspace owns its own session. Mark the displaced stage's gate so
        // escaped stages detach their close session while LayoutHistory retains committed records.
        if staged.instance_id == self.instance_id
            && staged
                .tx_gates
                .last()
                .is_some_and(|gate| Arc::ptr_eq(gate, &guard.0))
        {
            staged.tx_gates.pop();
            guard.commit();
        } else {
            guard.displace();
            staged.gesture_generation = staged
                .gesture_generation
                .max(self.gesture_generation)
                .saturating_add(1);
        }
        *self = staged;
        Ok(value)
    }

    /// Returns the workspace's explicit primary main surface ID.
    #[must_use]
    pub const fn primary_surface(&self) -> SurfaceId {
        self.tree.primary_surface
    }

    /// Returns all surface IDs (excluding transient provisional tear-off surfaces).
    #[must_use]
    pub fn surfaces(&self) -> Vec<SurfaceId> {
        self.surfaces_iter().collect()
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

    /// Enclosing active layout tabs, nearest ancestor first, confined to the solved tree.
    pub fn enclosing_tabs(&self, layout: &SurfaceLayout, node: NodeId) -> Vec<NodeId> {
        let mut ancestors = Vec::new();
        if layout.node_bounds(node).is_none() {
            return ancestors;
        }
        let mut child = node;
        while let Some(parent) = self.tree.parent_node(child) {
            if layout.node_bounds(parent).is_none() {
                break;
            }
            if let Some(tabs) = layout.tabs(parent) {
                if tabs.selected != Some(crate::TabKey::Layout(child)) {
                    break;
                }
                ancestors.push(parent);
            }
            child = parent;
        }
        ancestors
    }

    /// Finds the nearest focusable group with multiple visible members, starting at focus.
    pub fn cyclable_tabs_node(&self, layout: &SurfaceLayout, focused: NodeId) -> Option<NodeId> {
        let cyclable = |node| {
            layout
                .tabs(node)
                .is_some_and(crate::SolvedTabs::is_switchable)
                && layout.is_tabs_focusable(node)
        };
        if cyclable(focused) {
            return Some(focused);
        }
        self.enclosing_tabs(layout, focused)
            .into_iter()
            .find(|&node| cyclable(node))
    }

    /// Returns tab groups with visible members in model layout order for pane cycling.
    ///
    /// Traverses open `Docked` edge docks, the main tree, open `Island` edge docks,
    /// then contained floating frames from back to front.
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
            .filter(|dock| dock.open && dock.mode == crate::EdgeDockMode::Docked)
            .map(|dock| dock.root)
            .chain(surface.main_root)
            .chain(
                surface
                    .edge_docks
                    .values()
                    .filter(|dock| dock.open && dock.mode == crate::EdgeDockMode::Island)
                    .map(|dock| dock.root),
            )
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
    #[must_use]
    pub fn items_in_root(&self, root: RootId) -> Vec<ItemId> {
        self.tree
            .roots
            .get(&root)
            .map_or_else(Vec::new, |root| self.items_in_node(root.node))
    }

    /// Returns all items on `surface` across its main tree, edge docks, and contained floats,
    /// including inactive and hidden items (empty if `surface` is unknown).
    #[must_use]
    pub fn items_in_surface(&self, surface: SurfaceId) -> Vec<ItemId> {
        let mut items = Vec::new();
        if let Some(surface) = self.tree.surfaces.get(&surface) {
            for root_id in WorkspaceTree::surface_roots(surface) {
                if let Some(root) = self.tree.roots.get(&root_id) {
                    self.tree.collect_node_items(root.node, &mut items);
                }
            }
        }
        items
    }

    /// Returns the exact location and visibility/active state of `item`.
    #[must_use]
    pub fn item_location(&self, item: ItemId) -> Option<ItemLocation> {
        self.tree.item_location(item)
    }

    /// Returns the generation of the current instance of `item`, including hidden items.
    /// Compare within a workspace to detect [`Self::renew_item_instance`] or reinsertion.
    #[must_use]
    pub fn item_generation(&self, item: ItemId) -> Option<u64> {
        self.tree.item_generation(item)
    }

    /// Returns whether `item` is present in the workspace and currently visible (not hidden).
    #[must_use]
    pub fn is_item_open(&self, item: ItemId) -> bool {
        self.tree.item_generation(item).is_some() && !self.tree.is_item_hidden(item)
    }

    /// Revokes close approvals when the logical owner of an existing slot changes.
    ///
    /// Layout topology, item ID, focus, and ordering remain intact. Returns `false` if `item`
    /// is not currently in the workspace.
    pub fn renew_item_instance(&mut self, item: ItemId) -> bool {
        self.detach_aborted_transaction();
        if self.tree.item_generation(item).is_none() {
            return false;
        }
        self.tree.register_item_generation(item);
        self.close.discard_stale(&self.tree, &self.policy);
        true
    }

    /// Returns the main root ID on `surface`, or `None` if `surface` is unknown or currently empty.
    #[must_use]
    pub fn main_root(&self, surface: SurfaceId) -> Option<RootId> {
        self.tree.surfaces.get(&surface).and_then(|s| s.main_root)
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

    /// Whether the core retains an external drag sample, including its overlay or dwell timer.
    #[must_use]
    pub const fn has_external_drag(&self) -> bool {
        self.external_drag.is_some()
    }

    /// Cancels all active internal drags, resizes, and external drag overlays.
    pub fn cancel_all_gestures(&mut self) {
        self.cancel_drag();
        self.cancel_resize();
        self.external_drag = None;
        self.bump_gesture_generation();
    }

    /// Pure read-only static layout solve for `surface` (zero mutation, zero motion interpolation).
    pub fn solve(
        &self,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
    ) -> Result<SurfaceLayout, DockError> {
        let mut buffers = SolveBuffers::default();
        self.solve_into(surface, bounds, direction, metrics, &mut buffers)?;
        Ok(buffers.into_layout().unwrap())
    }

    /// Solves a static frame into caller-owned reusable storage.
    pub fn solve_into<'a>(
        &self,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
        buffers: &'a mut SolveBuffers,
    ) -> Result<&'a SurfaceLayout, DockError> {
        let cached = buffers.cache.begin(metrics);
        let layout = self.build_layout(
            surface,
            bounds,
            direction,
            &cached,
            &mut buffers.scratch,
            buffers.output.take(),
            &mut buffers.heights,
        )?;
        Ok(buffers.output.insert(layout))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_layout(
        &self,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
        scratch: &mut crate::layout::SolverScratch,
        mut previous: Option<SurfaceLayout>,
        title_heights: &mut Vec<(FloatingId, f64)>,
    ) -> Result<SurfaceLayout, DockError> {
        let empty = crate::layout::FrozenLayout::default();
        let frozen = self.active_frozen_layout(surface).unwrap_or(&empty);
        if let Some(old) = previous.as_mut().and_then(|p| p.overlay.take()) {
            scratch.drag.recycle(old);
        }
        let mut layout = solve_surface_into(
            &self.tree,
            &self.policy,
            &self.config,
            surface,
            bounds,
            direction,
            metrics,
            frozen,
            scratch,
            previous,
            title_heights,
        )?;
        layout.overlay =
            self.overlay_for_surface(&layout, title_heights, metrics, &mut scratch.drag);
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
        let mut buffers = SolveBuffers::default();
        self.solve_frame_into(surface, bounds, direction, metrics, &mut buffers)?;
        Ok(buffers.into_layout().unwrap())
    }

    /// Solves and records a static frame, retaining nested allocations for the next frame.
    pub fn solve_frame_into<'a>(
        &mut self,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
        buffers: &'a mut SolveBuffers,
    ) -> Result<&'a SurfaceLayout, DockError> {
        #[cfg(feature = "motion")]
        self.settle_surface_motion(surface);
        self.solve_into(surface, bounds, direction, metrics, buffers)?;
        let layout = buffers.output.as_ref().unwrap();
        self.record_frame(layout, &buffers.heights, &mut buffers.scratch.drag);
        Ok(layout)
    }

    /// Solves and records a frame for `surface`, advancing optional [`MotionFrame`] trajectories.
    ///
    /// Passing `None` is equivalent to [`Self::solve_frame`]. Resizing and drag targeting
    /// settle layout geometry immediately while drop previews animate independently.
    #[cfg(feature = "motion")]
    pub fn solve_frame_animated(
        &mut self,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &dyn LayoutMetrics,
        motion: Option<MotionFrame>,
    ) -> Result<SurfaceLayout, DockError> {
        let Some(frame) = motion else {
            return self.solve_frame(surface, bounds, direction, metrics);
        };
        let mut buffers = SolveBuffers::default();
        self.solve_frame_animated_into(surface, bounds, direction, metrics, frame, &mut buffers)?;
        Ok(buffers.into_layout().unwrap())
    }

    /// Solves into reusable storage using the same absolute host clock as drag and dwell.
    #[cfg(feature = "motion")]
    pub fn solve_frame_animated_into<'a>(
        &mut self,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        host: &dyn LayoutMetrics,
        frame: MotionFrame,
        buffers: &'a mut SolveBuffers,
    ) -> Result<&'a SurfaceLayout, DockError> {
        self.sample_dwell_timers(frame.now);
        let cached = buffers.cache.begin(host);
        let metrics = &cached;
        let solved = self
            .build_layout(
                surface,
                bounds,
                direction,
                metrics,
                &mut buffers.scratch,
                buffers.output.take(),
                &mut buffers.heights,
            )
            .and_then(|mut layout| {
                use crate::layout::GuideClusterScope;
                let direct = self
                    .active_resize
                    .as_ref()
                    .is_some_and(|resize| resize.surface() == surface)
                    || self.drag_targets_surface(surface);
                let drop_preview_scope =
                    self.active_drag
                        .as_ref()
                        .and_then(|drag| match drag.target {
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
                self.record_frame(&layout, &buffers.heights, &mut buffers.scratch.drag);
                if let Err(error) = self.motion.animate(
                    &mut layout,
                    &self.tree,
                    &self.policy,
                    &self.config,
                    metrics,
                    frame,
                    direct,
                    drop_preview_scope,
                    &mut buffers.scratch,
                ) {
                    buffers.scratch.park(layout);
                    return Err(error);
                }
                Ok(layout)
            });
        if solved.is_err() {
            self.settle_surface_motion(surface);
        }
        Ok(buffers.output.insert(solved?))
    }

    fn record_frame(
        &mut self,
        layout: &SurfaceLayout,
        title_heights: &[(FloatingId, f64)],
        scratch: &mut crate::interaction::DragScratch,
    ) {
        self.last_surface_bounds
            .insert(layout.surface, layout.bounds);
        for &(id, height) in title_heights {
            self.last_floating_title_heights.insert(id, height);
        }
        if let Some(&(_, height)) = title_heights.last() {
            self.last_surface_floating_title_heights
                .insert(layout.surface, height);
        }
        if self.active_drag.is_none() && self.external_drag.is_none() {
            return;
        }
        let matches = |v: &DragViewport| v.matches(layout, &self.config, self.revision.version);
        if let Some(drag) = &mut self.active_drag
            && drag
                .viewport
                .as_ref()
                .is_some_and(|old| old.surface == layout.surface && !matches(old))
        {
            drag.clear_target();
        }
        if self
            .external_drag
            .as_ref()
            .is_some_and(|drag| drag.viewport.surface == layout.surface && !matches(&drag.viewport))
        {
            self.external_drag = None;
        }
        // The internal drag owns the static overlay when its viewport matches.
        // Reuse its measured verdict before motion interpolation or host effects.
        if let Some(drag) = &mut self.active_drag
            && drag.viewport.as_ref().is_some_and(matches)
            && drag.sample.is_some()
            && !layout
                .overlay
                .as_ref()
                .is_some_and(|overlay| overlay.drop_allowed)
        {
            drag.invalidate_target();
        }
        if let Some(drag) = &self.external_drag
            && matches(&drag.viewport)
            && !self.target_matches_frame(
                layout,
                &drag.viewport,
                drag.sample,
                &drag.overlay,
                None,
                None,
                scratch,
            )
            && let Some(drag) = &mut self.external_drag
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
        self.detach_aborted_transaction();
        self.cancel_all_gestures();
        // The staged tree may still contain the provisional surface just closed by cancellation.
        staged
            .surfaces
            .retain(|_, surface| surface.kind != SurfaceKind::Provisional);
        self.close.discard_stale(&staged, &self.policy);
        self.tree = staged;
        let invalid: Vec<_> = self
            .tree
            .surfaces
            .values()
            .filter_map(|s| {
                s.zoomed
                    .filter(|&target| !self.zoom_target_permitted(s.id, target))
                    .map(|_| s.id)
            })
            .collect();
        for surface in invalid {
            self.clear_zoom(surface);
        }
        self.prune_floating_title_heights();
    }

    fn commit_structural_tree(&mut self, staged: WorkspaceTree) -> RevisionChanges {
        let changes = RevisionChanges::structural(&self.committed_tree(), &staged);
        self.commit_tree(staged);
        changes
    }

    fn commit_structural_edit(
        &mut self,
        mut staged: WorkspaceTree,
    ) -> Result<RevisionChanges, DockError> {
        let report = staged.normalize()?;
        let changes = self.commit_structural_tree(staged);
        self.emit_normalize_report(report);
        Ok(changes)
    }

    fn validate_docking(&self) -> Result<(), DockError> {
        if self.policy.locked || !self.policy.allow_docking {
            return Err(DockError::PolicyRejected("docking is disabled"));
        }
        Ok(())
    }

    fn surface_of_node(&self, node: NodeId) -> Result<SurfaceId, DockError> {
        self.tree
            .find_surface_and_root_of_node(node)
            .map(|(surface, _)| surface)
            .ok_or(DockError::UnknownNode(node))
    }

    fn emit_normalize_report(&mut self, report: crate::tree::NormalizeReport) {
        for (surface, floating) in report.retired_floatings {
            self.last_floating_title_heights.remove(&floating);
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
        self.last_surface_floating_title_heights.remove(&surface);
        self.prune_floating_title_heights();
        #[cfg(feature = "motion")]
        self.settle_surface_motion(surface);
        self.events.push(DockEvent::SurfaceClosed { surface });
        self.effects.push(DockEffect::CloseSurface { surface });
    }

    pub(super) fn prune_floating_title_heights(&mut self) {
        if self.last_floating_title_heights.is_empty() {
            return;
        }
        let live: BTreeSet<FloatingId> = self
            .tree
            .surfaces
            .values()
            .flat_map(|surface| surface.contained.iter().map(|frame| frame.id))
            .collect();
        self.last_floating_title_heights
            .retain(|id, _| live.contains(id));
    }

    pub(super) fn effective_surface_floating_title_height(&self, surface: SurfaceId) -> f64 {
        self.last_surface_floating_title_heights
            .get(&surface)
            .copied()
            .unwrap_or(self.config.floating_title_height)
    }

    pub(super) fn effective_floating_title_height(&self, floating: FloatingId) -> f64 {
        self.last_floating_title_heights
            .get(&floating)
            .copied()
            .unwrap_or(self.config.floating_title_height)
    }

    pub(super) fn query_floating_title_height(
        &self,
        surface: SurfaceId,
        floating: FloatingId,
        metrics: &dyn LayoutMetrics,
    ) -> f64 {
        let Some(frame) = self
            .tree
            .surfaces
            .get(&surface)
            .and_then(|s| s.contained.iter().find(|f| f.id == floating))
        else {
            return self.effective_floating_title_height(floating);
        };
        let root_title = self
            .tree
            .roots
            .get(&frame.root)
            .and_then(|root| root.title.as_deref());
        let requested = metrics.floating_title_height(
            FloatingChromeQuery {
                surface,
                floating,
                root: frame.root,
                title: root_title,
            },
            &self.config,
        );
        sanitize_floating_title_height(requested, &self.config)
    }

    fn bump_revalidated_revision(&mut self, changes: RevisionChanges) {
        let previous = self.revision.version;
        self.bump_revision(changes);
        let internal = self
            .active_drag
            .as_mut()
            .and_then(|drag| drag.viewport.as_mut());
        let external = self.external_drag.as_mut().map(|drag| &mut drag.viewport);
        for viewport in internal.into_iter().chain(external) {
            if viewport.version == previous {
                viewport.version = self.revision.version;
            }
        }
    }

    fn bump_revision(&mut self, changes: RevisionChanges) {
        if changes == RevisionChanges::NONE {
            return;
        }
        self.prune_dwell_timers(None);
        if changes.contains(RevisionChanges::GEOMETRY) {
            self.revision.geometry = self.revision.geometry.saturating_add(1);
        }
        if changes.contains(RevisionChanges::Z_ORDER) {
            self.revision.z_order = self.revision.z_order.saturating_add(1);
        }
        if changes.contains(RevisionChanges::DURABLE) {
            self.revision.durable = self.revision.durable.saturating_add(1);
        }
        self.revision.version = self.revision.version.saturating_add(1);
        self.events.push(DockEvent::LayoutChanged {
            version: self.revision.version,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DockNode;

    #[test]
    fn revision_flags_ignore_empty_changes_and_saturate_independently() {
        let layout = DockLayout::single(DockNode::pane(ItemId::const_new::<1>()));
        let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
        ds.revision = WorkspaceRevision {
            version: u64::MAX - 1,
            geometry: u64::MAX,
            z_order: 1,
            durable: u64::MAX - 1,
        };
        let before = ds.revision();
        ds.bump_revision(RevisionChanges::NONE);
        ds.bump_revalidated_revision(RevisionChanges::NONE);
        assert_eq!(ds.revision(), before);
        assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);

        ds.bump_revision(RevisionChanges::GEOMETRY | RevisionChanges::DURABLE);
        ds.bump_revalidated_revision(RevisionChanges::Z_ORDER | RevisionChanges::DURABLE);
        assert_eq!(
            ds.revision(),
            WorkspaceRevision {
                version: u64::MAX,
                geometry: u64::MAX,
                z_order: 2,
                durable: u64::MAX,
            }
        );
        assert_eq!(
            ds.drain_events(),
            [
                DockEvent::LayoutChanged { version: u64::MAX },
                DockEvent::LayoutChanged { version: u64::MAX },
            ]
        );
    }
}
