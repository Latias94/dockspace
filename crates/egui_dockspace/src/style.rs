//! Theme-adaptive visual styling and sizing metrics for [`crate::EguiDockWorkspace`].

use dockspace_chrome::TabStripConfig;
use egui::{Color32, CornerRadius, Stroke, Visuals};

/// Complete visual palette and layout sizing configuration for `egui_dockspace`.
///
/// Construct via [`Self::from_visuals`] each frame to follow `egui`'s dark/light theme
/// automatically, or customize individual colors, radii, and chrome dimensions.
#[derive(Clone, Debug, PartialEq)]
pub struct EguiDockStyle {
    /// Tab bar height in logical egui points.
    pub tab_bar_height: f32,
    /// Contained floating window title bar height in logical egui points.
    pub floating_title_height: f32,
    /// Border thickness around docked containers and floating frames.
    pub border_width: f32,
    /// Corner radius for docked containers.
    pub container_corner_radius: CornerRadius,
    /// Corner radius for contained floating windows.
    pub floating_corner_radius: CornerRadius,
    /// Horizontal tab strip sizing passed to `dockspace_chrome::SolvedTabStrip`.
    pub tab_strip: TabStripConfig,
    /// Show quick Float and Pop Out buttons in addition to the panel actions menu.
    pub show_inline_float_buttons: bool,
    /// Draw a four-sided accent outline around focused docked containers.
    ///
    /// Defaults to `false`. Docked tab groups indicate focus with a 2-point top accent
    /// on the selected tab and focused/unfocused tab colors. Set this to `true` to add
    /// the outline using [`Self::focused_border_color`]. Focused bare panes, tab groups
    /// with hidden headers, and contained floating windows use that color in either mode.
    pub show_docked_focus_border: bool,
    /// Background color of the workspace backdrop behind splits and empty surfaces.
    pub workspace_bg: Color32,
    /// Pane content background color.
    pub pane_bg: Color32,
    /// Tab bar header background color.
    pub tab_bar_bg: Color32,
    /// Selected tab background color.
    pub tab_active_bg: Color32,
    /// Hovered inactive tab background color.
    pub tab_hover_bg: Color32,
    /// Primary text color (active tabs, headings).
    pub text_active: Color32,
    /// Secondary text color (inactive tabs, subtle buttons).
    pub text_inactive: Color32,
    /// Unsaved-changes indicator on a tab.
    pub dirty_indicator_color: Color32,
    /// Accent color (selected tab indicator bar, drop preview, active guide button).
    pub accent: Color32,
    /// Subtle divider & container border stroke.
    pub border_color: Color32,
    /// Focused container accent border color.
    pub focused_border_color: Color32,
    /// Splitter / junction hover highlight color.
    pub splitter_hover: Color32,
    /// Contained floating title bar background color.
    pub floating_title_bg: Color32,
    /// Contained floating shadow fill color.
    pub floating_shadow: Color32,
    /// Collapsed edge dock strip background color.
    pub collapsed_strip_bg: Color32,
    /// Translucent drop preview fill color.
    pub drop_preview_fill: Color32,
    /// Drop guide button background (idle).
    pub guide_bg: Color32,
    /// Drop guide button background (hovered).
    pub guide_hover_bg: Color32,
    /// Floating drag preview ghost fill color.
    pub float_preview_fill: Color32,
    /// Floating drag preview ghost border color.
    pub float_preview_stroke: Color32,
}

impl EguiDockStyle {
    /// Derives a crisp theme-aware palette matching `visuals` (`dark_mode` or light mode).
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
        if visuals.dark_mode {
            Self {
                tab_bar_height: 30.0,
                floating_title_height: 28.0,
                border_width: 1.0,
                container_corner_radius: CornerRadius::ZERO,
                floating_corner_radius: CornerRadius::same(8),
                tab_strip: TabStripConfig {
                    min_tab_width: 76.0,
                    max_tab_width: 210.0,
                    tab_horizontal_padding: 20.0,
                    close_button_extent: 18.0,
                    reserve_close_slot: true,
                    overflow_button_extent: 22.0,
                    spacing: 2.0,
                    action_spacing: 0.0,
                },
                show_inline_float_buttons: false,
                show_docked_focus_border: false,
                workspace_bg: Color32::from_rgb(18, 20, 26),
                pane_bg: Color32::from_rgb(24, 27, 34),
                tab_bar_bg: Color32::from_rgb(20, 23, 30),
                tab_active_bg: Color32::from_rgb(31, 35, 45),
                tab_hover_bg: Color32::from_rgb(36, 41, 52),
                text_active: Color32::from_rgb(235, 239, 248),
                text_inactive: Color32::from_rgb(154, 163, 180),
                dirty_indicator_color: Color32::from_rgb(248, 184, 81),
                accent,
                border_color: Color32::from_rgb(44, 49, 62),
                focused_border_color: accent,
                splitter_hover: accent,
                floating_title_bg: Color32::from_rgb(34, 38, 49),
                floating_shadow: Color32::from_rgba_unmultiplied(0, 0, 0, 110),
                collapsed_strip_bg: Color32::from_rgb(22, 25, 33),
                drop_preview_fill: translucent(accent, 58),
                guide_bg: Color32::from_rgba_unmultiplied(28, 32, 42, 230),
                guide_hover_bg: translucent(accent, 230),
                float_preview_fill: translucent(
                    Color32::from_rgb(24, 27, 34).lerp_to_gamma(accent, 0.17),
                    180,
                ),
                float_preview_stroke: accent,
            }
        } else {
            Self {
                tab_bar_height: 30.0,
                floating_title_height: 28.0,
                border_width: 1.0,
                container_corner_radius: CornerRadius::ZERO,
                floating_corner_radius: CornerRadius::same(8),
                tab_strip: TabStripConfig {
                    min_tab_width: 76.0,
                    max_tab_width: 210.0,
                    tab_horizontal_padding: 20.0,
                    close_button_extent: 18.0,
                    reserve_close_slot: true,
                    overflow_button_extent: 22.0,
                    spacing: 2.0,
                    action_spacing: 0.0,
                },
                show_inline_float_buttons: false,
                show_docked_focus_border: false,
                workspace_bg: Color32::from_rgb(232, 236, 243),
                pane_bg: Color32::from_rgb(250, 251, 253),
                tab_bar_bg: Color32::from_rgb(238, 241, 247),
                tab_active_bg: Color32::from_rgb(255, 255, 255),
                tab_hover_bg: Color32::from_rgb(226, 232, 242),
                text_active: Color32::from_rgb(24, 30, 42),
                text_inactive: Color32::from_rgb(95, 105, 124),
                dirty_indicator_color: Color32::from_rgb(170, 98, 23),
                accent,
                border_color: Color32::from_rgb(206, 213, 226),
                focused_border_color: accent,
                splitter_hover: accent,
                floating_title_bg: Color32::from_rgb(233, 237, 245),
                floating_shadow: Color32::from_rgba_unmultiplied(15, 23, 42, 42),
                collapsed_strip_bg: Color32::from_rgb(236, 240, 247),
                drop_preview_fill: translucent(accent, 44),
                guide_bg: Color32::from_rgba_unmultiplied(248, 250, 253, 236),
                guide_hover_bg: translucent(accent, 228),
                float_preview_fill: translucent(
                    Color32::from_rgb(250, 251, 253).lerp_to_gamma(accent, 0.11),
                    195,
                ),
                float_preview_stroke: accent,
            }
        }
    }

    /// Returns a standard border stroke using [`Self::border_width`] and [`Self::border_color`].
    #[must_use]
    pub const fn border_stroke(&self) -> Stroke {
        Stroke {
            width: self.border_width,
            color: self.border_color,
        }
    }

    pub(crate) fn selected_tab_colors(&self, focused: bool) -> (Color32, Color32) {
        if focused {
            (self.tab_active_bg, self.text_active)
        } else {
            (
                self.tab_bar_bg.lerp_to_gamma(self.tab_active_bg, 0.55),
                self.text_inactive.lerp_to_gamma(self.text_active, 0.36),
            )
        }
    }
}

fn translucent(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

impl Default for EguiDockStyle {
    fn default() -> Self {
        Self::from_visuals(&Visuals::dark())
    }
}
