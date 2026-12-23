//! Theme seeds, semantic tokens, sizing and localized labels for dock workspaces.

use dockspace_chrome::{TabStripConfig, composite_srgb_over, prefer_dark_ink_on_srgb};
use egui::{Color32, CornerRadius, Stroke, Visuals};

#[cfg(feature = "serde")]
mod wire;

macro_rules! fields {
    ($(#[$attr:meta])* $name:ident, $patch:ident { $( $field:ident $(($($alias:literal),+))?: $ty:ty $(=> $adapter:literal, $optional:literal)? , )* } ) => {
        $(#[$attr])*
        #[derive(Clone, Debug, PartialEq)]
        #[non_exhaustive]
#[cfg_attr(feature="serde", derive(serde::Serialize, serde::Deserialize), serde(default))]
        pub struct $name {
            $(#[doc = stringify!($field)]
            $($(#[cfg_attr(feature = "serde", serde(alias = $alias))])+)?
            $(#[cfg_attr(feature="serde", serde(with=$adapter))])?
            pub $field: $ty,)*
        }

        #[doc = concat!("Sparse overrides for [`", stringify!($name), "`].")]
        #[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
#[cfg_attr(feature="serde", derive(serde::Serialize, serde::Deserialize), serde(default, deny_unknown_fields))]
        pub struct $patch {
            $(#[doc = concat!("Overrides ", stringify!($field), ".")]
            $($(#[cfg_attr(feature = "serde", serde(alias = $alias))])+)?
            #[cfg_attr(feature="serde", serde(skip_serializing_if="Option::is_none"))]
            $(#[cfg_attr(feature="serde", serde(with=$optional))])?
            pub $field: Option<$ty>,)*
        }

        impl $name {
            /// Replaces only the fields supplied by the patch.
            pub fn apply_patch(&mut self, patch: &$patch) {
                $(if let Some(value) = &patch.$field { self.$field.clone_from(value); })*
            }
        }
    };
}

macro_rules! tokens {
    ($name:ident, $patch:ident, $palette:ident { $( $field:ident: $color:expr, )* } $(opacity: $opacity:ident = $factor:expr)?) => {
        fields! {
            #[doc = concat!("Semantic colors for ", stringify!($name), ".")]
            $name, $patch {
                $($field: Color32 => "wire::color", "wire::color::optional",)*
                $($opacity: f32,)?
            }
        }
        impl $name {
            fn from_palette($palette: EguiDockPalette) -> Self {
                Self { $($field: $color,)* $($opacity: $factor,)? }
            }
        }
        impl Default for $name {
            fn default() -> Self { Self::from_palette(EguiDockPalette::default()) }
        }
    };
}

macro_rules! composite {
    ( $(#[$attr:meta])* $name:ident, $patch:ident { $($field:ident: $ty:ident, $subpatch:ident;)* } ) => {
        $(#[$attr])*
        #[derive(Clone, Debug, Default, PartialEq)]
        #[non_exhaustive]
#[cfg_attr(feature="serde", derive(serde::Serialize, serde::Deserialize), serde(default))]
        pub struct $name {
            $(#[doc = concat!("See [`", stringify!($ty), "`].")]
            pub $field: $ty,)*
        }

        #[doc = concat!("Sparse overrides for [`", stringify!($name), "`].")]
        #[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
#[cfg_attr(feature="serde", derive(serde::Serialize, serde::Deserialize), serde(default, deny_unknown_fields))]
        pub struct $patch {
            $(#[doc = concat!("Overrides ", stringify!($field), ".")]
            #[cfg_attr(feature="serde", serde(skip_serializing_if="Option::is_none"))]
            pub $field: Option<$subpatch>,)*
        }
        impl $name {
            /// Applies all supplied groups without converting untouched values.
            pub fn apply_patch(&mut self, patch: &$patch) {
                $(if let Some(group) = &patch.$field { self.$field.apply_patch(group); })*
            }
        }
    };
}

mod metrics;
pub use metrics::*;

/// Seed colors from which all component tokens are derived.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(default)
)]
pub struct EguiDockPalette {
    /// backdrop color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub backdrop: Color32,
    /// surface color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub surface: Color32,
    /// chrome color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub chrome: Color32,
    /// elevated color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub elevated: Color32,
    /// selected color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub selected: Color32,
    /// hover color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub hover: Color32,
    /// text color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub text: Color32,
    /// muted color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub muted: Color32,
    /// border color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub border: Color32,
    /// accent color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub accent: Color32,
    /// on accent color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub on_accent: Color32,
    /// warning color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub warning: Color32,
    /// danger color.
    #[cfg_attr(feature = "serde", serde(with = "wire::color"))]
    pub danger: Color32,
}

impl EguiDockPalette {
    /// Default dark palette.
    pub fn dark() -> Self {
        Self::from_visuals(&Visuals::dark())
    }
    /// Default light palette.
    pub fn light() -> Self {
        Self::from_visuals(&Visuals::light())
    }
    /// Uses the host mode and selection tint.
    #[must_use]
    pub fn from_visuals(visuals: &Visuals) -> Self {
        let selection = visuals.selection.bg_fill;
        let [red, green, blue, _] = if selection == Color32::TRANSPARENT {
            let defaults = if visuals.dark_mode {
                Visuals::dark()
            } else {
                Visuals::light()
            };
            defaults.selection.bg_fill.to_srgba_unmultiplied()
        } else {
            selection.to_srgba_unmultiplied()
        };
        let selection = Color32::from_rgb(red, green, blue);
        let accent = if visuals.dark_mode {
            selection.lerp_to_gamma(Color32::WHITE, 0.32)
        } else {
            selection.lerp_to_gamma(Color32::BLACK, 0.42)
        };

        let rgb = |dark: [u8; 3], light| {
            let [red, green, blue] = if visuals.dark_mode { dark } else { light };
            Color32::from_rgb(red, green, blue)
        };
        let surface = rgb([24, 27, 34], [250, 251, 253]);
        let [bg_r, bg_g, bg_b, _] = surface.to_srgba_unmultiplied();
        let [fg_r, fg_g, fg_b, _] = accent.to_srgba_unmultiplied();
        let [r, g, b] = composite_srgb_over([fg_r, fg_g, fg_b, GUIDE_ALPHA], [bg_r, bg_g, bg_b]);
        // Choose the larger WCAG contrast ratio against the composited guide.
        let on_accent = if prefer_dark_ink_on_srgb(r, g, b) {
            Color32::BLACK
        } else {
            Color32::WHITE
        };
        Self {
            backdrop: rgb([18, 20, 26], [232, 236, 243]),
            surface,
            chrome: rgb([20, 23, 30], [238, 241, 247]),
            elevated: rgb([34, 38, 49], [233, 237, 245]),
            selected: rgb([31, 35, 45], [255, 255, 255]),
            hover: rgb([36, 41, 52], [226, 232, 242]),
            text: rgb([235, 239, 248], [24, 30, 42]),
            muted: rgb([154, 163, 180], [95, 105, 124]),
            border: rgb([44, 49, 62], [206, 213, 226]),
            accent,
            on_accent,
            warning: rgb([248, 184, 81], [170, 98, 23]),
            danger: visuals.error_fg_color,
        }
    }
    /// Whether the pane background is dark.
    pub fn is_dark(self) -> bool {
        is_dark(self.surface)
    }
}
impl Default for EguiDockPalette {
    fn default() -> Self {
        Self::dark()
    }
}
fn is_dark(color: Color32) -> bool {
    let [red, green, blue, _] = color.to_srgba_unmultiplied();
    299 * u32::from(red) + 587 * u32::from(green) + 114 * u32::from(blue) < 128_000
}
const GUIDE_ALPHA: u8 = 230;

fn translucent(color: Color32, alpha: u8) -> Color32 {
    let [red, green, blue, _] = color.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(red, green, blue, alpha)
}

tokens!(
    EguiSurfaceTokens,
    EguiSurfaceTokensPatch,
    palette {
        backdrop: palette.backdrop,
        pane: palette.surface,
        card: palette.surface,
        empty_central: palette.backdrop,
        empty_surface: palette.backdrop,
        empty_hint_ink: palette.muted,
        border: palette.border,
        focused_border: palette.accent,
        focus_ring: palette.accent,
    }
);

tokens!(EguiTabBarTokens, EguiTabBarTokensPatch, palette {
    bar_bg: palette.chrome,
    bar_border: palette.border,
    divider: palette.border,
    active_bg: palette.selected,
    active_ink: palette.text,
    active_border: palette.border,
    active_indicator: palette.accent,
    unfocused_active_bg: palette.chrome.lerp_to_gamma(palette.selected, 0.55),
    unfocused_active_ink: palette.muted.lerp_to_gamma(palette.text, 0.36),
    unfocused_active_border: palette.border,
    unfocused_indicator: palette.accent.gamma_multiply(0.42),
    inactive_bg: Color32::TRANSPARENT,
    inactive_ink: palette.muted,
    hover_bg: palette.hover,
    hover_ink: palette.text,
    dirty_dot: palette.warning,
    close_ink: palette.muted,
    close_hover_bg: palette.hover,
    close_hover_ink: palette.text,
    control_ink: palette.muted,
    control_disabled_ink: palette.muted.gamma_multiply(0.5),
    control_hover_bg: palette.hover,
} opacity: dragging_opacity = 0.42);

tokens!(
    EguiSplitterTokens,
    EguiSplitterTokensPatch,
    palette {
        idle: palette.border,
        hover: palette.accent,
        active: palette.accent,
        junction_hover: palette.accent,
        junction_active: palette.accent,
    }
);

tokens!(
    EguiDrawerTokens,
    EguiDrawerTokensPatch,
    palette {
        strip_bg: palette.chrome,
        strip_hover_bg: palette.hover,
        strip_border: palette.border,
        strip_ink: palette.muted,
        strip_icon_ink: palette.text,
        strip_badge_bg: palette.selected,
        strip_badge_ink: palette.muted,
        island_bg: palette.surface,
        island_border: palette.border,
        mode_pill_bg: palette.chrome,
        mode_pill_border: palette.border,
    }
);

tokens!(
    EguiFloatingTokens,
    EguiFloatingTokensPatch,
    palette {
        bg: palette.surface,
        title_bg_frontmost: palette.elevated,
        title_ink_frontmost: palette.text,
        title_bg_inactive: palette.elevated.lerp_to_gamma(palette.chrome, 0.48),
        title_ink_inactive: palette.muted,
        title_border: palette.border,
        border_frontmost: palette.accent,
        border_inactive: palette.border,
        shadow: Color32::from_black_alpha(if palette.is_dark() { 110 } else { 42 }),
    }
);

tokens!(
    EguiOverlayTokens,
    EguiOverlayTokensPatch,
    palette {
        drop_preview_fill: translucent(palette.accent, if palette.is_dark() { 58 } else { 44 }),
        drop_preview_border: palette.accent,
        floating_preview_fill: translucent(
            palette
                .surface
                .lerp_to_gamma(palette.accent, if palette.is_dark() { 0.17 } else { 0.11 }),
            if palette.is_dark() { 180 } else { 195 }
        ),
        floating_preview_title_bg: palette.elevated.gamma_multiply(0.94),
        floating_preview_title_ink: palette.text,
        floating_preview_border: palette.accent,
        floating_preview_badge_bg: translucent(palette.accent, 58),
        floating_preview_badge_ink: palette.text,
        tab_caret: palette.accent,
        tab_header_wash: palette.accent.gamma_multiply(0.085),
        tab_dwell_bar: palette.accent,
        compass_plate_bg: translucent(palette.chrome, 200),
        compass_plate_border: palette.border,
        guide_bg: translucent(palette.elevated, 230),
        guide_ink: palette.accent,
        guide_border: palette.border,
        guide_active_bg: translucent(palette.accent, GUIDE_ALPHA),
        guide_active_ink: palette.on_accent,
        guide_active_border: palette.on_accent,
        guide_outer_bg: palette.elevated,
        guide_outer_border: palette.border,
        drag_pill_bg: palette.selected,
        drag_pill_ink: palette.text,
        drag_pill_border: palette.accent,
        rejected_bg: palette.selected,
        rejected_ink: palette.text,
        rejected_border: palette.danger,
    }
);

tokens!(
    EguiPopupTokens,
    EguiPopupTokensPatch,
    palette {
        bg: palette.selected,
        border: palette.border,
        item_ink: palette.text,
        item_hover_bg: palette.hover,
        item_selected_bg: palette.chrome,
        separator: palette.border,
    }
);

composite! {
    /// Semantic colors for all dock chrome.
    EguiDockTheme, EguiDockThemePatch {
        surfaces: EguiSurfaceTokens, EguiSurfaceTokensPatch;
        tabs: EguiTabBarTokens, EguiTabBarTokensPatch;
        splitters: EguiSplitterTokens, EguiSplitterTokensPatch;
        drawers: EguiDrawerTokens, EguiDrawerTokensPatch;
        floating: EguiFloatingTokens, EguiFloatingTokensPatch;
        overlays: EguiOverlayTokens, EguiOverlayTokensPatch;
        popups: EguiPopupTokens, EguiPopupTokensPatch;
    }
}

composite! {
    /// Complete workspace style in logical egui points.
    EguiDockStyle, EguiDockStylePatch {
        theme: EguiDockTheme, EguiDockThemePatch;
        metrics: EguiDockMetrics, EguiDockMetricsPatch;
        labels: EguiDockLabels, EguiDockLabelsPatch;
    }
}

impl EguiDockTheme {
    /// Default dark chrome.
    pub fn dark() -> Self {
        Self::from_palette(EguiDockPalette::dark())
    }
    /// Default light chrome.
    pub fn light() -> Self {
        Self::from_palette(EguiDockPalette::light())
    }
    /// Derives chrome from the current host visuals.
    pub fn from_visuals(visuals: &Visuals) -> Self {
        Self::from_palette(EguiDockPalette::from_visuals(visuals))
    }
    /// Expands the palette into component tokens.
    pub fn from_palette(palette: EguiDockPalette) -> Self {
        Self {
            surfaces: EguiSurfaceTokens::from_palette(palette),
            tabs: EguiTabBarTokens::from_palette(palette),
            splitters: EguiSplitterTokens::from_palette(palette),
            drawers: EguiDrawerTokens::from_palette(palette),
            floating: EguiFloatingTokens::from_palette(palette),
            overlays: EguiOverlayTokens::from_palette(palette),
            popups: EguiPopupTokens::from_palette(palette),
        }
    }
    /// Edits this value inline.
    #[must_use]
    pub fn customize(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
    /// Whether the pane background is dark.
    pub fn is_dark(&self) -> bool {
        is_dark(self.surfaces.pane)
    }
    /// Applies a patch inline.
    #[must_use]
    pub fn with_patch(mut self, patch: &EguiDockThemePatch) -> Self {
        self.apply_patch(patch);
        self
    }
}

impl EguiDockStyle {
    /// Default dark chrome.
    pub fn dark() -> Self {
        Self::from_palette(EguiDockPalette::dark())
    }
    /// Default light chrome.
    pub fn light() -> Self {
        Self::from_palette(EguiDockPalette::light())
    }
    /// Derives chrome from the current host visuals.
    pub fn from_visuals(visuals: &Visuals) -> Self {
        Self::from_palette(EguiDockPalette::from_visuals(visuals))
    }
    /// Expands the palette into component tokens.
    pub fn from_palette(palette: EguiDockPalette) -> Self {
        Self {
            theme: EguiDockTheme::from_palette(palette),
            metrics: EguiDockMetrics::default(),
            labels: EguiDockLabels::default(),
        }
    }
    /// Edits this value inline.
    #[must_use]
    pub fn customize(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
    /// Applies a patch inline.
    #[must_use]
    pub fn with_patch(mut self, patch: &EguiDockStylePatch) -> Self {
        self.apply_patch(patch);
        self
    }
    /// Standard pane border.
    pub fn border_stroke(&self) -> Stroke {
        Stroke::new(self.metrics.border_width, self.theme.surfaces.border)
    }
}

macro_rules! labels {
    ($($field:ident $(($($alias:literal),+))?: $text:literal,)*) => {
        fields! {
            /// Localized chrome strings. Empty hints suppress the default text.
            #[derive(Eq)]
            EguiDockLabels, EguiDockLabelsPatch {
                $($field $(($($alias),+))?: String,)*
            }
        }
        impl Default for EguiDockLabels {
            fn default() -> Self { Self { $($field: $text.to_owned(),)* } }
        }
    };
}
labels! {
    empty_central: "Central Area — drag a tab here",
    empty_surface: "Drag a panel here to dock",
    provisional_footer: "Release to pop out or hover any window to dock",
    window_title: "Window {id}",
    floating_title: "Floating #{id}",
    floating_panel: "Floating Panel",
    layout: "Layout",
    tab_group: "Tab Group",
    dragging_out: "Dragging out...",
    dock_to_edge: "Dock to Edge",
    float_as_island: "Float as Island",
    expand_drawer: "Expand drawer",
    collapse_drawer: "Collapse drawer",
    temporarily_collapsed: "Temporarily collapsed while window is narrow",
    previous_tabs: "Scroll to previous tabs",
    next_tabs: "Scroll to next tabs",
    show_all_tabs("tab_list", "list_tabs"): "Show all tabs",
    dock_window: "Dock window back into main workspace",
    float_active_tab: "Float active tab in window",
    pop_out_active_tab: "Pop out active tab to OS window",
    restore_container("unzoom", "restore_layout"): "Restore container",
    zoom_container("maximize_panel"): "Zoom container",
    panel_actions: "Panel actions",
    split_right: "Split Right",
    split_down: "Split Down",
    restore: "Restore",
    zoom: "Zoom",
    float_in_window: "Float in Window",
    pop_out_window: "Pop Out to OS Window",
    dock_back: "Dock Back",
    close: "Close",
    close_tab: "Close {label}",
    close_others: "Close Other Tabs",
    close_right: "Close Tabs to the Right",
    close_all: "Close All Tabs",
    no_actions: "No panel actions available",
    dock_back_tooltip: "Dock back into main workspace",
    pop_out_tooltip: "Pop out to OS window",
    close_floating: "Close floating window",
    close_window: "Close window",
    hold_shift_dock: "Hold Shift to dock",
    release_shift_dock: "Release Shift to dock",
    tear_off: "Tear off to a new window",
    floating_hint: "Floating · {hint}",
    move_to_dock: "Floating · Move onto a dock target to dock",
    release_shift_float: "Release Shift to float",
    shift_float: "Shift: Float",
    docking: "Docking",
    drag_hint: "{title} · {hint}",
    outside_workspace: "Outside workspace",
    foreign_window: "Over another window",
    cannot_float: "Cannot float · {hint}",
    drop_rejected: "Drop rejected by policy",
    float: "Float",
}

#[cfg(test)]
#[test]
fn active_guide_ink_contrasts_with_host_selection() {
    let mut visuals = Visuals::dark();
    visuals.selection.bg_fill = Color32::WHITE;
    let theme = EguiDockTheme::from_visuals(&visuals);
    assert_eq!(theme.overlays.guide_active_ink, Color32::BLACK);
    visuals.selection.bg_fill = Color32::BLACK;
    assert_eq!(
        EguiDockPalette::from_visuals(&visuals).on_accent,
        Color32::WHITE
    );
}
