//! Zero-frame-lag custom GPUI [`Element`] implementing layout solving, `with_content_mask`
//! pane clipping, `Root` occlusion-safe hit-testing, measured tab-slot tracking, and
//! pointer/keyboard gesture guardrails.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dockspace::{
    DockSide, FloatingId, ItemId, JunctionId, LayoutDirection, LogicalRect, ResizeEdge,
    SolvedFloating, SolvedTree, SplitterId, SurfaceId, SurfaceLayout, TabKey,
};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, CursorStyle, DispatchPhase, Element,
    ElementId, Entity, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, IntoElement,
    KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement as _, PinchEvent, Pixels, Point, ScrollEvent, Style, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, size,
};
use gpui_kit::component::ActiveTheme as _;

use crate::multiview_bridge::{logical_to_bounds, point_to_logical};
use crate::panel::DockPanelHandle;
use crate::skin::{
    DockChromeSkin, FloatingChromeContext, OverlayRenderContext, TabBarRenderContext,
    TabSlotRecorder,
};
use crate::workspace::{DockWorkspace, MeasuredLocalTab, MeasuredTabBar, resolve_tab_slot_in_bars};

/// Zero-frame-lag GPUI element that solves and paints one [`SurfaceId`] of a [`DockWorkspace`].
pub struct DockspaceElement {
    workspace: Entity<DockWorkspace>,
    surface: SurfaceId,
}

impl DockspaceElement {
    /// Creates a new docking surface element bound to `workspace` and `surface`.
    #[must_use]
    pub const fn new(workspace: Entity<DockWorkspace>, surface: SurfaceId) -> Self {
        Self { workspace, surface }
    }
}

struct MountedChild {
    element: AnyElement,
    clip: Option<Bounds<Pixels>>,
}

#[derive(Clone)]
struct FloatingHitboxes {
    id: FloatingId,
    clip_bounds: Bounds<Pixels>,
    frame_hitbox: Hitbox,
    edge_hitboxes: Vec<(ResizeEdge, Hitbox)>,
}

#[derive(Clone)]
struct OwnedSplitterHitbox {
    id: SplitterId,
    floating_owner: Option<FloatingId>,
    hitbox: Hitbox,
}

#[derive(Clone)]
struct OwnedJunctionHitbox {
    id: JunctionId,
    floating_owner: Option<FloatingId>,
    hitbox: Hitbox,
}

struct PrepaintSnapshot {
    solved: Option<SurfaceLayout>,
    skin: Arc<dyn DockChromeSkin>,
    panels: BTreeMap<ItemId, DockPanelHandle>,
    hovered_splitter: Option<SplitterId>,
    hovered_junction: Option<JunctionId>,
    hovered_edge_dock: Option<DockSide>,
    is_resizing: bool,
    has_timers: bool,
}

/// Prepaint state preserved into `paint` for exact Z-order painting and hit-testing.
pub struct DockspacePrepaintState {
    origin: Point<Pixels>,
    surface_hitbox: Hitbox,
    overlay_hitbox: Option<Hitbox>,
    children: Vec<MountedChild>,
    splitter_hitboxes: Vec<OwnedSplitterHitbox>,
    junction_hitboxes: Vec<OwnedJunctionHitbox>,
    edge_handle_hitboxes: Vec<(DockSide, Hitbox)>,
    floating_hitboxes: Vec<FloatingHitboxes>,
    tab_bars: Vec<MeasuredTabBar>,
    needs_animation_frame: bool,
}

fn prepaint_mounted(
    element: &mut AnyElement,
    bounds: Bounds<Pixels>,
    clip: Option<Bounds<Pixels>>,
    window: &mut Window,
    cx: &mut App,
) {
    let available = size(
        AvailableSpace::Definite(bounds.size.width.max(px(0.0))),
        AvailableSpace::Definite(bounds.size.height.max(px(0.0))),
    );
    let mask = clip.map(|b| ContentMask { bounds: b });
    window.with_content_mask(mask, |window| {
        element.prepaint_as_root(bounds.origin, available, window, cx);
    });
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

#[allow(clippy::too_many_arguments)]
fn build_tree_layers(
    workspace: &Entity<DockWorkspace>,
    surface: SurfaceId,
    floating_owner: Option<FloatingId>,
    direction: LayoutDirection,
    tree: &SolvedTree,
    origin: Point<Pixels>,
    skin: &Arc<dyn DockChromeSkin>,
    panels: &BTreeMap<ItemId, DockPanelHandle>,
    hovered_splitter: Option<SplitterId>,
    hovered_junction: Option<&JunctionId>,
    is_resizing: bool,
    children: &mut Vec<MountedChild>,
    splitter_hitboxes: &mut Vec<OwnedSplitterHitbox>,
    junction_hitboxes: &mut Vec<OwnedJunctionHitbox>,
    tab_bars: &mut Vec<MeasuredTabBar>,
    window: &mut Window,
    cx: &mut App,
) {
    let lookup = |id: ItemId| panels.get(&id).cloned();

    // 1. Tabs containers (background + native TabBar headers with real prepaint tab measurement).
    for tabs in &tree.tabs {
        let outer = logical_to_bounds(tabs.bounds, origin);
        let mut bg = div()
            .w_full()
            .h_full()
            .bg(cx.theme().background)
            .into_any_element();
        prepaint_mounted(&mut bg, outer, Some(outer), window, cx);
        children.push(MountedChild {
            element: bg,
            clip: Some(outer),
        });

        if let Some(header_rect) = tabs.header_bounds {
            let header_bounds = logical_to_bounds(header_rect, origin);
            let active_panel = tabs
                .selected
                .and_then(TabKey::item)
                .and_then(|id| panels.get(&id).cloned());
            let (closable_keys, can_zoom_container) = {
                let ws = workspace.read(cx);
                let closable: BTreeSet<TabKey> = tabs
                    .members
                    .iter()
                    .filter(|m| ws.can_close_tab_key(m.key, cx))
                    .map(|m| m.key)
                    .collect();
                let zoomable = ws.can_zoom_tabs(tabs, cx);
                (closable, zoomable)
            };
            let can_close_member = |key: TabKey| closable_keys.contains(&key);
            let recorder = TabSlotRecorder::new();

            let mut bar = skin.render_tab_bar(
                TabBarRenderContext {
                    workspace: workspace.clone(),
                    surface,
                    tabs,
                    active_panel,
                    lookup_panel: &lookup,
                    can_close_member: &can_close_member,
                    can_zoom_container,
                    tab_slot_recorder: recorder.clone(),
                },
                window,
                cx,
            );
            prepaint_mounted(&mut bar, header_bounds, Some(header_bounds), window, cx);
            children.push(MountedChild {
                element: bar,
                clip: Some(header_bounds),
            });

            let (raw_tabs, raw_suffix) = recorder.take();
            let local_tabs: Vec<MeasuredLocalTab> = raw_tabs
                .into_iter()
                .filter_map(|slot| {
                    let bounds = bounds_to_local_rect(slot.bounds, origin)?;
                    let visible_bounds = bounds_to_local_rect(slot.visible_bounds, origin)?;
                    Some(MeasuredLocalTab {
                        key: slot.key,
                        ordinal: slot.ordinal,
                        selected: slot.selected,
                        bounds,
                        visible_bounds,
                    })
                })
                .collect();
            let suffix_local = raw_suffix.and_then(|b| bounds_to_local_rect(b, origin));

            tab_bars.push(MeasuredTabBar {
                node: tabs.node,
                floating_owner,
                header_local: header_rect,
                suffix_local,
                tabs: local_tabs,
                visible_count: tabs.members.iter().filter(|m| m.visible).count(),
                direction,
            });
        }
    }

    // 2. Active application panes (mounted directly as original GPUI AnyView with content mask!).
    for pane in &tree.panes {
        let layout_bounds = logical_to_bounds(pane.layout_bounds, origin);
        let clip_bounds = logical_to_bounds(pane.clip_bounds, origin);
        if clip_bounds.size.width <= px(0.5) || clip_bounds.size.height <= px(0.5) {
            continue;
        }
        let mut pane_el = if let Some(handle) = panels.get(&pane.item) {
            div()
                .w_full()
                .h_full()
                .bg(cx.theme().background)
                .child(handle.view())
                .into_any_element()
        } else {
            skin.render_missing_panel(pane.item, cx)
        };
        prepaint_mounted(&mut pane_el, layout_bounds, Some(clip_bounds), window, cx);
        children.push(MountedChild {
            element: pane_el,
            clip: Some(clip_bounds),
        });
    }

    // 3. Split / Grid dividers.
    for sp in &tree.splitters {
        let hit_bounds = logical_to_bounds(sp.hit_bounds, origin);
        let hovered = hovered_splitter == Some(sp.id);
        let active = hovered && is_resizing;
        let mut el = skin.render_splitter(sp, hovered, active, cx);
        prepaint_mounted(&mut el, hit_bounds, Some(hit_bounds), window, cx);
        children.push(MountedChild {
            element: el,
            clip: Some(hit_bounds),
        });
        if sp.operable {
            let hitbox = window.insert_hitbox(hit_bounds, HitboxBehavior::Normal);
            splitter_hitboxes.push(OwnedSplitterHitbox {
                id: sp.id,
                floating_owner,
                hitbox,
            });
        }
    }

    // 4. Multi-arm orthogonal junctions.
    for j in &tree.junctions {
        let hit_bounds = logical_to_bounds(j.hit_bounds, origin);
        let hovered = hovered_junction == Some(&j.id);
        let active = hovered && is_resizing;
        let mut el = skin.render_junction(j, hovered, active, cx);
        prepaint_mounted(&mut el, hit_bounds, Some(hit_bounds), window, cx);
        children.push(MountedChild {
            element: el,
            clip: Some(hit_bounds),
        });
        if j.operable {
            let hitbox = window.insert_hitbox(hit_bounds, HitboxBehavior::Normal);
            junction_hitboxes.push(OwnedJunctionHitbox {
                id: j.id.clone(),
                floating_owner,
                hitbox,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_floating_layer(
    workspace: &Entity<DockWorkspace>,
    surface: SurfaceId,
    direction: LayoutDirection,
    floating: &SolvedFloating,
    origin: Point<Pixels>,
    skin: &Arc<dyn DockChromeSkin>,
    panels: &BTreeMap<ItemId, DockPanelHandle>,
    hovered_splitter: Option<SplitterId>,
    hovered_junction: Option<&JunctionId>,
    is_resizing: bool,
    children: &mut Vec<MountedChild>,
    splitter_hitboxes: &mut Vec<OwnedSplitterHitbox>,
    junction_hitboxes: &mut Vec<OwnedJunctionHitbox>,
    floating_hitboxes: &mut Vec<FloatingHitboxes>,
    tab_bars: &mut Vec<MeasuredTabBar>,
    window: &mut Window,
    cx: &mut App,
) {
    let outer = logical_to_bounds(floating.outer_bounds, origin);
    let clip = logical_to_bounds(floating.clip_bounds, origin);
    let title_bounds = logical_to_bounds(floating.title_bounds, origin);

    // Block mouse bleed-through into underlying main panes!
    let frame_hitbox = window.insert_hitbox(clip, HitboxBehavior::BlockMouse);

    // Floating frame shell (respects `cx.theme().shadow` for flat-surface themes).
    let theme = cx.theme();
    let use_shadow = theme.shadow;
    let mut shell = div()
        .w_full()
        .h_full()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(if floating.is_frontmost {
            theme.primary.opacity(0.65)
        } else {
            theme.border
        })
        .bg(theme.background)
        .when(use_shadow, gpui::Styled::shadow_lg)
        .overflow_hidden()
        .into_any_element();
    prepaint_mounted(&mut shell, outer, Some(clip), window, cx);
    children.push(MountedChild {
        element: shell,
        clip: Some(clip),
    });

    // Title bar chrome (drag area and Pop-Out/Close buttons are wired cleanly inside the skin).
    let mut title_el = skin.render_floating_title_bar(
        FloatingChromeContext {
            workspace: workspace.clone(),
            surface,
            floating,
        },
        window,
        cx,
    );
    prepaint_mounted(&mut title_el, title_bounds, Some(clip), window, cx);
    children.push(MountedChild {
        element: title_el,
        clip: Some(clip),
    });

    // Inner docked tree inside this floating window (tagged with `Some(floating.id)`).
    build_tree_layers(
        workspace,
        surface,
        Some(floating.id),
        direction,
        &floating.tree,
        origin,
        skin,
        panels,
        hovered_splitter,
        hovered_junction,
        is_resizing,
        children,
        splitter_hitboxes,
        junction_hitboxes,
        tab_bars,
        window,
        cx,
    );

    // 8 resize edge/corner hitboxes.
    let mut edge_hitboxes = Vec::with_capacity(8);
    for slot in &floating.resize_edges {
        if !slot.operable {
            continue;
        }
        let eb = logical_to_bounds(slot.hit_bounds, origin);
        let mut cursor_el = div()
            .w_full()
            .h_full()
            .cursor(cursor_for_resize_edge(slot.edge))
            .into_any_element();
        prepaint_mounted(&mut cursor_el, eb, Some(eb), window, cx);
        children.push(MountedChild {
            element: cursor_el,
            clip: Some(eb),
        });
        let hb = window.insert_hitbox(eb, HitboxBehavior::Normal);
        edge_hitboxes.push((slot.edge, hb));
    }

    floating_hitboxes.push(FloatingHitboxes {
        id: floating.id,
        clip_bounds: clip,
        frame_hitbox,
        edge_hitboxes,
    });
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
        // 1. Solve layout at exact current `bounds` (0-frame resize lag!) and snapshot lightweight clones.
        let PrepaintSnapshot {
            solved,
            skin,
            panels,
            hovered_splitter,
            hovered_junction,
            hovered_edge_dock,
            is_resizing,
            has_timers,
        } = self.workspace.update(cx, |ws, cx| {
            let _ = ws.poll_timers(cx);
            let solved = ws.solve_for_prepaint(self.surface, bounds, window, cx).ok();
            let skin = ws.skin();
            let panels: BTreeMap<ItemId, DockPanelHandle> = ws
                .dockspace()
                .all_items()
                .into_iter()
                .filter_map(|id| ws.panel(id).map(|h| (id, h)))
                .collect();
            let hovered_splitter = ws.hovered_splitter();
            let hovered_junction = ws.hovered_junction();
            let hovered_edge_dock = ws.hovered_edge_dock(self.surface);
            let is_resizing = ws.is_resizing();
            let has_timers = ws.dockspace().next_timer_deadline().is_some();
            PrepaintSnapshot {
                solved,
                skin,
                panels,
                hovered_splitter,
                hovered_junction,
                hovered_edge_dock,
                is_resizing,
                has_timers,
            }
        });

        let surface_hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let mut overlay_hitbox = None;
        let mut children = Vec::new();
        let mut splitter_hitboxes = Vec::new();
        let mut junction_hitboxes = Vec::new();
        let mut edge_handle_hitboxes = Vec::new();
        let mut floating_hitboxes = Vec::new();
        let mut tab_bars = Vec::new();
        let mut needs_animation_frame = has_timers;
        let origin = bounds.origin;

        if let Some(layout) = solved {
            needs_animation_frame |= layout.motion_active;
            let direction = layout.direction;

            // Background canvas.
            let mut canvas_bg = div()
                .w_full()
                .h_full()
                .bg(cx.theme().background)
                .into_any_element();
            prepaint_mounted(&mut canvas_bg, bounds, Some(bounds), window, cx);
            children.push(MountedChild {
                element: canvas_bg,
                clip: Some(bounds),
            });

            // Layer 1A: Main docking tree.
            if let Some(main_tree) = &layout.main {
                build_tree_layers(
                    &self.workspace,
                    self.surface,
                    None,
                    direction,
                    main_tree,
                    origin,
                    &skin,
                    &panels,
                    hovered_splitter,
                    hovered_junction.as_ref(),
                    is_resizing,
                    &mut children,
                    &mut splitter_hitboxes,
                    &mut junction_hitboxes,
                    &mut tab_bars,
                    window,
                    cx,
                );
            }

            // Layer 1B: Collapsible edge docks (open trees + collapsed toggle strips + skinned resize handles).
            for dock in &layout.edge_docks {
                if dock.open {
                    if let Some(tree) = &dock.tree {
                        build_tree_layers(
                            &self.workspace,
                            self.surface,
                            None,
                            direction,
                            tree,
                            origin,
                            &skin,
                            &panels,
                            hovered_splitter,
                            hovered_junction.as_ref(),
                            is_resizing,
                            &mut children,
                            &mut splitter_hitboxes,
                            &mut junction_hitboxes,
                            &mut tab_bars,
                            window,
                            cx,
                        );
                    }
                } else if let Some(strip_rect) = dock.collapsed_strip_bounds {
                    let strip_bounds = logical_to_bounds(strip_rect, origin);
                    let mut strip_el =
                        skin.render_edge_dock_strip(self.workspace.clone(), self.surface, dock, cx);
                    prepaint_mounted(&mut strip_el, strip_bounds, Some(strip_bounds), window, cx);
                    children.push(MountedChild {
                        element: strip_el,
                        clip: Some(strip_bounds),
                    });
                }

                if let Some(handle_rect) = dock.resize_handle {
                    let hb_bounds = logical_to_bounds(handle_rect, origin);
                    let hovered = hovered_edge_dock == Some(dock.side);
                    let active = hovered && is_resizing;
                    let mut handle_el = skin.render_edge_dock_handle(dock, hovered, active, cx);
                    prepaint_mounted(&mut handle_el, hb_bounds, Some(hb_bounds), window, cx);
                    children.push(MountedChild {
                        element: handle_el,
                        clip: Some(hb_bounds),
                    });
                    let hb = window.insert_hitbox(hb_bounds, HitboxBehavior::Normal);
                    edge_handle_hitboxes.push((dock.side, hb));
                }
            }

            // Layer 2: Contained floating windows in back-to-front Z-order.
            for fl in &layout.contained {
                build_floating_layer(
                    &self.workspace,
                    self.surface,
                    direction,
                    fl,
                    origin,
                    &skin,
                    &panels,
                    hovered_splitter,
                    hovered_junction.as_ref(),
                    is_resizing,
                    &mut children,
                    &mut splitter_hitboxes,
                    &mut junction_hitboxes,
                    &mut floating_hitboxes,
                    &mut tab_bars,
                    window,
                    cx,
                );
            }

            // Publish measured tab-bar slots to `DockWorkspace` so cross-window drags reuse them!
            self.workspace.update(cx, |ws, _| {
                ws.set_measured_tab_bars(self.surface, tab_bars.clone());
            });

            // Layer 3: Active drag overlay (5-way DropGuides, drop preview rect, exact measured tab-gap bar).
            if let Some(overlay) = &layout.overlay {
                // Block mouse bleed-through into underlying panes while dragging; modals above
                // `DockspaceElement` (e.g. `gpui_base::Root`) still occlude `overlay_hitbox`!
                overlay_hitbox = Some(window.insert_hitbox(bounds, HitboxBehavior::BlockMouse));
                let measured_tab_gap_x = overlay.tab_gap.and_then(|gap| {
                    tab_bars
                        .iter()
                        .find(|tb| tb.node == gap.tabs_node)
                        .and_then(|tb| tb.measured_gap_x(gap.index))
                });
                let mut overlay_el = skin.render_overlay_with_context(
                    OverlayRenderContext {
                        overlay,
                        measured_tab_gap_x,
                    },
                    cx,
                );
                prepaint_mounted(&mut overlay_el, bounds, Some(bounds), window, cx);
                children.push(MountedChild {
                    element: overlay_el,
                    clip: Some(bounds),
                });
            }
        }

        DockspacePrepaintState {
            origin,
            surface_hitbox,
            overlay_hitbox,
            children,
            splitter_hitboxes,
            junction_hitboxes,
            edge_handle_hitboxes,
            floating_hitboxes,
            tab_bars,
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
        // 1. Paint all mounted children inside their exact content masks.
        for child in &mut prepaint.children {
            let mask = child.clip.map(|b| ContentMask { bounds: b });
            window.with_content_mask(mask, |window| {
                child.element.paint(window, cx);
            });
        }

        // 2. Drive smooth spring animations and dwell-to-activate-tab timers without idle wakeups.
        if prepaint.needs_animation_frame {
            window.request_animation_frame();
        }

        // 3. Register mouse & keyboard listeners honoring `Hitbox::is_hovered_at` (fail-closed over Root modals!).
        let surface = self.surface;
        let origin = prepaint.origin;
        let ws_down = self.workspace.clone();
        let junctions_down = prepaint.junction_hitboxes.clone();
        let splitters_down = prepaint.splitter_hitboxes.clone();
        let edges_down = prepaint.edge_handle_hitboxes.clone();
        let floats_down = prepaint.floating_hitboxes.clone();

        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                return;
            }
            let pos = ev.position;

            // Check floating windows front-to-back first. Inside the frontmost hovered float:
            //   1) resize edges -> 2) internal junctions -> 3) internal splitters -> 4) bring to front
            // without swallowing floating titlebar action buttons (`Pop Out` / `Close`) or inner widgets.
            for fl in floats_down.iter().rev() {
                for (edge, ehb) in &fl.edge_hitboxes {
                    if ehb.is_hovered_at(pos, window) {
                        ws_down.update(cx, |ws, cx| {
                            ws.begin_floating_resize_drag(surface, fl.id, *edge, pos, cx);
                        });
                        cx.stop_propagation();
                        return;
                    }
                }
                if fl.frame_hitbox.is_hovered_at(pos, window) {
                    for j in junctions_down
                        .iter()
                        .filter(|j| j.floating_owner == Some(fl.id))
                    {
                        if j.hitbox.is_hovered_at(pos, window) {
                            let jid = j.id.clone();
                            ws_down.update(cx, |ws, cx| {
                                ws.bring_floating_to_front(surface, fl.id, cx);
                                ws.begin_junction_drag(surface, jid, pos, cx);
                            });
                            cx.stop_propagation();
                            return;
                        }
                    }
                    for s in splitters_down
                        .iter()
                        .filter(|s| s.floating_owner == Some(fl.id))
                    {
                        if s.hitbox.is_hovered_at(pos, window) {
                            let sid = s.id;
                            ws_down.update(cx, |ws, cx| {
                                ws.bring_floating_to_front(surface, fl.id, cx);
                                if ev.click_count >= 2 {
                                    ws.equalize_splitter(surface, sid, cx);
                                } else {
                                    ws.begin_splitter_drag(surface, sid, pos, cx);
                                }
                            });
                            cx.stop_propagation();
                            return;
                        }
                    }
                    ws_down.update(cx, |ws, cx| {
                        ws.bring_floating_to_front(surface, fl.id, cx);
                    });
                    // Do NOT call `stop_propagation` so floating titlebar drag/buttons and inner
                    // widgets handle clicks normally; return so occluded background splitters are skipped!
                    return;
                }
            }

            // Background (non-floating) multi-arm junctions win over individual splitters.
            for j in junctions_down.iter().filter(|j| j.floating_owner.is_none()) {
                if j.hitbox.is_hovered_at(pos, window) {
                    let jid = j.id.clone();
                    ws_down.update(cx, |ws, cx| {
                        ws.begin_junction_drag(surface, jid, pos, cx);
                    });
                    cx.stop_propagation();
                    return;
                }
            }

            // Background split / grid dividers (double-click equalizes neighbors!).
            for s in splitters_down.iter().filter(|s| s.floating_owner.is_none()) {
                if s.hitbox.is_hovered_at(pos, window) {
                    let sid = s.id;
                    ws_down.update(cx, |ws, cx| {
                        if ev.click_count >= 2 {
                            ws.equalize_splitter(surface, sid, cx);
                        } else {
                            ws.begin_splitter_drag(surface, sid, pos, cx);
                        }
                    });
                    cx.stop_propagation();
                    return;
                }
            }

            // Edge dock resize handles.
            for (side, hb) in &edges_down {
                if hb.is_hovered_at(pos, window) {
                    ws_down.update(cx, |ws, cx| {
                        ws.begin_edge_dock_drag(surface, *side, pos, cx);
                    });
                    cx.stop_propagation();
                    return;
                }
            }
        });

        // Capture-phase Scroll & Pinch guards during active drag/resize (prevents underlying canvas scroll/zoom!).
        let ws_scroll = self.workspace.clone();
        window.on_mouse_event(move |_ev: &ScrollEvent, phase, _window, cx| {
            if phase == DispatchPhase::Capture {
                let active = {
                    let ws = ws_scroll.read(cx);
                    ws.is_dragging() || ws.is_resizing()
                };
                if active {
                    cx.stop_propagation();
                }
            }
        });

        let ws_pinch = self.workspace.clone();
        window.on_mouse_event(move |_ev: &PinchEvent, phase, _window, cx| {
            if phase == DispatchPhase::Capture {
                let active = {
                    let ws = ws_pinch.read(cx);
                    ws.is_dragging() || ws.is_resizing()
                };
                if active {
                    cx.stop_propagation();
                }
            }
        });

        let top_surface_hb = prepaint
            .overlay_hitbox
            .clone()
            .unwrap_or_else(|| prepaint.surface_hitbox.clone());
        let ws_move = self.workspace.clone();
        let junctions_move = prepaint.junction_hitboxes.clone();
        let splitters_move = prepaint.splitter_hitboxes.clone();
        let edges_move = prepaint.edge_handle_hitboxes.clone();
        let floats_move: Vec<(FloatingId, Bounds<Pixels>)> = prepaint
            .floating_hitboxes
            .iter()
            .map(|fl| (fl.id, fl.clip_bounds))
            .collect();
        let tab_bars_move = prepaint.tab_bars.clone();

        let top_hb_move = top_surface_hb.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let pos = ev.position;
            let active_gesture = ws_move.read(cx).has_active_gesture();

            // Safety guardrail: if capture was lost or left mouse button is no longer held during
            // an active gesture, cancel cleanly rather than leaving a stuck drag/resize!
            if active_gesture && ev.pressed_button != Some(MouseButton::Left) {
                ws_move.update(cx, |ws, cx| {
                    let _ = ws.cancel_active_gestures(cx);
                });
                return;
            }

            let surface_unoccluded = top_hb_move.is_hovered_at(pos, window);
            if !active_gesture && !surface_unoccluded {
                return;
            }

            let hovered_junction = junctions_move
                .iter()
                .find(|j| j.hitbox.is_hovered_at(pos, window))
                .map(|j| j.id.clone());
            let hovered_splitter = if hovered_junction.is_none() {
                splitters_move
                    .iter()
                    .find(|s| s.hitbox.is_hovered_at(pos, window))
                    .map(|s| s.id)
            } else {
                None
            };
            let hovered_edge = edges_move
                .iter()
                .find(|(_, hb)| hb.is_hovered_at(pos, window))
                .map(|(side, _)| *side);

            // Compute Z-order-aware measured TabDropSlot ONLY when our surface is NOT occluded by a Root modal!
            let tab_slot = if surface_unoccluded {
                let active_float_owner = floats_move
                    .iter()
                    .rev()
                    .find(|(_, clip)| clip.contains(&pos))
                    .map(|(id, _)| *id);
                let local = point_to_logical(pos, origin);
                resolve_tab_slot_in_bars(surface, local, active_float_owner, &tab_bars_move)
            } else {
                None
            };

            ws_move.update(cx, |ws, cx| {
                ws.handle_pointer_move(
                    surface,
                    pos,
                    ev.modifiers,
                    hovered_splitter,
                    hovered_junction,
                    hovered_edge,
                    tab_slot,
                    window,
                    cx,
                );
            });
        });

        let ws_up = self.workspace.clone();
        let floats_up: Vec<(FloatingId, Bounds<Pixels>)> = prepaint
            .floating_hitboxes
            .iter()
            .map(|fl| (fl.id, fl.clip_bounds))
            .collect();
        let tab_bars_up = prepaint.tab_bars.clone();
        let top_hb_up = top_surface_hb;
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
            // Listen in Capture so child buttons calling `stop_propagation()` inside custom headers
            // can never strand `pending_drag` or an active drag/resize gesture.
            if phase != DispatchPhase::Capture {
                return;
            }
            let (has_gesture, was_active_drag_or_resize) = {
                let ws = ws_up.read(cx);
                (
                    ws.has_active_gesture(),
                    ws.dockspace().is_dragging() || ws.dockspace().is_resizing(),
                )
            };
            if !has_gesture {
                return;
            }
            if ev.button != MouseButton::Left {
                // Non-left mouse release (e.g. right/middle click) cancels active gesture cleanly.
                ws_up.update(cx, |ws, cx| {
                    let _ = ws.cancel_active_gestures(cx);
                });
                if was_active_drag_or_resize {
                    cx.stop_propagation();
                }
                return;
            }
            let pos = ev.position;
            let tab_slot = if top_hb_up.is_hovered_at(pos, window) {
                let active_float_owner = floats_up
                    .iter()
                    .rev()
                    .find(|(_, clip)| clip.contains(&pos))
                    .map(|(id, _)| *id);
                let local = point_to_logical(pos, origin);
                resolve_tab_slot_in_bars(surface, local, active_float_owner, &tab_bars_up)
            } else {
                None
            };
            ws_up.update(cx, |ws, cx| {
                ws.handle_pointer_up(surface, pos, ev.modifiers, tab_slot, window, cx);
            });
            // Stop propagation only when finishing a real drag/resize (never swallow a plain tab click!).
            if was_active_drag_or_resize {
                cx.stop_propagation();
            }
        });

        let ws_key = self.workspace.clone();
        window.on_key_event(move |ev: &KeyDownEvent, phase, _window, cx| {
            if phase == DispatchPhase::Capture && ev.keystroke.key == "escape" {
                let cancelled = ws_key.update(cx, DockWorkspace::cancel_active_gestures);
                if cancelled {
                    cx.stop_propagation();
                }
            }
        });
    }
}
