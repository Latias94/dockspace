# Platform support

`dockspace` is independent of the UI framework, renderer, and window system. Applications supply measurement, ordered input, rendering, scheduling, and native resources. See the [engine host guide](../crates/dockspace/docs/guide.md) for the contract and the [adapter testing guide](ADAPTER_TESTING.md) for verification.

`egui_dockspace` uses official egui for local surfaces and contained floating groups. The experimental, unpublished `egui_dockspace_native` adapter runs a synchronous winit `ApplicationHandler` with the shared `egui_dockspace::winit::WgpuRenderer`. Its workspace pins `Latias94/egui` to `v0.37.0-dockspace.3` and `Latias94/winit` to `v0.30.13-dockspace.2`. See the [native manifest](../integration/egui-fork-workspace/Cargo.toml) and [lockfile](../integration/egui-fork-workspace/Cargo.lock).

## Browser

`dockspace` and `egui_dockspace` build for `wasm32-unknown-unknown`, including motion and optional layout serialization. The opt-in `egui_dockspace/web` feature provides a complete-output winit/WGPU host for one existing HTML canvas. It initializes the GPU asynchronously, skips WebGPU in non-secure contexts, prefers WebGPU on HTTPS/localhost, and falls back to WebGL2 (replacing the canvas when WebGPU already claimed its context) if initialization fails, times out after five seconds, loses its device before the first frame, or cannot present its first frame. Surfaces clamp to the device's `max_texture_dimension_2d`, and runtime GPU device loss or `webglcontextlost` events surface cleanly through `WinitError::DeviceLost`. A browser with WebGPU or WebGL2 and WebAssembly is required.

The [browser workbench](../integration/egui-web-demo) reuses the desktop panes and docking controls. It supports local tabs, splits, contained floating groups and configurable motion. It observes `prefers-reduced-motion`, including live changes. Separate browser windows and native multiview are outside its scope. The [Pages workflow](../.github/workflows/pages.yml) builds the site and runs real Chromium input journeys before producing the deployable artifact.

## Logical surfaces and native windows

A logical surface is not an OS window. One external Root window may host several independently placed surfaces. A managed Child window hosts one surface, which defaults to the entire client area. A surface may contain split panes and contained floating roots.

- Publish the complete Root placement roster atomically, before measurement and encoding. Every placement has its own logical size, physical client origin, clip and presentation scale. Apply native DPI and placement transforms once.
- A custom Child window may publish the placement of its one docking region before measurement, including during first-live preparation. A geometry change requires fresh output for the same native binding.
- Report each physical window once. Source capture, hover, pane focus and exact presented output remain independent facts, including between sibling surfaces.
- Native close captures the complete window's content roster. Deferral or veto cannot close only a subset of its surfaces.
- Child creation preserves source ownership until every required placement has fresh, exact first-live presentation. Created, Prepared and show dispatch alone do not transfer content.
- Restore and layout reset may continue external Root windows with explicit surface mappings. Publish the replacement roster atomically, retain Child recovery anchors, and require fresh presentation and focus afterward.
- Removing one placement leaves a window with surviving placements intact. Window destruction affects the entire roster; each retired output/callback lane must quiesce before its lifetime is reclaimed.

The [native overview](../crates/egui_dockspace_native/README.md) and [egui guide](../crates/egui_dockspace/docs/guide.md) explain the public entry points. The [native composition ADR](adr/0003-native-window-composition.md) records why these identities and publication boundaries are separate.

## Native backend capabilities

The matrix lists the classes of facts or controls each backend supports. Individual observations may still be `Unknown`, and physical interaction requires current facts from the backend. Client-local readiness only applies within the configured client. See [`capabilities.rs`](../crates/egui_dockspace_native/src/capabilities.rs) for the capability flags.

| Capability | Linux X11 | macOS | Windows | Wayland | Other |
| --- | --- | --- | --- | --- | --- |
| Authoritative inventory | Yes | Yes | Yes | Yes | Yes |
| Pointer hit-test observation | Yes | Yes | Yes | Yes | Yes |
| Global focus observation | Yes | Yes | Yes | Yes | Yes |
| Close cancellation | Yes | Yes | Yes | Yes | Yes |
| Managed native lifecycle | Yes | Yes | Yes | No | No |
| Hovered window | Yes | Yes | No | No | No |
| Desktop pointer position | Yes | Yes | No | No | No |
| Authoritative button state | Yes | Yes | No | No | No |
| Global window placement | Yes | Yes | Yes | No | No |
| Work area | Conditional | Yes | Yes | No | No |
| Pointer hit-test control | Yes | Yes | Yes | Yes | No |
| Window activation control | Yes | Yes | Yes | No | No |

Local and contained docking can operate with client-local coordinates. Physical cross-window docking and tear-off require current proof of the source, capture or exact source delivery, hover routing, and presentation. Tear-off also needs an exact desktop point and an authoritative work area. A foreign window blocks docking through it, even where its desktop position is eligible for tear-off.

### Live tear-off qualification

The native editor passed eight live tear-off scenarios on both a macOS desktop and X11 with Xvfb, Openbox, and software WGPU. The drivers use OS input and check both the committed application layout and the actual OS windows. The provisional window follows the pointer, passes pointer hit tests through to the desktop, and leaves focus on the source until release.

1. Drag a tab over the empty desktop and release to create a managed child, preserving edits and allowing continued editing in the child.
2. Drag a tab over a foreign window and release to create a child while the foreign window continues to block the dock target it covers.
3. Return over a dock target, see the provisional window hide, and drop on the visible center guide to dock and retire the preview.
4. Return to the root and leave again during the same drag, reusing the hidden provisional window before releasing to create a child.
5. Press Escape while holding the drag and confirm the preview retires before release, with the original layout intact after late input.
6. Interrupt native input while holding the drag and confirm the same cancellation behavior, using application deactivation on macOS and a source unmap that revokes the pointer grab on X11.
7. Tear off a nested layout tab and preserve its contents in the managed child.
8. Tear off a contained floating group and preserve its contents in the managed child.

On macOS the same OS window becomes the managed child. On X11 the override-redirect preview bypasses window-manager reparenting so its empty input region stays effective. The preview retires after the replacement managed child's first live presentation. On both backends, core retains source ownership until that exact presentation.

The platform drivers share the same moving-pointer scenarios. Mixed-monitor DPI, remote desktop disconnects, and other window-manager configurations remain outside these profiles. See the [macOS driver](../integration/egui-native-smoke/editor_docking_macos.py), [X11 driver](../integration/egui-native-smoke/editor_docking_x11.py), and [shared live scenarios](../integration/egui-native-smoke/editor_live_docking.py).

### Linux X11

The X11 reference profile uses Xvfb, Openbox, software WGPU, and XTest on one X screen at native scale 1. Shared Root tests also exercise independently configured placement scales 1, 1.25, and 1.4 within a single client.

Authoritative work-area publication requires the first X screen, one active identity-transformed CRTC covering the root, and verified WM/EWMH, RandR, and Xsettings facts. Cloned, overlapping, or transformed configurations and missing authority yield `Unknown` work areas.

### macOS and Windows

macOS has real-window programmatic lifecycle coverage and additional physical docking journeys beyond live tear-off. The Root/Child profile uses nonoverlapping windows on a 1920 × 1080 desktop at native scale 1. It covers tab merges, contained and native window retirement, empty central-area recovery through a real OS close, Escape and deactivation, resize or zoom changes during a drag, and closing and recreating a drag target. The cases check that pane placement and editor text survive cancellation and that the original Root stays alive. Separate cases exercise real canvas, slider, text selection, and scrollbar drags through deactivation and outside-client release. See the [macOS qualification commands](../integration/egui-native-smoke/README.md#run-docking-input-on-macos).

macOS assigns a view-scoped identity to each primary press and drains queued callbacks before sampling current pointer facts. A sample with all buttons up can cancel that exact old press without synthesizing a drop. Stationary held-button samples leave capture and delivery `Unknown`, and explicit capture acquisition is unsupported. Stationary cross-window dwell and autoscroll remain outside the verified scope.

Capture revocation cancels docking and egui input for the affected viewport, while focus transfers between windows of the same application can continue the gesture. Button callbacks carry their own position, including after cursor exit. A replacement macOS press precedes its position callback so the position cannot advance the old gesture. Windows suppresses the synchronous no-owner capture notification from its own final button release and still cancels on external capture loss. Its ownership guard checks the actual thread capture owner before releasing it, so an old button-up cannot end a newer window's capture.

Windows has compile coverage for managed lifecycle and capture ownership. Physical cross-window docking and tear-off remain a follow-up. They require authoritative hovered-window, desktop-pointer, and button-state observations, which the Windows adapter does not currently advertise.

The solar-system example checks programmatic lifecycle. It presents and moves three children, pauses their motion, returns one through Dock Back, then creates and moves a fresh child. Physical dragging and OS close-button delivery have separate coverage. [Solar-system example](../crates/egui_dockspace_native/examples/solar_system.rs)

### Wayland and other backends

The official `egui_dockspace` winit host supports local and contained docking without desktop coordinates. Its finite physical-input profile runs the actual eight-pane workbench under an isolated headless Sway/wlroots compositor, with XWayland disabled. Real virtual-seat input merges two tabs, retires the contained Inspector root, resizes a divider, types into Editor and scrolls Console. A second run changes the real output scale from 1 to 2, preserves logical client size, UI zoom and docking state, then repeats content input at the new client scale. A third run starts at fractional output scale 1.5 (`2400 × 1800`) for docking and divider drags, changes live to fractional scale 1.25 (`2000 × 1500`), verifies preserved logical size, zoom and layout, and repeats text and scroll input at 1.25. See the [Wayland qualification commands](../integration/egui-native-smoke/README.md#run-physical-input-on-wayland). These software-rendered, single-output Sway checks do not qualify native multiview, GNOME/KDE CSD compositors, or mixed-monitor DPI.

The fork-backed adapter uses `NativeLocalReadiness` to admit measurement and encoding in a configured Wayland client. Input receivers require fresh client geometry and a renderer `Presented` report for the exact output. `Hidden`, `Minimized`, and client `Unavailable` observations veto local work. Once authority is revoked, the renderer must present fresh output to restore input authority even if the numeric geometry is unchanged.

The native `basic` profile exercises five tab merges and both contained-root drain orders, including held-button client exit and re-entry and resizing in both axes. It checks all eight panes and their text through real seat input in headless Sway with XWayland disabled. The native adapter on Wayland supports client-local and contained docking. Managed Child windows, desktop placement, work areas, and physical cross-window tear-off are unavailable. [Wayland native editor qualification](../integration/egui-native-smoke/README.md#fork-backed-native-editor)

Other backends retain only the common observations shown above. New backend support needs actual input and presentation tests as well as compile coverage.

## Verification and limits

The default CI workflow checks core behavior, independent consumers, feature combinations, native compilation and tests, and a renderer publication and backpressure smoke test. It also injects surface acquisition failures in the official WGPU host under X11/software GL and verifies actual recovery and presentation. [CI workflow](../.github/workflows/ci.yml)

The on-demand native qualification workflow runs real-window, X11, and Wayland journeys, including the X11 live tear-off cases and the separate official-host and fork-backed Wayland profiles. Run the macOS driver on a desktop for macOS qualification. Recheck the applicable profiles for releases and changes to native input, output ownership, lifecycle, or dependency pins. See the [qualification workflow](../.github/workflows/native-qualification.yml) and [local setup guide](../integration/egui-native-smoke/README.md).

Recording-host `Presented` reports test the public contract. Headless egui tests exercise widgets and mapping. Compile checks establish build compatibility. Real-window tests exercise their declared renderer/backend and journeys. None of these results extends to an untested platform or proves GPU scanout latency. Keep complete run logs, source revisions and environment details in CI artifacts or release attachments rather than maintaining a dated source-tree ledger.
