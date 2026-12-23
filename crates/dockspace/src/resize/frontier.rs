//! Preserve distant pixel extents along the moving boundary.

use super::{
    Axis, BTreeMap, Frontier, LayoutConfig, NodeId, NodeKind, SavedNodeWeights, SurfaceLayout,
    TabKey, WorkspaceTree, find_layout_grid_shape, normalize_split_weights,
    record_node_weights_if_absent, solved_grid_extents,
};

/// Touching-frontier adjustment: when a subtree changes size along `axis` from `old_extent` to `new_extent`,
/// absorb the delta in the touching edge child/track (`last` if `from_end`, else `first`) while preserving
/// far-side siblings' pixel extents. Recurses across same-axis `Split`, orthogonal `Split`, `Grid`, and active `TabKey::Layout`.
#[allow(clippy::too_many_arguments)]
pub(super) fn adjust_touching_descendant(
    tree: &mut WorkspaceTree,
    node_id: NodeId,
    axis: Axis,
    old_extent: f64,
    new_extent: f64,
    from_end: bool,
    layout: &SurfaceLayout,
    config: &LayoutConfig,
    mut snapshot: Option<&mut BTreeMap<NodeId, SavedNodeWeights>>,
    frontier: &mut Frontier,
) {
    if old_extent <= 1e-6 || new_extent <= 1e-6 || (new_extent - old_extent).abs() <= 1e-6 {
        return;
    }
    let Some(kind) = tree.nodes.get(&node_id).map(|n| &n.kind) else {
        return;
    };
    match kind {
        NodeKind::Pane { .. } => {}
        NodeKind::Tabs {
            children, selected, ..
        } => {
            let active = children
                .get(*selected)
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
                    tree, sub, axis, sub_old, sub_new, from_end, layout, config, snapshot, frontier,
                );
            }
        }
        NodeKind::Split {
            axis: sub_axis,
            children,
        } if *sub_axis == axis => {
            let visible_indices = &mut frontier.visible;
            visible_indices.clear();
            visible_indices.extend(
                children
                    .iter()
                    .enumerate()
                    .filter_map(|(i, c)| tree.is_node_visible(c.node).then_some(i)),
            );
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
                        frontier,
                    );
                }
                return;
            }
            let sep = config.nominal_separator();
            let total_sep = sep * ((visible_indices.len() - 1) as f64);
            let old_avail = (old_extent - total_sep).max(1.0);
            let vis_extents = &mut frontier.extents;
            vis_extents.clear();
            vis_extents.extend(visible_indices.iter().map(|&i| {
                layout
                    .node_bounds(children[i].node)
                    .map_or(old_avail * children[i].weight, |r| r.axis_extent(axis))
            }));
            let edge_vi = if from_end {
                visible_indices.len() - 1
            } else {
                0
            };
            let delta = new_extent - old_extent;
            if vis_extents[edge_vi] + delta > 1.0 {
                let prev = vis_extents[edge_vi];
                let edge_child = children[visible_indices[edge_vi]].node;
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
                            mut_children[orig_i].weight = (vis_weight_sum
                                * (vis_extents[vi] / sum).max(1e-6))
                            .max(f64::MIN_POSITIVE);
                        }
                        normalize_split_weights(mut_children);
                    }
                }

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
                    frontier,
                );
            }
        }
        NodeKind::Split { children, .. } => {
            // Orthogonal split: every visible child spans the full extent along `axis`.
            for i in 0..children.len() {
                let NodeKind::Split { children, .. } = &tree.nodes[&node_id].kind else {
                    return;
                };
                let cid = children[i].node;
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
                        frontier,
                    );
                }
            }
        }
        NodeKind::Grid { children, .. } => {
            let Some(resolved) = find_layout_grid_shape(layout, node_id) else {
                return;
            };
            let track_count = match axis {
                Axis::Horizontal => resolved.columns,
                Axis::Vertical => resolved.rows,
            };
            if track_count < 2 {
                for i in 0..children.len() {
                    let NodeKind::Grid { children, .. } = &tree.nodes[&node_id].kind else {
                        return;
                    };
                    let cid = children[i];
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
                            frontier,
                        );
                    }
                }
                return;
            }
            let count = children.len();
            let track_extents = &mut frontier.extents;
            solved_grid_extents(layout, node_id, axis, track_count, track_extents);
            let edge_t = if from_end { track_count - 1 } else { 0 };
            let delta = new_extent - old_extent;
            if track_extents[edge_t] + delta > 1.0 {
                let prev = track_extents[edge_t];
                track_extents[edge_t] += delta;
                let sum: f64 = track_extents.iter().sum();
                let next = track_extents[edge_t];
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
                        let target = match axis {
                            Axis::Horizontal => cw,
                            Axis::Vertical => rw,
                        };
                        target.clear();
                        target.extend(track_extents.iter().map(|e| (e / sum).max(1e-6)));
                    }
                }
                // Recurse into visible cells lying on the touching edge track.
                for ci in 0..count {
                    let NodeKind::Grid { children, .. } = &tree.nodes[&node_id].kind else {
                        return;
                    };
                    let cid = &children[ci];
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
                            next,
                            from_end,
                            layout,
                            config,
                            snapshot.as_deref_mut(),
                            frontier,
                        );
                    }
                }
            }
        }
    }
}
