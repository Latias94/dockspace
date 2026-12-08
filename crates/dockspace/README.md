# `dockspace` (`v0.3.0`)

Renderer-neutral docking layout, constraint solver, gesture, and multiview engine for Rust editor UIs (`#![forbid(unsafe_code)]`).

- **Minimal dependency footprint**: only `thiserror` (+ optional `serde`/`serde_json`). Zero GUI, GPU, OS, or async runtime dependencies.
- **Full editor docking feature set**: bare `Pane`s, `Tabs` (direct items & named nested `Layout` tabs), N-ary `Split`, Fixed & Auto shared-track `Grid`, multi-arm `SplitterJunction`s, `Central` anchor + `PreferCentral`, `PaneSizing` (`min`/`max`/`preferred`/`fixed`), `Adjacent`/`Outward` resize propagation, `Clip`/`Compress` overflow, collapsible `EdgeDock` drawers, transient `Zoom`, contained floating windows (move/8-way resize/Z-order), 5-way `DropGuides` + dwell-to-activate-tab, external data drag (`AnyDrag`), deferred async `ClosePlan`/`CloseToken` approval, analytic spring/bezier `motion`, RTL mirroring, external-key `serde` persistence, and a Dear ImGui-style multi-viewport protocol.
- **Flagship GPUI adapter**: pair with [`gpui_kit_dockspace`](../gpui_kit_dockspace) for `gpui-kit` (`gpui-pre` / `gpui-fast`), or opt into [`dockspace_chrome`](../dockspace_chrome) for frameworks without native tab bars (e.g., `ratatui`).
