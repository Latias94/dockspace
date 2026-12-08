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

## 2. Terminal `ratatui` Workbench (`dockspace` + `dockspace_chrome`)

Demonstrates integrating `dockspace v0.3.0` into a non-GPU character-cell UI framework using `dockspace_chrome::SolvedTabStrip` with `#![forbid(unsafe_code)]`:

```sh
# Interactive TUI
cargo run --manifest-path integration/ratatui-demo/Cargo.toml

# Headless TestBackend smoke check
cargo run --manifest-path integration/ratatui-demo/Cargo.toml -- --smoke
```
