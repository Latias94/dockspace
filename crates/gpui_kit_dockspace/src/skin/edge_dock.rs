//! Edge docks, layout dividers, and empty surface chrome.

use dockspace::{
    Axis, DockSide, EdgeDockMode, ItemId, SolvedEdgeDock, SolvedJunction, SolvedSplitter,
    SolvedTabs, SurfaceId,
};
use gpui::{
    AnyElement, App, CursorStyle, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    tooltip::Tooltip,
    v_flex,
};

use super::{EdgeDockStripContext, GpuiKitDockSkin, dock_accent_color};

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
    surface: SurfaceId,
    (side, mode): (DockSide, EdgeDockMode),
    id: u64,
) -> Button {
    let (label, icon) = mode_action(labels, mode);
    Button::new(("dockspace-edge-mode", id))
        .ghost()
        .xsmall()
        .compact()
        .icon(icon)
        .tooltip(label)
        .on_click(move |_, _, cx| {
            workspace.update(cx, |ws, cx| {
                let _ = ws.toggle_edge_dock_mode(surface, side, cx);
            });
        })
}

pub(super) fn mode_pill(
    labels: &super::DockSkinLabels,
    workspace: gpui::Entity<crate::DockWorkspace>,
    surface: SurfaceId,
    dock: &SolvedEdgeDock,
    cx: &App,
) -> AnyElement {
    let committed_mode = workspace
        .read(cx)
        .dockspace()
        .edge_dock_mode(surface, dock.side)
        .unwrap_or(dock.mode);
    div()
        .size_full()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .rounded(cx.theme().radius)
        .bg(cx.theme().popover)
        .shadow_sm()
        .child(mode_button(
            labels,
            workspace,
            surface,
            (dock.side, committed_mode),
            dock.root.get(),
        ))
        .into_any_element()
}

pub(super) fn render_strip(
    skin: &GpuiKitDockSkin,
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
    let theme = cx.theme();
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

    let container = if is_horizontal {
        h_flex()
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
            .py_2()
            .items_center()
            .when(physical_side == DockSide::Left, Styled::border_r_1)
            .when(physical_side == DockSide::Right, Styled::border_l_1)
    };

    let auto_collapsed = dock.auto_collapsed;
    let expand = move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
        workspace.update(cx, |ws, cx| {
            let _ = ws.toggle_edge_dock(surface, side, window, cx);
        });
    };
    container
        .bg(theme.tab_bar)
        .border_color(theme.border)
        .test_support()
        .when(is_horizontal, |container| {
            container.child(
                Button::new(("dockspace-edge-strip", side as u64))
                    .ghost()
                    .xsmall()
                    .icon(icon.clone())
                    .label(display_label)
                    .tooltip(tooltip.clone())
                    .disabled(auto_collapsed)
                    .on_click(expand.clone()),
            )
        })
        .when(!is_horizontal, |container| {
            let badge = match items.len() {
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
                .child(Icon::new(icon).xsmall())
                .when_some(badge, |rail, badge| {
                    rail.child(
                        div()
                            .id(("dockspace-edge-strip-badge", side as u64))
                            .min_w(px(16.0))
                            .h(px(17.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.0))
                            .bg(theme.secondary)
                            .text_color(theme.secondary_foreground)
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
        .when(!is_horizontal && !auto_collapsed, |container| {
            container
                .cursor_pointer()
                .hover(|style| style.bg(theme.secondary.opacity(0.5)))
                .on_click(expand)
        })
        .into_any_element()
}

pub(super) fn render_edge_dock_handle_with_accent(
    dock: &SolvedEdgeDock,
    hovered: bool,
    active: bool,
    accent_override: Option<Hsla>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let is_vertical_bar = matches!(dock.physical_side, DockSide::Left | DockSide::Right);
    let cursor = if is_vertical_bar {
        CursorStyle::ResizeLeftRight
    } else {
        CursorStyle::ResizeUpDown
    };
    let pill_len = if active { px(44.0) } else { px(28.0) };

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
                .bg(theme.border)
                .when(is_vertical_bar, |d| d.w(px(1.0)).h_full())
                .when(!is_vertical_bar, |d| d.h(px(1.0)).w_full()),
        )
        .when(dock.resize_handle.is_some() && (hovered || active), |d| {
            let accent = dock_accent_color(theme, accent_override);
            d.child(
                div()
                    .absolute()
                    .rounded(px(2.0))
                    .bg(accent)
                    .when(is_vertical_bar, |p| p.w(px(3.0)).h(pill_len))
                    .when(!is_vertical_bar, |p| p.h(px(3.0)).w(pill_len)),
            )
        })
        .into_any_element()
}

pub(super) fn render_splitter(
    skin: &GpuiKitDockSkin,
    splitter: &SolvedSplitter,
    hovered: bool,
    active: bool,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let cursor = match splitter.axis {
        Axis::Horizontal => CursorStyle::ResizeLeftRight,
        Axis::Vertical => CursorStyle::ResizeUpDown,
    };
    let uid = match splitter.id {
        dockspace::SplitterId::Split { node, index } => (node.get() << 16) ^ (index as u64),
        dockspace::SplitterId::GridTrack { node, axis, index } => {
            (node.get() << 17) ^ ((axis as u64) << 16) ^ (index as u64)
        }
    };
    let pill_len = if active { px(44.0) } else { px(28.0) };
    div()
        .id(("dockspace-splitter", uid))
        .size_full()
        .relative()
        .when(splitter.operable, |d| d.cursor(cursor))
        .flex()
        .items_center()
        .justify_center()
        .test_support()
        .when(
            splitter.draw_bounds.width() > 0.0 && splitter.draw_bounds.height() > 0.0,
            |d| {
                let draw = splitter.draw_bounds;
                d.child(
                    div()
                        .absolute()
                        .left(px((draw.x() - splitter.hit_bounds.x()) as f32))
                        .top(px((draw.y() - splitter.hit_bounds.y()) as f32))
                        .w(px(draw.width() as f32))
                        .h(px(draw.height() as f32))
                        .bg(theme.border),
                )
            },
        )
        .when(splitter.operable && (hovered || active), |d| {
            let accent = dock_accent_color(theme, skin.accent_color);
            d.child(
                div()
                    .absolute()
                    .rounded(px(2.0))
                    .bg(accent)
                    .when(splitter.axis == Axis::Horizontal, |p| {
                        p.w(px(3.0)).h(pill_len)
                    })
                    .when(splitter.axis == Axis::Vertical, |p| {
                        p.h(px(3.0)).w(pill_len)
                    }),
            )
        })
        .into_any_element()
}

pub(super) fn render_junction(
    skin: &GpuiKitDockSkin,
    junction: &SolvedJunction,
    hovered: bool,
    active: bool,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let uid = junction
        .id
        .arms
        .first()
        .map_or(junction.id.root.get(), |s| match *s {
            dockspace::SplitterId::Split { node, index } => (node.get() << 16) ^ (index as u64),
            dockspace::SplitterId::GridTrack { node, axis, index } => {
                (node.get() << 17) ^ ((axis as u64) << 16) ^ (index as u64)
            }
        });
    let color = dock_accent_color(theme, skin.accent_color);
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

pub(super) fn render_empty_central(tabs: &SolvedTabs, cx: &App) -> AnyElement {
    div()
        .id(("dockspace-empty-central", tabs.node.get()))
        .test_support()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child("Central Area — drag a tab here")
        .into_any_element()
}

pub(super) fn render_empty_surface(cx: &App) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child("Drag a panel here to dock")
        .into_any_element()
}

pub(super) fn render_missing_panel(skin: &GpuiKitDockSkin, item: ItemId, cx: &App) -> AnyElement {
    div()
        .id(("dockspace-missing-panel", item.get()))
        .w_full()
        .h_full()
        .bg(cx.theme().background)
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .test_support()
        .child(format!(
            "{}{}",
            skin.labels.missing_panel_prefix,
            item.get()
        ))
        .into_any_element()
}
