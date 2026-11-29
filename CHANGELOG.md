# Changelog

All notable changes to the public Dockspace crates (`dockspace`, `dockspace_winit`,
and `egui_dockspace`) are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
During `0.x`, breaking changes may occur on minor versions.

## [Unreleased]

## [0.1.0] - 2026-11-29

Initial public crates.io release of **`dockspace`**, **`dockspace_winit`**, and
**`egui_dockspace`** — targeting MSRV Rust `1.95` (`edition = "2024"`),
`egui 0.37`, `winit 0.30`, and `wgpu 30`, with `#![forbid(unsafe_code)]` and
first-class desktop + WebAssembly support.

### Highlights

- **Renderer-neutral core (`dockspace`)** with zero GUI, windowing, GPU, or
  async-runtime dependencies, plus a three-tier `dockspace::host` integration
  kit proven across `egui`, `Open GPUI`, `winit + softbuffer`, and `ratatui`.
- **Composable layouts** combining bare `Pane`s, `Tabs` (including nested layout
  tabs), `Split`s, shared-track `Grid`s, contained floating roots, per-pane
  `PaneSizing` bounds, item visibility toggling, and deferred async close
  approval.
- **Deterministic frame & input authority** with two-step presentation
  settlement (`Presented` / `Dropped`), fail-closed `PointerClearance`
  occlusion checks, and interruptible `motion` (honoring reduced-motion
  preferences).
- **Zero-fork `egui 0.37` adapter (`egui_dockspace`)** shipping one `NativeApp`
  model across desktop (`wgpu`), browser (`web` / WebAssembly), caller-owned
  `winit` event loops (`WinitIntegration`), and `eframe::App::ui` callbacks.
- **Production-hardened `wgpu 30` presentation** on desktop and browsers,
  including environment adapter overrides, software/WebGL2 fallback paths,
  oversized surface clamping, and device/context-loss recovery reporting.

### Added

#### `dockspace` `0.1.0` (`Apache-2.0`)

- **Core docking model & solver**:
  - Composable `Pane` / `Tabs` / `Split` / `Grid` layout tree with named nested
    layout tabs, bare panes without forced tab bars, contained floating roots,
    shared `Grid` row/column tracks, atomic multi-arm junction resizing, and
    per-pane `PaneSizing` (min / preferred / max / fixed) constraints.
  - Application-owned pane registry keyed by stable `ItemId`, non-destructive
    visibility toggling (`set_item_visibility_current`, `is_visible`,
    `visible_items`), and immediate or asynchronous deferred close approval
    (`CloseDecision`, `CloseDecisionToken`).
  - Granular `DockPolicy` and `DockItemRule` controls (move, close, undocking,
    tab reorder, per-root resize axis locking, `RootAllocation`, compatibility
    groups) with `f64` logical geometry throughout core and persistence.
- **Three-tier `dockspace::host` integration kit**:
  - **Tier 1 (`SurfaceDisplayList`, `SurfaceProgramVisitor`, `SurfaceMetrics`,
    `SurfaceMeasurer`)**: compile a frame into an owned `'static` display list
    for retained UIs and deferred GPU queues, or stream directly into an
    immediate-mode renderer.
  - **Tier 2 (`LogicalHost`, `LogicalPointerEvent`, `PointerClearance`,
    `LogicalPresentationToken`)**: single- and multi-surface logical hosting
    with atomic presentation settlement and independent Click / Drag / Scroll
    lane resolution.
  - **Tier 3 (`NativeReportDigest`, `NativeWindowRetirementState`, curated
    native-window registry re-exports)**: shared native-window synchronization,
    deduplicated repaints, and retirement quiescence tracking.
- **Optional features**:
  - `motion` *(enabled by default)*: interruptible layout and chrome geometry
    transitions (`Transition::Instant`, `Tween` with built-in or custom
    `CubicBezier` curves, `CriticalSpring`, `MotionMode::Off`) driven by a
    host-supplied monotonic clock.
  - `serde`: JSON layout documents (`DockspaceDocumentBootstrap`,
    `save_document_json`, `from_document_json`, `item_id_for_external_key`)
    decoupled from pane content and file storage, with optional native window
    placement preferences.
- **Runnable examples**: `layout_commands`, `persistence` (`serde`), and
  `custom_ui_host`, alongside standalone `integration/ratatui-demo` (TUI
  reference adapter with `TestBackend` tests) and
  `integration/dockspace-host-harness`.

#### `dockspace_winit` `0.1.0` (`MIT OR Apache-2.0`)

- **Shared `winit 0.30` helpers** with zero GUI or GPU dependencies:
  - `SurfaceCoordinates` for explicit physical-to-logical surface mapping
    including UI zoom scales.
  - `MouseInput` for single-window mouse/modifier sampling and automatic
    position invalidation across cursor departure, resize, move, and DPI
    changes without dropping active drags.
  - `RepaintScheduler` for deduplicated earliest-deadline wakeup scheduling,
    plus `backend` re-exporting the matching `winit` version.
- **Optional `native` helpers** (`native-windows` + `native-geometry`):
  - `NativeWindows<T>` window resource registry following committed root
    continuations, `observe_window`, `window_attributes`, and
    `request_outer_bounds` with decoration-extent compensation.
- **Selectable Linux backends** (`x11`, `wayland`, `wayland-csd-adwaita`) and
  runnable software-rendered `software` and `multiview` examples
  (`example-app`).

#### `egui_dockspace` `0.1.0` (`MIT OR Apache-2.0`)

- **Complete `egui 0.37` docking adapter**:
  - `Dockspace`, `DockspaceBuilder`, `PaneView` (including `Box<dyn PaneView>`),
    and `PaneResponse` widget input/scroll registration for reliable pointer
    ownership alongside docking gestures.
  - Theme-derived `DockStyle` with `DockDensity`, `TabStylePreset::{Dockspace,
    Rounded, EguiTiles}`, `TabBarVisibility::AutoHideSingle`,
    `PaneOverflowPolicy::{Clip, Compress}`, and `PaneView` chrome hooks
    (`TabBarSlot::BeforeTabs` / `AfterTabs`, custom tabs, splitters, menus,
    drop guides, and previews).
  - Configurable `DockInputConfig` (`DockingActivation`, `Ctrl+Tab` cycling,
    middle-click close, `SplitterDoubleClick::{Preferred, Equalize}`), keyboard
    navigation, optional `accesskit` delivery, `motion`, and `serde` workspace
    persistence.
- **Unified host paths**:
  - `winit::run_native` (`wgpu`) for single-window desktop applications with
    full drag docking, contained floats, and focus confirmation.
  - `winit::run_web` (`web` on `wasm32-unknown-unknown`) running the same
    `NativeApp` inside an HTML canvas.
  - `winit::WinitIntegration` (`winit`) for caller-owned event loops and custom
    renderers with output-backpressure deferral (`DockspaceError::into_deferred_input`).
  - `Dockspace::show_single_surface` for ordinary `eframe::App::ui` callbacks.
- **Hardened `wgpu 30` desktop & browser presentation**:
  - Desktop `WGPU_BACKEND` / `WGPU_ADAPTER_NAME` / `WGPU_POWER_PREF` overrides,
    software fallback adapter retry, oversized surface clamping
    (`max_texture_dimension_2d`), low-latency opaque swapchain defaults, and
    uncaptured error / `NativeError::DeviceLost` reporting.
  - Browser non-secure context WebGL2 selection, software WebGPU fallback to
    WebGL2, first-frame WebGPU canvas replacement fallback, and
    `webglcontextlost` recovery reporting.
- **Runnable examples**: `workbench`, `winit`, `custom_winit`, `ide_workflows`,
  `shared_grid`, `workspace_persistence`, `basic`, `composable`, and
  `background_save`, plus the live browser workbench in
  `integration/egui-web-demo`.

### Compatibility & Distribution Notes

- **MSRV & Safety**: Rust `1.95` (`edition = "2024"`), `#![forbid(unsafe_code)]`
  across all public workspace crates, with zero `unsafe` in `dockspace`,
  `dockspace_winit`, and `egui_dockspace`.
- **Licenses**: `dockspace` is licensed under `Apache-2.0`; `dockspace_winit`,
  `egui_dockspace`, and the unpublished experimental `egui_dockspace_native`
  adapter are dual-licensed under `MIT OR Apache-2.0`. See
  [THIRD_PARTY.md](THIRD_PARTY.md).
- **Experimental native multiview (`egui_dockspace_native`)**: remains
  unpublished (`publish = false`) and distributed via the separate fork
  workspace in `integration/egui-fork-workspace/Cargo.toml` pinned to
  `Latias94/egui` and `Latias94/winit`. See
  [docs/MAINTAINING.md](docs/MAINTAINING.md#experimental-native-adapter-and-fork-distribution-policy).

[Unreleased]: https://github.com/Latias94/dockspace/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Latias94/dockspace/releases/tag/v0.1.0
