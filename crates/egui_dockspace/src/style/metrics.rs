#[cfg(feature = "serde")]
use super::wire;
use super::{CornerRadius, TabStripConfig};
use dockspace_chrome::{
    sanitize_bounded_f32, sanitize_bounded_f64, sanitize_non_negative_or_default_f32,
};

pub use dockspace_chrome::{
    TabIndicatorPlacement, TabIndicatorScope, TabShape, TabStripConfigPatch as EguiTabStripPatch,
};

macro_rules! metrics {
    ( $( $field:ident: $ty:ty $(=> $adapter:literal, $optional:literal)? = $value:expr, )* @strip { $( $slot:ident: $slot_ty:ty = $size:expr, )* } ) => {
        /// Dock chrome dimensions in logical points and rendering options.
        #[derive(Clone, Debug, PartialEq)]
        #[non_exhaustive]
#[cfg_attr(feature="serde", derive(serde::Serialize, serde::Deserialize), serde(default))]
        pub struct EguiDockMetrics {
            $(#[doc = stringify!($field)]
            $(#[cfg_attr(feature="serde", serde(with=$adapter))])?
            pub $field: $ty,)*
            /// Sizing for the shared tab-strip solver.
            #[cfg_attr(feature = "serde", serde(with = "wire::tab_strip"))]
            pub tab_strip: TabStripConfig,
        }
        impl Default for EguiDockMetrics {
            fn default() -> Self { Self { $($field: $value,)* tab_strip: TabStripConfig { $($slot: $size,)* } } }
        }
        /// Sparse chrome dimensions and options.
        #[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
#[cfg_attr(feature="serde", derive(serde::Serialize, serde::Deserialize), serde(default, deny_unknown_fields))]
        pub struct EguiDockMetricsPatch {
            $(#[doc = stringify!($field)]
            #[cfg_attr(feature="serde", serde(skip_serializing_if="Option::is_none"))]
            $(#[cfg_attr(feature="serde", serde(with=$optional))])?
            pub $field: Option<$ty>,)*
            /// Overrides individual solver dimensions.
            #[cfg_attr(feature="serde", serde(skip_serializing_if="Option::is_none"))]
            pub tab_strip: Option<EguiTabStripPatch>,
        }
        impl EguiDockMetrics {
            /// Updates individual options and solver dimensions.
            pub fn apply_patch(&mut self, patch: &EguiDockMetricsPatch) {
                $(if let Some(value) = patch.$field { self.$field = value; })*
                if let Some(strip) = &patch.tab_strip {
                    self.tab_strip.apply_patch(strip);
                }
            }
        }
    };
}
metrics! {
    tab_bar_height: f32 = 30.0,
    floating_title_height: f32 = 28.0,
    border_width: f32 = 1.0,
    focus_border_width: f32 = 1.0,
    tab_indicator_placement: TabIndicatorPlacement = TabIndicatorPlacement::Top,
    tab_indicator_scope: TabIndicatorScope = TabIndicatorScope::ActiveTab,
    tab_indicator_thickness: f32 = 2.0,
    tab_indicator_inset_x: f32 = 0.0,
    show_unfocused_tab_indicator: bool = false,
    tab_shape: TabShape = TabShape::TopRounded,
    tab_radius: CornerRadius => "wire::radius", "wire::radius::optional" = CornerRadius::same(3),
    tab_divider_inset_y: f32 = 7.0,
    tab_font_size: f32 = 13.0,
    show_inline_float_buttons: bool = false,
    show_docked_focus_border: bool = false,
    show_headerless_focus_border: bool = true,
    container_radius: CornerRadius => "wire::radius", "wire::radius::optional" = CornerRadius::ZERO,
    card_radius: CornerRadius => "wire::radius", "wire::radius::optional" = CornerRadius::same(6),
    island_radius: CornerRadius => "wire::radius", "wire::radius::optional" = CornerRadius::same(6),
    floating_radius: CornerRadius => "wire::radius", "wire::radius::optional" = CornerRadius::same(8),
    popup_radius: CornerRadius => "wire::radius", "wire::radius::optional" = CornerRadius::same(6),
    guide_radius: CornerRadius => "wire::radius", "wire::radius::optional" = CornerRadius::same(6),
    shadows_enabled: bool = true,
    splitter_pill_thickness: f32 = 2.5,
    splitter_pill_hover_length: f32 = 28.0,
    splitter_pill_active_length: f32 = 44.0,
    @strip {
        min_tab_width: f64 = 76.0,
        max_tab_width: f64 = 210.0,
        pinned_min_tab_width: Option<f64> = None,
        pinned_max_tab_width: Option<f64> = None,
        tab_horizontal_padding: f64 = 20.0,
        close_button_extent: f64 = 18.0,
        reserve_close_slot: bool = true,
        overflow_button_extent: f64 = 22.0,
        spacing: f64 = 2.0,
        action_spacing: f64 = 0.0,
        leading_slot_spacing: f64 = 4.0,
        status_slot_spacing: f64 = 4.0,
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct ResolvedMetrics(pub EguiDockMetrics);

impl ResolvedMetrics {
    pub fn new(mut metrics: EguiDockMetrics) -> Self {
        let defaults = EguiDockMetrics::default();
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
        metrics.border_width =
            sanitize_bounded_f32(metrics.border_width, defaults.border_width, 0.0, 16.0);
        metrics.focus_border_width = sanitize_bounded_f32(
            metrics.focus_border_width,
            defaults.focus_border_width,
            0.0,
            16.0,
        );
        metrics.tab_indicator_thickness = sanitize_bounded_f32(
            metrics.tab_indicator_thickness,
            defaults.tab_indicator_thickness,
            0.0,
            16.0,
        );
        metrics.tab_indicator_inset_x = sanitize_bounded_f32(
            metrics.tab_indicator_inset_x,
            defaults.tab_indicator_inset_x,
            0.0,
            256.0,
        );
        metrics.tab_divider_inset_y = sanitize_bounded_f32(
            metrics.tab_divider_inset_y,
            defaults.tab_divider_inset_y,
            0.0,
            256.0,
        );
        metrics.tab_font_size =
            sanitize_bounded_f32(metrics.tab_font_size, defaults.tab_font_size, 1.0, 96.0);
        metrics.splitter_pill_thickness = sanitize_bounded_f32(
            metrics.splitter_pill_thickness,
            defaults.splitter_pill_thickness,
            0.0,
            16.0,
        );
        metrics.splitter_pill_hover_length = sanitize_bounded_f32(
            metrics.splitter_pill_hover_length,
            defaults.splitter_pill_hover_length,
            0.0,
            256.0,
        );
        metrics.splitter_pill_active_length = sanitize_bounded_f32(
            metrics.splitter_pill_active_length,
            defaults.splitter_pill_active_length,
            0.0,
            256.0,
        );
        metrics.tab_strip = metrics
            .tab_strip
            .sanitized(defaults.tab_strip, 4096.0, 256.0, 0.0);
        Self(metrics)
    }

    pub fn radius(radius: CornerRadius, bounds: egui::Rect, inset: f32) -> CornerRadius {
        let inset = sanitize_bounded_f64(f64::from(inset), 0.0, 0.0, f64::MAX);
        let Ok(bounds) = dockspace::LogicalRect::new(
            0.0,
            0.0,
            f64::from(bounds.width()).max(0.0),
            f64::from(bounds.height()).max(0.0),
        ) else {
            return CornerRadius::ZERO;
        };
        let max_u8 = (0.5 * bounds.width().min(bounds.height())).floor();
        let inner = |corner: u8| {
            dockspace_chrome::concentric_inner_radius(f64::from(corner), inset, bounds)
                .round()
                .min(max_u8)
                .clamp(0.0, f64::from(u8::MAX)) as u8
        };
        CornerRadius {
            nw: inner(radius.nw),
            ne: inner(radius.ne),
            sw: inner(radius.sw),
            se: inner(radius.se),
        }
    }
}

impl EguiDockMetrics {
    pub(crate) fn pill_length(&self, active: bool) -> f32 {
        if active {
            self.splitter_pill_active_length
        } else {
            self.splitter_pill_hover_length
        }
    }
}
