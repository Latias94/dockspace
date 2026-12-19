# `dockspace_chrome`

[![Crates.io](https://img.shields.io/crates/v/dockspace_chrome.svg)](https://crates.io/crates/dockspace_chrome)
[![docs.rs](https://docs.rs/dockspace_chrome/badge.svg)](https://docs.rs/dockspace_chrome)
[![License](https://img.shields.io/crates/l/dockspace_chrome.svg)](#license)

Opt-in pure-math horizontal tab strip (`SolvedTabStrip`) and overflow popup menu (`SolvedPopupMenu`) geometry solver for [`dockspace`](../dockspace) (`#![forbid(unsafe_code)]`, Rust `1.88+`, Edition 2024).

```toml
[dependencies]
dockspace_chrome = "0.10"
```

## Highlights

- **Zero extra dependencies**: depends strictly on `dockspace` (plus optional `serde` for `TabStripConfig` / `TabStripConfigPatch` serialization).
- **First-class per-tab & popup content slots**: `SolvedSlot { layout_bounds, visible_bounds }` and `SolvedContentSlots { leading, text, status, trailing }` keep unclipped layout origins stable during horizontal scrolling (zero icon drift), gate `close_bounds()` / `TabStripHit::TabClose` on center visibility (no invisible sliver clicks), separate close capability from dirty/status reservation via `TabMeasurement`, and mirror strictly across `LayoutDirection::Ltr` / `LayoutDirection::Rtl`.
- **Deterministic tab strips, headers, edge strips & popups**: `TabStripRequest`, bidirectional drop-gap projection (`drop_slot_at`, `gap_x`, `gap_bounds`, `edge_scroll_factor_clipped`), standalone `SolvedHeader` action bands, `SolvedEdgeStrip` collapsed drawers, reusable `solve_popup_placement` / `PopupMenuRequest` (`hit_test`, `ensure_row_visible`), and shared `reveal_scroll_offset`.
- **Used in production**: powers [`gpui_dockspace`](../gpui_dockspace), [`egui_dockspace`](../egui_dockspace), and [`integration/ratatui-demo`](../../integration/ratatui-demo), while native-chrome toolkits such as [`gpui_kit_dockspace`](../gpui_kit_dockspace) skip it entirely and render native `gpui-component` `TabBar`s.

## License

Dual-licensed under MIT or Apache-2.0.
