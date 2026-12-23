# `gpui_dockspace`

[![Crates.io](https://img.shields.io/crates/v/gpui_dockspace.svg)](https://crates.io/crates/gpui_dockspace)
[![docs.rs](https://docs.rs/gpui_dockspace/badge.svg)](https://docs.rs/gpui_dockspace)
[![License](https://img.shields.io/crates/l/gpui_dockspace.svg)](#license)

Official pure [`gpui 0.3`](https://crates.io/crates/gpui) adapter for [`dockspace`](../dockspace) (`#![forbid(unsafe_code)]`, Rust `1.95+`, Edition 2024) — no `gpui-kit` or `gpui-component` dependency required.

![gpui_dockspace Relay Workbench running on official GPUI 0.3](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/gpui-workbench.gif)

## Quickstart

```toml
[dependencies]
gpui = "0.3"
gpui_dockspace = { version = "0.11", features = ["motion", "serde", "native-multiview"] }
```

Implement `DockPanel` on your GPUI `Render` types, register their entities under the `ItemId`s in your layout, and mount `DockSurfaceView` inside your application window:

```rust,ignore
let workspace = cx.new(|cx| DockWorkspace::new(core, cx));
workspace.update(cx, |ws, cx| ws.register_panel(editor_id, editor, cx));
let surface = cx.new(|cx| DockSurfaceView::new(workspace.clone(), cx));
```

## Highlights

- **Pure official `gpui 0.3`**: depends directly on crates.io `gpui` + `dockspace` + `dockspace_chrome` + `dockspace_host` (+ optional `dockspace_os`), keeping your dependency graph lean.
- **Layered theming & customization**: ships with 13-color `DockPalette` seeds, 7 semantic token groups (`surfaces`, `tabs`, `splitters`, `drawers`, `floating`, `overlays`, `popups`), `DockChromeMetrics` (tab shapes, `Top`/`Bottom`/`None` indicators, `ActiveTab`/`TabBar` scopes, radii, shadows, focus borders), localizable `DockSkinLabels`, optional `serde` typed sparse patches (`DockStylePatch`), transparent canvas support, RTL (`set_direction`), and a pluggable `DockChromeSkin` trait (`DefaultGpuiDockSkin`). See [`docs/THEMING.md`](../../docs/THEMING.md).
- **IDE-style chrome with no asset setup**: `DockIcon` uses native GPUI vector paths. Panels can supply a dirty indicator, tooltip, toolbar buttons, and custom entries in the tab context and panel actions menus.
- **Complete editor docking**: bare panes, tab strips with overflow scrolling & context menus, N-ary splits, shared-track grids with atomic 4-way junctions, collapsible `EdgeDock` drawers, contained floating windows, 5-way drop guides, and temporary container/item zoom.
- **Instance-guarded async pop-outs & exclusive live tear-off**: `SurfaceInstanceId`-guarded `cx.open_window`, `PopOutWindowCustomizer` for custom `WindowOptions`/root wrappers, distinct `close_all_pop_out_windows` (recovers panels to primary) vs `shutdown_pop_out_windows` (app exit), and exclusive single-panel live preview in transparent passthrough ghost windows (or custom `DockPanel::render_drag_preview`).
- **Deferred close approval & Schema v4 persistence**: `DockPanel::on_close_request`, `DockWorkspace::resolve_close`, `DockEvent` subscriptions, and `save_document` / `load_document` round-trips.

## Desktop interactions

Use **Show as Island** in an edge drawer's header or tab menu to overlay the main workspace. **Dock Drawer** restores the reserved space. A drawer without a tab bar has the same control in its upper corner. Contained windows stay above both modes.

For rounded pane cards with wider gutters, start with `LayoutConfig::island()`. The pane spacing and each drawer's `EdgeDockMode` are independent. A zero `splitter_thickness` hides the divider while keeping its resize area.

Click a pane to make it the target of **Ctrl+Tab** / **Ctrl+Shift+Tab** (cycle) and **Ctrl+W** (close the selected tab). Middle-click also requests a tab close. Both honor the panel's close policy. Double-click a tab or empty tab-bar space to toggle zoom.

Scroll the mouse wheel over an overflowing tab bar, or use its tab list to jump directly to a tab. Use **Up** / **Down**, **Enter**, and **Esc** in the tab list and action menus. Split, float, and pop-out commands live in the panel actions menu and the tab's context menu.

## Cargo features

| Feature | Default | Behavior |
| --- | --- | --- |
| `motion` | Yes | Smooth analytic spring/bezier layout & overlay transitions. |
| `serde` | No | Save and load Schema v4 flat-arena `DockDocument` JSON and serialize/patch `DockStyle` / `DockStylePatch` (`[h, s, l, a]` + CSS hex). |
| `x11` | No | Forwards Linux X11 support to `dockspace_os` and `gpui`. |
| `native-multiview` | No | Enables desktop-coordinate pop-out placement and live OS tear-off previews via `dockspace_os` (programmatic GPUI pop-outs work even with this feature disabled). |

Run the standalone [Relay Workbench](../../integration/gpui-demo/README.md) (`cargo run --manifest-path integration/gpui-demo/Cargo.toml`) for a complete desktop example.

## License

Dual-licensed under MIT or Apache-2.0.
