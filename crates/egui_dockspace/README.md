# `egui_dockspace`

[![Crates.io](https://img.shields.io/crates/v/egui_dockspace.svg)](https://crates.io/crates/egui_dockspace)
[![docs.rs](https://docs.rs/egui_dockspace/badge.svg)](https://docs.rs/egui_dockspace)
[![License](https://img.shields.io/crates/l/egui_dockspace.svg)](#license)

Official zero-fork [`egui`](https://crates.io/crates/egui) adapter for [`dockspace`](../dockspace), built directly on official crates.io `egui 0.38` + `eframe 0.38` with `#![forbid(unsafe_code)]` (Rust `1.95+`, Edition 2024).

![egui_dockspace pure crates.io eframe workbench demo](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/egui-workbench.gif)

## Two-tier multi-window architecture (your choice)

`egui_dockspace` gives you two clean options without ever forcing a framework fork:

| Mode | Dependencies | What you get |
| --- | --- | --- |
| **Pure crates.io (default, 0 patch / 0 fork)** | `egui_dockspace` (default features) | Full single-window docking (5-way compass guides, N-ary splits, 2×2+ shared-track grids with atomic 4-way junctions, collapsible `EdgeDock` drawers with click-to-collapse chevrons, nested layout tabs, temporary zoom, contained floating windows with Z-order occlusion, 8-way edge resize, and draggable internal splitters/4-way junctions, `Shift` float polarity, crisp vector `Painter` icons, `egui::Area`-backed wheel-scrollable overflow menus, rich right-click tab context menu, `arm_pane_drag` & external data drag, active-gesture scroll/zoom blocking, `empty_central_ui` / `empty_surface_ui`, spring motion, Schema v4 flat-arena persistence, `wasm32` support) **plus** programmatic multi-window OS Pop-Out & one-click `Dock Back` via `egui::Context::show_viewport_immediate` |
| **Live OS tear-off (`feature = "native-multiview"`)** | Enable `native-multiview` + implement `NativeViewportHandles` | Adds Dear ImGui-parity live desktop drag tear-off with real-time single-panel preview (`PaneViewer::provisional_preview_ui`), cross-window docking, foreign-window Z-order occlusion, and DPI-aware cross-monitor placement via `dockspace_os`. Works with either **0-fork `winit` + `egui-winit`** OR `eframe 0.38` with the optional ~85-line (`+83/-2`) [`patches/eframe-0.38-viewport-handles.patch`](../../patches/eframe-0.38-viewport-handles.patch) |

## Quick start (pure crates.io `eframe 0.38`)

```toml
[dependencies]
egui_dockspace = "0.3"
```

```sh
cargo run -p egui_dockspace --example eframe_workbench
# Optional flags: --theme light | --no-central | --empty-central
```

```rust
use dockspace::{DockLayout, DockNode, DockPolicy, ItemId};
use egui::{Ui, WidgetText};
use egui_dockspace::{EguiDockWorkspace, PaneViewer};

struct MyViewer;

impl PaneViewer for MyViewer {
    fn title(&mut self, item: ItemId) -> WidgetText {
        format!("Pane {}", item.get()).into()
    }
    fn ui(&mut self, ui: &mut Ui, item: ItemId) {
        ui.label(format!("Hello from pane {}", item.get()));
    }
}

// Inside `eframe::App::ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame)`:
// workspace.show(ui, &mut viewer);
```

## Key capabilities

- **Pop-Out lifecycle**: `PopOutCloseBehavior::CloseWithMain` (default) cascades `ViewportCommand::Close` to open pop-outs when the main viewport closes; every pop-out tab bar and context menu offers a one-click **Dock Back to Main Window** action (`dock_surface_back`), and `DockEffect::ActivateSurface` / `FocusItem` route `ViewportCommand::Focus` to the target viewport.
- **Custom drag & external data drops**: call `arm_pane_drag` from custom bare-pane headers, or bracket external drag-and-drop gestures with `begin_external_drag` / `last_external_drop_target` / `finish_external_drag` to project live 5-way docking guides without mutating workspace topology.
- **Tab context menu**: `Dock Back to Main Window` (on pop-outs), `Unzoom Container` (when zoomed), `Float in Window`, `Pop Out to OS Window`, `Close`, `Close Other Tabs`, and `Close Tabs to the Right` — all respecting `ClosePolicy` and `PaneViewer::closable`.

## Feature flags

- `motion` *(default)*: spring/bezier layout & overlay animations from `dockspace/motion`.
- `serde` *(default)*: Schema v4 flat-arena `DockDocument` save/load helpers.
- `eframe`: optional `EframeRootHandles` bridge when paired with `native-multiview`.
- `x11`: forwards Linux X11 support to `dockspace_os` and `eframe`.
- `native-multiview`: enables `dockspace_os` + `NativeViewportHandles` for live OS drag tear-off across desktop viewports.

Default features (`motion`, `serde`) are `wasm32-unknown-unknown`-ready out of the box.

## Running the optional patched `eframe` live-tear-off demo

See [`integration/eframe-multiview-demo/README.md`](../../integration/eframe-multiview-demo/README.md) and [`scripts/apply_eframe_patch.py`](../../scripts/apply_eframe_patch.py) to apply the minimal ~85-line `Frame::viewport_window(ViewportId)` patch locally without touching this repository's `Cargo.lock`.

## License

Dual-licensed under MIT or Apache-2.0.
