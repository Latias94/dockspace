# `dockspace`

[![Crates.io](https://img.shields.io/crates/v/dockspace.svg)](https://crates.io/crates/dockspace)
[![docs.rs](https://docs.rs/dockspace/badge.svg)](https://docs.rs/dockspace)
[![CI](https://github.com/Latias94/dockspace/actions/workflows/ci.yml/badge.svg)](https://github.com/Latias94/dockspace/actions/workflows/ci.yml)
[![License](https://img.shields.io/crates/l/dockspace.svg)](#license)

Renderer-neutral docking layout, constraint solver, gesture, and multiview engine for Rust editor UIs (`#![forbid(unsafe_code)]`, Rust `1.88+`, Edition 2024).

![Dockspace official GPUI 0.3 Relay Workbench: pure GPUI docking, 5-way compass split, 2x2 Grid 4-way junction resize, collapsible EdgeDock, floating palette, and Dark/Light theme](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/gpui-workbench.gif)

| `gpui-kit 1.1` (`gpui_kit_dockspace`) | `egui 0.38` / `eframe 0.38` (`egui_dockspace`) |
| :---: | :---: |
| ![Dockspace gpui-kit workbench demo](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/workbench.gif) | ![Dockspace egui/eframe workbench demo](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/egui-workbench.gif) |

![Dockspace Native OS Multiview: pop out a live editor into a native OS window, work side by side with synchronized Dark/Light native titlebars, and dock back into the main window](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/multiview.gif)

## Which crate should I depend on?

| If you are building with… | Add this crate |
| --- | --- |
| **Official standalone `gpui 0.3`** | [`gpui_dockspace`](https://crates.io/crates/gpui_dockspace) |
| **GPUI + `gpui-kit 1.1`** (`gpui-pre` or `gpui-fast`) | [`gpui_kit_dockspace`](https://crates.io/crates/gpui_kit_dockspace) |
| **`egui` / `eframe`** | [`egui_dockspace`](https://crates.io/crates/egui_dockspace) |
| **Custom renderer, WGPU, or terminal (`ratatui`)** | `dockspace` (+ optional [`dockspace_chrome`](https://crates.io/crates/dockspace_chrome), [`dockspace_host`](https://crates.io/crates/dockspace_host) & [`dockspace_os`](https://crates.io/crates/dockspace_os)) |

## Why `dockspace`?

- **Minimal dependency footprint**: only `thiserror` (+ optional `serde`/`serde_json`). Zero GUI, GPU, OS, or async runtime dependencies — runs natively on desktop, terminal (`ratatui`), and `wasm32-unknown-unknown`.
- **Complete editor docking model**:
  - Bare `Pane`s (no forced tab bars), `Tabs` supporting direct items, first-class tab pinning, and named nested `Layout` tabs, N-ary `Split`, Fixed & Auto shared-track `Grid`s with atomic multi-arm junctions (`JunctionId` / `SolvedJunction`), and persistent `Central` anchors (`RootAllocation::PreferCentral`).
  - Per-pane `PaneSizing` (`min` / `max` / `preferred` / `fixed`), `Adjacent` & `Outward` resize propagation, `Clip` & `Compress` overflow policies, double-click equalize, and `Escape` cancel restore.
  - Collapsible `EdgeDock` drawers (`Left` / `Right` / `Top` / `Bottom`) supporting `EdgeDockMode::Docked` and overlay `EdgeDockMode::Island`, `LayoutConfig::island()` / `docked()` spacing presets, snap-to-collapse, full `LayoutDirection::Rtl` mirroring, and transient container/root `Zoom`.
  - Contained floating frames (move, 8-way resize, Z-order, internal splits/grids, `Alt`-drag to redock, `DockReturnAnchor`, `FloatingRebaseMode` coordinate rebasing), 5-way `DropGuides` with hover-tab dwell, explicit `DragHoverState`, external data drag (`AnyDrag`), and deferred async `ClosePlan` / `CloseToken` approval.
- **Fine-grained `WorkspaceRevision` & typed events**: separate `version`, `geometry`, `z_order`, and `durable` monotonic counters plus distinct `DockEvent::FloatingRaised` vs `DockEvent::FloatingUpdated` so hosts can validate hit-test geometry, refresh Z-order layers, and trigger persistence independently.
- **Schema v4 flat-arena persistence (`feature = "serde"`)**: iterative flat node arena (`DOCK_DOCUMENT_SCHEMA_VERSION = 4`) immune to recursion-depth limits, compact JSON output, typed `PersistenceError` validation with atomic rollback, durable `ExternalKey` placeholders for unloaded plugins, and DPI-aware `ViewportPlacement`.
- **Analytic motion (`feature = "motion"`)**: interruptible critically-damped spring and cubic-bezier layout/overlay transitions respecting reduced-motion preferences.
- **Dear ImGui-parity multiview protocol (`feature = "multiview"`)**: `pop_out`, `dock_back`, `dock_back_to_primary`, `recover_surface_to_primary`, live desktop tear-off with provisional ghost surfaces, and host-executed `DockEffect` commands.

## Feature flags

| Feature | Default | Description |
| --- | --- | --- |
| `motion` | Yes | Analytic spring/bezier `RectMotion` transitions (`MotionSettings`, `MotionPreference`) |
| `multiview` | Yes | Multi-surface desktop drag (`DesktopDragInput`, `MonitorWorkArea`, `ViewportSnapshot`) |
| `serde` | No | Schema v4 flat-arena `DockDocument` JSON persistence (`serde` + `serde_json`) |

## Quickstart

```toml
[dependencies]
dockspace = { version = "0.11", features = ["motion", "multiview", "serde"] }
```

```rust
use dockspace::{
    Axis, DefaultMetrics, DockLayout, DockNode, DockPolicy, Dockspace, ItemId, LayoutDirection,
    LogicalRect, MAIN_SURFACE,
};

let layout = DockLayout::single(
    DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::central_tabs([ItemId::const_new::<1>()]), DockNode::tabs([ItemId::const_new::<2>()])],
    )
    .expect("valid split"),
);
let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("workspace");
let bounds = LogicalRect::new(0.0, 0.0, 1280.0, 720.0).expect("bounds");
let solved = ds
    .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
    .expect("solved layout");
assert_eq!(solved.main.expect("main tree").panes.len(), 2);
```

## Official adapters & companions

- [`gpui_dockspace`](../gpui_dockspace): official pure `gpui 0.3` adapter with built-in dark/light skin and native multiview.
- [`gpui_kit_dockspace`](../gpui_kit_dockspace): GPUI + `gpui-kit 1.1` adapter (`gpui-pre` over official `gpui 0.3` & `gpui-fast`).
- [`egui_dockspace`](../egui_dockspace): official `egui 0.38` / `eframe 0.38` adapter (`wasm32`-ready + optional live OS tear-off).
- [`dockspace_chrome`](../dockspace_chrome): opt-in pure-math horizontal tab-strip, 6-layer surface hit arbitration, visual craft, and overflow popup solver.
- [`dockspace_host`](../dockspace_host): toolkit-independent session, close-cascade, deferred-drop, chrome-input, gesture, and window-lifecycle coordinator.
- [`dockspace_os`](../dockspace_os): thin lifetime-bound `raw-window-handle` OS bridge for live desktop tear-off.
- [`integration/ratatui-demo`](../../integration/ratatui-demo): standalone terminal workbench proof.

## License

Dual-licensed under MIT or Apache-2.0.
