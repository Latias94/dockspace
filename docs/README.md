# Documentation

## Start here

- [Project overview](../README.md): what Dockspace `v0.3.0` does, the 5-crate architecture, and quickstart snippets (`gpui_kit_dockspace` & `egui_dockspace`).
- [Examples](EXAMPLES.md): runnable `gpui_kit_dockspace` desktop workbench (`gpui-pre` & `gpui-fast`), zero-fork `eframe_workbench`, optional patched `eframe-multiview-demo`, and `ratatui` terminal workbench commands.
- [Core crate (`dockspace`)](../crates/dockspace/README.md): renderer-neutral layout solver, gesture engine, policies, deferred close plans, analytic motion, and Schema v4 flat-arena persistence.
- [GPUI adapter (`gpui_kit_dockspace`)](../crates/gpui_kit_dockspace/README.md): flagship dual-backend (`gpui-pre` / `gpui-fast`, `gpui-kit 0.13`) adapter with `gpui-component` chrome, custom skinning, and zero-fork multiview.
- [egui adapter (`egui_dockspace`)](../crates/egui_dockspace/README.md): official zero-fork `egui 0.38` / `eframe 0.38` adapter (`wasm32`-ready + `show_viewport_immediate` pop-outs + opt-in `dockspace_os` live OS tear-off).
- [Chrome solver (`dockspace_chrome`)](../crates/dockspace_chrome/README.md): opt-in horizontal tab-strip and overflow-menu geometry solver for non-native tab bar toolkits.
- [OS bridge (`dockspace_os`)](../crates/dockspace_os/README.md): minimal lifetime-bound `raw-window-handle` desktop probing and window control for live OS tear-off.
- [Patched `eframe` live-tear-off demo](../integration/eframe-multiview-demo/README.md): optional local ~85-line `eframe 0.38` patch demo for full live OS drag tear-off.
- [Ratatui terminal workbench](../integration/ratatui-demo/README.md): standalone `#![forbid(unsafe_code)]` third-party TUI adapter built on `dockspace` + `dockspace_chrome`.

## Integration and platform contracts

- [Adapter testing](ADAPTER_TESTING.md): adapter responsibilities, gesture safety invariants, occlusion contracts, and dual-backend verification checklists.
- [Platform support](PLATFORM_SUPPORT.md): OS capability matrix (`Win32`, `AppKit`, `X11`, `Wayland`, `WASM`), coordinate conventions, and graceful fallback guarantees.

## Development

- [Contributing](../CONTRIBUTING.md): repository layout and local verification commands.
- [Maintaining](MAINTAINING.md): crate boundaries, dependency rules, and v0.3.0 release workflow.
- [Changelog](../CHANGELOG.md): release history and breaking changes for `v0.3.0`.
- [Third-party sources](../THIRD_PARTY.md): prior art and attribution.

## Architecture decisions

- [ADR-0001: Renderer-neutral synchronous core](adr/0001-renderer-neutral-core.md)
- [ADR-0005: Motion and presentation geometry](adr/0005-motion-and-presentation-geometry.md)
- [ADR-0006: Complete source-root lifecycle](adr/0006-complete-root-lifecycle.md)
- [ADR-0007: Pane sizing and explicit preferences](adr/0007-pane-sizing-and-explicit-preferences.md)
- [ADR-0008: Composable content and shared Grid tracks](adr/0008-composable-layout-and-shared-grid-tracks.md)
- [ADR-0009: v0.3.0 fearless architecture & zero-fork GPUI adapter](adr/0009-v030-architecture.md)
