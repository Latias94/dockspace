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
    TabGapIndicator, build_local_drop_guides, build_outer_root_guides, outer_root_guide_band,
    solve_surface,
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
    pub(crate) modifiers: DragModifiers,
    pub(crate) target: Option<DragTarget>,
    pub(crate) preview_rect: Option<LogicalRect>,
    pub(crate) active_guides: Vec<DropGuideCluster>,
    pub(crate) tab_gap: Option<TabGapIndicator>,
    pub(crate) dwell: Option<DwellTimer>,
    #[cfg(feature = "multiview")]
    pub(crate) provisional: Option<ProvisionalTearOff>,
}

impl ActiveDrag {
    pub(crate) fn clear_target(&mut self) {
        self.hovered_surface = None;
        self.target = None;
        self.preview_rect = None;
        self.active_guides.clear();
        self.tab_gap = None;
        self.dwell = None;
    }

    #[cfg(feature = "multiview")]
    pub(crate) fn hide_provisional(&mut self, effects: &mut Vec<DockEffect>) {
        if let Some(preview) = &mut self.provisional
            && preview.visible
        {
            preview.visible = false;
            effects.push(DockEffect::SetSurfaceVisible {
                surface: preview.surface,
                visible: false,
            });
        }
    }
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
        && (matches!(excluded_source, Some(DragSource::Tab { tabs: node, .. }) if node == tabs.node)
            || (can_drop_at_center(tree, policy, tabs.node)
                && can_dock_source_onto_node(tree, policy, excluded_source, tabs.node)))
        && let Some(header_bounds) = tabs.header_bounds
    {
        return (
            Some(DragTarget::TabGap {
                surface: layout.surface,
                tabs_node: tabs.node,
                index: slot.index,
            }),
            None,
            Vec::new(),
            Some(TabGapIndicator {
                tabs_node: tabs.node,
                index: slot.index,
                header_bounds,
            }),
        );
    }

    // 2. Find topmost hovered leaf container respecting Z-order: contained floats (front-to-back) -> main -> edge docks.
    let hovered_container =
        find_topmost_drop_container(tree, policy, layout, point, excluded_source);

    let mut clusters = Vec::new();
    let mut best_target: Option<DragTarget> = None;
    let mut best_preview: Option<LogicalRect> = None;

    // Build local 5-way cluster on the hovered container, disjoint from any outer root pills.
    if let Some((root_id, node_id, node_bounds, allow_center)) = hovered_container {
        let allow_affinity = can_dock_source_onto_node(tree, policy, excluded_source, node_id);
        let allow_local_center = allow_affinity && allow_center;
        let allow_local_split = allow_affinity && can_split_node(tree, policy, node_id);
        let has_outer = tree
            .surfaces
            .get(&layout.surface)
            .is_some_and(|surface| surface.main_root == Some(root_id))
            && !is_self_drop_root(tree, excluded_source, root_id)
            && policy.allow_split
            && can_dock_source_onto_root(tree, policy, excluded_source, root_id);
        let outer_clearance =
            has_outer.then(|| (layout.main_bounds, outer_root_guide_band(config)));
        let local_cluster_idx = if allow_local_center || allow_local_split {
            let local = build_local_drop_guides(
                node_id,
                root_id,
                node_bounds,
                layout.bounds,
                outer_clearance,
                config,
                layout.direction,
                allow_local_split,
                allow_local_center,
            );
            clusters.push(local);
            Some(0usize)
        } else {
            None
        };

        if has_outer {
            clusters.push(build_outer_root_guides(
                root_id,
                layout.main_bounds,
                config,
                layout.direction,
                true,
            ));
        }

        // Pass 1: Direct hit across all buttons takes strict priority over radial/hysteresis zones.
        // Outer root pills sit cleanly outside the local compass band; check outer then local.
        let mut matched: Option<(usize, usize)> = None;
        for (ci, cluster) in clusters.iter().enumerate().rev() {
            for (bi, btn) in cluster.buttons.iter().enumerate() {
                if btn.enabled && btn.bounds.contains(point) {
                    matched = Some((ci, bi));
                    break;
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
            && let Some(local_ci) = local_cluster_idx
            && let Some(bi) = hit_local_compass_polar(&clusters[local_ci], point)
        {
            matched = Some((local_ci, bi));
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
            && node_bounds.contains(point)
            && (allow_local_center || allow_local_split)
        {
            let zone = magnetic_zone(
                node_bounds,
                point,
                layout.direction,
                config.edge_drop_fraction,
                allow_local_split,
                allow_local_center,
            );
            if let Some(z) = zone {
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
                physical_side: None,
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
    policy: &DockPolicy,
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
        return find_leaf_in_tree(tree, policy, &fl.tree, point, excluded);
    }
    // 2. Check main tree.
    if let Some(main) = &layout.main
        && let Some(found) = find_leaf_in_tree(tree, policy, main, point, excluded)
    {
        return Some(found);
    }
    // 3. Check open edge docks.
    for dock in &layout.edge_docks {
        if dock.open
            && dock.bounds.contains(point)
            && let Some(dt) = &dock.tree
            && let Some(found) = find_leaf_in_tree(tree, policy, dt, point, excluded)
        {
            return Some(found);
        }
    }
    None
}

fn find_leaf_in_tree(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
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
            let allow_center = can_drop_at_center(tree, policy, tabs.node)
                && !is_sole_tab_self_center(tree, excluded, tabs.node);
            candidates.push((tabs.root, tabs.node, tabs.bounds, allow_center));
        }
    }
    for pane in &solved.panes {
        if pane.tabs_node.is_none()
            && pane.layout_bounds.contains(point)
            && !is_self_drop_node(tree, excluded, pane.node)
        {
            candidates.push((
                pane.root,
                pane.node,
                pane.layout_bounds,
                policy.can_drop_at_item_center(pane.item),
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
    candidates.pop()
}

fn active_node_item(tree: &WorkspaceTree, node: NodeId) -> Option<ItemId> {
    match tree.nodes.get(&node).map(|n| &n.kind) {
        Some(NodeKind::Pane { item }) => Some(*item),
        Some(NodeKind::Tabs {
            children, selected, ..
        }) => children
            .get(*selected)
            .filter(|entry| tree.is_tab_key_visible(entry.key))
            .or_else(|| {
                children
                    .iter()
                    .find(|entry| tree.is_tab_key_visible(entry.key))
            })
            .and_then(|entry| entry.key.item()),
        _ => None,
    }
}

pub(crate) fn can_drop_at_center(tree: &WorkspaceTree, policy: &DockPolicy, node: NodeId) -> bool {
    if !policy.allow_tab_merge {
        return false;
    }
    if matches!(
        tree.nodes.get(&node).map(|n| &n.kind),
        Some(NodeKind::Tabs { central: true, .. })
    ) && !policy.allow_central_center_drop
    {
        return false;
    }
    active_node_item(tree, node).is_none_or(|item| policy.can_drop_at_item_center(item))
}

pub(crate) fn can_split_node(tree: &WorkspaceTree, policy: &DockPolicy, node: NodeId) -> bool {
    if !policy.allow_split {
        return false;
    }
    active_node_item(tree, node).is_none_or(|item| policy.can_split_item(item))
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
    let source_items = collect_source_items(tree, source);
    let mut target_items = Vec::new();
    tree.collect_node_items(target_node, &mut target_items);
    policy.can_dock_item_groups(&source_items, &target_items)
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
    let source_items = collect_source_items(tree, source);
    let mut target_items = Vec::new();
    tree.collect_node_items(root.node, &mut target_items);
    policy.can_dock_item_groups(&source_items, &target_items)
}

fn hit_local_compass_polar(cluster: &DropGuideCluster, point: LogicalPoint) -> Option<usize> {
    if cluster.buttons.len() < 2 {
        return None;
    }
    let (center_idx, center_btn) = cluster
        .buttons
        .iter()
        .enumerate()
        .find(|(_, btn)| btn.zone == DropZone::Center)?;
    let center = center_btn.bounds.center();
    let btn_ext = center_btn.bounds.width().max(center_btn.bounds.height());
    if btn_ext <= 1e-3 {
        return None;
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
        return None;
    }
    let dx = point.x() - center.x();
    let dy = point.y() - center.y();
    let dist2 = dx * dx + dy * dy;
    let r_center = btn_ext * 0.72;
    let r_outer = max_arm_dist + btn_ext * 0.52;
    if dist2 < r_center * r_center {
        return center_btn.enabled.then_some(center_idx);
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
        return cluster
            .buttons
            .iter()
            .enumerate()
            .find(|(_, btn)| btn.enabled && btn.physical_side == Some(side))
            .map(|(bi, _)| bi);
    }
    None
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
    allow_split: bool,
    allow_center: bool,
) -> Option<DropZone> {
    let f = edge_fraction.clamp(0.05, 0.45);
    let w = bounds.width();
    let h = bounds.height();
    if w <= 1e-3 || h <= 1e-3 {
        return None;
    }
    if !allow_split {
        return allow_center.then_some(DropZone::Center);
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
pub(crate) fn step_active_drag(
    tree: &mut WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    drag: &mut ActiveDrag,
    update: &DragUpdate,
    metrics: &dyn LayoutMetrics,
) -> Result<DragStatus, DockError> {
    let local = update
        .surface
        .zip(update.local_pos)
        .zip(update.surface_bounds)
        .map(|((surface, point), bounds)| (surface, point, bounds));
    #[cfg(feature = "multiview")]
    let local = if let Some(desktop) = &update.desktop {
        // Desktop sampling takes precedence over potentially occluded local coordinates.
        let hovered = desktop
            .hovered_surface
            .zip(desktop.hovered_local_pos)
            .filter(|_| !desktop.over_foreign_window)
            .and_then(|(surface, point)| {
                Some((surface, point, desktop.viewport(surface)?.logical_bounds))
            });
        if hovered.is_none() {
            if desktop.over_own_chrome {
                // Pointer is over the app's own titlebar/toolbar/status bar: clear preview
                // and suppress tear-off so releasing over host chrome cancels cleanly.
                let mut effects = Vec::new();
                drag.clear_target();
                drag.hide_provisional(&mut effects);
                return Ok(DragStatus {
                    target: None,
                    next_timer: None,
                    effects,
                });
            }
            return step_desktop_tear_off(tree, policy, drag, desktop);
        }
        hovered
    } else {
        local
    };

    #[cfg_attr(not(feature = "multiview"), allow(unused_mut))]
    let mut effects = Vec::new();
    let next_timer = if let Some((surface, point, bounds)) = local {
        tree.persistent_surface(surface)?;
        let layout = solve_surface(
            tree,
            policy,
            config,
            surface,
            bounds,
            update.direction,
            metrics,
            &BTreeMap::new(),
        )?;
        let slot = update.tab_slot.filter(|slot| {
            slot.surface == surface && layout.all_tabs().any(|tabs| tabs.node == slot.tabs_node)
        });
        let (mut target, mut preview, guides, tab_gap) = resolve_surface_drop(
            tree,
            policy,
            config,
            &layout,
            point,
            slot,
            drag.target,
            Some(drag.source),
            !update.modifiers.suppress_docking,
        );
        if target.is_none()
            && policy.allow_contained_floating
            && can_float_source(tree, policy, drag.source)
        {
            let bounds = compute_contained_float_rect(
                point,
                drag.grab_offset,
                drag.floating_size,
                bounds,
                config,
            );
            target = Some(DragTarget::ContainedFloat { surface, bounds });
            preview = Some(bounds);
        }
        drag.hovered_surface = Some(surface);
        drag.target = target;
        drag.preview_rect = preview;
        drag.active_guides = guides;
        drag.tab_gap = tab_gap;
        update_dwell_timer(tree, config, &mut drag.dwell, slot, update.now)
    } else {
        drag.clear_target();
        None
    };
    // Hide the desktop preview when hovering a host surface or falling back to local sampling.
    #[cfg(feature = "multiview")]
    drag.hide_provisional(&mut effects);
    Ok(DragStatus {
        target: drag.target,
        next_timer,
        effects,
    })
}

#[cfg(feature = "multiview")]
fn step_desktop_tear_off(
    tree: &mut WorkspaceTree,
    policy: &DockPolicy,
    drag: &mut ActiveDrag,
    desktop: &DesktopDragInput,
) -> Result<DragStatus, DockError> {
    let mut effects = Vec::new();
    if policy.allow_multiview && can_float_source(tree, policy, drag.source) {
        let monitor = desktop.target_monitor();
        let bounds = propose_tear_off_bounds(desktop.cursor, drag.floating_size, monitor);
        let placement = monitor.map_or_else(
            || crate::model::ViewportPlacement::physical(bounds),
            |m| {
                let is_logical = (m.desktop_unit_scale.get() - 1.0).abs() < 1e-6
                    && (m.scale_factor.get() - 1.0).abs() > 1e-6;
                let space = if is_logical {
                    crate::model::ViewportCoordinateSpace::Logical
                } else {
                    crate::model::ViewportCoordinateSpace::Physical
                };
                crate::model::ViewportPlacement {
                    bounds,
                    coordinate_space: space,
                    scale_factor: m.scale_factor.get(),
                    state: crate::model::ViewportWindowState::Normal,
                }
            },
        );
        let surface = if let Some(preview) = &mut drag.provisional {
            preview.outer_bounds = bounds;
            if let Some(surf) = tree.surfaces.get_mut(&preview.surface) {
                surf.viewport_placement = Some(placement);
            }
            if !preview.visible {
                preview.visible = true;
                effects.push(DockEffect::SetSurfaceVisible {
                    surface: preview.surface,
                    visible: true,
                });
            }
            effects.push(DockEffect::MoveSurface {
                surface: preview.surface,
                bounds,
            });
            preview.surface
        } else {
            let surface = tree.alloc_surface_id()?;
            tree.surfaces.insert(
                surface,
                Surface {
                    id: surface,
                    kind: crate::model::SurfaceKind::Provisional,
                    main_root: None,
                    edge_docks: BTreeMap::new(),
                    contained: Vec::new(),
                    zoomed: None,
                    viewport_placement: Some(placement),
                },
            );
            drag.provisional = Some(ProvisionalTearOff {
                surface,
                outer_bounds: bounds,
                created: true,
                visible: true,
            });
            effects.push(DockEffect::CreateProvisionalSurface {
                surface,
                bounds,
                title: None,
            });
            effects.push(DockEffect::SetSurfacePassthrough {
                surface,
                passthrough: true,
            });
            surface
        };
        drag.clear_target();
        drag.target = Some(DragTarget::NativeTearOff {
            surface,
            outer_bounds: bounds,
        });
    } else {
        drag.clear_target();
        drag.hide_provisional(&mut effects);
    }
    Ok(DragStatus {
        target: drag.target,
        next_timer: None,
        effects,
    })
}

/// Clamps a contained floating frame rectangle so its draggable titlebar remains reachable inside
/// `surface_bounds` (leaving room past right-side titlebar action controls on the left edge, and
/// keeping at least `min(48 px, surface_width * 0.5)` visible on the right edge).
pub(crate) fn clamp_floating_bounds(
    bounds: LogicalRect,
    surface_bounds: LogicalRect,
    title_height: f64,
) -> LogicalRect {
    let w = bounds.width();
    let h = bounds.height();
    let right_grab = 48.0_f64.min((surface_bounds.width() * 0.5).max(16.0));
    let left_grab = 112.0_f64
        .min(w)
        .min((surface_bounds.width() * 0.6).max(right_grab));
    let min_x = surface_bounds.x() - w + left_grab;
    let max_x = (surface_bounds.max().x() - right_grab).max(surface_bounds.x());
    let x = bounds.x().clamp(min_x.min(max_x), max_x);
    let min_y = surface_bounds.y();
    let max_y = (surface_bounds.max().y() - title_height.max(16.0)).max(min_y);
    let y = bounds.y().clamp(min_y, max_y);
    LogicalRect::new(x, y, w, h).unwrap_or(bounds)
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
    let raw = LogicalRect::new(
        cursor.x() - grab_offset.x(),
        cursor.y() - grab_offset.y(),
        w,
        h,
    )
    .unwrap_or(surface_bounds);
    clamp_floating_bounds(raw, surface_bounds, config.floating_title_height)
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
