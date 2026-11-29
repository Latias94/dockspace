//! Theme-relative tab recipes, separate from application visual overrides.

use egui::{Color32, CornerRadius, Stroke, Visuals};

use super::DockStyle;

/// Theme-relative tab appearance.
///
/// Use [`DockStyle::apply_tab_preset`] to set the palette, background insets,
/// corner radii and selected outline treatment. Assign [`DockStyle::tab_preset`]
/// directly to change the palette alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TabStylePreset {
    /// Flat tabs with egui interaction colors and no default outlines.
    Dockspace,
    /// Inset rounded tabs with a quiet fill and a fine selected outline.
    #[default]
    Rounded,
    /// Square tabs whose selected outline opens into the pane below.
    EguiTiles,
}

impl DockStyle {
    /// Applies a tab recipe's palette, background shape and selected outline.
    ///
    /// Docking geometry, close and grip visibility, and explicit visual
    /// overrides retain their values. The palette follows the current Ui theme.
    pub fn apply_tab_preset(&mut self, preset: TabStylePreset) {
        self.tab_preset = preset;
        self.tab_connect_to_pane = preset == TabStylePreset::EguiTiles;
        self.tab_corner_radius = if preset == TabStylePreset::Rounded {
            CornerRadius::same(6)
        } else {
            CornerRadius::ZERO
        };
        self.tab_background_inset = if preset == TabStylePreset::Rounded {
            egui::Vec2::splat(2.0)
        } else {
            egui::Vec2::ZERO
        };
    }
}

pub(super) struct TabPalette {
    pub fill: Color32,
    pub hover_fill: Color32,
    pub active_fill: Color32,
    pub active_stroke: Stroke,
    pub bar_stroke: Stroke,
    pub text_color: Color32,
    pub active_text_color: Color32,
}

impl TabStylePreset {
    pub(super) fn palette(self, visuals: &Visuals, bar_fill: Color32) -> TabPalette {
        let mut palette = TabPalette {
            fill: Color32::TRANSPARENT,
            hover_fill: visuals.widgets.hovered.weak_bg_fill,
            active_fill: visuals.panel_fill,
            active_stroke: Stroke::NONE,
            bar_stroke: Stroke::NONE,
            text_color: visuals.widgets.inactive.fg_stroke.color,
            active_text_color: visuals.widgets.active.fg_stroke.color,
        };
        match self {
            Self::Dockspace => {}
            Self::Rounded => {
                let accent = visuals.selection.bg_fill;
                palette.active_fill = visuals.panel_fill.lerp_to_gamma(accent, 0.2);
                palette.hover_fill = bar_fill
                    .lerp_to_gamma(visuals.panel_fill, 0.6)
                    .lerp_to_gamma(accent, 0.08);
                palette.active_stroke = Stroke::new(
                    1.0,
                    accent.lerp_to_gamma(visuals.selection.stroke.color, 0.55),
                );
                palette.active_text_color = visuals.strong_text_color();
            }
            Self::EguiTiles => {
                palette.hover_fill = Color32::TRANSPARENT;
                palette.active_stroke = visuals.selection.stroke;
                palette.bar_stroke =
                    Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color);
                palette.text_color = visuals.widgets.noninteractive.fg_stroke.color;
            }
        }
        palette
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DockDensity, DockFrameVisuals, TabCloseVisibility, TabGroupGripVisibility};

    #[test]
    fn switching_tab_recipes_retains_application_overrides_and_non_tab_configuration() {
        let mut style = DockStyle {
            splitter_thickness: 3.0,
            minimum_pane_size: egui::vec2(200.0, 100.0),
            floating_title_height: 36.0,
            ..Default::default()
        };
        style.visuals.tab_active_fill = Some(Color32::MAGENTA);
        style.visuals.tab_selected_overline = Some(Stroke::NONE);
        style.visuals.tab_bar_stroke = Some(Stroke::NONE);
        style.visuals.floating = DockFrameVisuals {
            fill: Some(Color32::RED),
            ..Default::default()
        };
        let overrides = style.visuals.clone();
        let original = style.clone();
        for preset in [
            TabStylePreset::Rounded,
            TabStylePreset::EguiTiles,
            TabStylePreset::Dockspace,
        ] {
            style.apply_tab_preset(preset);
            assert_eq!(style.validate(), Ok(()));
            assert_eq!(style.visuals, overrides);
            assert_eq!(style.splitter_thickness, original.splitter_thickness);
            assert_eq!(style.minimum_pane_size, original.minimum_pane_size);
            assert_eq!(style.floating_title_height, original.floating_title_height);
            for theme in [Visuals::light(), Visuals::dark()] {
                let resolved = style.resolved_visuals(&theme);
                assert_eq!(resolved.tab_active_fill, Color32::MAGENTA);
                assert_eq!(resolved.tab_selected_overline, Stroke::NONE);
                assert_eq!(resolved.tab_bar_stroke, Stroke::NONE);
                assert_eq!(
                    resolved.splitter_color,
                    DockStyle::default().resolved_visuals(&theme).splitter_color
                );
            }
        }
    }

    #[test]
    fn applying_tab_presets_preserves_font_derived_geometry() {
        let context = egui::Context::default();
        context.global_style_mut(|style| {
            style.override_font_id = Some(egui::FontId::proportional(32.0));
        });
        context
            .run_ui(egui::RawInput::default(), |ui| {
                for density in [DockDensity::Compact, DockDensity::Comfortable] {
                    let mut style = DockStyle::from_egui_with_density(ui, density);
                    style.tab_group_grip_visibility = TabGroupGripVisibility::Hidden;
                    style.tab_close_visibility = TabCloseVisibility::Hovered;
                    let geometry = style.presentation_config().unwrap();
                    let grip_extent = style.tab_group_grip_extent;
                    let icon_size = style.tab_close_icon_size;
                    for preset in [
                        TabStylePreset::Dockspace,
                        TabStylePreset::EguiTiles,
                        TabStylePreset::Rounded,
                    ] {
                        style.apply_tab_preset(preset);
                        assert_eq!(style.tab_preset, preset);
                        assert_eq!(style.presentation_config().unwrap(), geometry);
                        assert_eq!(style.tab_group_grip_extent.to_bits(), grip_extent.to_bits());
                        assert_eq!(style.tab_close_icon_size.to_bits(), icon_size.to_bits());
                        assert_eq!(style.tab_close_visibility, TabCloseVisibility::Hovered);
                    }
                }
            })
            .drop_without_applying_deltas();
    }
}
