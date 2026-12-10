# `gpui_kit_dockspace`

[![Crates.io](https://img.shields.io/crates/v/gpui_kit_dockspace.svg)](https://crates.io/crates/gpui_kit_dockspace)
[![docs.rs](https://docs.rs/gpui_kit_dockspace/badge.svg)](https://docs.rs/gpui_kit_dockspace)
[![License](https://img.shields.io/crates/l/gpui_kit_dockspace.svg)](#license)

Flagship GPUI + [`gpui-kit 0.13`](https://github.com/longbridge/gpui-kit) adapter for [`dockspace`](../dockspace) (`#![forbid(unsafe_code)]`, Rust `1.91+`, Edition 2024).

### Flagship Workbench (floating move & Dock Back, 5-way compass, 2×2 Grid 4-way junction, EdgeDock, Dark/Light theme)

![gpui_kit_dockspace flagship workbench demo](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/workbench.gif)

### Live OS Tab Tear-Off & Cross-Window Docking (real-time panel preview in passthrough ghost window)

![gpui_kit_dockspace live tab-drag tear-off with live panel preview and cross-window compass redock demo](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/multiview.gif)

## Highlights

- **Dual GPUI backend (`gpui-kit 0.13`)**: supports both `gpui-pre 0.3.16` (default) and `gpui-fast 0.1.22` transparently via `gpui-kit`.
- **Zero-frame resize lag**: solves `dockspace::SurfaceLayout` directly inside `gpui::Element::prepaint` using exact current frame `Bounds<Pixels>`.
- **Native `gpui-component` chrome & custom skins**: renders `TabBar`, `Tab`, `Button`, `PopupMenu`, and `Theme` via pluggable `DockChromeSkin` (`GpuiKitDockSkin` with localizable `DockSkinLabels`, optional zoom/actions toggles, `cx.theme().shadow` respect, per-container `tab_bar_height_for`, `render_empty_central` / `render_empty_surface` muted hints, `render_missing_panel`, and `render_edge_dock_handle`).
- **Real measured tab slots & modal safety**: measures exact prepainted tab & suffix rects via `TabSlotRecorder`, clips panes and floating frames with `Window::with_content_mask`, blocks `ScrollEvent`/`PinchEvent` during drag/resize, cancels gestures on `Escape`/blur/right-click/lost-button, and exposes `surface_origin` + `occlusion_bounds` for host canvas overlays.
- **Async pop-outs**: automatically restores saved windows, keeps placement and titles synchronized with the current window instance, and offers one-click **Dock Back to Main Window**.
- **Live OS tear-off**: with `native-multiview`, a visible single-panel ghost temporarily hosts the live panel and the source shows “Dragging out…”. Implement `DockPanel::render_drag_preview` to supply independent content and leave the source pane mounted. The custom preview must not mount the panel's live view.

## Tabs and Drag Feedback

Click in a pane to make it the active container for `Ctrl+Tab` / `Ctrl+Shift+Tab` (cycle tabs) and
`Ctrl+W` (request to close the selected tab). Both the tab context menu and the panel actions menu
offer **Split Right**, **Split Down**, and **Close All Tabs** when available. Closing still honors the
workspace close policy and skips hidden and non-closable tabs in a batch.

Implement `DockPanel::is_dirty` to display an unsaved-changes dot that gives way to the close button
on hover.

For custom chrome, use `DockChromeSkin::render_drop_preview` to style the target rectangle. The
adapter places it above its target and below any higher floating frames. The default implementation
forwards a preview-only context to `render_overlay`. The foreground call to `render_overlay`
contains the guides, insertion caret, floating preview, and drag badge and has an empty
`overlay.drop_preview`.

## Managing Pop-Out Windows

Use `set_pop_out_window_customizer` with `PopOutWindowCustomizer::with_options` or `with_root` to customize future windows. Mount the supplied surface view in your wrapper. The workspace opens the window asynchronously, installs the close hook, and adds the `gpui_kit::base::Root`.

Call `close_all_pop_out_windows` to close pop-outs and recover their panels into the running primary workspace. Call `shutdown_pop_out_windows` when exiting to close the same windows without changing the saved layout. Both cancel outstanding pop-out opens.

With `native-multiview`, restored placement includes the last normal bounds and maximized state. `set_pop_out_minimized` changes live presentation without persisting minimized state.

## Cargo Features

```toml
# Default (gpui-pre + motion)
gpui_kit_dockspace = { version = "0.4", features = ["motion", "serde", "native-multiview"] }

# gpui-fast consumer (IMPORTANT: disable default features so gpui-pre is NOT pulled in!)
gpui_kit_dockspace = { version = "0.4", default-features = false, features = ["gpui-fast", "motion", "serde"] }
```

| Feature | Default | Description |
| --- | --- | --- |
| `gpui-pre` | Yes | Upstream GPUI backend (`gpui-pre 0.3.16`) via `gpui-kit/gpui-pre` |
| `gpui-fast` | No | GPUI Fast backend (`gpui-fast 0.1.22`) via `gpui-kit/gpui-fast` (use with `default-features = false`) |
| `motion` | Yes | Smooth analytic spring/bezier transitions synced with `cx.reduce_motion()` |
| `serde` | No | Schema v4 flat-arena `DockWorkspace::save_document`, `load_document`, and `load_document_with_policy` |
| `x11` | No | Forwards X11 support to `dockspace_os` and `gpui-kit` on Linux |
| `native-multiview` | No | Enables live desktop tear-off via `dockspace_os` (includes `x11` on Linux) |
| `test-support` | No | Enables `gpui_kit::TestSupportExt::test_support()` hooks across interactive chrome elements |

## Run the Showcase

```sh
# gpui-pre backend
cargo run -p gpui_kit_dockspace --example workbench --features gpui-pre,motion,serde,native-multiview

# gpui-fast backend
cargo run -p gpui_kit_dockspace --example workbench --no-default-features --features gpui-fast,motion,serde,native-multiview
```

Pass `--demo-drag`, `--demo-float-preview`, `--demo-context-menu`, or `--demo-collapsed` after `--` to
open the Workbench in a specific state for visual verification.

## License

Dual-licensed under MIT or Apache-2.0.
