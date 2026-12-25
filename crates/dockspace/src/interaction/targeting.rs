//! Layer hit testing, guide resolution and docking eligibility.

use super::{
    Axis, DockPolicy, DockSide, DragScratch, DragSource, DragTarget, DropGuideCluster, DropZone,
    GuideClusterScope, ItemId, LayoutConfig, LayoutDirection, LocalDropZones, LogicalPoint,
    LogicalRect, NodeId, NodeKind, RootId, SolvedOverlay, SurfaceHitOwner, SurfaceLayout,
    TabDropSlot, TabGapIndicator, TabKey, WorkspaceTree, build_local_drop_guides,
    build_outer_root_guides, visit_source,
};
use std::ops::ControlFlow;

/// Malformed host input must suppress the contained-float fallback too.
pub(crate) struct InvalidTabSlot;

/// Clamps a validated tab-bar insertion index to the legal pin/unpin partition range.
///
/// Same-bar pinned tab drags clamp into `0..=pinned_count`; same-bar unpinned, cross-bar,
/// and external drags clamp into `pinned_count..=children.len()`.
pub(crate) fn clamp_tab_gap_index(
    tree: &WorkspaceTree,
    source: Option<DragSource>,
    tabs_node: NodeId,
    raw_index: usize,
) -> usize {
    let Some(NodeKind::Tabs { children, .. }) = tree.nodes.get(&tabs_node).map(|n| &n.kind) else {
        return raw_index;
    };
    let pinned_count = crate::tree::pinned_prefix_len(children);
    let same_bar_pinned = matches!(
        source,
        Some(DragSource::Tab { tabs, key })
            if tabs == tabs_node && children.iter().any(|entry| entry.key == key && entry.pinned)
    );
    if same_bar_pinned {
        raw_index.min(pinned_count)
    } else {
        raw_index.clamp(pinned_count, children.len())
    }
}

/// Resolves the drop target and overlay for `point` on `surface`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_surface_drop(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    layout: &SurfaceLayout,
    point: LogicalPoint,
    tab_slot: Option<TabDropSlot>,
    previous_target: Option<DragTarget>,
    excluded_source: Option<DragSource>,
    allow_docking: bool,
    scratch: &mut DragScratch,
) -> Result<(Option<DragTarget>, SolvedOverlay), InvalidTabSlot> {
    let owner = layout.hit_owner_at(point, excluded_source);
    let slot = tab_slot.filter(|slot| slot.surface == layout.surface);
    if let Some(slot) = slot {
        let Some(NodeKind::Tabs { children, .. }) =
            tree.nodes.get(&slot.tabs_node).map(|n| &n.kind)
        else {
            return Err(InvalidTabSlot);
        };
        let tabs = layout.tabs(slot.tabs_node).ok_or(InvalidTabSlot)?;
        // An occluded lower layer may still report its slot while the top layer owns the hit.
        if tabs.header_clip_bounds.is_none()
            || (owner == layout.owner_for_root(tabs.root)
                && !layout.tab_header_visible_ref(tabs, excluded_source))
            || slot.index > children.len()
            || tree.find_surface_and_root_of_node(slot.tabs_node) != Some((slot.surface, tabs.root))
        {
            return Err(InvalidTabSlot);
        }
    }
    let Some(owner) = owner.filter(|_| allow_docking && !policy.locked && policy.allow_docking)
    else {
        return Ok((None, SolvedOverlay::rejected()));
    };
    let solved = layout.owner_tree(owner);

    // A native TabBar slot takes precedence within the hit-tested paint layer.
    if let Some(slot) = slot
        && let Some(tabs) =
            solved.and_then(|tree| tree.tabs.iter().find(|tabs| tabs.node == slot.tabs_node))
        && can_drop_into_tab_gap(tree, policy, excluded_source, tabs.node)
        && let Some(header_bounds) = tabs.header_bounds
    {
        let index = clamp_tab_gap_index(tree, excluded_source, tabs.node, slot.index);
        return Ok((
            Some(DragTarget::TabGap {
                surface: layout.surface,
                tabs_node: tabs.node,
                index,
            }),
            SolvedOverlay::for_tab_gap(
                owner,
                TabGapIndicator {
                    tabs_node: tabs.node,
                    index,
                    header_bounds,
                },
            ),
        ));
    }

    let hovered_container = solved
        .and_then(|solved| find_leaf_in_tree(tree, policy, solved, point, excluded_source, scratch))
        .map(|(root, node, bounds, allow_center)| {
            let affinity = can_dock_source_onto_node(tree, policy, excluded_source, node);
            let allow_split = affinity && can_split_node(tree, policy, node);
            let zones = LocalDropZones {
                center: affinity && allow_center,
                left: allow_split
                    && !is_redundant_local_split(tree, excluded_source, node, DropZone::Left),
                right: allow_split
                    && !is_redundant_local_split(tree, excluded_source, node, DropZone::Right),
                top: allow_split
                    && !is_redundant_local_split(tree, excluded_source, node, DropZone::Top),
                bottom: allow_split
                    && !is_redundant_local_split(tree, excluded_source, node, DropZone::Bottom),
            };
            (root, node, bounds, zones)
        });
    let over_dockable_grid_cell = hovered_container.is_some_and(|(_, node, _, zones)| {
        zones.center
            && matches!(
                tree.nodes.get(&node).map(|node| &node.kind),
                Some(NodeKind::Grid { .. })
            )
    });
    let occluded = |bounds: LogicalRect| {
        layout
            .upper_layer_bounds(owner, excluded_source)
            .any(|cover| bounds.intersect(cover).is_some())
    };
    let outer = layout.main.as_ref().and_then(|main| {
        // The grid cell owns its entire visible drop area, including any overlapping root guides.
        if over_dockable_grid_cell {
            return None;
        }
        let root = tree.surfaces.get(&layout.surface)?.main_root?;
        let solved_root = main
            .tabs
            .first()
            .map(|tabs| tabs.root)
            .or_else(|| main.panes.first().map(|pane| pane.root))?;
        (root == solved_root
            && owner == SurfaceHitOwner::Main
            && layout.main_bounds.contains(point)
            && !is_self_drop_node(tree, excluded_source, tree.roots.get(&root)?.node)
            && can_split_root(tree, policy, root)
            && can_dock_source_onto_root(tree, policy, excluded_source, root))
        .then(|| {
            build_outer_root_guides(
                root,
                layout.main_bounds,
                &main.tabs,
                config,
                layout.direction,
                occluded,
                scratch,
            )
        })
        .flatten()
        .map(|(mut cluster, clearance)| {
            for btn in &mut cluster.buttons {
                if let Some(side) = btn.zone.side()
                    && is_redundant_root_edge(tree, excluded_source, root, side)
                {
                    btn.enabled = false;
                }
            }
            (cluster, clearance)
        })
    });

    let mut clusters = std::mem::take(&mut scratch.clusters);
    let mut best_target: Option<DragTarget> = None;
    let mut best_preview: Option<LogicalRect> = None;

    if hovered_container.is_some() || outer.is_some() {
        let occluded_zones = &mut scratch.occluded;
        occluded_zones.clear();
        let local_cluster_idx = if let Some((root_id, node_id, node_bounds, zones)) =
            hovered_container
            && zones.any()
        {
            let mut clip = layout
                .owner_clip(owner)
                .unwrap_or(layout.padded_bounds)
                .clamp_to(layout.padded_bounds);
            if let Some(pane) = solved.and_then(|t| {
                t.panes
                    .iter()
                    .find(|p| p.node == node_id && p.tabs_node.is_none())
            }) {
                clip = pane.clip_bounds.clamp_to(clip);
            }
            let mut local = build_local_drop_guides(
                node_id,
                root_id,
                node_bounds,
                clip,
                outer.as_ref().map(|(_, clearance)| *clearance),
                config,
                layout.direction,
                zones,
                std::mem::take(&mut scratch.local),
            );
            // Keep the original compass geometry for polar hits, even when its center
            // is covered. Disabled buttons cannot win direct, polar or hysteresis hits.
            for button in &mut local.buttons {
                if occluded(button.bounds) {
                    button.enabled = false;
                    occluded_zones.push(button.zone);
                }
            }
            clusters.push(local);
            Some(0usize)
        } else {
            None
        };

        if let Some((cluster, _)) = outer {
            clusters.push(cluster);
        }

        // Pass 1: Direct hit across all buttons takes strict priority over radial/hysteresis zones.
        // Outer root pills sit cleanly outside the local compass band; check outer then local.
        let mut matched: Option<(usize, usize)> = None;
        let mut over_disabled_button = false;
        for (ci, cluster) in clusters.iter().enumerate().rev() {
            for (bi, btn) in cluster.buttons.iter().enumerate() {
                if btn.bounds.contains(point) {
                    if btn.enabled {
                        matched = Some((ci, bi));
                        break;
                    }
                    over_disabled_button = true;
                }
            }
            if matched.is_some() {
                break;
            }
        }
        // Pass 1.5: Polar quadrant hit-test inside the tight local 5-way compass envelope
        // (inspired by Dear ImGui's anti-flicker ring) so sweeping diagonally across gaps
        // between arms transitions smoothly instead of falling back to magnetic targeting.
        if matched.is_none()
            && !over_disabled_button
            && let Some(local_ci) = local_cluster_idx
        {
            match hit_local_compass_polar(&clusters[local_ci], point) {
                PolarCompassHit::Button(bi) => matched = Some((local_ci, bi)),
                PolarCompassHit::Disabled => over_disabled_button = true,
                PolarCompassHit::Outside => {}
            }
        }
        // Pass 2: Fall back to previous target's hysteresis band only when no button is directly hit.
        if matched.is_none() {
            for (ci, cluster) in clusters.iter().enumerate() {
                for (bi, btn) in cluster.buttons.iter().enumerate() {
                    if !btn.enabled {
                        continue;
                    }
                    let was_active = match (cluster.scope, previous_target) {
                        (
                            GuideClusterScope::LocalNode(n),
                            Some(DragTarget::Node { node, zone, .. }),
                        ) => n == node && btn.zone == zone,
                        (
                            GuideClusterScope::OuterRoot(r),
                            Some(DragTarget::RootEdge { root, side, .. }),
                        ) => r == root && btn.zone.side() == Some(side),
                        _ => false,
                    };
                    if was_active && btn.bounds.distance_to_point(point) <= config.guide_hysteresis
                    {
                        matched = Some((ci, bi));
                        break;
                    }
                }
                if matched.is_some() {
                    break;
                }
            }
        }

        if let Some((ci, bi)) = matched {
            let scope = clusters[ci].scope;
            let btn = &mut clusters[ci].buttons[bi];
            btn.active = true;
            best_preview = Some(btn.preview_bounds);
            best_target = match scope {
                GuideClusterScope::LocalNode(n) => Some(DragTarget::Node {
                    surface: layout.surface,
                    node: n,
                    zone: btn.zone,
                }),
                GuideClusterScope::OuterRoot(r) => {
                    btn.zone.side().map(|side| DragTarget::RootEdge {
                        surface: layout.surface,
                        root: r,
                        side,
                    })
                }
                GuideClusterScope::EmptySurface(s) => Some(DragTarget::EmptySurface { surface: s }),
            };
        }

        // If no explicit guide button is hovered, apply gentle magnetic edge/center targeting
        // when pointer is directly over the container (gives instant intuitive feedback like Dear ImGui / Zed!).
        if best_target.is_none()
            && !over_disabled_button
            && let Some((_, node_id, node_bounds, zones)) = hovered_container
            && node_bounds.contains(point)
            && zones.any()
        {
            let zone = magnetic_zone(
                node_bounds,
                point,
                layout.direction,
                config.edge_drop_fraction,
                zones,
            );
            if let Some(z) = zone.filter(|z| !occluded_zones.contains(z)) {
                let mut activated = false;
                if let Some(local_ci) = local_cluster_idx
                    && let Some(local_cluster) = clusters.get_mut(local_ci)
                {
                    for btn in &mut local_cluster.buttons {
                        if btn.zone == z && btn.enabled {
                            btn.active = true;
                            best_target = Some(DragTarget::Node {
                                surface: layout.surface,
                                node: node_id,
                                zone: z,
                            });
                            best_preview = Some(btn.preview_bounds);
                            activated = true;
                            break;
                        }
                    }
                }
                if !activated {
                    // Narrow containers may omit compass arms while still supporting magnetic edge splits.
                    let preview =
                        crate::layout::compute_zone_preview(node_bounds, z, layout.direction);
                    best_target = Some(DragTarget::Node {
                        surface: layout.surface,
                        node: node_id,
                        zone: z,
                    });
                    best_preview = Some(preview);
                }
            }
        }
        if let Some(index) = local_cluster_idx {
            clusters[index]
                .buttons
                .retain(|button| !occluded_zones.contains(&button.zone));
        }
    } else if owner == SurfaceHitOwner::Main
        && layout.main.is_none()
        && layout.main_bounds.contains(point)
    {
        // Empty surface: offer center drop across the entire surface.
        best_target = Some(DragTarget::EmptySurface {
            surface: layout.surface,
        });
        best_preview = Some(layout.main_bounds);
        let center = layout.main_bounds.center();
        let extent = config.guide_button_extent;
        let bounds = LogicalRect::new(
            center.x() - extent * 0.5,
            center.y() - extent * 0.5,
            extent,
            extent,
        )
        .unwrap_or(layout.main_bounds);
        if !occluded(bounds) {
            clusters.push(DropGuideCluster {
                scope: GuideClusterScope::EmptySurface(layout.surface),
                root: None,
                buttons: {
                    let mut buttons = std::mem::take(&mut scratch.local);
                    buttons.push(crate::layout::DropGuideButton {
                        zone: DropZone::Center,
                        physical_side: None,
                        bounds,
                        preview_bounds: layout.main_bounds,
                        active: true,
                        enabled: true,
                    });
                    buttons
                },
            });
        }
    }

    Ok((
        best_target,
        SolvedOverlay {
            guide_clusters: clusters,
            drop_preview: best_preview,
            target_owner: best_target.map(|_| owner),
            drop_allowed: best_target.is_some(),
            ..SolvedOverlay::default()
        },
    ))
}

fn find_leaf_in_tree(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    solved: &crate::layout::SolvedTree,
    point: LogicalPoint,
    excluded: Option<DragSource>,
    scratch: &mut DragScratch,
) -> Option<(RootId, NodeId, LogicalRect, bool)> {
    // Collect every candidate visible container (`Tabs` or bare `Pane`) containing `point`,
    // then choose the deepest one in the ownership tree (so a bare `Pane` inside an active
    // `TabKey::Layout` wins over its enclosing outer `Tabs`!).
    let candidates = &mut scratch.candidates;
    candidates.clear();
    let active_layout_subtrees = &mut scratch.subtrees;
    active_layout_subtrees.clear();
    for tabs in &solved.tabs {
        if tabs.bounds.contains(point) && !is_self_drop_node(tree, excluded, tabs.node) {
            if let Some(TabKey::Layout(sub)) = tabs.selected
                && has_live_descendant_leaf(tree, solved, sub, excluded)
            {
                // A parent Tabs displaying a live composite layout cannot host a reachable local
                // compass over its children; child leaves own the content area while the parent's
                // tab bar handles sibling merges via TabDropSlot.
                if tabs.content_bounds.contains(point) {
                    active_layout_subtrees.push(sub);
                }
                continue;
            }
            let allow_center = can_drop_at_center(tree, policy, tabs.node)
                && !is_sole_tab_self_center(tree, excluded, tabs.node);
            candidates.push((tabs.root, tabs.node, tabs.bounds, allow_center));
        }
    }
    for pane in &solved.panes {
        if pane.tabs_node.is_none()
            && pane.clip_bounds.contains(point)
            && !is_self_drop_node(tree, excluded, pane.node)
        {
            candidates.push((
                pane.root,
                pane.node,
                pane.layout_bounds,
                can_drop_at_center(tree, policy, pane.node)
                    && !is_sole_tab_self_center(tree, excluded, pane.node),
            ));
        }
    }
    // Pick the deepest candidate: one that is not a strict ancestor of any other matching candidate.
    for (idx, cand) in candidates.iter().enumerate().rev() {
        let has_deeper = candidates
            .iter()
            .enumerate()
            .any(|(j, other)| j != idx && tree.node_contains_node(cand.1, other.1));
        if !has_deeper {
            return Some(*cand);
        }
    }
    if let Some(found) = candidates.pop() {
        return Some(found);
    }
    if let Some(cell) =
        solved.empty_grid_cells.iter().rev().find(|cell| {
            cell.bounds.contains(point) && !is_self_drop_node(tree, excluded, cell.grid)
        })
    {
        return Some((
            cell.root,
            cell.grid,
            cell.bounds,
            can_drop_at_center(tree, policy, cell.grid),
        ));
    }
    // If the pointer rests on an internal splitter seam inside an active layout tab, keep the
    // compass anchored on the nearest reachable child leaf rather than flashing the parent wrapper.
    active_layout_subtrees
        .iter()
        .copied()
        .rev()
        .find_map(|sub| nearest_descendant_leaf(tree, policy, solved, sub, point, excluded))
}

fn has_live_descendant_leaf(
    tree: &WorkspaceTree,
    solved: &crate::layout::SolvedTree,
    sub: NodeId,
    excluded: Option<DragSource>,
) -> bool {
    solved.tabs.iter().any(|child| {
        tree.node_contains_node(sub, child.node) && !is_self_drop_node(tree, excluded, child.node)
    }) || solved.panes.iter().any(|pane| {
        pane.tabs_node.is_none()
            && tree.node_contains_node(sub, pane.node)
            && !is_self_drop_node(tree, excluded, pane.node)
    })
}

fn nearest_descendant_leaf(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    solved: &crate::layout::SolvedTree,
    sub: NodeId,
    point: LogicalPoint,
    excluded: Option<DragSource>,
) -> Option<(RootId, NodeId, LogicalRect, bool)> {
    let tab_leaves = solved.tabs.iter().filter_map(|tabs| {
        if !tree.node_contains_node(sub, tabs.node) || is_self_drop_node(tree, excluded, tabs.node)
        {
            return None;
        }
        if let Some(TabKey::Layout(nested)) = tabs.selected
            && has_live_descendant_leaf(tree, solved, nested, excluded)
        {
            return None;
        }
        let allow_center = can_drop_at_center(tree, policy, tabs.node)
            && !is_sole_tab_self_center(tree, excluded, tabs.node);
        Some((tabs.root, tabs.node, tabs.bounds, allow_center))
    });
    let pane_leaves = solved.panes.iter().filter_map(|pane| {
        if pane.tabs_node.is_some()
            || !tree.node_contains_node(sub, pane.node)
            || is_self_drop_node(tree, excluded, pane.node)
        {
            return None;
        }
        Some((
            pane.root,
            pane.node,
            pane.layout_bounds,
            can_drop_at_center(tree, policy, pane.node)
                && !is_sole_tab_self_center(tree, excluded, pane.node),
        ))
    });
    tab_leaves.chain(pane_leaves).min_by(|left, right| {
        left.2
            .distance_to_point(point)
            .total_cmp(&right.2.distance_to_point(point))
    })
}

pub(crate) fn active_node_item(tree: &WorkspaceTree, node: NodeId) -> Option<ItemId> {
    match tree.nodes.get(&node).map(|n| &n.kind) {
        Some(NodeKind::Pane { item }) => Some(*item),
        Some(NodeKind::Tabs {
            children, selected, ..
        }) => {
            // Item zoom displays a direct member without changing durable selection.
            for surface in tree.surfaces.values() {
                if let Some(crate::ZoomTarget::Item(item)) = surface.zoomed
                    && children.iter().any(|entry| entry.key == TabKey::Item(item))
                {
                    return Some(item);
                }
            }
            tree.active_tab_key(children, *selected)
                .and_then(TabKey::item)
        }
        _ => None,
    }
}

pub(crate) fn can_drop_at_center(tree: &WorkspaceTree, policy: &DockPolicy, node: NodeId) -> bool {
    let kind = tree.nodes.get(&node).map(|n| &n.kind);
    if let Some(NodeKind::Grid {
        shape, children, ..
    }) = kind
    {
        return policy.allow_docking && !policy.locked && shape.has_room(children.len());
    }
    if !policy.allow_tab_merge {
        return false;
    }
    if matches!(kind, Some(NodeKind::Tabs { central: true, .. }))
        && !policy.allow_central_center_drop
    {
        return false;
    }
    active_node_item(tree, node).is_none_or(|item| policy.can_drop_at_item_center(item))
}

pub(crate) fn can_drop_into_tab_gap(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    source: Option<DragSource>,
    node: NodeId,
) -> bool {
    !policy.locked
        && policy.allow_docking
        && !is_self_drop_node(tree, source, node)
        && (matches!(source, Some(DragSource::Tab { tabs, .. }) if tabs == node)
            || (can_drop_at_center(tree, policy, node)
                && can_dock_source_onto_node(tree, policy, source, node)))
}

pub(crate) fn can_split_node(tree: &WorkspaceTree, policy: &DockPolicy, node: NodeId) -> bool {
    if !policy.allow_split
        || matches!(
            tree.nodes.get(&node).map(|n| &n.kind),
            Some(NodeKind::Grid { .. })
        )
    {
        return false;
    }
    active_node_item(tree, node).is_none_or(|item| policy.can_split_item(item))
}

pub(crate) fn can_split_root(tree: &WorkspaceTree, policy: &DockPolicy, root: RootId) -> bool {
    policy.allow_split
        && tree.roots.get(&root).is_some_and(|root| {
            !matches!(
                tree.nodes.get(&root.node).map(|node| &node.kind),
                Some(NodeKind::Tabs { .. } | NodeKind::Pane { .. })
            ) || can_split_node(tree, policy, root.node)
        })
}

pub(crate) fn can_dock_source_onto_node(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    source: Option<DragSource>,
    target_node: NodeId,
) -> bool {
    if !policy.enforce_class_affinity {
        return true;
    }
    let Some(source) = source else {
        return true;
    };
    visit_source(tree, source, &mut |s| {
        tree.visit_node_items(target_node, &mut |t| {
            if policy.can_dock_items_together(s, t) {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            }
        })
    })
    .is_continue()
}

pub(crate) fn can_dock_source_onto_root(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    source: Option<DragSource>,
    target_root: RootId,
) -> bool {
    if !policy.enforce_class_affinity {
        return true;
    }
    let Some(source) = source else {
        return true;
    };
    let Some(root) = tree.roots.get(&target_root) else {
        return true;
    };
    can_dock_source_onto_node(tree, policy, Some(source), root.node)
}

enum PolarCompassHit {
    Outside,
    Disabled,
    Button(usize),
}

fn hit_local_compass_polar(cluster: &DropGuideCluster, point: LogicalPoint) -> PolarCompassHit {
    if cluster.buttons.len() < 2 {
        return PolarCompassHit::Outside;
    }
    let Some((center_idx, center_btn)) = cluster
        .buttons
        .iter()
        .enumerate()
        .find(|(_, btn)| btn.zone == DropZone::Center)
    else {
        return PolarCompassHit::Outside;
    };
    let center = center_btn.bounds.center();
    let btn_ext = center_btn.bounds.width().max(center_btn.bounds.height());
    if btn_ext <= 1e-3 {
        return PolarCompassHit::Outside;
    }
    let mut max_arm_dist: f64 = 0.0;
    for btn in &cluster.buttons {
        if btn.physical_side.is_some() {
            let ac = btn.bounds.center();
            let dist = (ac.x() - center.x()).hypot(ac.y() - center.y());
            max_arm_dist = max_arm_dist.max(dist);
        }
    }
    if max_arm_dist <= 1e-3 {
        return PolarCompassHit::Outside;
    }
    let dx = point.x() - center.x();
    let dy = point.y() - center.y();
    let dist2 = dx * dx + dy * dy;
    let r_center = btn_ext * 0.72;
    let r_outer = max_arm_dist + btn_ext * 0.52;
    if dist2 < r_center * r_center {
        return if center_btn.enabled {
            PolarCompassHit::Button(center_idx)
        } else {
            PolarCompassHit::Disabled
        };
    }
    if dist2 <= r_outer * r_outer {
        let side = if dx.abs() >= dy.abs() {
            if dx < 0.0 {
                DockSide::Left
            } else {
                DockSide::Right
            }
        } else if dy < 0.0 {
            DockSide::Top
        } else {
            DockSide::Bottom
        };
        return match cluster
            .buttons
            .iter()
            .enumerate()
            .find(|(_, btn)| btn.physical_side == Some(side))
        {
            Some((bi, btn)) if btn.enabled => PolarCompassHit::Button(bi),
            Some(_) => PolarCompassHit::Disabled,
            None => PolarCompassHit::Outside,
        };
    }
    PolarCompassHit::Outside
}

fn is_self_drop_node(tree: &WorkspaceTree, excluded: Option<DragSource>, target: NodeId) -> bool {
    match excluded {
        None => false,
        Some(DragSource::Pane(src) | DragSource::Tabs(src)) => tree.node_contains_node(src, target),
        Some(DragSource::Tab { tabs, key }) => {
            if tabs == target
                && let Some(NodeKind::Tabs {
                    children, central, ..
                }) = tree.nodes.get(&tabs).map(|n| &n.kind)
                && children.len() <= 1
                && !*central
            {
                return true;
            }
            match key {
                TabKey::Item(_) => false,
                TabKey::Layout(sub) => tree.node_contains_node(sub, target),
            }
        }
        Some(DragSource::Root(rid)) => tree.root_contains_node(rid, target),
        Some(DragSource::Floating(fid)) => tree
            .surfaces
            .values()
            .flat_map(|s| s.contained.iter())
            .find(|f| f.id == fid)
            .is_some_and(|f| tree.root_contains_node(f.root, target)),
    }
}

fn vacated_source_node(tree: &WorkspaceTree, source: Option<DragSource>) -> Option<NodeId> {
    match source? {
        DragSource::Pane(src) | DragSource::Tabs(src) => Some(src),
        DragSource::Tab { tabs, .. } => {
            if let Some(NodeKind::Tabs {
                children, central, ..
            }) = tree.nodes.get(&tabs).map(|n| &n.kind)
                && children.len() <= 1
                && !*central
            {
                Some(tabs)
            } else {
                None
            }
        }
        DragSource::Root(_) | DragSource::Floating(_) => None,
    }
}

fn is_redundant_local_split(
    tree: &WorkspaceTree,
    source: Option<DragSource>,
    target_node: NodeId,
    zone: DropZone,
) -> bool {
    let zone_axis = match zone {
        DropZone::Left | DropZone::Right => Axis::Horizontal,
        DropZone::Top | DropZone::Bottom => Axis::Vertical,
        DropZone::Center => return false,
    };
    let Some(src_node) = vacated_source_node(tree, source) else {
        return false;
    };
    if src_node == target_node {
        return false;
    }
    tree.nodes.values().any(|node| {
        let NodeKind::Split { axis, children } = &node.kind else {
            return false;
        };
        if *axis != zone_axis {
            return false;
        }
        let Some(target_idx) = children.iter().position(|child| child.node == target_node) else {
            return false;
        };
        let Some(src_idx) = children.iter().position(|child| child.node == src_node) else {
            return false;
        };
        match zone {
            DropZone::Left | DropZone::Top => src_idx + 1 == target_idx,
            DropZone::Right | DropZone::Bottom => target_idx + 1 == src_idx,
            DropZone::Center => false,
        }
    })
}

fn is_redundant_root_edge(
    tree: &WorkspaceTree,
    source: Option<DragSource>,
    root_id: RootId,
    side: DockSide,
) -> bool {
    let Some(src_node) = vacated_source_node(tree, source) else {
        return false;
    };
    let Some(root_node) = tree.roots.get(&root_id).map(|root| root.node) else {
        return false;
    };
    let Some(NodeKind::Split { axis, children }) =
        tree.nodes.get(&root_node).map(|node| &node.kind)
    else {
        return false;
    };
    if *axis != side.axis() || children.len() < 2 {
        return false;
    }
    match side {
        DockSide::Left | DockSide::Top => {
            children.first().is_some_and(|child| child.node == src_node)
        }
        DockSide::Right | DockSide::Bottom => {
            children.last().is_some_and(|child| child.node == src_node)
        }
    }
}

fn is_sole_tab_self_center(
    tree: &WorkspaceTree,
    excluded: Option<DragSource>,
    target_tabs: NodeId,
) -> bool {
    if let Some(DragSource::Tab { tabs, .. }) = excluded
        && tabs == target_tabs
        && let Some(NodeKind::Tabs { children, .. }) = tree.nodes.get(&target_tabs).map(|n| &n.kind)
    {
        return children.len() <= 1;
    }
    false
}

fn magnetic_zone(
    bounds: LogicalRect,
    point: LogicalPoint,
    direction: LayoutDirection,
    edge_fraction: f64,
    zones: LocalDropZones,
) -> Option<DropZone> {
    let f = edge_fraction.clamp(0.05, 0.45);
    let w = bounds.width();
    let h = bounds.height();
    if w <= 1e-3 || h <= 1e-3 {
        return None;
    }
    if !zones.any_split() {
        return zones.center.then_some(DropZone::Center);
    }
    let rx = (point.x() - bounds.x()) / w;
    let ry = (point.y() - bounds.y()) / h;

    let edge = if rx < f {
        Some(DockSide::Left.physical(direction).as_drop_zone())
    } else if rx > 1.0 - f {
        Some(DockSide::Right.physical(direction).as_drop_zone())
    } else if ry < f {
        Some(DropZone::Top)
    } else if ry > 1.0 - f {
        Some(DropZone::Bottom)
    } else {
        None
    };
    if let Some(zone) = edge {
        return zones.allows(zone).then_some(zone);
    }
    zones.center.then_some(DropZone::Center)
}
