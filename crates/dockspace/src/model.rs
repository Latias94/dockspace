//! Declarative layout builders and read-only workspace inspection types.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::error::DockError;
use crate::geometry::{Axis, DockSide, LogicalRect, PhysicalRect};
use crate::ids::{FloatingId, ItemId, MAIN_ROOT, MAIN_SURFACE, NodeId, RootId, SurfaceId, TabKey};

/// How space deltas from container constraints are distributed inside a root.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum RootAllocation {
    /// Eligible siblings share growth or shrinkage proportionally by their split weights.
    #[default]
    Weighted,
    /// The branch containing the declared central anchor absorbs or yields space first.
    PreferCentral,
}

/// Track shape declaration for a shared-track [`DockNode::Grid`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum GridShape {
    /// Explicit nonzero `(rows, columns)` dimensions; unused tail cells remain empty.
    Fixed {
        /// Number of horizontal rows.
        rows: NonZeroUsize,
        /// Number of vertical columns.
        columns: NonZeroUsize,
    },
    /// Automatically resolve balanced `(rows, columns)` from child count and available aspect ratio.
    Auto,
}

/// One direct child declared inside a composed [`DockNode::Tabs`].
#[derive(Clone, Debug, PartialEq)]
pub enum TabDecl {
    /// Direct application pane item.
    Item(ItemId),
    /// Complete nested layout subtree presented as a single named tab.
    Layout {
        /// Display label for the nested layout tab (falls back to container kind if empty).
        title: String,
        /// Nested layout tree.
        node: Box<DockNode>,
    },
}

impl From<ItemId> for TabDecl {
    fn from(item: ItemId) -> Self {
        Self::Item(item)
    }
}

/// Declarative ownership tree node used to construct or reset a [`crate::Dockspace`].
#[derive(Clone, Debug, PartialEq)]
pub enum DockNode {
    /// Bare application pane with no implicit tab bar chrome.
    Pane(ItemId),
    /// Tabbed container holding direct items and/or named nested layout subtrees.
    Tabs {
        /// Direct tab members in visual order.
        tabs: Vec<TabDecl>,
        /// Initial selected tab index (clamped to valid range).
        selected: usize,
        /// Whether this container acts as the root's persistent central anchor (allowed to stay empty).
        central: bool,
    },
    /// Ordered N-ary split container with positive relative weights.
    Split {
        /// Split layout axis.
        axis: Axis,
        /// Ordered `(child, weight)` entries.
        children: Vec<(DockNode, f64)>,
    },
    /// Shared-track 2D grid container whose row/column dividers span every incident cell.
    Grid {
        /// Fixed or automatic grid dimensions.
        shape: GridShape,
        /// Optional row track weights (defaults to equal weights when empty or mismatched).
        row_weights: Vec<f64>,
        /// Optional column track weights (defaults to equal weights when empty or mismatched).
        col_weights: Vec<f64>,
        /// Child subtrees placed in row-major order.
        children: Vec<DockNode>,
    },
}

impl DockNode {
    /// Creates a bare pane node with no implicit tab bar.
    #[must_use]
    pub const fn pane(item: ItemId) -> Self {
        Self::Pane(item)
    }

    /// Creates a `Tabs` container from an ordered list of application items.
    #[must_use]
    pub fn tabs(items: impl IntoIterator<Item = ItemId>) -> Self {
        Self::Tabs {
            tabs: items.into_iter().map(TabDecl::Item).collect(),
            selected: 0,
            central: false,
        }
    }

    /// Creates a persistent central `Tabs` anchor that survives emptying its last tab.
    #[must_use]
    pub fn central_tabs(items: impl IntoIterator<Item = ItemId>) -> Self {
        Self::Tabs {
            tabs: items.into_iter().map(TabDecl::Item).collect(),
            selected: 0,
            central: true,
        }
    }

    /// Creates a `Tabs` container supporting both direct items and named nested layout tabs.
    #[must_use]
    pub fn composed_tabs(tabs: impl IntoIterator<Item = TabDecl>) -> Self {
        Self::Tabs {
            tabs: tabs.into_iter().collect(),
            selected: 0,
            central: false,
        }
    }

    /// Creates a persistent central composed `Tabs` container.
    #[must_use]
    pub fn central_composed_tabs(tabs: impl IntoIterator<Item = TabDecl>) -> Self {
        Self::Tabs {
            tabs: tabs.into_iter().collect(),
            selected: 0,
            central: true,
        }
    }

    /// Sets the initially selected tab index on a [`Self::Tabs`] node.
    #[must_use]
    pub fn with_selected(mut self, index: usize) -> Self {
        if let Self::Tabs { selected, .. } = &mut self {
            *selected = index;
        }
        self
    }

    /// Wraps this structural node as a named [`TabDecl::Layout`] for insertion inside composed tabs.
    #[must_use]
    pub fn named_tab(self, title: impl Into<String>) -> TabDecl {
        TabDecl::Layout {
            title: title.into(),
            node: Box::new(self),
        }
    }

    /// Creates a weighted N-ary split container.
    pub fn split(
        axis: Axis,
        children: impl IntoIterator<Item = (Self, f64)>,
    ) -> Result<Self, DockError> {
        let children: Vec<_> = children.into_iter().collect();
        if children.is_empty() {
            return Err(DockError::InvalidLayout(
                "split must contain at least one child",
            ));
        }
        if children
            .iter()
            .any(|(_, weight)| !weight.is_finite() || *weight <= 0.0)
        {
            return Err(DockError::InvalidWeights);
        }
        Ok(Self::Split { axis, children })
    }

    /// Creates an equally weighted N-ary split container.
    pub fn equal_split(
        axis: Axis,
        children: impl IntoIterator<Item = Self>,
    ) -> Result<Self, DockError> {
        let children: Vec<_> = children.into_iter().map(|c| (c, 1.0)).collect();
        Self::split(axis, children)
    }

    /// Creates a shared-track grid container with equal row/column shares.
    pub fn grid(
        shape: GridShape,
        children: impl IntoIterator<Item = Self>,
    ) -> Result<Self, DockError> {
        let children: Vec<_> = children.into_iter().collect();
        if children.is_empty() {
            return Err(DockError::InvalidLayout(
                "grid must contain at least one child",
            ));
        }
        if let GridShape::Fixed { rows, columns } = shape {
            let capacity = rows.get().saturating_mul(columns.get());
            if children.len() > capacity {
                return Err(DockError::InvalidLayout(
                    "grid children exceed fixed grid capacity",
                ));
            }
        }
        Ok(Self::Grid {
            shape,
            row_weights: Vec::new(),
            col_weights: Vec::new(),
            children,
        })
    }

    /// Creates a shared-track grid container with explicit row and column weights.
    pub fn grid_with_weights(
        shape: GridShape,
        row_weights: impl IntoIterator<Item = f64>,
        col_weights: impl IntoIterator<Item = f64>,
        children: impl IntoIterator<Item = Self>,
    ) -> Result<Self, DockError> {
        let row_weights: Vec<_> = row_weights.into_iter().collect();
        let col_weights: Vec<_> = col_weights.into_iter().collect();
        if row_weights
            .iter()
            .chain(&col_weights)
            .any(|w| !w.is_finite() || *w <= 0.0)
        {
            return Err(DockError::InvalidWeights);
        }
        let mut node = Self::grid(shape, children)?;
        if let Self::Grid {
            row_weights: rw,
            col_weights: cw,
            ..
        } = &mut node
        {
            *rw = row_weights;
            *cw = col_weights;
        }
        Ok(node)
    }
}

/// Declarative root layout owning one [`DockNode`] tree.
#[derive(Clone, Debug, PartialEq)]
pub struct DockRoot {
    /// Stable root identifier.
    pub id: RootId,
    /// Root ownership tree.
    pub node: DockNode,
    /// Space distribution policy when constraints displace weighted sizes.
    pub allocation: RootAllocation,
    /// Optional human-readable root label (used for floating frames or pop-out windows).
    pub title: Option<String>,
}

impl DockRoot {
    /// Creates a root with default [`RootAllocation::Weighted`].
    #[must_use]
    pub const fn new(id: RootId, node: DockNode) -> Self {
        Self {
            id,
            node,
            allocation: RootAllocation::Weighted,
            title: None,
        }
    }

    /// Sets the root allocation strategy.
    #[must_use]
    pub const fn with_allocation(mut self, allocation: RootAllocation) -> Self {
        self.allocation = allocation;
        self
    }

    /// Sets an optional title for this root.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }
}

/// Declarative specification for one collapsible side drawer docked around a surface's main area.
#[derive(Clone, Debug, PartialEq)]
pub struct EdgeDockSpec {
    /// Which edge of the surface this drawer occupies.
    pub side: DockSide,
    /// Root layout inside the drawer.
    pub root: DockRoot,
    /// Initial open/collapsed state.
    pub open: bool,
    /// Whether the user may collapse this drawer.
    pub collapsible: bool,
    /// Initial extent along the drawer's perpendicular axis in logical points.
    pub size: f64,
    /// Minimum open extent in logical points.
    pub min_size: f64,
    /// Optional maximum open extent in logical points.
    pub max_size: Option<f64>,
    /// Strip extent shown when collapsed (`0.0` hides the collapsed strip completely).
    pub collapsed_strip_extent: f64,
    /// When `true`, temporarily collapses this drawer during solving if the surface is too narrow/short
    /// to satisfy both the main root's minimum bounds and this drawer's `min_size` (preserving persisted `open` intent).
    pub auto_collapse_below_main_min: bool,
}

impl EdgeDockSpec {
    /// Creates an open, collapsible edge dock with sensible defaults (`extent = 260`, `min = 140`).
    #[must_use]
    pub fn new(side: DockSide, root: DockRoot, extent: f64) -> Self {
        Self {
            side,
            root,
            open: true,
            collapsible: true,
            size: extent,
            min_size: 140.0,
            max_size: None,
            collapsed_strip_extent: if matches!(side, DockSide::Bottom) {
                28.0
            } else {
                0.0
            },
            auto_collapse_below_main_min: false,
        }
    }

    /// Sets initial open state.
    #[must_use]
    pub const fn with_open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// Sets whether the drawer may be collapsed.
    #[must_use]
    pub const fn with_collapsible(mut self, collapsible: bool) -> Self {
        self.collapsible = collapsible;
        self
    }

    /// Sets minimum and optional maximum open extent.
    #[must_use]
    pub const fn with_limits(mut self, min_size: f64, max_size: Option<f64>) -> Self {
        self.min_size = min_size;
        self.max_size = max_size;
        self
    }

    /// Sets collapsed strip thickness (`0.0` takes no space when collapsed).
    #[must_use]
    pub const fn with_collapsed_strip(mut self, extent: f64) -> Self {
        self.collapsed_strip_extent = extent;
        self
    }

    /// Enables or disables automatic narrow-window degradation when the surface cannot fit both
    /// the main root's minimum size and this drawer's `min_size`.
    #[must_use]
    pub const fn with_auto_collapse_below_main_min(mut self, enabled: bool) -> Self {
        self.auto_collapse_below_main_min = enabled;
        self
    }

    /// Validates all numeric bounds on this edge dock specification.
    pub fn validate(&self) -> Result<(), DockError> {
        if !self.size.is_finite()
            || self.size < 0.0
            || !self.min_size.is_finite()
            || self.min_size < 0.0
            || self
                .max_size
                .is_some_and(|m| !m.is_finite() || m < self.min_size)
            || !self.collapsed_strip_extent.is_finite()
            || self.collapsed_strip_extent < 0.0
        {
            return Err(DockError::InvalidLayout("invalid edge dock size limits"));
        }
        Ok(())
    }
}

/// Declarative specification for one contained floating root inside a surface.
#[derive(Clone, Debug, PartialEq)]
pub struct FloatingSpec {
    /// Stable floating presentation identifier.
    pub id: FloatingId,
    /// Root layout hosted inside this floating frame.
    pub root: DockRoot,
    /// Initial surface-local logical outer rectangle.
    pub bounds: LogicalRect,
}

impl FloatingSpec {
    /// Creates a new contained floating specification.
    #[must_use]
    pub const fn new(id: FloatingId, root: DockRoot, bounds: LogicalRect) -> Self {
        Self { id, root, bounds }
    }
}

/// Declarative logical surface (one main window or pop-out window).
#[derive(Clone, Debug, PartialEq)]
pub struct DockSurface {
    /// Stable surface identifier.
    pub id: SurfaceId,
    /// Optional primary root occupying the surface's central region.
    pub main: Option<DockRoot>,
    /// Collapsible edge drawers surrounding `main`.
    pub edge_docks: Vec<EdgeDockSpec>,
    /// Contained floating roots in back-to-front Z-order.
    pub floating: Vec<FloatingSpec>,
    /// Optional desktop physical placement hint for pop-out OS windows.
    pub viewport_hint: Option<PhysicalRect>,
}

impl DockSurface {
    /// Creates a surface with one main root and no edge docks or floating windows.
    #[must_use]
    pub const fn new(id: SurfaceId, main: DockRoot) -> Self {
        Self {
            id,
            main: Some(main),
            edge_docks: Vec::new(),
            floating: Vec::new(),
            viewport_hint: None,
        }
    }

    /// Adds a collapsible edge dock to this surface.
    #[must_use]
    pub fn with_edge_dock(mut self, dock: EdgeDockSpec) -> Self {
        self.edge_docks.push(dock);
        self
    }

    /// Adds a contained floating window to this surface.
    #[must_use]
    pub fn with_floating(mut self, floating: FloatingSpec) -> Self {
        self.floating.push(floating);
        self
    }

    /// Attaches a physical desktop bounds hint (used when opening a pop-out OS window).
    #[must_use]
    pub const fn with_viewport_hint(mut self, hint: PhysicalRect) -> Self {
        self.viewport_hint = Some(hint);
        self
    }
}

/// Complete declarative docking layout used to initialize or reset a [`crate::Dockspace`].
#[derive(Clone, Debug, PartialEq)]
pub struct DockLayout {
    /// All logical surfaces in the workspace (the first is the primary main surface).
    pub surfaces: Vec<DockSurface>,
    /// Initial set of hidden items (must belong to `surfaces`).
    pub hidden_items: BTreeSet<ItemId>,
}

impl DockLayout {
    /// Creates a single-surface layout using [`MAIN_SURFACE`] and [`MAIN_ROOT`].
    #[must_use]
    pub fn single(node: DockNode) -> Self {
        Self {
            surfaces: vec![DockSurface::new(
                MAIN_SURFACE,
                DockRoot::new(MAIN_ROOT, node),
            )],
            hidden_items: BTreeSet::new(),
        }
    }

    /// Creates a layout from one or more surfaces.
    pub fn new(surfaces: impl IntoIterator<Item = DockSurface>) -> Result<Self, DockError> {
        let surfaces: Vec<_> = surfaces.into_iter().collect();
        if surfaces.is_empty() {
            return Err(DockError::InvalidLayout(
                "layout must contain at least one surface",
            ));
        }
        Ok(Self {
            surfaces,
            hidden_items: BTreeSet::new(),
        })
    }

    /// Marks initial items as hidden while preserving their slots and split weights.
    #[must_use]
    pub fn with_hidden_items(mut self, items: impl IntoIterator<Item = ItemId>) -> Self {
        self.hidden_items.extend(items);
        self
    }
}

/// Read-only location summary for an application item inside [`crate::Dockspace`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemLocation {
    /// Owning logical surface.
    pub surface: SurfaceId,
    /// Owning root (main, edge dock, or floating).
    pub root: RootId,
    /// Contained floating presentation owning this item, or `None` if docked in main/edge areas.
    pub floating: Option<FloatingId>,
    /// Immediate container node (`Pane` or `Tabs`).
    pub node: NodeId,
    /// Tab index when inside a `Tabs` container, or `None` for a bare `Pane`.
    pub tab_index: Option<usize>,
    /// Whether the item is not hidden.
    pub visible: bool,
    /// Whether the item is currently displayed through every ancestor tab selection and open edge dock.
    pub active: bool,
}

/// Semantic target for maximizing one container, item, or root temporarily.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ZoomTarget {
    /// Maximize a single container node (typically a `Tabs` container, preserving its tab bar).
    Node(NodeId),
    /// Maximize a single item full-bleed (hiding its enclosing tab bar for distraction-free focus).
    Item(ItemId),
    /// Maximize an entire root.
    Root(RootId),
}

/// Classification of one logical surface in the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum SurfaceKind {
    /// Primary application host surface.
    Main,
    /// Independent managed pop-out OS window surface.
    PopOut,
    /// Transient tear-off drag preview surface awaiting commit or cancel.
    Provisional,
}

/// Read-only snapshot of one member inside a `Tabs` container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabMemberInfo {
    /// Direct tab key (`Item` or nested `Layout`).
    pub key: TabKey,
    /// Direct item ID, if this is an item tab.
    pub item: Option<ItemId>,
    /// Custom title for layout tabs (`None` for item tabs whose title is app-owned).
    pub layout_title: Option<String>,
    /// Whether this tab is currently visible (for layout tabs, true if any descendant item is visible).
    pub visible: bool,
    /// Whether this tab is currently selected.
    pub selected: bool,
}
