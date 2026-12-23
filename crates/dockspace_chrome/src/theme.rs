//! Shared tab chrome visual enums, finite metric sanitizers, and framework-agnostic theme tokens.

use crate::color::{Srgba8, is_dark_srgb};

/// Edge where the active-tab accent indicator is rendered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TabIndicatorPlacement {
    /// Hide the active-tab indicator.
    None,
    /// Render the indicator along the top edge.
    #[default]
    Top,
    /// Render the indicator along the bottom edge.
    Bottom,
}

/// Horizontal span covered by the active-tab indicator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TabIndicatorScope {
    /// Span only the selected tab.
    ActiveTab,
    /// Span the full tab bar header.
    #[default]
    TabBar,
}

/// Corner contour style of individual tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TabShape {
    /// Sharp rectangular tabs.
    #[default]
    Flat,
    /// Tabs rounded on their top corners.
    TopRounded,
    /// Fully rounded pill tabs.
    Pill,
}

/// Clamps finite `value` into `[min, max]`, falling back to `fallback` clamped to the same
/// bounds when `value` is non-finite (or to the lower bound when `fallback` is also non-finite).
#[must_use]
pub fn sanitize_bounded_f32(value: f32, fallback: f32, min: f32, max: f32) -> f32 {
    if min.is_finite() && max.is_finite() {
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        if value.is_finite() {
            value.clamp(lo, hi)
        } else if fallback.is_finite() {
            fallback.clamp(lo, hi)
        } else {
            lo
        }
    } else if fallback.is_finite() {
        fallback
    } else {
        0.0
    }
}

/// Clamps finite `value` into `[min, max]`, falling back to `fallback` clamped to the same
/// bounds when `value` is non-finite (or to the lower bound when `fallback` is also non-finite).
#[must_use]
pub fn sanitize_bounded_f64(value: f64, fallback: f64, min: f64, max: f64) -> f64 {
    if min.is_finite() && max.is_finite() {
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        if value.is_finite() {
            value.clamp(lo, hi)
        } else if fallback.is_finite() {
            fallback.clamp(lo, hi)
        } else {
            lo
        }
    } else if fallback.is_finite() {
        fallback
    } else {
        0.0
    }
}

/// Accepts finite non-negative `value` capped at `max`, falling back to `fallback` clamped into
/// `[0.0, max]` for negative or non-finite values (or `0.0` when `fallback` is also non-finite).
#[must_use]
pub fn sanitize_non_negative_or_default_f32(value: f32, fallback: f32, max: f32) -> f32 {
    if max.is_finite() && max >= 0.0 {
        if value.is_finite() && value >= 0.0 {
            value.min(max)
        } else if fallback.is_finite() {
            fallback.clamp(0.0, max)
        } else {
            0.0
        }
    } else if fallback.is_finite() && fallback >= 0.0 {
        fallback
    } else {
        0.0
    }
}

/// Thirteen framework-agnostic seed colors from which [`SemanticThemeTokens`] are derived.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct PaletteSeeds {
    /// Gutter behind panels.
    pub backdrop: Srgba8,
    /// Workspace and pane background.
    pub surface: Srgba8,
    /// Tab bar, menu, and window chrome background.
    pub chrome: Srgba8,
    /// Raised menus, floating titles, and islands.
    pub elevated: Srgba8,
    /// Selected tab background.
    pub selected: Srgba8,
    /// Interactive hover background.
    pub hover: Srgba8,
    /// Foreground for primary text and controls.
    pub text: Srgba8,
    /// Foreground for secondary text and hints.
    pub muted: Srgba8,
    /// Borders, dividers, and frame outlines.
    pub border: Srgba8,
    /// Active indicators, focus borders, and drop guides.
    pub accent: Srgba8,
    /// Foreground rendered over solid accent fills.
    pub on_accent: Srgba8,
    /// Unsaved changes and actionable warnings.
    pub warning: Srgba8,
    /// Destructive actions and invalid drop feedback.
    pub danger: Srgba8,
}

impl PaletteSeeds {
    /// Dark slate palette with a blue accent.
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            backdrop: Srgba8::rgb(0x08, 0x0c, 0x13),
            surface: Srgba8::rgb(0x12, 0x17, 0x22),
            chrome: Srgba8::rgb(0x1a, 0x22, 0x30),
            elevated: Srgba8::rgb(0x21, 0x2c, 0x3d),
            selected: Srgba8::rgb(0x26, 0x34, 0x49),
            hover: Srgba8::rgb(0x30, 0x3f, 0x54),
            text: Srgba8::rgb(0xe6, 0xed, 0xf8),
            muted: Srgba8::rgb(0x9a, 0xac, 0xc4),
            border: Srgba8::rgb(0x36, 0x46, 0x5e),
            accent: Srgba8::rgb(0x80, 0xc6, 0xff),
            on_accent: Srgba8::rgb(0x0c, 0x24, 0x42),
            warning: Srgba8::rgb(0xf2, 0xbe, 0x73),
            danger: Srgba8::rgb(0xff, 0x9a, 0xa2),
        }
    }

    /// Light slate palette with a blue accent.
    #[must_use]
    pub const fn light() -> Self {
        Self {
            backdrop: Srgba8::rgb(0xcf, 0xda, 0xea),
            surface: Srgba8::rgb(0xf8, 0xfa, 0xff),
            chrome: Srgba8::rgb(0xea, 0xf0, 0xf8),
            elevated: Srgba8::rgb(0xff, 0xff, 0xff),
            selected: Srgba8::rgb(0xd8, 0xe7, 0xf9),
            hover: Srgba8::rgb(0xc9, 0xdb, 0xf1),
            text: Srgba8::rgb(0x18, 0x27, 0x41),
            muted: Srgba8::rgb(0x4e, 0x61, 0x7c),
            border: Srgba8::rgb(0xb5, 0xc4, 0xd9),
            accent: Srgba8::rgb(0x20, 0x5b, 0xad),
            on_accent: Srgba8::rgb(0xf8, 0xfa, 0xff),
            warning: Srgba8::rgb(0x94, 0x5b, 0x12),
            danger: Srgba8::rgb(0xb2, 0x31, 0x45),
        }
    }

    /// Whether the pane surface seed is perceptually dark.
    #[must_use]
    pub const fn is_dark(self) -> bool {
        is_dark_srgb(self.surface.r, self.surface.g, self.surface.b)
    }

    /// Derives the complete 7-group [`SemanticThemeTokens`] set from these seeds.
    #[must_use]
    pub fn derive_tokens(self) -> SemanticThemeTokens {
        let secondary = self.text.lerp(self.muted, 0.4);
        let splitter_idle = self.border.lerp(self.chrome, 0.25);
        SemanticThemeTokens {
            surfaces: SurfaceThemeTokens {
                backdrop: self.backdrop,
                pane: self.surface,
                card: self.surface,
                empty_central: self.surface,
                empty_surface: self.surface,
                empty_hint_ink: self.muted,
                border: self.border,
                focused_border: self.accent,
                focus_ring: self.accent,
            },
            tabs: TabBarThemeTokens {
                bar_bg: self.chrome,
                bar_border: self.border,
                divider: self.border.with_opacity(0.7),
                active_bg: self.selected,
                active_ink: self.text,
                active_border: self.border,
                active_indicator: self.accent,
                unfocused_active_bg: self.surface,
                unfocused_active_ink: secondary,
                unfocused_active_border: self.border.with_opacity(0.6),
                unfocused_indicator: self.muted,
                inactive_bg: self.chrome,
                inactive_ink: self.muted,
                hover_bg: self.hover,
                hover_ink: self.text,
                dirty_dot: self.warning,
                close_ink: self.muted,
                close_hover_bg: self.danger.with_opacity(0.17),
                close_hover_ink: self.danger,
                control_ink: self.text,
                control_disabled_ink: self.muted.with_opacity(0.48),
                control_hover_bg: self.hover,
                dragging_opacity: 0.45,
            },
            splitters: SplitterThemeTokens {
                idle: splitter_idle,
                hover: self.accent.with_opacity(0.75),
                active: self.accent,
                junction_hover: self.accent.with_opacity(0.75),
                junction_active: self.accent,
            },
            drawers: DrawerThemeTokens {
                strip_bg: self.chrome,
                strip_hover_bg: self.hover,
                strip_border: self.border,
                strip_ink: self.muted,
                strip_icon_ink: self.muted,
                strip_badge_bg: self.selected,
                strip_badge_ink: self.text,
                island_bg: self.elevated,
                island_border: self.border,
                mode_pill_bg: self.chrome,
                mode_pill_border: self.border,
            },
            floating: FloatingThemeTokens {
                bg: self.surface,
                title_bg_frontmost: self.chrome,
                title_ink_frontmost: self.text,
                title_bg_inactive: self.surface,
                title_ink_inactive: self.muted,
                title_border: self.border,
                border_frontmost: self.accent.with_opacity(0.65),
                border_inactive: self.border,
            },
            overlays: OverlayThemeTokens {
                drop_preview_fill: self.accent.with_opacity(0.19),
                drop_preview_border: self.accent,
                floating_preview_fill: self.surface.with_opacity(0.76),
                floating_preview_title_bg: self.chrome.with_opacity(0.92),
                floating_preview_title_ink: self.text,
                floating_preview_border: self.accent,
                floating_preview_badge_bg: self.accent.with_opacity(0.18),
                floating_preview_badge_ink: self.accent,
                tab_caret: self.accent,
                tab_header_wash: self.accent.with_opacity(0.08),
                tab_dwell_bar: self.accent,
                compass_plate_bg: self.chrome.with_opacity(0.95),
                compass_plate_border: self.border,
                guide_bg: self.selected,
                guide_ink: self.muted,
                guide_border: self.border,
                guide_active_bg: self.accent,
                guide_active_ink: self.on_accent,
                guide_active_border: self.accent,
                guide_outer_bg: self.chrome,
                guide_outer_border: self.border,
                drag_pill_bg: self.elevated.with_opacity(0.98),
                drag_pill_ink: self.text,
                drag_pill_border: self.border,
                drag_pill_hint_ink: self.muted,
                rejected_bg: self.chrome,
                rejected_ink: self.danger,
                rejected_border: self.danger,
            },
            popups: PopupThemeTokens {
                bg: self.elevated,
                border: self.border,
                item_ink: self.text,
                item_disabled_ink: self.muted.with_opacity(0.6),
                item_hover_bg: self.hover,
                item_selected_bg: self.selected,
                separator: self.border,
                tooltip_bg: self.elevated,
                tooltip_border: self.border,
                tooltip_ink: self.text,
            },
        }
    }
}

impl Default for PaletteSeeds {
    fn default() -> Self {
        Self::dark()
    }
}

/// Semantic colors for workspace surfaces and borders.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct SurfaceThemeTokens {
    /// Gutter behind panels.
    pub backdrop: Srgba8,
    /// Pane body background.
    pub pane: Srgba8,
    /// Card container background.
    pub card: Srgba8,
    /// Empty central anchor background.
    pub empty_central: Srgba8,
    /// Empty surface background.
    pub empty_surface: Srgba8,
    /// Placeholder hint text color.
    pub empty_hint_ink: Srgba8,
    /// Default container border color.
    pub border: Srgba8,
    /// Focused container border color.
    pub focused_border: Srgba8,
    /// Keyboard focus ring color.
    pub focus_ring: Srgba8,
}

impl Default for SurfaceThemeTokens {
    fn default() -> Self {
        PaletteSeeds::dark().derive_tokens().surfaces
    }
}

/// Semantic colors for tab bars and individual tabs.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct TabBarThemeTokens {
    /// Tab bar background.
    pub bar_bg: Srgba8,
    /// Tab bar bottom/outer border.
    pub bar_border: Srgba8,
    /// Divider line between inactive tabs.
    pub divider: Srgba8,
    /// Selected tab background in the focused group.
    pub active_bg: Srgba8,
    /// Selected tab foreground in the focused group.
    pub active_ink: Srgba8,
    /// Selected tab outline in the focused group.
    pub active_border: Srgba8,
    /// Active accent indicator bar.
    pub active_indicator: Srgba8,
    /// Selected tab background in an unfocused group.
    pub unfocused_active_bg: Srgba8,
    /// Selected tab foreground in an unfocused group.
    pub unfocused_active_ink: Srgba8,
    /// Selected tab outline in an unfocused group.
    pub unfocused_active_border: Srgba8,
    /// Accent indicator bar in an unfocused group.
    pub unfocused_indicator: Srgba8,
    /// Unselected tab background.
    pub inactive_bg: Srgba8,
    /// Unselected tab foreground.
    pub inactive_ink: Srgba8,
    /// Hovered tab background.
    pub hover_bg: Srgba8,
    /// Hovered tab foreground.
    pub hover_ink: Srgba8,
    /// Unsaved/dirty indicator dot.
    pub dirty_dot: Srgba8,
    /// Idle close button foreground.
    pub close_ink: Srgba8,
    /// Hovered close button background.
    pub close_hover_bg: Srgba8,
    /// Hovered close button foreground.
    pub close_hover_ink: Srgba8,
    /// Header control button foreground.
    pub control_ink: Srgba8,
    /// Disabled header control button foreground.
    pub control_disabled_ink: Srgba8,
    /// Hovered header control button background.
    pub control_hover_bg: Srgba8,
    /// Opacity multiplier applied to the tab being dragged (`0.0..=1.0`).
    pub dragging_opacity: f32,
}

impl Default for TabBarThemeTokens {
    fn default() -> Self {
        PaletteSeeds::dark().derive_tokens().tabs
    }
}

/// Semantic colors for splitters and multi-arm junctions.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct SplitterThemeTokens {
    /// Resting splitter divider color.
    pub idle: Srgba8,
    /// Hovered splitter highlight.
    pub hover: Srgba8,
    /// Actively dragged splitter highlight.
    pub active: Srgba8,
    /// Hovered junction highlight.
    pub junction_hover: Srgba8,
    /// Actively dragged junction highlight.
    pub junction_active: Srgba8,
}

impl Default for SplitterThemeTokens {
    fn default() -> Self {
        PaletteSeeds::dark().derive_tokens().splitters
    }
}

/// Semantic colors for edge drawers, collapsed strips, and island overlays.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct DrawerThemeTokens {
    /// Collapsed edge strip background.
    pub strip_bg: Srgba8,
    /// Hovered collapsed edge strip background.
    pub strip_hover_bg: Srgba8,
    /// Collapsed edge strip border.
    pub strip_border: Srgba8,
    /// Collapsed edge strip text color.
    pub strip_ink: Srgba8,
    /// Collapsed edge strip icon color.
    pub strip_icon_ink: Srgba8,
    /// Collapsed edge strip count badge background.
    pub strip_badge_bg: Srgba8,
    /// Collapsed edge strip count badge text color.
    pub strip_badge_ink: Srgba8,
    /// Elevated island drawer background.
    pub island_bg: Srgba8,
    /// Elevated island drawer border.
    pub island_border: Srgba8,
    /// Fallback mode-toggle pill background.
    pub mode_pill_bg: Srgba8,
    /// Fallback mode-toggle pill border.
    pub mode_pill_border: Srgba8,
}

impl Default for DrawerThemeTokens {
    fn default() -> Self {
        PaletteSeeds::dark().derive_tokens().drawers
    }
}

/// Semantic colors for contained floating windows.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct FloatingThemeTokens {
    /// Floating frame body background.
    pub bg: Srgba8,
    /// Frontmost floating title bar background.
    pub title_bg_frontmost: Srgba8,
    /// Frontmost floating title bar foreground.
    pub title_ink_frontmost: Srgba8,
    /// Background floating title bar fill.
    pub title_bg_inactive: Srgba8,
    /// Background floating title bar foreground.
    pub title_ink_inactive: Srgba8,
    /// Divider under the floating title bar.
    pub title_border: Srgba8,
    /// Frontmost floating frame outline.
    pub border_frontmost: Srgba8,
    /// Background floating frame outline.
    pub border_inactive: Srgba8,
}

impl Default for FloatingThemeTokens {
    fn default() -> Self {
        PaletteSeeds::dark().derive_tokens().floating
    }
}

/// Semantic colors for drag previews, compass drop guides, and tab carets.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct OverlayThemeTokens {
    /// Dock drop preview fill.
    pub drop_preview_fill: Srgba8,
    /// Dock drop preview border.
    pub drop_preview_border: Srgba8,
    /// Contained floating drag preview fill.
    pub floating_preview_fill: Srgba8,
    /// Contained floating drag preview title bar fill.
    pub floating_preview_title_bg: Srgba8,
    /// Contained floating drag preview title text.
    pub floating_preview_title_ink: Srgba8,
    /// Contained floating drag preview border.
    pub floating_preview_border: Srgba8,
    /// Contained floating drag preview badge fill.
    pub floating_preview_badge_bg: Srgba8,
    /// Contained floating drag preview badge text.
    pub floating_preview_badge_ink: Srgba8,
    /// Tab insertion caret bar.
    pub tab_caret: Srgba8,
    /// Subtle tint over the hovered tab header during a drag.
    pub tab_header_wash: Srgba8,
    /// Dwell progress bar on an inactive hovered tab.
    pub tab_dwell_bar: Srgba8,
    /// Drop compass backing plate fill.
    pub compass_plate_bg: Srgba8,
    /// Drop compass backing plate border.
    pub compass_plate_border: Srgba8,
    /// Idle drop-guide button fill.
    pub guide_bg: Srgba8,
    /// Idle drop-guide icon color.
    pub guide_ink: Srgba8,
    /// Idle drop-guide button border.
    pub guide_border: Srgba8,
    /// Hovered/active drop-guide button fill.
    pub guide_active_bg: Srgba8,
    /// Hovered/active drop-guide icon color.
    pub guide_active_ink: Srgba8,
    /// Hovered/active drop-guide button border.
    pub guide_active_border: Srgba8,
    /// Outer root-edge drop-guide fill.
    pub guide_outer_bg: Srgba8,
    /// Outer root-edge drop-guide border.
    pub guide_outer_border: Srgba8,
    /// Floating drag status pill background.
    pub drag_pill_bg: Srgba8,
    /// Floating drag status pill primary text.
    pub drag_pill_ink: Srgba8,
    /// Floating drag status pill border.
    pub drag_pill_border: Srgba8,
    /// Floating drag status pill secondary hint text.
    pub drag_pill_hint_ink: Srgba8,
    /// Rejected drop feedback fill.
    pub rejected_bg: Srgba8,
    /// Rejected drop feedback text.
    pub rejected_ink: Srgba8,
    /// Rejected drop feedback border.
    pub rejected_border: Srgba8,
}

impl Default for OverlayThemeTokens {
    fn default() -> Self {
        PaletteSeeds::dark().derive_tokens().overlays
    }
}

/// Semantic colors for overflow popups, context menus, and tooltips.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct PopupThemeTokens {
    /// Popup surface background.
    pub bg: Srgba8,
    /// Popup outer border.
    pub border: Srgba8,
    /// Enabled menu item text.
    pub item_ink: Srgba8,
    /// Disabled menu item text.
    pub item_disabled_ink: Srgba8,
    /// Hovered or keyboard-highlighted menu item background.
    pub item_hover_bg: Srgba8,
    /// Selected row background.
    pub item_selected_bg: Srgba8,
    /// Horizontal rule between menu sections.
    pub separator: Srgba8,
    /// Tooltip background.
    pub tooltip_bg: Srgba8,
    /// Tooltip border.
    pub tooltip_border: Srgba8,
    /// Tooltip text.
    pub tooltip_ink: Srgba8,
}

impl Default for PopupThemeTokens {
    fn default() -> Self {
        PaletteSeeds::dark().derive_tokens().popups
    }
}

/// Complete framework-agnostic semantic color token bundle in straight-alpha [`Srgba8`].
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
#[non_exhaustive]
pub struct SemanticThemeTokens {
    /// Surface and border colors.
    pub surfaces: SurfaceThemeTokens,
    /// Tab bar and tab colors.
    pub tabs: TabBarThemeTokens,
    /// Splitter and junction colors.
    pub splitters: SplitterThemeTokens,
    /// Edge drawer and island colors.
    pub drawers: DrawerThemeTokens,
    /// Contained floating frame colors.
    pub floating: FloatingThemeTokens,
    /// Drag preview and compass guide colors.
    pub overlays: OverlayThemeTokens,
    /// Popup menu and tooltip colors.
    pub popups: PopupThemeTokens,
}

impl SemanticThemeTokens {
    /// Default dark semantic tokens.
    #[must_use]
    pub fn dark() -> Self {
        PaletteSeeds::dark().derive_tokens()
    }

    /// Default light semantic tokens.
    #[must_use]
    pub fn light() -> Self {
        PaletteSeeds::light().derive_tokens()
    }

    /// Whether the pane surface is perceptually dark.
    #[must_use]
    pub const fn is_dark(&self) -> bool {
        is_dark_srgb(
            self.surfaces.pane.r,
            self.surfaces.pane.g,
            self.surfaces.pane.b,
        )
    }
}

impl Default for SemanticThemeTokens {
    fn default() -> Self {
        Self::dark()
    }
}
