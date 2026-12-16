use dockspace::{
    Axis, DockSide, DropGuideButton, GuideClusterScope, ItemId, LayoutDirection, SolvedEdgeDock,
    SolvedFloating,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _, Pixels,
    SharedString, Styled, div, px,
};

use crate::{DockIcon, DockSkinLabels, DockTheme};

pub use dockspace_chrome::TabStripConfig;

/// Data passed to the skin for one tab.
pub struct TabChrome {
    /// Panel title or named layout label.
    pub title: SharedString,
    /// Optional application-supplied icon.
    pub icon: Option<AnyElement>,
    /// Whether this tab is currently selected.
    pub selected: bool,
    /// Whether its container is the surface's focused pane.
    pub focused: bool,
    /// Whether the pointer is over this tab, including its close slot.
    pub hovered: bool,
    /// Direction of the surrounding tab strip.
    pub direction: LayoutDirection,
    /// Space reserved for the close affordance at the trailing edge.
    pub close_extent: Pixels,
}

/// Data passed to the skin for a collapsed drawer.
pub struct EdgeDockStripContext<'a> {
    /// Solved geometry and state of the drawer.
    pub dock: &'a SolvedEdgeDock,
    /// Display names of the registered panels in the drawer.
    pub panel_titles: &'a [SharedString],
    /// Direction of the surrounding surface.
    pub direction: LayoutDirection,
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

    /// Lower corner radius kept clear of rectangular floating pane content.
    fn floating_corner_radius(&self) -> Pixels {
        px(6.0)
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
        let focus_accent = tab.selected && tab.focused;
        div()
            .size_full()
            .relative()
            .when(tab.selected, |el| {
                el.rounded_t_sm()
                    .border_x_1()
                    .border_color(theme.border.opacity(0.6))
            })
            .bg(if tab.selected {
                if tab.focused {
                    theme.selected
                } else {
                    theme.surface
                }
            } else if tab.hovered {
                theme.hover
            } else {
                theme.chrome
            })
            .text_size(self.tab_text_size())
            .text_color(if focus_accent {
                theme.text
            } else {
                theme.muted
            })
            .child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .pl(left)
                    .pr(right)
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_1()
                            .overflow_hidden()
                            .when(
                                tab.direction == LayoutDirection::Rtl,
                                Styled::flex_row_reverse,
                            )
                            .children(tab.icon)
                            .child(div().min_w_0().truncate().child(tab.title)),
                    ),
            )
            .when(focus_accent, |el| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(2.0))
                        .rounded_t_sm()
                        .bg(theme.accent),
                )
            })
            .into_any_element()
    }

    /// Renders a vector-icon button. Its accessible label and tooltip are supplied by the host.
    fn render_control(&self, icon: DockIcon, enabled: bool, theme: DockTheme) -> AnyElement {
        let color = if enabled {
            theme.text
        } else {
            theme.muted.opacity(0.48)
        };
        let hover = if icon == DockIcon::Close {
            theme.danger.opacity(0.17)
        } else {
            theme.hover
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded_sm()
            .when(enabled, |el| el.hover(move |style| style.bg(hover)))
            .child(icon.render(color))
            .into_any_element()
    }

    /// Renders the frame behind a contained floating tree.
    fn render_floating_frame(&self, floating: &SolvedFloating, theme: DockTheme) -> AnyElement {
        div()
            .size_full()
            .rounded(self.floating_corner_radius())
            .bg(theme.surface)
            .when(floating.is_frontmost, Styled::shadow_lg)
            .when(!floating.is_frontmost, Styled::shadow_md)
            .into_any_element()
    }

    /// Renders the outer border stroke above a contained floating frame's title bar and content.
    ///
    /// Painting the border as a transparent overlay after child content prevents fractional
    /// display-scale pixel snapping from letting opaque title bars or panes cover 1px edges.
    /// Overrides should keep the element non-interactive.
    fn render_floating_border(
        &self,
        floating: &SolvedFloating,
        border_width: Pixels,
        theme: DockTheme,
    ) -> Option<AnyElement> {
        if border_width <= px(0.0) {
            return None;
        }
        Some(
            div()
                .size_full()
                .rounded(self.floating_corner_radius())
                .border(border_width)
                .border_color(if floating.is_frontmost {
                    theme.accent.opacity(0.65)
                } else {
                    theme.border
                })
                .into_any_element(),
        )
    }

    /// Renders the full title band underneath the action buttons.
    fn render_title_bar(
        &self,
        title: SharedString,
        frontmost: bool,
        direction: LayoutDirection,
        actions_extent: Pixels,
        theme: DockTheme,
    ) -> AnyElement {
        let rtl = direction == LayoutDirection::Rtl;
        div()
            .size_full()
            .flex()
            .items_center()
            .when(rtl, Styled::flex_row_reverse)
            .px_3()
            .when(rtl, |el| el.pl(px(12.0) + actions_extent))
            .when(!rtl, |el| el.pr(px(12.0) + actions_extent))
            .bg(if frontmost {
                theme.chrome
            } else {
                theme.surface
            })
            .rounded_t_md()
            .border_b_1()
            .border_color(theme.border)
            .text_color(if frontmost { theme.text } else { theme.muted })
            .text_size(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(div().truncate().child(title))
            .into_any_element()
    }

    /// Renders the labeled rail of a collapsed drawer.
    fn render_edge_dock_strip(
        &self,
        ctx: EdgeDockStripContext<'_>,
        theme: DockTheme,
    ) -> AnyElement {
        let side = ctx.dock.physical_side;
        let vertical = side.axis() == Axis::Horizontal;
        let labels = ctx
            .panel_titles
            .iter()
            .map(SharedString::as_ref)
            .collect::<Vec<_>>()
            .join("  ·  ");
        let badge: String = labels
            .chars()
            .filter(|ch| ch.is_alphanumeric())
            .take(2)
            .flat_map(char::to_uppercase)
            .collect();
        div()
            .size_full()
            .flex()
            .items_center()
            .gap_2()
            .when(vertical, |el| el.flex_col().py_2())
            .when(!vertical, |el| {
                el.px_2().when(
                    ctx.direction == LayoutDirection::Rtl,
                    Styled::flex_row_reverse,
                )
            })
            .bg(theme.chrome)
            .border_color(theme.border)
            .when(side == DockSide::Left, Styled::border_r_1)
            .when(side == DockSide::Right, Styled::border_l_1)
            .when(side == DockSide::Top, Styled::border_b_1)
            .when(side == DockSide::Bottom, Styled::border_t_1)
            .text_color(theme.muted)
            .overflow_hidden()
            .when(ctx.dock.collapsible && !ctx.dock.auto_collapsed, |el| {
                el.hover(move |style| style.bg(theme.hover))
            })
            .child(edge_icon(side, false).render(theme.muted))
            .when(!labels.is_empty(), |el| {
                el.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(if vertical { 9.0 } else { 11.0 }))
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(vertical, |el| el.px_1().rounded_sm().bg(theme.selected))
                        .child(if vertical { badge } else { labels }),
                )
            })
            .into_any_element()
    }

    /// Renders a drawer's resize handle without occupying the hit zone visually.
    fn render_edge_dock_handle(
        &self,
        dock: &SolvedEdgeDock,
        hovered: bool,
        active: bool,
        theme: DockTheme,
    ) -> AnyElement {
        divider(dock.physical_side.axis(), hovered, active, theme)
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

    /// Renders a splitter within its solved draw bounds. The hit area can be wider.
    fn render_splitter(
        &self,
        axis: Axis,
        hovered: bool,
        active: bool,
        theme: DockTheme,
    ) -> AnyElement {
        divider(axis, hovered, active, theme)
    }

    /// Renders the intersection of orthogonal splitters.
    fn render_junction(&self, active: bool, theme: DockTheme) -> AnyElement {
        let extent = px(if active { 12.0 } else { 10.0 });
        div()
            .size_full()
            .relative()
            .flex()
            .justify_center()
            .items_center()
            .child(
                div()
                    .absolute()
                    .w(extent)
                    .h(px(2.0))
                    .rounded_full()
                    .bg(theme.accent),
            )
            .child(
                div()
                    .absolute()
                    .w(px(2.0))
                    .h(extent)
                    .rounded_full()
                    .bg(theme.accent),
            )
            .into_any_element()
    }

    /// Renders one compass target.
    fn render_drop_guide(
        &self,
        button: &DropGuideButton,
        scope: GuideClusterScope,
        theme: DockTheme,
    ) -> AnyElement {
        let outer = matches!(scope, GuideClusterScope::OuterRoot(_));
        let icon = match (outer, button.physical_side) {
            (_, None) => DockIcon::GuideCenter,
            (false, Some(DockSide::Left)) => DockIcon::GuideSplitLeft,
            (false, Some(DockSide::Right)) => DockIcon::GuideSplitRight,
            (false, Some(DockSide::Top)) => DockIcon::GuideSplitTop,
            (false, Some(DockSide::Bottom)) => DockIcon::GuideSplitBottom,
            (true, Some(DockSide::Left)) => DockIcon::GuideOuterLeft,
            (true, Some(DockSide::Right)) => DockIcon::GuideOuterRight,
            (true, Some(DockSide::Top)) => DockIcon::GuideOuterTop,
            (true, Some(DockSide::Bottom)) => DockIcon::GuideOuterBottom,
        };
        let color = if button.active {
            theme.on_accent
        } else if button.enabled {
            theme.text
        } else {
            theme.muted
        };
        div()
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .rounded_md()
            .when(outer, |el| {
                el.border_1().border_color(theme.border).shadow_md()
            })
            .bg(if button.active {
                theme.accent
            } else if outer {
                theme.chrome
            } else {
                theme.selected
            })
            .opacity(if button.enabled { 1.0 } else { 0.55 })
            .child(icon.render(color))
            .into_any_element()
    }

    /// Renders the translucent preview of a docked drop.
    fn render_drop_preview(&self, theme: DockTheme) -> AnyElement {
        div()
            .size_full()
            .rounded_sm()
            .border_1()
            .border_color(theme.accent)
            .bg(theme.accent.opacity(0.19))
            .into_any_element()
    }

    /// Renders a miniature frame for a pending contained floating drop.
    fn render_floating_preview(
        &self,
        title: SharedString,
        badge: SharedString,
        theme: DockTheme,
    ) -> AnyElement {
        div()
            .size_full()
            .overflow_hidden()
            .rounded_md()
            .border_1()
            .border_color(theme.accent)
            .bg(theme.surface.opacity(0.76))
            .shadow_lg()
            .child(
                div()
                    .h(px(29.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .bg(theme.chrome.opacity(0.92))
                    .border_b_1()
                    .border_color(theme.accent.opacity(0.55))
                    .text_size(px(12.0))
                    .text_color(theme.text)
                    .child(DockIcon::Float.render(theme.accent))
                    .child(div().flex_1().min_w_0().truncate().child(title))
                    .child(
                        div()
                            .px_1()
                            .rounded_sm()
                            .bg(theme.accent.opacity(0.18))
                            .text_color(theme.accent)
                            .text_size(px(10.0))
                            .child(badge),
                    ),
            )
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

pub(crate) const fn edge_icon(side: DockSide, open: bool) -> DockIcon {
    match (side, open) {
        (DockSide::Left, true) => DockIcon::PanelLeftClose,
        (DockSide::Left, false) => DockIcon::PanelLeftOpen,
        (DockSide::Right, true) => DockIcon::PanelRightClose,
        (DockSide::Right, false) => DockIcon::PanelRightOpen,
        (DockSide::Top, true) => DockIcon::PanelTopClose,
        (DockSide::Top, false) => DockIcon::PanelTopOpen,
        (DockSide::Bottom, true) => DockIcon::PanelBottomClose,
        (DockSide::Bottom, false) => DockIcon::PanelBottomOpen,
    }
}

fn divider(axis: Axis, hovered: bool, active: bool, theme: DockTheme) -> AnyElement {
    let vertical = axis == Axis::Horizontal;
    div()
        .relative()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .bg(theme.border)
                .when(vertical, |el| el.w(px(1.0)).h_full())
                .when(!vertical, |el| el.w_full().h(px(1.0))),
        )
        .when(hovered || active, |el| {
            let length = px(if active { 44.0 } else { 28.0 });
            el.child(
                div()
                    .absolute()
                    .rounded_full()
                    .bg(theme.accent)
                    .when(vertical, |el| el.w(px(3.0)).h(length).max_h_full())
                    .when(!vertical, |el| el.w(length).max_w_full().h(px(3.0))),
            )
        })
        .into_any_element()
}
