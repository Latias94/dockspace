//! Floating preview constraints and effective title height.

use super::{DockError, LayoutConfig, LogicalPoint, LogicalRect};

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
