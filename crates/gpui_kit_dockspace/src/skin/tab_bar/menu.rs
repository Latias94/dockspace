//! Tab actions shared by the overflow button and context menu.

use dockspace::{
    DockSide, DragSource, DropZone, EdgeDockMode, LayoutDirection, NodeId, TabKey, ZoomTarget,
};
use gpui::{App, Entity, IntoElement, Pixels, Point, Window};
use gpui_kit::component::{
    Icon, IconName, Sizable as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
};

use crate::skin::{
    DOCK_BACK_SVG, DockSkinLabels, FLOAT_WINDOW_SVG, GUIDE_SPLIT_BOTTOM_SVG, GUIDE_SPLIT_RIGHT_SVG,
};
use crate::workspace::{DockWorkspace, SurfaceInstance};
use dockspace::TabSelection;

const SPLIT_RIGHT_SVG: &[u8] = GUIDE_SPLIT_RIGHT_SVG;
const SPLIT_DOWN_SVG: &[u8] = GUIDE_SPLIT_BOTTOM_SVG;

fn split_tab_actions(
    mut menu: PopupMenu,
    workspace: &Entity<DockWorkspace>,
    node: NodeId,
    key: TabKey,
    labels: &DockSkinLabels,
) -> PopupMenu {
    for (label, icon, zone) in [
        (&labels.split_right, SPLIT_RIGHT_SVG, DropZone::Right),
        (&labels.split_down, SPLIT_DOWN_SVG, DropZone::Bottom),
    ] {
        let workspace = workspace.clone();
        menu = menu.item(
            PopupMenuItem::new(label.clone())
                .icon(Icon::default().data(icon))
                .on_click(move |_, _, cx| {
                    workspace.update(cx, |ws, cx| {
                        let zone =
                            if zone == DropZone::Right && ws.direction() == LayoutDirection::Rtl {
                                DropZone::Left
                            } else {
                                zone
                            };
                        let _ = ws.split_tab(node, key, zone, cx);
                    });
                }),
        );
    }
    menu
}

#[derive(Clone, Copy)]
pub(super) struct TabBinding {
    pub(super) instance: SurfaceInstance,
    pub(super) node: NodeId,
}

impl TabBinding {
    pub(super) fn matches(self, ws: &DockWorkspace, key: TabKey, window: &Window) -> bool {
        let core = ws.dockspace();
        ws.matches_window(self.instance, window)
            && core.tabs_members(self.node).is_some_and(|members| {
                members
                    .iter()
                    .any(|member| member.visible && member.key == key)
            })
            && core
                .items_in_node(self.node)
                .first()
                .and_then(|&item| core.item_location(item))
                .is_some_and(|location| location.surface == self.instance.surface())
    }
}

#[derive(Clone)]
pub(super) struct TabActions {
    pub(super) workspace: Entity<DockWorkspace>,
    pub(super) binding: TabBinding,
    pub(super) dock_back: bool,
    pub(super) edge_mode: Option<(DockSide, EdgeDockMode)>,
    pub(super) labels: DockSkinLabels,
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
            self.menu(key, menu, window, cx)
        });
        self.workspace.update(cx, |ws, cx| {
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
        .dropdown_menu(move |menu, window, cx| self.menu(key, menu, window, cx))
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn menu(
        &self,
        key: TabKey,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut App,
    ) -> PopupMenu {
        let Self {
            workspace,
            binding,
            dock_back,
            edge_mode,
            labels,
            button_variant: _,
        } = self;
        let binding = *binding;
        let (surface, node) = (binding.instance.surface(), binding.node);
        let mut menu = menu.scrollable(true);
        let ws = workspace.read(cx);
        let dockspace = ws.dockspace();
        if !binding.matches(ws, key, window) {
            return menu;
        }
        let source = DragSource::Tab { tabs: node, key };
        let can_split = dockspace.can_split_tab(node, key).is_ok();
        let can_float = dockspace.can_float(source).is_ok();
        let can_pop_out = dockspace.can_pop_out(source).is_ok();
        let can_restore = dockspace.can_unzoom(surface);
        let can_zoom = can_restore || ws.can_zoom_tab_key(surface, node, key, cx);
        let can_close = dockspace.can_close_tab(node, key)
            && ws.can_close_scope_in_chrome(key.close_scope(), cx);
        let can_close_all = ws.can_close_tab_batch(node, TabSelection::All, cx);
        let can_close_other = ws.can_close_tab_batch(node, TabSelection::Others(key), cx);
        let can_close_right = ws.can_close_tab_batch(node, TabSelection::RightOf(key), cx);
        let panel = key.item().and_then(|item| ws.panel(item));
        let dock_back = *dock_back
            && dockspace_host::actions::DockAction::DockPopOutBack(surface)
                .eligible(dockspace, None);

        if let Some((side, mode)) = *edge_mode
            && dockspace.can_change_edge_dock_mode(surface, side)
        {
            let workspace = workspace.clone();
            let (label, icon) = super::super::edge_dock::mode_action(labels, mode);
            menu = menu.item(
                PopupMenuItem::new(label)
                    .icon(icon)
                    .on_click(move |_, _, cx| {
                        workspace.update(cx, |ws, cx| {
                            let _ = ws.toggle_edge_dock_mode(surface, side, cx);
                        });
                    }),
            );
        }
        if can_split {
            menu = split_tab_actions(menu, workspace, node, key, labels);
        }
        if can_zoom {
            let workspace = workspace.clone();
            let (label, icon) = if can_restore {
                (&labels.restore_layout, IconName::Minimize)
            } else {
                (&labels.maximize_panel, IconName::Maximize)
            };
            menu = menu.item(PopupMenuItem::new(label.clone()).icon(icon).on_click(
                move |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        if can_restore
                            || (ws.can_zoom_tab_key(surface, node, key, cx)
                                && ws.select_tab(node, key, window, cx).is_ok())
                        {
                            let _ = ws.toggle_zoom(surface, ZoomTarget::Node(node), window, cx);
                        }
                    });
                },
            ));
        }

        if can_float || can_pop_out || dock_back {
            menu = menu.separator();
        }
        if can_float {
            let workspace = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(labels.float_in_window.clone())
                    .icon(Icon::default().data(FLOAT_WINDOW_SVG))
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            let _ = ws.float_tab(surface, node, key, window, cx);
                        });
                    }),
            );
        }
        if can_pop_out {
            let workspace = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(labels.pop_out_to_os_window.clone())
                    .icon(IconName::ExternalLink)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            let _ = ws.pop_out_tab(node, key, window, cx);
                        });
                    }),
            );
        }
        if dock_back {
            let workspace = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(labels.dock_back_to_main.clone())
                    .icon(Icon::default().data(DOCK_BACK_SVG))
                    .on_click(move |_, _, cx| {
                        workspace.update(cx, |ws, cx| {
                            let _ = ws.dock_surface_back_to_primary(surface, cx);
                        });
                    }),
            );
        }
        if let Some(panel) = panel {
            menu = panel.popup_menu(menu.separator(), window, cx);
        }
        if can_close || can_close_all {
            menu = menu.separator();
        }
        if can_close {
            let workspace = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(labels.close_tab.clone())
                    .icon(IconName::Close)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                let _ = ws.request_interactive_close(key.close_scope(), window, cx);
                            }
                        });
                    }),
            );
        }
        if can_close_other {
            let workspace = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(labels.close_other_tabs.clone()).on_click(
                    move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                ws.close_other_tabs(node, key, window, cx);
                            }
                        });
                    },
                ),
            );
        }
        if can_close_right {
            let workspace = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(labels.close_tabs_to_right.clone()).on_click(
                    move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            if binding.matches(ws, key, window) {
                                ws.close_tabs_to_right(node, key, window, cx);
                            }
                        });
                    },
                ),
            );
        }
        if can_close_all {
            let workspace = workspace.clone();
            menu = menu.item(PopupMenuItem::new(labels.close_all_tabs.clone()).on_click(
                move |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        if binding.matches(ws, key, window) {
                            ws.close_all_tabs(node, window, cx);
                        }
                    });
                },
            ));
        }
        menu
    }
}
