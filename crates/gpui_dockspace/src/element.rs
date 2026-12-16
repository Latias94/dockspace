use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use dockspace::{
    ActiveResizeTarget, CloseScope, DockSide, DragSource, DropZone, FloatingId, ItemId,
    LayoutDirection, LogicalPoint, LogicalRect, NodeId, SolvedEdgeDock, SolvedFloating,
    SolvedOverlay, SolvedTabs, SolvedTree, SurfaceHitOwner, SurfaceId, SurfaceLayout, TabDropSlot,
    TabKey, TabMemberInfo,
};
use dockspace_chrome::{
    SolvedTabItem, SolvedTabStrip, TabStripDropHit, TabStripHit, effective_close_inset,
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

use crate::multiview_bridge::Stamp;
use crate::skin::edge_icon;
use crate::workspace::{ResizeControl, ResizeHover, TabPress, TabPressPart, TabTarget, tab_scope};
use crate::{
    DockChromeSkin, DockHint, DockIcon, DockSkinLabels, DockTheme, DockWorkspace,
    EdgeDockStripContext, TabChrome,
};

mod menu;
mod overlay;
use menu::MenuKind;
pub(crate) use menu::{Menu, intercept_menu_key};

const CONTROL_WIDTH: f64 = 26.0;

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
    pub(crate) scale: f32,
    pub(crate) mounted: BTreeSet<ItemId>,
    pub(crate) focus: FocusHandle,
    pub(crate) tabs: Vec<TabBar>,
    menu_anchors: Vec<(MenuKind, LogicalRect, Hitbox)>,
    surface: SurfaceId,
    planes: Vec<DropPlane>,
    guides: Vec<LayerHit>,
    controls: Vec<LayerHit>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DropHit {
    Gap(TabDropSlot),
    Blocked,
    // Outside the header, eligible for content docking.
    Outside,
}

impl FrameGeometry {
    pub(crate) fn drop_at(&self, at: Point<Pixels>, window: &Window) -> DropHit {
        let Some(plane) = self.planes.iter().rev().find(|plane| {
            plane.hitbox.bounds.contains(&at) && plane.hitbox.content_mask.bounds.contains(&at)
        }) else {
            return DropHit::Blocked;
        };
        if !plane.hitbox.is_hovered_at(at, window) {
            return DropHit::Blocked;
        }
        let Some(local) = local_point(at, self.bounds.origin) else {
            return DropHit::Blocked;
        };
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
        match bar.strip.drop_hit_at(local) {
            TabStripDropHit::Gap { index, hovered } => DropHit::Gap(TabDropSlot {
                surface: self.surface,
                tabs_node: bar.node,
                index,
                hovered_tab: hovered.filter(|key| {
                    bar.strip
                        .tabs
                        .iter()
                        .any(|tab| tab.key == *key && !tab.selected)
                }),
            }),
            TabStripDropHit::Blocked => DropHit::Blocked,
            TabStripDropHit::Outside => DropHit::Outside,
        }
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
        let viewport = bar.clip;
        let band = (viewport.width() * 0.25).min(24.0);
        if band <= 0.0 || bar.strip.max_scroll_offset <= 0.0 {
            return None;
        }
        let start = at.x() - viewport.x();
        let end = viewport.max().x() - at.x();
        let step = if start < band {
            -(1.0 - start / band) * 14.0
        } else if end < band {
            (1.0 - end / band) * 14.0
        } else {
            return None;
        };
        let step = if bar.strip.direction == LayoutDirection::Rtl {
            -step
        } else {
            step
        };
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
    Drawer(DockSide),
    DrawerMode(DockSide),
    Menu(MenuKind, LogicalRect),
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
            ws.dismiss_menu(window, cx);
        }
        match *self {
            Self::Select(node, key) => {
                ws.reveal_selected_tab(node);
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
                    ws.menu = Some(Menu::open(stamp, kind, anchor, window, cx));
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
            stamp: self.stamp,
            node,
            part,
        };
        let hitbox = self.hitbox(bounds, HitboxBehavior::Normal);
        self.painting.tab_targets.push((target, hitbox));
    }

    fn compose(&mut self, layout: &SurfaceLayout) {
        let plane = layout.bounds;
        // Each layer's drop hitbox goes behind its own panes as well as layers drawn above it.
        let dragging = self.workspace.read(self.cx).core.active_drag_source();
        self.draw(
            div().size_full().bg(self.theme.surface).into_any_element(),
            plane,
            plane,
        );
        self.drop_plane(plane, SurfaceHitOwner::Main, HitboxBehavior::Normal);
        for dock in visible_drawers(layout, dragging, false) {
            self.drawer(dock, layout);
        }
        if let Some(tree) = &layout.main {
            self.tree(
                tree,
                layout.main_bounds,
                SurfaceHitOwner::Main,
                None,
                layout.overlay.as_ref(),
            );
        } else {
            self.draw(
                self.skin
                    .render_hint(DockHint::EmptySurface, &self.labels, self.theme),
                layout.main_bounds,
                plane,
            );
        }
        self.layer_overlays(layout, SurfaceHitOwner::Main, layout.main_bounds);
        for dock in visible_drawers(layout, dragging, true) {
            self.drawer(dock, layout);
        }
        for floating in visible_floats(layout, dragging) {
            self.floating(floating, layout.padded_bounds, layout.overlay.as_ref());
            self.layer_overlays(
                layout,
                SurfaceHitOwner::Floating(floating.id),
                floating.clip_bounds,
            );
        }
        if self.frame.tabs.is_empty() {
            let mut buttons = Vec::new();
            let ws = self.workspace.read(self.cx);
            if ws.is_pop_out(self.stamp.surface) {
                buttons.push((
                    DockIcon::DockBack,
                    self.labels.dock_back_to_main.clone(),
                    ws.core.can_dock_back(self.stamp.surface).is_ok(),
                    Action::DockBack(None),
                ));
            }
            if layout.zoomed.is_some() {
                buttons.push((
                    DockIcon::Minimize,
                    self.labels.unzoom.clone(),
                    true,
                    Action::Unzoom,
                ));
            }
            if let Ok(rect) = LogicalRect::new(0.0, 0.0, plane.width(), 32.0) {
                self.header_controls(
                    rect,
                    plane,
                    SurfaceHitOwner::Main,
                    Vec::new(),
                    buttons,
                    "surface",
                );
            }
        }
        if let Some(menu) = self
            .workspace
            .read(self.cx)
            .menu
            .clone()
            .filter(|menu| menu.stamp == self.stamp && menu.is_focused(self.window))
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
            let clip = if cards {
                self.card(tabs.bounds, clip, false)
            } else {
                clip
            };
            if tabs.is_central && tabs.selected.is_none() {
                self.draw(
                    self.skin
                        .render_hint(DockHint::EmptyCentral, &self.labels, self.theme),
                    tabs.content_bounds,
                    clip,
                );
            }
            self.tabs(tabs, clip, owner, drawer, overlay);
        }
        for pane in &tree.panes {
            let clip = if cards {
                if let Some(tabs) = tree
                    .tabs
                    .iter()
                    .find(|tabs| Some(tabs.node) == pane.tabs_node)
                {
                    card_clip(tabs.bounds, clip)
                } else {
                    self.card(pane.layout_bounds, clip, false)
                }
            } else {
                clip
            };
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
            let hitbox = self.hitbox(clip, HitboxBehavior::Normal);
            self.painting.panes.push((focus_node, pane.item, hitbox));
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
                && ws.resize_hovered(self.stamp, &ResizeHover::Splitter(splitter.id));
            let line = splitter.draw_bounds;
            if line.width() > 0.0
                && line.height() > 0.0
                && let Some(visible) = line.intersect(clip)
            {
                self.draw(
                    self.skin
                        .render_splitter(splitter.axis, hovered, active, self.theme),
                    line,
                    visible,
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
                let hovered =
                    ws.resize_hovered(self.stamp, &ResizeHover::Junction(junction.id.clone()));
                if (hovered || active) && junction.has_horizontal && junction.has_vertical {
                    let center = junction.hit_bounds.center();
                    if let Ok(marker) =
                        LogicalRect::new(center.x() - 6.0, center.y() - 6.0, 12.0, 12.0)
                    {
                        self.draw(self.skin.render_junction(active, self.theme), marker, clip);
                    }
                }
            }
        }
    }

    fn drawer(&mut self, dock: &SolvedEdgeDock, layout: &SurfaceLayout) {
        let owner = drawer_owner(dock);
        self.drop_plane(dock.bounds, owner, HitboxBehavior::BlockMouse);
        let clip = if dock.is_island() {
            self.card(dock.bounds, layout.padded_bounds, true)
        } else {
            dock.bounds
        };
        if let Some(tree) = &dock.tree {
            self.tree(tree, clip, owner, Some(dock), layout.overlay.as_ref());
        }
        if let Some(strip) = dock.collapsed_strip_bounds {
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
                self.labels.open_drawer.clone()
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
                self.theme,
            );
            let strip_button = self.button(
                format!("drawer-{:?}", dock.side).into(),
                Some(tooltip),
                content,
                dock.collapsible && !dock.auto_collapsed,
                Action::Drawer(dock.side),
            );
            self.draw(strip_button, strip, clip);
        }
        if !dock.auto_collapsed
            && let Some(handle) = dock.resize_handle
        {
            self.resize_hit(ResizeControl::Drawer(dock.side), handle);
            if dock.open {
                let ws = self.workspace.read(self.cx);
                let active = ws.core.active_resize_target()
                    == Some(ActiveResizeTarget::EdgeDock {
                        surface: self.stamp.surface,
                        side: dock.side,
                    });
                let hovered = ws.resize_hovered(self.stamp, &ResizeHover::EdgeDock(dock.side));
                self.draw(
                    self.skin
                        .render_edge_dock_handle(dock, hovered, active, self.theme),
                    handle,
                    handle,
                );
            }
        }
        if let Some(strip) = dock.collapsed_strip_bounds
            && let Some(visible) = strip.intersect(clip)
        {
            self.drawer_mode_pill(dock, visible);
        }
        if dock.open
            && !dock.tree.as_ref().is_some_and(|tree| {
                tree.tabs.iter().any(|tabs| {
                    tabs.header_bounds
                        .is_some_and(|header| header.intersect(clip).is_some())
                })
            })
        {
            self.drawer_mode_pill(dock, clip);
        }
        self.layer_overlays(layout, owner, dock.bounds);
    }

    fn drawer_mode_pill(&mut self, dock: &SolvedEdgeDock, clip: LogicalRect) {
        let Some((icon, label, enabled, action)) =
            drawer_mode_control(self.workspace.read(self.cx), self.stamp.surface, dock)
        else {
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
        // Keep the leading end of a vertical rail free for its expand icon.
        let y = if dock.collapsed_strip_bounds.is_some()
            && dock.physical_side.axis() == dockspace::Axis::Horizontal
        {
            clip.max().y() - size - pad
        } else {
            clip.y() + pad
        };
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
                .bg(self.theme.chrome)
                .border_1()
                .border_color(self.theme.border)
                .child(self.skin.render_control(icon, enabled, self.theme))
                .into_any_element(),
            enabled,
            action,
        );
        self.draw(button, rect, clip);
    }

    // GPUI's content masks are rectangular. Keep panel backgrounds inside the
    // rounded rim without changing the panel's layout or splitter hit geometry.
    fn card(&mut self, bounds: LogicalRect, clip: LogicalRect, elevated: bool) -> LogicalRect {
        self.draw(
            div()
                .size_full()
                .rounded(px(6.0))
                .border_1()
                .border_color(self.theme.border)
                .bg(self.theme.surface)
                .when(elevated, gpui::Styled::shadow_lg)
                .into_any_element(),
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
        if let Some(header) = floating.title_bounds.intersect(clip) {
            let mut buttons = floating_controls(ws, floating, &self.labels, self.cx).to_vec();
            let panel = floating_panel(floating);
            let mut dirty = panel.is_some_and(|(_, key)| ws.tab_is_dirty(key, self.cx));
            let count = buttons.len() + usize::from(panel.is_some()) + usize::from(dirty);
            let compact = header.width() < 24.0 + 18.0 * count as f64;
            let menu = if compact {
                buttons.clear();
                dirty &= header.width() >= 60.0;
                Some(MenuKind::Floating(floating.id))
            } else {
                panel.map(|(node, key)| MenuKind::Actions(node, key))
            };
            if let Some(kind) = menu {
                buttons.insert(
                    0,
                    (
                        DockIcon::Ellipsis,
                        self.labels.panel_actions.clone(),
                        true,
                        Action::Menu(kind, header),
                    ),
                );
            }
            let status = dirty
                .then(|| dirty_dot(self.theme))
                .into_iter()
                .collect::<Vec<_>>();
            let grip = self.header_content(header, buttons.len() + status.len());
            self.draw(
                self.skin.render_title_bar(
                    title,
                    floating.is_frontmost,
                    self.direction,
                    px((header.width() - grip.width()) as f32),
                    self.theme,
                ),
                header,
                header,
            );
            self.resize_hit(ResizeControl::FloatingMove(floating.id), grip);
            if let Some(kind) = menu {
                let workspace = self.workspace.clone();
                let stamp = self.stamp;
                self.draw(
                    div()
                        .size_full()
                        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                            workspace.update(cx, |ws, cx| {
                                Action::Menu(kind, grip).run(stamp, ws, window, cx);
                            });
                            cx.stop_propagation();
                        })
                        .into_any_element(),
                    grip,
                    grip,
                );
            }
            self.header_controls(
                header,
                header,
                SurfaceHitOwner::Floating(floating.id),
                status,
                buttons,
                &format!("floating-{}", floating.id.get()),
            );
        }
        let bottom =
            floating.outer_bounds.max().y() - f64::from(self.skin.floating_corner_radius());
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
            .render_floating_border(floating, border_width, self.theme)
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

fn drawer_owner(dock: &SolvedEdgeDock) -> SurfaceHitOwner {
    if dock.is_island() {
        SurfaceHitOwner::IslandEdge(dock.root)
    } else {
        SurfaceHitOwner::DockedEdge(dock.root)
    }
}

pub(crate) fn root_layer(
    layout: &SurfaceLayout,
    root: Option<dockspace::RootId>,
) -> (SurfaceHitOwner, LogicalRect) {
    if let Some(frame) = layout
        .contained
        .iter()
        .find(|frame| Some(frame.root) == root)
    {
        (SurfaceHitOwner::Floating(frame.id), frame.clip_bounds)
    } else if let Some(dock) = layout
        .edge_docks
        .iter()
        .find(|dock| Some(dock.root) == root)
    {
        (drawer_owner(dock), dock.bounds)
    } else {
        (SurfaceHitOwner::Main, layout.main_bounds)
    }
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
        (DockIcon::DockBack, ws.labels.dock_drawer.clone())
    } else {
        (DockIcon::Float, ws.labels.island_drawer.clone())
    };
    Some((icon, label, true, Action::DrawerMode(dock.side)))
}

fn floating_panel(floating: &SolvedFloating) -> Option<(NodeId, TabKey)> {
    floating
        .tree
        .tabs
        .iter()
        .find(|tabs| {
            tabs.bounds == floating.content_bounds
                && tabs.header_bounds.is_none()
                && tabs.members.iter().filter(|tab| tab.visible).count() == 1
        })
        .and_then(|tabs| Some((tabs.node, tabs.selected?)))
        .or(match floating.tree.panes.as_slice() {
            [pane] if floating.tree.tabs.is_empty() => Some((pane.node, pane.item.into())),
            _ => None,
        })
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

fn dirty_dot(theme: DockTheme) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(DockIcon::DirtyDot.render(theme.warning))
        .into_any_element()
}

struct Tip {
    label: SharedString,
    theme: DockTheme,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| self.label.to_string())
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

type Control = (DockIcon, SharedString, bool, Action);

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
    close_extent: f64,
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
        self.draw(self.skin.render_tab_bar(self.theme), header, header_clip);
        let ws = self.workspace.read(self.cx);
        let focused = ws.focused_node(self.stamp.surface) == Some(tabs.node);
        let hovered = ws.hovered_tab(self.stamp);
        let source = ws.core.active_drag_source();
        let active = tabs
            .selected
            .and_then(TabKey::item)
            .and_then(|item| ws.panel(item));
        let mut buttons = Vec::new();
        if let Some(dock) = drawer.filter(|dock| dock.collapsible) {
            buttons.push((
                edge_icon(dock.physical_side, true),
                self.labels.collapse_drawer.clone(),
                true,
                Action::Drawer(dock.side),
            ));
        }
        if let Some(dock) = drawer {
            buttons.extend(drawer_mode_control(ws, self.stamp.surface, dock));
        }
        if ws.is_pop_out(self.stamp.surface) {
            buttons.push((
                DockIcon::DockBack,
                self.labels.dock_back_to_main.clone(),
                ws.core.can_dock_back(self.stamp.surface).is_ok(),
                Action::DockBack(None),
            ));
        }
        if ws.core.can_unzoom(self.stamp.surface) {
            buttons.push((
                DockIcon::Minimize,
                self.labels.unzoom.clone(),
                true,
                Action::Unzoom,
            ));
        } else if ws.can_zoom(self.stamp.surface, tabs.node, self.cx) {
            buttons.push((
                DockIcon::Maximize,
                self.labels.zoom.clone(),
                true,
                Action::ToggleZoom(tabs.node),
            ));
        }
        if let Some(key) = tabs.selected {
            buttons.push((
                DockIcon::Ellipsis,
                self.labels.panel_actions.clone(),
                true,
                Action::Menu(MenuKind::Actions(tabs.node, key), header),
            ));
        }
        let font = self.window.text_style().font();
        let text = self.window.text_system();
        let font_size = self.skin.tab_text_size();
        let theme = self.theme;
        let mut details: BTreeMap<_, _> = tabs
            .members
            .iter()
            .filter(|m| m.visible)
            .map(|member| {
                let panel = member.key.item().and_then(|item| ws.panel(item));
                let icon = match member.key {
                    TabKey::Item(_) => panel.as_ref().and_then(|panel| panel.tab_icon(self.cx)),
                    TabKey::Layout(_) => Some(DockIcon::LayoutGrid.render(self.theme.muted)),
                };
                let title = tab_title(ws, member, &self.labels, self.cx);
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
                // Account for the selected tab's side borders and the leading icon.
                let label_width = width.ceil() + 2.0 + if icon.is_some() { 20.0 } else { 0.0 };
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
                        close: ws.can_close_scope(tab_scope(member.key), self.cx),
                        dirty: ws.tab_is_dirty(member.key, self.cx),
                    },
                )
            })
            .collect();
        let can_drag_group = ws.core.can_drag(DragSource::Tabs(tabs.node)).is_ok();
        let toolbar = active.map_or_else(Vec::new, |panel| {
            panel.toolbar_buttons(self.window, self.cx)
        });
        let config = crate::TabStripConfig {
            overflow_button_extent: 0.0,
            ..self.skin.tab_strip_config()
        };
        let (offset, reveal) = self
            .workspace
            .update(self.cx, |ws, _| ws.tab_scroll(tabs.node, &tabs.members));
        let direction = self.direction;
        let solve = |bounds, offset| {
            SolvedTabStrip::solve(
                bounds,
                &tabs.members,
                offset,
                direction,
                config,
                |member| {
                    details
                        .get(&member.key)
                        .is_some_and(|detail| detail.close || detail.dirty)
                },
                |member| {
                    details
                        .get(&member.key)
                        .map_or(0.0, |detail| detail.label_width)
                },
            )
        };
        let base_count = buttons.len() + toolbar.len();
        let has_tab_list = details.len() >= 2
            || (details.len() == 1
                && solve(self.header_content(header, base_count), offset).max_scroll_offset > 0.0);
        if has_tab_list {
            buttons.insert(
                0,
                (
                    DockIcon::ChevronsUpDown,
                    self.labels.tab_list.clone(),
                    true,
                    Action::Menu(MenuKind::Tabs(tabs.node), header),
                ),
            );
        }
        let strip_bounds = self.header_content(header, buttons.len() + toolbar.len());
        let strip = strip_bounds.intersect(header_clip).map(|clip| {
            let mut strip = solve(strip_bounds, offset);
            if reveal && let Some(key) = tabs.selected {
                let next = strip.ensure_tab_visible(key);
                if (next - strip.scroll_offset).abs() > f64::EPSILON {
                    strip = solve(strip_bounds, next);
                }
            }
            (clip, strip)
        });
        self.header_controls(
            header,
            header_clip,
            owner,
            toolbar,
            buttons,
            &format!("tabs-{}", tabs.node.get()),
        );
        let Some((strip_clip, mut strip)) = strip else {
            return;
        };
        self.workspace.update(self.cx, |ws, _| {
            ws.sync_scroll(tabs.node, strip.scroll_offset);
        });
        let mut previous_inactive = false;
        for tab in &mut strip.tabs {
            let Some(mut detail) = details.remove(&tab.key) else {
                continue;
            };
            if !detail.close {
                tab.close_bounds = None;
            }
            let Some(visible) = tab.visible_bounds.intersect(strip_clip) else {
                continue;
            };
            let key = tab.key;
            if matches!(key, TabKey::Layout(_)) {
                let text = tab.text_layout_bounds;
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
            let close_extent = if detail.close || detail.dirty || config.reserve_close_slot {
                config.close_button_extent
            } else {
                0.0
            };
            self.tab(
                node,
                tab,
                detail,
                visible,
                TabAppearance {
                    focused,
                    hovered: is_hovered,
                    dragging,
                    close_extent,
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
                    header.y() + 7.0,
                    1.0,
                    (header.height() - 14.0).max(0.0),
                ) {
                    self.draw(
                        div()
                            .size_full()
                            .bg(theme.border.opacity(0.7))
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
                        div().size_full().bg(theme.accent).into_any_element(),
                        mark,
                        visible,
                    );
                }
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
            close_extent,
            close_inset: inset,
        } = appearance;
        let stamp = self.stamp;
        let key = tab.key;
        let opacity = if dragging { 0.42 } else { 1.0 };
        let content = self.skin.render_tab(
            TabChrome {
                title: detail.title,
                icon: detail.icon,
                selected: tab.selected,
                focused,
                hovered,
                direction: self.direction,
                close_extent: px(close_extent as f32),
            },
            self.theme,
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
                    if ws.window_stamp(window) == Some(stamp)
                        && let Some(anchor) = ws.menu_anchor(stamp, event.position)
                    {
                        ws.focus_node(stamp.surface, node, cx);
                        Action::Menu(MenuKind::Context(node, key), anchor)
                            .run(stamp, ws, window, cx);
                    }
                });
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                let closed = middle.update(cx, |ws, cx| {
                    if ws.has_active_gesture() {
                        return false;
                    }
                    Action::Close(tab_scope(key)).run(stamp, ws, window, cx);
                    true
                });
                if closed {
                    cx.stop_propagation();
                }
            })
            .when_some(detail.tooltip, |el, tooltip| {
                let theme = self.theme;
                el.tooltip(move |_, cx| {
                    cx.new(|_| Tip {
                        label: tooltip.clone(),
                        theme,
                    })
                    .into()
                })
            });
        self.draw(element.into_any_element(), tab.full_bounds, visible);

        let show_dirty = detail.dirty && (!hovered || !detail.close);
        let show_close = detail.close && (tab.selected || hovered) && !show_dirty;
        let slot = if show_close {
            tab.close_bounds
        } else if show_dirty {
            tab.close_bounds.or(tab.trailing_slot_bounds)
        } else {
            None
        };
        let Some(slot) = slot.and_then(|slot| slot.intersect(visible)) else {
            return;
        };
        let full = tab.full_bounds;
        let x = if self.direction == LayoutDirection::Rtl {
            full.x() + inset
        } else {
            full.max().x() - close_extent - inset
        };
        let Some((bounds, clip)) = LogicalRect::new(
            x,
            full.y() + inset,
            close_extent,
            (full.height() - 2.0 * inset).max(0.0),
        )
        .ok()
        .and_then(|bounds| bounds.intersect(slot).map(|clip| (bounds, clip))) else {
            return;
        };
        let id = format!("tab-slot-{node:?}-{key:?}");
        let slot = if show_close {
            self.tab_target(node, TabPressPart::Close(key), clip);
            self.button(
                id.clone().into(),
                Some(self.labels.close.clone()),
                self.skin.render_control(DockIcon::Close, true, self.theme),
                true,
                Action::Close(tab_scope(key)),
            )
        } else {
            dirty_dot(self.theme)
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

    fn header_content(&self, header: LogicalRect, count: usize) -> LogicalRect {
        let total = (CONTROL_WIDTH * count as f64).min(header.width() * 0.7);
        LogicalRect::new(
            if self.direction == LayoutDirection::Ltr {
                header.x()
            } else {
                header.x() + total
            },
            header.y(),
            (header.width() - total).max(0.0),
            header.height(),
        )
        .unwrap_or(header)
    }

    fn header_controls(
        &mut self,
        header: LogicalRect,
        clip: LogicalRect,
        owner: SurfaceHitOwner,
        toolbar: Vec<AnyElement>,
        buttons: Vec<Control>,
        id: &str,
    ) {
        let count = toolbar.len() + buttons.len();
        if count == 0 {
            return;
        }
        let content = self.header_content(header, count);
        let width = (header.width() - content.width()) / count as f64;
        let rtl = self.direction == LayoutDirection::Rtl;
        // Include inter-button padding and disabled controls, even when the
        // tab viewport itself is entirely clipped out of the frame.
        if let Ok(band) = LogicalRect::new(
            if rtl { header.x() } else { content.max().x() },
            header.y(),
            header.width() - content.width(),
            header.height(),
        ) && let Some(bounds) = band.intersect(clip)
        {
            self.frame.controls.push(LayerHit { bounds, owner });
        }
        let rect_at = |index: usize| {
            let x = if rtl {
                content.x() - width * (index + 1) as f64
            } else {
                content.max().x() + width * index as f64
            };
            let inset_x = 1.0_f64.min(width * 0.2);
            let inset_y = 3.0_f64.min(header.height() * 0.2);
            LogicalRect::new(
                x + inset_x,
                header.y() + inset_y,
                width - 2.0 * inset_x,
                header.height() - 2.0 * inset_y,
            )
            .ok()
        };
        let toolbar_len = toolbar.len();
        for (index, el) in toolbar.into_iter().enumerate() {
            if let Some(rect) = rect_at(index)
                && let Some(clip) = clip.intersect(rect)
            {
                self.draw(
                    div()
                        .id(SharedString::from(format!(
                            "dock-toolbar-{}-{id}-{index}",
                            self.stamp.surface.get()
                        )))
                        .size_full()
                        .overflow_hidden()
                        .child(el)
                        .into_any_element(),
                    rect,
                    clip,
                );
            }
        }
        for (index, (icon, label, enabled, action)) in buttons.into_iter().enumerate() {
            if let Some(rect) = rect_at(index + toolbar_len)
                && let Some(clip) = clip.intersect(rect)
            {
                let action = if let Action::Menu(kind, _) = action {
                    let hit = self.hitbox(clip, HitboxBehavior::Normal);
                    self.frame.menu_anchors.push((kind, clip, hit));
                    Action::Menu(kind, clip)
                } else {
                    action
                };
                let el = self.button(
                    format!("{id}-control-{index}").into(),
                    Some(label),
                    self.skin.render_control(icon, enabled, self.theme),
                    enabled,
                    action,
                );
                self.draw(el, rect, clip);
            }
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
        let stamp = self.stamp;
        self.click_button(id, label, element, enabled, move |window, cx| {
            ws.update(cx, |ws, cx| action.run(stamp, ws, window, cx));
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
        let theme = self.theme;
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
                        .focus_visible(move |style| style.bg(theme.accent.opacity(0.18)))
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
                        theme,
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
                    scale,
                    mounted: BTreeSet::new(),
                    focus: self.focus.clone(),
                    surface: self.stamp.surface,
                    tabs: Vec::new(),
                    menu_anchors: Vec::new(),
                    planes: Vec::new(),
                    guides: Vec::new(),
                    controls: Vec::new(),
                },
            };
            painter.compose(&layout);
            (painter.painting, painter.frame)
        });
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
        if !painting.valid {
            return;
        }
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
        window.on_key_event(move |event: &KeyDownEvent, phase, window, cx| {
            let key = &event.keystroke;
            if phase != DispatchPhase::Bubble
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
                if ws.window_stamp(window) != Some(stamp) {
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
                if let Some(menu) = ws.menu.as_ref().filter(|menu| menu.stamp == stamp) {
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
                        ws.focus_node(stamp.surface, *node, cx);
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
            if phase == DispatchPhase::Capture {
                ws.update(cx, |ws, cx| {
                    ws.pointer_move(stamp, event, window, cx);
                    ws.chrome_pointer = Some(stamp);
                    track_chrome_hover(ws, stamp, &resize, event.position, window, cx);
                });
            }
        });
        let ws = self.workspace.clone();
        window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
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
        window.on_mouse_event(move |event: &FileDropEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture
                && matches!(event, FileDropEvent::Exited | FileDropEvent::Ended)
            {
                ws.update(cx, |ws, cx| ws.clear_external_hover(stamp, cx));
            }
        });
        let ws = self.workspace.clone();
        let resize = painting.resize.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                let consumed = ws.update(cx, |ws, cx| {
                    let press = ws.tab_press.take_if(|press| press.target.stamp == stamp);
                    let consumed = ws.pointer_up(stamp, event, window, cx);
                    if let Some(press) = press
                        && !consumed
                        && event.button == MouseButton::Left
                        && press.stationary(event.position)
                        && press.target.is_live(ws, window)
                    {
                        finish_tab_press(ws, press, window, cx);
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
            ws.update(cx, |ws, cx| {
                ws.modifiers_changed(stamp, event.modifiers, window, cx);
            });
        });
        let ws = self.workspace.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let handled = ws.update(cx, |ws, cx| {
                ws.chrome_pointer = Some(stamp);
                if ws.blocks_canvas_input(stamp) {
                    return true;
                }
                if let Some((bounds, max_scroll)) = popup
                    && bounds.contains(&event.position)
                    && let Some(menu) = ws.menu.as_mut().filter(|menu| menu.stamp == stamp)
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
        window.on_mouse_event(move |_: &PinchEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && ws.read(cx).blocks_canvas_input(stamp) {
                cx.stop_propagation();
            }
        });
    }
}

fn finish_tab_press(
    ws: &mut DockWorkspace,
    press: TabPress,
    window: &mut Window,
    cx: &mut Context<DockWorkspace>,
) {
    let TabTarget { stamp, node, part } = press.target;
    if let TabPressPart::Close(key) = part
        && !press.double_click
    {
        Action::Close(tab_scope(key)).run(stamp, ws, window, cx);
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
