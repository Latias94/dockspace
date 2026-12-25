//! Thin framework-agnostic OS desktop probing and window-control primitives over `raw-window-handle`.
//!
//! Enables Dear ImGui-parity live OS tear-off and cross-window docking for **unforked**
//! UI frameworks (`gpui-pre`, `gpui-fast`, `egui` / `winit`, etc.) by isolating the minimal platform
//! calls behind a single tiny leaf crate while keeping `dockspace` core and adapters 100% `#![forbid(unsafe_code)]`.
//!
//! Borrow a [`WindowHandle`] from the live window owner with
//! [`HasWindowHandle::window_handle`](raw_window_handle::HasWindowHandle::window_handle).
//! Its lifetime guarantees that pointer-backed handles stay valid through each call.
//! Native numeric window IDs can become stale independently of the borrow.
//!
//! Desktop coordinates are global and top-left based. [`PlatformCapabilities::desktop_coordinates_are_logical`]
//! indicates whether their units are `AppKit` logical points (1:1 with GPUI `Pixels`) or physical
//! pixels (Win32 and X11). Positions can be negative on displays left of or above the primary display.
//!
//! # Platform support
//!
//! - **Windows (Win32)**: full support (`GetCursorPos`, `SetWindowPos`, `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE`,
//!   `EnumWindows` Z-order hit-testing, `EnumDisplayMonitors` + `GetDpiForMonitor`).
//!   Set per-monitor DPI awareness (preferably V2) before creating windows. Capability flags
//!   report API availability. Windows can virtualize window coordinates and return system DPI
//!   on unaware or system-aware threads, while DWM always reports physical pixels. Verify
//!   the calling thread's awareness before enabling mixed-DPI tear-off.
//! - **macOS (`AppKit`)**: full support (`NSEvent::mouseLocation`, `NSWindow::setFrame:display:`,
//!   `setIgnoresMouseEvents`, `windowNumberAtPoint:belowWindowWithWindowNumber:`, `NSScreen`).
//!   `AppKit` entry points require the main thread. Off-thread queries return `None` or an
//!   empty monitor list, and mutations return `false`.
//! - **Linux X11 (`feature = "x11"`)**: desktop operations use the X screen selected by `DISPLAY`.
//!   Pass only window handles from that display to the free functions. Use `X11Display` for
//!   an explicit display and screen instead.
//! - **Wayland / WASM / other**: reports [`PlatformCapabilities::default()`],
//!   so hosts gracefully fall back to contained floating and programmatic pop-out windows.

#![warn(missing_docs)]

use dockspace::{MonitorWorkArea, PhysicalPoint, PhysicalRect, PhysicalSize};
use raw_window_handle::WindowHandle;

#[cfg(any(target_os = "macos", all(unix, feature = "x11"), test))]
mod coords;

mod desktop_sampler;
pub use desktop_sampler::{DesktopProbeBackend, DesktopSampler, SystemDesktopProbe, WindowProbe};

mod provisional;
pub use provisional::{
    ApplyStatus, ProvisionalApplyReport, ProvisionalBackend, ProvisionalWindowDesired,
    ProvisionalWindowState, apply_provisional_delta, apply_provisional_delta_with,
};

mod monitor_cache;
pub use monitor_cache::{MonitorCache, MonitorProbeResult};

#[cfg(target_os = "windows")]
mod win32;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
mod x11;

#[cfg(any(all(unix, not(target_os = "macos"), feature = "x11"), test))]
mod x11_input;

#[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
pub use x11::X11Display;

/// Generation of the default X11 connection, or zero on other backends.
/// A change invalidates cached passthrough and placement assumptions.
#[must_use]
pub fn x11_connection_generation() -> u64 {
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    return x11::DEFAULT_DISPLAY.connection_generation();
    #[cfg(not(all(unix, not(target_os = "macos"), feature = "x11")))]
    0
}

/// Opaque copyable identity for a native OS window handle (HWND / `NSWindow` number / X11 XID).
///
/// The key holds only the platform ID, which can outlive the window and can be reused by the OS.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NativeWindowKey(u64);

impl NativeWindowKey {
    /// Creates a key from an opaque platform integer handle.
    #[must_use]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the underlying opaque platform handle integer.
    #[must_use]
    pub const fn as_raw(self) -> u64 {
        self.0
    }

    /// Extracts a key from a borrowed [`WindowHandle`], if supported on this OS.
    #[must_use]
    pub fn from_handle(handle: WindowHandle<'_>) -> Option<Self> {
        #[cfg(target_os = "windows")]
        {
            win32::window_key(handle)
        }
        #[cfg(target_os = "macos")]
        {
            macos::window_key(handle)
        }
        #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
        {
            x11::window_key(handle)
        }
        #[cfg(not(any(
            target_os = "windows",
            target_os = "macos",
            all(unix, not(target_os = "macos"), feature = "x11")
        )))]
        {
            let _ = handle;
            None
        }
    }
}

/// Complete desktop geometry of a native window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeWindowGeometry {
    /// Platform identity for hit testing.
    pub key: NativeWindowKey,
    /// Current outer frame in desktop coordinates.
    pub outer_bounds: PhysicalRect,
    /// Top-left client point in desktop coordinates.
    pub client_origin: PhysicalPoint,
}

/// Returns a complete geometry sample only when every component is available.
#[must_use]
pub fn window_geometry(handle: WindowHandle<'_>) -> Option<NativeWindowGeometry> {
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    return x11::DEFAULT_DISPLAY.window_geometry(handle);
    #[cfg(not(all(unix, not(target_os = "macos"), feature = "x11")))]
    Some(NativeWindowGeometry {
        key: NativeWindowKey::from_handle(handle)?,
        outer_bounds: window_outer_bounds(handle)?,
        client_origin: window_client_origin(handle)?,
    })
}

/// Capabilities actually available on the current runtime platform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct PlatformCapabilities {
    /// Can query global desktop cursor coordinates across monitors.
    pub desktop_cursor: bool,
    /// Can move and position OS windows programmatically in desktop coordinates.
    pub window_move: bool,
    /// Can toggle hit-test passthrough and non-activating mode on a provisional preview window.
    pub passthrough: bool,
    /// Can query the topmost OS window at a desktop coordinate while skipping excluded preview handles.
    pub z_order_hit_test: bool,
    /// Can enumerate monitor work areas and per-monitor DPI scales.
    pub monitor_work_areas: bool,
    /// Desktop coordinates use global top-left logical points, 1:1 with GPUI `Pixels`.
    ///
    /// This is `true` on macOS `AppKit` and `false` on Win32 and X11, which use physical pixels.
    pub desktop_coordinates_are_logical: bool,
}

impl PlatformCapabilities {
    /// Returns whether all 5 live OS tear-off primitives are available.
    #[must_use]
    pub const fn supports_live_tear_off(self) -> bool {
        self.desktop_cursor
            && self.window_move
            && self.passthrough
            && self.z_order_hit_test
            && self.monitor_work_areas
    }
}

/// Reports the live desktop capabilities supported on this OS / display server.
#[must_use]
pub fn capabilities() -> PlatformCapabilities {
    #[cfg(target_os = "windows")]
    {
        win32::capabilities()
    }
    #[cfg(target_os = "macos")]
    {
        macos::capabilities()
    }
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        x11::capabilities()
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        all(unix, not(target_os = "macos"), feature = "x11")
    )))]
    {
        PlatformCapabilities::default()
    }
}

/// Queries the cursor in global top-left desktop coordinates, including negative positions.
#[must_use]
pub fn desktop_cursor_position() -> Option<PhysicalPoint> {
    #[cfg(target_os = "windows")]
    {
        win32::desktop_cursor_position()
    }
    #[cfg(target_os = "macos")]
    {
        macos::desktop_cursor_position()
    }
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        x11::DEFAULT_DISPLAY.desktop_cursor_position()
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        all(unix, not(target_os = "macos"), feature = "x11")
    )))]
    {
        None
    }
}

/// Current native OS window presentation state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NativeWindowState {
    /// Standard floating/windowed state.
    #[default]
    Normal,
    /// Minimized / iconified / hidden from the desktop.
    Minimized,
    /// Maximized / zoomed to the monitor work area.
    Maximized,
}

/// Durable desktop placement snapshot of a native OS window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeWindowPlacement {
    /// Restored (normal, non-minimized, non-maximized) outer window bounds in desktop coordinates.
    pub normal_bounds: PhysicalRect,
    /// Current OS presentation state (`Normal`, `Minimized`, or `Maximized`).
    pub state: NativeWindowState,
    /// `true` when `normal_bounds` uses logical points (`AppKit`), `false` when physical pixels (Win32/X11).
    pub desktop_coordinates_are_logical: bool,
}

/// Durable desktop placement with the current state and any available restored geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeWindowPlacementSnapshot {
    /// Restored outer bounds in desktop coordinates, when the platform can provide them.
    /// Keep the last known normal bounds when this field is `None`.
    pub normal_bounds: Option<PhysicalRect>,
    /// Current OS presentation state.
    pub state: NativeWindowState,
    /// `true` for `AppKit` logical points, `false` for Win32 and X11 physical pixels.
    pub desktop_coordinates_are_logical: bool,
}

/// Returns the borrowed window's presentation state together with its restored bounds.
///
/// Returns `None` when restored geometry is unavailable. Use [`window_placement_snapshot`] to
/// read the state in this case and retain previously saved normal bounds.
#[must_use]
pub fn window_placement(handle: WindowHandle<'_>) -> Option<NativeWindowPlacement> {
    complete_placement(window_placement_snapshot(handle)?)
}

fn complete_placement(snapshot: NativeWindowPlacementSnapshot) -> Option<NativeWindowPlacement> {
    Some(NativeWindowPlacement {
        normal_bounds: snapshot.normal_bounds?,
        state: snapshot.state,
        desktop_coordinates_are_logical: snapshot.desktop_coordinates_are_logical,
    })
}

/// Returns the borrowed window's state even when its restored bounds are unavailable.
#[must_use]
pub fn window_placement_snapshot(
    handle: WindowHandle<'_>,
) -> Option<NativeWindowPlacementSnapshot> {
    #[cfg(target_os = "windows")]
    {
        win32::window_placement(handle)
    }
    #[cfg(target_os = "macos")]
    {
        macos::window_placement(handle)
    }
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        x11::DEFAULT_DISPLAY.window_placement_snapshot(handle)
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        all(unix, not(target_os = "macos"), feature = "x11")
    )))]
    {
        let _ = handle;
        None
    }
}

/// Returns the borrowed window's visible outer frame bounds in desktop coordinates,
/// returning `None` when the window is minimized/iconified.
#[must_use]
pub fn window_outer_bounds(handle: WindowHandle<'_>) -> Option<PhysicalRect> {
    #[cfg(target_os = "windows")]
    {
        win32::window_outer_bounds(handle)
    }
    #[cfg(target_os = "macos")]
    {
        macos::window_outer_bounds(handle)
    }
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        x11::DEFAULT_DISPLAY.window_outer_bounds(handle)
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        all(unix, not(target_os = "macos"), feature = "x11")
    )))]
    {
        let _ = handle;
        None
    }
}

/// Returns the drawable client-area origin in desktop coordinates, or `None` when minimized.
#[must_use]
pub fn window_client_origin(handle: WindowHandle<'_>) -> Option<PhysicalPoint> {
    #[cfg(target_os = "windows")]
    {
        win32::window_client_origin(handle)
    }
    #[cfg(target_os = "macos")]
    {
        macos::window_client_origin(handle)
    }
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        x11::DEFAULT_DISPLAY.window_client_origin(handle)
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        all(unix, not(target_os = "macos"), feature = "x11")
    )))]
    {
        let _ = handle;
        None
    }
}

/// Moves and optionally resizes a borrowed OS window in desktop units without activating it.
///
/// Call on the host's event-loop or deferred boundary after releasing framework `Window` and
/// `App` borrows. Win32 `SetWindowPos` and `AppKit`'s `setFrame:display:` or `setFrameOrigin:`
/// can synchronously invoke the framework's resize or move callbacks.
pub fn move_window(
    handle: WindowHandle<'_>,
    outer_origin: PhysicalPoint,
    outer_size: Option<PhysicalSize>,
) -> bool {
    #[cfg(target_os = "windows")]
    {
        win32::move_window(handle, outer_origin, outer_size)
    }
    #[cfg(target_os = "macos")]
    {
        macos::move_window(handle, outer_origin, outer_size)
    }
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        x11::DEFAULT_DISPLAY.move_window(handle, outer_origin, outer_size)
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        all(unix, not(target_os = "macos"), feature = "x11")
    )))]
    {
        let _ = (handle, outer_origin, outer_size);
        false
    }
}

/// Toggles pointer hit-test passthrough and non-activating style on a provisional preview window.
///
/// On Win32, call on the window's event-loop thread after releasing framework window borrows.
/// Disabling restores the window's passthrough-related extended style bits from before enabling.
/// On X11, disabling restores the window's previous input shape. If a connection reset
/// invalidated that shape, disabling returns false. Retire the preview rather than
/// assuming it is safe to reuse it as an interactive window.
pub fn set_hit_test_passthrough(handle: WindowHandle<'_>, passthrough: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        win32::set_hit_test_passthrough(handle, passthrough)
    }
    #[cfg(target_os = "macos")]
    {
        macos::set_hit_test_passthrough(handle, passthrough)
    }
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        x11::DEFAULT_DISPLAY.set_hit_test_passthrough(handle, passthrough)
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        all(unix, not(target_os = "macos"), feature = "x11")
    )))]
    {
        let _ = (handle, passthrough);
        false
    }
}

/// Shows or hides a borrowed OS window without taking activation focus.
pub fn set_window_visible(handle: WindowHandle<'_>, visible: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        win32::set_window_visible(handle, visible)
    }
    #[cfg(target_os = "macos")]
    {
        macos::set_window_visible(handle, visible)
    }
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        x11::DEFAULT_DISPLAY.set_window_visible(handle, visible)
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        all(unix, not(target_os = "macos"), feature = "x11")
    )))]
    {
        let _ = (handle, visible);
        false
    }
}

/// Sets a native window's appearance to match the host's dark or light theme.
///
/// On Win32 this controls whether the DWM title bar can use dark colors. On macOS
/// this sets the window's `AppKit` appearance and must run on the main thread.
/// Returns `false` when the handle, thread, or platform does not support the request.
pub fn set_window_dark_mode(handle: WindowHandle<'_>, dark: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        win32::set_window_dark_mode(handle, dark)
    }
    #[cfg(target_os = "macos")]
    {
        macos::set_window_dark_mode(handle, dark)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (handle, dark);
        false
    }
}

/// Requests a normal, minimized, or maximized presentation for an existing native window.
///
/// Call on the host's event-loop or deferred boundary after releasing framework window borrows.
/// Returns `true` when the request was issued. A window manager may apply the state asynchronously.
pub fn set_window_state(handle: WindowHandle<'_>, state: NativeWindowState) -> bool {
    #[cfg(target_os = "windows")]
    {
        win32::set_window_state(handle, state)
    }
    #[cfg(target_os = "macos")]
    {
        macos::set_window_state(handle, state)
    }
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        x11::DEFAULT_DISPLAY.set_window_state(handle, state)
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        all(unix, not(target_os = "macos"), feature = "x11")
    )))]
    {
        let _ = (handle, state);
        false
    }
}

/// Configures a provisional live tear-off preview window as click-through, non-activating,
/// elevated above sibling windows (and visible across macOS Spaces / fullscreen), positioned at
/// `(outer_origin, outer_size)`, and shown or hidden without stealing activation focus.
///
/// Call on the host's event-loop or deferred boundary after releasing framework `Window` and
/// `App` borrows. Win32 `SetWindowPos` and `AppKit`'s `setFrame:display:` can synchronously
/// invoke the framework's resize or move callbacks.
pub fn configure_provisional_window(
    handle: WindowHandle<'_>,
    outer_origin: PhysicalPoint,
    outer_size: PhysicalSize,
    visible: bool,
) -> bool {
    #[cfg(target_os = "windows")]
    {
        win32::configure_provisional_window(handle, outer_origin, outer_size, visible)
    }
    #[cfg(target_os = "macos")]
    {
        macos::configure_provisional_window(handle, outer_origin, outer_size, visible)
    }
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        x11::DEFAULT_DISPLAY.configure_provisional_window(handle, outer_origin, outer_size, visible)
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        all(unix, not(target_os = "macos"), feature = "x11")
    )))]
    {
        let _ = (handle, outer_origin, outer_size, visible);
        false
    }
}

/// Returns the topmost visible OS window at `point` in Z-order, skipping any handle in `exclude`.
///
/// Hosts match the returned [`NativeWindowKey`] against their registered `SurfaceId`s;
/// a `Some(key)` not belonging to the host proves a foreign application window covers `point`.
#[must_use]
pub fn window_at_desktop_point(
    point: PhysicalPoint,
    exclude: &[NativeWindowKey],
) -> Option<NativeWindowKey> {
    #[cfg(target_os = "windows")]
    {
        win32::window_at_desktop_point(point, exclude)
    }
    #[cfg(target_os = "macos")]
    {
        macos::window_at_desktop_point(point, exclude)
    }
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        x11::DEFAULT_DISPLAY.window_at_desktop_point(point, exclude)
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        all(unix, not(target_os = "macos"), feature = "x11")
    )))]
    {
        let _ = (point, exclude);
        None
    }
}

/// An active display with its platform identity and desktop geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeMonitor {
    /// Display identity from Win32 `HMONITOR`, macOS `CGDirectDisplayID`, or an X11 `RandR` output.
    ///
    /// macOS falls back to the screen index when its display ID is unavailable. X11 uses the
    /// root window XID when `RandR` outputs are unavailable. IDs can change with the display setup.
    pub id: u64,
    /// Usable area, full bounds, and scale factors in the platform's desktop coordinate space.
    pub work_area: MonitorWorkArea,
}

/// Enumerates active displays with native IDs, bounds, work areas, and backing DPI scales.
///
/// Returns an empty list when display enumeration is unavailable, including off the main thread
/// on macOS.
#[must_use]
pub fn native_monitors() -> Vec<NativeMonitor> {
    #[cfg(target_os = "windows")]
    {
        win32::native_monitors()
    }
    #[cfg(target_os = "macos")]
    {
        macos::native_monitors()
    }
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        x11::DEFAULT_DISPLAY.native_monitors()
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        all(unix, not(target_os = "macos"), feature = "x11")
    )))]
    {
        Vec::new()
    }
}

/// Enumerates active displays with their bounds and work areas in desktop units, and backing DPI scales.
#[must_use]
pub fn monitor_work_areas() -> Vec<MonitorWorkArea> {
    native_monitors()
        .into_iter()
        .map(|monitor| monitor.work_area)
        .collect()
}
