# `dockspace-ratatui-demo` (`v0.11.2`)

Standalone `#![forbid(unsafe_code)]` third-party UI framework integration built on `dockspace` (`Dockspace`, `SurfaceLayout`, `LayoutMetrics`), `dockspace_chrome` (`ChromeSurfaceState`, `SolvedTabStrip`, `SolvedPopupMenu`), and `dockspace_host` (`ChromeInputStateMachine`, `CoreBinding`, `HostSession`) with [`ratatui`](https://ratatui.rs/).

The demo calls `Dockspace::request_close` after checking `can_close_tab`. It rechecks `can_close_scope` before approval. Use `y` or `n` to approve or veto a pending close.

## Run interactively in a terminal

```sh
cargo run --manifest-path integration/ratatui-demo/Cargo.toml
```

## Controls

- Double-click a tab to zoom. Press `u` to restore, or click the corner Restore button when the zoomed view has no tab header.
- Click tabs to switch active panes, or click `×` to close tabs.
- Drag a tab into a pane to show docking drop guides (`[←] [→] [↑] [↓] [●]`) and release to split or merge (hover over an inactive tab to dwell-activate; hold `Shift` to float).
- Drag any splitter (`│` / `─`) to resize panes.
- Scroll the mouse wheel over an overflowing tab strip, click `◀` / `▶`, or click `▼` to open the `SolvedPopupMenu` tab-list popup.
- Press `b` to toggle the collapsible bottom `EdgeDock` drawer.
- Press `m` to toggle a fail-closed modal overlay (occluding hits and terminating active gestures cleanly on open or release inside the modal).
- Press `r` to reset the workspace layout, or `q` to quit.

## Run headless smoke & integration tests

```sh
cargo run --manifest-path integration/ratatui-demo/Cargo.toml -- --smoke
cargo nextest run --manifest-path integration/ratatui-demo/Cargo.toml
```
