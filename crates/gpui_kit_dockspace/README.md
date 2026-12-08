# `gpui_kit_dockspace` (`v0.3.0`)

Flagship zero-fork GPUI + [`gpui-kit`](https://github.com/longbridge/gpui-kit) adapter for [`dockspace`](../dockspace) (`#![forbid(unsafe_code)]`).

## Highlights

- **Dual GPUI backend**: supports both `gpui-pre` (default) and `gpui-fast` transparently via `gpui-kit`.
- **Zero-frame resize lag**: solves `dockspace::SurfaceLayout` directly inside `gpui::Element::prepaint` using exact current frame `Bounds<Pixels>`.
- **Native `gpui-component` chrome & custom skins**: renders `TabBar`, `Tab`, `Button`, `PopupMenu`, and `Theme` via pluggable `DockChromeSkin` (`GpuiKitDockSkin` with localizable `DockSkinLabels`, optional zoom/actions toggles, `cx.theme().shadow` respect, per-container `tab_bar_height_for`, `render_missing_panel`, and `render_edge_dock_handle`).
- **Real measured tab slots & modal safety**: measures exact prepainted tab & suffix rects via `TabSlotRecorder`, clips panes and floating frames with `Window::with_content_mask`, blocks `ScrollEvent`/`PinchEvent` during drag/resize, cancels gestures on `Escape`/blur/right-click/lost-button, and exposes `surface_origin` + `occlusion_bounds` for host canvas overlays.
- **Zero-fork multi-window & live OS tear-off**: idempotent programmatic Pop-Out / Dock-Back with `PopOutWindowFactory` host customization, automatic recovery on window-open errors, `DockPanel::focus_handle` focus routing, and optional `native-multiview` live desktop tear-off over `dockspace_os`.

## Cargo Features

```toml
# Default (gpui-pre + motion)
gpui_kit_dockspace = { version = "0.3.0", features = ["motion", "serde", "native-multiview"] }

# gpui-fast consumer (IMPORTANT: disable default features so gpui-pre is NOT pulled in!)
gpui_kit_dockspace = { version = "0.3.0", default-features = false, features = ["gpui-fast", "motion", "serde"] }
```

Available features:

- `gpui-pre` *(default)*: Upstream GPUI backend via `gpui-kit/gpui-pre`.
- `gpui-fast`: GPUI Fast backend via `gpui-kit/gpui-fast` (use with `default-features = false`).
- `motion` *(default)*: Smooth analytic spring/bezier transitions, automatically synced with `cx.reduce_motion()`.
- `serde`: Enables `DockWorkspace::save_document`, `load_document`, and `load_document_with_policy`.
- `x11`: Forwards X11 support to `dockspace_os` and `gpui-kit` on Linux.
- `native-multiview`: Enables live desktop tear-off via `dockspace_os` (includes `x11` on Linux).
- `test-support`: Enables `gpui_kit::TestSupportExt::test_support()` hooks across interactive chrome elements.

## Run the Showcase

```sh
# gpui-pre backend
cargo run -p gpui_kit_dockspace --example workbench --features gpui-pre,motion,serde,native-multiview

# gpui-fast backend
cargo run -p gpui_kit_dockspace --example workbench --no-default-features --features gpui-fast,motion,serde,native-multiview
```
