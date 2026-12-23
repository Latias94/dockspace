//! One-frame desktop hit testing and surface geometry.

use std::time::Instant;

use dockspace::{
    DesktopDragInput, LogicalRect, LogicalSize, PhysicalPoint, ScaleFactor, SurfaceId,
    ViewportSnapshot,
};
use raw_window_handle::WindowHandle;

use crate::{MonitorCache, MonitorProbeResult, NativeWindowGeometry, NativeWindowKey};

/// A window borrowed for one desktop sample. Supply either a live handle or
/// a key and optional geometry captured while the host window was borrowed.
#[derive(Clone, Copy, Debug)]
pub struct WindowProbe<'a> {
    /// Dockable surface in this window.
    pub surface: SurfaceId,
    /// Short-lived native handle. Never retained by [`DesktopSampler`].
    pub handle: Option<WindowHandle<'a>>,
    /// Explicit window identity, including for unmapped or retiring windows.
    pub key: Option<NativeWindowKey>,
    /// Optional geometry captured by the host for this frame.
    pub geometry: Option<NativeWindowGeometry>,
    /// Docking element bounds relative to the client origin, before normalization.
    pub logical_bounds: LogicalRect,
    /// Backing pixel density.
    pub scale_factor: ScaleFactor,
    /// Optional desktop units per logical unit for hosts with additional UI zoom.
    pub desktop_unit_scale: Option<ScaleFactor>,
    /// Measured surface size, used when within core's rounding tolerance.
    pub mounted_size: Option<LogicalSize>,
    /// Whether this window has keyboard focus.
    pub is_focused: bool,
    /// Exclude preview and retiring windows from both hit testing and viewports.
    pub is_excluded: bool,
}

impl WindowProbe<'_> {
    /// Creates a probe with no native identity. Set the handle, key or geometry before sampling.
    #[must_use]
    pub fn new(surface: SurfaceId, logical_bounds: LogicalRect, scale_factor: ScaleFactor) -> Self {
        Self {
            surface,
            logical_bounds,
            scale_factor,
            handle: None,
            key: None,
            geometry: None,
            desktop_unit_scale: None,
            mounted_size: None,
            is_focused: false,
            is_excluded: false,
        }
    }

    fn viewport(&self, geometry: NativeWindowGeometry, logical: bool) -> Option<ViewportSnapshot> {
        let bounds = self.logical_bounds;
        if bounds.width() == 0.0
            || bounds.height() == 0.0
            || geometry.outer_bounds.width() == 0.0
            || geometry.outer_bounds.height() == 0.0
        {
            return None;
        }
        let units = self.desktop_unit_scale.unwrap_or(if logical {
            ScaleFactor::ONE
        } else {
            self.scale_factor
        });
        ViewportSnapshot::from_client_origin_and_element(
            self.surface,
            geometry.outer_bounds,
            geometry.client_origin,
            bounds,
            None,
            self.scale_factor,
            units,
            self.is_focused,
        )
        .ok()
    }
}

/// Queries needed to resolve one desktop sample. All handles are frame-local.
pub trait DesktopProbeBackend {
    /// Changes whenever a disconnect or reconnect invalidates native identities.
    fn connection_generation(&self) -> u64 {
        0
    }
    /// Returns the global cursor, or none when desktop dragging is unavailable.
    fn desktop_cursor_position(&self) -> Option<PhysicalPoint>;
    /// Returns true for logical desktop coordinates such as `AppKit` points.
    fn desktop_coordinates_are_logical(&self) -> bool;
    /// Finds the first window under the pointer after skipping all excluded keys.
    fn window_at_desktop_point(
        &self,
        point: PhysicalPoint,
        exclude: &[NativeWindowKey],
    ) -> Option<NativeWindowKey>;
    /// Enumerates the current desktop displays on a cache miss.
    fn monitor_work_areas(&self) -> MonitorProbeResult;
    /// Resolves identity independently of geometry.
    fn window_key(&self, window: &WindowProbe<'_>) -> Option<NativeWindowKey> {
        window
            .key
            .or_else(|| window.geometry.map(|g| g.key))
            .or_else(|| window.handle.and_then(NativeWindowKey::from_handle))
    }
    /// Queries a non-excluded window's geometry, if available.
    fn window_geometry(&self, window: &WindowProbe<'_>) -> Option<NativeWindowGeometry> {
        window
            .geometry
            .or_else(|| window.handle.and_then(crate::window_geometry))
    }
}

/// Live OS implementation of [`DesktopProbeBackend`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemDesktopProbe;

impl DesktopProbeBackend for SystemDesktopProbe {
    fn connection_generation(&self) -> u64 {
        crate::x11_connection_generation()
    }
    fn desktop_cursor_position(&self) -> Option<PhysicalPoint> {
        if !crate::capabilities().supports_live_tear_off() {
            return None;
        }
        crate::desktop_cursor_position()
    }
    fn desktop_coordinates_are_logical(&self) -> bool {
        cfg!(target_os = "macos")
    }
    fn window_at_desktop_point(
        &self,
        point: PhysicalPoint,
        exclude: &[NativeWindowKey],
    ) -> Option<NativeWindowKey> {
        crate::window_at_desktop_point(point, exclude)
    }
    fn monitor_work_areas(&self) -> MonitorProbeResult {
        let monitors = crate::monitor_work_areas();
        if monitors.is_empty() {
            MonitorProbeResult::Unavailable
        } else {
            MonitorProbeResult::Available(monitors)
        }
    }
}

/// Samples a single desktop. Only monitor work areas persist across frames.
///
/// ```no_run
/// use dockspace::{DesktopDragInput, LogicalRect, ScaleFactor, MAIN_SURFACE};
/// use dockspace_os::{DesktopSampler, WindowProbe};
/// use raw_window_handle::HasWindowHandle;
///
/// fn sample_main(sampler: &DesktopSampler, window: &impl HasWindowHandle,
///                bounds: LogicalRect, scale: ScaleFactor) -> Option<DesktopDragInput> {
///     let mut probe = WindowProbe::new(MAIN_SURFACE, bounds, scale);
///     probe.handle = Some(window.window_handle().ok()?);
///     sampler.sample(&[probe])
/// }
/// ```
#[derive(Debug, Default)]
pub struct DesktopSampler {
    /// Cached work areas. Invalidate when the host reports a display change.
    pub monitors: MonitorCache,
}

impl DesktopSampler {
    /// Returns surface-local input, or none to fall back to local dragging.
    /// Pass the result directly to core without further normalization.
    #[must_use]
    pub fn sample(&self, windows: &[WindowProbe<'_>]) -> Option<DesktopDragInput> {
        self.sample_with(windows, &SystemDesktopProbe)
    }

    /// Samples with a custom backend. Supply one live probe per surface plus any
    /// excluded windows. A key without geometry can still identify host chrome.
    #[must_use]
    pub fn sample_with(
        &self,
        windows: &[WindowProbe<'_>],
        backend: &dyn DesktopProbeBackend,
    ) -> Option<DesktopDragInput> {
        let cursor = backend.desktop_cursor_position()?;
        let generation = backend.connection_generation();
        let mut own = Vec::with_capacity(windows.len());
        let mut excluded = Vec::new();
        for window in windows {
            if let Some(key) = backend.window_key(window) {
                if window.is_excluded {
                    excluded.push(key);
                } else {
                    own.push((key, window));
                }
            }
        }
        let top = backend.window_at_desktop_point(cursor, &excluded);
        // A transport error can look like a successful hit on empty desktop.
        if generation != backend.connection_generation() {
            return None;
        }
        let own_hit = own.iter().any(|(key, _)| Some(*key) == top);
        let logical = backend.desktop_coordinates_are_logical();
        let mut viewports = Vec::with_capacity(own.len());
        let mut hovered = None;
        for &(key, window) in &own {
            let Some(geometry) = backend.window_geometry(window).filter(|g| g.key == key) else {
                continue;
            };
            let Some(viewport) = window.viewport(geometry, logical) else {
                continue;
            };
            if Some(key) == top && viewport.contains_desktop_point(cursor) {
                hovered = Some((viewport.surface, viewport.desktop_to_local(cursor).ok()?));
            }
            viewports.push(viewport);
        }
        if viewports.is_empty() {
            return None;
        }
        let monitors = self
            .monitors
            .get_or_refresh_with(Instant::now(), || backend.monitor_work_areas())
            .into_monitors();
        if generation != backend.connection_generation() {
            return None;
        }
        let input = DesktopDragInput {
            cursor,
            hovered_surface: hovered.map(|(surface, _)| surface),
            hovered_local_pos: hovered.map(|(_, point)| point),
            over_foreign_window: top.is_some() && !own_hit,
            over_own_chrome: own_hit && hovered.is_none(),
            monitors,
            viewports,
        };
        Some(input.normalize_surface_local(|surface| {
            own.iter()
                .find(|(_, w)| w.surface == surface)?
                .1
                .mounted_size
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::{LogicalPoint, MAIN_SURFACE, PhysicalRect};

    struct Desktop {
        logical: bool,
        cursor: Option<PhysicalPoint>,
        stacking: Vec<u64>,
        generation: std::cell::Cell<u64>,
        connect_on_cursor: std::cell::Cell<bool>,
        disconnect: std::cell::Cell<bool>,
        reconnect_on_geometry: std::cell::Cell<bool>,
    }

    impl DesktopProbeBackend for Desktop {
        fn connection_generation(&self) -> u64 {
            self.generation.get()
        }
        fn desktop_cursor_position(&self) -> Option<PhysicalPoint> {
            if self.connect_on_cursor.take() {
                self.generation.set(self.generation.get() + 1);
            }
            self.cursor
        }
        fn desktop_coordinates_are_logical(&self) -> bool {
            self.logical
        }
        fn window_at_desktop_point(
            &self,
            point: PhysicalPoint,
            exclude: &[NativeWindowKey],
        ) -> Option<NativeWindowKey> {
            assert_eq!(Some(point), self.cursor);
            if self.disconnect.take() {
                self.generation.set(self.generation.get() + 2);
                return None;
            }
            self.stacking
                .iter()
                .copied()
                .map(NativeWindowKey::from_raw)
                .find(|key| !exclude.contains(key))
        }
        fn monitor_work_areas(&self) -> MonitorProbeResult {
            MonitorProbeResult::Unavailable
        }
        fn window_geometry(&self, window: &WindowProbe<'_>) -> Option<NativeWindowGeometry> {
            assert!(!window.is_excluded);
            if self.reconnect_on_geometry.take() {
                self.generation.set(self.generation.get() + 2);
            }
            window.geometry
        }
    }

    fn desktop(stacking: &[u64]) -> Desktop {
        Desktop {
            logical: false,
            cursor: PhysicalPoint::new(-40.0, 80.0).ok(),
            stacking: stacking.to_vec(),
            generation: 1.into(),
            connect_on_cursor: false.into(),
            disconnect: false.into(),
            reconnect_on_geometry: false.into(),
        }
    }

    fn window() -> WindowProbe<'static> {
        let mut w = WindowProbe::new(
            MAIN_SURFACE,
            LogicalRect::new(10.0, 20.0, 100.0, 90.0).unwrap(),
            ScaleFactor::new(2.0).unwrap(),
        );
        w.geometry = Some(NativeWindowGeometry {
            key: NativeWindowKey::from_raw(1),
            outer_bounds: PhysicalRect::new(-110.0, 0.0, 500.0, 400.0).unwrap(),
            client_origin: PhysicalPoint::new(-100.0, 20.0).unwrap(),
        });
        w.is_focused = true;
        w
    }

    #[test]
    fn disconnect_and_reconnect_during_hit_test_discards_the_frame() {
        let sampler = DesktopSampler::default();
        let backend = desktop(&[1]);
        backend.disconnect.set(true);
        assert!(sampler.sample_with(&[window()], &backend).is_none());
        let next = sampler.sample_with(&[window()], &backend).unwrap();
        assert_eq!(next.hovered_surface, Some(MAIN_SURFACE));
    }

    #[test]
    fn geometry_from_a_new_connection_cannot_validate_an_old_hit() {
        let sampler = DesktopSampler::default();
        let backend = desktop(&[1]);
        backend.reconnect_on_geometry.set(true);
        assert!(sampler.sample_with(&[window()], &backend).is_none());
        assert!(sampler.sample_with(&[window()], &backend).is_some());
    }

    #[test]
    fn backing_scale_and_desktop_units_are_independent_and_origin_is_removed_once() {
        let sampler = DesktopSampler::default();
        for (logical, zoom, units, x, y) in [
            (false, None, 2.0, 20.0, 10.0),
            (true, None, 1.0, 50.0, 40.0),
            (true, Some(1.5), 1.5, 30.0, 20.0),
        ] {
            let mut w = window();
            w.desktop_unit_scale = zoom.map(|z| ScaleFactor::new(z).unwrap());
            let sample = sampler
                .sample_with(
                    &[w],
                    &Desktop {
                        logical,
                        ..desktop(&[1])
                    },
                )
                .unwrap();
            assert_eq!(sample.hovered_surface, Some(MAIN_SURFACE));
            assert_eq!(sample.hovered_local_pos, LogicalPoint::new(x, y).ok());
            assert!(!sample.over_own_chrome && !sample.over_foreign_window);
            let v = sample.viewport(MAIN_SURFACE).unwrap();
            assert_eq!(v.logical_bounds.min(), LogicalPoint::ZERO);
            assert_eq!(v.desktop_unit_scale, ScaleFactor::new(units).unwrap());
            assert_eq!(v.scale_factor, w.scale_factor);
            assert!(v.is_focused);
        }
    }

    #[test]
    fn excluded_keys_do_not_occlude_or_supply_mounted_size() {
        let mut w = window();
        let mut ghost = w;
        ghost.geometry = None;
        ghost.key = Some(NativeWindowKey::from_raw(2));
        ghost.is_excluded = true;
        for (width, expected) in [(100.0005, 100.0005), (100.002, 100.0)] {
            w.mounted_size = LogicalSize::new(width, 90.0).ok();
            let sample = DesktopSampler::default()
                .sample_with(&[ghost, w], &desktop(&[2, 1]))
                .unwrap();
            assert_eq!(sample.hovered_surface, Some(MAIN_SURFACE));
            assert_eq!(sample.viewports.len(), 1);
            assert_eq!(
                sample.viewports[0].logical_bounds.size(),
                LogicalSize::new(expected, 90.0).unwrap()
            );
        }
    }

    #[test]
    fn missing_geometry_is_own_chrome_even_above_another_surface() {
        let mut other = window();
        other.key = Some(NativeWindowKey::from_raw(2));
        other.geometry = None;
        let sampler = DesktopSampler::default();
        for (stack, own, foreign) in [
            (&[2, 1][..], true, false),
            (&[3, 1], false, true),
            (&[], false, false),
        ] {
            let sample = sampler
                .sample_with(&[window(), other], &desktop(stack))
                .unwrap();
            assert_eq!(
                (sample.over_own_chrome, sample.over_foreign_window),
                (own, foreign)
            );
            assert_eq!(sample.hovered_surface, None);
            assert_eq!(sample.hovered_local_pos, None);
        }
        let chrome = Desktop {
            cursor: PhysicalPoint::new(-100.0, 10.0).ok(),
            ..desktop(&[1])
        };
        assert!(
            sampler
                .sample_with(&[window()], &chrome)
                .unwrap()
                .over_own_chrome
        );
    }

    #[test]
    fn no_trusted_viewport_or_cursor_falls_back_to_local_dragging() {
        let sampler = DesktopSampler::default();
        let mut w = window();
        assert!(
            sampler
                .sample_with(
                    &[w],
                    &Desktop {
                        cursor: None,
                        ..desktop(&[])
                    }
                )
                .is_none()
        );
        w.key = Some(NativeWindowKey::from_raw(2));
        assert!(sampler.sample_with(&[w], &desktop(&[2])).is_none());
        w.geometry = None;
        assert!(sampler.sample_with(&[w], &desktop(&[2])).is_none());
        assert!(sampler.sample_with(&[], &desktop(&[])).is_none());
    }

    #[test]
    fn cold_connection_generation_bump_during_cursor_probe_is_not_dropped() {
        let sampler = DesktopSampler::default();
        let backend = desktop(&[1]);
        backend.connect_on_cursor.set(true);
        let sample = sampler
            .sample_with(&[window()], &backend)
            .expect("cold X11 connection opened during cursor probe must not discard valid frame");
        assert_eq!(sample.hovered_surface, Some(MAIN_SURFACE));
        assert_eq!(backend.generation.get(), 2);
    }
}
