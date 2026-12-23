# Platform Support (`v0.11.0`)

`dockspace` core (`crates/dockspace`), `dockspace_chrome` (`crates/dockspace_chrome`), and `dockspace_host` (`crates/dockspace_host`) are 100% platform-independent (`#![forbid(unsafe_code)]`, zero GUI or OS dependencies) and build across Windows, macOS, Linux, and `wasm32-unknown-unknown`.

For desktop multi-window live tear-off, `dockspace_os` (`crates/dockspace_os`) isolates minimal OS calls behind lifetime-bound `raw_window_handle::WindowHandle<'_>` APIs, along with a TTL `MonitorCache` (probing OS APIs outside the mutex), `DesktopSampler`, ordered retryable `apply_provisional_delta`, and X11 poison recovery with monotonic `x11_connection_generation()` tracking.

## OS capability matrix (`dockspace_os`)

| Capability | Windows (`Win32`) | macOS (`AppKit`) | Linux (`X11`, `feature = "x11"`) | Wayland / WASM / Other |
| --- | --- | --- | --- | --- |
| `desktop_cursor` | Yes (`GetCursorPos`) | Yes (`NSEvent::mouseLocation`) | Yes (`query_pointer`) | Fallback (`false`) |
| `window_move` | Yes (`SetWindowPos`) | Yes (`NSWindow::setFrame_display` / `setFrameOrigin`) | Yes (`configure_window` + `.check()`) | Fallback (`false`) |
| `passthrough` | Yes (`WS_EX_LAYERED \| WS_EX_TRANSPARENT \| WS_EX_NOACTIVATE`) | Yes (`setIgnoresMouseEvents`) | Yes (`XShape` >= 1.1 `SK::INPUT` probed live) | Fallback (`false`) |
| `z_order_hit_test` | Yes (`EnumWindows` + `DWMWA_CLOAKED` + `GetWindowRgn`/`PtInRegion`) | Yes (`windowNumberAtPoint:belowWindowWithWindowNumber:`) | Yes (`query_tree` + full `_NET_CLIENT_LIST_STACKING` frame resolution) | Fallback (`false`) |
| `monitor_work_areas` | Yes (`EnumDisplayMonitors` + `GetDpiForMonitor`) | Yes (`NSScreen::screens`) | Yes (`RandR` outputs clipped by `_NET_WORKAREA`) | Fallback (`false`) |
| `desktop_coordinates_are_logical` | `false` (physical pixels) | `true` (`AppKit` global top-left logical points) | `false` (physical pixels) | `false` |

### Graceful degradation on Wayland & unsupported platforms

When `dockspace_os::capabilities().supports_live_tear_off()` returns `false` (including Wayland / Xwayland sessions where `WAYLAND_DISPLAY` is set, or builds without `native-multiview`), `gpui_dockspace` and `gpui_kit_dockspace` automatically keep:

- Full local docking (5-way local & 4-way outer `DropGuides`, splits, grids, junctions, nested layout tabs, collapsible edge docks, zoom).
- Full contained floating windows (move, 8-way resize, Z-order, `Alt`-drag to redock).
- Full programmatic OS Pop-Out and Dock-Back windows (`pop_out` / `dock_surface_back_to_primary` in `gpui_dockspace`; `pop_out_tab` / `pop_out_floating` / `dock_surface_back` in `gpui_kit_dockspace`).

Only live cross-desktop OS tear-off ghosting degrades cleanly to contained floating.

## Desktop coordinate & DPI conventions

All `dockspace_os` desktop coordinates use a **global top-left origin** (negative `x`/`y` on monitors positioned left of or above the primary display):

- **Windows (`Win32`) & Linux (`X11`)**: `desktop_coordinates_are_logical == false`. Desktop rects and cursor points are physical pixels, and each `MonitorWorkArea` carries `desktop_unit_scale == scale_factor` (`MonitorWorkArea::physical`). When opening GPUI pop-out or provisional windows, `gpui_dockspace` and `gpui_kit_dockspace` select the matching `DisplayId` and divide target origin and size by the target monitor's `desktop_unit_scale`.
  - On Linux X11, `dockspace_os` uses RandR output bounds in `native_monitors` to compute each output's work area, accounting for reserved desktop space. All outputs share the X desktop-wide scale factor. Independent per-monitor fractional DPI scaling is unsupported.
- **macOS (`AppKit`)**: `desktop_coordinates_are_logical == true`. `dockspace_os` converts AppKit's bottom-left point coordinates to global top-left logical points (`1:1` with GPUI `Pixels`), and each `MonitorWorkArea` records its Retina `scale_factor` alongside `desktop_unit_scale == 1.0` (`MonitorWorkArea::logical_desktop`). All AppKit entry points verify `objc2::MainThreadMarker` and fail closed (`None` / `false`) if called off the main thread.

## Feature selection for `gpui_dockspace`

- Targets official crates.io `gpui 0.3` (`rust-version = "1.95"`, `#![forbid(unsafe_code)]`), with `default = ["motion"]`.
- Enable `serde` for Schema v4 flat-arena JSON persistence (`save_document` / `load_document`).
- Enable `native-multiview` to turn on live desktop tear-off and DPI-aware desktop placement via `dockspace_os` (automatically forwards `x11` to `dockspace_os` and `gpui` on Linux).

## Feature selection for `gpui_kit_dockspace`

- Targets `gpui-kit 1.1` (`rust-version = "1.95"`, `#![forbid(unsafe_code)]`). Default features enable `gpui-pre` (official standalone `gpui 0.3.0`) and `motion`.
- **Consuming with `gpui-fast`**: disable default features so `gpui-pre` / official `gpui 0.3` is never pulled into your dependency graph:

```toml
[dependencies]
gpui_kit_dockspace = { version = "0.11", default-features = false, features = ["gpui-fast", "motion", "serde"] }
```

- Enable `native-multiview` to turn on live desktop tear-off via `dockspace_os` (this automatically forwards the `x11` feature to both `dockspace_os` and `gpui-kit` on Linux while remaining a no-op on Windows and macOS).
- Enable `test-support` to attach `gpui_kit::TestSupportExt::test_support()` observation hooks across all interactive dockspace chrome elements.

## Feature selection & multiview tiers for `egui_dockspace`

`egui_dockspace` targets crates.io `egui 0.38` / `eframe 0.38` (`rust-version = "1.95"`, `#![forbid(unsafe_code)]`):

- **Default mode (`default = ["motion", "serde"]`)**: Works out of the box on desktop (`Windows`, `macOS`, `Linux`) and `wasm32-unknown-unknown` with zero native OS dependencies — single-window docking, contained floating frames, and programmatic multi-window OS Pop-Outs via `egui::Context::show_viewport_immediate`. Enable `eframe` when pairing `EframeRootHandles` with `native-multiview`.
- **Live OS drag tear-off (`features = ["native-multiview"]`)**: Implement `egui_dockspace::NativeViewportHandles` to connect `dockspace_os` across all open viewports:
  - **Direct `winit` path**: Host `winit` + `egui-winit` directly and return each viewport's `WindowHandle<'_>`.
  - **Minimal `eframe 0.38` patch path**: Apply [`patches/eframe-0.38-viewport-handles.patch`](../patches/eframe-0.38-viewport-handles.patch) (~85 lines adding scoped `eframe::Frame::with_viewport_window(ViewportId, callback)`) via `scripts/apply_eframe_patch.py`; see `integration/eframe-multiview-demo`.
