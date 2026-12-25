//! Multi-window registry and optional `dockspace_os` live tear-off bridge.
//!
//! Native OS window handles are NEVER cached as raw pointers across frames. Instead, this registry
//! stores GPUI window identities and borrows native handles on demand from a live window.

#[cfg(feature = "native-multiview")]
use dockspace::{DesktopDragInput, MonitorWorkArea, SurfaceId};
use dockspace::{
    LogicalPoint, LogicalRect, PhysicalRect, PlacementOptions, ScaleFactor,
    ViewportCoordinateSpace, ViewportPlacement, ViewportWindowState,
};
#[cfg(feature = "native-multiview")]
use dockspace_host::placement::plan_native_placement_apply;
use dockspace_host::placement::{
    DesktopMonitor, NativePlacementSnapshot, ObservedPlacement, ToolkitDisplay, WindowPresentation,
    match_display, observe_native_placement, project_logical_pop_out,
    project_placement_to_displays,
};
#[cfg(feature = "native-multiview")]
use dockspace_os::{DesktopSampler, MonitorCache, WindowProbe};
use gpui::{
    AnyWindowHandle, App, Bounds, DisplayId, FocusHandle, Hitbox, Pixels, Size, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, point, px, size,
};
#[cfg(feature = "native-multiview")]
use raw_window_handle::{HasWindowHandle, WindowHandle};
#[cfg(feature = "native-multiview")]
use std::sync::LazyLock;

#[cfg(feature = "native-multiview")]
use dockspace_os::{NativeMonitor, NativeWindowKey, NativeWindowState};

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
    window_id: gpui::WindowId,
    native_key: Option<NativeWindowKey>,
    element_bounds: Bounds<Pixels>,
    scale_factor: f64,
    is_provisional: bool,
    is_focused: bool,
}

impl SurfaceWindowRecord {
    pub(crate) fn register<'a>(
        slot: &'a mut Option<Self>,
        window: &Window,
    ) -> Option<&'a mut Self> {
        let handle = window.window_handle();
        let entry = slot.get_or_insert_with(|| SurfaceWindowRecord {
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
}
#[cfg(feature = "native-multiview")]
impl crate::workspace::DockWorkspace {
    pub(crate) fn snapshot_for_drag(&self) -> Vec<SurfaceWindowSnapshot> {
        self.window_records()
            .map(|(instance, record)| SurfaceWindowSnapshot {
                surface: instance.surface(),
                handle: record.handle,
                window_id: record.handle.window_id(),
                native_key: record.native_key,
                element_bounds: record.element_bounds,
                scale_factor: record.scale_factor,
                is_provisional: self.dockspace().surface_kind(instance.surface())
                    == Some(dockspace::SurfaceKind::Provisional),
                is_focused: record.is_focused,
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

#[cfg(feature = "native-multiview")]
static SAMPLER: LazyLock<DesktopSampler> = LazyLock::new(|| DesktopSampler {
    monitors: MonitorCache::default(),
});

pub(crate) fn invalidate_monitor_cache() {
    #[cfg(feature = "native-multiview")]
    SAMPLER.monitors.invalidate();
}

#[cfg(feature = "native-multiview")]
const fn to_window_presentation(state: NativeWindowState) -> WindowPresentation {
    match state {
        NativeWindowState::Normal => WindowPresentation::Normal,
        NativeWindowState::Maximized => WindowPresentation::Maximized,
        NativeWindowState::Minimized => WindowPresentation::Minimized,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundsApplication {
    Applied,
    ResizeOnly,
    Failed,
}

/// Applies restored bounds first, then the desired live presentation.
pub(crate) fn apply_window_placement(
    window: &mut Window,
    placement: Option<ViewportPlacement>,
    minimized: bool,
    update_bounds: bool,
    cx: &App,
) -> BoundsApplication {
    let min_size = size(px(320.0), px(220.0));
    let maximize = placement.is_some_and(|p| p.state == ViewportWindowState::Maximized);
    #[cfg(feature = "native-multiview")]
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let Some(current) = dockspace_os::window_placement_snapshot(handle)
    {
        let desktop_logical = dockspace_os::capabilities().desktop_coordinates_are_logical;
        let target = if minimized {
            NativeWindowState::Minimized
        } else if maximize {
            NativeWindowState::Maximized
        } else {
            NativeWindowState::Normal
        };
        let mut state = current.state;
        let moved = if let Some(placement) = placement.filter(|_| update_bounds) {
            let space = if desktop_logical {
                ViewportCoordinateSpace::Logical
            } else {
                ViewportCoordinateSpace::Physical
            };
            let monitors = dockspace_os::monitor_work_areas();
            let options = PlacementOptions::new(space)
                .with_min_size(f64::from(min_size.width), f64::from(min_size.height))
                .with_default_scale(
                    ScaleFactor::new(placement.scale_factor.max(0.25)).unwrap_or(ScaleFactor::ONE),
                );
            if let Ok(resolved) = placement.resolve_for_monitors(&monitors, options) {
                let plan = plan_native_placement_apply(
                    resolved,
                    Some(to_window_presentation(current.state)),
                );
                if current.normal_bounds == Some(plan.bounds) {
                    true
                } else if (!plan.restore_normal_first
                    || dockspace_os::set_window_state(handle, NativeWindowState::Normal))
                    && dockspace_os::move_window(
                        handle,
                        plan.bounds.min(),
                        Some(plan.bounds.size()),
                    )
                {
                    state = NativeWindowState::Normal;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            true
        };
        if moved && (state == target || dockspace_os::set_window_state(handle, target)) {
            return BoundsApplication::Applied;
        }
    }
    let mut result = BoundsApplication::Applied;
    let can_change_state = !cx.background_executor().is_test();
    if can_change_state && cfg!(target_os = "macos") && window.is_maximized() && !maximize {
        window.zoom_window();
    }
    if update_bounds && let Some(placement) = placement {
        let (window_bounds, _) = desktop_placement_to_window_bounds(placement, min_size, None, cx);
        let target = window_bounds.get_bounds();
        window.resize(target.size);
        // GPUI has no portable move API. A resize cannot authorize observation of
        // the old origin as the new document's restored position.
        if target.origin != window.window_bounds().get_bounds().origin {
            result = BoundsApplication::ResizeOnly;
        }
    }
    if can_change_state {
        if minimized {
            window.minimize_window();
        } else if maximize && !window.is_maximized() {
            window.zoom_window();
        }
    }
    result
}

/// Samples desktop cursor, monitor work areas, and Z-order topmost window via `dockspace_os`,
/// borrowing the current dragging window directly and other open windows via `AnyWindowHandle::update`.
#[cfg(feature = "native-multiview")]
pub(crate) fn sample_desktop_drag(
    snapshots: &[SurfaceWindowSnapshot],
    current_window: &Window,
    cx: &mut App,
) -> Option<DesktopDragInput> {
    if !dockspace_os::capabilities().supports_live_tear_off() {
        return None;
    }
    let current = current_window.window_handle().window_id();
    let mut probes = Vec::with_capacity(snapshots.len());
    for rec in snapshots {
        let b = rec.element_bounds;
        let rect = LogicalRect::new(
            f64::from(b.origin.x),
            f64::from(b.origin.y),
            f64::from(b.size.width),
            f64::from(b.size.height),
        )
        .ok()?;
        let mut probe =
            WindowProbe::new(rec.surface, rect, ScaleFactor::new(rec.scale_factor).ok()?);
        probe.key = rec.native_key;
        probe.is_excluded = rec.is_provisional;
        probe.is_focused = rec.is_focused;
        probe.mounted_size = Some(rect.size());
        if !probe.is_excluded {
            if rec.window_id == current {
                probe.handle = HasWindowHandle::window_handle(current_window).ok();
            } else {
                probe.geometry =
                    with_live_window_handle(rec.handle, cx, dockspace_os::window_geometry)
                        .flatten();
            }
        }
        probes.push(probe);
    }
    // Other application windows count as own chrome but have no docking viewport.
    for handle in cx.windows() {
        if snapshots.iter().any(|s| s.window_id == handle.window_id()) {
            continue;
        }
        if let Some(key) =
            with_live_window_handle(handle, cx, NativeWindowKey::from_handle).flatten()
        {
            let mut probe = WindowProbe::new(
                dockspace::MAIN_SURFACE,
                LogicalRect::new(0.0, 0.0, 0.0, 0.0).ok()?,
                ScaleFactor::ONE,
            );
            probe.key = Some(key);
            probes.push(probe);
        }
    }
    SAMPLER.sample(&probes)
}

/// GPUI display identity and logical desktop bounds.
#[derive(Clone, Copy, Debug)]
struct DisplayCandidate {
    id: DisplayId,
    bounds: Bounds<Pixels>,
}

#[cfg(feature = "native-multiview")]
fn select_monitor_for_rect(
    monitors: &[NativeMonitor],
    rect: PhysicalRect,
) -> Option<&NativeMonitor> {
    let work_areas: Vec<_> = monitors.iter().map(|m| m.work_area).collect();
    let (index, _) = MonitorWorkArea::select_for_rect(&work_areas, rect)?;
    monitors.get(index)
}

fn to_toolkit_displays(
    displays: &[DisplayCandidate],
    monitors: &[NativeMonitor],
    desktop_logical: bool,
    primary_display: Option<DisplayId>,
    origin_display: Option<DisplayId>,
) -> Vec<ToolkitDisplay<DisplayId>> {
    let mut result: Vec<_> = displays
        .iter()
        .filter_map(|display| {
            let matched_native = desktop_logical
                .then(|| {
                    monitors
                        .iter()
                        .find(|monitor| monitor.id == u64::from(display.id))
                })
                .flatten();
            let (bounds, visible_bounds) = if let Some(monitor) = matched_native {
                let b = monitor.work_area.bounds;
                let w = monitor.work_area.work_area;
                (
                    LogicalRect::new(b.x(), b.y(), b.width(), b.height()).ok()?,
                    LogicalRect::new(w.x(), w.y(), w.width(), w.height()).ok()?,
                )
            } else {
                let b = display.bounds;
                let rect = LogicalRect::new(
                    f64::from(b.origin.x),
                    f64::from(b.origin.y),
                    f64::from(b.size.width).max(1.0),
                    f64::from(b.size.height).max(1.0),
                )
                .ok()?;
                (rect, rect)
            };
            Some(
                ToolkitDisplay::new(display.id, bounds, Some(display.id) == primary_display)
                    .with_visible_bounds(visible_bounds),
            )
        })
        .collect();
    if monitors.is_empty() {
        // GPUI can report identical zero-origin bounds for multiple macOS displays.
        // Resolve ties in favor of the originating window, then the primary display.
        result.sort_by_key(|d| (Some(d.id) != origin_display, !d.is_primary));
    }
    result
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
    let target_space = if desktop_logical || monitors.is_empty() {
        ViewportCoordinateSpace::Logical
    } else {
        ViewportCoordinateSpace::Physical
    };
    let toolkit_displays = to_toolkit_displays(
        displays,
        monitors,
        desktop_logical,
        primary_display,
        origin_display,
    );
    let desktop_monitors: Vec<DesktopMonitor> = if monitors.is_empty() {
        toolkit_displays
            .iter()
            .filter_map(|display| {
                let rect = PhysicalRect::new(
                    display.bounds.x(),
                    display.bounds.y(),
                    display.bounds.width(),
                    display.bounds.height(),
                )
                .ok()?;
                Some(DesktopMonitor {
                    work_area: rect,
                    bounds: rect,
                    scale_factor: 1.0,
                    desktop_logical: true,
                    is_primary: display.is_primary,
                })
            })
            .collect()
    } else {
        monitors
            .iter()
            .map(|m| DesktopMonitor::from_work_area(m.work_area))
            .collect()
    };

    let work_areas: Vec<_> = desktop_monitors
        .iter()
        .copied()
        .map(DesktopMonitor::to_work_area)
        .collect();
    let options = PlacementOptions::new(target_space)
        .with_min_size(
            f64::from(minimum.width).max(1.0),
            f64::from(minimum.height).max(1.0),
        )
        .with_default_scale(
            ScaleFactor::new(placement.scale_factor.max(0.25)).unwrap_or(ScaleFactor::ONE),
        );
    let resolved = placement.resolve_for_monitors(&work_areas, options).ok();
    let pre_resolved = resolved.map_or(
        placement,
        dockspace::ResolvedPlacement::to_viewport_placement,
    );
    let projected = project_placement_to_displays(
        pre_resolved,
        &desktop_monitors,
        &toolkit_displays,
        origin_display,
        desktop_logical,
    )
    .ok();

    let display_id = projected
        .and_then(|p| p.display_id)
        .or_else(|| {
            let idx = resolved?.monitor_index?;
            let native = monitors.get(idx)?;
            displays
                .iter()
                .find(|d| u64::from(d.id) == native.id)
                .map(|d| d.id)
                .or_else(|| match_display(&desktop_monitors[idx], &toolkit_displays).map(|d| d.id))
        })
        .or(primary_display);

    let rect = projected.map_or_else(
        || {
            LogicalRect::new(
                pre_resolved.bounds.x(),
                pre_resolved.bounds.y(),
                pre_resolved.bounds.width().max(1.0),
                pre_resolved.bounds.height().max(1.0),
            )
            .unwrap_or_else(|_| LogicalRect::new(0.0, 0.0, 320.0, 220.0).expect("valid fallback"))
        },
        |p| p.bounds,
    );
    let state = projected.map_or(pre_resolved.state, |p| p.state);
    let bounds = Bounds::new(
        point(px(rect.x() as f32), px(rect.y() as f32)),
        size(px(rect.width() as f32), px(rect.height() as f32)),
    );
    let window_bounds = match state {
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
    let work_areas: Vec<_> = monitors.iter().map(|m| m.work_area).collect();
    resolve_window_placement_for_displays(
        ViewportPlacement::from_desktop_rect(rect, &work_areas, desktop_logical),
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

fn desktop_coordinates_are_logical() -> bool {
    #[cfg(feature = "native-multiview")]
    {
        dockspace_os::capabilities().desktop_coordinates_are_logical
    }
    #[cfg(not(feature = "native-multiview"))]
    {
        cfg!(target_os = "macos")
    }
}

pub(crate) fn desktop_viewport_placement(bounds: PhysicalRect) -> ViewportPlacement {
    let work_areas: Vec<_> = native_monitors().into_iter().map(|m| m.work_area).collect();
    ViewportPlacement::from_desktop_rect(bounds, &work_areas, desktop_coordinates_are_logical())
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
        desktop_coordinates_are_logical(),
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
    let placement = desktop_viewport_placement(outer_bounds);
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
    let scale_factor = f64::from(window.scale_factor());
    #[cfg(feature = "native-multiview")]
    if let Some(native) = HasWindowHandle::window_handle(window)
        .ok()
        .and_then(dockspace_os::window_placement_snapshot)
    {
        let snapshot = NativePlacementSnapshot {
            state: to_window_presentation(native.state),
            normal_bounds: native.normal_bounds,
            desktop_logical: native.desktop_coordinates_are_logical,
        };
        return match observe_native_placement(snapshot, scale_factor) {
            ObservedPlacement::Ready(placement) => ObservedViewportPlacement {
                placement: Some(placement),
                minimized: Some(false),
            },
            ObservedPlacement::StateOnly(state) => ObservedViewportPlacement {
                placement: previous.map(|p| ViewportPlacement { state, ..p }),
                minimized: Some(false),
            },
            ObservedPlacement::Minimized => {
                let placement = native.normal_bounds.map_or(previous, |bounds| {
                    Some(ViewportPlacement {
                        bounds,
                        coordinate_space: if native.desktop_coordinates_are_logical {
                            ViewportCoordinateSpace::Logical
                        } else {
                            ViewportCoordinateSpace::Physical
                        },
                        scale_factor: scale_factor.max(0.25),
                        state: previous.map_or(ViewportWindowState::Normal, |p| p.state),
                    })
                });
                ObservedViewportPlacement {
                    placement,
                    minimized: Some(true),
                }
            }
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
        WindowBounds::Windowed(_) if !window.is_maximized() => WindowPresentation::Normal,
        _ => WindowPresentation::Maximized,
    };
    let normal_bounds = if state == WindowPresentation::Maximized && previous.is_some() {
        None
    } else {
        let bounds = wb.get_bounds();
        PhysicalRect::new(
            f64::from(bounds.origin.x),
            f64::from(bounds.origin.y),
            f64::from(bounds.size.width),
            f64::from(bounds.size.height),
        )
        .ok()
    };
    let snapshot = NativePlacementSnapshot {
        state,
        normal_bounds,
        desktop_logical: true,
    };
    match observe_native_placement(snapshot, scale_factor) {
        ObservedPlacement::Ready(placement) => ObservedViewportPlacement {
            placement: Some(placement),
            minimized: Some(false),
        },
        ObservedPlacement::StateOnly(state) => ObservedViewportPlacement {
            placement: previous.map(|p| ViewportPlacement { state, ..p }),
            minimized: Some(false),
        },
        ObservedPlacement::Minimized => ObservedViewportPlacement {
            placement: previous,
            minimized: Some(true),
        },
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
        select_monitor_for_rect(&monitors, dockspace_os::window_outer_bounds(handle)?)
    });
    let fallback_origin = display
        .as_ref()
        .map_or_else(gpui::Point::default, |d| d.bounds().origin);
    let placement = monitor_pop_out_placement(
        logical,
        monitor,
        fallback_origin,
        f64::from(window.scale_factor()),
    );
    (placement, display.map(|d| d.id()))
}

fn monitor_pop_out_placement(
    logical: LogicalRect,
    monitor: Option<&NativeMonitor>,
    fallback_origin: gpui::Point<Pixels>,
    fallback_scale: f64,
) -> Option<ViewportPlacement> {
    let parent = match monitor {
        Some(m) => ViewportPlacement {
            bounds: m.work_area.bounds,
            coordinate_space: m.work_area.coordinate_space,
            scale_factor: m.work_area.scale_factor.get(),
            state: ViewportWindowState::Normal,
        },
        None => ViewportPlacement {
            bounds: PhysicalRect::new(
                f64::from(fallback_origin.x),
                f64::from(fallback_origin.y),
                1.0,
                1.0,
            )
            .ok()?,
            coordinate_space: ViewportCoordinateSpace::Logical,
            scale_factor: fallback_scale.max(0.25),
            state: ViewportWindowState::Normal,
        },
    };
    project_logical_pop_out(parent, logical.min(), logical.size()).ok()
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
    use dockspace::MonitorWorkArea;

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
        let native =
            monitor_pop_out_placement(logical, Some(&monitor), gpui::Point::default(), 2.0)
                .unwrap();
        assert_eq!(
            resolve_window_placement_for_displays(
                native,
                size(px(320.0), px(220.0)),
                false,
                &[monitor],
                &[],
                Some(primary_id()),
                None,
            )
            .0
            .get_bounds(),
            expected
        );
        let fallback =
            monitor_pop_out_placement(logical, None, gpui::Point::default(), 2.0).unwrap();
        assert_eq!(
            resolve_window_placement_for_displays(
                fallback,
                size(px(320.0), px(220.0)),
                false,
                &[],
                &[],
                Some(primary_id()),
                None,
            )
            .0
            .get_bounds(),
            expected
        );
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

    #[test]
    fn windows_secondary_display_without_native_monitors_preserves_global_origin() {
        let displays = [
            display(primary_id(), 0.0, 0.0, 1920.0, 1080.0),
            display(secondary_id(), 1920.0, 0.0, 1920.0, 1080.0),
        ];
        let saved = ViewportPlacement::new(
            PhysicalRect::new(2060.0, 120.0, 560.0, 420.0).unwrap(),
            ViewportCoordinateSpace::Logical,
            1.0,
            ViewportWindowState::Normal,
        )
        .unwrap();
        let (wb, display_id) = resolve_window_placement_for_displays(
            saved,
            size(px(320.0), px(220.0)),
            false,
            &[],
            &displays,
            Some(primary_id()),
            None,
        );
        assert_eq!(display_id, Some(secondary_id()));
        assert_eq!(
            wb,
            WindowBounds::Windowed(display(secondary_id(), 2060.0, 120.0, 560.0, 420.0).bounds)
        );
    }
}
