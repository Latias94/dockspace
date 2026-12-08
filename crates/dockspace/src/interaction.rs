//! Intent-driven drag sessions, 5-way drop-guide targeting with hysteresis, dwell-to-switch-tab,
//! and external data drag (`AnyDrag`) queries.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::error::DockError;
use crate::events::DockEffect;
#[cfg(feature = "multiview")]
use crate::geometry::PhysicalRect;
use crate::geometry::{DockSide, DropZone, LayoutDirection, LogicalPoint, LogicalRect};
use crate::ids::{FloatingId, ItemId, NodeId, RootId, SurfaceId, TabKey};
use crate::layout::{
    DropGuideCluster, GuideClusterScope, LayoutMetrics, SolvedOverlay, SurfaceLayout,
    TabGapIndicator, build_local_drop_guides, build_outer_root_guides, solve_surface,
};
#[cfg(feature = "multiview")]
use crate::multiview::{DesktopDragInput, ProvisionalTearOff, propose_tear_off_bounds};
use crate::policy::{DockPolicy, LayoutConfig};
#[cfg(feature = "multiview")]
use crate::tree::Surface;
use crate::tree::{NodeKind, WorkspaceTree};

/// What entity is being dragged in an internal docking gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DragSource {
    /// A bare frameless [`crate::DockNode::Pane`] (e.g. dragged via an application-rendered custom header).
    Pane(NodeId),
    /// A single direct tab (either an item or a nested layout tab).
    Tab {
        /// Owning `Tabs` container.
        tabs: NodeId,
        /// Direct tab key being dragged.
        key: TabKey,
    },
    /// An entire `Tabs` container (all of its tabs move together).
    Tabs(NodeId),
    /// A complete docking root (e.g. from a contained floating frame's title bar).
    Root(RootId),
    /// A contained floating presentation (drags the whole floating root; can dock into splits/tabs or keep floating).
    Floating(FloatingId),
}

/// Collects every [`ItemId`] owned by `source`.
pub(crate) fn collect_source_items(tree: &WorkspaceTree, source: DragSource) -> Vec<ItemId> {
    let mut items = Vec::new();
    match source {
        DragSource::Pane(node) | DragSource::Tabs(node) => {
            tree.collect_node_items(node, &mut items);
        }
        DragSource::Tab { key, .. } => match key {
            TabKey::Item(item) => items.push(item),
            TabKey::Layout(sub) => tree.collect_node_items(sub, &mut items),
        },
        DragSource::Root(rid) => {
            if let Some(root) = tree.roots.get(&rid) {
                tree.collect_node_items(root.node, &mut items);
            }
        }
        DragSource::Floating(fid) => {
            if let Some(fl) = tree
                .surfaces
                .values()
                .flat_map(|s| s.contained.iter())
                .find(|f| f.id == fid)
                && let Some(root) = tree.roots.get(&fl.root)
            {
                tree.collect_node_items(root.node, &mut items);
            }
        }
    }
    items
}

/// Returns whether policy permits floating or popping out every item inside `source`.
pub(crate) fn can_float_source(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    source: DragSource,
) -> bool {
    let items = collect_source_items(tree, source);
    !items.is_empty() && items.iter().all(|&item| policy.can_float_item(item))
}

/// Returns whether policy permits dragging every item inside `source`.
pub(crate) fn can_drag_source(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    source: DragSource,
) -> bool {
    let items = collect_source_items(tree, source);
    !items.is_empty() && items.iter().all(|&item| policy.can_drag_item(item))
}

/// Modifier flags relevant to live docking gestures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DragModifiers {
    /// When `true` (e.g. Shift held), suppresses all docking targets & guides so the drag stays floating.
    pub suppress_docking: bool,
    /// When `true`, dropping a `Tabs` group onto another `Tabs` center nests it as one layout tab rather than merging individual tabs.
    pub preserve_group_as_layout_tab: bool,
}

/// Host-reported tab-bar insertion slot when dragging over a native `TabBar`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TabDropSlot {
    /// Target surface hosting `tabs_node`.
    pub surface: SurfaceId,
    /// Target `Tabs` container.
    pub tabs_node: NodeId,
    /// Exact insertion index (`0..=tabs.len()`) computed by the host's native `TabBar`.
    pub index: usize,
    /// Optional inactive tab key currently hovered (drives dwell-to-activate-tab timer).
    pub hovered_tab: Option<TabKey>,
}

/// Per-event drag update supplied by the host.
#[derive(Clone, Debug, PartialEq)]
pub struct DragUpdate {
    /// Logical surface currently under the pointer (for single-window/local drags).
    pub surface: Option<SurfaceId>,
    /// Pointer coordinates in `surface`'s logical coordinate space.
    pub local_pos: Option<LogicalPoint>,
    /// Current logical bounds of `surface` (needed for accurate guide targeting).
    pub surface_bounds: Option<LogicalRect>,
    /// Current layout direction.
    pub direction: LayoutDirection,
    /// Optional tab-bar slot reported by a native host `TabBar`.
    pub tab_slot: Option<TabDropSlot>,
    /// Active drag modifiers (e.g. Shift-to-float).
    pub modifiers: DragModifiers,
    /// Host monotonic timestamp (used for dwell-to-activate-tab timers).
    pub now: Duration,
    /// Optional desktop-wide multiview observation (`feature = "multiview"`).
    #[cfg(feature = "multiview")]
    pub desktop: Option<DesktopDragInput>,
}

/// Resolved drop target for an active internal drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DragTarget {
    /// Insert into `tabs_node` at `index`.
    TabGap {
        /// Target surface.
        surface: SurfaceId,
        /// Target `Tabs` container.
        tabs_node: NodeId,
        /// Insertion index.
        index: usize,
    },
    /// Dock relative to a specific container node (`Center` merges, directional zones split).
    Node {
        /// Target surface.
        surface: SurfaceId,
        /// Target container node (`Tabs` or `Pane`).
        node: NodeId,
        /// Drop direction.
        zone: DropZone,
    },
    /// Split the outer edge of a docking root.
    RootEdge {
        /// Target surface.
        surface: SurfaceId,
        /// Target root.
        root: RootId,
        /// Outer edge side.
        side: DockSide,
    },
    /// Install into an empty surface (no main root).
    EmptySurface {
        /// Target surface.
        surface: SurfaceId,
    },
    /// Convert into or keep as a contained floating frame inside `surface`.
    ContainedFloat {
        /// Target surface.
        surface: SurfaceId,
        /// Proposed surface-local outer rectangle.
        bounds: LogicalRect,
    },
    /// Tear off into a dedicated OS pop-out window (`feature = "multiview"`).
    #[cfg(feature = "multiview")]
    NativeTearOff {
        /// Reserved pop-out surface identity.
        surface: SurfaceId,
        /// Proposed desktop physical outer rectangle.
        outer_bounds: PhysicalRect,
    },
}

/// Summary returned by [`crate::Dockspace::update_drag`].
#[derive(Clone, Debug, PartialEq)]
pub struct DragStatus {
    /// Current resolved drop target, if any.
    pub target: Option<DragTarget>,
    /// Next monotonic timer deadline (for dwell-to-activate-tab), if armed.
    pub next_timer: Option<Duration>,
    /// Platform/UI effects produced during this update (e.g. provisional tear-off window updates).
    pub effects: Vec<DockEffect>,
}

/// Semantic result of committing an active drag via [`crate::Dockspace::commit_drag`].
#[derive(Clone, Debug, PartialEq)]
pub enum DragCommitOutcome {
    /// Dragged payload moved or split into a docked location.
    Docked,
    /// Dragged payload floated inside a logical surface.
    Floated(FloatingId),
    /// Dragged payload popped out into a new OS surface.
    PoppedOut(SurfaceId),
    /// Drag ended with no valid target (original layout preserved).
    NoOp,
}

/// Semantic drop target computed for an external data drag (e.g., dragging a file from a tree).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExternalDropTarget {
    /// Target surface.
    pub surface: SurfaceId,
    /// Target container node (`Tabs` or `Pane`), if targeting a node.
    pub node: Option<NodeId>,
    /// Target root, if targeting a root outer edge.
    pub root: Option<RootId>,
    /// Drop direction (`Center` = open/insert inside container; directional = split).
    pub zone: DropZone,
    /// Specific tab insertion index when hovering a native `TabBar`.
    pub tab_index: Option<usize>,
}

/// Live preview state returned by [`crate::Dockspace::update_external_drag`].
#[derive(Clone, Debug, PartialEq)]
pub struct ExternalDragPreview {
    /// Current resolved semantic drop target, if any.
    pub target: Option<ExternalDropTarget>,
    /// Visual overlay ready to render on the hovered surface.
    pub overlay: SolvedOverlay,
    /// Next dwell timer deadline (if hovering an inactive tab to auto-switch).
    pub next_timer: Option<Duration>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DwellTimer {
    pub(crate) tabs_node: NodeId,
    pub(crate) tab: TabKey,
    pub(crate) deadline: Duration,
}

/// Internal state of an active internal drag session.
#[derive(Clone, Debug)]
pub(crate) struct ActiveDrag {
    pub(crate) source: DragSource,
    pub(crate) grab_offset: LogicalPoint,
    pub(crate) floating_size: (f64, f64),
    pub(crate) hovered_surface: Option<SurfaceId>,
    pub(crate) hovered_pos: Option<LogicalPoint>,
    pub(crate) direction: LayoutDirection,
    pub(crate) modifiers: DragModifiers,
    pub(crate) target: Option<DragTarget>,
    pub(crate) preview_rect: Option<LogicalRect>,
    pub(crate) active_guides: Vec<DropGuideCluster>,
    pub(crate) tab_gap: Option<TabGapIndicator>,
    pub(crate) dwell: Option<DwellTimer>,
    #[cfg(feature = "multiview")]
    pub(crate) provisional: Option<ProvisionalTearOff>,
}

/// Internal state of an active external data drag (`AnyDrag`).
#[derive(Clone, Debug)]
pub(crate) struct ExternalDragState {
    pub(crate) surface: SurfaceId,
    pub(crate) target: Option<ExternalDropTarget>,
    pub(crate) overlay: SolvedOverlay,
    pub(crate) dwell: Option<DwellTimer>,
}

/// Resolves hovered drop-guide clusters, active drop target, preview rect, and tab-gap indicator for `point` on `surface`.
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
) -> (
    Option<DragTarget>,
    Option<LogicalRect>,
    Vec<DropGuideCluster>,
    Option<TabGapIndicator>,
) {
    if !allow_docking || policy.locked || !policy.allow_docking {
        return (None, None, Vec::new(), None);
    }

    // 1. Explicit native TabBar drop slot wins immediately (allows exact tab reorder / tab-bar merge).
    if let Some(slot) = tab_slot
        && slot.surface == layout.surface
        && let Some(tabs) = layout.all_tabs().find(|t| t.node == slot.tabs_node)
        && !is_self_drop_node(tree, excluded_source, tabs.node)
        && let Some(header_bounds) = tabs.header_bounds
    {
        return (
            Some(DragTarget::TabGap {
                surface: layout.surface,
                tabs_node: tabs.node,
                index: slot.index,
            }),
            Some(header_bounds),
            Vec::new(),
            Some(TabGapIndicator {
                tabs_node: tabs.node,
                index: slot.index,
                header_bounds,
            }),
        );
    }

    // 2. Find topmost hovered leaf container respecting Z-order: contained floats (front-to-back) -> main -> edge docks.
    let hovered_container = find_topmost_drop_container(tree, layout, point, excluded_source);

    let mut clusters = Vec::new();
    let mut best_target: Option<DragTarget> = None;
    let mut best_preview: Option<LogicalRect> = None;

    // Build local 5-way cluster on the hovered container.
    if let Some((root_id, node_id, node_bounds, allow_center)) = hovered_container {
        let mut local = build_local_drop_guides(
            node_id,
            root_id,
            node_bounds,
            config,
            layout.direction,
            true,
            allow_center,
        );
        // Check guide button hit (with hysteresis for previous button).
        for btn in &mut local.buttons {
            if !btn.enabled {
                continue;
            }
            let was_active = matches!(
                previous_target,
                Some(DragTarget::Node { node, zone, .. }) if node == node_id && zone == btn.zone
            );
            let hit = if was_active {
                btn.bounds.distance_to_point(point) <= config.guide_hysteresis
            } else {
                btn.bounds.contains(point)
            };
            if hit && best_target.is_none() {
                btn.active = true;
                best_target = Some(DragTarget::Node {
                    surface: layout.surface,
                    node: node_id,
                    zone: btn.zone,
                });
                best_preview = Some(btn.preview_bounds);
            }
        }
        clusters.push(local);

        // Also build outer 4-way root-edge cluster for the main root when hovering over main area.
        if let Some(surface) = tree.surfaces.get(&layout.surface)
            && surface.main_root == Some(root_id)
            && !is_self_drop_root(tree, excluded_source, root_id)
        {
            let mut outer = build_outer_root_guides(
                root_id,
                layout.main_bounds,
                config,
                layout.direction,
                true,
            );
            for btn in &mut outer.buttons {
                if !btn.enabled {
                    continue;
                }
                let Some(side) = btn.zone.side() else {
                    continue;
                };
                let was_active = matches!(
                    previous_target,
                    Some(DragTarget::RootEdge { root, side: ps, .. }) if root == root_id && ps == side
                );
                let hit = if was_active {
                    btn.bounds.distance_to_point(point) <= config.guide_hysteresis
                } else {
                    btn.bounds.contains(point)
                };
                if hit {
                    // Clear any local button active flag if outer edge wins.
                    for c in &mut clusters {
                        for b in &mut c.buttons {
                            b.active = false;
                        }
                    }
                    btn.active = true;
                    best_target = Some(DragTarget::RootEdge {
                        surface: layout.surface,
                        root: root_id,
                        side,
                    });
                    best_preview = Some(btn.preview_bounds);
                }
            }
            clusters.push(outer);
        }

        // If no explicit guide button is hovered, apply gentle magnetic edge/center targeting
        // when pointer is directly over the container (gives instant intuitive feedback like Dear ImGui / Zed!).
        if best_target.is_none() && node_bounds.contains(point) {
            let zone = magnetic_zone(
                node_bounds,
                point,
                layout.direction,
                config.edge_drop_fraction,
                allow_center,
            );
            if let Some(z) = zone
                && let Some(first_cluster) = clusters.first_mut()
            {
                for btn in &mut first_cluster.buttons {
                    if btn.zone == z && btn.enabled {
                        btn.active = true;
                        best_target = Some(DragTarget::Node {
                            surface: layout.surface,
                            node: node_id,
                            zone: z,
                        });
                        best_preview = Some(btn.preview_bounds);
                        break;
                    }
                }
            }
        }
    } else if layout.main.is_none() && layout.main_bounds.contains(point) {
        // Empty surface: offer center drop across the entire surface.
        best_target = Some(DragTarget::EmptySurface {
            surface: layout.surface,
        });
        best_preview = Some(layout.main_bounds);
        clusters.push(DropGuideCluster {
            scope: GuideClusterScope::EmptySurface(layout.surface),
            root: None,
            buttons: vec![crate::layout::DropGuideButton {
                zone: DropZone::Center,
                bounds: LogicalRect::new(
                    layout.main_bounds.center().x() - config.guide_button_extent * 0.5,
                    layout.main_bounds.center().y() - config.guide_button_extent * 0.5,
                    config.guide_button_extent,
                    config.guide_button_extent,
                )
                .unwrap_or(layout.main_bounds),
                preview_bounds: layout.main_bounds,
                active: true,
                enabled: true,
            }],
        });
    }

    (best_target, best_preview, clusters, None)
}

fn find_topmost_drop_container(
    tree: &WorkspaceTree,
    layout: &SurfaceLayout,
    point: LogicalPoint,
    excluded: Option<DragSource>,
) -> Option<(RootId, NodeId, LogicalRect, bool)> {
    // 1. Check contained floating roots from frontmost to backmost.
    // A non-source floating window's outer/clip bounds (including its titlebar & borders)
    // occlude all underlying floating windows and main panes — never fall through.
    for fl in layout.contained.iter().rev() {
        if !fl.clip_bounds.contains(point) {
            continue;
        }
        if is_self_drop_root(tree, excluded, fl.root) {
            continue;
        }
        return find_leaf_in_tree(tree, &fl.tree, point, excluded);
    }
    // 2. Check main tree.
    if let Some(main) = &layout.main
        && let Some(found) = find_leaf_in_tree(tree, main, point, excluded)
    {
        return Some(found);
    }
    // 3. Check open edge docks.
    for dock in &layout.edge_docks {
        if dock.open
            && dock.bounds.contains(point)
            && let Some(dt) = &dock.tree
            && let Some(found) = find_leaf_in_tree(tree, dt, point, excluded)
        {
            return Some(found);
        }
    }
    None
}

fn find_leaf_in_tree(
    tree: &WorkspaceTree,
    solved: &crate::layout::SolvedTree,
    point: LogicalPoint,
    excluded: Option<DragSource>,
) -> Option<(RootId, NodeId, LogicalRect, bool)> {
    // Collect every candidate visible container (`Tabs` or bare `Pane`) containing `point`,
    // then choose the deepest one in the ownership tree (so a bare `Pane` inside an active
    // `TabKey::Layout` wins over its enclosing outer `Tabs`!).
    let mut candidates: Vec<(RootId, NodeId, LogicalRect, bool)> = Vec::new();
    for tabs in &solved.tabs {
        if tabs.bounds.contains(point) && !is_self_drop_node(tree, excluded, tabs.node) {
            let allow_center = !is_sole_tab_self_center(tree, excluded, tabs.node);
            candidates.push((tabs.root, tabs.node, tabs.bounds, allow_center));
        }
    }
    for pane in &solved.panes {
        if pane.tabs_node.is_none()
            && pane.layout_bounds.contains(point)
            && !is_self_drop_node(tree, excluded, pane.node)
        {
            candidates.push((pane.root, pane.node, pane.layout_bounds, true));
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
    candidates.pop()
}

fn is_self_drop_root(tree: &WorkspaceTree, excluded: Option<DragSource>, root_id: RootId) -> bool {
    match excluded {
        Some(DragSource::Root(r)) => r == root_id,
        Some(DragSource::Floating(fid)) => tree
            .surfaces
            .values()
            .flat_map(|s| s.contained.iter())
            .find(|f| f.id == fid)
            .is_some_and(|f| f.root == root_id),
        _ => false,
    }
}

fn is_self_drop_node(tree: &WorkspaceTree, excluded: Option<DragSource>, target: NodeId) -> bool {
    match excluded {
        None => false,
        Some(DragSource::Pane(src) | DragSource::Tabs(src)) => tree.node_contains_node(src, target),
        Some(DragSource::Tab { key, .. }) => match key {
            TabKey::Item(_) => false,
            TabKey::Layout(sub) => tree.node_contains_node(sub, target),
        },
        Some(DragSource::Root(rid)) => tree.root_contains_node(rid, target),
        Some(DragSource::Floating(fid)) => tree
            .surfaces
            .values()
            .flat_map(|s| s.contained.iter())
            .find(|f| f.id == fid)
            .is_some_and(|f| tree.root_contains_node(f.root, target)),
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
    allow_center: bool,
) -> Option<DropZone> {
    let f = edge_fraction.clamp(0.05, 0.45);
    let w = bounds.width();
    let h = bounds.height();
    if w <= 1e-3 || h <= 1e-3 {
        return None;
    }
    let rx = (point.x() - bounds.x()) / w;
    let ry = (point.y() - bounds.y()) / h;

    if rx < f {
        Some(DockSide::Left.physical(direction).as_drop_zone())
    } else if rx > 1.0 - f {
        Some(DockSide::Right.physical(direction).as_drop_zone())
    } else if ry < f {
        Some(DropZone::Top)
    } else if ry > 1.0 - f {
        Some(DropZone::Bottom)
    } else if allow_center {
        Some(DropZone::Center)
    } else {
        None
    }
}

/// Updates dwell timer when hovering over an inactive tab during drag / external drag.
pub(crate) fn update_dwell_timer(
    tree: &WorkspaceTree,
    config: &LayoutConfig,
    current: &mut Option<DwellTimer>,
    tab_slot: Option<TabDropSlot>,
    now: Duration,
) -> Option<Duration> {
    if let Some(slot) = tab_slot
        && let Some(hovered_key) = slot.hovered_tab
        && let Some(NodeKind::Tabs {
            children, selected, ..
        }) = tree.nodes.get(&slot.tabs_node).map(|n| &n.kind)
    {
        let already_selected = children
            .get(*selected)
            .is_some_and(|e| e.key == hovered_key);
        if !already_selected && tree.is_tab_key_visible(hovered_key) {
            match current {
                Some(existing)
                    if existing.tabs_node == slot.tabs_node && existing.tab == hovered_key =>
                {
                    return Some(existing.deadline);
                }
                _ => {
                    let deadline = now.saturating_add(config.hover_tab_dwell);
                    *current = Some(DwellTimer {
                        tabs_node: slot.tabs_node,
                        tab: hovered_key,
                        deadline,
                    });
                    return Some(deadline);
                }
            }
        }
    }
    *current = None;
    None
}

/// Updates an active internal drag with new pointer / desktop observations, producing updated target,
/// guides, preview rect, dwell deadline, and multiview effects.
#[allow(clippy::too_many_arguments)]
pub(crate) fn step_active_drag(
    tree: &mut WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    drag: &mut ActiveDrag,
    update: &DragUpdate,
    metrics: &dyn LayoutMetrics,
) -> Result<DragStatus, DockError> {
    drag.direction = update.direction;
    drag.modifiers = update.modifiers;
    #[cfg_attr(not(feature = "multiview"), allow(unused_mut))]
    let mut effects = Vec::new();
    let empty_frozen = BTreeMap::new();
    let float_allowed = can_float_source(tree, policy, drag.source);

    // 1. Desktop-wide multiview path (live OS tear-off & cross-window docking).
    // When a desktop observation is provided, it is authoritative for hovered surface & occlusion
    // (never fall through to potentially occluded local coordinates when `over_foreign_window` is true).
    #[cfg(feature = "multiview")]
    if let Some(desktop) = &update.desktop {
        let hovered_surface = if desktop.over_foreign_window {
            None
        } else {
            desktop.hovered_surface
        };

        if let Some(target_surface) = hovered_surface
            && let Some(local_pos) = desktop.hovered_local_pos
            && let Some(vp) = desktop.viewport(target_surface)
        {
            let effective_slot = update
                .tab_slot
                .filter(|slot| slot.surface == target_surface);
            let next_timer =
                update_dwell_timer(tree, config, &mut drag.dwell, effective_slot, update.now);

            // Hide provisional tear-off preview while over a host window!
            if let Some(prov) = drag.provisional.as_mut()
                && prov.visible
            {
                prov.visible = false;
                effects.push(DockEffect::SetSurfaceVisible {
                    surface: prov.surface,
                    visible: false,
                });
            }

            drag.hovered_surface = Some(target_surface);
            drag.hovered_pos = Some(local_pos);
            let layout = solve_surface(
                tree,
                policy,
                config,
                target_surface,
                vp.logical_bounds,
                update.direction,
                metrics,
                &empty_frozen,
            )?;
            let (target, preview, guides, tab_gap) = resolve_surface_drop(
                tree,
                policy,
                config,
                &layout,
                local_pos,
                effective_slot,
                drag.target,
                Some(drag.source),
                !update.modifiers.suppress_docking,
            );
            if target.is_some() {
                drag.target = target;
                drag.preview_rect = preview;
                drag.active_guides = guides;
                drag.tab_gap = tab_gap;
            } else if policy.allow_contained_floating && !policy.locked && float_allowed {
                let float_rect = compute_contained_float_rect(
                    local_pos,
                    drag.grab_offset,
                    drag.floating_size,
                    vp.logical_bounds,
                    config,
                );
                drag.target = Some(DragTarget::ContainedFloat {
                    surface: target_surface,
                    bounds: float_rect,
                });
                drag.preview_rect = Some(float_rect);
                drag.active_guides = guides;
                drag.tab_gap = None;
            } else {
                drag.target = None;
                drag.preview_rect = None;
                drag.active_guides = guides;
                drag.tab_gap = None;
            }
            return Ok(DragStatus {
                target: drag.target,
                next_timer,
                effects,
            });
        }

        // Not over any unoccluded host surface: either live OS tear-off or empty target.
        drag.dwell = None;
        drag.hovered_surface = None;
        drag.hovered_pos = None;
        drag.active_guides.clear();
        drag.tab_gap = None;
        drag.preview_rect = None;

        if policy.allow_multiview && !policy.locked && float_allowed {
            let proposed = propose_tear_off_bounds(
                desktop.cursor,
                drag.floating_size,
                desktop.target_monitor(),
            );
            let prov_surface = if let Some(prov) = drag.provisional.as_mut() {
                prov.outer_bounds = proposed;
                if !prov.visible {
                    prov.visible = true;
                    effects.push(DockEffect::SetSurfaceVisible {
                        surface: prov.surface,
                        visible: true,
                    });
                }
                effects.push(DockEffect::MoveSurface {
                    surface: prov.surface,
                    bounds: proposed,
                });
                prov.surface
            } else {
                let sid = tree.alloc_surface_id();
                tree.surfaces.insert(
                    sid,
                    Surface {
                        id: sid,
                        kind: crate::model::SurfaceKind::Provisional,
                        main_root: None,
                        edge_docks: BTreeMap::new(),
                        contained: Vec::new(),
                        zoomed: None,
                        viewport_hint: Some(proposed),
                    },
                );
                drag.provisional = Some(ProvisionalTearOff {
                    surface: sid,
                    outer_bounds: proposed,
                    created: true,
                    visible: true,
                });
                effects.push(DockEffect::CreateProvisionalSurface {
                    surface: sid,
                    bounds: proposed,
                    title: None,
                });
                effects.push(DockEffect::SetSurfacePassthrough {
                    surface: sid,
                    passthrough: true,
                });
                sid
            };
            drag.target = Some(DragTarget::NativeTearOff {
                surface: prov_surface,
                outer_bounds: proposed,
            });
        } else {
            if let Some(prov) = drag.provisional.as_mut()
                && prov.visible
            {
                prov.visible = false;
                effects.push(DockEffect::SetSurfaceVisible {
                    surface: prov.surface,
                    visible: false,
                });
            }
            drag.target = None;
        }
        return Ok(DragStatus {
            target: drag.target,
            next_timer: None,
            effects,
        });
    }

    // 2. Single-window / logical surface drag path.
    let effective_slot = update
        .tab_slot
        .filter(|slot| Some(slot.surface) == update.surface);
    let next_timer = update_dwell_timer(tree, config, &mut drag.dwell, effective_slot, update.now);

    if let (Some(surface_id), Some(local_pos), Some(surface_bounds)) =
        (update.surface, update.local_pos, update.surface_bounds)
    {
        drag.hovered_surface = Some(surface_id);
        drag.hovered_pos = Some(local_pos);
        let layout = solve_surface(
            tree,
            policy,
            config,
            surface_id,
            surface_bounds,
            update.direction,
            metrics,
            &empty_frozen,
        )?;
        let (target, preview, guides, tab_gap) = resolve_surface_drop(
            tree,
            policy,
            config,
            &layout,
            local_pos,
            effective_slot,
            drag.target,
            Some(drag.source),
            !update.modifiers.suppress_docking,
        );
        if target.is_some() {
            drag.target = target;
            drag.preview_rect = preview;
            drag.active_guides = guides;
            drag.tab_gap = tab_gap;
        } else if policy.allow_contained_floating && !policy.locked && float_allowed {
            let float_rect = compute_contained_float_rect(
                local_pos,
                drag.grab_offset,
                drag.floating_size,
                surface_bounds,
                config,
            );
            drag.target = Some(DragTarget::ContainedFloat {
                surface: surface_id,
                bounds: float_rect,
            });
            drag.preview_rect = Some(float_rect);
            drag.active_guides = guides;
            drag.tab_gap = None;
        } else {
            drag.target = None;
            drag.preview_rect = None;
            drag.active_guides = guides;
            drag.tab_gap = None;
        }
    } else {
        drag.hovered_surface = None;
        drag.hovered_pos = None;
        drag.target = None;
        drag.preview_rect = None;
        drag.active_guides.clear();
        drag.tab_gap = None;
    }

    Ok(DragStatus {
        target: drag.target,
        next_timer,
        effects,
    })
}

fn compute_contained_float_rect(
    cursor: LogicalPoint,
    grab_offset: LogicalPoint,
    size: (f64, f64),
    surface_bounds: LogicalRect,
    config: &LayoutConfig,
) -> LogicalRect {
    let w = size.0.max(config.minimum_floating_size.width());
    let h = size.1.max(config.minimum_floating_size.height());
    let x = (cursor.x() - grab_offset.x()).clamp(
        surface_bounds.x() - w + 48.0,
        (surface_bounds.max().x() - 48.0).max(surface_bounds.x()),
    );
    let y = (cursor.y() - grab_offset.y()).clamp(
        surface_bounds.y(),
        (surface_bounds.max().y() - config.floating_title_height).max(surface_bounds.y()),
    );
    LogicalRect::new(x, y, w, h).unwrap_or(surface_bounds)
}

/// Converts an internal [`DragTarget`] from an external drag query into [`ExternalDropTarget`].
pub(crate) fn to_external_target(target: DragTarget) -> Option<ExternalDropTarget> {
    match target {
        DragTarget::TabGap {
            surface,
            tabs_node,
            index,
        } => Some(ExternalDropTarget {
            surface,
            node: Some(tabs_node),
            root: None,
            zone: DropZone::Center,
            tab_index: Some(index),
        }),
        DragTarget::Node {
            surface,
            node,
            zone,
        } => Some(ExternalDropTarget {
            surface,
            node: Some(node),
            root: None,
            zone,
            tab_index: None,
        }),
        DragTarget::RootEdge {
            surface,
            root,
            side,
        } => Some(ExternalDropTarget {
            surface,
            node: None,
            root: Some(root),
            zone: side.as_drop_zone(),
            tab_index: None,
        }),
        DragTarget::EmptySurface { surface } => Some(ExternalDropTarget {
            surface,
            node: None,
            root: None,
            zone: DropZone::Center,
            tab_index: None,
        }),
        DragTarget::ContainedFloat { .. } => None,
        #[cfg(feature = "multiview")]
        DragTarget::NativeTearOff { .. } => None,
    }
}
