# Theming & Chrome Customization

Dockspace `0.11` provides a layered, lossless, adapter-native theming and customization model across all three official desktop adapters (`gpui_dockspace`, `gpui_kit_dockspace`, and `egui_dockspace`) while keeping `dockspace` core completely free of UI colors and renderer types (and providing optional renderer-agnostic color/seed helpers in `dockspace_chrome::{color, theme}` with zero GUI dependencies).

## Architecture Overview

```
Layer 1 · Palette Seeds        DockPalette / EguiDockPalette (13 semantic seed colors)
                                     │
                                     ▼  from_palette(...) / from_visuals(...) / from_kit_theme(...)
Layer 2 · Semantic Tokens      6 or 7 component groups (surfaces, tabs, splitters, drawers,
                               floating, overlays, [popups]) + DockChromeMetrics + Labels
                                     │
                                     ▼  apply_patch(&*Patch) / with_patch(&*Patch) / customize(|s| ...)
Layer 3 · Dynamic / Skin       Host-following closures (FollowKitWith / set_style_customizer)
                               or pluggable renderers (DockChromeSkin)
```

### Core Design Principles

1. **Zero dead tokens**: Every public token field is visibly read by its adapter. `gpui_dockspace` and `egui_dockspace` expose all **7 semantic groups** (`surfaces`, `tabs`, `splitters`, `drawers`, `floating`, `overlays`, `popups`) because they paint every piece of chrome themselves. `gpui_kit_dockspace` exposes **6 semantic groups** (omitting `popups` and native `Tab` fill/border/shape tokens that `gpui-component` owns via global `Theme` and `TabVariant`).
2. **Lossless customization & hot-swap**: Modifying colors or labels never resets active drag/resize gestures or open menus. Geometry changes (`metrics`) sanitize non-finite, negative, or extreme inputs before layout (`ResolvedMetrics`) and safely cancel or revalidate active pointer interactions so clicks never mis-target shifted controls.
3. **Optional format-agnostic `serde` (`feature = "serde"`)**: Full snapshots (`*Style`, `*Theme`, `*Metrics`, `*Labels`, `*Palette`) and typed sparse patches (`*StylePatch`, `*ThemePatch`, `*MetricsPatch`, `*LabelsPatch`) derive `Serialize`/`Deserialize` without locking consumers to a single file format (JSON, TOML, RON, YAML, etc.).
   - **Full snapshots** use `#[serde(default)]` for forward-compatible loading of partial or newer configs.
   - **Sparse patches** use `#[serde(default, deny_unknown_fields)]` with `skip_serializing_if` on every field and nested group so an empty default patch serializes to `{}` and typos fail atomically before mutating state.
4. **Transparent canvas & bare-pane focus**: Setting `surfaces.backdrop` and `surfaces.empty_central` / `surfaces.pane` alpha to `0` skips opaque fills so 3D viewports or custom canvases show straight through without double-compositing. Setting `labels.empty_central` or `labels.empty_surface` to `""` suppresses default prompts. Bare panes (including inside nested `TabKey::Layout` tabs) receive `show_headerless_focus_border` (default `true`) while docked tab containers keep `show_docked_focus_border` opt-in (default `false`).

---

## Adapter Comparison

| Capability | `gpui_dockspace` | `gpui_kit_dockspace` | `egui_dockspace` |
| --- | --- | --- | --- |
| Palette seed | `DockPalette` | `DockPalette` | `EguiDockPalette` |
| Semantic token groups | 7 (`surfaces`, `tabs`, `splitters`, `drawers`, `floating`, `overlays`, `popups`) | 6 (omits `popups`; native `Tab`/`PopupMenu` follow `gpui-component` `Theme`) | 7 (`surfaces`, `tabs`, `splitters`, `drawers`, `floating`, `overlays`, `popups`) |
| Complete style container | `DockStyle` (`theme`, `metrics`, `labels`) | `DockStyle` (`theme`, `metrics`, `labels`) | `EguiDockStyle` (`theme`, `metrics`, `labels`) |
| Typed sparse patch | `DockStylePatch` | `DockStylePatch` | `EguiDockStylePatch` |
| Built-in presets | `DockStyle::dark()` / `light()` | `DockStyle::dark()` / `light()` / `from_kit_theme(&Theme)` | `EguiDockStyle::dark()` / `light()` / `from_visuals(&Visuals)` |
| Dynamic host tracking | `ws.set_style(...)` / `ws.customize_style(...)` | `DockThemeSource::{FollowKit, FollowKitWith, Fixed}` | `FollowVisuals` (default) / `set_style_customizer(...)` / `set_style(...)` |
| Tab indicator controls | `Top` / `Bottom` / `None`; `ActiveTab` / `TabBar`; thickness, inset, unfocused toggle | `Top` / `Bottom` / `None`; `ActiveTab` / `TabBar`; thickness, inset, unfocused toggle (respects native `Underline` bottom bar) | `Top` / `Bottom` / `None`; `ActiveTab` / `TabBar`; thickness, inset, unfocused toggle |
| Tab shapes / variants | `TabShape::{Flat, TopRounded, Pill}` | Native `TabVariant::{Tab, Outline, Pill, Segmented, Underline, Folder}` | `TabShape::{Flat, TopRounded, Pill}` |
| Structural skin hook | `DockChromeSkin` (`DefaultGpuiDockSkin`) | `DockChromeSkin` (`GpuiKitDockSkin`) | `EguiDockStyle` + `PaneViewer` hooks (`tab_bar_trailing`, `empty_central_ui`, etc.) |

---

## Quick Recipes

### 1. Rebrand via Palette Seeds (13 Colors → Full Theme)

```rust,ignore
// gpui_dockspace
use gpui_dockspace::{DockPalette, DockStyle};

let mut palette = DockPalette::dark();
palette.accent = gpui::rgb(0x10_b9_81).into(); // emerald brand accent
palette.chrome = gpui::rgb(0x13_16_1d).into();
let style = DockStyle::from_palette(palette);
ws.set_style(style, cx);
```

### 2. Fine-Tune Individual Tokens & Metrics Inline

```rust,ignore
// egui_dockspace (dynamically tracks Dark/Light host Visuals changes)
use egui::Color32;
use egui_dockspace::{TabIndicatorPlacement, TabIndicatorScope, TabShape};

workspace.set_style_customizer(|visuals, style| {
    style.theme.tabs.active_indicator = if visuals.dark_mode {
        Color32::from_rgb(0x38, 0xbd, 0xf8)
    } else {
        Color32::from_rgb(0x02, 0x84, 0xc7)
    };
    style.theme.splitters.idle = style.theme.surfaces.border.gamma_multiply(0.75);
    style.metrics.tab_indicator_placement = TabIndicatorPlacement::Bottom;
    style.metrics.tab_indicator_scope = TabIndicatorScope::ActiveTab;
    style.metrics.tab_indicator_thickness = 2.0;
    style.metrics.tab_shape = TabShape::Pill;
});
```

### 3. Follow `gpui-component` Host Theme + Brand Overrides

```rust,ignore
// gpui_kit_dockspace
use gpui_kit::component::tab::TabVariant;
use gpui_kit_dockspace::{
    DockChromeMetrics, GpuiKitDockSkin, TabIndicatorPlacement, TabIndicatorScope,
};

let skin = GpuiKitDockSkin::default()
    .with_tab_variant(TabVariant::Underline)
    .with_theme_customizer(|host, theme| {
        theme.tabs.active_indicator = host.primary;
        theme.splitters.hover = host.primary.opacity(0.8);
    })
    .customize_metrics(|m: &mut DockChromeMetrics| {
        m.tab_indicator_placement = TabIndicatorPlacement::Top;
        m.tab_indicator_scope = TabIndicatorScope::ActiveTab;
        m.show_unfocused_tab_indicator = true;
    });
workspace.update(cx, |ws, cx| ws.set_skin(skin, cx));
```

For a fixed standalone theme independent of the host (`DockThemeSource::Fixed`), use `.with_style(DockStyle::dark())` or `.with_theme(DockTheme::dark())`; all dock-owned buttons (floating titlebars, drawer controls, tab-bar actions, and tab close buttons) render with explicit foreground and hover fills derived from the resolved style.

### 4. Apply Validated User Config Patches (`feature = "serde"`)

```rust,ignore
// Works identically across JSON, TOML, RON, etc.
let patch: DockStylePatch = serde_json::from_str(r##"{
    "theme": {
        "tabs": {
            "active_indicator": "#22d3ee",
            "inactive_ink": "#8b949e"
        }
    },
    "metrics": {
        "tab_indicator_thickness": 2.0,
        "tab_bar_height": 34.0
    },
    "labels": {
        "tab_list": "All Open Tabs"
    }
}"##)?;

let style = DockStyle::dark().with_patch(&patch);
```

---

## Serde Wire Formats (`feature = "serde"`)

- **GPUI adapters (`gpui_dockspace` & `gpui_kit_dockspace`)**:
  - `Hsla` serializes losslessly as `[h, s, l, a]` (`[f32; 4]`) so non-8-bit `Hsla` values round-trip bit-for-bit identically.
  - Deserialization accepts **both** `[h, s, l, a]` arrays and CSS hex strings (`"#rgb"`, `"#rgba"`, `"#rrggbb"`, `"#rrggbbaa"`).
  - In `gpui_kit_dockspace`, nullable inherited metrics (`card_radius`, `island_radius`, `floating_radius`, `shadows_enabled`) distinguish omitted (`None`, keep current) from explicit `null` (`Some(None)`, inherit from `gpui-component` `Theme`), and `tab_max_width` uses `TabMaxWidthPatch::{Unlimited, Pixels(f32)}`.
- **`egui_dockspace`**:
  - Standard sRGB `Color32` serializes as CSS hex (`"#rrggbb"` / `"#rrggbbaa"`), while additive premultiplied `Color32` values (`max(r, g, b) > a`) serialize losslessly as `{"premultiplied": [r, g, b, a]}`. Deserialization accepts both forms plus short `#rgb` / `#rgba`.
  - `CornerRadius` serializes as a scalar `u8` when all four corners match (`6`) or `{"nw": 4, "ne": 4, "sw": 0, "se": 0}` when asymmetric. Deserialization accepts both.
  - `EguiDockMetrics::tab_strip` uses `egui_dockspace`'s adapter defaults (`76 / 210 / 22`) for omitted fields in both full `EguiDockStyle` and sparse `EguiDockStylePatch` payloads.
- **Cross-adapter label aliases**: Common label keys accept aliases across all three adapters (`tab_list` / `list_tabs` / `show_all_tabs`; `zoom` / `maximize_panel` / `zoom_container`; `unzoom` / `restore_layout` / `restore_container`).

---

## Metric Sanitization & Geometry Guarantees

Before layout solving, each adapter normalizes metrics into `ResolvedMetrics`:

- `tab_bar_height` and `floating_title_height`: non-finite (`NaN`, `±Inf`) and negative (`< 0.0`) values fall back to the adapter default; explicit `0.0` is preserved (enabling headerless floating frames); finite values are capped at `96.0` logical points so default floating frames always retain positive content height.
- `dockspace` core shares the same effective floating title-bar height across layout solving, `FloatingMove` / `FloatingResize` clamping, `set_floating_bounds`, and `rebase_floating_bounds`.
- `tab_strip` dimensions clamp to finite non-negative bounds with `max_tab_width >= min_tab_width`, and `dragging_opacity` clamps to `0.0..=1.0`.
- Radii clamp per container to half the container's shortest side so rounded borders never invert on narrow panes.

---

## Guidance for Custom Adapters

If you are building a custom adapter directly on `dockspace` + `dockspace_chrome` (for example a WGPU, Vello, or custom GPUI host):

1. Keep `dockspace` core color-free; reuse `dockspace_chrome::{color, theme}` (`Srgba8`, WCAG ink helpers, `TabIndicatorPlacement`/`TabIndicatorScope`/`TabShape`, numeric sanitizers, and `PaletteSeeds` -> `SemanticThemeTokens`) or define your own thin `Palette -> Semantic Tokens -> Metrics/Labels -> Sparse Patch` layer in your adapter crate.
2. Separate `tabs.active_ink`, `tabs.unfocused_active_ink`, and `tabs.inactive_ink`, and separate `splitters.idle` from `tabs.bar_bg` and `surfaces.border` so inactive tabs and split dividers remain legible at low contrast.
3. Gate focus accents (`active_indicator`, `focused_border`, `focus_ring`) on **both** logical container focus and OS window activation so multi-window setups never highlight two windows at once.
4. Clip bare-pane backgrounds and focus borders to `pane.clip_bounds ∩ parent_clip` while placing them at `pane.layout_bounds` so `PaneOverflowPolicy::Clip` never paints decoration over adjacent containers.
5. When dynamic styles alter geometry on a pointer-press frame, resolve the press recipient against the previously presented layout before discarding cached geometry.
