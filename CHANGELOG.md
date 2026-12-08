# Changelog

This changelog covers the Dockspace workspace crates (`dockspace`, `dockspace_chrome`, `dockspace_os`, and `gpui_kit_dockspace`, plus historical `0.1.x`–`0.2.x` releases).

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html). During `0.x`, breaking changes may occur on minor versions.

## [Unreleased]

## [0.3.0] - 2026-12-08

Fearless breaking architectural reset focusing `dockspace` as a lean, renderer-neutral docking layout/interaction/multiview engine paired with a flagship zero-fork **`gpui_kit_dockspace`** adapter (`gpui-pre` & `gpui-fast`). See [ADR-0009](docs/adr/0009-v030-architecture.md).

### Added

- **Flagship `gpui_kit_dockspace` adapter (`#![forbid(unsafe_code)]`)**: Dual-backend GPUI adapter supporting both `gpui-pre` (default) and `gpui-fast` via `gpui-kit 0.12`, solving layouts inside `Element::prepaint` with 0-frame resize lag, rendering native `gpui-component` `TabBar`/`Tab`/`Button`/`PopupMenu`/`Theme` via pluggable `DockChromeSkin` (`GpuiKitDockSkin`), clipping panes with `Window::with_content_mask`, honoring `gpui_base::Root` modal occlusion via `Hitbox::is_hovered_at`, and driving multi-window Pop-Out, Dock-Back, and live desktop tear-off with zero GPUI forks.
- **Thin zero-fork OS helper `dockspace_os`**: Isolates minimal `raw-window-handle` desktop cursor, monitor work-area/DPI, Z-order hit-testing, window positioning, and hit-test-passthrough primitives (`Win32`, `AppKit`, optional `X11`, with safe fallback on Wayland/WASM).
- **Opt-in pure-math chrome solver `dockspace_chrome`**: Extracted `SolvedTabStrip` and `SolvedPopupMenu` for host frameworks without native tab bars (such as `ratatui` or custom GPU UIs).
- **First-class collapsible `EdgeDock` drawers & external data drag (`AnyDrag`)**: Added `EdgeDockSpec`, `SolvedEdgeDock`, drag-below-minimum snap-to-collapse, full `LayoutDirection::Rtl` mirroring, and non-mutating `update_external_drag` / `clear_external_drag` with dwell-to-activate-tab.
- **Unified `Dockspace` controller & streamlined `v0.3.0` core**: Consolidates layout solving, sizing constraints (`PaneSizing`, `PreferCentral`, `Adjacent`/`Outward`, `Clip`/`Compress`), N-ary `Split`, Fixed & Auto shared-track `Grid`, multi-arm `SplitterJunction`s, bare `Pane`s, nested `Layout` tabs, contained floating frames, deferred async `ClosePlan`/`CloseToken` approval, analytic spring/bezier `motion`, external-key `DockDocument` persistence (`schema_version = 3`), and `DockEffect` multiview lifecycles behind one cohesive API with only `thiserror` (+ optional `serde`/`serde_json`).

### Removed

- Removed the abandoned `open-gpui` harness (`integration/gpui-harness`) and legacy `egui` / forked-`winit` crates (`egui_dockspace`, `egui_dockspace_native`, `dockspace_winit`, `dockspace_host_conformance`, and associated `integration/egui-*` harnesses).
- Removed core-owned tab text measurement, popup menu chrome, and multi-phase immediate-mode presentation-settlement ceremony (`LogicalHost`, `LogicalPresentationToken`, `SurfacePresentationResult`).

### Changed

- Migrated `integration/ratatui-demo` onto `dockspace v0.3.0` + `dockspace_chrome`.

## [0.2.1] - 2026-12-01

Backwards-compatible, drop-in upgrade from `0.2.0` across `dockspace`, `dockspace_winit`, and `egui_dockspace`, adding custom WGPU rendering hooks, automatic pane capture, tab/drag/touch UX polish, WebGL2 context-loss recovery, and native multiview hardening.

### Added

- **Custom WGPU pipelines & render pass configuration (`egui_dockspace`)**: Implement `WinitApp::on_renderer_ready` with `WgpuContext` to build pipelines and register native textures (re-invoked after WebGL2 fallback/restoration and whenever surface recovery changes the color format). Use `NativeRunnerOptions` and `run_native_with_renderer` to configure device features and limits, present mode, multisampling, and depth/stencil attachments, or access `instance`, `adapter`, `device`, `queue`, and per-format egui renderers directly on `WgpuRenderer`. See the new [WGPU viewport example](https://github.com/Latias94/dockspace/blob/main/crates/egui_dockspace/examples/wgpu_viewport.rs).
- **Application chrome & automatic pane capture (`egui_dockspace`)**: Use `Dockspace::run_with_ui` and `Dockspace::run_with_chrome` to draw surrounding panels, overlays, and post-pane shortcuts inside one complete egui output, including when the workspace is empty. Use `PaneResponse::{capture, capture_with, merge, with_inner}` to register same-layer pane widgets automatically and combine nested responses.
- **Custom tab tooltips & missing-pane fallback (`egui_dockspace`)**: Override `PaneView::{has_tab_tooltip, tab_tooltip_ui}` for custom tab hover tooltips and `PaneView::missing_pane_ui` to render placeholder or recovery views when `title` returns `None`, with captured default placeholder content and shared focus/receiver handling.
- **Prelude, re-exports, & workspace conveniences**: Import common types from `egui_dockspace::prelude` and use the re-exported `egui_dockspace::egui` (plus `winit::{egui_wgpu, wgpu}` under `wgpu`) to avoid version mismatches. Added `dockspace::model::ItemMap<K>`, `DockspaceDocumentId::{from_u128, from_name}`, `DockspaceView::is_item_open`, `DockspaceCloseOutcome::items`, `Dockspace::{is_item_visible, update_policy, update_style}`, `DockMenuItem::{with_shortcut_text, with_checked}`, and `DockspaceHostFrame::fit_contained_to_surface_current` (`Dockspace::run_single_surface_with_ui_and_fit_contained`). See [Migrating from eframe](https://github.com/Latias94/dockspace/blob/main/crates/egui_dockspace/docs/guide.md#migrating-from-eframe).

### Changed

- **Overflowing tab strips & active-pane focus**: Overflowing tab bars now reserve space for scroll arrows and edge-scroll when a dragged tab approaches either end, while wider default minimum tab widths (`96.0` pt) keep titles readable. Active-group visual cues distinguish the focused tab group, and `DockInputConfig::ide()` enables `Ctrl+Tab` / `Ctrl+Shift+Tab` cycling with pane focus handoff.
- **Drag, drop, & floating pane polish**: Drag previews clearly distinguish docking from floating, rejected drop targets show the no-drop cursor, and active gesture cursors remain stable across hit targets. The workbench keeps floating panes reachable during resize, shows the running GPU backend, and supports selecting scene objects from the preview.
- **Browser & touch workbench**: The browser workbench adds touch long-press feedback and a `Float` action, follows the system theme on startup, and provides fullscreen and compact mobile controls.
- **Native drag previews (`egui_dockspace`, `egui_dockspace_native`)**: Passive provisional drag windows now match live tab chrome and show pane titles by default. Implement `PaneView::native_drag_preview_ui` for read-only content during tear-off while live managed panes retain their own input, widget state, and output callbacks.
- **Custom host pacing & retry helpers (`dockspace_winit`, `egui_dockspace`)**: Custom `winit` hosts can apply `WgpuRenderer::repaint_pacing` (`#[non_exhaustive]`) to defer redraws while a surface is hidden, unavailable, or recovering. Hosts using `dockspace_winit::native::NativeWindowHost` should call `retry_initial_placements` in `about_to_wait` and include `initial_placement_retry_deadline()` when scheduling the next wake.

### Fixed

- **Native tear-off & child-window drags**: Native tear-off waits for a current source presentation when newer measurements arrive, keeps preview queries valid through release, keeps tab grabs aligned in narrow and floating panes, indexes drag-source membership once per paint traversal, and lets moving children redock or cleanly restore their original geometry (including across DPI monitor crossings) on Escape.
- **Native root close & workspace replacement**: The native root stays interactive while a close decision is pending (including during resize and zoom changes), accepted shutdowns isolate late input and retain the committed layout, workspace replacement retires superseded close plans, and restored child windows fit the selected monitor work area.
- **WebGL2 recovery & oversized GPU surfaces**: The browser preserves the font atlas across WebGPU fallback (deferring managed texture sync until first paint so resized atlases stay within backend limits), recovers WebGL2 in place on the same canvas after `webglcontextlost` even when racing queued redraws or init callbacks, and reports ready only after the first presented frame. Oversized GPU surfaces scale both axes uniformly so drawing and pointer hit-testing stay aligned.
- **Motion, coordinate authority, & recovery**: Layout motion settles cleanly when host timestamps go backward, become invalid, or a surface becomes unavailable. Fresh native observations with unchanged local projections preserve in-flight scenes, active layout motion, and contained-floating recovery measurements.
- **Keyboard, wheel, & accessibility routing**: Wheel input reaches overflowing tab bars and local tab bodies in callback hosts, popup focus blocks background keyboard actions, pending pane input preserves host shortcuts in order, and closing or deactivating one winit window preserves accessibility tree updates for sibling windows sharing its egui context.
- **Platform windowing, packaging, & examples**: Restored X11 minimization reporting, accepted Wayland unknown visibility with initial-placement backoff, hardened provisional native window recovery and rapid X11 second-drag handoff, retained `tests/helpers.rs` in the `dockspace_winit` crate package, adapted native examples to smaller displays without idle redraws when paused, and updated the Ratatui demo to redraw on demand, retry deferred paints, and align close controls and wide labels with terminal cells.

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
