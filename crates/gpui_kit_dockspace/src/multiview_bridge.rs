//! Zero-fork multi-window registry and optional `dockspace_os` live tear-off bridge.
//!
//! Native OS window handles are NEVER cached as raw pointers across frames. Instead, this registry
//! stores GPUI's [`AnyWindowHandle`] + [`WindowId`] and borrows a lifetime-bound
//! [`raw_window_handle::WindowHandle`] on demand inside a live `AnyWindowHandle::update` call.

use std::collections::BTreeMap;

#[cfg(feature = "native-multiview")]
use dockspace::{DesktopDragInput, PhysicalSize, ScaleFactor, ViewportSnapshot};
use dockspace::{LogicalPoint, LogicalRect, PhysicalPoint, PhysicalRect, SurfaceId};
use gpui::{
    AnyWindowHandle, App, Bounds, DisplayId, Hitbox, Pixels, Size, WeakEntity, Window,
    WindowBounds, WindowId, WindowKind, WindowOptions, point, px, size,
};
#[cfg(feature = "native-multiview")]
use raw_window_handle::{HasWindowHandle, WindowHandle};

#[cfg(feature = "native-multiview")]
use dockspace_os::{NativeMonitor, NativeWindowKey};

use crate::view::ProvisionalDragView;

#[cfg(not(feature = "native-multiview"))]
#[derive(Clone, Copy)]
struct NativeMonitor {
    id: u64,
    work_area: dockspace::MonitorWorkArea,
}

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
    pub(crate) provisional: Option<WeakEntity<ProvisionalDragView>>,
    /// Hitbox above the surface's own chrome and below window-level overlays.
    pub(crate) drop_hitbox: Option<Hitbox>,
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
    ) {
        let handle = window.window_handle();
        let window_id = handle.window_id();
        #[cfg(feature = "native-multiview")]
        let native_key = native_window_key(window);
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
                provisional: None,
                drop_hitbox: None,
                is_focused,
            });
        if entry.window_id != window_id {
            entry.drop_hitbox = None;
            entry.provisional = None;
        }
        entry.handle = handle;
        entry.window_id = window_id;
        #[cfg(feature = "native-multiview")]
        {
            entry.native_key = native_key;
        }
        entry.element_bounds = element_bounds;
        entry.scale_factor = scale_factor;
        entry.is_focused = is_focused;
    }

    /// Initializes a window record after `open_window` returns WITHOUT overwriting first-frame
    /// metadata already recorded during GPUI's initial `window.draw(cx)` for the same `WindowId`.
    pub(crate) fn insert_opened(
        &mut self,
        surface: SurfaceId,
        handle: AnyWindowHandle,
        provisional: Option<WeakEntity<ProvisionalDragView>>,
        cx: &mut App,
    ) {
        let window_id = handle.window_id();
        #[cfg(feature = "native-multiview")]
        let native_key = handle
            .update(cx, |_, window, _| native_window_key(window))
            .ok()
            .flatten();
        #[cfg(not(feature = "native-multiview"))]
        let _ = cx;
        if let Some(existing) = self.windows.get_mut(&surface)
            && existing.window_id == window_id
        {
            existing.handle = handle;
            existing.provisional = provisional;
            #[cfg(feature = "native-multiview")]
            {
                existing.native_key = native_key;
            }
            return;
        }
        let is_focused = provisional.is_none();
        self.windows.insert(
            surface,
            SurfaceWindowRecord {
                handle,
                window_id,
                #[cfg(feature = "native-multiview")]
                native_key,
                element_bounds: Bounds::default(),
                scale_factor: 1.0,
                provisional,
                drop_hitbox: None,
                is_focused,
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

    pub(crate) fn surface_for_window(&self, window_id: WindowId) -> Option<SurfaceId> {
        self.windows
            .iter()
            .find_map(|(&surface, rec)| (rec.window_id == window_id).then_some(surface))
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
                is_provisional: rec.provisional.is_some(),
                is_focused: rec.is_focused,
            })
            .collect()
    }
}

#[cfg(feature = "native-multiview")]
fn native_window_key(window: &Window) -> Option<NativeWindowKey> {
    NativeWindowKey::from_handle(HasWindowHandle::window_handle(window).ok()?)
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
pub(crate) fn configure_provisional_window(
    window: &Window,
    outer_bounds: PhysicalRect,
    visible: bool,
) -> bool {
    HasWindowHandle::window_handle(window).is_ok_and(|wh| {
        dockspace_os::set_hit_test_passthrough(wh, true)
            && dockspace_os::move_window(wh, outer_bounds.min(), Some(outer_bounds.size()))
            && (!visible || dockspace_os::set_window_visible(wh, true))
    })
}

/// Moves a live OS window in desktop coordinates.
#[cfg(feature = "native-multiview")]
pub(crate) fn move_window(window: &Window, outer_bounds: PhysicalRect) {
    if let Ok(wh) = HasWindowHandle::window_handle(window) {
        let _ = dockspace_os::move_window(wh, outer_bounds.min(), Some(outer_bounds.size()));
    }
}

/// Toggles visibility of a live OS window without activating it.
#[cfg(feature = "native-multiview")]
pub(crate) fn set_window_visible(window: &Window, visible: bool) {
    if let Ok(wh) = HasWindowHandle::window_handle(window) {
        let _ = dockspace_os::set_window_visible(wh, visible);
    }
}

/// Samples desktop cursor, monitor work areas, and Z-order topmost window via `dockspace_os`,
/// borrowing the current dragging window directly and other open windows via `AnyWindowHandle::update`.
#[cfg(feature = "native-multiview")]
pub(crate) fn sample_desktop_drag(
    snapshots: &[SurfaceWindowSnapshot],
    current_window: &Window,
    cx: &mut App,
) -> Option<DesktopDragInput> {
    let current_handle = HasWindowHandle::window_handle(current_window).ok()?;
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
            Some((
                dockspace_os::window_outer_bounds(current_handle),
                dockspace_os::window_client_origin(current_handle),
            ))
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

    if top_key.is_some() && !matched_own_window {
        // Also recognize non-dockspace windows owned by this same GPUI application (for example
        // standalone Settings or Preferences windows) so dragging over them triggers `over_own_chrome`
        // instead of being misclassified as a foreign window that could spawn an OS tear-off.
        for win in cx.windows() {
            let wid = win.window_id();
            if snapshots.iter().any(|rec| rec.window_id == wid) {
                continue;
            }
            let own_key = if wid == current_window_id {
                native_window_key(current_window)
            } else {
                win.update(cx, |_, window, _| native_window_key(window))
                    .ok()
                    .flatten()
            };
            if own_key.is_some() && own_key == top_key {
                matched_own_window = true;
                break;
            }
        }
    }

    let over_foreign_window = top_key.is_some() && !matched_own_window;
    let over_own_chrome = matched_own_window && hovered_surface.is_none();

    (!viewports.is_empty()).then_some(DesktopDragInput {
        cursor,
        hovered_surface,
        hovered_local_pos,
        over_foreign_window,
        over_own_chrome,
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

fn rect_center(rect: PhysicalRect) -> PhysicalPoint {
    PhysicalPoint::new(
        rect.x() + rect.width() * 0.5,
        rect.y() + rect.height() * 0.5,
    )
    .unwrap_or_else(|_| rect.min())
}

fn monitor_at(monitors: &[NativeMonitor], point: PhysicalPoint) -> Option<&NativeMonitor> {
    monitors
        .iter()
        .find(|monitor| monitor.work_area.bounds.contains(point))
        .or_else(|| {
            monitors.iter().min_by(|a, b| {
                let distance = |monitor: &NativeMonitor| {
                    let bounds = monitor.work_area.bounds;
                    rect_distance_sq(
                        point.x(),
                        point.y(),
                        bounds.x(),
                        bounds.y(),
                        bounds.max().x(),
                        bounds.max().y(),
                    )
                };
                distance(a).total_cmp(&distance(b))
            })
        })
}

fn matching_display(monitor: &NativeMonitor, displays: &[DisplayCandidate]) -> Option<DisplayId> {
    let bounds = monitor.work_area.bounds;
    let scale = monitor.work_area.desktop_unit_scale.get();
    displays
        .iter()
        .find(|display| u64::from(display.id) == monitor.id)
        .or_else(|| {
            // Match the full monitor rectangle. Logical Win32 display bounds can overlap at
            // different DPIs, even when the corresponding desktop rectangles are disjoint.
            let error = |display: &DisplayCandidate| {
                let b = display.bounds;
                (f64::from(b.origin.x) * scale - bounds.x()).abs()
                    + (f64::from(b.origin.y) * scale - bounds.y()).abs()
                    + (f64::from(b.size.width) * scale - bounds.width()).abs()
                    + (f64::from(b.size.height) * scale - bounds.height()).abs()
            };
            displays.iter().min_by(|a, b| error(a).total_cmp(&error(b)))
        })
        .map(|d| d.id)
}

fn resolve_window_bounds_for_displays(
    rect: PhysicalRect,
    minimum: Size<Pixels>,
    desktop_logical: bool,
    monitors: &[NativeMonitor],
    displays: &[DisplayCandidate],
    primary_display: Option<DisplayId>,
) -> (WindowBounds, Option<DisplayId>) {
    let center = rect_center(rect);
    let monitor = monitor_at(monitors, center);
    let display_id = monitor
        .map_or_else(
            || {
                let center = point(px(center.x() as f32), px(center.y() as f32));
                // With no native data prefer the primary on ambiguous logical bounds.
                displays
                    .iter()
                    .filter(|d| d.bounds.contains(&center))
                    .min_by_key(|d| Some(d.id) != primary_display)
                    .map(|d| d.id)
            },
            |monitor| matching_display(monitor, displays),
        )
        .or(primary_display);

    let (x, y, scale) = if let Some(monitor) = monitor {
        let work = monitor.work_area;
        if desktop_logical {
            // GPUI adds the target NSScreen's origin when it opens a window.
            (rect.x() - work.bounds.x(), rect.y() - work.bounds.y(), 1.0)
        } else {
            let scale = work.desktop_unit_scale.get();
            (rect.x() / scale, rect.y() / scale, scale)
        }
    } else {
        // With no native monitors, programmatic placements are already in GPUI points.
        (rect.x(), rect.y(), 1.0)
    };
    let bounds = Bounds::new(
        point(px(x as f32), px(y as f32)),
        size(
            px((rect.width() / scale) as f32).max(minimum.width),
            px((rect.height() / scale) as f32).max(minimum.height),
        ),
    );
    (WindowBounds::Windowed(bounds), display_id)
}

fn native_monitors() -> Vec<NativeMonitor> {
    #[cfg(feature = "native-multiview")]
    {
        dockspace_os::native_monitors()
    }
    #[cfg(not(feature = "native-multiview"))]
    Vec::new()
}

fn desktop_rect_to_window_bounds(
    rect: PhysicalRect,
    minimum: Size<Pixels>,
    cx: &App,
) -> (WindowBounds, Option<DisplayId>) {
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
        minimum,
        cfg!(target_os = "macos"),
        &native_monitors(),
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
            let (wb, did) = desktop_rect_to_window_bounds(b, size(px(320.0), px(220.0)), cx);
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
    let (window_bounds, display_id) =
        desktop_rect_to_window_bounds(outer_bounds, size(px(240.0), px(160.0)), cx);
    WindowOptions {
        window_bounds: Some(window_bounds),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id,
        ..Default::default()
    }
}

/// Returns the live outer bounds in the same desktop units used to open a pop-out.
pub(crate) fn viewport_bounds(window: &Window) -> Option<PhysicalRect> {
    #[cfg(feature = "native-multiview")]
    if let Some(bounds) = HasWindowHandle::window_handle(window)
        .ok()
        .and_then(dockspace_os::window_outer_bounds)
    {
        return Some(bounds);
    }
    let bounds = window.window_bounds().get_bounds();
    PhysicalRect::new(
        f64::from(bounds.origin.x),
        f64::from(bounds.origin.y),
        f64::from(bounds.size.width),
        f64::from(bounds.size.height),
    )
    .ok()
}

/// Places a logical pop-out relative to the originating display, if known.
pub(crate) fn programmatic_pop_out_bounds(
    logical: LogicalRect,
    window: &Window,
    cx: &App,
) -> Option<PhysicalRect> {
    let monitors = native_monitors();
    let display = window.display(cx);
    let monitor = display.as_ref().and_then(|d| {
        monitors
            .iter()
            .find(|monitor| monitor.id == u64::from(d.id()))
    });
    #[cfg(feature = "native-multiview")]
    let monitor = monitor.or_else(|| {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        monitor_at(
            &monitors,
            rect_center(dockspace_os::window_outer_bounds(handle)?),
        )
    });
    let fallback_origin = display.map_or_else(gpui::Point::default, |d| d.bounds().origin);
    logical_pop_out_rect(logical, monitor, fallback_origin)
}

fn logical_pop_out_rect(
    logical: LogicalRect,
    monitor: Option<&NativeMonitor>,
    fallback_origin: gpui::Point<Pixels>,
) -> Option<PhysicalRect> {
    let (x, y, scale) = monitor.map_or_else(
        || {
            (
                f64::from(fallback_origin.x),
                f64::from(fallback_origin.y),
                1.0,
            )
        },
        |m| {
            let work = m.work_area;
            (
                work.bounds.x(),
                work.bounds.y(),
                work.desktop_unit_scale.get(),
            )
        },
    );
    PhysicalRect::new(
        x + logical.x() * scale,
        y + logical.y() * scale,
        logical.width() * scale,
        logical.height() * scale,
    )
    .ok()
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
    use dockspace::{MonitorWorkArea, ScaleFactor};

    fn primary_id() -> DisplayId {
        DisplayId::new(1)
    }

    fn secondary_id() -> DisplayId {
        DisplayId::new(2)
    }

    fn display(id: DisplayId, x: f32, y: f32, w: f32, h: f32) -> DisplayCandidate {
        DisplayCandidate {
            id,
            bounds: Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
        }
    }

    fn monitor(id: DisplayId, bounds: PhysicalRect, scale: f64, logical: bool) -> NativeMonitor {
        let scale = ScaleFactor::new(scale).unwrap();
        let primary = id == primary_id();
        let work_area = if logical {
            MonitorWorkArea::logical_desktop(bounds, bounds, scale, primary)
        } else {
            MonitorWorkArea::physical(bounds, bounds, scale, primary)
        };
        NativeMonitor {
            id: u64::from(id),
            work_area,
        }
    }

    fn placement(
        rect: PhysicalRect,
        desktop_logical: bool,
        monitors: &[NativeMonitor],
        displays: &[DisplayCandidate],
    ) -> (Bounds<Pixels>, Option<DisplayId>) {
        let (bounds, id) = resolve_window_bounds_for_displays(
            rect,
            size(px(320.0), px(220.0)),
            desktop_logical,
            monitors,
            displays,
            Some(primary_id()),
        );
        let WindowBounds::Windowed(bounds) = bounds else {
            panic!("expected windowed bounds")
        };
        (bounds, id)
    }

    #[test]
    fn windows_mixed_dpi_uses_native_display_identity_or_scaled_geometry() {
        let primary = monitor(
            primary_id(),
            PhysicalRect::new(0.0, 0.0, 1920.0, 1080.0).unwrap(),
            1.0,
            false,
        );
        let mut secondary = monitor(
            secondary_id(),
            PhysicalRect::new(1920.0, 0.0, 3840.0, 2160.0).unwrap(),
            2.0,
            false,
        );
        let left = display(primary_id(), 0.0, 0.0, 1920.0, 1080.0);
        let right = display(secondary_id(), 960.0, 0.0, 1920.0, 1080.0);
        let left_drag = PhysicalRect::new(1100.0, 100.0, 560.0, 420.0).unwrap();
        let right_drag = PhysicalRect::new(2020.0, 200.0, 1120.0, 840.0).unwrap();
        for displays in [[left, right], [right, left]] {
            let (left_bounds, left_id) =
                placement(left_drag, false, &[primary, secondary], &displays);
            assert_eq!(left_id, Some(primary_id()));
            assert_eq!(
                left_bounds,
                display(primary_id(), 1100.0, 100.0, 560.0, 420.0).bounds
            );
            let (right_bounds, right_id) =
                placement(right_drag, false, &[secondary, primary], &displays);
            assert_eq!(right_id, Some(secondary_id()));
            assert_eq!(
                right_bounds,
                display(secondary_id(), 1010.0, 100.0, 560.0, 420.0).bounds
            );
        }
        secondary.id = 99;
        assert_eq!(
            placement(right_drag, false, &[secondary, primary], &[left, right]).1,
            Some(secondary_id())
        );
    }

    #[test]
    fn macos_secondary_displays_get_screen_local_origins() {
        let primary = monitor(
            primary_id(),
            PhysicalRect::new(0.0, 0.0, 1440.0, 900.0).unwrap(),
            2.0,
            true,
        );
        let displays = [
            display(primary_id(), 0.0, 0.0, 1440.0, 900.0),
            display(secondary_id(), 0.0, 0.0, 1440.0, 900.0),
        ];
        for (x, y) in [(1440.0, 0.0), (-1440.0, 0.0), (0.0, -900.0)] {
            let secondary = monitor(
                secondary_id(),
                PhysicalRect::new(x, y, 1440.0, 900.0).unwrap(),
                2.0,
                true,
            );
            let target = PhysicalRect::new(x + 140.0, y + 120.0, 560.0, 420.0).unwrap();
            let (bounds, id) = placement(target, true, &[primary, secondary], &displays);
            assert_eq!(id, Some(secondary_id()));
            assert_eq!(
                bounds,
                display(secondary_id(), 140.0, 120.0, 560.0, 420.0).bounds
            );
        }
    }

    #[test]
    fn windows_2x_programmatic_popout_preserves_logical_size_with_or_without_native_monitors() {
        let monitor = monitor(
            primary_id(),
            PhysicalRect::new(0.0, 0.0, 3840.0, 2160.0).unwrap(),
            2.0,
            false,
        );
        let logical = LogicalRect::new(140.0, 120.0, 560.0, 420.0).unwrap();
        let expected = display(primary_id(), 140.0, 120.0, 560.0, 420.0).bounds;
        let native = logical_pop_out_rect(logical, Some(&monitor), gpui::Point::default()).unwrap();
        assert_eq!(placement(native, false, &[monitor], &[]).0, expected);
        let fallback = logical_pop_out_rect(logical, None, gpui::Point::default()).unwrap();
        assert_eq!(placement(fallback, false, &[], &[]).0, expected);
    }
}
