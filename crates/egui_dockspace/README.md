# `egui_dockspace` (`v0.3.0`)

Official zero-fork [`egui`](https://crates.io/crates/egui) adapter for [`dockspace`](../dockspace), built directly on official crates.io `egui 0.38` + `eframe 0.38` with `#![forbid(unsafe_code)]`.

## Two-tier multi-window architecture (your choice!)

`egui_dockspace` gives you two clean options without ever forcing a framework fork:

| Mode | Dependencies | What you get |
| --- | --- | --- |
| **Pure crates.io (default, 0 patch / 0 fork)** | `egui_dockspace` (default features) | Full single-window docking (5-way compass guides, N-ary splits, 2×2+ shared-track grids with atomic 4-way junctions, collapsible edge docks, nested layout tabs, temporary zoom, contained floating windows with Z-order occlusion & 8-way resize, `Shift` float polarity, spring motion, Schema v4 flat-arena persistence, `wasm32` support) **plus** programmatic multi-window OS Pop-Out via `egui::Context::show_viewport_immediate` |
| **Live OS tear-off (`feature = "native-multiview"`)** | Enable `native-multiview` + implement `NativeViewportHandles` | Adds Dear ImGui-parity live desktop drag tear-off, cross-window docking, foreign-window Z-order occlusion, and DPI-aware cross-monitor placement via `dockspace_os`. Works with either **0-fork `winit` + `egui-winit`** OR `eframe 0.38` with the optional ~40-line [`patches/eframe-0.38-viewport-handles.patch`](../../patches/eframe-0.38-viewport-handles.patch) |

## Quick start (pure crates.io `eframe 0.38`)

```sh
cargo run -p egui_dockspace --example eframe_workbench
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

## Feature flags

- `motion` (default): spring/bezier layout & overlay animations from `dockspace/motion`.
- `serde` (default): Schema v4 flat-arena `DockDocument` save/load helpers.
- `eframe` (default): optional `EframeRootHandles` bridge when paired with `native-multiview`.
- `native-multiview`: enables `dockspace_os` + `NativeViewportHandles` for live OS drag tear-off across desktop viewports.

For `wasm32-unknown-unknown`, disable `eframe`/`native-multiview` or use `--no-default-features --features motion,serde`.

## Running the optional patched `eframe` live-tear-off demo

See [`integration/eframe-multiview-demo/README.md`](../../integration/eframe-multiview-demo/README.md) and [`scripts/apply_eframe_patch.py`](../../scripts/apply_eframe_patch.py) to apply the minimal ~40-line `Frame::viewport_window(ViewportId)` patch locally without touching this repository's `Cargo.lock`.
