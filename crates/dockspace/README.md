# `dockspace` (`v0.3.0`)

Renderer-neutral docking layout, constraint solver, gesture, and multiview engine for Rust editor UIs (`#![forbid(unsafe_code)]`, Rust `1.88+`, Edition 2024).

## Why `dockspace`?

- **Minimal dependency footprint**: only `thiserror` (+ optional `serde`/`serde_json`). Zero GUI, GPU, OS, or async runtime dependencies — runs natively on desktop, terminal (`ratatui`), and `wasm32-unknown-unknown`.
- **Complete editor docking model**:
  - Bare `Pane`s (no forced tab bars), `Tabs` supporting direct items and named nested `Layout` tabs, N-ary `Split`, Fixed & Auto shared-track `Grid`s with atomic multi-arm `SplitterJunction`s, and persistent `Central` anchors (`RootAllocation::PreferCentral`).
  - Per-pane `PaneSizing` (`min` / `max` / `preferred` / `fixed`), `Adjacent` & `Outward` resize propagation, `Clip` & `Compress` overflow policies, double-click equalize, and `Escape` cancel restore.
  - Collapsible `EdgeDock` drawers (`Left` / `Right` / `Top` / `Bottom`) with snap-to-collapse and full `LayoutDirection::Rtl` mirroring, plus transient container/root `Zoom`.
  - Contained floating frames (move, 8-way resize, Z-order, internal splits/grids, `Alt`-drag to redock), 5-way `DropGuides` with hover-tab dwell, external data drag (`AnyDrag`), and deferred async `ClosePlan` / `CloseToken` approval.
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

```rust
use dockspace::{
    Axis, DefaultMetrics, DockLayout, DockNode, DockPolicy, Dockspace, ItemId, LayoutDirection,
    LogicalRect, MAIN_SURFACE,
};

let layout = DockLayout::single(
    DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::central_tabs([ItemId::new(1)]), DockNode::tabs([ItemId::new(2)])],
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

- [`gpui_kit_dockspace`](../gpui_kit_dockspace): flagship zero-fork GPUI + `gpui-kit 0.13` adapter (`gpui-pre` & `gpui-fast`).
- [`egui_dockspace`](../egui_dockspace): official zero-fork `egui 0.38` / `eframe 0.38` adapter (`wasm32`-ready + optional live OS tear-off).
- [`dockspace_chrome`](../dockspace_chrome): opt-in pure-math horizontal tab-strip and overflow popup solver.
- [`dockspace_os`](../dockspace_os): thin lifetime-bound `raw-window-handle` OS bridge for live desktop tear-off.
- [`integration/ratatui-demo`](../../integration/ratatui-demo): standalone terminal workbench proof.

## License

Dual-licensed under MIT or Apache-2.0.
