//! Multi-viewport identity mapping and optional `dockspace_os` live OS tear-off bridge.
//!
//! - Standard `egui` / `eframe` hosts work out of the box with single-window docking,
//!   contained floating windows, and programmatic OS pop-outs (`show_viewport_immediate`).
//! - Hosts that own `winit::window::Window` instances directly (or apply the optional
//!   `patches/eframe-0.38-viewport-handles.patch` exposing secondary viewport handles on `eframe::Frame`)
//!   implement `NativeViewportHandles` to enable live OS tear-off,
//!   foreign-window Z-order occlusion, and DPI-aware cross-monitor placement via `dockspace_os`.

use dockspace::{
    PhysicalRect, SurfaceId, ViewportCoordinateSpace, ViewportPlacement, ViewportWindowState,
};
#[cfg(feature = "native-multiview")]
use egui::Rect;
use egui::{Pos2, Vec2, ViewportBuilder, ViewportId, ViewportInfo};

#[cfg(feature = "native-multiview")]
use std::collections::BTreeMap;
#[cfg(feature = "native-multiview")]
use std::sync::Mutex;
#[cfg(feature = "native-multiview")]
use std::time::{Duration, Instant};

#[cfg(feature = "native-multiview")]
use dockspace::{
    DesktopDragInput, LogicalPoint, LogicalRect, MonitorWorkArea, PhysicalPoint, PhysicalSize,
    ScaleFactor, ViewportSnapshot,
};
#[cfg(feature = "native-multiview")]
use dockspace_os::{NativeMonitor, NativeWindowKey, NativeWindowState};
#[cfg(feature = "native-multiview")]
use raw_window_handle::WindowHandle;

/// Returns the deterministic [`egui::ViewportId`] corresponding to a logical `dockspace` [`SurfaceId`].
///
/// The primary surface (`primary_surface`) maps to [`ViewportId::ROOT`]; pop-out and provisional
/// surfaces map to stable child viewport IDs. For workspace-owned windows use
/// [`crate::EguiDockWorkspace::viewport_id`] instead.
#[must_use]
pub fn surface_viewport_id(surface: SurfaceId, primary_surface: SurfaceId) -> ViewportId {
    if surface == primary_surface {
        ViewportId::ROOT
    } else {
        ViewportId::from_hash_of(("dockspace_surface", surface.get()))
    }
}

/// Maps a logical surface to an `egui` viewport within one workspace instance.
///
/// The primary surface maps to the shared host root. Every child ID is workspace-specific.
#[must_use]
pub fn surface_viewport_id_for(
    instance_id: u64,
    surface: SurfaceId,
    primary_surface: SurfaceId,
) -> ViewportId {
    if surface == primary_surface {
        ViewportId::ROOT
    } else {
        ViewportId::from_hash_of(("dockspace_surface", instance_id, surface))
    }
}

/// Optional zero-`unsafe` bridge exposing lifetime-borrowed native OS window handles for each live
/// [`egui::ViewportId`].
///
/// Implement this trait on a `winit` window map or on a thin wrapper around a patched
/// `eframe::Frame::viewport_window(id)` to enable live OS tear-off and Z-order foreign-window
/// hit-testing via `dockspace_os`.
#[cfg(feature = "native-multiview")]
pub trait NativeViewportHandles {
    /// Whether this bridge can provide handles for both primary and secondary viewports.
    fn supports_live_tear_off(&self) -> bool {
        true
    }

    /// Borrows the live [`WindowHandle`] backing `viewport`, returning `None` if the viewport is
    /// not yet realized or runs on a platform without raw handles (e.g. Web).
    fn with_window_handle<R>(
        &self,
        viewport: ViewportId,
        f: impl FnOnce(WindowHandle<'_>) -> R,
    ) -> Option<R>;

    /// Reports whether desktop sampling is available for this mounted viewport.
    fn can_sample_desktop(&self, viewport: ViewportId) -> bool {
        self.supports_live_tear_off()
            && dockspace_os::capabilities().supports_live_tear_off()
            && self.with_window_handle(viewport, |_| ()).is_some()
    }

    /// Samples desktop geometry and Z-order for the tracked windows. An optional provisional
    /// viewport is excluded from hit-testing. Custom window backends may supply their own data.
    fn desktop_snapshot(
        &self,
        viewports: &[ViewportId],
        provisional: Option<ViewportId>,
    ) -> Option<NativeDesktopSnapshot> {
        sample_native_desktop(viewports, provisional, self)
    }

    /// Updates a realized tear-off preview. On its first successful update the backend configures
    /// the preview as non-activating and click-through. Returning `false` retries configuration.
    fn update_provisional_window(
        &self,
        viewport: ViewportId,
        bounds: PhysicalRect,
        visible: bool,
        configured: bool,
    ) -> bool {
        self.with_window_handle(viewport, |handle| {
            if configured {
                let _ = dockspace_os::move_window(handle, bounds.min(), Some(bounds.size()));
                let _ = dockspace_os::set_window_visible(handle, visible);
                true
            } else {
                dockspace_os::configure_provisional_window(
                    handle,
                    bounds.min(),
                    bounds.size(),
                    visible,
                )
            }
        })
        .unwrap_or(false)
    }
}

/// Geometry returned by a native window backend in desktop coordinates.
#[cfg(feature = "native-multiview")]
#[derive(Clone, Copy, Debug)]
pub struct NativeWindowGeometry {
    /// Whole window, including decorations.
    pub outer_bounds: PhysicalRect,
    /// Desktop origin of the window's drawable client area.
    pub client_origin: PhysicalPoint,
}

/// The top window under the desktop cursor after excluding the provisional viewport.
#[cfg(feature = "native-multiview")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeWindowHit {
    /// The pointer lies over the desktop.
    Desktop,
    /// The pointer lies over a window not tracked by the workspace.
    Foreign,
    /// The pointer lies over this tracked viewport, including its decorations.
    Viewport(ViewportId),
}

/// Desktop sampling result before converting window client coordinates into docking coordinates.
#[cfg(feature = "native-multiview")]
#[derive(Clone, Debug)]
pub struct NativeDesktopSnapshot {
    /// Global cursor position.
    pub cursor: PhysicalPoint,
    /// Topmost window at the cursor.
    pub hit: NativeWindowHit,
    /// Working areas used to position tear-offs, in the same coordinates as `cursor`.
    pub monitors: Vec<MonitorWorkArea>,
    /// Native geometry for the requested realized viewports.
    pub windows: BTreeMap<ViewportId, NativeWindowGeometry>,
    /// Whether the desktop units are already logical points.
    pub coordinates_are_logical: bool,
}

/// Fallback [`NativeViewportHandles`] implementation for pure official `egui`/`eframe` hosts
/// without per-viewport native handle access.
#[cfg(feature = "native-multiview")]
#[derive(Clone, Copy, Debug, Default)]
pub struct NoNativeHandles;

#[cfg(feature = "native-multiview")]
impl NativeViewportHandles for NoNativeHandles {
    fn supports_live_tear_off(&self) -> bool {
        false
    }

    fn with_window_handle<R>(
        &self,
        _viewport: ViewportId,
        _f: impl FnOnce(WindowHandle<'_>) -> R,
    ) -> Option<R> {
        None
    }
}

/// Pure official `eframe` root-only handle adapter (uses `frame.window_handle()` for `ViewportId::ROOT`).
#[cfg(all(
    feature = "eframe",
    feature = "native-multiview",
    not(target_arch = "wasm32")
))]
pub struct EframeRootHandles<'a>(pub &'a eframe::Frame);

#[cfg(all(
    feature = "eframe",
    feature = "native-multiview",
    not(target_arch = "wasm32")
))]
impl NativeViewportHandles for EframeRootHandles<'_> {
    fn supports_live_tear_off(&self) -> bool {
        false
    }

    fn with_window_handle<R>(
        &self,
        viewport: ViewportId,
        f: impl FnOnce(WindowHandle<'_>) -> R,
    ) -> Option<R> {
        use raw_window_handle::HasWindowHandle as _;
        if viewport != ViewportId::ROOT {
            return None;
        }
        let handle = self.0.window_handle().ok()?;
        Some(f(handle))
    }
}

/// Controls the cascade when the host calls [`crate::EguiDockWorkspace::on_primary_viewport_closing`].
///
/// A raw close request can still be vetoed with `CancelClose` and does not trigger this cascade.
/// Standard `eframe` owns its event loop and shuts down all its viewports when the root exits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopOutCloseBehavior {
    /// Send close commands to open pop-outs when the host confirms primary viewport shutdown.
    #[default]
    CloseWithMain,
    /// Do not issue child close commands. Keeping child windows alive requires a custom host.
    KeepIndependent,
}

/// Converts an `egui::ViewportInfo` snapshot into a durable [`ViewportPlacement`], returning
/// `None` when the viewport is minimized or lacks outer bounds.
#[must_use]
pub(crate) fn viewport_placement_from_egui(
    info: &ViewportInfo,
    pixels_per_point: f32,
) -> Option<ViewportPlacement> {
    if info.minimized == Some(true) {
        return None;
    }
    let outer = info.outer_rect.or(info.inner_rect)?;
    let scale = f64::from(info.native_pixels_per_point.unwrap_or(pixels_per_point)).max(0.25);
    let bounds = PhysicalRect::new(
        f64::from(outer.min.x),
        f64::from(outer.min.y),
        f64::from(outer.width()).max(1.0),
        f64::from(outer.height()).max(1.0),
    )
    .ok()?;
    let state = if info.maximized == Some(true) || info.fullscreen == Some(true) {
        ViewportWindowState::Maximized
    } else {
        ViewportWindowState::Normal
    };
    // `egui::ViewportInfo::outer_rect` is always expressed in egui logical points.
    Some(ViewportPlacement {
        bounds,
        coordinate_space: ViewportCoordinateSpace::Logical,
        scale_factor: scale,
        state,
    })
}

/// Converts a durable [`ViewportPlacement`] into logical `(position, size, maximized)` suited for
/// [`egui::ViewportBuilder`], clamping off-screen saved coordinates into connected monitors when
/// native monitor information is available.
#[must_use]
pub(crate) fn placement_to_egui_rect(
    placement: ViewportPlacement,
    fallback_scale: f64,
) -> (Pos2, Vec2, bool) {
    #[cfg(feature = "native-multiview")]
    {
        let monitors = dockspace_os::native_monitors();
        if !monitors.is_empty() {
            let desktop_logical = dockspace_os::capabilities().desktop_coordinates_are_logical;
            let (rect, target_mon) =
                convert_and_clamp_placement(placement, desktop_logical, &monitors, 320.0, 220.0);
            let unit_scale = target_mon.map_or(1.0, |m| m.work_area.desktop_unit_scale.get());
            return (
                Pos2::new(
                    (rect.x() / unit_scale) as f32,
                    (rect.y() / unit_scale) as f32,
                ),
                Vec2::new(
                    (rect.width() / unit_scale) as f32,
                    (rect.height() / unit_scale) as f32,
                ),
                placement.state == ViewportWindowState::Maximized,
            );
        }
    }

    let unit_scale = match placement.coordinate_space {
        ViewportCoordinateSpace::Logical => 1.0,
        ViewportCoordinateSpace::Physical => placement.scale_factor.max(fallback_scale).max(0.25),
    };
    (
        Pos2::new(
            (placement.bounds.x() / unit_scale) as f32,
            (placement.bounds.y() / unit_scale) as f32,
        ),
        Vec2::new(
            ((placement.bounds.width() / unit_scale) as f32).max(320.0),
            ((placement.bounds.height() / unit_scale) as f32).max(220.0),
        ),
        placement.state == ViewportWindowState::Maximized,
    )
}

#[derive(Clone, Copy)]
pub(crate) enum InitialPopOutPlacement {
    DefaultSize,
    Saved(ViewportPlacement),
}

/// Builds a decorated, resizable [`egui::ViewportBuilder`] for a durable pop-out surface.
#[must_use]
pub(crate) fn pop_out_viewport_builder(
    title: &str,
    initial_placement: Option<InitialPopOutPlacement>,
    pixels_per_point: f32,
) -> ViewportBuilder {
    let mut builder = ViewportBuilder::default()
        .with_title(title)
        .with_decorations(true)
        .with_resizable(true);
    match initial_placement {
        Some(InitialPopOutPlacement::Saved(placement)) => {
            let (pos, size, maximized) =
                placement_to_egui_rect(placement, f64::from(pixels_per_point).max(0.25));
            builder = builder.with_position(pos).with_inner_size(size);
            if maximized {
                builder = builder.with_maximized(true);
            }
        }
        Some(InitialPopOutPlacement::DefaultSize) => {
            builder = builder.with_inner_size(Vec2::new(560.0, 420.0));
        }
        None => {}
    }
    builder
}

/// Builds a lightweight click-through translucent [`egui::ViewportBuilder`] for a provisional
/// tear-off drag preview window.
#[must_use]
pub(crate) fn provisional_viewport_builder(
    bounds: PhysicalRect,
    title: &str,
    visible: bool,
    pixels_per_point: f32,
) -> ViewportBuilder {
    let scale = f64::from(pixels_per_point).max(0.25);
    #[cfg(feature = "native-multiview")]
    let unit_scale = if dockspace_os::capabilities().desktop_coordinates_are_logical {
        1.0
    } else {
        scale
    };
    #[cfg(not(feature = "native-multiview"))]
    let unit_scale = scale;

    ViewportBuilder::default()
        .with_title(title)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_mouse_passthrough(true)
        .with_taskbar(false)
        .with_active(false)
        .with_visible(visible)
        .with_position(Pos2::new(
            (bounds.x() / unit_scale) as f32,
            (bounds.y() / unit_scale) as f32,
        ))
        .with_inner_size(Vec2::new(
            ((bounds.width() / unit_scale) as f32).max(200.0),
            ((bounds.height() / unit_scale) as f32).max(140.0),
        ))
}

#[cfg(feature = "native-multiview")]
const MONITOR_CACHE_TTL: Duration = Duration::from_millis(250);

#[cfg(feature = "native-multiview")]
static DRAG_MONITOR_CACHE: Mutex<Option<(Instant, Vec<MonitorWorkArea>)>> = Mutex::new(None);

/// Invalidates the drag-session monitor cache so display hotplug between drags is observed immediately.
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

#[cfg(feature = "native-multiview")]
fn rect_center(rect: PhysicalRect) -> PhysicalPoint {
    PhysicalPoint::new(
        rect.x() + rect.width() * 0.5,
        rect.y() + rect.height() * 0.5,
    )
    .unwrap_or_else(|_| rect.min())
}

#[cfg(feature = "native-multiview")]
fn monitor_at(monitors: &[NativeMonitor], point: PhysicalPoint) -> Option<&NativeMonitor> {
    monitors
        .iter()
        .find(|m| m.work_area.bounds.contains(point))
        .or_else(|| {
            monitors.iter().min_by(|a, b| {
                let dist = |m: &NativeMonitor| {
                    let b = m.work_area.bounds;
                    let dx = if point.x() < b.x() {
                        b.x() - point.x()
                    } else if point.x() > b.max().x() {
                        point.x() - b.max().x()
                    } else {
                        0.0
                    };
                    let dy = if point.y() < b.y() {
                        b.y() - point.y()
                    } else if point.y() > b.max().y() {
                        point.y() - b.max().y()
                    } else {
                        0.0
                    };
                    dx * dx + dy * dy
                };
                dist(a).total_cmp(&dist(b))
            })
        })
}

#[cfg(feature = "native-multiview")]
fn clamp_to_work_area(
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

#[cfg(feature = "native-multiview")]
pub(crate) fn convert_and_clamp_placement(
    placement: ViewportPlacement,
    desktop_logical: bool,
    monitors: &[NativeMonitor],
    min_logical_w: f64,
    min_logical_h: f64,
) -> (PhysicalRect, Option<&NativeMonitor>) {
    let saved_logical = placement.coordinate_space == ViewportCoordinateSpace::Logical;
    let saved_unit_scale = if saved_logical {
        1.0
    } else {
        placement.scale_factor.max(0.25)
    };
    let same_space = saved_logical == desktop_logical;
    let probe = if same_space {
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
    let Some(monitor) = monitor_at(monitors, rect_center(probe)) else {
        return (probe, None);
    };
    let target_unit = monitor.work_area.desktop_unit_scale.get();
    let ratio = target_unit / saved_unit_scale;
    let (x, y) = if same_space {
        (placement.bounds.x(), placement.bounds.y())
    } else {
        (placement.bounds.x() * ratio, placement.bounds.y() * ratio)
    };
    let unclipped = PhysicalRect::new(
        x,
        y,
        placement.bounds.width() * ratio,
        placement.bounds.height() * ratio,
    )
    .unwrap_or(probe);
    let clamped = clamp_to_work_area(
        unclipped,
        monitor.work_area.work_area,
        min_logical_w * target_unit,
        min_logical_h * target_unit,
    );
    (clamped, Some(monitor))
}

/// Outcome of querying durable native window placement via `dockspace_os`.
#[cfg(feature = "native-multiview")]
#[derive(Clone, Copy, Debug)]
pub(crate) enum NativePlacementResult {
    /// Window is visible/restored or maximized with durable normal bounds.
    Ready(ViewportPlacement),
    /// Window is currently minimized/iconified; caller should preserve last normal bounds.
    Minimized,
    /// Native window handle or platform query was unavailable; caller may fall back to `egui`.
    Unavailable,
}

/// Queries durable native [`ViewportPlacement`] via `dockspace_os` when `handles` yields a live
/// window handle.
#[cfg(feature = "native-multiview")]
pub(crate) fn native_viewport_placement(
    viewport: ViewportId,
    pixels_per_point: f32,
    handles: &impl NativeViewportHandles,
) -> NativePlacementResult {
    handles
        .with_window_handle(viewport, |wh| {
            let Some(native) = dockspace_os::window_placement(wh) else {
                return NativePlacementResult::Unavailable;
            };
            if native.state == NativeWindowState::Minimized {
                return NativePlacementResult::Minimized;
            }
            let coordinate_space = if native.desktop_coordinates_are_logical {
                ViewportCoordinateSpace::Logical
            } else {
                ViewportCoordinateSpace::Physical
            };
            let state = match native.state {
                NativeWindowState::Maximized => ViewportWindowState::Maximized,
                NativeWindowState::Normal | NativeWindowState::Minimized => {
                    ViewportWindowState::Normal
                }
            };
            NativePlacementResult::Ready(ViewportPlacement {
                bounds: native.normal_bounds,
                coordinate_space,
                scale_factor: f64::from(pixels_per_point).max(0.25),
                state,
            })
        })
        .unwrap_or(NativePlacementResult::Unavailable)
}

/// Per-surface geometry recorded during each `egui` pass for desktop drag hit-testing.
#[cfg(feature = "native-multiview")]
#[derive(Clone, Copy, Debug)]
pub(crate) struct TrackedSurfaceRect {
    pub(crate) viewport_id: ViewportId,
    /// Dockspace widget rect in viewport-local egui points.
    pub(crate) widget_rect: Rect,
    pub(crate) pixels_per_point: f32,
    pub(crate) is_focused: bool,
}

#[cfg(feature = "native-multiview")]
fn sample_native_desktop(
    viewports: &[ViewportId],
    provisional_viewport: Option<ViewportId>,
    handles: &(impl NativeViewportHandles + ?Sized),
) -> Option<NativeDesktopSnapshot> {
    let caps = dockspace_os::capabilities();
    if !caps.supports_live_tear_off() {
        return None;
    }
    let cursor = dockspace_os::desktop_cursor_position()?;
    let mut excluded = Vec::new();
    if let Some(prov_vid) = provisional_viewport
        && let Some(Some(key)) = handles.with_window_handle(prov_vid, NativeWindowKey::from_handle)
    {
        excluded.push(key);
    }

    let top_key = dockspace_os::window_at_desktop_point(cursor, &excluded);
    let mut hit = if top_key.is_some() {
        NativeWindowHit::Foreign
    } else {
        NativeWindowHit::Desktop
    };
    let mut windows = BTreeMap::new();
    for &viewport in viewports {
        let Some(Some((native_key, geometry))) = handles.with_window_handle(viewport, |wh| {
            let outer_bounds = dockspace_os::window_outer_bounds(wh)?;
            Some((
                NativeWindowKey::from_handle(wh),
                NativeWindowGeometry {
                    outer_bounds,
                    client_origin: dockspace_os::window_client_origin(wh)
                        .unwrap_or_else(|| outer_bounds.min()),
                },
            ))
        }) else {
            continue;
        };
        windows.insert(viewport, geometry);
        if top_key.is_some() && native_key == top_key {
            hit = NativeWindowHit::Viewport(viewport);
        }
    }
    Some(NativeDesktopSnapshot {
        cursor,
        hit,
        monitors: cached_monitor_work_areas(),
        windows,
        coordinates_are_logical: caps.desktop_coordinates_are_logical,
    })
}

/// Maps native desktop window hits to workspace-local coordinates.
#[cfg(feature = "native-multiview")]
pub(crate) fn sample_desktop_drag(
    surfaces: &BTreeMap<SurfaceId, TrackedSurfaceRect>,
    provisional_viewport: Option<ViewportId>,
    handles: &impl NativeViewportHandles,
) -> Option<DesktopDragInput> {
    let ids = surfaces
        .values()
        .map(|tracked| tracked.viewport_id)
        .collect::<Vec<_>>();
    let NativeDesktopSnapshot {
        cursor,
        hit,
        monitors,
        windows,
        coordinates_are_logical,
    } = handles.desktop_snapshot(&ids, provisional_viewport)?;
    let mut hovered_surface = None;
    let mut hovered_local_pos = None;
    let mut matched_own_window = false;
    let mut viewports = Vec::with_capacity(surfaces.len());

    for (&surface, tracked) in surfaces {
        let Some(&NativeWindowGeometry {
            outer_bounds,
            client_origin,
        }) = windows.get(&tracked.viewport_id)
        else {
            continue;
        };
        let scale = ScaleFactor::new(f64::from(tracked.pixels_per_point).max(0.25))
            .unwrap_or_else(|_| ScaleFactor::new(1.0).expect("1.0"));
        let unit_scale = if coordinates_are_logical {
            1.0
        } else {
            scale.get()
        };
        let r = tracked.widget_rect;
        let elem_w = f64::from(r.width()).max(1.0);
        let elem_h = f64::from(r.height()).max(1.0);
        let client_desktop_origin = PhysicalPoint::new(
            client_origin.x() + f64::from(r.min.x) * unit_scale,
            client_origin.y() + f64::from(r.min.y) * unit_scale,
        )
        .unwrap_or(client_origin);
        let client_desktop_size = PhysicalSize::new(elem_w * unit_scale, elem_h * unit_scale)
            .unwrap_or_else(|_| outer_bounds.size());
        let client_bounds = PhysicalRect::from_min_size(client_desktop_origin, client_desktop_size)
            .unwrap_or(outer_bounds);
        let logical_bounds = LogicalRect::new(0.0, 0.0, elem_w, elem_h)
            .unwrap_or_else(|_| LogicalRect::new(0.0, 0.0, 800.0, 600.0).expect("valid"));

        viewports.push(ViewportSnapshot {
            surface,
            outer_bounds,
            client_bounds,
            logical_bounds,
            scale_factor: scale,
            is_focused: tracked.is_focused,
        });

        if hit == NativeWindowHit::Viewport(tracked.viewport_id) {
            matched_own_window = true;
            if client_bounds.contains(cursor) {
                hovered_surface = Some(surface);
                let lx = (cursor.x() - client_desktop_origin.x()) / unit_scale;
                let ly = (cursor.y() - client_desktop_origin.y()) / unit_scale;
                hovered_local_pos = LogicalPoint::new(lx, ly).ok();
            }
        }
    }

    let over_foreign_window = hit == NativeWindowHit::Foreign;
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
