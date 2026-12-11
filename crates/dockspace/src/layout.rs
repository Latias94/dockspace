//! Pure deterministic constraint-respecting spatial layout solver.

use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hasher};

/// Fast non-cryptographic hasher for short-lived solver-internal integer maps (`NodeId`, grid cells).
#[derive(Clone, Copy, Default)]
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

#[inline]
fn fast_map_with_capacity<K, V>(cap: usize) -> FastMap<K, V> {
    HashMap::with_capacity_and_hasher(cap, FastBuildHasher)
}

use crate::error::DockError;
use crate::geometry::{
    Axis, ChromeInsets, DockSide, DropZone, LayoutDirection, LogicalPoint, LogicalRect,
    LogicalSize, PaneSizing, ResizeEdge,
};
use crate::ids::{FloatingId, ItemId, JunctionId, NodeId, RootId, SplitterId, SurfaceId, TabKey};
use crate::model::{GridShape, RootAllocation, TabMemberInfo, ZoomTarget};
use crate::policy::{DockPolicy, LayoutConfig, PaneOverflowPolicy, TabBarVisibility};
use crate::tree::{EdgeDock, NodeKind, Root, SplitChild, Surface, WorkspaceTree};

#[cfg(feature = "motion")]
mod animation;
#[cfg(feature = "motion")]
pub(crate) use animation::MotionTracker;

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

#[derive(Clone, Copy)]
pub(crate) struct RootChrome {
    surface: SurfaceId,
    root: RootId,
    root_node: NodeId,
    is_floating: bool,
    has_floating_title_bar: bool,
    edge_dock: Option<DockSide>,
    zoom: Option<ZoomTarget>,
}

impl RootChrome {
    pub(crate) fn new(surface: &Surface, root: &Root) -> Self {
        Self {
            surface: surface.id,
            root: root.id,
            root_node: root.node,
            is_floating: surface.contained.iter().any(|frame| frame.root == root.id),
            has_floating_title_bar: false,
            edge_dock: surface
                .edge_docks
                .values()
                .find(|dock| dock.root == root.id)
                .map(|d| d.side),
            zoom: surface.zoomed,
        }
    }

    fn with_floating_title_bar(mut self, title: LogicalRect, clip: LogicalRect) -> Self {
        self.has_floating_title_bar = title.intersect(clip).is_some();
        self
    }

    pub(crate) fn query(
        self,
        node: NodeId,
        kind: ContainerChromeKind,
        active_item: Option<ItemId>,
        visible_tab_count: usize,
        is_central: bool,
    ) -> ContainerChromeQuery {
        ContainerChromeQuery {
            node,
            surface: self.surface,
            root: self.root,
            is_central,
            is_floating: self.is_floating,
            is_zoomed: matches!(self.zoom, Some(ZoomTarget::Node(id)) if id == node)
                || matches!(self.zoom, Some(ZoomTarget::Root(id)) if id == self.root),
            edge_dock: self.edge_dock,
            kind,
            active_item,
            visible_tab_count,
        }
    }

    fn show_tab_bar(
        self,
        policy: &DockPolicy,
        node: NodeId,
        active_item: Option<ItemId>,
        visible_count: usize,
    ) -> bool {
        if self.zoom == Some(ZoomTarget::Node(node)) {
            return true;
        }
        if self.has_floating_title_bar
            && policy.auto_hide_single_floating_tab_bar
            && node == self.root_node
            && visible_count <= 1
        {
            return false;
        }
        should_show_tab_bar(
            policy.effective_tab_bar_visibility(active_item),
            visible_count,
        )
    }
}

/// Host-supplied pane sizing constraints and container chrome insets.
///
/// Hosts never need to measure font or tab-text widths in core; they only declare
/// container chrome bands (e.g. tab bar height) and per-item [`PaneSizing`].
pub trait LayoutMetrics {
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

/// Composed bottom-up axis bounds for one subtree node.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ResolvedBounds {
    pub(crate) min_w: f64,
    pub(crate) max_w: Option<f64>,
    pub(crate) pref_w: Option<f64>,
    pub(crate) min_h: f64,
    pub(crate) max_h: Option<f64>,
    pub(crate) pref_h: Option<f64>,
}

impl ResolvedBounds {
    pub(crate) fn axis_min(self, axis: Axis) -> f64 {
        match axis {
            Axis::Horizontal => self.min_w,
            Axis::Vertical => self.min_h,
        }
    }

    pub(crate) fn axis_max(self, axis: Axis) -> Option<f64> {
        match axis {
            Axis::Horizontal => self.max_w,
            Axis::Vertical => self.max_h,
        }
    }

    pub(crate) fn axis_pref(self, axis: Axis) -> Option<f64> {
        match axis {
            Axis::Horizontal => self.pref_w,
            Axis::Vertical => self.pref_h,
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

/// Solved layout for one active application pane viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolvedPane {
    /// Application item identity.
    pub item: ItemId,
    /// Immediate container node (`Pane` or `Tabs`).
    pub node: NodeId,
    /// Owning root identity.
    pub root: RootId,
    /// Enclosing `Tabs` container if inside tabs, or `None` for a bare `Pane`.
    pub tabs_node: Option<NodeId>,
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

/// Solved geometry for one root subtree (main area, edge dock, or floating root).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SolvedTree {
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
}

/// Solved layout for one collapsible edge drawer.
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedEdgeDock {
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
    /// Draggable title bar rectangle.
    pub title_bounds: LogicalRect,
    /// Inner content rectangle below title bar and inside borders.
    pub content_bounds: LogicalRect,
    /// All 8 resize edge hitboxes (corners first).
    pub resize_edges: [ResizeEdgeSlot; 8],
    /// Solved root tree inside `content_bounds`.
    pub tree: SolvedTree,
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

/// Active drag / external-drag feedback overlay solved for a surface.
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedOverlay {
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
    /// Contained floating frame owning the drop preview or tab gap, when applicable.
    pub target_floating: Option<FloatingId>,
    /// Whether the active drag has a resolved drop target.
    pub drop_allowed: bool,
    /// Progress toward selecting the hovered inactive tab.
    pub hovered_tab_dwell: Option<TabDwellIndicator>,
}

impl Default for SolvedOverlay {
    fn default() -> Self {
        Self {
            guide_clusters: Vec::new(),
            drop_preview: None,
            floating_preview: None,
            tab_gap: None,
            is_external_drag: false,
            target_floating: None,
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
    /// Iterates every active [`SolvedPane`] across edge docks, main tree, and contained floats in paint order.
    pub fn all_panes(&self) -> impl Iterator<Item = &SolvedPane> {
        self.edge_docks
            .iter()
            .filter_map(|d| d.tree.as_ref())
            .flat_map(|t| t.panes.iter())
            .chain(self.main.iter().flat_map(|t| t.panes.iter()))
            .chain(self.contained.iter().flat_map(|f| f.tree.panes.iter()))
    }

    /// Iterates every visible [`SolvedTabs`] container across edge docks, main tree, and contained floats in paint order.
    pub fn all_tabs(&self) -> impl Iterator<Item = &SolvedTabs> {
        self.edge_docks
            .iter()
            .filter_map(|d| d.tree.as_ref())
            .flat_map(|t| t.tabs.iter())
            .chain(self.main.iter().flat_map(|t| t.tabs.iter()))
            .chain(self.contained.iter().flat_map(|f| f.tree.tabs.iter()))
    }

    /// Returns the tab groups with a visible member and on-screen bounds in solved paint order.
    ///
    /// Unlike [`crate::Dockspace::focusable_tabs_nodes`], this excludes edge drawers
    /// auto-collapsed in this frame.
    pub fn focusable_tabs_nodes(&self) -> Vec<NodeId> {
        self.all_tabs()
            .filter(|tabs| {
                tabs.selected.is_some()
                    && tabs.bounds.intersect(self.bounds).is_some()
                    && !self
                        .edge_docks
                        .iter()
                        .any(|dock| dock.root == tabs.root && dock.auto_collapsed)
            })
            .map(|tabs| tabs.node)
            .collect()
    }

    pub(crate) fn has_visible_tab_header(&self, node: NodeId) -> bool {
        let Some(tabs) = self.all_tabs().find(|tabs| tabs.node == node) else {
            return false;
        };
        if self
            .edge_docks
            .iter()
            .any(|dock| dock.root == tabs.root && dock.auto_collapsed)
        {
            return false;
        }
        let clip = self
            .contained
            .iter()
            .find(|frame| frame.root == tabs.root)
            .map_or(self.bounds, |frame| frame.clip_bounds);
        tabs.header_bounds
            .is_some_and(|header| header.intersect(clip).is_some())
    }

    /// Iterates every [`SolvedSplitter`] across edge docks, main tree, and contained floats.
    pub fn all_splitters(&self) -> impl Iterator<Item = &SolvedSplitter> {
        self.edge_docks
            .iter()
            .filter_map(|d| d.tree.as_ref())
            .flat_map(|t| t.splitters.iter())
            .chain(self.main.iter().flat_map(|t| t.splitters.iter()))
            .chain(self.contained.iter().flat_map(|f| f.tree.splitters.iter()))
    }

    /// Iterates every [`SolvedJunction`] across edge docks, main tree, and contained floats.
    pub fn all_junctions(&self) -> impl Iterator<Item = &SolvedJunction> {
        self.edge_docks
            .iter()
            .filter_map(|d| d.tree.as_ref())
            .flat_map(|t| t.junctions.iter())
            .chain(self.main.iter().flat_map(|t| t.junctions.iter()))
            .chain(self.contained.iter().flat_map(|f| f.tree.junctions.iter()))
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

/// Pre-computes `GridShape::Auto` dimensions top-down from pre-allocated node slots once per solve pass
/// so measurement and placement always agree on the exact same grid shape (ADR-0008).
#[allow(clippy::too_many_arguments)]
fn precompute_grid_shapes(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    chrome: RootChrome,
    node_id: NodeId,
    offered: LogicalRect,
    metrics: &dyn LayoutMetrics,
    shapes: &mut BTreeMap<NodeId, ResolvedGridShape>,
) {
    let Some(node) = tree.nodes.get(&node_id) else {
        return;
    };
    match &node.kind {
        NodeKind::Pane { .. } => {}
        NodeKind::Tabs {
            children,
            selected,
            central,
            ..
        } => {
            let visible_count = children
                .iter()
                .filter(|e| tree.is_tab_key_visible(e.key))
                .count();
            let active = children
                .get(*selected)
                .filter(|e| tree.is_tab_key_visible(e.key))
                .or_else(|| children.iter().find(|e| tree.is_tab_key_visible(e.key)));
            if let Some(entry) = active
                && let TabKey::Layout(sub) = entry.key
            {
                let active_item = entry.key.item();
                let show_bar = chrome.show_tab_bar(policy, node_id, active_item, visible_count);
                let kind = if show_bar {
                    ContainerChromeKind::TabsWithBar
                } else {
                    ContainerChromeKind::TabsWithoutBar
                };
                let insets = metrics.chrome_insets(
                    chrome.query(node_id, kind, active_item, visible_count, *central),
                    config,
                );
                let inner = apply_content_insets(offered, insets).unwrap_or(offered);
                precompute_grid_shapes(tree, policy, config, chrome, sub, inner, metrics, shapes);
            }
        }
        NodeKind::Split { axis, children } => {
            let visible: Vec<&SplitChild> = children
                .iter()
                .filter(|c| tree.is_node_visible(c.node))
                .collect();
            if visible.is_empty() {
                return;
            }
            if visible.len() == 1 {
                precompute_grid_shapes(
                    tree,
                    policy,
                    config,
                    chrome,
                    visible[0].node,
                    offered,
                    metrics,
                    shapes,
                );
                return;
            }
            let sep = config.splitter_thickness.max(0.0);
            let avail = (offered.axis_extent(*axis) - sep * ((visible.len() - 1) as f64)).max(0.0);
            let w_sum: f64 = visible.iter().map(|c| c.weight.max(0.0)).sum();
            let mut cursor = match axis {
                Axis::Horizontal => offered.x(),
                Axis::Vertical => offered.y(),
            };
            for c in visible {
                let share = if w_sum > 0.0 {
                    c.weight.max(0.0) / w_sum
                } else {
                    1.0 / (children.len().max(1) as f64)
                };
                let ext = (avail * share).max(0.0);
                let slot = match axis {
                    Axis::Horizontal => {
                        LogicalRect::new(cursor, offered.y(), ext, offered.height())
                            .unwrap_or(offered)
                    }
                    Axis::Vertical => LogicalRect::new(offered.x(), cursor, offered.width(), ext)
                        .unwrap_or(offered),
                };
                precompute_grid_shapes(tree, policy, config, chrome, c.node, slot, metrics, shapes);
                cursor += ext + sep;
            }
        }
        NodeKind::Grid {
            shape,
            row_weights,
            col_weights,
            children,
        } => {
            let resolved = *shapes
                .entry(node_id)
                .or_insert_with(|| resolve_grid_shape(*shape, children.len(), offered));
            let sep = config.splitter_thickness.max(0.0);
            let avail_w =
                (offered.width() - sep * (resolved.columns.saturating_sub(1) as f64)).max(0.0);
            let avail_h =
                (offered.height() - sep * (resolved.rows.saturating_sub(1) as f64)).max(0.0);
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
            let cw_sum: f64 = cw.iter().copied().filter(|w| *w > 0.0).sum();
            let rw_sum: f64 = rw.iter().copied().filter(|w| *w > 0.0).sum();
            let col_ws: Vec<f64> = cw
                .iter()
                .map(|w| {
                    if cw_sum > 0.0 {
                        avail_w * (w.max(0.0) / cw_sum)
                    } else {
                        avail_w / (resolved.columns.max(1) as f64)
                    }
                })
                .collect();
            let row_hs: Vec<f64> = rw
                .iter()
                .map(|w| {
                    if rw_sum > 0.0 {
                        avail_h * (w.max(0.0) / rw_sum)
                    } else {
                        avail_h / (resolved.rows.max(1) as f64)
                    }
                })
                .collect();
            for (idx, cid) in children.iter().enumerate() {
                if !tree.is_node_visible(*cid) {
                    continue;
                }
                let r = idx / resolved.columns;
                let c = idx % resolved.columns;
                if r >= resolved.rows {
                    break;
                }
                let cell = LogicalRect::new(
                    offered.x(),
                    offered.y(),
                    col_ws[c].max(0.0),
                    row_hs[r].max(0.0),
                )
                .unwrap_or(offered);
                precompute_grid_shapes(tree, policy, config, chrome, *cid, cell, metrics, shapes);
            }
        }
    }
}

/// Computes the minimum logical width and height required by a surface's main root.
pub(crate) fn measure_surface_main_min(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface_id: SurfaceId,
    bounds: LogicalRect,
    metrics: &dyn LayoutMetrics,
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
) -> (f64, f64) {
    let Some(surface) = tree.surfaces.get(&surface_id) else {
        return (
            config.minimum_pane_size.width(),
            config.minimum_pane_size.height(),
        );
    };
    if let Some(main_rid) = surface.main_root
        && let Some(root) = tree.roots.get(&main_rid)
    {
        let chrome = RootChrome::new(surface, root);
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
        let mb = premeasure_node(
            tree, policy, config, chrome, root.node, metrics, &shapes, bounds, &mut memo,
        )
        .bounds;
        (
            mb.min_w.max(config.minimum_pane_size.width()),
            mb.min_h.max(config.minimum_pane_size.height()),
        )
    } else {
        (0.0, 0.0)
    }
}

/// Solves a complete static [`SurfaceLayout`] without mutating the workspace.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) fn solve_surface(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface_id: SurfaceId,
    bounds: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
) -> Result<SurfaceLayout, DockError> {
    let surface = tree
        .surfaces
        .get(&surface_id)
        .ok_or(DockError::UnknownSurface(surface_id))?;

    // 0. If zoomed, render the zoomed target filling the entire surface `bounds` (hiding edge docks & floats).
    if let Some(zoom) = surface.zoomed {
        let mut solved_main = SolvedTree {
            bounds: Some(bounds),
            ..SolvedTree::default()
        };
        let mut overflowed = false;
        let mut req_w = 0.0_f64;
        let mut req_h = 0.0_f64;
        match zoom {
            ZoomTarget::Node(node_id) => {
                if let Some((_, root_id)) = tree.find_surface_and_root_of_node(node_id)
                    && let Some(root) = tree.roots.get(&root_id)
                {
                    let chrome = RootChrome::new(surface, root);
                    let has_any_grid = tree
                        .nodes
                        .values()
                        .any(|n| matches!(n.kind, NodeKind::Grid { .. }));
                    let shapes = if has_any_grid {
                        let mut s = frozen_grids.clone();
                        precompute_grid_shapes(
                            tree, policy, config, chrome, node_id, bounds, metrics, &mut s,
                        );
                        s
                    } else {
                        BTreeMap::new()
                    };
                    let mut memo = fast_map_with_capacity(tree.nodes.len());
                    let mb = premeasure_node(
                        tree, policy, config, chrome, node_id, metrics, &shapes, bounds, &mut memo,
                    )
                    .bounds;
                    req_w = mb.min_w;
                    req_h = mb.min_h;
                    solve_node(
                        tree,
                        policy,
                        config,
                        chrome,
                        node_id,
                        root.allocation,
                        bounds,
                        bounds,
                        direction,
                        metrics,
                        &shapes,
                        &memo,
                        &mut solved_main,
                        &mut overflowed,
                    )?;
                }
            }
            ZoomTarget::Item(item_id) => {
                if let Some(loc) = tree.item_location(item_id)
                    && loc.surface == surface.id
                    && loc.visible
                {
                    let chrome = RootChrome::new(surface, &tree.roots[&loc.root]);
                    let insets = metrics.chrome_insets(
                        chrome.query(loc.node, ContainerChromeKind::Pane, Some(item_id), 1, false),
                        config,
                    );
                    let sizing = metrics.pane_sizing(item_id);
                    req_w = sizing.width().minimum() + insets.horizontal();
                    req_h = sizing.height().minimum() + insets.vertical();
                    if req_w > bounds.width() + 0.5 || req_h > bounds.height() + 0.5 {
                        overflowed = true;
                    }
                    let slot = apply_content_insets(bounds, insets)?;
                    let content = clamp_leaf_bounds(slot, sizing)?;
                    let content_clip = content.clamp_to(bounds);
                    solved_main.node_bounds.insert(loc.node, bounds);
                    solved_main.panes.push(SolvedPane {
                        item: item_id,
                        node: loc.node,
                        root: loc.root,
                        tabs_node: None,
                        layout_bounds: content,
                        clip_bounds: content_clip,
                    });
                }
            }
            ZoomTarget::Root(root_id) => {
                if let Some(root) = tree.roots.get(&root_id) {
                    let chrome = RootChrome::new(surface, root);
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
                    let mb = premeasure_node(
                        tree, policy, config, chrome, root.node, metrics, &shapes, bounds,
                        &mut memo,
                    )
                    .bounds;
                    req_w = mb.min_w;
                    req_h = mb.min_h;
                    solve_node(
                        tree,
                        policy,
                        config,
                        chrome,
                        root.node,
                        root.allocation,
                        bounds,
                        bounds,
                        direction,
                        metrics,
                        &shapes,
                        &memo,
                        &mut solved_main,
                        &mut overflowed,
                    )?;
                }
            }
        }
        overflowed |= bounds.width() + 1e-6 < req_w || bounds.height() + 1e-6 < req_h;
        detect_junctions(&mut solved_main, config);
        let min_required_size = LogicalSize::new(req_w.max(0.0), req_h.max(0.0))
            .unwrap_or_else(|_| LogicalSize::new(0.0, 0.0).expect("zero size"));
        return Ok(SurfaceLayout {
            surface: surface_id,
            bounds,
            direction,
            main_bounds: bounds,
            zoomed: Some(zoom),
            edge_docks: Vec::new(),
            main: Some(solved_main),
            contained: Vec::new(),
            overlay: None,
            motion_active: false,
            overflowed,
            min_required_size,
            auto_collapsed_edge_docks: Vec::new(),
        });
    }

    // 1. Measure actual main_root minimum bounds so edge docks never crush the main stage (e.g. 520px/801px reader).
    // Reuse the single O(N) `main_memo` + grid shapes directly in step 3 whenever no auto-grid can
    // change dimensions due to edge-dock carving!
    let mut has_any_grid = false;
    let mut has_auto_grid = false;
    for n in tree.nodes.values() {
        if let NodeKind::Grid { shape, .. } = &n.kind {
            has_any_grid = true;
            if matches!(shape, GridShape::Auto) {
                has_auto_grid = true;
                break;
            }
        }
    }
    let can_reuse_main = surface.edge_docks.is_empty() || !has_auto_grid;
    let mut cached_main: Option<(
        BTreeMap<NodeId, ResolvedGridShape>,
        FastMap<NodeId, NodeMemo>,
    )> = None;
    let (main_min_w, main_min_h) = if can_reuse_main
        && let Some(main_rid) = surface.main_root
        && let Some(root) = tree.roots.get(&main_rid)
    {
        let chrome = RootChrome::new(surface, root);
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
        let mb = premeasure_node(
            tree, policy, config, chrome, root.node, metrics, &shapes, bounds, &mut memo,
        )
        .bounds;
        cached_main = Some((shapes, memo));
        (
            mb.min_w.max(config.minimum_pane_size.width()),
            mb.min_h.max(config.minimum_pane_size.height()),
        )
    } else {
        measure_surface_main_min(
            tree,
            policy,
            config,
            surface_id,
            bounds,
            metrics,
            frozen_grids,
        )
    };

    // Edge docks whose items are all hidden collapse cleanly to zero space (matching Split behavior).
    let dock_visible = |side: DockSide| -> bool {
        surface
            .edge_docks
            .get(&side)
            .and_then(|d| tree.roots.get(&d.root))
            .is_some_and(|r| tree.is_node_visible(r.node))
    };

    // Compute total required size when all user-open visible edge docks remain open.
    let dock_min_for = |side: DockSide, open: bool| -> f64 {
        if !dock_visible(side) {
            return 0.0;
        }
        surface.edge_docks.get(&side).map_or(0.0, |d| {
            if open {
                d.min_size
            } else {
                d.collapsed_strip_extent.max(0.0)
            }
        })
    };
    let full_req_w = main_min_w
        + dock_min_for(
            DockSide::Left,
            surface
                .edge_docks
                .get(&DockSide::Left)
                .is_some_and(|d| d.open),
        )
        + dock_min_for(
            DockSide::Right,
            surface
                .edge_docks
                .get(&DockSide::Right)
                .is_some_and(|d| d.open),
        );
    let full_req_h = main_min_h
        + dock_min_for(
            DockSide::Top,
            surface
                .edge_docks
                .get(&DockSide::Top)
                .is_some_and(|d| d.open),
        )
        + dock_min_for(
            DockSide::Bottom,
            surface
                .edge_docks
                .get(&DockSide::Bottom)
                .is_some_and(|d| d.open),
        );
    let min_required_size = LogicalSize::new(full_req_w.max(0.0), full_req_h.max(0.0))
        .unwrap_or_else(|_| LogicalSize::new(0.0, 0.0).expect("zero size"));

    // Narrow-window automatic degradation for visible edge docks opting into `auto_collapse_below_main_min`.
    // Priority: Main Stage > Left > Right (horizontally) and Main Stage > Top > Bottom (vertically).
    let mut effective_open: BTreeMap<DockSide, bool> = surface
        .edge_docks
        .iter()
        .map(|(&s, d)| (s, d.open && dock_visible(s)))
        .collect();
    let mut auto_collapsed_edge_docks = Vec::new();

    let mut cur_req_w = full_req_w;
    if bounds.width() + 1e-6 < cur_req_w {
        for side in [DockSide::Right, DockSide::Left] {
            if bounds.width() + 1e-6 >= cur_req_w {
                break;
            }
            if dock_visible(side)
                && let Some(dock) = surface.edge_docks.get(&side)
                && dock.open
                && dock.auto_collapse_below_main_min
            {
                effective_open.insert(side, false);
                auto_collapsed_edge_docks.push(side);
                cur_req_w -= (dock.min_size - dock.collapsed_strip_extent.max(0.0)).max(0.0);
            }
        }
    }

    let mut cur_req_h = full_req_h;
    if bounds.height() + 1e-6 < cur_req_h {
        for side in [DockSide::Bottom, DockSide::Top] {
            if bounds.height() + 1e-6 >= cur_req_h {
                break;
            }
            if dock_visible(side)
                && let Some(dock) = surface.edge_docks.get(&side)
                && dock.open
                && dock.auto_collapse_below_main_min
            {
                effective_open.insert(side, false);
                auto_collapsed_edge_docks.push(side);
                cur_req_h -= (dock.min_size - dock.collapsed_strip_extent.max(0.0)).max(0.0);
            }
        }
    }

    // 2. Carve edge docks (Left & Right span full height; Top & Bottom sit between them).
    let mut main_bounds = bounds;

    let mut solved_edge_docks = Vec::with_capacity(surface.edge_docks.len());
    let mut overflowed = false;

    for (idx, logical_side) in [DockSide::Left, DockSide::Right].into_iter().enumerate() {
        if dock_visible(logical_side)
            && let Some(dock) = surface.edge_docks.get(&logical_side)
        {
            let is_open = effective_open
                .get(&logical_side)
                .copied()
                .unwrap_or(dock.open);
            let is_auto_collapsed = auto_collapsed_edge_docks.contains(&logical_side);
            let physical = logical_side.physical(direction);
            let avail_w = main_bounds.width();
            let other_reserved = if idx == 0 {
                let right_open = effective_open
                    .get(&DockSide::Right)
                    .copied()
                    .unwrap_or(false);
                dock_min_for(DockSide::Right, right_open)
            } else {
                0.0
            };
            let max_allowed = (avail_w - main_min_w - other_reserved).max(0.0);
            let extent = edge_dock_extent(dock, is_open, max_allowed);
            if is_open && extent + 1e-6 < dock.min_size {
                overflowed = true;
            }
            let dock_rect = carve_edge(&mut main_bounds, physical, extent)?;
            solved_edge_docks.push(build_solved_edge_dock(
                tree,
                policy,
                config,
                surface,
                dock,
                is_open,
                is_auto_collapsed,
                physical,
                dock_rect,
                bounds,
                direction,
                metrics,
                frozen_grids,
                &mut overflowed,
            )?);
        }
    }

    for (idx, logical_side) in [DockSide::Top, DockSide::Bottom].into_iter().enumerate() {
        if dock_visible(logical_side)
            && let Some(dock) = surface.edge_docks.get(&logical_side)
        {
            let is_open = effective_open
                .get(&logical_side)
                .copied()
                .unwrap_or(dock.open);
            let is_auto_collapsed = auto_collapsed_edge_docks.contains(&logical_side);
            let avail_h = main_bounds.height();
            let other_reserved = if idx == 0 {
                let bottom_open = effective_open
                    .get(&DockSide::Bottom)
                    .copied()
                    .unwrap_or(false);
                dock_min_for(DockSide::Bottom, bottom_open)
            } else {
                0.0
            };
            let max_allowed = (avail_h - main_min_h - other_reserved).max(0.0);
            let extent = edge_dock_extent(dock, is_open, max_allowed);
            if is_open && extent + 1e-6 < dock.min_size {
                overflowed = true;
            }
            let dock_rect = carve_edge(&mut main_bounds, logical_side, extent)?;
            solved_edge_docks.push(build_solved_edge_dock(
                tree,
                policy,
                config,
                surface,
                dock,
                is_open,
                is_auto_collapsed,
                logical_side,
                dock_rect,
                bounds,
                direction,
                metrics,
                frozen_grids,
                &mut overflowed,
            )?);
        }
    }

    if surface.main_root.is_some()
        && (main_bounds.width() + 1e-6 < main_min_w || main_bounds.height() + 1e-6 < main_min_h)
    {
        overflowed = true;
    }

    // 3. Solve main root inside `main_bounds`.
    let main = if let Some(main_rid) = surface.main_root
        && let Some(root) = tree.roots.get(&main_rid)
    {
        if let Some((shapes, memo)) = cached_main {
            let chrome = RootChrome::new(surface, root);
            let mut solved = SolvedTree {
                bounds: Some(main_bounds),
                ..SolvedTree::default()
            };
            solve_node(
                tree,
                policy,
                config,
                chrome,
                root.node,
                root.allocation,
                main_bounds,
                main_bounds.clamp_to(bounds),
                direction,
                metrics,
                &shapes,
                &memo,
                &mut solved,
                &mut overflowed,
            )?;
            detect_junctions(&mut solved, config);
            Some(solved)
        } else {
            Some(solve_root_tree(
                tree,
                policy,
                config,
                RootChrome::new(surface, root),
                root,
                main_bounds,
                main_bounds.clamp_to(bounds),
                direction,
                metrics,
                frozen_grids,
                &mut overflowed,
            )?)
        }
    } else {
        None
    };

    // 4. Solve contained floating roots in back-to-front Z-order.
    let float_count = surface.contained.len();
    let mut contained = Vec::with_capacity(float_count);
    for (z_order, fl) in surface.contained.iter().enumerate() {
        let Some(root) = tree.roots.get(&fl.root) else {
            continue;
        };
        contained.push(solve_floating(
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
            frozen_grids,
        )?);
    }

    Ok(SurfaceLayout {
        surface: surface_id,
        bounds,
        direction,
        main_bounds,
        zoomed: None,
        edge_docks: solved_edge_docks,
        main,
        contained,
        overlay: None,
        motion_active: false,
        overflowed,
        min_required_size,
        auto_collapsed_edge_docks,
    })
}

// Carve in physical directions. Both the static solve and animated frames share this partition.
fn carve_edge(
    remaining: &mut LogicalRect,
    side: DockSide,
    extent: f64,
) -> Result<LogicalRect, DockError> {
    let x = remaining.x();
    let y = remaining.y();
    let right = remaining.max().x();
    let bottom = remaining.max().y();
    let (dock_min, dock_max, main_min, main_max) = match side {
        DockSide::Left => {
            let boundary = (x + extent).min(right);
            ((x, y), (boundary, bottom), (boundary, y), (right, bottom))
        }
        DockSide::Right => {
            let boundary = (right - extent).max(x);
            ((boundary, y), (right, bottom), (x, y), (boundary, bottom))
        }
        DockSide::Top => {
            let boundary = (y + extent).min(bottom);
            ((x, y), (right, boundary), (x, boundary), (right, bottom))
        }
        DockSide::Bottom => {
            let boundary = (bottom - extent).max(y);
            ((x, boundary), (right, bottom), (x, y), (right, boundary))
        }
    };
    let rect = |min: (f64, f64), max: (f64, f64)| {
        LogicalRect::from_min_max(
            LogicalPoint::new(min.0, min.1)?,
            LogicalPoint::new(max.0, max.1)?,
        )
    };
    *remaining = rect(main_min, main_max)?;
    Ok(rect(dock_min, dock_max)?)
}

#[derive(Clone, Copy, Debug)]
struct NodeMemo {
    visible: bool,
    has_central: bool,
    bounds: ResolvedBounds,
}

#[allow(clippy::too_many_arguments)]
fn premeasure_node(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    chrome: RootChrome,
    node_id: NodeId,
    metrics: &dyn LayoutMetrics,
    shapes: &BTreeMap<NodeId, ResolvedGridShape>,
    offered_hint: LogicalRect,
    memo: &mut FastMap<NodeId, NodeMemo>,
) -> NodeMemo {
    if let Some(&cached) = memo.get(&node_id) {
        return cached;
    }
    let zero_bounds = ResolvedBounds {
        min_w: 0.0,
        max_w: None,
        pref_w: None,
        min_h: 0.0,
        max_h: None,
        pref_h: None,
    };
    let Some(node) = tree.nodes.get(&node_id) else {
        let entry = NodeMemo {
            visible: false,
            has_central: false,
            bounds: zero_bounds,
        };
        memo.insert(node_id, entry);
        return entry;
    };
    let floor_w = config.minimum_pane_size.width();
    let floor_h = config.minimum_pane_size.height();
    let entry = match &node.kind {
        NodeKind::Pane { item } if tree.hidden_items.contains(item) => NodeMemo {
            visible: false,
            has_central: false,
            bounds: zero_bounds,
        },
        NodeKind::Pane { item } => {
            let s = metrics.pane_sizing(*item);
            let insets = metrics.chrome_insets(
                chrome.query(node_id, ContainerChromeKind::Pane, Some(*item), 1, false),
                config,
            );
            let min_w = s.width().maximum().map_or_else(
                || s.width().minimum().max(floor_w),
                |max| s.width().minimum().max(floor_w.min(max)),
            ) + insets.horizontal();
            let min_h = s.height().maximum().map_or_else(
                || s.height().minimum().max(floor_h),
                |max| s.height().minimum().max(floor_h.min(max)),
            ) + insets.vertical();
            NodeMemo {
                visible: true,
                has_central: false,
                bounds: ResolvedBounds {
                    min_w,
                    max_w: s.width().maximum().map(|m| m + insets.horizontal()),
                    pref_w: s.width().preferred().map(|p| p + insets.horizontal()),
                    min_h,
                    max_h: s.height().maximum().map(|m| m + insets.vertical()),
                    pref_h: s.height().preferred().map(|p| p + insets.vertical()),
                },
            }
        }
        NodeKind::Tabs {
            children,
            selected,
            central,
            ..
        } => {
            let mut visible_count = 0usize;
            let mut has_central = *central;
            let mut first_visible = None;
            let mut selected_visible = None;
            for (idx, child) in children.iter().enumerate() {
                let child_vis = match child.key {
                    TabKey::Item(item) => !tree.hidden_items.contains(&item),
                    TabKey::Layout(sub) => {
                        let m = premeasure_node(
                            tree,
                            policy,
                            config,
                            chrome,
                            sub,
                            metrics,
                            shapes,
                            offered_hint,
                            memo,
                        );
                        has_central |= m.has_central;
                        m.visible
                    }
                };
                if child_vis {
                    visible_count += 1;
                    if first_visible.is_none() {
                        first_visible = Some(child.key);
                    }
                    if idx == *selected {
                        selected_visible = Some(child.key);
                    }
                }
            }
            let visible = (*central && children.is_empty()) || visible_count > 0;
            let active_key = selected_visible.or(first_visible);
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
            let inner = match active_key {
                Some(TabKey::Item(item)) => {
                    let s = metrics.pane_sizing(item);
                    let min_w = s.width().maximum().map_or_else(
                        || s.width().minimum().max(floor_w),
                        |max| s.width().minimum().max(floor_w.min(max)),
                    );
                    let min_h = s.height().maximum().map_or_else(
                        || s.height().minimum().max(floor_h),
                        |max| s.height().minimum().max(floor_h.min(max)),
                    );
                    ResolvedBounds {
                        min_w,
                        max_w: s.width().maximum(),
                        pref_w: s.width().preferred(),
                        min_h,
                        max_h: s.height().maximum(),
                        pref_h: s.height().preferred(),
                    }
                }
                Some(TabKey::Layout(sub)) => memo.get(&sub).map_or(zero_bounds, |m| m.bounds),
                None => ResolvedBounds {
                    min_w: floor_w,
                    max_w: None,
                    pref_w: None,
                    min_h: floor_h,
                    max_h: None,
                    pref_h: None,
                },
            };
            NodeMemo {
                visible,
                has_central,
                bounds: ResolvedBounds {
                    min_w: inner.min_w + insets.horizontal(),
                    max_w: inner.max_w.map(|m| m + insets.horizontal()),
                    pref_w: inner.pref_w.map(|p| p + insets.horizontal()),
                    min_h: inner.min_h + insets.vertical(),
                    max_h: inner.max_h.map(|m| m + insets.vertical()),
                    pref_h: inner.pref_h.map(|p| p + insets.vertical()),
                },
            }
        }
        NodeKind::Split { axis, children } => {
            let mut visible_children = 0usize;
            let mut has_central = false;
            let mut sum_main_min = 0.0_f64;
            let mut sum_main_max: Option<f64> = Some(0.0);
            let mut max_cross_min = 0.0_f64;
            let mut cross_all_bounded = true;
            let mut max_cross_max = 0.0_f64;

            for child in children {
                let m = premeasure_node(
                    tree,
                    policy,
                    config,
                    chrome,
                    child.node,
                    metrics,
                    shapes,
                    offered_hint,
                    memo,
                );
                has_central |= m.has_central;
                if !m.visible {
                    continue;
                }
                visible_children += 1;
                let (m_min, m_max, c_min, c_max) = match axis {
                    Axis::Horizontal => (
                        m.bounds.min_w,
                        m.bounds.max_w,
                        m.bounds.min_h,
                        m.bounds.max_h,
                    ),
                    Axis::Vertical => (
                        m.bounds.min_h,
                        m.bounds.max_h,
                        m.bounds.min_w,
                        m.bounds.max_w,
                    ),
                };
                sum_main_min += m_min;
                sum_main_max = match (sum_main_max, m_max) {
                    (Some(a), Some(b)) => Some(a + b),
                    _ => None,
                };
                max_cross_min = max_cross_min.max(c_min);
                match c_max {
                    Some(cm) => max_cross_max = max_cross_max.max(cm),
                    None => cross_all_bounded = false,
                }
            }
            let bounds = if visible_children == 0 {
                zero_bounds
            } else {
                let sep = config.splitter_thickness.max(0.0);
                let total_sep = sep * (visible_children.saturating_sub(1) as f64);
                sum_main_min += total_sep;
                if let Some(mx) = &mut sum_main_max {
                    *mx += total_sep;
                }
                let cross_max = cross_all_bounded.then(|| max_cross_max.max(max_cross_min));
                match axis {
                    Axis::Horizontal => ResolvedBounds {
                        min_w: sum_main_min,
                        max_w: sum_main_max,
                        pref_w: None,
                        min_h: max_cross_min,
                        max_h: cross_max,
                        pref_h: None,
                    },
                    Axis::Vertical => ResolvedBounds {
                        min_w: max_cross_min,
                        max_w: cross_max,
                        pref_w: None,
                        min_h: sum_main_min,
                        max_h: sum_main_max,
                        pref_h: None,
                    },
                }
            };
            NodeMemo {
                visible: visible_children > 0,
                has_central,
                bounds,
            }
        }
        NodeKind::Grid {
            shape, children, ..
        } => {
            let resolved = shapes
                .get(&node_id)
                .copied()
                .unwrap_or_else(|| resolve_grid_shape(*shape, children.len(), offered_hint));
            let mut col_mins = vec![0.0_f64; resolved.columns];
            let mut row_mins = vec![0.0_f64; resolved.rows];
            let mut col_has_vis = vec![false; resolved.columns];
            let mut row_has_vis = vec![false; resolved.rows];
            let mut col_all_bounded = vec![true; resolved.columns];
            let mut row_all_bounded = vec![true; resolved.rows];
            let mut col_max_env = vec![0.0_f64; resolved.columns];
            let mut row_max_env = vec![0.0_f64; resolved.rows];
            let mut any_visible = false;
            let mut has_central = false;

            let capacity = resolved.rows.saturating_mul(resolved.columns);
            for (idx, &cid) in children.iter().enumerate() {
                let m = premeasure_node(
                    tree,
                    policy,
                    config,
                    chrome,
                    cid,
                    metrics,
                    shapes,
                    offered_hint,
                    memo,
                );
                has_central |= m.has_central;
                if !m.visible {
                    continue;
                }
                any_visible = true;
                if idx >= capacity {
                    continue;
                }
                let r = idx / resolved.columns;
                let c = idx % resolved.columns;
                col_has_vis[c] = true;
                row_has_vis[r] = true;
                col_mins[c] = col_mins[c].max(m.bounds.min_w);
                row_mins[r] = row_mins[r].max(m.bounds.min_h);
                match m.bounds.max_w {
                    Some(mx) => col_max_env[c] = col_max_env[c].max(mx),
                    None => col_all_bounded[c] = false,
                }
                match m.bounds.max_h {
                    Some(my) => row_max_env[r] = row_max_env[r].max(my),
                    None => row_all_bounded[r] = false,
                }
            }

            let sep = config.splitter_thickness.max(0.0);
            let col_sep = sep * (resolved.columns.saturating_sub(1) as f64);
            let row_sep = sep * (resolved.rows.saturating_sub(1) as f64);
            let min_w: f64 = col_mins.iter().sum::<f64>() + col_sep;
            let min_h: f64 = row_mins.iter().sum::<f64>() + row_sep;
            let max_w = if (0..resolved.columns).all(|c| col_has_vis[c] && col_all_bounded[c]) {
                Some(
                    (0..resolved.columns)
                        .map(|c| col_max_env[c].max(col_mins[c]))
                        .sum::<f64>()
                        + col_sep,
                )
            } else {
                None
            };
            let max_h = if (0..resolved.rows).all(|r| row_has_vis[r] && row_all_bounded[r]) {
                Some(
                    (0..resolved.rows)
                        .map(|r| row_max_env[r].max(row_mins[r]))
                        .sum::<f64>()
                        + row_sep,
                )
            } else {
                None
            };
            NodeMemo {
                visible: any_visible,
                has_central,
                bounds: ResolvedBounds {
                    min_w,
                    max_w,
                    pref_w: None,
                    min_h,
                    max_h,
                    pref_h: None,
                },
            }
        }
    };
    memo.insert(node_id, entry);
    entry
}

#[allow(clippy::too_many_arguments)]
fn solve_root_tree(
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
fn solve_floating(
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
) -> Result<SolvedFloating, DockError> {
    let outer = crate::interaction::constrain_floating_position(outer, Some(bounds), config)?;
    let clip = outer.clamp_to(bounds);
    let border = config.floating_border_width.max(0.0);
    let inner = LogicalRect::new(
        outer.x() + border,
        outer.y() + border,
        (outer.width() - border * 2.0).max(0.0),
        (outer.height() - border * 2.0).max(0.0),
    )?;
    let title_h = metrics
        .floating_title_height(
            FloatingChromeQuery {
                surface: surface.id,
                floating: id,
                root: root.id,
                title: root.title.as_deref(),
            },
            config,
        )
        .min(inner.height())
        .max(0.0);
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
    Ok(SolvedFloating {
        id,
        root: root.id,
        z_order,
        is_frontmost,
        title: root.title.clone(),
        outer_bounds: outer,
        clip_bounds: clip,
        title_bounds,
        content_bounds,
        resize_edges: compute_floating_resize_edges(outer, config, policy.allow_resizing),
        tree: solved,
    })
}

fn edge_dock_extent(dock: &EdgeDock, open: bool, max_allowed: f64) -> f64 {
    if open {
        let clamped_max = dock.max_size.map_or(max_allowed, |m| m.min(max_allowed));
        dock.size.clamp(dock.min_size.min(clamped_max), clamped_max)
    } else {
        dock.collapsed_strip_extent.min(max_allowed).max(0.0)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_solved_edge_dock(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface: &Surface,
    dock: &EdgeDock,
    is_open: bool,
    auto_collapsed: bool,
    physical_side: DockSide,
    dock_rect: LogicalRect,
    surface_bounds: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
    overflowed: &mut bool,
) -> Result<SolvedEdgeDock, DockError> {
    let hit = config.edge_dock_resize_hit_extent.max(2.0);
    let half = hit * 0.5;
    let resize_handle =
        if !policy.allow_resizing || (!is_open && dock.collapsed_strip_extent <= 0.0) {
            None
        } else {
            let handle = match physical_side {
                DockSide::Left => LogicalRect::new(
                    (dock_rect.max().x() - half).max(surface_bounds.x()),
                    dock_rect.y(),
                    hit,
                    dock_rect.height(),
                )?,
                DockSide::Right => LogicalRect::new(
                    (dock_rect.x() - half).max(surface_bounds.x()),
                    dock_rect.y(),
                    hit,
                    dock_rect.height(),
                )?,
                DockSide::Top => LogicalRect::new(
                    dock_rect.x(),
                    (dock_rect.max().y() - half).max(surface_bounds.y()),
                    dock_rect.width(),
                    hit,
                )?,
                DockSide::Bottom => LogicalRect::new(
                    dock_rect.x(),
                    (dock_rect.y() - half).max(surface_bounds.y()),
                    dock_rect.width(),
                    hit,
                )?,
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

/// Computes bottom-up composed minimum/maximum/preferred logical bounds for `node_id`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn measure_node_bounds(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    chrome: RootChrome,
    node_id: NodeId,
    metrics: &dyn LayoutMetrics,
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
    offered_hint: LogicalRect,
) -> ResolvedBounds {
    let zero_bounds = ResolvedBounds {
        min_w: 0.0,
        max_w: None,
        pref_w: None,
        min_h: 0.0,
        max_h: None,
        pref_h: None,
    };
    let Some(node) = tree.nodes.get(&node_id) else {
        return zero_bounds;
    };
    let floor_w = config.minimum_pane_size.width();
    let floor_h = config.minimum_pane_size.height();
    match &node.kind {
        NodeKind::Pane { item } if tree.hidden_items.contains(item) => zero_bounds,
        NodeKind::Pane { item } => {
            let s = metrics.pane_sizing(*item);
            let insets = metrics.chrome_insets(
                chrome.query(node_id, ContainerChromeKind::Pane, Some(*item), 1, false),
                config,
            );
            let min_w = s.width().maximum().map_or_else(
                || s.width().minimum().max(floor_w),
                |max| s.width().minimum().max(floor_w.min(max)),
            ) + insets.horizontal();
            let min_h = s.height().maximum().map_or_else(
                || s.height().minimum().max(floor_h),
                |max| s.height().minimum().max(floor_h.min(max)),
            ) + insets.vertical();
            ResolvedBounds {
                min_w,
                max_w: s.width().maximum().map(|m| m + insets.horizontal()),
                pref_w: s.width().preferred().map(|p| p + insets.horizontal()),
                min_h,
                max_h: s.height().maximum().map(|m| m + insets.vertical()),
                pref_h: s.height().preferred().map(|p| p + insets.vertical()),
            }
        }
        NodeKind::Tabs {
            children,
            selected,
            central,
            ..
        } => {
            let visible_count = children
                .iter()
                .filter(|e| tree.is_tab_key_visible(e.key))
                .count();
            let active = children
                .get(*selected)
                .filter(|e| tree.is_tab_key_visible(e.key))
                .or_else(|| children.iter().find(|e| tree.is_tab_key_visible(e.key)));
            let active_item = active.and_then(|e| e.key.item());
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
            let inner = match active.map(|e| e.key) {
                Some(TabKey::Item(item)) => {
                    let s = metrics.pane_sizing(item);
                    let min_w = s.width().maximum().map_or_else(
                        || s.width().minimum().max(floor_w),
                        |max| s.width().minimum().max(floor_w.min(max)),
                    );
                    let min_h = s.height().maximum().map_or_else(
                        || s.height().minimum().max(floor_h),
                        |max| s.height().minimum().max(floor_h.min(max)),
                    );
                    ResolvedBounds {
                        min_w,
                        max_w: s.width().maximum(),
                        pref_w: s.width().preferred(),
                        min_h,
                        max_h: s.height().maximum(),
                        pref_h: s.height().preferred(),
                    }
                }
                Some(TabKey::Layout(sub)) => measure_node_bounds(
                    tree,
                    policy,
                    config,
                    chrome,
                    sub,
                    metrics,
                    frozen_grids,
                    offered_hint,
                ),
                None => ResolvedBounds {
                    min_w: floor_w,
                    max_w: None,
                    pref_w: None,
                    min_h: floor_h,
                    max_h: None,
                    pref_h: None,
                },
            };
            ResolvedBounds {
                min_w: inner.min_w + insets.horizontal(),
                max_w: inner.max_w.map(|m| m + insets.horizontal()),
                pref_w: inner.pref_w.map(|p| p + insets.horizontal()),
                min_h: inner.min_h + insets.vertical(),
                max_h: inner.max_h.map(|m| m + insets.vertical()),
                pref_h: inner.pref_h.map(|p| p + insets.vertical()),
            }
        }
        NodeKind::Split { axis, children } => {
            let visible: Vec<&SplitChild> = children
                .iter()
                .filter(|c| tree.is_node_visible(c.node))
                .collect();
            if visible.is_empty() {
                return ResolvedBounds {
                    min_w: 0.0,
                    max_w: None,
                    pref_w: None,
                    min_h: 0.0,
                    max_h: None,
                    pref_h: None,
                };
            }
            let sep = config.splitter_thickness.max(0.0);
            let total_sep = sep * (visible.len().saturating_sub(1) as f64);
            let mut sum_main_min = total_sep;
            let mut sum_main_max: Option<f64> = Some(total_sep);
            let mut max_cross_min = 0.0_f64;
            // Cross-axis maximum takes the union/envelope of visible children:
            // unbounded (`None`) if ANY visible child is unbounded, else the max across all children.
            let mut cross_all_bounded = true;
            let mut max_cross_max = 0.0_f64;

            for child in visible {
                let b = measure_node_bounds(
                    tree,
                    policy,
                    config,
                    chrome,
                    child.node,
                    metrics,
                    frozen_grids,
                    offered_hint,
                );
                let (m_min, m_max, c_min, c_max) = match axis {
                    Axis::Horizontal => (b.min_w, b.max_w, b.min_h, b.max_h),
                    Axis::Vertical => (b.min_h, b.max_h, b.min_w, b.max_w),
                };
                sum_main_min += m_min;
                sum_main_max = match (sum_main_max, m_max) {
                    (Some(a), Some(b)) => Some(a + b),
                    _ => None,
                };
                max_cross_min = max_cross_min.max(c_min);
                match c_max {
                    Some(cm) => max_cross_max = max_cross_max.max(cm),
                    None => cross_all_bounded = false,
                }
            }
            let cross_max = cross_all_bounded.then(|| max_cross_max.max(max_cross_min));
            match axis {
                Axis::Horizontal => ResolvedBounds {
                    min_w: sum_main_min,
                    max_w: sum_main_max,
                    pref_w: None,
                    min_h: max_cross_min,
                    max_h: cross_max,
                    pref_h: None,
                },
                Axis::Vertical => ResolvedBounds {
                    min_w: max_cross_min,
                    max_w: cross_max,
                    pref_w: None,
                    min_h: sum_main_min,
                    max_h: sum_main_max,
                    pref_h: None,
                },
            }
        }
        NodeKind::Grid {
            shape, children, ..
        } => {
            let resolved = frozen_grids
                .get(&node_id)
                .copied()
                .unwrap_or_else(|| resolve_grid_shape(*shape, children.len(), offered_hint));
            let (col_mins, col_maxs, row_mins, row_maxs) = compute_grid_track_bounds(
                tree,
                policy,
                config,
                chrome,
                children,
                resolved,
                metrics,
                frozen_grids,
                offered_hint,
            );
            let sep = config.splitter_thickness.max(0.0);
            let col_sep = sep * (resolved.columns.saturating_sub(1) as f64);
            let row_sep = sep * (resolved.rows.saturating_sub(1) as f64);
            let min_w: f64 = col_mins.iter().sum::<f64>() + col_sep;
            let min_h: f64 = row_mins.iter().sum::<f64>() + row_sep;
            let max_w = if col_maxs.iter().all(Option::is_some) {
                Some(col_maxs.iter().flatten().sum::<f64>() + col_sep)
            } else {
                None
            };
            let max_h = if row_maxs.iter().all(Option::is_some) {
                Some(row_maxs.iter().flatten().sum::<f64>() + row_sep)
            } else {
                None
            };
            ResolvedBounds {
                min_w,
                max_w,
                pref_w: None,
                min_h,
                max_h,
                pref_h: None,
            }
        }
    }
}

/// Computes shared-track `(col_mins, col_maxs, row_mins, row_maxs)` for a `Grid` using envelope maxima:
/// a shared track is unbounded (`None`) if any visible cell in it is unbounded (or it has no visible cells),
/// otherwise its maximum is the maximum of its cells' upper bounds clamped `>= track_min`.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn compute_grid_track_bounds(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    chrome: RootChrome,
    children: &[NodeId],
    resolved: ResolvedGridShape,
    metrics: &dyn LayoutMetrics,
    frozen_grids: &BTreeMap<NodeId, ResolvedGridShape>,
    offered_hint: LogicalRect,
) -> (Vec<f64>, Vec<Option<f64>>, Vec<f64>, Vec<Option<f64>>) {
    let mut col_mins = vec![0.0_f64; resolved.columns];
    let mut row_mins = vec![0.0_f64; resolved.rows];
    let mut col_has_vis = vec![false; resolved.columns];
    let mut row_has_vis = vec![false; resolved.rows];
    let mut col_all_bounded = vec![true; resolved.columns];
    let mut row_all_bounded = vec![true; resolved.rows];
    let mut col_max_env = vec![0.0_f64; resolved.columns];
    let mut row_max_env = vec![0.0_f64; resolved.rows];

    for (idx, cid) in children.iter().enumerate() {
        if !tree.is_node_visible(*cid) {
            continue;
        }
        let r = idx / resolved.columns;
        let c = idx % resolved.columns;
        if r >= resolved.rows {
            break;
        }
        let b = measure_node_bounds(
            tree,
            policy,
            config,
            chrome,
            *cid,
            metrics,
            frozen_grids,
            offered_hint,
        );
        col_has_vis[c] = true;
        row_has_vis[r] = true;
        col_mins[c] = col_mins[c].max(b.min_w);
        row_mins[r] = row_mins[r].max(b.min_h);
        match b.max_w {
            Some(mx) => col_max_env[c] = col_max_env[c].max(mx),
            None => col_all_bounded[c] = false,
        }
        match b.max_h {
            Some(my) => row_max_env[r] = row_max_env[r].max(my),
            None => row_all_bounded[r] = false,
        }
    }

    let col_maxs: Vec<Option<f64>> = (0..resolved.columns)
        .map(|c| (col_has_vis[c] && col_all_bounded[c]).then(|| col_max_env[c].max(col_mins[c])))
        .collect();
    let row_maxs: Vec<Option<f64>> = (0..resolved.rows)
        .map(|r| (row_has_vis[r] && row_all_bounded[r]).then(|| row_max_env[r].max(row_mins[r])))
        .collect();
    (col_mins, col_maxs, row_mins, row_maxs)
}

pub(crate) fn clamp_leaf_bounds(
    slot: LogicalRect,
    sizing: PaneSizing,
) -> Result<LogicalRect, DockError> {
    let w = sizing
        .width()
        .maximum()
        .map_or(slot.width(), |mx| slot.width().min(mx.max(0.0)));
    let h = sizing
        .height()
        .maximum()
        .map_or(slot.height(), |my| slot.height().min(my.max(0.0)));
    Ok(LogicalRect::new(
        slot.x(),
        slot.y(),
        w.max(0.0),
        h.max(0.0),
    )?)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn solve_node(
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
            if tree.hidden_items.contains(item) {
                return Ok(());
            }
            let insets = metrics.chrome_insets(
                chrome.query(node_id, ContainerChromeKind::Pane, Some(*item), 1, false),
                config,
            );
            let slot = apply_content_insets(bounds, insets)?;
            let content = clamp_leaf_bounds(slot, metrics.pane_sizing(*item))?;
            let content_clip = content.clamp_to(clip);
            out.panes.push(SolvedPane {
                item: *item,
                node: node_id,
                root: root_id,
                tabs_node: None,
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
                        let pane_bounds =
                            clamp_leaf_bounds(content_bounds, metrics.pane_sizing(item))?;
                        let pane_clip = pane_bounds.clamp_to(content_clip);
                        out.panes.push(SolvedPane {
                            item,
                            node: node_id,
                            root: root_id,
                            tabs_node: Some(node_id),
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
                let sep = config.splitter_thickness.max(0.0);
                let avail_main = (bounds.axis_extent(*axis) - sep).max(0.0);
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
                let (extents, infeasible) = solve_track_extents_two(
                    avail_main,
                    [children[0].weight, children[1].weight],
                    [b0.axis_min(*axis), b1.axis_min(*axis)],
                    [b0.axis_max(*axis), b1.axis_max(*axis)],
                    central_idx,
                    config.overflow_policy,
                );
                *overflowed |= infeasible;
                let rtl = *axis == Axis::Horizontal && direction == LayoutDirection::Rtl;
                let (first_vi, second_vi) = if rtl { (1, 0) } else { (0, 1) };
                let e_first = extents[first_vi].max(0.0);
                let e_second = extents[second_vi].max(0.0);
                let (first_rect, second_rect, draw_bounds, hit_bounds) = match axis {
                    Axis::Horizontal => {
                        let x0 = bounds.x();
                        let div_x = x0 + e_first;
                        let hit_ext = config.splitter_hit_extent.max(sep);
                        let hit_pad = (hit_ext - sep) * 0.5;
                        (
                            LogicalRect::new(x0, bounds.y(), e_first, bounds.height())?,
                            LogicalRect::new(div_x + sep, bounds.y(), e_second, bounds.height())?,
                            LogicalRect::new(div_x, bounds.y(), sep, bounds.height())?,
                            LogicalRect::new(
                                div_x - hit_pad,
                                bounds.y(),
                                hit_ext,
                                bounds.height(),
                            )?,
                        )
                    }
                    Axis::Vertical => {
                        let y0 = bounds.y();
                        let div_y = y0 + e_first;
                        let hit_ext = config.splitter_hit_extent.max(sep);
                        let hit_pad = (hit_ext - sep) * 0.5;
                        (
                            LogicalRect::new(bounds.x(), y0, bounds.width(), e_first)?,
                            LogicalRect::new(bounds.x(), div_y + sep, bounds.width(), e_second)?,
                            LogicalRect::new(bounds.x(), div_y, bounds.width(), sep)?,
                            LogicalRect::new(bounds.x(), div_y - hit_pad, bounds.width(), hit_ext)?,
                        )
                    }
                };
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

            let sep = config.splitter_thickness.max(0.0);
            let total_sep = sep * ((visible.len() - 1) as f64);
            let avail_main = (bounds.axis_extent(*axis) - total_sep).max(0.0);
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

            let (extents, infeasible) = solve_track_extents(
                avail_main,
                &weights,
                &mins,
                &maxs,
                central_idx,
                config.overflow_policy,
            );
            *overflowed |= infeasible;

            // Mirror order physically when axis == Horizontal and direction == Rtl.
            let rtl = *axis == Axis::Horizontal && direction == LayoutDirection::Rtl;
            let vlen = visible.len();
            let mut child_rects = vec![bounds; vlen];
            let mut cursor = match axis {
                Axis::Horizontal => bounds.x(),
                Axis::Vertical => bounds.y(),
            };
            for pos in 0..vlen {
                let vi = if rtl { vlen - 1 - pos } else { pos };
                let ext = extents[vi].max(0.0);
                let rect = match axis {
                    Axis::Horizontal => LogicalRect::new(cursor, bounds.y(), ext, bounds.height())?,
                    Axis::Vertical => LogicalRect::new(bounds.x(), cursor, bounds.width(), ext)?,
                };
                child_rects[vi] = rect;
                cursor += ext;
                if pos + 1 < vlen {
                    let next_vi = if rtl { vlen - 2 - pos } else { pos + 1 };
                    let divider_index = vi.min(next_vi);
                    let draw_bounds = match axis {
                        Axis::Horizontal => {
                            LogicalRect::new(cursor, bounds.y(), sep, bounds.height())?
                        }
                        Axis::Vertical => {
                            LogicalRect::new(bounds.x(), cursor, bounds.width(), sep)?
                        }
                    };
                    let hit_ext = config.splitter_hit_extent.max(sep);
                    let hit_pad = (hit_ext - sep) * 0.5;
                    let hit_bounds = match axis {
                        Axis::Horizontal => LogicalRect::new(
                            cursor - hit_pad,
                            bounds.y(),
                            hit_ext,
                            bounds.height(),
                        )?,
                        Axis::Vertical => {
                            LogicalRect::new(bounds.x(), cursor - hit_pad, bounds.width(), hit_ext)?
                        }
                    };
                    let before_logical = visible[divider_index].0;
                    let splitter_id = SplitterId::Split {
                        node: node_id,
                        index: before_logical,
                    };
                    let after_rect = match axis {
                        Axis::Horizontal => LogicalRect::new(
                            cursor + sep,
                            bounds.y(),
                            extents[next_vi].max(0.0),
                            bounds.height(),
                        )?,
                        Axis::Vertical => LogicalRect::new(
                            bounds.x(),
                            cursor + sep,
                            bounds.width(),
                            extents[next_vi].max(0.0),
                        )?,
                    };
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
                    cursor += sep;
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

            let sep = config.splitter_thickness.max(0.0);
            let avail_w = (bounds.width() - sep * ((resolved.columns - 1) as f64)).max(0.0);
            let avail_h = (bounds.height() - sep * ((resolved.rows - 1) as f64)).max(0.0);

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

            let (col_extents, col_infeasible) = solve_track_extents(
                avail_w,
                &cw,
                &col_mins,
                &col_maxs,
                None,
                config.overflow_policy,
            );
            let (row_extents, row_infeasible) = solve_track_extents(
                avail_h,
                &rw,
                &row_mins,
                &row_maxs,
                None,
                config.overflow_policy,
            );
            *overflowed |= col_infeasible || row_infeasible;

            // Compute column x positions (mirroring for RTL) and row y positions.
            let rtl = direction == LayoutDirection::Rtl;
            let mut col_xs = vec![bounds.x(); resolved.columns];
            let mut cx = bounds.x();
            let col_order: Vec<usize> = if rtl {
                (0..resolved.columns).rev().collect()
            } else {
                (0..resolved.columns).collect()
            };
            let hit_ext = config.splitter_hit_extent.max(sep);
            let hit_pad = (hit_ext - sep) * 0.5;
            for (pos, &c) in col_order.iter().enumerate() {
                col_xs[c] = cx;
                cx += col_extents[c].max(0.0);
                if pos + 1 < col_order.len() {
                    let next_c = col_order[pos + 1];
                    let div_idx = c.min(next_c);
                    let before_bounds =
                        LogicalRect::new(col_xs[c], bounds.y(), col_extents[c], bounds.height())?;
                    let after_bounds = LogicalRect::new(
                        cx + sep,
                        bounds.y(),
                        col_extents[next_c],
                        bounds.height(),
                    )?;
                    out.splitters.push(SolvedSplitter {
                        id: SplitterId::GridTrack {
                            node: node_id,
                            axis: Axis::Horizontal,
                            index: div_idx,
                        },
                        root: root_id,
                        axis: Axis::Horizontal,
                        draw_bounds: LogicalRect::new(cx, bounds.y(), sep, bounds.height())?,
                        hit_bounds: LogicalRect::new(
                            cx - hit_pad,
                            bounds.y(),
                            hit_ext,
                            bounds.height(),
                        )?,
                        before_bounds,
                        after_bounds,
                        operable: policy.allow_resizing && !col_infeasible,
                    });
                    cx += sep;
                }
            }

            let mut row_ys = vec![bounds.y(); resolved.rows];
            let mut ry = bounds.y();
            for r in 0..resolved.rows {
                row_ys[r] = ry;
                ry += row_extents[r].max(0.0);
                if r + 1 < resolved.rows {
                    let before_bounds =
                        LogicalRect::new(bounds.x(), row_ys[r], bounds.width(), row_extents[r])?;
                    let after_bounds =
                        LogicalRect::new(bounds.x(), ry + sep, bounds.width(), row_extents[r + 1])?;
                    out.splitters.push(SolvedSplitter {
                        id: SplitterId::GridTrack {
                            node: node_id,
                            axis: Axis::Vertical,
                            index: r,
                        },
                        root: root_id,
                        axis: Axis::Vertical,
                        draw_bounds: LogicalRect::new(bounds.x(), ry, bounds.width(), sep)?,
                        hit_bounds: LogicalRect::new(
                            bounds.x(),
                            ry - hit_pad,
                            bounds.width(),
                            hit_ext,
                        )?,
                        before_bounds,
                        after_bounds,
                        operable: policy.allow_resizing && !row_infeasible,
                    });
                    ry += sep;
                }
            }

            for (idx, cid) in children.iter().enumerate() {
                if !tree.is_node_visible(*cid) {
                    continue;
                }
                let r = idx / resolved.columns;
                let c = idx % resolved.columns;
                if r >= resolved.rows {
                    break;
                }
                let cell = LogicalRect::new(
                    col_xs[c],
                    row_ys[r],
                    col_extents[c].max(0.0),
                    row_extents[r].max(0.0),
                )?;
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
        }
    }
    Ok(())
}

#[allow(clippy::type_complexity)]
fn compute_grid_track_bounds_memo(
    tree: &WorkspaceTree,
    children: &[NodeId],
    resolved: ResolvedGridShape,
    memo: &FastMap<NodeId, NodeMemo>,
) -> (Vec<f64>, Vec<Option<f64>>, Vec<f64>, Vec<Option<f64>>) {
    let mut col_mins = vec![0.0_f64; resolved.columns];
    let mut row_mins = vec![0.0_f64; resolved.rows];
    let mut col_has_vis = vec![false; resolved.columns];
    let mut row_has_vis = vec![false; resolved.rows];
    let mut col_all_bounded = vec![true; resolved.columns];
    let mut row_all_bounded = vec![true; resolved.rows];
    let mut col_max_env = vec![0.0_f64; resolved.columns];
    let mut row_max_env = vec![0.0_f64; resolved.rows];

    let capacity = resolved.rows.saturating_mul(resolved.columns);
    for (idx, &cid) in children.iter().take(capacity).enumerate() {
        let Some(&m) = memo.get(&cid) else {
            continue;
        };
        if !m.visible || !tree.nodes.contains_key(&cid) {
            continue;
        }
        let r = idx / resolved.columns;
        let c = idx % resolved.columns;
        col_has_vis[c] = true;
        row_has_vis[r] = true;
        col_mins[c] = col_mins[c].max(m.bounds.min_w);
        row_mins[r] = row_mins[r].max(m.bounds.min_h);
        match m.bounds.max_w {
            Some(mx) => col_max_env[c] = col_max_env[c].max(mx),
            None => col_all_bounded[c] = false,
        }
        match m.bounds.max_h {
            Some(my) => row_max_env[r] = row_max_env[r].max(my),
            None => row_all_bounded[r] = false,
        }
    }

    let col_maxs: Vec<Option<f64>> = (0..resolved.columns)
        .map(|c| (col_has_vis[c] && col_all_bounded[c]).then(|| col_max_env[c].max(col_mins[c])))
        .collect();
    let row_maxs: Vec<Option<f64>> = (0..resolved.rows)
        .map(|r| (row_has_vis[r] && row_all_bounded[r]).then(|| row_max_env[r].max(row_mins[r])))
        .collect();
    (col_mins, col_maxs, row_mins, row_maxs)
}

/// Zero-allocation stack fast path of [`solve_track_extents`] for 2-way splits.
fn solve_track_extents_two(
    available: f64,
    weights: [f64; 2],
    mins: [f64; 2],
    maxs: [Option<f64>; 2],
    prefer_central: Option<usize>,
    overflow: PaneOverflowPolicy,
) -> ([f64; 2], bool) {
    let available = available.max(0.0);
    let eff = [
        {
            let m = mins[0].max(0.0);
            maxs[0].map_or(m, |mx| m.min(mx.max(0.0)))
        },
        {
            let m = mins[1].max(0.0);
            maxs[1].map_or(m, |mx| m.min(mx.max(0.0)))
        },
    ];
    let max_min = eff[0].max(eff[1]);
    let infeasible = if max_min > 0.0 {
        (eff[0] / max_min) + (eff[1] / max_min) > (available + 1e-6) / max_min
    } else {
        false
    };
    if infeasible {
        return match overflow {
            PaneOverflowPolicy::Clip => (eff, true),
            PaneOverflowPolicy::Compress => {
                let scaled_sum = (eff[0] / max_min) + (eff[1] / max_min);
                let exts = if scaled_sum > 0.0 && max_min > 0.0 {
                    [
                        available * ((eff[0] / max_min) / scaled_sum),
                        available * ((eff[1] / max_min) / scaled_sum),
                    ]
                } else {
                    [0.0, 0.0]
                };
                (exts, true)
            }
        };
    }

    let w0 = weights[0].max(0.0);
    let w1 = weights[1].max(0.0);
    let w_sum = w0 + w1;
    let raw0 = if w_sum > 0.0 {
        available * (w0 / w_sum)
    } else {
        available * 0.5
    };
    let raw1 = if w_sum > 0.0 {
        available * (w1 / w_sum)
    } else {
        available * 0.5
    };
    let mut extents = [
        raw0.clamp(eff[0], maxs[0].unwrap_or(f64::INFINITY)),
        raw1.clamp(eff[1], maxs[1].unwrap_or(f64::INFINITY)),
    ];

    for _ in 0..4 {
        let mut delta = available - (extents[0] + extents[1]);
        if !delta.is_finite() || delta.abs() <= 1e-7 {
            break;
        }
        let can_move = |i: usize, d: f64, exts: [f64; 2]| -> bool {
            if d > 0.0 {
                maxs[i].is_none_or(|mx| exts[i] < mx - 1e-9)
            } else {
                exts[i] > eff[i] + 1e-9
            }
        };
        if let Some(ci) = prefer_central
            && can_move(ci, delta, extents)
        {
            let hi = maxs[ci].unwrap_or(f64::INFINITY);
            let next = (extents[ci] + delta).clamp(eff[ci], hi);
            delta -= next - extents[ci];
            extents[ci] = next;
            if delta.abs() <= 1e-7 {
                break;
            }
        }
        let m0 = can_move(0, delta, extents);
        let m1 = can_move(1, delta, extents);
        if !m0 && !m1 {
            break;
        }
        let free_w = (if m0 { w0 } else { 0.0 }) + (if m1 { w1 } else { 0.0 });
        let free_n = (usize::from(m0) + usize::from(m1)) as f64;
        let mut progressed = false;
        for (i, eligible) in [(0, m0), (1, m1)] {
            if !eligible {
                continue;
            }
            let wi = if i == 0 { w0 } else { w1 };
            let share = if free_w > 0.0 {
                wi / free_w
            } else {
                1.0 / free_n
            };
            let hi = maxs[i].unwrap_or(f64::INFINITY);
            let next = (extents[i] + delta * share).clamp(eff[i], hi);
            if (next - extents[i]).abs() > 1e-12 {
                progressed = true;
            }
            extents[i] = next;
        }
        if !progressed {
            break;
        }
    }

    (extents, false)
}

/// Solves N weighted tracks within `available` space subject to per-track `mins` and optional `maxs`.
///
/// Returns `(extents, infeasible)`, where `infeasible` is `true` whenever `sum(mins) > available`
/// (whether under [`PaneOverflowPolicy::Clip`] or [`PaneOverflowPolicy::Compress`]).
pub(crate) fn solve_track_extents(
    available: f64,
    weights: &[f64],
    mins: &[f64],
    maxs: &[Option<f64>],
    prefer_central: Option<usize>,
    overflow: PaneOverflowPolicy,
) -> (Vec<f64>, bool) {
    let n = weights.len();
    if n == 0 {
        return (Vec::new(), false);
    }
    let available = available.max(0.0);
    let effective_mins: Vec<f64> = (0..n)
        .map(|i| {
            let m = mins[i].max(0.0);
            maxs[i].map_or(m, |mx| m.min(mx.max(0.0)))
        })
        .collect();

    // Overflow-safe check for `sum(effective_mins) > available + 1e-6` even when inputs approach `f64::MAX`.
    let max_min = effective_mins.iter().copied().fold(0.0_f64, f64::max);
    let infeasible = if max_min > 0.0 {
        let scaled_sum: f64 = effective_mins.iter().map(|m| m / max_min).sum();
        scaled_sum > (available + 1e-6) / max_min
    } else {
        false
    };

    if infeasible {
        return match overflow {
            PaneOverflowPolicy::Clip => (effective_mins, true),
            PaneOverflowPolicy::Compress => {
                let scaled_sum: f64 = effective_mins.iter().map(|m| m / max_min).sum();
                let extents = if scaled_sum > 0.0 && max_min > 0.0 {
                    effective_mins
                        .into_iter()
                        .map(|m| available * ((m / max_min) / scaled_sum))
                        .collect()
                } else {
                    vec![0.0; n]
                };
                (extents, true)
            }
        };
    }

    // Initial weighted allocation clamped into each track's feasible `[effective_min, max]` box.
    let weight_sum: f64 = weights.iter().copied().filter(|w| *w > 0.0).sum();
    let mut extents: Vec<f64> = (0..n)
        .map(|i| {
            let raw = if weight_sum > 0.0 {
                available * (weights[i].max(0.0) / weight_sum)
            } else {
                available / (n as f64)
            };
            let hi = maxs[i].unwrap_or(f64::INFINITY);
            raw.clamp(effective_mins[i], hi)
        })
        .collect();

    // Direction-aware redistribution: tracks clamped at `min` remain eligible to GROW when `delta > 0`,
    // and tracks clamped at `max` remain eligible to SHRINK when `delta < 0`.
    for _ in 0..=(n * 2 + 2) {
        let current_sum: f64 = extents.iter().sum();
        let mut delta = available - current_sum;
        if !delta.is_finite() || delta.abs() <= 1e-7 {
            break;
        }

        let can_move = |i: usize, d: f64, exts: &[f64]| -> bool {
            if d > 0.0 {
                maxs[i].is_none_or(|mx| exts[i] < mx - 1e-9)
            } else {
                exts[i] > effective_mins[i] + 1e-9
            }
        };

        // PreferCentral absorbs surplus or yields deficit first if it has capacity in `delta`'s direction.
        if let Some(ci) = prefer_central
            && can_move(ci, delta, &extents)
        {
            let hi = maxs[ci].unwrap_or(f64::INFINITY);
            let next = (extents[ci] + delta).clamp(effective_mins[ci], hi);
            let used = next - extents[ci];
            extents[ci] = next;
            delta -= used;
            if delta.abs() <= 1e-7 {
                break;
            }
        }

        let eligible: Vec<usize> = (0..n).filter(|&i| can_move(i, delta, &extents)).collect();
        if eligible.is_empty() {
            break;
        }
        let free_weight_sum: f64 = eligible.iter().map(|&i| weights[i].max(0.0)).sum();
        let free_count = eligible.len();
        let mut any_progress = false;
        for &i in &eligible {
            let share = if free_weight_sum > 0.0 {
                weights[i].max(0.0) / free_weight_sum
            } else {
                1.0 / (free_count as f64)
            };
            let hi = maxs[i].unwrap_or(f64::INFINITY);
            let next = (extents[i] + delta * share).clamp(effective_mins[i], hi);
            if (next - extents[i]).abs() > 1e-12 {
                any_progress = true;
            }
            extents[i] = next;
        }
        if !any_progress {
            break;
        }
    }

    (extents, false)
}

/// Detects multi-arm orthogonal splitter junctions where horizontal and vertical dividers meet,
/// preserving topological boundary identity so distinct close parallel tracks never merge.
fn detect_junctions(tree: &mut SolvedTree, config: &LayoutConfig) {
    if tree.splitters.len() < 2 {
        return;
    }
    let radius = config.junction_hit_extent.max(config.splitter_hit_extent);
    let tol = config.splitter_thickness.max(1.0) + 2.0;

    // Partition horizontal splitters (vertical bars) and vertical splitters (horizontal bars).
    let mut h_bars: Vec<(usize, RootId, f64, f64, f64)> = Vec::new();
    let mut v_bars: Vec<(usize, RootId, f64, f64, f64)> = Vec::new();
    for (idx, s) in tree.splitters.iter().enumerate() {
        match s.axis {
            Axis::Horizontal => h_bars.push((
                idx,
                s.root,
                s.draw_bounds.center().x(),
                s.draw_bounds.y(),
                s.draw_bounds.max().y(),
            )),
            Axis::Vertical => v_bars.push((
                idx,
                s.root,
                s.draw_bounds.center().y(),
                s.draw_bounds.x(),
                s.draw_bounds.max().x(),
            )),
        }
    }
    if h_bars.is_empty() || v_bars.is_empty() {
        return;
    }

    // Sort horizontal splitters by `hx` so each vertical bar only probes overlapping x-intervals in O(log H + K).
    h_bars.sort_by(|a, b| a.2.total_cmp(&b.2));

    let cell_size = (tol * 2.0).max(4.0);
    let cell_key = |x: f64, y: f64| -> (i64, i64) {
        (
            (x / cell_size).floor() as i64,
            (y / cell_size).floor() as i64,
        )
    };
    let mut points: Vec<(LogicalPoint, Vec<usize>)> = Vec::new();
    let mut spatial_buckets: FastMap<(i64, i64), Vec<usize>> =
        fast_map_with_capacity(h_bars.len().min(v_bars.len()));

    for &(vi, vroot, vy, vx0, vx1) in &v_bars {
        let start = h_bars.partition_point(|h| h.2 < vx0 - tol);
        let vs = &tree.splitters[vi];
        for &(hi, hroot, hx, hy0, hy1) in &h_bars[start..] {
            if hx > vx1 + tol {
                break;
            }
            if hroot != vroot || vy < hy0 - tol || vy > hy1 + tol {
                continue;
            }
            let Ok(pt) = LogicalPoint::new(hx, vy) else {
                continue;
            };
            let hs = &tree.splitters[hi];
            let (cx, cy) = cell_key(hx, vy);
            let mut found_cluster: Option<usize> = None;
            'bucket: for gx in (cx - 1)..=(cx + 1) {
                for gy in (cy - 1)..=(cy + 1) {
                    let Some(bucket) = spatial_buckets.get(&(gx, gy)) else {
                        continue;
                    };
                    for &pi in bucket {
                        let (p, arms) = &points[pi];
                        if (p.x() - pt.x()).abs() > tol || (p.y() - pt.y()).abs() > tol {
                            continue;
                        }
                        let h_ok = arms.iter().all(|&a| {
                            let s = &tree.splitters[a];
                            s.axis != Axis::Horizontal
                                || s.id == hs.id
                                || (s.draw_bounds.center().x() - hx).abs() <= 1e-2
                        });
                        let v_ok = arms.iter().all(|&a| {
                            let s = &tree.splitters[a];
                            s.axis != Axis::Vertical
                                || s.id == vs.id
                                || (s.draw_bounds.center().y() - vy).abs() <= 1e-2
                        });
                        if h_ok && v_ok {
                            found_cluster = Some(pi);
                            break 'bucket;
                        }
                    }
                }
            }
            if let Some(pi) = found_cluster {
                let arms = &mut points[pi].1;
                if !arms.contains(&hi) {
                    arms.push(hi);
                }
                if !arms.contains(&vi) {
                    arms.push(vi);
                }
            } else {
                let pi = points.len();
                points.push((pt, vec![hi, vi]));
                spatial_buckets.entry((cx, cy)).or_default().push(pi);
            }
        }
    }

    let half = radius * 0.5;
    for (pt, arm_indices) in points {
        let Some(&first_idx) = arm_indices.first() else {
            continue;
        };
        let root = tree.splitters[first_idx].root;
        let has_horizontal = arm_indices
            .iter()
            .any(|&i| tree.splitters[i].axis == Axis::Horizontal);
        let has_vertical = arm_indices
            .iter()
            .any(|&i| tree.splitters[i].axis == Axis::Vertical);
        if !has_horizontal || !has_vertical {
            continue;
        }
        let operable = arm_indices.iter().all(|&i| tree.splitters[i].operable);
        let arms: Vec<SplitterId> = arm_indices.iter().map(|&i| tree.splitters[i].id).collect();
        let Ok(hit_bounds) = LogicalRect::new(pt.x() - half, pt.y() - half, radius, radius) else {
            continue;
        };
        tree.junctions.push(SolvedJunction {
            id: JunctionId::new(root, arms),
            hit_bounds,
            has_horizontal,
            has_vertical,
            operable,
        });
    }
}

pub(crate) fn should_show_tab_bar(visibility: TabBarVisibility, visible_count: usize) -> bool {
    match visibility {
        TabBarVisibility::Always => true,
        TabBarVisibility::AutoHideSingle => visible_count > 1,
        TabBarVisibility::Hidden => false,
    }
}

pub(crate) fn tabs_geometry(
    bounds: LogicalRect,
    insets: ChromeInsets,
    show_bar: bool,
) -> Result<(Option<LogicalRect>, LogicalRect), DockError> {
    let inner = LogicalRect::new(
        bounds.x() + insets.left.max(0.0),
        bounds.y() + insets.top.max(0.0),
        (bounds.width() - insets.horizontal()).max(0.0),
        (bounds.height() - insets.top.max(0.0) - insets.bottom.max(0.0)).max(0.0),
    )?;
    if show_bar && insets.header_height > 0.0 {
        let height = insets.header_height.min(inner.height());
        let header = LogicalRect::new(inner.x(), inner.y(), inner.width(), height)?;
        Ok((Some(header), inner.inset_top(height)?))
    } else {
        Ok((None, inner))
    }
}

pub(crate) fn apply_content_insets(
    rect: LogicalRect,
    insets: ChromeInsets,
) -> Result<LogicalRect, DockError> {
    Ok(LogicalRect::new(
        rect.x() + insets.left.max(0.0),
        rect.y() + insets.top.max(0.0) + insets.header_height.max(0.0),
        (rect.width() - insets.horizontal()).max(0.0),
        (rect.height() - insets.vertical()).max(0.0),
    )?)
}

/// Computes the responsive 5-way local drop-guide cluster clipped inside `node_bounds ∩ surface_bounds`
/// and strictly disjoint from any outer root-edge pill band.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_local_drop_guides(
    node: NodeId,
    root: RootId,
    node_bounds: LogicalRect,
    surface_bounds: LogicalRect,
    outer_clearance: Option<LogicalRect>,
    config: &LayoutConfig,
    direction: LayoutDirection,
    allow_split: bool,
    allow_center: bool,
) -> DropGuideCluster {
    let visible = node_bounds.clamp_to(surface_bounds);
    let usable = if let Some(clearance) = outer_clearance {
        let Some(usable) = visible
            .intersect(clearance)
            .filter(|rect| rect.width() > 12.0 && rect.height() > 12.0)
        else {
            return DropGuideCluster {
                scope: GuideClusterScope::LocalNode(node),
                root: Some(root),
                buttons: Vec::new(),
            };
        };
        usable
    } else {
        visible
    };

    let base_btn = config.guide_button_extent.max(12.0);
    let min_btn = 16.0_f64.min(base_btn);
    let base_gap = config.guide_gap.max(2.0);
    let min_dim = usable.width().min(usable.height());
    let full_footprint = base_btn * 3.0 + base_gap * 2.0 + 4.0;
    let btn = if min_dim < full_footprint {
        ((min_dim - 8.0) / 3.35).clamp(min_btn, base_btn)
    } else {
        base_btn
    };
    let gap = if min_dim < full_footprint {
        (btn * 0.18).clamp(2.0, base_gap)
    } else {
        base_gap
    };
    let step = btn + gap;
    let center = usable.center();
    let half = btn * 0.5;
    let mk_clamped = |cx: f64, cy: f64| {
        let w = btn.min(usable.width().max(1.0));
        let h = btn.min(usable.height().max(1.0));
        let x = (cx - w * 0.5).clamp(usable.x(), (usable.max().x() - w).max(usable.x()));
        let y = (cy - h * 0.5).clamp(usable.y(), (usable.max().y() - h).max(usable.y()));
        LogicalRect::new(x, y, w, h).unwrap_or(usable)
    };
    let fits_inside = |rect: LogicalRect| {
        rect.x() >= usable.x() - 0.5
            && rect.y() >= usable.y() - 0.5
            && rect.max().x() <= usable.max().x() + 0.5
            && rect.max().y() <= usable.max().y() + 0.5
    };
    let preview = |zone: DropZone| compute_zone_preview(node_bounds, zone, direction);

    let (left_x, right_x) = match direction {
        LayoutDirection::Ltr => (center.x() - step, center.x() + step),
        LayoutDirection::Rtl => (center.x() + step, center.x() - step),
    };

    let mut buttons = Vec::with_capacity(5);
    buttons.push(DropGuideButton {
        zone: DropZone::Center,
        physical_side: None,
        bounds: mk_clamped(center.x(), center.y()),
        preview_bounds: preview(DropZone::Center),
        active: false,
        enabled: allow_center,
    });

    for (zone, cx, cy) in [
        (DropZone::Left, left_x, center.y()),
        (DropZone::Right, right_x, center.y()),
        (DropZone::Top, center.x(), center.y() - step),
        (DropZone::Bottom, center.x(), center.y() + step),
    ] {
        let rect = LogicalRect::new(cx - half, cy - half, btn, btn).unwrap_or(usable);
        if fits_inside(rect) {
            buttons.push(DropGuideButton {
                zone,
                physical_side: zone.side().map(|s| s.physical(direction)),
                bounds: rect,
                preview_bounds: preview(zone),
                active: false,
                enabled: allow_split,
            });
        }
    }

    DropGuideCluster {
        scope: GuideClusterScope::LocalNode(node),
        root: Some(root),
        buttons,
    }
}

/// Computes the outer root pills and their clearance bands for the local compass.
pub(crate) fn build_outer_root_guides(
    root: RootId,
    root_bounds: LogicalRect,
    tabs: &[SolvedTabs],
    config: &LayoutConfig,
    direction: LayoutDirection,
) -> Option<(DropGuideCluster, LogicalRect)> {
    let btn = config.guide_button_extent.max(12.0);
    let thickness = (btn * 0.65).clamp(14.0, 20.0);
    let h_len = (btn * 1.65)
        .clamp(28.0, 48.0)
        .min((root_bounds.height() * 0.35).max(thickness));
    let w_len = (btn * 1.65)
        .clamp(28.0, 48.0)
        .min((root_bounds.width() * 0.35).max(thickness));
    let margin = (config.guide_outer_inset * 0.35).clamp(4.0, 8.0);
    let gutter: f64 = 4.0;
    let width = root_bounds.width();
    let height = root_bounds.height();
    let x_margin = margin.min(width * 0.125);
    let y_margin = margin.min(height * 0.125);
    let center = root_bounds.center();
    let end = root_bounds.max();
    let horizontal_width = w_len.min(width - 2.0 * x_margin);
    let horizontal = LogicalRect::new(
        center.x() - horizontal_width * 0.5,
        root_bounds.y(),
        horizontal_width,
        height,
    )
    .ok()?
    .clamp_to(root_bounds);
    let headers = || tabs.iter().filter_map(|tabs| tabs.header_bounds);
    let header_bottom = top_header_clearance(horizontal, tabs);
    let horizontal_margin = margin.min((end.y() - header_bottom) * 0.125);
    let band_top = header_bottom + horizontal_margin;
    let band_bottom = end.y() - horizontal_margin;
    let divider = band_top + (band_bottom - band_top) * 0.5;
    let half_gutter = 0.5 * gutter.min((band_bottom - band_top) * 0.25);
    let top = guide_band(
        horizontal.x(),
        horizontal.max().x(),
        band_top,
        divider - half_gutter,
    )
    .and_then(|track| fit_outer_pill(track, thickness, band_top, headers()));
    let bottom = guide_band(
        horizontal.x(),
        horizontal.max().x(),
        divider + half_gutter,
        band_bottom,
    )
    .and_then(|track| fit_outer_pill(track, thickness, band_bottom - thickness, headers()));

    let side_half_gutter = 0.5 * gutter.min(width * 0.125);
    let side_pill = |left, right| {
        let track = guide_band(left, right, root_bounds.y() + y_margin, end.y() - y_margin)?;
        fit_outer_pill(
            track,
            h_len,
            center.y() - h_len * 0.5,
            headers().chain(
                top.into_iter()
                    .chain(bottom)
                    .map(|pill| pill.expand(gutter * 0.5)),
            ),
        )
    };
    let left_edge = root_bounds.x() + x_margin;
    let right_edge = end.x() - x_margin;
    let left = side_pill(
        left_edge,
        (left_edge + thickness).min(center.x() - side_half_gutter),
    );
    let right = side_pill(
        (right_edge - thickness).max(center.x() + side_half_gutter),
        right_edge,
    );

    let mut compass_left = root_bounds.x();
    let mut compass_right = end.x();
    let mut compass_top = root_bounds.y();
    let mut compass_bottom = end.y();
    let mut buttons = Vec::with_capacity(4);
    for side in [
        DockSide::Left,
        DockSide::Right,
        DockSide::Top,
        DockSide::Bottom,
    ] {
        let physical = side.physical(direction);
        let rect = match physical {
            DockSide::Left => left,
            DockSide::Right => right,
            DockSide::Top => top,
            DockSide::Bottom => bottom,
        };
        let Some(bounds) = rect else { continue };
        match physical {
            DockSide::Left => compass_left = (bounds.max().x() + gutter).min(end.x()),
            DockSide::Right => compass_right = (bounds.x() - gutter).max(root_bounds.x()),
            DockSide::Top => compass_top = (bounds.max().y() + gutter).min(end.y()),
            DockSide::Bottom => compass_bottom = (bounds.y() - gutter).max(root_bounds.y()),
        }
        buttons.push(DropGuideButton {
            zone: side.as_drop_zone(),
            physical_side: Some(physical),
            bounds,
            preview_bounds: compute_outer_preview(root_bounds, side, direction),
            active: false,
            enabled: true,
        });
    }
    if buttons.is_empty() {
        return None;
    }
    let compass = guide_band(
        compass_left,
        compass_right.max(compass_left),
        compass_top,
        compass_bottom.max(compass_top),
    )?;

    Some((
        DropGuideCluster {
            scope: GuideClusterScope::OuterRoot(root),
            root: Some(root),
            buttons,
        },
        compass,
    ))
}

fn top_header_clearance(track: LogicalRect, tabs: &[SolvedTabs]) -> f64 {
    let mut spans: Vec<_> = tabs
        .iter()
        .filter_map(|tabs| {
            let header = tabs.header_bounds?.intersect(track)?;
            Some((tabs.bounds.y(), header.max().y()))
        })
        .collect();
    spans.sort_unstable_by(|left, right| left.0.total_cmp(&right.0));
    let mut bottom = track.y();
    for (start, end) in spans {
        if start > bottom {
            break;
        }
        bottom = bottom.max(end);
    }
    bottom
}

fn guide_band(left: f64, right: f64, top: f64, bottom: f64) -> Option<LogicalRect> {
    LogicalRect::from_min_max(
        LogicalPoint::new(left, top).ok()?,
        LogicalPoint::new(right, bottom).ok()?,
    )
    .ok()
}

fn fit_outer_pill(
    track: LogicalRect,
    extent: f64,
    preferred_top: f64,
    blockers: impl Iterator<Item = LogicalRect>,
) -> Option<LogicalRect> {
    const MIN_EXTENT: f64 = 4.0;
    if track.width() < MIN_EXTENT || track.height() < MIN_EXTENT {
        return None;
    }
    let mut blocked: Vec<_> = blockers.filter_map(|rect| rect.intersect(track)).collect();
    blocked.sort_unstable_by(|left, right| left.y().total_cmp(&right.y()));
    let mut gap_start = track.y();
    let mut best = None::<(f64, f64, LogicalRect)>;
    for (gap_end, block_end) in blocked
        .into_iter()
        .map(|rect| (rect.y(), rect.max().y()))
        .chain(std::iter::once((track.max().y(), track.max().y())))
    {
        let height = (gap_end - gap_start).min(extent);
        if height >= MIN_EXTENT {
            let y = preferred_top.clamp(gap_start, (gap_end - height).max(gap_start));
            let distance = (y - preferred_top).abs();
            if best.is_none_or(|(best_height, best_distance, _)| {
                height
                    .total_cmp(&best_height)
                    .then_with(|| best_distance.total_cmp(&distance))
                    .is_gt()
            }) {
                let bounds = guide_band(track.x(), track.max().x(), y, (y + height).min(gap_end))?;
                best = Some((height, distance, bounds));
            }
        }
        gap_start = gap_start.max(block_end);
    }
    best.map(|(_, _, bounds)| bounds)
}

/// Computes the half-rect preview for dropping into `zone` of `bounds`.
#[must_use]
pub(crate) fn compute_zone_preview(
    bounds: LogicalRect,
    zone: DropZone,
    direction: LayoutDirection,
) -> LogicalRect {
    let half_w = bounds.width() * 0.5;
    let half_h = bounds.height() * 0.5;
    match zone {
        DropZone::Center => bounds,
        DropZone::Left | DropZone::Right => {
            let physical = zone.side().expect("directional zone").physical(direction);
            match physical {
                DockSide::Left => LogicalRect::new(bounds.x(), bounds.y(), half_w, bounds.height())
                    .unwrap_or(bounds),
                _ => LogicalRect::new(bounds.x() + half_w, bounds.y(), half_w, bounds.height())
                    .unwrap_or(bounds),
            }
        }
        DropZone::Top => {
            LogicalRect::new(bounds.x(), bounds.y(), bounds.width(), half_h).unwrap_or(bounds)
        }
        DropZone::Bottom => {
            LogicalRect::new(bounds.x(), bounds.y() + half_h, bounds.width(), half_h)
                .unwrap_or(bounds)
        }
    }
}

/// Computes the 25% outer-edge preview for dropping on `side` of `root_bounds`.
#[must_use]
pub(crate) fn compute_outer_preview(
    bounds: LogicalRect,
    side: DockSide,
    direction: LayoutDirection,
) -> LogicalRect {
    let quarter_w = bounds.width() * 0.25;
    let quarter_h = bounds.height() * 0.25;
    match side.physical(direction) {
        DockSide::Left => {
            LogicalRect::new(bounds.x(), bounds.y(), quarter_w, bounds.height()).unwrap_or(bounds)
        }
        DockSide::Right => LogicalRect::new(
            bounds.max().x() - quarter_w,
            bounds.y(),
            quarter_w,
            bounds.height(),
        )
        .unwrap_or(bounds),
        DockSide::Top => {
            LogicalRect::new(bounds.x(), bounds.y(), bounds.width(), quarter_h).unwrap_or(bounds)
        }
        DockSide::Bottom => LogicalRect::new(
            bounds.x(),
            bounds.max().y() - quarter_h,
            bounds.width(),
            quarter_h,
        )
        .unwrap_or(bounds),
    }
}
