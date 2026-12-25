//! Edge docks, layout dividers, and empty surface chrome.

use dockspace::{
    Axis, DockSide, EdgeDockMode, ItemId, SolvedEdgeDock, SolvedJunction, SolvedSplitter,
    SolvedTabs, SurfaceId,
};
use gpui::{
    AnyElement, App, CursorStyle, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex,
    tooltip::Tooltip,
    v_flex,
};

use crate::workspace::SurfaceInstance;

use super::{EdgeDockStripContext, ResolvedMetrics, ghost_button_variant};

pub(super) fn mode_action(
    labels: &super::DockSkinLabels,
    mode: EdgeDockMode,
) -> (SharedString, Icon) {
    match mode {
        EdgeDockMode::Docked => (
            labels.show_as_island.clone(),
            Icon::default().data(super::FLOAT_WINDOW_SVG),
        ),
        EdgeDockMode::Island => (
            labels.dock_to_edge.clone(),
            Icon::default().data(super::DOCK_BACK_SVG),
        ),
    }
}

pub(super) fn mode_button(
    labels: &super::DockSkinLabels,
    workspace: gpui::Entity<crate::DockWorkspace>,
    instance: SurfaceInstance,
    (side, mode): (DockSide, EdgeDockMode),
    id: u64,
    variant: ButtonCustomVariant,
) -> Button {
    let (label, icon) = mode_action(labels, mode);
    let surface = instance.surface();
    Button::new(("dockspace-edge-mode", id))
        .custom(variant)
        .xsmall()
        .compact()
        .icon(icon)
        .tooltip(label)
        .on_click(move |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                if ws.matches_window(instance, window) {
                    let _ = ws.toggle_edge_dock_mode(surface, side, cx);
                }
            });
        })
}

pub(super) fn mode_pill(
    skin: &ResolvedMetrics,
    workspace: gpui::Entity<crate::DockWorkspace>,
    surface: SurfaceId,
    dock: &SolvedEdgeDock,
    cx: &App,
) -> AnyElement {
    let ws = workspace.read(cx);
    let Some(instance) = ws.current_surface_instance(surface) else {
        return div().into_any_element();
    };
    let committed_mode = ws
        .dockspace()
        .edge_dock_mode(surface, dock.side)
        .unwrap_or(dock.mode);
    let ink = skin.theme.drawers.strip_ink;
    let variant = ghost_button_variant(ink, ink, ink.opacity(0.12), cx);
    mode_pill_frame(dock.open, skin.shadows)
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .rounded(skin.radius)
        .bg(skin.theme.drawers.mode_pill_bg)
        .border_1()
        .border_color(skin.theme.drawers.mode_pill_border)
        .child(mode_button(
            &skin.labels,
            workspace,
            instance,
            (dock.side, committed_mode),
            dock.root.get(),
            variant,
        ))
        .into_any_element()
}

fn mode_pill_frame(open: bool, shadows: bool) -> gpui::Div {
    // Only open drawers inset the switch far enough to paint outside its bounds.
    div().size_full().when(open && shadows, Styled::shadow_sm)
}

static TABULAR_FIGURES: std::sync::LazyLock<gpui::FontFeatures> = std::sync::LazyLock::new(|| {
    #[cfg(not(feature = "gpui-fast"))]
    {
        gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
    }
    #[cfg(feature = "gpui-fast")]
    {
        gpui::FontFeatures::new([(gpui::FontFeatureTag::expect_valid(*b"tnum"), 1)])
    }
});

pub(super) fn render_strip(
    skin: &ResolvedMetrics,
    ctx: EdgeDockStripContext<'_>,
    cx: &App,
) -> AnyElement {
    let EdgeDockStripContext {
        workspace,
        surface,
        dock,
        items,
        lookup_panel,
    } = ctx;
    let theme = skin.theme.drawers;
    let side = dock.side;
    let physical_side = dock.physical_side;
    let icon = match physical_side {
        DockSide::Left => IconName::PanelLeftOpen,
        DockSide::Right => IconName::PanelRightOpen,
        DockSide::Top => IconName::ChevronDown,
        DockSide::Bottom => IconName::PanelBottomOpen,
    };
    let side_label = match physical_side {
        DockSide::Left => skin.labels.side_left.clone(),
        DockSide::Right => skin.labels.side_right.clone(),
        DockSide::Top => skin.labels.side_top.clone(),
        DockSide::Bottom => skin.labels.side_bottom.clone(),
    };
    let panel_names: Vec<SharedString> = items
        .iter()
        .filter_map(|&id| lookup_panel(id).map(|h| h.title_text(cx)))
        .collect();
    let display_label: SharedString = if panel_names.is_empty() {
        side_label.clone()
    } else {
        panel_names
            .iter()
            .map(AsRef::as_ref)
            .collect::<Vec<_>>()
            .join(" · ")
            .into()
    };
    let tooltip = if dock.auto_collapsed {
        skin.labels.auto_collapsed_dock_hint.to_string()
    } else if !panel_names.is_empty() {
        format!("{} {}", skin.labels.open_dock_prefix, display_label)
    } else {
        format!(
            "{} {} {}",
            skin.labels.open_dock_prefix, side_label, skin.labels.open_dock_suffix
        )
    };
    let is_horizontal = matches!(physical_side, DockSide::Top | DockSide::Bottom);

    let direction = workspace.read(cx).direction();
    let rtl = direction == dockspace::LayoutDirection::Rtl;
    // Reserve the icon, gap, badge and padding only when the expand region fits them.
    let compact_rail = !is_horizontal
        && super::solve_edge_strip(dock, direction)
            .is_some_and(|strip| strip.expand_bounds.height() < 12. + 4. + 17. + 16.);
    let Some(instance) = workspace.read(cx).current_surface_instance(surface) else {
        return div().into_any_element();
    };
    let container = if is_horizontal {
        h_flex()
            .when(rtl, Styled::flex_row_reverse)
            .overflow_hidden()
            .id(("dockspace-edge-strip-wrap", side as u64))
            .w_full()
            .h_full()
            .px_2()
            .items_center()
            .when(physical_side == DockSide::Top, Styled::border_b_1)
            .when(physical_side == DockSide::Bottom, Styled::border_t_1)
    } else {
        v_flex()
            .id(("dockspace-edge-strip-wrap", side as u64))
            .w_full()
            .h_full()
            .when(!compact_rail, Styled::py_2)
            .when(compact_rail, Styled::justify_center)
            .overflow_hidden()
            .items_center()
            .when(physical_side == DockSide::Left, Styled::border_r_1)
            .when(physical_side == DockSide::Right, Styled::border_l_1)
    };

    let can_expand = dock.can_expand();
    let expand = move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
        workspace.update(cx, |ws, cx| {
            if ws.matches_window(instance, window) {
                let _ = ws.toggle_edge_dock(surface, side, window, cx);
            }
        });
    };
    let strip_button_variant = ghost_button_variant(
        theme.strip_ink,
        theme.strip_ink,
        theme.strip_ink.opacity(0.12),
        cx,
    );
    container
        .bg(theme.strip_bg)
        .border_color(theme.strip_border)
        .text_color(theme.strip_ink)
        .test_support()
        .when(is_horizontal, |container| {
            container.child(
                Button::new(("dockspace-edge-strip", side as u64))
                    .custom(strip_button_variant)
                    .xsmall()
                    .icon(Icon::new(icon.clone()).text_color(theme.strip_ink))
                    .text_color(theme.strip_ink)
                    .label(display_label)
                    .tooltip(tooltip.clone())
                    .min_w_0()
                    .max_w_full()
                    .disabled(!can_expand)
                    .on_click(expand.clone()),
            )
        })
        .when(!is_horizontal, |container| {
            let badge = match items.len() {
                _ if compact_rail => None,
                0 => None,
                1 => panel_names
                    .first()
                    .and_then(|name| name.chars().find(|ch| ch.is_alphanumeric()))
                    .map(|initial| initial.to_uppercase().collect::<String>())
                    .or_else(|| Some("1".to_owned())),
                count => Some(count.to_string()),
            };
            container
                .gap_1()
                .child(Icon::new(icon).xsmall().text_color(theme.strip_ink))
                .when_some(badge, |rail, badge| {
                    rail.child(
                        div()
                            .id(("dockspace-edge-strip-badge", side as u64))
                            .flex_shrink_0()
                            .font_features(TABULAR_FIGURES.clone())
                            .min_w(px(16.0))
                            .h(px(17.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.0))
                            .bg(theme.strip_badge_bg)
                            .text_color(theme.strip_badge_ink)
                            .text_xs()
                            .font_semibold()
                            .test_support()
                            .child(badge),
                    )
                })
        })
        .when(!is_horizontal, |container| {
            container.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        })
        .when(!is_horizontal && can_expand, |container| {
            container
                .cursor_pointer()
                .hover(move |style| style.bg(theme.strip_badge_bg.opacity(0.5)))
                .on_click(expand)
        })
        .into_any_element()
}

pub(super) fn render_edge_dock_handle(
    skin: &ResolvedMetrics,
    dock: &SolvedEdgeDock,
    hovered: bool,
    active: bool,
) -> AnyElement {
    let theme = skin.theme.splitters;
    let is_vertical_bar = matches!(dock.physical_side, DockSide::Left | DockSide::Right);
    let cursor = if is_vertical_bar {
        CursorStyle::ResizeLeftRight
    } else {
        CursorStyle::ResizeUpDown
    };
    let pill_len = px(if active {
        skin.metrics.splitter_pill_active_length
    } else {
        skin.metrics.splitter_pill_hover_length
    });
    let thickness = px(skin.metrics.splitter_pill_thickness);

    div()
        .id(("dockspace-edge-handle", dock.side as u64))
        .size_full()
        .relative()
        .when(dock.resize_handle.is_some(), |d| d.cursor(cursor))
        .flex()
        .items_center()
        .justify_center()
        .test_support()
        .child(
            div()
                .bg(theme.idle)
                .when(is_vertical_bar, |d| d.w(px(1.0)).h_full())
                .when(!is_vertical_bar, |d| d.h(px(1.0)).w_full()),
        )
        .when(dock.resize_handle.is_some() && (hovered || active), |d| {
            let accent = if active { theme.active } else { theme.hover };
            d.child(
                div()
                    .absolute()
                    .rounded(px(2.0))
                    .bg(accent)
                    .max_w_full()
                    .max_h_full()
                    .when(is_vertical_bar, |p| p.w(thickness).h(pill_len))
                    .when(!is_vertical_bar, |p| p.h(thickness).w(pill_len)),
            )
        })
        .into_any_element()
}

fn splitter_uid(id: dockspace::SplitterId) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut mix = |value: u64| {
        for byte in value.to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    match id {
        dockspace::SplitterId::Split { node, index } => {
            mix(1);
            mix(node.get());
            mix(index as u64);
        }
        dockspace::SplitterId::GridTrack { node, axis, index } => {
            mix(2);
            mix(node.get());
            mix(axis as u64);
            mix(index as u64);
        }
    }
    hash
}

pub(super) fn render_splitter(
    skin: &ResolvedMetrics,
    splitter: &SolvedSplitter,
    hovered: bool,
    active: bool,
) -> AnyElement {
    let theme = skin.theme.splitters;
    let cursor = match splitter.axis {
        Axis::Horizontal => CursorStyle::ResizeLeftRight,
        Axis::Vertical => CursorStyle::ResizeUpDown,
    };
    let (prefix, uid) = match splitter.id {
        dockspace::SplitterId::Split { .. } => {
            ("dockspace-splitter-split", splitter_uid(splitter.id))
        }
        dockspace::SplitterId::GridTrack { .. } => {
            ("dockspace-splitter-grid", splitter_uid(splitter.id))
        }
    };
    let pill_len = px(if active {
        skin.metrics.splitter_pill_active_length
    } else {
        skin.metrics.splitter_pill_hover_length
    });
    let pill = splitter
        .pill_bounds(
            f64::from(pill_len),
            f64::from(skin.metrics.splitter_pill_thickness),
        )
        .filter(|_| splitter.operable && (hovered || active));
    div()
        .id((prefix, uid))
        .size_full()
        .relative()
        .when(splitter.operable, |d| d.cursor(cursor))
        .flex()
        .items_center()
        .justify_center()
        .test_support()
        .when_some(splitter.draw_bounds_in_hit_space(), |d, draw| {
            d.child(
                div()
                    .absolute()
                    .left(px(draw.x() as f32))
                    .top(px(draw.y() as f32))
                    .w(px(draw.width() as f32))
                    .h(px(draw.height() as f32))
                    .bg(theme.idle),
            )
        })
        .when_some(pill, |d, pill| {
            let accent = if active { theme.active } else { theme.hover };
            d.child(
                div()
                    .absolute()
                    .left(px((pill.x() - splitter.hit_bounds.x()) as f32))
                    .top(px((pill.y() - splitter.hit_bounds.y()) as f32))
                    .w(px(pill.width() as f32))
                    .h(px(pill.height() as f32))
                    .rounded(px(2.))
                    .bg(accent),
            )
        })
        .into_any_element()
}

pub(super) fn render_junction(
    skin: &ResolvedMetrics,
    junction: &SolvedJunction,
    hovered: bool,
    active: bool,
) -> AnyElement {
    let theme = skin.theme.splitters;
    let mut uid = 0xcbf2_9ce4_8422_2325_u64 ^ junction.id.root.get();
    for &arm in &junction.id.arms {
        uid ^= splitter_uid(arm);
        uid = uid.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let color = if active {
        theme.junction_active
    } else {
        theme.junction_hover
    };
    div()
        .id(("dockspace-junction", uid))
        .w_full()
        .h_full()
        .relative()
        .when(junction.operable, |d| d.cursor(CursorStyle::Crosshair))
        .flex()
        .items_center()
        .justify_center()
        .test_support()
        .when(hovered || active, |d| {
            let arm = if active { px(12.0) } else { px(10.0) };
            d.child(
                div()
                    .absolute()
                    .w(arm)
                    .h(px(2.5))
                    .rounded(px(1.5))
                    .bg(color),
            )
            .child(
                div()
                    .absolute()
                    .w(px(2.5))
                    .h(arm)
                    .rounded(px(1.5))
                    .bg(color),
            )
        })
        .into_any_element()
}

pub(super) fn render_empty_central(tabs: &SolvedTabs, skin: &ResolvedMetrics) -> AnyElement {
    div()
        .id(("dockspace-empty-central", tabs.node.get()))
        .test_support()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(skin.theme.surfaces.empty_hint_ink)
        .when(!skin.labels.empty_central.is_empty(), |element| {
            element.child(skin.labels.empty_central.clone())
        })
        .into_any_element()
}

pub(super) fn render_empty_surface(skin: &ResolvedMetrics) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(skin.theme.surfaces.empty_hint_ink)
        .when(!skin.labels.empty_surface.is_empty(), |element| {
            element.child(skin.labels.empty_surface.clone())
        })
        .into_any_element()
}

pub(super) fn render_missing_panel(skin: &ResolvedMetrics, item: ItemId) -> AnyElement {
    div()
        .id(("dockspace-missing-panel", item.get()))
        .w_full()
        .h_full()
        .bg(skin.theme.surfaces.pane)
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .text_color(skin.theme.surfaces.empty_hint_ink)
        .test_support()
        .child(format!(
            "{}{}",
            skin.labels.missing_panel_prefix,
            item.get()
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::Styled as _;

    #[test]
    fn only_inset_mode_pills_cast_a_shadow() {
        assert!(
            super::mode_pill_frame(false, true)
                .style()
                .box_shadow
                .is_none()
        );
        assert!(
            super::mode_pill_frame(true, false)
                .style()
                .box_shadow
                .is_none()
        );
        assert!(
            super::mode_pill_frame(true, true)
                .style()
                .box_shadow
                .is_some()
        );
    }

    #[test]
    fn rail_counts_enable_tabular_figures() {
        let features = super::TABULAR_FIGURES.tag_value_list();
        assert_eq!(features.len(), 1);
        let tag: &str = features[0].0.as_ref();
        assert_eq!(tag, "tnum");
        assert_eq!(features[0].1, 1);
    }
}
