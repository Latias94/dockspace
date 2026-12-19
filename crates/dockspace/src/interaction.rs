//! Intent-driven drag sessions, 5-way drop-guide targeting with hysteresis, dwell-to-switch-tab,
//! and external data drag (`AnyDrag`) queries.

#[cfg(feature = "multiview")]
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::time::Duration;

use crate::error::DockError;
#[cfg(feature = "multiview")]
use crate::events::DockEffect;
#[cfg(feature = "multiview")]
use crate::geometry::PhysicalRect;
use crate::geometry::{
    Axis, ChromeInsets, DockSide, DropZone, EdgeInsets, LayoutDirection, LogicalPoint, LogicalRect,
    LogicalSize,
};
use crate::ids::{FloatingId, ItemId, NodeId, RootId, SurfaceId, TabKey};
use crate::layout::{
    DropGuideCluster, GuideClusterScope, LayoutMetrics, LocalDropZones, RootChrome, SolvedOverlay,
    SurfaceHitOwner, SurfaceLayout, TabDwellIndicator, TabGapIndicator, build_local_drop_guides,
    build_outer_root_guides,
};
#[cfg(feature = "multiview")]
use crate::multiview::{DesktopDragInput, ProvisionalTearOff, propose_tear_off_bounds};
use crate::policy::{DockPolicy, LayoutConfig, PaneOverflowPolicy};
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
    policy.allow_docking && can_move_source(tree, policy, source)
}

pub(crate) fn can_move_source(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    source: DragSource,
) -> bool {
    let items = collect_source_items(tree, source);
    !items.is_empty() && items.iter().all(|&item| policy.can_move_item(item))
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
    /// Host chrome or a modal consumes this sample even if the surface is known.
    pub over_own_chrome: bool,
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

impl DragUpdate {
    /// Constructs a local observation with no slot or modifiers.
    pub fn local(
        surface: SurfaceId,
        point: LogicalPoint,
        bounds: LogicalRect,
        direction: LayoutDirection,
        now: Duration,
    ) -> Self {
        Self {
            surface: Some(surface),
            local_pos: Some(point),
            surface_bounds: Some(bounds),
            direction,
            tab_slot: None,
            modifiers: DragModifiers::default(),
            now,
            over_own_chrome: false,
            #[cfg(feature = "multiview")]
            desktop: None,
        }
    }

    /// Constructs a desktop observation with no slot or modifiers.
    #[cfg(feature = "multiview")]
    pub fn desktop(desktop: DesktopDragInput, direction: LayoutDirection, now: Duration) -> Self {
        Self {
            surface: None,
            local_pos: None,
            surface_bounds: None,
            direction,
            tab_slot: None,
            modifiers: DragModifiers::default(),
            now,
            over_own_chrome: false,
            desktop: Some(desktop),
        }
    }
}

/// Feedback for the latest drag sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragHoverState {
    /// A valid drop, float or tear-off.
    Target,
    /// Host chrome or incomplete host geometry.
    OwnChrome,
    /// A different application's window.
    ForeignWindow,
    /// The current operation is unavailable here.
    PolicyRejected,
    /// No workspace under the pointer.
    OutsideWorkspace,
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
        /// Proposed outer rectangle in desktop units (`AppKit` logical points or
        /// Win32/X11 physical pixels). `desktop_unit_scale` converts layout points
        /// to desktop units, while `scale_factor` describes backing pixel density.
        outer_bounds: PhysicalRect,
    },
}

/// Summary returned by [`crate::Dockspace::update_drag`].
/// Effects are delivered through [`crate::Dockspace::drain_effects`].
#[derive(Clone, Debug, PartialEq)]
pub struct DragStatus {
    /// Classification used for cursor feedback.
    pub hover_state: DragHoverState,
    /// Current resolved drop target, if any.
    pub target: Option<DragTarget>,
    /// Next monotonic timer deadline (for dwell-to-activate-tab), if armed.
    pub next_timer: Option<Duration>,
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DwellTimer {
    pub(crate) header_bounds: LogicalRect,
    pub(crate) tabs_node: NodeId,
    pub(crate) tab: TabKey,
    started: Duration,
    duration: Duration,
    sampled_at: Duration,
}

impl DwellTimer {
    pub(crate) fn deadline(self) -> Duration {
        self.started.saturating_add(self.duration)
    }

    pub(crate) fn sample(&mut self, now: Duration) {
        self.sampled_at = self.sampled_at.max(now);
    }

    pub(crate) fn can_activate(
        self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        viewport: &DragViewport,
    ) -> bool {
        is_inactive_visible_tab(tree, self.tabs_node, self.tab)
            && viewport.tab_header_enabled(tree, policy, self.tabs_node)
    }

    pub(crate) fn indicator(self) -> TabDwellIndicator {
        let elapsed = self.sampled_at.saturating_sub(self.started);
        let duration = self.deadline().saturating_sub(self.started);
        let progress = if duration.is_zero() {
            1.0
        } else {
            (elapsed.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0) as f32
        };
        TabDwellIndicator {
            tabs_node: self.tabs_node,
            tab: self.tab,
            progress,
        }
    }
}

/// The resolved sample and hysteresis input. The accompanying static overlay
/// holds the hit owner and exact header or preview bounds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DropSample {
    pub(crate) tab_slot: Option<TabDropSlot>,
    pub(crate) point: LogicalPoint,
    pub(crate) previous: Option<DragTarget>,
    pub(crate) target: DragTarget,
}

/// Internal state of an active internal drag session.
#[derive(Clone, Debug)]
pub(crate) struct ActiveDrag {
    pub(crate) drag_id: NonZeroU64,
    pub(crate) floating_title_height: Option<f64>,
    pub(crate) hover_state: DragHoverState,
    pub(crate) source: DragSource,
    pub(crate) grab_offset: LogicalPoint,
    pub(crate) floating_size: (f64, f64),
    pub(crate) viewport: Option<DragViewport>,
    pub(crate) modifiers: DragModifiers,
    pub(crate) target: Option<DragTarget>,
    pub(crate) sample: Option<DropSample>,
    pub(crate) overlay: SolvedOverlay,
    pub(crate) dwell: Option<DwellTimer>,
    #[cfg(feature = "multiview")]
    pub(crate) provisional: Option<ProvisionalTearOff>,
}

impl ActiveDrag {
    pub(crate) fn measure_title_height(
        &self,
        tree: &WorkspaceTree,
        surface: SurfaceId,
        solved_title_heights: &[(FloatingId, f64)],
        metrics: &dyn LayoutMetrics,
        config: &LayoutConfig,
    ) -> f64 {
        match self.source {
            DragSource::Floating(floating_id) => solved_title_heights
                .iter()
                .find_map(|&(id, height)| (id == floating_id).then_some(height))
                .or_else(|| {
                    tree.surfaces.values().find_map(|surf| {
                        let frame = surf.contained.iter().find(|f| f.id == floating_id)?;
                        let title = tree
                            .roots
                            .get(&frame.root)
                            .and_then(|root| root.title.as_deref());
                        Some(sanitize_floating_title_height(
                            metrics.floating_title_height(
                                crate::layout::FloatingChromeQuery {
                                    surface,
                                    floating: floating_id,
                                    root: frame.root,
                                    title,
                                },
                                config,
                            ),
                            config,
                        ))
                    })
                })
                .unwrap_or(config.floating_title_height),
            _ => solved_title_heights
                .last()
                .map_or(config.floating_title_height, |&(_, height)| height),
        }
    }

    pub(crate) fn clear_target(&mut self) {
        self.viewport = None;
        self.invalidate_target();
    }

    pub(crate) fn invalidate_target(&mut self) {
        self.floating_title_height = None;
        self.target = None;
        self.sample = None;
        self.overlay = SolvedOverlay::rejected();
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
    pub(crate) viewport: DragViewport,
    pub(crate) target: Option<ExternalDropTarget>,
    pub(crate) sample: Option<DropSample>,
    pub(crate) overlay: SolvedOverlay,
    pub(crate) dwell: Option<DwellTimer>,
}

impl ExternalDragState {
    pub(crate) fn invalidate_target(&mut self) {
        self.target = None;
        self.sample = None;
        self.overlay = SolvedOverlay::external_rejected();
        self.dwell = None;
    }
}

// Dwell duration is captured when a timer arms. Resize propagation only affects resize gestures.
#[derive(Clone, Debug, PartialEq)]
struct DragConfigFingerprint {
    surface_padding: EdgeInsets,
    pane_gap: f64,
    edge_dock_gap: f64,
    island_inset: EdgeInsets,
    tear_off_threshold: f64,
    tabs_chrome: ChromeInsets,
    splitter_thickness: f64,
    splitter_hit_extent: f64,
    junction_hit_extent: f64,
    minimum_pane_size: LogicalSize,
    minimum_floating_size: LogicalSize,
    floating_title_height: f64,
    floating_border_width: f64,
    floating_resize_extent: f64,
    guide_button_extent: f64,
    guide_gap: f64,
    guide_outer_inset: f64,
    guide_hysteresis: f64,
    edge_drop_fraction: f64,
    overflow_policy: PaneOverflowPolicy,
    default_collapsed_strip_extent: f64,
    edge_dock_resize_hit_extent: f64,
    edge_dock_collapse_threshold: f64,
}

impl From<&LayoutConfig> for DragConfigFingerprint {
    fn from(config: &LayoutConfig) -> Self {
        Self {
            surface_padding: config.surface_padding,
            pane_gap: config.pane_gap,
            edge_dock_gap: config.edge_dock_gap,
            island_inset: config.island_inset,
            tear_off_threshold: config.tear_off_threshold,
            tabs_chrome: config.tabs_chrome,
            splitter_thickness: config.splitter_thickness,
            splitter_hit_extent: config.splitter_hit_extent,
            junction_hit_extent: config.junction_hit_extent,
            minimum_pane_size: config.minimum_pane_size,
            minimum_floating_size: config.minimum_floating_size,
            floating_title_height: config.floating_title_height,
            floating_border_width: config.floating_border_width,
            floating_resize_extent: config.floating_resize_extent,
            guide_button_extent: config.guide_button_extent,
            guide_gap: config.guide_gap,
            guide_outer_inset: config.guide_outer_inset,
            guide_hysteresis: config.guide_hysteresis,
            edge_drop_fraction: config.edge_drop_fraction,
            overflow_policy: config.overflow_policy,
            default_collapsed_strip_extent: config.default_collapsed_strip_extent,
            edge_dock_resize_hit_extent: config.edge_dock_resize_hit_extent,
            edge_dock_collapse_threshold: config.edge_dock_collapse_threshold,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DragViewport {
    pub(crate) version: u64,
    padded_bounds: LogicalRect,
    config: DragConfigFingerprint,
    // Release and dwell have no LayoutMetrics. Retain the host's measured title visibility.
    titled_floats: Vec<RootId>,
    pub(crate) surface: SurfaceId,
    pub(crate) bounds: LogicalRect,
    pub(crate) direction: LayoutDirection,
}

impl DragViewport {
    pub(crate) fn current(&self, config: &LayoutConfig, version: u64) -> bool {
        self.version == version && self.config == DragConfigFingerprint::from(config)
    }

    pub(crate) fn new(layout: &SurfaceLayout, config: &LayoutConfig, version: u64) -> Self {
        Self {
            version,
            padded_bounds: layout.padded_bounds,
            config: config.into(),
            titled_floats: layout
                .contained
                .iter()
                .filter(|frame| frame.title_bounds.intersect(frame.clip_bounds).is_some())
                .map(|frame| frame.root)
                .collect(),
            surface: layout.surface,
            bounds: layout.bounds,
            direction: layout.direction,
        }
    }

    pub(crate) fn tab_header_enabled(
        &self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        node: NodeId,
    ) -> bool {
        let Some(NodeKind::Tabs { children, .. }) = tree.nodes.get(&node).map(|n| &n.kind) else {
            return false;
        };
        let Ok(surface) = tree.persistent_surface(self.surface) else {
            return false;
        };
        let Some(root) = WorkspaceTree::surface_roots(surface)
            .find(|id| tree.root_contains_node(*id, node))
            .and_then(|id| tree.roots.get(&id))
        else {
            return false;
        };
        let visible_count = children
            .iter()
            .filter(|tab| tree.is_tab_key_visible(tab.key))
            .count();
        RootChrome::new(surface, root)
            .with_visible_floating_title(self.titled_floats.contains(&root.id))
            .show_tab_bar(policy, node, active_node_item(tree, node), visible_count)
    }
}

/// Malformed host input must suppress the contained-float fallback too.
pub(crate) struct InvalidTabSlot;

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
) -> Result<(Option<DragTarget>, SolvedOverlay), InvalidTabSlot> {
    let slot = tab_slot.filter(|slot| slot.surface == layout.surface);
    if let Some(slot) = slot {
        let Some(NodeKind::Tabs { children, .. }) =
            tree.nodes.get(&slot.tabs_node).map(|n| &n.kind)
        else {
            return Err(InvalidTabSlot);
        };
        let tabs = layout.tabs(slot.tabs_node).ok_or(InvalidTabSlot)?;
        if slot.index > children.len()
            || tree.find_surface_and_root_of_node(slot.tabs_node) != Some((slot.surface, tabs.root))
        {
            return Err(InvalidTabSlot);
        }
    }
    let owner = layout.hit_owner_at(point, excluded_source);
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
        && layout.tab_header_visible(tabs.node, excluded_source)
        && let Some(header_bounds) = tabs.header_bounds
    {
        return Ok((
            Some(DragTarget::TabGap {
                surface: layout.surface,
                tabs_node: tabs.node,
                index: slot.index,
            }),
            SolvedOverlay::for_tab_gap(
                owner,
                TabGapIndicator {
                    tabs_node: tabs.node,
                    index: slot.index,
                    header_bounds,
                },
            ),
        ));
    }

    let hovered_container = solved
        .and_then(|solved| find_leaf_in_tree(tree, policy, solved, point, excluded_source))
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

    let mut clusters = Vec::new();
    let mut best_target: Option<DragTarget> = None;
    let mut best_preview: Option<LogicalRect> = None;

    if hovered_container.is_some() || outer.is_some() {
        let mut occluded_zones = Vec::new();
        let local_cluster_idx = if let Some((root_id, node_id, node_bounds, zones)) =
            hovered_container
            && zones.any()
        {
            let mut local = build_local_drop_guides(
                node_id,
                root_id,
                node_bounds,
                layout.padded_bounds,
                outer.as_ref().map(|(_, clearance)| *clearance),
                config,
                layout.direction,
                zones,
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
                buttons: vec![crate::layout::DropGuideButton {
                    zone: DropZone::Center,
                    physical_side: None,
                    bounds,
                    preview_bounds: layout.main_bounds,
                    active: true,
                    enabled: true,
                }],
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
) -> Option<(RootId, NodeId, LogicalRect, bool)> {
    // Collect every candidate visible container (`Tabs` or bare `Pane`) containing `point`,
    // then choose the deepest one in the ownership tree (so a bare `Pane` inside an active
    // `TabKey::Layout` wins over its enclosing outer `Tabs`!).
    let mut candidates: Vec<(RootId, NodeId, LogicalRect, bool)> = Vec::new();
    let mut active_layout_subtrees: Vec<NodeId> = Vec::new();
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
        .into_iter()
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
            policy.can_drop_at_item_center(pane.item),
        ))
    });
    tab_leaves.chain(pane_leaves).min_by(|left, right| {
        left.2
            .distance_to_point(point)
            .total_cmp(&right.2.distance_to_point(point))
    })
}

fn active_node_item(tree: &WorkspaceTree, node: NodeId) -> Option<ItemId> {
    match tree.nodes.get(&node).map(|n| &n.kind) {
        Some(NodeKind::Pane { item }) => Some(*item),
        Some(NodeKind::Tabs {
            children, selected, ..
        }) => tree
            .active_tab_key(children, *selected)
            .and_then(TabKey::item),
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

/// Updates dwell timer when hovering over an inactive tab during drag / external drag.
pub(crate) fn update_dwell_timer(
    tree: &WorkspaceTree,
    config: &LayoutConfig,
    current: &mut Option<DwellTimer>,
    gap: Option<TabGapIndicator>,
    tab_slot: Option<TabDropSlot>,
    now: Duration,
) -> Option<Duration> {
    if let (
        Some(slot),
        Some(TabGapIndicator {
            tabs_node,
            header_bounds,
            ..
        }),
    ) = (tab_slot, gap)
        && slot.tabs_node == tabs_node
        && let Some(hovered_key) = slot.hovered_tab
        && is_inactive_visible_tab(tree, tabs_node, hovered_key)
    {
        if let Some(existing) = current
            && existing.tabs_node == slot.tabs_node
            && existing.tab == hovered_key
            && existing.header_bounds == header_bounds
        {
            existing.sample(now);
            return Some(existing.deadline());
        }
        let timer = DwellTimer {
            header_bounds,
            tabs_node: slot.tabs_node,
            tab: hovered_key,
            started: now,
            duration: config.hover_tab_dwell,
            sampled_at: now,
        };
        *current = Some(timer);
        return Some(timer.deadline());
    }
    *current = None;
    None
}

fn is_inactive_visible_tab(tree: &WorkspaceTree, tabs_node: NodeId, key: TabKey) -> bool {
    let Some(NodeKind::Tabs {
        children, selected, ..
    }) = tree.nodes.get(&tabs_node).map(|n| &n.kind)
    else {
        return false;
    };
    children.iter().any(|entry| entry.key == key)
        && tree.is_tab_key_visible(key)
        && tree.active_tab_key(children, *selected) != Some(key)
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
    version: u64,
    #[cfg(feature = "multiview")] effects: &mut Vec<DockEffect>,
) -> Result<DragStatus, DockError> {
    let local = drag_local_sample(update);
    #[cfg(feature = "multiview")]
    if let Some(desktop) = &update.desktop
        && matches!(
            local,
            Err(DragHoverState::ForeignWindow | DragHoverState::OutsideWorkspace)
        )
    {
        return step_desktop_tear_off(tree, policy, config, drag, desktop, effects);
    }

    let next_timer = if let Ok((surface, point, bounds)) = local {
        tree.persistent_surface(surface)?;
        let (layout, solved_title_heights) = crate::layout::solve_surface_with_title_heights(
            tree,
            policy,
            config,
            surface,
            bounds,
            update.direction,
            metrics,
            &crate::layout::FrozenLayout::default(),
        )?;
        let viewport = DragViewport::new(&layout, config, version);
        if drag.viewport.as_ref() != Some(&viewport) {
            drag.clear_target();
        }
        let can_drag = can_move_source(tree, policy, drag.source);
        let resolution = resolve_surface_drop(
            tree,
            policy,
            config,
            &layout,
            point,
            update.tab_slot,
            drag.target,
            Some(drag.source),
            can_drag && !update.modifiers.suppress_docking,
        );
        let valid_sample = resolution.is_ok();
        let (mut target, mut overlay) =
            resolution.unwrap_or_else(|_| (None, SolvedOverlay::rejected()));
        drag.floating_title_height = None;
        if valid_sample
            && target.is_none()
            && can_drag
            && policy.allow_contained_floating
            && can_float_source(tree, policy, drag.source)
        {
            let title_height =
                drag.measure_title_height(tree, surface, &solved_title_heights, metrics, config);
            drag.floating_title_height = Some(title_height);
            let bounds = compute_contained_float_rect(
                point,
                drag.grab_offset,
                drag.floating_size,
                layout.padded_bounds,
                config,
                title_height,
            );
            target = Some(DragTarget::ContainedFloat { surface, bounds });
            overlay.floating_preview = Some(bounds);
            overlay.drop_allowed = true;
        }
        drag.viewport = Some(viewport);
        drag.hover_state = if target.is_some() {
            DragHoverState::Target
        } else {
            DragHoverState::PolicyRejected
        };
        drag.sample = target.map(|target| DropSample {
            tab_slot: update.tab_slot,
            point,
            previous: drag.target,
            target,
        });
        drag.target = target;
        drag.overlay = overlay;
        update_dwell_timer(
            tree,
            config,
            &mut drag.dwell,
            drag.overlay.tab_gap,
            update.tab_slot,
            update.now,
        )
    } else {
        drag.hover_state = local.expect_err("rejected observation");
        drag.clear_target();
        None
    };
    // Hide the desktop preview when hovering a host surface or falling back to local sampling.
    #[cfg(feature = "multiview")]
    drag.hide_provisional(effects);
    Ok(DragStatus {
        hover_state: drag.hover_state,
        target: drag.target,
        next_timer,
    })
}

pub(crate) fn drag_local_sample(
    update: &DragUpdate,
) -> Result<(SurfaceId, LogicalPoint, LogicalRect), DragHoverState> {
    if update.over_own_chrome {
        return Err(DragHoverState::OwnChrome);
    }
    #[cfg(feature = "multiview")]
    if let Some(desktop) = &update.desktop {
        if desktop.over_own_chrome {
            return Err(DragHoverState::OwnChrome);
        }
        if desktop.over_foreign_window {
            return Err(DragHoverState::ForeignWindow);
        }
        let surface = desktop
            .hovered_surface
            .ok_or(DragHoverState::OutsideWorkspace)?;
        let viewport = desktop.viewport(surface).ok_or(DragHoverState::OwnChrome)?;
        let point = desktop
            .hovered_local_pos
            .filter(|point| viewport.logical_bounds.contains(*point))
            .ok_or(DragHoverState::OwnChrome)?;
        return Ok((surface, point, viewport.logical_bounds));
    }
    let outside = DragHoverState::OutsideWorkspace;
    let bounds = update.surface_bounds.ok_or(outside)?;
    let point = update
        .local_pos
        .filter(|point| bounds.contains(*point))
        .ok_or(outside)?;
    Ok((update.surface.ok_or(outside)?, point, bounds))
}

#[cfg(feature = "multiview")]
fn step_desktop_tear_off(
    tree: &mut WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    drag: &mut ActiveDrag,
    desktop: &DesktopDragInput,
    effects: &mut Vec<DockEffect>,
) -> Result<DragStatus, DockError> {
    let within_threshold = config.tear_off_threshold > 0.0
        && !drag.provisional.is_some_and(|preview| preview.visible)
        && desktop.viewports.iter().any(|viewport| {
            drag.provisional
                .is_none_or(|preview| preview.surface != viewport.surface)
                && viewport.outer_bounds.distance_to_point(desktop.cursor)
                    / viewport.desktop_unit_scale.get()
                    < config.tear_off_threshold
        });
    if policy.allow_multiview
        && can_drag_source(tree, policy, drag.source)
        && can_float_source(tree, policy, drag.source)
        && !within_threshold
    {
        let monitor = desktop.target_monitor();
        let bounds = propose_tear_off_bounds(desktop.cursor, drag.floating_size, monitor);
        let placement = monitor.map_or_else(
            || crate::model::ViewportPlacement::physical(bounds),
            |m| crate::model::ViewportPlacement {
                bounds,
                coordinate_space: m.coordinate_space,
                scale_factor: m.scale_factor.get(),
                state: crate::model::ViewportWindowState::Normal,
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
        drag.hover_state = DragHoverState::Target;
        drag.target = Some(DragTarget::NativeTearOff {
            surface,
            outer_bounds: bounds,
        });
    } else {
        drag.hover_state = if desktop.over_foreign_window {
            DragHoverState::ForeignWindow
        } else {
            DragHoverState::OutsideWorkspace
        };
        drag.clear_target();
        drag.hide_provisional(effects);
    }
    Ok(DragStatus {
        hover_state: drag.hover_state,
        target: drag.target,
        next_timer: None,
    })
}

/// Clamps a contained floating frame rectangle using an explicit effective title-bar height.
pub(crate) fn clamp_floating_bounds_with_title_height(
    bounds: LogicalRect,
    surface_bounds: Option<LogicalRect>,
    config: &LayoutConfig,
    title_height: f64,
) -> Result<LogicalRect, DockError> {
    let sized = LogicalRect::new(
        bounds.x(),
        bounds.y(),
        bounds.width().max(config.minimum_floating_size.width()),
        bounds.height().max(config.minimum_floating_size.height()),
    )?;
    constrain_floating_position_with_title_height(sized, surface_bounds, config, title_height)
}

/// Normalizes a requested floating title-bar height consistently across solve, clamp, and cache paths.
pub(crate) fn sanitize_floating_title_height(raw: f64, config: &LayoutConfig) -> f64 {
    if raw.is_finite() {
        raw.max(0.0)
    } else if config.floating_title_height.is_finite() {
        config.floating_title_height.max(0.0)
    } else {
        16.0
    }
}

/// Projects a saved frame into the current viewport using an explicit effective title-bar height.
pub(crate) fn constrain_floating_position_with_title_height(
    bounds: LogicalRect,
    surface_bounds: Option<LogicalRect>,
    config: &LayoutConfig,
    title_height: f64,
) -> Result<LogicalRect, DockError> {
    if let Some(surface) = surface_bounds {
        let w = bounds.width();
        let h = bounds.height();
        // Keep a horizontal grab area and the visible height of the title bar reachable.
        let right_grab = 48.0_f64.min((surface.width() * 0.5).max(16.0));
        let left_grab = 112.0_f64
            .min(w)
            .min((surface.width() * 0.6).max(right_grab));
        let min_x = surface.x() - (w - left_grab);
        let max_x = (surface.max().x() - right_grab).max(surface.x());
        let border = if config.floating_border_width.is_finite() {
            config.floating_border_width.max(0.0).min(h * 0.5)
        } else {
            0.0
        };
        let requested_title = sanitize_floating_title_height(title_height, config);
        let title_height = requested_title.max(16.0).min((h - border * 2.0).max(0.0));
        let max_y = (surface.max().y() - border - title_height).max(surface.y());
        return Ok(LogicalRect::new(
            bounds.x().clamp(min_x, max_x),
            bounds.y().clamp(surface.y(), max_y),
            w,
            h,
        )?);
    }
    Ok(bounds)
}

pub(crate) fn compute_contained_float_rect(
    cursor: LogicalPoint,
    grab_offset: LogicalPoint,
    size: (f64, f64),
    surface_bounds: LogicalRect,
    config: &LayoutConfig,
    title_height: f64,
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
    clamp_floating_bounds_with_title_height(raw, Some(surface_bounds), config, title_height)
        .unwrap_or(raw)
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
