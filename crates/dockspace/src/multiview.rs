//! Lightweight Dear ImGui-style desktop multiviewport types for cross-window docking and live tear-off.

use crate::geometry::{
    EdgeInsets, GeometryError, LogicalPoint, LogicalRect, LogicalSize, PhysicalPoint, PhysicalRect,
    ScaleFactor,
};
use crate::ids::SurfaceId;
use crate::model::ViewportCoordinateSpace;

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
            desktop_unit_scale: ScaleFactor::new(1.0).expect("1.0 is a valid scale factor"),
            is_primary,
        }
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
        let units = desktop_unit_scale.get();
        let client_bounds = PhysicalRect::new(
            window_client_bounds.x() + logical_bounds.x() * units,
            window_client_bounds.y() + logical_bounds.y() * units,
            logical_bounds.width() * units,
            logical_bounds.height() * units,
        )?;
        Ok(Self {
            surface,
            outer_bounds,
            client_bounds,
            window_client_bounds: Some(window_client_bounds),
            logical_bounds,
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
