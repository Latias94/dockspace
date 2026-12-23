//! Lightweight Dear ImGui-style desktop multiviewport types for cross-window docking and live tear-off.

use crate::error::DockError;
use crate::geometry::{
    EdgeInsets, GeometryError, LogicalPoint, LogicalRect, LogicalSize, PhysicalPoint, PhysicalRect,
    ScaleFactor,
};
use crate::ids::SurfaceId;
use crate::model::{ViewportCoordinateSpace, ViewportPlacement, ViewportWindowState};

/// Desktop work area and DPI scale of one OS display monitor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MonitorWorkArea {
    /// Coordinate convention even when the backing scale is one.
    pub coordinate_space: ViewportCoordinateSpace,
    /// Usable desktop bounds excluding taskbars/menubars in OS desktop coordinates.
    pub work_area: PhysicalRect,
    /// Full display bounds in OS desktop coordinates.
    pub bounds: PhysicalRect,
    /// Display backing DPI scale factor (`1.0` = 96 DPI, `2.0` = Retina/200%).
    pub scale_factor: ScaleFactor,
    /// Conversion factor from logical layout pixels to OS desktop coordinate units.
    ///
    /// - On Win32 and X11, desktop coordinates are physical pixels, so `desktop_unit_scale == scale_factor`.
    /// - On macOS `AppKit`, global desktop coordinates are logical points across all displays,
    ///   so `desktop_unit_scale == 1.0` even on 2x Retina screens (`scale_factor == 2.0`).
    pub desktop_unit_scale: ScaleFactor,
    /// Whether this is the primary OS display.
    pub is_primary: bool,
}

impl MonitorWorkArea {
    /// Constructs a monitor whose OS desktop coordinates are physical pixels (`desktop_unit_scale == scale_factor`).
    #[must_use]
    pub const fn physical(
        work_area: PhysicalRect,
        bounds: PhysicalRect,
        scale_factor: ScaleFactor,
        is_primary: bool,
    ) -> Self {
        Self {
            work_area,
            bounds,
            scale_factor,
            coordinate_space: ViewportCoordinateSpace::Physical,
            desktop_unit_scale: scale_factor,
            is_primary,
        }
    }

    /// Constructs a monitor whose OS desktop coordinates are logical points (e.g. macOS `AppKit`),
    /// where `desktop_unit_scale` is `1.0` while `scale_factor` records the backing pixel density.
    #[must_use]
    pub fn logical_desktop(
        work_area: PhysicalRect,
        bounds: PhysicalRect,
        backing_scale_factor: ScaleFactor,
        is_primary: bool,
    ) -> Self {
        Self {
            work_area,
            bounds,
            coordinate_space: ViewportCoordinateSpace::Logical,
            scale_factor: backing_scale_factor,
            desktop_unit_scale: ScaleFactor::ONE,
            is_primary,
        }
    }

    /// Selects the monitor owning `rect` in the same desktop coordinate space.
    ///
    /// Prefers a monitor whose half-open `bounds` contains `rect.center()` (so a center on
    /// an exact seam between adjacent displays belongs to the next display, matching
    /// [`ViewportPlacement::resolve_for_monitors`]), breaking overlapping ties by `is_primary`
    /// then enumeration order. When no monitor contains `rect.center()`, selects the monitor
    /// with the smallest Euclidean distance from `bounds` to `rect.center()`, breaking ties by
    /// `is_primary` then enumeration order.
    #[must_use]
    pub fn select_for_rect(monitors: &[Self], rect: PhysicalRect) -> Option<(usize, &Self)> {
        let center = rect.center();
        if let Some(found) = monitors
            .iter()
            .enumerate()
            .filter(|(_, monitor)| monitor.bounds.contains(center))
            .min_by(|(ia, a), (ib, b)| b.is_primary.cmp(&a.is_primary).then_with(|| ia.cmp(ib)))
        {
            return Some(found);
        }
        monitors.iter().enumerate().min_by(|(ia, a), (ib, b)| {
            a.bounds
                .distance_to_point(center)
                .total_cmp(&b.bounds.distance_to_point(center))
                .then_with(|| b.is_primary.cmp(&a.is_primary))
                .then_with(|| ia.cmp(ib))
        })
    }
}

/// Host constraints for restoring a saved viewport onto the current desktop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacementOptions {
    /// Coordinate convention of the supplied monitors.
    pub target_coordinate_space: ViewportCoordinateSpace,
    /// Requested minimum logical width, capped by the work area.
    pub min_logical_width: f64,
    /// Requested minimum logical height, capped by the work area.
    pub min_logical_height: f64,
    /// Backing scale when monitor enumeration is unavailable.
    pub default_scale: ScaleFactor,
}

impl PlacementOptions {
    /// Uses a 240 by 180 logical minimum and a unit fallback scale.
    #[must_use]
    pub const fn new(target_coordinate_space: ViewportCoordinateSpace) -> Self {
        Self {
            target_coordinate_space,
            min_logical_width: 240.0,
            min_logical_height: 180.0,
            default_scale: ScaleFactor::ONE,
        }
    }

    /// Sets the logical minimum. Both dimensions must be finite and at least one.
    #[must_use]
    pub const fn with_min_size(mut self, width: f64, height: f64) -> Self {
        self.min_logical_width = width;
        self.min_logical_height = height;
        self
    }

    /// Sets the fallback backing scale.
    #[must_use]
    pub const fn with_default_scale(mut self, scale: ScaleFactor) -> Self {
        self.default_scale = scale;
        self
    }
}

/// Restored outer bounds and scale in the host's desktop coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedPlacement {
    /// Restored normal frame, clamped to the selected work area when available.
    pub bounds: PhysicalRect,
    /// Desktop unit convention for the frame.
    pub coordinate_space: ViewportCoordinateSpace,
    /// Backing pixel density.
    pub scale_factor: ScaleFactor,
    /// Desktop units per logical point.
    pub desktop_unit_scale: ScaleFactor,
    /// Index in the supplied monitor list, or None for an empty list.
    pub monitor_index: Option<usize>,
    /// Saved presentation state to apply after positioning.
    pub state: ViewportWindowState,
}

impl ResolvedPlacement {
    /// Converts this resolved desktop placement into a durable [`ViewportPlacement`].
    #[must_use]
    pub const fn to_viewport_placement(self) -> ViewportPlacement {
        ViewportPlacement {
            bounds: self.bounds,
            coordinate_space: self.coordinate_space,
            scale_factor: self.scale_factor.get(),
            state: self.state,
        }
    }
}

fn placement_monitor(
    monitors: &[MonitorWorkArea],
    center: PhysicalPoint,
    saved_units: Option<f64>,
) -> Result<Option<usize>, GeometryError> {
    // In the same desktop space the origin is already absolute. Across spaces each
    // display supplies its own conversion from logical points to desktop units.
    let project = |monitor: &MonitorWorkArea| {
        let Some(saved) = saved_units else {
            return Ok(center);
        };
        let ratio = monitor.desktop_unit_scale.get() / saved;
        PhysicalPoint::new(center.x() * ratio, center.y() * ratio)
    };
    let primary_center = monitors
        .iter()
        .find(|m| m.is_primary)
        .map(project)
        .transpose()?;
    let mut containing = None;
    let mut nearest = None;
    let mut min_distance = f64::INFINITY;
    for (index, monitor) in monitors.iter().enumerate() {
        let point = project(monitor)?;
        if monitor.bounds.contains(point) {
            // Mixed scales can yield two hits. Prefer the primary-scale projection,
            // then keep the first hit in enumeration order.
            if primary_center.is_some_and(|p| monitor.bounds.contains(p)) {
                return Ok(Some(index));
            }
            containing.get_or_insert(index);
        } else if containing.is_none() {
            // A point on the far edge has zero distance but belongs to the next display.
            let mut distance = monitor.bounds.distance_to_point(point);
            if saved_units.is_some() {
                distance /= monitor.desktop_unit_scale.get();
            }
            if nearest.is_none() || distance < min_distance {
                nearest = Some(index);
                min_distance = distance;
            }
        }
    }
    Ok(containing.or(nearest))
}

impl ViewportPlacement {
    /// Builds a normal [`ViewportPlacement`] from a desktop-space outer rectangle using the
    /// selected monitor's backing DPI scale (falling back to `1.0` when `monitors` is empty).
    #[must_use]
    pub fn from_desktop_rect(
        rect: PhysicalRect,
        monitors: &[MonitorWorkArea],
        desktop_logical: bool,
    ) -> Self {
        let coordinate_space = if desktop_logical {
            ViewportCoordinateSpace::Logical
        } else {
            ViewportCoordinateSpace::Physical
        };
        let scale_factor = MonitorWorkArea::select_for_rect(monitors, rect)
            .map_or(ScaleFactor::ONE, |(_, monitor)| monitor.scale_factor)
            .get();
        Self {
            bounds: rect,
            coordinate_space,
            scale_factor,
            state: ViewportWindowState::Normal,
        }
    }

    /// Restores logical size on the monitor containing or nearest the converted center.
    /// With monitors, coordinates in the target space retain their desktop origin.
    /// Without monitors, the fallback scale converts both logical size and origin.
    pub fn resolve_for_monitors(
        &self,
        monitors: &[MonitorWorkArea],
        options: PlacementOptions,
    ) -> Result<ResolvedPlacement, DockError> {
        self.validate()?;
        if [options.min_logical_width, options.min_logical_height]
            .iter()
            .any(|&n| !n.is_finite() || n < 1.0)
        {
            return Err(DockError::InvalidLayout(
                "minimum viewport dimensions must be finite and at least one",
            ));
        }
        let coordinate_space = options.target_coordinate_space;
        let units = |space, scale| match space {
            ViewportCoordinateSpace::Logical => ScaleFactor::ONE,
            ViewportCoordinateSpace::Physical => scale,
        };
        let saved = units(self.coordinate_space, ScaleFactor::new(self.scale_factor)?).get();
        let logical_width = self.bounds.width() / saved;
        let logical_height = self.bounds.height() / saved;
        let cross_space = coordinate_space != self.coordinate_space;
        let monitor_index =
            placement_monitor(monitors, self.bounds.center(), cross_space.then_some(saved))?;
        let monitor = monitor_index.map(|index| &monitors[index]);
        let scale_factor = monitor.map_or(options.default_scale, |m| m.scale_factor);
        let desktop_unit_scale = monitor.map_or_else(
            || units(coordinate_space, scale_factor),
            |m| m.desktop_unit_scale,
        );
        let unit = desktop_unit_scale.get();
        let ratio = if cross_space || monitor.is_none() {
            unit / saved
        } else {
            1.0
        };
        let mut x = self.bounds.x() * ratio;
        let mut y = self.bounds.y() * ratio;
        let mut width = logical_width.max(options.min_logical_width) * unit;
        let mut height = logical_height.max(options.min_logical_height) * unit;
        if let Some(monitor) = monitor {
            let area = monitor.work_area;
            width = width.min(area.width());
            height = height.min(area.height());
            x = x.clamp(area.x(), (area.max().x() - width).max(area.x()));
            y = y.clamp(area.y(), (area.max().y() - height).max(area.y()));
        }
        Ok(ResolvedPlacement {
            bounds: PhysicalRect::new(x, y, width, height)?,
            coordinate_space,
            scale_factor,
            desktop_unit_scale,
            monitor_index,
            state: self.state,
        })
    }
}

/// Live OS viewport geometry reported by the host for one active logical surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportSnapshot {
    /// Logical surface hosted by this OS window.
    pub surface: SurfaceId,
    /// Outer OS window frame bounds in desktop units.
    pub outer_bounds: PhysicalRect,
    /// Dockable work area in desktop units.
    pub client_bounds: PhysicalRect,
    /// Full OS client area, including host chrome, when available.
    pub window_client_bounds: Option<PhysicalRect>,
    /// Logical work area, possibly offset by host chrome.
    pub logical_bounds: LogicalRect,
    /// Desktop units per local logical point.
    pub desktop_unit_scale: ScaleFactor,
    /// Window DPI scale factor.
    pub scale_factor: ScaleFactor,
    /// Whether this OS window currently holds OS activation/focus.
    pub is_focused: bool,
}

impl ViewportSnapshot {
    /// Pairs an element's desktop and local work rectangles.
    pub const fn from_element_bounds(
        surface: SurfaceId,
        outer_bounds: PhysicalRect,
        work_area_desktop_bounds: PhysicalRect,
        logical_bounds: LogicalRect,
        desktop_unit_scale: ScaleFactor,
        scale_factor: ScaleFactor,
        is_focused: bool,
    ) -> Self {
        Self {
            surface,
            outer_bounds,
            client_bounds: work_area_desktop_bounds,
            window_client_bounds: None,
            logical_bounds,
            desktop_unit_scale,
            scale_factor,
            is_focused,
        }
    }

    /// Derives the work area from the full client rectangle and logical chrome offsets.
    #[allow(clippy::too_many_arguments)]
    pub fn with_chrome_insets(
        surface: SurfaceId,
        outer_bounds: PhysicalRect,
        window_client_bounds: PhysicalRect,
        window_logical_size: LogicalSize,
        chrome_insets: EdgeInsets,
        desktop_unit_scale: ScaleFactor,
        scale_factor: ScaleFactor,
        is_focused: bool,
    ) -> Result<Self, GeometryError> {
        let logical_bounds = LogicalRect::from_min_size(LogicalPoint::ZERO, window_logical_size)?
            .inset(chrome_insets)?;
        Self::from_client_origin_and_element(
            surface,
            outer_bounds,
            window_client_bounds.min(),
            logical_bounds,
            Some(window_client_bounds),
            scale_factor,
            desktop_unit_scale,
            is_focused,
        )
    }

    /// Projects the logical docking element from the OS client origin into desktop units.
    #[allow(clippy::too_many_arguments)]
    pub fn from_client_origin_and_element(
        surface: SurfaceId,
        outer_bounds: PhysicalRect,
        client_origin: PhysicalPoint,
        element_bounds: LogicalRect,
        window_client_bounds: Option<PhysicalRect>,
        scale_factor: ScaleFactor,
        desktop_unit_scale: ScaleFactor,
        is_focused: bool,
    ) -> Result<Self, GeometryError> {
        let units = desktop_unit_scale.get();
        let client_bounds = PhysicalRect::new(
            client_origin.x() + element_bounds.x() * units,
            client_origin.y() + element_bounds.y() * units,
            element_bounds.width() * units,
            element_bounds.height() * units,
        )?;
        Ok(Self {
            surface,
            outer_bounds,
            client_bounds,
            window_client_bounds,
            logical_bounds: element_bounds,
            desktop_unit_scale,
            scale_factor,
            is_focused,
        })
    }

    /// Desktop rectangle corresponding to the logical work area.
    pub const fn work_area_desktop_bounds(&self) -> PhysicalRect {
        self.client_bounds
    }

    /// Maps a desktop position into the element's logical coordinate system.
    pub fn desktop_to_local(&self, cursor: PhysicalPoint) -> Result<LogicalPoint, GeometryError> {
        let scale = self.desktop_unit_scale.get();
        LogicalPoint::new(
            self.logical_bounds.x() + (cursor.x() - self.client_bounds.x()) / scale,
            self.logical_bounds.y() + (cursor.y() - self.client_bounds.y()) / scale,
        )
    }

    /// Maps a logical position into desktop units.
    pub fn local_to_desktop(&self, point: LogicalPoint) -> Result<PhysicalPoint, GeometryError> {
        let scale = self.desktop_unit_scale.get();
        PhysicalPoint::new(
            self.client_bounds.x() + (point.x() - self.logical_bounds.x()) * scale,
            self.client_bounds.y() + (point.y() - self.logical_bounds.y()) * scale,
        )
    }

    /// Checks both half-open work rectangles.
    pub fn contains_desktop_point(&self, cursor: PhysicalPoint) -> bool {
        self.client_bounds.contains(cursor)
            && self
                .desktop_to_local(cursor)
                .is_ok_and(|point| self.logical_bounds.contains(point))
    }
}

/// Desktop-level pointer observation supplied during a live multiview drag (`feature = "multiview"`).
#[derive(Clone, Debug, PartialEq)]
pub struct DesktopDragInput {
    /// Current pointer position in desktop units, including negative monitor coordinates.
    /// `AppKit` uses logical points and Win32/X11 use physical pixels. `desktop_unit_scale`
    /// converts local logical points to desktop units, while `scale_factor` describes
    /// backing pixel density.
    pub cursor: PhysicalPoint,
    /// Topmost host surface underneath `cursor` (excluding any passthrough provisional preview window), if any.
    pub hovered_surface: Option<SurfaceId>,
    /// Pointer position in `hovered_surface`'s local logical coordinates, if `hovered_surface` is `Some`.
    pub hovered_local_pos: Option<LogicalPoint>,
    /// True when an unrelated foreign OS window covers `cursor` above all host windows.
    pub over_foreign_window: bool,
    /// True when `cursor` is over one of this application's own OS windows outside any dockable
    /// surface rectangle (for example, the app titlebar, toolbar, or status bar).
    ///
    /// When `true`, even with a reported surface, core suppresses both drop targeting and OS
    /// window tear-off so releasing over host chrome never accidentally spawns a pop-out window.
    pub over_own_chrome: bool,
    /// Active monitor work areas for clamping/placing a provisional tear-off window.
    pub monitors: Vec<MonitorWorkArea>,
    /// Live viewport snapshots of all open host OS windows.
    pub viewports: Vec<ViewportSnapshot>,
}

impl DesktopDragInput {
    /// Translates logical work areas and pointer coordinates to zero-origin mounted surfaces.
    #[must_use]
    pub fn normalize_surface_local(
        mut self,
        mounted_size: impl Fn(SurfaceId) -> Option<LogicalSize>,
    ) -> Self {
        for v in &mut self.viewports {
            let bounds = v.logical_bounds;
            if self.hovered_surface == Some(v.surface)
                && let Some(point) = self.hovered_local_pos
            {
                if !bounds.contains(point) {
                    self.over_own_chrome |= !self.over_foreign_window;
                    self.hovered_surface = None;
                    self.hovered_local_pos = None;
                } else if bounds.min() != LogicalPoint::ZERO {
                    self.hovered_local_pos =
                        LogicalPoint::new(point.x() - bounds.x(), point.y() - bounds.y()).ok();
                }
            }
            let size = mounted_size(v.surface)
                .filter(|s| {
                    (s.width() - bounds.width()).abs() <= 1e-3
                        && (s.height() - bounds.height()).abs() <= 1e-3
                })
                .unwrap_or_else(|| bounds.size());
            v.logical_bounds =
                LogicalRect::from_min_size(LogicalPoint::ZERO, size).expect("validated dimensions");
        }
        self
    }
    /// Finds the monitor containing `self.cursor`, falling back to the primary monitor or first available.
    #[must_use]
    pub fn target_monitor(&self) -> Option<&MonitorWorkArea> {
        self.monitors
            .iter()
            .find(|m| m.bounds.contains(self.cursor))
            .or_else(|| self.monitors.iter().find(|m| m.is_primary))
            .or_else(|| self.monitors.first())
    }

    /// Looks up the viewport snapshot for `surface`.
    #[must_use]
    pub fn viewport(&self, surface: SurfaceId) -> Option<&ViewportSnapshot> {
        self.viewports.iter().find(|v| v.surface == surface)
    }
}

/// Transient tear-off preview state tracked during a live desktop drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ProvisionalTearOff {
    /// Transient surface ID allocated for the floating preview window.
    pub(crate) surface: SurfaceId,
    /// Latest proposed desktop outer rectangle.
    pub(crate) outer_bounds: PhysicalRect,
    /// Whether the preview window has already been created on the host.
    pub(crate) created: bool,
    /// Whether the preview window is currently visible.
    pub(crate) visible: bool,
}

/// Computes a proposed desktop outer bounds rectangle centered horizontally on `cursor`,
/// clamped so its title bar stays reachable inside `monitor.work_area` if known.
#[must_use]
pub(crate) fn propose_tear_off_bounds(
    cursor: PhysicalPoint,
    logical_size: (f64, f64),
    monitor: Option<&MonitorWorkArea>,
) -> PhysicalRect {
    let fallback = || PhysicalRect::new(0.0, 0.0, 420.0, 300.0).expect("valid fallback");
    let scale = monitor.map_or(1.0, |m| m.desktop_unit_scale.get());
    let phys_w = (logical_size.0 * scale).max(200.0 * scale);
    let phys_h = (logical_size.1 * scale).max(140.0 * scale);
    let mut x = cursor.x() - phys_w * 0.5;
    let mut y = cursor.y() - (16.0 * scale);
    if ![phys_w, phys_h, x, y].into_iter().all(f64::is_finite) {
        return fallback();
    }
    if let Some(m) = monitor {
        let wa = m.work_area;
        let max_x = (wa.max().x() - 64.0 * scale).max(wa.x());
        let min_x = wa.x() - phys_w + 64.0 * scale;
        let max_y = (wa.max().y() - 32.0 * scale).max(wa.y());
        if ![min_x, max_x, max_y].into_iter().all(f64::is_finite) || min_x > max_x || wa.y() > max_y
        {
            return fallback();
        }
        x = x.clamp(min_x, max_x);
        y = y.clamp(wa.y(), max_y);
    }
    PhysicalRect::new(x, y, phys_w, phys_h).unwrap_or_else(|_| fallback())
}

#[test]
fn extreme_desktop_scale_uses_finite_tear_off_fallback() {
    let screen = PhysicalRect::new(0.0, 0.0, 1920.0, 1080.0).unwrap();
    let monitor = MonitorWorkArea::physical(screen, screen, ScaleFactor::new(1e307).unwrap(), true);
    assert_eq!(
        propose_tear_off_bounds(screen.min(), (360.0, 260.0), Some(&monitor)),
        PhysicalRect::new(0.0, 0.0, 420.0, 300.0).unwrap()
    );
}
