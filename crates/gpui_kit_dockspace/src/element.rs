//! Zero-frame-lag custom GPUI [`Element`] implementing layout solving, `with_content_mask`
//! pane clipping, `Root` occlusion-safe hit-testing, measured tab-slot tracking, and
//! pointer/keyboard gesture guardrails.

mod frames;
mod input;
mod tree;
use frames::{build_edge_layer, build_floating_layer, mount_card_border};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use tree::build_tree_layers;

use dockspace::{
    ActiveResizeTarget, CloseScope, DragHoverState, DragSource, FloatingId, ItemId,
    LayoutDirection, LogicalRect, NodeId, ResizeEdge, SolvedEdgeDock, SolvedFloating,
    SolvedOverlay, SolvedTree, SurfaceHitOwner, SurfaceId, SurfaceLayout, TabDwellIndicator,
    TabKey,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, CursorStyle, DispatchPhase, Element,
    ElementId, Entity, EntityId, FocusHandle, GlobalElementId, Hitbox, HitboxBehavior,
    InspectorElementId, IntoElement, KeyDownEvent, LayoutId, ModifiersChangedEvent, MouseButton,
    MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, PinchEvent,
    Pixels, Point, ScrollEvent, Style, Styled as _, Window, canvas, div, px, size,
};
use gpui_kit::component::ActiveTheme as _;

use crate::multiview_bridge::{logical_to_bounds, point_to_logical};
use crate::panel::DockPanelHandle;
use crate::skin::{
    DockChromeSkin, EdgeDockStripContext, FloatingChromeContext, OverlayRenderContext,
    ResolvedDragHint, ResolvedMetrics, StyleScope, TabBarRenderContext, TabSlotRecorder,
};
use crate::workspace::{DockWorkspace, FocusOwner, MeasuredTabBar, SurfaceInstance};

/// Zero-frame-lag GPUI element that solves and paints one [`SurfaceId`] of a [`DockWorkspace`].
pub struct DockspaceElement {
    workspace: Entity<DockWorkspace>,
    mount: SurfaceId,
    instance: Option<SurfaceInstance>,
    focus_handle: Option<FocusHandle>,
}

impl DockspaceElement {
    /// Creates a new docking surface element bound to `workspace` and `surface`.
    #[must_use]
    pub const fn new(workspace: Entity<DockWorkspace>, surface: SurfaceId) -> Self {
        Self {
            workspace,
            mount: surface,
            instance: None,
            focus_handle: None,
        }
    }

    pub(crate) fn with_surface_instance(mut self, instance: SurfaceInstance) -> Self {
        self.instance = Some(instance);
        self
    }

    /// Attaches a fallback keyboard focus scope without taking focus on mouse-down.
    #[must_use]
    pub fn with_focus_handle(mut self, focus_handle: FocusHandle) -> Self {
        self.focus_handle = Some(focus_handle);
        self
    }
}

struct MountedChild {
    element: AnyElement,
    clip: Bounds<Pixels>,
}

struct PassiveFocusScope {
    handle: FocusHandle,
    child: AnyElement,
}

impl Element for PassiveFocusScope {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.set_focus_handle(&self.handle, cx);
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[derive(Clone)]
struct FloatingHitboxes {
    id: FloatingId,
    frame_hitbox: Hitbox,
    drop_hitbox: Hitbox,
}

#[derive(Clone)]
struct ResizeHitbox {
    owner: SurfaceHitOwner,
    target: ActiveResizeTarget,
    hitbox: Hitbox,
}

#[derive(Clone)]
struct PaneHitbox {
    node: NodeId,
    focus_scope: FocusHandle,
    owner: SurfaceHitOwner,
    hitbox: Hitbox,
}

#[derive(Clone)]
struct SurfaceChrome {
    workspace: Entity<DockWorkspace>,
    surface: SurfaceId,
    bounds: Bounds<Pixels>,
    direction: LayoutDirection,
    skin: Arc<dyn DockChromeSkin>,
    style: Rc<ResolvedMetrics>,
    focused_item: Option<ItemId>,
    panels: Rc<BTreeMap<ItemId, DockPanelHandle>>,
    detached_panel: Option<EntityId>,
    focused_node: Option<NodeId>,
    hovered_tab: Option<(NodeId, TabKey)>,
    hovered_tab_dwell: Option<TabDwellIndicator>,
    active_drag_source: Option<DragSource>,
    resize_hover: Option<ActiveResizeTarget>,
    active_resize: Option<ActiveResizeTarget>,
    floating_border_width: Pixels,
    wide_gutters: bool,
}

#[derive(Default)]
struct TreeGeometry {
    resize: Vec<ResizeHitbox>,
    panes: Vec<PaneHitbox>,
    tab_bars: Vec<MeasuredTabBar>,
}

#[derive(Default)]
struct Layers {
    children: Vec<MountedChild>,
    geometry: TreeGeometry,
}

impl Layers {
    fn mount(
        &mut self,
        mut element: AnyElement,
        bounds: Bounds<Pixels>,
        clip: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        prepaint_mounted(&mut element, bounds, clip, window, cx);
        self.children.push(MountedChild { element, clip });
    }

    fn mount_target_feedback(
        &mut self,
        context: &OverlayRenderContext<'_>,
        layout: &SurfaceLayout,
        (owner, rect): (SurfaceHitOwner, LogicalRect),
        skin: &dyn DockChromeSkin,
        window: &mut Window,
        cx: &mut App,
    ) {
        let bounds = context.surface_bounds;
        let clip = logical_to_bounds(rect, bounds.origin);
        let overlay = context.overlay;
        if overlay.target_owner == Some(owner) && overlay.drop_preview.is_some() {
            let preview = SolvedOverlay {
                drop_preview: overlay.drop_preview,
                target_owner: Some(owner),
                is_external_drag: overlay.is_external_drag,
                drop_allowed: overlay.drop_allowed,
                ..SolvedOverlay::default()
            };
            let preview = skin.render_drop_preview(
                OverlayRenderContext {
                    pointer_pos: None,
                    overlay: &preview,
                    ..context.clone()
                },
                window,
                cx,
            );
            self.mount(preview, bounds, clip, window, cx);
        }
        let guide_clusters: Vec<_> = overlay
            .guide_clusters
            .iter()
            .filter(|cluster| {
                cluster.root.map_or(Some(SurfaceHitOwner::Main), |root| {
                    layout.owner_for_root(root)
                }) == Some(owner)
            })
            .cloned()
            .collect();
        let tab_gap = overlay
            .tab_gap
            .filter(|_| overlay.target_owner == Some(owner));
        if guide_clusters.is_empty() && tab_gap.is_none() {
            return;
        }
        let feedback = SolvedOverlay {
            guide_clusters,
            tab_gap,
            target_owner: overlay.target_owner,
            is_external_drag: overlay.is_external_drag,
            drop_allowed: overlay.drop_allowed,
            ..SolvedOverlay::default()
        };
        let mut feedback_context = OverlayRenderContext {
            pointer_pos: None,
            overlay: &feedback,
            ..context.clone()
        };
        if let Some(gap) = tab_gap
            && let Some(bar) = self
                .geometry
                .tab_bars
                .iter()
                .find(|bar| bar.owner == owner && bar.node == gap.tabs_node)
        {
            if bar.tabs.is_empty() {
                feedback_context.estimated_tab_gap_x = bar.gap_x(gap.index);
            } else {
                feedback_context.measured_tab_gap_x = bar.gap_x(gap.index);
            }
        }
        let feedback = skin.render_overlay(feedback_context, window, cx);
        self.mount(feedback, bounds, clip, window, cx);
    }
}

impl SurfaceChrome {
    fn panel_for_chrome(&self, item: ItemId) -> Option<DockPanelHandle> {
        let panel = self.panels.get(&item)?;
        (self.detached_panel != Some(panel.view().entity_id())).then(|| panel.clone())
    }
}

/// Prepaint state preserved into `paint` for exact Z-order painting and hit-testing.
pub struct DockspacePrepaintState {
    instance: Option<SurfaceInstance>,
    drop_hitboxes: Vec<Hitbox>,
    children: Vec<MountedChild>,
    resize_hitboxes: Vec<ResizeHitbox>,
    floating_hitboxes: Vec<FloatingHitboxes>,
    pane_hitboxes: Vec<PaneHitbox>,
    needs_animation_frame: bool,
}

fn prepaint_mounted(
    element: &mut AnyElement,
    bounds: Bounds<Pixels>,
    clip: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let available = size(
        AvailableSpace::Definite(bounds.size.width.max(px(0.0))),
        AvailableSpace::Definite(bounds.size.height.max(px(0.0))),
    );
    window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
        element.prepaint_as_root(bounds.origin, available, window, cx);
    });
}

fn paint_children(children: &mut [MountedChild], window: &mut Window, cx: &mut App) {
    for child in children {
        window.with_content_mask(Some(ContentMask { bounds: child.clip }), |window| {
            child.element.paint(window, cx);
        });
    }
}

fn bounds_to_local_rect(bounds: Bounds<Pixels>, origin: Point<Pixels>) -> Option<LogicalRect> {
    LogicalRect::new(
        f64::from(bounds.origin.x - origin.x),
        f64::from(bounds.origin.y - origin.y),
        f64::from(bounds.size.width).max(0.0),
        f64::from(bounds.size.height).max(0.0),
    )
    .ok()
}

fn cursor_for_resize_edge(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

fn resize_target_under_pointer(
    ws: &DockWorkspace,
    surface: SurfaceId,
    pos: Point<Pixels>,
    handles: &[ResizeHitbox],
    hovered: impl Fn(&Hitbox) -> bool,
) -> Option<ActiveResizeTarget> {
    use dockspace::SurfaceResizeHit;
    let local = point_to_logical(pos, ws.surface_origin(surface)?);
    let layout = ws.last_layout(surface)?;
    let target = match layout.resize_target_at(local) {
        Some(SurfaceResizeHit::Splitter(s)) => Some(ActiveResizeTarget::Splitter(s.id)),
        Some(SurfaceResizeHit::Junction(j)) => Some(ActiveResizeTarget::Junction(j.id.clone())),
        Some(SurfaceResizeHit::EdgeDock(side)) => {
            Some(ActiveResizeTarget::EdgeDock { surface, side })
        }
        // GPUI already routed the floating edge to its actual native hitbox.
        Some(SurfaceResizeHit::Floating(..)) | None => None,
    };
    if let Some(target) = target
        && handles
            .iter()
            .any(|h| h.target == target && hovered(&h.hitbox))
    {
        return Some(target);
    }
    // A floating resize halo may extend beyond its clipped GPUI frame.
    // Only a painted, unoccluded handle on the actual owner may take that press.
    let owner = layout.topmost_hit_owner(local)?;
    handles
        .iter()
        .rev()
        .find(|h| h.owner == owner && hovered(&h.hitbox))
        .map(|h| h.target.clone())
}

impl Element for DockspaceElement {
    type RequestLayoutState = ();
    type PrepaintState = DockspacePrepaintState;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::NamedInteger(
            format!("dockspace-surface:{}", self.workspace.entity_id()).into(),
            self.mount.get(),
        ))
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = gpui::relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // Passively attach this surface's fallback focus handle to `DockspaceElement`'s dispatch
        // node (ancestor of all mounted panels) without installing `Div`'s automatic mouse-down
        // focus transfer handler, so clicking empty tab chrome never steals focus from a panel.
        if let Some(focus_handle) = &self.focus_handle {
            window.set_focus_handle(focus_handle, cx);
        }

        let skin = self.workspace.read(cx).skin();
        let style = Rc::new(ResolvedMetrics::new(skin.resolve_style(cx), cx.theme()));
        let _scope = StyleScope::enter(Arc::clone(&skin), Rc::clone(&style));
        let (instance, solved, chrome) = self.workspace.update(cx, |ws, cx| {
            ws.ensure_bound_core(cx);
            // A directly hosted element can still be constructed with the previous
            // primary ID after a raw controller swap. Follow its registered host.
            let primary = ws.dockspace().primary_surface();
            let surface = if self.instance.is_none()
                && self.mount != primary
                && ws.surface_window_handle(primary) == Some(window.window_handle())
            {
                primary
            } else {
                self.mount
            };
            let instance = self.instance.or_else(|| ws.host_surface_instance(surface));
            let solved = instance.and_then(|instance| {
                ws.solve_for_prepaint(instance, bounds, self.focus_handle.as_ref(), window, cx)
                    .ok()
            });
            let chrome = SurfaceChrome {
                workspace: self.workspace.clone(),
                surface,
                bounds,
                direction: ws.direction(),
                skin,
                style,
                focused_item: ws.focused_item(surface, window, cx),
                panels: ws.panel_snapshot(),
                detached_panel: ws.live_preview_entity(),
                focused_node: ws
                    .focused_node(surface, window, cx)
                    .filter(|_| window.is_window_active()),
                hovered_tab: instance.and_then(|i| ws.hovered_tab(i)),
                hovered_tab_dwell: solved
                    .as_ref()
                    .and_then(|(layout, _)| layout.overlay.as_ref()?.hovered_tab_dwell),
                active_drag_source: ws.dockspace().active_drag_source(),
                resize_hover: instance
                    .and_then(|instance| ws.resize_hover(instance))
                    .cloned(),
                active_resize: ws.dockspace().active_resize_target(),
                wide_gutters: ws.dockspace().config().pane_gap
                    > ws.dockspace().config().splitter_thickness,
                floating_border_width: px(
                    ws.dockspace().config().floating_border_width.max(0.0) as f32
                ),
            };
            (instance.filter(|_| solved.is_some()), solved, chrome)
        });

        // GPUI scopes pending mouse downs and popup state by the entire element ID path.
        // Keep local skin selectors stable while isolating every document and window mount.
        window.with_id(
            instance.map_or(ElementId::Integer(0), SurfaceInstance::chrome_id),
            |window| {
                let mut drop_hitboxes = Vec::new();
                let mut layers = Layers::default();
                let mut floating_hitboxes = Vec::new();
                let needs_animation_frame = solved.as_ref().is_some_and(|(layout, _)| {
                    dockspace_host::timing::FrameDemand::from_frame(
                        self.workspace.read(cx).dockspace(),
                        layout,
                    )
                    .animate
                });
                let origin = bounds.origin;
                let skin = &chrome.skin;

                if let Some((layout, dock_back)) = solved {
                    // GPUI tests hitboxes in reverse prepaint order. Insert the base probe before
                    // any panel, skin, or overlay can occlude it.
                    drop_hitboxes.push(window.insert_hitbox(bounds, HitboxBehavior::Normal));
                    let surfaces = chrome.style.theme.surfaces;
                    if surfaces.backdrop.a > 0.0 {
                        let canvas_bg = div().size_full().bg(surfaces.backdrop);
                        layers.mount(canvas_bg.into_any_element(), bounds, bounds, window, cx);
                    }

                    // Core clears its viewport on non-local samples. Keep only the pointer hint
                    // for outside/foreign drags, never the previous surface's guides or preview.
                    let outside = SolvedOverlay::rejected();
                    let ws = self.workspace.read(cx);
                    chrome.style.drag_hint.set(
                        ws.active_drag_pill()
                            .map_or(ResolvedDragHint::Unresolved, |pill| {
                                ResolvedDragHint::Resolved(pill.hint)
                            }),
                    );
                    let context = layout
                        .overlay
                        .as_ref()
                        .or_else(|| {
                            matches!(
                                ws.dockspace().active_drag_hover_state(),
                                Some(
                                    DragHoverState::ForeignWindow
                                        | DragHoverState::OutsideWorkspace
                                )
                            )
                            .then_some(&outside)
                        })
                        .map(|overlay| ws.overlay_context(chrome.surface, bounds, overlay, cx));

                    let padded_bounds = logical_to_bounds(layout.padded_bounds, origin);
                    for layer in layout.layers() {
                        let target = match (layer.edge_dock, layer.floating) {
                            (None, None) => {
                                if let Some(main) = &layout.main {
                                    build_tree_layers(
                                        &chrome,
                                        (SurfaceHitOwner::Main, layout.main_bounds),
                                        None,
                                        main,
                                        &mut layers,
                                        window,
                                        cx,
                                    );
                                } else {
                                    let empty_bounds =
                                        logical_to_bounds(layout.main_bounds, origin);
                                    if surfaces.empty_surface.a > 0.0 {
                                        let bg = div().size_full().bg(surfaces.empty_surface);
                                        layers.mount(
                                            bg.into_any_element(),
                                            empty_bounds,
                                            empty_bounds,
                                            window,
                                            cx,
                                        );
                                    }
                                    let empty =
                                        skin.render_empty_surface(chrome.surface, window, cx);
                                    layers.mount(empty, empty_bounds, empty_bounds, window, cx);
                                }
                                if let Some(instance) = instance {
                                    frames::mount_corner(
                                        &chrome,
                                        instance,
                                        &layout,
                                        dock_back,
                                        &mut layers,
                                        window,
                                        cx,
                                    );
                                }
                                (SurfaceHitOwner::Main, layout.main_bounds)
                            }
                            (Some(dock), _) => {
                                if dock.is_island() {
                                    // The grip also shields the sliver of the main tree outside the card.
                                    if !dock.auto_collapsed
                                        && let Some(handle) = dock.resize_handle
                                    {
                                        window.insert_hitbox(
                                            logical_to_bounds(handle, origin),
                                            HitboxBehavior::BlockMouse,
                                        );
                                    }
                                    // Probe above the blocker, below any occluding children or modal.
                                    let clip = logical_to_bounds(dock.bounds, origin);
                                    window.insert_hitbox(clip, HitboxBehavior::BlockMouse);
                                    drop_hitboxes
                                        .push(window.insert_hitbox(clip, HitboxBehavior::Normal));
                                }
                                build_edge_layer(&chrome, &layout, dock, &mut layers, window, cx);
                                (dock.owner(), dock.bounds)
                            }
                            (_, Some(floating)) => {
                                let hitboxes = build_floating_layer(
                                    &chrome,
                                    &layout,
                                    floating,
                                    &mut layers,
                                    window,
                                    cx,
                                );
                                drop_hitboxes.push(hitboxes.drop_hitbox.clone());
                                floating_hitboxes.push(hitboxes);
                                (SurfaceHitOwner::Floating(floating.id), floating.clip_bounds)
                            }
                        };
                        if let Some(context) = &context {
                            layers.mount_target_feedback(
                                context,
                                &layout,
                                target,
                                skin.as_ref(),
                                window,
                                cx,
                            );
                        }
                    }

                    if let Some(context) = context {
                        let foreground = SolvedOverlay {
                            floating_preview: context.overlay.floating_preview,
                            hovered_tab_dwell: context.overlay.hovered_tab_dwell,
                            is_external_drag: context.overlay.is_external_drag,
                            drop_allowed: context.overlay.drop_allowed,
                            ..SolvedOverlay::default()
                        };
                        let element = skin.render_overlay(
                            OverlayRenderContext {
                                overlay: &foreground,
                                ..context
                            },
                            window,
                            cx,
                        );
                        let clip = if foreground.floating_preview.is_some() {
                            padded_bounds
                        } else {
                            bounds
                        };
                        layers.mount(element, bounds, clip, window, cx);
                    }
                }

                if let Some(instance) = instance {
                    let tab_bars = std::mem::take(&mut layers.geometry.tab_bars);
                    let menu = self.workspace.update(cx, |ws, cx| {
                        ws.record_surface_hitboxes(
                            instance,
                            window,
                            drop_hitboxes.clone(),
                            tab_bars,
                            cx,
                        );
                        ws.render_tab_context_menu(instance, window, cx)
                    });
                    if let Some(menu) = menu {
                        layers.mount(menu, bounds, bounds, window, cx);
                    }
                }
                let TreeGeometry { resize, panes, .. } = layers.geometry;
                DockspacePrepaintState {
                    instance,
                    drop_hitboxes,
                    children: layers.children,
                    resize_hitboxes: resize,
                    floating_hitboxes,
                    pane_hitboxes: panes,
                    needs_animation_frame,
                }
            },
        )
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_id(
            prepaint
                .instance
                .map_or(ElementId::Integer(0), SurfaceInstance::chrome_id),
            |window| self.paint_surface(prepaint, window, cx),
        );
    }
}
