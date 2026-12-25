//! Native tab chrome and the prepaint bridge for measuring its slots.

use dockspace::{DockSide, DragSource, ItemId, TabKey, TabMemberInfo, ZoomTarget};
use gpui::{
    AnyElement, App, Bounds, CursorStyle, Element, ElementId, GlobalElementId, InspectorElementId,
    InteractiveElement as _, IntoElement, LayoutId, MouseButton, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div, point,
    prelude::FluentBuilder as _, px, size,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    tab::{Tab, TabBar, TabVariant},
    tooltip::Tooltip,
};

use crate::panel::DockPanelHandle;
use crate::workspace::TabPressPart;

use super::{
    DOCK_BACK_SVG, MeasuredTabSlot, PIN_SVG, ResolvedMetrics, TabBarRenderContext,
    TabBarTrailingSlot, TabIndicatorPlacement, TabIndicatorScope, TabSlotRecorder,
    ghost_button_variant,
};

mod menu;
use menu::TabActions;
pub(super) use menu::WorkspaceMenuPolicy;

const CHEVRONS_UP_DOWN_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="m5 6 3-3 3 3"/><path d="m5 10 3 3 3-3"/></svg>"#;

pub(super) fn render(
    skin: &ResolvedMetrics,
    trailing: Option<&TabBarTrailingSlot>,
    ctx: &TabBarRenderContext<'_>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let colors = skin.theme.tabs;
    let metrics = &skin.metrics;
    let focused = ctx.is_focused_container && window.is_window_active();
    let node_id = ctx.tabs.node;
    let surface = ctx.surface;
    let visible_members: Vec<(usize, &TabMemberInfo)> = ctx
        .tabs
        .members
        .iter()
        .enumerate()
        .filter(|(_, m)| m.visible)
        .collect();
    let selected_idx = visible_members
        .iter()
        .position(|(_, m)| Some(m.key) == ctx.tabs.selected)
        .unwrap_or(0);
    let gpui_rtl = gpui_kit::base::LayoutDirection::global(cx).is_rtl();
    ctx.tab_slot_recorder
        .record_layout_direction(gpui_rtl, usize::from(gpui_rtl));

    let Some(instance) = ctx.workspace.read(cx).current_surface_instance(surface) else {
        return div().into_any_element();
    };
    let mut bar = TabBar::new(instance.menu_id("dockspace-tabbar", node_id.get()))
        .with_variant(metrics.tab_variant)
        .menu(false)
        .when_some(metrics.tab_max_width, |bar, w| bar.max_width(px(w)))
        .track_scroll(&ctx.scroll_handle)
        .selected_index(selected_idx)
        .h_full()
        .w_full()
        .bg(colors.bar_bg);

    // Precompute per-tab metadata for native right-click context menus & named tab list.
    let tab_metas: Vec<(TabKey, SharedString, bool, Option<DockPanelHandle>)> = visible_members
        .iter()
        .map(|(_, member)| {
            let key = member.key;
            let panel = match key {
                TabKey::Item(item_id) => (ctx.lookup_panel)(item_id),
                TabKey::Layout(_) => None,
            };
            (
                key,
                tab_plain_title(
                    skin,
                    member,
                    panel.as_ref(),
                    ctx.detached_panel_title.as_ref(),
                    cx,
                ),
                (ctx.can_close_member)(key),
                panel,
            )
        })
        .collect();
    let suffix_fg = colors.inactive_ink;
    let suffix_hover_fg = skin.theme.drawers.strip_ink;
    let suffix_button_variant = ghost_button_variant(
        suffix_fg,
        suffix_hover_fg,
        suffix_hover_fg.opacity(0.12),
        cx,
    );
    let binding_for = |key: TabKey| menu::TabBinding {
        instance,
        node: node_id,
        panel: key
            .item()
            .map(|item| ctx.workspace.read(cx).panel_binding(item)),
    };
    let bindings: Vec<_> = tab_metas.iter().map(|meta| binding_for(meta.0)).collect();
    let selected_binding = ctx.tabs.selected.map(binding_for);
    let labels = std::rc::Rc::new(skin.labels.clone());
    let actions_for = |binding| TabActions {
        workspace: ctx.workspace.clone(),
        binding,
        labels: labels.clone(),
        button_variant: suffix_button_variant,
    };
    // Keep Kit's keyboard and touch entry points. Mouse menus follow the dock tab
    // identity because its native trigger can move away from the opening point.
    if !tab_metas.is_empty() {
        let menus: Vec<_> = tab_metas
            .iter()
            .zip(&bindings)
            .map(|(meta, &binding)| (meta.0, actions_for(binding)))
            .collect();
        bar = bar.context_menu(move |tab_idx, menu, window, cx| {
            if let Some((key, actions)) = menus.get(tab_idx) {
                actions.context_menu(*key, menu, window, cx)
            } else {
                menu
            }
        });
    }

    for (((model_ordinal, member), (_, plain_title, can_close, panel_handle)), &binding) in
        visible_members.iter().zip(&tab_metas).zip(&bindings)
    {
        let key = member.key;
        let is_pinned = member.pinned;
        let can_close = *can_close && !is_pinned;
        let is_selected = Some(key) == ctx.tabs.selected;
        let is_hovered = ctx.hovered_tab == Some(key);
        let is_being_dragged = matches!(
            ctx.active_drag_source,
            Some(DragSource::Tab { tabs, key: k }) if tabs == node_id && k == key
        ) || ctx.active_drag_source == Some(DragSource::Tabs(node_id));
        let title_el = panel_handle.as_ref().map_or_else(
            || plain_title.clone().into_any_element(),
            |panel| panel.title(window, cx),
        );
        let tab_icon = match key {
            TabKey::Item(_) => panel_handle.as_ref().and_then(|h| h.tab_icon(cx)),
            TabKey::Layout(_) => {
                Some(Icon::new(IconName::LayoutDashboard).text_color(colors.inactive_ink))
            }
        };
        let tab_tooltip = panel_handle.as_ref().and_then(|h| h.tab_tooltip(cx));
        let layout_tooltip = member.layout_title.clone().map(SharedString::from);
        let can_drag = (ctx.can_drag_member)(key);
        let ws_select = ctx.workspace.clone();
        let ws_drag = ctx.workspace.clone();
        let ws_close = ctx.workspace.clone();
        let ws_middle = ctx.workspace.clone();
        let ws_hover = ctx.workspace.clone();
        let item_uid = (node_id.get() << 16) ^ (*model_ordinal as u64);
        let is_dirty = ctx.workspace.read(cx).tab_is_dirty(key, cx);
        let show_dirty_dot = is_dirty && (!is_hovered || !can_close);
        let show_close_button = can_close && !show_dirty_dot && (is_selected || is_hovered);
        let tab_ink = if !is_selected {
            colors.inactive_ink
        } else if focused {
            colors.active_ink
        } else {
            colors.unfocused_active_ink
        };
        let dwell = ctx
            .hovered_tab_dwell
            .filter(|dwell| dwell.tab == key && !is_selected);
        let close_tooltip = format!("{} — {}", skin.labels.close_tab, plain_title);
        let drag_title = plain_title.clone();

        let expand_tab_padding = !matches!(metrics.tab_variant, TabVariant::Underline);
        let tab_content = h_flex()
            .when(gpui_rtl, Styled::flex_row_reverse)
            .id(("dockspace-tab-item", item_uid))
            .relative()
            .h_full()
            .min_w_0()
            .gap_1p5()
            .items_center()
            .when(expand_tab_padding, |d| d.mx(px(-12.0)).px(px(12.0)))
            .when_some(tab_tooltip, |d, tip| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .when_some(layout_tooltip, |d, title| {
                d.tooltip(move |window, cx| {
                    let title = title.clone();
                    Tooltip::element(move |_, _| {
                        div().id(title.clone()).test_support().child(title.clone())
                    })
                    .build(window, cx)
                })
            })
            .when(can_drag, Styled::cursor_pointer)
            .when(is_being_dragged, |d| d.opacity(colors.dragging_opacity))
            .test_support()
            .when_some(tab_icon, |d, icon| d.child(icon.xsmall()))
            .child(
                div()
                    .id(("dockspace-tab-drag", item_uid))
                    .min_w_0()
                    .truncate()
                    .text_color(tab_ink)
                    .test_support()
                    .child(title_el),
            )
            .when(is_pinned, |this| {
                this.child(
                    div()
                        .id(("dockspace-tab-pinned", item_uid))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .test_support()
                        .child(Icon::default().data(PIN_SVG).xsmall().text_color(tab_ink)),
                )
            })
            .when(can_close || is_dirty, |this| {
                let slot = div()
                    .w(px(18.0))
                    .h(px(18.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(show_dirty_dot, |slot| {
                        slot.child(
                            div()
                                .id(("dockspace-tab-dirty", item_uid))
                                .size(px(7.0))
                                .rounded_full()
                                .bg(colors.dirty_dot)
                                .test_support(),
                        )
                    })
                    .when(show_close_button, |slot| {
                        let ws_press = ws_close.clone();
                        let close_variant =
                            ghost_button_variant(tab_ink, tab_ink, tab_ink.opacity(0.16), cx);
                        slot.child(
                            Button::new(("dockspace-tab-close", item_uid))
                                .custom(close_variant)
                                .xsmall()
                                .compact()
                                .icon(IconName::Close)
                                .tooltip(close_tooltip)
                                .capture_any_mouse_down(move |ev, window, cx| {
                                    ws_press.update(cx, |ws, _| {
                                        if !binding.matches(ws, key, window) {
                                            return;
                                        }
                                        ws.press_tab(
                                            surface,
                                            (node_id, key),
                                            TabPressPart::Close,
                                            ev,
                                            None,
                                            window,
                                        );
                                    });
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(move |event, window, cx| {
                                    cx.stop_propagation();
                                    ws_close.update(cx, |ws, cx| {
                                        if !binding.matches(ws, key, window) {
                                            return;
                                        }
                                        ws.activate_tab_control(
                                            surface,
                                            (node_id, key),
                                            TabPressPart::Close,
                                            event,
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        )
                    });
                this.child(slot)
            })
            .when_some(dwell, |tab, dwell| {
                let progress = if cx.reduce_motion() {
                    1.0
                } else {
                    dwell.progress
                };
                tab.child(
                    div()
                        .id(("dockspace-tab-dwell", item_uid))
                        .absolute()
                        .bottom_0()
                        .when(gpui_rtl, Styled::right_0)
                        .when(!gpui_rtl, Styled::left_0)
                        .w(gpui::relative(progress))
                        .h(px(2.0))
                        .rounded_full()
                        .bg(skin.theme.overlays.tab_dwell_bar)
                        .test_support(),
                )
            });

        let measured_content =
            ctx.tab_slot_recorder
                .record_tab(key, *model_ordinal, is_selected, tab_content);

        let context_actions = actions_for(binding);
        let tab = Tab::new()
            .selected(is_selected)
            .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                cx.stop_propagation();
                context_actions.open_at(key, ev.position, window, cx);
            })
            .capture_any_mouse_down(move |ev, window, cx| {
                ws_drag.update(cx, |ws, _| {
                    if !binding.matches(ws, key, window) {
                        return;
                    }
                    ws.press_tab(
                        surface,
                        (node_id, key),
                        TabPressPart::Body,
                        ev,
                        can_drag.then(|| drag_title.clone()),
                        window,
                    );
                });
            })
            .when(can_close, |tab| {
                tab.on_mouse_down(MouseButton::Middle, move |event, window, cx| {
                    cx.stop_propagation();
                    ws_middle.update(cx, |ws, cx| {
                        if binding.matches(ws, key, window) {
                            ws.middle_tab(surface, node_id, key, event, window, cx);
                        }
                    });
                })
            })
            .on_hover(move |hovered, window, cx| {
                ws_hover.update(cx, |ws, cx| {
                    if binding.matches(ws, key, window) {
                        ws.set_hovered_tab(instance, node_id, key, *hovered, cx);
                    }
                });
            })
            .child(measured_content)
            .on_click(move |event, window, cx| {
                ws_select.update(cx, |ws, cx| {
                    if !binding.matches(ws, key, window) {
                        return;
                    }
                    ws.activate_tab_control(
                        surface,
                        (node_id, key),
                        TabPressPart::Body,
                        event,
                        window,
                        cx,
                    );
                });
            });
        bar = bar.child(tab);
    }

    // Trailing suffix: container trailing slot (e.g. `+` button) + named Tab List + panel toolbar + Edge Dock collapse + Zoom + Actions menu.
    let mut suffix = h_flex()
        .items_center()
        .gap_0p5()
        .when(gpui_rtl, |row| row.flex_row_reverse().pl_1p5())
        .when(!gpui_rtl, Styled::pr_1p5);
    if let Some(trailing) = trailing
        && let Some(el) = (trailing.0)(ctx, window, cx)
    {
        suffix = suffix.child(el);
    }
    if metrics.show_tab_list_button && visible_members.len() > 1 {
        let ws_list = ctx.workspace.clone();
        let items_list: Vec<(TabKey, u64, SharedString, bool, bool)> = visible_members
            .iter()
            .zip(&tab_metas)
            .map(|((ordinal, member), (k, title, ..))| {
                (
                    *k,
                    (node_id.get() << 16) ^ (*ordinal as u64),
                    title.clone(),
                    Some(*k) == ctx.tabs.selected,
                    member.pinned,
                )
            })
            .collect();
        suffix = suffix.child(
            Button::new(instance.menu_id("dockspace-tab-list", node_id.get()))
                .custom(suffix_button_variant)
                .xsmall()
                .compact()
                .icon(Icon::default().data(CHEVRONS_UP_DOWN_SVG))
                .tooltip(skin.labels.list_tabs.clone())
                .dropdown_menu(move |mut menu: PopupMenu, _window, _cx| {
                    menu = menu.scrollable(true);
                    for ((key, row_uid, title, selected, pinned), &binding) in
                        items_list.iter().zip(&bindings)
                    {
                        let ws = ws_list.clone();
                        let key = *key;
                        let item = if *pinned {
                            let label = title.clone();
                            let row_uid = *row_uid;
                            PopupMenuItem::element(move |_, cx| {
                                let rtl = gpui_kit::base::LayoutDirection::global(cx).is_rtl();
                                h_flex()
                                    .when(rtl, Styled::flex_row_reverse)
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .justify_between()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(label.clone()),
                                    )
                                    .child(
                                        div()
                                            .id(("dockspace-tab-list-pinned", row_uid))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .test_support()
                                            .child(
                                                Icon::default()
                                                    .data(PIN_SVG)
                                                    .xsmall()
                                                    .text_color(cx.theme().muted_foreground),
                                            ),
                                    )
                            })
                            .accessibility_label(title.clone())
                        } else {
                            PopupMenuItem::new(title.clone())
                        };
                        menu = menu.item(item.checked(*selected).on_click(move |_, window, cx| {
                            ws.update(cx, |ws, cx| {
                                if binding.matches(ws, key, window) {
                                    let _ = ws.select_tab(node_id, key, window, cx);
                                }
                            });
                        }));
                    }
                    menu
                }),
        );
    }

    if let Some(panel) = &ctx.active_panel {
        for btn in panel.toolbar_buttons(window, cx) {
            suffix = suffix.child(btn);
        }
    }

    if ctx.can_dock_surface_back {
        let ws_dock_back = ctx.workspace.clone();
        suffix = suffix.child(
            Button::new(("dockspace-surface-dockback", node_id.get()))
                .custom(suffix_button_variant)
                .xsmall()
                .compact()
                .icon(Icon::default().data(DOCK_BACK_SVG))
                .tooltip(skin.labels.dock_back_to_main.clone())
                .on_click(move |_, window, cx| {
                    ws_dock_back.update(cx, |ws, cx| {
                        if ws.matches_window(instance, window) {
                            let _ = ws.dock_surface_back_to_primary(surface, cx);
                        }
                    });
                }),
        );
    }

    if let Some(edge_mode) = ctx.edge_mode {
        suffix = suffix.child(super::edge_dock::mode_button(
            &skin.labels,
            ctx.workspace.clone(),
            instance,
            edge_mode,
            node_id.get(),
            suffix_button_variant,
        ));
    }
    if let Some((logical_side, physical_side)) = ctx.collapsible_edge_dock {
        let ws_collapse = ctx.workspace.clone();
        let collapse_icon = match physical_side {
            DockSide::Left => IconName::PanelLeftClose,
            DockSide::Right => IconName::PanelRightClose,
            DockSide::Top => IconName::ChevronUp,
            DockSide::Bottom => IconName::PanelBottom,
        };
        suffix = suffix.child(
            Button::new(("dockspace-collapse-dock", node_id.get()))
                .custom(suffix_button_variant)
                .xsmall()
                .compact()
                .icon(collapse_icon)
                .tooltip(skin.labels.collapse_dock.clone())
                .on_click(move |_, window, cx| {
                    ws_collapse.update(cx, |ws, cx| {
                        if ws.matches_window(instance, window) {
                            let _ = ws.toggle_edge_dock(surface, logical_side, window, cx);
                        }
                    });
                }),
        );
    }

    if (metrics.show_zoom_button || ctx.can_unzoom) && ctx.can_zoom_container {
        let ws_zoom = ctx.workspace.clone();
        let is_zoomed = ctx.can_unzoom;
        let tooltip = if is_zoomed {
            skin.labels.restore_layout.clone()
        } else {
            skin.labels.maximize_panel.clone()
        };
        suffix = suffix.child(
            Button::new(("dockspace-zoom", node_id.get()))
                .custom(suffix_button_variant)
                .xsmall()
                .compact()
                .icon(if is_zoomed {
                    IconName::Minimize
                } else {
                    IconName::Maximize
                })
                .tooltip(tooltip)
                .on_click(move |_, window, cx| {
                    ws_zoom.update(cx, |ws, cx| {
                        if ws.matches_window(instance, window) {
                            let _ = ws.toggle_zoom(surface, ZoomTarget::Node(node_id), window, cx);
                        }
                    });
                }),
        );
    }

    if metrics.show_default_actions_menu
        && let (Some(key), Some(binding)) = (ctx.tabs.selected, selected_binding)
    {
        suffix = suffix.child(actions_for(binding).button(key));
    }

    if (ctx.can_drag_group || ctx.can_zoom_container) && !visible_members.is_empty() {
        let workspace = ctx.workspace.clone();
        let can_drag_group = ctx.can_drag_group;
        let selected = ctx.tabs.selected;
        let title = ctx
            .tabs
            .selected
            .and_then(|key| tab_metas.iter().find(|(member, ..)| *member == key))
            .map_or_else(
                || format!("{}{}", skin.labels.default_group_prefix, node_id.get()).into(),
                |(_, title, ..)| title.clone(),
            );
        bar = bar.last_empty_space(
            div()
                .id(("dockspace-tabs-group-drag", node_id.get()))
                .flex_1()
                .min_w(px(12.0))
                .self_stretch()
                .when(can_drag_group, |d| d.cursor(CursorStyle::OpenHand))
                .test_support()
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    if let (Some(key), Some(binding)) = (selected, selected_binding) {
                        workspace.update(cx, |ws, _| {
                            if binding.matches(ws, key, window) {
                                ws.press_tab(
                                    surface,
                                    (node_id, key),
                                    TabPressPart::Group,
                                    ev,
                                    can_drag_group.then(|| title.clone()),
                                    window,
                                );
                            }
                        });
                    }
                }),
        );
    }

    bar = bar.suffix(ctx.tab_slot_recorder.record_suffix(suffix));
    if (focused || metrics.show_unfocused_tab_indicator)
        && metrics.tab_indicator_placement != TabIndicatorPlacement::None
        && !(metrics.tab_variant == TabVariant::Underline
            && metrics.tab_indicator_placement == TabIndicatorPlacement::Bottom)
    {
        let ink = if focused {
            colors.active_indicator
        } else {
            colors.unfocused_indicator
        };
        let scroll = ctx.scroll_handle.clone();
        let placement = metrics.tab_indicator_placement;
        let inset = px(metrics.tab_indicator_inset_x);
        let thickness = px(metrics.tab_indicator_thickness);
        let active_only = metrics.tab_indicator_scope == TabIndicatorScope::ActiveTab;
        let (rendered_rtl, leading_children) =
            ctx.tab_slot_recorder.scroll_order().unwrap_or_default();
        let count = visible_members.len();
        ctx.tab_slot_recorder.set_indicator(
            gpui::canvas(
                |_, _, _| (),
                move |header, (), window, _| {
                    let (left, right) = if active_only {
                        if count == 0 {
                            return;
                        }
                        let child = leading_children
                            + if rendered_rtl {
                                count - 1 - selected_idx
                            } else {
                                selected_idx
                            };
                        let Some(tab) = scroll.bounds_for_item(child) else {
                            return;
                        };
                        let viewport = scroll.bounds();
                        let offset = scroll.offset().x;
                        (
                            (tab.left() + offset + inset)
                                .max(viewport.left())
                                .max(header.left()),
                            (tab.right() + offset - inset)
                                .min(viewport.right())
                                .min(header.right()),
                        )
                    } else {
                        (header.left() + inset, header.right() - inset)
                    };
                    let height = thickness.min(header.size.height);
                    if right > left && height > px(0.) {
                        let top = if placement == TabIndicatorPlacement::Top {
                            header.top()
                        } else {
                            header.bottom() - height
                        };
                        window.paint_quad(gpui::fill(
                            Bounds::new(point(left, top), size(right - left, height)),
                            ink,
                        ));
                    }
                },
            )
            .size_full()
            .into_any_element(),
        );
    }
    div()
        .id(("dockspace-tabbar-wrap", node_id.get()))
        .relative()
        .w_full()
        .h_full()
        .test_support()
        .child(bar)
        .into_any_element()
}

pub(super) fn tab_plain_title(
    skin: &ResolvedMetrics,
    member: &TabMemberInfo,
    panel: Option<&DockPanelHandle>,
    detached: Option<&(ItemId, SharedString)>,
    cx: &App,
) -> SharedString {
    match member.key {
        TabKey::Item(item_id) => panel.map_or_else(
            || {
                detached.filter(|(item, _)| *item == item_id).map_or_else(
                    || {
                        SharedString::from(format!(
                            "{}{}",
                            skin.labels.default_panel_prefix,
                            item_id.get()
                        ))
                    },
                    |(_, title)| title.clone(),
                )
            },
            |h| h.title_text(cx),
        ),
        TabKey::Layout(node_id) => {
            SharedString::from(member.layout_title.clone().unwrap_or_else(|| {
                format!("{}{}", skin.labels.default_group_prefix, node_id.get())
            }))
        }
    }
}

impl TabSlotRecorder {
    /// Creates a fresh per-frame recorder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Wraps a tab item element without adding a layout node, recording its exact prepainted bounds.
    #[must_use]
    pub fn record_tab(
        &self,
        key: TabKey,
        ordinal: usize,
        selected: bool,
        element: impl IntoElement,
    ) -> AnyElement {
        TabSlotMeasureElement {
            child: element.into_any_element(),
            recorder: self.clone(),
            kind: MeasureKind::Tab {
                key,
                ordinal,
                selected,
            },
        }
        .into_any_element()
    }

    /// Wraps the trailing toolbar suffix without adding a layout node so drag drops over
    /// toolbar buttons clear the tab insertion slot cleanly.
    #[must_use]
    pub fn record_suffix(&self, element: impl IntoElement) -> AnyElement {
        TabSlotMeasureElement {
            child: element.into_any_element(),
            recorder: self.clone(),
            kind: MeasureKind::Suffix,
        }
        .into_any_element()
    }

    /// Records the physical horizontal direction and RTL leading child count used to render this bar
    /// so single-tab drop slots and RTL scroll reveals match the native tab strip identically.
    pub fn record_layout_direction(&self, rtl: bool, rtl_leading_children: usize) {
        let mut guard = self.inner.borrow_mut();
        guard.rendered_rtl = Some(rtl);
        guard.rtl_leading_children = rtl_leading_children;
    }

    pub(crate) fn scroll_order(&self) -> Option<(bool, usize)> {
        let bar = self.inner.borrow();
        Some((bar.rendered_rtl?, bar.rtl_leading_children))
    }

    pub(crate) fn set_indicator(&self, element: AnyElement) {
        self.inner.borrow_mut().indicator = Some(element);
    }

    pub(crate) fn take(&self) -> super::RecordedTabBar {
        let mut guard = self.inner.borrow_mut();
        let mut taken = std::mem::take(&mut *guard);
        // `TabBar` may prepaint tabs in physical (reversed) order under RTL; normalize to logical
        // ordinal order so `MeasuredTabBar::physically_rtl` and slot/gap resolution always agree.
        taken.tabs.sort_by_key(|t| t.ordinal);
        taken
    }
}

#[derive(Clone, Copy)]
enum MeasureKind {
    Tab {
        key: TabKey,
        ordinal: usize,
        selected: bool,
    },
    Suffix,
}

struct TabSlotMeasureElement {
    child: AnyElement,
    recorder: TabSlotRecorder,
    kind: MeasureKind,
}

fn intersect_bounds(a: Bounds<Pixels>, b: Bounds<Pixels>) -> Bounds<Pixels> {
    let min_x = a.origin.x.max(b.origin.x);
    let min_y = a.origin.y.max(b.origin.y);
    let max_x = (a.origin.x + a.size.width).min(b.origin.x + b.size.width);
    let max_y = (a.origin.y + a.size.height).min(b.origin.y + b.size.height);
    Bounds::new(
        point(min_x, min_y),
        size((max_x - min_x).max(px(0.0)), (max_y - min_y).max(px(0.0))),
    )
}

impl Element for TabSlotMeasureElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let visible_bounds = intersect_bounds(bounds, window.content_mask().bounds);
        {
            let mut rec = self.recorder.inner.borrow_mut();
            match self.kind {
                MeasureKind::Tab {
                    key,
                    ordinal,
                    selected,
                } => {
                    rec.tabs.push(MeasuredTabSlot {
                        key,
                        ordinal,
                        selected,
                        bounds,
                        visible_bounds,
                    });
                }
                MeasureKind::Suffix => {
                    rec.suffix_bounds = Some(visible_bounds);
                }
            }
        }
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
