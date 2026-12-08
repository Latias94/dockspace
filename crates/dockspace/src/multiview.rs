//! Lightweight Dear ImGui-style desktop multiviewport types for cross-window docking and live tear-off.

use crate::geometry::{LogicalPoint, LogicalRect, PhysicalPoint, PhysicalRect, ScaleFactor};
use crate::ids::SurfaceId;

/// Desktop work area and DPI scale of one OS display monitor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MonitorWorkArea {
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
    /// Outer OS window frame bounds in desktop physical pixels.
    pub outer_bounds: PhysicalRect,
    /// Inner drawable client area bounds in desktop physical pixels.
    pub client_bounds: PhysicalRect,
    /// Current logical surface rectangle (`0, 0, w, h`) inside the client area.
    pub logical_bounds: LogicalRect,
    /// Window DPI scale factor.
    pub scale_factor: ScaleFactor,
    /// Whether this OS window currently holds OS activation/focus.
    pub is_focused: bool,
}

/// Desktop-level pointer observation supplied during a live multiview drag (`feature = "multiview"`).
#[derive(Clone, Debug, PartialEq)]
pub struct DesktopDragInput {
    /// Current pointer position in desktop physical pixels (supports negative multi-monitor coordinates).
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
    /// When `true` and `hovered_surface` is `None`, core suppresses both drop targeting and OS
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
    let scale = monitor.map_or(1.0, |m| m.desktop_unit_scale.get());
    let phys_w = (logical_size.0 * scale).max(200.0 * scale);
    let phys_h = (logical_size.1 * scale).max(140.0 * scale);
    let mut x = cursor.x() - phys_w * 0.5;
    let mut y = cursor.y() - (16.0 * scale);
    if let Some(m) = monitor {
        let wa = m.work_area;
        let max_x = (wa.max().x() - 64.0 * scale).max(wa.x());
        let min_x = wa.x() - phys_w + 64.0 * scale;
        x = x.clamp(min_x, max_x);
        let max_y = (wa.max().y() - 32.0 * scale).max(wa.y());
        y = y.clamp(wa.y(), max_y);
    }
    PhysicalRect::new(x, y, phys_w, phys_h)
        .unwrap_or_else(|_| PhysicalRect::new(0.0, 0.0, 420.0, 300.0).expect("valid fallback"))
}
