# `gpui_dockspace`

[![Crates.io](https://img.shields.io/crates/v/gpui_dockspace.svg)](https://crates.io/crates/gpui_dockspace)
[![docs.rs](https://docs.rs/gpui_dockspace/badge.svg)](https://docs.rs/gpui_dockspace)
[![License](https://img.shields.io/crates/l/gpui_dockspace.svg)](#license)

Official pure [`gpui 0.3`](https://crates.io/crates/gpui) adapter for [`dockspace`](../dockspace) (`#![forbid(unsafe_code)]`, Rust `1.95+`, Edition 2024) — no `gpui-kit` or `gpui-component` dependency required.

![gpui_dockspace Relay Workbench running on official GPUI 0.3](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/gpui-workbench.png)

## Quickstart

```toml
[dependencies]
gpui = "0.3"
gpui_dockspace = { version = "0.4", features = ["motion", "serde", "native-multiview"] }
```

Implement `DockPanel` on your GPUI `Render` types, register their entities under the `ItemId`s in your layout, and mount `DockSurfaceView` inside your application window:

```rust,ignore
let workspace = cx.new(|cx| DockWorkspace::new(core, cx));
workspace.update(cx, |ws, cx| ws.register_panel(editor_id, editor, cx));
let surface = cx.new(|cx| DockSurfaceView::new(workspace.clone(), cx));
```

## Highlights

- **Pure official `gpui 0.3`**: depends directly on crates.io `gpui` + `dockspace` + `dockspace_chrome` (+ optional `dockspace_os`), keeping your dependency graph lean.
- **Built-in dark/light skin + full customization**: ships with `DefaultGpuiDockSkin`, `DockTheme::dark()` / `DockTheme::light()`, localizable `DockSkinLabels`, RTL support (`set_direction`), and a pluggable `DockChromeSkin` trait.
- **Complete editor docking**: bare panes, tab strips with overflow scrolling & context menus, N-ary splits, shared-track grids with atomic 4-way junctions, collapsible `EdgeDock` drawers, contained floating windows, 5-way drop guides, and temporary container/item zoom.
- **Instance-guarded async pop-outs & exclusive live tear-off**: `SurfaceInstanceId`-guarded `cx.open_window`, `PopOutWindowCustomizer` for custom `WindowOptions`/root wrappers, distinct `close_all_pop_out_windows` (recovers panels to primary) vs `shutdown_pop_out_windows` (app exit), and exclusive single-panel live preview in transparent passthrough ghost windows (or custom `DockPanel::render_drag_preview`).
- **Deferred close approval & Schema v4 persistence**: `DockPanel::on_close_request`, `DockWorkspace::resolve_close`, `DockEvent` subscriptions, and `save_document` / `load_document` round-trips.

## Cargo features

| Feature | Default | Behavior |
| --- | --- | --- |
| `motion` | Yes | Smooth analytic spring/bezier layout & overlay transitions. |
| `serde` | No | Save and load Schema v4 flat-arena `DockDocument` JSON with stable item keys. |
| `x11` | No | Forwards Linux X11 support to `dockspace_os` and `gpui`. |
| `native-multiview` | No | Enables desktop-coordinate pop-out placement and live OS tear-off previews via `dockspace_os` (programmatic GPUI pop-outs work even with this feature disabled). |

Run the standalone [Relay Workbench](../../integration/gpui-demo/README.md) (`cargo run --manifest-path integration/gpui-demo/Cargo.toml`) for a complete desktop example.

## License

Dual-licensed under MIT or Apache-2.0.
