//! Constraint-aware splitter, multi-arm junction, grid track, edge dock, and floating resize math.

use std::collections::BTreeMap;

use crate::error::DockError;
use crate::geometry::{Axis, DockSide, LayoutDirection, LogicalPoint, LogicalRect, ResizeEdge};
use crate::ids::{FloatingId, JunctionId, NodeId, SplitterId, SurfaceId, TabKey};
use crate::layout::{
    FrozenLayout, LayoutMetrics, ResolvedGridShape, SurfaceLayout, solve_edge_dock_budget,
    solve_surface,
};
use crate::policy::{DockPolicy, LayoutConfig, ResizePropagation};
use crate::tree::{NodeKind, WorkspaceTree, normalize_split_weights};

/// Discrete keyboard or accessibility adjustment for a split/grid divider.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SplitterAdjustment {
    /// Move divider by `delta` logical points along its axis.
    Delta(f64),
    /// Move divider to its minimum feasible position.
    Minimum,
    /// Move divider to its maximum feasible position.
    Maximum,
    /// Equalize adjacent children's extents (or all tracks when `all == true`).
    Equalize {
        /// Equalize every sibling in the container rather than only the adjacent pair.
        all: bool,
    },
    /// Restore preferred extents declared by [`crate::PaneSizing`], falling back to equal weights.
    Preferred,
}

/// Feasible normalized position range `[min_fraction, max_fraction]` of a splitter for a11y sliders.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitterRange {
    /// Current fraction (`0.0..=1.0`) of the incident pair's combined extent before the divider.
    pub current: f64,
    /// Minimum feasible fraction respecting pane minimums and maxima.
    pub min: f64,
    /// Maximum feasible fraction respecting pane minimums and maxima.
    pub max: f64,
}

/// The control currently being dragged in a resize or floating move gesture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActiveResizeTarget {
    /// Split or grid divider.
    Splitter(SplitterId),
    /// Multi-arm splitter junction.
    Junction(JunctionId),
    /// Edge dock resize handle.
    EdgeDock {
        /// Owning surface.
        surface: SurfaceId,
        /// Logical side of the edge dock.
        side: DockSide,
    },
    /// Contained floating move or resize handle.
    Floating {
        /// Owning surface.
        surface: SurfaceId,
        /// Floating frame being manipulated.
        floating: FloatingId,
    },
}

/// Active interactive resize session frozen at pointer-down so Auto Grid & touching boundaries stay rock-solid.
#[derive(Clone, Debug)]
pub(crate) enum ActiveResize {
    Splitter {
        surface: SurfaceId,
        splitter: SplitterId,
        axis: Axis,
        origin: LogicalPoint,
        direction: LayoutDirection,
        surface_bounds: LogicalRect,
        /// Scoped snapshot recording ONLY nodes actually mutated by this gesture.
        initial_weights: BTreeMap<NodeId, SavedNodeWeights>,
        frozen: FrozenLayout,
        scratch: Box<ResizeScratch>,
    },
    Junction {
        surface: SurfaceId,
        junction: JunctionId,
        origin: LogicalPoint,
        direction: LayoutDirection,
        surface_bounds: LogicalRect,
        /// Scoped snapshot recording ONLY nodes actually mutated by this gesture.
        initial_weights: BTreeMap<NodeId, SavedNodeWeights>,
        frozen: FrozenLayout,
        scratch: Box<ResizeScratch>,
    },
    EdgeDock {
        surface: SurfaceId,
        side: DockSide,
        direction: LayoutDirection,
        surface_bounds: LogicalRect,
        origin: LogicalPoint,
        /// Persisted reopen size captured before drag began (preserved across snap-to-collapse).
        initial_stored_size: f64,
        /// Actual rendered extent of the drawer at pointer-down (eliminates dead drag zone when clamped).
        initial_displayed_extent: f64,
        started_open: bool,
        scratch: Box<ResizeScratch>,
    },
    FloatingMove {
        surface: SurfaceId,
        floating: FloatingId,
        origin: LogicalPoint,
        initial_bounds: LogicalRect,
        initial_displayed_bounds: LogicalRect,
    },
    FloatingResize {
        surface: SurfaceId,
        floating: FloatingId,
        edge: ResizeEdge,
        origin: LogicalPoint,
        initial_bounds: LogicalRect,
        initial_displayed_bounds: LogicalRect,
    },
}

impl ActiveResize {
    pub(crate) const fn surface(&self) -> SurfaceId {
        match *self {
            Self::Splitter { surface, .. }
            | Self::Junction { surface, .. }
            | Self::EdgeDock { surface, .. }
            | Self::FloatingMove { surface, .. }
            | Self::FloatingResize { surface, .. } => surface,
        }
    }

    pub(crate) fn target(&self) -> ActiveResizeTarget {
        match *self {
            Self::Splitter { splitter, .. } => ActiveResizeTarget::Splitter(splitter),
            Self::Junction { ref junction, .. } => ActiveResizeTarget::Junction(junction.clone()),
            Self::EdgeDock { surface, side, .. } => ActiveResizeTarget::EdgeDock { surface, side },
            Self::FloatingMove {
                surface, floating, ..
            }
            | Self::FloatingResize {
                surface, floating, ..
            } => ActiveResizeTarget::Floating { surface, floating },
        }
    }

    pub(crate) fn restore(&self, tree: &mut WorkspaceTree) {
        match *self {
            Self::Splitter {
                ref initial_weights,
                ..
            }
            | Self::Junction {
                ref initial_weights,
                ..
            } => {
                restore_weights_snapshot(tree, initial_weights);
            }
            Self::EdgeDock {
                surface,
                side,
                initial_stored_size,
                started_open,
                ..
            } => {
                if let Some(dock) = tree
                    .surfaces
                    .get_mut(&surface)
                    .and_then(|s| s.edge_docks.get_mut(&side))
                {
                    dock.size = initial_stored_size;
                    dock.open = started_open;
                }
            }
            Self::FloatingMove {
                surface,
                floating,
                initial_bounds,
                ..
            }
            | Self::FloatingResize {
                surface,
                floating,
                initial_bounds,
                ..
            } => {
                if let Some(frame) = tree
                    .surfaces
                    .get_mut(&surface)
                    .and_then(|s| s.contained.iter_mut().find(|f| f.id == floating))
                {
                    frame.bounds = initial_bounds;
                }
            }
        }
    }
}

fn find_layout_grid_shape(layout: &SurfaceLayout, node: NodeId) -> Option<ResolvedGridShape> {
    layout
        .main
        .as_ref()
        .and_then(|t| t.grid_shapes.get(&node).copied())
        .or_else(|| {
            layout
                .contained
                .iter()
                .find_map(|f| f.tree.grid_shapes.get(&node).copied())
        })
        .or_else(|| {
            layout
                .edge_docks
                .iter()
                .find_map(|d| d.tree.as_ref()?.grid_shapes.get(&node).copied())
        })
}

fn solved_grid_extents(
    layout: &SurfaceLayout,
    grid: NodeId,
    axis: Axis,
    count: usize,
    extents: &mut Vec<f64>,
) {
    extents.clear();
    extents.resize(count, 0.);
    let reversed = axis == Axis::Horizontal && layout.direction == LayoutDirection::Rtl;
    for divider in layout.all_splitters() {
        if let SplitterId::GridTrack {
            node,
            axis: track_axis,
            index,
        } = divider.id
            && node == grid
            && track_axis == axis
        {
            extents[index + usize::from(reversed)] = divider.before_bounds.axis_extent(axis);
            extents[index + usize::from(!reversed)] = divider.after_bounds.axis_extent(axis);
        }
    }
}
#[derive(Default)]
pub(crate) struct ResizeScratch {
    buffers: crate::SolveBuffers,
    pub(crate) preview: BTreeMap<NodeId, SavedNodeWeights>,
    tracks: ResizeTracks,
}
// Cloned sessions retain their origin and live model but need no previous scratch.
impl Clone for ResizeScratch {
    fn clone(&self) -> Self {
        Self::default()
    }
}
impl std::fmt::Debug for ResizeScratch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ResizeScratch")
    }
}
impl ResizeScratch {
    pub(crate) fn save_preview(&mut self, tree: &WorkspaceTree, id: NodeId) {
        record_node_weights_if_absent(&mut self.preview, tree, id);
        match (
            self.preview.get_mut(&id),
            tree.nodes.get(&id).map(|n| &n.kind),
        ) {
            (
                Some(SavedNodeWeights::Split { weights, .. }),
                Some(NodeKind::Split { children, .. }),
            ) => {
                weights.clear();
                weights.extend(children.iter().map(|c| c.weight));
            }
            (
                Some(SavedNodeWeights::Grid { rows, cols, .. }),
                Some(NodeKind::Grid {
                    row_weights,
                    col_weights,
                    ..
                }),
            ) => {
                rows.clone_from(row_weights);
                cols.clone_from(col_weights);
            }
            _ => {}
        }
    }
}
#[derive(Default)]
struct ResizeTracks {
    children: Vec<NodeId>,
    indices: Vec<usize>,
    extents: Vec<f64>,
    old: Vec<f64>,
    mins: Vec<f64>,
    maxs: Vec<Option<f64>>,
    seen: Vec<bool>,
    frontier: Frontier,
}
#[derive(Default)]
struct Frontier {
    visible: Vec<usize>,
    extents: Vec<f64>,
}
impl ResizeTracks {
    fn load(
        &mut self,
        tree: &WorkspaceTree,
        layout: &SurfaceLayout,
        splitter: SplitterId,
    ) -> Result<(Axis, usize), DockError> {
        self.children.clear();
        self.indices.clear();
        self.extents.clear();
        self.mins.clear();
        self.maxs.clear();
        let unknown = DockError::UnknownSplitter(splitter);
        match splitter {
            SplitterId::Split { node, index } => {
                let Some(NodeKind::Split { axis, children }) =
                    tree.nodes.get(&node).map(|n| &n.kind)
                else {
                    return Err(unknown);
                };
                for (i, child) in children.iter().enumerate() {
                    self.children.push(child.node);
                    if !tree.is_node_visible(child.node) {
                        continue;
                    }
                    self.indices.push(i);
                    let b = layout.measured(child.node).ok_or_else(|| unknown.clone())?;
                    self.extents.push(
                        layout
                            .node_bounds(child.node)
                            .ok_or_else(|| unknown.clone())?
                            .axis_extent(*axis),
                    );
                    self.mins.push(b.axis_min(*axis));
                    self.maxs.push(b.axis_max(*axis));
                }
                let position = self
                    .indices
                    .iter()
                    .position(|&i| i == index)
                    .filter(|&i| i + 1 < self.indices.len())
                    .ok_or(unknown)?;
                Ok((*axis, position))
            }
            SplitterId::GridTrack { node, axis, index } => {
                let shape = find_layout_grid_shape(layout, node).ok_or_else(|| unknown.clone())?;
                let count = match axis {
                    Axis::Horizontal => shape.columns,
                    Axis::Vertical => shape.rows,
                };
                if index >= count.saturating_sub(1) {
                    return Err(unknown);
                }
                let Some(NodeKind::Grid { children, .. }) = tree.nodes.get(&node).map(|n| &n.kind)
                else {
                    return Err(unknown);
                };
                self.children.extend_from_slice(children);
                self.mins.resize(count, 0.);
                self.maxs.resize(count, None);
                self.seen.clear();
                self.seen.resize(count, false);
                for (i, &id) in children
                    .iter()
                    .take(shape.rows.saturating_mul(shape.columns))
                    .enumerate()
                {
                    if !tree.is_node_visible(id) {
                        continue;
                    }
                    let b = layout.measured(id).ok_or_else(|| unknown.clone())?;
                    let t = match axis {
                        Axis::Horizontal => i % shape.columns,
                        Axis::Vertical => i / shape.columns,
                    };
                    self.mins[t] = self.mins[t].max(b.axis_min(axis));
                    let max = b.axis_max(axis);
                    self.maxs[t] = if self.seen[t] {
                        self.maxs[t].zip(max).map(|(a, b)| a.max(b))
                    } else {
                        max
                    }
                    .map(|v| v.max(self.mins[t]));
                    self.seen[t] = true;
                }
                solved_grid_extents(layout, node, axis, count, &mut self.extents);
                Ok((axis, index))
            }
        }
    }
    fn feasible(
        &mut self,
        tree: &WorkspaceTree,
        layout: &SurfaceLayout,
        arm: SplitterId,
        propagation: ResizePropagation,
    ) -> Result<(f64, f64), DockError> {
        let (_, index) = self.load(tree, layout, arm)?;
        self.old.clone_from(&self.extents);
        let pos = redistribute_tracks(
            &mut self.extents,
            &self.mins,
            &self.maxs,
            index,
            1e12,
            propagation,
        );
        let neg = redistribute_tracks(
            &mut self.old,
            &self.mins,
            &self.maxs,
            index,
            -1e12,
            propagation,
        );
        Ok((neg.min(0.), pos.max(0.)))
    }
}

/// Applies an atomic multi-arm junction displacement `(dx, dy)` by intersecting feasible delta ranges
/// across every collinear arm on each axis so junctions never split apart.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_junction_delta(
    tree: &mut WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface_id: SurfaceId,
    junction: &JunctionId,
    dx: f64,
    dy: f64,
    surface_bounds: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
    frozen: &FrozenLayout,
    snapshot: &mut BTreeMap<NodeId, SavedNodeWeights>,
    scratch: &mut ResizeScratch,
) -> Result<Option<bool>, DockError> {
    if !policy.allow_resizing {
        return Err(DockError::PolicyRejected("resizing is disabled"));
    }
    let (layout, _) = scratch.buffers.solve_gesture(
        tree,
        policy,
        config,
        surface_id,
        surface_bounds,
        direction,
        metrics,
        frozen,
    )?;
    if !layout
        .all_junctions()
        .any(|j| &j.id == junction && j.operable)
    {
        return Ok(None);
    }
    let tracks = &mut scratch.tracks;
    let mut ranges = [(f64::NEG_INFINITY, f64::INFINITY); 2];
    for &arm in &junction.arms {
        let solved = layout
            .all_splitters()
            .find(|s| s.id == arm)
            .ok_or(DockError::UnknownSplitter(arm))?;
        if !solved.operable {
            return Ok(None);
        }
        let (lo, hi) = tracks.feasible(tree, layout, arm, config.resize_propagation)?;
        let range = &mut ranges[usize::from(solved.axis == Axis::Vertical)];
        range.0 = range.0.max(lo);
        range.1 = range.1.min(hi);
    }
    let mut any = false;
    for (i, (axis, delta)) in [(Axis::Horizontal, dx), (Axis::Vertical, dy)]
        .into_iter()
        .enumerate()
    {
        let (lo, hi) = ranges[i];
        if !delta.is_finite() || lo > hi {
            continue;
        }
        let delta = delta.clamp(lo, hi);
        if delta.abs() < 1e-6 {
            continue;
        }
        for &arm in &junction.arms {
            if layout
                .all_splitters()
                .any(|s| s.id == arm && s.axis == axis)
            {
                any |= apply_splitter_delta_on_layout(
                    tree,
                    config,
                    layout,
                    arm,
                    delta,
                    Some(snapshot),
                    tracks,
                )?;
            }
        }
    }
    Ok(Some(any))
}

/// Applies a displacement `delta_px` (in logical axis coordinates, already sign-adjusted for RTL) to one `SplitterId`,
/// including touching-frontier descendant propagation and `Adjacent`/`Outward` sibling transfer.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_splitter_delta(
    tree: &mut WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface_id: SurfaceId,
    splitter: SplitterId,
    delta_px: f64,
    surface_bounds: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
    frozen: &FrozenLayout,
    snapshot: Option<&mut BTreeMap<NodeId, SavedNodeWeights>>,
    scratch: &mut ResizeScratch,
) -> Result<bool, DockError> {
    if !policy.allow_resizing {
        return Err(DockError::PolicyRejected("resizing is disabled"));
    }
    if !delta_px.is_finite() || delta_px.abs() < 1e-6 {
        return Ok(false);
    }

    let (layout, _) = scratch.buffers.solve_gesture(
        tree,
        policy,
        config,
        surface_id,
        surface_bounds,
        direction,
        metrics,
        frozen,
    )?;
    let tracks = &mut scratch.tracks;
    apply_splitter_delta_on_layout(tree, config, layout, splitter, delta_px, snapshot, tracks)
}

#[allow(clippy::too_many_arguments)]
fn apply_splitter_delta_on_layout(
    tree: &mut WorkspaceTree,
    config: &LayoutConfig,
    layout: &SurfaceLayout,
    splitter: SplitterId,
    delta_px: f64,
    mut snapshot: Option<&mut BTreeMap<NodeId, SavedNodeWeights>>,
    tracks: &mut ResizeTracks,
) -> Result<bool, DockError> {
    let solved = layout
        .all_splitters()
        .find(|s| s.id == splitter)
        .ok_or(DockError::UnknownSplitter(splitter))?;
    if !solved.operable {
        return Ok(false);
    }
    let (axis, vis_pos) = tracks.load(tree, layout, splitter)?;
    let ResizeTracks {
        children: child_nodes,
        indices: visible_indices,
        extents,
        mins,
        maxs,
        old: old_extents,
        frontier,
        ..
    } = tracks;
    old_extents.clone_from(extents);
    let applied = redistribute_tracks(
        extents,
        mins,
        maxs,
        vis_pos,
        delta_px,
        config.resize_propagation,
    );
    if applied.abs() < 1e-6 {
        return Ok(false);
    }
    match splitter {
        SplitterId::Split { node, .. } => {
            // Preserve pixel sizes of distant touching-frontier descendants when an ancestor split resizes.
            for (vi, &orig_i) in visible_indices.iter().enumerate() {
                let child_delta = extents[vi] - old_extents[vi];
                if child_delta.abs() > 1e-6 {
                    let from_end = vi <= vis_pos;
                    adjust_touching_descendant(
                        tree,
                        child_nodes[orig_i],
                        axis,
                        old_extents[vi],
                        extents[vi],
                        from_end,
                        layout,
                        config,
                        snapshot.as_deref_mut(),
                        frontier,
                    );
                }
            }

            if let Some(snap) = snapshot.as_deref_mut() {
                record_node_weights_if_absent(snap, tree, node);
            }
            // Reconstruct split weights for visible siblings while preserving hidden children's stored weights.
            if let Some(NodeKind::Split { children, .. }) =
                tree.nodes.get_mut(&node).map(|n| &mut n.kind)
            {
                let vis_weight_sum: f64 = visible_indices
                    .iter()
                    .map(|&orig_i| children[orig_i].weight)
                    .sum();
                let new_ext_sum: f64 = extents.iter().sum();
                if new_ext_sum > 1e-6 && vis_weight_sum > 0.0 {
                    for (vi, &orig_i) in visible_indices.iter().enumerate() {
                        children[orig_i].weight = (vis_weight_sum
                            * (extents[vi] / new_ext_sum).max(1e-6))
                        .max(f64::MIN_POSITIVE);
                    }
                    normalize_split_weights(children);
                }
            }
            Ok(true)
        }
        SplitterId::GridTrack { node, index, .. } => {
            let resolved =
                find_layout_grid_shape(layout, node).ok_or(DockError::UnknownSplitter(splitter))?;
            let children = child_nodes;
            // Preserve touching-frontier descendants inside resized grid tracks.
            for (ci, cid) in children.iter().enumerate() {
                if !tree.is_node_visible(*cid) {
                    continue;
                }
                let r = ci / resolved.columns;
                let c = ci % resolved.columns;
                if r >= resolved.rows {
                    break;
                }
                let t = match axis {
                    Axis::Horizontal => c,
                    Axis::Vertical => r,
                };
                if (extents[t] - old_extents[t]).abs() > 1e-6 {
                    let from_end = t <= index;
                    adjust_touching_descendant(
                        tree,
                        *cid,
                        axis,
                        old_extents[t],
                        extents[t],
                        from_end,
                        layout,
                        config,
                        snapshot.as_deref_mut(),
                        frontier,
                    );
                }
            }

            let sum: f64 = extents.iter().sum();
            if sum > 1e-6 {
                if let Some(snap) = snapshot {
                    record_node_weights_if_absent(snap, tree, node);
                }
                if let Some(NodeKind::Grid {
                    row_weights,
                    col_weights,
                    ..
                }) = tree.nodes.get_mut(&node).map(|n| &mut n.kind)
                {
                    let target = match axis {
                        Axis::Horizontal => col_weights,
                        Axis::Vertical => row_weights,
                    };
                    target.clear();
                    target.extend(extents.iter().map(|e| (e / sum).max(1e-6)));
                }
            }
            Ok(true)
        }
    }
}

/// Redistributes `delta` across track `index` (left/top) and `index + 1` (right/bottom),
/// cascading outward if [`ResizePropagation::Outward`] is configured.
fn redistribute_tracks(
    extents: &mut [f64],
    mins: &[f64],
    maxs: &[Option<f64>],
    index: usize,
    delta: f64,
    propagation: ResizePropagation,
) -> f64 {
    let n = extents.len();
    if index + 1 >= n || delta.abs() < 1e-9 {
        return 0.0;
    }

    let max_grow = |i: usize, ext: &[f64]| -> f64 {
        maxs[i].map_or(f64::INFINITY, |mx| (mx - ext[i]).max(0.0))
    };
    let max_shrink = |i: usize, ext: &[f64]| -> f64 { (ext[i] - mins[i]).max(0.0) };

    match propagation {
        ResizePropagation::Adjacent => {
            if delta > 0.0 {
                let cap = delta
                    .min(max_grow(index, extents))
                    .min(max_shrink(index + 1, extents));
                extents[index] += cap;
                extents[index + 1] -= cap;
                cap
            } else {
                let need = -delta;
                let cap = need
                    .min(max_shrink(index, extents))
                    .min(max_grow(index + 1, extents));
                extents[index] -= cap;
                extents[index + 1] += cap;
                -cap
            }
        }
        ResizePropagation::Outward => {
            if delta > 0.0 {
                let total_grow_cap: f64 =
                    (0..=index)
                        .rev()
                        .map(|i| max_grow(i, extents))
                        .fold(0.0, |acc, c| {
                            if c.is_infinite() {
                                f64::INFINITY
                            } else {
                                acc + c
                            }
                        });
                let total_shrink_cap: f64 = (index + 1..n).map(|i| max_shrink(i, extents)).sum();
                let applied = delta.min(total_grow_cap).min(total_shrink_cap);
                let mut rem = applied;
                for i in (0..=index).rev() {
                    if rem <= 1e-9 {
                        break;
                    }
                    let take = rem.min(max_grow(i, extents));
                    extents[i] += take;
                    rem -= take;
                }
                let mut rem = applied;
                for i in index + 1..n {
                    if rem <= 1e-9 {
                        break;
                    }
                    let give = rem.min(max_shrink(i, extents));
                    extents[i] -= give;
                    rem -= give;
                }
                applied
            } else {
                let need = -delta;
                let total_shrink_cap: f64 = (0..=index).rev().map(|i| max_shrink(i, extents)).sum();
                let total_grow_cap: f64 =
                    (index + 1..n)
                        .map(|i| max_grow(i, extents))
                        .fold(0.0, |acc, c| {
                            if c.is_infinite() {
                                f64::INFINITY
                            } else {
                                acc + c
                            }
                        });
                let applied = need.min(total_shrink_cap).min(total_grow_cap);
                let mut rem = applied;
                for i in (0..=index).rev() {
                    if rem <= 1e-9 {
                        break;
                    }
                    let give = rem.min(max_shrink(i, extents));
                    extents[i] -= give;
                    rem -= give;
                }
                let mut rem = applied;
                for i in index + 1..n {
                    if rem <= 1e-9 {
                        break;
                    }
                    let take = rem.min(max_grow(i, extents));
                    extents[i] += take;
                    rem -= take;
                }
                -applied
            }
        }
    }
}

mod snapshots;
pub(crate) use snapshots::{
    SavedNodeWeights, record_node_weights_if_absent, restore_weights_snapshot,
    weights_changed_from_snapshot,
};
mod frontier;
use frontier::adjust_touching_descendant;
mod adjustment;
pub(crate) use adjustment::{apply_splitter_adjustment, equalize_weights, query_splitter_range};
mod frames;
pub(crate) use frames::{apply_edge_dock_resize, compute_floating_resized_bounds};
