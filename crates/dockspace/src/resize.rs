//! Constraint-aware splitter, multi-arm junction, grid track, edge dock, and floating resize math.

use std::collections::BTreeMap;

use crate::error::DockError;
use crate::geometry::{Axis, DockSide, LayoutDirection, LogicalPoint, LogicalRect, ResizeEdge};
use crate::ids::{FloatingId, JunctionId, NodeId, SplitterId, SurfaceId, TabKey};
use crate::layout::{
    LayoutMetrics, ResolvedGridShape, RootChrome, SurfaceLayout, compute_grid_track_bounds,
    measure_node_bounds, measure_surface_main_min, solve_surface,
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
        /// Frozen grid dimensions so Auto Grid never changes shape mid-drag.
        frozen_grids: BTreeMap<NodeId, ResolvedGridShape>,
    },
    Junction {
        surface: SurfaceId,
        junction: JunctionId,
        origin: LogicalPoint,
        direction: LayoutDirection,
        surface_bounds: LogicalRect,
        /// Scoped snapshot recording ONLY nodes actually mutated by this gesture.
        initial_weights: BTreeMap<NodeId, SavedNodeWeights>,
        frozen_grids: BTreeMap<NodeId, ResolvedGridShape>,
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
    #[cfg(feature = "motion")]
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

#[derive(Clone, Debug)]
pub(crate) enum SavedNodeWeights {
    Split {
        children: Vec<NodeId>,
        weights: Vec<f64>,
    },
    Grid {
        children: Vec<NodeId>,
        rows: Vec<f64>,
        cols: Vec<f64>,
    },
}

/// Records `node_id`'s pre-gesture weights into `snapshot` if not already captured.
pub(crate) fn record_node_weights_if_absent(
    snapshot: &mut BTreeMap<NodeId, SavedNodeWeights>,
    tree: &WorkspaceTree,
    node_id: NodeId,
) {
    if snapshot.contains_key(&node_id) {
        return;
    }
    let Some(node) = tree.nodes.get(&node_id) else {
        return;
    };
    match &node.kind {
        NodeKind::Split { children, .. } => {
            snapshot.insert(
                node_id,
                SavedNodeWeights::Split {
                    children: children.iter().map(|c| c.node).collect(),
                    weights: children.iter().map(|c| c.weight).collect(),
                },
            );
        }
        NodeKind::Grid {
            row_weights,
            col_weights,
            children,
            ..
        } => {
            snapshot.insert(
                node_id,
                SavedNodeWeights::Grid {
                    children: children.clone(),
                    rows: row_weights.clone(),
                    cols: col_weights.clone(),
                },
            );
        }
        _ => {}
    }
}

/// Restores saved weights snapshot ONLY for matching nodes whose child signatures still match.
pub(crate) fn restore_weights_snapshot(
    tree: &mut WorkspaceTree,
    snapshot: &BTreeMap<NodeId, SavedNodeWeights>,
) {
    for (id, saved) in snapshot {
        let Some(node) = tree.nodes.get_mut(id) else {
            continue;
        };
        match (&mut node.kind, saved) {
            (
                NodeKind::Split { children, .. },
                SavedNodeWeights::Split {
                    children: saved_ids,
                    weights,
                },
            ) if children.len() == weights.len()
                && children.len() == saved_ids.len()
                && children
                    .iter()
                    .zip(saved_ids)
                    .all(|(c, sid)| c.node == *sid) =>
            {
                for (c, &w) in children.iter_mut().zip(weights) {
                    c.weight = w;
                }
            }
            (
                NodeKind::Grid {
                    row_weights,
                    col_weights,
                    children,
                    ..
                },
                SavedNodeWeights::Grid {
                    children: saved_ids,
                    rows,
                    cols,
                },
            ) if children == saved_ids => {
                row_weights.clone_from(rows);
                col_weights.clone_from(cols);
            }
            _ => {}
        }
    }
}

pub(crate) fn collect_layout_grid_shapes(
    layout: &SurfaceLayout,
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
) -> BTreeMap<NodeId, ResolvedGridShape> {
    let mut shapes = frozen_grids.clone();
    if let Some(m) = &layout.main {
        shapes.extend(&m.grid_shapes);
    }
    for fl in &layout.contained {
        shapes.extend(&fl.tree.grid_shapes);
    }
    for d in &layout.edge_docks {
        if let Some(t) = &d.tree {
            shapes.extend(&t.grid_shapes);
        }
    }
    shapes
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

/// Computes the feasible `[min_delta, max_delta]` logical displacement interval for `splitter` on `layout`.
#[allow(clippy::too_many_arguments)]
fn compute_splitter_feasible_delta_range(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    layout: &SurfaceLayout,
    splitter: SplitterId,
    metrics: &dyn LayoutMetrics,
    shapes: &BTreeMap<NodeId, ResolvedGridShape>,
) -> Result<(f64, f64), DockError> {
    let solved = layout
        .all_splitters()
        .find(|s| s.id == splitter)
        .ok_or(DockError::UnknownSplitter(splitter))?;
    let chrome = RootChrome::new(
        tree.persistent_surface(layout.surface)?,
        &tree.roots[&solved.root],
    );
    if !solved.operable {
        return Ok((0.0, 0.0));
    }
    match splitter {
        SplitterId::Split { node, index } => {
            let Some(container_rect) = layout.node_bounds(node) else {
                return Err(DockError::UnknownSplitter(splitter));
            };
            let (axis, child_nodes) = match tree.nodes.get(&node).map(|n| &n.kind) {
                Some(NodeKind::Split { axis, children }) => {
                    (*axis, children.iter().map(|c| c.node).collect::<Vec<_>>())
                }
                _ => return Err(DockError::UnknownSplitter(splitter)),
            };
            let visible_indices: Vec<usize> = child_nodes
                .iter()
                .enumerate()
                .filter(|(_, cid)| tree.is_node_visible(**cid))
                .map(|(i, _)| i)
                .collect();
            let Some(vis_pos) = visible_indices.iter().position(|&orig| orig == index) else {
                return Err(DockError::UnknownSplitter(splitter));
            };
            if vis_pos + 1 >= visible_indices.len() {
                return Err(DockError::UnknownSplitter(splitter));
            }
            let n = visible_indices.len();
            let mut extents = Vec::with_capacity(n);
            let mut mins = Vec::with_capacity(n);
            let mut maxs = Vec::with_capacity(n);
            for &orig_i in &visible_indices {
                let cid = child_nodes[orig_i];
                let rect = layout.node_bounds(cid).unwrap_or(container_rect);
                let b = measure_node_bounds(
                    tree,
                    policy,
                    config,
                    chrome,
                    cid,
                    metrics,
                    shapes,
                    container_rect,
                );
                extents.push(rect.axis_extent(axis));
                mins.push(b.axis_min(axis));
                maxs.push(b.axis_max(axis));
            }
            Ok(track_feasible_delta_range(
                &extents,
                &mins,
                &maxs,
                vis_pos,
                config.resize_propagation,
            ))
        }
        SplitterId::GridTrack { node, axis, index } => {
            let Some(container_rect) = layout.node_bounds(node) else {
                return Err(DockError::UnknownSplitter(splitter));
            };
            let resolved =
                find_layout_grid_shape(layout, node).ok_or(DockError::UnknownSplitter(splitter))?;
            let track_count = match axis {
                Axis::Horizontal => resolved.columns,
                Axis::Vertical => resolved.rows,
            };
            if index + 1 >= track_count {
                return Err(DockError::UnknownSplitter(splitter));
            }
            let sep = config.splitter_thickness.max(0.0);
            let avail =
                (container_rect.axis_extent(axis) - sep * ((track_count - 1) as f64)).max(0.0);
            let (children, cur_weights) = match tree.nodes.get(&node).map(|n| &n.kind) {
                Some(NodeKind::Grid {
                    row_weights,
                    col_weights,
                    children,
                    ..
                }) => {
                    let w = match axis {
                        Axis::Horizontal => {
                            if col_weights.len() == track_count {
                                col_weights.clone()
                            } else {
                                vec![1.0; track_count]
                            }
                        }
                        Axis::Vertical => {
                            if row_weights.len() == track_count {
                                row_weights.clone()
                            } else {
                                vec![1.0; track_count]
                            }
                        }
                    };
                    (children.clone(), w)
                }
                _ => return Err(DockError::UnknownSplitter(splitter)),
            };
            let (col_mins, col_maxs, row_mins, row_maxs) = compute_grid_track_bounds(
                tree,
                policy,
                config,
                chrome,
                &children,
                resolved,
                metrics,
                shapes,
                container_rect,
            );
            let (mins, maxs) = match axis {
                Axis::Horizontal => (col_mins, col_maxs),
                Axis::Vertical => (row_mins, row_maxs),
            };
            let (extents, infeasible) = crate::layout::solve_track_extents(
                avail,
                &cur_weights,
                &mins,
                &maxs,
                None,
                config.overflow_policy,
            );
            if infeasible {
                return Ok((0.0, 0.0));
            }
            Ok(track_feasible_delta_range(
                &extents,
                &mins,
                &maxs,
                index,
                config.resize_propagation,
            ))
        }
    }
}

fn track_feasible_delta_range(
    extents: &[f64],
    mins: &[f64],
    maxs: &[Option<f64>],
    index: usize,
    propagation: ResizePropagation,
) -> (f64, f64) {
    let mut pos_ext = extents.to_vec();
    let max_pos = redistribute_tracks(&mut pos_ext, mins, maxs, index, 1e12, propagation);
    let mut neg_ext = extents.to_vec();
    let max_neg = redistribute_tracks(&mut neg_ext, mins, maxs, index, -1e12, propagation);
    (max_neg.min(0.0), max_pos.max(0.0))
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
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
    snapshot: &mut BTreeMap<NodeId, SavedNodeWeights>,
) -> Result<bool, DockError> {
    if !policy.allow_resizing {
        return Err(DockError::PolicyRejected("resizing is disabled"));
    }
    let layout = solve_surface(
        tree,
        policy,
        config,
        surface_id,
        surface_bounds,
        direction,
        metrics,
        frozen_grids,
    )?;
    let shapes = collect_layout_grid_shapes(&layout, frozen_grids);

    let mut h_arms = Vec::new();
    let mut v_arms = Vec::new();
    for &arm in &junction.arms {
        if let Some(solved) = layout.all_splitters().find(|s| s.id == arm) {
            if !solved.operable {
                return Ok(false);
            }
            match solved.axis {
                Axis::Horizontal => h_arms.push(arm),
                Axis::Vertical => v_arms.push(arm),
            }
        }
    }

    // Intersect feasible [min, max] delta intervals across all arms sharing each axis.
    let mut h_lo = f64::NEG_INFINITY;
    let mut h_hi = f64::INFINITY;
    for &arm in &h_arms {
        let (lo, hi) = compute_splitter_feasible_delta_range(
            tree, policy, config, &layout, arm, metrics, &shapes,
        )?;
        h_lo = h_lo.max(lo);
        h_hi = h_hi.min(hi);
    }
    let horiz_delta = if !h_arms.is_empty() && h_lo <= h_hi && dx.is_finite() {
        dx.clamp(h_lo, h_hi)
    } else {
        0.0
    };

    let mut v_lo = f64::NEG_INFINITY;
    let mut v_hi = f64::INFINITY;
    for &arm in &v_arms {
        let (lo, hi) = compute_splitter_feasible_delta_range(
            tree, policy, config, &layout, arm, metrics, &shapes,
        )?;
        v_lo = v_lo.max(lo);
        v_hi = v_hi.min(hi);
    }
    let vert_delta = if !v_arms.is_empty() && v_lo <= v_hi && dy.is_finite() {
        dy.clamp(v_lo, v_hi)
    } else {
        0.0
    };

    let mut any = false;
    if horiz_delta.abs() >= 1e-6 {
        for &arm in &h_arms {
            any |= apply_splitter_delta_on_layout(
                tree,
                policy,
                config,
                &layout,
                &shapes,
                arm,
                horiz_delta,
                metrics,
                Some(snapshot),
            )?;
        }
    }
    if vert_delta.abs() >= 1e-6 {
        for &arm in &v_arms {
            any |= apply_splitter_delta_on_layout(
                tree,
                policy,
                config,
                &layout,
                &shapes,
                arm,
                vert_delta,
                metrics,
                Some(snapshot),
            )?;
        }
    }
    Ok(any)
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
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
    snapshot: Option<&mut BTreeMap<NodeId, SavedNodeWeights>>,
) -> Result<bool, DockError> {
    if !policy.allow_resizing {
        return Err(DockError::PolicyRejected("resizing is disabled"));
    }
    if !delta_px.is_finite() || delta_px.abs() < 1e-6 {
        return Ok(false);
    }

    let layout = solve_surface(
        tree,
        policy,
        config,
        surface_id,
        surface_bounds,
        direction,
        metrics,
        frozen_grids,
    )?;
    let shapes = collect_layout_grid_shapes(&layout, frozen_grids);
    apply_splitter_delta_on_layout(
        tree, policy, config, &layout, &shapes, splitter, delta_px, metrics, snapshot,
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_splitter_delta_on_layout(
    tree: &mut WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    layout: &SurfaceLayout,
    shapes: &BTreeMap<NodeId, ResolvedGridShape>,
    splitter: SplitterId,
    delta_px: f64,
    metrics: &dyn LayoutMetrics,
    mut snapshot: Option<&mut BTreeMap<NodeId, SavedNodeWeights>>,
) -> Result<bool, DockError> {
    let solved = layout
        .all_splitters()
        .find(|s| s.id == splitter)
        .ok_or(DockError::UnknownSplitter(splitter))?;
    let chrome = RootChrome::new(
        tree.persistent_surface(layout.surface)?,
        &tree.roots[&solved.root],
    );
    if !solved.operable {
        return Ok(false);
    }

    match splitter {
        SplitterId::Split { node, index } => {
            let Some(container_rect) = layout.node_bounds(node) else {
                return Err(DockError::UnknownSplitter(splitter));
            };
            let (axis, child_nodes) = match tree.nodes.get(&node).map(|n| &n.kind) {
                Some(NodeKind::Split { axis, children }) => {
                    (*axis, children.iter().map(|c| c.node).collect::<Vec<_>>())
                }
                _ => return Err(DockError::UnknownSplitter(splitter)),
            };
            let visible_indices: Vec<usize> = child_nodes
                .iter()
                .enumerate()
                .filter(|(_, cid)| tree.is_node_visible(**cid))
                .map(|(i, _)| i)
                .collect();
            let Some(vis_pos) = visible_indices.iter().position(|&orig| orig == index) else {
                return Err(DockError::UnknownSplitter(splitter));
            };
            if vis_pos + 1 >= visible_indices.len() {
                return Err(DockError::UnknownSplitter(splitter));
            }
            let n = visible_indices.len();
            let mut extents = Vec::with_capacity(n);
            let mut mins = Vec::with_capacity(n);
            let mut maxs = Vec::with_capacity(n);
            for &orig_i in &visible_indices {
                let cid = child_nodes[orig_i];
                let rect = layout.node_bounds(cid).unwrap_or(container_rect);
                let b = measure_node_bounds(
                    tree,
                    policy,
                    config,
                    chrome,
                    cid,
                    metrics,
                    shapes,
                    container_rect,
                );
                extents.push(rect.axis_extent(axis));
                mins.push(b.axis_min(axis));
                maxs.push(b.axis_max(axis));
            }

            let old_extents = extents.clone();
            let applied = redistribute_tracks(
                &mut extents,
                &mins,
                &maxs,
                vis_pos,
                delta_px,
                config.resize_propagation,
            );
            if applied.abs() < 1e-6 {
                return Ok(false);
            }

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
                        children[orig_i].weight =
                            (vis_weight_sum * (extents[vi] / new_ext_sum)).max(1e-6);
                    }
                    normalize_split_weights(children);
                }
            }
            Ok(true)
        }
        SplitterId::GridTrack { node, axis, index } => {
            let Some(container_rect) = layout.node_bounds(node) else {
                return Err(DockError::UnknownSplitter(splitter));
            };
            let resolved =
                find_layout_grid_shape(layout, node).ok_or(DockError::UnknownSplitter(splitter))?;

            let track_count = match axis {
                Axis::Horizontal => resolved.columns,
                Axis::Vertical => resolved.rows,
            };
            if index + 1 >= track_count {
                return Err(DockError::UnknownSplitter(splitter));
            }
            let sep = config.splitter_thickness.max(0.0);
            let avail =
                (container_rect.axis_extent(axis) - sep * ((track_count - 1) as f64)).max(0.0);

            let (children, cur_weights) = match tree.nodes.get(&node).map(|n| &n.kind) {
                Some(NodeKind::Grid {
                    row_weights,
                    col_weights,
                    children,
                    ..
                }) => {
                    let w = match axis {
                        Axis::Horizontal => {
                            if col_weights.len() == track_count {
                                col_weights.clone()
                            } else {
                                vec![1.0; track_count]
                            }
                        }
                        Axis::Vertical => {
                            if row_weights.len() == track_count {
                                row_weights.clone()
                            } else {
                                vec![1.0; track_count]
                            }
                        }
                    };
                    (children.clone(), w)
                }
                _ => return Err(DockError::UnknownSplitter(splitter)),
            };

            let (col_mins, col_maxs, row_mins, row_maxs) = compute_grid_track_bounds(
                tree,
                policy,
                config,
                chrome,
                &children,
                resolved,
                metrics,
                shapes,
                container_rect,
            );
            let (mins, maxs) = match axis {
                Axis::Horizontal => (col_mins, col_maxs),
                Axis::Vertical => (row_mins, row_maxs),
            };
            let (mut extents, infeasible) = crate::layout::solve_track_extents(
                avail,
                &cur_weights,
                &mins,
                &maxs,
                None,
                config.overflow_policy,
            );
            if infeasible {
                return Ok(false);
            }
            let old_extents = extents.clone();
            let applied = redistribute_tracks(
                &mut extents,
                &mins,
                &maxs,
                index,
                delta_px,
                config.resize_propagation,
            );
            if applied.abs() < 1e-6 {
                return Ok(false);
            }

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
                    let norm: Vec<f64> = extents.iter().map(|e| (e / sum).max(1e-6)).collect();
                    match axis {
                        Axis::Horizontal => *col_weights = norm,
                        Axis::Vertical => *row_weights = norm,
                    }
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

/// Touching-frontier adjustment: when a subtree changes size along `axis` from `old_extent` to `new_extent`,
/// absorb the delta in the touching edge child/track (`last` if `from_end`, else `first`) while preserving
/// far-side siblings' pixel extents. Recurses across same-axis `Split`, orthogonal `Split`, `Grid`, and active `TabKey::Layout`.
#[allow(clippy::too_many_arguments)]
fn adjust_touching_descendant(
    tree: &mut WorkspaceTree,
    node_id: NodeId,
    axis: Axis,
    old_extent: f64,
    new_extent: f64,
    from_end: bool,
    layout: &SurfaceLayout,
    config: &LayoutConfig,
    mut snapshot: Option<&mut BTreeMap<NodeId, SavedNodeWeights>>,
) {
    if old_extent <= 1e-6 || new_extent <= 1e-6 || (new_extent - old_extent).abs() <= 1e-6 {
        return;
    }
    let Some(kind) = tree.nodes.get(&node_id).map(|n| n.kind.clone()) else {
        return;
    };
    match kind {
        NodeKind::Pane { .. } => {}
        NodeKind::Tabs {
            children, selected, ..
        } => {
            let active = children
                .get(selected)
                .filter(|e| tree.is_tab_key_visible(e.key))
                .or_else(|| children.iter().find(|e| tree.is_tab_key_visible(e.key)));
            if let Some(entry) = active
                && let TabKey::Layout(sub) = entry.key
            {
                let sub_old = layout
                    .node_bounds(sub)
                    .map_or(old_extent, |r| r.axis_extent(axis));
                let delta = new_extent - old_extent;
                let sub_new = (sub_old + delta).max(1.0);
                adjust_touching_descendant(
                    tree, sub, axis, sub_old, sub_new, from_end, layout, config, snapshot,
                );
            }
        }
        NodeKind::Split {
            axis: sub_axis,
            children,
        } if sub_axis == axis => {
            let visible_indices: Vec<usize> = children
                .iter()
                .enumerate()
                .filter(|(_, c)| tree.is_node_visible(c.node))
                .map(|(i, _)| i)
                .collect();
            if visible_indices.len() < 2 {
                if let Some(&only) = visible_indices.first() {
                    adjust_touching_descendant(
                        tree,
                        children[only].node,
                        axis,
                        old_extent,
                        new_extent,
                        from_end,
                        layout,
                        config,
                        snapshot,
                    );
                }
                return;
            }
            let sep = config.splitter_thickness.max(0.0);
            let total_sep = sep * ((visible_indices.len() - 1) as f64);
            let old_avail = (old_extent - total_sep).max(1.0);
            let mut vis_extents: Vec<f64> = visible_indices
                .iter()
                .map(|&orig_i| {
                    layout
                        .node_bounds(children[orig_i].node)
                        .map_or(old_avail * children[orig_i].weight, |r| r.axis_extent(axis))
                })
                .collect();
            let edge_vi = if from_end {
                visible_indices.len() - 1
            } else {
                0
            };
            let delta = new_extent - old_extent;
            if vis_extents[edge_vi] + delta > 1.0 {
                let prev = vis_extents[edge_vi];
                vis_extents[edge_vi] += delta;
                let sum: f64 = vis_extents.iter().sum();
                if sum > 1e-6 {
                    if let Some(snap) = snapshot.as_deref_mut() {
                        record_node_weights_if_absent(snap, tree, node_id);
                    }
                    if let Some(NodeKind::Split {
                        children: mut_children,
                        ..
                    }) = tree.nodes.get_mut(&node_id).map(|n| &mut n.kind)
                    {
                        let vis_weight_sum: f64 = visible_indices
                            .iter()
                            .map(|&orig_i| mut_children[orig_i].weight)
                            .sum();
                        for (vi, &orig_i) in visible_indices.iter().enumerate() {
                            mut_children[orig_i].weight =
                                (vis_weight_sum * (vis_extents[vi] / sum)).max(1e-6);
                        }
                        normalize_split_weights(mut_children);
                    }
                }
                let edge_child = children[visible_indices[edge_vi]].node;
                adjust_touching_descendant(
                    tree,
                    edge_child,
                    axis,
                    prev,
                    vis_extents[edge_vi],
                    from_end,
                    layout,
                    config,
                    snapshot,
                );
            }
        }
        NodeKind::Split { children, .. } => {
            // Orthogonal split: every visible child spans the full extent along `axis`.
            for c in children {
                if tree.is_node_visible(c.node) {
                    adjust_touching_descendant(
                        tree,
                        c.node,
                        axis,
                        old_extent,
                        new_extent,
                        from_end,
                        layout,
                        config,
                        snapshot.as_deref_mut(),
                    );
                }
            }
        }
        NodeKind::Grid {
            row_weights,
            col_weights,
            children,
            ..
        } => {
            let Some(resolved) = find_layout_grid_shape(layout, node_id) else {
                return;
            };
            let track_count = match axis {
                Axis::Horizontal => resolved.columns,
                Axis::Vertical => resolved.rows,
            };
            if track_count < 2 {
                for cid in children {
                    if tree.is_node_visible(cid) {
                        adjust_touching_descendant(
                            tree,
                            cid,
                            axis,
                            old_extent,
                            new_extent,
                            from_end,
                            layout,
                            config,
                            snapshot.as_deref_mut(),
                        );
                    }
                }
                return;
            }
            let sep = config.splitter_thickness.max(0.0);
            let old_avail = (old_extent - sep * ((track_count - 1) as f64)).max(1.0);
            let weights = match axis {
                Axis::Horizontal => {
                    if col_weights.len() == track_count {
                        col_weights
                    } else {
                        vec![1.0; track_count]
                    }
                }
                Axis::Vertical => {
                    if row_weights.len() == track_count {
                        row_weights
                    } else {
                        vec![1.0; track_count]
                    }
                }
            };
            let w_sum: f64 = weights.iter().copied().filter(|w| *w > 0.0).sum();
            let mut track_extents: Vec<f64> = weights
                .iter()
                .map(|w| {
                    if w_sum > 0.0 {
                        old_avail * (w.max(0.0) / w_sum)
                    } else {
                        old_avail / (track_count as f64)
                    }
                })
                .collect();
            // Refine track extents from solved cell bounds where present.
            for (ci, cid) in children.iter().enumerate() {
                let r = ci / resolved.columns;
                let c = ci % resolved.columns;
                if r >= resolved.rows {
                    break;
                }
                if let Some(cell_rect) = layout.node_bounds(*cid) {
                    let t = match axis {
                        Axis::Horizontal => c,
                        Axis::Vertical => r,
                    };
                    track_extents[t] = cell_rect.axis_extent(axis);
                }
            }
            let edge_t = if from_end { track_count - 1 } else { 0 };
            let delta = new_extent - old_extent;
            if track_extents[edge_t] + delta > 1.0 {
                let prev = track_extents[edge_t];
                track_extents[edge_t] += delta;
                let sum: f64 = track_extents.iter().sum();
                if sum > 1e-6 {
                    if let Some(snap) = snapshot.as_deref_mut() {
                        record_node_weights_if_absent(snap, tree, node_id);
                    }
                    if let Some(NodeKind::Grid {
                        row_weights: rw,
                        col_weights: cw,
                        ..
                    }) = tree.nodes.get_mut(&node_id).map(|n| &mut n.kind)
                    {
                        let norm: Vec<f64> =
                            track_extents.iter().map(|e| (e / sum).max(1e-6)).collect();
                        match axis {
                            Axis::Horizontal => *cw = norm,
                            Axis::Vertical => *rw = norm,
                        }
                    }
                }
                // Recurse into visible cells lying on the touching edge track.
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
                    if t == edge_t {
                        adjust_touching_descendant(
                            tree,
                            *cid,
                            axis,
                            prev,
                            track_extents[edge_t],
                            from_end,
                            layout,
                            config,
                            snapshot.as_deref_mut(),
                        );
                    }
                }
            }
        }
    }
}

/// Applies a discrete semantic adjustment (`Delta`, `Minimum`, `Maximum`, `Equalize`, `Preferred`) to `splitter`.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn apply_splitter_adjustment(
    tree: &mut WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface_id: SurfaceId,
    splitter: SplitterId,
    adjustment: SplitterAdjustment,
    surface_bounds: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
) -> Result<bool, DockError> {
    if !policy.allow_resizing {
        return Err(DockError::PolicyRejected("resizing is disabled"));
    }
    let empty_frozen = BTreeMap::new();
    let layout = solve_surface(
        tree,
        policy,
        config,
        surface_id,
        surface_bounds,
        direction,
        metrics,
        &empty_frozen,
    )?;
    let solved = layout
        .all_splitters()
        .find(|s| s.id == splitter)
        .ok_or(DockError::UnknownSplitter(splitter))?;
    let chrome = RootChrome::new(
        tree.persistent_surface(layout.surface)?,
        &tree.roots[&solved.root],
    );
    if !solved.operable {
        return Ok(false);
    }
    let shapes = collect_layout_grid_shapes(&layout, &empty_frozen);

    match adjustment {
        SplitterAdjustment::Delta(delta) => apply_splitter_delta(
            tree,
            policy,
            config,
            surface_id,
            splitter,
            delta,
            surface_bounds,
            direction,
            metrics,
            &empty_frozen,
            None,
        ),
        SplitterAdjustment::Minimum => apply_splitter_delta(
            tree,
            policy,
            config,
            surface_id,
            splitter,
            -1e9,
            surface_bounds,
            direction,
            metrics,
            &empty_frozen,
            None,
        ),
        SplitterAdjustment::Maximum => apply_splitter_delta(
            tree,
            policy,
            config,
            surface_id,
            splitter,
            1e9,
            surface_bounds,
            direction,
            metrics,
            &empty_frozen,
            None,
        ),
        SplitterAdjustment::Equalize { all } => match splitter {
            SplitterId::Split { node, index } => {
                let child_nodes = match tree.nodes.get(&node).map(|n| &n.kind) {
                    Some(NodeKind::Split { children, .. }) => {
                        children.iter().map(|c| c.node).collect::<Vec<_>>()
                    }
                    _ => return Err(DockError::UnknownSplitter(splitter)),
                };
                let visible_indices: Vec<usize> = child_nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, cid)| tree.is_node_visible(**cid))
                    .map(|(i, _)| i)
                    .collect();
                let Some(vis_pos) = visible_indices.iter().position(|&orig| orig == index) else {
                    return Err(DockError::UnknownSplitter(splitter));
                };
                if vis_pos + 1 >= visible_indices.len() {
                    return Err(DockError::UnknownSplitter(splitter));
                }
                let next_orig = visible_indices[vis_pos + 1];
                if let Some(NodeKind::Split { children, .. }) =
                    tree.nodes.get_mut(&node).map(|n| &mut n.kind)
                {
                    if all {
                        let vis_sum: f64 = visible_indices
                            .iter()
                            .map(|&orig_i| children[orig_i].weight)
                            .sum();
                        let equal = vis_sum / (visible_indices.len().max(1) as f64);
                        let mut changed = false;
                        for &orig_i in &visible_indices {
                            if (children[orig_i].weight - equal).abs() > 1e-9 {
                                children[orig_i].weight = equal;
                                changed = true;
                            }
                        }
                        normalize_split_weights(children);
                        return Ok(changed);
                    }
                    let avg = f64::midpoint(children[index].weight, children[next_orig].weight);
                    let changed = (children[index].weight - avg).abs() > 1e-9
                        || (children[next_orig].weight - avg).abs() > 1e-9;
                    children[index].weight = avg;
                    children[next_orig].weight = avg;
                    normalize_split_weights(children);
                    return Ok(changed);
                }
                Err(DockError::UnknownSplitter(splitter))
            }
            SplitterId::GridTrack { node, axis, index } => {
                let shape = find_layout_grid_shape(&layout, node)
                    .ok_or(DockError::UnknownSplitter(splitter))?;
                let count = match axis {
                    Axis::Horizontal => shape.columns,
                    Axis::Vertical => shape.rows,
                };
                if index + 1 >= count {
                    return Err(DockError::UnknownSplitter(splitter));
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
                    if all || target.len() != count {
                        let next = vec![1.0 / (count.max(1) as f64); count];
                        let changed = *target != next;
                        *target = next;
                        return Ok(changed);
                    }
                    let avg = f64::midpoint(target[index], target[index + 1]);
                    let changed = (target[index] - avg).abs() > 1e-9
                        || (target[index + 1] - avg).abs() > 1e-9;
                    target[index] = avg;
                    target[index + 1] = avg;
                    return Ok(changed);
                }
                Err(DockError::UnknownSplitter(splitter))
            }
        },
        SplitterAdjustment::Preferred => {
            let SplitterId::Split { node, index } = splitter else {
                return apply_splitter_adjustment(
                    tree,
                    policy,
                    config,
                    surface_id,
                    splitter,
                    SplitterAdjustment::Equalize { all: false },
                    surface_bounds,
                    direction,
                    metrics,
                );
            };
            let container = layout
                .node_bounds(node)
                .ok_or(DockError::UnknownSplitter(splitter))?;
            let (axis, child_nodes) = match tree.nodes.get(&node).map(|n| &n.kind) {
                Some(NodeKind::Split { axis, children }) => {
                    (*axis, children.iter().map(|c| c.node).collect::<Vec<_>>())
                }
                _ => return Err(DockError::UnknownSplitter(splitter)),
            };
            let visible_indices: Vec<usize> = child_nodes
                .iter()
                .enumerate()
                .filter(|(_, cid)| tree.is_node_visible(**cid))
                .map(|(i, _)| i)
                .collect();
            let Some(vis_pos) = visible_indices.iter().position(|&orig| orig == index) else {
                return Err(DockError::UnknownSplitter(splitter));
            };
            if vis_pos + 1 >= visible_indices.len() {
                return Err(DockError::UnknownSplitter(splitter));
            }
            let left_node = child_nodes[visible_indices[vis_pos]];
            let right_node = child_nodes[visible_indices[vis_pos + 1]];

            let lb = measure_node_bounds(
                tree, policy, config, chrome, left_node, metrics, &shapes, container,
            );
            let rb = measure_node_bounds(
                tree, policy, config, chrome, right_node, metrics, &shapes, container,
            );
            let cur_l = layout
                .node_bounds(left_node)
                .map_or(0.0, |r| r.axis_extent(axis));
            let cur_r = layout
                .node_bounds(right_node)
                .map_or(0.0, |r| r.axis_extent(axis));
            let pair = cur_l + cur_r;
            if pair <= 1e-6 {
                return Ok(false);
            }
            let lo = lb
                .axis_min(axis)
                .max(rb.axis_max(axis).map_or(0.0, |rmax| (pair - rmax).max(0.0)));
            let hi = (pair - rb.axis_min(axis))
                .min(lb.axis_max(axis).unwrap_or(pair))
                .max(0.0);
            if lo > hi + 1e-6 {
                return Ok(false);
            }
            let lo = lo.min(hi);
            let desired_l = match (lb.axis_pref(axis), rb.axis_pref(axis)) {
                (Some(pl), Some(pr)) if pl + pr > 1e-6 => (pair * (pl / (pl + pr))).clamp(lo, hi),
                (Some(pl), None) => pl.clamp(lo, hi),
                (None, Some(pr)) => (pair - pr).clamp(lo, hi),
                _ => (pair * 0.5).clamp(lo, hi),
            };
            apply_splitter_delta(
                tree,
                policy,
                config,
                surface_id,
                splitter,
                desired_l - cur_l,
                surface_bounds,
                direction,
                metrics,
                &empty_frozen,
                None,
            )
        }
    }
}

/// Extracts the logical `(before, after)` extents for `splitter` regardless of RTL mirroring.
fn logical_pair_extents(
    tree: &WorkspaceTree,
    layout: &SurfaceLayout,
    splitter: SplitterId,
) -> Option<(f64, f64)> {
    match splitter {
        SplitterId::Split { node, index } => {
            let (axis, child_nodes) = match tree.nodes.get(&node).map(|n| &n.kind) {
                Some(NodeKind::Split { axis, children }) => {
                    (*axis, children.iter().map(|c| c.node).collect::<Vec<_>>())
                }
                _ => return None,
            };
            let visible_indices: Vec<usize> = child_nodes
                .iter()
                .enumerate()
                .filter(|(_, cid)| tree.is_node_visible(**cid))
                .map(|(i, _)| i)
                .collect();
            let vis_pos = visible_indices.iter().position(|&orig| orig == index)?;
            if vis_pos + 1 >= visible_indices.len() {
                return None;
            }
            let before = layout
                .node_bounds(child_nodes[visible_indices[vis_pos]])?
                .axis_extent(axis);
            let after = layout
                .node_bounds(child_nodes[visible_indices[vis_pos + 1]])?
                .axis_extent(axis);
            Some((before, after))
        }
        SplitterId::GridTrack { axis, .. } => {
            let solved = layout.all_splitters().find(|s| s.id == splitter)?;
            let rtl = axis == Axis::Horizontal && layout.direction == LayoutDirection::Rtl;
            let b = solved.before_bounds.axis_extent(axis);
            let a = solved.after_bounds.axis_extent(axis);
            if rtl { Some((a, b)) } else { Some((b, a)) }
        }
    }
}

/// Computes the feasible `[min, max]` normalized range for `splitter` (for accessibility sliders).
///
/// Uses logical sibling order in both LTR and RTL and each endpoint's own adjacent pair denominator
/// so `0.0 <= min <= current <= max <= 1.0` holds even under [`ResizePropagation::Outward`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn query_splitter_range(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface_id: SurfaceId,
    splitter: SplitterId,
    surface_bounds: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
) -> Result<SplitterRange, DockError> {
    let empty_frozen = BTreeMap::new();
    let layout = solve_surface(
        tree,
        policy,
        config,
        surface_id,
        surface_bounds,
        direction,
        metrics,
        &empty_frozen,
    )?;
    let _solved = layout
        .all_splitters()
        .find(|s| s.id == splitter)
        .ok_or(DockError::UnknownSplitter(splitter))?;
    let pair_ratio = |t: &WorkspaceTree, l: &SurfaceLayout| -> Option<f64> {
        let (before, after) = logical_pair_extents(t, l, splitter)?;
        let denom = before + after;
        if denom <= 1e-6 {
            Some(0.5)
        } else {
            Some((before / denom).clamp(0.0, 1.0))
        }
    };
    let current = pair_ratio(tree, &layout).unwrap_or(0.5);

    let mut min_clone = tree.clone();
    let _ = apply_splitter_delta(
        &mut min_clone,
        policy,
        config,
        surface_id,
        splitter,
        -1e9,
        surface_bounds,
        direction,
        metrics,
        &empty_frozen,
        None,
    );
    let min_layout = solve_surface(
        &min_clone,
        policy,
        config,
        surface_id,
        surface_bounds,
        direction,
        metrics,
        &empty_frozen,
    )?;
    let min_frac = pair_ratio(&min_clone, &min_layout).unwrap_or(current);

    let mut max_clone = tree.clone();
    let _ = apply_splitter_delta(
        &mut max_clone,
        policy,
        config,
        surface_id,
        splitter,
        1e9,
        surface_bounds,
        direction,
        metrics,
        &empty_frozen,
        None,
    );
    let max_layout = solve_surface(
        &max_clone,
        policy,
        config,
        surface_id,
        surface_bounds,
        direction,
        metrics,
        &empty_frozen,
    )?;
    let max_frac = pair_ratio(&max_clone, &max_layout).unwrap_or(current);

    let lo = min_frac.min(current);
    let hi = max_frac.max(current);
    Ok(SplitterRange {
        current,
        min: lo,
        max: hi,
    })
}

/// Applies pointer resize to an edge dock, honoring `policy.allow_edge_dock_toggle`,
/// `main_root`'s actual minimum bounds, displayed start width, and sample-independent reopen width.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_edge_dock_resize(
    tree: &mut WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface_id: SurfaceId,
    side: DockSide,
    direction: LayoutDirection,
    surface_bounds: LogicalRect,
    origin: LogicalPoint,
    initial_stored_size: f64,
    initial_displayed_extent: f64,
    started_open: bool,
    pointer: LogicalPoint,
    metrics: &dyn LayoutMetrics,
) -> Result<bool, DockError> {
    let empty_frozen = BTreeMap::new();
    let (main_min_w, main_min_h) = measure_surface_main_min(
        tree,
        policy,
        config,
        surface_id,
        surface_bounds,
        metrics,
        &empty_frozen,
    );
    let opposite = match side {
        DockSide::Left => DockSide::Right,
        DockSide::Right => DockSide::Left,
        DockSide::Top => DockSide::Bottom,
        DockSide::Bottom => DockSide::Top,
    };
    let opposite_reserved = tree
        .surfaces
        .get(&surface_id)
        .and_then(|s| s.edge_docks.get(&opposite))
        .map_or(0.0, |d| {
            if d.open {
                d.min_size
            } else {
                d.collapsed_strip_extent.max(0.0)
            }
        });

    let physical = side.physical(direction);
    let Some(surface) = tree.surfaces.get_mut(&surface_id) else {
        return Err(DockError::UnknownSurface(surface_id));
    };
    let Some(dock) = surface.edge_docks.get_mut(&side) else {
        return Err(DockError::InvalidLayout("edge dock not present on surface"));
    };

    let signed_delta = match physical {
        DockSide::Left => pointer.x() - origin.x(),
        DockSide::Right => origin.x() - pointer.x(),
        DockSide::Top => pointer.y() - origin.y(),
        DockSide::Bottom => origin.y() - pointer.y(),
    };
    let base_extent = if started_open {
        initial_displayed_extent
    } else {
        dock.collapsed_strip_extent
    };
    let raw_extent = base_extent + signed_delta;
    let max_allowed = match physical.axis() {
        Axis::Horizontal => {
            (surface_bounds.width() - main_min_w - opposite_reserved).max(dock.min_size)
        }
        Axis::Vertical => {
            (surface_bounds.height() - main_min_h - opposite_reserved).max(dock.min_size)
        }
    };
    let effective_max = dock
        .max_size
        .map_or(max_allowed, |m| m.min(max_allowed))
        .max(dock.min_size);

    let prev_open = dock.open;
    let prev_size = dock.size;

    let can_toggle = dock.collapsible && policy.allow_edge_dock_toggle;
    if can_toggle {
        let collapse_midpoint = f64::midpoint(dock.min_size, dock.collapsed_strip_extent);
        let snap_threshold = collapse_midpoint.max(config.edge_dock_collapse_threshold);
        if raw_extent < snap_threshold {
            dock.open = false;
            // Restore original pre-drag reopen width so collapse outcome never depends on intermediate pointer samples!
            dock.size = initial_stored_size;
        } else {
            dock.open = true;
            dock.size = raw_extent.clamp(dock.min_size, effective_max);
        }
    } else if dock.open {
        dock.size = raw_extent.clamp(dock.min_size, effective_max);
    }

    Ok(dock.open != prev_open || (dock.size - prev_size).abs() > 1e-6)
}

/// Computes resized bounds for a contained floating frame dragged by `edge`.
pub(crate) fn compute_floating_resized_bounds(
    initial: LogicalRect,
    edge: ResizeEdge,
    dx: f64,
    dy: f64,
    surface_bounds: Option<LogicalRect>,
    config: &LayoutConfig,
) -> Result<LogicalRect, DockError> {
    let min_w = config.minimum_floating_size.width();
    let min_h = config.minimum_floating_size.height();
    let mut x0 = initial.x();
    let mut y0 = initial.y();
    let mut x1 = initial.max().x();
    let mut y1 = initial.max().y();

    if edge.affects_left() {
        x0 = (x0 + dx).min(x1 - min_w);
    }
    if edge.affects_right() {
        x1 = (x1 + dx).max(x0 + min_w);
    }
    if edge.affects_top() {
        y0 = (y0 + dy).min(y1 - min_h);
    }
    if edge.affects_bottom() {
        y1 = (y1 + dy).max(y0 + min_h);
    }
    let resized = LogicalRect::new(x0, y0, (x1 - x0).max(min_w), (y1 - y0).max(min_h))?;
    let clamped = crate::interaction::clamp_floating_bounds(resized, surface_bounds, config)?;
    if edge.affects_top() {
        // Keep the bottom edge pinned when the title bar hits a surface boundary.
        let bottom = y1.max(clamped.y() + min_h);
        return Ok(LogicalRect::from_min_max(
            clamped.min(),
            LogicalPoint::new(clamped.max().x(), bottom)?,
        )?);
    }
    Ok(clamped)
}
