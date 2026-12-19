# `egui_dockspace`

[![Crates.io](https://img.shields.io/crates/v/egui_dockspace.svg)](https://crates.io/crates/egui_dockspace)
[![docs.rs](https://docs.rs/egui_dockspace/badge.svg)](https://docs.rs/egui_dockspace)
[![License](https://img.shields.io/crates/l/egui_dockspace.svg)](#license)

Official [`egui`](https://crates.io/crates/egui) / `eframe` adapter for [`dockspace`](../dockspace), built on `egui 0.38` + `eframe 0.38` with `#![forbid(unsafe_code)]` (Rust `1.95+`, Edition 2024).

![egui_dockspace eframe workbench demo](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/egui-workbench.gif)

## Two-tier multi-window architecture

`egui_dockspace` supports two clean multi-window modes depending on your host setup:

| Mode | Setup | What you get |
| --- | --- | --- |
| **Standard `egui` / `eframe` (default)** | `egui_dockspace` (default features) | Full single-window docking (5-way compass guides, N-ary splits, 2×2+ shared-track grids with atomic 4-way junctions, collapsible `EdgeDock` drawers with labeled rails, nested layout tabs, temporary zoom, contained floating windows with Z-order occlusion, 8-way edge resize, and draggable internal splitters/4-way junctions, `Shift` float polarity, vector chrome icons, keyboard- and wheel-accessible overflow menus, panel actions menus, `arm_pane_drag` & external data drag, active-gesture scroll/zoom blocking, `empty_central_ui` / `empty_surface_ui`, spring motion, Schema v4 flat-arena persistence, `wasm32` support) **plus** programmatic multi-window OS Pop-Out & one-click `Dock Back` via `egui::Context::show_viewport_immediate` |
| **Live OS tear-off (`feature = "native-multiview"`)** | Enable `native-multiview` + implement `NativeViewportHandles` | Adds live desktop drag tear-off with real-time single-panel preview (`PaneViewer::provisional_preview_ui`), cross-window docking, foreign-window Z-order occlusion, and DPI-aware cross-monitor placement via `dockspace_os`. Works directly with **`winit` + `egui-winit`**, or with `eframe 0.38` via the optional [`patches/eframe-0.38-viewport-handles.patch`](../../patches/eframe-0.38-viewport-handles.patch) |

## Quick start (`eframe 0.38`)

```toml
[dependencies]
egui_dockspace = "0.10"
```

```sh
cargo run -p egui_dockspace --example eframe_workbench
# Optional flags: --theme light | --no-central | --empty-central
cargo run -p egui_dockspace --example eframe_workbench -- --demo-drag --screenshot drag.png
```

Use `--demo-float-preview`, `--demo-context-menu`, or `--demo-collapsed` to capture other workbench states.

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

// Inside `eframe::App::logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame)`:
// workspace.handle_primary_viewport_close_request(ctx, &mut viewer);
```

## Key capabilities

- **Pop-Out lifecycle.** Call `handle_primary_viewport_close_request` from the primary viewport's `eframe::App::logic`. With `PopOutCloseBehavior::CloseWithMain` (default), the workspace collects close approvals for the primary surface and every pop-out together. Pending confirmations and vetoes cancel the OS close request. Present `pending_close_plans()` and call `resolve_close` for deferred decisions. The final approval commits the close cascade and resumes root shutdown. Pop-out tab bars and embedded window headers offer **Dock Back** (`dock_surface_back`). `DockEffect::ActivateSurface` and `FocusItem` focus the native viewport or raise the embedded window. `PaneViewer::on_focus` can give the affected pane's keyboard focus to a widget after it mounts. `on_primary_viewport_closing` remains available for already accepted shutdowns.
- **Custom drag & external data drops**: call `arm_pane_drag` from custom bare-pane headers, or bracket external drag-and-drop gestures with `begin_external_drag` / `last_external_drop_target` / `finish_external_drag` to project live 5-way docking guides without mutating workspace topology.
- **Tabs and focus.** Only one workspace per viewport owns the keyboard and shows the focused accent. A pointer press or programmatic item activation can transfer ownership. Double-click a tab or empty tab-bar space to zoom or restore. `Ctrl+Tab` and `Ctrl+Shift+Tab` cycle the focused container. `Ctrl+W` (or `⌘W` on macOS) closes the active tab when egui does not need keyboard input.
- **Panel actions.** Right-click a tab or open the `⋯` menu for split, zoom, float, pop-out, dock-back, and batch-close commands. Use `↑` and `↓` to navigate, `Enter` to apply an action, and `Esc` to return focus. Close actions respect `ClosePolicy` and `PaneViewer::closable`. Set `EguiDockMetrics::show_inline_float_buttons` to add quick Float and Pop Out buttons.
- **Tab metadata.** Implement `PaneViewer::is_dirty` for an unsaved-changes dot and `PaneViewer::tab_tooltip` for additional hover details.
- **Layered theming & customization (`EguiDockStyle`).** Build from 13-color `EguiDockPalette` seeds or `egui::Visuals` into 7 semantic token groups (`surfaces`, `tabs`, `splitters`, `drawers`, `floating`, `overlays`, `popups`), `EguiDockMetrics` (`TabShape`, `TabIndicatorPlacement`/`TabIndicatorScope`, per-corner `CornerRadius`, focus borders, tab-strip dimensions), and localizable `EguiDockLabels`. Follow live host `Visuals` via `set_style_customizer`, freeze a snapshot via `set_style`, or apply validated `serde` `EguiDockStylePatch` overrides (CSS hex, premultiplied `Color32`, and scalar/corner `CornerRadius`). See [`docs/THEMING.md`](../../docs/THEMING.md).

## Feature flags

- `motion` *(default)*: spring/bezier layout & overlay animations from `dockspace/motion`.
- `serde` *(default)*: Schema v4 flat-arena `DockDocument` save/load helpers plus `EguiDockStyle` / `EguiDockStylePatch` serialization (without enabling `egui/serde`).
- `eframe`: optional `EframeRootHandles` bridge when paired with `native-multiview`.
- `x11`: forwards Linux X11 support to `dockspace_os` and `eframe`.
- `native-multiview`: enables `dockspace_os` + `NativeViewportHandles` for live OS drag tear-off across desktop viewports.

Default features (`motion`, `serde`) are `wasm32-unknown-unknown`-ready out of the box.

## Running the optional patched `eframe` live-tear-off demo

See [`integration/eframe-multiview-demo/README.md`](../../integration/eframe-multiview-demo/README.md) and [`scripts/apply_eframe_patch.py`](../../scripts/apply_eframe_patch.py) to apply the optional scoped `Frame::with_viewport_window(ViewportId, callback)` patch locally without touching this repository's `Cargo.lock`.

## License

Dual-licensed under MIT or Apache-2.0.
