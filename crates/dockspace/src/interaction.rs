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
    Axis, DockSide, DropZone, LayoutDirection, LogicalPoint, LogicalRect, LogicalSize,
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

impl DragTarget {
    /// Whether releasing here would create a native window. Always false without multiview.
    #[must_use]
    pub const fn is_native_tear_off(self) -> bool {
        #[cfg(feature = "multiview")]
        {
            matches!(self, Self::NativeTearOff { .. })
        }
        #[cfg(not(feature = "multiview"))]
        {
            let _ = self;
            false
        }
    }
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

/// Ordinary drag updates retain one solve across samples. Prepared frames bypass it.
#[derive(Default)]
pub(crate) struct DragSolver(pub(crate) Option<Box<crate::SolveBuffers>>);

impl Clone for DragSolver {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for DragSolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DragSolver")
    }
}

/// Internal state of an active internal drag session.
#[derive(Clone, Debug)]
pub(crate) struct ActiveDrag {
    pub(crate) drag_id: NonZeroU64,
    pub(crate) scratch: Box<DragScratch>,
    pub(crate) solver: DragSolver,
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
        if let Some(viewport) = self.viewport.take() {
            self.scratch.titles = viewport.titled_floats;
        }
        self.invalidate_target();
    }

    pub(crate) fn invalidate_target(&mut self) {
        self.floating_title_height = None;
        self.target = None;
        self.sample = None;
        self.scratch.recycle(std::mem::replace(
            &mut self.overlay,
            SolvedOverlay::rejected(),
        ));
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
fn canonical_f64_bits(value: f64) -> u64 {
    if value.is_nan() {
        f64::NAN.to_bits()
    } else if value == 0. {
        0
    } else {
        value.to_bits()
    }
}
#[derive(Clone, Debug, PartialEq)]
struct DragConfigFingerprint {
    surface_padding: [u64; 4],
    pane_gap: u64,
    edge_dock_gap: u64,
    island_inset: [u64; 4],
    tear_off_threshold: u64,
    tabs_chrome: [u64; 5],
    splitter_thickness: u64,
    splitter_hit_extent: u64,
    junction_hit_extent: u64,
    minimum_pane_size: LogicalSize,
    minimum_floating_size: LogicalSize,
    floating_title_height: u64,
    floating_border_width: u64,
    floating_resize_extent: u64,
    guide_button_extent: u64,
    guide_gap: u64,
    guide_outer_inset: u64,
    guide_hysteresis: u64,
    edge_drop_fraction: u64,
    overflow_policy: PaneOverflowPolicy,
    default_collapsed_strip_extent: u64,
    edge_dock_resize_hit_extent: u64,
    edge_dock_collapse_threshold: u64,
}

impl From<&LayoutConfig> for DragConfigFingerprint {
    fn from(config: &LayoutConfig) -> Self {
        Self {
            surface_padding: [
                config.surface_padding.left,
                config.surface_padding.top,
                config.surface_padding.right,
                config.surface_padding.bottom,
            ]
            .map(canonical_f64_bits),
            pane_gap: canonical_f64_bits(config.pane_gap),
            edge_dock_gap: canonical_f64_bits(config.edge_dock_gap),
            island_inset: [
                config.island_inset.left,
                config.island_inset.top,
                config.island_inset.right,
                config.island_inset.bottom,
            ]
            .map(canonical_f64_bits),
            tear_off_threshold: canonical_f64_bits(config.tear_off_threshold),
            tabs_chrome: [
                config.tabs_chrome.left,
                config.tabs_chrome.top,
                config.tabs_chrome.right,
                config.tabs_chrome.bottom,
                config.tabs_chrome.header_height,
            ]
            .map(canonical_f64_bits),
            splitter_thickness: canonical_f64_bits(config.splitter_thickness),
            splitter_hit_extent: canonical_f64_bits(config.splitter_hit_extent),
            junction_hit_extent: canonical_f64_bits(config.junction_hit_extent),
            minimum_pane_size: config.minimum_pane_size,
            minimum_floating_size: config.minimum_floating_size,
            floating_title_height: canonical_f64_bits(config.floating_title_height),
            floating_border_width: canonical_f64_bits(config.floating_border_width),
            floating_resize_extent: canonical_f64_bits(config.floating_resize_extent),
            guide_button_extent: canonical_f64_bits(config.guide_button_extent),
            guide_gap: canonical_f64_bits(config.guide_gap),
            guide_outer_inset: canonical_f64_bits(config.guide_outer_inset),
            guide_hysteresis: canonical_f64_bits(config.guide_hysteresis),
            edge_drop_fraction: canonical_f64_bits(config.edge_drop_fraction),
            overflow_policy: config.overflow_policy,
            default_collapsed_strip_extent: canonical_f64_bits(
                config.default_collapsed_strip_extent,
            ),
            edge_dock_resize_hit_extent: canonical_f64_bits(config.edge_dock_resize_hit_extent),
            edge_dock_collapse_threshold: canonical_f64_bits(config.edge_dock_collapse_threshold),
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

    pub(crate) fn matches(
        &self,
        layout: &SurfaceLayout,
        config: &LayoutConfig,
        version: u64,
    ) -> bool {
        self.surface == layout.surface
            && self.bounds == layout.bounds
            && self.direction == layout.direction
            && self.padded_bounds == layout.padded_bounds
            && self.current(config, version)
            && self.titled_floats.iter().copied().eq(Self::titles(layout))
    }
    fn titles(layout: &SurfaceLayout) -> impl Iterator<Item = RootId> + '_ {
        layout
            .contained
            .iter()
            .filter(|f| f.visible_title_bounds().is_some())
            .map(|f| f.root)
    }
    pub(crate) fn new(layout: &SurfaceLayout, config: &LayoutConfig, version: u64) -> Self {
        Self::reuse(layout, config, version, Vec::new())
    }
    fn reuse(
        layout: &SurfaceLayout,
        config: &LayoutConfig,
        version: u64,
        mut titled_floats: Vec<RootId>,
    ) -> Self {
        titled_floats.clear();
        titled_floats.extend(Self::titles(layout));
        Self {
            version,
            padded_bounds: layout.padded_bounds,
            config: config.into(),
            titled_floats,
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

/// Additional deny-only host constraints on this pointer observation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragRestrictions {
    /// Suppress contained floating fallback.
    pub deny_contained_floating: bool,
    /// Suppress native window tear-off.
    pub deny_multiview: bool,
}
impl DragModifiers {
    /// Maps host modifier keys to docking behavior.
    pub const fn from_keys(shift: bool, alt: bool, docking_with_shift: bool) -> Self {
        Self {
            suppress_docking: shift != docking_with_shift,
            preserve_group_as_layout_tab: alt,
        }
    }
}

#[derive(Default, Clone, Debug)]
pub(crate) struct DragScratch {
    titles: Vec<RootId>,
    clusters: Vec<DropGuideCluster>,
    local: Vec<crate::DropGuideButton>,
    pub(crate) outer: Vec<crate::DropGuideButton>,
    pub(crate) spans: Vec<(f64, f64)>,
    pub(crate) blocked: Vec<LogicalRect>,
    occluded: Vec<DropZone>,
    candidates: Vec<(RootId, NodeId, LogicalRect, bool)>,
    subtrees: Vec<NodeId>,
}
impl DragScratch {
    pub(crate) fn recycle(&mut self, mut overlay: SolvedOverlay) {
        for mut c in overlay.guide_clusters.drain(..) {
            c.buttons.clear();
            let target = if matches!(c.scope, GuideClusterScope::OuterRoot(_)) {
                &mut self.outer
            } else {
                &mut self.local
            };
            if c.buttons.capacity() > target.capacity() {
                *target = c.buttons;
            }
        }
        if overlay.guide_clusters.capacity() > self.clusters.capacity() {
            self.clusters = overlay.guide_clusters;
        }
    }
    pub(crate) fn copy_overlay(&mut self, source: &SolvedOverlay) -> SolvedOverlay {
        let mut guide_clusters = std::mem::take(&mut self.clusters);
        for cluster in &source.guide_clusters {
            let mut buttons = if matches!(cluster.scope, GuideClusterScope::OuterRoot(_)) {
                std::mem::take(&mut self.outer)
            } else {
                std::mem::take(&mut self.local)
            };
            buttons.extend_from_slice(&cluster.buttons);
            guide_clusters.push(DropGuideCluster {
                scope: cluster.scope,
                root: cluster.root,
                buttons,
            });
        }
        SolvedOverlay {
            guide_clusters,
            ..*source
        }
    }
}

mod source;
pub(crate) use source::{
    can_drag_source, can_float_source, can_move_source, collect_source_items, visit_source,
};
mod targeting;
pub(crate) use targeting::{
    active_node_item, can_dock_source_onto_node, can_dock_source_onto_root, can_drop_at_center,
    can_drop_into_tab_gap, can_split_node, can_split_root, clamp_tab_gap_index,
    resolve_surface_drop,
};
mod session;
pub(crate) use session::{
    drag_local_sample, is_inactive_visible_tab, step_active_drag, update_dwell_timer,
};
mod floating;
pub(crate) use floating::{
    clamp_floating_bounds_with_title_height, compute_contained_float_rect,
    constrain_floating_position_with_title_height, sanitize_floating_title_height,
};
