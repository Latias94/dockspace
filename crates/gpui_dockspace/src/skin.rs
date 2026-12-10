use dockspace::{
    DockSide, DropGuideButton, ItemId, LayoutDirection, SolvedEdgeDock, SolvedFloating,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _, Pixels,
    SharedString, Styled as _, div, px,
};

use crate::{DockSkinLabels, DockTheme};

pub use dockspace_chrome::TabStripConfig;

/// Data passed to the skin for one tab.
pub struct TabChrome {
    /// Panel title or named layout label.
    pub title: SharedString,
    /// Optional application-supplied icon.
    pub icon: Option<AnyElement>,
    /// Whether this tab is currently selected.
    pub selected: bool,
    /// Direction of the surrounding tab strip.
    pub direction: LayoutDirection,
    /// Space reserved for the close affordance at the trailing edge.
    pub close_extent: Pixels,
}

/// Identifies the hint rendered within a panel or an empty surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockHint {
    /// Central tabs container without visible members.
    EmptyCentral,
    /// Surface without a main root.
    EmptySurface,
    /// A pane whose application view is unavailable.
    MissingPanel(ItemId),
    /// The panel's view is reserved for the provisional preview.
    DraggingOut,
}

/// Visuals and metrics for the docking chrome.
///
/// The workspace composes these elements and owns the interaction targets. Override individual
/// methods to restyle chrome while keeping the built-in layout and gestures. Elements should fill
/// their offered bounds. An occluding element intentionally blocks targeting behind it.
pub trait DockChromeSkin: 'static {
    /// Height reserved by each visible tab bar.
    fn tab_bar_height(&self) -> Pixels {
        px(32.0)
    }

    /// Height of a floating frame title bar.
    fn floating_title_height(&self) -> Pixels {
        px(32.0)
    }

    /// Geometry settings for tabs and overflow controls.
    fn tab_strip_config(&self) -> TabStripConfig {
        TabStripConfig::default()
    }

    /// Text size used for tab rendering and label measurement.
    fn tab_text_size(&self) -> Pixels {
        px(12.0)
    }

    /// Renders a tab bar background.
    fn render_tab_bar(&self, theme: DockTheme) -> AnyElement {
        div()
            .size_full()
            .bg(theme.chrome)
            .border_b_1()
            .border_color(theme.border)
            .into_any_element()
    }

    /// Renders a tab within its full, possibly clipped allocation.
    fn render_tab(&self, tab: TabChrome, theme: DockTheme) -> AnyElement {
        let leading = px(self.tab_strip_config().tab_horizontal_padding as f32 * 0.5);
        let trailing = leading + tab.close_extent;
        let (left, right) = match tab.direction {
            LayoutDirection::Ltr => (leading, trailing),
            LayoutDirection::Rtl => (trailing, leading),
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .gap_1()
            .pl(left)
            .pr(right)
            .border_b_2()
            .border_color(if tab.selected {
                theme.accent
            } else {
                theme.chrome
            })
            .bg(if tab.selected {
                theme.selected
            } else {
                theme.chrome
            })
            .hover(move |style| style.bg(theme.hover))
            .text_size(self.tab_text_size())
            .text_color(if tab.selected {
                theme.text
            } else {
                theme.muted
            })
            .children(tab.icon)
            .child(div().min_w_0().truncate().child(tab.title))
            .into_any_element()
    }

    /// Renders a labeled button. `glyph` may be a short label or a symbol.
    fn render_control(&self, glyph: SharedString, enabled: bool, theme: DockTheme) -> AnyElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .text_size(px(12.0))
            .text_color(if enabled {
                theme.text
            } else {
                theme.muted.opacity(0.55)
            })
            .when(enabled, |el| el.hover(move |style| style.bg(theme.hover)))
            .child(div().truncate().child(glyph))
            .into_any_element()
    }

    /// Renders the frame behind a contained floating tree.
    fn render_floating_frame(&self, floating: &SolvedFloating, theme: DockTheme) -> AnyElement {
        div()
            .size_full()
            .rounded_md()
            .border_1()
            .border_color(if floating.is_frontmost {
                theme.accent.opacity(0.65)
            } else {
                theme.border
            })
            .bg(theme.surface)
            .shadow_lg()
            .into_any_element()
    }

    /// Renders the title band of a floating frame or provisional window.
    fn render_title_bar(&self, title: SharedString, theme: DockTheme) -> AnyElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .px_3()
            .bg(theme.chrome)
            .border_b_1()
            .border_color(theme.border)
            .text_color(theme.text)
            .text_size(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(div().truncate().child(title))
            .into_any_element()
    }

    /// Renders a drawer's collapsed strip or open resize handle.
    fn render_edge_dock(&self, dock: &SolvedEdgeDock, theme: DockTheme) -> AnyElement {
        let side = dock.physical_side;
        let (width, height) = match side {
            DockSide::Left | DockSide::Right => (px(3.0), px(24.0)),
            DockSide::Top | DockSide::Bottom => (px(24.0), px(3.0)),
        };
        let arrow = edge_arrow(side, dock.open);
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.chrome)
            .text_color(theme.muted)
            .hover(move |style| style.bg(theme.hover).text_color(theme.accent))
            .child(if dock.open {
                div()
                    .w(width)
                    .h(height)
                    .rounded_full()
                    .bg(theme.muted.opacity(0.65))
                    .into_any_element()
            } else {
                arrow.into_any_element()
            })
            .into_any_element()
    }

    /// Renders an empty, unavailable, or temporarily reserved content slot.
    fn render_hint(&self, hint: DockHint, labels: &DockSkinLabels, theme: DockTheme) -> AnyElement {
        let text = match hint {
            DockHint::EmptyCentral => labels.empty_central.clone(),
            DockHint::EmptySurface => labels.empty_surface.clone(),
            DockHint::MissingPanel(item) => {
                format!("{} · {}", labels.missing_panel, item.get()).into()
            }
            DockHint::DraggingOut => labels.dragging_out.clone(),
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_2()
            .text_size(px(12.0))
            .text_color(theme.muted)
            .child(text)
            .into_any_element()
    }

    /// Renders one piece of a divider; `active` covers both resize and pointer hover.
    fn render_divider(&self, active: bool, theme: DockTheme) -> AnyElement {
        div()
            .size_full()
            .bg(if active { theme.accent } else { theme.border })
            .into_any_element()
    }

    /// Renders one compass target.
    fn render_drop_guide(&self, button: &DropGuideButton, theme: DockTheme) -> AnyElement {
        let label = button
            .physical_side
            .map_or("▣", |side| edge_arrow(side, true));
        div()
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(theme.accent.opacity(if button.enabled { 0.8 } else { 0.2 }))
            .bg(if button.active {
                theme.accent
            } else {
                theme.chrome
            })
            .text_color(if button.active {
                theme.on_accent
            } else {
                theme.text
            })
            .opacity(if button.enabled { 1.0 } else { 0.5 })
            .child(label)
            .into_any_element()
    }

    /// Renders a docking or floating preview and a tab insertion marker.
    fn render_drop_preview(&self, theme: DockTheme) -> AnyElement {
        div()
            .size_full()
            .rounded_sm()
            .border_1()
            .border_color(theme.accent)
            .bg(theme.accent.opacity(0.19))
            .into_any_element()
    }

    /// Renders the popup background behind tab and action rows.
    fn render_popup(&self, theme: DockTheme) -> AnyElement {
        div()
            .size_full()
            .bg(theme.chrome)
            .border_1()
            .border_color(theme.border)
            .rounded_md()
            .shadow_lg()
            .into_any_element()
    }
}

/// Pure GPUI implementation of the standard docking chrome.
#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultGpuiDockSkin;

impl DockChromeSkin for DefaultGpuiDockSkin {}

pub(crate) const fn edge_arrow(side: DockSide, open: bool) -> &'static str {
    match (side, open) {
        (DockSide::Left, true) | (DockSide::Right, false) => "‹",
        (DockSide::Right, true) | (DockSide::Left, false) => "›",
        (DockSide::Top, true) | (DockSide::Bottom, false) => "⌃",
        (DockSide::Bottom, true) | (DockSide::Top, false) => "⌄",
    }
}
