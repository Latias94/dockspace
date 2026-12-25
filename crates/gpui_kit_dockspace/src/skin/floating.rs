//! Contained floating frames, title controls, and provisional window chrome.

use dockspace::{FloatingId, FloatingTitleTarget, LayoutDirection, RootId, SurfaceId, TabKey};
use dockspace_chrome::concentric_inner_radius;
use dockspace_host::actions::DockAction;
use dockspace_host::menus::{
    DisabledPolicy, DrawerMenuStyle, MenuItemRole, MenuOptions, MenuSection, MenuTarget, build_menu,
};
use gpui::{
    AnyElement, App, CursorStyle, Entity, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, SharedString, Styled, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex,
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    v_flex,
};

use crate::workspace::{DockWorkspace, SurfaceInstance};

use super::tab_bar::{WorkspaceMenuPolicy, tab_plain_title};
use super::{
    DOCK_BACK_SVG, DockSkinLabels, FloatingChromeContext, PIN_OFF_SVG, PIN_SVG,
    ProvisionalGhostContext, ResolvedMetrics, SurfaceUnzoomFallbackContext, ghost_button_variant,
};

pub(super) fn render_frame(
    skin: &ResolvedMetrics,
    ctx: &FloatingChromeContext<'_>,
    content: AnyElement,
) -> AnyElement {
    let theme = skin.theme.floating;
    let radius = skin.floating_radius(ctx.floating.outer_bounds);
    div()
        .size_full()
        .relative()
        .rounded(radius)
        .bg(theme.bg)
        .when(skin.shadows, gpui::Styled::shadow_lg)
        .child(content)
        .when(ctx.border_width > px(0.0), |el| {
            el.child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(radius)
                    .border(ctx.border_width)
                    .border_color(if ctx.floating.is_frontmost {
                        theme.border_frontmost
                    } else {
                        theme.border_inactive
                    }),
            )
        })
        .into_any_element()
}

pub(super) fn render_title_bar(
    skin: &ResolvedMetrics,
    ctx: &FloatingChromeContext<'_>,
    cx: &mut App,
) -> AnyElement {
    let Some(visible) = ctx.visible_title_bounds() else {
        return div().into_any_element();
    };
    let theme = skin.theme.floating;
    let fl_id = ctx.floating.id;
    let surface = ctx.surface;
    let panel = ctx.floating.title_target().map(|target| match target {
        FloatingTitleTarget::Tab { key, .. } => key,
        FloatingTitleTarget::Pane(item) => TabKey::Item(item),
    });
    let ws = ctx.workspace.read(cx);
    let Some(instance) = ws.current_surface_instance(surface) else {
        return div().into_any_element();
    };
    let rtl = ws.direction() == LayoutDirection::Rtl;
    let is_dirty = panel.is_some_and(|key| ws.tab_is_dirty(key, cx));
    let title = if let Some(title) = &ctx.floating.title {
        title.clone().into()
    } else if let Some(key) = panel {
        let handle = key.item().and_then(ctx.lookup_panel);
        let fallback = dockspace::TabMemberInfo::new(key);
        let member = ctx
            .floating
            .tree
            .tabs
            .first()
            .and_then(|tabs| tabs.members.iter().find(|member| member.key == key))
            .unwrap_or(&fallback);
        tab_plain_title(skin, member, handle.as_ref(), None, cx)
    } else {
        format!("{}{}", skin.labels.default_floating_prefix, fl_id.get()).into()
    };
    let title_fg = if ctx.floating.is_frontmost {
        theme.title_ink_frontmost
    } else {
        theme.title_ink_inactive
    };
    let button_variant = ghost_button_variant(
        title_fg,
        theme.title_ink_frontmost,
        title_fg.opacity(0.14),
        cx,
    );
    let controls = floating_controls_from_menu(ws, surface, fl_id, ctx, cx);
    let actions = FloatingActions {
        workspace: ctx.workspace.clone(),
        instance,
        surface,
        id: fl_id,
        root: ctx.floating.root,
        labels: skin.labels.clone(),
        button_variant,
    };
    let individual = controls
        .into_iter()
        .filter(|(action, enabled)| *enabled || matches!(action, FloatingAction::Close));
    let panel_menu = panel.is_some() && skin.metrics.show_default_actions_menu;
    let visible_width = visible.width();
    let full_width = 24.0 + 20.0 * (individual.clone().count() + usize::from(panel_menu)) as f64;
    let compact = visible_width < full_width;
    let control_width = if compact {
        // The solver keeps a title slice visible even when most of the frame is off-screen.
        // On a very small viewport, split that slice between the grip and the overflow menu.
        px((visible_width - 24.0).clamp(visible_width.min(20.0) / 2.0, 20.0) as f32)
    } else {
        px(20.0)
    };
    let root = ctx.floating.root;
    let ws_drag = ctx.workspace.clone();
    let drag_handle = div()
        .id(instance.menu_id("dockspace-float-drag", fl_id.get()))
        .flex_1()
        .h_full()
        .min_w_0()
        .flex()
        .when(rtl, Styled::flex_row_reverse)
        .items_center()
        .gap_1()
        .px_1()
        .cursor(CursorStyle::OpenHand)
        .test_support()
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            ws_drag.update(cx, |ws, cx| {
                if ws.matches_window(instance, window)
                    && ws.dockspace().floating_root(surface, fl_id) == Some(root)
                {
                    ws.begin_floating_move_or_drag(surface, fl_id, ev.position, ev.modifiers, cx);
                }
            });
            cx.stop_propagation();
        })
        .when(is_dirty && visible_width >= 32.0, |handle| {
            handle.child(
                div()
                    .id(("dockspace-float-dirty", fl_id.get()))
                    .size(px(7.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(skin.theme.tabs.dirty_dot)
                    .test_support(),
            )
        })
        .child(
            div()
                .min_w_0()
                .text_xs()
                .font_semibold()
                .text_color(if ctx.floating.is_frontmost {
                    theme.title_ink_frontmost
                } else {
                    theme.title_ink_inactive
                })
                .truncate()
                .child(title),
        );
    let drag_handle = if panel.is_some() || compact {
        let actions = actions.clone();
        drag_handle
            .context_menu(move |menu, window, cx| actions.menu(menu, window, cx))
            .into_any_element()
    } else {
        drag_handle.into_any_element()
    };
    let mut controls = h_flex().when(rtl, Styled::flex_row_reverse).items_center();
    if panel_menu || compact {
        let actions = actions.clone();
        controls = controls.child(
            Button::new(instance.menu_id("dockspace-float-more", fl_id.get()))
                .custom(button_variant)
                .xsmall()
                .compact()
                .w(control_width)
                .px_0()
                .flex_shrink_0()
                .icon(IconName::Ellipsis)
                .tooltip(skin.labels.panel_actions.clone())
                .dropdown_menu(move |menu, window, cx| actions.menu(menu, window, cx)),
        );
    }
    if !compact {
        controls = controls.children(
            individual.map(|(action, enabled)| actions.button(action, enabled, control_width)),
        );
    }
    h_flex()
        .id(("dockspace-float-title", fl_id.get()))
        .rounded_t(px(concentric_inner_radius(
            f64::from(skin.floating_radius(ctx.floating.outer_bounds)),
            f64::from(ctx.border_width),
            ctx.floating.outer_bounds,
        ) as f32))
        .size_full()
        .when(rtl, Styled::flex_row_reverse)
        .items_center()
        .bg(if ctx.floating.is_frontmost {
            theme.title_bg_frontmost
        } else {
            theme.title_bg_inactive
        })
        .border_b_1()
        .border_color(theme.title_border)
        .test_support()
        .child(drag_handle)
        .child(controls)
        .into_any_element()
}

fn floating_menu_options() -> MenuOptions {
    MenuOptions {
        disabled_policy: DisabledPolicy::ShowDisabled,
        drawer_style: DrawerMenuStyle::ModeFirst,
        include_pin_action: true,
        floating_includes_zoom: true,
    }
}

fn floating_controls_from_menu(
    ws: &DockWorkspace,
    surface: SurfaceId,
    id: FloatingId,
    ctx: &FloatingChromeContext<'_>,
    cx: &App,
) -> [(FloatingAction, bool); 3] {
    let mut can_dock_back = ctx.can_dock_back;
    let mut can_pop_out = ctx.can_pop_out;
    let mut can_close = ctx.can_close;
    if let Some(layout) = ws.last_layout(surface) {
        let policy = WorkspaceMenuPolicy::new(ws, cx);
        for section in build_menu(
            ws.dockspace(),
            layout,
            MenuTarget::Floating { id },
            floating_menu_options(),
            &policy,
        ) {
            if let MenuSection::Window(items) | MenuSection::Close(items) = section {
                for item in items {
                    match item.role {
                        MenuItemRole::DockFloatingBack => can_dock_back = item.enabled,
                        MenuItemRole::PopOut => can_pop_out = item.enabled,
                        MenuItemRole::Close => can_close = item.enabled,
                        _ => {}
                    }
                }
            }
        }
    }
    [
        (FloatingAction::DockBack, can_dock_back),
        (FloatingAction::PopOut, can_pop_out),
        (FloatingAction::Close, can_close),
    ]
}

#[derive(Clone, Copy)]
enum FloatingAction {
    DockBack,
    PopOut,
    Close,
}

impl FloatingAction {
    fn appearance(self, labels: &DockSkinLabels) -> (&'static str, SharedString, Icon) {
        match self {
            Self::DockBack => (
                "dockspace-float-dockback",
                labels.dock_back.clone(),
                Icon::default().data(DOCK_BACK_SVG),
            ),
            Self::PopOut => (
                "dockspace-float-popout",
                labels.pop_out_to_os_window.clone(),
                Icon::new(IconName::ExternalLink),
            ),
            Self::Close => (
                "dockspace-float-close",
                labels.close_floating_window.clone(),
                Icon::new(IconName::Close),
            ),
        }
    }
}

#[derive(Clone)]
struct FloatingActions {
    workspace: Entity<DockWorkspace>,
    instance: SurfaceInstance,
    surface: SurfaceId,
    id: FloatingId,
    root: RootId,
    labels: DockSkinLabels,
    button_variant: ButtonCustomVariant,
}

impl FloatingActions {
    fn run(&self, action: FloatingAction, window: &mut Window, cx: &mut App) {
        cx.stop_propagation();
        self.workspace.update(cx, |ws, cx| {
            if !ws.matches_window(self.instance, window)
                || ws.dockspace().floating_root(self.surface, self.id) != Some(self.root)
            {
                return;
            }
            match action {
                FloatingAction::DockBack => {
                    if dockspace_host::actions::DockAction::DockFloatingBack(self.surface, self.id)
                        .eligible(ws.dockspace(), None)
                    {
                        let _ = ws.dock_floating_back(self.surface, self.id, window, cx);
                    }
                }
                FloatingAction::PopOut => {
                    let _ = ws.pop_out_floating(self.id, window, cx);
                }
                FloatingAction::Close => {
                    let _ = ws.request_interactive_close(
                        dockspace::CloseScope::Root(self.root),
                        window,
                        cx,
                    );
                }
            }
        });
    }

    fn button(&self, action: FloatingAction, enabled: bool, width: Pixels) -> Button {
        let (id, label, icon) = action.appearance(&self.labels);
        let actions = self.clone();
        Button::new((id, self.id.get()))
            .custom(self.button_variant)
            .xsmall()
            .compact()
            .w(width)
            .px_0()
            .flex_shrink_0()
            .icon(icon)
            .disabled(!enabled)
            .tooltip(label)
            .on_click(move |_, window, cx| actions.run(action, window, cx))
    }

    fn menu(&self, mut menu: PopupMenu, window: &mut Window, cx: &mut App) -> PopupMenu {
        let sections = {
            let ws = self.workspace.read(cx);
            if !ws.matches_window(self.instance, window)
                || ws.dockspace().floating_root(self.surface, self.id) != Some(self.root)
            {
                return menu;
            }
            let Some(layout) = ws.last_layout(self.surface) else {
                return menu;
            };
            let policy = WorkspaceMenuPolicy::new(ws, cx);
            build_menu(
                ws.dockspace(),
                layout,
                MenuTarget::Floating { id: self.id },
                floating_menu_options(),
                &policy,
            )
        };
        menu = menu.scrollable(true);
        let mut has_prior_section = false;
        for section in sections {
            match section {
                MenuSection::Layout(items) => {
                    let mut added_any = false;
                    for item in items {
                        let entry = match (item.role, item.action) {
                            (MenuItemRole::PinTab, DockAction::PinTab(tabs, key)) => {
                                let actions = self.clone();
                                PopupMenuItem::new(self.labels.pin_tab.clone())
                                    .icon(Icon::default().data(PIN_SVG))
                                    .disabled(!item.enabled)
                                    .on_click(move |_, window, cx| {
                                        actions.update_if_live(window, cx, |ws, _, cx| {
                                            let _ = ws.pin_tab(tabs, key, cx);
                                        });
                                    })
                            }
                            (MenuItemRole::UnpinTab, DockAction::UnpinTab(tabs, key)) => {
                                let actions = self.clone();
                                PopupMenuItem::new(self.labels.unpin_tab.clone())
                                    .icon(Icon::default().data(PIN_OFF_SVG))
                                    .disabled(!item.enabled)
                                    .on_click(move |_, window, cx| {
                                        actions.update_if_live(window, cx, |ws, _, cx| {
                                            let _ = ws.unpin_tab(tabs, key, cx);
                                        });
                                    })
                            }
                            (
                                MenuItemRole::Zoom,
                                DockAction::ZoomTab(target_surface, tabs, key),
                            ) => {
                                let actions = self.clone();
                                PopupMenuItem::new(self.labels.maximize_panel.clone())
                                    .icon(IconName::Maximize)
                                    .disabled(!item.enabled)
                                    .on_click(move |_, window, cx| {
                                        actions.update_if_live(window, cx, |ws, _, cx| {
                                            let _ = ws.zoom_tab(target_surface, tabs, key, cx);
                                        });
                                    })
                            }
                            (MenuItemRole::Zoom, DockAction::Zoom(target_surface, target)) => {
                                let actions = self.clone();
                                PopupMenuItem::new(self.labels.maximize_panel.clone())
                                    .icon(IconName::Maximize)
                                    .disabled(!item.enabled)
                                    .on_click(move |_, window, cx| {
                                        actions.update_if_live(window, cx, |ws, _, cx| {
                                            let _ = ws.zoom(target_surface, target, cx);
                                        });
                                    })
                            }
                            (MenuItemRole::Unzoom, DockAction::Unzoom(target_surface)) => {
                                let actions = self.clone();
                                PopupMenuItem::new(self.labels.restore_layout.clone())
                                    .icon(IconName::Minimize)
                                    .disabled(!item.enabled)
                                    .on_click(move |_, window, cx| {
                                        actions.update_if_live(window, cx, |ws, _, cx| {
                                            let _ = ws.unzoom(target_surface, cx);
                                        });
                                    })
                            }
                            _ => continue,
                        };
                        if !added_any && has_prior_section {
                            menu = menu.separator();
                        }
                        menu = menu.item(entry);
                        added_any = true;
                    }
                    if added_any {
                        has_prior_section = true;
                    }
                }
                MenuSection::PanelCustom(item) => {
                    if let Some(panel) = self.workspace.read(cx).panel(item) {
                        if has_prior_section {
                            menu = menu.separator();
                        }
                        menu = panel.popup_menu(menu, window, cx);
                        has_prior_section = true;
                    }
                }
                MenuSection::Window(items) | MenuSection::Close(items) => {
                    let mut added_any = false;
                    for item in items {
                        let action = match item.role {
                            MenuItemRole::DockFloatingBack => FloatingAction::DockBack,
                            MenuItemRole::PopOut => FloatingAction::PopOut,
                            MenuItemRole::Close => FloatingAction::Close,
                            _ => continue,
                        };
                        if !added_any && has_prior_section {
                            menu = menu.separator();
                        }
                        let (_, label, icon) = action.appearance(&self.labels);
                        let actions = self.clone();
                        menu = menu.item(
                            PopupMenuItem::new(label)
                                .icon(icon)
                                .disabled(!item.enabled)
                                .on_click(move |_, window, cx| actions.run(action, window, cx)),
                        );
                        added_any = true;
                    }
                    if added_any {
                        has_prior_section = true;
                    }
                }
                MenuSection::TabList(_) => {}
            }
        }
        menu
    }

    fn update_if_live(
        &self,
        window: &mut Window,
        cx: &mut App,
        apply: impl FnOnce(&mut DockWorkspace, &mut Window, &mut gpui::Context<DockWorkspace>),
    ) {
        cx.stop_propagation();
        self.workspace.update(cx, |ws, cx| {
            if ws.matches_window(self.instance, window)
                && ws.dockspace().floating_root(self.surface, self.id) == Some(self.root)
            {
                apply(ws, window, cx);
            }
        });
    }
}

pub(super) fn render_surface_unzoom_button(
    skin: &ResolvedMetrics,
    ctx: SurfaceUnzoomFallbackContext,
    cx: &App,
) -> AnyElement {
    corner_button(
        skin,
        ("dockspace-surface-unzoom", ctx.surface.get()).into(),
        Icon::new(IconName::Minimize),
        ctx.label,
        ctx.on_restore,
        cx,
    )
}

pub(crate) fn corner_button(
    skin: &ResolvedMetrics,
    id: gpui::ElementId,
    icon: Icon,
    label: SharedString,
    action: super::SurfaceUnzoomAction,
    cx: &App,
) -> AnyElement {
    let theme = skin.theme.floating;
    let fg = theme.title_ink_frontmost;
    let variant = ghost_button_variant(fg, fg, fg.opacity(0.14), cx);
    div()
        .size_full()
        .when(skin.shadows, Styled::shadow_sm)
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .rounded(skin.radius)
        .bg(theme.title_bg_frontmost)
        .border_1()
        .border_color(theme.title_border)
        .child(
            Button::new(id)
                .custom(variant)
                .xsmall()
                .compact()
                .icon(icon)
                .tooltip(label)
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    action(window, cx);
                }),
        )
        .into_any_element()
}

pub(super) fn render_provisional_ghost(
    skin: &ResolvedMetrics,
    ctx: ProvisionalGhostContext<'_>,
    rtl: bool,
) -> AnyElement {
    let theme = skin.theme.floating;
    let outer_radius = skin.metrics.floating_radius.unwrap_or_default().max(0.0);
    let radius = px(outer_radius);
    let inner_radius = px((outer_radius - 2.0).max(0.0));
    let use_shadow = skin.shadows;
    let mut root = v_flex()
        .size_full()
        .relative()
        .rounded(radius)
        .p(px(2.0))
        .bg(theme.bg.opacity(0.92))
        .when(use_shadow, gpui::Styled::shadow_lg)
        .overflow_hidden()
        .when(skin.metrics.floating_title_height > 0.0, |root| {
            root.child(
                h_flex()
                    .when(rtl, Styled::flex_row_reverse)
                    .h(px(skin.metrics.floating_title_height))
                    .rounded_t(inner_radius)
                    .px_3()
                    .gap_2()
                    .items_center()
                    .bg(theme.title_bg_frontmost.opacity(0.94))
                    .border_b_1()
                    .border_color(theme.title_border)
                    .child(
                        Icon::new(IconName::ExternalLink)
                            .xsmall()
                            .text_color(theme.title_ink_frontmost),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.title_ink_frontmost)
                            .truncate()
                            .child(if ctx.title.is_empty() {
                                skin.labels.floating_window_fallback.clone()
                            } else {
                                ctx.title.to_owned().into()
                            }),
                    ),
            )
        });

    if let Some(preview) = ctx.preview {
        root = root
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(preview),
            )
            .child(
                h_flex()
                    .h(px(24.0))
                    .rounded_b(inner_radius)
                    .px_3()
                    .items_center()
                    .justify_center()
                    .bg(theme.title_bg_frontmost.opacity(0.90))
                    .border_t_1()
                    .border_color(theme.title_border)
                    .text_xs()
                    .text_color(theme.title_ink_inactive)
                    .truncate()
                    .child(skin.labels.provisional_ghost_hint.clone()),
            );
    } else {
        root = root.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .px_4()
                .text_xs()
                .text_color(theme.title_ink_inactive)
                .child(skin.labels.provisional_ghost_hint.clone()),
        );
    }

    root.child(
        div()
            .absolute()
            .inset_0()
            .rounded(radius)
            .border_2()
            .border_color(theme.border_frontmost),
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::{
        DockLayout, DockNode, DockPolicy, DockRoot, FloatingSpec, ItemId, LogicalRect, MAIN_SURFACE,
    };
    use gpui::TestAppContext;

    #[gpui_kit::test]
    fn floating_menu_requires_matching_window_root_session_and_layout(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let id = FloatingId::const_new::<7>();
        let root = RootId::const_new::<8>();
        let mut layout = DockLayout::single(DockNode::central_tabs([ItemId::const_new::<1>()]));
        layout.surfaces[0].floating.push(FloatingSpec::new(
            id,
            DockRoot::new(root, DockNode::pane(ItemId::const_new::<2>())),
            LogicalRect::new(20., 20., 340., 220.).unwrap(),
        ));
        let workspace =
            cx.update(|cx| DockWorkspace::new(layout.clone(), DockPolicy::default(), cx).unwrap());
        let host =
            cx.add_window(|_, cx| crate::DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        let peer = cx.add_window(|_, _| gpui::Empty);
        cx.run_until_parked();
        let actions = cx.update(|cx| {
            let ink = gpui::hsla(0., 0., 0., 1.);
            FloatingActions {
                workspace: workspace.clone(),
                instance: workspace
                    .read(cx)
                    .current_surface_instance(MAIN_SURFACE)
                    .unwrap(),
                surface: MAIN_SURFACE,
                id,
                root,
                labels: DockSkinLabels::default(),
                button_variant: ghost_button_variant(ink, ink, ink, cx),
            }
        });
        let empty = |actions: &FloatingActions, window: &mut Window, cx: &mut App| {
            PopupMenu::build(window, cx, |menu, window, cx| {
                actions.menu(menu, window, cx)
            })
            .read(cx)
            .is_empty()
        };
        peer.update(cx, |_, window, cx| assert!(empty(&actions, window, cx)))
            .unwrap();
        let current = host
            .update(cx, |_, window, cx| {
                assert!(!empty(&actions, window, cx));
                let wrong = FloatingActions {
                    root: RootId::const_new::<9>(),
                    ..actions.clone()
                };
                assert!(empty(&wrong, window, cx));
                workspace.update(cx, |ws, cx| ws.reset_layout(layout, cx).unwrap());
                let current = FloatingActions {
                    instance: workspace
                        .read(cx)
                        .current_surface_instance(MAIN_SURFACE)
                        .unwrap(),
                    ..actions.clone()
                };
                assert!(workspace.read(cx).last_layout(MAIN_SURFACE).is_none());
                assert!(empty(&current, window, cx));
                current
            })
            .unwrap();
        cx.run_until_parked();
        host.update(cx, |_, window, cx| {
            assert!(!empty(&current, window, cx));
            assert!(empty(&actions, window, cx));
        })
        .unwrap();
    }
}
