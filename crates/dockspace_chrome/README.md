# `dockspace_chrome`

[![Crates.io](https://img.shields.io/crates/v/dockspace_chrome.svg)](https://crates.io/crates/dockspace_chrome)
[![docs.rs](https://docs.rs/dockspace_chrome/badge.svg)](https://docs.rs/dockspace_chrome)
[![License](https://img.shields.io/crates/l/dockspace_chrome.svg)](#license)

Opt-in pure-math horizontal tab strip (`SolvedTabStrip`) and overflow popup menu (`SolvedPopupMenu`) geometry solver for [`dockspace`](../dockspace) (`#![forbid(unsafe_code)]`, Rust `1.88+`, Edition 2024).

```toml
[dependencies]
dockspace_chrome = "0.11"
```

## Highlights

- **Zero extra dependencies**: depends strictly on `dockspace` (plus optional `serde` for `TabStripConfig` / `TabStripConfigPatch` serialization).
- **First-class per-tab & popup content slots**: `SolvedSlot { layout_bounds, visible_bounds }` and `SolvedContentSlots { leading, text, status, trailing }` keep unclipped layout origins stable during horizontal scrolling (zero icon drift), gate `close_bounds()` / `TabStripHit::TabClose` on center visibility (no invisible sliver clicks), separate close capability from dirty/status reservation via `TabMeasurement`, and mirror strictly across `LayoutDirection::Ltr` / `LayoutDirection::Rtl`.
- **Deterministic tab strips, headers, edge strips & popups**: `TabStripRequest`, bidirectional drop-gap projection (`drop_slot_at`, `gap_x`, `gap_bounds`, `edge_scroll_factor_clipped`), standalone `SolvedHeader` action bands, `SolvedEdgeStrip` collapsed drawers, reusable `solve_popup_placement` / `PopupMenuRequest` (`hit_test`, `ensure_row_visible`), and shared `reveal_scroll_offset`.
- **Retained measurements** let a host call `TabStripRequest::measure` once and `MeasuredTabStrip::reproject_into` after a scroll, reveal, direction change or resize. Rebuild measurements when membership, selection or intrinsic content changes.
- **Native tab widgets** can supply `NativeTabStripInput` with the full member count, visible ordinals and mounted slot rectangles. After `AutoScrollStep::needs_slot_resample`, wait for fresh widget geometry before resolving drops.
- **Visual craft, theming, accessibility & localization helpers**: `expand_hit_bounds_in_band` / `expand_hit_bounds_in_band_into` (plus `SolvedHeader::action_hit_bounds` and `SolvedTabItem::close_hit_bounds`) for disjoint midpoint-split click targets, `concentric_inner_radius`, `color` (`Srgba8`, strict `parse_css_hex`, WCAG sRGB luminance & ink contrast), `theme` (`TabIndicatorPlacement`, `TabIndicatorScope`, `TabShape`, numeric sanitizers, `TabStripConfig::sanitized`, `PaletteSeeds` -> `SemanticThemeTokens`), zero-allocation intrusive-arena `a11y::A11yTree`, pinned tab sizing/suppression, and localizable `DockLabels`.
- **Surface hit testing** uses `ChromeSurfaceState` for modal, popup, floating, island, docked and main targets. Clear and register action rectangles each frame. Prune node caches with `|node| dockspace.has_tabs(node)` so temporarily hidden nodes retain scroll positions.

## Clipped drops

`classify_drop_clipped` reports `Outside`, `Blocked` or a gap without needing model IDs. For a model-ready slot, use `drop_slot_at_clipped` with the surface and node, or bind them once with `with_drop_target` and call `drop_hit_at_clipped`. An unbound strip cannot produce a `TabDropSlot`. Strips installed or projected by `ChromeSurfaceState` are bound automatically.

## License

Dual-licensed under MIT or Apache-2.0.
