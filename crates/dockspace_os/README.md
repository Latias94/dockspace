# `dockspace_os` (`v0.3.0`)

Thin zero-fork OS desktop probing and window-control bridge over lifetime-bound `raw_window_handle::WindowHandle<'_>` for Dear ImGui-parity multiview docking.

- **Sound lifetime boundary**: all window queries and mutations take a borrowed `WindowHandle<'_>` obtained from a live `HasWindowHandle` owner rather than cached raw pointers; AppKit entry points additionally verify `MainThreadMarker`.
- **Supported platforms**:
  - **Windows (`Win32`)**: `GetCursorPos`, `SetWindowPos`, `WS_EX_TRANSPARENT | WS_EX_NOACTIVATE`, `EnumWindows` + `DWMWA_CLOAKED` + `GetWindowRgn`/`PtInRegion`, `EnumDisplayMonitors` + `GetDpiForMonitor`.
  - **macOS (`AppKit`)**: `NSEvent::mouseLocation`, `NSWindow::setFrame_display`/`setFrameOrigin`, `setIgnoresMouseEvents`, `windowNumberAtPoint:belowWindowWithWindowNumber:`, `NSScreen::screens` (global top-left logical points with `desktop_coordinates_are_logical = true`).
  - **Linux (`X11`, `feature = "x11"`)**: `query_pointer`, `configure_window` (`.check()`), live-probed `XShape` >= 1.1 `SK::INPUT`, `query_tree` + `_NET_CLIENT_LIST_STACKING`, `RandR` outputs clipped by `_NET_WORKAREA`.
  - **Wayland / WASM / Other**: reports `PlatformCapabilities::default()` so hosts gracefully fall back to contained floating and programmatic pop-out windows.
