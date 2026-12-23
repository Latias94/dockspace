//! Palette derivation and typed overrides for the dock-owned parts of the chrome.

use dockspace_chrome::color::{Srgba8, is_dark_hsla, prefer_dark_ink_over};
use dockspace_chrome::concentric_inner_radius;
use dockspace_chrome::theme::{sanitize_bounded_f32, sanitize_non_negative_or_default_f32};
pub use dockspace_chrome::{TabIndicatorPlacement, TabIndicatorScope};
use dockspace_host::drag::DragHintKind;
use gpui::{App, Hsla, Pixels, SharedString, px};
use gpui_kit::component::{Theme, button::ButtonCustomVariant, tab::TabVariant};
use std::cell::Cell;
use std::sync::Arc;

#[cfg(feature = "serde")]
mod color {
    use gpui::Hsla;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Color {
        Channels([f32; 4]),
        Css(Hsla),
    }

    impl Color {
        fn resolve(self) -> Hsla {
            match self {
                Self::Channels([h, s, l, a]) => Hsla { h, s, l, a },
                Self::Css(value) => value,
            }
        }
    }

    fn channels(value: Hsla) -> [f32; 4] {
        [value.h, value.s, value.l, value.a]
    }

    pub fn serialize<S: Serializer>(value: &Hsla, serializer: S) -> Result<S::Ok, S::Error> {
        channels(*value).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Hsla, D::Error> {
        Color::deserialize(deserializer).map(Color::resolve)
    }

    #[allow(
        clippy::ref_option,
        reason = "serde passes a reference to the entire field"
    )]
    pub fn serialize_option<S: Serializer>(
        value: &Option<Hsla>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.map(channels).serialize(serializer)
    }

    pub fn deserialize_option<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Hsla>, D::Error> {
        Option::<Color>::deserialize(deserializer).map(|value| value.map(Color::resolve))
    }
}

/// Seed colors for deriving all six groups. Set `on_accent` when changing the accent manually.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(default)
)]
pub struct DockPalette {
    /// Backdrop color.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub backdrop: Hsla,
    /// Surface color.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub surface: Hsla,
    /// Chrome color.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub chrome: Hsla,
    /// Elevated color.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub elevated: Hsla,
    /// Selected color.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub selected: Hsla,
    /// Hover color.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub hover: Hsla,
    /// Text color.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub text: Hsla,
    /// Muted color.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub muted: Hsla,
    /// Border color.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub border: Hsla,
    /// Accent color.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub accent: Hsla,
    /// Contrasting ink for the accent fill.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub on_accent: Hsla,
    /// Warning color.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub warning: Hsla,
    /// Danger color.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub danger: Hsla,
}

fn color(rgb: u32) -> Hsla {
    gpui::rgb(rgb).into()
}

impl Default for DockPalette {
    fn default() -> Self {
        Self::dark()
    }
}

impl DockPalette {
    /// Standalone dark palette.
    pub fn dark() -> Self {
        let accent = color(0x66_ab_ff);
        let elevated = color(0x2d_32_3c);
        Self {
            backdrop: color(0x14_16_1b),
            surface: color(0x1e_21_28),
            chrome: color(0x26_2a_32_u32),
            elevated,
            selected: color(0x33_39_45),
            hover: color(0x48_51_62),
            text: color(0xee_f1_f6),
            muted: color(0xab_b5_c6),
            border: color(0x41_48_55),
            accent,
            on_accent: contrast_foreground_for(accent, elevated),
            warning: color(0xf5_ba_55),
            danger: color(0xff_80_86),
        }
    }
    /// Standalone light palette.
    pub fn light() -> Self {
        let accent = color(0x13_66_cf);
        let elevated = color(0xff_ff_ff);
        Self {
            backdrop: color(0xe3_e8_ef),
            surface: color(0xff_ff_ff),
            chrome: color(0xf4_f6_fa),
            elevated,
            selected: color(0xe9_ef_f8),
            hover: color(0xd8_e5_f5),
            text: color(0x1a_23_31),
            muted: color(0x59_66_79),
            border: color(0xc6_d0_dc),
            accent,
            on_accent: contrast_foreground_for(accent, elevated),
            warning: color(0xa7_65_00),
            danger: color(0xb7_2c_42),
        }
    }
    /// Extract a palette from the current component theme.
    pub fn from_kit_theme(theme: &Theme) -> Self {
        let accent = if theme.drag_border.s >= 0.15 {
            theme.drag_border
        } else if theme.blue.s >= 0.15 {
            theme.blue
        } else {
            theme.primary
        };
        Self {
            backdrop: theme.background.blend(theme.border.opacity(0.4)),
            surface: theme.background,
            chrome: theme.tab_bar,
            elevated: theme.popover,
            selected: theme.title_bar,
            hover: theme.secondary,
            text: theme.foreground,
            muted: theme.muted_foreground,
            border: theme.border,
            accent,
            on_accent: contrast_foreground_for(accent, theme.popover),
            warning: theme.warning,
            danger: theme.danger,
        }
    }
    /// Whether pane surfaces have low lightness.
    pub fn is_dark(self) -> bool {
        is_dark_hsla(self.surface.l)
    }
}

fn srgb_u8(channel: f32) -> u8 {
    (channel.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Picks white or deep ink foreground by true WCAG sRGB relative luminance of `bg` composited over `backdrop`.
pub(super) fn contrast_foreground_for(bg: Hsla, backdrop: Hsla) -> Hsla {
    let fg = bg.to_rgb();
    let back = backdrop.to_rgb();
    let fg = Srgba8::rgba(srgb_u8(fg.r), srgb_u8(fg.g), srgb_u8(fg.b), srgb_u8(fg.a));
    let back = [srgb_u8(back.r), srgb_u8(back.g), srgb_u8(back.b)];
    if prefer_dark_ink_over(fg, back) {
        gpui::hsla(0.0, 0.0, 0.08, 1.0)
    } else {
        gpui::white()
    }
}

/// Builds a transparent ghost-style button variant whose foreground and hover fills
/// come strictly from the resolved [`DockStyle`] rather than the global host theme.
pub(super) fn ghost_button_variant(
    ink: Hsla,
    hover_ink: Hsla,
    hover_fill: Hsla,
    cx: &App,
) -> ButtonCustomVariant {
    ButtonCustomVariant::new(cx)
        .color(gpui::transparent_black())
        .foreground(ink)
        .hover_foreground(hover_ink)
        .hover(hover_fill)
        .active(hover_fill.opacity((hover_fill.a * 1.35).min(1.0)))
        .shadow(false)
}

#[cfg(feature = "serde")]
trait IsEmptyPatch {
    fn is_empty_patch(&self) -> bool;
}

#[cfg(feature = "serde")]
fn is_empty_patch<T: IsEmptyPatch>(value: &T) -> bool {
    value.is_empty_patch()
}

macro_rules! token_group {
    ($doc:literal, $name:ident, $patch:ident, |$palette:ident| { $($field:ident: Hsla = $value:expr,)* } $(opacity: $opacity:ident = $opacity_default:expr)?) => {
        #[doc = $doc]
        #[non_exhaustive]
        #[derive(Clone, Copy, Debug, PartialEq)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize), serde(default))]
        pub struct $name {
            $(#[doc = concat!("Value for `", stringify!($field), "`.")]
            #[cfg_attr(feature = "serde", serde(with = "color"))]
            pub $field: Hsla,)*
            $(#[doc = concat!("Value for `", stringify!($opacity), "`.")]
            pub $opacity: f32,)?
        }

        impl Default for $name {
            fn default() -> Self { Self::from_palette(DockPalette::default()) }
        }

        #[doc = concat!("Sparse overrides for [`", stringify!($name), "`].")]
        #[derive(Clone, Debug, Default, PartialEq)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize), serde(default, deny_unknown_fields))]
        pub struct $patch {
            $(#[doc = concat!("Override `", stringify!($field), "`.")]
            #[cfg_attr(feature = "serde", serde(serialize_with = "color::serialize_option", deserialize_with = "color::deserialize_option", skip_serializing_if = "Option::is_none"))]
            pub $field: Option<Hsla>,)*
            $(#[doc = concat!("Override `", stringify!($opacity), "`.")]
            #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
            pub $opacity: Option<f32>,)?
        }

        impl $patch {
            /// Returns `true` when no token in this group is overridden.
            pub fn is_empty(&self) -> bool {
                $(self.$field.is_none() &&)* $(self.$opacity.is_none() &&)? true
            }
        }
        #[cfg(feature = "serde")]
        impl IsEmptyPatch for $patch {
            fn is_empty_patch(&self) -> bool {
                self.is_empty()
            }
        }

        impl $name {
            fn from_palette($palette: DockPalette) -> Self { Self { $($field: $value,)* $($opacity: $opacity_default,)? } }
            /// Replace only explicitly specified values.
            pub fn apply_patch(&mut self, patch: &$patch) {
                $(if let Some(value) = patch.$field { self.$field = value; })*
                $(if let Some(value) = patch.$opacity { self.$opacity = value; })?
            }
        }
    };
}

token_group!("Surfaces, empty targets and keyboard focus.", SurfaceTokens, SurfaceTokensPatch, |palette| {
    backdrop: Hsla = palette.backdrop,
    pane: Hsla = palette.surface,
    card: Hsla = palette.surface,
    empty_central: Hsla = palette.surface,
    empty_surface: Hsla = palette.surface,
    empty_hint_ink: Hsla = palette.muted,
    border: Hsla = palette.border,
    focused_border: Hsla = palette.accent,
    focus_ring: Hsla = palette.accent.opacity(0.32),
});

token_group!("Native strip chrome. Ink applies to default titles and custom [`crate::DockPanel::title`] elements that inherit text color. Native tab shapes and state fills belong to the component.", TabBarTokens, TabBarTokensPatch, |palette| {
    bar_bg: Hsla = palette.chrome,
    active_ink: Hsla = palette.text,
    unfocused_active_ink: Hsla = palette.muted,
    inactive_ink: Hsla = palette.muted,
    active_indicator: Hsla = palette.accent,
    unfocused_indicator: Hsla = palette.accent.opacity(0.45),
    dirty_dot: Hsla = palette.warning,
} opacity: dragging_opacity = 0.45);

token_group!("Divider hairlines, resize grips and junctions.", SplitterTokens, SplitterTokensPatch, |palette| {
    idle: Hsla = palette.border,
    hover: Hsla = palette.accent.opacity(0.8),
    active: Hsla = palette.accent,
    junction_hover: Hsla = palette.accent.opacity(0.8),
    junction_active: Hsla = palette.accent,
});

token_group!("Collapsed edge strips, island frames and mode switches.", DrawerTokens, DrawerTokensPatch, |palette| {
    strip_bg: Hsla = palette.chrome,
    strip_border: Hsla = palette.border,
    strip_ink: Hsla = palette.text,
    strip_badge_bg: Hsla = palette.selected,
    strip_badge_ink: Hsla = palette.text,
    island_bg: Hsla = palette.surface,
    island_border: Hsla = palette.border,
    mode_pill_bg: Hsla = palette.elevated,
    mode_pill_border: Hsla = palette.border,
});

token_group!("Contained windows and provisional ghosts. The outer stroke follows stacking order.", FloatingTokens, FloatingTokensPatch, |palette| {
    bg: Hsla = palette.surface,
    title_bg_frontmost: Hsla = palette.selected,
    title_ink_frontmost: Hsla = palette.text,
    title_bg_inactive: Hsla = palette.chrome,
    title_ink_inactive: Hsla = palette.muted,
    title_border: Hsla = palette.border,
    border_frontmost: Hsla = palette.accent.opacity(0.65),
    border_inactive: Hsla = palette.border,
});

token_group!("Drag feedback, insertion guides and target previews.", OverlayTokens, OverlayTokensPatch, |palette| {
    drop_preview_fill: Hsla = palette.accent.opacity(0.18),
    drop_preview_border: Hsla = palette.accent,
    floating_preview_fill: Hsla = palette.elevated.opacity(0.84),
    floating_preview_title_bg: Hsla = palette.selected.opacity(0.95),
    floating_preview_title_ink: Hsla = palette.text,
    floating_preview_border: Hsla = palette.accent.opacity(0.9),
    floating_preview_badge_bg: Hsla = palette.accent.opacity(0.18),
    floating_preview_badge_ink: Hsla = palette.accent,
    tab_caret: Hsla = palette.accent,
    tab_header_wash: Hsla = palette.accent.opacity(0.08),
    tab_dwell_bar: Hsla = palette.accent.opacity(0.65),
    compass_plate_bg: Hsla = palette.elevated.opacity(0.95),
    compass_plate_border: Hsla = palette.border,
    guide_bg: Hsla = palette.hover.opacity(0.55),
    guide_ink: Hsla = palette.text,
    guide_border: Hsla = palette.border.opacity(0.85),
    guide_active_bg: Hsla = palette.accent,
    guide_active_ink: Hsla = palette.on_accent,
    guide_active_border: Hsla = palette.accent,
    guide_outer_bg: Hsla = palette.elevated.opacity(0.96),
    guide_outer_border: Hsla = palette.accent.opacity(0.55),
    drag_pill_bg: Hsla = palette.elevated.opacity(0.95),
    drag_pill_ink: Hsla = palette.text,
    drag_pill_border: Hsla = palette.accent.opacity(0.75),
    rejected_bg: Hsla = palette.elevated.opacity(0.95),
    rejected_ink: Hsla = palette.danger,
    rejected_border: Hsla = palette.danger.opacity(0.75),
});

macro_rules! grouped_style {
    ($doc:literal, $name:ident, $patch:ident { $($field:ident: $group:ident => $changes:ident,)* }) => {
        #[doc = $doc]
        #[non_exhaustive]
        #[derive(Clone, Debug, Default, PartialEq)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize), serde(default))]
        pub struct $name {
            $(#[doc = concat!("Settings for `", stringify!($field), "`.")]
            pub $field: $group,)*
        }
        #[doc = concat!("Typed partial update for [`", stringify!($name), "`].")]
        #[derive(Clone, Debug, Default, PartialEq)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize), serde(default, deny_unknown_fields))]
        pub struct $patch {
            $(#[doc = concat!("Updates to `", stringify!($field), "`.")]
            #[cfg_attr(feature = "serde", serde(skip_serializing_if = "is_empty_patch"))]
            pub $field: $changes,)*
        }
        impl $patch {
            /// Returns `true` when no nested group contains any override.
            pub fn is_empty(&self) -> bool {
                $(self.$field.is_empty() &&)* true
            }
        }
        #[cfg(feature = "serde")]
        impl IsEmptyPatch for $patch {
            fn is_empty_patch(&self) -> bool {
                self.is_empty()
            }
        }
        impl $name {
            /// Apply a validated patch in place, preserving untouched values exactly.
            pub fn apply_patch(&mut self, patch: &$patch) {
                $(self.$field.apply_patch(&patch.$field);)*
            }
            /// Apply a typed patch to this snapshot.
            #[must_use]
            pub fn with_patch(mut self, patch: &$patch) -> Self {
                self.apply_patch(patch);
                self
            }
            /// Edit this snapshot before use.
            #[must_use]
            pub fn customize(mut self, edit: impl FnOnce(&mut Self)) -> Self {
                edit(&mut self);
                self
            }
            /// Standalone dark defaults.
            pub fn dark() -> Self { Self::from_palette(DockPalette::dark()) }
            /// Standalone light defaults.
            pub fn light() -> Self { Self::from_palette(DockPalette::light()) }
        }
    };
}

grouped_style!("Dock-owned paint tokens. Native menus, tooltips and tab state fills follow the global component theme.", DockTheme, DockThemePatch {
    surfaces: SurfaceTokens => SurfaceTokensPatch,
    tabs: TabBarTokens => TabBarTokensPatch,
    splitters: SplitterTokens => SplitterTokensPatch,
    drawers: DrawerTokens => DrawerTokensPatch,
    floating: FloatingTokens => FloatingTokensPatch,
    overlays: OverlayTokens => OverlayTokensPatch,
});

impl DockTheme {
    /// Derive semantic tokens from a single palette.
    pub fn from_palette(palette: DockPalette) -> Self {
        Self {
            surfaces: SurfaceTokens::from_palette(palette),
            tabs: TabBarTokens::from_palette(palette),
            splitters: SplitterTokens::from_palette(palette),
            drawers: DrawerTokens::from_palette(palette),
            floating: FloatingTokens::from_palette(palette),
            overlays: OverlayTokens::from_palette(palette),
        }
    }
    /// Snapshot the component palette.
    pub fn from_kit_theme(theme: &Theme) -> Self {
        Self::from_palette(DockPalette::from_kit_theme(theme))
    }
    /// Whether pane surfaces have low lightness.
    pub fn is_dark(&self) -> bool {
        is_dark_hsla(self.surfaces.pane.l)
    }
}

/// Customization applied after deriving the current host colors.
pub type DockThemeCustomizer = dyn Fn(&Theme, &mut DockTheme) + Send + Sync;

/// Determines how a skin tracks changes to the host theme.
#[derive(Clone, Default)]
pub enum DockThemeSource {
    /// Derive tokens on each surface frame.
    #[default]
    FollowKit,
    /// Derive tokens and then run a brand customization.
    FollowKitWith(Arc<DockThemeCustomizer>),
    /// Use an explicit snapshot independently of host colors.
    Fixed(Box<DockTheme>),
}

impl std::fmt::Debug for DockThemeSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FollowKit => formatter.write_str("FollowKit"),
            Self::FollowKitWith(_) => formatter.write_str("FollowKitWith(<fn>)"),
            Self::Fixed(theme) => formatter.debug_tuple("Fixed").field(theme).finish(),
        }
    }
}

/// An explicit tab width change. Omit the field to keep the existing cap.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TabMaxWidthPatch {
    /// Clear the cap.
    Unlimited,
    /// Set a cap in logical pixels.
    Pixels(f32),
}

#[cfg(feature = "serde")]
mod wire {
    use super::TabVariant;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "TabVariant")]
    pub enum Variant {
        Tab,
        Outline,
        Pill,
        Segmented,
        Underline,
        Folder,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    struct Wrapped(#[serde(with = "Variant")] TabVariant);

    #[allow(
        clippy::ref_option,
        clippy::trivially_copy_pass_by_ref,
        reason = "serde(with) borrows the entire field"
    )]
    pub fn serialize<S: Serializer>(
        value: &Option<TabVariant>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.map(Wrapped).serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<TabVariant>, D::Error> {
        Ok(Option::<Wrapped>::deserialize(deserializer)?.map(|wrapped| wrapped.0))
    }
    #[allow(
        clippy::option_option,
        reason = "distinguish omitted overrides from explicit inheritance"
    )]
    pub fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}

macro_rules! settings {
    ($doc:literal, $name:ident, $patch:ident {
        $(#[doc = $help:literal] $field:ident $(($($alias:literal),+))?: $ty:ty $(=> $adapter:literal)? $(; patch($($serde_patch:tt)+))? = $default:expr,)*
    } $(width: $width:ident = $cap:expr)?) => {
        #[doc = $doc]
        #[non_exhaustive]
        #[derive(Clone, Debug, PartialEq)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize), serde(default))]
        pub struct $name {
            $(#[doc = $help]
            $($(#[cfg_attr(feature = "serde", serde(alias = $alias))])+)?
            $(#[cfg_attr(feature = "serde", serde(with = $adapter))])?
            pub $field: $ty,)*
            $(/// Maximum logical width per tab. Use `None` to remove the cap.
            pub $width: Option<f32>,)?
        }
        impl Default for $name {
            fn default() -> Self { Self { $($field: $default,)* $($width: $cap,)? } }
        }
        #[doc = concat!("Sparse overrides for ", stringify!($name), ".")]
        #[derive(Clone, Debug, Default, PartialEq)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize), serde(default, deny_unknown_fields))]
        pub struct $patch {
            $(#[doc = $help]
            $($(#[cfg_attr(feature = "serde", serde(alias = $alias))])+)?
            #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
            $(#[cfg_attr(feature = "serde", serde($($serde_patch)+))])?
            pub $field: Option<$ty>,)*
            $(/// Explicit change to the native width cap.
            #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
            pub $width: Option<TabMaxWidthPatch>,)?
        }
        impl $patch {
            /// Returns `true` when no setting in this patch is overridden.
            pub fn is_empty(&self) -> bool {
                $(self.$field.is_none() &&)* $(self.$width.is_none() &&)? true
            }
        }
        #[cfg(feature = "serde")]
        impl IsEmptyPatch for $patch {
            fn is_empty_patch(&self) -> bool {
                self.is_empty()
            }
        }
        impl $name {
            /// Apply only the supplied settings.
            pub fn apply_patch(&mut self, patch: &$patch) {
                $(if let Some(value) = &patch.$field { self.$field.clone_from(value); })*
                $(if let Some(width) = patch.$width {
                    self.$width = match width {
                        TabMaxWidthPatch::Unlimited => None,
                        TabMaxWidthPatch::Pixels(limit) => Some(limit),
                    };
                })?
            }
        }
    };
}

settings!("Visual metrics in logical pixels. Unspecified radii and shadows inherit the kit theme.", DockChromeMetrics, DockChromeMetricsPatch {
    /// Native tab shape and interaction style.
    tab_variant: TabVariant => "wire::Variant"; patch(with = "wire") = TabVariant::Tab,
    /// Default header height.
    tab_bar_height: f32 = 34.0,
    /// Default contained title height.
    floating_title_height: f32 = 30.0,
    /// Header edge to highlight.
    tab_indicator_placement: TabIndicatorPlacement = TabIndicatorPlacement::Top,
    /// Horizontal extent of the highlight.
    tab_indicator_scope: TabIndicatorScope = TabIndicatorScope::TabBar,
    /// Highlight stroke width.
    tab_indicator_thickness: f32 = 2.0,
    /// Horizontal padding before clipping.
    tab_indicator_inset_x: f32 = 0.0,
    /// Also paint a muted indicator outside the focused container.
    show_unfocused_tab_indicator: bool = false,
    /// Offer the overflow tab list.
    show_tab_list_button: bool = true,
    /// Offer maximize in the suffix.
    show_zoom_button: bool = true,
    /// Offer built-in panel actions.
    show_default_actions_menu: bool = true,
    /// Outline focused containers with headers.
    show_docked_focus_border: bool = false,
    /// Outline focused panes without headers.
    show_headerless_focus_border: bool = true,
    /// Wide-gutter card radius.
    card_radius: Option<f32>; patch(deserialize_with = "wire::nullable") = None,
    /// Island radius.
    island_radius: Option<f32>; patch(deserialize_with = "wire::nullable") = None,
    /// Floating window radius.
    floating_radius: Option<f32>; patch(deserialize_with = "wire::nullable") = None,
    /// Keyboard focus outline thickness.
    focus_border_width: f32 = 1.0,
    /// Enable drop shadows.
    shadows_enabled: Option<bool>; patch(deserialize_with = "wire::nullable") = None,
    /// Resize grip width across the divider.
    splitter_pill_thickness: f32 = 3.0,
    /// Grip length during hover.
    splitter_pill_hover_length: f32 = 28.0,
    /// Grip length during resize.
    splitter_pill_active_length: f32 = 44.0,
} width: tab_max_width = Some(220.0));

settings!(
    "Localizable UI strings. Empty target labels hide their respective prompts.",
    DockSkinLabels,
    DockSkinLabelsPatch {
        /// Tooltip when a container is maximized (`Restore Layout`).
        restore_layout("unzoom", "restore_container"): SharedString = "Restore Layout".into(),
        /// Tooltip to maximize a container (`Maximize Panel`).
        maximize_panel("zoom", "zoom_container"): SharedString = "Maximize Panel".into(),
        /// Tooltip for the overflow actions menu button (`Panel Actions`).
        panel_actions: SharedString = "Panel Actions".into(),
        /// Menu action to float the active tab inside the window (`Float in Window`).
        float_in_window: SharedString = "Float in Window".into(),
        /// Menu action & tooltip to pop out to an OS window (`Pop Out to OS Window`).
        pop_out_to_os_window: SharedString = "Pop Out to OS Window".into(),
        /// Menu action to close the active tab (`Close Tab`).
        close_tab: SharedString = "Close Tab".into(),
        /// Menu action to pin a tab to the leading edge of its container (`Pin Tab`).
        pin_tab: SharedString = "Pin Tab".into(),
        /// Menu action to unpin a pinned tab (`Unpin Tab`).
        unpin_tab: SharedString = "Unpin Tab".into(),
        /// Menu action to close visible closable tabs in the container (`Close All Tabs`).
        close_all_tabs: SharedString = "Close All Tabs".into(),
        /// Menu action to move a tab into a new container on the right (`Split Right`).
        split_right: SharedString = "Split Right".into(),
        /// Menu action to move a tab into a new container below (`Split Down`).
        split_down: SharedString = "Split Down".into(),
        /// Drag pill hint when the pointer is over an invalid drop location.
        drop_not_allowed: SharedString = "Drop not allowed".into(),
        /// Context-menu action to close sibling tabs (`Close Other Tabs`).
        close_other_tabs: SharedString = "Close Other Tabs".into(),
        /// Label for closing tabs visually to the right of the current tab.
        close_tabs_to_right: SharedString = "Close Tabs to the Right".into(),
        /// Tooltip for the overflow tab-list dropdown (`List Tabs`).
        list_tabs("tab_list", "show_all_tabs"): SharedString = "List Tabs".into(),
        /// Tooltip to dock a contained floating window back into layout (`Dock into Layout (or Alt+Drag)`).
        dock_back: SharedString = "Dock into Layout (or Alt+Drag)".into(),
        /// Tooltip & menu action to dock a pop-out OS window back into the main window (`Dock Back to Main Window`).
        dock_back_to_main: SharedString = "Dock Back to Main Window".into(),
        /// Tooltip to collapse an open collapsible edge dock (`Collapse Dock`).
        collapse_dock: SharedString = "Collapse Dock".into(),
        /// Switch to an elevated drawer.
        show_as_island: SharedString = "Show as Island".into(),
        /// Switch to a space-reserving drawer.
        dock_to_edge: SharedString = "Dock to Edge".into(),
        /// Tooltip to close a contained floating window (`Close Floating Window`).
        close_floating_window: SharedString = "Close Floating Window".into(),
        /// Label for a collapsed left edge dock (`Left`).
        side_left: SharedString = "Left".into(),
        /// Label for a collapsed right edge dock (`Right`).
        side_right: SharedString = "Right".into(),
        /// Label for a collapsed top edge dock (`Top`).
        side_top: SharedString = "Top".into(),
        /// Label for a collapsed bottom edge dock (`Bottom`).
        side_bottom: SharedString = "Bottom".into(),
        /// Prefix used for edge dock open tooltips (e.g. `"Open"` -> `"Open Left Dock"`).
        open_dock_prefix: SharedString = "Open".into(),
        /// Suffix used for edge dock open tooltips (e.g. `"Dock"`).
        open_dock_suffix: SharedString = "Dock".into(),
        /// Tooltip when an edge dock is temporarily collapsed due to narrow window bounds.
        auto_collapsed_dock_hint: SharedString =
            "Temporarily collapsed while window is narrow".into(),
        /// Prefix used for unregistered panel placeholders (`"Unregistered Panel #"`).
        missing_panel_prefix: SharedString = "Unregistered Panel #".into(),
        /// Fallback prefix for unnamed panel tabs (`"Panel "`).
        default_panel_prefix: SharedString = "Panel ".into(),
        /// Fallback prefix for unnamed nested layout tabs (`"Group "`).
        default_group_prefix: SharedString = "Group ".into(),
        /// Prefix for unnamed floating frames (`"Floating #"`).
        default_floating_prefix: SharedString = "Floating #".into(),
        /// Hint text shown inside translucent provisional tear-off ghost windows.
        provisional_ghost_hint: SharedString =
            "Release to pop out or hover any window to dock".into(),
        /// empty central (`Central Area — drag a tab here`).
        empty_central: SharedString = "Central Area — drag a tab here".into(),
        /// empty surface (`Drag a panel here to dock`).
        empty_surface: SharedString = "Drag a panel here to dock".into(),
        /// float badge (`Float`).
        float_badge: SharedString = "Float".into(),
        /// floating window fallback (`Floating Window`).
        floating_window_fallback: SharedString = "Floating Window".into(),
        /// dragging out (`Dragging out…`).
        dragging_out: SharedString = "Dragging out…".into(),
        /// another window (`Another window`).
        another_window: SharedString = "Another window".into(),
        /// outside workspace (`Outside workspace`).
        outside_workspace: SharedString = "Outside workspace".into(),
        /// float hint (`Float`).
        float_hint: SharedString = "Float".into(),
        /// dock hint (`Dock`).
        dock_hint: SharedString = "Dock".into(),
        /// hold shift to dock hint (`Float · Hold Shift to Dock`).
        hold_shift_to_dock_hint: SharedString = "Float · Hold Shift to Dock".into(),
        /// release shift to dock hint (`Float · Release Shift to Dock`).
        release_shift_to_dock_hint: SharedString = "Float · Release Shift to Dock".into(),
        /// release shift to float hint (`Dock · Release Shift to Float`).
        release_shift_to_float_hint: SharedString = "Dock · Release Shift to Float".into(),
        /// hold shift to float hint (`Dock · Hold Shift to Float`).
        hold_shift_to_float_hint: SharedString = "Dock · Hold Shift to Float".into(),
    }
);
impl Eq for DockSkinLabels {}

grouped_style!("Complete dock chrome configuration.", DockStyle, DockStylePatch {
    theme: DockTheme => DockThemePatch,
    metrics: DockChromeMetrics => DockChromeMetricsPatch,
    labels: DockSkinLabels => DockSkinLabelsPatch,
});

impl DockStyle {
    /// Use default layout and strings with a custom palette.
    pub fn from_palette(palette: DockPalette) -> Self {
        Self {
            theme: DockTheme::from_palette(palette),
            ..Self::default()
        }
    }
    /// Follow the current component colors with default layout and strings.
    pub fn from_kit_theme(theme: &Theme) -> Self {
        Self::from_palette(DockPalette::from_kit_theme(theme))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ResolvedDragHint {
    #[default]
    Unresolved,
    Resolved(Option<DragHintKind>),
}

#[derive(Debug)]
pub(crate) struct ResolvedMetrics {
    pub(crate) style: DockStyle,
    pub(crate) radius: Pixels,
    pub(crate) shadows: bool,
    pub(crate) drag_hint: Cell<ResolvedDragHint>,
}

impl std::ops::Deref for ResolvedMetrics {
    type Target = DockStyle;
    fn deref(&self) -> &DockStyle {
        &self.style
    }
}

impl ResolvedMetrics {
    pub(crate) fn new(mut style: DockStyle, host: &Theme) -> Self {
        let metrics = &mut style.metrics;
        let defaults = DockChromeMetrics::default();
        metrics.tab_bar_height = sanitize_non_negative_or_default_f32(
            metrics.tab_bar_height,
            defaults.tab_bar_height,
            96.0,
        );
        metrics.floating_title_height = sanitize_non_negative_or_default_f32(
            metrics.floating_title_height,
            defaults.floating_title_height,
            96.0,
        );
        metrics.tab_max_width = metrics
            .tab_max_width
            .map(|width| sanitize_bounded_f32(width, 220.0, 0.0, 8192.0));
        metrics.tab_indicator_thickness = sanitize_bounded_f32(
            metrics.tab_indicator_thickness,
            defaults.tab_indicator_thickness,
            0.0,
            32.0,
        );
        metrics.tab_indicator_inset_x =
            sanitize_bounded_f32(metrics.tab_indicator_inset_x, 0.0, 0.0, 4096.0);
        metrics.focus_border_width = sanitize_bounded_f32(
            metrics.focus_border_width,
            defaults.focus_border_width,
            0.0,
            32.0,
        );
        metrics.splitter_pill_thickness = sanitize_bounded_f32(
            metrics.splitter_pill_thickness,
            defaults.splitter_pill_thickness,
            0.0,
            64.0,
        );
        metrics.splitter_pill_hover_length = sanitize_bounded_f32(
            metrics.splitter_pill_hover_length,
            defaults.splitter_pill_hover_length,
            0.0,
            512.0,
        );
        metrics.splitter_pill_active_length = sanitize_bounded_f32(
            metrics.splitter_pill_active_length,
            defaults.splitter_pill_active_length,
            0.0,
            512.0,
        );
        let inherited = sanitize_bounded_f32(host.radius_lg.into(), 0.0, 0.0, 4096.0);
        for radius in [
            &mut metrics.card_radius,
            &mut metrics.island_radius,
            &mut metrics.floating_radius,
        ] {
            *radius = Some(sanitize_bounded_f32(
                radius.unwrap_or(inherited),
                inherited,
                0.0,
                4096.0,
            ));
        }
        style.theme.tabs.dragging_opacity =
            sanitize_bounded_f32(style.theme.tabs.dragging_opacity, 0.45, 0.0, 1.0);
        Self {
            radius: px(sanitize_bounded_f32(host.radius.into(), 0.0, 0.0, 4096.0)),
            shadows: metrics.shadows_enabled.unwrap_or(host.shadow),
            drag_hint: Cell::new(ResolvedDragHint::Unresolved),
            style,
        }
    }
    pub(super) fn floating_radius(&self, bounds: dockspace::LogicalRect) -> Pixels {
        px(concentric_inner_radius(
            f64::from(self.metrics.floating_radius.unwrap_or_default()),
            0.0,
            bounds,
        ) as f32)
    }

    pub(crate) fn concentric_radius(
        outer: Pixels,
        inset: Pixels,
        bounds: dockspace::LogicalRect,
    ) -> Pixels {
        px(concentric_inner_radius(f64::from(outer), f64::from(inset), bounds) as f32)
    }

    pub(crate) fn radius_for(radius: Option<f32>, width: Pixels, height: Pixels) -> Pixels {
        let bounds = dockspace::LogicalRect::new(
            0.0,
            0.0,
            f64::from(width).max(0.0),
            f64::from(height).max(0.0),
        )
        .unwrap_or_else(|_| dockspace::LogicalRect::new(0.0, 0.0, 0.0, 0.0).expect("zero rect"));
        px(concentric_inner_radius(f64::from(radius.unwrap_or_default()), 0.0, bounds) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DockChromeSkin as _, GpuiKitDockSkin};
    use gpui::TestAppContext;
    use gpui_kit as gpui;
    use gpui_kit::component::{ActiveTheme as _, ThemeMode};

    #[test]
    fn sparse_changes_preserve_unquantized_colors() {
        let mut style = DockStyle::dark();
        style.theme.tabs.active_ink = gpui::hsla(0.291_317, 0.372_654, 0.876_543, 0.832_519);
        let before = style.clone();
        style.apply_patch(&DockStylePatch::default());
        assert_eq!(style, before);
        let mut patch = DockStylePatch::default();
        patch.metrics.tab_max_width = Some(TabMaxWidthPatch::Unlimited);
        patch.labels.empty_central = Some(SharedString::default());
        style.apply_patch(&patch);
        assert_eq!(style.theme, before.theme);
        assert_eq!(style.metrics.tab_max_width, None);
        assert!(style.labels.empty_central.is_empty());
    }

    #[cfg(feature = "serde")]
    #[test]
    fn style_wire_formats_cover_native_variants_and_clearable_caps() {
        for variant in [
            TabVariant::Tab,
            TabVariant::Outline,
            TabVariant::Pill,
            TabVariant::Segmented,
            TabVariant::Underline,
            TabVariant::Folder,
        ] {
            let mut style = DockStyle::light();
            style.metrics.tab_variant = variant;
            style.labels.dragging_out = "正在拖出…".into();
            let json = serde_json::to_string(&style).unwrap();
            let decoded: DockStyle = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded.metrics, style.metrics);
            assert_eq!(decoded.labels, style.labels);
            assert_eq!(decoded.theme.is_dark(), style.theme.is_dark());
            for width in [
                None,
                Some(TabMaxWidthPatch::Unlimited),
                Some(TabMaxWidthPatch::Pixels(141.5)),
            ] {
                let mut patch = DockStylePatch::default();
                patch.metrics.tab_variant = Some(variant);
                patch.metrics.tab_max_width = width;
                patch.metrics.card_radius = Some(None);
                patch.labels.dragging_out = Some("拖出".into());
                let json = serde_json::to_string(&patch).unwrap();
                assert_eq!(
                    serde_json::from_str::<DockStylePatch>(&json).unwrap(),
                    patch
                );
            }
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn typo_rejection_is_atomic_at_every_depth() {
        let before = DockStyle::dark();
        let mut target = before.clone();
        for json in [
            r#"{"bogus":true}"#,
            r#"{"theme":{"bogus":{}}}"#,
            r#"{"metrics":{"tab_bar_height":90,"typo":1}}"#,
            r#"{"labels":{"bogus":""}}"#,
            r#"{"theme":{"tabs":{"dragging_opacity":0.3,"unknown":false}}}"#,
        ] {
            let result = serde_json::from_str::<DockStylePatch>(json)
                .map(|patch| target.apply_patch(&patch));
            assert!(result.is_err());
            assert_eq!(target, before);
        }
        let patch = serde_json::from_str::<DockStylePatch>("{}").unwrap();
        assert_eq!(target.with_patch(&patch), before);
        assert_eq!(
            serde_json::from_str::<DockStyle>(r#"{"future":1}"#).unwrap(),
            before
        );
    }

    #[gpui_kit::test]
    fn host_switch_rederives_colors_before_brand_and_patch(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            let brand = gpui::hsla(0.33, 0.82, 0.76, 1.0);
            let mut patch = DockThemePatch::default();
            patch.surfaces.focus_ring = Some(gpui::white());
            let skin = GpuiKitDockSkin::default()
                .with_accent_color(Some(brand))
                .with_theme_customizer(move |_, theme| {
                    theme.tabs.dirty_dot = brand;
                    theme.surfaces.focus_ring = brand;
                })
                .with_theme_patch(patch);
            for mode in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Dark] {
                Theme::change(mode, None, cx);
                let theme = skin.resolve_style(cx).theme;
                assert_eq!(theme.is_dark(), mode.is_dark());
                assert_eq!(theme.tabs.dirty_dot, brand);
                assert_eq!(theme.surfaces.focus_ring, gpui::white());
                assert_eq!(theme.floating.border_frontmost, brand.opacity(0.65));
                assert_eq!(theme.splitters.active, brand);
                assert_eq!(theme.tabs.active_indicator, brand);
                assert_eq!(theme.overlays.guide_active_bg, brand);
                assert_eq!(
                    theme.overlays.guide_active_ink,
                    contrast_foreground_for(brand, cx.theme().popover)
                );
            }
            let fixed = DockTheme::light();
            assert_eq!(
                skin.with_style(DockStyle::light())
                    .with_accent_color(Some(brand))
                    .resolve_style(cx)
                    .theme,
                fixed
            );
        });
    }

    #[gpui_kit::test]
    fn extreme_metrics_are_bounded_before_layout(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            for input in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -90.0, f32::MAX] {
                let mut style = DockStyle::default();
                style.theme.tabs.dragging_opacity = input;
                let metrics = &mut style.metrics;
                metrics.tab_bar_height = input;
                metrics.tab_max_width = Some(input);
                metrics.floating_title_height = input;
                metrics.tab_indicator_thickness = input;
                metrics.tab_indicator_inset_x = input;
                metrics.focus_border_width = input;
                metrics.card_radius = Some(input);
                metrics.splitter_pill_thickness = input;
                metrics.splitter_pill_active_length = input;
                metrics.splitter_pill_hover_length = input;
                let resolved = ResolvedMetrics::new(style, cx.theme());
                let metrics = &resolved.metrics;
                assert!((0.0..=1.0).contains(&resolved.theme.tabs.dragging_opacity));
                assert!(
                    ResolvedMetrics::radius_for(metrics.card_radius, px(5.), px(300.)) <= px(2.5)
                );
                for value in [
                    metrics.tab_bar_height,
                    metrics.tab_max_width.unwrap(),
                    metrics.floating_title_height,
                    metrics.tab_indicator_thickness,
                    metrics.tab_indicator_inset_x,
                    metrics.focus_border_width,
                    metrics.splitter_pill_thickness,
                    metrics.splitter_pill_active_length,
                    metrics.splitter_pill_hover_length,
                ] {
                    assert!((0.0..=8192.0).contains(&value));
                }
            }
        });
    }

    #[cfg(feature = "serde")]
    #[test]
    fn lossless_hsla_round_trip_css_input_empty_patch_and_label_aliases() {
        let exact = gpui::hsla(0.291_317, 0.372_654, 0.876_543, 0.832_519);
        let mut style = DockStyle::dark();
        style.theme.tabs.active_ink = exact;
        let json = serde_json::to_string(&style).unwrap();
        let decoded: DockStyle = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.theme.tabs.active_ink, exact);

        let css_patch: DockStylePatch = serde_json::from_str(
            r##"{"theme":{"tabs":{"active_ink":"#112233"}},"labels":{"tab_list":"All","zoom":"Fill","unzoom":"Back"}}"##,
        )
        .unwrap();
        assert!(!css_patch.is_empty());
        let patched = DockStyle::dark().with_patch(&css_patch);
        assert_eq!(patched.theme.tabs.active_ink, gpui::rgb(0x11_22_33).into());
        assert_eq!(patched.labels.list_tabs.as_ref(), "All");
        assert_eq!(patched.labels.maximize_panel.as_ref(), "Fill");
        assert_eq!(patched.labels.restore_layout.as_ref(), "Back");

        let alt_patch: DockStylePatch = serde_json::from_str(
            r#"{"labels":{"show_all_tabs":"Every","zoom_container":"Max","restore_container":"Restore"}}"#,
        )
        .unwrap();
        let alt = DockStyle::dark().with_patch(&alt_patch);
        assert_eq!(alt.labels.list_tabs.as_ref(), "Every");
        assert_eq!(alt.labels.maximize_panel.as_ref(), "Max");
        assert_eq!(alt.labels.restore_layout.as_ref(), "Restore");

        let empty = DockStylePatch::default();
        assert!(empty.is_empty());
        assert_eq!(serde_json::to_string(&empty).unwrap(), "{}");
    }

    #[gpui_kit::test]
    fn negative_and_extreme_title_heights_sanitize_while_zero_stays_headerless(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            let defaults = DockChromeMetrics::default();
            let mut neg = DockStyle::dark();
            neg.metrics.tab_bar_height = -12.0;
            neg.metrics.floating_title_height = -8.0;
            let resolved = ResolvedMetrics::new(neg, cx.theme());
            assert_eq!(resolved.metrics.tab_bar_height, defaults.tab_bar_height);
            assert_eq!(
                resolved.metrics.floating_title_height,
                defaults.floating_title_height
            );

            let mut huge = DockStyle::dark();
            huge.metrics.floating_title_height = 512.0;
            assert_eq!(
                ResolvedMetrics::new(huge, cx.theme())
                    .metrics
                    .floating_title_height,
                96.0
            );

            let mut zero = DockStyle::dark();
            zero.metrics.floating_title_height = 0.0;
            assert_eq!(
                ResolvedMetrics::new(zero, cx.theme())
                    .metrics
                    .floating_title_height,
                0.0
            );
        });
    }

    #[gpui_kit::test]
    fn pill_variant_derives_contrasting_primary_foreground_and_allows_explicit_override(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            let host = cx.theme();
            let skin = GpuiKitDockSkin::default().with_tab_variant(TabVariant::Pill);
            let resolved = skin.resolve_style(cx);
            assert_eq!(resolved.theme.tabs.active_ink, host.primary_foreground);
            assert_ne!(resolved.theme.tabs.active_ink, host.primary);

            let custom = gpui::hsla(0.15, 0.9, 0.5, 1.0);
            let mut patch = DockThemePatch::default();
            patch.tabs.active_ink = Some(custom);
            let overridden = skin.clone().with_theme_patch(patch).resolve_style(cx);
            assert_eq!(overridden.theme.tabs.active_ink, custom);

            let customizer_ink = gpui::hsla(0.75, 0.85, 0.6, 1.0);
            let customized = skin
                .with_theme_customizer(move |_, theme| theme.tabs.active_ink = customizer_ink)
                .resolve_style(cx);
            assert_eq!(customized.theme.tabs.active_ink, customizer_ink);
        });
    }

    #[test]
    fn concentric_radius_and_composited_contrast_follow_chrome_primitives() {
        let rect = dockspace::LogicalRect::new(0.0, 0.0, 20.0, 10.0).unwrap();
        assert_eq!(
            ResolvedMetrics::concentric_radius(px(8.0), px(2.0), rect),
            px(5.0)
        );
        assert_eq!(
            ResolvedMetrics::concentric_radius(px(f32::NAN), px(1.0), rect),
            px(0.0)
        );
        assert_eq!(
            ResolvedMetrics::concentric_radius(px(2.0), px(10.0), rect),
            px(0.0)
        );

        let dark_ink = gpui::hsla(0.0, 0.0, 0.08, 1.0);
        let dark_backdrop = color(0x12_16_1c);
        assert_eq!(
            contrast_foreground_for(gpui::white().opacity(0.9), dark_backdrop),
            dark_ink
        );
        assert_eq!(
            contrast_foreground_for(color(0x18_5c_c4), color(0xff_ff_ff)),
            gpui::white()
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn pin_labels_default_for_legacy_configs_and_indicator_enums_keep_wire_compat() {
        let legacy: DockSkinLabels = serde_json::from_str(r#"{"close_tab":"Dismiss"}"#).unwrap();
        assert_eq!(legacy.close_tab.as_ref(), "Dismiss");
        assert_eq!(legacy.pin_tab.as_ref(), "Pin Tab");
        assert_eq!(legacy.unpin_tab.as_ref(), "Unpin Tab");

        let patch: DockSkinLabelsPatch =
            serde_json::from_str(r#"{"pin_tab":"Keep Open","unpin_tab":"Allow Close"}"#).unwrap();
        assert!(!patch.is_empty());
        let mut labels = DockSkinLabels::default();
        labels.apply_patch(&patch);
        assert_eq!(labels.pin_tab.as_ref(), "Keep Open");
        assert_eq!(labels.unpin_tab.as_ref(), "Allow Close");

        for placement in [
            TabIndicatorPlacement::None,
            TabIndicatorPlacement::Top,
            TabIndicatorPlacement::Bottom,
        ] {
            let json = serde_json::to_string(&placement).unwrap();
            assert_eq!(
                serde_json::from_str::<TabIndicatorPlacement>(&json).unwrap(),
                placement
            );
        }
        for scope in [TabIndicatorScope::ActiveTab, TabIndicatorScope::TabBar] {
            let json = serde_json::to_string(&scope).unwrap();
            assert_eq!(
                serde_json::from_str::<TabIndicatorScope>(&json).unwrap(),
                scope
            );
        }
    }
}
