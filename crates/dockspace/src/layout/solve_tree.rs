//! Placement of tiled trees, contained floating frames, and solved edge docks.

use std::collections::BTreeMap;

use super::junctions::detect_junctions;
use super::measure::{
    NodeMemo, RootChrome, apply_content_insets, clamp_leaf_bounds, compute_grid_track_bounds_memo,
    measure_node_bounds, precompute_grid_shapes, premeasure_node, tabs_geometry,
};
use super::tracks::{TrackLayout, grid_track_rects, solve_track_extents, solve_track_extents_two};
use super::{
    ContainerChromeKind, FastMap, FloatingChromeQuery, FloatingTitleTarget, LayoutMetrics,
    ResizeEdgeSlot, ResolvedGridShape, SolvedEdgeDock, SolvedFloating, SolvedGridEmptyCell,
    SolvedPane, SolvedSplitter, SolvedTabs, SolvedTree, fast_map_with_capacity, resolve_grid_shape,
};
use crate::error::DockError;
use crate::geometry::{
    Axis, DockSide, LayoutDirection, LogicalPoint, LogicalRect, PaneSizing, ResizeEdge,
};
use crate::ids::{FloatingId, NodeId, SplitterId, TabKey};
use crate::model::{RootAllocation, ZoomTarget};
use crate::policy::{DockPolicy, LayoutConfig};
use crate::tree::{EdgeDock, NodeKind, Root, SplitChild, Surface, WorkspaceTree};

#[allow(clippy::too_many_arguments)]
pub(super) fn solve_root_tree(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    chrome: RootChrome,
    root: &Root,
    bounds: LogicalRect,
    clip: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
    overflowed: &mut bool,
) -> Result<SolvedTree, DockError> {
    let has_any_grid = tree
        .nodes
        .values()
        .any(|n| matches!(n.kind, NodeKind::Grid { .. }));
    let shapes = if has_any_grid {
        let mut s = frozen_grids.clone();
        precompute_grid_shapes(
            tree, policy, config, chrome, root.node, bounds, metrics, &mut s,
        );
        s
    } else {
        BTreeMap::new()
    };
    let mut memo = fast_map_with_capacity(tree.nodes.len());
    premeasure_node(
        tree, policy, config, chrome, root.node, metrics, &shapes, bounds, &mut memo,
    );
    let mut solved = SolvedTree {
        bounds: Some(bounds),
        ..SolvedTree::default()
    };
    solve_node(
        tree,
        policy,
        config,
        chrome,
        root.node,
        root.allocation,
        bounds,
        clip,
        direction,
        metrics,
        &shapes,
        &memo,
        &mut solved,
        overflowed,
    )?;
    detect_junctions(&mut solved, config);
    Ok(solved)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn solve_floating(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface: &Surface,
    root: &crate::tree::Root,
    id: FloatingId,
    z_order: usize,
    is_frontmost: bool,
    outer: LogicalRect,
    bounds: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
) -> Result<(SolvedFloating, f64), DockError> {
    let raw_title_h = metrics.floating_title_height(
        FloatingChromeQuery {
            surface: surface.id,
            floating: id,
            root: root.id,
            title: root.title.as_deref(),
        },
        config,
    );
    let requested_title_h = crate::interaction::sanitize_floating_title_height(raw_title_h, config);
    let outer = crate::interaction::constrain_floating_position_with_title_height(
        outer,
        Some(bounds),
        config,
        requested_title_h,
    )?;
    let clip = outer.clamp_to(bounds);
    let border = if config.floating_border_width.is_finite() {
        config.floating_border_width.max(0.0)
    } else {
        0.0
    };
    let inner = LogicalRect::new(
        outer.x() + border,
        outer.y() + border,
        (outer.width() - border * 2.0).max(0.0),
        (outer.height() - border * 2.0).max(0.0),
    )?;
    let title_h = requested_title_h.min(inner.height()).max(0.0);
    let title_bounds = LogicalRect::new(inner.x(), inner.y(), inner.width(), title_h)?;
    let content_bounds = inner.inset_top(title_h)?;
    let chrome = RootChrome::new(surface, root).with_floating_title_bar(title_bounds, clip);
    let mut overflowed = false;
    let solved = solve_root_tree(
        tree,
        policy,
        config,
        chrome,
        root,
        content_bounds,
        content_bounds.clamp_to(clip),
        direction,
        metrics,
        frozen_grids,
        &mut overflowed,
    )?;
    let title_target = match tree.nodes.get(&root.node).map(|node| &node.kind) {
        Some(NodeKind::Pane { item }) => Some(FloatingTitleTarget::Pane(*item)),
        Some(NodeKind::Tabs { .. }) => solved.tabs.first().and_then(|tabs| {
            let key = tabs.selected?;
            chrome
                .title_replaces_header(policy, tabs.node, tabs.visible_members().count())
                .then_some(FloatingTitleTarget::Tab {
                    tabs: tabs.node,
                    key,
                })
        }),
        _ => None,
    };
    Ok((
        SolvedFloating {
            id,
            root: root.id,
            z_order,
            is_frontmost,
            title_target,
            title: root.title.clone(),
            outer_bounds: outer,
            clip_bounds: clip,
            title_bounds,
            content_bounds,
            resize_edges: compute_floating_resize_edges(outer, config, policy.allow_resizing),
            tree: solved,
        },
        requested_title_h,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_solved_edge_dock(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface: &Surface,
    dock: &EdgeDock,
    is_open: bool,
    auto_collapsed: bool,
    physical_side: DockSide,
    dock_rect: LogicalRect,
    allocated_gap: f64,
    surface_bounds: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
    overflowed: &mut bool,
) -> Result<SolvedEdgeDock, DockError> {
    let hit = config.edge_dock_resize_hit_extent.max(2.0);
    let half = hit * 0.5;
    let resize_handle = if !policy.allow_resizing
        || auto_collapsed
        || dock_rect.width() <= 0.0
        || dock_rect.height() <= 0.0
        || (!is_open && dock.collapsed_strip_extent <= 0.0)
    {
        None
    } else {
        let handle = match physical_side {
            DockSide::Left => LogicalRect::new(
                dock_rect.max().x() - half,
                dock_rect.y(),
                hit,
                dock_rect.height(),
            )?,
            DockSide::Right => {
                LogicalRect::new(dock_rect.x() - half, dock_rect.y(), hit, dock_rect.height())?
            }
            DockSide::Top => LogicalRect::new(
                dock_rect.x(),
                dock_rect.max().y() - half,
                dock_rect.width(),
                hit,
            )?,
            DockSide::Bottom => {
                LogicalRect::new(dock_rect.x(), dock_rect.y() - half, dock_rect.width(), hit)?
            }
        };
        handle.intersect(surface_bounds)
    };

    let collapsed_strip_bounds =
        (!is_open && dock.collapsed_strip_extent > 0.0).then_some(dock_rect);

    let solved_tree = if is_open && let Some(root) = tree.roots.get(&dock.root) {
        Some(solve_root_tree(
            tree,
            policy,
            config,
            RootChrome::new(surface, root),
            root,
            dock_rect,
            dock_rect.clamp_to(surface_bounds),
            direction,
            metrics,
            frozen_grids,
            overflowed,
        )?)
    } else {
        None
    };

    Ok(SolvedEdgeDock {
        mode: dock.mode,
        allow_toggle: policy.allow_edge_dock_toggle,
        model_open: dock.open,
        allow_mode_change: dock.can_change_mode(policy),
        allocated_gap,
        side: dock.side,
        physical_side,
        root: dock.root,
        open: is_open,
        auto_collapsed,
        collapsible: dock.collapsible,
        bounds: dock_rect,
        resize_handle,
        collapsed_strip_bounds,
        tree: solved_tree,
    })
}

fn compute_floating_resize_edges(
    outer: LogicalRect,
    config: &LayoutConfig,
    operable: bool,
) -> [ResizeEdgeSlot; 8] {
    let e = config.floating_resize_extent.max(2.0);
    let corner = (e * 1.5).min(outer.width() * 0.5).min(outer.height() * 0.5);
    let x0 = outer.x();
    let y0 = outer.y();
    let x1 = outer.max().x();
    let y1 = outer.max().y();
    let mid_w = (outer.width() - corner * 2.0).max(0.0);
    let mid_h = (outer.height() - corner * 2.0).max(0.0);
    let mk = |x: f64, y: f64, w: f64, h: f64| {
        LogicalRect::new(x, y, w.max(0.0), h.max(0.0)).unwrap_or(outer)
    };

    [
        ResizeEdgeSlot {
            edge: ResizeEdge::TopLeft,
            hit_bounds: mk(
                x0 - e * 0.5,
                y0 - e * 0.5,
                corner + e * 0.5,
                corner + e * 0.5,
            ),
            operable,
        },
        ResizeEdgeSlot {
            edge: ResizeEdge::TopRight,
            hit_bounds: mk(
                x1 - corner,
                y0 - e * 0.5,
                corner + e * 0.5,
                corner + e * 0.5,
            ),
            operable,
        },
        ResizeEdgeSlot {
            edge: ResizeEdge::BottomLeft,
            hit_bounds: mk(
                x0 - e * 0.5,
                y1 - corner,
                corner + e * 0.5,
                corner + e * 0.5,
            ),
            operable,
        },
        ResizeEdgeSlot {
            edge: ResizeEdge::BottomRight,
            hit_bounds: mk(x1 - corner, y1 - corner, corner + e * 0.5, corner + e * 0.5),
            operable,
        },
        ResizeEdgeSlot {
            edge: ResizeEdge::Top,
            hit_bounds: mk(x0 + corner, y0 - e * 0.5, mid_w, e),
            operable,
        },
        ResizeEdgeSlot {
            edge: ResizeEdge::Bottom,
            hit_bounds: mk(x0 + corner, y1 - e * 0.5, mid_w, e),
            operable,
        },
        ResizeEdgeSlot {
            edge: ResizeEdge::Left,
            hit_bounds: mk(x0 - e * 0.5, y0 + corner, e, mid_h),
            operable,
        },
        ResizeEdgeSlot {
            edge: ResizeEdge::Right,
            hit_bounds: mk(x1 - e * 0.5, y0 + corner, e, mid_h),
            operable,
        },
    ]
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(super) fn solve_node(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    chrome: RootChrome,
    node_id: NodeId,
    allocation: RootAllocation,
    bounds: LogicalRect,
    clip: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
    memo: &FastMap<NodeId, NodeMemo>,
    out: &mut SolvedTree,
    overflowed: &mut bool,
) -> Result<(), DockError> {
    let root_id = chrome.root;
    out.node_bounds.insert(node_id, bounds);
    let Some(node) = tree.nodes.get(&node_id) else {
        return Ok(());
    };
    match &node.kind {
        NodeKind::Pane { item } => {
            if tree.is_item_hidden(*item) {
                return Ok(());
            }
            let insets = metrics.chrome_insets(
                chrome.query(node_id, ContainerChromeKind::Pane, Some(*item), 1, false),
                config,
            );
            let slot = apply_content_insets(bounds, insets)?;
            let sizing = metrics.pane_sizing(*item);
            *overflowed |= pane_overflows(slot, sizing);
            let content = clamp_leaf_bounds(slot, sizing, config.overflow_policy)?;
            let content_clip = content.clamp_to(slot.clamp_to(clip));
            out.panes.push(SolvedPane {
                item: *item,
                node: node_id,
                root: root_id,
                tabs_node: None,
                is_bare_pane: true,
                layout_bounds: content,
                clip_bounds: content_clip,
            });
        }
        NodeKind::Tabs {
            children,
            selected,
            central,
            ..
        } => {
            let members = tree.tabs_members(node_id).unwrap_or_default();
            let visible_count = members.iter().filter(|m| m.visible).count();
            if visible_count == 0 && !*central {
                return Ok(());
            }
            let active_key = tree.active_tab_key(children, *selected);
            let active_item = active_key.and_then(TabKey::item);
            let show_bar = chrome.show_tab_bar(policy, node_id, active_item, visible_count);
            let chrome_kind = if show_bar {
                ContainerChromeKind::TabsWithBar
            } else {
                ContainerChromeKind::TabsWithoutBar
            };
            let insets = metrics.chrome_insets(
                chrome.query(node_id, chrome_kind, active_item, visible_count, *central),
                config,
            );
            let (header_bounds, content_bounds) = tabs_geometry(bounds, insets, show_bar)?;
            let content_clip = content_bounds.clamp_to(clip);
            let can_close_active = active_key.is_some_and(|k| match k {
                TabKey::Item(item) => {
                    policy.effective_close(item) != crate::policy::ClosePolicy::Disabled
                }
                TabKey::Layout(sub) => {
                    let mut items = Vec::new();
                    tree.collect_node_items(sub, &mut items);
                    !items.is_empty()
                        && items.iter().all(|i| {
                            policy.effective_close(*i) != crate::policy::ClosePolicy::Disabled
                        })
                }
            });
            let can_zoom = policy.can_zoom_node(tree, node_id);
            out.tabs.push(SolvedTabs {
                node: node_id,
                root: root_id,
                bounds,
                header_bounds,
                header_clip_bounds: header_bounds.and_then(|header| header.intersect(clip)),
                content_bounds,
                content_clip,
                members,
                selected: active_key,
                is_central: *central,
                is_zoomed: chrome.zoom == Some(ZoomTarget::Node(node_id)),
                is_floating: chrome.zoom.is_none() && chrome.is_floating,
                can_close_active,
                can_zoom,
            });

            if let Some(key) = active_key {
                match key {
                    TabKey::Item(item) => {
                        let sizing = metrics.pane_sizing(item);
                        *overflowed |= pane_overflows(content_bounds, sizing);
                        let pane_bounds =
                            clamp_leaf_bounds(content_bounds, sizing, config.overflow_policy)?;
                        let pane_clip = pane_bounds.clamp_to(content_clip);
                        out.panes.push(SolvedPane {
                            item,
                            node: node_id,
                            root: root_id,
                            tabs_node: Some(node_id),
                            is_bare_pane: false,
                            layout_bounds: pane_bounds,
                            clip_bounds: pane_clip,
                        });
                    }
                    TabKey::Layout(sub) => {
                        solve_node(
                            tree,
                            policy,
                            config,
                            chrome,
                            sub,
                            allocation,
                            content_bounds,
                            content_clip,
                            direction,
                            metrics,
                            frozen_grids,
                            memo,
                            out,
                            overflowed,
                        )?;
                    }
                }
            }
        }
        NodeKind::Split { axis, children } => {
            let is_vis = |id: NodeId| {
                memo.get(&id)
                    .map_or_else(|| tree.is_node_visible(id), |m| m.visible)
            };
            let has_central = |id: NodeId| {
                memo.get(&id)
                    .map_or_else(|| tree.node_contains_central(id), |m| m.has_central)
            };
            let child_measure = |id: NodeId| {
                memo.get(&id).map_or_else(
                    || {
                        measure_node_bounds(
                            tree,
                            policy,
                            config,
                            chrome,
                            id,
                            metrics,
                            frozen_grids,
                            bounds,
                        )
                    },
                    |m| m.bounds,
                )
            };

            // Zero-allocation fast path for the common 2-way visible split.
            if children.len() == 2 {
                let vis0 = is_vis(children[0].node);
                let vis1 = is_vis(children[1].node);
                if !vis0 && !vis1 {
                    return Ok(());
                }
                if vis0 != vis1 {
                    let only = if vis0 {
                        children[0].node
                    } else {
                        children[1].node
                    };
                    return solve_node(
                        tree,
                        policy,
                        config,
                        chrome,
                        only,
                        allocation,
                        bounds,
                        clip,
                        direction,
                        metrics,
                        frozen_grids,
                        memo,
                        out,
                        overflowed,
                    );
                }
                let tracks = TrackLayout::new(bounds, *axis, 2, config);
                let b0 = child_measure(children[0].node);
                let b1 = child_measure(children[1].node);
                let central_idx = (allocation == RootAllocation::PreferCentral)
                    .then(|| {
                        if has_central(children[0].node) {
                            Some(0)
                        } else if has_central(children[1].node) {
                            Some(1)
                        } else {
                            None
                        }
                    })
                    .flatten();
                let (extents, tracks_overflow) = solve_track_extents_two(
                    tracks.available,
                    [children[0].weight, children[1].weight],
                    [b0.axis_min(*axis), b1.axis_min(*axis)],
                    [b0.axis_max(*axis), b1.axis_max(*axis)],
                    central_idx,
                    config.overflow_policy,
                );
                let infeasible = tracks_overflow || tracks.gaps_clipped;
                *overflowed |= infeasible;
                let rtl = *axis == Axis::Horizontal && direction == LayoutDirection::Rtl;
                let (first_vi, second_vi) = if rtl { (1, 0) } else { (0, 1) };
                let start = tracks.origin();
                let boundary = (start + extents[first_vi]).min(f64::MAX);
                let first_rect = tracks.rect(start, extents[first_vi])?;
                let second_rect = tracks.rect(
                    (boundary + tracks.separator).min(f64::MAX),
                    extents[second_vi],
                )?;
                let (draw_bounds, hit_bounds) = tracks.divider(boundary)?;
                out.splitters.push(SolvedSplitter {
                    id: SplitterId::Split {
                        node: node_id,
                        index: 0,
                    },
                    root: root_id,
                    axis: *axis,
                    draw_bounds,
                    hit_bounds,
                    before_bounds: first_rect,
                    after_bounds: second_rect,
                    operable: policy.allow_resizing && !infeasible,
                });
                let child_rects = if rtl {
                    [second_rect, first_rect]
                } else {
                    [first_rect, second_rect]
                };
                for (vi, child) in children.iter().enumerate() {
                    solve_node(
                        tree,
                        policy,
                        config,
                        chrome,
                        child.node,
                        allocation,
                        child_rects[vi],
                        child_rects[vi].clamp_to(clip),
                        direction,
                        metrics,
                        frozen_grids,
                        memo,
                        out,
                        overflowed,
                    )?;
                }
                return Ok(());
            }

            let visible: Vec<(usize, &SplitChild)> = children
                .iter()
                .enumerate()
                .filter(|(_, c)| is_vis(c.node))
                .collect();
            if visible.is_empty() {
                return Ok(());
            }
            if visible.len() == 1 {
                return solve_node(
                    tree,
                    policy,
                    config,
                    chrome,
                    visible[0].1.node,
                    allocation,
                    bounds,
                    clip,
                    direction,
                    metrics,
                    frozen_grids,
                    memo,
                    out,
                    overflowed,
                );
            }

            let tracks = TrackLayout::new(bounds, *axis, visible.len(), config);
            let weights: Vec<f64> = visible.iter().map(|(_, c)| c.weight).collect();
            let mins: Vec<f64> = visible
                .iter()
                .map(|(_, c)| child_measure(c.node).axis_min(*axis))
                .collect();
            let maxs: Vec<Option<f64>> = visible
                .iter()
                .map(|(_, c)| child_measure(c.node).axis_max(*axis))
                .collect();
            let central_idx = (allocation == RootAllocation::PreferCentral)
                .then(|| visible.iter().position(|(_, c)| has_central(c.node)))
                .flatten();

            let (extents, tracks_overflow) = solve_track_extents(
                tracks.available,
                &weights,
                &mins,
                &maxs,
                central_idx,
                config.overflow_policy,
            );
            let infeasible = tracks_overflow || tracks.gaps_clipped;
            *overflowed |= infeasible;

            // Mirror order physically when axis == Horizontal and direction == Rtl.
            let rtl = *axis == Axis::Horizontal && direction == LayoutDirection::Rtl;
            let vlen = visible.len();
            let mut child_rects = vec![bounds; vlen];
            let mut cursor = tracks.origin();
            for pos in 0..vlen {
                let vi = if rtl { vlen - 1 - pos } else { pos };
                let ext = extents[vi];
                let rect = tracks.rect(cursor, ext)?;
                child_rects[vi] = rect;
                cursor = (cursor + ext).min(f64::MAX);
                if pos + 1 < vlen {
                    let next_vi = if rtl { vlen - 2 - pos } else { pos + 1 };
                    let divider_index = vi.min(next_vi);
                    let (draw_bounds, hit_bounds) = tracks.divider(cursor)?;
                    let splitter_id = SplitterId::Split {
                        node: node_id,
                        index: visible[divider_index].0,
                    };
                    cursor = (cursor + tracks.separator).min(f64::MAX);
                    let after_rect = tracks.rect(cursor, extents[next_vi])?;
                    out.splitters.push(SolvedSplitter {
                        id: splitter_id,
                        root: root_id,
                        axis: *axis,
                        draw_bounds,
                        hit_bounds,
                        before_bounds: rect,
                        after_bounds: after_rect,
                        operable: policy.allow_resizing && !infeasible,
                    });
                }
            }

            for (vi, (_, child)) in visible.iter().enumerate() {
                solve_node(
                    tree,
                    policy,
                    config,
                    chrome,
                    child.node,
                    allocation,
                    child_rects[vi],
                    child_rects[vi].clamp_to(clip),
                    direction,
                    metrics,
                    frozen_grids,
                    memo,
                    out,
                    overflowed,
                )?;
            }
        }
        NodeKind::Grid {
            shape,
            row_weights,
            col_weights,
            children,
        } => {
            let resolved = frozen_grids
                .get(&node_id)
                .copied()
                .unwrap_or_else(|| resolve_grid_shape(*shape, children.len(), bounds));
            out.grid_shapes.insert(node_id, resolved);

            let cols = TrackLayout::new(bounds, Axis::Horizontal, resolved.columns, config);
            let rows = TrackLayout::new(bounds, Axis::Vertical, resolved.rows, config);

            let cw = if col_weights.len() == resolved.columns {
                col_weights.clone()
            } else {
                vec![1.0; resolved.columns]
            };
            let rw = if row_weights.len() == resolved.rows {
                row_weights.clone()
            } else {
                vec![1.0; resolved.rows]
            };

            let (col_mins, col_maxs, row_mins, row_maxs) =
                compute_grid_track_bounds_memo(tree, children, resolved, memo);

            let (col_extents, col_overflow) = solve_track_extents(
                cols.available,
                &cw,
                &col_mins,
                &col_maxs,
                None,
                config.overflow_policy,
            );
            let (row_extents, row_overflow) = solve_track_extents(
                rows.available,
                &rw,
                &row_mins,
                &row_maxs,
                None,
                config.overflow_policy,
            );
            let col_infeasible = col_overflow || cols.gaps_clipped;
            let row_infeasible = row_overflow || rows.gaps_clipped;
            *overflowed |= col_infeasible || row_infeasible;
            let col_rects = grid_track_rects(
                cols,
                &col_extents,
                direction == LayoutDirection::Rtl,
                node_id,
                root_id,
                policy.allow_resizing && !col_infeasible,
                &mut out.splitters,
            )?;
            let row_rects = grid_track_rects(
                rows,
                &row_extents,
                false,
                node_id,
                root_id,
                policy.allow_resizing && !row_infeasible,
                &mut out.splitters,
            )?;

            let capacity = resolved.rows.saturating_mul(resolved.columns);
            let cell_bounds = |idx: usize| {
                let row = row_rects[idx / resolved.columns];
                let col = col_rects[idx % resolved.columns];
                LogicalRect::from_min_max(
                    LogicalPoint::new(col.x(), row.y())?,
                    LogicalPoint::new(col.max().x(), row.max().y())?,
                )
            };
            for (idx, cid) in children.iter().take(capacity).enumerate() {
                if !tree.is_node_visible(*cid) {
                    continue;
                }
                let cell = cell_bounds(idx)?;
                solve_node(
                    tree,
                    policy,
                    config,
                    chrome,
                    *cid,
                    allocation,
                    cell,
                    cell.clamp_to(clip),
                    direction,
                    metrics,
                    frozen_grids,
                    memo,
                    out,
                    overflowed,
                )?;
            }
            for idx in children.len()..capacity {
                if let Some(bounds) = cell_bounds(idx)?.intersect(clip) {
                    out.empty_grid_cells.push(SolvedGridEmptyCell {
                        root: root_id,
                        grid: node_id,
                        bounds,
                    });
                }
            }
        }
    }
    Ok(())
}

fn pane_overflows(slot: LogicalRect, sizing: PaneSizing) -> bool {
    slot.width() + 1e-6 < sizing.width().minimum()
        || slot.height() + 1e-6 < sizing.height().minimum()
}
