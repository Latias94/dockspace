//! Tab actions shared by the overflow button and context menu.

use dockspace::{
    CloseScope, DockSide, Dockspace, EdgeDockMode, ItemId, NodeId, SurfaceId, TabKey, ZoomTarget,
};
use dockspace_host::actions::DockAction;
use dockspace_host::menus::{
    DisabledPolicy, DrawerMenuStyle, MenuHostPolicy, MenuItem, MenuItemRole, MenuOptions,
    MenuSection, MenuTarget, build_menu,
};
use gpui::{App, Entity, IntoElement, Pixels, Point, Window};
use gpui_kit::component::{
    Icon, IconName, Sizable as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
};

use crate::skin::{
    DOCK_BACK_SVG, DockSkinLabels, FLOAT_WINDOW_SVG, GUIDE_SPLIT_BOTTOM_SVG, GUIDE_SPLIT_RIGHT_SVG,
    PIN_OFF_SVG, PIN_SVG,
};
use crate::workspace::{DockWorkspace, SurfaceInstance};

const SPLIT_RIGHT_SVG: &[u8] = GUIDE_SPLIT_RIGHT_SVG;
const SPLIT_DOWN_SVG: &[u8] = GUIDE_SPLIT_BOTTOM_SVG;

pub(in crate::skin) struct WorkspaceMenuPolicy<'a> {
    ws: &'a DockWorkspace,
    cx: &'a App,
}

impl<'a> WorkspaceMenuPolicy<'a> {
    pub(in crate::skin) const fn new(ws: &'a DockWorkspace, cx: &'a App) -> Self {
        Self { ws, cx }
    }
}

impl MenuHostPolicy for WorkspaceMenuPolicy<'_> {
    fn can_close_scope(&self, _core: &Dockspace, scope: CloseScope) -> bool {
        !self.ws.has_primary_close() && self.ws.can_close_scope_in_chrome(scope, self.cx)
    }

    fn can_zoom(&self, _core: &Dockspace, surface: SurfaceId, target: ZoomTarget) -> bool {
        self.ws.can_zoom_target_in_chrome(surface, target, self.cx)
    }

    fn can_zoom_tab(
        &self,
        _core: &Dockspace,
        surface: SurfaceId,
        tabs: NodeId,
        key: TabKey,
    ) -> bool {
        self.ws.can_zoom_tab_key(surface, tabs, key, self.cx)
    }

    fn can_dock_pop_out_back(&self, core: &Dockspace, surface: SurfaceId) -> bool {
        self.ws.has_live_primary_window() && core.can_dock_back(surface).is_ok()
    }

    fn has_panel_custom_actions(&self, item: ItemId) -> bool {
        self.ws.panel(item).is_some()
    }
}

#[derive(Clone, Copy)]
pub(super) struct TabBinding {
    pub(super) instance: SurfaceInstance,
    pub(super) node: NodeId,
    pub(super) panel: Option<crate::workspace::PanelBinding>,
}

impl TabBinding {
    pub(super) fn matches(self, ws: &DockWorkspace, key: TabKey, window: &Window) -> bool {
        let core = ws.dockspace();
        ws.matches_window(self.instance, window)
            && self.panel == key.item().map(|item| ws.panel_binding(item))
            && core.tabs_members(self.node).is_some_and(|members| {
                members
                    .iter()
                    .any(|member| member.visible && member.key == key)
            })
            && core
                .node_location(self.node)
                .is_some_and(|(surface, _)| surface == self.instance.surface())
    }
}

#[derive(Clone)]
pub(super) struct TabActions {
    pub(super) workspace: Entity<DockWorkspace>,
    pub(super) binding: TabBinding,
    pub(super) labels: std::rc::Rc<DockSkinLabels>,
    pub(super) button_variant: ButtonCustomVariant,
}

impl TabActions {
    pub(super) fn open_at(
        &self,
        key: TabKey,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.binding.matches(self.workspace.read(cx), key, window) {
            return;
        }
        let menu = PopupMenu::build(window, cx, |menu, window, cx| {
            self.context_menu(key, menu, window, cx)
        });
        self.workspace.update(cx, |ws, cx| {
            if !self.binding.matches(ws, key, window) {
                return;
            }
            ws.open_tab_context_menu(
                self.binding.instance.surface(),
                (self.binding.node, key),
                position,
                menu,
                window,
                cx,
            );
        });
    }

    pub(super) fn button(self, key: TabKey) -> impl IntoElement {
        let button_variant = self.button_variant;
        Button::new(
            self.binding
                .instance
                .menu_id("dockspace-more", self.binding.node.get()),
        )
        .custom(button_variant)
        .xsmall()
        .compact()
        .icon(IconName::Ellipsis)
        .tooltip(self.labels.panel_actions.clone())
        .dropdown_menu(move |menu, window, cx| {
            self.menu_for(
                MenuTarget::PanelActions {
                    node: self.binding.node,
                    key,
                },
                key,
                menu,
                window,
                cx,
            )
        })
    }

    pub(super) fn context_menu(
        &self,
        key: TabKey,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut App,
    ) -> PopupMenu {
        self.menu_for(
            MenuTarget::TabContext {
                tabs: self.binding.node,
                key,
            },
            key,
            menu,
            window,
            cx,
        )
    }

    fn menu_for(
        &self,
        target: MenuTarget,
        key: TabKey,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut App,
    ) -> PopupMenu {
        let binding = self.binding;
        let surface = binding.instance.surface();
        let mut menu = menu.scrollable(true);
        let sections = {
            let ws = self.workspace.read(cx);
            if !binding.matches(ws, key, window) {
                return menu;
            }
            let Some(layout) = ws.last_layout(surface) else {
                return menu;
            };
            let policy = WorkspaceMenuPolicy::new(ws, cx);
            let options = MenuOptions {
                disabled_policy: DisabledPolicy::OmitDisabled,
                drawer_style: DrawerMenuStyle::ModeFirst,
                include_pin_action: true,
                floating_includes_zoom: true,
            };
            build_menu(ws.dockspace(), layout, target, options, &policy)
        };

        let mut has_prior_section = false;
        for section in sections {
            match section {
                MenuSection::TabList(_) => {}
                MenuSection::PanelCustom(item) => {
                    if let Some(panel) = self.workspace.read(cx).panel(item) {
                        if has_prior_section {
                            menu = menu.separator();
                        }
                        menu = panel.popup_menu(menu, window, cx);
                        has_prior_section = true;
                    }
                }
                MenuSection::Layout(items)
                | MenuSection::Window(items)
                | MenuSection::Close(items) => {
                    if items.is_empty() {
                        continue;
                    }
                    if has_prior_section {
                        menu = menu.separator();
                    }
                    for item in items {
                        menu = self.push_menu_item(menu, binding, key, item);
                    }
                    has_prior_section = true;
                }
            }
        }
        menu
    }

    fn push_menu_item(
        &self,
        menu: PopupMenu,
        binding: TabBinding,
        key: TabKey,
        item: MenuItem,
    ) -> PopupMenu {
        let workspace = self.workspace.clone();
        let labels = &self.labels;
        let (surface, node) = (binding.instance.surface(), binding.node);
        let disabled = !item.enabled;
        match item.role {
            MenuItemRole::SelectTab { .. } => menu,
            MenuItemRole::SetDrawerMode { side, target_mode } => {
                let (label, icon) = match target_mode {
                    EdgeDockMode::Island => (
                        labels.show_as_island.clone(),
                        Icon::default().data(FLOAT_WINDOW_SVG),
                    ),
                    EdgeDockMode::Docked => (
                        labels.dock_to_edge.clone(),
                        Icon::default().data(DOCK_BACK_SVG),
                    ),
                };
                menu.item(
                    PopupMenuItem::new(label)
                        .icon(icon)
                        .disabled(disabled)
                        .on_click(move |_, window, cx| {
                            workspace.update(cx, |ws, cx| {
                                if binding.matches(ws, key, window)
                                    && ws.dockspace().edge_dock_mode(surface, side)
                                        != Some(target_mode)
                                {
                                    let _ = ws.toggle_edge_dock_mode(surface, side, cx);
                                }
                            });
                        }),
                )
            }
            MenuItemRole::CollapseDrawer {
                side,
                physical_side,
            } => {
                let icon = match physical_side {
                    DockSide::Left => IconName::PanelLeftClose,
                    DockSide::Right => IconName::PanelRightClose,
                    DockSide::Top => IconName::ChevronUp,
                    DockSide::Bottom => IconName::PanelBottom,
                };
                menu.item(
                    PopupMenuItem::new(labels.collapse_dock.clone())
                        .icon(icon)
                        .disabled(disabled)
                        .on_click(move |_, window, cx| {
                            workspace.update(cx, |ws, cx| {
                                if binding.matches(ws, key, window) {
                                    let _ = ws.toggle_edge_dock(surface, side, window, cx);
                                }
                            });
                        }),
                )
            }
            MenuItemRole::PinTab => menu.item(
                PopupMenuItem::new(labels.pin_tab.clone())
                    .icon(Icon::default().data(PIN_SVG))
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                let _ = ws.pin_tab(node, key, cx);
                            }
                        });
                    }),
            ),
            MenuItemRole::UnpinTab => menu.item(
                PopupMenuItem::new(labels.unpin_tab.clone())
                    .icon(Icon::default().data(PIN_OFF_SVG))
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                let _ = ws.unpin_tab(node, key, cx);
                            }
                        });
                    }),
            ),
            MenuItemRole::SplitRight | MenuItemRole::SplitDown => {
                let DockAction::Split(tabs_node, tab_key, zone) = item.action else {
                    return menu;
                };
                let (label, icon) = if item.role == MenuItemRole::SplitRight {
                    (&labels.split_right, SPLIT_RIGHT_SVG)
                } else {
                    (&labels.split_down, SPLIT_DOWN_SVG)
                };
                menu.item(
                    PopupMenuItem::new(label.clone())
                        .icon(Icon::default().data(icon))
                        .disabled(disabled)
                        .on_click(move |_, window, cx| {
                            workspace.update(cx, |ws, cx| {
                                if binding.matches(ws, tab_key, window) {
                                    let _ = ws.split_tab(tabs_node, tab_key, zone, cx);
                                }
                            });
                        }),
                )
            }
            MenuItemRole::Zoom => match item.action {
                DockAction::ZoomTab(target_surface, tabs, tab_key) => menu.item(
                    PopupMenuItem::new(labels.maximize_panel.clone())
                        .icon(IconName::Maximize)
                        .disabled(disabled)
                        .on_click(move |_, window, cx| {
                            workspace.update(cx, |ws, cx| {
                                if binding.matches(ws, tab_key, window) {
                                    let _ = ws.zoom_tab(target_surface, tabs, tab_key, cx);
                                }
                            });
                        }),
                ),
                DockAction::Zoom(target_surface, target) => menu.item(
                    PopupMenuItem::new(labels.maximize_panel.clone())
                        .icon(IconName::Maximize)
                        .disabled(disabled)
                        .on_click(move |_, window, cx| {
                            workspace.update(cx, |ws, cx| {
                                if binding.matches(ws, key, window) {
                                    let _ = ws.zoom(target_surface, target, cx);
                                }
                            });
                        }),
                ),
                _ => menu,
            },
            MenuItemRole::Unzoom => menu.item(
                PopupMenuItem::new(labels.restore_layout.clone())
                    .icon(IconName::Minimize)
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                let _ = ws.unzoom(surface, cx);
                            }
                        });
                    }),
            ),
            MenuItemRole::Float => menu.item(
                PopupMenuItem::new(labels.float_in_window.clone())
                    .icon(Icon::default().data(FLOAT_WINDOW_SVG))
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                let _ = ws.float_tab(surface, node, key, window, cx);
                            }
                        });
                    }),
            ),
            MenuItemRole::PopOut => menu.item(
                PopupMenuItem::new(labels.pop_out_to_os_window.clone())
                    .icon(IconName::ExternalLink)
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                let _ = ws.pop_out_tab(node, key, window, cx);
                            }
                        });
                    }),
            ),
            MenuItemRole::DockFloatingBack => {
                let DockAction::DockFloatingBack(target_surface, floating) = item.action else {
                    return menu;
                };
                menu.item(
                    PopupMenuItem::new(labels.dock_back.clone())
                        .icon(Icon::default().data(DOCK_BACK_SVG))
                        .disabled(disabled)
                        .on_click(move |_, window, cx| {
                            workspace.update(cx, |ws, cx| {
                                if binding.matches(ws, key, window) {
                                    let _ =
                                        ws.dock_floating_back(target_surface, floating, window, cx);
                                }
                            });
                        }),
                )
            }
            MenuItemRole::DockPopOutBack => menu.item(
                PopupMenuItem::new(labels.dock_back_to_main.clone())
                    .icon(Icon::default().data(DOCK_BACK_SVG))
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                let _ = ws.dock_surface_back_to_primary(surface, cx);
                            }
                        });
                    }),
            ),
            MenuItemRole::Close => menu.item(
                PopupMenuItem::new(labels.close_tab.clone())
                    .icon(IconName::Close)
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                let _ = ws.request_interactive_close(key.close_scope(), window, cx);
                            }
                        });
                    }),
            ),
            MenuItemRole::CloseOtherTabs => menu.item(
                PopupMenuItem::new(labels.close_other_tabs.clone())
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                ws.close_other_tabs(node, key, window, cx);
                            }
                        });
                    }),
            ),
            MenuItemRole::CloseTabsToRight => menu.item(
                PopupMenuItem::new(labels.close_tabs_to_right.clone())
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                ws.close_tabs_to_right(node, key, window, cx);
                            }
                        });
                    }),
            ),
            MenuItemRole::CloseAllTabs => menu.item(
                PopupMenuItem::new(labels.close_all_tabs.clone())
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                ws.close_all_tabs(node, window, cx);
                            }
                        });
                    }),
            ),
        }
    }
}
