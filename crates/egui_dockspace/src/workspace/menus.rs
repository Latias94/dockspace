//! Overflow, context, and panel action menus.

use super::EguiDockWorkspace;
use super::gestures::any_pointer_press;
use super::paint::{ActionIcon, paint_action_icon, to_egui_rect, to_local_point};
use super::paint::{label_anchor, logical_bounds, paint_slot};
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;
use dockspace::{
    CloseScope, Dockspace, DragSource, EdgeDockMode, FloatingId, ItemId, LayoutDirection,
    LogicalRect, NodeId, SolvedTabs, SurfaceId, SurfaceLayout, TabKey, ZoomTarget,
};
use dockspace_chrome::{
    ContentSlotSpec, OverflowPopup, PopupMenuConfig, PopupMenuHit, PopupMenuRequest,
    PopupNavigation, PopupRowMeasurement, SolvedPopupMenu, solve_content_slots,
};
use dockspace_host::{
    actions::{DockAction, TabCloseCandidates},
    menus::{
        DisabledPolicy, DrawerMenuStyle, MenuHostPolicy, MenuItem, MenuItemRole, MenuOptions,
        MenuSection, MenuTarget, build_menu, pop_out_leaves_open_item,
    },
};
use egui::{
    Align2, Context, CursorIcon, FontId, Id, Key, LayerId, Modifiers, Order, Pos2, Rect, Role,
    Sense, StrokeKind, Ui, Vec2, WidgetInfo,
};

#[derive(Clone, Debug)]
pub(super) struct OverflowMenuState {
    pub(super) surface: SurfaceId,
    pub(super) tabs_node: NodeId,
    pub(super) anchor: LogicalRect,
    nav: PopupNavigation<TabKey>,
    previous_focus: Option<Id>,
}

#[derive(Clone, Debug)]
pub(super) struct TabContextMenuState {
    pub(super) surface: SurfaceId,
    target: MenuTarget,
    focus_node: NodeId,
    key: TabKey,
    pub(super) floating_root: Option<FloatingId>,
    pos: Pos2,
    pivot: Align2,
    nav: PopupNavigation<MenuItemRole>,
    previous_focus: Option<Id>,
}

fn open_navigation<T>() -> PopupNavigation<T> {
    let mut nav = PopupNavigation::default();
    nav.open(None);
    nav
}

impl TabContextMenuState {
    pub(super) fn new(
        surface: SurfaceId,
        tabs_node: NodeId,
        key: TabKey,
        pos: Pos2,
        pivot: Align2,
    ) -> Self {
        Self {
            surface,
            target: MenuTarget::TabContext {
                tabs: tabs_node,
                key,
            },
            focus_node: tabs_node,
            key,
            floating_root: None,
            pos,
            pivot,
            nav: open_navigation(),
            previous_focus: None,
        }
    }

    pub(super) fn panel_actions(
        surface: SurfaceId,
        node: NodeId,
        key: TabKey,
        pos: Pos2,
        pivot: Align2,
    ) -> Self {
        Self {
            surface,
            target: MenuTarget::PanelActions { node, key },
            focus_node: node,
            key,
            floating_root: None,
            pos,
            pivot,
            nav: open_navigation(),
            previous_focus: None,
        }
    }

    pub(super) fn floating(
        surface: SurfaceId,
        floating_id: FloatingId,
        focus_node: NodeId,
        key: TabKey,
        pos: Pos2,
        pivot: Align2,
    ) -> Self {
        Self {
            surface,
            target: MenuTarget::Floating { id: floating_id },
            focus_node,
            key,
            floating_root: Some(floating_id),
            pos,
            pivot,
            nav: open_navigation(),
            previous_focus: None,
        }
    }
}

struct EguiMenuPolicy<'a, V: PaneViewer> {
    viewer: &'a V,
    target_key: Option<TabKey>,
}

impl<V: PaneViewer> MenuHostPolicy for EguiMenuPolicy<'_, V> {
    fn can_close_scope(&self, core: &Dockspace, scope: CloseScope) -> bool {
        if let CloseScope::Item(item) = scope {
            return core.can_close_item(item).is_ok() && self.viewer.closable(item);
        }
        let eligible = if scope == CloseScope::Surface(core.primary_surface()) {
            core.can_close_for_shutdown(scope)
        } else {
            core.can_close_scope(scope)
        };
        eligible.is_ok()
            && core
                .all_in_scope(scope, |item| self.viewer.closable(item))
                .unwrap_or(false)
    }

    fn can_zoom(&self, core: &Dockspace, surface: SurfaceId, target: ZoomTarget) -> bool {
        if core.can_zoom(surface, target).is_err() {
            return false;
        }
        match target {
            ZoomTarget::Item(item) => self.viewer.zoomable(item),
            ZoomTarget::Node(node) => self
                .target_key
                .or_else(|| core.selected_tab(node))
                .and_then(TabKey::item)
                .is_none_or(|item| self.viewer.zoomable(item)),
            ZoomTarget::Root(_) => true,
        }
    }

    fn can_pop_out(&self, core: &Dockspace, surface: SurfaceId, source: DragSource) -> bool {
        pop_out_leaves_open_item(core, surface, source)
    }

    fn has_panel_custom_actions(&self, _item: ItemId) -> bool {
        false
    }
}

fn menu_item_presentation(
    role: MenuItemRole,
    labels: &crate::EguiDockLabels,
) -> Option<(&str, Option<ActionIcon>)> {
    Some(match role {
        MenuItemRole::PinTab => (labels.pin_tab.as_str(), Some(ActionIcon::Pin)),
        MenuItemRole::UnpinTab => (labels.unpin_tab.as_str(), Some(ActionIcon::Unpin)),
        MenuItemRole::SplitRight => (labels.split_right.as_str(), Some(ActionIcon::SplitRight)),
        MenuItemRole::SplitDown => (labels.split_down.as_str(), Some(ActionIcon::SplitDown)),
        MenuItemRole::Zoom => (labels.zoom.as_str(), Some(ActionIcon::Zoom)),
        MenuItemRole::Unzoom => (labels.restore.as_str(), Some(ActionIcon::Unzoom)),
        MenuItemRole::CollapseDrawer { physical_side, .. } => (
            labels.collapse_drawer.as_str(),
            Some(ActionIcon::panel(physical_side, false)),
        ),
        MenuItemRole::SetDrawerMode { target_mode, .. } => {
            let is_island = target_mode == EdgeDockMode::Docked;
            let (icon, label) = ActionIcon::drawer_mode(is_island, labels);
            (label, Some(icon))
        }
        MenuItemRole::Float => (labels.float_in_window.as_str(), Some(ActionIcon::Float)),
        MenuItemRole::PopOut => (labels.pop_out_window.as_str(), Some(ActionIcon::PopOut)),
        MenuItemRole::DockFloatingBack | MenuItemRole::DockPopOutBack => {
            (labels.dock_back.as_str(), Some(ActionIcon::DockBack))
        }
        MenuItemRole::Close => (labels.close.as_str(), Some(ActionIcon::Close)),
        MenuItemRole::CloseOtherTabs => (labels.close_others.as_str(), None),
        MenuItemRole::CloseTabsToRight => (labels.close_right.as_str(), None),
        MenuItemRole::CloseAllTabs => (labels.close_all.as_str(), None),
        MenuItemRole::SelectTab { .. } => return None,
    })
}

impl EguiDockWorkspace {
    fn solve_overflow_menu(
        &self,
        tabs: &SolvedTabs,
        anchor: LogicalRect,
        plane: LogicalRect,
        scroll_offset: f64,
        viewer: &impl PaneViewer,
    ) -> SolvedPopupMenu {
        PopupMenuRequest::new(anchor, plane, &tabs.members)
            .direction(self.direction)
            .scroll_offset(scroll_offset)
            .config(PopupMenuConfig {
                row_horizontal_padding: 4.0,
                trailing_inset: 0.0,
                ..Default::default()
            })
            .solve_with(|m| {
                // Preserve a readable body before spending space on optional controls.
                let closable = plane.width() >= 56.0
                    && !m.pinned
                    && self.dockspace.can_close_tab(tabs.node, m.key)
                    && self.can_close_scope(m.key.close_scope(), viewer);
                let show_pin = m.pinned && plane.width() >= 56.0;
                PopupRowMeasurement {
                    leading_extent: if plane.width() >= 72.0 { 18.0 } else { 0.0 },
                    trailing_extent: if closable || show_pin { 24.0 } else { 0.0 },
                    closable,
                    ..Default::default()
                }
            })
    }

    fn sync_chrome_popup(
        &mut self,
        surface: SurfaceId,
        tabs_node: NodeId,
        nav: &PopupNavigation<TabKey>,
        menu: SolvedPopupMenu,
    ) {
        let chrome = self.chrome_states.entry(surface).or_default();
        if chrome.popup().is_some_and(|p| p.node == tabs_node) {
            chrome.update_popup(menu.bounds, menu);
        } else {
            chrome.open_popup(OverflowPopup {
                node: tabs_node,
                frame: menu.bounds,
                menu,
            });
        }
        if let Some(chrome_nav) = chrome.navigation_mut() {
            chrome_nav.highlight(nav.highlighted().copied());
        }
    }

    pub(super) fn sync_overflow_popup(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        solved: &SurfaceLayout,
        ui: &Ui,
        viewer: &impl PaneViewer,
    ) {
        let Some(mut state) = self
            .overflow_menu
            .clone()
            .filter(|state| state.surface == surface)
        else {
            if let Some(chrome) = self.chrome_states.get_mut(&surface) {
                chrome.close_popup();
            }
            return;
        };
        let Some(tabs) = solved.tabs(state.tabs_node) else {
            self.dismiss_overflow_menu(ui.ctx());
            return;
        };
        let visible = avail.intersect(ui.clip_rect());
        if !visible.is_positive() {
            self.dismiss_overflow_menu(ui.ctx());
            return;
        }
        let plane = LogicalRect::from_min_max(
            to_local_point(visible.min, avail),
            to_local_point(visible.max, avail),
        )
        .expect("visible popup plane");
        let mut menu =
            self.solve_overflow_menu(tabs, state.anchor, plane, state.nav.scroll_offset(), viewer);
        if menu.rows.is_empty() {
            self.dismiss_overflow_menu(ui.ctx());
            return;
        }
        if state
            .nav
            .highlighted()
            .is_some_and(|key| !menu.rows.iter().any(|row| row.key == *key))
        {
            state.nav.highlight(
                menu.rows
                    .iter()
                    .find(|row| row.selected)
                    .or_else(|| menu.rows.first())
                    .map(|row| row.key),
            );
        }
        state
            .nav
            .scroll_to(menu.scroll_offset, menu.max_scroll_offset);
        if (state.nav.scroll_offset() - menu.scroll_offset).abs() > 0.01 {
            menu = self.solve_overflow_menu(
                tabs,
                state.anchor,
                plane,
                state.nav.scroll_offset(),
                viewer,
            );
        }
        let bounds = to_egui_rect(menu.bounds, avail);
        self.sync_chrome_popup(surface, state.tabs_node, &state.nav, menu);
        self.last_overflow_menu_rect = Some((surface, bounds));
        self.overflow_menu = Some(state);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_overflow_menu(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        solved: &SurfaceLayout,
        popup_wheel_y: f32,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let Some(mut state) = self
            .overflow_menu
            .clone()
            .filter(|state| state.surface == surface)
        else {
            return;
        };
        let ctx = ui.ctx();
        let Some(tabs) = solved.tabs(state.tabs_node) else {
            self.dismiss_overflow_menu(ctx);
            return;
        };
        let visible = avail.intersect(ui.clip_rect());
        if !visible.is_positive() {
            self.dismiss_overflow_menu(ctx);
            return;
        }
        let plane = LogicalRect::from_min_max(
            to_local_point(visible.min, avail),
            to_local_point(visible.max, avail),
        )
        .expect("visible popup plane");
        let just_opened = state.nav.take_just_opened();
        let mut menu =
            self.solve_overflow_menu(tabs, state.anchor, plane, state.nav.scroll_offset(), viewer);
        let bounds = to_egui_rect(menu.bounds, avail);
        if (!just_opened && any_pointer_press(ctx).is_some_and(|pos| !bounds.contains(pos)))
            || ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.dismiss_overflow_menu(ctx);
            return;
        }
        let wheel_y = ctx.input(|input| {
            if input
                .pointer
                .latest_pos()
                .is_some_and(|pos| bounds.contains(pos))
            {
                if popup_wheel_y.abs() > 0.1 {
                    popup_wheel_y
                } else {
                    input.smooth_scroll_delta.y
                }
            } else {
                0.0
            }
        });
        let navigation = if just_opened {
            None
        } else {
            menu_navigation(ctx)
        };
        let current = menu
            .rows
            .iter()
            .position(|row| Some(row.key) == state.nav.highlighted().copied())
            .or_else(|| menu.rows.iter().position(|row| row.selected));
        let mut clicked_row = None;
        let mut offset = menu.scroll_offset - f64::from(wheel_y);
        if !menu.rows.is_empty() {
            let last = menu.rows.len() - 1;
            let next = match navigation {
                Some(Key::ArrowDown) => {
                    Some(current.map_or(0, |index| if index == last { 0 } else { index + 1 }))
                }
                Some(Key::ArrowUp) => {
                    Some(current.map_or(last, |index| if index == 0 { last } else { index - 1 }))
                }
                Some(Key::Enter) => {
                    clicked_row = Some(menu.rows[current.unwrap_or(0)].key);
                    None
                }
                _ if just_opened => current,
                _ => None,
            };
            if let Some(index) = next {
                let row = &menu.rows[index];
                if !just_opened || navigation.is_some() {
                    state.nav.highlight(Some(row.key));
                }
                offset = menu.ensure_row_visible(row.key);
            }
        }
        state.nav.scroll_to(offset, menu.max_scroll_offset);
        if (state.nav.scroll_offset() - menu.scroll_offset).abs() > 0.01 {
            menu = self.solve_overflow_menu(
                tabs,
                state.anchor,
                plane,
                state.nav.scroll_offset(),
                viewer,
            );
        }
        self.sync_chrome_popup(surface, state.tabs_node, &state.nav, menu.clone());
        self.last_overflow_menu_rect = Some((surface, bounds));
        let mut clicked_close = None;
        let layer = self.popup_layer(surface, "overflow");
        egui::Area::new(layer.id)
            .fade_in(false)
            .order(layer.order)
            .fixed_pos(bounds.min)
            .constrain(false)
            .show(ui.ctx(), |popup_ui| {
                popup_ui.set_clip_rect(bounds.intersect(ui.clip_rect()));
                let _ = popup_ui.allocate_exact_size(bounds.size(), Sense::hover());
                capture_menu_focus(popup_ui, layer, just_opened);
                popup_ui.painter().rect(
                    bounds,
                    style.metrics.popup_radius,
                    style.theme.popups.bg,
                    egui::Stroke::new(style.metrics.border_width, style.theme.popups.border),
                    StrokeKind::Inside,
                );
                let hit = popup_ui
                    .ctx()
                    .pointer_hover_pos()
                    .and_then(|pos| menu.hit_test(to_local_point(pos, avail)));
                for row in menu.visible_rows() {
                    let rect = to_egui_rect(row.bounds, avail);
                    let visible = to_egui_rect(row.visible_bounds.unwrap(), avail);
                    let mut body = visible;
                    if let Some(close) = row.close_bounds() {
                        let close = to_egui_rect(close, avail);
                        match self.direction {
                            LayoutDirection::Ltr => body.max.x = close.min.x,
                            LayoutDirection::Rtl => body.min.x = close.max.x,
                        }
                    }
                    let response = popup_ui.interact(
                        body,
                        self.widget_id(("overflow_row", surface, tabs.node, row.key)),
                        Sense::click(),
                    );
                    let label = Self::tab_label(tabs, row.key, viewer, style);
                    response.widget_info(|| {
                        WidgetInfo::labeled(Role::MenuItem, response.enabled(), &label)
                    });
                    let row_hovered = matches!(hit,
                        Some(PopupMenuHit::RowBody(k) | PopupMenuHit::RowClose(k)) if k == row.key
                    ) && popup_ui.rect_contains_pointer(visible);
                    let row_painter = popup_ui.painter_at(visible);
                    let highlight =
                        row_hovered || state.nav.highlighted().copied() == Some(row.key);
                    if highlight && rect.width() > 4.0 {
                        let inner = rect.shrink(2.0);
                        let inset = rect.left() - bounds.left() + 2.0;
                        let radius = crate::ResolvedMetrics::radius(
                            style.metrics.popup_radius,
                            inner,
                            inset,
                        );
                        row_painter.rect_filled(inner, radius, style.theme.popups.item_hover_bg);
                    }
                    let paint_row_slot = |slot| paint_slot(&row_painter, slot, avail);
                    if row.selected
                        && let Some((painter, bounds)) = row.slots.leading.and_then(paint_row_slot)
                    {
                        paint_action_icon(
                            &painter,
                            bounds.center(),
                            ActionIcon::Check,
                            style.theme.tabs.active_indicator,
                        );
                    }
                    if let Some((painter, bounds)) = paint_row_slot(row.slots.text) {
                        let (pos, align) = label_anchor(bounds, self.direction);
                        painter.text(
                            pos,
                            align,
                            &label,
                            FontId::proportional(13.0),
                            style.theme.popups.item_ink,
                        );
                    }
                    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        clicked_row = Some(row.key);
                    }
                    if let Some((close_painter, close_rect)) =
                        row.close_slot().and_then(paint_row_slot)
                    {
                        let close_response = popup_ui
                            .interact(
                                close_rect.intersect(visible),
                                self.widget_id(("overflow_close", surface, tabs.node, row.key)),
                                Sense::click(),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand);
                        close_response.widget_info(|| {
                            WidgetInfo::labeled(
                                Role::Button,
                                close_response.enabled(),
                                style.labels.close_tab.replace("{label}", &label),
                            )
                        });
                        if row_hovered || close_response.has_focus() {
                            paint_action_icon(
                                &close_painter,
                                close_rect.center(),
                                ActionIcon::Close,
                                style.theme.popups.item_ink,
                            );
                        }
                        if close_response.clicked() {
                            clicked_close = Some(row.key);
                        }
                    } else if row.pinned
                        && let Some((pin_painter, pin_rect)) =
                            row.slots.trailing.and_then(paint_row_slot)
                    {
                        paint_action_icon(
                            &pin_painter,
                            pin_rect.center(),
                            ActionIcon::Pin,
                            if row.selected {
                                style.theme.tabs.active_indicator
                            } else {
                                style.theme.tabs.close_ink
                            },
                        );
                    }
                }
            });

        if let Some(key) = clicked_close {
            let _ = self.request_interactive_close(key.close_scope(), viewer);
            self.overflow_menu = Some(state);
            ctx.request_repaint();
        } else if let Some(key) = clicked_row {
            let _ = self.dockspace.select_tab(tabs.node, key);
            self.drain_core_outputs();
            self.focus_tab(surface, tabs.node, key);
            self.dismiss_overflow_menu(ctx);
            ctx.request_repaint();
        } else {
            self.overflow_menu = Some(state);
        }
    }

    fn context_target_valid(
        &self,
        surface: SurfaceId,
        solved: &SurfaceLayout,
        target: MenuTarget,
    ) -> bool {
        match target {
            MenuTarget::TabList { tabs } => solved.tabs(tabs).is_some(),
            MenuTarget::Floating { id } => solved.floating(id).is_some(),
            MenuTarget::TabContext { tabs, key } => solved
                .tabs(tabs)
                .is_some_and(|t| t.members.iter().any(|m| m.key == key && m.visible)),
            MenuTarget::PanelActions { node, key } => {
                if let Some(tabs) = solved.tabs(node) {
                    tabs.members
                        .iter()
                        .any(|m| m.key == key && m.visible && m.selected)
                } else {
                    key.item().is_some_and(|item| {
                        self.dockspace.item_location(item).is_some_and(|loc| {
                            loc.surface == surface
                                && loc.node == node
                                && loc.active
                                && loc.tab_index.is_none()
                        }) && solved.pane(item).is_some()
                    })
                }
            }
        }
    }

    pub(super) fn render_context_menu(
        &mut self,
        surface: SurfaceId,
        solved: &SurfaceLayout,
        popup_wheel_y: f32,
        ui: &mut Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let Some(mut menu) = self
            .context_menu
            .clone()
            .filter(|menu| menu.surface == surface)
        else {
            return;
        };
        let ctx = ui.ctx();
        let just_opened = menu.nav.take_just_opened();
        if (!just_opened
            && self.last_context_menu_rect.is_some_and(|(_, rect)| {
                any_pointer_press(ctx).is_some_and(|pos| !rect.contains(pos))
            }))
            || ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.dismiss_context_menu(ctx);
            return;
        }
        if !self.context_target_valid(surface, solved, menu.target) {
            self.dismiss_context_menu(ctx);
            return;
        }
        let policy = EguiMenuPolicy {
            viewer,
            target_key: match menu.target {
                MenuTarget::TabContext { key, .. } | MenuTarget::PanelActions { key, .. } => {
                    Some(key)
                }
                MenuTarget::Floating { .. } | MenuTarget::TabList { .. } => None,
            },
        };
        let options = MenuOptions {
            disabled_policy: DisabledPolicy::OmitDisabled,
            drawer_style: DrawerMenuStyle::CollapseAndModeAfterZoom,
            include_pin_action: true,
            floating_includes_zoom: true,
        };
        let sections = build_menu(&self.dockspace, solved, menu.target, options, &policy);
        let items: Vec<MenuItem> = sections
            .iter()
            .flat_map(|section| match section {
                MenuSection::TabList(list)
                | MenuSection::Layout(list)
                | MenuSection::Window(list)
                | MenuSection::Close(list) => list.as_slice(),
                MenuSection::PanelCustom(_) => &[],
            })
            .copied()
            .collect();
        let roles: Vec<MenuItemRole> = items.iter().map(|item| item.role).collect();
        let navigation = (!just_opened).then(|| menu_navigation(ctx)).flatten();
        if menu
            .nav
            .highlighted()
            .is_some_and(|role| !roles.contains(role))
        {
            menu.nav.highlight(None);
        }
        let mut command: Option<MenuItem> = None;
        let scroll_to_highlight = matches!(navigation, Some(Key::ArrowDown | Key::ArrowUp));
        match navigation {
            Some(Key::ArrowDown) => menu.nav.move_next(&roles),
            Some(Key::ArrowUp) => menu.nav.move_previous(&roles),
            Some(Key::Enter) => {
                let chosen = menu.nav.highlighted().or_else(|| roles.first()).copied();
                command =
                    chosen.and_then(|role| items.iter().find(|item| item.role == role).copied());
            }
            _ => {}
        }
        let layer = self.popup_layer(surface, "context_menu");
        let row_id = self.widget_id(("menu_row", menu.focus_node, menu.key));
        let max_height = (ctx.content_rect().height() - 24.0).clamp(1.0, 288.0);
        if popup_wheel_y != 0.0 {
            ctx.input_mut(|input| input.smooth_scroll_delta.y = popup_wheel_y);
        }
        let area_resp = egui::Area::new(layer.id)
            .fade_in(false)
            .order(layer.order)
            .pivot(menu.pivot)
            .fixed_pos(menu.pos)
            .show(ctx, |ui| {
                capture_menu_focus(ui, layer, just_opened);
                let mut frame =
                    egui::Frame::popup(ui.style()).corner_radius(style.metrics.popup_radius);
                if !style.metrics.shadows_enabled {
                    frame.shadow = egui::epaint::Shadow::NONE;
                }
                frame
                    .fill(style.theme.popups.bg)
                    .stroke(egui::Stroke::new(
                        style.metrics.border_width,
                        style.theme.popups.border,
                    ))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .animated(false)
                            .id_salt(row_id)
                            .max_height(max_height)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                let mut first = true;
                                for section in &sections {
                                    let section_items = match section {
                                        MenuSection::TabList(list)
                                        | MenuSection::Layout(list)
                                        | MenuSection::Window(list)
                                        | MenuSection::Close(list) => list.as_slice(),
                                        MenuSection::PanelCustom(_) => continue,
                                    };
                                    if section_items.is_empty() {
                                        continue;
                                    }
                                    if !first {
                                        ui.add_space(3.0);
                                        ui.visuals_mut().widgets.noninteractive.bg_stroke.color =
                                            style.theme.popups.separator;
                                        ui.separator();
                                        ui.add_space(3.0);
                                    }
                                    first = false;
                                    for &item in section_items {
                                        let Some((label, icon)) =
                                            menu_item_presentation(item.role, &style.labels)
                                        else {
                                            continue;
                                        };
                                        let highlighted =
                                            menu.nav.highlighted() == Some(&item.role);
                                        let response = panel_menu_row(
                                            ui,
                                            row_id.with(item.role),
                                            label,
                                            icon,
                                            highlighted,
                                            self.direction,
                                            style,
                                        );
                                        if highlighted && scroll_to_highlight {
                                            response.scroll_to_me(Some(egui::Align::Center));
                                        }
                                        if response.clicked() {
                                            command = Some(item);
                                        }
                                    }
                                }
                                if first {
                                    ui.colored_label(
                                        style.theme.popups.item_ink,
                                        &style.labels.no_actions,
                                    );
                                }
                            });
                    });
            });
        if popup_wheel_y != 0.0 {
            ctx.input_mut(|input| input.smooth_scroll_delta.y = 0.0);
        }
        if let Some(item) = command {
            self.dismiss_context_menu(ctx);
            self.execute_menu_action(surface, solved, &menu, item.action, style, viewer);
        } else {
            self.last_context_menu_rect = Some((surface, area_resp.response.rect));
            self.context_menu = Some(menu);
        }
    }

    fn execute_menu_action(
        &mut self,
        surface: SurfaceId,
        solved: &SurfaceLayout,
        menu: &TabContextMenuState,
        action: DockAction,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) {
        let tabs = solved.tabs(menu.focus_node);
        let frame = menu.floating_root.and_then(|id| solved.floating(id));
        match action {
            DockAction::SelectTab(node, key) => {
                let _ = self.dockspace.select_tab(node, key);
                self.focus_tab(surface, node, key);
            }
            DockAction::PinTab(node, key) => {
                if self.dockspace.pin_tab(node, key).is_ok() {
                    self.pending_tab_reveals.insert((surface, node), key);
                }
            }
            DockAction::UnpinTab(node, key) => {
                if self.dockspace.unpin_tab(node, key).is_ok() {
                    self.pending_tab_reveals.insert((surface, node), key);
                }
            }
            DockAction::Split(node, key, zone) => {
                let _ = self.dockspace.split_tab(node, key, zone);
            }
            DockAction::Zoom(surf, target) => {
                let _ = self.dockspace.zoom(surf, target);
            }
            DockAction::Unzoom(surf) => {
                let _ = self.dockspace.unzoom(surf);
            }
            DockAction::Float(source) => {
                if let Some(tabs) = tabs {
                    self.float_tab(
                        surface,
                        source,
                        Self::tab_label(tabs, menu.key, viewer, style),
                    );
                } else if let Some(item) = menu.key.item() {
                    self.float_tab(surface, source, viewer.title(item).text().to_owned());
                }
            }
            DockAction::PopOut(source) => {
                let title = frame
                    .and_then(|frame| frame.title.clone())
                    .or_else(|| tabs.map(|tabs| Self::tab_label(tabs, menu.key, viewer, style)))
                    .or_else(|| {
                        menu.key
                            .item()
                            .map(|item| viewer.title(item).text().to_owned())
                    });
                let _ = self.dockspace.pop_out(source, None, title);
            }
            DockAction::DockFloatingBack(surf, floating) => {
                let _ = self.dockspace.dock_floating_back(surf, floating, None);
            }
            DockAction::DockPopOutBack(surf) => {
                let _ = self.dock_surface_back(surf);
            }
            DockAction::ToggleEdgeDock(surf, side) => {
                let _ = self.dockspace.toggle_edge_dock(surf, side);
            }
            DockAction::SetEdgeDockMode(surf, side, mode) => {
                let _ = self.dockspace.set_edge_dock_mode(surf, side, mode);
            }
            DockAction::CloseTab(_, key) => {
                let _ = self.request_interactive_close(key.close_scope(), viewer);
            }
            DockAction::Close(scope) => {
                let _ = self.request_interactive_close(scope, viewer);
            }
            DockAction::CloseTabs(node, selection) => {
                let keys: Vec<_> =
                    TabCloseCandidates::capture(&self.dockspace, node, selection, self.direction)
                        .keys
                        .into_iter()
                        .filter(|key| self.can_close_scope(key.close_scope(), viewer))
                        .collect();
                for key in keys {
                    let _ = self.request_interactive_close(key.close_scope(), viewer);
                }
            }
        }
        self.drain_core_outputs();
    }

    pub(super) fn dismiss_overflow_menu(&mut self, ctx: &Context) {
        if let Some(menu) = self.overflow_menu.take() {
            if let Some(chrome) = self.chrome_states.get_mut(&menu.surface) {
                chrome.close_popup();
            }
            self.close_popup(ctx, menu.surface, "overflow", menu.previous_focus);
        }
        self.last_overflow_menu_rect = None;
    }

    pub(super) fn dismiss_context_menu(&mut self, ctx: &Context) {
        if let Some(menu) = self.context_menu.take() {
            self.close_popup(ctx, menu.surface, "context_menu", menu.previous_focus);
        }
        self.last_context_menu_rect = None;
    }

    fn close_popup(
        &self,
        ctx: &Context,
        surface: SurfaceId,
        popup: &'static str,
        previous: Option<Id>,
    ) {
        let Some(mount) = self.surface_mounts.get(&surface) else {
            return;
        };
        if let Some(viewport) = mount.viewport
            && viewport != ctx.viewport_id()
        {
            ctx.request_repaint_of(viewport);
            return;
        }
        let layer = self.popup_layer(surface, popup);
        let keyboard = menu_keyboard_id(layer);
        ctx.memory_mut(|memory| {
            if memory.has_focus(keyboard) {
                if let Some(previous) = previous
                    && mount.allows_interaction
                    && memory.allows_interaction(mount.layer)
                {
                    memory.request_focus(previous);
                } else {
                    memory.surrender_focus(keyboard);
                }
            }
        });
        Self::clear_area(ctx, layer);
        ctx.request_repaint();
    }

    pub(super) fn toggle_overflow_menu(
        &mut self,
        surface: SurfaceId,
        tabs_node: NodeId,
        anchor: LogicalRect,
        ctx: &Context,
    ) {
        let already_open = self
            .overflow_menu
            .as_ref()
            .is_some_and(|menu| menu.surface == surface && menu.tabs_node == tabs_node);
        self.dismiss_overflow_menu(ctx);
        self.dismiss_context_menu(ctx);
        if !already_open {
            self.claim_keyboard(surface, ctx);
            self.focused_nodes.insert(surface, tabs_node);
            self.focused_bare_panes.remove(&surface);
            self.overflow_menu = Some(OverflowMenuState {
                surface,
                tabs_node,
                anchor,
                nav: open_navigation(),
                previous_focus: ctx.memory(egui::Memory::focused),
            });
            ctx.request_repaint();
        }
    }

    pub(super) fn toggle_panel_actions(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        key: TabKey,
        floating_root: Option<FloatingId>,
        rect: Rect,
        ctx: &Context,
    ) {
        if self.context_menu.as_ref().is_some_and(|menu| {
            menu.surface == surface
                && menu.focus_node == node
                && menu.floating_root == floating_root
        }) {
            self.dismiss_context_menu(ctx);
        } else {
            let (pos, pivot) = match self.direction {
                LayoutDirection::Ltr => (rect.right_bottom(), Align2::RIGHT_TOP),
                LayoutDirection::Rtl => (rect.left_bottom(), Align2::LEFT_TOP),
            };
            let menu = match floating_root {
                Some(id) => TabContextMenuState::floating(surface, id, node, key, pos, pivot),
                None => TabContextMenuState::panel_actions(surface, node, key, pos, pivot),
            };
            self.open_context_menu(menu, ctx);
        }
    }

    pub(super) fn open_context_menu(&mut self, mut menu: TabContextMenuState, ctx: &Context) {
        self.dismiss_overflow_menu(ctx);
        self.dismiss_context_menu(ctx);
        self.claim_keyboard(menu.surface, ctx);
        self.focused_nodes.insert(menu.surface, menu.focus_node);
        self.focused_bare_panes.remove(&menu.surface);
        menu.previous_focus = ctx.memory(egui::Memory::focused);
        self.context_menu = Some(menu);
        ctx.request_repaint();
    }

    fn popup_layer(&self, surface: SurfaceId, popup: &'static str) -> LayerId {
        LayerId::new(Order::Foreground, self.widget_id((popup, surface)))
    }

    pub(super) fn popup_covers(&self, surface: SurfaceId, pos: Pos2) -> bool {
        [self.last_overflow_menu_rect, self.last_context_menu_rect]
            .into_iter()
            .flatten()
            .any(|(sid, rect)| sid == surface && rect.contains(pos))
    }
}

fn menu_keyboard_id(layer: LayerId) -> Id {
    layer.id.with("keyboard")
}

fn capture_menu_focus(ui: &Ui, layer: LayerId, just_opened: bool) {
    let id = menu_keyboard_id(layer);
    let response = ui.interact(Rect::NOTHING, id, Sense::focusable_noninteractive());
    if just_opened {
        response.request_focus();
    }
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            id,
            egui::EventFilter {
                tab: true,
                vertical_arrows: true,
                escape: true,
                ..Default::default()
            },
        );
    });
}

fn menu_navigation(ctx: &Context) -> Option<Key> {
    ctx.input_mut(|input| {
        [Key::ArrowUp, Key::ArrowDown, Key::Enter]
            .into_iter()
            .find(|key| input.consume_key(Modifiers::NONE, *key))
    })
}

fn panel_menu_row(
    ui: &mut Ui,
    id: Id,
    label: &str,
    icon: Option<ActionIcon>,
    highlighted: bool,
    direction: LayoutDirection,
    style: &EguiDockStyle,
) -> egui::Response {
    let (_, rect) = ui.allocate_space(Vec2::new(205.0, 25.0));
    let response = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| WidgetInfo::labeled(Role::MenuItem, response.enabled(), label));
    let painter = ui.painter_at(rect);
    if highlighted || response.hovered() || response.has_focus() {
        painter.rect_filled(
            rect,
            crate::ResolvedMetrics::radius(style.metrics.popup_radius, rect, 4.0),
            style.theme.popups.item_hover_bg,
        );
    }
    let bounds = logical_bounds(rect);
    let slots = solve_content_slots(
        bounds,
        bounds,
        direction,
        ContentSlotSpec::default()
            .with_padding(4.0, 4.0)
            .with_leading(18.0, 5.0),
    );
    if let Some(icon) = icon
        && let Some((p, r)) = slots.leading.and_then(|s| paint_slot(&painter, s, rect))
    {
        paint_action_icon(&p, r.center(), icon, style.theme.popups.item_ink);
    }
    if let Some((p, r)) = paint_slot(&painter, slots.text, rect) {
        let (pos, align) = label_anchor(r, direction);
        p.text(
            pos,
            align,
            label,
            FontId::proportional(13.0),
            style.theme.popups.item_ink,
        );
    }
    response
}
