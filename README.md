# <img src="site/icon.svg" width="48" height="48" alt=""> Dockspace

[![Crates.io](https://img.shields.io/crates/v/dockspace.svg)](https://crates.io/crates/dockspace)
[![docs.rs](https://docs.rs/dockspace/badge.svg)](https://docs.rs/dockspace)
[![CI](https://github.com/Latias94/dockspace/actions/workflows/ci.yml/badge.svg)](https://github.com/Latias94/dockspace/actions/workflows/ci.yml)
[![License](https://img.shields.io/crates/l/dockspace.svg)](#license)

Dockspace is a renderer-neutral docking layout, constraint solver, gesture, and multiview engine for Rust editor UIs, shipping with zero-fork adapters for **`gpui-kit`** ([`gpui_kit_dockspace`](crates/gpui_kit_dockspace)), official crates.io **`egui` / `eframe`** ([`egui_dockspace`](crates/egui_dockspace)), and a terminal **`ratatui`** integration.

[Docs](docs/README.md) · [Examples](docs/EXAMPLES.md) · [Platform Support](docs/PLATFORM_SUPPORT.md) · [Architecture ADR-0009](docs/adr/0009-v030-architecture.md) · [Changelog](CHANGELOG.md)

`Rust 1.88+ Core / 1.95+ egui (Edition 2024)` · `#![forbid(unsafe_code)]` Core & Adapters · `gpui-kit 0.13` · `egui / eframe 0.38`

<p align="center">
  <img src="screenshots/workbench.gif" alt="Dockspace flagship gpui-kit workbench: contained floating move and Dock Back, 5-way compass split, 2x2 Grid 4-way junction resize, collapsible EdgeDock, and Dark/Light theme switch" width="100%">
</p>

| Zero-Fork OS Multiview (`gpui_kit_dockspace` + `dockspace_os`) | Zero-Fork `egui 0.38` / `eframe 0.38` (`egui_dockspace`) |
| :---: | :---: |
| ![Dockspace zero-fork live tab-drag tear-off: drag tab out with live panel preview, materialize native OS window, and drag back onto the main window 5-way compass](screenshots/multiview.gif) | ![Dockspace pure crates.io egui/eframe workbench: floating frame move, Telemetry 2x2 4-way junction resize, 5-way compass split, collapsible EdgeDock, and Dark/Light theme](screenshots/egui-workbench.gif) |

---

## Architecture

Dockspace `0.3` is a clean, sharply layered 5-crate architecture that preserves and extends Dear ImGui Docking + Multiviewport capabilities with **zero UI framework forks**:

| Crate | Purpose | Safety & Dependencies |
| --- | --- | --- |
| [`dockspace`](crates/dockspace) | Renderer-neutral layout solver, gesture engine, deferred close plans, analytic spring/bezier `motion`, Schema v4 flat-arena `serde` persistence, and `multiview` protocol | `#![forbid(unsafe_code)]`, only `thiserror` (+ optional `serde`/`serde_json`) |
| [`gpui_kit_dockspace`](crates/gpui_kit_dockspace) | Flagship GPUI + `gpui-component` adapter: dual `gpui-pre`/`gpui-fast` backend, 0-frame-lag `Element::prepaint`, native `TabBar`/`Button`/`PopupMenu`/`Theme`, `with_content_mask`, `Root` occlusion safety, multi-window pop-out & live tear-off | `#![forbid(unsafe_code)]`, `gpui-kit` + optional `dockspace_os` |
| [`egui_dockspace`](crates/egui_dockspace) | Official zero-fork `egui 0.38` / `eframe 0.38` adapter: pure crates.io single-window docking + contained floats + `show_viewport_immediate` OS pop-outs (`wasm32`-ready), plus opt-in `NativeViewportHandles` + `dockspace_os` live OS tear-off (for 0-fork `winit` or optional ~85-line `eframe` patch) | `#![forbid(unsafe_code)]`, `egui` + `dockspace_chrome` + optional `eframe`/`dockspace_os` |
| [`dockspace_chrome`](crates/dockspace_chrome) | Opt-in pure-math horizontal tab strip (`SolvedTabStrip`) and overflow popup menu (`SolvedPopupMenu`) solver for frameworks without native tab bars (e.g., `egui`, `ratatui`, custom WGPU UIs) | `#![forbid(unsafe_code)]`, only `dockspace` |
| [`dockspace_os`](crates/dockspace_os) | Thin `raw-window-handle` OS desktop cursor, monitor DPI, Z-order hit-testing, and hit-test-passthrough window control (`Win32`, `AppKit`, optional `X11`) | Isolated FFI leaf crate; graceful fallback on Wayland/WASM |

## Capabilities

- **Composable editor layouts**: Bare `Pane`s (no forced tab bars), `Tabs` supporting both direct items and named nested `Layout` tabs, N-ary `Split`, Fixed & Auto shared-track `Grid`s with atomic multi-arm `SplitterJunction`s, and `Central` anchor + `RootAllocation::PreferCentral`.
- **Constraint-aware sizing & resizing**: Per-pane `PaneSizing` (`min` / `max` / `preferred` / `fixed`), `Adjacent` & `Outward` resize propagation, `Clip` & `Compress` overflow modes, touching-frontier nested divider preservation, double-click equalize, and `Escape` cancel restore.
- **Collapsible `EdgeDock` drawers & transient `Zoom`**: IDE-style `Left` / `Right` / `Top` / `Bottom` drawers with drag-below-minimum snap-to-collapse, full `LayoutDirection::Rtl` mirroring, and temporary container/root zoom with auto-unzoom on close or detach.
- **Contained floating windows & zero-fork OS Multiview**: In-window floating frames (move, 8-way edge/corner resize, Z-order, `Alt`-drag to redock), programmatic OS window Pop-Out & Dock-Back, plus optional live desktop tear-off (`native-multiview`) with live panel preview inside non-activating passthrough ghost windows.
- **Intent-driven docking & external data drag**: 5-way local + 4-way outer `DropGuides` with release hysteresis, `Shift`-to-float, `Alt` group-as-layout-tab, dwell-to-activate-tab, and `AnyDrag` external data targeting without mutating topology.
- **Application-owned content & Schema v4 flat-arena persistence**: Panels stay native to your UI toolkit (`Entity<P: DockPanel>` in GPUI, `PaneViewer` in `egui`); deferred async `ClosePlan`/`CloseToken` approval prevents accidental data loss; flat-arena Schema v4 `DockDocument` JSON persistence serializes iteratively (zero recursion limits, compact flat node table), maps session `ItemId`s via durable `ExternalKey`s, preserves unloaded plugin placeholders, and restores DPI-aware `ViewportPlacement`s safely across monitor changes.

---

## Try the Examples

```sh
# Flagship gpui-kit desktop workbench (default gpui-pre backend + live multiview)
cargo run -p gpui_kit_dockspace --example workbench --features gpui-pre,motion,serde,native-multiview

# Same workbench on the gpui-fast backend
cargo run -p gpui_kit_dockspace --example workbench --no-default-features --features gpui-fast,motion,serde,native-multiview

# Pure zero-fork official eframe 0.38 desktop workbench (0 patches, 0 forks)
cargo run -p egui_dockspace --example eframe_workbench

# Optional: eframe 0.38 live OS drag tear-off demo via local ~85-line patch (leaves workspace Cargo.lock untouched)
python scripts/apply_eframe_patch.py
cargo run --manifest-path integration/eframe-multiview-demo/Cargo.toml --config 'patch.crates-io.eframe.path=".eframe-patched"'

# Interactive terminal workbench built on dockspace v0.3.0 + dockspace_chrome + ratatui
cargo run --manifest-path integration/ratatui-demo/Cargo.toml

# Headless smoke verification for ratatui-demo
cargo run --manifest-path integration/ratatui-demo/Cargo.toml -- --smoke
```

---

## Quickstart (`gpui_kit_dockspace`)

```toml
[dependencies]
gpui_kit_dockspace = { version = "0.3", features = ["gpui-pre", "motion", "native-multiview"] }

# Or switch backend to gpui-fast (IMPORTANT: set default-features = false so gpui-pre is never pulled in):
# gpui_kit_dockspace = { version = "0.3", default-features = false, features = ["gpui-fast", "motion", "serde"] }
```

```rust
use dockspace::{Axis, DockLayout, DockNode, DockPolicy, ItemId, MAIN_SURFACE};
use gpui_kit::{App, AppContext as _, Context, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window, div};
use gpui_kit_dockspace::{DockPanel, DockSurfaceView, DockWorkspace};

struct EditorPanel { title: SharedString }

impl Render for EditorPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p_4().child(self.title.clone())
    }
}

impl DockPanel for EditorPanel {
    fn title_text(&self, _: &App) -> SharedString { self.title.clone() }
}

fn build_workspace(cx: &mut App) -> gpui_kit::Entity<DockSurfaceView> {
    let left = ItemId::new(1);
    let right = ItemId::new(2);
    let layout = DockLayout::single(
        DockNode::equal_split(Axis::Horizontal, [DockNode::central_tabs([left]), DockNode::tabs([right])])
            .expect("valid split"),
    );
    let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).expect("workspace");
    let p1 = cx.new(|_| EditorPanel { title: "main.rs".into() });
    let p2 = cx.new(|_| EditorPanel { title: "Terminal".into() });
    workspace.update(cx, |ws, cx| {
        ws.register_panel(left, p1, cx);
        ws.register_panel(right, p2, cx);
    });
    cx.new(|cx| DockSurfaceView::new(workspace, MAIN_SURFACE, cx))
}
```

## Quickstart (`egui_dockspace`)

```toml
[dependencies]
egui_dockspace = "0.3" # pure crates.io egui 0.38 + eframe 0.38 (Rust 1.95+, 0 forks)
```

```rust
use dockspace::{Axis, DockLayout, DockNode, DockPolicy, ItemId};
use egui::{Ui, WidgetText};
use egui_dockspace::{EguiDockWorkspace, PaneViewer};

struct AppViewer;

impl PaneViewer for AppViewer {
    fn title(&mut self, item: ItemId) -> WidgetText {
        format!("Pane {}", item.get()).into()
    }
    fn ui(&mut self, ui: &mut Ui, item: ItemId) {
        ui.label(format!("Hello from pane {}", item.get()));
    }
}

fn new_workspace() -> EguiDockWorkspace {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::central_tabs([ItemId::new(1)]), DockNode::tabs([ItemId::new(2)])],
        )
        .expect("valid split"),
    );
    EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace")
}
// Inside `eframe::App::ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame)`:
// self.workspace.show(ui, &mut self.viewer);
```

---

## Testing & Verification

```sh
# Core engine, chrome solver, and OS bridge tests (includes proptest invariants)
cargo nextest run -p dockspace -p dockspace_chrome -p dockspace_os --all-features

# Headless GPUI integration tests on gpui-pre
cargo nextest run -p gpui_kit_dockspace --features gpui-pre,motion,serde,native-multiview,test-support

# Headless GPUI integration tests on gpui-fast
cargo nextest run -p gpui_kit_dockspace --no-default-features --features gpui-fast,motion,serde,native-multiview,test-support

# Headless egui 0.38 integration tests (all-features & minimal)
cargo nextest run -p egui_dockspace --all-features
cargo nextest run -p egui_dockspace --no-default-features

# Ratatui third-party adapter integration tests
cargo nextest run --manifest-path integration/ratatui-demo/Cargo.toml
```

## License

Dual-licensed under MIT or Apache-2.0.
