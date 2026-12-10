use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use dockspace::{
    ActiveResizeTarget, CloseScope, DockSide, DragSource, FloatingId, ItemId, LayoutDirection,
    LogicalPoint, LogicalRect, NodeId, SolvedEdgeDock, SolvedFloating, SolvedTabs, SolvedTree,
    SurfaceId, SurfaceLayout, TabDropSlot, TabKey, TabMemberInfo, ZoomTarget,
};
use dockspace_chrome::{SolvedPopupMenu, SolvedTabStrip, TabStripHit};
use gpui::{
    AnyElement, App, AppContext as _, AvailableSpace, Bounds, ContentMask, Context, CursorStyle,
    DispatchPhase, Element, ElementId, Entity, FocusHandle, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, InteractiveElement as _, IntoElement, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point,
    Render, SharedString, StatefulInteractiveElement as _, Style, Styled as _, TextRun, Window,
    div, point, px, size,
};

use crate::multiview_bridge::Stamp;
use crate::skin::edge_arrow;
use crate::workspace::{ResizeControl, tab_scope};
use crate::{DockChromeSkin, DockHint, DockSkinLabels, DockTheme, DockWorkspace, TabChrome};

pub(crate) fn bounds_at(rect: LogicalRect, origin: Point<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        origin + point(px(rect.x() as f32), px(rect.y() as f32)),
        size(px(rect.width() as f32), px(rect.height() as f32)),
    )
}

pub(crate) fn local_point(at: Point<Pixels>, origin: Point<Pixels>) -> Option<LogicalPoint> {
    LogicalPoint::new(f64::from(at.x - origin.x), f64::from(at.y - origin.y)).ok()
}

#[derive(Clone)]
struct DropPlane {
    hitbox: Hitbox,
    floating: Option<FloatingId>,
}

pub(crate) struct TabBar {
    node: NodeId,
    floating: Option<FloatingId>,
    hitbox: Hitbox,
    pub(crate) strip: SolvedTabStrip,
}

pub(crate) struct FrameGeometry {
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) scale: f32,
    pub(crate) mounted: BTreeSet<ItemId>,
    pub(crate) focus: FocusHandle,
    pub(crate) tabs: Vec<TabBar>,
    surface: SurfaceId,
    planes: Vec<DropPlane>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DropHit {
    pub(crate) tab: Option<TabDropSlot>,
}

impl FrameGeometry {
    pub(crate) fn drop_at(&self, at: Point<Pixels>, window: &Window) -> Option<DropHit> {
        let plane = self.planes.iter().rev().find(|plane| {
            plane.hitbox.bounds.contains(&at) && plane.hitbox.content_mask.bounds.contains(&at)
        })?;
        if !plane.hitbox.is_hovered_at(at, window) {
            return None;
        }
        let local = local_point(at, self.bounds.origin)?;
        let bar = self.tabs.iter().rev().find(|bar| {
            bar.floating == plane.floating
                && bar.strip.viewport.contains(local)
                && bar.hitbox.is_hovered_at(at, window)
        });
        Some(DropHit {
            tab: bar.map(|bar| {
                let hovered_tab = match bar.strip.hit_test(local) {
                    Some(TabStripHit::TabBody(key))
                        if bar
                            .strip
                            .tabs
                            .iter()
                            .any(|tab| tab.key == key && !tab.selected) =>
                    {
                        Some(key)
                    }
                    _ => None,
                };
                TabDropSlot {
                    surface: self.surface,
                    tabs_node: bar.node,
                    index: bar.strip.drop_index_at(local),
                    hovered_tab,
                }
            }),
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Menu {
    pub(crate) stamp: Stamp,
    kind: MenuKind,
    anchor: LogicalRect,
    scroll: f64,
}

#[derive(Clone, Copy)]
enum MenuKind {
    Tabs(NodeId),
    Context(NodeId, TabKey),
}

#[derive(Clone)]
enum Action {
    Select(NodeId, TabKey),
    Close(CloseScope),
    CloseOthers(NodeId, TabKey),
    CloseRight(NodeId, TabKey),
    Float(DragSource),
    PopOut(DragSource),
    DockBack(Option<FloatingId>),
    Zoom(NodeId),
    Unzoom,
    Drawer(DockSide),
    Menu(MenuKind, LogicalRect),
    Scroll(NodeId, f64),
}

impl Action {
    fn run(
        &self,
        stamp: Stamp,
        ws: &mut DockWorkspace,
        window: &mut Window,
        cx: &mut Context<DockWorkspace>,
    ) {
        if ws.window_stamp(window) != Some(stamp) {
            return;
        }
        if !matches!(self, Self::Menu(..)) {
            ws.menu = None;
        }
        match *self {
            Self::Select(node, key) => {
                let _ = ws.select_tab(node, key, cx);
            }
            Self::Close(scope) => {
                let _ = ws.request_close(scope, window, cx);
            }
            Self::CloseOthers(node, key) => {
                ws.close_other_tabs(node, key, window, cx);
            }
            Self::CloseRight(node, key) => {
                ws.close_tabs_to_right(node, key, window, cx);
            }
            Self::Float(source) => {
                if let Some(rect) = ws.float_bounds(stamp.surface, window.mouse_position()) {
                    let _ = ws.float_source(source, stamp.surface, rect, cx);
                }
            }
            Self::PopOut(source) => {
                let _ = ws.pop_out(source, window, cx);
            }
            Self::DockBack(Some(floating)) => {
                let _ = ws.dock_floating_back(stamp.surface, floating, cx);
            }
            Self::DockBack(None) => {
                let _ = ws.dock_surface_back_to_primary(stamp.surface, cx);
            }
            Self::Zoom(node) => {
                if ws.can_zoom(stamp.surface, node, cx) {
                    let _ = ws.edit(cx, |core| core.zoom(stamp.surface, ZoomTarget::Node(node)));
                }
            }
            Self::Unzoom => {
                let _ = ws.edit(cx, |core| core.unzoom(stamp.surface));
            }
            Self::Drawer(side) => ws.move_over_drawer(stamp.surface, side, cx),
            Self::Scroll(node, offset) => ws.note_scroll(node, offset, cx),
            Self::Menu(kind, anchor) => {
                ws.menu = Some(Menu {
                    stamp,
                    kind,
                    anchor,
                    scroll: 0.0,
                });
                cx.notify();
            }
        }
        cx.notify();
    }
}

pub(crate) struct DockspaceElement {
    workspace: Entity<DockWorkspace>,
    stamp: Stamp,
    focus: FocusHandle,
}

impl DockspaceElement {
    pub(crate) const fn new(
        workspace: Entity<DockWorkspace>,
        stamp: Stamp,
        focus: FocusHandle,
    ) -> Self {
        Self {
            workspace,
            stamp,
            focus,
        }
    }
}

struct Mounted {
    element: AnyElement,
    clip: Bounds<Pixels>,
}

#[derive(Default)]
pub(crate) struct Painting {
    children: Vec<Mounted>,
    resize: Vec<(ResizeControl, Hitbox)>,
    floats: Vec<(FloatingId, Hitbox)>,
    popup: Option<(Bounds<Pixels>, f64)>,
    valid: bool,
    animation: bool,
}

struct Painter<'a> {
    window: &'a mut Window,
    cx: &'a mut App,
    workspace: &'a Entity<DockWorkspace>,
    stamp: Stamp,
    painting: Painting,
    frame: FrameGeometry,
    skin: Rc<dyn DockChromeSkin>,
    theme: DockTheme,
    labels: DockSkinLabels,
    direction: LayoutDirection,
}

impl Painter<'_> {
    fn draw(&mut self, element: AnyElement, rect: LogicalRect, clip: LogicalRect) {
        let bounds = bounds_at(rect, self.frame.bounds.origin);
        let clip = bounds_at(clip, self.frame.bounds.origin);
        if clip.size.width <= px(0.0) || clip.size.height <= px(0.0) {
            return;
        }
        let mut element = element;
        self.window
            .with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                element.prepaint_as_root(
                    bounds.origin,
                    size(
                        AvailableSpace::Definite(bounds.size.width),
                        AvailableSpace::Definite(bounds.size.height),
                    ),
                    window,
                    self.cx,
                );
            });
        self.painting.children.push(Mounted { element, clip });
    }

    fn hitbox(&mut self, rect: LogicalRect, behavior: HitboxBehavior) -> Hitbox {
        self.window
            .insert_hitbox(bounds_at(rect, self.frame.bounds.origin), behavior)
    }

    fn drop_plane(
        &mut self,
        rect: LogicalRect,
        floating: Option<FloatingId>,
        behavior: HitboxBehavior,
    ) -> Hitbox {
        let hitbox = self.hitbox(rect, behavior);
        self.frame.planes.push(DropPlane {
            hitbox: hitbox.clone(),
            floating,
        });
        hitbox
    }

    fn resize_hit(&mut self, control: ResizeControl, rect: LogicalRect) {
        let hitbox = self.hitbox(rect, HitboxBehavior::Normal);
        self.painting.resize.push((control, hitbox));
    }

    fn compose(&mut self, layout: &SurfaceLayout) {
        let plane = layout.bounds;
        // Each layer's drop hitbox goes behind its own panes as well as layers drawn above it.
        self.drop_plane(plane, None, HitboxBehavior::Normal);
        self.draw(
            div().size_full().bg(self.theme.surface).into_any_element(),
            plane,
            plane,
        );
        if let Some(tree) = &layout.main {
            self.tree(tree, plane, None, None);
        } else {
            self.draw(
                self.skin
                    .render_hint(DockHint::EmptySurface, &self.labels, self.theme),
                layout.main_bounds,
                plane,
            );
        }
        for dock in &layout.edge_docks {
            self.drawer(dock);
        }
        let dragging = self.workspace.read(self.cx).core.active_drag_source();
        for floating in &layout.contained {
            let own_root = match dragging {
                Some(DragSource::Floating(id)) => id == floating.id,
                Some(DragSource::Root(root)) => root == floating.root,
                _ => false,
            };
            if !own_root {
                self.floating(floating, plane);
            }
        }
        if layout.zoomed.is_some()
            && !layout.all_tabs().any(|tabs| tabs.header_bounds.is_some())
            && let Ok(rect) = LogicalRect::new(
                (plane.width() - 82.0).max(0.0),
                4.0,
                plane.width().min(78.0),
                26.0,
            )
        {
            let label = self.labels.unzoom.clone();
            self.control(
                "surface-unzoom",
                rect,
                label.clone(),
                label,
                true,
                Action::Unzoom,
            );
        }
        self.overlays(layout);
        if let Some(menu) = self
            .workspace
            .read(self.cx)
            .menu
            .filter(|menu| menu.stamp == self.stamp)
        {
            self.popup(menu, layout.bounds);
        }
    }

    fn tree(
        &mut self,
        tree: &SolvedTree,
        clip: LogicalRect,
        floating: Option<FloatingId>,
        drawer: Option<&SolvedEdgeDock>,
    ) {
        for tabs in &tree.tabs {
            if tabs.is_central && tabs.selected.is_none() {
                self.draw(
                    self.skin
                        .render_hint(DockHint::EmptyCentral, &self.labels, self.theme),
                    tabs.content_bounds,
                    clip,
                );
            }
            self.tabs(tabs, clip, floating, drawer);
        }
        for pane in &tree.panes {
            let Some(clip) = pane.clip_bounds.intersect(clip) else {
                continue;
            };
            if clip.width() <= 0.0 || clip.height() <= 0.0 {
                continue;
            }
            let ws = self.workspace.read(self.cx);
            let element = if ws.windows.reserves_panel(pane.item) {
                self.skin
                    .render_hint(DockHint::DraggingOut, &self.labels, self.theme)
            } else if let Some(panel) = ws.panel(pane.item) {
                self.frame.mounted.insert(pane.item);
                panel.view().into_any_element()
            } else {
                self.skin
                    .render_hint(DockHint::MissingPanel(pane.item), &self.labels, self.theme)
            };
            self.draw(
                div()
                    .size_full()
                    .overflow_hidden()
                    .bg(self.theme.surface)
                    .child(element)
                    .into_any_element(),
                pane.layout_bounds,
                clip,
            );
        }
        for splitter in &tree.splitters {
            if splitter.operable
                && let Some(hit) = splitter.hit_bounds.intersect(clip)
            {
                self.resize_hit(ResizeControl::Splitter(splitter.id, splitter.axis), hit);
            }
            let active = self.workspace.read(self.cx).core.active_resize_target()
                == Some(ActiveResizeTarget::Splitter(splitter.id));
            self.draw(
                self.skin.render_divider(active, self.theme),
                splitter.draw_bounds,
                clip,
            );
        }
        for junction in &tree.junctions {
            if junction.operable
                && let Some(hit) = junction.hit_bounds.intersect(clip)
            {
                let cursor = match (junction.has_horizontal, junction.has_vertical) {
                    (true, true) => CursorStyle::ResizeUpLeftDownRight,
                    (true, false) => CursorStyle::ResizeLeftRight,
                    _ => CursorStyle::ResizeUpDown,
                };
                self.resize_hit(ResizeControl::Junction(junction.id.clone(), cursor), hit);
                let center = hit.center();
                let active = self.workspace.read(self.cx).core.active_resize_target()
                    == Some(ActiveResizeTarget::Junction(junction.id.clone()));
                if let Ok(marker) = LogicalRect::new(center.x() - 2.0, center.y() - 2.0, 4.0, 4.0) {
                    self.draw(self.skin.render_divider(active, self.theme), marker, clip);
                }
            }
        }
    }

    fn drawer(&mut self, dock: &SolvedEdgeDock) {
        self.drop_plane(dock.bounds, None, HitboxBehavior::BlockMouse);
        if let Some(tree) = &dock.tree {
            self.tree(tree, dock.bounds, None, Some(dock));
        }
        if let Some(strip) = dock.collapsed_strip_bounds {
            if dock.collapsible && !dock.auto_collapsed {
                let content = self.skin.render_edge_dock(dock, self.theme);
                self.button(
                    SharedString::from(format!("drawer-{:?}", dock.side)),
                    strip,
                    strip,
                    self.labels.open_drawer.clone(),
                    content,
                    true,
                    Action::Drawer(dock.side),
                );
            } else {
                self.draw(self.skin.render_edge_dock(dock, self.theme), strip, strip);
            }
        }
        if let Some(handle) = dock.resize_handle {
            self.resize_hit(ResizeControl::Drawer(dock.side), handle);
            self.draw(self.skin.render_edge_dock(dock, self.theme), handle, handle);
        }
    }

    fn floating(&mut self, floating: &SolvedFloating, plane: LogicalRect) {
        let clip = floating.clip_bounds;
        let hit = self.drop_plane(clip, Some(floating.id), HitboxBehavior::BlockMouse);
        self.painting.floats.push((floating.id, hit));
        self.draw(
            self.skin.render_floating_frame(floating, self.theme),
            floating.outer_bounds,
            plane,
        );
        let ws = self.workspace.read(self.cx);
        let source = DragSource::Floating(floating.id);
        let title = floating.title.as_ref().map_or_else(
            || ws.source_title(source, self.cx),
            |title| title.clone().into(),
        );
        let mut buttons = vec![
            (
                "‹",
                self.labels.dock_back.clone(),
                ws.core.policy().allow_docking && !ws.core.policy().locked,
                Action::DockBack(Some(floating.id)),
            ),
            (
                "↗",
                self.labels.pop_out.clone(),
                ws.core.can_pop_out(source).is_ok()
                    && ws.require_floatable(source, self.cx).is_ok(),
                Action::PopOut(source),
            ),
            (
                "×",
                self.labels.close.clone(),
                ws.can_close_scope(CloseScope::Root(floating.root), self.cx),
                Action::Close(CloseScope::Root(floating.root)),
            ),
        ];
        let title_rect = self.header_controls(
            floating.title_bounds,
            clip,
            &mut buttons,
            &format!("floating-{}", floating.id.get()),
        );
        if let Some(rect) = title_rect.intersect(clip) {
            self.resize_hit(ResizeControl::FloatingMove(floating.id), rect);
        }
        self.draw(
            self.skin.render_title_bar(title, self.theme),
            title_rect,
            clip,
        );
        self.tree(&floating.tree, clip, Some(floating.id), None);
        // Corners take priority over edges when their expanded hit regions overlap.
        for edge in floating
            .resize_edges
            .iter()
            .rev()
            .filter(|edge| edge.operable)
        {
            if let Some(rect) = edge.hit_bounds.intersect(clip) {
                self.resize_hit(ResizeControl::FloatingEdge(floating.id, edge.edge), rect);
            }
        }
    }
}

struct Tip {
    label: SharedString,
    theme: DockTheme,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(self.theme.chrome)
            .border_1()
            .border_color(self.theme.border)
            .text_color(self.theme.text)
            .text_size(px(12.0))
            .child(self.label.clone())
    }
}

type Control = (&'static str, SharedString, bool, Action);
type MenuRow = (SharedString, bool, Action);

impl Painter<'_> {
    fn tab_title(&self, member: &TabMemberInfo) -> SharedString {
        let title = if let Some(title) = &member.layout_title {
            title.clone().into()
        } else if let Some(item) = member.key.item() {
            self.workspace
                .read(self.cx)
                .panel(item)
                .map_or_else(|| self.labels.missing_panel.clone(), |p| p.title(self.cx))
        } else {
            self.labels.layout.clone()
        };
        if title.contains(['\r', '\n']) {
            title.replace(['\r', '\n'], " ").into()
        } else {
            title
        }
    }

    fn tabs(
        &mut self,
        tabs: &SolvedTabs,
        clip: LogicalRect,
        floating: Option<FloatingId>,
        drawer: Option<&SolvedEdgeDock>,
    ) {
        let Some(header) = tabs.header_bounds else {
            return;
        };
        let Some(header_clip) = header.intersect(clip) else {
            return;
        };
        self.draw(self.skin.render_tab_bar(self.theme), header, header_clip);
        let ws = self.workspace.read(self.cx);
        let mut buttons = Vec::new();
        if let Some(key) = tabs.selected {
            let source = DragSource::Tab {
                tabs: tabs.node,
                key,
            };
            let floatable = ws.require_floatable(source, self.cx).is_ok();
            if floating.is_none() && floatable && ws.core.can_float(source).is_ok() {
                buttons.push(("◇", self.labels.float.clone(), true, Action::Float(source)));
            }
            if floatable && ws.core.can_pop_out(source).is_ok() {
                buttons.push((
                    "↗",
                    self.labels.pop_out.clone(),
                    true,
                    Action::PopOut(source),
                ));
            }
        }
        if ws.core.can_unzoom(self.stamp.surface) {
            buttons.push(("↙", self.labels.unzoom.clone(), true, Action::Unzoom));
        } else if ws.can_zoom(self.stamp.surface, tabs.node, self.cx) {
            buttons.push(("⤢", self.labels.zoom.clone(), true, Action::Zoom(tabs.node)));
        }
        if let Some(dock) = drawer.filter(|dock| dock.collapsible) {
            buttons.push((
                edge_arrow(dock.physical_side, true),
                self.labels.collapse_drawer.clone(),
                true,
                Action::Drawer(dock.side),
            ));
        }
        let strip_bounds = self.header_controls(
            header,
            header_clip,
            &mut buttons,
            &format!("tabs-{}", tabs.node.get()),
        );
        let Some(strip_clip) = strip_bounds.intersect(clip) else {
            return;
        };
        let hitbox = self.hitbox(strip_clip, HitboxBehavior::Normal);
        let ws = self.workspace.read(self.cx);
        let mut labels: BTreeMap<_, _> = tabs
            .members
            .iter()
            .filter(|m| m.visible)
            .map(|member| {
                let (title, close) = (
                    self.tab_title(member),
                    ws.can_close_scope(tab_scope(member.key), self.cx),
                );
                let icon = member
                    .key
                    .item()
                    .and_then(|item| ws.panel(item))
                    .and_then(|panel| panel.tab_icon(self.cx));
                (member.key, (title, close, icon))
            })
            .collect();
        let font = self.window.text_style().font();
        let text = self.window.text_system();
        let config = self.skin.tab_strip_config();
        let theme = self.theme;
        let font_size = self.skin.tab_text_size();
        let (offset, reveal) = self
            .workspace
            .update(self.cx, |ws, _| ws.tab_scroll(tabs.node, tabs.selected));
        let solve = |offset| {
            SolvedTabStrip::solve(
                strip_bounds,
                &tabs.members,
                offset,
                self.direction,
                config,
                |member| labels.get(&member.key).is_some_and(|(_, close, _)| *close),
                |member| {
                    labels.get(&member.key).map_or(0.0, |(title, _, icon)| {
                        let run = TextRun {
                            len: title.len(),
                            font: font.clone(),
                            color: theme.text,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let width = f64::from(
                            text.shape_line(title.clone(), font_size, &[run], None)
                                .width,
                        );
                        width + if icon.is_some() { 18.0 } else { 0.0 }
                    })
                },
            )
        };
        let mut strip = solve(offset);
        if reveal && let Some(key) = tabs.selected {
            let next = strip.ensure_tab_visible(key);
            if (next - strip.scroll_offset).abs() > f64::EPSILON {
                strip = solve(next);
            }
        }
        self.workspace.update(self.cx, |ws, _| {
            ws.sync_scroll(tabs.node, strip.scroll_offset);
        });
        for tab in &strip.tabs {
            let Some((title, close, icon)) = labels.remove(&tab.key) else {
                continue;
            };
            let Some(visible) = tab.visible_bounds.intersect(strip_clip) else {
                continue;
            };
            let node = tabs.node;
            let key = tab.key;
            let stamp = self.stamp;
            let workspace = self.workspace.clone();
            let open_menu = self.workspace.clone();
            let content = self.skin.render_tab(
                TabChrome {
                    title,
                    icon,
                    selected: tab.selected,
                    direction: self.direction,
                    close_extent: if close {
                        px(config.close_button_extent as f32)
                    } else {
                        px(0.0)
                    },
                },
                self.theme,
            );
            let element = div()
                .size_full()
                .cursor_pointer()
                .child(content)
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        if ws.window_stamp(window) == Some(stamp) {
                            let _ = ws.select_tab(node, key, cx);
                            let _ = ws.arm_drag(
                                stamp.surface,
                                DragSource::Tab { tabs: node, key },
                                event.position,
                                window,
                                cx,
                            );
                        }
                    });
                    cx.stop_propagation();
                })
                .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    open_menu.update(cx, |ws, cx| {
                        if let Some(anchor) = ws.menu_anchor(stamp, event.position) {
                            Action::Menu(MenuKind::Context(node, key), anchor)
                                .run(stamp, ws, window, cx);
                        }
                    });
                    cx.stop_propagation();
                });
            self.draw(element.into_any_element(), tab.full_bounds, visible);
            if let Some(close) = tab
                .close_bounds
                .and_then(|bounds| bounds.intersect(visible))
            {
                self.control(
                    &format!("close-{node:?}-{key:?}"),
                    close,
                    "×".into(),
                    self.labels.close.clone(),
                    true,
                    Action::Close(tab_scope(key)),
                );
            }
        }
        if let Some(space) = strip
            .trailing_space
            .and_then(|space| space.intersect(strip_clip))
        {
            let ws = self.workspace.clone();
            let stamp = self.stamp;
            let node = tabs.node;
            self.draw(
                div()
                    .size_full()
                    .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                        ws.update(cx, |ws, cx| {
                            let _ = ws.arm_drag(
                                stamp.surface,
                                DragSource::Tabs(node),
                                event.position,
                                window,
                                cx,
                            );
                        });
                    })
                    .into_any_element(),
                space,
                space,
            );
        }
        let rtl = self.direction == LayoutDirection::Rtl;
        let delta = strip.viewport.width().max(48.0) * 0.65;
        let back = (strip.scroll_offset - delta).max(0.0);
        let forward = (strip.scroll_offset + delta).min(strip.max_scroll_offset);
        if let Some(bounds) = strip
            .scroll_backward
            .and_then(|bounds| bounds.intersect(clip))
        {
            self.control(
                &format!("back-{}", tabs.node.get()),
                bounds,
                if rtl { ">" } else { "<" }.into(),
                self.labels.scroll_backward.clone(),
                back < strip.scroll_offset,
                Action::Scroll(tabs.node, back),
            );
        }
        if let Some(bounds) = strip
            .scroll_forward
            .and_then(|bounds| bounds.intersect(clip))
        {
            self.control(
                &format!("forward-{}", tabs.node.get()),
                bounds,
                if rtl { "<" } else { ">" }.into(),
                self.labels.scroll_forward.clone(),
                forward > strip.scroll_offset,
                Action::Scroll(tabs.node, forward),
            );
        }
        if let Some(bounds) = strip
            .overflow_menu
            .and_then(|bounds| bounds.intersect(clip))
        {
            self.control(
                &format!("overflow-{}", tabs.node.get()),
                bounds,
                "⌄".into(),
                self.labels.tab_list.clone(),
                true,
                Action::Menu(MenuKind::Tabs(tabs.node), bounds),
            );
        }
        self.frame.tabs.push(TabBar {
            node: tabs.node,
            floating,
            hitbox,
            strip,
        });
    }

    fn header_controls(
        &mut self,
        header: LogicalRect,
        clip: LogicalRect,
        buttons: &mut Vec<Control>,
        id: &str,
    ) -> LogicalRect {
        if buttons.is_empty() {
            return header;
        }
        let full_width = buttons
            .iter()
            .map(|(_, _, _, action)| {
                if matches!(action, Action::Unzoom) {
                    58.0
                } else {
                    26.0
                }
            })
            .sum::<f64>();
        let scale = (header.width() * 0.7 / full_width).min(1.0);
        let total = full_width * scale;
        let ltr = self.direction == LayoutDirection::Ltr;
        let mut x = if ltr {
            header.max().x() - total
        } else {
            header.x()
        };
        for (i, (glyph, label, enabled, action)) in buttons.drain(..).enumerate() {
            let unzoom = matches!(action, Action::Unzoom);
            let width = (if unzoom { 58.0 } else { 26.0 }) * scale;
            if let Ok(bounds) =
                LogicalRect::new(x, header.y() + 2.0, width, (header.height() - 4.0).max(0.0))
                && let Some(bounds) = bounds.intersect(clip)
            {
                let glyph = if unzoom && width >= 48.0 {
                    label.clone()
                } else {
                    glyph.into()
                };
                self.control(
                    &format!("{id}-control-{i}"),
                    bounds,
                    glyph,
                    label,
                    enabled,
                    action,
                );
            }
            x += width;
        }
        LogicalRect::new(
            if ltr { header.x() } else { header.x() + total },
            header.y(),
            (header.width() - total).max(0.0),
            header.height(),
        )
        .unwrap_or(header)
    }

    fn control(
        &mut self,
        id: &str,
        rect: LogicalRect,
        glyph: SharedString,
        label: SharedString,
        enabled: bool,
        action: Action,
    ) {
        let element = self.skin.render_control(glyph, enabled, self.theme);
        self.button(
            SharedString::from(id.to_owned()),
            rect,
            rect,
            label,
            element,
            enabled,
            action,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn button(
        &mut self,
        id: SharedString,
        rect: LogicalRect,
        clip: LogicalRect,
        label: SharedString,
        element: AnyElement,
        enabled: bool,
        action: Action,
    ) {
        let ws = self.workspace.clone();
        let stamp = self.stamp;
        let theme = self.theme;
        let mut control = div().id(id).size_full().child(element);
        if enabled {
            control = control
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    ws.update(cx, |ws, cx| action.run(stamp, ws, window, cx));
                    cx.stop_propagation();
                });
        }
        let control = control.tooltip(move |_, cx| {
            cx.new(|_| Tip {
                label: label.clone(),
                theme,
            })
            .into()
        });
        self.draw(control.into_any_element(), rect, clip);
    }

    fn overlays(&mut self, layout: &SurfaceLayout) {
        let Some(overlay) = &layout.overlay else {
            return;
        };
        for preview in [overlay.drop_preview, overlay.floating_preview]
            .into_iter()
            .flatten()
        {
            self.draw(
                self.skin.render_drop_preview(self.theme),
                preview,
                layout.bounds,
            );
        }
        for button in overlay
            .guide_clusters
            .iter()
            .flat_map(|cluster| &cluster.buttons)
        {
            self.draw(
                self.skin.render_drop_guide(button, self.theme),
                button.bounds,
                layout.bounds,
            );
        }
        if let Some(gap) = &overlay.tab_gap
            && let Some(bar) = self.frame.tabs.iter().find(|bar| bar.node == gap.tabs_node)
        {
            let strip = &bar.strip;
            let leading = |rect: LogicalRect| {
                if strip.direction == LayoutDirection::Ltr {
                    rect.x()
                } else {
                    rect.max().x()
                }
            };
            let trailing = |rect: LogicalRect| {
                if strip.direction == LayoutDirection::Ltr {
                    rect.max().x()
                } else {
                    rect.x()
                }
            };
            let x = strip
                .tabs
                .iter()
                .find(|tab| tab.ordinal >= gap.index)
                .map_or_else(
                    || {
                        strip.tabs.last().map_or_else(
                            || leading(strip.viewport),
                            |tab| trailing(tab.visible_bounds),
                        )
                    },
                    |tab| leading(tab.visible_bounds),
                );
            let viewport = strip.viewport;
            if let Ok(mark) = LogicalRect::new(
                x - 1.0,
                viewport.y() + 3.0,
                2.0,
                (viewport.height() - 6.0).max(0.0),
            ) {
                self.draw(
                    div()
                        .size_full()
                        .rounded_full()
                        .bg(self.theme.accent)
                        .into_any_element(),
                    mark,
                    layout.bounds,
                );
            }
        }
    }

    fn popup(&mut self, menu: Menu, plane: LogicalRect) {
        let node = match menu.kind {
            MenuKind::Tabs(node) | MenuKind::Context(node, _) => node,
        };
        let ws = self.workspace.read(self.cx);
        let Some(members) = ws.core.tabs_members(node) else {
            return;
        };
        let (rows, geometry) = match menu.kind {
            MenuKind::Tabs(_) => {
                let solved = SolvedPopupMenu::solve_in_direction(
                    menu.anchor,
                    plane,
                    &members,
                    28.0,
                    220.0,
                    240.0,
                    5.0,
                    menu.scroll,
                    self.direction,
                );
                let rows = members
                    .iter()
                    .filter(|member| member.visible)
                    .zip(&solved.rows)
                    .filter_map(|(member, row)| {
                        Some((
                            row.bounds,
                            row.visible_bounds?,
                            (
                                self.tab_title(member),
                                true,
                                Action::Select(node, member.key),
                            ),
                        ))
                    })
                    .collect::<Vec<_>>();
                (rows, (solved.bounds, solved.max_scroll_offset))
            }
            MenuKind::Context(_, key) => {
                if !members.iter().any(|member| member.key == key) {
                    return;
                }
                let items = self.context_menu(node, key);
                let row_h = 28.0;
                let w = 224.0_f64.min(plane.width());
                let full_h = items.len() as f64 * row_h + 10.0;
                let h = full_h.min(plane.height());
                let x = if self.direction == LayoutDirection::Ltr {
                    menu.anchor.x()
                } else {
                    menu.anchor.x() - w
                };
                let x = x.clamp(plane.x(), (plane.max().x() - w).max(plane.x()));
                let y = menu
                    .anchor
                    .y()
                    .clamp(plane.y(), (plane.max().y() - h).max(plane.y()));
                let Ok(bounds) = LogicalRect::new(x, y, w, h) else {
                    return;
                };
                let max_scroll = full_h - h;
                let scroll = menu.scroll.clamp(0.0, max_scroll);
                let rows = items
                    .into_iter()
                    .enumerate()
                    .filter_map(|(i, item)| {
                        let rect = LogicalRect::new(
                            x + 5.0,
                            y + 5.0 + i as f64 * row_h - scroll,
                            (w - 10.0).max(0.0),
                            row_h,
                        )
                        .ok()?;
                        Some((rect, rect.intersect(bounds)?, item))
                    })
                    .collect();
                (rows, (bounds, max_scroll))
            }
        };
        let (bounds, max_scroll) = geometry;
        self.hitbox(bounds, HitboxBehavior::BlockMouse);
        self.painting.popup = Some((bounds_at(bounds, self.frame.bounds.origin), max_scroll));
        self.draw(self.skin.render_popup(self.theme), bounds, plane);
        for (i, (rect, clip, (label, enabled, action))) in rows.into_iter().enumerate() {
            let theme = self.theme;
            let mut row = div()
                .size_full()
                .flex()
                .items_center()
                .rounded_sm()
                .px_2()
                .text_size(px(12.0))
                .child(div().truncate().child(label.clone()));
            row = if enabled {
                row.text_color(theme.text)
                    .hover(move |style| style.bg(theme.hover))
            } else {
                row.text_color(theme.muted.opacity(0.6))
            };
            self.button(
                format!("tab-popup-{}-{i}", node.get()).into(),
                rect,
                clip,
                label,
                row.into_any_element(),
                enabled,
                action,
            );
        }
    }

    fn context_menu(&self, node: NodeId, key: TabKey) -> Vec<MenuRow> {
        let ws = self.workspace.read(self.cx);
        let source = DragSource::Tab { tabs: node, key };
        let surface = self.stamp.surface;
        let can_float = ws.require_floatable(source, self.cx).is_ok();
        let float = self
            .frame
            .tabs
            .iter()
            .find(|bar| bar.node == node)
            .and_then(|bar| bar.floating);
        let can_dock = ws.core.policy().allow_docking && !ws.core.policy().locked;
        let mut rows = Vec::new();
        if float.is_some() || ws.is_pop_out(surface) {
            rows.push((
                self.labels.dock_back.clone(),
                can_dock,
                Action::DockBack(float),
            ));
        }
        if ws.core.can_unzoom(surface) {
            rows.push((self.labels.unzoom.clone(), true, Action::Unzoom));
        }
        rows.extend([
            (
                self.labels.float.clone(),
                can_float && ws.core.can_float(source).is_ok(),
                Action::Float(source),
            ),
            (
                self.labels.pop_out.clone(),
                can_float && ws.core.can_pop_out(source).is_ok(),
                Action::PopOut(source),
            ),
            (
                self.labels.close.clone(),
                ws.can_close_scope(tab_scope(key), self.cx),
                Action::Close(tab_scope(key)),
            ),
            (
                self.labels.close_other_tabs.clone(),
                ws.batch_members(node, key, false)
                    .into_iter()
                    .any(|key| ws.can_close_scope(tab_scope(key), self.cx)),
                Action::CloseOthers(node, key),
            ),
            (
                self.labels.close_tabs_to_right.clone(),
                ws.batch_members(node, key, true)
                    .into_iter()
                    .any(|key| ws.can_close_scope(tab_scope(key), self.cx)),
                Action::CloseRight(node, key),
            ),
        ]);
        rows
    }
}

impl Element for DockspaceElement {
    type RequestLayoutState = ();
    type PrepaintState = Painting;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            size: size(gpui::relative(1.0).into(), gpui::relative(1.0).into()),
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Painting {
        let Some(layout) = self
            .workspace
            .update(cx, |ws, cx| ws.solve(self.stamp, bounds, window, cx))
        else {
            return Painting::default();
        };
        window.set_focus_handle(&self.focus, cx);
        let ws = self.workspace.read(cx);
        let (skin, theme, labels, direction) =
            (ws.skin.clone(), ws.theme, ws.labels.clone(), ws.direction);
        let scale = window.scale_factor();
        let (painting, frame) = window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let mut painter = Painter {
                window,
                cx,
                skin,
                theme,
                labels,
                direction,
                workspace: &self.workspace,
                stamp: self.stamp,
                painting: Painting {
                    valid: true,
                    animation: layout.motion_active,
                    ..Painting::default()
                },
                frame: FrameGeometry {
                    bounds,
                    scale,
                    mounted: BTreeSet::new(),
                    focus: self.focus.clone(),
                    surface: self.stamp.surface,
                    tabs: Vec::new(),
                    planes: Vec::new(),
                },
            };
            painter.compose(&layout);
            (painter.painting, painter.frame)
        });
        self.workspace
            .update(cx, |ws, cx| ws.record_frame(self.stamp, frame, cx));
        painting
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        painting: &mut Painting,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !painting.valid {
            return;
        }
        self.install_input(painting, window);
        for child in &mut painting.children {
            window.with_content_mask(Some(ContentMask { bounds: child.clip }), |window| {
                child.element.paint(window, cx);
            });
        }
        for (control, hitbox) in &painting.resize {
            window.set_cursor_style(control.cursor(), hitbox);
        }
        if let Some(cursor) = self.workspace.read(cx).gesture_cursor(self.stamp) {
            window.set_window_cursor_style(cursor);
        }
        if painting.animation {
            window.request_animation_frame();
        }
    }
}

impl DockspaceElement {
    fn install_input(&self, painting: &Painting, window: &mut Window) {
        let ws = self.workspace.clone();
        let stamp = self.stamp;
        let resize = painting.resize.clone();
        let floats = painting.floats.clone();
        let popup = painting.popup;
        let focus = self.focus.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                return;
            }
            let started = ws.update(cx, |ws, cx| {
                if ws.window_stamp(window) != Some(stamp) {
                    return false;
                }
                if ws.menu.is_some_and(|menu| menu.stamp == stamp)
                    && popup.is_none_or(|(bounds, _)| !bounds.contains(&event.position))
                {
                    ws.menu = None;
                    cx.notify();
                }
                if let Some((control, _)) = resize
                    .iter()
                    .rev()
                    .find(|(_, hit)| hit.is_hovered_at(event.position, window))
                {
                    return ws.begin_resize(stamp, control, event, cx).is_ok();
                }
                if let Some((floating, _)) = floats
                    .iter()
                    .rev()
                    .find(|(_, hit)| hit.is_hovered_at(event.position, window))
                {
                    let _ = ws.edit(cx, |core| {
                        core.bring_floating_to_front(stamp.surface, *floating)
                    });
                }
                false
            });
            if started {
                if window.focused(cx).is_none() {
                    focus.focus(window, cx);
                }
                cx.stop_propagation();
            }
        });
        let ws = self.workspace.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                ws.update(cx, |ws, cx| ws.pointer_move(stamp, event, window, cx));
            }
        });
        let ws = self.workspace.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && ws.update(cx, |ws, cx| ws.pointer_up(stamp, event, window, cx))
            {
                cx.stop_propagation();
            }
        });
        let ws = self.workspace.clone();
        window.on_modifiers_changed(move |event, window, cx| {
            ws.update(cx, |ws, cx| {
                ws.modifiers_changed(stamp, event.modifiers, window, cx);
            });
        });
        if let Some((bounds, max_scroll)) = popup {
            let ws = self.workspace.clone();
            window.on_mouse_event(move |event: &gpui::ScrollEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && bounds.contains(&event.position) {
                    ws.update(cx, |ws, cx| {
                        if let Some(menu) = ws.menu.as_mut().filter(|menu| menu.stamp == stamp) {
                            menu.scroll = (menu.scroll
                                - f64::from(event.delta.pixel_delta(px(18.0)).y))
                            .clamp(0.0, max_scroll);
                            cx.notify();
                        }
                    });
                    cx.stop_propagation();
                }
            });
        }
    }
}
