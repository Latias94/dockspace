# `gpui_kit_dockspace`

[![Crates.io](https://img.shields.io/crates/v/gpui_kit_dockspace.svg)](https://crates.io/crates/gpui_kit_dockspace)
[![docs.rs](https://docs.rs/gpui_kit_dockspace/badge.svg)](https://docs.rs/gpui_kit_dockspace)
[![License](https://img.shields.io/crates/l/gpui_kit_dockspace.svg)](#license)

Flagship GPUI + [`gpui-kit 1.0`](https://github.com/longbridge/gpui-kit) adapter for [`dockspace`](../dockspace) (`#![forbid(unsafe_code)]`, Rust `1.95+`, Edition 2024).

### Flagship Workbench (floating move & Dock Back, 5-way compass, 2×2 Grid 4-way junction, EdgeDock, Dark/Light theme)

![gpui_kit_dockspace flagship workbench demo](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/workbench.gif)

### Native OS Multi-Window Pop-Out & Dock-Back

![Dockspace multi-window OS pop-out, synchronized Dark/Light native titlebars, and Dock Back demo](https://raw.githubusercontent.com/Latias94/dockspace/main/screenshots/multiview.gif)

## Highlights

- **Dual GPUI backend (`gpui-kit 1.0`)**: supports both official `gpui 0.3.0` (`gpui-pre` default feature) and `gpui-fast 0.1.23` transparently via `gpui-kit`.
- **Zero-frame resize lag**: solves `dockspace::SurfaceLayout` directly inside `gpui::Element::prepaint` using exact current frame `Bounds<Pixels>`.
- **Native `gpui-component` chrome & layered theming**: renders `TabBar`, `Tab`, `Button`, `PopupMenu`, and `Theme` via pluggable `DockChromeSkin` (`GpuiKitDockSkin`) with `DockPalette`, 6 zero-dead-token semantic groups (`surfaces`, `tabs`, `splitters`, `drawers`, `floating`, `overlays`), `DockThemeSource::{FollowKit, FollowKitWith, Fixed}`, `DockChromeMetrics`, localizable `DockSkinLabels`, optional `serde` typed sparse patches (`DockStylePatch`), `ActiveTab`/`TabBar` indicators across all 6 native `TabVariant`s, transparent canvas support, and custom empty/missing/handle hooks. See [`docs/THEMING.md`](../../docs/THEMING.md).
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
adapter paints the rectangle, guides, and insertion caret in the target layer, clipped to its
bounds. Docked drawers and the main area sit behind Island drawers. Contained floating frames
sit above both. The default implementation forwards a preview-only context to `render_overlay`.
The foreground pass carries the floating preview and drag badge. Use `ctx.hover_state` to
distinguish a rejected drop from a pointer over host chrome or outside the workspace.

## Managing Pop-Out Windows

Use `set_pop_out_window_customizer` with `PopOutWindowCustomizer::with_options` or `with_root` to customize future windows. Mount the supplied surface view in your wrapper. The workspace opens the window asynchronously, installs the close hook, and adds the `gpui_kit::base::Root`.

Call `close_all_pop_out_windows` to close pop-outs and recover their panels into the running primary workspace. Call `shutdown_pop_out_windows` when exiting to close the same windows without changing the saved layout. Both cancel outstanding pop-out opens.

With `native-multiview`, restored placement includes the last normal bounds and maximized state. `set_pop_out_minimized` changes live presentation without persisting minimized state.

## Cargo Features

```toml
# Default (gpui-pre -> official gpui 0.3.0 + motion)
gpui_kit_dockspace = { version = "0.10", features = ["motion", "serde", "native-multiview"] }

# gpui-fast consumer (IMPORTANT: disable default features so gpui-pre is NOT pulled in!)
gpui_kit_dockspace = { version = "0.10", default-features = false, features = ["gpui-fast", "motion", "serde"] }
```

| Feature | Default | Description |
| --- | --- | --- |
| `gpui-pre` | Yes | Official standalone GPUI backend (`gpui 0.3.0` + `gpui_platform 0.3.0`) via `gpui-kit/gpui-pre` |
| `gpui-fast` | No | GPUI Fast backend (`gpui-fast 0.1.23`) via `gpui-kit/gpui-fast` (use with `default-features = false`) |
| `motion` | Yes | Smooth analytic spring/bezier transitions synced with `cx.reduce_motion()` |
| `serde` | No | Schema v4 flat-arena `DockWorkspace::save_document` / `load_document` and `DockStyle` / `DockStylePatch` (`[h, s, l, a]` + CSS hex) |
| `x11` | No | Forwards X11 support to `dockspace_os` and `gpui-kit` on Linux |
| `native-multiview` | No | Enables live desktop tear-off via `dockspace_os` (includes `x11` on Linux) |
| `test-support` | No | Enables `gpui_kit::TestSupportExt::test_support()` hooks across interactive chrome elements |

## Run the Showcase

```sh
# gpui-pre backend (official gpui 0.3.0)
cargo run --manifest-path crates/gpui_kit_dockspace/Cargo.toml --example workbench --features gpui-pre,motion,serde,native-multiview

# gpui-fast backend
cargo run --manifest-path crates/gpui_kit_dockspace/Cargo.toml --example workbench --no-default-features --features gpui-fast,motion,serde,native-multiview
```

Pass `--demo-drag`, `--demo-float-preview`, `--demo-context-menu`, `--demo-island`, or `--demo-collapsed` after `--` to
open the Workbench in a specific state for visual verification. `--demo-island` shows the bottom
panel above the main grid with wide gutters. Use **Show as Island** or **Dock to Edge** in the
header or tab context menu to change modes. Drawers without a header provide a separate button.

## License

Dual-licensed under MIT or Apache-2.0.
