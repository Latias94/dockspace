# Relay Workbench

Relay Workbench v0.11.0 is a standalone GPUI 0.3 desktop demo for `gpui_dockspace`. It opens a sample pipeline configuration alongside a 2×2 telemetry grid, Explorer and Diagnostics drawers, and a floating command palette.

```sh
cargo run --manifest-path integration/gpui-demo/Cargo.toml
```

- Open **Compare Split** to see baseline and candidate settings side by side in a nested layout tab. Hover over either editor tab for details, or use its `MD` or `RS` toolbar shortcut to switch documents. The same shortcut is available as a labeled command in the tab's context menu.
- Close the dirty `runbook.md` tab to show the deferred confirmation banner in the main window. **Keep open** cancels the close and preserves the draft. **Discard and close** approves it. Use **Tab** to move between the buttons, **Enter** or **Space** to activate one, or **Esc** to keep the draft open.
- Drag tabs to the compass targets or between other tabs. Hold **Shift** to float a panel. Hold **Alt** while moving a floating frame to redock it.
- Drag the telemetry grid's center junction to resize both shared tracks. Collapse Explorer or Diagnostics with its tab-bar control, or drag its resize handle toward the window edge. Click the resulting 28 px rail to reopen the drawer.
- Use **Pop out editor** to open the focused editor in its own window. The footer shows when the window is opening and whether it opened successfully. Where live tear-off is available, drag a tab outside the workbench to preview its pop-out. Use **Dock Back to Main Window** to return it.
- **Light mode** and **Dark mode** switch the workspace theme. **Switch to RTL** mirrors the docking layout and its tab strips. Use **Switch to LTR** to switch back.
- **Save layout** writes Schema v4 JSON to `relay-layout.json` in the working directory. **Restore** reads it back. Use `--layout <path>` to choose a different file.

The demo uses Wayland on Linux and FreeBSD. The footer shows the live tear-off gesture when the active window system supports it.

## Automated launch

```sh
cargo run --manifest-path integration/gpui-demo/Cargo.toml -- --smoke
cargo run --manifest-path integration/gpui-demo/Cargo.toml -- --theme light --demo-drag --exit-after-ms 5000
```

`--theme light|dark` selects the starting theme. The default is dark. `--smoke` closes the app about two seconds after the main window opens. `--exit-after-ms` sets a custom delay for visual capture.

Choose one capture flag per launch. Each scene starts after the docking surface paints and runs with layout motion disabled.

| Flag | State left on screen |
| --- | --- |
| `--demo-drag` | `relay.rs` is held over the center drop guide on Throughput. |
| `--demo-float-preview` | A Shift-drag holds `relay.rs` in a contained floating preview without dropping it. |
| `--demo-context-menu` | The `runbook.md` tab context menu is open. |
| `--demo-island` | Explorer overlays the spaced workspace. Use Dock Drawer in its header or tab menu to reserve space again. |
| `--demo-collapsed` | Explorer and Diagnostics are collapsed to their rails. |

Keep the pointer still during captures that hold a drag. Press **Esc** to cancel a held drag or dismiss the context menu.
