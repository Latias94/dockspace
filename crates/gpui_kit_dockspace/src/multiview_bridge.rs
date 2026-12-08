//! Zero-fork multi-window registry and optional `dockspace_os` live tear-off bridge.
//!
//! Native OS window handles are NEVER cached as raw pointers across frames. Instead, this registry
//! stores GPUI's [`AnyWindowHandle`] + [`WindowId`] and borrows a lifetime-bound
//! [`raw_window_handle::WindowHandle`] on demand inside a live `AnyWindowHandle::update` call.

use std::collections::BTreeMap;
#[cfg(feature = "native-multiview")]
use std::sync::Mutex;
#[cfg(feature = "native-multiview")]
use std::time::{Duration, Instant};

#[cfg(feature = "native-multiview")]
use dockspace::{DesktopDragInput, MonitorWorkArea, PhysicalSize, ScaleFactor, ViewportSnapshot};
use dockspace::{
    LogicalPoint, LogicalRect, PhysicalPoint, PhysicalRect, SurfaceId, ViewportCoordinateSpace,
    ViewportPlacement, ViewportWindowState,
};
use gpui::{
    AnyWindowHandle, App, Bounds, DisplayId, Hitbox, Pixels, Size, WeakEntity, Window,
    WindowBounds, WindowId, WindowKind, WindowOptions, point, px, size,
};
#[cfg(feature = "native-multiview")]
use raw_window_handle::{HasWindowHandle, WindowHandle};

#[cfg(feature = "native-multiview")]
use dockspace_os::{NativeMonitor, NativeWindowKey, NativeWindowState};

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
    /// Most recent durable placement applied programmatically to this live window (e.g. via
    /// `UpdateSurfacePlacement` or `MoveSurface`).
    pub(crate) last_applied_placement: Option<ViewportPlacement>,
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
                last_applied_placement: None,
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
                last_applied_placement: None,
            },
        );
    }

    pub(crate) fn set_last_applied_placement(
        &mut self,
        surface: SurfaceId,
        placement: ViewportPlacement,
    ) {
        if let Some(rec) = self.windows.get_mut(&surface) {
            rec.last_applied_placement = Some(placement);
        }
    }

    /// Removes and returns handles for all tracked non-primary (pop-out & provisional) windows.
    pub(crate) fn drain_non_primary_handles(&mut self, primary: SurfaceId) -> Vec<AnyWindowHandle> {
        let keys: Vec<SurfaceId> = self
            .windows
            .keys()
            .copied()
            .filter(|&surface| surface != primary)
            .collect();
        keys.into_iter()
            .filter_map(|surface| self.windows.remove(&surface).map(|r| r.handle))
            .collect()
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

/// Short-lived cache of monitor work areas during high-frequency live drags (avoiding 1000 Hz
/// synchronous X11 `RandR` / Win32 `EnumDisplayMonitors` / `NSScreen` round-trips per pointer move).
#[cfg(feature = "native-multiview")]
const MONITOR_CACHE_TTL: Duration = Duration::from_millis(250);

#[cfg(feature = "native-multiview")]
static DRAG_MONITOR_CACHE: Mutex<Option<(Instant, Vec<MonitorWorkArea>)>> = Mutex::new(None);

/// Invalidates the drag-session monitor work-area cache so monitor hotplug between drags is
/// observed immediately on the next drag start.
pub(crate) fn invalidate_monitor_cache() {
    #[cfg(feature = "native-multiview")]
    if let Ok(mut guard) = DRAG_MONITOR_CACHE.lock() {
        *guard = None;
    }
}

#[cfg(feature = "native-multiview")]
fn cached_monitor_work_areas() -> Vec<MonitorWorkArea> {
    let now = Instant::now();
    if let Ok(guard) = DRAG_MONITOR_CACHE.lock()
        && let Some((fetched_at, monitors)) = guard.as_ref()
        && now.duration_since(*fetched_at) < MONITOR_CACHE_TTL
    {
        return monitors.clone();
    }
    let fresh = dockspace_os::monitor_work_areas();
    if let Ok(mut guard) = DRAG_MONITOR_CACHE.lock() {
        *guard = Some((now, fresh.clone()));
    }
    fresh
}

/// Applies click-through, topmost/Spaces elevation, and positioning to a live provisional tear-off
/// window during first render.
#[cfg(feature = "native-multiview")]
pub(crate) fn configure_provisional_window(
    window: &Window,
    outer_bounds: PhysicalRect,
    visible: bool,
) -> bool {
    HasWindowHandle::window_handle(window).is_ok_and(|wh| {
        dockspace_os::configure_provisional_window(
            wh,
            outer_bounds.min(),
            outer_bounds.size(),
            visible,
        )
    })
}

/// Moves a live OS window in desktop coordinates.
#[cfg(feature = "native-multiview")]
pub(crate) fn move_window(window: &Window, outer_bounds: PhysicalRect) {
    if let Ok(wh) = HasWindowHandle::window_handle(window) {
        let _ = dockspace_os::move_window(wh, outer_bounds.min(), Some(outer_bounds.size()));
    }
}

/// Applies a cross-platform DPI-aware [`ViewportPlacement`] to an already-open durable OS window,
/// clamping off-screen coordinates onto the nearest connected monitor's work area.
pub(crate) fn apply_window_placement(window: &mut Window, placement: ViewportPlacement, cx: &App) {
    let min_size = size(px(320.0), px(220.0));
    let monitors = native_monitors();
    #[cfg(feature = "native-multiview")]
    {
        let desktop_logical = dockspace_os::capabilities().desktop_coordinates_are_logical;
        let (target_rect, _) =
            convert_placement_to_desktop_rect(placement, desktop_logical, &monitors, min_size);
        if let Ok(wh) = HasWindowHandle::window_handle(window)
            && dockspace_os::move_window(wh, target_rect.min(), Some(target_rect.size()))
        {
            return;
        }
    }
    let displays: Vec<DisplayCandidate> = cx
        .displays()
        .into_iter()
        .map(|d| DisplayCandidate {
            id: d.id(),
            bounds: d.bounds(),
        })
        .collect();
    let primary_display = cx.primary_display().map(|d| d.id());
    let (wb, _) = resolve_window_placement_for_displays(
        placement,
        min_size,
        cfg!(target_os = "macos"),
        &monitors,
        &displays,
        primary_display,
    );
    window.resize(wb.get_bounds().size);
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
    let monitors = cached_monitor_work_areas();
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

fn clamp_rect_to_work_area(
    rect: PhysicalRect,
    work_area: PhysicalRect,
    min_w: f64,
    min_h: f64,
) -> PhysicalRect {
    let max_w = work_area.width().max(1.0);
    let max_h = work_area.height().max(1.0);
    let w = rect.width().max(min_w).min(max_w);
    let h = rect.height().max(min_h).min(max_h);
    let max_x = (work_area.max().x() - w).max(work_area.x());
    let max_y = (work_area.max().y() - h).max(work_area.y());
    let x = rect.x().clamp(work_area.x(), max_x);
    let y = rect.y().clamp(work_area.y(), max_y);
    PhysicalRect::new(x, y, w, h).unwrap_or(work_area)
}

fn convert_placement_to_desktop_rect(
    placement: ViewportPlacement,
    desktop_logical: bool,
    monitors: &[NativeMonitor],
    minimum: Size<Pixels>,
) -> (PhysicalRect, Option<&NativeMonitor>) {
    let saved_logical = placement.coordinate_space == ViewportCoordinateSpace::Logical;
    let saved_unit_scale = if saved_logical {
        1.0
    } else {
        placement.scale_factor.max(0.25)
    };
    let same_space = saved_logical == desktop_logical;

    let probe_rect = if same_space {
        placement.bounds
    } else {
        let primary_unit = monitors
            .iter()
            .find(|m| m.work_area.is_primary)
            .or_else(|| monitors.first())
            .map_or(1.0, |m| m.work_area.desktop_unit_scale.get());
        let ratio = primary_unit / saved_unit_scale;
        PhysicalRect::new(
            placement.bounds.x() * ratio,
            placement.bounds.y() * ratio,
            placement.bounds.width() * ratio,
            placement.bounds.height() * ratio,
        )
        .unwrap_or(placement.bounds)
    };

    let monitor = monitor_at(monitors, rect_center(probe_rect));
    let Some(monitor) = monitor else {
        return (probe_rect, None);
    };

    let target_unit_scale = monitor.work_area.desktop_unit_scale.get();
    let logical_w = placement.bounds.width() / saved_unit_scale;
    let logical_h = placement.bounds.height() / saved_unit_scale;
    let target_w = logical_w * target_unit_scale;
    let target_h = logical_h * target_unit_scale;

    let (target_x, target_y) = if same_space {
        (placement.bounds.x(), placement.bounds.y())
    } else {
        let ratio = target_unit_scale / saved_unit_scale;
        (placement.bounds.x() * ratio, placement.bounds.y() * ratio)
    };
    let unclipped = PhysicalRect::new(target_x, target_y, target_w, target_h).unwrap_or(probe_rect);
    let clamped = clamp_rect_to_work_area(
        unclipped,
        monitor.work_area.work_area,
        f64::from(minimum.width) * target_unit_scale,
        f64::from(minimum.height) * target_unit_scale,
    );
    (clamped, Some(monitor))
}

fn resolve_window_placement_for_displays(
    placement: ViewportPlacement,
    minimum: Size<Pixels>,
    desktop_logical: bool,
    monitors: &[NativeMonitor],
    displays: &[DisplayCandidate],
    primary_display: Option<DisplayId>,
) -> (WindowBounds, Option<DisplayId>) {
    let (clamped_rect, monitor) =
        convert_placement_to_desktop_rect(placement, desktop_logical, monitors, minimum);
    let center = rect_center(clamped_rect);
    let display_id = monitor
        .map_or_else(
            || {
                let center_pt = point(px(center.x() as f32), px(center.y() as f32));
                // With no native data prefer the primary on ambiguous logical bounds.
                displays
                    .iter()
                    .filter(|d| d.bounds.contains(&center_pt))
                    .min_by_key(|d| Some(d.id) != primary_display)
                    .map(|d| d.id)
            },
            |monitor| matching_display(monitor, displays),
        )
        .or(primary_display);

    let (x, y, w, h) = if let Some(monitor) = monitor {
        let work = monitor.work_area;
        if desktop_logical {
            // GPUI adds the target NSScreen's origin when it opens a window.
            (
                clamped_rect.x() - work.bounds.x(),
                clamped_rect.y() - work.bounds.y(),
                clamped_rect.width(),
                clamped_rect.height(),
            )
        } else {
            let scale = work.desktop_unit_scale.get();
            (
                clamped_rect.x() / scale,
                clamped_rect.y() / scale,
                clamped_rect.width() / scale,
                clamped_rect.height() / scale,
            )
        }
    } else if let Some(display) = display_id.and_then(|id| displays.iter().find(|d| d.id == id)) {
        // Without native monitor info, still clamp into the matched GPUI display bounds so
        // restored off-screen windows never open unreachable.
        let db = display.bounds;
        if let Ok(area) = PhysicalRect::new(
            f64::from(db.origin.x),
            f64::from(db.origin.y),
            f64::from(db.size.width).max(1.0),
            f64::from(db.size.height).max(1.0),
        ) {
            let clamped = clamp_rect_to_work_area(
                clamped_rect,
                area,
                f64::from(minimum.width),
                f64::from(minimum.height),
            );
            (clamped.x(), clamped.y(), clamped.width(), clamped.height())
        } else {
            (
                clamped_rect.x(),
                clamped_rect.y(),
                clamped_rect.width(),
                clamped_rect.height(),
            )
        }
    } else {
        (
            clamped_rect.x(),
            clamped_rect.y(),
            clamped_rect.width(),
            clamped_rect.height(),
        )
    };
    let bounds = Bounds::new(
        point(px(x as f32), px(y as f32)),
        size(
            px(w as f32).max(minimum.width),
            px(h as f32).max(minimum.height),
        ),
    );
    let window_bounds = match placement.state {
        ViewportWindowState::Normal => WindowBounds::Windowed(bounds),
        ViewportWindowState::Maximized => WindowBounds::Maximized(bounds),
    };
    (window_bounds, display_id)
}

#[cfg(test)]
fn resolve_window_bounds_for_displays(
    rect: PhysicalRect,
    minimum: Size<Pixels>,
    desktop_logical: bool,
    monitors: &[NativeMonitor],
    displays: &[DisplayCandidate],
    primary_display: Option<DisplayId>,
) -> (WindowBounds, Option<DisplayId>) {
    let space = if desktop_logical {
        ViewportCoordinateSpace::Logical
    } else {
        ViewportCoordinateSpace::Physical
    };
    let scale =
        monitor_at(monitors, rect_center(rect)).map_or(1.0, |m| m.work_area.scale_factor.get());
    resolve_window_placement_for_displays(
        ViewportPlacement {
            bounds: rect,
            coordinate_space: space,
            scale_factor: scale,
            state: ViewportWindowState::Normal,
        },
        minimum,
        desktop_logical,
        monitors,
        displays,
        primary_display,
    )
}

fn native_monitors() -> Vec<NativeMonitor> {
    #[cfg(feature = "native-multiview")]
    {
        dockspace_os::native_monitors()
    }
    #[cfg(not(feature = "native-multiview"))]
    Vec::new()
}

fn desktop_placement_to_window_bounds(
    placement: ViewportPlacement,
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

    resolve_window_placement_for_displays(
        placement,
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
    placement: Option<ViewportPlacement>,
    title: Option<&str>,
    cx: &App,
) -> WindowOptions {
    let (window_bounds, display_id) = match placement {
        Some(p) => {
            let (wb, did) = desktop_placement_to_window_bounds(p, size(px(320.0), px(220.0)), cx);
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
    let space = if cfg!(target_os = "macos") {
        ViewportCoordinateSpace::Logical
    } else {
        ViewportCoordinateSpace::Physical
    };
    let monitors = native_monitors();
    let scale = monitor_at(&monitors, rect_center(outer_bounds))
        .map_or(1.0, |m| m.work_area.scale_factor.get());
    let placement = ViewportPlacement {
        bounds: outer_bounds,
        coordinate_space: space,
        scale_factor: scale,
        state: ViewportWindowState::Normal,
    };
    let (window_bounds, display_id) =
        desktop_placement_to_window_bounds(placement, size(px(240.0), px(160.0)), cx);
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

/// Returns the live durable [`ViewportPlacement`] of `window`, or `None` when the window is
/// currently minimized/iconified (so minimized coordinates are never persisted).
pub(crate) fn viewport_placement(window: &Window) -> Option<ViewportPlacement> {
    let scale_factor = f64::from(window.scale_factor()).max(0.25);
    #[cfg(feature = "native-multiview")]
    if let Some(native) = HasWindowHandle::window_handle(window)
        .ok()
        .and_then(dockspace_os::window_placement)
    {
        if native.state == NativeWindowState::Minimized {
            return None;
        }
        let coordinate_space = if native.desktop_coordinates_are_logical {
            ViewportCoordinateSpace::Logical
        } else {
            ViewportCoordinateSpace::Physical
        };
        let state = match native.state {
            NativeWindowState::Maximized => ViewportWindowState::Maximized,
            NativeWindowState::Normal | NativeWindowState::Minimized => ViewportWindowState::Normal,
        };
        return Some(ViewportPlacement {
            bounds: native.normal_bounds,
            coordinate_space,
            scale_factor,
            state,
        });
    }
    let wb = window.window_bounds();
    let state = match wb {
        WindowBounds::Windowed(_) => ViewportWindowState::Normal,
        WindowBounds::Maximized(_) | WindowBounds::Fullscreen(_) => ViewportWindowState::Maximized,
    };
    let bounds = wb.get_bounds();
    let rect = PhysicalRect::new(
        f64::from(bounds.origin.x),
        f64::from(bounds.origin.y),
        f64::from(bounds.size.width),
        f64::from(bounds.size.height),
    )
    .ok()?;
    let coordinate_space = if cfg!(target_os = "macos") {
        ViewportCoordinateSpace::Logical
    } else {
        ViewportCoordinateSpace::Physical
    };
    Some(ViewportPlacement {
        bounds: rect,
        coordinate_space,
        scale_factor,
        state,
    })
}

/// Places a logical pop-out relative to the originating display with full DPI & coordinate-space metadata.
pub(crate) fn programmatic_pop_out_placement(
    logical: LogicalRect,
    window: &Window,
    cx: &App,
) -> Option<ViewportPlacement> {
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
    let rect = logical_pop_out_rect(logical, monitor, fallback_origin)?;
    let (coordinate_space, scale_factor) = monitor.map_or_else(
        || {
            // Without native monitor info, `logical_pop_out_rect` computes bounds directly in GPUI
            // logical points (`scale = 1.0`), so record `Logical` coordinate space accurately.
            (
                ViewportCoordinateSpace::Logical,
                f64::from(window.scale_factor()).max(0.25),
            )
        },
        |m| {
            let is_logical = cfg!(target_os = "macos")
                || ((m.work_area.desktop_unit_scale.get() - 1.0).abs() < 1e-6
                    && (m.work_area.scale_factor.get() - 1.0).abs() > 1e-6);
            let space = if is_logical {
                ViewportCoordinateSpace::Logical
            } else {
                ViewportCoordinateSpace::Physical
            };
            (space, m.work_area.scale_factor.get())
        },
    );
    Some(ViewportPlacement {
        bounds: rect,
        coordinate_space,
        scale_factor,
        state: ViewportWindowState::Normal,
    })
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

    #[test]
    fn disconnected_monitor_offscreen_saved_placement_clamps_into_active_work_area() {
        let primary = NativeMonitor {
            id: u64::from(primary_id()),
            work_area: MonitorWorkArea::physical(
                PhysicalRect::new(0.0, 0.0, 1920.0, 1040.0).unwrap(),
                PhysicalRect::new(0.0, 0.0, 1920.0, 1080.0).unwrap(),
                ScaleFactor::new(1.0).unwrap(),
                true,
            ),
        };
        let displays = [display(primary_id(), 0.0, 0.0, 1920.0, 1080.0)];

        // Saved on a disconnected right monitor (+2500) and a disconnected left monitor (-1800).
        for (saved_x, expected_x) in [(2500.0, 1360.0), (-1800.0, 0.0)] {
            let saved = ViewportPlacement::physical(
                PhysicalRect::new(saved_x, 120.0, 560.0, 420.0).unwrap(),
            );
            let (wb, did) = resolve_window_placement_for_displays(
                saved,
                size(px(320.0), px(220.0)),
                false,
                &[primary],
                &displays,
                Some(primary_id()),
            );
            assert_eq!(did, Some(primary_id()));
            let WindowBounds::Windowed(bounds) = wb else {
                panic!("expected windowed bounds");
            };
            assert_eq!(f32::from(bounds.origin.x), expected_x);
            assert_eq!(f32::from(bounds.origin.y), 120.0);
            assert_eq!(f32::from(bounds.size.width), 560.0);
            assert_eq!(f32::from(bounds.size.height), 420.0);
        }
    }

    #[test]
    fn cross_os_and_dpi_change_placement_preserves_logical_size_and_maximized_state() {
        // Saved on macOS Retina (logical 600x400, scale 2.0, Maximized) -> restored on Windows 2x (3840x2160 physical).
        let win_2x = monitor(
            primary_id(),
            PhysicalRect::new(0.0, 0.0, 3840.0, 2160.0).unwrap(),
            2.0,
            false,
        );
        let win_displays = [display(primary_id(), 0.0, 0.0, 1920.0, 1080.0)];
        let mac_saved = ViewportPlacement::new(
            PhysicalRect::new(120.0, 80.0, 600.0, 400.0).unwrap(),
            ViewportCoordinateSpace::Logical,
            2.0,
            ViewportWindowState::Maximized,
        )
        .unwrap();
        let (wb, _) = resolve_window_placement_for_displays(
            mac_saved,
            size(px(320.0), px(220.0)),
            false,
            &[win_2x],
            &win_displays,
            Some(primary_id()),
        );
        let WindowBounds::Maximized(bounds) = wb else {
            panic!("expected maximized bounds");
        };
        assert_eq!(f32::from(bounds.origin.x), 120.0);
        assert_eq!(f32::from(bounds.origin.y), 80.0);
        assert_eq!(f32::from(bounds.size.width), 600.0);
        assert_eq!(f32::from(bounds.size.height), 400.0);

        // Saved on Windows 2x (physical 1200x800, scale 2.0) -> restored on macOS Logical (1440x900).
        let mac_2x = monitor(
            primary_id(),
            PhysicalRect::new(0.0, 0.0, 1440.0, 900.0).unwrap(),
            2.0,
            true,
        );
        let mac_displays = [display(primary_id(), 0.0, 0.0, 1440.0, 900.0)];
        let win_saved = ViewportPlacement::new(
            PhysicalRect::new(240.0, 160.0, 1200.0, 800.0).unwrap(),
            ViewportCoordinateSpace::Physical,
            2.0,
            ViewportWindowState::Normal,
        )
        .unwrap();
        let (wb2, _) = resolve_window_placement_for_displays(
            win_saved,
            size(px(320.0), px(220.0)),
            true,
            &[mac_2x],
            &mac_displays,
            Some(primary_id()),
        );
        let WindowBounds::Windowed(bounds2) = wb2 else {
            panic!("expected windowed bounds");
        };
        assert_eq!(f32::from(bounds2.origin.x), 120.0);
        assert_eq!(f32::from(bounds2.origin.y), 80.0);
        assert_eq!(f32::from(bounds2.size.width), 600.0);
        assert_eq!(f32::from(bounds2.size.height), 400.0);
    }
}
