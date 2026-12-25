//! Placement of tiled trees, contained floating frames, and solved edge docks.

use std::collections::BTreeMap;

use super::buffers::{SolverScratch, TreeScratch};
use super::measure::{
    NodeMemo, RootChrome, apply_content_insets, clamp_leaf_bounds, precompute_grid_shapes,
    premeasure_node, tabs_geometry,
};
use super::tracks::{TrackLayout, grid_track_rects, solve_track_extents, solve_track_extents_two};
use super::{
    ContainerChromeKind, FastMap, FloatingChromeQuery, FloatingTitleTarget, LayoutMetrics,
    ResizeEdgeSlot, ResolvedGridShape, SolvedEdgeDock, SolvedFloating, SolvedGridEmptyCell,
    SolvedPane, SolvedSplitter, SolvedTabs, SolvedTree, resolve_grid_shape,
};
use crate::error::DockError;
use crate::geometry::{
    Axis, DockSide, LayoutDirection, LogicalPoint, LogicalRect, PaneSizing, ResizeEdge,
};
use crate::ids::{FloatingId, NodeId, SplitterId, TabKey};
use crate::model::{RootAllocation, ZoomTarget};
use crate::policy::{DockPolicy, LayoutConfig};
use crate::tree::{EdgeDock, NodeKind, Root, Surface, WorkspaceTree};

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
    frozen_grids: Option<&BTreeMap<NodeId, ResolvedGridShape>>,
    overflowed: &mut bool,
    scratch: &mut SolverScratch,
    solved: &mut SolvedTree,
) -> Result<(), DockError> {
    let shapes = &mut scratch.root_shapes;
    shapes.clear();
    shapes.extend(frozen_grids.unwrap_or(&solved.grid_shapes));
    precompute_grid_shapes(
        tree, policy, config, chrome, root.node, bounds, metrics, shapes,
    );
    let memo = &mut scratch.root_memo;
    memo.clear();
    let work = &mut scratch.work;
    work.begin(solved, bounds);
    premeasure_node(
        tree,
        policy,
        config,
        chrome,
        root.node,
        metrics,
        &|id| shapes.get(&id).copied(),
        bounds,
        memo,
        &mut work.limits,
    );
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
        shapes,
        memo,
        false,
        solved,
        overflowed,
        work,
    )?;
    work.finish(solved, config);
    Ok(())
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
    frozen_grids: Option<&BTreeMap<NodeId, ResolvedGridShape>>,
    scratch: &mut SolverScratch,
    previous: &mut (Option<String>, SolvedTree),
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
    let (title, old) = previous;
    title.clone_from(&root.title);
    solve_root_tree(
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
        scratch,
        old,
    )?;
    let solved = std::mem::take(old);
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
            title: title.take(),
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
    scratch: &mut SolverScratch,
    previous: Option<SolvedTree>,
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
        let previous = previous.or_else(|| {
            let slots = &mut scratch.hidden_drawers;
            let index = slots.iter().position(|(side, _)| *side == dock.side)?;
            Some(slots.swap_remove(index).1)
        });
        let mut old = previous.unwrap_or_default();
        if let Err(error) = solve_root_tree(
            tree,
            policy,
            config,
            RootChrome::new(surface, root),
            root,
            dock_rect,
            dock_rect.clamp_to(surface_bounds),
            direction,
            metrics,
            Some(frozen_grids),
            overflowed,
            scratch,
            &mut old,
        ) {
            scratch.hidden_drawers.push((dock.side, old));
            return Err(error);
        }
        Some(old)
    } else {
        // The static target is closed, but animation may still paint its tree this frame.
        if let Some(previous) = previous {
            let slots = &mut scratch.hidden_drawers;
            if let Some((_, slot)) = slots.iter_mut().find(|(side, _)| *side == dock.side) {
                *slot = previous;
            } else {
                slots.push((dock.side, previous));
            }
        }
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
    frozen_grids: &FastMap<NodeId, ResolvedGridShape>,
    memo: &FastMap<NodeId, NodeMemo>,
    pinned_if_emptied: bool,
    out: &mut SolvedTree,
    overflowed: &mut bool,
    work: &mut TreeScratch,
) -> Result<(), DockError> {
    let root_id = chrome.root;
    work.record(out, node_id, bounds);
    out.measured.insert(node_id, memo[&node_id].bounds);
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
            let sizing = metrics.pane_sizing_for(chrome.pane(node_id, *item));
            *overflowed |= pane_overflows(slot, sizing);
            let content = clamp_leaf_bounds(slot, sizing, config.overflow_policy)?;
            let content_clip = content.clamp_to(slot.clamp_to(clip));
            out.panes.push(SolvedPane {
                item: *item,
                node: node_id,
                root: root_id,
                tabs_node: None,
                is_bare_pane: true,
                sizing,
                overflowed: pane_overflows(slot, sizing),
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
            let mut members = work.members.pop().unwrap_or_default();
            tree.write_tab_members_into(node_id, &mut members, &mut work.titles);
            let visible_count = members.iter().filter(|m| m.visible).count();
            if visible_count == 0 && !*central {
                work.members.push(members);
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
            let active_entry =
                active_key.and_then(|key| children.iter().find(|entry| entry.key == key));
            let tab_has_items = |key: TabKey| match key {
                TabKey::Item(_) => true,
                TabKey::Layout(sub) => memo.get(&sub).is_some_and(|m| m.has_items),
            };
            let active_empties_pinned_ancestor = pinned_if_emptied
                && active_entry.is_some_and(|entry| {
                    !children
                        .iter()
                        .any(|other| other.key != entry.key && tab_has_items(other.key))
                });
            let can_close_active = !policy.locked
                && active_entry.is_some_and(|entry| {
                    !entry.pinned
                        && !active_empties_pinned_ancestor
                        && match entry.key {
                            TabKey::Item(item) => {
                                policy.effective_close(item) != crate::ClosePolicy::Disabled
                            }
                            TabKey::Layout(sub) => memo.get(&sub).is_some_and(|m| {
                                !m.has_pinned && m.has_items && m.all_items_closable
                            }),
                        }
                });
            let measured = &memo[&node_id];
            let can_zoom =
                policy.allow_zoom && measured.active_has_items && measured.active_zoomable;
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
                is_zoomed: chrome.zoom == Some(ZoomTarget::Node(node_id))
                    || (chrome.zoom == Some(ZoomTarget::Root(root_id))
                        && node_id == chrome.root_node),
                is_floating: chrome.zoom.is_none() && chrome.is_floating,
                can_close_active,
                can_zoom,
            });

            if let Some(key) = active_key {
                match key {
                    TabKey::Item(item) => {
                        let sizing = metrics.pane_sizing_for(chrome.pane(node_id, item));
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
                            sizing,
                            overflowed: pane_overflows(content_bounds, sizing),
                            layout_bounds: pane_bounds,
                            clip_bounds: pane_clip,
                        });
                    }
                    TabKey::Layout(sub) => {
                        let sub_pinned_if_emptied = active_entry.is_some_and(|entry| entry.pinned)
                            || active_empties_pinned_ancestor;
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
                            sub_pinned_if_emptied,
                            out,
                            overflowed,
                            work,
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
            let child_measure = |id: NodeId| memo[&id].bounds;
            let populated = if pinned_if_emptied {
                children
                    .iter()
                    .filter(|c| memo.get(&c.node).is_some_and(|m| m.has_items))
                    .take(2)
                    .count()
            } else {
                0
            };
            let child_pinned = |id: NodeId| {
                pinned_if_emptied
                    && populated <= usize::from(memo.get(&id).is_some_and(|m| m.has_items))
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
                        child_pinned(only),
                        out,
                        overflowed,
                        work,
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
                        child_pinned(child.node),
                        out,
                        overflowed,
                        work,
                    )?;
                }
                return Ok(());
            }

            let visible = children.iter().enumerate().filter(|(_, c)| is_vis(c.node));
            let vlen = visible.clone().count();
            if vlen == 0 {
                return Ok(());
            }
            if vlen == 1 {
                let only = visible.clone().next().unwrap().1.node;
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
                    child_pinned(only),
                    out,
                    overflowed,
                    work,
                );
            }

            let tracks = TrackLayout::new(bounds, *axis, vlen, config);
            let base = work.rects.len();
            let start = work.indices.len();
            work.rects.resize(base + vlen, bounds);
            work.weights.clear();
            work.limits.clear();
            work.extents.resize(vlen, 0.);
            let mut central_idx = None;
            for (vi, (index, c)) in visible.enumerate() {
                work.indices.push(index);
                work.weights.push(c.weight);
                let b = child_measure(c.node);
                let mut limit = super::tracks::Limit::default();
                limit.include(b.axis_min(*axis), b.axis_max(*axis));
                work.limits.push(limit);
                if central_idx.is_none()
                    && allocation == RootAllocation::PreferCentral
                    && has_central(c.node)
                {
                    central_idx = Some(vi);
                }
            }
            let extents = &mut work.extents;
            let tracks_overflow = solve_track_extents(
                tracks.available,
                &work.weights,
                &work.limits,
                central_idx,
                config.overflow_policy,
                extents,
            );
            let infeasible = tracks_overflow || tracks.gaps_clipped;
            *overflowed |= infeasible;

            // Mirror order physically when axis == Horizontal and direction == Rtl.
            let rtl = *axis == Axis::Horizontal && direction == LayoutDirection::Rtl;
            let child_rects = &mut work.rects[base..];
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
                        index: work.indices[start + divider_index],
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

            for vi in 0..vlen {
                let child = &children[work.indices[start + vi]];
                let rect = work.rects[base + vi];
                solve_node(
                    tree,
                    policy,
                    config,
                    chrome,
                    child.node,
                    allocation,
                    rect,
                    rect.clamp_to(clip),
                    direction,
                    metrics,
                    frozen_grids,
                    memo,
                    child_pinned(child.node),
                    out,
                    overflowed,
                    work,
                )?;
            }
            work.rects.truncate(base);
            work.indices.truncate(start);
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
            work.grid(out, node_id, resolved);

            let cols = TrackLayout::new(bounds, Axis::Horizontal, resolved.columns, config);
            let rows = TrackLayout::new(bounds, Axis::Vertical, resolved.rows, config);

            let n = resolved.columns;
            let capacity = n.saturating_mul(resolved.rows);
            let total = n + resolved.rows;
            work.limits.clear();
            work.limits.resize(total, super::tracks::Limit::default());
            for (idx, id) in children.iter().take(capacity).enumerate() {
                let m = memo[id];
                if m.visible {
                    work.limits[idx % n].include(m.bounds.min_w, m.bounds.max_w);
                    work.limits[n + idx / n].include(m.bounds.min_h, m.bounds.max_h);
                }
            }
            work.weights.clear();
            for (w, count) in [(col_weights, n), (row_weights, resolved.rows)] {
                if w.len() == count {
                    work.weights.extend_from_slice(w);
                } else {
                    work.weights.resize(work.weights.len() + count, 1.);
                }
            }
            work.extents.resize(total, 0.);
            let (col_extents, row_extents) = work.extents.split_at_mut(n);
            let col_overflow = solve_track_extents(
                cols.available,
                &work.weights[..n],
                &work.limits[..n],
                None,
                config.overflow_policy,
                col_extents,
            );
            let row_overflow = solve_track_extents(
                rows.available,
                &work.weights[n..],
                &work.limits[n..],
                None,
                config.overflow_policy,
                row_extents,
            );

            let col_infeasible = col_overflow || cols.gaps_clipped;
            let row_infeasible = row_overflow || rows.gaps_clipped;
            *overflowed |= col_infeasible || row_infeasible;
            let base = work.rects.len();
            work.rects.resize(base + total, bounds);
            grid_track_rects(
                cols,
                col_extents,
                direction == LayoutDirection::Rtl,
                node_id,
                root_id,
                policy.allow_resizing && !col_infeasible,
                &mut out.splitters,
                &mut work.rects[base..base + n],
            )?;
            grid_track_rects(
                rows,
                row_extents,
                false,
                node_id,
                root_id,
                policy.allow_resizing && !row_infeasible,
                &mut out.splitters,
                &mut work.rects[base + n..],
            )?;

            let cell_bounds = |idx: usize, rects: &[LogicalRect]| {
                let row = rects[base + n + idx / resolved.columns];
                let col = rects[base + idx % resolved.columns];
                LogicalRect::from_min_max(
                    LogicalPoint::new(col.x(), row.y())?,
                    LogicalPoint::new(col.max().x(), row.max().y())?,
                )
            };
            let populated = if pinned_if_emptied {
                children
                    .iter()
                    .filter(|cid| memo.get(cid).is_some_and(|m| m.has_items))
                    .take(2)
                    .count()
            } else {
                0
            };
            let child_pinned = |id: NodeId| {
                pinned_if_emptied
                    && populated <= usize::from(memo.get(&id).is_some_and(|m| m.has_items))
            };
            for (idx, cid) in children.iter().take(capacity).enumerate() {
                if !tree.is_node_visible(*cid) {
                    continue;
                }
                let cell = cell_bounds(idx, &work.rects)?;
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
                    child_pinned(*cid),
                    out,
                    overflowed,
                    work,
                )?;
            }
            for idx in children.len()..capacity {
                if let Some(bounds) = cell_bounds(idx, &work.rects)?.intersect(clip) {
                    out.empty_grid_cells.push(SolvedGridEmptyCell {
                        root: root_id,
                        grid: node_id,
                        bounds,
                    });
                }
            }
            work.rects.truncate(base);
        }
    }
    Ok(())
}

pub(super) fn pane_overflows(slot: LogicalRect, sizing: PaneSizing) -> bool {
    slot.width() + 1e-6 < sizing.width().minimum()
        || slot.height() + 1e-6 < sizing.height().minimum()
}
