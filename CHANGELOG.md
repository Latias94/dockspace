# Changelog

All notable changes to the public Dockspace crates (`dockspace`, `dockspace_winit`, and `egui_dockspace`) are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html). During `0.x`, breaking changes may occur on minor versions.

## [Unreleased]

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

[Unreleased]: https://github.com/Latias94/dockspace/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Latias94/dockspace/releases/tag/v0.1.0
