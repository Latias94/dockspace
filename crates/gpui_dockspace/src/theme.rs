use dockspace_chrome::{
    color::{Srgba8, is_dark_hsla},
    theme::PaletteSeeds,
};
use gpui::{Hsla, SharedString, rgba};

fn srgba_to_hsla(color: Srgba8) -> Hsla {
    rgba(u32::from_be_bytes(color.to_array())).into()
}

/// Application colors from which the component tokens are derived.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DockPalette {
    /// Gutter behind panels.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub backdrop: Hsla,
    /// Workspace and panel background.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub surface: Hsla,
    /// Tab bar, menu, and window chrome background.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub chrome: Hsla,
    /// Raised menus and islands.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub elevated: Hsla,
    /// Selected tab background.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub selected: Hsla,
    /// Interactive hover background.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub hover: Hsla,
    /// Foreground for primary text and controls.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub text: Hsla,
    /// Foreground for secondary text and hints.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub muted: Hsla,
    /// Borders, dividers, and frame outlines.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub border: Hsla,
    /// Active indicators and drop guides.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub accent: Hsla,
    /// Text on solid accent surfaces.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub on_accent: Hsla,
    /// Unsaved changes and other actionable warnings.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub warning: Hsla,
    /// Destructive actions and invalid drop feedback.
    #[cfg_attr(feature = "serde", serde(with = "color"))]
    pub danger: Hsla,
}

impl DockPalette {
    fn from_seeds(seeds: PaletteSeeds) -> Self {
        Self {
            backdrop: srgba_to_hsla(seeds.backdrop),
            elevated: srgba_to_hsla(seeds.elevated),
            surface: srgba_to_hsla(seeds.surface),
            chrome: srgba_to_hsla(seeds.chrome),
            selected: srgba_to_hsla(seeds.selected),
            hover: srgba_to_hsla(seeds.hover),
            text: srgba_to_hsla(seeds.text),
            muted: srgba_to_hsla(seeds.muted),
            border: srgba_to_hsla(seeds.border),
            accent: srgba_to_hsla(seeds.accent),
            on_accent: srgba_to_hsla(seeds.on_accent),
            warning: srgba_to_hsla(seeds.warning),
            danger: srgba_to_hsla(seeds.danger),
        }
    }

    /// Dark slate theme with a blue accent.
    pub fn dark() -> Self {
        Self::from_seeds(PaletteSeeds::dark())
    }

    /// Light slate theme with a blue accent.
    pub fn light() -> Self {
        Self::from_seeds(PaletteSeeds::light())
    }

    /// Whether the surface uses a dark background.
    pub fn is_dark(self) -> bool {
        is_dark_hsla(self.surface.l)
    }
}

impl Default for DockPalette {
    fn default() -> Self {
        Self::dark()
    }
}

mod metrics;
pub use metrics::*;

#[cfg(feature = "serde")]
mod color {
    use dockspace_chrome::color::parse_css_hex;
    use gpui::Hsla;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Color {
        Channels([f32; 4]),
        Hex(String),
    }

    impl Color {
        fn resolve<E: serde::de::Error>(self) -> Result<Hsla, E> {
            match self {
                Self::Channels([h, s, l, a]) => Ok(Hsla { h, s, l, a }),
                Self::Hex(raw) => parse_css_hex(raw.trim())
                    .map(super::srgba_to_hsla)
                    .map_err(E::custom),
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
        Color::deserialize(deserializer)?.resolve()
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
        Option::<Color>::deserialize(deserializer)?
            .map(Color::resolve)
            .transpose()
    }
}

macro_rules! tokens {
    ($name:ident, $patch:ident, $group:ident { $($field:ident,)* } $(, $opacity:ident)?) => {
        #[doc = concat!("Semantic colors for ", stringify!($group), ".")]
        #[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
        pub struct $name {
            $(#[doc = concat!("Color for ", stringify!($field), ".")]
            #[cfg_attr(feature = "serde", serde(with = "color"))]
            pub $field: Hsla,)*
            $(/// Opacity of the tab at its drag origin.
            pub $opacity: f32,)?
        }
        impl Default for $name {
            fn default() -> Self { DockTheme::dark().$group }
        }
        #[doc = concat!("Sparse overrides for ", stringify!($name), ".")]
        #[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default, deny_unknown_fields))]
        pub struct $patch {
            $(#[doc = concat!("Override for ", stringify!($field), ".")]
            #[cfg_attr(feature = "serde", serde(serialize_with = "color::serialize_option", deserialize_with = "color::deserialize_option", skip_serializing_if = "Option::is_none"))]
            pub $field: Option<Hsla>,)*
            $(/// Opacity override for dragged tabs.
            #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
            pub $opacity: Option<f32>,)?
        }
        impl $patch {
            /// Returns `true` when no token in this group is overridden.
            pub fn is_empty(&self) -> bool {
                $(self.$field.is_none() &&)* $(self.$opacity.is_none() &&)? true
            }
        }
        impl $name {
            /// Applies only the supplied overrides.
            pub fn apply_patch(&mut self, patch: &$patch) {
                $(if let Some(value) = patch.$field { self.$field = value; })*
                $(if let Some(value) = patch.$opacity { self.$opacity = value; })?
            }
        }
    };
}

tokens!(
    SurfaceTokens,
    SurfaceTokensPatch,
    surfaces {
        backdrop,
        pane,
        card,
        empty_central,
        empty_surface,
        empty_hint_ink,
        border,
        focused_border,
        focus_ring,
    }
);
tokens!(
    TabBarTokens,
    TabBarTokensPatch,
    tabs {
        bar_bg,
        bar_border,
        divider,
        active_bg,
        active_ink,
        active_border,
        active_indicator,
        unfocused_active_bg,
        unfocused_active_ink,
        unfocused_active_border,
        unfocused_indicator,
        inactive_bg,
        inactive_ink,
        hover_bg,
        hover_ink,
        dirty_dot,
        close_ink,
        close_hover_bg,
        close_hover_ink,
        control_ink,
        control_disabled_ink,
        control_hover_bg,
    },
    dragging_opacity
);
tokens!(
    SplitterTokens,
    SplitterTokensPatch,
    splitters {
        idle,
        hover,
        active,
        junction_hover,
        junction_active,
    }
);
tokens!(
    DrawerTokens,
    DrawerTokensPatch,
    drawers {
        strip_bg,
        strip_hover_bg,
        strip_border,
        strip_ink,
        strip_icon_ink,
        strip_badge_bg,
        strip_badge_ink,
        island_bg,
        island_border,
        mode_pill_bg,
        mode_pill_border,
    }
);
tokens!(
    FloatingTokens,
    FloatingTokensPatch,
    floating {
        bg,
        title_bg_frontmost,
        title_ink_frontmost,
        title_bg_inactive,
        title_ink_inactive,
        title_border,
        border_frontmost,
        border_inactive,
    }
);
tokens!(
    OverlayTokens,
    OverlayTokensPatch,
    overlays {
        drop_preview_fill,
        drop_preview_border,
        floating_preview_fill,
        floating_preview_title_bg,
        floating_preview_title_ink,
        floating_preview_border,
        floating_preview_badge_bg,
        floating_preview_badge_ink,
        tab_caret,
        tab_header_wash,
        tab_dwell_bar,
        compass_plate_bg,
        compass_plate_border,
        guide_bg,
        guide_ink,
        guide_border,
        guide_active_bg,
        guide_active_ink,
        guide_active_border,
        guide_outer_bg,
        guide_outer_border,
        drag_pill_bg,
        drag_pill_ink,
        drag_pill_border,
        drag_pill_hint_ink,
        rejected_bg,
        rejected_ink,
        rejected_border,
    }
);
tokens!(
    PopupTokens,
    PopupTokensPatch,
    popups {
        bg,
        border,
        item_ink,
        item_disabled_ink,
        item_hover_bg,
        item_selected_bg,
        separator,
        tooltip_bg,
        tooltip_border,
        tooltip_ink,
    }
);

/// Semantic colors consumed by the docking chrome.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DockTheme {
    /// Colors for surfaces.
    pub surfaces: SurfaceTokens,
    /// Colors for tabs.
    pub tabs: TabBarTokens,
    /// Colors for splitters.
    pub splitters: SplitterTokens,
    /// Colors for drawers.
    pub drawers: DrawerTokens,
    /// Colors for floating.
    pub floating: FloatingTokens,
    /// Colors for overlays.
    pub overlays: OverlayTokens,
    /// Colors for popups.
    pub popups: PopupTokens,
}

/// Partial updates to semantic colors.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default, deny_unknown_fields))]
pub struct DockThemePatch {
    /// Overrides for surfaces.
    #[cfg_attr(
        feature = "serde",
        serde(skip_serializing_if = "SurfaceTokensPatch::is_empty")
    )]
    pub surfaces: SurfaceTokensPatch,
    /// Overrides for tabs.
    #[cfg_attr(
        feature = "serde",
        serde(skip_serializing_if = "TabBarTokensPatch::is_empty")
    )]
    pub tabs: TabBarTokensPatch,
    /// Overrides for splitters.
    #[cfg_attr(
        feature = "serde",
        serde(skip_serializing_if = "SplitterTokensPatch::is_empty")
    )]
    pub splitters: SplitterTokensPatch,
    /// Overrides for drawers.
    #[cfg_attr(
        feature = "serde",
        serde(skip_serializing_if = "DrawerTokensPatch::is_empty")
    )]
    pub drawers: DrawerTokensPatch,
    /// Overrides for floating.
    #[cfg_attr(
        feature = "serde",
        serde(skip_serializing_if = "FloatingTokensPatch::is_empty")
    )]
    pub floating: FloatingTokensPatch,
    /// Overrides for overlays.
    #[cfg_attr(
        feature = "serde",
        serde(skip_serializing_if = "OverlayTokensPatch::is_empty")
    )]
    pub overlays: OverlayTokensPatch,
    /// Overrides for popups.
    #[cfg_attr(
        feature = "serde",
        serde(skip_serializing_if = "PopupTokensPatch::is_empty")
    )]
    pub popups: PopupTokensPatch,
}

impl DockThemePatch {
    /// Returns `true` when no token group has any override.
    pub fn is_empty(&self) -> bool {
        self.surfaces.is_empty()
            && self.tabs.is_empty()
            && self.splitters.is_empty()
            && self.drawers.is_empty()
            && self.floating.is_empty()
            && self.overlays.is_empty()
            && self.popups.is_empty()
    }
}

impl Default for DockTheme {
    fn default() -> Self {
        Self::dark()
    }
}

impl DockTheme {
    /// Dark slate theme.
    pub fn dark() -> Self {
        Self::from_palette(DockPalette::dark())
    }
    /// Light slate theme.
    pub fn light() -> Self {
        Self::from_palette(DockPalette::light())
    }
    /// Derives all tokens after application overrides have been made.
    pub fn from_palette(palette: DockPalette) -> Self {
        let secondary = Hsla {
            l: palette.text.l * 0.6 + palette.muted.l * 0.4,
            ..palette.text
        };
        let line = Hsla {
            l: palette.border.l * 0.75 + palette.chrome.l * 0.25,
            ..palette.border
        };
        Self {
            surfaces: SurfaceTokens {
                backdrop: palette.backdrop,
                pane: palette.surface,
                card: palette.surface,
                empty_central: palette.surface,
                empty_surface: palette.surface,
                empty_hint_ink: palette.muted,
                border: palette.border,
                focused_border: palette.accent,
                focus_ring: palette.accent,
            },
            tabs: TabBarTokens {
                bar_bg: palette.chrome,
                bar_border: palette.border,
                divider: palette.border.opacity(0.7),
                active_bg: palette.selected,
                active_ink: palette.text,
                active_border: palette.border,
                active_indicator: palette.accent,
                unfocused_active_bg: palette.surface,
                unfocused_active_ink: secondary,
                unfocused_active_border: palette.border.opacity(0.6),
                unfocused_indicator: palette.muted,
                inactive_bg: palette.chrome,
                inactive_ink: palette.muted,
                hover_bg: palette.hover,
                hover_ink: palette.text,
                dirty_dot: palette.warning,
                close_ink: palette.muted,
                close_hover_bg: palette.danger.opacity(0.17),
                close_hover_ink: palette.danger,
                control_ink: palette.text,
                control_disabled_ink: palette.muted.opacity(0.48),
                control_hover_bg: palette.hover,
                dragging_opacity: 0.45,
            },
            splitters: SplitterTokens {
                idle: line,
                hover: palette.accent.opacity(0.75),
                active: palette.accent,
                junction_hover: palette.accent.opacity(0.75),
                junction_active: palette.accent,
            },
            drawers: DrawerTokens {
                strip_bg: palette.chrome,
                strip_hover_bg: palette.hover,
                strip_border: palette.border,
                strip_ink: palette.muted,
                strip_icon_ink: palette.muted,
                strip_badge_bg: palette.selected,
                strip_badge_ink: palette.text,
                island_bg: palette.elevated,
                island_border: palette.border,
                mode_pill_bg: palette.chrome,
                mode_pill_border: palette.border,
            },
            floating: FloatingTokens {
                bg: palette.surface,
                title_bg_frontmost: palette.chrome,
                title_ink_frontmost: palette.text,
                title_bg_inactive: palette.surface,
                title_ink_inactive: palette.muted,
                title_border: palette.border,
                border_frontmost: palette.accent.opacity(0.65),
                border_inactive: palette.border,
            },
            overlays: OverlayTokens {
                drop_preview_fill: palette.accent.opacity(0.19),
                drop_preview_border: palette.accent,
                floating_preview_fill: palette.surface.opacity(0.76),
                floating_preview_title_bg: palette.chrome.opacity(0.92),
                floating_preview_title_ink: palette.text,
                floating_preview_border: palette.accent,
                floating_preview_badge_bg: palette.accent.opacity(0.18),
                floating_preview_badge_ink: palette.accent,
                tab_caret: palette.accent,
                tab_header_wash: palette.accent.opacity(0.08),
                tab_dwell_bar: palette.accent,
                compass_plate_bg: palette.chrome.opacity(0.95),
                compass_plate_border: palette.border,
                guide_bg: palette.selected,
                guide_ink: palette.muted,
                guide_border: palette.border,
                guide_active_bg: palette.accent,
                guide_active_ink: palette.on_accent,
                guide_active_border: palette.accent,
                guide_outer_bg: palette.chrome,
                guide_outer_border: palette.border,
                drag_pill_bg: palette.elevated.opacity(0.98),
                drag_pill_ink: palette.text,
                drag_pill_border: palette.border,
                drag_pill_hint_ink: palette.muted,
                rejected_bg: palette.chrome,
                rejected_ink: palette.danger,
                rejected_border: palette.danger,
            },
            popups: PopupTokens {
                bg: palette.elevated,
                border: palette.border,
                item_ink: palette.text,
                item_disabled_ink: palette.muted.opacity(0.6),
                item_hover_bg: palette.hover,
                item_selected_bg: palette.selected,
                separator: palette.border,
                tooltip_bg: palette.elevated,
                tooltip_border: palette.border,
                tooltip_ink: palette.text,
            },
        }
    }
    /// Whether pane backgrounds are dark.
    pub fn is_dark(&self) -> bool {
        is_dark_hsla(self.surfaces.pane.l)
    }
    /// Edits the final semantic tokens.
    #[must_use]
    pub fn customize(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
    /// Updates the supplied tokens in place.
    pub fn apply_patch(&mut self, patch: &DockThemePatch) {
        self.surfaces.apply_patch(&patch.surfaces);
        self.tabs.apply_patch(&patch.tabs);
        self.splitters.apply_patch(&patch.splitters);
        self.drawers.apply_patch(&patch.drawers);
        self.floating.apply_patch(&patch.floating);
        self.overlays.apply_patch(&patch.overlays);
        self.popups.apply_patch(&patch.popups);
    }
    /// Returns the theme with the supplied overrides.
    #[must_use]
    pub fn with_patch(mut self, patch: &DockThemePatch) -> Self {
        self.apply_patch(patch);
        self
    }
}

macro_rules! labels {
    ($(#[doc = $doc:literal] $field:ident $(($($alias:literal),+))?: $default:literal,)*) => {
        /// User-facing labels for the built-in skin and native window titles.
        #[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
        pub struct DockSkinLabels {
            $(#[doc = $doc]
            $($(#[cfg_attr(feature = "serde", serde(alias = $alias))])+)?
            pub $field: SharedString,)*
        }

        impl Default for DockSkinLabels {
            fn default() -> Self {
                Self { $($field: $default.into(),)* }
            }
        }

        /// Partial replacements for localized labels.
        #[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default, deny_unknown_fields))]
        pub struct DockSkinLabelsPatch {
            $(#[doc = $doc]
            $($(#[cfg_attr(feature = "serde", serde(alias = $alias))])+)?
            #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
            pub $field: Option<SharedString>,)*
        }
        impl DockSkinLabelsPatch {
            /// Returns `true` when no label is overridden.
            pub fn is_empty(&self) -> bool {
                $(self.$field.is_none() &&)* true
            }
        }
        impl DockSkinLabels {
            /// Replaces the specified labels, including empty strings.
            pub fn apply_patch(&mut self, patch: &DockSkinLabelsPatch) {
                $(if let Some(value) = &patch.$field { self.$field.clone_from(value); })*
            }
        }
    };
}

labels! {
    /// Pin this tab to the leading edge of its tab bar.
    pin_tab: "Pin Tab",
    /// Unpin this pinned tab.
    unpin_tab: "Unpin Tab",
    /// Close one panel, frame, or surface.
    close: "Close",
    /// Close the other members of a tab container.
    close_other_tabs: "Close Other Tabs",
    /// Close the members physically to the right of this tab.
    close_tabs_to_right: "Close Tabs to the Right",
    /// Close every closable member of this tab group.
    close_all_tabs: "Close All Tabs",
    /// Move this tab into a pane to the right.
    split_right: "Split Right",
    /// Move this tab into a pane below.
    split_down: "Split Down",
    /// Open the active panel's actions menu.
    panel_actions: "Panel Actions",
    /// Move a panel or frame into a native window.
    pop_out: "Pop Out",
    /// Move a panel into a contained floating frame.
    float: "Float",
    /// Expand the current container to fill the docking area.
    zoom("maximize_panel", "zoom_container"): "Zoom",
    /// Restore the unzoomed layout.
    unzoom("restore_layout", "restore_container"): "Restore",
    /// Return a floating frame to the dock.
    dock_back: "Dock Back",
    /// Return a pop-out to the primary window.
    dock_back_to_main: "Dock Back to Main Window",
    /// Scroll the strip toward its first tab.
    scroll_backward: "Previous Tabs",
    /// Scroll the strip toward its last tab.
    scroll_forward: "More Tabs",
    /// Open the scrollable tab list.
    tab_list("list_tabs", "show_all_tabs"): "All Tabs",
    /// Open a collapsed drawer.
    open_drawer: "Open Drawer",
    /// Collapse an open drawer.
    collapse_drawer: "Collapse Drawer",
    /// Switch a reserved drawer to an elevated overlay.
    island_drawer: "Show as Island",
    /// Reserve space for an overlay drawer.
    dock_drawer: "Dock Drawer",
    /// Hint shown in an empty central tabs area.
    empty_central: "Drop a tab here",
    /// Hint shown on an empty docking surface.
    empty_surface: "Drop a panel here",
    /// Hint shown where the panel registration is missing.
    missing_panel: "Panel unavailable",
    /// Placeholder in a pane whose view is reserved by a tear-off preview.
    dragging_out: "Dragging out…",
    /// Fallback label for an untitled nested layout tab.
    layout: "Layout",
    /// Default native pop-out title.
    window: "Dockspace",
    /// Fallback title for a contained frame or a multi-panel preview.
    floating: "Floating Panels",
    /// Name used while dragging a tab group.
    group: "Group",
    /// Hint describing the modifier for floating a drag source.
    float_hint: "Shift: Float",
    /// Hint shown before Shift is pressed in Shift-to-dock mode.
    dock_hint: "Shift: Dock",
    /// Hint shown while Shift is held in Shift-to-dock mode.
    release_shift_to_float_hint: "Release Shift: Float",
    /// Feedback for a drag without an allowed drop target.
    drop_not_allowed: "Drop not allowed",
}

/// Complete chrome style shared across all surfaces.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DockStyle {
    /// Component colors.
    pub theme: DockTheme,
    /// Visual dimensions and typography.
    pub metrics: DockChromeMetrics,
    /// Localized chrome strings.
    pub labels: DockSkinLabels,
}

/// Partial changes to a workspace style.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default, deny_unknown_fields))]
pub struct DockStylePatch {
    /// Color overrides.
    #[cfg_attr(
        feature = "serde",
        serde(skip_serializing_if = "DockThemePatch::is_empty")
    )]
    pub theme: DockThemePatch,
    /// Geometry overrides.
    #[cfg_attr(
        feature = "serde",
        serde(skip_serializing_if = "DockChromeMetricsPatch::is_empty")
    )]
    pub metrics: DockChromeMetricsPatch,
    /// Label overrides.
    #[cfg_attr(
        feature = "serde",
        serde(skip_serializing_if = "DockSkinLabelsPatch::is_empty")
    )]
    pub labels: DockSkinLabelsPatch,
}

impl DockStylePatch {
    /// Returns `true` when no style override is set.
    pub fn is_empty(&self) -> bool {
        self.theme.is_empty() && self.metrics.is_empty() && self.labels.is_empty()
    }
}

impl DockStyle {
    /// Default dark style.
    pub fn dark() -> Self {
        Self::default()
    }
    /// Default light style.
    pub fn light() -> Self {
        Self::from_palette(DockPalette::light())
    }
    /// Creates a style from the host's colors.
    pub fn from_palette(palette: DockPalette) -> Self {
        Self {
            theme: DockTheme::from_palette(palette),
            ..Self::default()
        }
    }
    /// Edits the derived style.
    #[must_use]
    pub fn customize(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }
    /// Applies only the specified changes.
    pub fn apply_patch(&mut self, patch: &DockStylePatch) {
        self.theme.apply_patch(&patch.theme);
        self.metrics.apply_patch(&patch.metrics);
        self.labels.apply_patch(&patch.labels);
    }
    /// Returns the style with the supplied overrides applied.
    #[must_use]
    pub fn with_patch(mut self, patch: &DockStylePatch) -> Self {
        self.apply_patch(patch);
        self
    }
}

#[cfg(all(test, feature = "serde"))]
mod tests {
    use super::*;

    #[test]
    fn hex_color_deserialization_trims_surrounding_whitespace() {
        let patch: DockStylePatch = serde_json::from_str(
            r#"{"theme":{"surfaces":{"pane":" #f5f5f5ff "},"tabs":{"hover_bg":"\t#0f8\n"}}}"#,
        )
        .expect("whitespace-padded CSS hex should deserialize cleanly");
        assert_eq!(
            patch.theme.surfaces.pane,
            Some(Hsla::from(rgba(0xf5f5_f5ff)))
        );
        assert_eq!(
            patch.theme.tabs.hover_bg,
            Some(Hsla::from(rgba(0x00ff_88ff)))
        );
    }
}
