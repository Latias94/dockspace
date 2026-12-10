# `gpui_dockspace`

Docking for GPUI 0.3 applications using the `dockspace` layout engine and GPUI elements. The built-in skin provides tab strips, dock drawers, floating frames, split and grid resizing, compass drop guides, and desktop pop-outs.

## Embed a workspace

Implement `DockPanel` on your GPUI `Render` types. Register their entities under the `ItemId`s in your layout, then mount one primary `DockSurfaceView` in your app window. The surface can fill the window or sit inside application chrome.

```rust,ignore
let workspace = cx.new(|cx| DockWorkspace::new(core, cx));
workspace.update(cx, |ws, cx| ws.register_panel(editor_id, editor, cx));
let surface = cx.new(|cx| DockSurfaceView::new(workspace.clone(), cx));
```

- Use `DockTheme::dark()` or `DockTheme::light()` for the built-in skin. Use `DockSkinLabels` and `set_direction` to localize the workspace. Implement `DockChromeSkin` to supply your own chrome.
- Implement `PopOutWindowCustomizer` to configure secondary windows or wrap their root views. Let the workspace open and track those windows.
- A panel can handle a confirmation with `DockPanel::on_close_request`, or resolve the token later using `DockWorkspace::resolve_close`. Subscribe to `DockEvent` for layout and viewport changes.
- Call `close_all_pop_out_windows` while the workspace is live to move panels back to the primary surface. The workspace calls `shutdown_pop_out_windows` on app exit and keeps the layout of durable pop-outs.

## Cargo features

| Feature | Behavior |
| --- | --- |
| `motion` (default) | Animate layout transitions. |
| `serde` | Save and load Schema v4 documents with stable item keys. |
| `native-multiview` | Use desktop coordinates for pop-out placement and live tear-off previews where the window system supports it. GPUI also supports programmatic pop-outs with this feature off. |

Run [Relay Workbench](../../integration/gpui-demo/README.md) for a complete example.
