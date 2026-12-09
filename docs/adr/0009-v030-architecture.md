# ADR-0009: `v0.3.0` Fearless Architectural Reset & Flagship `gpui-kit` Adapter

- **Status**: Accepted
- **Date**: 2026-12-08
- **Supersedes**: `ADR-0002`, `ADR-0003`, `ADR-0004` (legacy presentation-settlement, forked `egui`/`winit`, and abandoned `open-gpui` adapter layers)

## Context

By `v0.2.1`, the `dockspace` repository had accumulated ~96,600 production LOC and 1,257 public symbols across the core engine, two forked-upstream workspaces (`egui` / `winit`), and an abandoned `open-gpui` harness. A large portion of that complexity stemmed from the core owning UI concerns that modern host frameworks already solve natively:

- Font-driven tab-text measurement (`TabIntrinsic`), horizontal tab-strip scrolling, overflow buttons, and popup menu layout/key-navigation inside the core runtime.
- A multi-phase presentation-receipt / snapshot-commitment state machine (`LogicalHost` / `LogicalPresentationToken` / `SurfacePresentationResult`) designed around immediate-mode frame latency, which caused 1-frame resize lag in retained GPUI layouts and added hundreds of types of boilerplate for every adapter.
- Maintaining custom forks of `egui`, `egui-winit`, and `winit` to achieve OS-level live tear-off.

Meanwhile, `gpui-kit` (`0.13+`) provides both `gpui-pre` and `gpui-fast` backends, native `gpui-component` chrome (`TabBar`, `Tab`, `Button`, `PopupMenu`, `Theme`, `Dialog`), `gpui_base::Root` modal occlusion (`Hitbox::is_hovered_at`), `Window::with_content_mask`, and standard `raw_window_handle::HasWindowHandle` on `gpui::Window` — making it possible to achieve full **Dear ImGui Docking + Multiviewport** parity with **zero framework forks**.

## Decision

Perform a clean breaking `v0.3.0` reset organized into four sharply scoped crates:

1. **`dockspace` (`#![forbid(unsafe_code)]`, ~7k LOC, deps: `thiserror` + optional `serde`/`serde_json`)**:
   - Unified synchronous [`Dockspace`] controller owning canonical layout topology, sizing constraints (`PaneSizing`, `PreferCentral`, `Adjacent`/`Outward`, `Clip`/`Compress`), bare `Pane`s, `Tabs` (direct items & named nested `Layout` tabs), N-ary `Split`, Fixed & Auto shared-track `Grid`, multi-arm `SplitterJunction`s, collapsible `EdgeDock` drawers, transient `Zoom`, contained floating windows (move/8-way resize/Z-order), 5-way `DropGuides` + dwell-to-activate-tab, external data drag (`AnyDrag`) targeting, deferred async `ClosePlan`/`CloseToken` approval, analytic spring/bezier `motion`, RTL mirroring, external-key `serde` persistence with unknown-placeholder retention, and a lightweight `multiview` effect protocol.
   - Core no longer measures tab text or renders popups; it allocates `SolvedTabs::header_bounds` and hands chrome rendering to the host.
2. **`dockspace_chrome` (`#![forbid(unsafe_code)]`)**:
   - Opt-in pure-math horizontal tab strip (`SolvedTabStrip`) and overflow popup menu (`SolvedPopupMenu`) solver for frameworks without native tab bar widgets (e.g., `ratatui` or custom GPU renderers).
3. **`dockspace_os` (isolated minimal FFI leaf crate)**:
   - Thin cross-platform desktop probe and window-control primitives over `raw-window-handle` (`Win32`, `AppKit`, optional `X11`, graceful capability degradation on Wayland/WASM) enabling Dear ImGui-parity live OS tear-off and cross-window docking without forking GPUI or `winit`.
   - Provisional tear-off uses a lightweight non-activating, hit-test-passthrough `WindowKind::PopUp` ghost window promoted to a real decorated `WindowKind::Normal` pop-out window on commit, avoiding OS window-style mutation and mouse-capture theft bugs.
4. **`gpui_kit_dockspace` (`#![forbid(unsafe_code)]`)**:
   - Flagship dual-backend (`gpui-pre` default + `gpui-fast` opt-in) adapter built directly on `gpui-kit` and `gpui-component`.
   - Solves `SurfaceLayout` inside `gpui::Element::prepaint` at exact current frame bounds (0-frame resize lag), clips panes with `Window::with_content_mask`, respects `gpui_base::Root` modal occlusion via `Hitbox::is_hovered_at`, executes OS window `DockEffect`s safely via deferred `App` turns, and exposes a pluggable `DockChromeSkin` trait with `GpuiKitDockSkin` as the default.

Abandoned `open-gpui` harnesses and legacy `egui` / forked-`winit` crates are removed from the workspace. `integration/ratatui-demo` is migrated onto `dockspace v0.3.0` + `dockspace_chrome` to keep proving renderer neutrality outside GPU UI toolkits.

## Consequences

- **~90% reduction in production code and public surface area** with zero loss of docking expressiveness (and stronger ergonomics: collapsible `EdgeDock`s, `AnyDrag` targeting, and dual-backend GPUI support).
- **Zero upstream forks** required for multi-window pop-out or live OS tear-off.
- **Strict safety boundary**: `unsafe` is forbidden in `dockspace`, `dockspace_chrome`, `gpui_kit_dockspace`, and `ratatui-demo`, and isolated solely to OS FFI wrappers inside `dockspace_os`.
- Existing `0.2.x` `egui_dockspace` users remain served on the `0.2.x` release line; `0.3.0` is an intentional major-architecture breaking release.
