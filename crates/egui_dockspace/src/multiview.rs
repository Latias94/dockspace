//! Multi-viewport identity mapping and optional `dockspace_os` live OS tear-off bridge.
//!
//! - Standard `egui` / `eframe` hosts work out of the box with single-window docking,
//!   contained floating windows, and programmatic OS pop-outs (`show_viewport_immediate`).
//! - Hosts that own `winit::window::Window` instances directly (or apply the optional
//!   `patches/eframe-0.38-viewport-handles.patch` exposing secondary viewport handles on `eframe::Frame`)
//!   implement `NativeViewportHandles` to enable live OS tear-off,
//!   foreign-window Z-order occlusion, and DPI-aware cross-monitor placement via `dockspace_os`.

use dockspace::{
    DockError, LogicalRect, LogicalSize, PhysicalRect, SurfaceId, ViewportCoordinateSpace,
    ViewportPlacement, ViewportWindowState,
};
use dockspace_host::placement::ZoomedScale;
use egui::{Pos2, Rect, Vec2, ViewportBuilder, ViewportId, ViewportInfo};

#[cfg(feature = "native-multiview")]
use std::collections::BTreeMap;
#[cfg(feature = "native-multiview")]
use std::sync::LazyLock;

#[cfg(feature = "native-multiview")]
use dockspace::{DesktopDragInput, MonitorWorkArea, PhysicalPoint, ResolvedPlacement, ScaleFactor};
#[cfg(feature = "native-multiview")]
use dockspace_host::{
    placement::{
        NativePlacementSnapshot, ObservedPlacement, WindowPresentation, observe_native_placement,
        plan_native_placement_apply, resolve_native_placement,
    },
    windows::ProvisionalTarget,
};
#[cfg(feature = "native-multiview")]
pub use dockspace_os::NativeWindowKey;
#[cfg(feature = "native-multiview")]
use dockspace_os::{
    DesktopProbeBackend, DesktopSampler, MonitorCache, MonitorProbeResult,
    NativeWindowPlacementSnapshot, NativeWindowState, ProvisionalWindowDesired,
    ProvisionalWindowState, WindowProbe, apply_provisional_delta,
};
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
/// `eframe::Frame::with_viewport_window(id, callback)` to enable live OS tear-off and Z-order foreign-window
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

    /// Identifies additional application windows, such as a settings dialog, by native identity.
    fn is_own_window(&self, _key: NativeWindowKey) -> bool {
        false
    }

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

    /// Samples the window's presentation state and any available restored outer bounds.
    fn window_placement_snapshot(
        &self,
        viewport: ViewportId,
    ) -> Option<NativeWindowPlacementSnapshot> {
        self.with_window_handle(viewport, dockspace_os::window_placement_snapshot)
            .flatten()
    }

    /// Enumerates monitor work areas for restoring durable window placements.
    fn placement_monitor_work_areas(&self) -> Vec<MonitorWorkArea> {
        dockspace_os::monitor_work_areas()
    }

    /// Restores a window's outer bounds in native desktop units, then applies its presentation state.
    /// `None` indicates unavailable native window access, and `Some(false)` indicates a failed
    /// native request that can be retried.
    fn set_window_placement(
        &self,
        viewport: ViewportId,
        bounds: PhysicalRect,
        state: ViewportWindowState,
    ) -> Option<bool> {
        if !dockspace_os::capabilities().window_move {
            return None;
        }
        self.with_window_handle(viewport, |handle| {
            NativeWindowKey::from_handle(handle)?;
            let current = dockspace_os::window_placement_snapshot(handle)
                .map(|snapshot| to_window_presentation(snapshot.state));
            let coordinate_space = if dockspace_os::capabilities().desktop_coordinates_are_logical {
                ViewportCoordinateSpace::Logical
            } else {
                ViewportCoordinateSpace::Physical
            };
            let resolved = ResolvedPlacement {
                bounds,
                coordinate_space,
                scale_factor: ScaleFactor::ONE,
                desktop_unit_scale: ScaleFactor::ONE,
                monitor_index: None,
                state,
            };
            let plan = plan_native_placement_apply(resolved, current);
            Some(
                (!plan.restore_normal_first
                    || dockspace_os::set_window_state(handle, NativeWindowState::Normal))
                    && dockspace_os::move_window(
                        handle,
                        plan.bounds.min(),
                        Some(plan.bounds.size()),
                    )
                    && (!plan.maximize_after
                        || dockspace_os::set_window_state(handle, NativeWindowState::Maximized)),
            )
        })
        .flatten()
    }

    /// Updates a realized tear-off preview. On its first successful update the backend configures
    /// the preview as non-activating and click-through. Returning `false` retries configuration.
    ///
    /// When [`Self::with_window_handle`] returns `Some` for the provisional viewport,
    /// [`crate::EguiDockWorkspace`] applies stateful `dockspace_os` deltas directly using the
    /// borrowed handle (preserving geometry, visibility, passthrough, and X11 connection
    /// generation across frames). Custom backends that manage preview windows without exposing a
    /// raw [`WindowHandle`] for the provisional viewport can return `None` from
    /// [`Self::with_window_handle`] and override this method instead.
    fn update_provisional_window(
        &self,
        viewport: ViewportId,
        bounds: PhysicalRect,
        visible: bool,
        configured: bool,
    ) -> bool {
        self.with_window_handle(viewport, |handle| {
            // Only the style confirmation survives the public bridge's boolean contract.
            // Reapply geometry and visibility, and fail closed on a lost X11 connection.
            let mut applied = ProvisionalWindowState {
                passthrough: configured.then_some(true),
                ..Default::default()
            };
            let desired = ProvisionalWindowDesired {
                placement: Some(bounds),
                visible: Some(visible),
                passthrough: Some(true),
            };
            let report = apply_provisional_delta(handle, &mut applied, desired);
            report.all_ok() && applied.native_configured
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
    /// An application window with no docking surface owns the pointer.
    OwnChrome,
    /// A window belonging to another application owns the pointer.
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

/// Controls the cascade when the host calls [`crate::EguiDockWorkspace::handle_primary_viewport_close_request`].
///
/// Close requests consult the pane close policies before allowing primary viewport shutdown.
/// Standard `eframe` owns its event loop and shuts down all its viewports when the root exits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PopOutCloseBehavior {
    /// Include every open pop-out in the primary viewport's close approval and shutdown.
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
    let state = if info.maximized == Some(true) || info.fullscreen == Some(true) {
        ViewportWindowState::Maximized
    } else {
        ViewportWindowState::Normal
    };
    EguiScale::new(pixels_per_point, info.native_pixels_per_point).placement(outer, state)
}

/// Migrates a pre-v0.8.0 pure-egui logical placement into v0.8.0 desktop units.
///
/// Legacy records stored egui points without zoom metadata. Call this once for a known
/// legacy logical record, supplying the egui zoom and native display scale at save time.
/// The origin and size are multiplied by the zoom to obtain system logical points.
/// The native scale is recorded separately for conversion to physical pixels.
///
/// # Errors
/// Returns an error for physical placements, non-positive or non-finite scales, or
/// bounds that overflow during conversion.
pub fn migrate_legacy_egui_placement(
    placement: ViewportPlacement,
    legacy_zoom: f32,
    native_scale: f32,
) -> Result<ViewportPlacement, DockError> {
    if placement.coordinate_space != ViewportCoordinateSpace::Logical {
        return Err(DockError::InvalidLayout(
            "legacy egui placement must use logical coordinates",
        ));
    }
    if !legacy_zoom.is_finite() || legacy_zoom <= 0.0 {
        return Err(DockError::InvalidLayout(
            "legacy egui zoom must be finite and positive",
        ));
    }
    let factor = f64::from(legacy_zoom);
    let bounds = PhysicalRect::new(
        placement.bounds.x() * factor,
        placement.bounds.y() * factor,
        placement.bounds.width() * factor,
        placement.bounds.height() * factor,
    )?;
    ViewportPlacement::new(
        bounds,
        ViewportCoordinateSpace::Logical,
        f64::from(native_scale),
        placement.state,
    )
}

/// Desktop coordinates count physical pixels on Win32/X11 and logical points on `AppKit`.
/// In both cases the backing scale stored in a placement excludes egui zoom.
#[derive(Clone, Copy)]
pub(crate) struct EguiScale(ZoomedScale);

impl EguiScale {
    fn new(ppp: f32, native: Option<f32>) -> Self {
        Self(ZoomedScale::new(
            f64::from(ppp),
            native.map(f64::from),
            cfg!(target_os = "macos"),
        ))
    }

    pub(crate) fn current(ctx: &egui::Context) -> Self {
        Self::new(ctx.pixels_per_point(), ctx.native_pixels_per_point())
    }

    pub(crate) fn units(self) -> f64 {
        self.0.desktop_units()
    }

    pub(crate) fn placement(
        self,
        outer: Rect,
        state: ViewportWindowState,
    ) -> Option<ViewportPlacement> {
        let rect = LogicalRect::new(
            f64::from(outer.min.x),
            f64::from(outer.min.y),
            f64::from(outer.width()),
            f64::from(outer.height()),
        )
        .ok()?;
        self.0.outer_to_placement(rect, state).ok()
    }
}

/// Best available bounds for the host monitor using egui-only geometry. When the host is on a
/// monitor with an unknown origin, its window bounds provide a known reachable region.
pub(crate) fn fallback_monitor_bounds(info: &ViewportInfo) -> Option<Rect> {
    let host = info
        .outer_rect
        .or(info.inner_rect)
        .filter(|rect| rect.is_positive() && rect.is_finite())
        .and_then(|rect| {
            LogicalRect::new(
                f64::from(rect.min.x),
                f64::from(rect.min.y),
                f64::from(rect.width()),
                f64::from(rect.height()),
            )
            .ok()
        });
    let monitor_size = info
        .monitor_size
        .filter(|size| size.x > 0.0 && size.y > 0.0 && size.is_finite())
        .and_then(|size| LogicalSize::new(f64::from(size.x), f64::from(size.y)).ok());
    ZoomedScale::fallback_monitor_rect(host, monitor_size).map(|rect| {
        Rect::from_min_size(
            Pos2::new(rect.x() as f32, rect.y() as f32),
            Vec2::new(rect.width() as f32, rect.height() as f32),
        )
    })
}

/// Converts durable outer bounds into egui points for a host without native window access.
/// Clamp to the known reachable desktop area when one is available.
#[must_use]
pub(crate) fn placement_to_egui_rect(
    placement: ViewportPlacement,
    scale: EguiScale,
    monitor_bounds: Option<Rect>,
) -> (Pos2, Vec2, bool) {
    let monitor = monitor_bounds.and_then(|rect| {
        LogicalRect::new(
            f64::from(rect.min.x),
            f64::from(rect.min.y),
            f64::from(rect.width()),
            f64::from(rect.height()),
        )
        .ok()
    });
    if let Ok((rect, maximized)) = scale.0.placement_to_toolkit_rect(placement, monitor) {
        (
            Pos2::new(rect.x() as f32, rect.y() as f32),
            Vec2::new(rect.width() as f32, rect.height() as f32),
            maximized,
        )
    } else {
        (
            Pos2::ZERO,
            Vec2::new(560.0, 420.0),
            placement.state == ViewportWindowState::Maximized,
        )
    }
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
    scale: EguiScale,
    monitor_bounds: Option<Rect>,
) -> ViewportBuilder {
    let mut builder = ViewportBuilder::default()
        .with_title(title)
        .with_decorations(true)
        .with_resizable(true);
    match initial_placement {
        Some(InitialPopOutPlacement::Saved(placement)) => {
            // The initial size is a hint. Once the viewport is realized, restore the saved
            // outer frame and presentation state using its actual decoration insets or native access.
            let (pos, size, _) = placement_to_egui_rect(placement, scale, monitor_bounds);
            builder = builder.with_position(pos).with_inner_size(size);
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
    unit_scale: f64,
    native_managed: bool,
) -> ViewportBuilder {
    let builder = ViewportBuilder::default()
        .with_title(title)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_mouse_passthrough(true)
        .with_taskbar(false)
        .with_active(false)
        .with_visible(visible);
    if native_managed {
        return builder;
    }
    builder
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
static DRAG_MONITOR_CACHE: LazyLock<MonitorCache> = LazyLock::new(MonitorCache::default);

pub(crate) fn invalidate_monitor_cache() {
    #[cfg(feature = "native-multiview")]
    DRAG_MONITOR_CACHE.invalidate();
}

#[cfg(feature = "native-multiview")]
const fn to_window_presentation(state: NativeWindowState) -> WindowPresentation {
    match state {
        NativeWindowState::Normal => WindowPresentation::Normal,
        NativeWindowState::Maximized => WindowPresentation::Maximized,
        NativeWindowState::Minimized => WindowPresentation::Minimized,
    }
}

/// Queries durable native [`ViewportPlacement`] via `dockspace_os` when `handles` yields a live
/// window handle.
#[cfg(feature = "native-multiview")]
pub(crate) fn native_viewport_placement(
    viewport: ViewportId,
    native_pixels_per_point: f32,
    handles: &impl NativeViewportHandles,
) -> Option<ObservedPlacement> {
    let native = handles.window_placement_snapshot(viewport)?;
    let snapshot = NativePlacementSnapshot {
        state: to_window_presentation(native.state),
        normal_bounds: native.normal_bounds,
        desktop_logical: native.desktop_coordinates_are_logical,
    };
    Some(observe_native_placement(
        snapshot,
        f64::from(native_pixels_per_point),
    ))
}

/// Places a realized viewport directly in the target monitor's native desktop coordinates.
#[cfg(feature = "native-multiview")]
pub(crate) enum NativePlacementUpdate {
    Unavailable,
    Retry,
    Applied(ViewportPlacement),
}

#[cfg(feature = "native-multiview")]
pub(crate) fn apply_native_viewport_placement(
    viewport: ViewportId,
    placement: ViewportPlacement,
    handles: &impl NativeViewportHandles,
) -> NativePlacementUpdate {
    let snapshot = handles.window_placement_snapshot(viewport);
    let desktop_logical = snapshot.map_or_else(
        || dockspace_os::capabilities().desktop_coordinates_are_logical,
        |snapshot| snapshot.desktop_coordinates_are_logical,
    );
    let monitors = handles.placement_monitor_work_areas();
    let Ok(Some(resolved)) = resolve_native_placement(placement, &monitors, desktop_logical, false)
    else {
        return NativePlacementUpdate::Unavailable;
    };
    let current_state = snapshot.map(|s| to_window_presentation(s.state));
    let plan = plan_native_placement_apply(resolved, current_state);
    match handles.set_window_placement(viewport, plan.bounds, plan.applied_placement.state) {
        Some(true) => NativePlacementUpdate::Applied(plan.applied_placement),
        Some(false) => NativePlacementUpdate::Retry,
        None => NativePlacementUpdate::Unavailable,
    }
}

/// Returns whether a configured provisional window must reapply native passthrough/bounds
/// because the X11 display connection generation changed while the preview remained steady.
#[cfg(feature = "native-multiview")]
pub(crate) fn provisional_needs_x11_reapply(
    state: &ProvisionalWindowState,
    current_generation: u64,
) -> bool {
    state.native_configured && state.connection_generation != current_generation
}

#[cfg(feature = "native-multiview")]
fn finish_provisional_delta(
    target: ProvisionalTarget,
    report: dockspace_os::ProvisionalApplyReport,
    state: &mut ProvisionalWindowState,
) -> bool {
    let ok = report.all_ok() && (!target.passthrough || state.native_configured);
    if !ok {
        *state = ProvisionalWindowState::default();
    }
    ok
}

#[cfg(all(test, feature = "native-multiview"))]
fn apply_provisional_with_backend(
    backend: &mut dyn dockspace_os::ProvisionalBackend,
    target: ProvisionalTarget,
    state: &mut ProvisionalWindowState,
) -> bool {
    let desired = ProvisionalWindowDesired {
        placement: Some(target.bounds),
        visible: Some(target.visible),
        passthrough: Some(target.passthrough),
    };
    let report = dockspace_os::apply_provisional_delta_with(backend, state, desired);
    finish_provisional_delta(target, report, state)
}

/// Applies provisional preview geometry, visibility, and passthrough while retaining
/// [`ProvisionalWindowState`] across frames when a live native [`WindowHandle`] is available,
/// falling back to [`NativeViewportHandles::update_provisional_window`] for custom backends.
#[cfg(feature = "native-multiview")]
pub(crate) fn apply_provisional_window_update(
    handles: &impl NativeViewportHandles,
    viewport: ViewportId,
    target: ProvisionalTarget,
    state: &mut ProvisionalWindowState,
) -> bool {
    if let Some(ok) = handles.with_window_handle(viewport, |handle| {
        let desired = ProvisionalWindowDesired {
            placement: Some(target.bounds),
            visible: Some(target.visible),
            passthrough: Some(target.passthrough),
        };
        let report = apply_provisional_delta(handle, state, desired);
        finish_provisional_delta(target, report, state)
    }) {
        return ok;
    }
    let generation = dockspace_os::x11_connection_generation();
    let configured = handles.update_provisional_window(
        viewport,
        target.bounds,
        target.visible,
        state.native_configured && state.connection_generation == generation,
    );
    if configured {
        state.placement = Some(target.bounds);
        state.visible = Some(target.visible);
        state.passthrough = Some(target.passthrough);
        state.native_configured = target.passthrough;
        state.connection_generation = generation;
    } else {
        *state = ProvisionalWindowState::default();
    }
    configured
}

/// Per-surface geometry recorded during each `egui` pass for desktop drag hit-testing.
#[cfg(feature = "native-multiview")]
#[derive(Clone, Copy, Debug)]
pub(crate) struct TrackedSurfaceRect {
    pub(crate) viewport_id: ViewportId,
    /// Dockspace widget rect in viewport-local egui points.
    pub(crate) widget_rect: Rect,
    pub(crate) pixels_per_point: f32,
    pub(crate) native_pixels_per_point: Option<f32>,
    pub(crate) is_focused: bool,
}

#[cfg(feature = "native-multiview")]
fn untracked_window_hit(
    key: Option<NativeWindowKey>,
    handles: &(impl NativeViewportHandles + ?Sized),
) -> NativeWindowHit {
    match key {
        Some(key) if handles.is_own_window(key) => NativeWindowHit::OwnChrome,
        Some(_) => NativeWindowHit::Foreign,
        None => NativeWindowHit::Desktop,
    }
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
    let mut hit = None;
    let mut windows = BTreeMap::new();
    for &viewport in viewports {
        // A registered window with temporarily missing geometry still occludes the desktop.
        if let Some((key, geometry)) = handles.with_window_handle(viewport, |wh| {
            let geometry = dockspace_os::window_geometry(wh);
            (
                geometry
                    .map(|g| g.key)
                    .or_else(|| NativeWindowKey::from_handle(wh)),
                geometry,
            )
        }) {
            if top_key.is_some() && key == top_key {
                hit = Some(NativeWindowHit::Viewport(viewport));
            }
            if let Some(g) = geometry {
                windows.insert(
                    viewport,
                    NativeWindowGeometry {
                        outer_bounds: g.outer_bounds,
                        client_origin: g.client_origin,
                    },
                );
            }
        }
    }
    Some(NativeDesktopSnapshot {
        cursor,
        hit: hit.unwrap_or_else(|| untracked_window_hit(top_key, handles)),
        monitors: DRAG_MONITOR_CACHE.get_or_refresh(),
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
    let snapshot = handles.desktop_snapshot(&ids, provisional_viewport)?;
    // Custom bridges expose egui identities, not transferable raw handles. Use a
    // frame-local key for each viewport and let the shared sampler map the geometry.
    let key = |id: ViewportId| NativeWindowKey::from_raw(id.0.value());
    let mut probes = Vec::with_capacity(surfaces.len());
    for (&surface, t) in surfaces {
        let r = t.widget_rect;
        let Ok(bounds) = LogicalRect::new(
            r.min.x.into(),
            r.min.y.into(),
            r.width().into(),
            r.height().into(),
        ) else {
            continue;
        };
        let ppp = f64::from(t.pixels_per_point);
        let scale = t
            .native_pixels_per_point
            .and_then(|v| ScaleFactor::new(v.into()).ok())
            .unwrap_or(ScaleFactor::new(ppp).ok()?);
        let mut probe = WindowProbe::new(surface, bounds, scale);
        probe.key = Some(key(t.viewport_id));
        probe.geometry =
            snapshot
                .windows
                .get(&t.viewport_id)
                .map(|g| dockspace_os::NativeWindowGeometry {
                    key: key(t.viewport_id),
                    client_origin: g.client_origin,
                    outer_bounds: g.outer_bounds,
                });
        probe.desktop_unit_scale = Some(
            ScaleFactor::new(if snapshot.coordinates_are_logical {
                ppp / scale.get()
            } else {
                ppp
            })
            .ok()?,
        );
        probe.mounted_size = Some(bounds.size());
        probe.is_focused = t.is_focused;
        probe.is_excluded = Some(t.viewport_id) == provisional_viewport;
        probes.push(probe);
    }
    let mut input = DesktopSampler::default().sample_with(&probes, &snapshot)?;
    // Own application chrome may belong to an untracked settings window.
    if matches!(
        snapshot.hit,
        NativeWindowHit::OwnChrome | NativeWindowHit::Viewport(_)
    ) && input.hovered_surface.is_none()
    {
        input.over_own_chrome = true;
    }
    input.over_foreign_window = snapshot.hit == NativeWindowHit::Foreign;
    input.monitors = snapshot.monitors;
    Some(input)
}

#[cfg(feature = "native-multiview")]
impl DesktopProbeBackend for NativeDesktopSnapshot {
    fn desktop_cursor_position(&self) -> Option<PhysicalPoint> {
        Some(self.cursor)
    }
    fn desktop_coordinates_are_logical(&self) -> bool {
        self.coordinates_are_logical
    }
    fn window_at_desktop_point(
        &self,
        _: PhysicalPoint,
        exclude: &[NativeWindowKey],
    ) -> Option<NativeWindowKey> {
        if let NativeWindowHit::Viewport(id) = self.hit {
            let key = NativeWindowKey::from_raw(id.0.value());
            return (!exclude.contains(&key)).then_some(key);
        }
        None
    }
    // The snapshot already owns the host's monitor sample, moved into the result above.
    fn monitor_work_areas(&self) -> MonitorProbeResult {
        MonitorProbeResult::Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::ViewportCommand;

    #[test]
    fn legacy_egui_placement_converts_zoom_once_and_preserves_window_state() {
        let old =
            ViewportPlacement::logical(PhysicalRect::new(-20.0, 40.0, 600.0, 400.0).unwrap(), 1.5)
                .unwrap()
                .with_state(ViewportWindowState::Maximized);
        for native in [1.0, 2.0] {
            let migrated = migrate_legacy_egui_placement(old, 1.5, native).unwrap();
            assert_eq!(migrated.coordinate_space, ViewportCoordinateSpace::Logical);
            assert_eq!(
                migrated.bounds,
                PhysicalRect::new(-30.0, 60.0, 900.0, 600.0).unwrap()
            );
            assert_eq!(migrated.scale_factor, f64::from(native));
            let ppp = native * 1.5;
            let (pos, size, maximized) =
                placement_to_egui_rect(migrated, EguiScale::new(ppp, Some(native)), None);
            assert!(maximized);
            assert_eq!(pos, Pos2::new(-20.0, 40.0));
            assert_eq!(size.x * ppp, 900.0 * native);
        }
        for invalid in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(migrate_legacy_egui_placement(old, invalid, 1.0).is_err());
            assert!(migrate_legacy_egui_placement(old, 1.5, invalid).is_err());
        }
        assert!(
            migrate_legacy_egui_placement(ViewportPlacement::physical(old.bounds), 1.5, 1.0)
                .is_err()
        );
    }

    #[test]
    fn native_managed_provisional_builder_only_updates_non_geometry_properties() {
        let initial_bounds = PhysicalRect::new(1100.0, 100.0, 600.0, 400.0).unwrap();
        let mut builder = provisional_viewport_builder(initial_bounds, "Preview", true, 1.0, false);
        assert!(builder.position.is_some() && builder.inner_size.is_some());

        // Crossing onto a 2x monitor changes the native origin and dimensions of the ghost.
        let target_bounds = PhysicalRect::new(2400.0, 200.0, 1400.0, 900.0).unwrap();
        let native_update = provisional_viewport_builder(target_bounds, "Moved", false, 2.0, true);
        assert_eq!(native_update.position, None);
        assert_eq!(native_update.inner_size, None);
        let (commands, recreate) = builder.patch(native_update);
        assert!(!recreate);
        assert!(commands.contains(&ViewportCommand::Visible(false)));
        assert!(commands.contains(&ViewportCommand::Title("Moved".into())));
        assert!(!commands.iter().any(|command| matches!(
            command,
            ViewportCommand::OuterPosition(_) | ViewportCommand::InnerSize(_)
        )));

        let fallback_update =
            provisional_viewport_builder(target_bounds, "Moved", true, 2.0, false);
        let (commands, _) = builder.patch(fallback_update);
        assert!(commands.iter().any(|command| matches!(
            command,
            ViewportCommand::OuterPosition(_) | ViewportCommand::InnerSize(_)
        )));
    }

    #[test]
    fn fallback_placement_stays_inside_known_host_bounds_when_monitor_origin_is_unknown() {
        let host = Rect::from_min_size(Pos2::new(-1300.0, 120.0), Vec2::new(900.0, 600.0));
        let placement = ViewportPlacement::logical(
            PhysicalRect::new(6000.0, -800.0, 640.0, 480.0).unwrap(),
            1.0,
        )
        .unwrap();
        for monitor_size in [None, Some(Vec2::new(1920.0, 1080.0))] {
            let info = ViewportInfo {
                outer_rect: Some(host),
                monitor_size,
                ..Default::default()
            };
            let (pos, size, _) = placement_to_egui_rect(
                placement,
                EguiScale::new(1.0, None),
                fallback_monitor_bounds(&info),
            );
            assert_eq!(size, Vec2::new(640.0, 480.0));
            assert!(host.contains_rect(Rect::from_min_size(pos, size)));
        }
    }

    #[cfg(feature = "native-multiview")]
    #[test]
    fn non_dock_application_window_suppresses_tear_off() {
        use dockspace::{
            DefaultMetrics, DockLayout, DockNode, DockPolicy, Dockspace, DragCommitOutcome,
            DragHoverState, DragSource, DragUpdate, ItemId, LayoutDirection, LogicalPoint,
            MAIN_SURFACE,
        };

        struct Backend {
            settings: NativeWindowKey,
        }
        impl NativeViewportHandles for Backend {
            fn with_window_handle<R>(
                &self,
                _: ViewportId,
                _: impl FnOnce(WindowHandle<'_>) -> R,
            ) -> Option<R> {
                None
            }

            fn is_own_window(&self, key: NativeWindowKey) -> bool {
                key == self.settings
            }

            fn desktop_snapshot(
                &self,
                _: &[ViewportId],
                _: Option<ViewportId>,
            ) -> Option<NativeDesktopSnapshot> {
                let root = NativeWindowGeometry {
                    outer_bounds: PhysicalRect::new(0.0, 0.0, 600.0, 400.0).unwrap(),
                    client_origin: PhysicalPoint::new(0.0, 0.0).unwrap(),
                };
                Some(NativeDesktopSnapshot {
                    cursor: PhysicalPoint::new(900.0, 100.0).unwrap(),
                    hit: untracked_window_hit(Some(self.settings), self),
                    monitors: vec![],
                    windows: BTreeMap::from([(ViewportId::ROOT, root)]),
                    coordinates_are_logical: false,
                })
            }
        }

        let backend = Backend {
            settings: NativeWindowKey::from_raw(42),
        };
        assert_eq!(
            untracked_window_hit(Some(NativeWindowKey::from_raw(43)), &backend),
            NativeWindowHit::Foreign
        );
        let root = TrackedSurfaceRect {
            viewport_id: ViewportId::ROOT,
            widget_rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0)),
            pixels_per_point: 1.0,
            native_pixels_per_point: None,
            is_focused: true,
        };
        let input =
            sample_desktop_drag(&BTreeMap::from([(MAIN_SURFACE, root)]), None, &backend).unwrap();
        assert!(input.over_own_chrome && !input.over_foreign_window);
        assert_eq!(input.hovered_surface, None);

        let item = ItemId::const_new::<1>();
        let layout = DockLayout::single(DockNode::tabs([item, ItemId::const_new::<2>()]));
        let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
        let source = DragSource::Tab {
            tabs: ds.item_location(item).unwrap().node,
            key: item.into(),
        };
        ds.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
        let update = DragUpdate::desktop(input, LayoutDirection::Ltr, std::time::Duration::ZERO);
        let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
        assert_eq!(status.hover_state, DragHoverState::OwnChrome);
        assert!(status.target.is_none() && ds.drain_effects().is_empty());
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    }

    #[cfg(feature = "native-multiview")]
    #[test]
    fn appkit_cross_window_drop_converts_desktop_points_using_egui_zoom() {
        struct Backend(NativeDesktopSnapshot);
        impl NativeViewportHandles for Backend {
            fn with_window_handle<R>(
                &self,
                _: ViewportId,
                _: impl FnOnce(WindowHandle<'_>) -> R,
            ) -> Option<R> {
                None
            }

            fn desktop_snapshot(
                &self,
                _: &[ViewportId],
                _: Option<ViewportId>,
            ) -> Option<NativeDesktopSnapshot> {
                Some(self.0.clone())
            }
        }

        let source = SurfaceId::const_new::<1>();
        let destination = SurfaceId::const_new::<2>();
        let child = surface_viewport_id(destination, source);
        let source_geometry = NativeWindowGeometry {
            client_origin: PhysicalPoint::new(0.0, 0.0).unwrap(),
            outer_bounds: PhysicalRect::new(0.0, 0.0, 800.0, 650.0).unwrap(),
        };
        let child_geometry = NativeWindowGeometry {
            client_origin: PhysicalPoint::new(1500.0, 200.0).unwrap(),
            outer_bounds: PhysicalRect::new(1492.0, 172.0, 1400.0, 1100.0).unwrap(),
        };
        let source_rect = TrackedSurfaceRect {
            viewport_id: ViewportId::ROOT,
            widget_rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 500.0)),
            pixels_per_point: 1.5,
            native_pixels_per_point: Some(1.0),
            is_focused: true,
        };
        let mut destination_rect = TrackedSurfaceRect {
            viewport_id: child,
            widget_rect: Rect::from_min_size(Pos2::new(30.0, 50.0), Vec2::new(400.0, 300.0)),
            pixels_per_point: 3.0,
            native_pixels_per_point: Some(2.0),
            is_focused: false,
        };
        for (coordinates_are_logical, native_scale, units_per_point) in [
            (true, Some(2.0), 1.5),
            (true, None, 1.0),
            (false, Some(2.0), 3.0),
        ] {
            destination_rect.native_pixels_per_point = native_scale;
            let origin = PhysicalPoint::new(
                1500.0 + 30.0 * units_per_point,
                200.0 + 50.0 * units_per_point,
            )
            .unwrap();
            let backend = Backend(NativeDesktopSnapshot {
                cursor: PhysicalPoint::new(
                    origin.x() + 100.0 * units_per_point,
                    origin.y() + 50.0 * units_per_point,
                )
                .unwrap(),
                hit: NativeWindowHit::Viewport(child),
                monitors: vec![],
                windows: BTreeMap::from([
                    (ViewportId::ROOT, source_geometry),
                    (child, child_geometry),
                ]),
                coordinates_are_logical,
            });
            let input = sample_desktop_drag(
                &BTreeMap::from([(source, source_rect), (destination, destination_rect)]),
                None,
                &backend,
            )
            .unwrap();
            let snapshot = input.viewport(destination).unwrap();
            assert_eq!(snapshot.desktop_unit_scale.get(), units_per_point);
            assert_eq!(
                snapshot.scale_factor.get(),
                f64::from(native_scale.unwrap_or(3.0))
            );
            assert_eq!(
                snapshot
                    .local_to_desktop(input.hovered_local_pos.unwrap())
                    .unwrap(),
                input.cursor
            );
            assert_eq!(input.hovered_surface, Some(destination));
            assert_eq!(
                input.hovered_local_pos,
                Some(dockspace::LogicalPoint::new(100.0, 50.0).unwrap())
            );
            assert!(!input.over_foreign_window && !input.over_own_chrome);
            assert_eq!(
                input.viewport(destination).unwrap().client_bounds,
                PhysicalRect::new(
                    origin.x(),
                    origin.y(),
                    400.0 * units_per_point,
                    300.0 * units_per_point
                )
                .unwrap()
            );
        }
    }

    #[cfg(feature = "native-multiview")]
    struct RecordingProvisionalBackend {
        generation: u64,
        fail_next_placement: bool,
        passthrough_calls: Vec<bool>,
        placement_calls: Vec<PhysicalRect>,
        visibility_calls: Vec<bool>,
    }

    #[cfg(feature = "native-multiview")]
    impl RecordingProvisionalBackend {
        fn new(generation: u64) -> Self {
            Self {
                generation,
                fail_next_placement: false,
                passthrough_calls: Vec::new(),
                placement_calls: Vec::new(),
                visibility_calls: Vec::new(),
            }
        }
    }

    #[cfg(feature = "native-multiview")]
    impl dockspace_os::ProvisionalBackend for RecordingProvisionalBackend {
        fn connection_generation(&self) -> u64 {
            self.generation
        }

        fn set_passthrough(&mut self, enabled: bool) -> dockspace_os::ApplyStatus {
            self.passthrough_calls.push(enabled);
            dockspace_os::ApplyStatus::Applied
        }

        fn set_placement(&mut self, placement: PhysicalRect) -> dockspace_os::ApplyStatus {
            self.placement_calls.push(placement);
            if std::mem::take(&mut self.fail_next_placement) {
                dockspace_os::ApplyStatus::Failed
            } else {
                dockspace_os::ApplyStatus::Applied
            }
        }

        fn set_visible(&mut self, visible: bool) -> dockspace_os::ApplyStatus {
            self.visibility_calls.push(visible);
            dockspace_os::ApplyStatus::Applied
        }
    }

    #[cfg(feature = "native-multiview")]
    #[test]
    fn failed_native_move_resets_state_and_reapplies_previous_bounds_on_return() {
        let b1 = PhysicalRect::new(100.0, 120.0, 400.0, 300.0).unwrap();
        let b2 = PhysicalRect::new(340.0, 260.0, 400.0, 300.0).unwrap();
        let mut backend = RecordingProvisionalBackend::new(0);
        let mut state = ProvisionalWindowState::default();

        let target_b1 = ProvisionalTarget {
            bounds: b1,
            visible: true,
            passthrough: true,
        };
        assert!(apply_provisional_with_backend(
            &mut backend,
            target_b1,
            &mut state
        ));
        assert!(state.native_configured);
        assert_eq!(state.placement, Some(b1));
        assert_eq!(backend.placement_calls, vec![b1]);

        // Simulate a transient native move failure to B2; viewports.rs then falls back to
        // egui's builder geometry (`native_configured == false`), so native state must reset.
        backend.fail_next_placement = true;
        let target_b2 = ProvisionalTarget {
            bounds: b2,
            visible: true,
            passthrough: true,
        };
        assert!(!apply_provisional_with_backend(
            &mut backend,
            target_b2,
            &mut state
        ));
        assert_eq!(state, ProvisionalWindowState::default());

        // When the cursor later returns to B1, native placement MUST NOT be skipped.
        assert!(apply_provisional_with_backend(
            &mut backend,
            target_b1,
            &mut state
        ));
        assert!(state.native_configured);
        assert_eq!(state.placement, Some(b1));
        assert_eq!(backend.placement_calls, vec![b1, b2, b1]);
        assert_eq!(backend.passthrough_calls, vec![true, true]);
    }

    #[cfg(feature = "native-multiview")]
    #[test]
    fn provisional_passthrough_false_succeeds_without_retry_spin() {
        use dockspace_host::windows::{ProvisionalCoordinator, ProvisionalTransition};

        let bounds = PhysicalRect::new(80.0, 90.0, 360.0, 240.0).unwrap();
        let mut backend = RecordingProvisionalBackend::new(0);
        let mut state = ProvisionalWindowState::default();
        let mut coordinator = ProvisionalCoordinator::new(SurfaceId::const_new::<2>(), bounds);
        coordinator.set_native_managed(true);

        let initial = coordinator.pending_target().expect("initial target");
        assert!(apply_provisional_with_backend(
            &mut backend,
            initial,
            &mut state
        ));
        assert_eq!(
            coordinator.record_apply_result(initial, true, false),
            ProvisionalTransition::Steady
        );

        let interactive = ProvisionalTarget {
            bounds,
            visible: false,
            passthrough: false,
        };
        let ok = apply_provisional_with_backend(&mut backend, interactive, &mut state);
        assert!(ok, "valid passthrough: false must report success");
        assert!(!state.native_configured);
        assert_eq!(state.passthrough, Some(false));
        assert_eq!(
            coordinator.record_apply_result(interactive, ok, false),
            ProvisionalTransition::Steady
        );
    }

    #[cfg(feature = "native-multiview")]
    #[test]
    fn x11_reconnect_on_steady_frame_reapplies_passthrough_and_bounds() {
        use dockspace_host::windows::{ProvisionalCoordinator, ProvisionalTransition};

        let bounds = PhysicalRect::new(200.0, 150.0, 420.0, 280.0).unwrap();
        let mut backend = RecordingProvisionalBackend::new(1);
        let mut state = ProvisionalWindowState::default();
        let mut coordinator = ProvisionalCoordinator::new(SurfaceId::const_new::<2>(), bounds);
        coordinator.set_native_managed(true);

        let initial = coordinator.pending_target().expect("initial target");
        assert!(apply_provisional_with_backend(
            &mut backend,
            initial,
            &mut state
        ));
        assert_eq!(
            coordinator.record_apply_result(initial, true, false),
            ProvisionalTransition::Steady
        );
        assert_eq!(coordinator.pending_target(), None);
        assert!(!provisional_needs_x11_reapply(&state, 1));

        // X11 reconnects while the pointer is stationary (`pending_target()` remains `None`).
        backend.generation = 2;
        assert!(provisional_needs_x11_reapply(&state, backend.generation));
        let target = coordinator
            .pending_target()
            .or_else(|| {
                provisional_needs_x11_reapply(&state, backend.generation)
                    .then(|| coordinator.desired())
            })
            .expect("x11 reconnect must force reapply on steady frame");
        assert!(apply_provisional_with_backend(
            &mut backend,
            target,
            &mut state
        ));
        assert_eq!(state.connection_generation, 2);
        assert!(state.native_configured);
        assert!(!provisional_needs_x11_reapply(&state, 2));
        assert_eq!(backend.passthrough_calls, vec![true, true]);
        assert_eq!(backend.placement_calls, vec![bounds, bounds]);
        assert_eq!(backend.visibility_calls, vec![true, true]);
    }
}
