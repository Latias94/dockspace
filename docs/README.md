# Documentation

## Start here

- [Project overview](../README.md): what Dockspace `v0.11.0` does, the 7-crate architecture, and quickstart snippets (`gpui_dockspace`, `gpui_kit_dockspace`, and `egui_dockspace`).
- [Host Integration Guide](HOST_INTEGRATION_GUIDE.md): crate tier selection, four-layer state ownership, zero-allocation frame loop, custom vs native tab strips, session/close/drop recipes, and the 14 mandatory cross-adapter invariants.
- [Theming & Chrome Customization](THEMING.md): three-layer palette/token/metrics architecture, typed sparse patches (`serde`), dynamic host-following vs fixed snapshots, and custom adapter guidance.
- [Examples](EXAMPLES.md): runnable `gpui-demo` (Relay Workbench), `gpui_kit_dockspace` desktop workbench (`gpui-pre` & `gpui-fast`), `eframe_workbench`, optional patched `eframe-multiview-demo`, and `ratatui` terminal workbench commands.
- [Core crate (`dockspace`)](../crates/dockspace/README.md): renderer-neutral layout solver, gesture engine, policies, deferred close plans, analytic motion, and Schema v4 flat-arena persistence.
- [GPUI adapter (`gpui_dockspace`)](../crates/gpui_dockspace/README.md): standalone `gpui 0.3` adapter with 7-group semantic theming, sparse `serde` patches, `DefaultGpuiDockSkin` / `DockChromeSkin`, vector icons, and native multi-window pop-outs.
- [GPUI Kit adapter (`gpui_kit_dockspace`)](../crates/gpui_kit_dockspace/README.md): dual-backend (`gpui-pre` -> official `gpui 0.3` / `gpui-fast`, `gpui-kit 1.1`) adapter with 6-group semantic theming, `DockThemeSource` host-following/fixed modes, `gpui-component` chrome, and native multiview.
- [egui adapter (`egui_dockspace`)](../crates/egui_dockspace/README.md): `egui 0.38` / `eframe 0.38` adapter with 7-group semantic theming, dynamic `Visuals`-following customizers, `wasm32` support, `show_viewport_immediate` pop-outs, and opt-in `dockspace_os` live OS tear-off.
- [Chrome solver (`dockspace_chrome`)](../crates/dockspace_chrome/README.md): opt-in horizontal tab-strip, surface hit arbitration, overflow-menu, and visual-craft geometry solver.
- [Host coordinator (`dockspace_host`)](../crates/dockspace_host/README.md): toolkit-independent session boundaries, close cascades, deferred drop guards, chrome input state machines, gesture arbitration, and multi-window placement/preview helpers.
- [OS bridge (`dockspace_os`)](../crates/dockspace_os/README.md): minimal lifetime-bound `raw-window-handle` desktop probing, monitor caching, provisional delta ordering, and window control for live OS tear-off.
- [Patched `eframe` live-tear-off demo](../integration/eframe-multiview-demo/README.md): optional local ~85-line `eframe 0.38` patch demo for full live OS drag tear-off.
- [Ratatui terminal workbench](../integration/ratatui-demo/README.md): standalone `#![forbid(unsafe_code)]` third-party TUI adapter built on `dockspace` + `dockspace_chrome` + `dockspace_host`.

## Integration and platform contracts

- [Adapter testing](ADAPTER_TESTING.md): adapter responsibilities, gesture safety invariants, occlusion contracts, and dual-backend verification checklists.
- [Platform support](PLATFORM_SUPPORT.md): OS capability matrix (`Win32`, `AppKit`, `X11`, `Wayland`, `WASM`), coordinate conventions, and graceful fallback guarantees.

## Development

- [Contributing](../CONTRIBUTING.md): repository layout and local verification commands.
- [Maintaining](MAINTAINING.md): crate boundaries, dependency rules, and release workflow.
- [Changelog](../CHANGELOG.md): release history and breaking changes.
- [Third-party sources](../THIRD_PARTY.md): prior art and attribution.

## Architecture decisions

- [ADR-0001: Renderer-neutral synchronous core](adr/0001-renderer-neutral-core.md)
- [ADR-0005: Motion and presentation geometry](adr/0005-motion-and-presentation-geometry.md)
- [ADR-0006: Complete source-root lifecycle](adr/0006-complete-root-lifecycle.md)
- [ADR-0007: Pane sizing and explicit preferences](adr/0007-pane-sizing-and-explicit-preferences.md)
- [ADR-0008: Composable content and shared Grid tracks](adr/0008-composable-layout-and-shared-grid-tracks.md)
- [ADR-0009: v0.3.0 architecture & GPUI adapter](adr/0009-v030-architecture.md)
- [ADR-0010: v0.10.0 scoped async work and session boundaries](adr/0010-v010-scoped-async-and-session-boundaries.md)
- [ADR-0011: v0.11.0 host coordination, zero-allocation solving & chrome arbitration](adr/0011-v011-host-coordination-and-zero-alloc-solving.md)
