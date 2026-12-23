# `dockspace_os`

[![Crates.io](https://img.shields.io/crates/v/dockspace_os.svg)](https://crates.io/crates/dockspace_os)
[![docs.rs](https://docs.rs/dockspace_os/badge.svg)](https://docs.rs/dockspace_os)
[![License](https://img.shields.io/crates/l/dockspace_os.svg)](#license)

Thin OS desktop probing and window-control bridge over lifetime-bound `raw_window_handle::WindowHandle<'_>` for multiview docking in [`dockspace`](../dockspace) (Rust `1.88+`, Edition 2024).

![Multi-window OS pop-out, synchronized native titlebar appearance, and dock-back powered by dockspace_os](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/multiview.gif)

```toml
[dependencies]
dockspace_os = "0.11"
```

## Safety & Design

- **Sound lifetime boundary**: all window queries and mutations take a borrowed `WindowHandle<'_>` obtained on demand from a live `HasWindowHandle` owner rather than cached raw pointers; `AppKit` entry points verify `MainThreadMarker`.
- **Hardened multiview helpers**: TTL `MonitorCache` (250ms TTL, probes OS outside the mutex, never caches empty off-thread AppKit samples), `DesktopSampler` (separating identity and geometry probing), ordered retryable `apply_provisional_delta` (passthrough and placement before first show), and X11 mutex poison recovery with monotonic `x11_connection_generation()` invalidation.
- **Isolated FFI leaf**: keeps `dockspace`, `dockspace_chrome`, `dockspace_host`, `gpui_dockspace`, `gpui_kit_dockspace`, and `egui_dockspace` 100% `#![forbid(unsafe_code)]` while justifying every `unsafe` block internally with `// SAFETY:` comments.

## Supported Platforms

| Platform | Feature / Backend | Capabilities |
| --- | --- | --- |
| **Windows** | `Win32` (automatic) | `GetCursorPos`, `SetWindowPos`, `WS_EX_LAYERED \| WS_EX_TRANSPARENT \| WS_EX_NOACTIVATE`, `EnumWindows` + `DWMWA_CLOAKED` + `GetWindowRgn`/`PtInRegion`, `EnumDisplayMonitors` + `GetDpiForMonitor` |
| **macOS** | `AppKit` (automatic) | `NSEvent::mouseLocation`, `NSWindow::setFrame_display`/`setFrameOrigin`, `setIgnoresMouseEvents`, `windowNumberAtPoint:belowWindowWithWindowNumber:`, `NSScreen::screens` (global top-left logical points with `desktop_coordinates_are_logical = true`) |
| **Linux (X11)** | `feature = "x11"` | `query_pointer`, `configure_window` (`.check()`), `XShape >= 1.1` empty input regions, `query_tree` (`_NET_CLIENT_LIST_STACKING` / `WM_STATE`), `RandR` output work areas, `Xft.dpi` scaling |
| **Wayland / WASM / Other** | Automatic fallback | Reports `PlatformCapabilities::default()` so hosts gracefully fall back to contained floating windows and programmatic OS pop-outs |

## macOS Smoke Test

Run `cargo run --locked -p dockspace_os --example macos_gui_smoke` in a logged-in macOS desktop session. The example opens and closes two windows while checking native geometry, appearance, window state, and preview configuration. Regular unit tests can run headless.

## License

Dual-licensed under MIT or Apache-2.0.
