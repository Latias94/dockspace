use super::DockStyle;
use dockspace::LogicalRect;
use dockspace_chrome::TabStripConfig;
use gpui::FontWeight;

/// Edge for the selected tab marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TabIndicatorPlacement {
    /// Hide the marker.
    None,
    /// Top.
    Top,
    /// Bottom.
    Bottom,
}

/// Horizontal extent of the marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TabIndicatorScope {
    /// Active Tab.
    ActiveTab,
    /// Tab Bar.
    TabBar,
}

/// Outline of a tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TabShape {
    /// Flat.
    Flat,
    /// Top Rounded.
    TopRounded,
    /// Pill.
    Pill,
}

/// Sparse overrides for tab strip geometry in logical pixels.
#[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default, deny_unknown_fields))]
pub struct TabStripConfigPatch {
    /// Override for `min_tab_width`.
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub min_tab_width: Option<f64>,
    /// Override for `max_tab_width`.
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub max_tab_width: Option<f64>,
    /// Override for `tab_horizontal_padding`.
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub tab_horizontal_padding: Option<f64>,
    /// Override for `close_button_extent`.
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub close_button_extent: Option<f64>,
    /// Override for `reserve_close_slot`.
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub reserve_close_slot: Option<bool>,
    /// Override for `overflow_button_extent`.
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub overflow_button_extent: Option<f64>,
    /// Override for `spacing`.
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub spacing: Option<f64>,
    /// Override for `action_spacing`.
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub action_spacing: Option<f64>,
}
impl TabStripConfigPatch {
    /// Returns `true` when no tab-strip field is overridden.
    pub fn is_empty(&self) -> bool {
        self.min_tab_width.is_none()
            && self.max_tab_width.is_none()
            && self.tab_horizontal_padding.is_none()
            && self.close_button_extent.is_none()
            && self.reserve_close_slot.is_none()
            && self.overflow_button_extent.is_none()
            && self.spacing.is_none()
            && self.action_spacing.is_none()
    }

    fn apply_to(&self, strip: &mut TabStripConfig) {
        if let Some(value) = self.min_tab_width {
            strip.min_tab_width = value;
        }
        if let Some(value) = self.max_tab_width {
            strip.max_tab_width = value;
        }
        if let Some(value) = self.tab_horizontal_padding {
            strip.tab_horizontal_padding = value;
        }
        if let Some(value) = self.close_button_extent {
            strip.close_button_extent = value;
        }
        if let Some(value) = self.reserve_close_slot {
            strip.reserve_close_slot = value;
        }
        if let Some(value) = self.overflow_button_extent {
            strip.overflow_button_extent = value;
        }
        if let Some(value) = self.spacing {
            strip.spacing = value;
        }
        if let Some(value) = self.action_spacing {
            strip.action_spacing = value;
        }
    }
}

macro_rules! metrics {
    ($($field:ident: $ty:ty = $default:expr,)*) => {
        /// Chrome dimensions in logical pixels and visual options.
        #[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
        pub struct DockChromeMetrics {
            /// Sizing and overflow configuration used by the shared solver.
            pub tab_strip: TabStripConfig,
            $(#[doc = concat!(stringify!($field), " (default ", stringify!($default), ").")]
            pub $field: $ty,)*
        }
        impl Default for DockChromeMetrics {
            fn default() -> Self {
                Self { tab_strip: TabStripConfig::default(), $($field: $default,)* }
            }
        }
        /// Partial updates to chrome dimensions and visual options.
        #[non_exhaustive]
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default, deny_unknown_fields))]
        pub struct DockChromeMetricsPatch {
            /// Changes to strip sizing.
            #[cfg_attr(
                feature = "serde",
                serde(skip_serializing_if = "TabStripConfigPatch::is_empty")
            )]
            pub tab_strip: TabStripConfigPatch,
            $(#[doc = concat!("Override for ", stringify!($field), ".")]
            #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
            pub $field: Option<$ty>,)*
        }
        impl DockChromeMetricsPatch {
            /// Returns `true` when no metric field is overridden.
            pub fn is_empty(&self) -> bool {
                self.tab_strip.is_empty() $(&& self.$field.is_none())*
            }
        }
        impl DockChromeMetrics {
            /// Updates only the specified settings.
            pub fn apply_patch(&mut self, patch: &DockChromeMetricsPatch) {
                patch.tab_strip.apply_to(&mut self.tab_strip);
                $(if let Some(value) = patch.$field { self.$field = value; })*
            }
        }
    };
}
metrics! {
    tab_bar_height: f32 = 32.0,
    floating_title_height: f32 = 32.0,
    tab_indicator_placement: TabIndicatorPlacement = TabIndicatorPlacement::Top,
    tab_indicator_scope: TabIndicatorScope = TabIndicatorScope::ActiveTab,
    tab_indicator_thickness: f32 = 2.0,
    tab_indicator_inset_x: f32 = 0.0,
    show_unfocused_tab_indicator: bool = false,
    tab_shape: TabShape = TabShape::TopRounded,
    tab_radius: f32 = 4.0,
    tab_divider_inset_y: f32 = 7.0,
    tab_font_size: f32 = 12.0,
    active_tab_font_weight: FontWeight = FontWeight::MEDIUM,
    inactive_tab_font_weight: FontWeight = FontWeight::NORMAL,
    show_docked_focus_border: bool = false,
    show_headerless_focus_border: bool = true,
    container_radius: f32 = 0.0,
    card_radius: f32 = 6.0,
    island_radius: f32 = 6.0,
    floating_radius: f32 = 6.0,
    popup_radius: f32 = 6.0,
    guide_radius: f32 = 6.0,
    focus_border_width: f32 = 1.0,
    shadows_enabled: bool = true,
    splitter_pill_thickness: f32 = 3.0,
    splitter_pill_hover_length: f32 = 28.0,
    splitter_pill_active_length: f32 = 44.0,
}

impl DockChromeMetrics {
    pub(crate) fn tab_weight(&self, selected: bool) -> FontWeight {
        if selected {
            self.active_tab_font_weight
        } else {
            self.inactive_tab_font_weight
        }
    }
}

pub(crate) struct ResolvedMetrics;
impl ResolvedMetrics {
    pub(crate) fn resolve(mut style: DockStyle) -> DockStyle {
        fn bounded(value: f32, fallback: f32, maximum: f32) -> f32 {
            if value.is_finite() {
                value.clamp(0.0, maximum)
            } else {
                fallback
            }
        }
        fn non_negative_or_default(value: f32, fallback: f32, maximum: f32) -> f32 {
            if value.is_finite() && value >= 0.0 {
                value.min(maximum)
            } else {
                fallback
            }
        }
        let metrics = &mut style.metrics;
        let defaults = DockChromeMetrics::default();
        metrics.tab_bar_height =
            non_negative_or_default(metrics.tab_bar_height, defaults.tab_bar_height, 96.0);
        metrics.floating_title_height = non_negative_or_default(
            metrics.floating_title_height,
            defaults.floating_title_height,
            96.0,
        );
        metrics.tab_indicator_thickness = bounded(
            metrics.tab_indicator_thickness,
            defaults.tab_indicator_thickness,
            32.0,
        );
        metrics.tab_indicator_inset_x = bounded(
            metrics.tab_indicator_inset_x,
            defaults.tab_indicator_inset_x,
            512.0,
        );
        metrics.tab_radius = bounded(metrics.tab_radius, defaults.tab_radius, 64.0);
        metrics.tab_divider_inset_y = bounded(
            metrics.tab_divider_inset_y,
            defaults.tab_divider_inset_y,
            512.0,
        );
        metrics.tab_font_size =
            bounded(metrics.tab_font_size, defaults.tab_font_size, 128.0).max(1.0);
        metrics.container_radius =
            bounded(metrics.container_radius, defaults.container_radius, 64.0);
        metrics.card_radius = bounded(metrics.card_radius, defaults.card_radius, 64.0);
        metrics.island_radius = bounded(metrics.island_radius, defaults.island_radius, 64.0);
        metrics.floating_radius = bounded(metrics.floating_radius, defaults.floating_radius, 64.0);
        metrics.popup_radius = bounded(metrics.popup_radius, defaults.popup_radius, 64.0);
        metrics.guide_radius = bounded(metrics.guide_radius, defaults.guide_radius, 64.0);
        metrics.focus_border_width = bounded(
            metrics.focus_border_width,
            defaults.focus_border_width,
            32.0,
        );
        metrics.splitter_pill_thickness = bounded(
            metrics.splitter_pill_thickness,
            defaults.splitter_pill_thickness,
            32.0,
        );
        metrics.splitter_pill_hover_length = bounded(
            metrics.splitter_pill_hover_length,
            defaults.splitter_pill_hover_length,
            512.0,
        );
        metrics.splitter_pill_active_length = bounded(
            metrics.splitter_pill_active_length,
            defaults.splitter_pill_active_length,
            512.0,
        );
        for weight in [
            &mut metrics.active_tab_font_weight,
            &mut metrics.inactive_tab_font_weight,
        ] {
            weight.0 = bounded(weight.0, FontWeight::NORMAL.0, 900.0).max(100.0);
        }
        let strip = &mut metrics.tab_strip;
        for (value, fallback) in [
            (&mut strip.min_tab_width, defaults.tab_strip.min_tab_width),
            (&mut strip.max_tab_width, defaults.tab_strip.max_tab_width),
            (
                &mut strip.tab_horizontal_padding,
                defaults.tab_strip.tab_horizontal_padding,
            ),
            (
                &mut strip.close_button_extent,
                defaults.tab_strip.close_button_extent,
            ),
            (
                &mut strip.overflow_button_extent,
                defaults.tab_strip.overflow_button_extent,
            ),
            (&mut strip.spacing, defaults.tab_strip.spacing),
            (&mut strip.action_spacing, defaults.tab_strip.action_spacing),
        ] {
            *value = if value.is_finite() {
                value.clamp(0.0, 4096.0)
            } else {
                fallback
            };
        }
        strip.min_tab_width = strip.min_tab_width.max(1.0);
        strip.max_tab_width = strip.max_tab_width.max(strip.min_tab_width);
        style.theme.tabs.dragging_opacity = bounded(style.theme.tabs.dragging_opacity, 0.45, 1.0);
        style
    }

    pub(crate) fn radius(radius: f32, bounds: LogicalRect) -> f32 {
        radius
            .min((bounds.width().min(bounds.height()) * 0.5) as f32)
            .max(0.0)
    }

    pub(crate) fn inner(outer: f32, inset: f32) -> f32 {
        (outer - inset).max(0.0)
    }
}
