//! Pure-math multi-monitor window placement, display matching, and zoomed toolkit scaling.
//!
//! Available when `dockspace_host` is built with `feature = "multiview"`.

use dockspace::{
    DockError, LogicalPoint, LogicalRect, LogicalSize, MonitorWorkArea, PhysicalRect,
    PlacementOptions, ResolvedPlacement, ScaleFactor, ViewportCoordinateSpace, ViewportPlacement,
    ViewportWindowState,
};

const MIN_SCALE: f64 = 0.25;
const DISPLAY_MATCH_TOLERANCE: f64 = 4.0;
const FALLBACK_OFFSET: f64 = 48.0;

fn effective_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale.max(MIN_SCALE)
    } else {
        1.0
    }
}

/// Platform-neutral presentation state reported by an OS window backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WindowPresentation {
    /// Normal restored window frame.
    Normal,
    /// Maximized or zoomed window frame.
    Maximized,
    /// Minimized / iconified window frame.
    Minimized,
}

/// OS window presentation state and restored normal bounds sampled from a native handle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativePlacementSnapshot {
    /// Current presentation state.
    pub state: WindowPresentation,
    /// Restored (normal) outer bounds in OS desktop coordinates, if available.
    pub normal_bounds: Option<PhysicalRect>,
    /// Whether OS desktop coordinates are logical points (`true` on macOS `AppKit`, `false` on Win32/X11).
    pub desktop_logical: bool,
}

/// Normalized observation extracted from a [`NativePlacementSnapshot`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ObservedPlacement {
    /// Window is normal or maximized with durable restored bounds ready to record.
    Ready(ViewportPlacement),
    /// Presentation state is known, but restored normal bounds were unavailable.
    StateOnly(ViewportWindowState),
    /// Window is currently minimized; preserve previously recorded normal bounds.
    Minimized,
}

/// Normalizes a native window snapshot into an [`ObservedPlacement`], clamping `scale_factor`
/// with a `0.25` floor.
#[must_use]
pub fn observe_native_placement(
    snapshot: NativePlacementSnapshot,
    scale_factor: f64,
) -> ObservedPlacement {
    let state = match snapshot.state {
        WindowPresentation::Minimized => return ObservedPlacement::Minimized,
        WindowPresentation::Maximized => ViewportWindowState::Maximized,
        WindowPresentation::Normal => ViewportWindowState::Normal,
    };
    let Some(bounds) = snapshot.normal_bounds else {
        return ObservedPlacement::StateOnly(state);
    };
    let coordinate_space = if snapshot.desktop_logical {
        ViewportCoordinateSpace::Logical
    } else {
        ViewportCoordinateSpace::Physical
    };
    ObservedPlacement::Ready(ViewportPlacement {
        bounds,
        coordinate_space,
        scale_factor: effective_scale(scale_factor),
        state,
    })
}

/// Ordered native OS operations required to apply a [`ResolvedPlacement`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativePlacementPlan {
    /// Restore the window to `Normal` before calling move/resize.
    pub restore_normal_first: bool,
    /// Target normal outer bounds in OS desktop units.
    pub bounds: PhysicalRect,
    /// Maximize the window after moving/resizing to `bounds`.
    pub maximize_after: bool,
    /// Durable [`ViewportPlacement`] to record once the OS calls succeed.
    pub applied_placement: ViewportPlacement,
}

/// Plans the native restore -> move/resize -> maximize sequence for `resolved`.
#[must_use]
pub const fn plan_native_placement_apply(
    resolved: ResolvedPlacement,
    current_state: Option<WindowPresentation>,
) -> NativePlacementPlan {
    let restore_normal_first = !matches!(current_state, Some(WindowPresentation::Normal));
    let maximize_after = matches!(resolved.state, ViewportWindowState::Maximized);
    NativePlacementPlan {
        restore_normal_first,
        bounds: resolved.bounds,
        maximize_after,
        applied_placement: resolved.to_viewport_placement(),
    }
}

/// Resolves a durable [`ViewportPlacement`] into desktop coordinates for `monitors`.
///
/// When `require_monitors` is `true` and `monitors` is empty, returns `Ok(None)` so the host
/// can preserve its toolkit-level display fallback rather than restoring onto a disconnected
/// screen.
pub fn resolve_native_placement(
    placement: ViewportPlacement,
    monitors: &[MonitorWorkArea],
    desktop_logical: bool,
    require_monitors: bool,
) -> Result<Option<ResolvedPlacement>, DockError> {
    if require_monitors && monitors.is_empty() {
        return Ok(None);
    }
    let space = if desktop_logical {
        ViewportCoordinateSpace::Logical
    } else {
        ViewportCoordinateSpace::Physical
    };
    let default_scale =
        ScaleFactor::new(effective_scale(placement.scale_factor)).unwrap_or(ScaleFactor::ONE);
    let options = PlacementOptions::new(space)
        .with_min_size(1.0, 1.0)
        .with_default_scale(default_scale);
    placement.resolve_for_monitors(monitors, options).map(Some)
}

/// OS monitor geometry paired with its desktop scale convention for display matching.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesktopMonitor {
    /// Usable desktop work area excluding taskbars/menubars in OS desktop coordinates.
    pub work_area: PhysicalRect,
    /// Full display bounds in OS desktop coordinates.
    pub bounds: PhysicalRect,
    /// Backing DPI scale factor (`1.0` = 96 DPI, `2.0` = Retina/200%).
    pub scale_factor: f64,
    /// Whether `bounds` and `work_area` are logical points (`true` on macOS `AppKit`, `false` on Win32/X11).
    pub desktop_logical: bool,
    /// Whether this is the primary OS display.
    pub is_primary: bool,
}

impl DesktopMonitor {
    /// Builds a [`DesktopMonitor`] from a [`MonitorWorkArea`].
    #[must_use]
    pub const fn from_work_area(monitor: MonitorWorkArea) -> Self {
        Self {
            work_area: monitor.work_area,
            bounds: monitor.bounds,
            scale_factor: monitor.scale_factor.get(),
            desktop_logical: matches!(monitor.coordinate_space, ViewportCoordinateSpace::Logical),
            is_primary: monitor.is_primary,
        }
    }

    /// Converts this monitor descriptor into a validated [`MonitorWorkArea`].
    #[must_use]
    pub fn to_work_area(self) -> MonitorWorkArea {
        let scale =
            ScaleFactor::new(effective_scale(self.scale_factor)).unwrap_or(ScaleFactor::ONE);
        if self.desktop_logical {
            MonitorWorkArea::logical_desktop(self.work_area, self.bounds, scale, self.is_primary)
        } else {
            MonitorWorkArea::physical(self.work_area, self.bounds, scale, self.is_primary)
        }
    }
}

impl From<MonitorWorkArea> for DesktopMonitor {
    fn from(monitor: MonitorWorkArea) -> Self {
        Self::from_work_area(monitor)
    }
}

/// Toolkit-reported display entry (such as GPUI `Display` or winit `MonitorHandle`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToolkitDisplay<Id = u64> {
    /// Toolkit display identifier.
    pub id: Id,
    /// Full display rectangle in toolkit logical coordinates.
    pub bounds: LogicalRect,
    /// Usable work area in toolkit logical coordinates (equal to `bounds` when unknown).
    pub visible_bounds: LogicalRect,
    /// Whether this display is the toolkit's primary display.
    pub is_primary: bool,
}

impl<Id> ToolkitDisplay<Id> {
    /// Creates a display whose usable work area equals its full bounds.
    #[must_use]
    pub const fn new(id: Id, bounds: LogicalRect, is_primary: bool) -> Self {
        Self {
            id,
            bounds,
            visible_bounds: bounds,
            is_primary,
        }
    }

    /// Sets an explicit usable work area (excluding menubar, dock, or taskbar).
    #[must_use]
    pub const fn with_visible_bounds(mut self, visible_bounds: LogicalRect) -> Self {
        self.visible_bounds = visible_bounds;
        self
    }
}

/// Projected toolkit-space window bounds and presentation state targeted at a display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectedWindow<Id = u64> {
    /// Selected toolkit display, if `displays` was non-empty.
    pub display_id: Option<Id>,
    /// Target window bounds in toolkit coordinates (screen-local relative to `display_id`'s
    /// origin when `desktop_logical` is `true`).
    pub bounds: LogicalRect,
    /// Target presentation state (`Normal` or `Maximized`).
    pub state: ViewportWindowState,
}

/// Matches an OS [`DesktopMonitor`] to its corresponding [`ToolkitDisplay`] in `displays`.
///
/// Compares scaled logical bounds first (matching both `AppKit` logical coordinates and
/// Win32/X11 per-display scaled coordinates), then falls back to unscaled origin with logical
/// dimensions, breaking ties by `is_primary`, work-area proximity, and slice order.
#[must_use]
pub fn match_display<'a, Id>(
    monitor: &DesktopMonitor,
    displays: &'a [ToolkitDisplay<Id>],
) -> Option<&'a ToolkitDisplay<Id>> {
    let unit = if monitor.desktop_logical {
        1.0
    } else {
        effective_scale(monitor.scale_factor)
    };
    let exp_x = monitor.bounds.x() / unit;
    let exp_y = monitor.bounds.y() / unit;
    let exp_w = monitor.bounds.width() / unit;
    let exp_h = monitor.bounds.height() / unit;
    let vis_x = monitor.work_area.x() / unit;
    let vis_y = monitor.work_area.y() / unit;
    let vis_w = monitor.work_area.width() / unit;
    let vis_h = monitor.work_area.height() / unit;

    let best_matching = |origin_x: f64, origin_y: f64| {
        displays
            .iter()
            .enumerate()
            .filter_map(|(index, display)| {
                let err = (display.bounds.x() - origin_x).abs()
                    + (display.bounds.y() - origin_y).abs()
                    + (display.bounds.width() - exp_w).abs()
                    + (display.bounds.height() - exp_h).abs();
                (err <= DISPLAY_MATCH_TOLERANCE).then(|| {
                    let vis_err = (display.visible_bounds.x() - vis_x).abs()
                        + (display.visible_bounds.y() - vis_y).abs()
                        + (display.visible_bounds.width() - vis_w).abs()
                        + (display.visible_bounds.height() - vis_h).abs();
                    (
                        index,
                        display,
                        display.is_primary != monitor.is_primary,
                        err,
                        vis_err,
                    )
                })
            })
            .min_by(|a, b| {
                a.2.cmp(&b.2)
                    .then_with(|| a.3.total_cmp(&b.3))
                    .then_with(|| a.4.total_cmp(&b.4))
                    .then_with(|| a.0.cmp(&b.0))
            })
            .map(|(_, display, _, _, _)| display)
    };

    best_matching(exp_x, exp_y).or_else(|| {
        (!monitor.desktop_logical).then(|| best_matching(monitor.bounds.x(), monitor.bounds.y()))?
    })
}

fn clamp_rect_into(rect: LogicalRect, area: LogicalRect) -> Result<LogicalRect, DockError> {
    let min_w = 1.0_f64.min(area.width());
    let min_h = 1.0_f64.min(area.height());
    let w = rect.width().min(area.width()).max(min_w);
    let h = rect.height().min(area.height()).max(min_h);
    let x = rect.x().clamp(area.x(), (area.max().x() - w).max(area.x()));
    let y = rect.y().clamp(area.y(), (area.max().y() - h).max(area.y()));
    Ok(LogicalRect::new(x, y, w, h)?)
}

fn to_screen_local(
    rect: LogicalRect,
    display: &ToolkitDisplay<impl Copy>,
    desktop_logical: bool,
) -> Result<LogicalRect, DockError> {
    if !desktop_logical {
        return Ok(rect);
    }
    Ok(LogicalRect::new(
        rect.x() - display.bounds.x(),
        rect.y() - display.bounds.y(),
        rect.width(),
        rect.height(),
    )?)
}

fn project_logical_onto_displays<Id: Copy + Eq>(
    logical: LogicalRect,
    state: ViewportWindowState,
    displays: &[ToolkitDisplay<Id>],
    origin_display: Option<Id>,
    desktop_logical: bool,
) -> Result<ProjectedWindow<Id>, DockError> {
    if displays.is_empty() {
        return Ok(ProjectedWindow {
            display_id: None,
            bounds: logical,
            state,
        });
    }
    let center = logical.center();
    if let Some(target) = displays
        .iter()
        .filter(|display| display.bounds.intersect(logical).is_some())
        .min_by_key(|display| {
            (
                !display.bounds.contains(center),
                Some(display.id) != origin_display,
                !display.is_primary,
            )
        })
    {
        let clamped = clamp_rect_into(logical, target.visible_bounds)?;
        let bounds = to_screen_local(clamped, target, desktop_logical)?;
        return Ok(ProjectedWindow {
            display_id: Some(target.id),
            bounds,
            state,
        });
    }

    // Disconnected monitor fallback: prefer `origin_display`, then primary, then slice order.
    let target = displays
        .iter()
        .min_by_key(|display| (Some(display.id) != origin_display, !display.is_primary))
        .expect("non-empty displays");
    let vb = target.visible_bounds;
    let placed = LogicalRect::new(
        vb.x() + FALLBACK_OFFSET,
        vb.y() + FALLBACK_OFFSET,
        logical.width(),
        logical.height(),
    )?;
    let clamped = clamp_rect_into(placed, vb)?;
    let bounds = to_screen_local(clamped, target, desktop_logical)?;
    Ok(ProjectedWindow {
        display_id: Some(target.id),
        bounds,
        state,
    })
}

/// Projects a durable [`ViewportPlacement`] into toolkit display coordinates.
///
/// - When `monitors` is non-empty, resolves the placement against OS monitors first, matches the
///   target monitor to `displays`, and subtracts `display.bounds.origin` when `desktop_logical`
///   is `true` (`AppKit` screen-local window bounds).
/// - When `monitors` is empty (or no display matches), falls back to `displays` sorted by
///   `(id != origin_display, !is_primary)`, clamping off-screen windows onto a visible work area.
pub fn project_placement_to_displays<Id: Copy + Eq>(
    placement: ViewportPlacement,
    monitors: &[DesktopMonitor],
    displays: &[ToolkitDisplay<Id>],
    origin_display: Option<Id>,
    desktop_logical: bool,
) -> Result<ProjectedWindow<Id>, DockError> {
    placement.validate()?;
    if !monitors.is_empty() {
        let work_areas: Vec<_> = monitors
            .iter()
            .copied()
            .map(DesktopMonitor::to_work_area)
            .collect();
        let resolved = resolve_native_placement(placement, &work_areas, desktop_logical, false)?
            .expect("non-empty monitors always resolve");
        let monitor = resolved.monitor_index.and_then(|idx| monitors.get(idx));
        let matched = monitor.and_then(|m| match_display(m, displays));
        if let (Some(monitor), Some(display)) = (monitor, matched) {
            let bounds = if desktop_logical {
                LogicalRect::new(
                    resolved.bounds.x() - display.bounds.x(),
                    resolved.bounds.y() - display.bounds.y(),
                    resolved.bounds.width().max(1.0),
                    resolved.bounds.height().max(1.0),
                )?
            } else {
                let scale = effective_scale(resolved.scale_factor.get());
                LogicalRect::new(
                    display.bounds.x() + (resolved.bounds.x() - monitor.bounds.x()) / scale,
                    display.bounds.y() + (resolved.bounds.y() - monitor.bounds.y()) / scale,
                    (resolved.bounds.width() / scale).max(1.0),
                    (resolved.bounds.height() / scale).max(1.0),
                )?
            };
            return Ok(ProjectedWindow {
                display_id: Some(display.id),
                bounds,
                state: resolved.state,
            });
        }
        let unit = if desktop_logical {
            1.0
        } else {
            effective_scale(resolved.scale_factor.get())
        };
        let logical = LogicalRect::new(
            resolved.bounds.x() / unit,
            resolved.bounds.y() / unit,
            (resolved.bounds.width() / unit).max(1.0),
            (resolved.bounds.height() / unit).max(1.0),
        )?;
        return project_logical_onto_displays(
            logical,
            resolved.state,
            displays,
            origin_display,
            desktop_logical,
        );
    }

    let scale = match placement.coordinate_space {
        ViewportCoordinateSpace::Logical => 1.0,
        ViewportCoordinateSpace::Physical => effective_scale(placement.scale_factor),
    };
    let logical = LogicalRect::new(
        placement.bounds.x() / scale,
        placement.bounds.y() / scale,
        (placement.bounds.width() / scale).max(1.0),
        (placement.bounds.height() / scale).max(1.0),
    )?;
    project_logical_onto_displays(
        logical,
        placement.state,
        displays,
        origin_display,
        desktop_logical,
    )
}

/// Computes a new normal pop-out [`ViewportPlacement`] offset from `parent` by `logical_offset`
/// with dimensions `logical_size`, preserving `parent`'s coordinate space and backing scale.
pub fn project_logical_pop_out(
    parent: ViewportPlacement,
    logical_offset: LogicalPoint,
    logical_size: LogicalSize,
) -> Result<ViewportPlacement, DockError> {
    parent.validate()?;
    let scale = effective_scale(parent.scale_factor);
    let unit = match parent.coordinate_space {
        ViewportCoordinateSpace::Physical => scale,
        ViewportCoordinateSpace::Logical => 1.0,
    };
    let bounds = PhysicalRect::new(
        parent.bounds.x() + logical_offset.x() * unit,
        parent.bounds.y() + logical_offset.y() * unit,
        (logical_size.width() * unit).max(1.0),
        (logical_size.height() * unit).max(1.0),
    )?;
    Ok(ViewportPlacement {
        bounds,
        coordinate_space: parent.coordinate_space,
        scale_factor: scale,
        state: ViewportWindowState::Normal,
    })
}

/// Conversion between zoomed toolkit logical points (such as egui's `pixels_per_point`)
/// and OS desktop coordinates.
///
/// - When `desktop_logical` is `true` (macOS `AppKit`), desktop units are logical points, so
///   `desktop_units = zoom = toolkit_pixels_per_point / native_scale`.
/// - When `desktop_logical` is `false` (Win32/X11), desktop units are physical pixels, so
///   `desktop_units = toolkit_pixels_per_point`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomedScale {
    native_scale: f64,
    toolkit_pixels_per_point: f64,
    desktop_logical: bool,
}

impl ZoomedScale {
    /// Creates a validated scale converter, applying a `0.25` scale floor and defaulting
    /// invalid or absent `native_scale` to `1.0`.
    #[must_use]
    pub fn new(
        toolkit_pixels_per_point: f64,
        native_scale: Option<f64>,
        desktop_logical: bool,
    ) -> Self {
        let native = native_scale
            .filter(|n| n.is_finite() && *n > 0.0)
            .map_or(1.0, |n| n.max(MIN_SCALE));
        let ppp = if toolkit_pixels_per_point.is_finite() && toolkit_pixels_per_point > 0.0 {
            toolkit_pixels_per_point.max(MIN_SCALE)
        } else {
            native
        };
        Self {
            native_scale: native,
            toolkit_pixels_per_point: ppp,
            desktop_logical,
        }
    }

    /// Backing display DPI scale factor (excluding toolkit UI zoom).
    #[must_use]
    pub const fn native_scale(self) -> f64 {
        self.native_scale
    }

    /// Combined toolkit pixels per logical point (`native_scale * zoom`).
    #[must_use]
    pub const fn toolkit_pixels_per_point(self) -> f64 {
        self.toolkit_pixels_per_point
    }

    /// Whether the OS desktop uses logical points (`true` on macOS `AppKit`, `false` on Win32/X11).
    #[must_use]
    pub const fn desktop_logical(self) -> bool {
        self.desktop_logical
    }

    /// Pure toolkit UI zoom multiplier (`toolkit_pixels_per_point / native_scale`).
    #[must_use]
    pub fn zoom(self) -> f64 {
        self.toolkit_pixels_per_point / self.native_scale
    }

    /// Number of OS desktop units per toolkit logical point (`zoom()` on macOS,
    /// `toolkit_pixels_per_point()` on Win32/X11).
    #[must_use]
    pub fn desktop_units(self) -> f64 {
        if self.desktop_logical {
            self.zoom()
        } else {
            self.toolkit_pixels_per_point
        }
    }

    /// Converts an outer window rectangle in toolkit logical points into a durable
    /// [`ViewportPlacement`], storing `native_scale` (excluding UI zoom).
    pub fn outer_to_placement(
        self,
        outer: LogicalRect,
        state: ViewportWindowState,
    ) -> Result<ViewportPlacement, DockError> {
        let units = self.desktop_units();
        let bounds = PhysicalRect::new(
            outer.x() * units,
            outer.y() * units,
            (outer.width() * units).max(1.0),
            (outer.height() * units).max(1.0),
        )?;
        let coordinate_space = if self.desktop_logical {
            ViewportCoordinateSpace::Logical
        } else {
            ViewportCoordinateSpace::Physical
        };
        Ok(ViewportPlacement {
            bounds,
            coordinate_space,
            scale_factor: self.native_scale,
            state,
        })
    }

    /// Converts a durable [`ViewportPlacement`] into toolkit logical bounds and a `maximized`
    /// flag, optionally clamping into `monitor_bounds`.
    pub fn placement_to_toolkit_rect(
        self,
        placement: ViewportPlacement,
        monitor_bounds: Option<LogicalRect>,
    ) -> Result<(LogicalRect, bool), DockError> {
        placement.validate()?;
        let saved_scale = effective_scale(placement.scale_factor);
        let size_scale = self.zoom()
            * match placement.coordinate_space {
                ViewportCoordinateSpace::Logical => 1.0,
                ViewportCoordinateSpace::Physical => saved_scale,
            };
        let position_scale = if placement.coordinate_space == ViewportCoordinateSpace::Physical
            && !self.desktop_logical
        {
            self.desktop_units()
        } else {
            size_scale
        };
        let mut x = placement.bounds.x() / position_scale;
        let mut y = placement.bounds.y() / position_scale;
        let mut w = (placement.bounds.width() / size_scale).max(1.0);
        let mut h = (placement.bounds.height() / size_scale).max(1.0);
        if let Some(monitor) = monitor_bounds {
            let min_w = 1.0_f64.min(monitor.width());
            let min_h = 1.0_f64.min(monitor.height());
            w = w.min(monitor.width()).max(min_w);
            h = h.min(monitor.height()).max(min_h);
            x = x.clamp(monitor.x(), (monitor.max().x() - w).max(monitor.x()));
            y = y.clamp(monitor.y(), (monitor.max().y() - h).max(monitor.y()));
        }
        let rect = LogicalRect::new(x, y, w, h)?;
        Ok((rect, placement.state == ViewportWindowState::Maximized))
    }

    /// Returns the best reachable monitor rectangle when only the host window rect and an
    /// originless monitor size are available.
    ///
    /// If `(0, 0, monitor_size)` does not contain `host_rect.center()` (for instance, when the
    /// host sits on a secondary display with an unknown non-zero origin), prefers `host_rect`
    /// so clamping stays within a known reachable screen region.
    #[must_use]
    pub fn fallback_monitor_rect(
        host_rect: Option<LogicalRect>,
        monitor_size: Option<LogicalSize>,
    ) -> Option<LogicalRect> {
        let host = host_rect.filter(|rect| rect.width() > 0.0 && rect.height() > 0.0);
        let Some(size) = monitor_size.filter(|size| size.width() > 0.0 && size.height() > 0.0)
        else {
            return host;
        };
        let Ok(monitor) = LogicalRect::from_min_size(LogicalPoint::ZERO, size) else {
            return host;
        };
        Some(
            host.filter(|rect| !monitor.contains(rect.center()))
                .unwrap_or(monitor),
        )
    }
}
