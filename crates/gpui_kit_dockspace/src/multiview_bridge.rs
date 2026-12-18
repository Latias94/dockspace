//! Multi-window registry and optional `dockspace_os` live tear-off bridge.
//!
//! Native OS window handles are NEVER cached as raw pointers across frames. Instead, this registry
//! stores GPUI window identities and borrows native handles on demand from a live window.

use std::collections::BTreeMap;
#[cfg(feature = "native-multiview")]
use std::sync::Mutex;
#[cfg(feature = "native-multiview")]
use std::time::{Duration, Instant};

#[cfg(feature = "native-multiview")]
use dockspace::{DesktopDragInput, SurfaceId, ViewportSnapshot};
use dockspace::{
    LogicalPoint, LogicalRect, MonitorWorkArea, PhysicalRect, PlacementOptions, ScaleFactor,
    ViewportCoordinateSpace, ViewportPlacement, ViewportWindowState,
};
use gpui::{
    AnyWindowHandle, App, Bounds, DisplayId, FocusHandle, Hitbox, Pixels, Size, Window,
    WindowBackgroundAppearance, WindowBounds, WindowId, WindowKind, WindowOptions, point, px, size,
};
#[cfg(feature = "native-multiview")]
use raw_window_handle::{HasWindowHandle, WindowHandle};

#[cfg(feature = "native-multiview")]
use dockspace_os::{NativeMonitor, NativeWindowKey, NativeWindowState};

use crate::workspace::SurfaceInstance;

#[cfg(not(feature = "native-multiview"))]
#[derive(Clone, Copy)]
struct NativeMonitor {
    id: u64,
    work_area: dockspace::MonitorWorkArea,
}

/// Live window metadata keyed by the exact surface incarnation. Retiring a logical surface
/// leaves its record here until GPUI reports that the corresponding window has closed.
pub(crate) struct SurfaceWindowRecord {
    pub(crate) handle: AnyWindowHandle,
    #[cfg(feature = "native-multiview")]
    native_key: Option<NativeWindowKey>,
    pub(crate) element_bounds: Bounds<Pixels>,
    #[cfg(feature = "native-multiview")]
    scale_factor: f64,
    pub(crate) drop_hitboxes: Vec<Hitbox>,
    pub(crate) focus_scope: Option<FocusHandle>,
    #[cfg(feature = "native-multiview")]
    is_focused: bool,
}

/// Snapshot used by `sample_desktop_drag` to probe windows independently of registration changes.
#[cfg(feature = "native-multiview")]
pub(crate) struct SurfaceWindowSnapshot {
    surface: SurfaceId,
    handle: AnyWindowHandle,
    window_id: WindowId,
    native_key: Option<NativeWindowKey>,
    element_bounds: Bounds<Pixels>,
    scale_factor: f64,
    is_provisional: bool,
    is_focused: bool,
}

#[derive(Default)]
pub(crate) struct SurfaceWindowRegistry {
    pub(crate) windows: BTreeMap<SurfaceInstance, SurfaceWindowRecord>,
}

impl SurfaceWindowRegistry {
    pub(crate) fn register_from_window(
        &mut self,
        instance: SurfaceInstance,
        window: &Window,
    ) -> Option<&mut SurfaceWindowRecord> {
        let handle = window.window_handle();
        let entry = self
            .windows
            .entry(instance)
            .or_insert_with(|| SurfaceWindowRecord {
                handle,
                #[cfg(feature = "native-multiview")]
                native_key: native_window_key(window),
                element_bounds: Bounds::default(),
                #[cfg(feature = "native-multiview")]
                scale_factor: f64::from(window.scale_factor()),
                drop_hitboxes: Vec::new(),
                focus_scope: None,
                #[cfg(feature = "native-multiview")]
                is_focused: window.is_window_active(),
            });
        if entry.handle.window_id() != handle.window_id() {
            return None;
        }
        #[cfg(feature = "native-multiview")]
        {
            entry.scale_factor = f64::from(window.scale_factor());
            entry.is_focused = window.is_window_active();
        }
        Some(entry)
    }

    pub(crate) fn instance_for_window(&self, window_id: WindowId) -> Option<SurfaceInstance> {
        self.windows.iter().find_map(|(&instance, record)| {
            (record.handle.window_id() == window_id).then_some(instance)
        })
    }

    #[cfg(feature = "native-multiview")]
    pub(crate) fn snapshot_for_drag(
        &self,
        mut classify: impl FnMut(SurfaceInstance) -> Option<bool>,
    ) -> Vec<SurfaceWindowSnapshot> {
        self.windows
            .iter()
            .filter_map(|(&instance, record)| {
                Some(SurfaceWindowSnapshot {
                    surface: instance.surface,
                    handle: record.handle,
                    window_id: record.handle.window_id(),
                    native_key: record.native_key,
                    element_bounds: record.element_bounds,
                    scale_factor: record.scale_factor,
                    is_provisional: classify(instance)?,
                    is_focused: record.is_focused,
                })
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

/// Applies a provisional window update. The caller reconciles GPUI bounds after the platform
/// call, since `SetWindowPos` and `setFrame:display:` can call back into a borrowed app.
#[cfg(feature = "native-multiview")]
pub(crate) fn apply_provisional_window(
    window: &Window,
    bounds: PhysicalRect,
    visible: bool,
    passthrough: bool,
    previous: Option<(PhysicalRect, bool, bool)>,
) -> bool {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    match previous {
        Some((_, _, true)) if !passthrough => {
            dockspace_os::set_window_visible(handle, false)
                && dockspace_os::set_hit_test_passthrough(handle, false)
        }
        Some((old_bounds, old_visible, true)) => {
            (old_bounds == bounds
                || dockspace_os::move_window(handle, bounds.min(), Some(bounds.size())))
                && (old_visible == visible || dockspace_os::set_window_visible(handle, visible))
        }
        _ if passthrough => {
            dockspace_os::configure_provisional_window(handle, bounds.min(), bounds.size(), visible)
        }
        _ => true,
    }
}

/// Applies restored bounds first, then the desired live presentation.
pub(crate) fn apply_window_placement(
    window: &mut Window,
    placement: Option<ViewportPlacement>,
    minimized: bool,
    update_bounds: bool,
    cx: &App,
) {
    let min_size = size(px(320.0), px(220.0));
    let maximize = placement.is_some_and(|p| p.state == ViewportWindowState::Maximized);
    #[cfg(feature = "native-multiview")]
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let Some(current) = dockspace_os::window_placement_snapshot(handle)
    {
        let desktop_logical = dockspace_os::capabilities().desktop_coordinates_are_logical;
        let rect = placement
            .filter(|_| update_bounds)
            .map(|placement| {
                convert_placement_to_desktop_rect(
                    placement,
                    desktop_logical,
                    &native_monitors(),
                    min_size,
                )
                .0
            })
            .filter(|rect| current.normal_bounds != Some(*rect));
        let target = if minimized {
            NativeWindowState::Minimized
        } else if maximize {
            NativeWindowState::Maximized
        } else {
            NativeWindowState::Normal
        };
        let mut state = current.state;
        let moved = rect.is_none_or(|rect| {
            if state != NativeWindowState::Normal {
                if !dockspace_os::set_window_state(handle, NativeWindowState::Normal) {
                    return false;
                }
                state = NativeWindowState::Normal;
            }
            dockspace_os::move_window(handle, rect.min(), Some(rect.size()))
        });
        if moved && (state == target || dockspace_os::set_window_state(handle, target)) {
            return;
        }
    }
    let can_change_state = !cx.background_executor().is_test();
    if can_change_state && cfg!(target_os = "macos") && window.is_maximized() && !maximize {
        window.zoom_window();
    }
    if update_bounds && let Some(placement) = placement {
        let (window_bounds, _) = desktop_placement_to_window_bounds(placement, min_size, None, cx);
        window.resize(window_bounds.get_bounds().size);
    }
    if can_change_state {
        if minimized {
            window.minimize_window();
        } else if maximize && !window.is_maximized() {
            window.zoom_window();
        }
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
        let geometry = |handle: WindowHandle<'_>| {
            if let Some(sample) = dockspace_os::window_geometry(handle) {
                return Some((sample.outer_bounds, sample.client_origin, Some(sample.key)));
            }
            // Keep the outer-origin fallback for platforms without client geometry.
            let outer = dockspace_os::window_outer_bounds(handle)?;
            Some((
                outer,
                dockspace_os::window_client_origin(handle).unwrap_or(outer.min()),
                rec.native_key,
            ))
        };
        let probed = if rec.window_id == current_window_id {
            geometry(current_handle)
        } else {
            with_live_window_handle(rec.handle, cx, geometry).flatten()
        };
        let Some((outer_bounds, client_origin, key)) = probed else {
            continue;
        };
        let elem_w = f64::from(rec.element_bounds.size.width).max(1.0);
        let elem_h = f64::from(rec.element_bounds.size.height).max(1.0);
        let elem_x = f64::from(rec.element_bounds.origin.x);
        let elem_y = f64::from(rec.element_bounds.origin.y);
        let scale = ScaleFactor::new(rec.scale_factor).ok()?;
        let desktop_unit_scale = if caps.desktop_coordinates_are_logical {
            ScaleFactor::ONE
        } else {
            scale
        };
        let viewport = ViewportSnapshot::from_client_origin_and_element(
            rec.surface,
            outer_bounds,
            client_origin,
            LogicalRect::new(elem_x, elem_y, elem_w, elem_h).ok()?,
            None,
            scale,
            desktop_unit_scale,
            rec.is_focused,
        )
        .ok()?;
        if top_key.is_some() && key == top_key {
            matched_own_window = true;
            if viewport.contains_desktop_point(cursor) {
                hovered_surface = Some(rec.surface);
                hovered_local_pos = viewport.desktop_to_local(cursor).ok();
            }
        }
        viewports.push(viewport);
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

/// GPUI display identity and logical desktop bounds.
#[derive(Clone, Copy, Debug)]
struct DisplayCandidate {
    id: DisplayId,
    bounds: Bounds<Pixels>,
}

// Live rectangles already use the current desktop units. Probe in that same
// space to recover the backing scale before recording placement metadata.
fn monitor_for_rect(monitors: &[NativeMonitor], rect: PhysicalRect) -> Option<&NativeMonitor> {
    let space = monitors.first()?.work_area.coordinate_space;
    let probe = ViewportPlacement::new(rect, space, 1.0, ViewportWindowState::Normal).ok()?;
    convert_placement_to_desktop_rect(
        probe,
        space == ViewportCoordinateSpace::Logical,
        monitors,
        size(px(1.), px(1.)),
    )
    .1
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

fn convert_placement_to_desktop_rect(
    placement: ViewportPlacement,
    desktop_logical: bool,
    monitors: &[NativeMonitor],
    minimum: Size<Pixels>,
) -> (PhysicalRect, Option<&NativeMonitor>) {
    let space = if desktop_logical {
        ViewportCoordinateSpace::Logical
    } else {
        ViewportCoordinateSpace::Physical
    };
    let options = PlacementOptions::new(space)
        .with_min_size(f64::from(minimum.width), f64::from(minimum.height));
    let areas: Vec<_> = monitors.iter().map(|m| m.work_area).collect();
    match placement.resolve_for_monitors(&areas, options) {
        Ok(resolved) => (
            resolved.bounds,
            resolved.monitor_index.map(|i| &monitors[i]),
        ),
        Err(_) => (placement.bounds, None),
    }
}

fn resolve_window_placement_for_displays(
    placement: ViewportPlacement,
    minimum: Size<Pixels>,
    desktop_logical: bool,
    monitors: &[NativeMonitor],
    displays: &[DisplayCandidate],
    primary_display: Option<DisplayId>,
    origin_display: Option<DisplayId>,
) -> (WindowBounds, Option<DisplayId>) {
    // GPUI can report identical zero-origin bounds for multiple macOS displays.
    // Resolve ties in favor of the originating window, then the primary display.
    let mut fallback = Vec::new();
    if monitors.is_empty() {
        for display in displays {
            let b = display.bounds;
            if let Ok(area) = PhysicalRect::new(
                f64::from(b.origin.x),
                f64::from(b.origin.y),
                f64::from(b.size.width).max(1.0),
                f64::from(b.size.height).max(1.0),
            ) {
                fallback.push(NativeMonitor {
                    id: u64::from(display.id),
                    work_area: MonitorWorkArea::logical_desktop(
                        area,
                        area,
                        ScaleFactor::ONE,
                        Some(display.id) == primary_display,
                    ),
                });
            }
        }
        fallback.sort_by_key(|m| {
            (
                Some(m.id) != origin_display.map(u64::from),
                !m.work_area.is_primary,
            )
        });
    }
    let (rect, monitor) = convert_placement_to_desktop_rect(
        placement,
        desktop_logical || monitors.is_empty(),
        if monitors.is_empty() {
            &fallback
        } else {
            monitors
        },
        minimum,
    );
    let display_id = monitor
        .and_then(|m| matching_display(m, displays))
        .or(primary_display);
    let scale = monitor.map_or(1.0, |m| m.work_area.desktop_unit_scale.get());
    let (x, y) = if desktop_logical && let Some(monitor) = monitor {
        // GPUI adds the target NSScreen's origin when it opens a window.
        (
            rect.x() - monitor.work_area.bounds.x(),
            rect.y() - monitor.work_area.bounds.y(),
        )
    } else {
        (rect.x() / scale, rect.y() / scale)
    };
    let bounds = Bounds::new(
        point(px(x as f32), px(y as f32)),
        size(
            px((rect.width() / scale) as f32),
            px((rect.height() / scale) as f32),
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
    let scale = monitor_for_rect(monitors, rect).map_or(1.0, |m| m.work_area.scale_factor.get());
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
        None,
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
    origin_display: Option<DisplayId>,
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
        origin_display,
    )
}

/// Builds standard GPUI [`WindowOptions`] for a real decorated/resizable pop-out surface.
#[must_use]
pub(crate) fn pop_out_window_options(
    placement: Option<ViewportPlacement>,
    origin_display: Option<DisplayId>,
    title: Option<&str>,
    cx: &App,
) -> WindowOptions {
    let (window_bounds, display_id) = match placement {
        Some(p) => {
            let (wb, did) = desktop_placement_to_window_bounds(
                p,
                size(px(320.0), px(220.0)),
                origin_display,
                cx,
            );
            (Some(wb), did)
        }
        None => (
            None,
            origin_display.or_else(|| cx.primary_display().map(|d| d.id())),
        ),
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
    let scale =
        monitor_for_rect(&monitors, outer_bounds).map_or(1.0, |m| m.work_area.scale_factor.get());
    let placement = ViewportPlacement {
        bounds: outer_bounds,
        coordinate_space: space,
        scale_factor: scale,
        state: ViewportWindowState::Normal,
    };
    let (window_bounds, display_id) =
        desktop_placement_to_window_bounds(placement, size(px(240.0), px(160.0)), None, cx);
    WindowOptions {
        window_bounds: Some(window_bounds),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Transparent,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id,
        ..Default::default()
    }
}

/// Reads the durable placement, preserving restored geometry that the platform cannot report
/// while maximized and excluding the transient minimized state from persistence.
pub(crate) struct ObservedViewportPlacement {
    pub(crate) placement: Option<ViewportPlacement>,
    pub(crate) minimized: Option<bool>,
}

pub(crate) fn viewport_placement(
    window: &Window,
    previous: Option<ViewportPlacement>,
) -> ObservedViewportPlacement {
    let scale_factor = f64::from(window.scale_factor()).max(0.25);
    #[cfg(feature = "native-multiview")]
    if let Some(native) = HasWindowHandle::window_handle(window)
        .ok()
        .and_then(dockspace_os::window_placement_snapshot)
    {
        let state = match native.state {
            NativeWindowState::Maximized => ViewportWindowState::Maximized,
            NativeWindowState::Normal => ViewportWindowState::Normal,
            NativeWindowState::Minimized => {
                previous.map_or(ViewportWindowState::Normal, |p| p.state)
            }
        };
        let placement = native.normal_bounds.map_or_else(
            || previous.map(|p| ViewportPlacement { state, ..p }),
            |bounds| {
                Some(ViewportPlacement {
                    bounds,
                    coordinate_space: if native.desktop_coordinates_are_logical {
                        ViewportCoordinateSpace::Logical
                    } else {
                        ViewportCoordinateSpace::Physical
                    },
                    scale_factor,
                    state,
                })
            },
        );
        return ObservedViewportPlacement {
            placement,
            minimized: Some(native.state == NativeWindowState::Minimized),
        };
    }
    if !window.visibility().is_visible() {
        return ObservedViewportPlacement {
            placement: previous,
            minimized: None,
        };
    }
    let wb = window.window_bounds();
    let state = match wb {
        WindowBounds::Windowed(_) if !window.is_maximized() => ViewportWindowState::Normal,
        _ => ViewportWindowState::Maximized,
    };
    if state == ViewportWindowState::Maximized
        && let Some(previous) = previous
    {
        return ObservedViewportPlacement {
            placement: Some(ViewportPlacement { state, ..previous }),
            minimized: Some(false),
        };
    }
    let bounds = wb.get_bounds();
    let rect = PhysicalRect::new(
        f64::from(bounds.origin.x),
        f64::from(bounds.origin.y),
        f64::from(bounds.size.width),
        f64::from(bounds.size.height),
    )
    .ok();
    let placement = rect.map(|bounds| ViewportPlacement {
        bounds,
        coordinate_space: ViewportCoordinateSpace::Logical,
        scale_factor,
        state,
    });
    ObservedViewportPlacement {
        placement,
        minimized: Some(false),
    }
}

/// Places a logical pop-out relative to the originating display with full DPI & coordinate-space metadata.
pub(crate) fn programmatic_pop_out_placement(
    logical: LogicalRect,
    window: &Window,
    cx: &App,
) -> (Option<ViewportPlacement>, Option<DisplayId>) {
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
        monitor_for_rect(&monitors, dockspace_os::window_outer_bounds(handle)?)
    });
    let fallback_origin = display
        .as_ref()
        .map_or_else(gpui::Point::default, |d| d.bounds().origin);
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
    let placement =
        logical_pop_out_rect(logical, monitor, fallback_origin).map(|bounds| ViewportPlacement {
            bounds,
            coordinate_space,
            scale_factor,
            state: ViewportWindowState::Normal,
        });
    (placement, display.map(|d| d.id()))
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
    fn seam_belongs_to_next_monitor_and_minimum_stays_inside_its_work_area() {
        let left = monitor(
            primary_id(),
            PhysicalRect::new(0., 0., 800., 600.).unwrap(),
            1.,
            false,
        );
        let right = monitor(
            secondary_id(),
            PhysicalRect::new(800., 0., 500., 300.).unwrap(),
            2.,
            false,
        );
        let displays = [
            display(primary_id(), 0., 0., 800., 600.),
            display(secondary_id(), 400., 0., 250., 150.),
        ];
        let saved = ViewportPlacement::physical(PhysicalRect::new(750., 50., 100., 100.).unwrap());
        let (bounds, id) = resolve_window_placement_for_displays(
            saved,
            size(px(320.), px(220.)),
            false,
            &[left, right],
            &displays,
            Some(primary_id()),
            None,
        );
        assert_eq!(id, Some(secondary_id()));
        assert_eq!(bounds.get_bounds(), displays[1].bounds);
    }

    #[test]
    fn fallback_display_preserves_saved_logical_size_and_clamps_to_reachable_bounds() {
        let saved = ViewportPlacement::new(
            PhysicalRect::new(4000., 120., 960., 600.).unwrap(),
            ViewportCoordinateSpace::Physical,
            2.,
            ViewportWindowState::Normal,
        )
        .unwrap();
        let primary = display(primary_id(), 0., 0., 800., 600.);
        let (bounds, id) = resolve_window_placement_for_displays(
            saved,
            size(px(320.), px(220.)),
            false,
            &[],
            &[primary],
            Some(primary_id()),
            None,
        );
        assert_eq!(id, Some(primary_id()));
        assert_eq!(
            bounds.get_bounds(),
            display(primary_id(), 320., 60., 480., 300.).bounds
        );
    }

    #[test]
    fn macos_pop_out_prefers_the_origin_when_logical_displays_overlap() {
        let displays = [primary_id(), secondary_id()].map(|id| display(id, 0., 0., 1440., 900.));
        let placement = ViewportPlacement::new(
            PhysicalRect::new(140., 120., 560., 420.).unwrap(),
            ViewportCoordinateSpace::Logical,
            2.,
            ViewportWindowState::Normal,
        )
        .unwrap();
        for (origin, expected) in [
            (Some(secondary_id()), secondary_id()),
            (None, primary_id()),
            (Some(DisplayId::new(3)), primary_id()),
        ] {
            let (bounds, id) = resolve_window_placement_for_displays(
                placement,
                size(px(320.), px(220.)),
                true,
                &[],
                &displays,
                Some(primary_id()),
                origin,
            );
            assert_eq!(id, Some(expected));
            assert_eq!(
                bounds.get_bounds(),
                display(expected, 140., 120., 560., 420.).bounds
            );
        }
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
                None,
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
            None,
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
            None,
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
