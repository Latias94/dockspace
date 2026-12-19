//! Zero-frame-lag custom GPUI [`Element`] implementing layout solving, `with_content_mask`
//! pane clipping, `Root` occlusion-safe hit-testing, measured tab-slot tracking, and
//! pointer/keyboard gesture guardrails.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use dockspace::{
    ActiveResizeTarget, CloseScope, DockSide, DragHoverState, DragSource, FloatingId, ItemId,
    LayoutDirection, LogicalRect, NodeId, ResizeEdge, SolvedEdgeDock, SolvedFloating,
    SolvedOverlay, SolvedTree, SurfaceHitOwner, SurfaceId, SurfaceKind, SurfaceLayout,
    TabDwellIndicator, TabKey,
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
    ResolvedMetrics, StyleScope, TabBarRenderContext, TabSlotRecorder,
};
use crate::workspace::{
    DockWorkspace, FocusOwner, MeasuredLocalTab, MeasuredTabBar, SurfaceInstance,
};

/// Zero-frame-lag GPUI element that solves and paints one [`SurfaceId`] of a [`DockWorkspace`].
pub struct DockspaceElement {
    workspace: Entity<DockWorkspace>,
    surface: SurfaceId,
    instance: Option<SurfaceInstance>,
    focus_handle: Option<FocusHandle>,
}

impl DockspaceElement {
    /// Creates a new docking surface element bound to `workspace` and `surface`.
    #[must_use]
    pub const fn new(workspace: Entity<DockWorkspace>, surface: SurfaceId) -> Self {
        Self {
            workspace,
            surface,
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
    target: ActiveResizeTarget,
    owner: SurfaceHitOwner,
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
            let x = bar.gap_x(gap.index);
            if bar.tabs.is_empty() {
                feedback_context.estimated_tab_gap_x = Some(x);
            } else {
                feedback_context.measured_tab_gap_x = Some(x);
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
    owner: Option<SurfaceHitOwner>,
    handles: &[ResizeHitbox],
    hovered: impl Fn(&Hitbox) -> bool,
) -> Option<ActiveResizeTarget> {
    // A drawer grip straddles the root boundary. It wins on either side of that
    // boundary, unless a higher layer has blocked its GPUI hitbox.
    handles
        .iter()
        .filter(|handle| {
            Some(handle.owner) == owner
                || matches!(handle.target, ActiveResizeTarget::EdgeDock { .. })
        })
        .filter(|handle| hovered(&handle.hitbox))
        .max_by_key(|handle| match handle.target {
            ActiveResizeTarget::EdgeDock { .. } => 2,
            ActiveResizeTarget::Junction(_) => 1,
            _ => 0,
        })
        .map(|handle| handle.target.clone())
}

fn build_tree_layers(
    chrome: &SurfaceChrome,
    (owner, clip): (SurfaceHitOwner, LogicalRect),
    dock: Option<&SolvedEdgeDock>,
    tree: &SolvedTree,
    layers: &mut Layers,
    window: &mut Window,
    cx: &mut App,
) {
    let origin = chrome.bounds.origin;
    let skin = &chrome.skin;
    let style = &chrome.style;
    let surfaces = style.theme.surfaces;
    let metrics = &style.metrics;
    let radius = if matches!(owner, SurfaceHitOwner::IslandEdge(_)) {
        metrics.island_radius
    } else if chrome.wide_gutters {
        metrics.card_radius
    } else {
        None
    };

    let mut tab_indicators: Vec<(Bounds<Pixels>, AnyElement)> = Vec::new();
    // 1. Tabs containers (background + native TabBar headers with real prepaint tab measurement).
    for tabs in &tree.tabs {
        let Some(visible) = tabs.bounds.intersect(clip) else {
            continue;
        };
        let outer = logical_to_bounds(tabs.bounds, origin);
        let visible_count = tabs.members.iter().filter(|m| m.visible).count();
        let fill = if tabs.is_central && visible_count == 0 {
            Some(surfaces.empty_central)
        } else if chrome.wide_gutters {
            Some(surfaces.card)
        } else {
            None
        };
        if let Some(fill) = fill.filter(|color| color.a > 0.0) {
            let bg = div()
                .size_full()
                .rounded(ResolvedMetrics::radius_for(
                    radius,
                    outer.size.width,
                    outer.size.height,
                ))
                .bg(fill);
            layers.mount(
                bg.into_any_element(),
                outer,
                logical_to_bounds(visible, origin),
                window,
                cx,
            );
        }
        if tabs.is_central
            && visible_count == 0
            && let Some(content_clip) = tabs.content_clip.intersect(clip)
        {
            let content = skin.render_empty_central(chrome.surface, tabs, window, cx);
            layers.mount(
                content,
                logical_to_bounds(tabs.content_bounds, origin),
                logical_to_bounds(content_clip, origin),
                window,
                cx,
            );
        }

        if let Some(header_rect) = tabs.header_bounds.and_then(|rect| rect.intersect(clip)) {
            let header_bounds = logical_to_bounds(header_rect, origin);
            let lookup = |id: ItemId| chrome.panel_for_chrome(id);
            let active_panel = tabs.selected.and_then(TabKey::item).and_then(lookup);
            let ws = chrome.workspace.read(cx);
            let dockspace = ws.dockspace();
            let policy = dockspace.policy();
            let can_dock_surface_back = dockspace.surface_kind(chrome.surface)
                == Some(SurfaceKind::PopOut)
                && !matches!(owner, SurfaceHitOwner::Floating(_))
                && !policy.locked
                && policy.allow_docking;
            let edge_mode = dock.filter(|d| d.allow_mode_change).map(|d| {
                (
                    d.side,
                    dockspace
                        .edge_dock_mode(chrome.surface, d.side)
                        .unwrap_or(d.mode),
                )
            });
            let can_unzoom = dockspace.can_unzoom(chrome.surface);
            let can_zoom_container =
                can_unzoom || ws.can_zoom_tabs_in_chrome(chrome.surface, tabs.node, cx);
            let detached_panel_title = tabs.members.iter().find_map(|member| {
                let item = member.key.item()?;
                Some((item, ws.detached_panel_title(item)?))
            });
            let can_drag_group = dockspace.can_drag(DragSource::Tabs(tabs.node)).is_ok();
            let members: BTreeMap<_, _> = tabs
                .members
                .iter()
                .filter(|member| member.visible)
                .map(|member| {
                    let source = DragSource::Tab {
                        tabs: tabs.node,
                        key: member.key,
                    };
                    (
                        member.key,
                        (
                            ws.can_close_scope_in_chrome(member.key.close_scope(), cx),
                            dockspace.can_drag(source).is_ok(),
                            dockspace.can_float(source).is_ok(),
                            dockspace.can_pop_out(source).is_ok(),
                        ),
                    )
                })
                .collect();
            let scroll_handle = chrome
                .workspace
                .update(cx, |ws, _| ws.tab_scroll_handle(tabs.node));
            let recorder = TabSlotRecorder::new();

            let had_layout = scroll_handle.bounds().size.width > px(0.0);
            let offset_before = scroll_handle.offset().x;
            let bar = skin.render_tab_bar(
                TabBarRenderContext {
                    workspace: chrome.workspace.clone(),
                    surface: chrome.surface,
                    tabs,
                    active_panel,
                    lookup_panel: &lookup,
                    detached_panel_title,
                    can_close_member: &|key| members.get(&key).is_some_and(|m| m.0),
                    can_drag_member: &|key| members.get(&key).is_some_and(|m| m.1),
                    can_float_member: &|key| members.get(&key).is_some_and(|m| m.2),
                    can_pop_out_member: &|key| members.get(&key).is_some_and(|m| m.3),
                    can_dock_surface_back,
                    can_drag_group,
                    can_zoom_container,
                    can_unzoom,
                    is_focused_container: chrome.focused_node == Some(tabs.node),
                    hovered_tab: chrome
                        .hovered_tab
                        .and_then(|(node, key)| (node == tabs.node).then_some(key)),
                    hovered_tab_dwell: chrome
                        .hovered_tab_dwell
                        .filter(|dwell| dwell.tabs_node == tabs.node),
                    active_drag_source: chrome.active_drag_source,
                    collapsible_edge_dock: dock
                        .filter(|d| d.can_collapse())
                        .map(|d| (d.side, d.physical_side)),
                    edge_mode,
                    scroll_handle: scroll_handle.clone(),
                    tab_slot_recorder: recorder.clone(),
                },
                window,
                cx,
            );
            let new_order = recorder.scroll_order();
            chrome.workspace.update(cx, |ws, _| {
                ws.reveal_selected_tab_for_prepaint(chrome.surface, tabs, new_order);
            });
            let handle = chrome.workspace.update(cx, |ws, cx| {
                ws.ownership_focus_handle(chrome.surface, FocusOwner::TabBar(tabs.node), cx)
            });
            let bar = PassiveFocusScope { handle, child: bar }.into_any_element();
            layers.mount(bar, header_bounds, header_bounds, window, cx);
            chrome.workspace.update(cx, |ws, _| {
                ws.finish_rtl_initial_reveal(
                    tabs,
                    new_order,
                    had_layout,
                    offset_before,
                    &scroll_handle,
                    window,
                );
            });

            let measured = recorder.take();
            let raw_tabs = measured.tabs;
            let raw_suffix = measured.suffix_bounds;
            let rendered_rtl = measured.rendered_rtl;
            let rtl_leading_children = measured.rtl_leading_children;
            if let Some(indicator) = measured.indicator {
                tab_indicators.push((header_bounds, indicator));
            }
            let local_tabs: Vec<MeasuredLocalTab> = raw_tabs
                .into_iter()
                .filter_map(|slot| {
                    let bounds = bounds_to_local_rect(slot.bounds, origin)?;
                    let visible_bounds = bounds_to_local_rect(slot.visible_bounds, origin)?
                        .intersect(header_rect)?;
                    Some(MeasuredLocalTab {
                        key: slot.key,
                        ordinal: slot.ordinal,
                        selected: slot.selected,
                        bounds,
                        visible_bounds,
                    })
                })
                .collect();
            let suffix_local =
                raw_suffix.and_then(|b| bounds_to_local_rect(b, origin)?.intersect(header_rect));

            layers.geometry.tab_bars.push(MeasuredTabBar {
                node: tabs.node,
                selected: tabs.selected,
                owner,
                header_local: header_rect,
                suffix_local,
                tabs: local_tabs,
                member_count: tabs.members.len(),
                visible_ordinals: tabs
                    .members
                    .iter()
                    .enumerate()
                    .filter_map(|(ordinal, member)| member.visible.then_some(ordinal))
                    .collect(),
                direction: chrome.direction,
                rendered_rtl,
                rtl_leading_children,
            });
        }
    }

    // 2. Active application panes (mounted directly as original GPUI AnyView with content mask!).
    for pane in &tree.panes {
        let Some(visible) = pane.clip_bounds.intersect(clip) else {
            continue;
        };
        let layout_bounds = logical_to_bounds(pane.layout_bounds, origin);
        let clip_bounds = logical_to_bounds(visible, origin);
        if clip_bounds.size.width <= px(0.5) || clip_bounds.size.height <= px(0.5) {
            continue;
        }
        let pane_radius = ResolvedMetrics::radius_for(
            radius,
            layout_bounds.size.width,
            layout_bounds.size.height,
        );
        if chrome.wide_gutters && pane.tabs_node.is_none() && surfaces.card.a > 0.0 {
            let card = div().size_full().rounded(pane_radius).bg(surfaces.card);
            layers.mount(
                card.into_any_element(),
                layout_bounds,
                clip_bounds,
                window,
                cx,
            );
        }
        let paint_pane_bg =
            surfaces.pane.a > 0.0 && (!chrome.wide_gutters || surfaces.pane != surfaces.card);
        let pane_el = if let Some(handle) = chrome.panels.get(&pane.item) {
            let view = handle.view();
            if chrome.detached_panel == Some(view.entity_id()) {
                skin.render_dragging_out(cx)
            } else {
                div()
                    .size_full()
                    .when(paint_pane_bg, |d| d.bg(surfaces.pane))
                    .rounded(pane_radius)
                    .child(view)
                    .into_any_element()
            }
        } else {
            div()
                .size_full()
                .when(paint_pane_bg, |d| d.bg(surfaces.pane))
                .rounded(pane_radius)
                .child(skin.render_missing_panel(pane.item, cx))
                .into_any_element()
        };
        let (node, focus_scope) = chrome.workspace.update(cx, |ws, cx| {
            (
                pane.tabs_node.unwrap_or(pane.node),
                ws.ownership_focus_handle(chrome.surface, FocusOwner::Pane(pane.item), cx),
            )
        });
        let pane_el = PassiveFocusScope {
            handle: focus_scope.clone(),
            child: pane_el,
        }
        .into_any_element();
        layers.mount(pane_el, layout_bounds, clip_bounds, window, cx);
        // Register after the pane's widgets so their own hitboxes cannot block pane focus.
        // Later siblings, floating frames and root overlays can still occlude this probe.
        layers.geometry.panes.push(PaneHitbox {
            node,
            focus_scope,
            owner,
            hitbox: window.insert_hitbox(clip_bounds, HitboxBehavior::Normal),
        });
    }

    if chrome.wide_gutters {
        for (bounds, clip_source) in tree
            .tabs
            .iter()
            .map(|tabs| (tabs.bounds, tabs.bounds))
            .chain(
                tree.panes
                    .iter()
                    .filter(|pane| pane.tabs_node.is_none())
                    .map(|pane| (pane.layout_bounds, pane.clip_bounds)),
            )
        {
            if dock.is_none_or(|dock| !dock.is_island() || dock.bounds != bounds)
                && let Some(visible) = clip_source.intersect(clip)
            {
                mount_card_border(
                    layers,
                    (metrics.card_radius, surfaces.border),
                    logical_to_bounds(bounds, origin),
                    logical_to_bounds(visible, origin),
                    window,
                    cx,
                );
            }
        }
    }

    if metrics.focus_border_width > 0.0
        && let Some(node) = chrome.focused_node
    {
        let container = tree.tabs.iter().find(|tabs| tabs.node == node);
        let target = if metrics.show_headerless_focus_border {
            tree.panes
                .iter()
                .find(|pane| {
                    Some(pane.item) == chrome.focused_item
                        && (pane.tabs_node.is_none()
                            || container.is_some_and(|tabs| tabs.header_bounds.is_none()))
                })
                .map(|pane| (pane.layout_bounds, pane.clip_bounds))
        } else {
            None
        };
        let target = target.or_else(|| {
            container
                .filter(|tabs| metrics.show_docked_focus_border && tabs.header_bounds.is_some())
                .map(|tabs| (tabs.bounds, tabs.bounds))
        });
        if let Some((rect, clip_source)) = target
            && let Some(visible) = clip_source.intersect(clip)
        {
            let bounds = logical_to_bounds(rect, origin);
            let width =
                px(metrics.focus_border_width).min(bounds.size.width.min(bounds.size.height) * 0.5);
            let corners =
                ResolvedMetrics::radius_for(radius, bounds.size.width, bounds.size.height);
            let outline = div()
                .size_full()
                .rounded(corners)
                .border(width)
                .border_color(surfaces.focused_border)
                .child(
                    div()
                        .size_full()
                        .rounded((corners - width).max(px(0.0)))
                        .border(width)
                        .border_color(surfaces.focus_ring),
                );
            layers.mount(
                outline.into_any_element(),
                bounds,
                logical_to_bounds(visible, origin),
                window,
                cx,
            );
        }
    }

    // Paint tab focus indicators above card and focus borders so thin 1px top indicators
    // remain crisp even when wide-gutter cards or docked focus borders are enabled.
    for (header_bounds, indicator) in tab_indicators {
        layers.mount(indicator, header_bounds, header_bounds, window, cx);
    }

    // 3. Split / Grid dividers.
    for sp in &tree.splitters {
        let Some(visible) = sp.hit_bounds.intersect(clip) else {
            continue;
        };
        let hit_bounds = logical_to_bounds(visible, origin);
        let target = ActiveResizeTarget::Splitter(sp.id);
        let hovered = chrome.resize_hover.as_ref() == Some(&target);
        let active = chrome.active_resize.as_ref() == Some(&target);
        let el = skin.render_splitter(sp, hovered, active, cx);
        layers.mount(
            el,
            logical_to_bounds(sp.hit_bounds, origin),
            hit_bounds,
            window,
            cx,
        );
        if sp.operable {
            let hitbox = window.insert_hitbox(hit_bounds, HitboxBehavior::Normal);
            layers.geometry.resize.push(ResizeHitbox {
                target,
                owner,
                hitbox,
            });
        }
    }

    // 4. Multi-arm orthogonal junctions.
    for j in &tree.junctions {
        let Some(visible) = j.hit_bounds.intersect(clip) else {
            continue;
        };
        let hit_bounds = logical_to_bounds(visible, origin);
        let hovered =
            matches!(&chrome.resize_hover, Some(ActiveResizeTarget::Junction(id)) if id == &j.id);
        let active =
            matches!(&chrome.active_resize, Some(ActiveResizeTarget::Junction(id)) if id == &j.id);
        let el = skin.render_junction(j, hovered, active, cx);
        layers.mount(
            el,
            logical_to_bounds(j.hit_bounds, origin),
            hit_bounds,
            window,
            cx,
        );
        if j.operable {
            let hitbox = window.insert_hitbox(hit_bounds, HitboxBehavior::Normal);
            layers.geometry.resize.push(ResizeHitbox {
                target: ActiveResizeTarget::Junction(j.id.clone()),
                owner,
                hitbox,
            });
        }
    }
}

enum SurfaceLayer<'a> {
    Drawer(&'a SolvedEdgeDock),
    Main,
    Floating(&'a SolvedFloating),
}

fn paint_order(layout: &SurfaceLayout) -> impl Iterator<Item = SurfaceLayer<'_>> {
    let drawers = |island| {
        layout
            .edge_docks
            .iter()
            .filter(move |dock| {
                dock.is_island() == island && (dock.open || dock.collapsed_strip_bounds.is_some())
            })
            .map(SurfaceLayer::Drawer)
    };
    drawers(false)
        .chain([SurfaceLayer::Main])
        .chain(drawers(true))
        .chain(layout.contained.iter().map(SurfaceLayer::Floating))
}

fn build_edge_layer(
    chrome: &SurfaceChrome,
    dock: &SolvedEdgeDock,
    layers: &mut Layers,
    window: &mut Window,
    cx: &mut App,
) {
    let origin = chrome.bounds.origin;
    let bounds = logical_to_bounds(dock.bounds, origin);
    let owner = dock.owner();
    let horizontal = matches!(dock.physical_side, DockSide::Top | DockSide::Bottom);
    let rtl = chrome.direction == LayoutDirection::Rtl;
    let extent = px(24.).min(bounds.size.width).min(bounds.size.height);
    if dock.is_island() {
        let style = &chrome.style;
        let card = div()
            .size_full()
            .rounded(ResolvedMetrics::radius_for(
                style.metrics.island_radius,
                bounds.size.width,
                bounds.size.height,
            ))
            .bg(style.theme.drawers.island_bg)
            .when(style.shadows, gpui::Styled::shadow_lg);
        layers.mount(card.into_any_element(), bounds, chrome.bounds, window, cx);
    }
    if let Some(tree) = &dock.tree {
        build_tree_layers(
            chrome,
            (owner, dock.bounds),
            Some(dock),
            tree,
            layers,
            window,
            cx,
        );
    } else if let Some(strip_rect) = dock.collapsed_strip_bounds {
        let mut strip_bounds = logical_to_bounds(strip_rect, origin);
        if horizontal && dock.allow_mode_change {
            strip_bounds.size.width = (strip_bounds.size.width - extent).max(px(0.));
            if rtl {
                strip_bounds.origin.x += extent;
            }
        }
        let dockspace = chrome.workspace.read(cx).dockspace();
        let items: Vec<_> = dockspace
            .items_in_root(dock.root)
            .into_iter()
            .filter(|&item| dockspace.is_item_open(item))
            .collect();
        let strip = chrome.skin.render_edge_dock_strip(
            EdgeDockStripContext {
                workspace: chrome.workspace.clone(),
                surface: chrome.surface,
                dock,
                items: &items,
                lookup_panel: &|item| chrome.panel_for_chrome(item),
            },
            cx,
        );
        layers.mount(strip, strip_bounds, strip_bounds, window, cx);
    }
    if dock.is_island() {
        mount_card_border(
            layers,
            (
                chrome.style.metrics.island_radius,
                chrome.style.theme.drawers.island_border,
            ),
            bounds,
            bounds,
            window,
            cx,
        );
    }
    if !dock.auto_collapsed
        && let Some(handle_rect) = dock.resize_handle
    {
        let hb_bounds = logical_to_bounds(handle_rect, origin);
        let target = ActiveResizeTarget::EdgeDock {
            surface: chrome.surface,
            side: dock.side,
        };
        let hovered = chrome.resize_hover.as_ref() == Some(&target);
        let active = chrome.active_resize.as_ref() == Some(&target);
        let handle = chrome
            .skin
            .render_edge_dock_handle(dock, hovered, active, cx);
        layers.mount(handle, hb_bounds, hb_bounds, window, cx);
        layers.geometry.resize.push(ResizeHitbox {
            target,
            owner,
            hitbox: window.insert_hitbox(hb_bounds, HitboxBehavior::Normal),
        });
    }
    let has_header = dock.tree.as_ref().is_some_and(|tree| {
        tree.tabs.iter().any(|t| {
            t.header_bounds
                .and_then(|rect| rect.intersect(dock.bounds))
                .is_some()
        })
    });
    if !has_header && dock.allow_mode_change {
        // Keep the switch away from the collapsed strip's expand button and resize grip.
        let margin = if dock.open { px(6.) } else { px(0.) };
        let x = if !dock.open && (dock.physical_side == DockSide::Left || (horizontal && rtl)) {
            bounds.left()
        } else {
            (bounds.right() - margin - extent).max(bounds.left())
        };
        let y = if !dock.open && matches!(dock.physical_side, DockSide::Left | DockSide::Right) {
            bounds.bottom() - extent
        } else {
            (bounds.top() + margin).min(bounds.bottom() - extent)
        };
        let pill =
            chrome
                .skin
                .render_edge_mode_pill(chrome.workspace.clone(), chrome.surface, dock, cx);
        layers.mount(
            pill,
            Bounds::new(gpui::point(x, y), size(extent, extent)),
            bounds,
            window,
            cx,
        );
    }
}

fn mount_card_border(
    layers: &mut Layers,
    (radius, color): (Option<f32>, gpui::Hsla),
    bounds: Bounds<Pixels>,
    clip: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let border = div()
        .size_full()
        .rounded(ResolvedMetrics::radius_for(
            radius,
            bounds.size.width,
            bounds.size.height,
        ))
        .border_1()
        .border_color(color);
    layers.mount(border.into_any_element(), bounds, clip, window, cx);
}

fn build_floating_layer(
    chrome: &SurfaceChrome,
    floating: &SolvedFloating,
    padded_bounds: Bounds<Pixels>,
    layers: &mut Layers,
    window: &mut Window,
    cx: &mut App,
) -> FloatingHitboxes {
    let origin = chrome.bounds.origin;
    let outer = logical_to_bounds(floating.outer_bounds, origin);
    let clip = logical_to_bounds(floating.clip_bounds, origin);
    window.insert_hitbox(clip, HitboxBehavior::BlockMouse);
    // This probe belongs to the floating layer. The frame blocks the probes of surfaces
    // underneath it, while occluding children of this float can still block its probe.
    let drop_hitbox = window.insert_hitbox(clip, HitboxBehavior::Normal);

    let ws = chrome.workspace.read(cx);
    let panel_lookup = |item| chrome.panel_for_chrome(item);
    let context = FloatingChromeContext {
        workspace: chrome.workspace.clone(),
        surface: chrome.surface,
        floating,
        can_close: ws.can_close_scope_in_chrome(CloseScope::Root(floating.root), cx),
        can_pop_out: ws
            .dockspace()
            .can_pop_out(DragSource::Floating(floating.id))
            .is_ok(),
        can_dock_back: !ws.dockspace().policy().locked && ws.dockspace().policy().allow_docking,
        lookup_panel: &panel_lookup,
        border_width: chrome.floating_border_width,
    };
    let title = context.visible_title_bounds().map(|bounds| {
        let bounds = logical_to_bounds(bounds, origin);
        let title = chrome
            .skin
            .render_floating_title_bar(context.clone(), window, cx);
        (title, bounds)
    });

    // Prepaint the solved chrome and panes as children of the skinned frame. Their coordinates
    // remain surface-local, while the frame determines the surrounding visual treatment.
    let geometry = Rc::new(RefCell::new(TreeGeometry::default()));
    let measured = Rc::clone(&geometry);
    let inner_chrome = chrome.clone();
    let tree = floating.tree.clone();
    let root = (SurfaceHitOwner::Floating(floating.id), floating.clip_bounds);
    let body = canvas(
        move |_, window, cx| {
            let mut layers = Layers::default();
            window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                if let Some((title, title_bounds)) = title {
                    layers.mount(title, title_bounds, title_bounds, window, cx);
                }
                build_tree_layers(&inner_chrome, root, None, &tree, &mut layers, window, cx);
            });
            *measured.borrow_mut() = layers.geometry;
            layers.children
        },
        |_, mut children, window, cx| paint_children(&mut children, window, cx),
    )
    .size_full()
    .into_any_element();
    let frame = chrome.skin.render_floating_frame(context, body, cx);
    layers.mount(frame, outer, padded_bounds, window, cx);
    let geometry = std::mem::take(&mut *geometry.borrow_mut());
    layers.geometry.resize.extend(geometry.resize);
    layers.geometry.panes.extend(geometry.panes);
    layers.geometry.tab_bars.extend(geometry.tab_bars);

    for slot in &floating.resize_edges {
        if !slot.operable {
            continue;
        }
        let Some(visible) = slot.hit_bounds.intersect(floating.clip_bounds) else {
            continue;
        };
        let bounds = logical_to_bounds(visible, origin);
        let cursor = div()
            .size_full()
            .cursor(cursor_for_resize_edge(slot.edge))
            .into_any_element();
        layers.mount(cursor, bounds, bounds, window, cx);
    }

    FloatingHitboxes {
        id: floating.id,
        frame_hitbox: window.insert_hitbox(clip, HitboxBehavior::Normal),
        drop_hitbox,
    }
}

impl Element for DockspaceElement {
    type RequestLayoutState = ();
    type PrepaintState = DockspacePrepaintState;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::NamedInteger(
            "dockspace-surface".into(),
            self.surface.get(),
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
            if self.instance.is_none()
                && self.surface != primary
                && ws.surface_window_handle(primary) == Some(window.window_handle())
            {
                self.surface = primary;
            }
            let instance = self
                .instance
                .or_else(|| ws.host_surface_instance(self.surface));
            let solved = instance.and_then(|instance| {
                ws.solve_for_prepaint(instance, bounds, self.focus_handle.as_ref(), window, cx)
                    .ok()
            });
            let panels = ws
                .dockspace()
                .all_items()
                .into_iter()
                .filter_map(|id| ws.panel(id).map(|panel| (id, panel)))
                .collect();
            let chrome = SurfaceChrome {
                workspace: self.workspace.clone(),
                surface: self.surface,
                bounds,
                direction: ws.direction(),
                skin,
                style,
                focused_item: ws.focused_item(self.surface, window, cx),
                panels: Rc::new(panels),
                detached_panel: ws.live_preview_entity(),
                focused_node: ws
                    .focused_node(self.surface, window, cx)
                    .filter(|_| window.is_window_active()),
                hovered_tab: ws.hovered_tab(),
                hovered_tab_dwell: solved
                    .as_ref()
                    .and_then(|layout| layout.overlay.as_ref()?.hovered_tab_dwell),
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

        let mut drop_hitboxes = Vec::new();
        let mut layers = Layers::default();
        let mut floating_hitboxes = Vec::new();
        let needs_animation_frame = solved.as_ref().is_some_and(|layout| layout.motion_active);
        let origin = bounds.origin;
        let skin = &chrome.skin;

        if let Some(layout) = solved {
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
            let context = layout
                .overlay
                .as_ref()
                .or_else(|| {
                    matches!(
                        ws.dockspace().active_drag_hover_state(),
                        Some(DragHoverState::ForeignWindow | DragHoverState::OutsideWorkspace)
                    )
                    .then_some(&outside)
                })
                .map(|overlay| ws.overlay_context(self.surface, bounds, overlay, cx));

            let padded_bounds = logical_to_bounds(layout.padded_bounds, origin);
            for layer in paint_order(&layout) {
                let target = match layer {
                    SurfaceLayer::Main => {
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
                            let empty_bounds = logical_to_bounds(layout.main_bounds, origin);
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
                            let empty = skin.render_empty_surface(self.surface, window, cx);
                            layers.mount(empty, empty_bounds, empty_bounds, window, cx);
                        }
                        (SurfaceHitOwner::Main, layout.main_bounds)
                    }
                    SurfaceLayer::Drawer(dock) => {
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
                            drop_hitboxes.push(window.insert_hitbox(clip, HitboxBehavior::Normal));
                        }
                        build_edge_layer(&chrome, dock, &mut layers, window, cx);
                        (dock.owner(), dock.bounds)
                    }
                    SurfaceLayer::Floating(floating) => {
                        let hitboxes = build_floating_layer(
                            &chrome,
                            floating,
                            padded_bounds,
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
                ws.record_surface_hitboxes(instance, window, drop_hitboxes.clone(), tab_bars);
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
        let Some(instance) = prepaint.instance else {
            return;
        };
        let surface = instance.surface;

        // Register keyboard and modifier listeners BEFORE painting children so they attach to
        // `DockspaceElement`'s own ancestor dispatch node (where `self.focus_handle` was set in
        // `prepaint`), rather than whichever leaf child painted last.
        let ws_key = self.workspace.clone();
        let focus_scope = self.focus_handle.clone();
        window.on_key_event(move |ev: &KeyDownEvent, phase, window, cx| {
            if !ws_key.read(cx).matches_window(instance, window) {
                return;
            }
            if phase == DispatchPhase::Capture && ev.keystroke.key == "escape" {
                let cancelled = ws_key.update(cx, DockWorkspace::cancel_active_gestures);
                if cancelled {
                    cx.stop_propagation();
                }
                return;
            }
            let modifiers = ev.keystroke.modifiers;
            let key = ev.keystroke.key.as_str();
            let ctrl = modifiers.control && !modifiers.platform;
            let platform_close =
                cfg!(target_os = "macos") && modifiers.platform && !modifiers.control && key == "w";
            if phase != DispatchPhase::Bubble
                || !(ctrl || platform_close)
                || modifiers.alt
                || modifiers.function
                || !matches!(key, "tab" | "w")
                || ws_key.read(cx).has_active_gesture()
                || window.has_active_prompt()
                || window.context_stack().iter().any(|ctx| {
                    ["Input", "Dialog", "Sheet", "PopupMenu", "PopoverContent"]
                        .iter()
                        .any(|key| ctx.contains(key))
                })
            {
                return;
            }
            let handled = ws_key.update(cx, |ws, cx| match key {
                "tab" => {
                    ws.cycle_focused_tab(surface, if modifiers.shift { -1 } else { 1 }, window, cx)
                }
                "w" if !modifiers.shift => ws.close_focused_tab(surface, window, cx),
                _ => false,
            });
            if handled {
                if let Some(scope) = &focus_scope
                    && key == "tab"
                {
                    // Retain a keyboard target while the previous pane is being unmounted.
                    window.focus(scope, cx);
                }
                cx.stop_propagation();
            }
        });

        let ws_mods = self.workspace.clone();
        window.on_modifiers_changed(move |ev: &ModifiersChangedEvent, window, cx| {
            if ws_mods.read(cx).routes_gesture_to(instance)
                && ws_mods.read(cx).matches_window(instance, window)
            {
                ws_mods.update(cx, |ws, cx| {
                    ws.handle_modifiers_changed(surface, ev.modifiers, window, cx);
                });
            }
        });

        let ws_press = self.workspace.clone();
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            let ws = ws_press.read(cx);
            if phase != DispatchPhase::Capture || !ws.matches_window(instance, window) {
                return;
            }
            let active = ws.has_active_gesture();
            if active || ws.has_last_tab_click() {
                ws_press.update(cx, |ws, cx| {
                    ws.begin_tab_mouse_down(ev);
                    if active {
                        ws.cancel_active_gestures(cx);
                    }
                });
                if active && ev.button != MouseButton::Left {
                    cx.stop_propagation();
                }
            }
        });

        paint_children(&mut prepaint.children, window, cx);
        if self
            .workspace
            .read(cx)
            .resize_hover_target(instance)
            .is_some_and(|target| {
                Some(target)
                    != resize_target_under_pointer(
                        self.workspace
                            .read(cx)
                            .hit_owner_at(surface, window.mouse_position()),
                        &prepaint.resize_hitboxes,
                        |hitbox| hitbox.is_hovered(window),
                    )
                    .as_ref()
            })
        {
            // A new frame can occlude a pending or visible highlight without a mouse move.
            let workspace = self.workspace.downgrade();
            window.defer(cx, move |_, cx| {
                let _ = workspace.update(cx, |ws, cx| ws.clear_resize_hover(instance, cx));
            });
        }
        let (owns_active_gesture, active_cursor) = {
            let ws = self.workspace.read(cx);
            (
                ws.owns_gesture(instance),
                ws.active_gesture_cursor(instance),
            )
        };
        if self
            .workspace
            .read(cx)
            .gesture_capture_lost(instance, window)
        {
            let workspace = self.workspace.downgrade();
            window.defer(cx, move |window, cx| {
                let _ = workspace.update(cx, |ws, cx| {
                    if ws.matches_window(instance, window)
                        && ws.gesture_capture_lost(instance, window)
                    {
                        ws.cancel_active_gestures(cx);
                    }
                });
            });
        }
        // Anchor keyboard/modifier dispatch onto this surface during an active gesture when no
        // descendant panel is focused yet so Escape and live Shift/Alt modifiers always fire.
        if owns_active_gesture
            && let Some(focus_handle) = &self.focus_handle
            && window.focused(cx).is_none()
            && !window.has_active_prompt()
        {
            window.focus(focus_handle, cx);
        }
        if let Some(cursor) = active_cursor {
            window.set_window_cursor_style(cursor);
        }
        if prepaint.needs_animation_frame {
            window.request_animation_frame();
        }

        let ws_down = self.workspace.clone();
        let resize_down = prepaint.resize_hitboxes.clone();
        let floats_down = prepaint.floating_hitboxes.clone();
        let panes_down = prepaint.pane_hitboxes.clone();
        let focus_scope = self.focus_handle.clone();

        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if !ws_down.read(cx).matches_window(instance, window) {
                return;
            }
            let owner = ws_down.read(cx).hit_owner_at(surface, ev.position);
            if phase == DispatchPhase::Capture {
                if matches!(ev.button, MouseButton::Left | MouseButton::Right) {
                    let front_float = floats_down
                        .iter()
                        .rev()
                        .find(|frame| frame.frame_hitbox.is_hovered_at(ev.position, window))
                        .map(|frame| frame.id);
                    if let Some(floating) = front_float {
                        ws_down.update(cx, |ws, cx| {
                            ws.bring_floating_to_front(surface, floating, cx);
                        });
                    }
                    if let Some(pane) = panes_down.iter().rev().find(|pane| {
                        Some(pane.owner) == owner && pane.hitbox.is_hovered_at(ev.position, window)
                    }) {
                        ws_down.update(cx, |ws, cx| ws.focus_pane(surface, pane.node, cx));
                        let previous_focus = window.focused(cx);
                        if let Some(scope) = &focus_scope
                            && previous_focus.as_ref().is_none_or(|focus| {
                                focus != scope && !pane.focus_scope.contains(focus, window)
                            })
                        {
                            let scope = scope.clone();
                            let workspace = ws_down.downgrade();
                            window.defer(cx, move |window, cx| {
                                // A widget that took focus during this click keeps it.
                                if workspace
                                    .upgrade()
                                    .is_some_and(|ws| ws.read(cx).matches_window(instance, window))
                                    && window.focused(cx) == previous_focus
                                    && !window.has_active_prompt()
                                {
                                    window.focus(&scope, cx);
                                }
                            });
                        }
                    }
                }
                return;
            }
            if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                return;
            }
            let pos = ev.position;

            // Check floating windows front-to-back first. Inside the frontmost hovered float:
            //   1) resize edges -> 2) internal junctions -> 3) internal splitters.
            let resize_edge = floats_down
                .iter()
                .rev()
                .find(|fl| fl.frame_hitbox.is_hovered_at(pos, window))
                .and_then(|fl| {
                    let ws = ws_down.read(cx);
                    let local = point_to_logical(pos, ws.surface_origin(surface)?);
                    let frame = ws
                        .last_layout(surface)?
                        .contained
                        .iter()
                        .find(|frame| frame.id == fl.id)?;
                    Some((fl.id, frame.resize_edge_at(local)?))
                });
            if let Some((id, edge)) = resize_edge {
                ws_down.update(cx, |ws, cx| {
                    ws.begin_floating_resize_drag(surface, id, edge, pos, cx);
                });
                cx.stop_propagation();
                return;
            }
            let Some(target) = resize_target_under_pointer(owner, &resize_down, |hitbox| {
                hitbox.is_hovered_at(pos, window)
            }) else {
                return;
            };
            ws_down.update(cx, |ws, cx| match target {
                ActiveResizeTarget::Junction(id) if ev.click_count >= 2 => {
                    ws.equalize_splitters(surface, id.arms, cx);
                }
                ActiveResizeTarget::Junction(id) => ws.begin_junction_drag(surface, id, pos, cx),
                ActiveResizeTarget::Splitter(id) if ev.click_count >= 2 => {
                    ws.equalize_splitters(surface, [id], cx);
                }
                ActiveResizeTarget::Splitter(id) => ws.begin_splitter_drag(surface, id, pos, cx),
                ActiveResizeTarget::EdgeDock { side, .. } => {
                    ws.begin_edge_dock_drag(surface, side, pos, cx);
                }
                ActiveResizeTarget::Floating { .. } => unreachable!("handled by frame"),
            });
            cx.stop_propagation();
        });

        // Capture-phase Scroll & Pinch guards during active drag/resize (prevents underlying canvas scroll/zoom!).
        let ws_scroll = self.workspace.clone();
        window.on_mouse_event(move |_ev: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                let active = {
                    let ws = ws_scroll.read(cx);
                    ws.matches_window(instance, window) && (ws.is_dragging() || ws.is_resizing())
                };
                if active {
                    cx.stop_propagation();
                }
            }
        });

        let ws_pinch = self.workspace.clone();
        window.on_mouse_event(move |_ev: &PinchEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                let active = {
                    let ws = ws_pinch.read(cx);
                    ws.matches_window(instance, window) && (ws.is_dragging() || ws.is_resizing())
                };
                if active {
                    cx.stop_propagation();
                }
            }
        });

        let ws_move = self.workspace.clone();
        let resize_move = prepaint.resize_hitboxes.clone();
        let hitbox_move = prepaint.drop_hitboxes.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let pos = ev.position;
            let ws = ws_move.read(cx);
            if !ws.matches_window(instance, window)
                || (ws.has_active_gesture() && !ws.routes_gesture_to(instance))
            {
                return;
            }
            if ws.routes_gesture_to(instance)
                && (ev.pressed_button != Some(MouseButton::Left)
                    || ws.gesture_capture_lost(instance, window))
            {
                if ws.owns_gesture(instance) {
                    ws_move.update(cx, DockWorkspace::cancel_active_gestures);
                }
                return;
            }

            let surface_unoccluded = hitbox_move
                .iter()
                .any(|hitbox| hitbox.is_hovered_at(pos, window));
            let resize_hover = resize_target_under_pointer(
                ws.hit_owner_at(surface, pos),
                &resize_move,
                |hitbox| hitbox.bounds.contains(&pos) && hitbox.is_hovered_at(pos, window),
            );
            ws_move.update(cx, |ws, cx| {
                ws.handle_pointer_move(
                    instance,
                    pos,
                    ev.modifiers,
                    resize_hover,
                    surface_unoccluded,
                    window,
                    cx,
                );
            });
        });

        let ws_exit = self.workspace.clone();
        window.on_mouse_event(move |ev: &MouseExitEvent, phase, window, cx| {
            let ws = ws_exit.read(cx);
            if phase == DispatchPhase::Capture && ws.matches_window(instance, window) {
                let lost_gesture = ws.owns_gesture(instance)
                    && (ev.pressed_button != Some(MouseButton::Left)
                        || ws.gesture_capture_lost(instance, window));
                ws_exit.update(cx, |ws, cx| {
                    ws.clear_resize_hover(instance, cx);
                    if lost_gesture {
                        ws.cancel_active_gestures(cx);
                    }
                });
            }
        });

        let ws_up = self.workspace.clone();
        let hitbox_up = prepaint.drop_hitboxes.clone();
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
            // Listen in Capture so child buttons calling `stop_propagation()` inside custom headers
            // can never strand `pending_drag` or an active drag/resize gesture.
            if phase != DispatchPhase::Capture {
                return;
            }
            let (has_gesture, consumes_release) = {
                let ws = ws_up.read(cx);
                if !ws.matches_window(instance, window) {
                    return;
                }
                (
                    ws.routes_gesture_to(instance),
                    ws.owns_tab_press(instance) || ws.is_dragging() || ws.is_resizing(),
                )
            };
            if !has_gesture {
                if ws_up.read(cx).has_last_tab_click() {
                    ws_up.update(cx, |ws, _| ws.clear_last_tab_click());
                }
                return;
            }
            if ev.button != MouseButton::Left
                || ws_up.read(cx).gesture_capture_lost(instance, window)
            {
                // Non-left mouse release (e.g. right/middle click) cancels active gesture cleanly.
                ws_up.update(cx, |ws, cx| {
                    let _ = ws.cancel_active_gestures(cx);
                });
                if consumes_release {
                    cx.stop_propagation();
                }
                return;
            }
            let pos = ev.position;
            let surface_unoccluded = hitbox_up
                .iter()
                .any(|hitbox| hitbox.is_hovered_at(pos, window));
            ws_up.update(cx, |ws, cx| {
                ws.handle_pointer_up(surface, pos, ev.modifiers, surface_unoccluded, window, cx);
            });
            if consumes_release {
                cx.stop_propagation();
            }
        });
    }
}
