//! Toolkit-independent context, panel-action, floating, and tab-list menu model builder.

use crate::actions::DockAction;
use dockspace::{
    CloseScope, DockSide, Dockspace, DragSource, DropZone, EdgeDockMode, FloatingId,
    FloatingTitleTarget, ItemId, LayoutDirection, NodeId, SurfaceId, SurfaceKind, SurfaceLayout,
    TabKey, TabSelection, ZoomTarget,
};
use std::ops::ControlFlow;

/// Subject for which [`build_menu`] constructs semantic menu sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuTarget {
    /// Overflow or all-tabs list for a `Tabs` container.
    TabList {
        /// Owning tabs container node.
        tabs: NodeId,
    },
    /// Right-click context menu on a specific visible tab member.
    TabContext {
        /// Owning tabs container node.
        tabs: NodeId,
        /// Target visible tab member.
        key: TabKey,
    },
    /// Panel-actions menu for the selected tab of a `Tabs` container or an active bare `Pane`.
    PanelActions {
        /// Container node (`Tabs` or bare `Pane`).
        node: NodeId,
        /// Selected tab key or bare pane item key.
        key: TabKey,
    },
    /// Title-bar or grip menu for a contained floating frame.
    Floating {
        /// Target contained floating frame identity.
        id: FloatingId,
    },
}

/// Controls whether unavailable menu entries remain visible as disabled rows or are omitted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DisabledPolicy {
    /// Emit unavailable entries with `enabled: false`.
    #[default]
    ShowDisabled,
    /// Filter out disabled entries and drop any section that becomes empty.
    OmitDisabled,
}

/// Placement of edge-drawer actions within [`MenuSection::Layout`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DrawerMenuStyle {
    /// Emit the drawer mode toggle first, before pin/split/zoom.
    #[default]
    ModeFirst,
    /// Emit collapse-drawer and drawer mode toggle after zoom.
    CollapseAndModeAfterZoom,
}

/// Structural configuration passed to [`build_menu`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuOptions {
    /// Whether disabled entries are kept or filtered out.
    pub disabled_policy: DisabledPolicy,
    /// Ordering of edge-drawer controls inside [`MenuSection::Layout`].
    pub drawer_style: DrawerMenuStyle,
    /// Whether to include `PinTab` / `UnpinTab` in [`MenuSection::Layout`] for direct tabs.
    pub include_pin_action: bool,
    /// Whether [`MenuTarget::Floating`] emits a leading [`MenuSection::Layout`] with zoom
    /// (and pin/unpin for a single hidden-header tab container).
    pub floating_includes_zoom: bool,
}

impl Default for MenuOptions {
    fn default() -> Self {
        Self {
            disabled_policy: DisabledPolicy::ShowDisabled,
            drawer_style: DrawerMenuStyle::ModeFirst,
            include_pin_action: true,
            floating_includes_zoom: true,
        }
    }
}

/// Host-side policy hooks consulted alongside core permissions when building menus.
pub trait MenuHostPolicy {
    /// Additional host check for interactively closing `scope`.
    fn can_close_scope(&self, core: &Dockspace, scope: CloseScope) -> bool {
        core.can_close_scope(scope).is_ok()
    }

    /// Additional host check for zooming `target` on `surface`.
    fn can_zoom(&self, core: &Dockspace, surface: SurfaceId, target: ZoomTarget) -> bool {
        core.can_zoom(surface, target).is_ok()
    }

    /// Additional host check for selecting and zooming a specific tab `key` inside `tabs`.
    fn can_zoom_tab(
        &self,
        core: &Dockspace,
        surface: SurfaceId,
        tabs: NodeId,
        key: TabKey,
    ) -> bool {
        if core.selected_tab(tabs) == Some(key) {
            self.can_zoom(core, surface, ZoomTarget::Node(tabs))
        } else {
            match key {
                TabKey::Item(item) => self.can_zoom(core, surface, ZoomTarget::Item(item)),
                TabKey::Layout(sub) => self.can_zoom(core, surface, ZoomTarget::Node(sub)),
            }
        }
    }

    /// Additional host check for moving `source` into a contained floating frame.
    fn can_float(&self, core: &Dockspace, source: DragSource) -> bool {
        core.can_float(source).is_ok()
    }

    /// Additional host check for popping `source` out of `surface` into a separate OS window.
    fn can_pop_out(&self, core: &Dockspace, _surface: SurfaceId, source: DragSource) -> bool {
        core.can_pop_out(source).is_ok()
    }

    /// Additional host check for docking a contained floating frame back into `surface`.
    fn can_dock_floating_back(
        &self,
        core: &Dockspace,
        surface: SurfaceId,
        floating: FloatingId,
    ) -> bool {
        core.can_dock_floating_back(surface, floating).is_ok()
    }

    /// Additional host check for docking a pop-out `surface` back into the primary surface.
    fn can_dock_pop_out_back(&self, core: &Dockspace, surface: SurfaceId) -> bool {
        core.can_dock_back(surface).is_ok()
    }

    /// Whether the host has custom panel actions to splice into [`MenuSection::PanelCustom`].
    fn has_panel_custom_actions(&self, _item: ItemId) -> bool {
        true
    }
}

/// Default [`MenuHostPolicy`] delegating directly to core permissions and keeping panel-custom slots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DefaultMenuHostPolicy;

impl MenuHostPolicy for DefaultMenuHostPolicy {}

/// Returns whether popping `source` out of `surface` is allowed without leaving a
/// [`SurfaceKind::PopOut`] window with zero open items.
///
/// On the primary surface this matches `core.can_pop_out(source).is_ok()`. On a pop-out
/// surface it additionally requires that at least one open item remains on `surface` after
/// `source` is removed.
#[must_use]
pub fn pop_out_leaves_open_item(core: &Dockspace, surface: SurfaceId, source: DragSource) -> bool {
    if core.drag_source_surface(source) != Ok(surface) || core.can_pop_out(source).is_err() {
        return false;
    }
    if core.surface_kind(surface) != Some(SurfaceKind::PopOut) {
        return true;
    }
    let mut moved = 0usize;
    if core
        .visit_drag_source_items(source, |item| {
            moved += usize::from(core.is_item_open(item));
            ControlFlow::<()>::Continue(())
        })
        .is_err()
    {
        return false;
    }
    let mut remaining = moved;
    core.visit_scope_items(CloseScope::Surface(surface), |item| {
        if core.is_item_open(item) {
            if remaining == 0 {
                return ControlFlow::Break(());
            }
            remaining -= 1;
        }
        ControlFlow::Continue(())
    })
    .is_ok_and(|flow| flow.is_break())
}

/// Semantic identity of a menu entry, independent of localized strings and toolkit icons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuItemRole {
    /// Select a direct tab from a tab-list popup menu.
    SelectTab {
        /// Direct tab key represented by the row.
        key: TabKey,
        /// Whether this tab is currently selected.
        selected: bool,
        /// Whether this tab can be closed interactively from the row.
        closable: bool,
        /// Whether this tab is pinned at the leading edge of its container.
        pinned: bool,
    },
    /// Pin the target tab to the leading edge of its tab bar.
    PinTab,
    /// Unpin the target pinned tab.
    UnpinTab,
    /// Split the tab horizontally toward the physical right (respecting RTL).
    SplitRight,
    /// Split the tab vertically downward.
    SplitDown,
    /// Maximize the target container or pane.
    Zoom,
    /// Restore the surface from zoom.
    Unzoom,
    /// Collapse an open edge drawer.
    CollapseDrawer {
        /// Logical edge side of the drawer.
        side: DockSide,
        /// Physical edge side after direction resolution.
        physical_side: DockSide,
    },
    /// Switch an edge drawer between docked and island presentation.
    SetDrawerMode {
        /// Logical edge side of the drawer.
        side: DockSide,
        /// Target mode activated when this item is invoked.
        target_mode: EdgeDockMode,
    },
    /// Detach into a contained floating frame.
    Float,
    /// Detach into a separate managed OS window.
    PopOut,
    /// Dock a contained floating frame back into its surface.
    DockFloatingBack,
    /// Dock a pop-out OS window back into the primary surface.
    DockPopOutBack,
    /// Close the single target tab, pane, or floating root.
    Close,
    /// Close all other visible, interactively closable tabs in the group.
    CloseOtherTabs,
    /// Close visible, interactively closable tabs physically to the right of the anchor tab.
    CloseTabsToRight,
    /// Close all visible, interactively closable tabs in the group.
    CloseAllTabs,
}

/// One semantic menu row pairing presentation role, core action, and enablement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuItem {
    /// Semantic role for selecting localized labels, icons, and accessibility roles.
    pub role: MenuItemRole,
    /// Action dispatched when the entry is invoked.
    pub action: DockAction,
    /// Whether this action is currently enabled under core and host policies.
    pub enabled: bool,
}

/// Logical section of a dock menu; toolkits typically draw separators between adjacent sections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuSection {
    /// Visible tab rows for [`MenuTarget::TabList`].
    TabList(Vec<MenuItem>),
    /// Drawer, pin/unpin, split, and zoom actions.
    Layout(Vec<MenuItem>),
    /// Float, pop-out, and dock-back window actions.
    Window(Vec<MenuItem>),
    /// Marker slot where the host may splice panel-specific custom actions for this item.
    PanelCustom(ItemId),
    /// Single and batch close actions (`CloseAllTabs` always last when present).
    Close(Vec<MenuItem>),
}

/// Builds ordered, empty-pruned menu sections for `target` against `core`, `layout`, `options`,
/// and `policy`.
///
/// Section order for tab/panel menus is always:
/// `Layout` -> `Window` -> `PanelCustom` -> `Close`, with `PinTab`/`UnpinTab` placed in
/// `Layout` so `CloseAllTabs` remains the final entry for keyboard wrap-around navigation.
#[must_use]
pub fn build_menu(
    core: &Dockspace,
    layout: &SurfaceLayout,
    target: MenuTarget,
    options: MenuOptions,
    policy: &impl MenuHostPolicy,
) -> Vec<MenuSection> {
    let surface = layout.surface;
    let mut sections = Vec::new();
    match target {
        MenuTarget::TabList { tabs } => {
            let Some(solved_tabs) = layout.tabs(tabs) else {
                return sections;
            };
            if core.node_location(tabs).is_none_or(|(s, _)| s != surface) {
                return sections;
            }
            let rows: Vec<_> = solved_tabs
                .visible_members()
                .map(|member| {
                    let enabled = core.can_select_tab(tabs, member.key);
                    let closable = core.can_close_tab(tabs, member.key)
                        && policy.can_close_scope(core, member.key.close_scope());
                    MenuItem {
                        role: MenuItemRole::SelectTab {
                            key: member.key,
                            selected: core.selected_tab(tabs) == Some(member.key),
                            closable,
                            pinned: core.is_tab_pinned(tabs, member.key),
                        },
                        action: DockAction::SelectTab(tabs, member.key),
                        enabled,
                    }
                })
                .collect();
            push_section(
                &mut sections,
                rows,
                options.disabled_policy,
                MenuSection::TabList,
            );
        }
        MenuTarget::Floating { id } => {
            let Some(floating) = layout.floating(id) else {
                return sections;
            };
            if options.floating_includes_zoom {
                let mut layout_items = Vec::new();
                if options.include_pin_action
                    && let Some(FloatingTitleTarget::Tab { tabs, key }) = floating.title_target()
                    && layout
                        .tabs(tabs)
                        .is_none_or(|solved| solved.header_bounds.is_none())
                {
                    if core.is_tab_pinned(tabs, key) {
                        layout_items.push(MenuItem {
                            role: MenuItemRole::UnpinTab,
                            action: DockAction::UnpinTab(tabs, key),
                            enabled: core.can_unpin_tab(tabs, key),
                        });
                    } else {
                        layout_items.push(MenuItem {
                            role: MenuItemRole::PinTab,
                            action: DockAction::PinTab(tabs, key),
                            enabled: core.can_pin_tab(tabs, key),
                        });
                    }
                }
                if core.can_unzoom(surface) {
                    layout_items.push(MenuItem {
                        role: MenuItemRole::Unzoom,
                        action: DockAction::Unzoom(surface),
                        enabled: true,
                    });
                } else {
                    let zoom_target = match floating.title_target() {
                        Some(FloatingTitleTarget::Tab { tabs, .. }) => ZoomTarget::Node(tabs),
                        Some(FloatingTitleTarget::Pane(item)) => ZoomTarget::Item(item),
                        None => ZoomTarget::Root(floating.root),
                    };
                    layout_items.push(MenuItem {
                        role: MenuItemRole::Zoom,
                        action: DockAction::Zoom(surface, zoom_target),
                        enabled: core.can_zoom(surface, zoom_target).is_ok()
                            && policy.can_zoom(core, surface, zoom_target),
                    });
                }
                push_section(
                    &mut sections,
                    layout_items,
                    options.disabled_policy,
                    MenuSection::Layout,
                );
            }
            let source = DragSource::Floating(id);
            let scope = CloseScope::Root(floating.root);
            let window_items = vec![
                MenuItem {
                    role: MenuItemRole::PopOut,
                    action: DockAction::PopOut(source),
                    enabled: core.can_pop_out(source).is_ok()
                        && policy.can_pop_out(core, surface, source),
                },
                MenuItem {
                    role: MenuItemRole::DockFloatingBack,
                    action: DockAction::DockFloatingBack(surface, id),
                    enabled: core.can_dock_floating_back(surface, id).is_ok()
                        && policy.can_dock_floating_back(core, surface, id),
                },
            ];
            push_section(
                &mut sections,
                window_items,
                options.disabled_policy,
                MenuSection::Window,
            );
            let direct_item = match floating.title_target() {
                Some(FloatingTitleTarget::Tab { key, .. }) => key.item(),
                Some(FloatingTitleTarget::Pane(item)) => Some(item),
                None => None,
            };
            if let Some(item) = direct_item
                && policy.has_panel_custom_actions(item)
            {
                sections.push(MenuSection::PanelCustom(item));
            }
            let close_items = vec![MenuItem {
                role: MenuItemRole::Close,
                action: DockAction::Close(scope),
                enabled: core.can_close_scope(scope).is_ok() && policy.can_close_scope(core, scope),
            }];
            push_section(
                &mut sections,
                close_items,
                options.disabled_policy,
                MenuSection::Close,
            );
        }
        MenuTarget::TabContext { tabs: node, key } | MenuTarget::PanelActions { node, key } => {
            let is_panel_actions = matches!(target, MenuTarget::PanelActions { .. });
            let solved_tabs = layout.tabs(node);
            let source = if let Some(tabs) = solved_tabs {
                if core.node_location(node).is_none_or(|(s, _)| s != surface) {
                    return sections;
                }
                let present = tabs.members.iter().any(|member| {
                    member.key == key
                        && member.visible
                        && core.can_select_tab(node, key)
                        && (!is_panel_actions || core.selected_tab(node) == Some(key))
                });
                if !present {
                    return sections;
                }
                DragSource::Tab { tabs: node, key }
            } else if is_panel_actions {
                let Some(item) = key.item() else {
                    return sections;
                };
                let Some(loc) = core
                    .item_location(item)
                    .filter(|loc| loc.surface == surface && loc.node == node && loc.active)
                else {
                    return sections;
                };
                if layout.pane(item).is_none() {
                    return sections;
                }
                if loc.tab_index.is_some() {
                    DragSource::Tab { tabs: node, key }
                } else {
                    DragSource::Pane(node)
                }
            } else {
                return sections;
            };

            let layer = layout.layer_for_node(node);
            let floating_id = layer
                .and_then(|l| l.floating.map(|f| f.id))
                .or_else(|| {
                    core.node_location(node)
                        .and_then(|(s, root)| core.floating_id_for_root(s, root))
                })
                .or_else(|| {
                    key.item()
                        .and_then(|item| core.item_location(item)?.floating)
                });
            let drawer = layer.and_then(|l| l.edge_dock);
            let is_pop_out = core.surface_kind(surface) == Some(SurfaceKind::PopOut);
            let right_zone = if layout.direction == LayoutDirection::Rtl {
                DropZone::Left
            } else {
                DropZone::Right
            };

            // 1. Layout section: drawer mode / pin / split / zoom / collapse.
            let drawer_mode_item = drawer.filter(|dock| dock.allow_mode_change).map(|dock| {
                let current_mode = core.edge_dock_mode(surface, dock.side).unwrap_or(dock.mode);
                let target_mode = match current_mode {
                    EdgeDockMode::Docked => EdgeDockMode::Island,
                    EdgeDockMode::Island => EdgeDockMode::Docked,
                };
                let action = DockAction::SetEdgeDockMode(surface, dock.side, target_mode);
                MenuItem {
                    role: MenuItemRole::SetDrawerMode {
                        side: dock.side,
                        target_mode,
                    },
                    action,
                    enabled: action.eligible(core, Some(layout)),
                }
            });
            let collapse_drawer_item = drawer.filter(|dock| dock.can_collapse()).map(|dock| {
                let action = DockAction::ToggleEdgeDock(surface, dock.side);
                MenuItem {
                    role: MenuItemRole::CollapseDrawer {
                        side: dock.side,
                        physical_side: dock.physical_side,
                    },
                    action,
                    enabled: action.eligible(core, Some(layout)),
                }
            });
            let pin_item = (options.include_pin_action && solved_tabs.is_some()).then(|| {
                if core.is_tab_pinned(node, key) {
                    MenuItem {
                        role: MenuItemRole::UnpinTab,
                        action: DockAction::UnpinTab(node, key),
                        enabled: core.can_unpin_tab(node, key),
                    }
                } else {
                    MenuItem {
                        role: MenuItemRole::PinTab,
                        action: DockAction::PinTab(node, key),
                        enabled: core.can_pin_tab(node, key),
                    }
                }
            });
            let mut layout_items = Vec::new();
            if options.drawer_style == DrawerMenuStyle::ModeFirst
                && let Some(item) = drawer_mode_item
            {
                layout_items.push(item);
            }
            if let Some(item) = pin_item {
                layout_items.push(item);
            }
            if solved_tabs.is_some() {
                let can_split = core
                    .tab_capabilities(node, key)
                    .is_some_and(|caps| caps.can_split);
                layout_items.push(MenuItem {
                    role: MenuItemRole::SplitRight,
                    action: DockAction::Split(node, key, right_zone),
                    enabled: can_split,
                });
                layout_items.push(MenuItem {
                    role: MenuItemRole::SplitDown,
                    action: DockAction::Split(node, key, DropZone::Bottom),
                    enabled: can_split,
                });
            }
            if core.can_unzoom(surface) {
                layout_items.push(MenuItem {
                    role: MenuItemRole::Unzoom,
                    action: DockAction::Unzoom(surface),
                    enabled: true,
                });
            } else if matches!(target, MenuTarget::TabContext { .. }) {
                layout_items.push(MenuItem {
                    role: MenuItemRole::Zoom,
                    action: DockAction::ZoomTab(surface, node, key),
                    enabled: core.can_zoom_tab(surface, node, key).is_ok()
                        && policy.can_zoom_tab(core, surface, node, key),
                });
            } else {
                let zoom_target = if solved_tabs.is_some() {
                    ZoomTarget::Node(node)
                } else {
                    ZoomTarget::Item(key.item().expect("validated bare pane item"))
                };
                layout_items.push(MenuItem {
                    role: MenuItemRole::Zoom,
                    action: DockAction::Zoom(surface, zoom_target),
                    enabled: core.can_zoom(surface, zoom_target).is_ok()
                        && policy.can_zoom(core, surface, zoom_target),
                });
            }
            if options.drawer_style == DrawerMenuStyle::CollapseAndModeAfterZoom {
                if let Some(item) = collapse_drawer_item {
                    layout_items.push(item);
                }
                if let Some(item) = drawer_mode_item {
                    layout_items.push(item);
                }
            }
            push_section(
                &mut sections,
                layout_items,
                options.disabled_policy,
                MenuSection::Layout,
            );

            // 2. Window section: [Float?, PopOut?, DockFloatingBack?, DockPopOutBack?].
            let mut window_items = Vec::new();
            if floating_id.is_none() || options.disabled_policy == DisabledPolicy::ShowDisabled {
                let float_enabled = floating_id.is_none()
                    && core.can_float(source).is_ok()
                    && policy.can_float(core, source);
                window_items.push(MenuItem {
                    role: MenuItemRole::Float,
                    action: DockAction::Float(source),
                    enabled: float_enabled,
                });
            }
            window_items.push(MenuItem {
                role: MenuItemRole::PopOut,
                action: DockAction::PopOut(source),
                enabled: core.can_pop_out(source).is_ok()
                    && policy.can_pop_out(core, surface, source),
            });
            if let Some(fid) = floating_id {
                window_items.push(MenuItem {
                    role: MenuItemRole::DockFloatingBack,
                    action: DockAction::DockFloatingBack(surface, fid),
                    enabled: core.can_dock_floating_back(surface, fid).is_ok()
                        && policy.can_dock_floating_back(core, surface, fid),
                });
            } else if is_pop_out {
                window_items.push(MenuItem {
                    role: MenuItemRole::DockPopOutBack,
                    action: DockAction::DockPopOutBack(surface),
                    enabled: core.can_dock_back(surface).is_ok()
                        && policy.can_dock_pop_out_back(core, surface),
                });
            }
            push_section(
                &mut sections,
                window_items,
                options.disabled_policy,
                MenuSection::Window,
            );

            // 3. PanelCustom slot when a direct item exists.
            if let Some(item) = key.item()
                && policy.has_panel_custom_actions(item)
            {
                sections.push(MenuSection::PanelCustom(item));
            }

            // 4. Close section: [Close, CloseOtherTabs, CloseTabsToRight, CloseAllTabs].
            let mut close_items = Vec::new();
            let can_close_self = if solved_tabs.is_some() {
                core.can_close_tab(node, key)
            } else {
                core.can_close_scope(key.close_scope()).is_ok()
            } && policy.can_close_scope(core, key.close_scope());
            close_items.push(MenuItem {
                role: MenuItemRole::Close,
                action: DockAction::Close(key.close_scope()),
                enabled: can_close_self,
            });
            if solved_tabs.is_some() {
                for (role, selection) in [
                    (MenuItemRole::CloseOtherTabs, TabSelection::Others(key)),
                    (MenuItemRole::CloseTabsToRight, TabSelection::RightOf(key)),
                    (MenuItemRole::CloseAllTabs, TabSelection::All),
                ] {
                    let any_closable = core
                        .visit_matching_tabs(node, selection, layout.direction, |candidate| {
                            if core.can_close_tab(node, candidate)
                                && policy.can_close_scope(core, candidate.close_scope())
                            {
                                ControlFlow::Break(())
                            } else {
                                ControlFlow::Continue(())
                            }
                        })
                        .is_break();
                    close_items.push(MenuItem {
                        role,
                        action: DockAction::CloseTabs(node, selection),
                        enabled: any_closable,
                    });
                }
            }
            push_section(
                &mut sections,
                close_items,
                options.disabled_policy,
                MenuSection::Close,
            );
        }
    }
    sections
}

fn push_section(
    sections: &mut Vec<MenuSection>,
    mut items: Vec<MenuItem>,
    policy: DisabledPolicy,
    wrap: fn(Vec<MenuItem>) -> MenuSection,
) {
    if policy == DisabledPolicy::OmitDisabled {
        items.retain(|item| item.enabled);
    }
    if !items.is_empty() {
        sections.push(wrap(items));
    }
}
