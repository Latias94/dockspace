//! Discrete adjustments and accessibility ranges.

use super::{
    Axis, BTreeMap, DockError, DockPolicy, FrozenLayout, LayoutConfig, LayoutDirection,
    LayoutMetrics, LogicalRect, NodeKind, SplitterAdjustment, SplitterId, SplitterRange, SurfaceId,
    SurfaceLayout, WorkspaceTree, apply_splitter_delta, apply_splitter_delta_on_layout,
    find_layout_grid_shape, normalize_split_weights, record_node_weights_if_absent, solve_surface,
    weights_changed_from_snapshot,
};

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
    let empty_frozen = FrozenLayout::default();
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
    tree.persistent_surface(layout.surface)?;
    if !solved.operable {
        return Ok(false);
    }

    let mut snapshot = BTreeMap::new();
    let node = match splitter {
        SplitterId::Split { node, .. } | SplitterId::GridTrack { node, .. } => node,
    };
    record_node_weights_if_absent(&mut snapshot, tree, node);
    let delta = match (adjustment, splitter) {
        (SplitterAdjustment::Delta(delta), _) => Some(delta),
        (SplitterAdjustment::Minimum, _) => Some(-1e9),
        (SplitterAdjustment::Maximum, _) => Some(1e9),
        (SplitterAdjustment::Preferred, SplitterId::Split { index, .. }) => {
            let Some(NodeKind::Split { axis, children }) = tree.nodes.get(&node).map(|n| &n.kind)
            else {
                return Err(DockError::UnknownSplitter(splitter));
            };
            let axis = *axis;
            let mut visible = children
                .iter()
                .skip(index)
                .map(|c| c.node)
                .filter(|&id| tree.is_node_visible(id));
            let left_node = visible.next().ok_or(DockError::UnknownSplitter(splitter))?;
            let right_node = visible.next().ok_or(DockError::UnknownSplitter(splitter))?;
            let lb = layout
                .measured(left_node)
                .ok_or(DockError::UnknownSplitter(splitter))?;
            let rb = layout
                .measured(right_node)
                .ok_or(DockError::UnknownSplitter(splitter))?;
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
            Some(desired_l - cur_l)
        }
        (SplitterAdjustment::Equalize { all }, _) => {
            equalize_weights(tree, &layout, splitter, all)?;
            None
        }
        (SplitterAdjustment::Preferred, SplitterId::GridTrack { .. }) => {
            equalize_weights(tree, &layout, splitter, false)?;
            None
        }
    };
    if let Some(delta) = delta.filter(|d| d.is_finite() && d.abs() >= 1e-6) {
        // Descendants on the moving frontier record their own weights before mutation.
        apply_splitter_delta_on_layout(
            tree,
            config,
            &layout,
            splitter,
            delta,
            Some(&mut snapshot),
            &mut super::ResizeTracks::default(),
        )?;
    }
    Ok(weights_changed_from_snapshot(tree, &snapshot))
}

// Equality here is about stored values. Legal weights can be smaller than any fixed tolerance.
#[allow(clippy::float_cmp)]
pub(crate) fn equalize_weights(
    tree: &mut WorkspaceTree,
    layout: &SurfaceLayout,
    splitter: SplitterId,
    all: bool,
) -> Result<(), DockError> {
    match splitter {
        SplitterId::Split { node, index } => {
            let Some(NodeKind::Split { children, .. }) = tree.nodes.get(&node).map(|n| &n.kind)
            else {
                return Err(DockError::UnknownSplitter(splitter));
            };
            let visible: Vec<_> = children
                .iter()
                .enumerate()
                .filter_map(|(i, child)| tree.is_node_visible(child.node).then_some(i))
                .collect();
            let pos = visible
                .iter()
                .position(|&i| i == index)
                .ok_or(DockError::UnknownSplitter(splitter))?;
            let pair = visible
                .get(pos..pos + 2)
                .ok_or(DockError::UnknownSplitter(splitter))?;
            let indices = if all { visible.as_slice() } else { pair };
            if indices
                .iter()
                .all(|&i| children[i].weight == children[index].weight)
            {
                return Ok(());
            }
            let equal = if all {
                indices.iter().map(|&i| children[i].weight).sum::<f64>() / indices.len() as f64
            } else {
                f64::midpoint(children[index].weight, children[pair[1]].weight)
            };
            if let Some(NodeKind::Split { children, .. }) =
                tree.nodes.get_mut(&node).map(|n| &mut n.kind)
            {
                for &i in indices {
                    children[i].weight = equal;
                }
                normalize_split_weights(children);
            }
        }
        SplitterId::GridTrack { node, axis, index } => {
            let shape =
                find_layout_grid_shape(layout, node).ok_or(DockError::UnknownSplitter(splitter))?;
            let count = match axis {
                Axis::Horizontal => shape.columns,
                Axis::Vertical => shape.rows,
            };
            if index + 1 >= count {
                return Err(DockError::UnknownSplitter(splitter));
            }
            let Some(NodeKind::Grid {
                row_weights,
                col_weights,
                ..
            }) = tree.nodes.get_mut(&node).map(|n| &mut n.kind)
            else {
                return Err(DockError::UnknownSplitter(splitter));
            };
            let target = match axis {
                Axis::Horizontal => col_weights,
                Axis::Vertical => row_weights,
            };
            // An unmatched Auto Grid shape already renders equal tracks implicitly.
            if !all && target.len() != count {
                return Ok(());
            }
            if all {
                let next = vec![1.0 / count as f64; count];
                if *target != next {
                    *target = next;
                }
            } else if target[index] != target[index + 1] {
                let avg = f64::midpoint(target[index], target[index + 1]);
                target[index..=index + 1].fill(avg);
            }
        }
    }
    Ok(())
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
    let empty_frozen = FrozenLayout::default();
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
        &mut super::ResizeScratch::default(),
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
        &mut super::ResizeScratch::default(),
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
