# <img src="site/icon.svg" width="48" height="48" alt=""> Dockspace

[![Crates.io](https://img.shields.io/crates/v/dockspace.svg)](https://crates.io/crates/dockspace)
[![docs.rs](https://docs.rs/dockspace/badge.svg)](https://docs.rs/dockspace)
[![CI](https://github.com/Latias94/dockspace/actions/workflows/ci.yml/badge.svg)](https://github.com/Latias94/dockspace/actions/workflows/ci.yml)
[![License](https://img.shields.io/crates/l/dockspace.svg)](#license)

Dockspace is a renderer-neutral docking layout, constraint solver, gesture, and multiview engine for Rust editor UIs, shipping with official adapters for standalone **`gpui 0.3`** ([`gpui_dockspace`](crates/gpui_dockspace)), **`gpui-kit`** ([`gpui_kit_dockspace`](crates/gpui_kit_dockspace)), **`egui` / `eframe`** ([`egui_dockspace`](crates/egui_dockspace)), and a terminal **`ratatui`** integration.

[Docs](docs/README.md) · [Host Integration Guide](docs/HOST_INTEGRATION_GUIDE.md) · [Theming](docs/THEMING.md) · [Examples](docs/EXAMPLES.md) · [Platform Support](docs/PLATFORM_SUPPORT.md) · [ADR-0011](docs/adr/0011-v011-host-coordination-and-zero-alloc-solving.md) · [Changelog](CHANGELOG.md)

`Rust 1.88+ Core / 1.95+ gpui, gpui-kit & egui (Edition 2024)` · `#![forbid(unsafe_code)]` Core & Adapters · `gpui 0.3` · `gpui-kit 1.1` · `egui / eframe 0.38`

<p align="center">
  <img src="screenshots/gpui-workbench.gif" alt="Dockspace official GPUI 0.3 Relay Workbench: pure GPUI docking, 5-way compass split, 2x2 shared-track telemetry grid 4-way junction resize, collapsible EdgeDocks, contained floating palette, and Dark/Light themes" width="100%">
</p>

| `gpui-kit 1.1` (`gpui_kit_dockspace`) | `egui 0.38` / `eframe 0.38` (`egui_dockspace`) |
| :---: | :---: |
| ![Dockspace gpui-kit workbench: contained floating move and Dock Back, 5-way compass split, 2x2 Grid 4-way junction resize, collapsible EdgeDock, and Dark/Light theme switch](screenshots/workbench.gif) | ![Dockspace egui/eframe workbench: floating frame move, Telemetry 2x2 4-way junction resize, 5-way compass split, collapsible EdgeDock, and Dark/Light theme](screenshots/egui-workbench.gif) |

<p align="center">
  <img src="screenshots/multiview.gif" alt="Dockspace Native OS Multiview: pop out a live editor into a native OS window, work side by side with synchronized Dark/Light native titlebars, and dock back into the main window" width="100%">
</p>

---

## Architecture

Dockspace `0.11` is a clean, sharply layered 7-crate architecture providing Dear ImGui-class docking, zero-allocation frame solving, Island ↔ Docked overlay drawers, three-layer customizable theming, front-to-back chrome arbitration, toolkit-agnostic host coordination, and multi-viewport capabilities across Rust UI toolkits:

| Crate | Purpose | Safety & Dependencies |
| --- | --- | --- |
| [`dockspace`](crates/dockspace) | Renderer-neutral layout solver (`solve_into` / `SolveBuffers` with retained `SolvedPane.sizing`), gesture engine, panic-free `NonZeroU64` IDs, atomic `try_transaction` & `can_*` prechecks, deferred close plans, analytic spring/bezier `motion`, Schema v4 flat-arena `serde` persistence, and `multiview` protocol | `#![forbid(unsafe_code)]`, only `thiserror` (+ optional `serde`/`serde_json`) |
| [`dockspace_chrome`](crates/dockspace_chrome) | Opt-in pure-math tab strip (`MeasuredTabStrip`, `NativeTabStrip`, `SolvedTabStrip`), 6-layer front-to-back `ChromeSurfaceState` hit arbiter, per-tab/row content slots, standalone `SolvedHeader` / `SolvedEdgeStrip`, overflow popup menu, disjoint hit-target expansion, concentric radius / WCAG ink helpers, and `DockLabels` | `#![forbid(unsafe_code)]`, only `dockspace` (+ optional `serde`) |
| [`dockspace_host`](crates/dockspace_host) | Toolkit-independent session boundaries (`SessionState`), primary shutdown close cascades (`CloseCoordinator`), deferred drop guards (`PendingDropGuard`), declarative `menus`, cross-monitor `placement`, `ProvisionalCoordinator`, `ChromeInputStateMachine` / `PressTracker`, `GestureCoordinator`, drag-pill descriptors, `HoverRevealTimer` / `FrameDemand`, `PlacementSync`, exclusive `PreviewMount` leases, and `a11y` | `#![forbid(unsafe_code)]`, `default = []` depends only on `dockspace` (+ optional `chrome`, `multiview`, `serde`), zero GUI/OS/clock/`serde_json` deps |
| [`dockspace_os`](crates/dockspace_os) | Thin `raw-window-handle` OS desktop cursor, TTL `MonitorCache` (probes OS outside the lock), `DesktopSampler`, ordered `apply_provisional_delta`, Z-order hit-testing, X11 poison recovery + generation tracking, window state control, and hit-test-passthrough window control (`Win32`, `AppKit`, optional `X11`) | Isolated FFI leaf crate; graceful fallback on Wayland/WASM |
| [`gpui_dockspace`](crates/gpui_dockspace) | Official pure **`gpui 0.3`** adapter: 7-group semantic theming & sparse `serde` patches, `DefaultGpuiDockSkin` + pluggable `DockChromeSkin`, 0-frame-lag `Element::prepaint`, occlusion-safe drop hit-testing, exclusive live ghost preview, and `SurfaceInstanceId`-guarded async multi-window pop-outs | `#![forbid(unsafe_code)]`, `gpui 0.3` + `dockspace_chrome` + `dockspace_host` + optional `dockspace_os` |
| [`gpui_kit_dockspace`](crates/gpui_kit_dockspace) | GPUI + `gpui-component` (`gpui-kit 1.1`) adapter: dual backend (`gpui-pre` over official `gpui 0.3` by default, or opt-in `gpui-fast 0.1.24`), 6-group semantic theming & `DockThemeSource` host-following/fixed modes, native `TabBar`/`Button`/`PopupMenu`/`Theme`, `with_content_mask`, `Root` occlusion safety, multi-window pop-out & live tear-off | `#![forbid(unsafe_code)]`, `gpui-kit 1.1` + `dockspace_chrome` + `dockspace_host` + optional `dockspace_os` |
| [`egui_dockspace`](crates/egui_dockspace) | Official `egui 0.38` / `eframe 0.38` adapter: 7-group semantic theming & dynamic `Visuals`-following customizers, multi-workspace isolation, single-window docking + `Area`-ordered contained floats + `show_viewport_immediate` OS pop-outs (`wasm32`-ready), plus opt-in `NativeViewportHandles` + `dockspace_os` live OS tear-off | `#![forbid(unsafe_code)]`, `egui` + `dockspace_chrome` + `dockspace_host` + optional `eframe`/`dockspace_os` |

## Capabilities

- **Composable editor layouts**: Bare `Pane`s (no forced tab bars), `Tabs` supporting direct items, first-class tab pinning, and named nested `Layout` tabs, N-ary `Split`, Fixed & Auto shared-track `Grid`s with atomic multi-arm junctions (`JunctionId` / `SolvedJunction`), and `Central` anchor + `RootAllocation::PreferCentral`.
- **Constraint-aware sizing & resizing**: Per-pane `PaneSizing` (`min` / `max` / `preferred` / `fixed`), `Adjacent` & `Outward` resize propagation, `Clip` & `Compress` overflow modes, touching-frontier nested divider preservation, double-click equalize, and `Escape` cancel restore.
- **Collapsible `EdgeDock` drawers, Native Island ↔ Docked & transient `Zoom`**: IDE-style `Left` / `Right` / `Top` / `Bottom` drawers switchable between `EdgeDockMode::Docked` (carving reserved space) and `EdgeDockMode::Island` (elevated overlay above `main` with strict Z-order occlusion and continuous overlap-free motion), spaced workspace presets (`LayoutConfig::island()` / `docked()`), snap-to-collapse, full `LayoutDirection::Rtl` mirroring, and temporary container/root zoom with auto-unzoom on close or detach.
- **Contained floating windows, normalized rebasing & native OS Multiview**: In-window floating frames (move, 8-way edge/corner resize, Z-order, `Alt`-drag to redock, safe `DockReturnAnchor`, `FloatingRebaseMode::{PreserveOriginOffset, Proportional}` coordinate rebasing across work-area changes), non-zero work-area `ViewportSnapshot` transforms, programmatic OS window Pop-Out & Dock-Back, plus optional live desktop tear-off (`native-multiview`) with live panel preview inside non-activating passthrough ghost windows.
- **Intent-driven docking, `DragHoverState` & external data drag**: 5-way local + 4-way outer `DropGuides` with release hysteresis, explicit `DragHoverState` (`Target`, `OwnChrome`, `ForeignWindow`, `PolicyRejected`, `OutsideWorkspace`), `Shift`-to-float, `Alt` group-as-layout-tab, dwell-to-activate-tab, and `AnyDrag` external data targeting without mutating topology.
- **Layered theming & customization ([`docs/THEMING.md`](docs/THEMING.md))**: 13-color palette seeds → zero-dead-token semantic groups (`surfaces`, `tabs`, `splitters`, `drawers`, `floating`, `overlays`, `popups`) → chrome metrics & localized labels → optional `serde` typed sparse patches (`{}` when empty, `deny_unknown_fields`), dynamic host theme tracking, transparent 3D canvas support, configurable tab indicators (`Top`/`Bottom`/`None`, `ActiveTab`/`TabBar`), and pluggable `DockChromeSkin`s.
- **Application-owned content & Schema v4 flat-arena persistence**: Panels stay native to your UI toolkit (`Entity<P: DockPanel>` in GPUI, `PaneViewer` in `egui`); deferred async `ClosePlan`/`CloseToken` approval prevents accidental data loss; flat-arena Schema v4 `DockDocument` JSON persistence serializes iteratively (zero recursion limits, compact flat node table), maps session `ItemId`s via durable `ExternalKey`s, preserves unloaded plugin placeholders, and restores DPI-aware `ViewportPlacement`s safely across monitor changes.

---

## Try the Examples

```sh
# Official GPUI 0.3 desktop workbench (pure gpui 0.3 + gpui_platform 0.3)
cargo run --manifest-path integration/gpui-demo/Cargo.toml

# gpui-kit desktop workbench (default gpui-pre backend -> official gpui 0.3 + live multiview)
cargo run --manifest-path crates/gpui_kit_dockspace/Cargo.toml --example workbench --features gpui-pre,motion,serde,native-multiview

# Same gpui-kit workbench on the gpui-fast backend
cargo run --manifest-path crates/gpui_kit_dockspace/Cargo.toml --example workbench --no-default-features --features gpui-fast,motion,serde,native-multiview

# Standard eframe 0.38 desktop workbench
cargo run -p egui_dockspace --example eframe_workbench

# Optional: eframe 0.38 live OS drag tear-off demo via local ~85-line patch (leaves workspace Cargo.lock untouched)
python3 scripts/apply_eframe_patch.py --force
cargo run --manifest-path integration/eframe-multiview-demo/Cargo.toml --config 'patch.crates-io.eframe.path="integration/eframe-multiview-demo/.patched-eframe"'

# Interactive terminal workbench built on dockspace + dockspace_chrome + ratatui
cargo run --manifest-path integration/ratatui-demo/Cargo.toml

# Headless smoke verification for ratatui-demo
cargo run --manifest-path integration/ratatui-demo/Cargo.toml -- --smoke
```

---

## Quickstart (`gpui_dockspace` — Official `gpui 0.3`)

```toml
[dependencies]
gpui = "0.3"
gpui_dockspace = { version = "0.11", features = ["motion", "serde", "native-multiview"] }
```

```rust
use dockspace::{Axis, DockLayout, DockNode, DockPolicy, Dockspace, ItemId};
use gpui::{App, AppContext as _, Context, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window, div};
use gpui_dockspace::{DockPanel, DockSurfaceView, DockWorkspace};

struct EditorPanel { title: SharedString }

impl Render for EditorPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p_4().child(self.title.clone())
    }
}

impl DockPanel for EditorPanel {
    fn title(&self, _: &App) -> SharedString { self.title.clone() }
}

fn build_workspace(cx: &mut App) -> gpui::Entity<DockSurfaceView> {
    let left = ItemId::const_new::<1>();
    let right = ItemId::const_new::<2>();
    let layout = DockLayout::single(
        DockNode::equal_split(Axis::Horizontal, [DockNode::central_tabs([left]), DockNode::tabs([right])])
            .expect("valid split"),
    );
    let core = Dockspace::from_layout(layout, DockPolicy::default()).expect("dockspace");
    let workspace = cx.new(|cx| DockWorkspace::new(core, cx));
    let p1 = cx.new(|_| EditorPanel { title: "main.rs".into() });
    let p2 = cx.new(|_| EditorPanel { title: "Terminal".into() });
    workspace.update(cx, |ws, cx| {
        ws.register_panel(left, p1, cx);
        ws.register_panel(right, p2, cx);
    });
    cx.new(|cx| DockSurfaceView::new(workspace, cx))
}
```

## Quickstart (`gpui_kit_dockspace`)

```toml
[dependencies]
gpui_kit_dockspace = { version = "0.11", features = ["gpui-pre", "motion", "native-multiview"] }

# Or switch backend to gpui-fast (IMPORTANT: set default-features = false so gpui-pre is never pulled in):
# gpui_kit_dockspace = { version = "0.11", default-features = false, features = ["gpui-fast", "motion", "serde"] }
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
    let left = ItemId::const_new::<1>();
    let right = ItemId::const_new::<2>();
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
egui_dockspace = "0.11" # egui 0.38 + eframe 0.38 (Rust 1.95+)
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
            [
                DockNode::central_tabs([ItemId::const_new::<1>()]),
                DockNode::tabs([ItemId::const_new::<2>()]),
            ],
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
# Core engine, chrome solver, host coordinator, and OS bridge tests (includes proptest invariants & doctests)
cargo nextest run -p dockspace -p dockspace_chrome -p dockspace_host -p dockspace_os --all-features
cargo test --doc -p dockspace -p dockspace_chrome -p dockspace_host --all-features

# Headless official GPUI 0.3 integration tests
cargo nextest run -p gpui_dockspace --all-features

# Headless gpui-kit 1.1 integration tests on gpui-pre (official gpui 0.3) and gpui-fast
cargo nextest run --manifest-path crates/gpui_kit_dockspace/Cargo.toml --features gpui-pre,motion,serde,native-multiview,test-support
cargo nextest run --manifest-path crates/gpui_kit_dockspace/Cargo.toml --no-default-features --features gpui-fast,motion,serde,native-multiview,test-support

# Headless egui 0.38 integration tests (all-features & minimal)
cargo nextest run -p egui_dockspace --all-features
cargo nextest run -p egui_dockspace --no-default-features

# Ratatui third-party adapter integration tests
cargo nextest run --manifest-path integration/ratatui-demo/Cargo.toml
```

## License

Dual-licensed under MIT or Apache-2.0.
