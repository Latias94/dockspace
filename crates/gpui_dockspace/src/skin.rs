use dockspace::{
    Axis, DockSide, DropGuideButton, GuideClusterScope, ItemId, LayoutDirection, LogicalRect,
    SolvedEdgeDock, SolvedFloating,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, Styled, div, px,
};

use crate::{DockIcon, DockStyle, ResolvedMetrics, TabShape};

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
    /// Trailing space reserved for the close affordance or dirty indicator and its gap.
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

/// Container behind a docked tree or an elevated drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerFrameKind {
    /// Standalone panel separated by wide gutters.
    Card,
    /// Elevated drawer.
    Island,
    /// Contiguous docked pane.
    Docked,
}

/// Visuals for the docking chrome.
///
/// The workspace composes these elements and owns the interaction targets. Override individual
/// methods to restyle chrome while keeping the built-in layout and gestures. Elements should fill
/// their offered bounds. An occluding element intentionally blocks targeting behind it.
pub trait DockChromeSkin: 'static {
    /// Renders the container underneath a docked pane, card or drawer.
    fn render_container_frame(&self, kind: ContainerFrameKind, style: &DockStyle) -> AnyElement {
        let surfaces = &style.theme.surfaces;
        let drawers = &style.theme.drawers;
        let metrics = &style.metrics;
        let frame = div().size_full();
        match kind {
            ContainerFrameKind::Docked => frame
                .bg(surfaces.pane)
                .rounded(px(metrics.container_radius)),
            ContainerFrameKind::Card => frame
                .bg(surfaces.card)
                .border_1()
                .border_color(surfaces.border)
                .rounded(px(metrics.card_radius)),
            ContainerFrameKind::Island => frame
                .bg(drawers.island_bg)
                .border_1()
                .border_color(drawers.island_border)
                .rounded(px(metrics.island_radius))
                .when(metrics.shadows_enabled, Styled::shadow_lg),
        }
        .into_any_element()
    }

    /// Renders the keyboard focus outline above content.
    fn render_focus_border(&self, radius: Pixels, style: &DockStyle) -> AnyElement {
        div()
            .size_full()
            .rounded(radius)
            .border(px(style.metrics.focus_border_width))
            .border_color(style.theme.surfaces.focused_border)
            .into_any_element()
    }

    /// Renders feedback at the drag cursor.
    fn render_drag_pill(
        &self,
        label: SharedString,
        hint: Option<SharedString>,
        rejected: bool,
        style: &DockStyle,
    ) -> AnyElement {
        let theme = &style.theme.overlays;
        let color = if rejected {
            theme.rejected_ink
        } else {
            theme.drag_pill_ink
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .overflow_hidden()
            .rounded_full()
            .border_1()
            .when(style.metrics.shadows_enabled, Styled::shadow_md)
            .border_color(if rejected {
                theme.rejected_border
            } else {
                theme.drag_pill_border
            })
            .bg(if rejected {
                theme.rejected_bg
            } else {
                theme.drag_pill_bg
            })
            .text_color(color)
            .text_size(px(12.0))
            .when(rejected, |el| {
                el.debug_selector(|| "dock-drop-rejected".into())
                    .child(DockIcon::Ban.render(color))
            })
            .child(div().min_w_0().truncate().child(label))
            .when_some(hint, |el, hint| {
                el.child(
                    div()
                        .flex_none()
                        .text_color(theme.drag_pill_hint_ink)
                        .child(format!("·  {hint}")),
                )
            })
            .into_any_element()
    }

    /// Renders a tab bar background.
    fn render_tab_bar(&self, style: &DockStyle) -> AnyElement {
        div()
            .size_full()
            .bg(style.theme.tabs.bar_bg)
            .border_b_1()
            .border_color(style.theme.tabs.bar_border)
            .into_any_element()
    }

    /// Renders a tab within its full, possibly clipped allocation.
    fn render_tab(&self, tab: TabChrome, style: &DockStyle) -> AnyElement {
        let config = style.metrics.tab_strip;
        let leading = px((config.tab_horizontal_padding * 0.5).max(2.0) as f32);
        let trailing = leading + tab.close_extent;
        let (left, right) = match tab.direction {
            LayoutDirection::Ltr => (leading, trailing),
            LayoutDirection::Rtl => (trailing, leading),
        };
        let colors = &style.theme.tabs;
        let (bg, ink) = match (tab.selected, tab.focused, tab.hovered) {
            (true, true, _) => (colors.active_bg, colors.active_ink),
            (true, false, _) => (colors.unfocused_active_bg, colors.unfocused_active_ink),
            (false, _, true) => (colors.hover_bg, colors.hover_ink),
            _ => (colors.inactive_bg, colors.inactive_ink),
        };
        let radius = px(style
            .metrics
            .tab_radius
            .min(style.metrics.tab_bar_height * 0.5));
        div()
            .size_full()
            .when(tab.selected, |el| {
                el.border_x_1().border_color(if tab.focused {
                    colors.active_border
                } else {
                    colors.unfocused_active_border
                })
            })
            .when(style.metrics.tab_shape == TabShape::TopRounded, |el| {
                el.rounded_t(radius)
            })
            .when(
                style.metrics.tab_shape == TabShape::Pill,
                Styled::rounded_full,
            )
            .bg(bg)
            .text_size(px(style.metrics.tab_font_size))
            .font_weight(style.metrics.tab_weight(tab.selected))
            .text_color(ink)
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
                            .gap(px(config.leading_slot_spacing as f32))
                            .overflow_hidden()
                            .when(
                                tab.direction == LayoutDirection::Rtl,
                                Styled::flex_row_reverse,
                            )
                            .when_some(tab.icon, |el, icon| {
                                el.child(
                                    div()
                                        .size(px(16.0))
                                        .flex_none()
                                        .overflow_hidden()
                                        .child(icon),
                                )
                            })
                            .child(div().min_w_0().truncate().child(tab.title)),
                    ),
            )
            .into_any_element()
    }

    /// Renders a vector-icon button. Its accessible label and tooltip are supplied by the host.
    fn render_control(&self, icon: DockIcon, enabled: bool, style: &DockStyle) -> AnyElement {
        let tabs = &style.theme.tabs;
        let (ink, hover, hover_ink) = if icon == DockIcon::Close {
            (tabs.close_ink, tabs.close_hover_bg, tabs.close_hover_ink)
        } else {
            (tabs.control_ink, tabs.control_hover_bg, tabs.control_ink)
        };
        div()
            .id("dock-control-icon")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded_sm()
            .text_color(if enabled {
                ink
            } else {
                tabs.control_disabled_ink
            })
            .when(enabled, |el| {
                el.hover(move |style| style.bg(hover).text_color(hover_ink))
                    .active(move |style| style.bg(hover_ink.opacity(0.22)).text_color(hover_ink))
            })
            .child(icon.inherited())
            .into_any_element()
    }

    /// Renders the frame behind a contained floating tree.
    fn render_floating_frame(&self, floating: &SolvedFloating, style: &DockStyle) -> AnyElement {
        div()
            .size_full()
            .rounded(px(ResolvedMetrics::radius(
                style.metrics.floating_radius,
                floating.outer_bounds,
            )))
            .bg(style.theme.floating.bg)
            .when(
                style.metrics.shadows_enabled && floating.is_frontmost,
                Styled::shadow_lg,
            )
            .when(
                style.metrics.shadows_enabled && !floating.is_frontmost,
                Styled::shadow_md,
            )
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
        style: &DockStyle,
    ) -> Option<AnyElement> {
        if border_width <= px(0.0) {
            return None;
        }
        Some(
            div()
                .size_full()
                .rounded(px(ResolvedMetrics::radius(
                    style.metrics.floating_radius,
                    floating.outer_bounds,
                )))
                .border(border_width)
                .border_color(if floating.is_frontmost {
                    style.theme.floating.border_frontmost
                } else {
                    style.theme.floating.border_inactive
                })
                .into_any_element(),
        )
    }

    /// Renders the full title band underneath the action buttons.
    /// The supplied floating radius is inset to the inside edge of the frame.
    fn render_title_bar(
        &self,
        title: SharedString,
        frontmost: bool,
        direction: LayoutDirection,
        actions_extent: Pixels,
        style: &DockStyle,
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
                style.theme.floating.title_bg_frontmost
            } else {
                style.theme.floating.title_bg_inactive
            })
            .rounded_t(px(style.metrics.floating_radius))
            .border_b_1()
            .border_color(style.theme.floating.title_border)
            .text_color(if frontmost {
                style.theme.floating.title_ink_frontmost
            } else {
                style.theme.floating.title_ink_inactive
            })
            .text_size(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(div().truncate().child(title))
            .into_any_element()
    }

    /// Renders the labeled rail of a collapsed drawer.
    fn render_edge_dock_strip(
        &self,
        ctx: EdgeDockStripContext<'_>,
        style: &DockStyle,
    ) -> AnyElement {
        let colors = &style.theme.drawers;
        let hover = colors.strip_hover_bg;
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
            .bg(colors.strip_bg)
            .border_color(colors.strip_border)
            .when(side == DockSide::Left, Styled::border_r_1)
            .when(side == DockSide::Right, Styled::border_l_1)
            .when(side == DockSide::Top, Styled::border_b_1)
            .when(side == DockSide::Bottom, Styled::border_t_1)
            .text_color(colors.strip_ink)
            .overflow_hidden()
            .when(ctx.dock.can_expand(), |el| {
                el.hover(move |style| style.bg(hover))
            })
            .child(edge_icon(side, false).render(colors.strip_icon_ink))
            .when(!labels.is_empty(), |el| {
                el.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(if vertical { 9.0 } else { 11.0 }))
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(vertical, |el| {
                            el.px_1()
                                .rounded_sm()
                                .bg(colors.strip_badge_bg)
                                .text_color(colors.strip_badge_ink)
                        })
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
        style: &DockStyle,
    ) -> AnyElement {
        divider(dock.physical_side.axis(), hovered, active, style)
    }

    /// Renders an empty, unavailable, or temporarily reserved content slot.
    fn render_hint(&self, hint: DockHint, style: &DockStyle) -> AnyElement {
        let labels = &style.labels;
        let text = match hint {
            DockHint::EmptyCentral => labels.empty_central.clone(),
            DockHint::EmptySurface => labels.empty_surface.clone(),
            DockHint::MissingPanel(_) => labels.missing_panel.clone(),
            DockHint::DraggingOut => labels.dragging_out.clone(),
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_2()
            .text_size(px(12.0))
            .text_color(style.theme.surfaces.empty_hint_ink)
            .when(!text.is_empty(), |el| el.child(text))
            .into_any_element()
    }

    /// Renders a splitter hairline in draw bounds or its interactive pill in the solved grip bounds.
    fn render_splitter(
        &self,
        axis: Axis,
        hovered: bool,
        active: bool,
        style: &DockStyle,
    ) -> AnyElement {
        divider(axis, hovered, active, style)
    }

    /// Renders the intersection of orthogonal splitters.
    fn render_junction(&self, active: bool, style: &DockStyle) -> AnyElement {
        let color = if active {
            style.theme.splitters.junction_active
        } else {
            style.theme.splitters.junction_hover
        };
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
                    .bg(color),
            )
            .child(
                div()
                    .absolute()
                    .w(px(2.0))
                    .h(extent)
                    .rounded_full()
                    .bg(color),
            )
            .into_any_element()
    }

    /// Renders one compass target.
    fn render_drop_guide(
        &self,
        button: &DropGuideButton,
        scope: GuideClusterScope,
        style: &DockStyle,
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
        let colors = &style.theme.overlays;
        let color = if button.active {
            colors.guide_active_ink
        } else {
            colors.guide_ink
        };
        let (bg, border) = if button.active {
            (colors.guide_active_bg, colors.guide_active_border)
        } else if outer {
            (colors.guide_outer_bg, colors.guide_outer_border)
        } else {
            (colors.guide_bg, colors.guide_border)
        };
        div()
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .rounded(px(ResolvedMetrics::radius(
                style.metrics.guide_radius,
                button.bounds,
            )))
            .border_1()
            .border_color(border)
            .bg(bg)
            .when(outer && style.metrics.shadows_enabled, Styled::shadow_md)
            .opacity(if button.enabled { 1.0 } else { 0.55 })
            .child(icon.render(color))
            .into_any_element()
    }

    /// Renders the translucent preview of a docked drop.
    fn render_drop_preview(&self, style: &DockStyle) -> AnyElement {
        div()
            .size_full()
            .rounded_sm()
            .border_1()
            .border_color(style.theme.overlays.drop_preview_border)
            .bg(style.theme.overlays.drop_preview_fill)
            .into_any_element()
    }

    /// Renders a miniature frame for a pending contained floating drop.
    fn render_floating_preview(
        &self,
        title: SharedString,
        badge: SharedString,
        direction: LayoutDirection,
        style: &DockStyle,
    ) -> AnyElement {
        let title_height = style.metrics.floating_title_height;
        let border_width = 1.0;
        let title_radius = LogicalRect::new(
            0.0,
            0.0,
            f64::from(style.metrics.floating_radius).max(f64::from(title_height)) * 2.0,
            f64::from(title_height),
        )
        .map_or(0.0, |bounds| {
            ResolvedMetrics::inner_radius(style.metrics.floating_radius, border_width, bounds)
        });
        div()
            .size_full()
            .overflow_hidden()
            .rounded(px(style.metrics.floating_radius))
            .border(px(border_width))
            .border_color(style.theme.overlays.floating_preview_border)
            .bg(style.theme.overlays.floating_preview_fill)
            .when(style.metrics.shadows_enabled, Styled::shadow_lg)
            .when(title_height > 0.0, |el| {
                el.child(
                    div()
                        .h(px(title_height))
                        .rounded_t(px(title_radius))
                        .when(direction == LayoutDirection::Rtl, Styled::flex_row_reverse)
                        .max_h_full()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .bg(style.theme.overlays.floating_preview_title_bg)
                        .border_b_1()
                        .border_color(style.theme.overlays.floating_preview_border.opacity(0.55))
                        .text_size(px(12.0))
                        .text_color(style.theme.overlays.floating_preview_title_ink)
                        .child(
                            DockIcon::Float.render(style.theme.overlays.floating_preview_badge_ink),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(title))
                        .child(
                            div()
                                .flex_shrink_0()
                                .px_1()
                                .rounded_sm()
                                .bg(style.theme.overlays.floating_preview_badge_bg)
                                .text_color(style.theme.overlays.floating_preview_badge_ink)
                                .text_size(px(10.0))
                                .child(badge),
                        ),
                )
            })
            .into_any_element()
    }

    /// Renders the popup background behind tab and action rows.
    fn render_popup(&self, style: &DockStyle) -> AnyElement {
        div()
            .size_full()
            .bg(style.theme.popups.bg)
            .border_1()
            .border_color(style.theme.popups.border)
            .rounded(px(style.metrics.popup_radius))
            .when(style.metrics.shadows_enabled, Styled::shadow_lg)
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

fn divider(axis: Axis, hovered: bool, active: bool, style: &DockStyle) -> AnyElement {
    let vertical = axis == Axis::Horizontal;
    let metrics = &style.metrics;
    let colors = &style.theme.splitters;
    let (length, color) = if active {
        (metrics.splitter_pill_active_length, colors.active)
    } else {
        (metrics.splitter_pill_hover_length, colors.hover)
    };
    let thickness = px(metrics.splitter_pill_thickness);
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .when(!hovered && !active, |el| {
            el.child(
                div()
                    .bg(colors.idle)
                    .when(vertical, |el| el.w(px(1.0)).h_full())
                    .when(!vertical, |el| el.w_full().h(px(1.0))),
            )
        })
        .when(hovered || active, |el| {
            el.child(
                div()
                    .rounded_full()
                    .bg(color)
                    .max_w_full()
                    .max_h_full()
                    .when(vertical, |el| el.w(thickness).h(px(length)))
                    .when(!vertical, |el| el.w(px(length)).h(thickness)),
            )
        })
        .into_any_element()
}
