//! Zero-fork multi-window registry and optional `dockspace_os` live tear-off bridge.
//!
//! Native OS window handles are NEVER cached as raw pointers across frames. Instead, this registry
//! stores GPUI's [`AnyWindowHandle`] + [`WindowId`] and borrows a lifetime-bound
//! [`raw_window_handle::WindowHandle`] on demand inside a live `AnyWindowHandle::update` call.

use std::collections::BTreeMap;

#[cfg(all(test, not(feature = "native-multiview")))]
use dockspace::ScaleFactor;
#[cfg(feature = "native-multiview")]
use dockspace::{DesktopDragInput, PhysicalSize, ScaleFactor, ViewportSnapshot};
use dockspace::{
    LogicalPoint, LogicalRect, MonitorWorkArea, PhysicalPoint, PhysicalRect, SurfaceId,
};
use gpui::{
    AnyWindowHandle, App, Bounds, DisplayId, Pixels, Window, WindowBounds, WindowId, WindowKind,
    WindowOptions, point, px, size,
};
#[cfg(feature = "native-multiview")]
use raw_window_handle::{HasWindowHandle, WindowHandle};

#[cfg(feature = "native-multiview")]
use dockspace_os::NativeWindowKey;

/// Live OS window metadata tracked per logical [`SurfaceId`].
#[derive(Clone, Debug)]
pub(crate) struct SurfaceWindowRecord {
    pub(crate) handle: AnyWindowHandle,
    pub(crate) window_id: WindowId,
    #[cfg(feature = "native-multiview")]
    pub(crate) native_key: Option<NativeWindowKey>,
    /// Element bounds inside the window in window-local GPUI pixels.
    pub(crate) element_bounds: Bounds<Pixels>,
    /// Last reported window scale factor (`1.0` = 96 DPI, `2.0` = Retina).
    pub(crate) scale_factor: f64,
    /// Whether this window is a transient non-activating tear-off ghost.
    pub(crate) is_provisional: bool,
    /// Whether this window was focused on the latest frame.
    pub(crate) is_focused: bool,
}

/// Snapshot used by `sample_desktop_drag` so no borrow of `SurfaceWindowRegistry` is held
/// across `AnyWindowHandle::update`.
#[cfg(feature = "native-multiview")]
#[derive(Clone, Debug)]
pub(crate) struct SurfaceWindowSnapshot {
    pub(crate) surface: SurfaceId,
    pub(crate) handle: AnyWindowHandle,
    pub(crate) window_id: WindowId,
    pub(crate) native_key: Option<NativeWindowKey>,
    pub(crate) element_bounds: Bounds<Pixels>,
    pub(crate) scale_factor: f64,
    pub(crate) is_provisional: bool,
    pub(crate) is_focused: bool,
}

/// Tracks every open GPUI window (main, pop-out, and provisional tear-off) bound to a [`crate::DockWorkspace`].
#[derive(Default)]
pub(crate) struct SurfaceWindowRegistry {
    pub(crate) windows: BTreeMap<SurfaceId, SurfaceWindowRecord>,
}

impl SurfaceWindowRegistry {
    pub(crate) fn register_from_window(
        &mut self,
        surface: SurfaceId,
        window: &Window,
        element_bounds: Bounds<Pixels>,
        is_provisional: bool,
    ) {
        let handle = window.window_handle();
        let window_id = handle.window_id();
        #[cfg(feature = "native-multiview")]
        let native_key = HasWindowHandle::window_handle(window)
            .ok()
            .and_then(NativeWindowKey::from_handle);
        let scale_factor = f64::from(window.scale_factor()).max(0.25);
        let is_focused = window.is_window_active();

        let entry = self
            .windows
            .entry(surface)
            .or_insert_with(|| SurfaceWindowRecord {
                handle,
                window_id,
                #[cfg(feature = "native-multiview")]
                native_key,
                element_bounds,
                scale_factor,
                is_provisional,
                is_focused,
            });
        entry.handle = handle;
        entry.window_id = window_id;
        #[cfg(feature = "native-multiview")]
        {
            entry.native_key = native_key;
        }
        entry.element_bounds = element_bounds;
        entry.scale_factor = scale_factor;
        entry.is_provisional = is_provisional;
        entry.is_focused = is_focused;
    }

    /// Initializes a window record after `open_window` returns WITHOUT overwriting first-frame
    /// metadata already recorded during GPUI's initial `window.draw(cx)` for the same `WindowId`.
    pub(crate) fn insert_opened(
        &mut self,
        surface: SurfaceId,
        handle: AnyWindowHandle,
        is_provisional: bool,
    ) {
        let window_id = handle.window_id();
        if let Some(existing) = self.windows.get_mut(&surface)
            && existing.window_id == window_id
        {
            existing.handle = handle;
            existing.is_provisional = is_provisional;
            return;
        }
        self.windows.insert(
            surface,
            SurfaceWindowRecord {
                handle,
                window_id,
                #[cfg(feature = "native-multiview")]
                native_key: None,
                element_bounds: Bounds::default(),
                scale_factor: 1.0,
                is_provisional,
                is_focused: !is_provisional,
            },
        );
    }

    pub(crate) fn remove(&mut self, surface: SurfaceId) -> Option<SurfaceWindowRecord> {
        self.windows.remove(&surface)
    }

    /// Removes all entries bound to `window_id` (invoked by `cx.on_window_closed`), preventing
    /// stale window destruction from ever leaving dead handles or clobbering newer windows.
    pub(crate) fn remove_by_window_id(&mut self, window_id: WindowId) -> Vec<SurfaceId> {
        let matched: Vec<SurfaceId> = self
            .windows
            .iter()
            .filter_map(|(&surface, rec)| (rec.window_id == window_id).then_some(surface))
            .collect();
        for surface in &matched {
            self.windows.remove(surface);
        }
        matched
    }

    pub(crate) fn get(&self, surface: SurfaceId) -> Option<&SurfaceWindowRecord> {
        self.windows.get(&surface)
    }

    pub(crate) fn len(&self) -> usize {
        self.windows.len()
    }

    pub(crate) fn contains_window(&self, window_id: WindowId) -> bool {
        self.windows.values().any(|rec| rec.window_id == window_id)
    }

    pub(crate) fn all_window_handles(&self) -> Vec<AnyWindowHandle> {
        self.windows.values().map(|r| r.handle).collect()
    }

    #[cfg(feature = "native-multiview")]
    pub(crate) fn snapshot_for_drag(&self) -> Vec<SurfaceWindowSnapshot> {
        self.windows
            .iter()
            .map(|(&surface, rec)| SurfaceWindowSnapshot {
                surface,
                handle: rec.handle,
                window_id: rec.window_id,
                native_key: rec.native_key,
                element_bounds: rec.element_bounds,
                scale_factor: rec.scale_factor,
                is_provisional: rec.is_provisional,
                is_focused: rec.is_focused,
            })
            .collect()
    }
}

/// Borrows a lifetime-bound [`WindowHandle`] from a live GPUI window, returning `None`
/// if the window has already been destroyed.
#[cfg(feature = "native-multiview")]
fn with_live_window_handle<R>(
    handle: AnyWindowHandle,
    cx: &mut App,
    f: impl FnOnce(WindowHandle<'_>) -> R,
) -> Option<R> {
    handle
        .update(cx, |_, window, _| {
            let wh = HasWindowHandle::window_handle(window).ok()?;
            Some(f(wh))
        })
        .ok()
        .flatten()
}

/// Applies hit-test passthrough and positioning to a live provisional tear-off window during first render.
#[cfg(feature = "native-multiview")]
pub(crate) fn configure_provisional_window(window: &Window, outer_bounds: PhysicalRect) {
    if let Ok(wh) = HasWindowHandle::window_handle(window) {
        let _ = dockspace_os::set_hit_test_passthrough(wh, true);
        let _ = dockspace_os::move_window(wh, outer_bounds.min(), Some(outer_bounds.size()));
        let _ = dockspace_os::set_window_visible(wh, true);
    }
}

/// Toggles hit-test passthrough on a live OS window.
#[cfg(feature = "native-multiview")]
pub(crate) fn set_handle_passthrough(handle: AnyWindowHandle, passthrough: bool, cx: &mut App) {
    let _ = with_live_window_handle(handle, cx, |wh| {
        let _ = dockspace_os::set_hit_test_passthrough(wh, passthrough);
    });
}

/// Moves a live OS window in desktop coordinates.
#[cfg(feature = "native-multiview")]
pub(crate) fn move_handle(handle: AnyWindowHandle, outer_bounds: PhysicalRect, cx: &mut App) {
    let _ = with_live_window_handle(handle, cx, |wh| {
        let _ = dockspace_os::move_window(wh, outer_bounds.min(), Some(outer_bounds.size()));
    });
}

/// Toggles visibility of a live OS window without activating it.
#[cfg(feature = "native-multiview")]
pub(crate) fn set_handle_visible(handle: AnyWindowHandle, visible: bool, cx: &mut App) {
    let _ = with_live_window_handle(handle, cx, |wh| {
        let _ = dockspace_os::set_window_visible(wh, visible);
    });
}

/// Samples desktop cursor, monitor work areas, and Z-order topmost window via `dockspace_os`,
/// borrowing the current dragging window directly and other open windows via `AnyWindowHandle::update`.
#[cfg(feature = "native-multiview")]
pub(crate) fn sample_desktop_drag(
    snapshots: &[SurfaceWindowSnapshot],
    current_window: &Window,
    cx: &mut App,
) -> Option<DesktopDragInput> {
    let caps = dockspace_os::capabilities();
    if !caps.supports_live_tear_off() {
        return None;
    }
    let cursor = dockspace_os::desktop_cursor_position()?;
    let monitors = dockspace_os::monitor_work_areas();
    let current_window_id = current_window.window_handle().window_id();

    let excluded: Vec<NativeWindowKey> = snapshots
        .iter()
        .filter(|r| r.is_provisional)
        .filter_map(|r| r.native_key)
        .collect();

    let top_key = dockspace_os::window_at_desktop_point(cursor, &excluded);
    let mut hovered_surface = None;
    let mut hovered_local_pos = None;
    let mut matched_own_window = false;
    let mut viewports = Vec::new();

    for rec in snapshots {
        if rec.is_provisional {
            continue;
        }
        let probed = if rec.window_id == current_window_id {
            HasWindowHandle::window_handle(current_window)
                .ok()
                .map(|wh| {
                    (
                        dockspace_os::window_outer_bounds(wh),
                        dockspace_os::window_client_origin(wh),
                    )
                })
        } else {
            with_live_window_handle(rec.handle, cx, |wh| {
                (
                    dockspace_os::window_outer_bounds(wh),
                    dockspace_os::window_client_origin(wh),
                )
            })
        };
        let Some((Some(outer_bounds), opt_client_origin)) = probed else {
            continue;
        };
        let client_origin = opt_client_origin.unwrap_or_else(|| outer_bounds.min());
        let elem_w = f64::from(rec.element_bounds.size.width).max(1.0);
        let elem_h = f64::from(rec.element_bounds.size.height).max(1.0);
        let elem_x = f64::from(rec.element_bounds.origin.x);
        let elem_y = f64::from(rec.element_bounds.origin.y);
        let scale = ScaleFactor::new(rec.scale_factor)
            .unwrap_or_else(|_| ScaleFactor::new(1.0).expect("1.0"));
        let unit_scale = if caps.desktop_coordinates_are_logical {
            1.0
        } else {
            scale.get()
        };

        let client_desktop_origin = PhysicalPoint::new(
            client_origin.x() + elem_x * unit_scale,
            client_origin.y() + elem_y * unit_scale,
        )
        .unwrap_or(client_origin);
        let client_desktop_size = PhysicalSize::new(elem_w * unit_scale, elem_h * unit_scale)
            .unwrap_or_else(|_| outer_bounds.size());
        let client_bounds = PhysicalRect::from_min_size(client_desktop_origin, client_desktop_size)
            .unwrap_or(outer_bounds);
        let logical_bounds = LogicalRect::new(0.0, 0.0, elem_w, elem_h)
            .unwrap_or_else(|_| LogicalRect::new(0.0, 0.0, 800.0, 600.0).expect("valid"));

        viewports.push(ViewportSnapshot {
            surface: rec.surface,
            outer_bounds,
            client_bounds,
            logical_bounds,
            scale_factor: scale,
            is_focused: rec.is_focused,
        });

        if top_key.is_some() && rec.native_key == top_key {
            matched_own_window = true;
            // Only report a hovered docking surface when the cursor is actually inside the
            // dockable element's client rectangle (never on the app toolbar, status bar, or titlebar!).
            if client_bounds.contains(cursor) {
                hovered_surface = Some(rec.surface);
                let lx = (cursor.x() - client_desktop_origin.x()) / unit_scale;
                let ly = (cursor.y() - client_desktop_origin.y()) / unit_scale;
                hovered_local_pos = LogicalPoint::new(lx, ly).ok();
            }
        }
    }

    let over_foreign_window = top_key.is_some() && !matched_own_window;

    Some(DesktopDragInput {
        cursor,
        hovered_surface,
        hovered_local_pos,
        over_foreign_window,
        monitors,
        viewports,
    })
}

/// Display descriptor used by [`resolve_window_bounds_for_displays`] for pure cross-platform testing.
#[derive(Clone, Copy, Debug)]
struct DisplayCandidate {
    id: DisplayId,
    bounds: Bounds<Pixels>,
}

fn rect_distance_sq(x: f64, y: f64, min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> f64 {
    let dx = if x < min_x {
        min_x - x
    } else if x > max_x {
        x - max_x
    } else {
        0.0
    };
    let dy = if y < min_y {
        min_y - y
    } else if y > max_y {
        y - max_y
    } else {
        0.0
    };
    dx * dx + dy * dy
}

fn resolve_window_bounds_for_displays(
    rect: PhysicalRect,
    min_w: f64,
    min_h: f64,
    desktop_coordinates_are_logical: bool,
    monitors: &[MonitorWorkArea],
    displays: &[DisplayCandidate],
    primary_display: Option<DisplayId>,
) -> (WindowBounds, Option<DisplayId>) {
    let unit_scale = if desktop_coordinates_are_logical {
        1.0
    } else {
        let center = PhysicalPoint::new(
            rect.x() + rect.width() * 0.5,
            rect.y() + rect.height() * 0.5,
        )
        .unwrap_or_else(|_| rect.min());
        let target_monitor = monitors
            .iter()
            .find(|m| m.bounds.contains(center))
            .or_else(|| {
                monitors.iter().min_by(|a, b| {
                    let da = rect_distance_sq(
                        center.x(),
                        center.y(),
                        a.bounds.x(),
                        a.bounds.y(),
                        a.bounds.max().x(),
                        a.bounds.max().y(),
                    );
                    let db = rect_distance_sq(
                        center.x(),
                        center.y(),
                        b.bounds.x(),
                        b.bounds.y(),
                        b.bounds.max().x(),
                        b.bounds.max().y(),
                    );
                    da.total_cmp(&db)
                })
            })
            .or_else(|| monitors.iter().find(|m| m.is_primary))
            .or_else(|| monitors.first());
        target_monitor.map_or(1.0, |m| m.desktop_unit_scale.get().max(0.25))
    };

    let lx = rect.x() / unit_scale;
    let ly = rect.y() / unit_scale;
    let lw = (rect.width() / unit_scale).max(min_w);
    let lh = (rect.height() / unit_scale).max(min_h);
    let bounds = Bounds::new(
        point(px(lx as f32), px(ly as f32)),
        size(px(lw as f32), px(lh as f32)),
    );

    let center_x = lx + lw * 0.5;
    let center_y = ly + lh * 0.5;
    let display_id = displays
        .iter()
        .find(|d| {
            let min_x = f64::from(d.bounds.origin.x);
            let min_y = f64::from(d.bounds.origin.y);
            let max_x = min_x + f64::from(d.bounds.size.width);
            let max_y = min_y + f64::from(d.bounds.size.height);
            center_x >= min_x && center_x < max_x && center_y >= min_y && center_y < max_y
        })
        .or_else(|| {
            displays.iter().min_by(|a, b| {
                let da = rect_distance_sq(
                    center_x,
                    center_y,
                    f64::from(a.bounds.origin.x),
                    f64::from(a.bounds.origin.y),
                    f64::from(a.bounds.origin.x + a.bounds.size.width),
                    f64::from(a.bounds.origin.y + a.bounds.size.height),
                );
                let db = rect_distance_sq(
                    center_x,
                    center_y,
                    f64::from(b.bounds.origin.x),
                    f64::from(b.bounds.origin.y),
                    f64::from(b.bounds.origin.x + b.bounds.size.width),
                    f64::from(b.bounds.origin.y + b.bounds.size.height),
                );
                da.total_cmp(&db)
            })
        })
        .map(|d| d.id)
        .or(primary_display);

    (WindowBounds::Windowed(bounds), display_id)
}

fn desktop_rect_to_window_bounds(
    rect: PhysicalRect,
    min_w: f64,
    min_h: f64,
    cx: &App,
) -> (WindowBounds, Option<DisplayId>) {
    #[cfg(feature = "native-multiview")]
    let (desktop_logical, monitors) = {
        let caps = dockspace_os::capabilities();
        let mons = if caps.monitor_work_areas {
            dockspace_os::monitor_work_areas()
        } else {
            Vec::new()
        };
        (caps.desktop_coordinates_are_logical, mons)
    };
    #[cfg(not(feature = "native-multiview"))]
    let (desktop_logical, monitors): (bool, Vec<MonitorWorkArea>) =
        (cfg!(target_os = "macos"), Vec::new());

    let displays: Vec<DisplayCandidate> = cx
        .displays()
        .into_iter()
        .map(|d| DisplayCandidate {
            id: d.id(),
            bounds: d.bounds(),
        })
        .collect();
    let primary_display = cx.primary_display().map(|d| d.id());

    resolve_window_bounds_for_displays(
        rect,
        min_w,
        min_h,
        desktop_logical,
        &monitors,
        &displays,
        primary_display,
    )
}

/// Builds standard GPUI [`WindowOptions`] for a real decorated/resizable pop-out surface.
#[must_use]
pub(crate) fn pop_out_window_options(
    bounds: Option<PhysicalRect>,
    title: Option<&str>,
    cx: &App,
) -> WindowOptions {
    let (window_bounds, display_id) = match bounds {
        Some(b) => {
            let (wb, did) = desktop_rect_to_window_bounds(b, 320.0, 220.0, cx);
            (Some(wb), did)
        }
        None => (None, cx.primary_display().map(|d| d.id())),
    };

    WindowOptions {
        window_bounds,
        titlebar: Some(gpui::TitlebarOptions {
            title: title.map(|t| t.to_owned().into()),
            ..Default::default()
        }),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        is_movable: true,
        is_resizable: true,
        display_id,
        ..Default::default()
    }
}

/// Builds lightweight translucent borderless [`WindowOptions`] for a provisional tear-off ghost.
#[must_use]
pub(crate) fn provisional_window_options(outer_bounds: PhysicalRect, cx: &App) -> WindowOptions {
    let (window_bounds, display_id) = desktop_rect_to_window_bounds(outer_bounds, 240.0, 160.0, cx);
    WindowOptions {
        window_bounds: Some(window_bounds),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id,
        ..Default::default()
    }
}

/// Returns whether the active OS desktop coordinate space uses logical points (macOS) rather than
/// physical pixels (Windows / X11).
#[must_use]
pub(crate) fn desktop_coordinates_are_logical() -> bool {
    #[cfg(feature = "native-multiview")]
    {
        dockspace_os::capabilities().desktop_coordinates_are_logical
    }
    #[cfg(not(feature = "native-multiview"))]
    {
        cfg!(target_os = "macos")
    }
}

/// Converts a logical window rectangle in GPUI pixels into the desktop coordinate space expected by
/// [`desktop_rect_to_window_bounds`] so programmatic pop-outs preserve exact logical size on `HiDPI`
/// displays (e.g. 200% DPI Windows and 2x Retina macOS).
#[must_use]
pub(crate) fn logical_rect_to_desktop_rect(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    window_scale_factor: f32,
    desktop_logical: bool,
) -> Option<PhysicalRect> {
    let scale = if desktop_logical {
        1.0
    } else {
        f64::from(window_scale_factor).max(0.25)
    };
    PhysicalRect::new(x * scale, y * scale, width * scale, height * scale).ok()
}

/// Converts a `dockspace` [`LogicalRect`] into GPUI [`Bounds<Pixels>`] offset by `origin`.
#[must_use]
pub(crate) fn logical_to_bounds(rect: LogicalRect, origin: gpui::Point<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(
            origin.x + px(rect.x() as f32),
            origin.y + px(rect.y() as f32),
        ),
        size(px(rect.width() as f32), px(rect.height() as f32)),
    )
}

/// Converts a GPUI window-local point into `dockspace` surface-local [`LogicalPoint`].
#[must_use]
pub(crate) fn point_to_logical(
    pos: gpui::Point<Pixels>,
    origin: gpui::Point<Pixels>,
) -> LogicalPoint {
    let x = f64::from(pos.x - origin.x);
    let y = f64::from(pos.y - origin.y);
    LogicalPoint::new(x, y).unwrap_or(LogicalPoint::ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_2x_physical_rect_scales_down_to_gpui_logical_pixels() {
        let mon_bounds = PhysicalRect::new(0.0, 0.0, 3840.0, 2160.0).unwrap();
        let monitor =
            MonitorWorkArea::physical(mon_bounds, mon_bounds, ScaleFactor::new(2.0).unwrap(), true);
        let target = PhysicalRect::new(400.0, 200.0, 800.0, 600.0).unwrap();
        let (wb, _) =
            resolve_window_bounds_for_displays(target, 320.0, 220.0, false, &[monitor], &[], None);
        let WindowBounds::Windowed(b) = wb else {
            panic!("expected windowed bounds");
        };
        assert_eq!(f32::from(b.origin.x), 200.0);
        assert_eq!(f32::from(b.origin.y), 100.0);
        assert_eq!(f32::from(b.size.width), 400.0);
        assert_eq!(f32::from(b.size.height), 300.0);
    }

    #[test]
    fn macos_2x_retina_logical_desktop_rect_preserves_1_to_1_points() {
        let mon_bounds = PhysicalRect::new(0.0, 0.0, 1440.0, 900.0).unwrap();
        let monitor = MonitorWorkArea::logical_desktop(
            mon_bounds,
            mon_bounds,
            ScaleFactor::new(2.0).unwrap(),
            true,
        );
        let target = PhysicalRect::new(200.0, 100.0, 640.0, 420.0).unwrap();
        let (wb, _) =
            resolve_window_bounds_for_displays(target, 320.0, 220.0, true, &[monitor], &[], None);
        let WindowBounds::Windowed(b) = wb else {
            panic!("expected windowed bounds");
        };
        assert_eq!(f32::from(b.origin.x), 200.0);
        assert_eq!(f32::from(b.origin.y), 100.0);
        assert_eq!(f32::from(b.size.width), 640.0);
        assert_eq!(f32::from(b.size.height), 420.0);
    }

    #[test]
    fn programmatic_popout_logical_rect_roundtrips_at_windows_2x_hidpi_without_shrinking() {
        let mon_bounds = PhysicalRect::new(0.0, 0.0, 3840.0, 2160.0).unwrap();
        let monitor =
            MonitorWorkArea::physical(mon_bounds, mon_bounds, ScaleFactor::new(2.0).unwrap(), true);
        let desktop_rect =
            logical_rect_to_desktop_rect(140.0, 120.0, 560.0, 420.0, 2.0, false).unwrap();
        let (wb, _) = resolve_window_bounds_for_displays(
            desktop_rect,
            320.0,
            220.0,
            false,
            &[monitor],
            &[],
            None,
        );
        let WindowBounds::Windowed(b) = wb else {
            panic!("expected windowed bounds");
        };
        assert_eq!(f32::from(b.origin.x), 140.0);
        assert_eq!(f32::from(b.origin.y), 120.0);
        assert_eq!(f32::from(b.size.width), 560.0);
        assert_eq!(f32::from(b.size.height), 420.0);
    }

    #[test]
    fn programmatic_popout_logical_rect_roundtrips_at_macos_2x_retina_1_to_1() {
        let mon_bounds = PhysicalRect::new(0.0, 0.0, 1440.0, 900.0).unwrap();
        let monitor = MonitorWorkArea::logical_desktop(
            mon_bounds,
            mon_bounds,
            ScaleFactor::new(2.0).unwrap(),
            true,
        );
        let desktop_rect =
            logical_rect_to_desktop_rect(140.0, 120.0, 560.0, 420.0, 2.0, true).unwrap();
        let (wb, _) = resolve_window_bounds_for_displays(
            desktop_rect,
            320.0,
            220.0,
            true,
            &[monitor],
            &[],
            None,
        );
        let WindowBounds::Windowed(b) = wb else {
            panic!("expected windowed bounds");
        };
        assert_eq!(f32::from(b.origin.x), 140.0);
        assert_eq!(f32::from(b.origin.y), 120.0);
        assert_eq!(f32::from(b.size.width), 560.0);
        assert_eq!(f32::from(b.size.height), 420.0);
    }
}
