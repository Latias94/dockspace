# Changelog

This changelog covers the public Dockspace crates (`dockspace`, `dockspace_winit`, and `egui_dockspace`) and the experimental `egui_dockspace_native` adapter.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html). During `0.x`, breaking changes may occur on minor versions.

## [Unreleased]

## [0.2.1] - 2026-12-01

### Added

- Applications can build WGPU pipelines and register textures in `WinitApp::on_renderer_ready`. Custom hosts can access the renderer's instance, adapter, device, queue, and per-format egui renderer. Desktop options expose device features and limits, present mode, multisampling, and depth/stencil attachments. The new example renders an animated 3D scene inside a dockable pane. [WGPU viewport example](https://github.com/Latias94/dockspace/blob/main/crates/egui_dockspace/examples/wgpu_viewport.rs)
- `Dockspace::run_with_ui` and `run_with_chrome` let apps draw panels, overlays, and post-pane shortcuts in the same complete output, including when the workspace is empty. `PaneResponse` can capture same-layer pane widgets and combine nested responses. `PaneView` supports custom tab tooltips and missing-pane content.
- Build pane registries with `ItemMap`, derive stable document IDs with `DockspaceDocumentId::from_name`, and use the egui prelude, item queries, and policy, style, close, and menu helpers in application code. [Migrating from eframe](https://github.com/Latias94/dockspace/blob/main/crates/egui_dockspace/docs/guide.md#migrating-from-eframe)

### Changed

- Overflowing tab bars reserve space for arrows and scroll when a dragged tab approaches either edge. Wider minimum tab sizes leave room for more of the title. Focus cues distinguish active groups, and `DockInputConfig::ide()` enables Ctrl+Tab cycling with pane focus handoff.
- Drag previews distinguish docking from floating, and rejection uses the no-drop cursor. The workbench keeps floating panes reachable during resize, shows the running GPU backend, and supports selecting scene objects from the preview.
- The browser workbench adds touch long-press feedback and a Float action, follows the system theme at startup, and offers fullscreen and compact mobile controls.
- Native provisional windows show pane titles by default. Implement `PaneView::native_drag_preview_ui` for read-only content during tear-off. Managed panes retain their own input, widget state, and output callbacks.
- Custom winit hosts can apply `WgpuRenderer::repaint_pacing` to defer redraws when a surface is hidden, unavailable, or recovering. Hosts using `dockspace_winit::native::NativeWindowHost` should call `retry_initial_placements` in `about_to_wait` and include `initial_placement_retry_deadline()` when scheduling the next wake.

### Fixed

- Native tear-off waits for a current source presentation when newer measurements arrive. Preview queries stay current through release, tab grabs stay aligned in narrow and floating panes, and a moving child can redock or return to its original geometry on Escape.
- The native root stays interactive while a close decision is pending, including during resize and zoom changes. Accepted shutdowns retain the committed layout. Workspace replacement retires old close plans, and child restore fits the available monitor work area.
- The browser preserves the font atlas across WebGPU fallback. WebGL2 now recovers on the same canvas after context loss, restoring textures and reporting ready after the first presented frame. Oversized GPU surfaces scale both axes together so drawing and input stay aligned.
- Layout motion settles when timestamps go backward or a surface becomes unavailable. Fresh native observations preserve motion and recovery measurements when the local projection still matches.
- Wheel input reaches overflowing tab headers in callback hosts. Popup focus blocks background keyboard actions, and pending pane input preserves host shortcuts in order.
- Closing or deactivating one winit window preserves accessibility tree updates for other active windows sharing its egui context.
- X11 windows report minimization again. Initial placement accepts Wayland's unknown visibility and backs off while geometry is unavailable.
- Provisional native windows recover from a lost hidden surface, retain geometry and theme updates through adoption, and support a second X11 drag during an earlier window handoff. Native examples fit smaller displays and stop requesting idle frames when paused. The Ratatui example retries deferred paints and aligns close controls and wide labels with terminal cells.

## [0.2.0] - 2026-11-30

### Migration from 0.1.0

- Import core input from `dockspace::runtime::pointer`, measurement and rendering from `runtime::paint`, native windows and effects from `runtime::native`, close plans from `runtime::close`, and `serde` document types from `runtime::persistence`. Session, frame, report, and runtime error types remain at `dockspace::runtime`. Rename `DockspaceRuntimeErrorKind` to `DockspaceErrorKind` and import `DockMoveSource`, `DockMoveTarget`, and `NativeWindowPlacement` from `dockspace::model`.
- Use `runtime::pointer::{PointerId, PointerButton, PointerCancelReason}` and its shared `ScrollDeviceId`, `ScrollSequenceId`, `ScrollDelta`, `ScrollCancelReason`, `ScrollPhase`, `ScrollMomentum`, `ScrollModifiers`, and `ScrollEvent` in both host-local and native inputs. Import `PointerDeviceKind` and `PointerEventMetadata` there too.
- Replace `SurfacePointerEvent` and `SurfacePointerCapture` with `HostPointerEvent` and `HostPointerCapture`, including when consuming `dockspace_winit::MouseSample`. Migrate callers of `enable_surface_pointer` to `enable_host_pointer` with `HostPointerInput`, or use `LogicalHost` for logical surfaces.
- Read the drag key by matching `NativeEffectOperation::CreateWindow { drag_tear_off, .. }` through `request.operation()` or `dispatch.operation()`. Replace `prepare_move_root_to_new_window(root, placement)` with `prepare_move_to_new_window(DockMoveSource::Root(root), placement)`.
- Rename `egui_dockspace::winit::{NativeApp, NativeError, NativeFrameReport}` to `WinitApp`, `WinitError`, and `FrameReport`. Update explicit `NativeOptions` literals to initialize `configure_event_loop` or use `..Default::default()`. In a custom event loop, schedule a redraw when `WinitIntegration::handle_output` returns a response with `repaint` set, and settle the exact output receipt from the renderer result.
- Remove the `_current` suffix from synchronous `egui_dockspace::Dockspace` actions such as `select_item_current`, `open_item_current`, and `request_close_item_current`. The `prepare_*` and `submit_prepared_*` methods support actions that cross a workspace revision boundary. Use `egui_dockspace::policy` for `DockPolicy` and related types, or `egui_dockspace::dockspace` for the full core API.
- Replace `response.close_requests()` with `response.close_request_events()` to retain the `reused` flag, or use `Dockspace::allow_pending_closes` or `decide_pending_closes` for batch decisions. Rename the egui `DockspaceCloseOutcome` to `DockspaceCloseDecisionOutcome`. `DockspaceAppliedClose` names the applied core result.
- Replace `interaction_capabilities().local_actions_current()` with `response.local_actions_current()` and update matches on `DockspaceSurfaceStatus` and `DockspaceUnavailableReason` to reflect the removed variants. Rename `DockStyle::tab_close_size` to `tab_close_extent`.
- Remove `example-app` from `dockspace_winit` and `egui_dockspace` feature lists. The software and official `eframe` examples now use development dependencies, and `dockspace_winit`'s `multiview` uses `--features native`. Enable `default_fonts` explicitly when disabling egui adapter defaults and relying on bundled fonts. See the [example commands](docs/EXAMPLES.md).
- Replace `NativeDockspaceApp::native_host_handler()` and the forked eframe launch with `run_native_multiview(options, context, &mut app)`. For custom root UI, implement `NativeMultiviewApp` and compose the dock area with `NativeFrame::show` or `show_root_surfaces`. Use `NativeRunOptions::window` for root window attributes, `frame_finished` to observe renderer settlement, and `pending_work()` for current wait reasons. See the [native integration guide](crates/egui_dockspace_native/README.md#integrate) and [fork patch list](crates/egui_dockspace_native/README.md#fork-patches).

### Added

- Use `DockspaceLayout::single` or `single_surface` for a one-surface workspace and `DockspaceHostFrame::move_current` for a direct move inside a host frame. `DockPresentationConfig::first_difference` identifies the first geometry or timing setting that differs between two configurations.
- Native hosts can query `native_drag_tear_off_preview` for the dragged content and placement and `native_drag_tear_off_status` for the lifetime of an individual drag. `TearOffMode` indicates whether the drag should use a provisional window or a child that already owns the payload. `SurfacePaintPlan` exposes drag, drop, and contained transform previews to renderers.
- `dockspace_winit` adds `MultiWindowRepaintScheduler`, `MouseInput::modifiers`, and the optional `native::NativeWindowHost<R>` for native placement, effects, and retirement.
- `egui_dockspace::winit::WgpuRenderer` shares GPU resources across windows and reports presentation per window. `WinitIntegration::new_for_viewport` and viewport-addressed `RepaintRequest` support routing each window's input and repaint requests.
- `Dockspace::show` and `Dockspace::run` infer the sole surface. The builder accepts document JSON under `serde` and initial motion settings under `motion`. `DockspaceOutput::output` and `output_mut` provide access to the complete egui output before splitting off its receipt, and `&mut T` can be used as a `PaneView` when `T` implements it. `DockStyle::from_egui_context` derives geometry using the current egui fonts.

### Fixed

- Native drag motion and release can use exact source delivery when capture is unknown. A nested layout tab now takes its tear-off anchor from the enclosing tab bar, and release uses the current presented source cue.
- Moving a live native preview no longer repaints the source solely because the desktop placement changed. Release can proceed immediately when the current source presentation authorizes it.
- Applying an egui tab preset preserves font-derived tab geometry. Native window observation and placement avoid the macOS minimized-state query that can deadlock.

### Experimental native adapter

- The unpublished adapter uses a synchronous winit `ApplicationHandler` and the shared `WgpuRenderer`. A provisional OS window follows a dragged tab or group without taking focus or intercepting pointer hit tests, hides over dock targets, and hands off to a managed child on release after first-live presentation. Escape and capture loss retire the preview without moving the panes.
- The eight live scenarios were verified on a macOS desktop and X11 with Xvfb, Openbox, and software WGPU. macOS adopts the same OS window. X11 replaces its override-redirect preview after the managed child presents. Windows cross-window input remains a follow-up, and Wayland support is client-local. [Platform support](docs/PLATFORM_SUPPORT.md#live-tear-off-qualification)
- The native workspace pins `egui` and `egui-winit` to `Latias94/egui` `v0.37.0-dockspace.3` and `winit` to `Latias94/winit` `v0.30.13-dockspace.2`. The egui pin restores viewport-local input cancellation on capture loss. Official `eframe::App::ui` examples remain available in the registry-backed workspace. [Fork distribution policy](docs/MAINTAINING.md#experimental-native-adapter-and-fork-distribution-policy)

## [0.1.0] - 2026-11-29

Initial public crates.io release of **`dockspace`**, **`dockspace_winit`**, and **`egui_dockspace`** — a renderer-neutral docking layout and interaction engine for Rust editor UIs (`#![forbid(unsafe_code)]`, Rust `1.95+` MSRV), shipping with an official zero-fork `egui 0.37` adapter for desktop and WebAssembly.

### Highlights

- **Composable layouts without forced wrappers**: Mix bare panes, tab groups, nested layouts inside a named tab, splits, shared-track grids, and contained floating groups, with per-pane min/preferred/max sizing, hide/show visibility, and deferred async close approval.
- **Official `egui 0.37`, zero forks**: Run the same app on desktop (`wgpu`) and in the browser (`web` / WebAssembly) with full drag docking, 5-way drop guides, customizable tab chrome, keyboard navigation, `AccessKit`, and `serde` JSON layout persistence — or integrate into your own `winit` loop or `eframe::App::ui` callback.
- **Works with any Rust UI framework (`dockspace::host`)**: Zero GUI, GPU, or async dependencies in the core, with a three-tier display-list, visitor, and logical-host integration kit already proven across `egui`, `Open GPUI`, `winit + softbuffer`, and `ratatui`.
- **Smooth motion & fail-closed input**: Interruptible spring/tween layout reflow (honoring reduced-motion settings) backed by deterministic two-step presentation settlement so clicks never slip through modals or stale geometry.
- **Hardened `wgpu 30` desktop & browser startup**: Built-in adapter/backend overrides, software and WebGL2 fallback paths, oversized surface clamping, and device/context-loss recovery reporting.

### Added

#### `dockspace` `0.1.0` (`Apache-2.0`)

- **Core docking engine**: Composable `Pane` / `Tabs` / `Split` / `Grid` layout tree, contained floating roots, atomic multi-arm junction resizing, per-pane `PaneSizing` constraints, non-destructive visibility toggling, deferred close approval, and granular `DockPolicy` rules using `f64` logical geometry.
- **Three-tier `dockspace::host` integration kit**: Owned `'static` `SurfaceDisplayList` & `SurfaceProgramVisitor` (Tier 1), `LogicalHost` with fail-closed `PointerClearance` and independent click/drag/scroll lanes (Tier 2), and native multiview synchronization helpers (Tier 3).
- **Optional features & examples**: Default `motion` feature (`Tween`, `CubicBezier`, `CriticalSpring`, `MotionMode::Off`), optional `serde` JSON layout documents with stable external keys decoupled from pane content, and runnable `layout_commands`, `persistence`, and `custom_ui_host` examples (plus the standalone `integration/ratatui-demo` TUI workbench).

#### `dockspace_winit` `0.1.0` (`MIT OR Apache-2.0`)

- **Shared `winit 0.30` helpers**: Zero-UI-dependency `SurfaceCoordinates`, `MouseInput` (position invalidation across resize/DPI/move/departure without dropping active drags), and `RepaintScheduler`, plus optional `native` (`NativeWindows`, `observe_window`, `window_attributes`, `request_outer_bounds`), selectable Linux backends (`x11`, `wayland`, `wayland-csd-adwaita`), and software-rendered `software` / `multiview` examples.

#### `egui_dockspace` `0.1.0` (`MIT OR Apache-2.0`)

- **Complete `egui 0.37` adapter**: `Dockspace`, `DockspaceBuilder`, `PaneView` (including `Box<dyn PaneView>`), `PaneResponse` widget/scroll registration, theme-derived `DockStyle` presets (`Dockspace`, `Rounded`, `EguiTiles`), chrome customization hooks, `DockInputConfig`, keyboard navigation, optional `accesskit`, `motion`, and `serde` workspace persistence.
- **Desktop, browser, & custom hosts**: Unified `winit::run_native` (`wgpu`) and `winit::run_web` (`web` / WebAssembly) runners, `winit::WinitIntegration` for caller-owned event loops, `Dockspace::show_single_surface` for `eframe::App::ui` callbacks, and hardened `wgpu 30` recovery on desktop and browsers.
- **Runnable example suite**: `workbench`, `winit`, `custom_winit`, `ide_workflows`, `shared_grid`, `workspace_persistence`, `basic`, `composable`, and `background_save`, plus the live browser workbench in `integration/egui-web-demo`.

### Notes

- **Licenses**: `dockspace` is licensed under `Apache-2.0`; `dockspace_winit`, `egui_dockspace`, and the unpublished experimental `egui_dockspace_native` adapter are dual-licensed under `MIT OR Apache-2.0`. See [THIRD_PARTY.md](THIRD_PARTY.md).
- **Experimental multi-OS-window support (`egui_dockspace_native`)**: Remains unpublished (`publish = false`) and distributed via the separate fork workspace in `integration/egui-fork-workspace/Cargo.toml` pinned to `Latias94/egui` and `Latias94/winit`. See [docs/MAINTAINING.md](docs/MAINTAINING.md#experimental-native-adapter-and-fork-distribution-policy) and [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md).

[Unreleased]: https://github.com/Latias94/dockspace/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/Latias94/dockspace/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/Latias94/dockspace/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Latias94/dockspace/releases/tag/v0.1.0
