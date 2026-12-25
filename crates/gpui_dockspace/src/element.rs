use dockspace_chrome::{
    AutoScrollConfig, AutoScrollStep, ChromeSurfaceState, MeasuredTabStrip, SolvedSurfaceFallback,
    SurfaceHitKind, SurfaceHitOptions,
};
use dockspace_host::actions::DockAction;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use dockspace::{
    ActiveResizeTarget, CloseScope, DragSource, FloatingId, ItemId, LayoutDirection, LogicalPoint,
    LogicalRect, NodeId, SolvedEdgeDock, SolvedFloating, SolvedOverlay, SolvedTabs, SolvedTree,
    SurfaceHitOwner, SurfaceId, SurfaceLayout, TabKey, TabMemberInfo, ZoomTarget,
};
use dockspace_chrome::{
    HeaderActionId, HeaderActionSlot, SolvedEdgeStrip, SolvedHeader, SolvedTabItem, SolvedTabStrip,
    TabMeasurement, TabStripHit, effective_close_inset,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, AvailableSpace, Bounds, ContentMask, Context, CursorStyle,
    DispatchPhase, Element, ElementId, Entity, FileDropEvent, FocusHandle, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, InteractiveElement as _, IntoElement, KeyDownEvent,
    LayoutId, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement as _, PinchEvent, Pixels, Point, Render, Role, ScrollEvent, SharedString,
    StatefulInteractiveElement as _, Style, Styled as _, TextRun, Window, div, point, px, size,
};

use crate::multiview_bridge::{Stamp, WindowSession};
use crate::skin::edge_icon;
use crate::workspace::{ResizeControl, ResizeHover, TabPressPart, TabTarget};
use crate::{
    ContainerFrameKind, DockChromeSkin, DockHint, DockIcon, DockSkinLabels, DockStyle,
    DockWorkspace, EdgeDockStripContext, ResolvedMetrics, TabChrome, TabIndicatorPlacement,
    TabIndicatorScope,
};

mod controls;
mod input;
mod layers;
mod tabs;
use controls::{drawer_mode_control, floating_controls, floating_panel, solve_title};
use input::track_chrome_hover;
use tabs::tab_title;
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
}

impl TabBar {
    pub(crate) fn is_tab_visible(&self, chrome: &ChromeSurfaceState, key: TabKey) -> bool {
        chrome.strip(self.node).is_some_and(|strip| {
            strip
                .tabs
                .iter()
                .any(|tab| tab.key == key && tab.visible_bounds.intersect(self.clip).is_some())
        })
    }
}

pub(crate) struct FrameGeometry {
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) viewport: gpui::Size<Pixels>,
    pub(crate) scale: f32,
    pub(crate) mounted: BTreeSet<ItemId>,
    pub(crate) focus: FocusHandle,
    pub(crate) tabs: Vec<TabBar>,
    pub(crate) chrome: ChromeSurfaceState,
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
        self.chrome
            .strip(bar.node)
            .map_or(DropHit::Blocked, |strip| {
                strip.drop_slot_at_clipped(self.surface, bar.node, local, bar.clip)
            })
    }

    fn hovered_tab(
        &self,
        at: Point<Pixels>,
        layout: &SurfaceLayout,
        is_hovered: impl Fn(&Hitbox) -> bool,
    ) -> Option<(NodeId, TabKey)> {
        let local = local_point(at, self.bounds.origin)?;
        // GPUI hitboxes still arbitrate host overlays and interactive children.
        let hit = self
            .chrome
            .hit_test(layout, local, SurfaceHitOptions::default());
        let SurfaceHitKind::TabStrip(node, TabStripHit::TabBody(key) | TabStripHit::TabClose(key)) =
            hit.kind
        else {
            return None;
        };
        self.tabs
            .iter()
            .any(|bar| bar.node == node && bar.clip.contains(local) && is_hovered(&bar.hitbox))
            .then_some((node, key))
    }

    pub(crate) fn drag_scroll(
        &self,
        at: LogicalPoint,
        node: NodeId,
        dt: Duration,
    ) -> Option<(&SolvedTabStrip, AutoScrollStep)> {
        let bar = self
            .tabs
            .iter()
            .rev()
            .find(|bar| bar.node == node && bar.clip.contains(at))?;
        let strip = self.chrome.strip(bar.node)?;
        let config = AutoScrollConfig {
            edge_extent: 24.,
            points_per_second: 875.,
            ..Default::default()
        };
        Some((
            strip,
            config.step(
                strip.viewport.intersect(bar.clip)?,
                at,
                strip.direction,
                strip.scroll_offset,
                strip.max_scroll_offset,
                dt,
            ),
        ))
    }

    fn wheel_scroll(&self, event: &ScrollEvent, window: &Window) -> Option<(NodeId, f64, f64)> {
        let local = local_point(event.position, self.bounds.origin)?;
        let bar = self
            .tabs
            .iter()
            .rev()
            .find(|bar| bar.clip.contains(local) && bar.hitbox.should_handle_scroll(window))?;
        let strip = self.chrome.strip(bar.node)?;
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
        Some((bar.node, -f64::from(delta), strip.max_scroll_offset))
    }
}

#[derive(Clone, PartialEq)]
enum Action {
    Dock(DockAction),
    SurfaceUnzoomFallback(SurfaceId, ZoomTarget),
    ToggleZoom(NodeId),
    Scroll(NodeId, f64, f64),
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
            Self::Dock(action) => match action {
                DockAction::SelectTab(node, key) => {
                    let _ = ws.select_tab(node, key, cx);
                }
                DockAction::PinTab(node, key) => {
                    let _ = ws.pin_tab(node, key, cx);
                }
                DockAction::UnpinTab(node, key) => {
                    let _ = ws.unpin_tab(node, key, cx);
                }
                DockAction::Close(scope) => {
                    let _ = ws.interactive_close(scope, window, cx);
                }
                DockAction::CloseTab(node, key) => {
                    if ws.core.can_close_tab(node, key) {
                        let _ = ws.interactive_close(key.close_scope(), window, cx);
                    }
                }
                DockAction::CloseTabs(node, selection) => {
                    ws.close_tabs(node, selection, window, cx);
                }
                DockAction::Split(node, key, zone) => {
                    let _ = ws.edit(cx, |core| core.split_tab(node, key, zone));
                }
                DockAction::Float(source) => {
                    if let Some(rect) = ws.float_bounds(stamp.surface, window.mouse_position()) {
                        let _ = ws.float_source(source, stamp.surface, rect, cx);
                    }
                }
                DockAction::PopOut(source) => {
                    let _ = ws.pop_out(source, window, cx);
                }
                DockAction::DockFloatingBack(surface, id) => {
                    let _ = ws.dock_floating_back(surface, id, cx);
                }
                DockAction::DockPopOutBack(surface) => {
                    let _ = ws.dock_surface_back_to_primary(surface, cx);
                }
                DockAction::Zoom(surface, target) => {
                    if ws.can_zoom_target(surface, target, cx) {
                        let _ = ws.edit(cx, |core| core.zoom(surface, target));
                    }
                }
                DockAction::ZoomTab(surface, tabs, key) => {
                    ws.zoom_tab(surface, tabs, key, cx);
                }
                DockAction::Unzoom(surface) => {
                    let _ = ws.edit(cx, |core| core.unzoom(surface));
                }
                DockAction::ToggleEdgeDock(surface, side) => ws.move_over_drawer(surface, side, cx),
                DockAction::SetEdgeDockMode(surface, side, mode) => {
                    let _ = ws.edit(cx, |core| core.set_edge_dock_mode(surface, side, mode));
                }
            },
            Self::SurfaceUnzoomFallback(surface, target) => {
                if !ws.can_restore_fallback(surface, target) {
                    return;
                }
                if ws.surface_unzoom_handler.is_none() {
                    let _ = ws.edit(cx, |core| core.unzoom(surface));
                } else {
                    let weak = cx.weak_entity();
                    window.defer(cx, move |window, cx| {
                        let Some(workspace) = weak.upgrade() else {
                            return;
                        };
                        let ws = workspace.read(cx);
                        if !session.matches(ws, window) || !ws.can_restore_fallback(surface, target)
                        {
                            return;
                        }
                        if let Some(callback) = ws.surface_unzoom_handler.clone() {
                            callback(surface, window, cx);
                        } else {
                            workspace.update(cx, |ws, cx| {
                                let _ = ws.edit(cx, |core| core.unzoom(surface));
                            });
                        }
                    });
                }
            }
            Self::ToggleZoom(node) => ws.toggle_zoom(stamp.surface, node, cx),
            Self::Scroll(node, delta, limit) => {
                ws.scroll_tabs(node, delta, limit, cx);
            }
            Self::Menu(kind, anchor) => {
                let was_open = ws
                    .menu
                    .as_ref()
                    .is_some_and(|menu| menu.matches(stamp, kind));
                ws.dismiss_menu(window, cx);
                if !was_open {
                    ws.menu = Some(Menu::open(ws, session, kind, anchor, window, cx));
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

    fn tab_target(&mut self, node: NodeId, part: TabPressPart, bounds: LogicalRect) -> TabTarget {
        let target = TabTarget::new(self.workspace.read(self.cx), self.session.stamp, node, part);
        let hitbox = self.hitbox(bounds, HitboxBehavior::Normal);
        self.painting.tab_targets.push((target, hitbox));
        target
    }

    fn fill(&mut self, color: gpui::Hsla, bounds: LogicalRect, clip: LogicalRect) {
        if color.a > 0.0 {
            self.draw(div().size_full().bg(color).into_any_element(), bounds, clip);
        }
    }

    fn compose(&mut self, layout: &SurfaceLayout, fallback: Option<&SolvedSurfaceFallback>) {
        let plane = layout.bounds;
        // Each layer's drop hitbox goes behind its own panes as well as layers drawn above it.
        let dragging = self.workspace.read(self.cx).core.active_drag_source();
        self.fill(self.style.theme.surfaces.backdrop, plane, plane);
        self.drop_plane(plane, SurfaceHitOwner::Main, HitboxBehavior::Normal);
        for layer in layout.layers() {
            if let Some(dock) = layer.edge_dock {
                if dragging != Some(DragSource::Root(dock.root)) {
                    self.drawer(dock, layout);
                }
                continue;
            }
            if let Some(floating) = layer.floating {
                if dragging != Some(DragSource::Floating(floating.id))
                    && dragging != Some(DragSource::Root(floating.root))
                {
                    self.floating(floating, layout.bounds, layout.overlay.as_ref());
                    self.layer_overlays(layout, layer.owner);
                }
                continue;
            }
            if let Some(tree) = layer.tree {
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
            if let Some(fallback) = fallback {
                self.surface_controls(layout, fallback);
            }
            self.layer_overlays(layout, SurfaceHitOwner::Main);
        }
        if let Some(menu) =
            self.workspace.read(self.cx).menu.clone().filter(|menu| {
                menu.session.stamp == self.session.stamp && menu.is_focused(self.window)
            })
        {
            self.popup(menu, layout.bounds);
        }
        self.overlays(layout);
    }

    fn surface_controls(&mut self, layout: &SurfaceLayout, fallback: &SolvedSurfaceFallback) {
        let ws = self.workspace.read(self.cx);
        let style = &self.style;
        let surface = layout.surface;
        let mut buttons = Vec::new();
        if fallback.dock_back_bounds.is_some() {
            buttons.push((
                HeaderActionId::DockBack,
                (
                    DockIcon::DockBack,
                    style.labels.dock_back_to_main.clone(),
                    ws.can_dock_surface_back(surface),
                    Action::Dock(DockAction::DockPopOutBack(surface)),
                ),
            ));
        }
        if fallback.unzoom_bounds.is_some()
            && let Some(target) = layout.zoomed
        {
            buttons.push((
                HeaderActionId::Zoom,
                (
                    DockIcon::Minimize,
                    style.labels.unzoom.clone(),
                    true,
                    Action::SurfaceUnzoomFallback(surface, target),
                ),
            ));
        }
        self.hitbox(fallback.pill_bounds, HitboxBehavior::BlockMouse);
        self.draw(
            div()
                .size_full()
                .rounded_full()
                .bg(self.style.theme.drawers.mode_pill_bg)
                .border_1()
                .border_color(self.style.theme.drawers.mode_pill_border)
                .into_any_element(),
            fallback.pill_bounds,
            layout.main_bounds,
        );
        self.header_controls_rounded(
            &fallback.header,
            layout.main_bounds,
            SurfaceHitOwner::Main,
            buttons,
            "surface",
            true,
        );
    }
}

pub(crate) struct SolvedFrame {
    pub(crate) layout: Rc<SurfaceLayout>,
    pub(crate) fallback: Option<SolvedSurfaceFallback>,
}

pub(crate) fn surface_fallback(
    ws: &DockWorkspace,
    layout: &SurfaceLayout,
) -> Option<SolvedSurfaceFallback> {
    let has_dock_back =
        ws.is_pop_out(layout.surface) && !layout.has_visible_non_floating_tab_header();
    let has_unzoom = ws.surface_unzoom_fallback_policy()
        == crate::SurfaceUnzoomFallbackPolicy::Builtin
        && layout.needs_surface_unzoom_fallback();
    let height = f64::from(ws.style.metrics.tab_bar_height).max(24.0);
    SolvedSurfaceFallback::solve(
        layout,
        height,
        CONTROL_WIDTH,
        MIN_TITLE_BUTTON_WIDTH,
        has_dock_back,
        has_unzoom,
    )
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

fn pin_badge(style: &DockStyle, selected: bool, focused: bool) -> AnyElement {
    let color = if selected && focused {
        style.theme.tabs.active_ink
    } else {
        style.theme.tabs.close_ink
    };
    div()
        .debug_selector(|| "dock-pinned-tab-badge".into())
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(DockIcon::Pin.render(color))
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

fn one_line(label: SharedString) -> SharedString {
    if label.contains(['\r', '\n']) {
        label.replace(['\r', '\n'], " ").into()
    } else {
        label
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
        let Some(SolvedFrame { layout, fallback }) = self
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
        let demand = dockspace_host::timing::FrameDemand::from_frame(&ws.core, &layout);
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
                    animation: demand.animate,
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
                    chrome: ChromeSurfaceState::default(),
                    menu_anchors: Vec::new(),
                    floating_grips: Vec::new(),
                    planes: Vec::new(),
                    guides: Vec::new(),
                    controls: Vec::new(),
                },
            };
            painter.compose(&layout, fallback.as_ref());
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

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::{DockLayout, DockNode, DockPolicy, Dockspace, MAIN_SURFACE};
    use gpui::{TestAppContext, VisualTestContext};

    #[gpui::test]
    fn wave3a_invalid_bounds_and_unreconciled_document_hide_old_geometry(cx: &mut TestAppContext) {
        let a = ItemId::const_new::<1>();
        let b = ItemId::const_new::<2>();
        let make_core = || {
            Dockspace::from_layout(
                DockLayout::single(DockNode::central_tabs([a, b])),
                DockPolicy::default(),
            )
            .unwrap()
        };
        let workspace = cx.new(|cx| DockWorkspace::new(make_core(), cx));
        let handle = cx.open_window(size(px(400.), px(300.)), |_, cx| {
            crate::DockSurfaceView::new(workspace.clone(), cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.update(|window, cx| {
            window.draw(cx).clear(cx);
            workspace.update(cx, |ws, cx| {
                let stamp = ws.window_stamp(window).unwrap();
                assert!(ws.tab_bounds(MAIN_SURFACE, b.into()).is_some());
                let original = std::mem::replace(&mut ws.core, make_core());
                assert!(ws.last_layout(MAIN_SURFACE).is_none());
                assert!(ws.surface_origin(MAIN_SURFACE).is_none());
                assert!(ws.tab_bounds(MAIN_SURFACE, b.into()).is_none());
                assert!(!ws.focus_last_tab(MAIN_SURFACE, cx));
                ws.core = original;
                assert!(ws.tab_bounds(MAIN_SURFACE, b.into()).is_some());
                let invalid = Bounds::new(Point::default(), size(px(-1.), px(300.)));
                assert!(ws.solve(stamp, invalid, window, cx).is_none());
                assert!(ws.last_layout(MAIN_SURFACE).is_none());
                assert!(ws.frame(stamp).is_none());
            });
        });
    }

    #[gpui::test]
    fn wave3a_deferred_restore_rechecks_zoom_after_dispatch(cx: &mut TestAppContext) {
        let a = ItemId::const_new::<1>();
        let b = ItemId::const_new::<2>();
        let mut core = Dockspace::from_layout(
            DockLayout::single(DockNode::central_tabs([a, b])),
            DockPolicy::default(),
        )
        .unwrap();
        core.zoom(MAIN_SURFACE, ZoomTarget::Item(a)).unwrap();
        let workspace = cx.new(|cx| DockWorkspace::new(core, cx));
        let handle = cx.open_window(size(px(400.), px(300.)), |_, cx| {
            crate::DockSurfaceView::new(workspace.clone(), cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.update(|window, cx| {
            window.draw(cx).clear(cx);
            workspace.update(cx, |ws, cx| {
                let stamp = ws.window_stamp(window).unwrap();
                let session = ws.window_session(stamp);
                let target = ZoomTarget::Item(a);
                assert!(ws.can_restore_fallback(MAIN_SURFACE, target));
                ws.on_surface_unzoom(|_, _, _| panic!("stale restore handler"));
                let action = Action::SurfaceUnzoomFallback(MAIN_SURFACE, target);
                action.run(session, ws, window, cx);
                ws.edit(cx, |core| core.zoom(MAIN_SURFACE, ZoomTarget::Item(b)))
                    .unwrap();
                action.run(session, ws, window, cx);
            });
        });
        ui.run_until_parked();
        assert_eq!(
            workspace.read_with(cx, |ws, _| ws.core.zoomed(MAIN_SURFACE)),
            Some(ZoomTarget::Item(b))
        );
    }
}
