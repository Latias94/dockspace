use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use dockspace::{
    ActiveResizeTarget, CloseScope, DockSide, DragSource, DropZone, FloatingId, ItemId,
    LayoutDirection, LogicalPoint, LogicalRect, NodeId, SolvedEdgeDock, SolvedFloating,
    SolvedOverlay, SolvedTabs, SolvedTree, SurfaceHitOwner, SurfaceId, SurfaceLayout, TabKey,
    TabMemberInfo,
};
use dockspace_chrome::{
    HeaderActionId, HeaderActionSlot, SolvedEdgeStrip, SolvedHeader, SolvedTabItem, SolvedTabStrip,
    TabMeasurement, TabStripHit, TabStripRequest, effective_close_inset,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, AvailableSpace, Bounds,
    ContentMask, Context, CursorStyle, DispatchPhase, Element, ElementId, Entity, FileDropEvent,
    FocusHandle, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId,
    InteractiveElement as _, IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent,
    MouseExitEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, PinchEvent, Pixels, Point,
    Render, Role, ScrollEvent, SharedString, StatefulInteractiveElement as _, Style, Styled as _,
    TextRun, Window, div, point, px, size,
};

use crate::multiview_bridge::{Stamp, WindowSession};
use crate::skin::edge_icon;
use crate::workspace::{ResizeControl, ResizeHover, TabPress, TabPressPart, TabTarget};
use crate::{
    ContainerFrameKind, DockChromeSkin, DockHint, DockIcon, DockSkinLabels, DockStyle,
    DockWorkspace, EdgeDockStripContext, ResolvedMetrics, TabChrome, TabIndicatorPlacement,
    TabIndicatorScope,
};

mod menu;
mod overlay;
use menu::MenuKind;
pub(crate) use menu::{Menu, intercept_menu_key};

const CONTROL_WIDTH: f64 = 26.0;
const MIN_TITLE_BUTTON_WIDTH: f64 = 22.0;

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
    owner: SurfaceHitOwner,
}

struct LayerHit {
    bounds: LogicalRect,
    owner: SurfaceHitOwner,
}

pub(crate) struct TabBar {
    pub(crate) node: NodeId,
    owner: SurfaceHitOwner,
    pub(crate) clip: LogicalRect,
    hitbox: Hitbox,
    pub(crate) strip: SolvedTabStrip,
}

impl TabBar {
    pub(crate) fn is_tab_visible(&self, key: TabKey) -> bool {
        self.strip
            .tabs
            .iter()
            .any(|tab| tab.key == key && tab.visible_bounds.intersect(self.clip).is_some())
    }
}

pub(crate) struct FrameGeometry {
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) viewport: gpui::Size<Pixels>,
    pub(crate) scale: f32,
    pub(crate) mounted: BTreeSet<ItemId>,
    pub(crate) focus: FocusHandle,
    pub(crate) tabs: Vec<TabBar>,
    has_tab_header: bool,
    menu_anchors: Vec<(MenuKind, LogicalRect, Hitbox)>,
    floating_grips: Vec<(FloatingId, LogicalRect)>,
    surface: SurfaceId,
    planes: Vec<DropPlane>,
    guides: Vec<LayerHit>,
    controls: Vec<LayerHit>,
}

pub(crate) use dockspace_chrome::TabDropHit as DropHit;
impl FrameGeometry {
    pub(crate) fn drop_at(
        &self,
        ws: &DockWorkspace,
        at: Point<Pixels>,
        window: &Window,
    ) -> DropHit {
        let Some(local) = local_point(at, self.bounds.origin) else {
            return DropHit::Blocked;
        };
        let Some(layout) = ws.last_layout(self.surface) else {
            return DropHit::Blocked;
        };
        let owner = match ws.core.active_drag_source() {
            Some(source) => layout.hit_owner_excluding(local, source),
            None => layout.topmost_hit_owner(local),
        };
        // GPUI may additionally mask the layer with a host overlay or child view.
        let Some(plane) = self.planes.iter().find(|plane| Some(plane.owner) == owner) else {
            return DropHit::Blocked;
        };
        if !plane.hitbox.is_hovered_at(at, window) {
            return DropHit::Blocked;
        }
        let hit = |region: &LayerHit| region.owner == plane.owner && region.bounds.contains(local);
        // A guide painted over a tab strip is the drop affordance at that point.
        if self.guides.iter().any(hit) {
            return DropHit::Outside;
        }
        if self.controls.iter().any(hit) {
            return DropHit::Blocked;
        }
        let Some(bar) = self
            .tabs
            .iter()
            .rev()
            .find(|bar| bar.owner == plane.owner && bar.clip.contains(local))
        else {
            return DropHit::Outside;
        };
        if !bar.hitbox.is_hovered_at(at, window) {
            return DropHit::Blocked;
        }
        bar.strip.drop_slot_at(self.surface, bar.node, local)
    }

    fn hovered_tab(
        &self,
        at: Point<Pixels>,
        is_hovered: impl Fn(&Hitbox) -> bool,
    ) -> Option<(NodeId, TabKey)> {
        let local = local_point(at, self.bounds.origin)?;
        let bar = self
            .tabs
            .iter()
            .rev()
            .find(|bar| bar.clip.contains(local) && is_hovered(&bar.hitbox))?;
        let (TabStripHit::TabBody(key) | TabStripHit::TabClose(key)) = bar.strip.hit_test(local)?
        else {
            return None;
        };
        Some((bar.node, key))
    }

    pub(crate) fn drag_scroll(&self, at: LogicalPoint, node: NodeId) -> Option<(&TabBar, f64)> {
        let bar = self
            .tabs
            .iter()
            .rev()
            .find(|bar| bar.node == node && bar.clip.contains(at))?;
        let step = bar.strip.edge_scroll_factor_clipped(at, bar.clip, 24.0) * 14.0;
        ((step < 0.0 && bar.strip.can_scroll_backward)
            || (step > 0.0 && bar.strip.can_scroll_forward))
            .then_some((bar, step))
    }

    fn wheel_scroll(&self, event: &ScrollEvent, window: &Window) -> Option<(&TabBar, f64)> {
        let local = local_point(event.position, self.bounds.origin)?;
        let bar = self
            .tabs
            .iter()
            .rev()
            .find(|bar| bar.clip.contains(local) && bar.hitbox.should_handle_scroll(window))?;
        let strip = &bar.strip;
        if strip.max_scroll_offset <= 0.0 {
            return None;
        }
        let delta = event.delta.pixel_delta(px(26.0));
        let delta = if delta.x.abs() > delta.y.abs() {
            if strip.direction == LayoutDirection::Rtl {
                -delta.x
            } else {
                delta.x
            }
        } else {
            delta.y
        };
        Some((bar, -f64::from(delta)))
    }
}

#[derive(Clone, PartialEq)]
enum Action {
    Select(NodeId, TabKey),
    Close(CloseScope),
    CloseOthers(NodeId, TabKey),
    CloseRight(NodeId, TabKey),
    CloseAll(NodeId),
    Split(NodeId, TabKey, DropZone),
    Float(DragSource),
    PopOut(DragSource),
    DockBack(Option<FloatingId>),
    ToggleZoom(NodeId),
    Unzoom,
    Scroll(NodeId, f64, f64),
    Drawer(DockSide),
    DrawerMode(DockSide),
    Menu(MenuKind, LogicalRect),
}

impl Action {
    fn run(
        &self,
        session: WindowSession,
        ws: &mut DockWorkspace,
        window: &mut Window,
        cx: &mut Context<DockWorkspace>,
    ) {
        if !session.matches(ws, window) {
            return;
        }
        let stamp = session.stamp;
        if !matches!(self, Self::Menu(..)) {
            ws.dismiss_menu(window, cx);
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
            Self::CloseAll(node) => {
                ws.close_all_tabs(node, window, cx);
            }
            Self::Split(node, key, zone) => {
                let _ = ws.edit(cx, |core| core.split_tab(node, key, zone));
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
            Self::ToggleZoom(node) => ws.toggle_zoom(stamp.surface, node, cx),
            Self::Unzoom => {
                let _ = ws.edit(cx, |core| core.unzoom(stamp.surface));
            }
            Self::Scroll(node, delta, limit) => {
                ws.scroll_tabs(node, delta, limit, cx);
            }
            Self::Drawer(side) => ws.move_over_drawer(stamp.surface, side, cx),
            Self::DrawerMode(side) => {
                let _ = ws.edit(cx, |core| core.toggle_edge_dock_mode(stamp.surface, side));
            }
            Self::Menu(kind, anchor) => {
                let was_open = ws
                    .menu
                    .as_ref()
                    .is_some_and(|menu| menu.matches(stamp, kind));
                ws.dismiss_menu(window, cx);
                if !was_open {
                    ws.menu = Some(Menu::open(session, kind, anchor, window, cx));
                }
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
    panes: Vec<(NodeId, ItemId, Hitbox)>,
    tab_targets: Vec<(TabTarget, Hitbox)>,
    popup: Option<(Bounds<Pixels>, f64)>,
    session: Option<WindowSession>,
    animation: bool,
}

struct Painter<'a> {
    window: &'a mut Window,
    cx: &'a mut App,
    workspace: &'a Entity<DockWorkspace>,
    session: WindowSession,
    painting: Painting,
    frame: FrameGeometry,
    skin: Rc<dyn DockChromeSkin>,
    style: Rc<DockStyle>,
    focused_node: Option<NodeId>,
    focused_item: Option<ItemId>,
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
        owner: SurfaceHitOwner,
        behavior: HitboxBehavior,
    ) -> Hitbox {
        let hitbox = self.hitbox(rect, behavior);
        self.frame.planes.push(DropPlane {
            hitbox: hitbox.clone(),
            owner,
        });
        hitbox
    }

    fn resize_hit(&mut self, control: ResizeControl, rect: LogicalRect) {
        let hitbox = self.hitbox(rect, HitboxBehavior::Normal);
        self.painting.resize.push((control, hitbox));
    }

    fn tab_target(&mut self, node: NodeId, part: TabPressPart, bounds: LogicalRect) {
        let target = TabTarget {
            stamp: self.session.stamp,
            node,
            part,
        };
        let hitbox = self.hitbox(bounds, HitboxBehavior::Normal);
        self.painting.tab_targets.push((target, hitbox));
    }

    fn fill(&mut self, color: gpui::Hsla, bounds: LogicalRect, clip: LogicalRect) {
        if color.a > 0.0 {
            self.draw(div().size_full().bg(color).into_any_element(), bounds, clip);
        }
    }

    fn compose(&mut self, layout: &SurfaceLayout) {
        let plane = layout.bounds;
        // Each layer's drop hitbox goes behind its own panes as well as layers drawn above it.
        let dragging = self.workspace.read(self.cx).core.active_drag_source();
        self.fill(self.style.theme.surfaces.backdrop, plane, plane);
        self.drop_plane(plane, SurfaceHitOwner::Main, HitboxBehavior::Normal);
        for dock in visible_drawers(layout, dragging, false) {
            self.drawer(dock, layout);
        }
        if let Some(tree) = layout.owner_tree(SurfaceHitOwner::Main) {
            self.tree(
                tree,
                layout.main_bounds,
                SurfaceHitOwner::Main,
                None,
                layout.overlay.as_ref(),
            );
        } else {
            self.fill(
                self.style.theme.surfaces.empty_surface,
                layout.main_bounds,
                plane,
            );
            if !self.style.labels.empty_surface.is_empty() {
                self.draw(
                    self.skin.render_hint(DockHint::EmptySurface, &self.style),
                    layout.main_bounds,
                    plane,
                );
            }
        }
        self.layer_overlays(layout, SurfaceHitOwner::Main);
        for dock in visible_drawers(layout, dragging, true) {
            self.drawer(dock, layout);
        }
        for floating in visible_floats(layout, dragging) {
            self.floating(floating, layout.padded_bounds, layout.overlay.as_ref());
            self.layer_overlays(layout, SurfaceHitOwner::Floating(floating.id));
        }
        if !self.frame.has_tab_header {
            let mut buttons = Vec::new();
            let ws = self.workspace.read(self.cx);
            if ws.is_pop_out(self.session.stamp.surface) {
                buttons.push((
                    HeaderActionId::DockBack,
                    (
                        DockIcon::DockBack,
                        self.style.labels.dock_back_to_main.clone(),
                        ws.core.can_dock_back(self.session.stamp.surface).is_ok(),
                        Action::DockBack(None),
                    ),
                ));
            }
            if layout.zoomed.is_some() {
                buttons.push((
                    HeaderActionId::Zoom,
                    (
                        DockIcon::Minimize,
                        self.style.labels.unzoom.clone(),
                        true,
                        Action::Unzoom,
                    ),
                ));
            }
            if let Ok(rect) = LogicalRect::new(
                0.0,
                0.0,
                plane.width(),
                f64::from(self.style.metrics.tab_bar_height),
            ) {
                let solved = solve_title(rect, self.direction, &buttons, false, 0.0);
                self.header_controls(&solved, plane, SurfaceHitOwner::Main, buttons, "surface");
            }
        }
        if let Some(menu) =
            self.workspace.read(self.cx).menu.clone().filter(|menu| {
                menu.session.stamp == self.session.stamp && menu.is_focused(self.window)
            })
        {
            self.popup(&menu, layout.bounds);
        }
        self.overlays(layout);
    }

    fn tree(
        &mut self,
        tree: &SolvedTree,
        clip: LogicalRect,
        owner: SurfaceHitOwner,
        drawer: Option<&SolvedEdgeDock>,
        overlay: Option<&SolvedOverlay>,
    ) {
        let config = self.workspace.read(self.cx).core.config();
        let cards = config.pane_gap > config.splitter_thickness;
        for tabs in &tree.tabs {
            let empty = tabs.is_central && tabs.selected.is_none();
            let clip = if empty {
                self.fill(
                    self.style.theme.surfaces.empty_central,
                    tabs.content_bounds,
                    clip,
                );
                if !self.style.labels.empty_central.is_empty() {
                    self.draw(
                        self.skin.render_hint(DockHint::EmptyCentral, &self.style),
                        tabs.content_bounds,
                        clip,
                    );
                }
                clip
            } else if cards {
                self.card(tabs.bounds, clip, false)
            } else {
                clip
            };
            self.tabs(tabs, clip, owner, drawer, overlay);
        }
        for pane in &tree.panes {
            let Some(pane_clip) = pane.clip_bounds.intersect(clip) else {
                continue;
            };
            if pane_clip.width() <= 0.0 || pane_clip.height() <= 0.0 {
                continue;
            }
            let clip = if cards {
                if let Some(tabs) = tree
                    .tabs
                    .iter()
                    .find(|tabs| Some(tabs.node) == pane.tabs_node)
                {
                    card_clip(tabs.bounds, pane_clip)
                } else {
                    self.card(pane.layout_bounds, pane_clip, false)
                }
            } else {
                pane_clip
            };
            if clip.width() <= 0.0 || clip.height() <= 0.0 {
                continue;
            }
            let ws = self.workspace.read(self.cx);
            let element = if ws.windows.reserves_panel(pane.item) {
                self.skin.render_hint(DockHint::DraggingOut, &self.style)
            } else if let Some(panel) = ws.panel(pane.item) {
                self.frame.mounted.insert(pane.item);
                panel.view().into_any_element()
            } else {
                self.skin
                    .render_hint(DockHint::MissingPanel(pane.item), &self.style)
            };
            if !cards {
                self.draw(
                    self.skin
                        .render_container_frame(ContainerFrameKind::Docked, &self.style),
                    pane.layout_bounds,
                    clip,
                );
            }
            self.draw(
                div()
                    .size_full()
                    .overflow_hidden()
                    .child(element)
                    .into_any_element(),
                pane.layout_bounds,
                clip,
            );
            let focus_node = pane
                .tabs_node
                .or_else(|| {
                    let ws = self.workspace.read(self.cx);
                    tree.tabs
                        .iter()
                        .rev()
                        .find(|tabs| {
                            tabs.selected.is_some()
                                && ws.core.items_in_node(tabs.node).contains(&pane.item)
                        })
                        .map(|tabs| tabs.node)
                })
                .unwrap_or(pane.node);
            if pane.tabs_node.is_none()
                && self.style.metrics.show_headerless_focus_border
                && self
                    .focused_item
                    .map_or(self.focused_node == Some(pane.node), |item| {
                        item == pane.item
                    })
            {
                self.focus_border(pane.layout_bounds, pane_clip, cards);
            }
            let hitbox = self.hitbox(clip, HitboxBehavior::Normal);
            self.painting.panes.push((focus_node, pane.item, hitbox));
        }
        for tabs in &tree.tabs {
            let show = if tabs.header_bounds.is_none() {
                self.style.metrics.show_headerless_focus_border
            } else {
                self.style.metrics.show_docked_focus_border
            };
            if show && self.focused_node == Some(tabs.node) {
                self.focus_border(tabs.bounds, clip, cards);
            }
        }
        for splitter in &tree.splitters {
            if splitter.operable
                && let Some(hit) = splitter.hit_bounds.intersect(clip)
            {
                self.resize_hit(ResizeControl::Splitter(splitter.id, splitter.axis), hit);
            }
            let ws = self.workspace.read(self.cx);
            let active =
                ws.core.active_resize_target() == Some(ActiveResizeTarget::Splitter(splitter.id));
            let hovered = splitter.operable
                && ws.resize_hovered(self.session.stamp, &ResizeHover::Splitter(splitter.id));
            let line = splitter.draw_bounds;
            if line.width() > 0.0
                && line.height() > 0.0
                && let Some(visible) = line.intersect(clip)
            {
                self.draw(
                    self.skin
                        .render_splitter(splitter.axis, false, false, &self.style),
                    line,
                    visible,
                );
            }
            if (hovered || active)
                && let Some(hit) = splitter.hit_bounds.intersect(clip)
            {
                self.draw(
                    self.skin
                        .render_splitter(splitter.axis, hovered, active, &self.style),
                    splitter.hit_bounds,
                    hit,
                );
            }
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
                let ws = self.workspace.read(self.cx);
                let active = ws.core.active_resize_target()
                    == Some(ActiveResizeTarget::Junction(junction.id.clone()));
                let hovered = ws.resize_hovered(
                    self.session.stamp,
                    &ResizeHover::Junction(junction.id.clone()),
                );
                if (hovered || active) && junction.has_horizontal && junction.has_vertical {
                    let center = junction.hit_bounds.center();
                    if let Ok(marker) =
                        LogicalRect::new(center.x() - 6.0, center.y() - 6.0, 12.0, 12.0)
                    {
                        self.draw(self.skin.render_junction(active, &self.style), marker, clip);
                    }
                }
            }
        }
    }

    fn drawer(&mut self, dock: &SolvedEdgeDock, layout: &SurfaceLayout) {
        let owner = dock.owner();
        self.drop_plane(dock.bounds, owner, HitboxBehavior::BlockMouse);
        let clip = if dock.is_island() {
            self.card(dock.bounds, layout.padded_bounds, true)
        } else {
            dock.bounds
        };
        if let Some(tree) = layout.owner_tree(owner) {
            self.tree(tree, clip, owner, Some(dock), layout.overlay.as_ref());
        }
        let strip = dock
            .collapsed_strip_bounds
            .and_then(|bounds| bounds.intersect(clip))
            .map(|bounds| {
                SolvedEdgeStrip::solve(
                    bounds,
                    dock.physical_side,
                    self.direction,
                    dock.allow_mode_change,
                    CONTROL_WIDTH,
                    4.0,
                )
            });
        if let Some(strip) = strip {
            let ws = self.workspace.read(self.cx);
            let panel_titles: Vec<_> = ws
                .core
                .items_in_root(dock.root)
                .into_iter()
                .filter(|&item| ws.core.item_location(item).is_some_and(|loc| loc.visible))
                .filter_map(|item| ws.panel(item))
                .map(|panel| panel.title(self.cx))
                .collect();
            let tooltip = if panel_titles.is_empty() {
                self.style.labels.open_drawer.clone()
            } else {
                panel_titles
                    .iter()
                    .map(SharedString::as_ref)
                    .collect::<Vec<_>>()
                    .join(", ")
                    .into()
            };
            let content = self.skin.render_edge_dock_strip(
                EdgeDockStripContext {
                    dock,
                    panel_titles: &panel_titles,
                    direction: self.direction,
                },
                &self.style,
            );
            let strip_button = self.button(
                format!("drawer-{:?}", dock.side).into(),
                Some(tooltip),
                content,
                dock.can_expand(),
                Action::Drawer(dock.side),
            );
            self.draw(strip_button, strip.expand_bounds, strip.content_bounds);
        }
        if !dock.auto_collapsed
            && let Some(handle) = dock.resize_handle
        {
            self.resize_hit(ResizeControl::Drawer(dock.side), handle);
            if dock.open {
                let ws = self.workspace.read(self.cx);
                let active = ws.core.active_resize_target()
                    == Some(ActiveResizeTarget::EdgeDock {
                        surface: self.session.stamp.surface,
                        side: dock.side,
                    });
                let hovered =
                    ws.resize_hovered(self.session.stamp, &ResizeHover::EdgeDock(dock.side));
                self.draw(
                    self.skin
                        .render_edge_dock_handle(dock, hovered, active, &self.style),
                    handle,
                    handle,
                );
            }
        }
        if let Some(mode) = strip.and_then(|s| s.mode_bounds) {
            self.drawer_mode_pill(dock, mode);
        }
        if dock.open
            && strip.is_none()
            && !dock.tree.as_ref().is_some_and(|tree| {
                tree.tabs.iter().any(|tabs| {
                    tabs.header_bounds
                        .is_some_and(|header| header.intersect(clip).is_some())
                })
            })
        {
            self.drawer_mode_pill(dock, clip);
        }
        self.layer_overlays(layout, owner);
    }

    fn drawer_mode_pill(&mut self, dock: &SolvedEdgeDock, clip: LogicalRect) {
        let Some((icon, label, enabled, action)) = drawer_mode_control(
            self.workspace.read(self.cx),
            self.session.stamp.surface,
            dock,
        ) else {
            return;
        };
        let size = CONTROL_WIDTH.min(clip.width()).min(clip.height());
        let pad = 6.0_f64
            .min((clip.width() - size) * 0.5)
            .min((clip.height() - size) * 0.5);
        let x = if self.direction == LayoutDirection::Rtl {
            clip.x() + pad
        } else {
            clip.max().x() - size - pad
        };
        let y = clip.y() + pad;
        let Ok(rect) = LogicalRect::new(x, y, size, size) else {
            return;
        };
        self.hitbox(rect, HitboxBehavior::BlockMouse);
        let button = self.button(
            format!("drawer-mode-{:?}", dock.side).into(),
            Some(label),
            div()
                .size_full()
                .rounded_full()
                .bg(self.style.theme.drawers.mode_pill_bg)
                .border_1()
                .border_color(self.style.theme.drawers.mode_pill_border)
                .child(self.skin.render_control(icon, enabled, &self.style))
                .into_any_element(),
            enabled,
            action,
        );
        self.draw(button, rect, clip);
    }

    fn focus_border(&mut self, bounds: LogicalRect, clip: LogicalRect, cards: bool) {
        let metrics = &self.style.metrics;
        let radius = if cards {
            metrics.card_radius
        } else {
            metrics.container_radius
        };
        let radius = ResolvedMetrics::radius(radius, bounds);
        self.draw(
            self.skin.render_focus_border(px(radius), &self.style),
            bounds,
            clip,
        );
    }

    fn card(&mut self, bounds: LogicalRect, clip: LogicalRect, elevated: bool) -> LogicalRect {
        let kind = if elevated {
            ContainerFrameKind::Island
        } else {
            ContainerFrameKind::Card
        };
        self.draw(
            self.skin.render_container_frame(kind, &self.style),
            bounds,
            clip,
        );
        card_clip(bounds, clip)
    }

    fn floating(
        &mut self,
        floating: &SolvedFloating,
        plane: LogicalRect,
        overlay: Option<&SolvedOverlay>,
    ) {
        let clip = floating.clip_bounds;
        self.drop_plane(
            clip,
            SurfaceHitOwner::Floating(floating.id),
            HitboxBehavior::BlockMouse,
        );
        self.draw(
            self.skin.render_floating_frame(floating, &self.style),
            floating.outer_bounds,
            plane,
        );
        let ws = self.workspace.read(self.cx);
        let source = DragSource::Floating(floating.id);
        let title = floating.title.as_ref().map_or_else(
            || ws.source_title(source, self.cx),
            |title| title.clone().into(),
        );
        if let Some(header) = floating.visible_title_bounds() {
            let panel = floating_panel(floating);
            let dirty = panel.is_some_and(|(_, key)| ws.tab_is_dirty(key, self.cx));
            let [dock_back, pop_out, close] =
                floating_controls(ws, floating, &self.style.labels, self.cx);
            let mut buttons = vec![
                (HeaderActionId::DockBack, dock_back),
                (HeaderActionId::PopOut, pop_out),
                (HeaderActionId::Close, close),
            ];
            let menu_button = |kind| {
                (
                    HeaderActionId::PaneMenu,
                    (
                        DockIcon::Ellipsis,
                        self.style.labels.panel_actions.clone(),
                        true,
                        Action::Menu(kind, header),
                    ),
                )
            };
            if let Some((node, key)) = panel {
                buttons.insert(0, menu_button(MenuKind::Actions(node, key)));
            }
            // Keep some label space beyond the title's padding before adding a full
            // row of controls alongside an unsaved indicator.
            let min_grip = if dirty { 48.0 } else { 24.0 };
            let mut solved = solve_title(header, self.direction, &buttons, dirty, min_grip);
            if !solved.hidden_actions.is_empty() {
                buttons = vec![menu_button(MenuKind::Floating(floating.id))];
                let min_grip = (header.width() - MIN_TITLE_BUTTON_WIDTH).clamp(20.0, 24.0);
                solved = solve_title(header, self.direction, &buttons, dirty, min_grip);
            }
            let grip = solved.content_bounds;
            self.draw(
                self.skin.render_title_bar(
                    title,
                    floating.is_frontmost,
                    self.direction,
                    px((header.width() - grip.width()) as f32),
                    &self.style,
                ),
                header,
                header,
            );
            self.resize_hit(ResizeControl::FloatingMove(floating.id), grip);
            if grip.width() > 0.0 {
                // A context trigger must survive even when no inline control fits.
                self.frame.floating_grips.push((floating.id, grip));
                let kind = MenuKind::FloatingGrip(floating.id);
                let workspace = self.workspace.clone();
                let session = self.session;
                self.draw(
                    div()
                        .size_full()
                        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                            workspace.update(cx, |ws, cx| {
                                Action::Menu(kind, grip).run(session, ws, window, cx);
                            });
                            cx.stop_propagation();
                        })
                        .into_any_element(),
                    grip,
                    grip,
                );
            }
            self.header_controls(
                &solved,
                header,
                SurfaceHitOwner::Floating(floating.id),
                buttons,
                &format!("floating-{}", floating.id.get()),
            );
        }
        let radius =
            ResolvedMetrics::radius(self.style.metrics.floating_radius, floating.outer_bounds);
        let rim = floating.outer_bounds.max().y() - floating.content_bounds.max().y();
        let inset = ResolvedMetrics::inner(radius, rim as f32);
        let bottom = floating.content_bounds.max().y()
            - f64::from(inset).min(floating.content_bounds.height() * 0.5);
        let body_clip = LogicalRect::new(
            clip.x(),
            clip.y(),
            clip.width(),
            (clip.max().y().min(bottom) - clip.y()).max(0.0),
        )
        .unwrap_or(clip);
        self.tree(
            &floating.tree,
            body_clip,
            SurfaceHitOwner::Floating(floating.id),
            None,
            overlay,
        );
        let border_width = px(self
            .workspace
            .read(self.cx)
            .core
            .config()
            .floating_border_width
            .max(0.0) as f32);
        if let Some(border) = self
            .skin
            .render_floating_border(floating, border_width, &self.style)
        {
            self.draw(border, floating.outer_bounds, plane);
        }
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
        let hit = self.hitbox(clip, HitboxBehavior::Normal);
        self.painting.floats.push((floating.id, hit));
    }
}

fn card_clip(bounds: LogicalRect, clip: LogicalRect) -> LogicalRect {
    bounds
        .inset(dockspace::EdgeInsets::uniform(2.0))
        .ok()
        .and_then(|inner| inner.intersect(clip))
        .unwrap_or(clip)
}

fn visible_drawers(
    layout: &SurfaceLayout,
    dragging: Option<DragSource>,
    island: bool,
) -> impl Iterator<Item = &SolvedEdgeDock> {
    layout.edge_docks.iter().filter(move |dock| {
        dock.is_island() == island
            && (dock.open || dock.collapsed_strip_bounds.is_some())
            && dragging != Some(DragSource::Root(dock.root))
    })
}

fn visible_floats(
    layout: &SurfaceLayout,
    dragging: Option<DragSource>,
) -> impl Iterator<Item = &SolvedFloating> {
    layout.contained.iter().filter(move |frame| {
        dragging != Some(DragSource::Floating(frame.id))
            && dragging != Some(DragSource::Root(frame.root))
    })
}

fn drawer_mode_control(
    ws: &DockWorkspace,
    surface: SurfaceId,
    dock: &SolvedEdgeDock,
) -> Option<Control> {
    if !dock.allow_mode_change {
        return None;
    }
    let committed = ws
        .core
        .edge_dock_mode(surface, dock.side)
        .unwrap_or(dock.mode);
    let (icon, label) = if committed == dockspace::EdgeDockMode::Island {
        (DockIcon::DockBack, ws.labels().dock_drawer.clone())
    } else {
        (DockIcon::Float, ws.labels().island_drawer.clone())
    };
    Some((icon, label, true, Action::DrawerMode(dock.side)))
}

fn floating_panel(floating: &SolvedFloating) -> Option<(NodeId, TabKey)> {
    match floating.title_target()? {
        dockspace::FloatingTitleTarget::Tab { tabs, key } => Some((tabs, key)),
        dockspace::FloatingTitleTarget::Pane(item) => floating
            .tree
            .panes
            .iter()
            .find(|p| p.item == item)
            .map(|pane| (pane.node, item.into())),
    }
}

fn floating_controls(
    ws: &DockWorkspace,
    floating: &SolvedFloating,
    labels: &DockSkinLabels,
    cx: &App,
) -> [Control; 3] {
    let source = DragSource::Floating(floating.id);
    let scope = CloseScope::Root(floating.root);
    [
        (
            DockIcon::DockBack,
            labels.dock_back.clone(),
            ws.core.policy().allow_docking && ws.core.can_drag(source).is_ok(),
            Action::DockBack(Some(floating.id)),
        ),
        (
            DockIcon::PopOut,
            labels.pop_out.clone(),
            ws.core.can_pop_out(source).is_ok() && ws.require_floatable(source, cx).is_ok(),
            Action::PopOut(source),
        ),
        (
            DockIcon::Close,
            labels.close.clone(),
            ws.can_close_scope(scope, cx),
            Action::Close(scope),
        ),
    ]
}

fn dirty_dot(style: &DockStyle) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        // Keep the same diameter in both an 8pt status slot and a full close slot.
        .child(
            div()
                .size(px(4.0))
                .rounded_full()
                .bg(style.theme.tabs.dirty_dot),
        )
        .into_any_element()
}

struct Tip {
    label: SharedString,
    style: Rc<DockStyle>,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| self.label.to_string())
            .px_2()
            .py_1()
            .rounded(px(self.style.metrics.popup_radius))
            .bg(self.style.theme.popups.tooltip_bg)
            .border_1()
            .border_color(self.style.theme.popups.tooltip_border)
            .text_color(self.style.theme.popups.tooltip_ink)
            .text_size(px(12.0))
            .child(self.label.clone())
    }
}

fn indicator_rect(
    metrics: &crate::DockChromeMetrics,
    bounds: LogicalRect,
    visible: LogicalRect,
) -> Option<LogicalRect> {
    let inset = f64::from(metrics.tab_indicator_inset_x);
    let height = f64::from(metrics.tab_indicator_thickness).min(bounds.height());
    let top = match metrics.tab_indicator_placement {
        TabIndicatorPlacement::None => return None,
        TabIndicatorPlacement::Top => bounds.y(),
        TabIndicatorPlacement::Bottom => bounds.max().y() - height,
    };
    LogicalRect::new(
        bounds.x() + inset,
        top,
        bounds.width() - 2.0 * inset,
        height,
    )
    .ok()?
    .intersect(visible)
}

fn control_bounds(bounds: LogicalRect, clip: LogicalRect) -> Option<(LogicalRect, LogicalRect)> {
    let inset_x = 1.0_f64.min(bounds.width() * 0.2);
    let inset_y = 3.0_f64.min(bounds.height() * 0.2);
    let rect = LogicalRect::new(
        bounds.x() + inset_x,
        bounds.y() + inset_y,
        bounds.width() - 2.0 * inset_x,
        bounds.height() - 2.0 * inset_y,
    )
    .ok()?;
    Some((rect, rect.intersect(clip)?))
}

type Control = (DockIcon, SharedString, bool, Action);

const DIRTY_STATUS: HeaderActionId = HeaderActionId::Custom(0);

fn solve_title(
    header: LogicalRect,
    direction: LayoutDirection,
    buttons: &[(HeaderActionId, Control)],
    dirty: bool,
    grip: f64,
) -> SolvedHeader {
    let status_width = if dirty { 16.0 } else { 0.0 };
    let width = ((header.width() - grip - status_width) / buttons.len().max(1) as f64)
        .clamp(MIN_TITLE_BUTTON_WIDTH, CONTROL_WIDTH);
    let slots = dirty
        .then_some(HeaderActionSlot::new(DIRTY_STATUS, status_width, 0))
        .into_iter()
        .chain(
            buttons
                .iter()
                .map(|(id, _)| HeaderActionSlot::new(*id, width, 1)),
        )
        .collect::<Vec<_>>();
    SolvedHeader::solve(header, direction, 0.0, grip, &[], &slots)
}

struct TabDetails {
    title: SharedString,
    tooltip: Option<SharedString>,
    label_width: f64,
    icon: Option<AnyElement>,
    close: bool,
    dirty: bool,
}

#[derive(Clone, Copy)]
struct TabAppearance {
    focused: bool,
    hovered: bool,
    dragging: bool,
    close_inset: f64,
}

fn tab_title(
    ws: &DockWorkspace,
    member: &TabMemberInfo,
    labels: &DockSkinLabels,
    cx: &App,
) -> SharedString {
    let title = if let Some(title) = &member.layout_title {
        title.clone().into()
    } else if let Some(item) = member.key.item() {
        ws.panel(item)
            .map_or_else(|| labels.missing_panel.clone(), |p| p.title(cx))
    } else {
        labels.layout.clone()
    };
    one_line(title)
}

fn one_line(label: SharedString) -> SharedString {
    if label.contains(['\r', '\n']) {
        label.replace(['\r', '\n'], " ").into()
    } else {
        label
    }
}

impl Painter<'_> {
    fn tabs(
        &mut self,
        tabs: &SolvedTabs,
        clip: LogicalRect,
        owner: SurfaceHitOwner,
        drawer: Option<&SolvedEdgeDock>,
        overlay: Option<&SolvedOverlay>,
    ) {
        let Some(header) = tabs.header_bounds else {
            return;
        };
        let Some(header_clip) = header.intersect(clip) else {
            return;
        };
        self.frame.has_tab_header = true;
        self.draw(self.skin.render_tab_bar(&self.style), header, header_clip);
        let ws = self.workspace.read(self.cx);
        let focused = self.focused_node == Some(tabs.node);
        let hovered = ws.hovered_tab(self.session.stamp);
        let source = ws.core.active_drag_source();
        let active = tabs
            .selected
            .and_then(TabKey::item)
            .and_then(|item| ws.panel(item));
        let mut buttons = Vec::new();
        if let Some(dock) = drawer.filter(|dock| dock.can_collapse()) {
            buttons.push((
                edge_icon(dock.physical_side, true),
                self.style.labels.collapse_drawer.clone(),
                true,
                Action::Drawer(dock.side),
            ));
        }
        if let Some(dock) = drawer {
            buttons.extend(drawer_mode_control(ws, self.session.stamp.surface, dock));
        }
        if ws.is_pop_out(self.session.stamp.surface) {
            buttons.push((
                DockIcon::DockBack,
                self.style.labels.dock_back_to_main.clone(),
                ws.core.can_dock_back(self.session.stamp.surface).is_ok(),
                Action::DockBack(None),
            ));
        }
        if ws.core.can_unzoom(self.session.stamp.surface) {
            buttons.push((
                DockIcon::Minimize,
                self.style.labels.unzoom.clone(),
                true,
                Action::Unzoom,
            ));
        } else if ws.can_zoom(self.session.stamp.surface, tabs.node, self.cx) {
            buttons.push((
                DockIcon::Maximize,
                self.style.labels.zoom.clone(),
                true,
                Action::ToggleZoom(tabs.node),
            ));
        }
        if let Some(key) = tabs.selected {
            buttons.push((
                DockIcon::Ellipsis,
                self.style.labels.panel_actions.clone(),
                true,
                Action::Menu(MenuKind::Actions(tabs.node, key), header),
            ));
        }
        let font = self.window.text_style().font();
        let text = self.window.text_system();
        let style = self.style.clone();
        let font_size = px(style.metrics.tab_font_size);
        let mut details: BTreeMap<_, _> = tabs
            .members
            .iter()
            .filter(|m| m.visible)
            .map(|member| {
                let panel = member.key.item().and_then(|item| ws.panel(item));
                let icon = match member.key {
                    TabKey::Item(_) => panel.as_ref().and_then(|panel| panel.tab_icon(self.cx)),
                    TabKey::Layout(_) => {
                        Some(DockIcon::LayoutGrid.render(style.theme.tabs.inactive_ink))
                    }
                };
                let title = tab_title(ws, member, &self.style.labels, self.cx);
                let run = TextRun {
                    len: title.len(),
                    font: gpui::Font {
                        weight: style.metrics.tab_weight(member.selected),
                        ..font.clone()
                    },
                    color: style.theme.tabs.active_ink,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let width = f64::from(
                    text.shape_line(title.clone(), font_size, &[run], None)
                        .width,
                );
                // Account for the selected tab's side borders.
                let label_width = width.ceil() + 2.0;
                (
                    member.key,
                    TabDetails {
                        title,
                        tooltip: member
                            .layout_title
                            .as_ref()
                            .map(|title| SharedString::from(title.clone()))
                            .or_else(|| {
                                panel.as_ref().and_then(|panel| panel.tab_tooltip(self.cx))
                            }),
                        label_width,
                        icon,
                        close: ws.can_close_scope(member.key.close_scope(), self.cx),
                        dirty: ws.tab_is_dirty(member.key, self.cx),
                    },
                )
            })
            .collect();
        let can_drag_group = ws.core.can_drag(DragSource::Tabs(tabs.node)).is_ok();
        let (offset, selection, reveal) = ws.tab_scroll(tabs.node, &tabs.members);
        let toolbar = active.map_or_else(Vec::new, |panel| {
            panel.toolbar_buttons(self.window, self.cx)
        });
        let config = style.metrics.tab_strip;
        let mut toolbar: Vec<_> = toolbar.into_iter().map(Some).collect();
        let mut slots: Vec<_> = (0..toolbar.len())
            .map(|index| {
                HeaderActionSlot::new(HeaderActionId::Custom(index as u32), CONTROL_WIDTH, 10)
            })
            .collect();
        let mut controls = BTreeMap::new();
        for button in buttons {
            let (id, priority) = match button.3 {
                Action::Drawer(_) => (HeaderActionId::CollapseDrawer, 90),
                Action::DrawerMode(_) => (HeaderActionId::Pin, 80),
                Action::DockBack(_) => (HeaderActionId::DockBack, 70),
                Action::Unzoom | Action::ToggleZoom(_) => (HeaderActionId::Zoom, 50),
                Action::Menu(..) => (HeaderActionId::PaneMenu, 255),
                _ => unreachable!("unsupported tab header action"),
            };
            slots.push(HeaderActionSlot::new(id, CONTROL_WIDTH, priority));
            controls.insert(id, button);
        }

        let direction = self.direction;
        let solve = |slots: &[HeaderActionSlot], offset| {
            TabStripRequest::new(header, &tabs.members)
                .direction(direction)
                .config(config)
                .scroll_offset(offset)
                .trailing_actions(slots)
                .solve(|member| {
                    let detail = &details[&member.key];
                    let measurement = TabMeasurement::new(detail.label_width)
                        .with_leading(if detail.icon.is_some() { 16.0 } else { 0.0 })
                        .with_closable(detail.close);
                    if detail.dirty && config.close_button_extent <= 0.0 {
                        measurement.with_status(8.0)
                    } else {
                        measurement.with_reserve_trailing_slot(detail.dirty)
                    }
                })
        };
        let list = (
            DockIcon::ChevronsUpDown,
            style.labels.tab_list.clone(),
            true,
            Action::Menu(MenuKind::Tabs(tabs.node), header),
        );
        let mut strip = solve(&slots, offset);
        if details.len() >= 2 && strip.max_scroll_offset == 0.0 {
            let id = HeaderActionId::TabList;
            slots.insert(toolbar.len(), HeaderActionSlot::new(id, CONTROL_WIDTH, 1));
            let wide = solve(&slots, offset);
            if wide.max_scroll_offset == 0.0
                && wide.overflow_menu.is_none()
                && wide.visible_action_bounds(id, header_clip).is_some()
            {
                controls.insert(id, list.clone());
                strip = wide;
            } else {
                slots.remove(toolbar.len());
            }
        }
        if reveal
            && strip.viewport.width() > 0.0
            && let Some(key) = tabs.selected
        {
            let next = strip.ensure_tab_visible(key);
            if (next - strip.scroll_offset).abs() > f64::EPSILON {
                strip = solve(&slots, next);
            }
        }
        let viewport = strip.viewport;
        let rtl = direction == LayoutDirection::Rtl;
        for bounds in [strip.leading_band(), strip.trailing_band()]
            .into_iter()
            .flatten()
            .filter_map(|b| b.intersect(header_clip))
        {
            self.frame.controls.push(LayerHit { bounds, owner });
        }
        let id = format!("tabs-{}", tabs.node.get());
        for slot in &strip.trailing_actions {
            let key = format!("{id}-{:?}", slot.id);
            if let Some(control) = controls.remove(&slot.id) {
                self.header_button(key, control, slot.bounds, header_clip);
            } else if let HeaderActionId::Custom(index) = slot.id
                && let Some(element) = toolbar[index as usize].take()
            {
                self.header_toolbar(key, element, slot.bounds, header_clip);
            }
        }
        if let Some(bounds) = strip.overflow_menu {
            self.header_button(format!("{id}-list"), list, bounds, header_clip);
        }
        for (backward, bounds, enabled, label) in [
            (
                true,
                strip.scroll_backward,
                strip.can_scroll_backward,
                &style.labels.scroll_backward,
            ),
            (
                false,
                strip.scroll_forward,
                strip.can_scroll_forward,
                &style.labels.scroll_forward,
            ),
        ] {
            if let Some(bounds) = bounds {
                let icon = if backward == rtl {
                    DockIcon::ChevronRight
                } else {
                    DockIcon::ChevronLeft
                };
                let delta = viewport.width() * if backward { -0.8 } else { 0.8 };
                self.header_button(
                    format!("{id}-scroll-{backward}"),
                    (
                        icon,
                        label.clone(),
                        enabled,
                        Action::Scroll(tabs.node, delta, strip.max_scroll_offset),
                    ),
                    bounds,
                    header_clip,
                );
            }
        }
        let Some(strip_clip) = viewport.intersect(header_clip) else {
            return;
        };
        self.workspace.update(self.cx, |ws, _| {
            ws.sync_scroll(tabs.node, strip.scroll_offset, selection);
        });
        let mut previous_inactive = false;
        for tab in &strip.tabs {
            let Some(mut detail) = details.remove(&tab.key) else {
                continue;
            };
            let Some(visible) = tab.visible_bounds.intersect(strip_clip) else {
                continue;
            };
            let key = tab.key;
            if matches!(key, TabKey::Layout(_)) {
                let text = tab.text_layout_bounds();
                let left = if direction == LayoutDirection::Rtl {
                    text.max().x() - detail.label_width
                } else {
                    text.x()
                };
                let clipped = detail.label_width > text.width()
                    || left < visible.x()
                    || left + detail.label_width > visible.max().x();
                if !clipped {
                    detail.tooltip = None;
                }
            }
            let node = tabs.node;
            let is_hovered = hovered == Some((node, key));
            let dragging = matches!(source,
                Some(DragSource::Tab { tabs, key: dragged }) if tabs == node && dragged == key)
                || source == Some(DragSource::Tabs(node));
            self.tab(
                node,
                tab,
                detail,
                visible,
                TabAppearance {
                    focused,
                    hovered: is_hovered,
                    dragging,
                    close_inset: effective_close_inset(config.tab_horizontal_padding),
                },
            );
            if previous_inactive && !tab.selected {
                let leading = match self.direction {
                    LayoutDirection::Ltr => tab.full_bounds.x(),
                    LayoutDirection::Rtl => tab.full_bounds.max().x() - 1.0,
                };
                if let Ok(divider) = LogicalRect::new(
                    leading,
                    header.y() + f64::from(style.metrics.tab_divider_inset_y),
                    1.0,
                    (header.height() - 2.0 * f64::from(style.metrics.tab_divider_inset_y)).max(0.0),
                ) {
                    self.draw(
                        div()
                            .size_full()
                            .bg(style.theme.tabs.divider)
                            .into_any_element(),
                        divider,
                        visible,
                    );
                }
            }
            previous_inactive = !tab.selected;
            if !tab.selected
                && let Some(dwell) = overlay
                    .and_then(|overlay| overlay.hovered_tab_dwell)
                    .filter(|dwell| dwell.tabs_node == node && dwell.tab == key)
            {
                let width = visible.width() * f64::from(dwell.progress);
                let x = if direction == LayoutDirection::Ltr {
                    visible.x()
                } else {
                    visible.max().x() - width
                };
                if let Ok(mark) = LogicalRect::new(x, visible.max().y() - 2.0, width, 2.0) {
                    self.draw(
                        div()
                            .size_full()
                            .bg(style.theme.overlays.tab_dwell_bar)
                            .into_any_element(),
                        mark,
                        visible,
                    );
                }
            }
        }
        if tabs.selected.is_some() && (focused || style.metrics.show_unfocused_tab_indicator) {
            let span = match style.metrics.tab_indicator_scope {
                TabIndicatorScope::ActiveTab => strip
                    .tabs
                    .iter()
                    .find(|tab| tab.selected)
                    .map(|tab| (tab.full_bounds, tab.visible_bounds)),
                TabIndicatorScope::TabBar => Some((header, header_clip)),
            };
            if let Some((bounds, visible)) = span
                && let Some(rect) = indicator_rect(&style.metrics, bounds, visible)
            {
                let color = if focused {
                    style.theme.tabs.active_indicator
                } else {
                    style.theme.tabs.unfocused_indicator
                };
                self.fill(color, rect, header_clip);
            }
        }
        if let Some(space) = strip
            .trailing_space
            .and_then(|space| space.intersect(strip_clip))
        {
            self.tab_target(tabs.node, TabPressPart::Header(tabs.selected), space);
            self.draw(
                div()
                    .size_full()
                    .when(can_drag_group, |el| el.cursor(CursorStyle::OpenHand))
                    .into_any_element(),
                space,
                space,
            );
        }
        let hitbox = self.hitbox(strip_clip, HitboxBehavior::Normal);
        self.frame.tabs.push(TabBar {
            node: tabs.node,
            owner,
            clip: strip_clip,
            hitbox,
            strip,
        });
    }

    fn tab(
        &mut self,
        node: NodeId,
        tab: &SolvedTabItem,
        detail: TabDetails,
        visible: LogicalRect,
        appearance: TabAppearance,
    ) {
        let TabAppearance {
            focused,
            hovered,
            dragging,
            close_inset: inset,
        } = appearance;
        let session = self.session;
        let stamp = session.stamp;
        let key = tab.key;
        let opacity = if dragging {
            self.style.theme.tabs.dragging_opacity
        } else {
            1.0
        };
        let status = tab.status_slot();
        let trailing = if let Some(slot) = status {
            slot.layout_bounds.width() + self.style.metrics.tab_strip.status_slot_spacing
        } else {
            tab.trailing_slot()
                .map_or(0.0, |slot| slot.layout_bounds.width())
        };
        let content = self.skin.render_tab(
            TabChrome {
                title: detail.title,
                icon: detail.icon,
                selected: tab.selected,
                focused,
                hovered,
                direction: self.direction,
                close_extent: px(trailing as f32),
            },
            &self.style,
        );
        self.tab_target(node, TabPressPart::Body(key), visible);
        let open_menu = self.workspace.clone();
        let middle = self.workspace.clone();
        let element = div()
            .id(SharedString::from(format!("tab-{node:?}-{key:?}")))
            .size_full()
            .overflow_hidden()
            .opacity(opacity)
            .cursor_pointer()
            .child(content)
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                open_menu.update(cx, |ws, cx| {
                    if session.matches(ws, window)
                        && let Some(anchor) = ws.menu_anchor(stamp, event.position)
                    {
                        ws.focus_node(stamp.surface, node, cx);
                        Action::Menu(MenuKind::Context(node, key), anchor)
                            .run(session, ws, window, cx);
                    }
                });
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                let closed = middle.update(cx, |ws, cx| {
                    if !session.matches(ws, window) || ws.has_active_gesture() {
                        return false;
                    }
                    Action::Close(key.close_scope()).run(session, ws, window, cx);
                    true
                });
                if closed {
                    cx.stop_propagation();
                }
            })
            .when_some(detail.tooltip, |el, tooltip| {
                let style = self.style.clone();
                el.tooltip(move |_, cx| {
                    cx.new(|_| Tip {
                        label: tooltip.clone(),
                        style: style.clone(),
                    })
                    .into()
                })
            });
        self.draw(element.into_any_element(), tab.full_bounds, visible);

        if let Some(slot) = status {
            if let Some(clip) = slot.clipped_to(visible) {
                self.draw(dirty_dot(&self.style), slot.layout_bounds, clip);
            }
            return;
        }
        let show_dirty = detail.dirty && (!hovered || !detail.close);
        let show_close = detail.close && (tab.selected || hovered) && !show_dirty;
        let slot = if show_close {
            tab.close_slot()
        } else if show_dirty {
            tab.trailing_slot()
        } else {
            None
        };
        let Some(slot) = slot else {
            return;
        };
        let full = slot.layout_bounds;
        let Ok(bounds) = LogicalRect::new(
            full.x(),
            full.y() + inset,
            full.width(),
            (full.height() - 2.0 * inset).max(0.0),
        ) else {
            return;
        };
        let Some(clip) = slot
            .clipped_to(visible)
            .and_then(|rect| bounds.intersect(rect))
        else {
            return;
        };
        let id = format!("tab-slot-{node:?}-{key:?}");
        let slot = if show_close {
            if !slot.is_center_visible_in(clip) {
                return;
            }
            self.tab_target(node, TabPressPart::Close(key), clip);
            self.button(
                id.clone().into(),
                Some(self.style.labels.close.clone()),
                self.skin.render_control(DockIcon::Close, true, &self.style),
                true,
                Action::Close(key.close_scope()),
            )
        } else {
            dirty_dot(&self.style)
        };
        let slot = div().size_full().child(slot);
        let slot = if detail.dirty {
            slot.with_animation(
                SharedString::from(format!("{id}-{show_close}")),
                Animation::new(Duration::from_millis(90)),
                move |el, progress| el.opacity(opacity * (0.25 + 0.75 * progress)),
            )
            .into_any_element()
        } else {
            slot.opacity(opacity).into_any_element()
        };
        self.draw(slot, bounds, clip);
    }

    fn header_controls(
        &mut self,
        solved: &SolvedHeader,
        clip: LogicalRect,
        owner: SurfaceHitOwner,
        buttons: Vec<(HeaderActionId, Control)>,
        id: &str,
    ) {
        for slot in &solved.trailing_actions {
            if let Some(bounds) = solved.visible_action_bounds(slot.id, clip) {
                self.frame.controls.push(LayerHit { bounds, owner });
                if slot.id == DIRTY_STATUS {
                    self.draw(dirty_dot(&self.style), slot.bounds, bounds);
                }
            }
        }
        for (action, button) in buttons {
            if let Some(bounds) = solved.action_bounds(action) {
                self.header_button(format!("{id}-{action:?}"), button, bounds, clip);
            }
        }
    }

    fn header_toolbar(
        &mut self,
        id: String,
        element: AnyElement,
        bounds: LogicalRect,
        clip: LogicalRect,
    ) {
        if let Some((rect, clip)) = control_bounds(bounds, clip) {
            self.draw(
                div()
                    .id(SharedString::from(id))
                    .size_full()
                    .overflow_hidden()
                    .child(element)
                    .into_any_element(),
                rect,
                clip,
            );
        }
    }

    fn header_button(
        &mut self,
        id: String,
        control: Control,
        bounds: LogicalRect,
        clip: LogicalRect,
    ) {
        if let Some((rect, clip)) = control_bounds(bounds, clip) {
            let (icon, label, enabled, mut action) = control;
            if let Action::Menu(kind, _) = action {
                let hit = self.hitbox(clip, HitboxBehavior::Normal);
                self.frame.menu_anchors.push((kind, clip, hit));
                action = Action::Menu(kind, clip);
            }
            let el = self.button(
                id.into(),
                Some(label),
                self.skin.render_control(icon, enabled, &self.style),
                enabled,
                action,
            );
            self.draw(el, rect, clip);
        }
    }

    fn button(
        &self,
        id: SharedString,
        label: Option<SharedString>,
        element: AnyElement,
        enabled: bool,
        action: Action,
    ) -> AnyElement {
        let ws = self.workspace.clone();
        let session = self.session;
        self.click_button(id, label, element, enabled, move |window, cx| {
            ws.update(cx, |ws, cx| action.run(session, ws, window, cx));
        })
    }

    fn click_button(
        &self,
        id: SharedString,
        label: Option<SharedString>,
        element: AnyElement,
        enabled: bool,
        activate: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let style = self.style.clone();
        let ring = style.theme.surfaces.focus_ring;
        let mut control = div()
            .id(id)
            .role(Role::Button)
            .size_full()
            .overflow_hidden()
            .child(element)
            .when_some(label.clone(), gpui::StatefulInteractiveElement::aria_label);
        if enabled {
            control = control
                .when(label.is_some(), |el| {
                    el.focusable()
                        .tab_stop(true)
                        .focus_visible(move |style| style.bg(ring.opacity(0.18)))
                })
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    activate(window, cx);
                    cx.stop_propagation();
                });
        }
        control
            .when_some(label, |el, label| {
                el.tooltip(move |_, cx| {
                    cx.new(|_| Tip {
                        label: label.clone(),
                        style: style.clone(),
                    })
                    .into()
                })
            })
            .into_any_element()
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
        let session = ws.window_session(self.stamp);
        let (skin, style, direction) = (ws.skin.clone(), ws.style.clone(), ws.direction);
        let surface = self.stamp.surface;
        let (focused_node, focused_item) = if window.is_window_active() {
            let item = ws
                .focused_item(window, cx)
                .or_else(|| ws.focused_pane(surface));
            let node = item
                .and_then(|item| layout.pane(item))
                .and_then(|pane| pane.tabs_node)
                .or_else(|| ws.focused_node(surface));
            (node, item)
        } else {
            (None, None)
        };
        let scale = window.scale_factor();
        let viewport = window.viewport_size();
        let (painting, frame) = window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let mut painter = Painter {
                window,
                cx,
                skin,
                style,
                focused_node,
                focused_item,
                direction,
                workspace: &self.workspace,
                session,
                painting: Painting {
                    session: Some(session),
                    animation: layout.motion_active
                        || layout.overlay.as_ref().is_some_and(|overlay| {
                            overlay
                                .hovered_tab_dwell
                                .is_some_and(|dwell| dwell.progress < 1.0)
                        }),
                    ..Painting::default()
                },
                frame: FrameGeometry {
                    bounds,
                    viewport,
                    scale,
                    mounted: BTreeSet::new(),
                    focus: self.focus.clone(),
                    surface: self.stamp.surface,
                    tabs: Vec::new(),
                    has_tab_header: false,
                    menu_anchors: Vec::new(),
                    floating_grips: Vec::new(),
                    planes: Vec::new(),
                    guides: Vec::new(),
                    controls: Vec::new(),
                },
            };
            painter.compose(&layout);
            (painter.painting, painter.frame)
        });
        if !session.matches(self.workspace.read(cx), window) {
            return Painting::default();
        }
        self.workspace
            .update(cx, |ws, cx| ws.record_frame(self.stamp, frame, window, cx));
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
        let Some(session) = painting
            .session
            .filter(|session| session.matches(self.workspace.read(cx), window))
        else {
            return;
        };
        self.workspace.update(cx, |ws, cx| {
            if ws.chrome_pointer == Some(self.stamp) {
                track_chrome_hover(
                    ws,
                    self.stamp,
                    &painting.resize,
                    window.mouse_position(),
                    window,
                    cx,
                );
            }
        });
        self.install_input(painting, session, window);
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
    fn install_input(&self, painting: &Painting, session: WindowSession, window: &mut Window) {
        let ws = self.workspace.clone();
        let stamp = self.stamp;
        window.on_key_event(move |event: &KeyDownEvent, phase, window, cx| {
            let key = &event.keystroke;
            if phase != DispatchPhase::Bubble
                || !session.matches(ws.read(cx), window)
                || !matches!(key.key.as_str(), "w" | "tab")
                || !(key.modifiers.control || key.modifiers.platform)
            {
                return;
            }
            let focused_item = ws.read(cx).focused_item(window, cx);
            if ws.update(cx, |ws, cx| {
                ws.handle_shortcut(stamp, key, focused_item, window, cx)
            }) {
                cx.stop_propagation();
            }
        });
        let ws = self.workspace.clone();
        let stamp = self.stamp;
        let resize = painting.resize.clone();
        let floats = painting.floats.clone();
        let panes = painting.panes.clone();
        let tab_targets = painting.tab_targets.clone();
        let popup = painting.popup;
        let focus = self.focus.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let started = ws.update(cx, |ws, cx| {
                if !session.matches(ws, window) {
                    return false;
                }
                ws.tab_press = None;
                let previous = ws.last_tab_click.take();
                if event.button == MouseButton::Left
                    && ws.frame(stamp).is_some_and(|frame| {
                        frame
                            .menu_anchors
                            .iter()
                            .any(|(_, _, hit)| hit.is_hovered_at(event.position, window))
                    })
                {
                    // A mouse-opened menu restores the focus from before the trigger was pressed.
                    window.prevent_default();
                }
                if let Some(menu) = ws.menu.as_ref().filter(|menu| menu.session.stamp == stamp) {
                    if popup.is_some_and(|(bounds, _)| bounds.contains(&event.position)) {
                        return false;
                    }
                    if event.button == MouseButton::Left
                        && ws.frame(stamp).is_some_and(|frame| {
                            local_point(event.position, frame.bounds.origin)
                                .is_some_and(|at| menu.on_trigger(frame, at))
                        })
                    {
                        return false;
                    }
                    ws.dismiss_menu(window, cx);
                }
                if event.button == MouseButton::Left
                    && let Some(control) = resize_at(&resize, event.position, |hit| {
                        hit.is_hovered_at(event.position, window)
                    })
                {
                    return ws.begin_resize(stamp, control, event, cx).is_ok();
                }
                if matches!(event.button, MouseButton::Left | MouseButton::Right) {
                    if let Some((node, item, _)) = panes
                        .iter()
                        .rev()
                        .find(|(_, _, hit)| hit.is_hovered_at(event.position, window))
                    {
                        if ws
                            .focused_item(window, cx)
                            .is_some_and(|focused| focused != *item)
                            && let Some(frame) = ws.mounted_frame(stamp, window)
                        {
                            frame.focus.focus(window, cx);
                        } else {
                            focus_surface_if_needed(ws, stamp, window, cx);
                        }
                        ws.focus_pane(stamp.surface, *node, *item, cx);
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
                }
                if event.button == MouseButton::Left
                    && let Some((target, _)) = tab_targets
                        .iter()
                        .rev()
                        .find(|(_, hit)| hit.is_hovered_at(event.position, window))
                    && target.is_live(ws, window)
                {
                    let source = match target.part {
                        TabPressPart::Body(key) => Some(DragSource::Tab {
                            tabs: target.node,
                            key,
                        }),
                        TabPressPart::Header(_) => Some(DragSource::Tabs(target.node)),
                        TabPressPart::Close(_) => None,
                    };
                    if let Some(source) = source {
                        let _ = ws.arm_drag(stamp.surface, source, event.position, window, cx);
                    }
                    ws.tab_press = Some(TabPress {
                        target: *target,
                        start: event.position,
                        double_click: event.click_count == 2
                            && target.part != TabPressPart::Header(None)
                            && previous.is_some_and(|click| {
                                target.accepts_second_click(click.target)
                                    && click.stationary(event.position)
                            }),
                    });
                    return true;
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
        let resize = painting.resize.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture && session.matches(ws.read(cx), window) {
                ws.update(cx, |ws, cx| {
                    ws.pointer_move(stamp, event, window, cx);
                    ws.chrome_pointer = Some(stamp);
                    track_chrome_hover(ws, stamp, &resize, event.position, window, cx);
                });
            }
        });
        let ws = self.workspace.clone();
        window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture && session.matches(ws.read(cx), window) {
                ws.update(cx, |ws, cx| {
                    if ws.chrome_pointer == Some(stamp) {
                        ws.chrome_pointer = None;
                    }
                    if ws
                        .tab_press
                        .is_some_and(|press| press.target.stamp == stamp)
                    {
                        ws.tab_press = None;
                    }
                    if ws
                        .last_tab_click
                        .is_some_and(|click| click.target.stamp == stamp)
                    {
                        ws.last_tab_click = None;
                    }
                    ws.hover_chrome(stamp, None, None, cx);
                    ws.clear_external_hover(stamp, cx);
                });
            }
        });
        let ws = self.workspace.clone();
        window.on_mouse_event(move |event: &FileDropEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && session.matches(ws.read(cx), window)
                && matches!(event, FileDropEvent::Exited | FileDropEvent::Ended)
            {
                ws.update(cx, |ws, cx| ws.clear_external_hover(stamp, cx));
            }
        });
        let ws = self.workspace.clone();
        let resize = painting.resize.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture && session.matches(ws.read(cx), window) {
                let consumed = ws.update(cx, |ws, cx| {
                    let press = ws.tab_press.take_if(|press| press.target.stamp == stamp);
                    let consumed = ws.pointer_up(stamp, event, window, cx);
                    if let Some(press) = press
                        && !consumed
                        && event.button == MouseButton::Left
                        && press.stationary(event.position)
                        && press.target.is_live(ws, window)
                    {
                        finish_tab_press(session, ws, press, window, cx);
                    }
                    ws.chrome_pointer = Some(stamp);
                    track_chrome_hover(ws, stamp, &resize, event.position, window, cx);
                    consumed || press.is_some()
                });
                if consumed {
                    cx.stop_propagation();
                }
            }
        });
        let ws = self.workspace.clone();
        window.on_modifiers_changed(move |event, window, cx| {
            if !session.matches(ws.read(cx), window) {
                return;
            }
            ws.update(cx, |ws, cx| {
                ws.modifiers_changed(stamp, event.modifiers, window, cx);
            });
        });
        let ws = self.workspace.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || !session.matches(ws.read(cx), window) {
                return;
            }
            let handled = ws.update(cx, |ws, cx| {
                ws.chrome_pointer = Some(stamp);
                if ws.blocks_canvas_input(stamp) {
                    return true;
                }
                if let Some((bounds, max_scroll)) = popup
                    && bounds.contains(&event.position)
                    && let Some(menu) = ws.menu.as_mut().filter(|menu| menu.session.stamp == stamp)
                {
                    menu.scroll = (menu.scroll - f64::from(event.delta.pixel_delta(px(24.0)).y))
                        .clamp(0.0, max_scroll);
                    cx.notify();
                    return true;
                }
                if let Some((bar, delta)) = ws
                    .frame(stamp)
                    .and_then(|frame| frame.wheel_scroll(event, window))
                {
                    return ws.scroll_tabs(bar.node, delta, bar.strip.max_scroll_offset, cx);
                }
                false
            });
            if handled {
                cx.stop_propagation();
            }
        });
        let ws = self.workspace.clone();
        window.on_mouse_event(move |_: &PinchEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && session.matches(ws.read(cx), window)
                && ws.read(cx).blocks_canvas_input(stamp)
            {
                cx.stop_propagation();
            }
        });
    }
}

fn finish_tab_press(
    session: WindowSession,
    ws: &mut DockWorkspace,
    press: TabPress,
    window: &mut Window,
    cx: &mut Context<DockWorkspace>,
) {
    let TabTarget { stamp, node, part } = press.target;
    if let TabPressPart::Close(key) = part
        && !press.double_click
    {
        Action::Close(key.close_scope()).run(session, ws, window, cx);
        return;
    }
    if let TabPressPart::Body(key) | TabPressPart::Close(key) = part {
        if ws
            .focused_item(window, cx)
            .is_some_and(|focused| key != TabKey::Item(focused))
            && let Some(frame) = ws.mounted_frame(stamp, window)
        {
            frame.focus.focus(window, cx);
        } else {
            focus_surface_if_needed(ws, stamp, window, cx);
        }
        if ws.select_tab(node, key, cx).is_err() {
            return;
        }
    } else {
        focus_surface_if_needed(ws, stamp, window, cx);
        ws.focus_node(stamp.surface, node, cx);
    }
    if press.double_click {
        ws.toggle_zoom(stamp.surface, node, cx);
    } else {
        ws.last_tab_click = Some(press);
    }
}

fn focus_surface_if_needed(ws: &DockWorkspace, stamp: Stamp, window: &mut Window, cx: &mut App) {
    if let Some(frame) = ws.mounted_frame(stamp, window)
        && !frame.focus.contains_focused(window, cx)
    {
        frame.focus.focus(window, cx);
    }
}

fn track_chrome_hover(
    ws: &mut DockWorkspace,
    stamp: Stamp,
    resize: &[(ResizeControl, Hitbox)],
    at: Point<Pixels>,
    window: &Window,
    cx: &mut Context<DockWorkspace>,
) {
    if ws.blocks_canvas_input(stamp) {
        return;
    }
    let tab = ws
        .frame(stamp)
        .and_then(|frame| frame.hovered_tab(at, |hit| hit.is_hovered(window)));
    let target =
        resize_at(resize, at, |hit| hit.is_hovered(window)).and_then(ResizeControl::hover_target);
    ws.hover_chrome(stamp, tab, target, cx);
}

fn resize_at(
    controls: &[(ResizeControl, Hitbox)],
    at: Point<Pixels>,
    is_hovered: impl Fn(&Hitbox) -> bool,
) -> Option<&ResizeControl> {
    controls
        .iter()
        .rev()
        .find(|(_, hit)| {
            hit.bounds.contains(&at) && hit.content_mask.bounds.contains(&at) && is_hovered(hit)
        })
        .map(|(control, _)| control)
}
