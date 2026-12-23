//! Pure deterministic constraint-respecting spatial layout solver.

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hasher};

use crate::error::DockError;
use crate::geometry::{
    Axis, ChromeInsets, DockSide, DropZone, LayoutDirection, LogicalRect, LogicalSize, PaneSizing,
    ResizeEdge,
};
use crate::ids::{FloatingId, ItemId, JunctionId, NodeId, RootId, SplitterId, SurfaceId, TabKey};
use crate::model::{GridShape, TabMemberInfo, ZoomTarget};
use crate::policy::{DockPolicy, LayoutConfig};
use crate::tree::{NodeKind, WorkspaceTree};
use crate::{DragSource, LogicalPoint};

#[cfg(feature = "motion")]
mod animation;
mod buffers;
pub use buffers::SolveBuffers;
pub(crate) use buffers::SolverScratch;
pub(crate) use buffers::{Cached as CachedMetrics, GestureLayout};
mod edge_docks;
mod guides;
mod junctions;
mod layers;
pub use layers::{SurfaceLayerRef, SurfaceResizeHit};
mod measure;
mod solve_tree;
mod tracks;

#[cfg(feature = "motion")]
pub(crate) use animation::MotionTracker;
pub(crate) use edge_docks::{FrozenLayout, solve_edge_dock_budget};
pub(crate) use guides::{
    LocalDropZones, build_local_drop_guides, build_outer_root_guides, compute_zone_preview,
};
pub(crate) use measure::RootChrome;

use junctions::detect_junctions;
use measure::{apply_content_insets, clamp_leaf_bounds, precompute_grid_shapes, premeasure_node};
use solve_tree::{build_solved_edge_dock, solve_floating, solve_node};

/// Classification of a container whose chrome insets are queried via [`LayoutMetrics`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContainerChromeKind {
    /// Bare pane (normally zero chrome).
    Pane,
    /// `Tabs` container with a visible tab bar header.
    TabsWithBar,
    /// `Tabs` container whose tab bar is hidden by policy (`AutoHideSingle` / `Hidden`).
    TabsWithoutBar,
}

/// Context passed to [`LayoutMetrics::chrome_insets`] so hosts can vary header heights
/// per node, active item, and visible tab count (e.g. 0px central reader vs 32px companion header vs 34px multi-tab bar).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ContainerChromeQuery {
    /// Target container node (`Pane` or `Tabs`).
    pub node: NodeId,
    /// Surface hosting the container.
    pub surface: SurfaceId,
    /// Root owning the container.
    pub root: RootId,
    /// Whether the container is the persistent central tab anchor.
    pub is_central: bool,
    /// Whether the root belongs to a contained floating frame.
    pub is_floating: bool,
    /// Whether the container or its owning root is the zoom target.
    pub is_zoomed: bool,
    /// Logical side when the root belongs to an edge dock.
    pub edge_dock: Option<DockSide>,
    /// Effective chrome classification after resolving policy visibility.
    pub kind: ContainerChromeKind,
    /// Active item inside the container, if it is a direct item (or bare `Pane`).
    pub active_item: Option<ItemId>,
    /// Number of visible tabs currently inside the container (`1` for a visible bare `Pane`).
    pub visible_tab_count: usize,
}

/// Context passed to [`LayoutMetrics::floating_title_height`] for a contained floating frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FloatingChromeQuery<'a> {
    /// Surface hosting the floating frame.
    pub surface: SurfaceId,
    /// Floating frame identity.
    pub floating: FloatingId,
    /// Root hosted by the frame.
    pub root: RootId,
    /// Optional title supplied for the root.
    pub title: Option<&'a str>,
}

/// Context for a content viewport in the rendered tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PaneSizingQuery {
    /// Application item.
    pub item: ItemId,
    /// Hosting surface.
    pub surface: SurfaceId,
    /// Owning root.
    pub root: RootId,
    /// Immediate pane or tabs container.
    pub node: NodeId,
    /// Rendered in a floating layer.
    pub is_floating: bool,
    /// Rendered in a zoomed subtree.
    pub is_zoomed: bool,
    /// Owning drawer side, if any.
    pub edge_dock: Option<DockSide>,
}
/// Host-supplied pane sizing constraints and container chrome insets.
///
/// Hosts never need to measure font or tab-text widths in core; they only declare
/// container chrome bands (e.g. tab bar height) and per-item [`PaneSizing`].
pub trait LayoutMetrics {
    /// Resolves sizing for this rendered context, falling back to item-only metrics.
    fn pane_sizing_for(&self, query: PaneSizingQuery) -> PaneSizing {
        self.pane_sizing(query.item)
    }
    /// Returns sizing constraints (`min`, `max`, `preferred`) for `item`'s content viewport.
    fn pane_sizing(&self, _item: ItemId) -> PaneSizing {
        PaneSizing::default()
    }

    /// Returns chrome insets for a container given [`ContainerChromeQuery`].
    fn chrome_insets(&self, query: ContainerChromeQuery, config: &LayoutConfig) -> ChromeInsets {
        match query.kind {
            ContainerChromeKind::TabsWithBar => config.tabs_chrome,
            ContainerChromeKind::Pane | ContainerChromeKind::TabsWithoutBar => ChromeInsets::ZERO,
        }
    }

    /// Returns the height of this contained floating frame's title bar in logical points.
    fn floating_title_height(&self, _query: FloatingChromeQuery<'_>, config: &LayoutConfig) -> f64 {
        config.floating_title_height
    }
}

/// Default [`LayoutMetrics`] using [`LayoutConfig`] defaults and unbounded pane sizing.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultMetrics;

impl LayoutMetrics for DefaultMetrics {}

/// Resolved `(rows, columns)` dimensions of a `Grid` container.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResolvedGridShape {
    /// Number of rows (`>= 1`).
    pub rows: usize,
    /// Number of columns (`>= 1`).
    pub columns: usize,
}

/// Resolves fixed or automatic grid dimensions from child count and offered bounds.
#[must_use]
pub fn resolve_grid_shape(
    shape: GridShape,
    child_count: usize,
    bounds: LogicalRect,
) -> ResolvedGridShape {
    match shape {
        GridShape::Fixed { rows, columns } => ResolvedGridShape {
            rows: rows.get(),
            columns: columns.get(),
        },
        GridShape::Auto => {
            let n = child_count.max(1);
            if n == 1 {
                return ResolvedGridShape {
                    rows: 1,
                    columns: 1,
                };
            }
            let aspect = if bounds.height() > 1e-6 {
                (bounds.width() / bounds.height()).clamp(0.25, 4.0)
            } else {
                1.0
            };
            let ideal_cols = ((n as f64) * aspect).sqrt().round().max(1.0) as usize;
            let columns = ideal_cols.min(n).max(1);
            let rows = n.div_ceil(columns).max(1);
            ResolvedGridShape { rows, columns }
        }
    }
}

/// Solved layout for one visible `Tabs` container.
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedTabs {
    /// Container node identity.
    pub node: NodeId,
    /// Owning root identity.
    pub root: RootId,
    /// Outer container bounds (header + content).
    pub bounds: LogicalRect,
    /// Header band where the host mounts its native `TabBar` (`None` when hidden by policy).
    pub header_bounds: Option<LogicalRect>,
    /// Header paint area after clipping to the root and enclosing containers.
    pub(crate) header_clip_bounds: Option<LogicalRect>,
    /// Content slot bounds below header.
    pub content_bounds: LogicalRect,
    /// Visible clip bounds for content (intersected with surface bounds for contained floats).
    pub content_clip: LogicalRect,
    /// Ordered tab members with visibility and selection state.
    pub members: Vec<TabMemberInfo>,
    /// Currently selected visible tab key, if any.
    pub selected: Option<TabKey>,
    /// Whether this container is the root's persistent central anchor.
    pub is_central: bool,
    /// Whether this container is currently zoomed.
    pub is_zoomed: bool,
    /// Whether this container belongs to a contained floating root.
    pub is_floating: bool,
    /// Whether any visible active tab can be closed under policy.
    pub can_close_active: bool,
    /// Whether this container can be zoomed under policy.
    pub can_zoom: bool,
}

impl SolvedTabs {
    /// Visible members in logical order, including inactive tabs.
    pub fn visible_members(&self) -> impl Iterator<Item = &TabMemberInfo> {
        self.members.iter().filter(|m| m.visible)
    }

    /// Whether another visible tab is available.
    pub fn is_switchable(&self) -> bool {
        self.visible_members().nth(1).is_some()
    }

    /// First visible tab key in logical order, if any.
    #[must_use]
    pub fn first_visible_key(&self) -> Option<TabKey> {
        self.visible_members().next().map(|m| m.key)
    }

    /// Last visible tab key in logical order, if any.
    #[must_use]
    pub fn last_visible_key(&self) -> Option<TabKey> {
        self.members.iter().rev().find(|m| m.visible).map(|m| m.key)
    }

    /// Moves by a signed offset with wraparound, skipping hidden members.
    /// Returns None when the starting key is absent or hidden.
    pub fn adjacent_visible_key(&self, current: TabKey, delta: isize) -> Option<TabKey> {
        let index = self.visible_members().position(|m| m.key == current)?;
        let count = self.visible_members().count();
        let offset = delta.unsigned_abs() % count;
        let next = if delta < 0 {
            index + count - offset
        } else {
            index + offset
        };
        self.visible_members().nth(next % count).map(|m| m.key)
    }

    /// Moves by a signed visual offset (`+1` = physical right, `-1` = physical left) with
    /// wraparound, skipping hidden members. Under [`LayoutDirection::Rtl`], visual steps move
    /// opposite to logical tab order. Returns `None` when `current` is absent or hidden.
    #[must_use]
    pub fn visual_adjacent_visible_key(
        &self,
        current: TabKey,
        visual_delta: isize,
        direction: LayoutDirection,
    ) -> Option<TabKey> {
        let index = self.visible_members().position(|m| m.key == current)?;
        let count = self.visible_members().count();
        let offset = visual_delta.unsigned_abs() % count;
        let move_backward = match direction {
            LayoutDirection::Ltr => visual_delta < 0,
            LayoutDirection::Rtl => visual_delta > 0,
        };
        let next = if move_backward {
            index + count - offset
        } else {
            index + offset
        };
        self.visible_members().nth(next % count).map(|m| m.key)
    }

    /// Selects visible members using the same rules as the live model.
    pub fn matching_keys(
        &self,
        selection: crate::TabSelection,
        direction: LayoutDirection,
    ) -> Vec<TabKey> {
        crate::select_tab_keys(&self.members, selection, direction)
    }
}

/// Resolves a full-member insertion gap from ascending visible ordinals and a contiguous
/// measured subset in logical flow order. Flip X for RTL before calling. Equality advances
/// past a midpoint. After the mounted range the next visible ordinal wins, or the end of
/// the full list including trailing hidden members. Empty or unmounted strips return
/// `member_count`. Hosts should estimate or reject unmounted strips before calling.
#[must_use]
pub fn resolve_tab_gap_index(
    member_count: usize,
    visible_ordinals: &[usize],
    mounted_midpoints: &[(usize, f64)],
    position: f64,
) -> usize {
    if visible_ordinals.is_empty() || mounted_midpoints.is_empty() {
        return member_count;
    }
    let gap = mounted_midpoints.partition_point(|&(_, midpoint)| midpoint <= position);
    if let Some(&(ordinal, _)) = mounted_midpoints.get(gap) {
        return ordinal.min(member_count);
    }
    let last = mounted_midpoints[gap - 1].0;
    let next = visible_ordinals.partition_point(|&ordinal| ordinal <= last);
    visible_ordinals
        .get(next)
        .copied()
        .unwrap_or(member_count)
        .min(member_count)
}

/// Solved layout for one active application pane viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolvedPane {
    /// Host constraints used by this frame.
    pub sizing: PaneSizing,
    /// Whether the content slot falls short of the host minimum before clamping.
    pub overflowed: bool,
    /// Application item identity.
    pub item: ItemId,
    /// Immediate container node (`Pane` or `Tabs`).
    pub node: NodeId,
    /// Owning root identity.
    pub root: RootId,
    /// Enclosing solved `Tabs` container, absent for bare panes and item zoom.
    pub tabs_node: Option<NodeId>,
    pub(crate) is_bare_pane: bool,
    /// Full content allocation rectangle (preserve this size so contained floats clip rather than shrink).
    pub layout_bounds: LogicalRect,
    /// Visible clip rectangle in surface-local logical coordinates.
    pub clip_bounds: LogicalRect,
}

/// Solved layout for one resizable divider between split siblings or shared grid tracks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolvedSplitter {
    /// Structural divider identity.
    pub id: SplitterId,
    /// Owning root identity.
    pub root: RootId,
    /// Axis perpendicular to the divider (`Horizontal` = vertical bar dividing left/right).
    pub axis: Axis,
    /// Visual draw rectangle for the divider line.
    pub draw_bounds: LogicalRect,
    /// Expanded pointer hit rectangle centered on `draw_bounds`.
    pub hit_bounds: LogicalRect,
    /// Bounds of the child/track immediately before the divider.
    pub before_bounds: LogicalRect,
    /// Bounds of the child/track immediately after the divider.
    pub after_bounds: LogicalRect,
    /// Whether policy and overflow state permit resizing this divider.
    pub operable: bool,
}

/// Solved layout for an atomic multi-arm junction where orthogonal splitters meet.
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedJunction {
    /// Canonical junction identity.
    pub id: JunctionId,
    /// Pointer hit rectangle centered on the intersection.
    pub hit_bounds: LogicalRect,
    /// Whether any incident arm resizes horizontally.
    pub has_horizontal: bool,
    /// Whether any incident arm resizes vertically.
    pub has_vertical: bool,
    /// Whether every incident arm is operable.
    pub operable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SolvedGridEmptyCell {
    pub(crate) root: RootId,
    pub(crate) grid: NodeId,
    pub(crate) bounds: LogicalRect,
}

/// Solved geometry for one root subtree (main area, edge dock, or floating root).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SolvedTree {
    measured: FastMap<NodeId, measure::ResolvedBounds>,
    /// Owning root bounds.
    pub bounds: Option<LogicalRect>,
    /// Visible `Tabs` containers in paint order.
    pub tabs: Vec<SolvedTabs>,
    /// Active application pane viewports in paint order.
    pub panes: Vec<SolvedPane>,
    /// Resizable split/grid dividers.
    pub splitters: Vec<SolvedSplitter>,
    /// Multi-arm orthogonal splitter junctions.
    pub junctions: Vec<SolvedJunction>,
    /// All solved container bounds keyed by `NodeId` (used by targeting & resize).
    pub node_bounds: BTreeMap<NodeId, LogicalRect>,
    /// Resolved grid shapes for every active `Grid` node.
    pub grid_shapes: BTreeMap<NodeId, ResolvedGridShape>,
    pub(crate) empty_grid_cells: Vec<SolvedGridEmptyCell>,
}

impl SolvedTree {
    /// First operable divider at this point in solved order.
    pub fn splitter_at(&self, point: LogicalPoint) -> Option<&SolvedSplitter> {
        self.splitters
            .iter()
            .find(|s| s.operable && s.hit_bounds.contains(point))
    }
    /// First operable junction at this point in solved order.
    pub fn junction_at(&self, point: LogicalPoint) -> Option<&SolvedJunction> {
        self.junctions
            .iter()
            .find(|j| j.operable && j.hit_bounds.contains(point))
    }
}

/// Solved layout for one collapsible edge drawer.
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedEdgeDock {
    /// Reservation or overlay mode.
    pub mode: crate::EdgeDockMode,
    /// Whether the current policy permits switching to the opposite mode.
    pub allow_mode_change: bool,
    pub(crate) allow_toggle: bool,
    pub(crate) model_open: bool,
    pub(crate) allocated_gap: f64,
    /// Logical edge side.
    pub side: DockSide,
    /// Physical edge side under the current [`LayoutDirection`].
    pub physical_side: DockSide,
    /// Owning root identity.
    pub root: RootId,
    /// Whether the drawer is currently open in this solved frame.
    pub open: bool,
    /// Whether the drawer's persisted model intent is open, but it was temporarily collapsed
    /// during this frame by [`crate::EdgeDockSpec::auto_collapse_below_main_min`] because the surface
    /// was too narrow/short for the main stage minimum size.
    ///
    /// Skins and hosts MUST check this flag before invoking [`crate::Dockspace::toggle_edge_dock`]
    /// on the collapsed strip so clicking an auto-collapsed strip does not flip the persisted
    /// `open` intent to `false`.
    pub auto_collapsed: bool,
    /// Whether the drawer can be collapsed.
    pub collapsible: bool,
    /// Outer drawer bounds (or collapsed strip bounds when closed).
    pub bounds: LogicalRect,
    /// Resize handle hit rectangle along the inner boundary (`None` when closed without strip).
    pub resize_handle: Option<LogicalRect>,
    /// Collapsed strip bounds when `!open && collapsed_strip_extent > 0`.
    pub collapsed_strip_bounds: Option<LogicalRect>,
    /// Solved drawer content tree when open.
    pub tree: Option<SolvedTree>,
}

/// One resize edge hitbox along a contained floating frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResizeEdgeSlot {
    /// Cardinal or diagonal resize edge.
    pub edge: ResizeEdge,
    /// Pointer hit rectangle in surface-local coordinates.
    pub hit_bounds: LogicalRect,
    /// Whether resizing is enabled by policy.
    pub operable: bool,
}

/// Content represented by the floating frame title.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FloatingTitleTarget {
    /// The title replaces the sole visible root tab's header.
    Tab {
        /// Root tab container.
        tabs: NodeId,
        /// Visible member.
        key: TabKey,
    },
    /// A bare root pane.
    Pane(ItemId),
}

/// Solved layout for one contained floating window in back-to-front Z-order.
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedFloating {
    /// Stable floating presentation identity.
    pub id: FloatingId,
    /// Owning root identity.
    pub root: RootId,
    /// Z-order index (`0` is backmost).
    pub z_order: usize,
    /// Whether this floating window is currently frontmost.
    pub is_frontmost: bool,
    /// Optional floating frame title.
    pub title: Option<String>,
    /// Outer frame bounds (may extend partially outside the surface).
    pub outer_bounds: LogicalRect,
    /// Visible clip bounds intersected with the surface rectangle.
    pub clip_bounds: LogicalRect,
    pub(crate) title_target: Option<FloatingTitleTarget>,
    /// Draggable title bar rectangle.
    pub title_bounds: LogicalRect,
    /// Inner content rectangle below title bar and inside borders.
    pub content_bounds: LogicalRect,
    /// All 8 resize edge hitboxes (corners first).
    pub resize_edges: [ResizeEdgeSlot; 8],
    /// Solved root tree inside `content_bounds`.
    pub tree: SolvedTree,
}

impl SolvedFloating {
    /// Portion of the title inside the visible frame.
    pub fn visible_title_bounds(&self) -> Option<LogicalRect> {
        self.title_bounds.intersect(self.clip_bounds)
    }

    /// First operable resize edge, with corners taking priority.
    pub fn resize_edge_at(&self, point: LogicalPoint) -> Option<ResizeEdge> {
        self.resize_edges
            .iter()
            .find(|slot| slot.operable && slot.hit_bounds.contains(point))
            .map(|slot| slot.edge)
    }

    /// Content represented by this frame's title, if any.
    pub const fn title_target(&self) -> Option<FloatingTitleTarget> {
        self.title_target
    }
}

/// Scope of a drop-guide button cluster.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GuideClusterScope {
    /// Local 5-way cluster centered on the hovered pane/tabs container.
    LocalNode(NodeId),
    /// Outer 4-way edge cluster anchored to a root's perimeter.
    OuterRoot(RootId),
    /// Center-only cluster on an empty surface or empty central anchor.
    EmptySurface(SurfaceId),
}

/// One interactive drop-guide button inside a [`DropGuideCluster`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropGuideButton {
    /// Drop direction represented by this button.
    pub zone: DropZone,
    /// Physical edge corresponding to `zone` under the current [`LayoutDirection`], or `None` for `Center`.
    pub physical_side: Option<DockSide>,
    /// Visual draw and hit rectangle.
    pub bounds: LogicalRect,
    /// Resulting preview rectangle if dropped onto this button.
    pub preview_bounds: LogicalRect,
    /// Whether the pointer is currently targeting this button.
    pub active: bool,
    /// Whether policy allows dropping the current payload here.
    pub enabled: bool,
}

/// One cluster of drop-guide buttons rendered during an internal or external drag.
#[derive(Clone, Debug, PartialEq)]
pub struct DropGuideCluster {
    /// What region this cluster targets.
    pub scope: GuideClusterScope,
    /// Owning root, if any.
    pub root: Option<RootId>,
    /// Buttons in canonical paint order.
    pub buttons: Vec<DropGuideButton>,
}

/// Visual insertion marker when hovering a tab bar during tab drag or external drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabGapIndicator {
    /// Target `Tabs` container.
    pub tabs_node: NodeId,
    /// Insertion index (`0..=tab_count`).
    pub index: usize,
    /// Header bounds of the target tab bar.
    pub header_bounds: LogicalRect,
}

impl SolvedEdgeDock {
    /// Whether this drawer overlays the main tree.
    pub const fn is_island(&self) -> bool {
        matches!(self.mode, crate::EdgeDockMode::Island)
    }

    /// Whether a toggle would request an open drawer.
    pub const fn can_expand(&self) -> bool {
        !self.model_open && !self.auto_collapsed && self.allow_toggle
    }

    /// Whether a toggle would request a closed drawer, independent of animation.
    pub const fn can_collapse(&self) -> bool {
        self.model_open && self.collapsible && self.allow_toggle
    }

    /// Whether a toggle can change the model's open intent.
    pub const fn can_toggle(&self) -> bool {
        self.can_expand() || self.can_collapse()
    }

    /// Paint layer used by this drawer in the current frame.
    pub const fn owner(&self) -> SurfaceHitOwner {
        if self.is_island() {
            SurfaceHitOwner::IslandEdge(self.root)
        } else {
            SurfaceHitOwner::DockedEdge(self.root)
        }
    }
}

/// Paint layer owning a pointer sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SurfaceHitOwner {
    /// Main work area, including an empty main tree.
    Main,
    /// Drawer reserving space outside the main area.
    DockedEdge(RootId),
    /// Drawer above the main area.
    IslandEdge(RootId),
    /// Contained floating frame.
    Floating(FloatingId),
}

impl SurfaceHitOwner {
    /// Floating frame identity for a floating layer.
    pub const fn floating(self) -> Option<FloatingId> {
        if let Self::Floating(id) = self {
            Some(id)
        } else {
            None
        }
    }
}

/// One focusable top-level region on a solved surface (main stage, open edge drawer,
/// or contained floating frame) for region-level keyboard cycling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SurfaceRegion {
    /// Paint and hit-test layer owning this region.
    pub owner: SurfaceHitOwner,
    /// Preferred focusable container node (`Tabs` or bare `Pane`) inside this region.
    pub focus_node: NodeId,
    /// Contained floating frame to raise when focusing this region, if it is not frontmost.
    pub raise_floating: Option<FloatingId>,
}

/// Active drag / external-drag feedback overlay solved for a surface.
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedOverlay {
    /// Layer owning the active drop preview or tab gap.
    pub target_owner: Option<SurfaceHitOwner>,
    /// Visible drop-guide clusters on this surface.
    pub guide_clusters: Vec<DropGuideCluster>,
    /// Translucent target drop preview rectangle (animated when `motion` is enabled).
    pub drop_preview: Option<LogicalRect>,
    /// Contained floating preview outline when dragging to float.
    pub floating_preview: Option<LogicalRect>,
    /// Active tab-bar insertion slot indicator.
    pub tab_gap: Option<TabGapIndicator>,
    /// Whether the current drag originates from an external data drag (`AnyDrag`).
    pub is_external_drag: bool,
    /// Whether the active drag has a resolved drop target.
    pub drop_allowed: bool,
    /// Progress toward selecting the hovered inactive tab.
    pub hovered_tab_dwell: Option<TabDwellIndicator>,
}

impl SolvedOverlay {
    /// Floating frame owning the preview or gap.
    pub const fn target_floating(&self) -> Option<FloatingId> {
        match self.target_owner {
            Some(owner) => owner.floating(),
            None => None,
        }
    }

    /// Empty feedback for an invalid drop.
    pub fn rejected() -> Self {
        Self {
            drop_allowed: false,
            ..Self::default()
        }
    }

    /// Empty feedback for an invalid external drop.
    pub fn external_rejected() -> Self {
        Self {
            is_external_drag: true,
            ..Self::rejected()
        }
    }

    /// Feedback for a validated insertion gap on the given layer.
    pub fn for_tab_gap(owner: SurfaceHitOwner, gap: TabGapIndicator) -> Self {
        Self {
            target_owner: Some(owner),
            tab_gap: Some(gap),
            ..Self::default()
        }
    }
}

impl Default for SolvedOverlay {
    fn default() -> Self {
        Self {
            guide_clusters: Vec::new(),
            drop_preview: None,
            floating_preview: None,
            tab_gap: None,
            is_external_drag: false,
            target_owner: None,
            drop_allowed: true,
            hovered_tab_dwell: None,
        }
    }
}

/// Progress toward activating an inactive tab while a drag hovers over it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabDwellIndicator {
    /// Container owning the hovered tab.
    pub tabs_node: NodeId,
    /// Hovered inactive tab.
    pub tab: TabKey,
    /// Fraction of the dwell interval that has elapsed (`0.0..=1.0`).
    pub progress: f32,
}

/// Complete solved geometry for one logical surface in a single frame.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceLayout {
    /// Work rectangle after surface padding and before drawer reservations.
    pub padded_bounds: LogicalRect,
    /// Solved surface identifier.
    pub surface: SurfaceId,
    /// Offered surface bounds in logical coordinates.
    pub bounds: LogicalRect,
    /// Effective horizontal layout flow direction.
    pub direction: LayoutDirection,
    /// Remaining main area rectangle after subtracting open/collapsed edge docks.
    pub main_bounds: LogicalRect,
    /// Active zoom target on this surface, if any.
    pub zoomed: Option<ZoomTarget>,
    /// Solved collapsible edge drawers.
    pub edge_docks: Vec<SolvedEdgeDock>,
    pub(crate) main_root: Option<RootId>,
    /// Solved main root tree (or zoomed subtree filling `main_bounds`).
    pub main: Option<SolvedTree>,
    /// Solved contained floating frames in back-to-front Z-order.
    pub contained: Vec<SolvedFloating>,
    /// Active drag or external-drag feedback overlay, if any.
    pub overlay: Option<SolvedOverlay>,
    /// Whether geometry or tab dwell feedback needs another motion frame.
    pub motion_active: bool,
    /// `true` when minimum pane or root constraints could not fit inside `bounds` (clipped or compressed).
    pub overflowed: bool,
    /// Aggregated minimum logical surface size required to satisfy the main root and all user-open edge docks without degradation.
    pub min_required_size: LogicalSize,
    /// Edge docks that were temporarily auto-collapsed this frame because `auto_collapse_below_main_min` was enabled.
    pub auto_collapsed_edge_docks: Vec<DockSide>,
}

impl SurfaceLayout {
    pub(crate) fn measured(&self, id: NodeId) -> Option<measure::ResolvedBounds> {
        self.trees().find_map(|t| t.measured.get(&id).copied())
    }
    pub(crate) fn grid_shapes(
        &self,
        frozen: &BTreeMap<NodeId, ResolvedGridShape>,
    ) -> BTreeMap<NodeId, ResolvedGridShape> {
        let mut shapes = frozen.clone();
        for tree in self.trees() {
            shapes.extend(&tree.grid_shapes);
        }
        shapes
    }

    fn trees(&self) -> impl Iterator<Item = &SolvedTree> {
        let drawers = |island| {
            self.edge_docks
                .iter()
                .filter(move |dock| dock.is_island() == island)
                .filter_map(|dock| dock.tree.as_ref())
        };
        drawers(false)
            .chain(self.main.iter())
            .chain(drawers(true))
            .chain(self.contained.iter().map(|frame| &frame.tree))
    }

    /// Returns the frontmost layer at a surface-local point, including opaque collapsed strips.
    pub fn topmost_hit_owner(&self, point: LogicalPoint) -> Option<SurfaceHitOwner> {
        self.hit_owner_at(point, None)
    }

    pub(crate) fn hit_owner_at(
        &self,
        point: LogicalPoint,
        excluded: Option<DragSource>,
    ) -> Option<SurfaceHitOwner> {
        for frame in self.contained.iter().rev() {
            if frame.clip_bounds.contains(point)
                && excluded != Some(DragSource::Floating(frame.id))
                && excluded != Some(DragSource::Root(frame.root))
            {
                return Some(SurfaceHitOwner::Floating(frame.id));
            }
        }
        for island in [true, false] {
            if let Some(dock) = self.edge_docks.iter().rev().find(|dock| {
                dock.is_island() == island
                    && (dock.open || dock.collapsed_strip_bounds.is_some())
                    && dock.bounds.contains(point)
                    && excluded != Some(DragSource::Root(dock.root))
            }) {
                return Some(dock.owner());
            }
        }
        self.main_bounds
            .contains(point)
            .then_some(SurfaceHitOwner::Main)
    }

    /// Frontmost layer after removing a dragged frame or drawer from hit testing.
    pub fn hit_owner_excluding(
        &self,
        point: LogicalPoint,
        excluded: DragSource,
    ) -> Option<SurfaceHitOwner> {
        self.hit_owner_at(point, Some(excluded))
    }

    /// Layer displaying this root. Zoom presents only the zoomed target's root as main.
    pub fn owner_for_root(&self, root: RootId) -> Option<SurfaceHitOwner> {
        if let Some(frame) = self.contained.iter().find(|frame| frame.root == root) {
            return Some(SurfaceHitOwner::Floating(frame.id));
        }
        if let Some(dock) = self.edge_docks.iter().find(|dock| dock.root == root) {
            return Some(dock.owner());
        }
        (self.main_root == Some(root)).then_some(SurfaceHitOwner::Main)
    }

    /// Current clip of this layer, including closed drawer strips.
    pub fn owner_clip(&self, owner: SurfaceHitOwner) -> Option<LogicalRect> {
        match owner {
            SurfaceHitOwner::Main => Some(self.main_bounds),
            SurfaceHitOwner::Floating(id) => self
                .contained
                .iter()
                .find(|f| f.id == id)
                .map(|f| f.clip_bounds),
            SurfaceHitOwner::IslandEdge(_) | SurfaceHitOwner::DockedEdge(_) => self
                .edge_docks
                .iter()
                .find(|dock| dock.owner() == owner)
                .map(|dock| dock.bounds),
        }
    }

    /// Tree on the exact requested layer. Closed strips have no tree.
    pub fn owner_tree(&self, owner: SurfaceHitOwner) -> Option<&SolvedTree> {
        match owner {
            SurfaceHitOwner::Main => self.main.as_ref(),
            SurfaceHitOwner::Floating(id) => self
                .contained
                .iter()
                .find(|frame| frame.id == id)
                .map(|frame| &frame.tree),
            SurfaceHitOwner::IslandEdge(_) | SurfaceHitOwner::DockedEdge(_) => self
                .edge_docks
                .iter()
                .find(|dock| dock.owner() == owner && dock.open)?
                .tree
                .as_ref(),
        }
    }

    /// Tests coverage by the union of opaque layers painted above `owner`.
    pub fn is_rect_fully_occluded_by_upper_layers(
        &self,
        rect: LogicalRect,
        owner: SurfaceHitOwner,
    ) -> bool {
        self.is_rect_fully_occluded_by_upper_layers_excluding(rect, owner, None)
    }

    pub(crate) fn upper_layer_bounds(
        &self,
        owner: SurfaceHitOwner,
        excluded_source: Option<DragSource>,
    ) -> impl Iterator<Item = LogicalRect> + '_ {
        let islands = self
            .edge_docks
            .iter()
            .filter(|dock| dock.is_island() && (dock.open || dock.collapsed_strip_bounds.is_some()))
            .filter(move |dock| excluded_source != Some(DragSource::Root(dock.root)))
            .map(|dock| (dock.owner(), dock.bounds));
        let frames = self
            .contained
            .iter()
            .filter(move |frame| {
                excluded_source != Some(DragSource::Floating(frame.id))
                    && excluded_source != Some(DragSource::Root(frame.root))
            })
            .map(|frame| (SurfaceHitOwner::Floating(frame.id), frame.clip_bounds));
        let mut above = matches!(
            owner,
            SurfaceHitOwner::Main | SurfaceHitOwner::DockedEdge(_)
        );
        islands.chain(frames).filter_map(move |(layer, cover)| {
            let visible = above.then_some(cover);
            above |= layer == owner;
            visible
        })
    }

    fn is_rect_fully_occluded_by_upper_layers_excluding(
        &self,
        rect: LogicalRect,
        owner: SurfaceHitOwner,
        excluded_source: Option<DragSource>,
    ) -> bool {
        if rect.width() <= 0. || rect.height() <= 0. {
            return false;
        }
        // This read-only query also runs outside a solve. Keep its scratch local to
        // the calling thread so shared layouts stay immutable and Sync.
        thread_local! {
            static COVERS: std::cell::RefCell<Vec<LogicalRect>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        COVERS.with_borrow_mut(|covers| {
            covers.clear();
            covers.extend(
                self.upper_layer_bounds(owner, excluded_source)
                    .filter_map(|r| rect.intersect(r)),
            );
            // Every slab uses the same Y ordering. Merge its active intervals in one pass.
            covers.sort_unstable_by(|a, b| a.y().total_cmp(&b.y()));
            let mut x = rect.x();
            while x < rect.max().x() {
                let mut next = rect.max().x();
                let mut y = rect.y();
                for cover in covers.iter() {
                    if cover.x() > x {
                        next = next.min(cover.x());
                    } else if cover.max().x() > x {
                        if cover.y() > y {
                            return false;
                        }
                        next = next.min(cover.max().x());
                        y = y.max(cover.max().y());
                    }
                }
                if y < rect.max().y() {
                    return false;
                }
                x = next;
            }
            true
        })
    }

    /// Iterates every active [`SolvedPane`] across edge docks, main tree, and contained floats in paint order.
    pub fn all_panes(&self) -> impl Iterator<Item = &SolvedPane> {
        self.trees().flat_map(|tree| &tree.panes)
    }

    /// Iterates every visible [`SolvedTabs`] container across edge docks, main tree, and contained floats in paint order.
    pub fn all_tabs(&self) -> impl Iterator<Item = &SolvedTabs> {
        self.trees().flat_map(|tree| &tree.tabs)
    }

    /// Active tab container in this frame.
    pub fn tabs(&self, node: NodeId) -> Option<&SolvedTabs> {
        self.all_tabs().find(|tabs| tabs.node == node)
    }

    /// Active pane in this frame.
    pub fn pane(&self, item: ItemId) -> Option<&SolvedPane> {
        self.all_panes().find(|pane| pane.item == item)
    }

    /// Source allocation used to size a drag preview.
    pub fn drag_source_bounds(&self, source: DragSource) -> Option<LogicalRect> {
        match source {
            DragSource::Floating(id) => self
                .contained
                .iter()
                .find(|f| f.id == id)
                .map(|f| f.outer_bounds),
            DragSource::Root(root) => match self.owner_for_root(root)? {
                SurfaceHitOwner::Floating(id) => self.drag_source_bounds(DragSource::Floating(id)),
                owner => self.owner_clip(owner),
            },
            DragSource::Tabs(tabs) => self.tabs(tabs).map(|t| t.bounds),
            DragSource::Tab { tabs, key } => self
                .tabs(tabs)
                .filter(|t| t.members.iter().any(|member| member.key == key))
                .map(|t| t.bounds),
            DragSource::Pane(node) => self
                .all_panes()
                .find(|p| p.node == node && p.is_bare_pane)
                .map(|p| p.layout_bounds),
        }
    }

    fn visible_in_root(
        &self,
        root: RootId,
        rect: LogicalRect,
        excluded_source: Option<DragSource>,
    ) -> bool {
        if self
            .edge_docks
            .iter()
            .any(|dock| dock.root == root && (!dock.open || dock.auto_collapsed))
        {
            return false;
        }
        let Some(owner) = self.owner_for_root(root) else {
            return false;
        };
        if excluded_source == Some(DragSource::Root(root))
            || matches!(owner, SurfaceHitOwner::Floating(id) if excluded_source == Some(DragSource::Floating(id)))
        {
            return false;
        }
        self.owner_clip(owner)
            .and_then(|clip| rect.intersect(clip))
            .is_some_and(|visible| {
                visible.width() > 0.5
                    && visible.height() > 0.5
                    && !self.is_rect_fully_occluded_by_upper_layers_excluding(
                        visible,
                        owner,
                        excluded_source,
                    )
            })
    }

    /// Whether an active pane has unoccluded content with both clipped dimensions
    /// greater than half a logical unit.
    pub fn is_pane_content_visible(&self, item: ItemId) -> bool {
        self.pane(item)
            .is_some_and(|pane| self.visible_in_root(pane.root, pane.clip_bounds, None))
    }

    fn tabs_focusable(&self, tabs: &SolvedTabs) -> bool {
        tabs.selected.is_some()
            && (tabs
                .header_clip_bounds
                .is_some_and(|header| self.visible_in_root(tabs.root, header, None))
                || self.visible_in_root(tabs.root, tabs.content_clip, None))
    }

    /// Whether the selected group exposes a header or content area.
    pub fn is_tabs_focusable(&self, node: NodeId) -> bool {
        self.tabs(node)
            .is_some_and(|tabs| self.tabs_focusable(tabs))
    }

    /// Whether this active pane can receive focus through its group or bare content.
    pub fn is_pane_focusable(&self, item: ItemId) -> bool {
        self.pane(item).is_some_and(|pane| match pane.tabs_node {
            Some(node) => self.is_tabs_focusable(node),
            None => self.visible_in_root(pane.root, pane.clip_bounds, None),
        })
    }

    /// Focusable groups in solved paint order, accounting for clipping and upper layers.
    pub fn focusable_tabs_nodes(&self) -> Vec<NodeId> {
        self.all_tabs()
            .filter(|tabs| self.tabs_focusable(tabs))
            .map(|tabs| tabs.node)
            .collect()
    }

    /// Whether the header is visible on its layer.
    pub fn has_visible_tab_header(&self, node: NodeId) -> bool {
        self.tab_header_visible(node, None)
    }

    /// Header visibility with the dragged layer removed.
    pub fn has_visible_tab_header_excluding(&self, node: NodeId, excluded: DragSource) -> bool {
        self.tab_header_visible(node, Some(excluded))
    }

    pub(crate) fn tab_header_visible(&self, node: NodeId, excluded: Option<DragSource>) -> bool {
        self.tabs(node).is_some_and(|tabs| {
            tabs.header_clip_bounds
                .is_some_and(|header| self.visible_in_root(tabs.root, header, excluded))
        })
    }

    /// Iterates every [`SolvedSplitter`] across edge docks, main tree, and contained floats.
    pub fn all_splitters(&self) -> impl Iterator<Item = &SolvedSplitter> {
        self.trees().flat_map(|tree| &tree.splitters)
    }

    /// Iterates every [`SolvedJunction`] across edge docks, main tree, and contained floats.
    pub fn all_junctions(&self) -> impl Iterator<Item = &SolvedJunction> {
        self.trees().flat_map(|tree| &tree.junctions)
    }

    /// Finds the solved bounds of `node` anywhere on this surface.
    #[must_use]
    pub fn node_bounds(&self, node: NodeId) -> Option<LogicalRect> {
        if let Some(main) = &self.main
            && let Some(rect) = main.node_bounds.get(&node)
        {
            return Some(*rect);
        }
        for fl in self.contained.iter().rev() {
            if let Some(rect) = fl.tree.node_bounds.get(&node) {
                return Some(*rect);
            }
        }
        for dock in &self.edge_docks {
            if let Some(tree) = &dock.tree
                && let Some(rect) = tree.node_bounds.get(&node)
            {
                return Some(*rect);
            }
        }
        None
    }
}

/// Solves a complete static [`SurfaceLayout`] without mutating the workspace.
#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_surface(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface_id: SurfaceId,
    bounds: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
    frozen: &FrozenLayout,
) -> Result<SurfaceLayout, DockError> {
    let mut buffers = SolveBuffers::default();
    let cached = buffers.cache.begin(metrics);
    solve_surface_into(
        tree,
        policy,
        config,
        surface_id,
        bounds,
        direction,
        &cached,
        frozen,
        &mut buffers.scratch,
        None,
        &mut buffers.heights,
    )
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn solve_surface_into(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface_id: SurfaceId,
    bounds: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
    frozen: &FrozenLayout,
    scratch: &mut buffers::SolverScratch,
    mut previous: Option<SurfaceLayout>,
    title_heights: &mut Vec<(FloatingId, f64)>,
) -> Result<SurfaceLayout, DockError> {
    title_heights.clear();
    let old_main = previous
        .as_mut()
        .and_then(|layout| layout.main.take())
        .unwrap_or_default();
    let frozen_grids = &frozen.grids;
    let surface = tree
        .surfaces
        .get(&surface_id)
        .ok_or(DockError::UnknownSurface(surface_id))?;

    let offered = bounds;
    let bounds = offered.inset(config.surface_padding)?;
    if let Some(zoom) = surface.zoomed {
        let mut main_root = None;
        let mut solved_main = old_main;
        let work = &mut scratch.work;
        work.begin(&mut solved_main, bounds);
        let mut overflowed = false;
        let mut req_w = 0.0_f64;
        let mut req_h = 0.0_f64;
        match zoom {
            ZoomTarget::Node(_) | ZoomTarget::Root(_) => {
                let target = match zoom {
                    ZoomTarget::Node(node) => tree
                        .find_surface_and_root_of_node(node)
                        .map(|(_, root)| (root, node)),
                    ZoomTarget::Root(root) => tree.roots.get(&root).map(|r| (root, r.node)),
                    ZoomTarget::Item(_) => None,
                };
                if let Some((root_id, node)) = target {
                    let root = &tree.roots[&root_id];
                    main_root = Some(root_id);
                    let chrome = RootChrome::new(surface, root);
                    let shapes = &mut scratch.main_shapes;
                    shapes.clear();
                    shapes.extend(frozen_grids);
                    precompute_grid_shapes(
                        tree, policy, config, chrome, node, bounds, metrics, shapes,
                    );
                    let memo = &mut scratch.main_memo;
                    memo.clear();
                    let mb = premeasure_node(
                        tree,
                        policy,
                        config,
                        chrome,
                        node,
                        metrics,
                        &|id| shapes.get(&id).copied(),
                        bounds,
                        memo,
                        &mut work.limits,
                    )
                    .bounds;
                    req_w = mb.min_w;
                    req_h = mb.min_h;
                    solve_node(
                        tree,
                        policy,
                        config,
                        chrome,
                        node,
                        root.allocation,
                        bounds,
                        bounds,
                        direction,
                        metrics,
                        shapes,
                        memo,
                        &mut solved_main,
                        &mut overflowed,
                        work,
                    )?;
                }
            }

            ZoomTarget::Item(item_id) => {
                if let Some(loc) = tree.item_location(item_id)
                    && loc.surface == surface.id
                    && loc.visible
                {
                    main_root = Some(loc.root);
                    let chrome = RootChrome::new(surface, &tree.roots[&loc.root]);
                    let insets = metrics.chrome_insets(
                        chrome.query(loc.node, ContainerChromeKind::Pane, Some(item_id), 1, false),
                        config,
                    );
                    let sizing = metrics.pane_sizing_for(chrome.pane(loc.node, item_id));
                    req_w = (sizing.width().minimum() + insets.horizontal()).min(f64::MAX);
                    req_h = (sizing.height().minimum() + insets.vertical()).min(f64::MAX);
                    if req_w > bounds.width() + 0.5 || req_h > bounds.height() + 0.5 {
                        overflowed = true;
                    }
                    let slot = apply_content_insets(bounds, insets)?;
                    let content = clamp_leaf_bounds(slot, sizing, config.overflow_policy)?;
                    let content_clip = content.clamp_to(slot.clamp_to(bounds));
                    work.record(&mut solved_main, loc.node, bounds);
                    solved_main.panes.push(SolvedPane {
                        item: item_id,
                        sizing,
                        overflowed: solve_tree::pane_overflows(slot, sizing),
                        node: loc.node,
                        root: loc.root,
                        tabs_node: None,
                        is_bare_pane: matches!(tree.nodes[&loc.node].kind, NodeKind::Pane { .. }),
                        layout_bounds: content,
                        clip_bounds: content_clip,
                    });
                }
            }
        }
        overflowed |= bounds.width() + 1e-6 < req_w || bounds.height() + 1e-6 < req_h;
        work.finish(&mut solved_main, config);
        let min_required_size = LogicalSize::new(
            (req_w.max(0.0) + config.surface_padding.horizontal()).min(f64::MAX),
            (req_h.max(0.0) + config.surface_padding.vertical()).min(f64::MAX),
        )
        .unwrap_or_else(|_| LogicalSize::new(0.0, 0.0).expect("zero size"));
        return Ok(SurfaceLayout {
            surface: surface_id,
            bounds: offered,
            padded_bounds: bounds,
            direction,
            main_bounds: bounds,
            zoomed: Some(zoom),
            edge_docks: Vec::new(),
            main_root,
            main: Some(solved_main),
            contained: Vec::new(),
            overlay: None,
            motion_active: false,
            overflowed,
            min_required_size,
            auto_collapsed_edge_docks: Vec::new(),
        });
    }

    let budget = solve_edge_dock_budget(
        tree, policy, config, surface, bounds, direction, metrics, frozen, None, scratch,
    )?;
    let main_bounds = budget.main_bounds;
    let mut overflowed = budget.overflowed;
    let mut solved_edge_docks = previous
        .as_mut()
        .map(|l| std::mem::take(&mut l.edge_docks))
        .unwrap_or_default();
    for (index, placement) in budget.placements.iter().enumerate() {
        let side = placement.dock.side;
        // Motion can reorder drawers while they switch between island and docked modes.
        if let Some(offset) = solved_edge_docks[index..]
            .iter()
            .position(|d| d.side == side)
        {
            solved_edge_docks.swap(index, index + offset);
        }
        let old = solved_edge_docks.get_mut(index).and_then(|d| d.tree.take());
        let solved = build_solved_edge_dock(
            tree,
            policy,
            config,
            surface,
            placement.dock,
            placement.open,
            budget.auto_collapsed.contains(&side),
            side.physical(direction),
            placement.bounds,
            placement.gap,
            if placement.dock.mode == crate::EdgeDockMode::Island {
                main_bounds.inset(config.island_inset)?
            } else {
                bounds
            },
            direction,
            metrics,
            frozen_grids,
            &mut overflowed,
            scratch,
            old,
        )?;
        if let Some(slot) = solved_edge_docks.get_mut(index) {
            *slot = solved;
        } else {
            solved_edge_docks.push(solved);
        }
    }
    solved_edge_docks.truncate(budget.placements.len());
    let main = if let Some(root) = surface.main_root.and_then(|id| tree.roots.get(&id)) {
        let mut solved = old_main;
        scratch.work.begin(&mut solved, main_bounds);
        solve_node(
            tree,
            policy,
            config,
            RootChrome::new(surface, root),
            root.node,
            root.allocation,
            main_bounds,
            main_bounds,
            direction,
            metrics,
            &scratch.main_shapes,
            &scratch.main_memo,
            &mut solved,
            &mut overflowed,
            &mut scratch.work,
        )?;
        scratch.work.finish(&mut solved, config);
        Some(solved)
    } else {
        None
    };

    // 4. Solve contained floating roots in back-to-front Z-order.
    let float_count = surface.contained.len();
    let mut contained = previous
        .as_mut()
        .map(|l| std::mem::take(&mut l.contained))
        .unwrap_or_default();
    for (z_order, fl) in surface.contained.iter().enumerate() {
        let Some(root) = tree.roots.get(&fl.root) else {
            continue;
        };
        let index = title_heights.len();
        if let Some(offset) = contained[index..].iter().position(|f| f.id == fl.id) {
            contained.swap(index, index + offset);
        }
        let old = contained
            .get_mut(index)
            .filter(|f| f.id == fl.id)
            .map(|f| (f.title.take(), std::mem::take(&mut f.tree)))
            .unwrap_or_default();
        let (solved_fl, requested_title_h) = solve_floating(
            tree,
            policy,
            config,
            surface,
            root,
            fl.id,
            z_order,
            z_order + 1 == float_count,
            fl.bounds,
            bounds,
            direction,
            metrics,
            Some(frozen_grids),
            scratch,
            old,
        )?;
        if contained.get(index).is_some_and(|f| f.id == fl.id) {
            contained[index] = solved_fl;
        } else {
            contained.insert(index, solved_fl);
        }
        title_heights.push((fl.id, requested_title_h));
    }

    contained.truncate(title_heights.len());
    let mut collapsed = previous
        .map(|l| l.auto_collapsed_edge_docks)
        .unwrap_or_default();
    collapsed.clear();
    collapsed.extend_from_slice(&budget.auto_collapsed);
    Ok(SurfaceLayout {
        surface: surface_id,
        bounds: offered,
        padded_bounds: bounds,
        direction,
        main_root: surface.main_root,
        main_bounds,
        zoomed: None,
        edge_docks: solved_edge_docks,
        main,
        contained,
        overlay: None,
        motion_active: false,
        overflowed,
        min_required_size: budget.min_required_size,
        auto_collapsed_edge_docks: collapsed,
    })
}

/// Fast non-cryptographic hasher for short-lived solver-internal integer maps (`NodeId`, grid cells).
#[derive(Clone, Copy, Debug, Default)]
struct FastBuildHasher;

#[derive(Default)]
struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn write_i64(&mut self, i: i64) {
        self.write_u64(i as u64);
    }
}

impl BuildHasher for FastBuildHasher {
    type Hasher = FastHasher;

    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        FastHasher(0)
    }
}

type FastMap<K, V> = HashMap<K, V, FastBuildHasher>;
