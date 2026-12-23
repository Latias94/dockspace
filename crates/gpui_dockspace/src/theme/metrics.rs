use super::DockStyle;
use dockspace::LogicalRect;
use dockspace_chrome::{
    TabStripConfig, concentric_inner_radius, sanitize_bounded_f32,
    sanitize_non_negative_or_default_f32,
};
use gpui::FontWeight;

pub use dockspace_chrome::{
    TabIndicatorPlacement, TabIndicatorScope, TabShape, TabStripConfigPatch,
};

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
        metrics.tab_indicator_thickness = sanitize_bounded_f32(
            metrics.tab_indicator_thickness,
            defaults.tab_indicator_thickness,
            0.0,
            32.0,
        );
        metrics.tab_indicator_inset_x = sanitize_bounded_f32(
            metrics.tab_indicator_inset_x,
            defaults.tab_indicator_inset_x,
            0.0,
            512.0,
        );
        metrics.tab_radius =
            sanitize_bounded_f32(metrics.tab_radius, defaults.tab_radius, 0.0, 64.0);
        metrics.tab_divider_inset_y = sanitize_bounded_f32(
            metrics.tab_divider_inset_y,
            defaults.tab_divider_inset_y,
            0.0,
            512.0,
        );
        metrics.tab_font_size =
            sanitize_bounded_f32(metrics.tab_font_size, defaults.tab_font_size, 1.0, 128.0);
        metrics.container_radius = sanitize_bounded_f32(
            metrics.container_radius,
            defaults.container_radius,
            0.0,
            64.0,
        );
        metrics.card_radius =
            sanitize_bounded_f32(metrics.card_radius, defaults.card_radius, 0.0, 64.0);
        metrics.island_radius =
            sanitize_bounded_f32(metrics.island_radius, defaults.island_radius, 0.0, 64.0);
        metrics.floating_radius =
            sanitize_bounded_f32(metrics.floating_radius, defaults.floating_radius, 0.0, 64.0);
        metrics.popup_radius =
            sanitize_bounded_f32(metrics.popup_radius, defaults.popup_radius, 0.0, 64.0);
        metrics.guide_radius =
            sanitize_bounded_f32(metrics.guide_radius, defaults.guide_radius, 0.0, 64.0);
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
            32.0,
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
        for weight in [
            &mut metrics.active_tab_font_weight,
            &mut metrics.inactive_tab_font_weight,
        ] {
            weight.0 = sanitize_bounded_f32(weight.0, FontWeight::NORMAL.0, 100.0, 900.0);
        }
        metrics.tab_strip = metrics
            .tab_strip
            .sanitized(defaults.tab_strip, 4096.0, 4096.0, 1.0);
        style.theme.tabs.dragging_opacity =
            sanitize_bounded_f32(style.theme.tabs.dragging_opacity, 0.45, 0.0, 1.0);
        style
    }

    pub(crate) fn radius(radius: f32, bounds: LogicalRect) -> f32 {
        concentric_inner_radius(f64::from(radius), 0.0, bounds) as f32
    }

    pub(crate) fn inner_radius(outer: f32, inset: f32, bounds: LogicalRect) -> f32 {
        concentric_inner_radius(f64::from(outer), f64::from(inset), bounds) as f32
    }
}
