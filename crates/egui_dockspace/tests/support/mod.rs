use dockspace::{LayoutDirection, LogicalRect, SolvedFloating};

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
