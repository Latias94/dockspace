//! Overflow, context, and panel action menus.

use super::EguiDockWorkspace;
use super::gestures::any_pointer_press;
use super::paint::{ActionIcon, paint_action_icon, to_egui_rect, to_local_point};
use super::paint::{label_anchor, logical_bounds, paint_slot};
use super::tab_bar::{drawer_for_tabs, tab_source};
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;
use dockspace::{
    CloseScope, DockSide, DragSource, DropZone, FloatingId, LayoutDirection, LogicalRect, NodeId,
    SurfaceId, SurfaceKind, SurfaceLayout, TabKey, ZoomTarget,
};
use dockspace_chrome::{
    ContentSlotSpec, PopupMenuConfig, PopupMenuHit, PopupMenuRequest, PopupNavigation,
    PopupRowMeasurement, solve_content_slots,
};
use dockspace_host::actions::{DockAction, TabCloseCandidates};
use egui::{
    Align2, Context, CursorIcon, FontId, Id, Key, LayerId, Modifiers, Order, Pos2, Rect, Role,
    Sense, StrokeKind, Ui, Vec2, WidgetInfo,
};
use std::hash::Hash;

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
    tabs_node: NodeId,
    key: TabKey,
    pub(super) floating_root: Option<FloatingId>,
    pos: Pos2,
    pivot: Align2,
    nav: PopupNavigation<PanelAction>,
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
            tabs_node,
            key,
            floating_root: None,
            pos,
            pivot,
            nav: open_navigation(),
            previous_focus: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CloseTabs {
    Others,
    Right,
    All,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PanelAction {
    SplitRight,
    SplitDown,
    Zoom(ActionIcon),
    Float,
    PopOut,
    DockBack(Option<FloatingId>),
    CollapseDrawer(DockSide, DockSide),
    ToggleMode(DockSide, bool),
    Close,
    CloseTabs(CloseTabs),
}

impl PanelAction {
    fn presentation(self, labels: &crate::EguiDockLabels) -> (&str, Option<ActionIcon>) {
        match self {
            Self::SplitRight => (labels.split_right.as_str(), Some(ActionIcon::SplitRight)),
            Self::SplitDown => (labels.split_down.as_str(), Some(ActionIcon::SplitDown)),
            Self::Zoom(ActionIcon::Unzoom) => (labels.restore.as_str(), Some(ActionIcon::Unzoom)),
            Self::Zoom(_) => (labels.zoom.as_str(), Some(ActionIcon::Zoom)),
            Self::Float => (labels.float_in_window.as_str(), Some(ActionIcon::Float)),
            Self::PopOut => (labels.pop_out_window.as_str(), Some(ActionIcon::PopOut)),
            Self::DockBack(_) => (labels.dock_back.as_str(), Some(ActionIcon::DockBack)),
            Self::CollapseDrawer(_, physical) => (
                labels.collapse_drawer.as_str(),
                Some(ActionIcon::panel(physical, false)),
            ),
            Self::ToggleMode(_, island) => {
                let (icon, label) = ActionIcon::drawer_mode(island, labels);
                (label, Some(icon))
            }
            Self::Close => (labels.close.as_str(), Some(ActionIcon::Close)),
            Self::CloseTabs(CloseTabs::Others) => (labels.close_others.as_str(), None),
            Self::CloseTabs(CloseTabs::Right) => (labels.close_right.as_str(), None),
            Self::CloseTabs(CloseTabs::All) => (labels.close_all.as_str(), None),
        }
    }
}

impl EguiDockWorkspace {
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
        let solve_menu = |offset| {
            PopupMenuRequest::new(state.anchor, plane, &tabs.members)
                .direction(self.direction)
                .scroll_offset(offset)
                .config(PopupMenuConfig {
                    row_horizontal_padding: 4.0,
                    trailing_inset: 0.0,
                    ..Default::default()
                })
                .solve_with(|m| {
                    // Preserve a readable body before spending space on optional controls.
                    let closable =
                        plane.width() >= 56.0 && self.can_close_scope(m.key.close_scope(), viewer);
                    PopupRowMeasurement {
                        leading_extent: if plane.width() >= 72.0 { 18.0 } else { 0.0 },
                        trailing_extent: if closable { 24.0 } else { 0.0 },
                        closable,
                        ..Default::default()
                    }
                })
        };
        let just_opened = state.nav.take_just_opened();
        let mut menu = solve_menu(state.nav.scroll_offset());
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
            menu = solve_menu(state.nav.scroll_offset());
        }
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
                        let inset = rect.left() - bounds.left() + 2.0;
                        let radius = crate::ResolvedMetrics::radius(
                            style.metrics.popup_radius,
                            bounds,
                            inset,
                        );
                        let radius = crate::ResolvedMetrics::radius(radius, rect.shrink(2.0), 0.0);
                        row_painter.rect_filled(
                            rect.shrink(2.0),
                            radius,
                            style.theme.popups.item_hover_bg,
                        );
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
        let tabs = solved.tabs(menu.tabs_node).filter(|tabs| {
            tabs.members
                .iter()
                .any(|member| member.key == menu.key && member.visible)
        });
        let frame = menu
            .floating_root
            .and_then(|id| solved.contained.iter().find(|frame| frame.id == id));
        if menu.floating_root.is_some() && frame.is_none()
            || menu.floating_root.is_none() && tabs.is_none()
        {
            self.dismiss_context_menu(ctx);
            return;
        }
        let floating = frame.map(|frame| frame.id).or_else(|| {
            tabs.and_then(|tabs| self.dockspace.floating_id_for_root(surface, tabs.root))
        });
        let is_pop_out_surface = self.dockspace.surface_kind(surface) == Some(SurfaceKind::PopOut);
        let source = frame.map_or_else(
            || tab_source(menu.tabs_node, menu.key),
            |frame| DragSource::Floating(frame.id),
        );
        let scope = frame.map_or_else(
            || menu.key.close_scope(),
            |frame| CloseScope::Root(frame.root),
        );
        let can_split = tabs.is_some()
            && self
                .dockspace
                .tab_capabilities(menu.tabs_node, menu.key)
                .is_some_and(|caps| caps.can_split);
        let zoom = if let Some(tabs) = tabs {
            self.zoom_action(surface, tabs, Some(menu.key), viewer)
        } else if frame.is_some() {
            if self.dockspace.zoomed(surface) == Some(ZoomTarget::Node(menu.tabs_node)) {
                Some(ActionIcon::Unzoom)
            } else {
                (menu.key.item().is_none_or(|item| viewer.zoomable(item))
                    && self
                        .dockspace
                        .can_zoom(surface, ZoomTarget::Node(menu.tabs_node))
                        .is_ok())
                .then_some(ActionIcon::Zoom)
            }
        } else {
            None
        };
        let drawer = tabs.and_then(|tabs| drawer_for_tabs(solved, tabs));
        let layout_actions = [
            can_split.then_some(PanelAction::SplitRight),
            can_split.then_some(PanelAction::SplitDown),
            zoom.map(PanelAction::Zoom),
            drawer
                .filter(|dock| dock.can_collapse())
                .map(|dock| PanelAction::CollapseDrawer(dock.side, dock.physical_side)),
            drawer.filter(|dock| dock.allow_mode_change).map(|dock| {
                let is_island = self
                    .dockspace
                    .edge_dock_mode(surface, dock.side)
                    .unwrap_or(dock.mode)
                    == dockspace::EdgeDockMode::Island;
                PanelAction::ToggleMode(dock.side, is_island)
            }),
        ];
        let window_actions = [
            (floating.is_none() && self.dockspace.can_float(source).is_ok())
                .then_some(PanelAction::Float),
            self.can_pop_out_from(surface, source)
                .then_some(PanelAction::PopOut),
            floating
                .map_or_else(
                    || {
                        is_pop_out_surface
                            && DockAction::DockPopOutBack(surface)
                                .eligible(&self.dockspace, Some(solved))
                    },
                    |id| {
                        DockAction::DockFloatingBack(surface, id)
                            .eligible(&self.dockspace, Some(solved))
                    },
                )
                .then_some(PanelAction::DockBack(floating)),
        ];
        // Use the solved members for preflight. Snapshot live keys only when
        // executing a batch, before the first close can mutate the tab group.
        let can_close = self.can_close_scope(scope, viewer);
        let mut can_close_others = false;
        let mut can_close_right = false;
        if let Some(tabs) = tabs
            && let Some(anchor) = tabs
                .members
                .iter()
                .position(|member| member.key == menu.key)
        {
            let (before, rest) = tabs.members.split_at(anchor);
            let (left, right) = match self.direction {
                LayoutDirection::Ltr => (before, &rest[1..]),
                LayoutDirection::Rtl => (&rest[1..], before),
            };
            let closable = |member: &dockspace::TabMemberInfo| {
                member.visible && self.can_close_scope(member.key.close_scope(), viewer)
            };
            can_close_right = right.iter().any(closable);
            can_close_others = can_close_right || left.iter().any(closable);
        }
        let close_actions = [
            can_close.then_some(PanelAction::Close),
            can_close_others.then_some(PanelAction::CloseTabs(CloseTabs::Others)),
            can_close_right.then_some(PanelAction::CloseTabs(CloseTabs::Right)),
            (frame.is_none() && (can_close || can_close_others))
                .then_some(PanelAction::CloseTabs(CloseTabs::All)),
        ];
        let groups = [&layout_actions[..], &window_actions, &close_actions];
        let actions: Vec<_> = groups
            .iter()
            .flat_map(|group| group.iter().flatten())
            .copied()
            .collect();
        let navigation = (!just_opened).then(|| menu_navigation(ctx)).flatten();
        if menu
            .nav
            .highlighted()
            .is_some_and(|action| !actions.contains(action))
        {
            menu.nav.highlight(None);
        }
        let mut command = None;
        let scroll_to_highlight = matches!(navigation, Some(Key::ArrowDown | Key::ArrowUp));
        match navigation {
            Some(Key::ArrowDown) => menu.nav.move_next(&actions),
            Some(Key::ArrowUp) => menu.nav.move_previous(&actions),
            Some(Key::Enter) => {
                command = menu.nav.highlighted().or_else(|| actions.first()).copied();
            }
            _ => {}
        }
        let layer = self.popup_layer(surface, "context_menu");
        let row_id = self.widget_id(("menu_row", menu.tabs_node, menu.key));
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
                                for group in groups {
                                    if group.iter().all(Option::is_none) {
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
                                    for &action in group.iter().flatten() {
                                        let highlighted = menu.nav.highlighted() == Some(&action);
                                        let response = panel_menu_row(
                                            ui,
                                            row_id.with(action),
                                            action,
                                            highlighted,
                                            self.direction,
                                            style,
                                        );
                                        if highlighted && scroll_to_highlight {
                                            response.scroll_to_me(Some(egui::Align::Center));
                                        }
                                        if response.clicked() {
                                            command = Some(action);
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
        if let Some(action) = command {
            self.dismiss_context_menu(ctx);
            match action {
                PanelAction::SplitRight | PanelAction::SplitDown => {
                    let zone = match (action, self.direction) {
                        (PanelAction::SplitDown, _) => DropZone::Bottom,
                        (_, LayoutDirection::Rtl) => DropZone::Left,
                        _ => DropZone::Right,
                    };
                    let _ = self.dockspace.split_tab(menu.tabs_node, menu.key, zone);
                }
                PanelAction::Zoom(icon) => self.toggle_zoom(surface, menu.tabs_node, icon),
                PanelAction::Float => {
                    if let Some(tabs) = tabs {
                        self.float_tab(
                            surface,
                            source,
                            Self::tab_label(tabs, menu.key, viewer, style),
                        );
                    }
                }
                PanelAction::PopOut => {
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
                PanelAction::DockBack(Some(floating)) => {
                    let _ = self.dockspace.dock_floating_back(surface, floating, None);
                }
                PanelAction::DockBack(None) => {
                    let _ = self.dock_surface_back(surface);
                }
                PanelAction::ToggleMode(side, _) => {
                    let _ = self.dockspace.toggle_edge_dock_mode(surface, side);
                }
                PanelAction::CollapseDrawer(side, _) => {
                    let _ = self.dockspace.toggle_edge_dock(surface, side);
                }
                PanelAction::Close => {
                    let _ = self.request_interactive_close(scope, viewer);
                }
                PanelAction::CloseTabs(batch) => {
                    for key in self.batch_close_keys(&menu, batch, viewer) {
                        let _ = self.request_interactive_close(key.close_scope(), viewer);
                    }
                }
            }
            self.drain_core_outputs();
        } else {
            self.last_context_menu_rect = Some((surface, area_resp.response.rect));

            self.context_menu = Some(menu);
        }
    }

    pub(super) fn dismiss_overflow_menu(&mut self, ctx: &Context) {
        if let Some(menu) = self.overflow_menu.take() {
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
            menu.surface == surface && menu.tabs_node == node && menu.floating_root == floating_root
        }) {
            self.dismiss_context_menu(ctx);
        } else {
            let (pos, pivot) = match self.direction {
                LayoutDirection::Ltr => (rect.right_bottom(), Align2::RIGHT_TOP),
                LayoutDirection::Rtl => (rect.left_bottom(), Align2::LEFT_TOP),
            };
            let mut menu = TabContextMenuState::new(surface, node, key, pos, pivot);
            menu.floating_root = floating_root;
            self.open_context_menu(menu, ctx);
        }
    }

    pub(super) fn open_context_menu(&mut self, mut menu: TabContextMenuState, ctx: &Context) {
        self.dismiss_overflow_menu(ctx);
        self.dismiss_context_menu(ctx);
        self.claim_keyboard(menu.surface, ctx);
        self.focused_nodes.insert(menu.surface, menu.tabs_node);
        self.focused_bare_panes.remove(&menu.surface);
        menu.previous_focus = ctx.memory(egui::Memory::focused);
        self.context_menu = Some(menu);
        ctx.request_repaint();
    }

    fn batch_close_keys(
        &self,
        menu: &TabContextMenuState,
        batch: CloseTabs,
        viewer: &impl PaneViewer,
    ) -> Vec<TabKey> {
        let selection = match batch {
            CloseTabs::Others => dockspace::TabSelection::Others(menu.key),
            CloseTabs::Right => dockspace::TabSelection::RightOf(menu.key),
            CloseTabs::All => dockspace::TabSelection::All,
        };
        TabCloseCandidates::capture(&self.dockspace, menu.tabs_node, selection, self.direction)
            .keys
            .into_iter()
            .filter(|key| self.can_close_scope(key.close_scope(), viewer))
            .collect()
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
    action: PanelAction,
    highlighted: bool,
    direction: LayoutDirection,
    style: &EguiDockStyle,
) -> egui::Response {
    let (label, icon) = action.presentation(&style.labels);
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
