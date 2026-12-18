# `dockspace_chrome`

[![Crates.io](https://img.shields.io/crates/v/dockspace_chrome.svg)](https://crates.io/crates/dockspace_chrome)
[![docs.rs](https://docs.rs/dockspace_chrome/badge.svg)](https://docs.rs/dockspace_chrome)
[![License](https://img.shields.io/crates/l/dockspace_chrome.svg)](#license)

Opt-in pure-math horizontal tab strip (`SolvedTabStrip`) and overflow popup menu (`SolvedPopupMenu`) geometry solver for [`dockspace`](../dockspace) (`#![forbid(unsafe_code)]`, Rust `1.88+`, Edition 2024).

```toml
[dependencies]
dockspace_chrome = "0.7"
```

## Highlights

- **Zero extra dependencies**: depends strictly on `dockspace` (plus optional `serde` for `TabStripConfig` serialization).
- **Deterministic tab strip & header action geometry**: solves variable-width tab spans, leading/trailing `HeaderActionSlot`s (`solve_with_actions`, priority + input-order overflow), clamped scroll offsets, clipped vs. unclipped text origins (`text_layout_bounds` / `text_bounds`), per-tab close buttons, `<` / `>` / `v` overflow controls, trailing group-drag space, hit-testing (`TabStripHit`), three-state drop-hit blocking (`TabStripDropHit::{Gap, Blocked, Outside}`), and full per-ID `LayoutDirection::Rtl` mirroring.
- **Scrollable overflow popup menus**: `SolvedPopupMenu::solve_in_direction` clamps anchor-relative popups strictly inside non-zero-origin `popup_plane` rects with anti-occlusion flip/shrink and exact row clipping.
- **Used in production**: powers [`gpui_dockspace`](../gpui_dockspace), [`egui_dockspace`](../egui_dockspace), and [`integration/ratatui-demo`](../../integration/ratatui-demo), while native-chrome toolkits such as [`gpui_kit_dockspace`](../gpui_kit_dockspace) skip it entirely and render native `gpui-component` `TabBar`s.

## License

Dual-licensed under MIT or Apache-2.0.
