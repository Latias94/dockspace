use dockspace::TabSelection;
use dockspace::{
    CloseScope, DragSource, DropZone, FloatingId, LayoutDirection, LogicalPoint, LogicalRect,
    NodeId, TabKey,
};
use dockspace_chrome::{
    PopupHorizontalAlign, PopupPlacementRequest, reveal_scroll_offset, solve_popup_placement,
};
use dockspace_host::actions::DockAction;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, Entity, FocusHandle, HitboxBehavior, InteractiveElement as _, IntoElement as _,
    Keystroke, Modifiers, ParentElement as _, SharedString, Styled, Window, div, px,
};

use super::{
    Action, FrameGeometry, Painter, bounds_at, floating_controls, floating_panel, tab_title,
};
use crate::multiview_bridge::{Stamp, WindowSession};
use crate::{DockIcon, DockWorkspace, PanelMenuItem};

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
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
}

impl Menu {
    pub(super) fn open(
        session: WindowSession,
        kind: MenuKind,
        anchor: LogicalRect,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let previous_focus = window.focused(cx);
        let focus = cx.focus_handle().tab_stop(false);
        focus.focus(window, cx);
        Self {
            session,
            kind,
            anchor,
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
        let node = match self.kind {
            MenuKind::Tabs(node) | MenuKind::Context(node, _) | MenuKind::Actions(node, _) => node,
            MenuKind::Floating(id) | MenuKind::FloatingGrip(id) => {
                let Some(floating) = ws
                    .last_layout(surface)
                    .and_then(|layout| layout.contained.iter().find(|floating| floating.id == id))
                else {
                    return Vec::new();
                };
                let [dock_back, pop_out, close] =
                    floating_controls(ws, surface, floating, ws.labels(), cx);
                let mut rows = vec![Row::from_control(dock_back), Row::from_control(pop_out)];
                if let Some((_, key)) = floating_panel(floating) {
                    rows.extend(panel_rows(ws, key, cx));
                }
                rows.push(Row::from_control(close).section_start());
                return rows;
            }
        };
        let members = ws.core.tabs_members(node);
        if ws
            .core
            .node_location(node)
            .is_none_or(|(owner, _)| owner != surface)
        {
            return Vec::new();
        }
        let key = match self.kind {
            MenuKind::Tabs(_) => {
                return members
                    .into_iter()
                    .flatten()
                    .filter(|member| member.visible)
                    .map(|member| {
                        let scope = member.key.close_scope();
                        Row {
                            label: tab_title(ws, &member, ws.labels(), cx),
                            icon: member.selected.then_some(DockIcon::Check),
                            enabled: true,
                            command: Command::Dock(Action::Dock(DockAction::SelectTab(
                                node, member.key,
                            ))),
                            custom: None,
                            close: ws.can_close_scope(scope, cx).then_some(scope),
                            section_start: false,
                            selected: member.selected,
                        }
                    })
                    .collect();
            }
            MenuKind::Context(_, key) | MenuKind::Actions(_, key) => key,
            MenuKind::Floating(_) | MenuKind::FloatingGrip(_) => unreachable!(),
        };
        let location = key.item().and_then(|item| ws.core.item_location(item));
        let source = if let Some(members) = &members {
            if !members.iter().any(|member| {
                member.key == key
                    && member.visible
                    && (!matches!(self.kind, MenuKind::Actions(..)) || member.selected)
            }) {
                return Vec::new();
            }
            DragSource::Tab { tabs: node, key }
        } else if matches!(self.kind, MenuKind::Actions(..))
            && location.is_some_and(|location| {
                location.surface == surface
                    && location.node == node
                    && location.active
                    && location.floating.is_some()
                    && location.tab_index.is_none()
            })
        {
            DragSource::Pane(node)
        } else {
            return Vec::new();
        };
        let can_float = ws.require_floatable(source, cx).is_ok();
        let capabilities = ws.core.tab_capabilities(node, key);
        let can_split = capabilities.is_some_and(|c| c.can_split);
        let restore = ws.core.can_unzoom(surface);
        let layer = ws
            .last_layout(surface)
            .and_then(|layout| layout.layer_for_node(node));
        let float = location
            .and_then(|location| location.floating)
            .or_else(|| layer?.floating.map(|floating| floating.id));
        let labels = ws.labels();
        let right = if ws.direction == LayoutDirection::Rtl {
            DropZone::Left
        } else {
            DropZone::Right
        };
        let mut rows = Vec::new();
        if let Some(dock) = layer.and_then(|layer| layer.edge_dock)
            && ws.core.can_change_edge_dock_mode(surface, dock.side)
            && let Some(control) = super::drawer_mode_control(ws, surface, dock)
        {
            rows.push(Row::from_control(control));
        }
        if members.is_some() {
            rows.extend([Row::command(
                &labels.split_right,
                DockIcon::SplitRight,
                can_split,
                Action::Dock(DockAction::Split(node, key, right)),
            )]);
        }
        rows.extend([
            Row::command(
                &labels.split_down,
                DockIcon::SplitDown,
                can_split,
                Action::Dock(DockAction::Split(node, key, DropZone::Bottom)),
            ),
            if restore {
                Row::command(
                    &labels.unzoom,
                    DockIcon::Minimize,
                    true,
                    Action::Dock(DockAction::Unzoom(surface)),
                )
            } else {
                Row::command(
                    &labels.zoom,
                    DockIcon::Maximize,
                    ws.can_zoom(surface, node, cx),
                    Action::ToggleZoom(node),
                )
            },
            Row::command(
                &labels.float,
                DockIcon::Float,
                can_float
                    && capabilities
                        .map_or_else(|| ws.core.can_float(source).is_ok(), |c| c.can_float),
                Action::Dock(DockAction::Float(source)),
            )
            .section_start(),
            Row::command(
                &labels.pop_out,
                DockIcon::PopOut,
                can_float
                    && capabilities
                        .map_or_else(|| ws.core.can_pop_out(source).is_ok(), |c| c.can_pop_out),
                Action::Dock(DockAction::PopOut(source)),
            ),
        ]);
        if float.is_some() || ws.is_pop_out(surface) {
            let allowed = if let Some(floating) = float {
                ws.core.can_dock_floating_back(surface, floating).is_ok()
            } else {
                ws.can_dock_surface_back(surface)
            };
            rows.push(Row::command(
                &labels.dock_back,
                DockIcon::DockBack,
                allowed,
                Action::Dock(float.map_or(DockAction::DockPopOutBack(surface), |id| {
                    DockAction::DockFloatingBack(surface, id)
                })),
            ));
        }
        rows.extend(panel_rows(ws, key, cx));
        let can_close = |key: TabKey| ws.can_close_scope(key.close_scope(), cx);
        rows.push(
            Row::command(
                &labels.close,
                DockIcon::Close,
                can_close(key),
                Action::Dock(DockAction::Close(key.close_scope())),
            )
            .section_start(),
        );
        if let Some(members) = members {
            rows.extend([
                Row::command(
                    &labels.close_other_tabs,
                    DockIcon::Close,
                    ws.any_closable_tab(node, TabSelection::Others(key), cx),
                    Action::Dock(DockAction::CloseTabs(node, TabSelection::Others(key))),
                ),
                Row::command(
                    &labels.close_tabs_to_right,
                    DockIcon::Close,
                    ws.any_closable_tab(node, TabSelection::RightOf(key), cx),
                    Action::Dock(DockAction::CloseTabs(node, TabSelection::RightOf(key))),
                ),
                Row::command(
                    &labels.close_all_tabs,
                    DockIcon::Close,
                    members.iter().any(|tab| tab.visible && can_close(tab.key)),
                    Action::Dock(DockAction::CloseTabs(node, TabSelection::All)),
                ),
            ]);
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

fn panel_rows(ws: &DockWorkspace, key: TabKey, cx: &App) -> Vec<Row> {
    let Some(panel) = key.item().and_then(|item| ws.panel(item)) else {
        return Vec::new();
    };
    let mut counts = std::collections::BTreeMap::new();
    panel
        .context_menu_actions(cx)
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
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
                section_start: index == 0,
                selected: false,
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
}

impl Row {
    fn from_control((icon, label, enabled, action): super::Control) -> Self {
        Self::command(&label, icon, enabled, action)
    }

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
        }
    }

    const fn section_start(mut self) -> Self {
        self.section_start = true;
        self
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
                .id("dock-menu-focus")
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
            let label_space = inner.width() - if show_close { CLOSE_SPACE } else { 0.0 };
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
                    format!("{group}-close").into(),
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
                .children(close);
            self.draw(row.into_any_element(), rect, clip);
        }
    }
}
