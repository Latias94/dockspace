//! Drawer and floating frame resize proposals.

use super::{
    DockError, DockPolicy, DockSide, FrozenLayout, LayoutConfig, LayoutDirection, LayoutMetrics,
    LogicalPoint, LogicalRect, ResizeEdge, ResizeScratch, SurfaceId, WorkspaceTree,
    solve_edge_dock_budget,
};

/// Applies pointer resize to an edge dock, honoring `policy.allow_edge_dock_toggle`,
/// `main_root`'s actual minimum bounds, displayed start width, and sample-independent reopen width.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_edge_dock_resize(
    tree: &mut WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface_id: SurfaceId,
    side: DockSide,
    direction: LayoutDirection,
    surface_bounds: LogicalRect,
    origin: LogicalPoint,
    initial_stored_size: f64,
    initial_displayed_extent: f64,
    started_open: bool,
    pointer: LogicalPoint,
    metrics: &dyn LayoutMetrics,
    scratch: &mut ResizeScratch,
) -> Result<bool, DockError> {
    let physical = side.physical(direction);
    let surface = tree
        .surfaces
        .get(&surface_id)
        .ok_or(DockError::UnknownSurface(surface_id))?;
    let dock = surface
        .edge_docks
        .get(&side)
        .ok_or(DockError::InvalidLayout("edge dock not present on surface"))?;
    let signed_delta = match physical {
        DockSide::Left => pointer.x() - origin.x(),
        DockSide::Right => origin.x() - pointer.x(),
        DockSide::Top => pointer.y() - origin.y(),
        DockSide::Bottom => origin.y() - pointer.y(),
    };
    let raw_extent = initial_displayed_extent + signed_delta;
    let can_toggle = dock.collapsible && policy.allow_edge_dock_toggle;
    let open = if signed_delta == 0.0 {
        started_open
    } else if can_toggle {
        let collapse_midpoint = f64::midpoint(dock.min_size, dock.collapsed_strip_extent);
        let snap_threshold = collapse_midpoint.max(config.edge_dock_collapse_threshold);
        raw_extent >= snap_threshold
    } else {
        dock.open
    };
    let extent = if signed_delta == 0.0 {
        initial_stored_size
    } else if open {
        let requested = raw_extent.clamp(dock.min_size, dock.max_size.unwrap_or(f64::MAX));
        let cached = scratch.buffers.cache.begin(metrics);
        let budget = solve_edge_dock_budget(
            tree,
            policy,
            config,
            surface,
            surface_bounds.inset(config.surface_padding)?,
            direction,
            &cached,
            &FrozenLayout::default(),
            Some((side, requested)),
            &mut scratch.buffers.scratch,
        )?;
        budget
            .open_extent(side)
            .unwrap_or(requested)
            .clamp(dock.min_size, requested)
    } else if can_toggle {
        // Preserve the pre-drag reopen size across intermediate pointer samples.
        initial_stored_size
    } else {
        dock.size
    };
    let changed = dock.open != open || (dock.size - extent).abs() > 1e-6;
    let dock = tree
        .surfaces
        .get_mut(&surface_id)
        .and_then(|s| s.edge_docks.get_mut(&side))
        .expect("located edge dock");
    dock.open = open;
    dock.size = extent;
    Ok(changed)
}

/// Computes resized bounds for a contained floating frame dragged by `edge`.
pub(crate) fn compute_floating_resized_bounds(
    initial: LogicalRect,
    edge: ResizeEdge,
    dx: f64,
    dy: f64,
    surface_bounds: Option<LogicalRect>,
    config: &LayoutConfig,
    title_height: f64,
) -> Result<LogicalRect, DockError> {
    let min_w = config.minimum_floating_size.width();
    let min_h = config.minimum_floating_size.height();
    let mut x0 = initial.x();
    let mut y0 = initial.y();
    let mut x1 = initial.max().x();
    let mut y1 = initial.max().y();

    if edge.affects_left() {
        x0 = (x0 + dx).min(x1 - min_w);
    }
    if edge.affects_right() {
        x1 = (x1 + dx).max(x0 + min_w);
    }
    if edge.affects_top() {
        y0 = (y0 + dy).min(y1 - min_h);
    }
    if edge.affects_bottom() {
        y1 = (y1 + dy).max(y0 + min_h);
    }
    let resized = LogicalRect::new(x0, y0, (x1 - x0).max(min_w), (y1 - y0).max(min_h))?;
    let clamped = crate::interaction::clamp_floating_bounds_with_title_height(
        resized,
        surface_bounds,
        config,
        title_height,
    )?;
    if edge.affects_top() {
        // Keep the bottom edge pinned when the title bar hits a surface boundary.
        let bottom = y1.max(clamped.y() + min_h);
        return Ok(LogicalRect::from_min_max(
            clamped.min(),
            LogicalPoint::new(clamped.max().x(), bottom)?,
        )?);
    }
    Ok(clamped)
}
