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
    /// Explicit nonzero `(rows, columns)` dimensions with shared tracks in a full grid.
    /// Sparse grids compact in row order, retaining shared tracks when the surviving cells
    /// form a rectangle of at least two rows and two columns. Otherwise, nonempty rows
    /// become horizontal splits where needed and stack vertically. A sole child is unwrapped.
    Fixed {
        /// Number of horizontal rows.
        rows: NonZeroUsize,
        /// Number of vertical columns.
        columns: NonZeroUsize,
    },
    /// Automatically resolve balanced `(rows, columns)` from child count and available aspect ratio.
    Auto,
}

impl GridShape {
    pub(crate) fn has_room(self, child_count: usize) -> bool {
        match self {
            Self::Auto => true,
            Self::Fixed { rows, columns } => child_count < rows.get().saturating_mul(columns.get()),
        }
    }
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
        /// Number of leading pinned tabs in `tabs` (clamped to `tabs.len()`).
        pinned_count: usize,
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
            pinned_count: 0,
        }
    }

    /// Creates a persistent central `Tabs` anchor that survives emptying its last tab.
    #[must_use]
    pub fn central_tabs(items: impl IntoIterator<Item = ItemId>) -> Self {
        Self::Tabs {
            tabs: items.into_iter().map(TabDecl::Item).collect(),
            selected: 0,
            central: true,
            pinned_count: 0,
        }
    }

    /// Creates a `Tabs` container supporting both direct items and named nested layout tabs.
    #[must_use]
    pub fn composed_tabs(tabs: impl IntoIterator<Item = TabDecl>) -> Self {
        Self::Tabs {
            tabs: tabs.into_iter().collect(),
            selected: 0,
            central: false,
            pinned_count: 0,
        }
    }

    /// Creates a persistent central composed `Tabs` container.
    #[must_use]
    pub fn central_composed_tabs(tabs: impl IntoIterator<Item = TabDecl>) -> Self {
        Self::Tabs {
            tabs: tabs.into_iter().collect(),
            selected: 0,
            central: true,
            pinned_count: 0,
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

    /// Sets the number of leading pinned tabs on a [`Self::Tabs`] node.
    #[must_use]
    pub fn with_pinned_count(mut self, count: usize) -> Self {
        if let Self::Tabs { pinned_count, .. } = &mut self {
            *pinned_count = count;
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

/// How a drawer shares space with the main tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(
    feature = "serde",
    derive(Serialize, Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum EdgeDockMode {
    /// Reserve space beside the main tree.
    #[default]
    Docked,
    /// Overlay the main tree inside the island stage.
    Island,
}

/// Declarative specification for one collapsible side drawer docked around a surface's main area.
#[derive(Clone, Debug, PartialEq)]
pub struct EdgeDockSpec {
    /// Reservation or overlay mode.
    pub mode: EdgeDockMode,
    /// Whether the application permits changing mode.
    pub allow_mode_change: bool,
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
            mode: EdgeDockMode::Docked,
            allow_mode_change: true,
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

    /// Sets the drawer presentation.
    #[must_use]
    pub const fn with_mode(mut self, mode: EdgeDockMode) -> Self {
        self.mode = mode;
        self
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
        // Keep invalid inputs intact for validate(), including non-finite extents.
        if self.size.is_finite()
            && self.size >= 0.0
            && min_size.is_finite()
            && min_size >= 0.0
            && match max_size {
                Some(max) => max.is_finite() && max >= min_size,
                None => true,
            }
        {
            self.size = self.clamped_size();
        }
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

    /// Returns the size clamped to the drawer minimum and optional maximum.
    #[must_use]
    pub const fn clamped_size(&self) -> f64 {
        Self::clamp_extent(self.size, self.min_size, self.max_size)
    }

    pub(crate) const fn clamp_extent(size: f64, min: f64, max: Option<f64>) -> f64 {
        if !size.is_finite() {
            return size;
        }
        let mut clamped = if min.is_finite() && size < min {
            min
        } else {
            size
        };
        if let Some(limit) = max
            && limit.is_finite()
            && clamped > limit
        {
            clamped = limit;
        }
        clamped
    }
}

/// Application-level policy constraints for an edge drawer (separate from persisted user `open` / `size`).
///
/// Hosts can apply an [`EdgeDockPolicy`] via [`DockLayout::apply_edge_dock_policy`] right after
/// restoring a persisted document so new app releases update drawer constraints without clobbering
/// the user's open state or resized width/height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeDockPolicy {
    /// Overrides the saved presentation and disables mode changes when specified.
    pub forced_mode: Option<EdgeDockMode>,
    /// Whether interactive mode changes are permitted.
    pub allow_mode_change: bool,
    /// Whether the user may collapse this drawer.
    pub collapsible: bool,
    /// Minimum open extent in logical points.
    pub min_size: f64,
    /// Optional maximum open extent in logical points.
    pub max_size: Option<f64>,
    /// Strip extent shown when collapsed (`0.0` hides the collapsed strip completely).
    pub collapsed_strip_extent: f64,
    /// Automatically collapse temporarily when the surface cannot fit both main min size and drawer min size.
    pub auto_collapse_below_main_min: bool,
}

impl EdgeDockPolicy {
    /// Returns the default edge dock constraints matching [`EdgeDockSpec::new`] for `side`.
    #[must_use]
    pub const fn default_for(side: DockSide) -> Self {
        Self {
            forced_mode: None,
            allow_mode_change: true,
            collapsible: true,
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

    /// Validates numeric limits on this policy.
    pub fn validate(&self) -> Result<(), DockError> {
        if !self.min_size.is_finite()
            || self.min_size < 0.0
            || self
                .max_size
                .is_some_and(|m| !m.is_finite() || m < self.min_size)
            || !self.collapsed_strip_extent.is_finite()
            || self.collapsed_strip_extent < 0.0
        {
            return Err(DockError::InvalidLayout("invalid edge dock policy limits"));
        }
        Ok(())
    }
}

/// Coordinate system used to store a pop-out OS window's desktop bounds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum ViewportCoordinateSpace {
    /// Global top-left physical desktop pixels (Windows Win32, Linux X11).
    #[default]
    Physical,
    /// Global top-left logical desktop points (macOS `AppKit`).
    Logical,
}

/// Durable presentation state of a pop-out OS window (minimized state is never persisted).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum ViewportWindowState {
    /// Standard floating/windowed OS window.
    #[default]
    Normal,
    /// Maximized / zoomed to the display work area (normal restored bounds remain stored in [`ViewportPlacement::bounds`]).
    Maximized,
}

/// Cross-platform, DPI-aware placement descriptor for a pop-out OS window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportPlacement {
    /// Normal (restored, non-minimized, non-maximized) outer window bounds in [`Self::coordinate_space`].
    pub bounds: PhysicalRect,
    /// Coordinate unit used by [`Self::bounds`].
    pub coordinate_space: ViewportCoordinateSpace,
    /// Display backing DPI scale factor active when [`Self::bounds`] was recorded (`1.0` = 96 DPI, `2.0` = 200%/Retina).
    pub scale_factor: f64,
    /// Durable presentation state (`Normal` or `Maximized`).
    pub state: ViewportWindowState,
}

impl ViewportPlacement {
    /// Creates and validates a [`ViewportPlacement`].
    pub fn new(
        bounds: PhysicalRect,
        coordinate_space: ViewportCoordinateSpace,
        scale_factor: f64,
        state: ViewportWindowState,
    ) -> Result<Self, DockError> {
        let placement = Self {
            bounds,
            coordinate_space,
            scale_factor,
            state,
        };
        placement.validate()?;
        Ok(placement)
    }

    /// Creates a normal physical-pixel placement at `scale_factor = 1.0`.
    #[must_use]
    pub const fn physical(bounds: PhysicalRect) -> Self {
        Self {
            bounds,
            coordinate_space: ViewportCoordinateSpace::Physical,
            scale_factor: 1.0,
            state: ViewportWindowState::Normal,
        }
    }

    /// Creates a normal logical-point placement (e.g. macOS `AppKit`) with explicit backing `scale_factor`.
    pub fn logical(bounds: PhysicalRect, scale_factor: f64) -> Result<Self, DockError> {
        Self::new(
            bounds,
            ViewportCoordinateSpace::Logical,
            scale_factor,
            ViewportWindowState::Normal,
        )
    }

    /// Sets the durable presentation state (`Normal` or `Maximized`).
    #[must_use]
    pub const fn with_state(mut self, state: ViewportWindowState) -> Self {
        self.state = state;
        self
    }

    /// Sets and validates the recorded display DPI `scale_factor`.
    pub fn with_scale_factor(mut self, scale_factor: f64) -> Result<Self, DockError> {
        self.scale_factor = scale_factor;
        self.validate()?;
        Ok(self)
    }

    /// Validates that `scale_factor` is finite and strictly positive.
    pub fn validate(&self) -> Result<(), DockError> {
        if !self.scale_factor.is_finite() || self.scale_factor <= 0.0 {
            return Err(DockError::InvalidLayout(
                "viewport placement scale_factor must be finite and positive",
            ));
        }
        Ok(())
    }
}

/// How a floating frame follows a change in the offered work rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FloatingRebaseMode {
    /// Keep the offset from the padded origin.
    #[default]
    PreserveOriginOffset,
    /// Preserve the fraction of available travel along each axis.
    Proportional,
}

impl FloatingRebaseMode {
    pub(crate) fn project(
        self,
        frame: LogicalRect,
        old: LogicalRect,
        new: LogicalRect,
        config: &crate::LayoutConfig,
    ) -> Result<LogicalRect, DockError> {
        self.project_with_title_height(frame, old, new, config, config.floating_title_height)
    }

    pub(crate) fn project_with_title_height(
        self,
        frame: LogicalRect,
        old: LogicalRect,
        new: LogicalRect,
        config: &crate::LayoutConfig,
        title_height: f64,
    ) -> Result<LogicalRect, DockError> {
        let old = old.inset(config.surface_padding)?;
        let new = new.inset(config.surface_padding)?;
        let position = |axis: Axis, value: f64, start: f64, end: f64| {
            let old_slack = old.axis_extent(axis) - frame.axis_extent(axis);
            let new_slack = new.axis_extent(axis) - frame.axis_extent(axis);
            if start.to_bits() == end.to_bits()
                && (self == Self::PreserveOriginOffset
                    || old_slack.to_bits() == new_slack.to_bits())
            {
                value
            } else if self == Self::Proportional && old_slack > 1e-6 && new_slack > 1e-6 {
                end + ((value - start) / old_slack) * new_slack
            } else {
                end + (value - start)
            }
        };
        let projected = LogicalRect::new(
            position(Axis::Horizontal, frame.x(), old.x(), new.x()),
            position(Axis::Vertical, frame.y(), old.y(), new.y()),
            frame.width(),
            frame.height(),
        )?;
        crate::interaction::constrain_floating_position_with_title_height(
            projected,
            Some(new),
            config,
            title_height,
        )
    }
}

/// Declarative specification for one contained floating root inside a surface.
#[derive(Clone, Debug, PartialEq)]
pub struct FloatingSpec {
    /// Offered work rectangle at the last committed geometry change.
    pub work_rect: Option<LogicalRect>,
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
        Self {
            id,
            root,
            bounds,
            work_rect: None,
        }
    }

    /// Records the coordinate reference for the saved frame.
    #[must_use]
    pub const fn with_work_rect(mut self, rect: LogicalRect) -> Self {
        self.work_rect = Some(rect);
        self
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
    /// Optional cross-platform DPI-aware OS placement descriptor for pop-out windows.
    pub viewport_placement: Option<ViewportPlacement>,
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
            viewport_placement: None,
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

    /// Attaches a physical desktop bounds hint (convenience wrapper over [`Self::with_viewport_placement`]).
    #[must_use]
    pub const fn with_viewport_hint(mut self, hint: PhysicalRect) -> Self {
        self.viewport_placement = Some(ViewportPlacement::physical(hint));
        self
    }

    /// Attaches a full DPI-aware [`ViewportPlacement`] descriptor for a pop-out OS window.
    #[must_use]
    pub const fn with_viewport_placement(mut self, placement: ViewportPlacement) -> Self {
        self.viewport_placement = Some(placement);
        self
    }
}

/// Complete declarative docking layout used to initialize or reset a [`crate::Dockspace`].
///
/// [`Self::single`] and [`Self::new`] initialize both visibility sets. Exhaustive struct literals
/// and patterns must account for [`Self::placeholder_hidden_items`].
#[derive(Clone, Debug, PartialEq)]
pub struct DockLayout {
    /// All logical surfaces in the workspace (the first is the primary main surface).
    pub surfaces: Vec<DockSurface>,
    /// Explicitly hidden items (must belong to `surfaces`). These are saved as external keys.
    pub hidden_items: BTreeSet<ItemId>,
    /// Items temporarily hidden during restoration (must belong to `surfaces`).
    ///
    /// This set carries restore-time visibility through the declarative layout. Only
    /// [`Self::hidden_items`] is persisted, and it takes precedence when an item is in both sets.
    pub placeholder_hidden_items: BTreeSet<ItemId>,
}

impl DockLayout {
    /// Atomically rebases one surface, using `old_work_rect` for frames lacking a reference.
    pub fn rebase_floating_bounds(
        &mut self,
        surface: SurfaceId,
        old_work_rect: LogicalRect,
        new_work_rect: LogicalRect,
        mode: FloatingRebaseMode,
        config: &crate::LayoutConfig,
    ) -> Result<usize, DockError> {
        let target = self
            .surfaces
            .iter_mut()
            .find(|candidate| candidate.id == surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        let projected = target
            .floating
            .iter()
            .map(|frame| {
                mode.project(
                    frame.bounds,
                    frame.work_rect.unwrap_or(old_work_rect),
                    new_work_rect,
                    config,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut changed = 0;
        for (frame, bounds) in target.floating.iter_mut().zip(projected) {
            changed +=
                usize::from(frame.bounds != bounds || frame.work_rect != Some(new_work_rect));
            frame.bounds = bounds;
            frame.work_rect = Some(new_work_rect);
        }
        Ok(changed)
    }

    /// Creates a single-surface layout using [`MAIN_SURFACE`] and [`MAIN_ROOT`].
    #[must_use]
    pub fn single(node: DockNode) -> Self {
        Self {
            surfaces: vec![DockSurface::new(
                MAIN_SURFACE,
                DockRoot::new(MAIN_ROOT, node),
            )],
            hidden_items: BTreeSet::new(),
            placeholder_hidden_items: BTreeSet::new(),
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
            placeholder_hidden_items: BTreeSet::new(),
        })
    }

    /// Marks initial items as hidden while preserving their slots and split weights.
    #[must_use]
    pub fn with_hidden_items(mut self, items: impl IntoIterator<Item = ItemId>) -> Self {
        for item in items {
            self.placeholder_hidden_items.remove(&item);
            self.hidden_items.insert(item);
        }
        self
    }

    /// Applies application-level edge dock constraints to an existing drawer on `(surface, side)`,
    /// preserving the user's persisted `open` flag and `size` (clamped into `[min_size, max_size]`).
    ///
    /// Returns `Ok(true)` if the matching drawer was found and updated, or `Ok(false)` if no such
    /// surface/side existed in this layout.
    pub fn apply_edge_dock_policy(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        policy: EdgeDockPolicy,
    ) -> Result<bool, DockError> {
        policy.validate()?;
        let Some(surf) = self.surfaces.iter_mut().find(|s| s.id == surface) else {
            return Ok(false);
        };
        let Some(dock) = surf.edge_docks.iter_mut().find(|d| d.side == side) else {
            return Ok(false);
        };
        if let Some(mode) = policy.forced_mode {
            dock.mode = mode;
        }
        dock.allow_mode_change = policy.allow_mode_change && policy.forced_mode.is_none();
        dock.collapsible = policy.collapsible;
        dock.min_size = policy.min_size;
        dock.max_size = policy.max_size;
        dock.collapsed_strip_extent = policy.collapsed_strip_extent;
        dock.auto_collapse_below_main_min = policy.auto_collapse_below_main_min;
        dock.size = dock.clamped_size();
        if !policy.collapsible {
            dock.open = true;
        }
        Ok(true)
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
    /// Whether this tab is pinned at the leading edge of the tab bar.
    pub pinned: bool,
}

impl TabMemberInfo {
    /// Creates a visible, unselected, unpinned member without a custom title.
    pub const fn new(key: TabKey) -> Self {
        Self {
            key,
            item: key.item(),
            visible: true,
            selected: false,
            pinned: false,
            layout_title: None,
        }
    }

    /// Sets whether this member is pinned at the leading edge of its tab bar.
    #[must_use]
    pub const fn with_pinned(mut self, pinned: bool) -> Self {
        self.pinned = pinned;
        self
    }
}

/// Set of visible tabs to act on in a single container.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TabSelection {
    /// All visible members.
    All,
    /// Visible members except the anchor.
    Others(TabKey),
    /// Visible members physically to the right of the anchor.
    RightOf(TabKey),
}

/// Selects visible keys in model order. Missing anchors yield an empty selection.
#[must_use]
pub fn select_tab_keys(
    members: &[TabMemberInfo],
    selection: TabSelection,
    direction: crate::LayoutDirection,
) -> Vec<TabKey> {
    let anchor = match selection {
        TabSelection::All => None,
        TabSelection::Others(key) | TabSelection::RightOf(key) => {
            let Some(index) = members.iter().position(|m| m.key == key) else {
                return Vec::new();
            };
            Some(index)
        }
    };
    members
        .iter()
        .enumerate()
        .filter(|(i, m)| {
            m.visible
                && match selection {
                    TabSelection::All => true,
                    TabSelection::Others(_) => Some(*i) != anchor,
                    TabSelection::RightOf(_) if direction == crate::LayoutDirection::Rtl => {
                        Some(*i) < anchor
                    }
                    TabSelection::RightOf(_) => Some(*i) > anchor,
                }
        })
        .map(|(_, m)| m.key)
        .collect()
}
