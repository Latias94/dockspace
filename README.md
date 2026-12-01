# <img src="site/icon.svg" width="48" height="48" alt=""> Dockspace

Dockspace is a renderer-neutral docking engine for Rust editor UIs. It provides a host API for custom frameworks, an adapter for official `egui`, and an experimental native multiview adapter.

[crates.io](https://crates.io/crates/egui_dockspace) · [docs.rs](https://docs.rs/egui_dockspace) · [Live Web Demo](https://frankorz.com/dockspace/demo/egui/) · [Homepage](https://frankorz.com/dockspace/) · [Examples](docs/EXAMPLES.md) · [Documentation](docs/README.md) · [Changelog](CHANGELOG.md)

`Rust 1.95+ (MSRV)` · `#![forbid(unsafe_code)]` · `WebAssembly` · `egui 0.37` · `v0.2.1`

![Dockspace workbench: edge splits, splitter resizing, docking floating groups, live pane state, custom tabs, and Shift+drag floating in official egui](screenshots/workbench.gif)

*Shown above: the official zero-fork [`egui_dockspace`](crates/egui_dockspace) workbench (winit + WGPU) — 5-way drop guides, edge splitting with motion reflow, splitter resizing, docking a floating Inspector, live pane state retention, custom tab chrome, and Shift+drag floating.*

---

## Why Dockspace?

- **Truly UI-framework-neutral (`dockspace::host`)** — The core has zero GUI, async runtime, or event-loop dependencies, forbids `unsafe`, and builds for `wasm32`. It ships a three-tier integration kit (`SurfaceDisplayList`, `SurfaceProgramVisitor`, `LogicalHost`, `NativeReportDigest`) already proven across four distinct UI paradigms: **`egui`**, **`Open GPUI`**, **`winit + softbuffer`**, and **`ratatui`**.
- **Composable `Pane` / `Tabs` / `Split` / `Grid` layouts** — Nest an entire layout inside a single named tab, keep bare panes without forced tab bars, and resize shared `Grid` row/column tracks or multi-arm splitter junctions atomically with explicit min/max sizing constraints.
- **Application-owned content & deferred close approval** — Layouts reference panes by stable `ItemId`. Your application keeps all documents and widget state across moves, hides, and restores, and can approve, veto, or hold a deferred close token while saving asynchronously.
- **Deterministic presentation & fail-closed input** — Two-step presentation settlement and explicit occlusion proofs (`PointerClearance`) prevent clicks through modals or stale geometry, paired with interruptible spring/tween `motion` that honors `prefers-reduced-motion`.
- **First-class multiview & persistence protocols** — Core-owned OS-window lifecycles, recovery, and Dock Back semantics alongside optional `serde` layout documents completely decoupled from application pane data.

---

## Try the Examples

Run an example from a repository checkout, or open the [browser workbench](https://frankorz.com/dockspace/demo/egui/).

```sh
# Official egui desktop workbench (single OS window, winit + WGPU, no fork)
cargo run -p egui_dockspace --example workbench --features wgpu --locked

# Experimental native editor (macOS or X11 for live tear-off)
cargo run --manifest-path integration/egui-fork-workspace/Cargo.toml -p egui_dockspace_native --example basic --locked

# Interactive third-party TUI workbench built exclusively on `dockspace::host` + ratatui
cargo run --manifest-path integration/ratatui-demo/Cargo.toml --locked

# Zero-dependency custom UI host example (both retained display-list and immediate visitor)
cargo run -p dockspace --example custom_ui_host --locked
```

Browse [docs/EXAMPLES.md](docs/EXAMPLES.md) for all runnable examples (shared grids, background save, workspace persistence, software winit multiview, and WebAssembly).

---

## Quickstart

The egui quickstart uses `egui_dockspace` 0.2.1. If you are upgrading from `0.1.0`, see the [migration notes](CHANGELOG.md#migration-from-010).

### Option A — Use with `egui` (`egui_dockspace`)

```toml
[dependencies]
egui_dockspace = "0.2.1"
```

Build the layout once, keep pane data in your own `PaneView` and call `Dockspace::show` from your egui callback.

```rust
use egui_dockspace::{
    Dockspace, DockspaceError, DockspaceLayout, DockspaceNode, DockspaceResponse, ItemId,
    PaneResponse, PaneView, egui,
};

fn new_dockspace() -> Result<Dockspace, Box<dyn std::error::Error>> {
    let layout = DockspaceLayout::single(DockspaceNode::central_tabs([ItemId::new(1)]))?;
    Ok(Dockspace::builder("editor", layout).build()?)
}

struct Documents {
    text: String,
}

impl PaneView for Documents {
    fn title(&self, _item: ItemId) -> Option<egui::WidgetText> {
        Some("Document".into())
    }

    fn ui(&mut self, _item: ItemId, ui: &mut egui::Ui) -> PaneResponse {
        let editor = ui.text_edit_multiline(&mut self.text);
        PaneResponse::from(&editor)
    }
}

fn show_editor(
    dockspace: &mut Dockspace,
    ui: &mut egui::Ui,
    documents: &mut Documents,
) -> Result<DockspaceResponse, DockspaceError> {
    dockspace.show(ui, documents)
}
```

An `eframe::App::ui` callback supports rendering, selection, close requests, menus, and keyboard resizing. For full drag docking in one OS window, enable `wgpu`, implement `egui_dockspace::winit::WinitApp`, and call `run_native`. Core types and modules are available through `egui_dockspace::dockspace`, with policies also available at `egui_dockspace::policy`. See the [egui adapter guide](crates/egui_dockspace/README.md) and the [winit editor example](crates/egui_dockspace/examples/winit.rs).

### Option B — Integrate Any Rust UI Framework (`dockspace::host`)

```toml
[dependencies]
dockspace = "0.2.1"
```

Use `LogicalHost` to compile each frame into an owned `'static` `SurfaceDisplayList` (ideal for retained UIs like `iced`, `slint`, `dioxus`, `gpui`, or deferred GPU queues) or stream directly through `SurfaceProgramVisitor` (ideal for immediate-mode engines):

```rust
use dockspace::geometry::{LogicalPoint, LogicalRect};
use dockspace::host::{
    LogicalHost, LogicalPaintOutcome, LogicalPointerEvent, PointerClearance,
    SurfaceDisplayStep, SurfaceMetrics,
};
use dockspace::model::{DockspaceLayout, DockspaceNode, ItemId, SurfaceId};
use dockspace::policy::DockPolicy;
use dockspace::runtime::{paint::SurfacePresentationResult, pointer::PointerButton};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let surface = SurfaceId::new(1);
    let layout = DockspaceLayout::single(DockspaceNode::central_tabs([
        ItemId::new(1),
        ItemId::new(2),
    ]))?;
    let mut host = LogicalHost::from_layout(layout, DockPolicy::default())?;
    let mut metrics = SurfaceMetrics::new(LogicalRect::new(0.0, 0.0, 800.0, 600.0)?);

    // 1. Measure and compile an owned `'static` display list (or call `paint_with_visitor`).
    if let LogicalPaintOutcome::Ready { payload, presentation, .. } =
        host.paint_display_list(surface, &mut metrics)?
    {
        for step in payload.steps() {
            if let SurfaceDisplayStep::Pane(pane) = step {
                // Render your widget for `pane.item` inside `pane.content_geometry`.
                let _ = (pane.item, pane.content_geometry);
            }
        }
        // 2. Discard this sample output. Report Presented once your renderer presents it.
        host.finish_presentation(presentation, SurfacePresentationResult::Dropped)?;
    }

    // 3. Forward pointer events with the host's occlusion proof, if available.
    host.submit_pointer(LogicalPointerEvent::pressed(
        surface,
        LogicalPoint::new(120.0, 14.0)?,
        PointerButton::Primary,
        PointerClearance::Unknown,
    ))?;
    Ok(())
}
```

See [crates/dockspace/README.md](crates/dockspace/README.md), [examples/custom_ui_host.rs](crates/dockspace/examples/custom_ui_host.rs), and the full interactive [Ratatui terminal workbench](integration/ratatui-demo/README.md).

---

## Crates & Ecosystem

| Crate / Example | Role | Status | License |
| --- | --- | --- | --- |
| [`dockspace`](crates/dockspace) | Core engine, `dockspace::host` integration kit, optional `motion` and `serde` | crates.io | Apache-2.0 |
| [`dockspace_winit`](crates/dockspace_winit) | `winit 0.30` mouse, coordinate, and per-window repaint helpers, plus optional native-window lifecycle helpers | crates.io | MIT OR Apache-2.0 |
| [`egui_dockspace`](crates/egui_dockspace) | Official `egui 0.37` adapter, with `winit`, `wgpu`, `web`, and `accesskit` features and `eframe` callback examples | crates.io | MIT OR Apache-2.0 |
| [`egui_dockspace_native`](crates/egui_dockspace_native) | Experimental multiview adapter with a synchronous winit runner and shared WGPU renderer | Git with pinned workspace patches | MIT OR Apache-2.0 |
| [`integration/ratatui-demo`](integration/ratatui-demo/README.md) | Third-party TUI reference adapter on `dockspace::host` + `TestBackend` tests | Reference example | MIT OR Apache-2.0 |
| [`integration/gpui-harness`](integration/gpui-harness/README.md) | Retained-view GPUI workbench & native multiview harness (`Open GPUI`) | Reference harness | MIT OR Apache-2.0 |

---

## Host Capabilities & Platform Limits

![The Document tab follows the pointer into a macOS window, splits with Profiler, and docks back into the root](screenshots/multiview.gif)

*The provisional window follows Document across the desktop and becomes a managed child on release. Profiler joins the child in a split. The child closes once both tabs dock back in the root. [Native adapter](crates/egui_dockspace_native)*

| Host path | Drag docking & guides | Focus confirmation | Multi-OS windows | Requires forks? |
| --- | --- | --- | --- | --- |
| `egui_dockspace` (`wgpu` / `web` / complete-output) | Full (single window or browser canvas) | Yes | Contained floats only | No |
| `egui_dockspace` (`eframe::App::ui` callback) | Selection, close, menus & keyboard resize | No | No | No |
| `dockspace::host` / `dockspace_winit` (custom UI) | Full (logical or native via host) | Host-supplied | Optional (`Tier 3` / `native`) | No |
| `egui_dockspace_native` (experimental) | Local and contained docking, with live tear-off and cross-window docking qualified on macOS and X11 | Yes, where the backend provides focus authority | Managed windows on macOS and X11, client-local on Wayland, Windows lifecycle compile-covered | Yes (`Latias94/egui`, `Latias94/winit`) |

On macOS and Linux X11, dragging a tab, tab group, or contained floating group from the root window into eligible desktop space opens a provisional OS window that follows the pointer without taking focus or blocking hit tests. Returning to a dock target hides the preview and exposes the drop guides. Releasing on the desktop transfers content to a managed child once its first frame presents.

The eight live tear-off scenarios were verified on a macOS desktop and on X11 under Xvfb and Openbox with software WGPU. Windows cross-window input remains a follow-up, and mixed-monitor DPI is outside these profiles. The fork workspace pins `Latias94/egui` at `v0.37.0-dockspace.3` and `Latias94/winit` at `v0.30.13-dockspace.2`. See [platform support](docs/PLATFORM_SUPPORT.md) and the [fork distribution policy](docs/MAINTAINING.md#experimental-native-adapter-and-fork-distribution-policy).

---

## Learn More

- **Guides**: [Core host guide](crates/dockspace/docs/guide.md) · [egui integration guide](crates/egui_dockspace/docs/guide.md) · [Adapter testing](docs/ADAPTER_TESTING.md) · [Documentation index](docs/README.md)
- **Feature configuration**: `motion` is enabled by default (`MotionMode::Off` or `default-features = false` disables it); enable `serde` for layout persistence.
- **AI coding skill**: [skills/dockspace-integration/SKILL.md](skills/dockspace-integration/SKILL.md) provides host-selection and contract checklists for AI coding assistants.
- **Contributing**: [CONTRIBUTING.md](CONTRIBUTING.md) · [MAINTAINING.md](docs/MAINTAINING.md) · [CHANGELOG.md](CHANGELOG.md)

## License

`dockspace` is licensed under **Apache-2.0**. `dockspace_winit`, `egui_dockspace`, and `egui_dockspace_native` are dual-licensed under **MIT OR Apache-2.0**. See [THIRD_PARTY.md](THIRD_PARTY.md) for prior art and fixture attribution.
