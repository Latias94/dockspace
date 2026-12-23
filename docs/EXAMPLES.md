# Dockspace Examples (`v0.11.0`)

## 1. Official `gpui 0.3` Relay Workbench (`gpui_dockspace`)

Standalone `gpui 0.3` desktop workbench with vector iconography, 2x2 shared-track telemetry grid, nested `Compare Split` layout tab, collapsible Left & Bottom `EdgeDock`s, contained floating `Command palette`, Dark/Light themes with native OS titlebar sync, LTR/RTL mirroring, deferred `ClosePolicy::Confirm`, and native multi-window tear-off:

```sh
cargo run --manifest-path integration/gpui-demo/Cargo.toml
```

## 2. `gpui-kit 1.1` Desktop Workbench (`gpui_kit_dockspace`)

Demonstrates every core `dockspace v0.11.0` capability in a live native desktop application:
collapsible Left & Bottom `EdgeDock`s, `Central` anchor (`PreferCentral`), named nested `Layout` tab (`Compare Split`), 2x2 shared-track `Grid` with atomic 4-way center `Junction`, contained floating `Quick Palette` (move, 8-way resize, `Alt`-drag to redock, Pop-Out to OS window), 5-way `DropGuides`, `Shift`-to-float, Dark/Light `gpui-component` theme toggle, and LTR/RTL mirroring.

```sh
# Default gpui-pre backend (official gpui 0.3.0)
cargo run --manifest-path crates/gpui_kit_dockspace/Cargo.toml --example workbench --features gpui-pre,motion,serde,native-multiview

# gpui-fast backend
cargo run --manifest-path crates/gpui_kit_dockspace/Cargo.toml --example workbench --no-default-features --features gpui-fast,motion,serde,native-multiview
```

## 3. `egui` / `eframe` Desktop Workbench (`egui_dockspace`)

Runs directly on crates.io `egui 0.38` + `eframe 0.38`:
collapsible Left & Bottom `EdgeDock`s, `Central` anchor with dirty-buffer deferred `ClosePolicy::Confirm`, nested `Compare Split` layout tab, 2x2 `Telemetry` grid with atomic 4-way `Junction`, contained floating `Quick Palette`, `Shift` float polarity toggle, Schema v4 JSON save/restore, Dark/Light auto-adaptation with native titlebar sync, LTR/RTL mirroring, and programmatic OS Pop-Out windows via `show_viewport_immediate` (with automatic pop-out close cascade when the main window closes).

```sh
# Standard eframe 0.38 workbench
cargo run -p egui_dockspace --example eframe_workbench

# Optional flags: --theme dark|light, --exit-after-ms <ms>, --screenshot <path.png>
```

Want **live OS drag tear-off** in `eframe 0.38` too? Apply the optional ~85-line [`patches/eframe-0.38-viewport-handles.patch`](../patches/eframe-0.38-viewport-handles.patch) into a local directory without touching the workspace `Cargo.lock` (see [`integration/eframe-multiview-demo/README.md`](../integration/eframe-multiview-demo/README.md)):

```sh
python3 scripts/apply_eframe_patch.py --output /tmp/patched-eframe-0.38 --force
cargo run --manifest-path integration/eframe-multiview-demo/Cargo.toml \
  --config 'patch.crates-io.eframe.path="/tmp/patched-eframe-0.38"'
```

## 4. Terminal `ratatui` Workbench (`dockspace` + `dockspace_chrome` + `dockspace_host`)

Demonstrates integrating `dockspace v0.11.0` into a non-GPU character-cell UI framework using `dockspace_chrome::ChromeSurfaceState` + `dockspace_host::chrome_input::ChromeInputStateMachine` with `#![forbid(unsafe_code)]`:

```sh
# Interactive TUI
cargo run --manifest-path integration/ratatui-demo/Cargo.toml

# Headless TestBackend smoke check
cargo run --manifest-path integration/ratatui-demo/Cargo.toml -- --smoke
```
