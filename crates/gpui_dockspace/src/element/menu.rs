use dockspace::{
    CloseScope, DragSource, DropZone, LayoutDirection, LogicalPoint, LogicalRect, NodeId, TabKey,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, HitboxBehavior, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, Styled, Window, div, px,
};

use super::{Action, Painter, bounds_at, tab_title};
use crate::multiview_bridge::Stamp;
use crate::workspace::tab_scope;
use crate::{DockIcon, DockWorkspace};

const ROW_HEIGHT: f64 = 28.0;
const RULE_HEIGHT: f64 = 9.0;
const INSET: f64 = 5.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MenuKind {
    Tabs(NodeId),
    Context(NodeId, TabKey),
    Actions(NodeId, TabKey),
}

impl MenuKind {
    const fn node(self) -> NodeId {
        match self {
            Self::Tabs(node) | Self::Context(node, _) | Self::Actions(node, _) => node,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Menu {
    pub(crate) stamp: Stamp,
    pub(super) scroll: f64,
    kind: MenuKind,
    anchor: LogicalRect,
    focused: Option<usize>,
}

impl Menu {
    pub(super) const fn new(stamp: Stamp, kind: MenuKind, anchor: LogicalRect) -> Self {
        Self {
            stamp,
            kind,
            anchor,
            scroll: 0.0,
            focused: None,
        }
    }

    pub(super) fn matches(self, stamp: Stamp, kind: MenuKind, anchor: LogicalRect) -> bool {
        self.stamp == stamp && self.kind == kind && self.anchor == anchor
    }

    pub(super) fn on_trigger(self, at: LogicalPoint) -> bool {
        !matches!(self.kind, MenuKind::Context(..)) && self.anchor.contains(at)
    }

    fn rows(self, ws: &DockWorkspace, cx: &App) -> Vec<Row> {
        let node = self.kind.node();
        let Some(members) = ws.core.tabs_members(node) else {
            return Vec::new();
        };
        let key = match self.kind {
            MenuKind::Tabs(_) => {
                return members
                    .iter()
                    .filter(|member| member.visible)
                    .map(|member| {
                        let scope = tab_scope(member.key);
                        Row {
                            label: tab_title(ws, member, &ws.labels, cx),
                            icon: member.selected.then_some(DockIcon::Check),
                            enabled: true,
                            action: Action::Select(node, member.key),
                            close: ws.can_close_scope(scope, cx).then_some(scope),
                            section_start: false,
                            selected: member.selected,
                        }
                    })
                    .collect();
            }
            MenuKind::Context(_, key) | MenuKind::Actions(_, key) => key,
        };
        if !members
            .iter()
            .any(|member| member.key == key && member.visible)
        {
            return Vec::new();
        }
        let surface = self.stamp.surface;
        let source = DragSource::Tab { tabs: node, key };
        let can_float = ws.require_floatable(source, cx).is_ok();
        let can_split = ws.core.can_split_tab(node, key).is_ok();
        let restore = ws.core.can_unzoom(surface);
        let float = ws.frame(self.stamp).and_then(|frame| {
            frame
                .tabs
                .iter()
                .find(|bar| bar.node == node)
                .and_then(|bar| bar.floating)
        });
        let labels = &ws.labels;
        let right = if ws.direction == LayoutDirection::Rtl {
            DropZone::Left
        } else {
            DropZone::Right
        };
        let mut rows = vec![
            Row::command(
                &labels.split_right,
                DockIcon::SplitRight,
                can_split,
                Action::Split(node, key, right),
            ),
            Row::command(
                &labels.split_down,
                DockIcon::SplitDown,
                can_split,
                Action::Split(node, key, DropZone::Bottom),
            ),
            if restore {
                Row::command(&labels.unzoom, DockIcon::Minimize, true, Action::Unzoom)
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
                can_float && ws.core.can_float(source).is_ok(),
                Action::Float(source),
            )
            .section_start(),
            Row::command(
                &labels.pop_out,
                DockIcon::PopOut,
                can_float && ws.core.can_pop_out(source).is_ok(),
                Action::PopOut(source),
            ),
        ];
        if float.is_some() || ws.is_pop_out(surface) {
            let allowed =
                float.is_none() || (ws.core.policy().allow_docking && !ws.core.policy().locked);
            rows.push(Row::command(
                &labels.dock_back,
                DockIcon::DockBack,
                allowed,
                Action::DockBack(float),
            ));
        }
        if let Some(panel) = key.item().and_then(|item| ws.panel(item)) {
            rows.extend(panel.context_menu_actions(cx).into_iter().enumerate().map(
                |(index, item)| Row {
                    label: item.label.clone(),
                    icon: item.icon,
                    enabled: true,
                    action: Action::Custom(item),
                    close: None,
                    section_start: index == 0,
                    selected: false,
                },
            ));
        }
        let can_close = |key| ws.can_close_scope(tab_scope(key), cx);
        rows.extend([
            Row::command(
                &labels.close,
                DockIcon::Close,
                can_close(key),
                Action::Close(tab_scope(key)),
            )
            .section_start(),
            Row::command(
                &labels.close_other_tabs,
                DockIcon::Close,
                ws.batch_members(node, key, false)
                    .into_iter()
                    .any(can_close),
                Action::CloseOthers(node, key),
            ),
            Row::command(
                &labels.close_tabs_to_right,
                DockIcon::Close,
                ws.batch_members(node, key, true).into_iter().any(can_close),
                Action::CloseRight(node, key),
            ),
            Row::command(
                &labels.close_all_tabs,
                DockIcon::Close,
                members.iter().any(|tab| can_close(tab.key)),
                Action::CloseAll(node),
            ),
        ]);
        rows
    }

    fn geometry(
        self,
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
        let width = plane.width().min(232.0);
        let limit = if matches!(self.kind, MenuKind::Tabs(_)) {
            268.0
        } else {
            408.0
        };
        let height = (content_height + INSET * 2.0)
            .min(plane.height())
            .min(limit);
        if width <= INSET * 2.0 || height <= INSET * 2.0 || rows.is_empty() {
            return None;
        }
        let x = if direction == LayoutDirection::Ltr {
            self.anchor.x()
        } else {
            self.anchor.max().x() - width
        };
        let x = x.clamp(plane.x(), plane.max().x() - width);
        let below = self.anchor.max().y() + 2.0;
        let above = self.anchor.y() - height - 2.0;
        let y = if below + height > plane.max().y() && above >= plane.y() {
            above
        } else {
            below
        };
        let y = y.clamp(plane.y(), plane.max().y() - height);
        let bounds = LogicalRect::new(x, y, width, height).ok()?;
        let inner = LogicalRect::new(
            x + INSET,
            y + INSET,
            width - INSET * 2.0,
            height - INSET * 2.0,
        )
        .ok()?;
        let max_scroll = (content_height - inner.height()).max(0.0);
        Some(PopupGeometry {
            bounds,
            inner,
            tops,
            max_scroll,
        })
    }
}

struct PopupGeometry {
    bounds: LogicalRect,
    inner: LogicalRect,
    tops: Vec<f64>,
    max_scroll: f64,
}

struct Row {
    label: SharedString,
    icon: Option<DockIcon>,
    action: Action,
    enabled: bool,
    close: Option<CloseScope>,
    section_start: bool,
    selected: bool,
}

impl Row {
    fn command(label: &SharedString, icon: DockIcon, enabled: bool, action: Action) -> Self {
        Self {
            label: label.clone(),
            icon: Some(icon),
            action,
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
}

impl DockWorkspace {
    pub(crate) fn handle_menu_key(
        &mut self,
        stamp: Stamp,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mut menu) = self.menu.filter(|menu| menu.stamp == stamp) else {
            return false;
        };
        if key == "escape" {
            self.menu = None;
            cx.notify();
            return true;
        }
        if !matches!(key, "up" | "down" | "enter") {
            return false;
        }
        let rows = menu.rows(self, cx);
        let selected = rows.iter().position(|row| row.selected);
        let current = menu
            .focused
            .filter(|&index| rows.get(index).is_some_and(|row| row.enabled))
            .or(selected);
        if key == "enter" {
            if let Some(index) = current {
                rows[index].action.run(stamp, self, window, cx);
            }
            return true;
        }
        if rows.is_empty() {
            return true;
        }
        let last = rows.len() - 1;
        menu.focused = if key == "up" {
            let start = current.map_or(last, |idx| idx.checked_sub(1).unwrap_or(last));
            (0..rows.len())
                .map(|step| (rows.len() + start - step) % rows.len())
                .find(|&idx| rows[idx].enabled)
        } else {
            let start = current.map_or(0, |idx| idx + 1);
            (0..rows.len())
                .map(|step| (start + step) % rows.len())
                .find(|&idx| rows[idx].enabled)
        };
        if let Some(index) = menu.focused
            && let Some(geometry) = self
                .last_layout(stamp.surface)
                .and_then(|layout| menu.geometry(&rows, layout.bounds, self.direction))
        {
            let top = geometry.tops[index];
            menu.scroll = menu
                .scroll
                .min(top)
                .max(top + ROW_HEIGHT - geometry.inner.height())
                .clamp(0.0, geometry.max_scroll);
        }
        self.menu = Some(menu);
        cx.notify();
        true
    }
}

impl Painter<'_> {
    pub(super) fn popup(&mut self, menu: Menu, plane: LogicalRect) {
        let rows = menu.rows(self.workspace.read(self.cx), self.cx);
        let Some(geometry) = menu.geometry(&rows, plane, self.direction) else {
            return;
        };
        let bounds = geometry.bounds;
        self.hitbox(bounds, HitboxBehavior::BlockMouse);
        self.painting.popup = Some((
            bounds_at(bounds, self.frame.bounds.origin),
            geometry.max_scroll,
        ));
        self.draw(self.skin.render_popup(self.theme), bounds, plane);
        let theme = self.theme;
        let inner = geometry.inner;
        for (index, (row, top)) in rows.into_iter().zip(geometry.tops).enumerate() {
            let y = inner.y() + top - menu.scroll.clamp(0.0, geometry.max_scroll);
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
                    div().size_full().bg(theme.border).into_any_element(),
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
            let group: SharedString = format!("menu-{}-{index}", menu.kind.node().get()).into();
            let color = if row.enabled {
                theme.text
            } else {
                theme.muted.opacity(0.6)
            };
            let icon_color = if row.selected {
                theme.accent
            } else if row.enabled {
                theme.muted
            } else {
                color
            };
            let rtl = self.direction == LayoutDirection::Rtl;
            let content = div()
                .size_full()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .when(rtl, Styled::flex_row_reverse)
                .text_color(color)
                .text_size(px(12.0))
                .child(
                    div()
                        .w(px(16.0))
                        .flex_none()
                        .children(row.icon.map(|icon| icon.render(icon_color))),
                )
                .child(div().min_w_0().truncate().child(row.label));
            let main = self.button(
                group.clone(),
                None,
                content.into_any_element(),
                row.enabled,
                row.action,
            );
            let close = row.close.map(|scope| {
                let close = self.button(
                    format!("{group}-close").into(),
                    None,
                    self.skin.render_control(DockIcon::Close, true, theme),
                    true,
                    Action::Close(scope),
                );
                div()
                    .m(px(3.0))
                    .w(px(22.0))
                    .h(px(22.0))
                    .flex_none()
                    .opacity(0.0)
                    .group_hover(group.clone(), |style| style.opacity(1.0))
                    .child(close)
            });
            let row = div()
                .group(group)
                .size_full()
                .flex()
                .items_center()
                .rounded_sm()
                .when(rtl, Styled::flex_row_reverse)
                .when(row.selected, |el| el.bg(theme.accent.opacity(0.08)))
                .when(menu.focused == Some(index), |el| el.bg(theme.hover))
                .when(row.enabled, |el| {
                    el.hover(move |style| style.bg(theme.hover))
                })
                .child(div().flex_1().min_w_0().h_full().child(main))
                .children(close);
            self.draw(row.into_any_element(), rect, clip);
        }
    }
}
