# Dockspace Examples (`v0.3.0`)

## 1. Flagship `gpui-kit` Desktop Workbench

Demonstrates every core `dockspace v0.3.0` capability in a live native desktop application:
collapsible Left & Bottom `EdgeDock`s, `Central` anchor (`PreferCentral`), named nested `Layout` tab (`Compare Split`), 2x2 shared-track `Grid` with atomic 4-way center `Junction`, contained floating `Quick Palette` (move, 8-way resize, `Alt`-drag to redock, Pop-Out to OS window), 5-way `DropGuides`, `Shift`-to-float, Dark/Light `gpui-component` theme toggle, and LTR/RTL mirroring.

```sh
# Default gpui-pre backend
cargo run -p gpui_kit_dockspace --example workbench --features gpui-pre,motion,serde,native-multiview

# gpui-fast backend
cargo run -p gpui_kit_dockspace --example workbench --no-default-features --features gpui-fast,motion,serde,native-multiview
```

## 2. Official Zero-Fork `egui` / `eframe` Desktop Workbench (`egui_dockspace`)

Runs directly on official crates.io `egui 0.38` + `eframe 0.38` with **zero patches and zero forks**:
collapsible Left & Bottom `EdgeDock`s, `Central` anchor with dirty-buffer deferred `ClosePolicy::Confirm`, nested `Compare Split` layout tab, 2x2 `Telemetry` grid with atomic 4-way `Junction`, contained floating `Quick Palette`, `Shift` float polarity toggle, Schema v4 JSON save/restore, Dark/Light auto-adaptation, LTR/RTL mirroring, and programmatic OS Pop-Out windows via `show_viewport_immediate` (with automatic pop-out close cascade when the main window closes).

```sh
# Pure crates.io eframe 0.38 workbench (0 patches)
cargo run -p egui_dockspace --example eframe_workbench

# Optional flags: --theme dark|light, --exit-after-ms <ms>, --screenshot <path.png>
```

Want **live OS drag tear-off** in `eframe 0.38` too? Apply the optional ~85-line [`patches/eframe-0.38-viewport-handles.patch`](../patches/eframe-0.38-viewport-handles.patch) into a local directory without touching the workspace `Cargo.lock` (see [`integration/eframe-multiview-demo/README.md`](../integration/eframe-multiview-demo/README.md)):

```sh
python3 scripts/apply_eframe_patch.py --output /tmp/patched-eframe-0.38 --force
cargo run --manifest-path integration/eframe-multiview-demo/Cargo.toml \
  --config 'patch.crates-io.eframe.path="/tmp/patched-eframe-0.38"'
```

## 3. Terminal `ratatui` Workbench (`dockspace` + `dockspace_chrome`)

Demonstrates integrating `dockspace v0.3.0` into a non-GPU character-cell UI framework using `dockspace_chrome::SolvedTabStrip` with `#![forbid(unsafe_code)]`:

```sh
# Interactive TUI
cargo run --manifest-path integration/ratatui-demo/Cargo.toml

# Headless TestBackend smoke check
cargo run --manifest-path integration/ratatui-demo/Cargo.toml -- --smoke
```
