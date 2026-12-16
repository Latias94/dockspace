use dockspace::{
    DragSource, LayoutDirection, LogicalPoint, LogicalRect, RootId, SolvedFloating,
    SurfaceHitOwner, SurfaceLayout,
};

/// A conservative grip band inside the visible titlebar, clear of the trailing controls
/// and the resize handles in either layout direction.
pub fn floating_title_grip(
    frame: &SolvedFloating,
    direction: LayoutDirection,
) -> Option<LogicalRect> {
    let visible = frame.title_bounds.intersect(frame.clip_bounds)?;
    let width = 24.0_f64.min(visible.width() * 0.5);
    let x = match direction {
        LayoutDirection::Ltr => visible.x(),
        LayoutDirection::Rtl => visible.max().x() - width,
    };
    let inset_x = 4.0_f64.min(width * 0.25);
    let inset_y = 7.0_f64.min(visible.height() * 0.25);
    LogicalRect::new(
        x + inset_x,
        visible.y() + inset_y,
        width - 2.0 * inset_x,
        visible.height() - 2.0 * inset_y,
    )
    .ok()
}

// Main and reserved drawers share a layer. Only islands and floats occlude it.
pub fn elevated_owner(layout: &SurfaceLayout, root: RootId) -> Option<SurfaceHitOwner> {
    if layout
        .edge_docks
        .iter()
        .any(|d| d.root == root && d.is_island())
    {
        return Some(SurfaceHitOwner::IslandEdge(root));
    }
    layout
        .contained
        .iter()
        .find(|frame| frame.root == root)
        .map(|frame| SurfaceHitOwner::Floating(frame.id))
}

pub fn elevated_at(
    layout: &SurfaceLayout,
    dragged: Option<DragSource>,
    point: LogicalPoint,
) -> Option<SurfaceHitOwner> {
    layout
        .contained
        .iter()
        .rev()
        .find(|frame| {
            dragged != Some(DragSource::Floating(frame.id)) && frame.clip_bounds.contains(point)
        })
        .map(|frame| SurfaceHitOwner::Floating(frame.id))
        .or_else(|| {
            layout
                .edge_docks
                .iter()
                .find(|dock| {
                    dock.is_island()
                        && (dock.open || dock.collapsed_strip_bounds.is_some())
                        && dock.bounds.contains(point)
                })
                .map(|dock| SurfaceHitOwner::IslandEdge(dock.root))
        })
}
