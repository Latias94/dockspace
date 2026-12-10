# Relay Workbench

A standalone GPUI 0.3 desktop demo for `gpui_dockspace`. It opens a sample pipeline configuration alongside a 2×2 telemetry grid, Explorer and Diagnostics drawers, and a floating command palette.

```sh
cargo run --manifest-path integration/gpui-demo/Cargo.toml
```

- Drag tabs to the compass targets or between other tabs. Hold **Shift** to float a panel. Hold **Alt** while moving a floating frame to redock it.
- Drag the telemetry grid's center junction to resize both shared tracks. Click an edge handle to collapse or reopen its drawer.
- Use **Pop out editor** to open the active editor tab in its own window. Where live tear-off is available, drag a tab outside the workbench to preview its pop-out. Use **Dock Back to Main Window** to return it.
- **Light mode** and **Dark mode** switch the workspace theme. **Save layout** writes Schema v4 JSON to `relay-layout.json` in the working directory. **Restore** reads it back. Use `--layout <path>` to choose a different file.

The demo uses Wayland on Linux and FreeBSD. The footer shows the live tear-off gesture when the active window system supports it.

## Automated launch

```sh
cargo run --manifest-path integration/gpui-demo/Cargo.toml -- --smoke
cargo run --manifest-path integration/gpui-demo/Cargo.toml -- --exit-after-ms 5000
```

`--smoke` closes the app about two seconds after the main window opens. `--exit-after-ms` sets a custom delay for visual capture.
