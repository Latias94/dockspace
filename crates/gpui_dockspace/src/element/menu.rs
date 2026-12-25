use dockspace::{
    CloseScope, Dockspace, DragSource, EdgeDockMode, FloatingId, ItemId, LayoutDirection,
    LogicalPoint, LogicalRect, NodeId, SurfaceId, TabKey, ZoomTarget,
};
use dockspace_chrome::{
    PopupHorizontalAlign, PopupPlacementRequest, reveal_scroll_offset, solve_popup_placement,
};
use dockspace_host::actions::DockAction;
use dockspace_host::menus::{
    DisabledPolicy, DrawerMenuStyle, MenuHostPolicy, MenuItem, MenuItemRole, MenuOptions,
    MenuSection, MenuTarget, build_menu,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, Entity, FocusHandle, HitboxBehavior, InteractiveElement as _, IntoElement as _,
    Keystroke, Modifiers, ParentElement as _, SharedString, Styled, Window, div, px,
};

use super::{Action, FrameGeometry, Painter, bounds_at, tab_title};
use crate::multiview_bridge::{Stamp, WindowSession};
use crate::skin::edge_icon;
use crate::workspace::PanelIdentity;
use crate::{DockIcon, DockSkinLabels, DockWorkspace, PanelMenuItem};

const ROW_HEIGHT: f64 = 28.0;
const RULE_HEIGHT: f64 = 9.0;
const INSET: f64 = 5.0;
const MIN_LABEL: f64 = 20.0;
const ROW_PADDING: f64 = 8.0;
const ICON_WIDTH: f64 = 16.0;
const CLOSE_WIDTH: f64 = 22.0;
const CLOSE_MARGIN: f64 = 3.0;
const CLOSE_SPACE: f64 = CLOSE_WIDTH + 2.0 * CLOSE_MARGIN;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MenuKind {
    Tabs(NodeId),
    Context(NodeId, TabKey),
    Actions(NodeId, TabKey),
    Floating(FloatingId),
    FloatingGrip(FloatingId),
}

impl MenuKind {
    const fn id(self) -> u64 {
        match self {
            Self::Tabs(node) | Self::Context(node, _) | Self::Actions(node, _) => node.get(),
            Self::Floating(id) | Self::FloatingGrip(id) => id.get(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Menu {
    pub(crate) session: WindowSession,
    navigation: dockspace_chrome::PopupNavigation<Command>,
    kind: MenuKind,
    anchor: LogicalRect,
    panels: Vec<PanelIdentity>,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
}

impl Menu {
    pub(crate) fn covers(&self, ws: &DockWorkspace, item: ItemId) -> bool {
        self.panels.iter().any(|panel| panel.item == item)
            || match self.kind {
                MenuKind::Tabs(node) => ws.contains_item(node, item),
                MenuKind::Actions(node, key) | MenuKind::Context(node, key) => {
                    key.item() == Some(item) || ws.contains_item(node, item)
                }
                MenuKind::Floating(id) | MenuKind::FloatingGrip(id) => ws
                    .core
                    .floating_root(self.session.stamp.surface, id)
                    .is_some_and(|root| ws.core.items_in_root(root).contains(&item)),
            }
    }

    pub(crate) fn is_live(&self, ws: &DockWorkspace) -> bool {
        self.panels
            .iter()
            .all(|panel| ws.panel_identity(panel.item) == Some(*panel))
    }

    pub(super) fn open(
        ws: &DockWorkspace,
        session: WindowSession,
        kind: MenuKind,
        anchor: LogicalRect,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let panels = match kind {
            MenuKind::Tabs(_) => Vec::new(),
            MenuKind::Context(_, key) | MenuKind::Actions(_, key) => {
                ws.close_members(key.close_scope()).unwrap_or_default()
            }
            MenuKind::Floating(id) | MenuKind::FloatingGrip(id) => ws
                .core
                .floating_root(session.stamp.surface, id)
                .and_then(|root| ws.close_members(CloseScope::Root(root)))
                .unwrap_or_default(),
        };
        let previous_focus = window.focused(cx);
        let focus = cx.focus_handle().tab_stop(false);
        focus.focus(window, cx);
        Self {
            session,
            kind,
            anchor,
            panels,
            navigation: {
                let mut nav = dockspace_chrome::PopupNavigation::default();
                nav.open(None);
                nav
            },
            focus,
            previous_focus,
        }
    }

    pub(super) fn scroll_by(&mut self, delta: f64, max: f64) {
        self.navigation
            .scroll_to(self.navigation.scroll_offset() + delta, max);
        self.navigation.take_just_opened();
    }

    pub(crate) fn tab_list(&self, stamp: Stamp) -> Option<NodeId> {
        match self.kind {
            MenuKind::Tabs(node) if self.session.stamp == stamp => Some(node),
            _ => None,
        }
    }

    pub(super) fn matches(&self, stamp: Stamp, kind: MenuKind) -> bool {
        self.session.stamp == stamp && self.kind == kind
    }

    pub(crate) fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    fn restore_focus(self, fallback: Option<FocusHandle>, window: &mut Window, cx: &mut App) {
        if self.is_focused(window) {
            if let Some(focus) = self
                .previous_focus
                .into_iter()
                .chain(fallback)
                .find(|focus| focus.is_rendered(window))
            {
                focus.focus(window, cx);
            } else {
                window.blur(cx);
            }
        }
    }

    pub(super) fn on_trigger(&self, frame: &FrameGeometry, at: LogicalPoint) -> bool {
        !matches!(self.kind, MenuKind::Context(..) | MenuKind::FloatingGrip(_))
            && self.anchor(frame).is_some_and(|bounds| bounds.contains(at))
    }

    pub(crate) fn anchor(&self, frame: &FrameGeometry) -> Option<LogicalRect> {
        match self.kind {
            MenuKind::Context(node, key) => {
                let bar = frame.tabs.iter().find(|bar| bar.node == node)?;
                bar.is_tab_visible(&frame.chrome, key)
                    .then_some(self.anchor)
            }
            MenuKind::FloatingGrip(id) => frame
                .floating_grips
                .iter()
                .find_map(|(owner, grip)| (*owner == id).then_some(*grip)),
            _ => frame
                .menu_anchors
                .iter()
                .find_map(|(kind, bounds, _)| (*kind == self.kind).then_some(*bounds)),
        }
    }

    fn rows(&self, ws: &DockWorkspace, cx: &App) -> Vec<Row> {
        let surface = self.session.stamp.surface;
        let Some(layout) = ws.last_layout(surface) else {
            return Vec::new();
        };
        let target = match self.kind {
            MenuKind::Tabs(tabs) => MenuTarget::TabList { tabs },
            MenuKind::Context(tabs, key) => MenuTarget::TabContext { tabs, key },
            MenuKind::Actions(node, key) => MenuTarget::PanelActions { node, key },
            MenuKind::Floating(id) | MenuKind::FloatingGrip(id) => MenuTarget::Floating { id },
        };
        let options = MenuOptions {
            disabled_policy: DisabledPolicy::ShowDisabled,
            drawer_style: DrawerMenuStyle::ModeFirst,
            include_pin_action: true,
            floating_includes_zoom: false,
        };
        let sections = build_menu(
            &ws.core,
            layout,
            target,
            options,
            &GpuiMenuPolicy { ws, cx },
        );
        let labels = ws.labels();
        let mut rows = Vec::new();
        let mut need_separator = false;
        for section in sections {
            let start = rows.len();
            match section {
                MenuSection::TabList(items) => {
                    let MenuKind::Tabs(node) = self.kind else {
                        continue;
                    };
                    let Some(solved_tabs) = layout.tabs(node) else {
                        continue;
                    };
                    for item in items {
                        let MenuItemRole::SelectTab {
                            key,
                            selected,
                            closable,
                            pinned,
                        } = item.role
                        else {
                            continue;
                        };
                        let Some(member) = solved_tabs.members.iter().find(|m| m.key == key) else {
                            continue;
                        };
                        rows.push(Row {
                            label: tab_title(ws, member, labels, cx),
                            icon: selected.then_some(DockIcon::Check),
                            enabled: item.enabled,
                            command: Command::Dock(Action::Dock(item.action)),
                            custom: None,
                            close: closable.then(|| key.close_scope()),
                            section_start: false,
                            selected,
                            pinned,
                        });
                    }
                }
                MenuSection::Layout(items)
                | MenuSection::Window(items)
                | MenuSection::Close(items) => {
                    rows.extend(
                        items
                            .into_iter()
                            .map(|item| row_from_menu_item(item, labels)),
                    );
                }
                MenuSection::PanelCustom(item) => {
                    rows.extend(panel_rows(ws, item, cx));
                }
            }
            if rows.len() > start {
                if need_separator {
                    rows[start].section_start = true;
                }
                need_separator = true;
            }
        }
        rows
    }

    fn geometry(
        &self,
        anchor: LogicalRect,
        rows: &[Row],
        plane: LogicalRect,
        direction: LayoutDirection,
    ) -> Option<PopupGeometry> {
        let mut content_height = 0.0;
        let tops = rows
            .iter()
            .map(|row| {
                if row.section_start {
                    content_height += RULE_HEIGHT;
                }
                let top = content_height;
                content_height += ROW_HEIGHT;
                top
            })
            .collect::<Vec<_>>();
        if rows.is_empty() || plane.width() <= INSET * 2.0 || plane.height() <= 0.0 {
            return None;
        }
        let tabs = matches!(self.kind, MenuKind::Tabs(_));
        let placement = solve_popup_placement(PopupPlacementRequest {
            anchor,
            popup_plane: plane,
            content_height,
            width: 232.0,
            max_height: if tabs { 268.0 } else { 408.0 },
            padding: INSET,
            min_row_height: ROW_HEIGHT,
            anchor_gap: 2.0,
            direction,
            horizontal_align: if tabs {
                PopupHorizontalAlign::Trailing
            } else {
                PopupHorizontalAlign::Leading
            },
        });
        Some(PopupGeometry {
            bounds: placement.bounds,
            inner: placement.viewport,
            tops,
            max_scroll: placement.max_scroll_offset,
        })
    }

    fn invoke(
        &self,
        workspace: &Entity<DockWorkspace>,
        command: &Command,
        close: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let ws = workspace.read(cx);
        let current = ws.menu.as_ref().filter(|menu| {
            self.session.matches(ws, window)
                && menu.focus == self.focus
                && menu.is_focused(window)
                && menu.is_live(ws)
                && ws
                    .frame(self.session.stamp)
                    .is_some_and(|frame| menu.anchor(frame).is_some())
        });
        if let Some(row) = current
            .into_iter()
            .flat_map(|menu| menu.rows(ws, cx))
            .find(|row| row.enabled && &row.command == command)
        {
            row.execute(self.session, workspace, close, window, cx);
        }
    }
}

struct GpuiMenuPolicy<'a> {
    ws: &'a DockWorkspace,
    cx: &'a App,
}

impl MenuHostPolicy for GpuiMenuPolicy<'_> {
    fn can_close_scope(&self, _core: &Dockspace, scope: CloseScope) -> bool {
        self.ws.windows.primary_close.is_none() && self.ws.can_close_scope(scope, self.cx)
    }

    fn can_zoom(&self, _core: &Dockspace, surface: SurfaceId, target: ZoomTarget) -> bool {
        self.ws.can_zoom_target(surface, target, self.cx)
    }

    fn can_zoom_tab(
        &self,
        _core: &Dockspace,
        surface: SurfaceId,
        tabs: NodeId,
        key: TabKey,
    ) -> bool {
        self.ws.can_zoom_tab(surface, tabs, key, self.cx)
    }

    fn can_float(&self, core: &Dockspace, source: DragSource) -> bool {
        core.can_float(source).is_ok() && self.ws.require_floatable(source, self.cx).is_ok()
    }

    fn can_pop_out(&self, core: &Dockspace, _surface: SurfaceId, source: DragSource) -> bool {
        core.can_pop_out(source).is_ok() && self.ws.require_floatable(source, self.cx).is_ok()
    }

    fn can_dock_floating_back(
        &self,
        core: &Dockspace,
        surface: SurfaceId,
        floating: FloatingId,
    ) -> bool {
        core.can_dock_floating_back(surface, floating).is_ok()
    }

    fn can_dock_pop_out_back(&self, _core: &Dockspace, surface: SurfaceId) -> bool {
        self.ws.can_dock_surface_back(surface)
    }

    fn has_panel_custom_actions(&self, item: ItemId) -> bool {
        self.ws.panel(item).is_some()
    }
}

fn row_from_menu_item(item: MenuItem, labels: &DockSkinLabels) -> Row {
    let (label, icon) = match item.role {
        MenuItemRole::PinTab => (&labels.pin_tab, DockIcon::Pin),
        MenuItemRole::UnpinTab => (&labels.unpin_tab, DockIcon::Pin),
        MenuItemRole::SplitRight => (&labels.split_right, DockIcon::SplitRight),
        MenuItemRole::SplitDown => (&labels.split_down, DockIcon::SplitDown),
        MenuItemRole::Zoom => (&labels.zoom, DockIcon::Maximize),
        MenuItemRole::Unzoom => (&labels.unzoom, DockIcon::Minimize),
        MenuItemRole::CollapseDrawer { physical_side, .. } => {
            (&labels.collapse_drawer, edge_icon(physical_side, true))
        }
        MenuItemRole::SetDrawerMode { target_mode, .. } => match target_mode {
            EdgeDockMode::Docked => (&labels.dock_drawer, DockIcon::DockBack),
            EdgeDockMode::Island => (&labels.island_drawer, DockIcon::Float),
        },
        MenuItemRole::Float => (&labels.float, DockIcon::Float),
        MenuItemRole::PopOut => (&labels.pop_out, DockIcon::PopOut),
        MenuItemRole::DockFloatingBack | MenuItemRole::DockPopOutBack => {
            (&labels.dock_back, DockIcon::DockBack)
        }
        MenuItemRole::Close => (&labels.close, DockIcon::Close),
        MenuItemRole::CloseOtherTabs => (&labels.close_other_tabs, DockIcon::Close),
        MenuItemRole::CloseTabsToRight => (&labels.close_tabs_to_right, DockIcon::Close),
        MenuItemRole::CloseAllTabs => (&labels.close_all_tabs, DockIcon::Close),
        MenuItemRole::SelectTab { .. } => unreachable!("SelectTab is handled in TabList"),
    };
    Row::command(label, icon, item.enabled, Action::Dock(item.action))
}

fn panel_rows(ws: &DockWorkspace, item: ItemId, cx: &App) -> Vec<Row> {
    let Some(panel) = ws.panel(item) else {
        return Vec::new();
    };
    let mut counts = std::collections::BTreeMap::new();
    panel
        .context_menu_actions(cx)
        .into_iter()
        .map(|item| {
            let count = counts.entry(item.label.clone()).or_insert(0);
            let command = Command::Panel(item.label.clone(), *count);
            *count += 1;
            Row {
                label: item.label.clone(),
                icon: item.icon,
                enabled: item.enabled,
                command,
                custom: Some(item),
                close: None,
                section_start: false,
                selected: false,
                pinned: false,
            }
        })
        .collect()
}

#[derive(Clone, PartialEq)]
enum Command {
    Dock(Action),
    Panel(SharedString, usize),
}

struct PopupGeometry {
    bounds: LogicalRect,
    inner: LogicalRect,
    tops: Vec<f64>,
    max_scroll: f64,
}

impl PopupGeometry {
    fn reveal(&self, index: usize, scroll: f64) -> f64 {
        reveal_scroll_offset(
            self.tops[index],
            ROW_HEIGHT,
            self.inner.height(),
            scroll,
            self.max_scroll,
        )
    }
}

struct Row {
    label: SharedString,
    icon: Option<DockIcon>,
    command: Command,
    custom: Option<PanelMenuItem>,
    enabled: bool,
    close: Option<CloseScope>,
    section_start: bool,
    selected: bool,
    pinned: bool,
}

impl Row {
    fn command(label: &SharedString, icon: DockIcon, enabled: bool, action: Action) -> Self {
        Self {
            label: label.clone(),
            icon: Some(icon),
            command: Command::Dock(action),
            custom: None,
            enabled,
            close: None,
            section_start: false,
            selected: false,
            pinned: false,
        }
    }

    fn execute(
        self,
        session: WindowSession,
        workspace: &Entity<DockWorkspace>,
        close: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if close {
            if let Some(scope) = self.close {
                workspace.update(cx, |ws, cx| {
                    Action::Dock(DockAction::Close(scope)).run(session, ws, window, cx);
                });
            }
        } else if let Command::Dock(action) = self.command {
            workspace.update(cx, |ws, cx| action.run(session, ws, window, cx));
        } else if let Some(item) = self.custom {
            let weak = workspace.downgrade();
            workspace.update(cx, |ws, cx| ws.dismiss_menu(window, cx));
            window.defer(cx, move |window, cx| {
                if weak
                    .upgrade()
                    .is_some_and(|ws| session.matches(ws.read(cx), window))
                {
                    (item.callback)(window, cx);
                }
            });
        }
    }
}

impl DockWorkspace {
    pub(crate) fn dismiss_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(stamp) = self.window_stamp(window)
            && let Some(menu) = self.menu.take_if(|menu| menu.session.stamp == stamp)
        {
            self.press.cancel();
            let fallback = self
                .mounted_frame(stamp, window)
                .map(|frame| frame.focus.clone());
            menu.restore_focus(fallback, window, cx);
            cx.notify();
        } else {
            self.clear_menu(cx);
        }
    }

    pub(crate) fn clear_menu(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else { return };
        self.press.cancel();
        if let Some(slot) = self.windows.get(menu.session.stamp)
            && let Some(handle) = slot.handle
        {
            let fallback = slot.frame.as_ref().map(|frame| frame.focus.clone());
            let session = menu.session;
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                if weak
                    .upgrade()
                    .is_some_and(|ws| session.current(ws.read(cx)))
                {
                    let _ =
                        handle.update(cx, |_, window, cx| menu.restore_focus(fallback, window, cx));
                }
            });
        }
        cx.notify();
    }
}

pub(crate) fn intercept_menu_key(
    workspace: &Entity<DockWorkspace>,
    keystroke: &Keystroke,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let ws = workspace.read(cx);
    let Some(stamp) = ws.window_stamp(window) else {
        return false;
    };
    let key = keystroke.key.as_str();
    let plain = keystroke.modifiers == Modifiers::none();
    if plain
        && key == "escape"
        && (ws.gesture.is_some_and(|gesture| gesture.stamp() == stamp) || ws.pressed(stamp))
        && ws.mounted_frame(stamp, window).is_some_and(|frame| {
            window.focused(cx).is_none_or(|focus| {
                !focus.is_rendered(window) || frame.focus.contains(&focus, window)
            })
        })
    {
        workspace.update(cx, DockWorkspace::cancel_active_gestures);
        true
    } else {
        let Some(mut menu) = ws
            .menu
            .clone()
            .filter(|menu| menu.session.matches(ws, window))
        else {
            return false;
        };
        if !menu.is_focused(window) {
            workspace.update(cx, |ws, cx| ws.dismiss_menu(window, cx));
            return false;
        }
        if !plain || !matches!(key, "escape" | "enter" | "up" | "down") {
            return true;
        }
        let anchor = ws
            .mounted_frame(stamp, window)
            .and_then(|frame| menu.anchor(frame));
        if key == "escape" || anchor.is_none() {
            workspace.update(cx, |ws, cx| ws.dismiss_menu(window, cx));
            return true;
        }
        let Some(anchor) = anchor else { return true };
        let rows = menu.rows(ws, cx);
        if rows.is_empty() {
            workspace.update(cx, |ws, cx| ws.dismiss_menu(window, cx));
            return true;
        }
        let current = match menu.navigation.highlighted() {
            Some(command) => rows.iter().position(|row| &row.command == command),
            None => rows.iter().position(|row| row.selected),
        };
        if key == "enter" {
            if let Some(row) = current.and_then(|index| rows.into_iter().nth(index))
                && row.enabled
            {
                row.execute(menu.session, workspace, false, window, cx);
            }
            return true;
        }
        let enabled: Vec<_> = rows
            .iter()
            .filter(|row| row.enabled)
            .map(|row| row.command.clone())
            .collect();
        menu.navigation
            .highlight(current.map(|i| rows[i].command.clone()));
        if key == "up" {
            menu.navigation.move_previous(&enabled);
        } else {
            menu.navigation.move_next(&enabled);
        }
        if let Some(index) = rows
            .iter()
            .position(|row| Some(&row.command) == menu.navigation.highlighted())
            && let Some(geometry) = ws
                .last_layout(stamp.surface)
                .and_then(|layout| menu.geometry(anchor, &rows, layout.bounds, ws.direction))
        {
            menu.navigation.scroll_to(
                geometry.reveal(index, menu.navigation.scroll_offset()),
                geometry.max_scroll,
            );
            menu.navigation.take_just_opened();
        }
        workspace.update(cx, |ws, cx| {
            ws.menu = Some(menu);
            cx.notify();
        });
        true
    }
}

impl Painter<'_> {
    pub(super) fn popup(&mut self, mut menu: Menu, plane: LogicalRect) {
        let Some(anchor) = menu.anchor(&self.frame) else {
            return;
        };
        let rows = menu.rows(self.workspace.read(self.cx), self.cx);
        let Some(geometry) = menu.geometry(anchor, &rows, plane, self.direction) else {
            return;
        };
        let mut scroll = menu
            .navigation
            .scroll_offset()
            .clamp(0.0, geometry.max_scroll);
        if menu.navigation.take_just_opened() && matches!(menu.kind, MenuKind::Tabs(_)) {
            if let Some(index) = rows.iter().position(|row| row.selected) {
                scroll = geometry.reveal(index, scroll);
            }
            self.workspace.update(self.cx, |ws, _| {
                if let Some(current) = ws.menu.as_mut().filter(|m| m.focus == menu.focus) {
                    current.navigation.scroll_to(scroll, geometry.max_scroll);
                    current.navigation.take_just_opened();
                }
            });
        }
        let bounds = geometry.bounds;
        self.hitbox(bounds, HitboxBehavior::BlockMouse);
        self.painting.popup = Some((
            bounds_at(bounds, self.frame.bounds.origin),
            geometry.max_scroll,
        ));
        self.draw(
            div()
                .id(self.chrome_id("menu-focus"))
                .track_focus(&menu.focus)
                .size_full()
                .child(self.skin.render_popup(&self.style))
                .into_any_element(),
            bounds,
            plane,
        );
        let style = self.style.clone();
        let theme = &style.theme.popups;
        let hover = theme.item_hover_bg;
        let inner = geometry.inner;
        for (index, (row, top)) in rows.into_iter().zip(geometry.tops).enumerate() {
            let y = inner.y() + top - scroll;
            if row.section_start
                && let Ok(rect) = LogicalRect::new(
                    inner.x() + 5.0,
                    y - 5.0,
                    (inner.width() - 10.0).max(0.0),
                    1.0,
                )
                && let Some(clip) = rect.intersect(inner)
            {
                self.draw(
                    div().size_full().bg(theme.separator).into_any_element(),
                    rect,
                    clip,
                );
            }
            let Some((rect, clip)) = LogicalRect::new(inner.x(), y, inner.width(), ROW_HEIGHT)
                .ok()
                .and_then(|rect| rect.intersect(inner).map(|clip| (rect, clip)))
            else {
                continue;
            };
            let group: SharedString = match &row.command {
                Command::Dock(Action::Dock(DockAction::SelectTab(node, key))) => {
                    format!("menu-{node:?}-{key:?}").into()
                }
                _ => format!("menu-{}-{index}", menu.kind.id()).into(),
            };
            let color = if row.enabled {
                theme.item_ink
            } else {
                theme.item_disabled_ink
            };
            let rtl = self.direction == LayoutDirection::Rtl;
            let show_close = row.close.is_some() && inner.width() >= MIN_LABEL + CLOSE_SPACE;
            let show_pin = row.pinned && !show_close && inner.width() >= MIN_LABEL + CLOSE_SPACE;
            if show_close
                && let Command::Dock(Action::Dock(DockAction::SelectTab(node, key))) = row.command
            {
                let left = if rtl {
                    inner.x()
                } else {
                    inner.x() + inner.width() - CLOSE_SPACE
                };
                if let Ok(bounds) = LogicalRect::new(
                    left + CLOSE_MARGIN,
                    y + CLOSE_MARGIN,
                    CLOSE_WIDTH,
                    CLOSE_WIDTH,
                ) && let Some(bounds) = bounds.intersect(clip)
                {
                    self.tab_target(node, super::TabPressPart::PopupClose(key), bounds);
                }
            }
            let label_space = inner.width()
                - if show_close || show_pin {
                    CLOSE_SPACE
                } else {
                    0.0
                };
            let padded = label_space >= MIN_LABEL + 2.0 * ROW_PADDING;
            let show_icon = label_space >= MIN_LABEL + 3.0 * ROW_PADDING + ICON_WIDTH;
            let padding = px(ROW_PADDING as f32);
            let content = div()
                .size_full()
                .flex()
                .items_center()
                .when(padded, |el| el.px(padding).gap(padding))
                .when(rtl, Styled::flex_row_reverse)
                .text_color(color)
                .text_size(px(12.0))
                .when(show_icon, |el| {
                    el.child(
                        div()
                            .w(px(ICON_WIDTH as f32))
                            .flex_none()
                            .children(row.icon.map(|icon| icon.render(color))),
                    )
                })
                .child(div().min_w_0().truncate().child(row.label));
            let focused = menu.navigation.highlighted() == Some(&row.command);
            let invoke = |close| {
                let workspace = self.workspace.clone();
                let menu = menu.clone();
                let command = row.command.clone();
                move |window: &mut Window, cx: &mut App| {
                    menu.invoke(&workspace, &command, close, window, cx);
                }
            };
            let main = self.click_button(
                group.clone(),
                None,
                content.into_any_element(),
                row.enabled,
                invoke(false),
            );
            let close = show_close.then(|| {
                let pressed = matches!(row.command,
                    Command::Dock(Action::Dock(DockAction::SelectTab(node, key)))
                        if self.tab_pressed(node, super::TabPressPart::PopupClose(key)));
                let close = self.click_button(
                    format!("{group}-close"),
                    None,
                    self.skin.render_control(DockIcon::Close, true, &style),
                    true,
                    invoke(true),
                );
                div()
                    .m(px(CLOSE_MARGIN as f32))
                    .w(px(CLOSE_WIDTH as f32))
                    .h(px(CLOSE_WIDTH as f32))
                    .flex_none()
                    .opacity(if pressed { 1.0 } else { 0.0 })
                    .when(pressed, |el| {
                        el.bg(style.theme.surfaces.focus_ring.opacity(0.28))
                    })
                    .group_hover(group.clone(), |style| style.opacity(1.0))
                    .child(close)
            });
            let pin = show_pin.then(|| {
                div()
                    .debug_selector(|| "dock-pinned-tab-row-badge".into())
                    .m(px(CLOSE_MARGIN as f32))
                    .w(px(CLOSE_WIDTH as f32))
                    .h(px(CLOSE_WIDTH as f32))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(DockIcon::Pin.render(style.theme.tabs.close_ink))
            });
            let row = div()
                .group(group)
                .when(row.selected, |el| {
                    el.debug_selector(|| "dock-selected-tab-row".into())
                })
                .size_full()
                .flex()
                .items_center()
                .rounded(px(crate::ResolvedMetrics::inner_radius(
                    style.metrics.popup_radius,
                    INSET as f32,
                    rect,
                )))
                .when(rtl, Styled::flex_row_reverse)
                .when(focused, |el| el.bg(hover))
                .when(row.enabled, |el| el.hover(move |style| style.bg(hover)))
                .child(div().flex_1().min_w_0().h_full().child(main))
                .children(close)
                .children(pin);
            self.draw(row.into_any_element(), rect, clip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::{ClosePolicy, DockLayout, DockNode, DockPolicy, ItemPolicyRule};
    use gpui::{AppContext as _, TestAppContext, size};

    #[gpui::test]
    fn menu_policy_disables_close_scope_while_primary_close_is_pending(cx: &mut TestAppContext) {
        let a = ItemId::const_new::<1>();
        let b = ItemId::const_new::<2>();
        let mut policy = DockPolicy::default();
        policy.item_rules.insert(
            a,
            ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
        );
        let layout = DockLayout::single(DockNode::central_tabs([a, b]));
        let core = Dockspace::from_layout(layout, policy).unwrap();
        let ws = cx.new(|cx| DockWorkspace::new(core, cx));
        let window = cx.open_window(size(px(800.0), px(600.0)), |_, cx| {
            crate::DockSurfaceView::new(ws.clone(), cx)
        });

        window
            .update(cx, |_, window, cx| {
                assert!(ws.read(cx).can_close_scope(CloseScope::Item(b), cx));
                assert!(
                    GpuiMenuPolicy {
                        ws: ws.read(cx),
                        cx
                    }
                    .can_close_scope(ws.read(cx).dockspace(), CloseScope::Item(b))
                );

                assert!(!ws.update(cx, |ws, cx| ws.request_primary_window_close(window, cx)));
                assert!(
                    !GpuiMenuPolicy {
                        ws: ws.read(cx),
                        cx
                    }
                    .can_close_scope(ws.read(cx).dockspace(), CloseScope::Item(b)),
                    "menu close actions must be disabled while primary close is pending"
                );
            })
            .unwrap();
    }
}
