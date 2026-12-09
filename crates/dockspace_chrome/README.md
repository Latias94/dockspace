# `dockspace_chrome` (`v0.3.0`)

Opt-in pure-math horizontal tab strip (`SolvedTabStrip`) and overflow popup menu (`SolvedPopupMenu`) geometry solver for [`dockspace`](../dockspace) (`#![forbid(unsafe_code)]`, Rust `1.88+`, Edition 2024).

## Highlights

- **Zero extra dependencies**: depends strictly on `dockspace`.
- **Deterministic tab strip geometry**: solves variable-width tab spans, clamped scroll offsets, clipped vs. unclipped text origins (`text_layout_bounds` / `text_bounds`), per-tab close buttons, `<` / `>` / `v` overflow controls, trailing group-drag space, hit-testing (`TabStripHit`), drag drop-slot resolution, and full `LayoutDirection::Rtl` mirroring.
- **Scrollable overflow popup menus**: `SolvedPopupMenu::solve_in_direction` clamps anchor-relative popups inside the surface plane with exact row clipping and scroll bounds.
- **Used in production**: powers [`egui_dockspace`](../egui_dockspace) and [`integration/ratatui-demo`](../../integration/ratatui-demo), while native-chrome toolkits such as [`gpui_kit_dockspace`](../gpui_kit_dockspace) skip it entirely and render native `gpui-component` `TabBar`s.

## License

Dual-licensed under MIT or Apache-2.0.
