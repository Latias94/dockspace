//! Cross-window gesture, presentation, and persistence regressions against the public core API.

#![cfg(feature = "multiview")]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::num::NonZeroUsize;
use std::time::Duration;

use dockspace::*;

const LEFT_POP: SurfaceId = SurfaceId::const_new::<20>();
const ABOVE_POP: SurfaceId = SurfaceId::const_new::<21>();
const SIDES: [DockSide; 4] = [
    DockSide::Left,
    DockSide::Right,
    DockSide::Top,
    DockSide::Bottom,
];
const DIRECTIONS: [LayoutDirection; 2] = [LayoutDirection::Ltr, LayoutDirection::Rtl];

fn item(id: u64) -> ItemId {
    ItemId::try_from(id).unwrap()
}

fn root(id: u64) -> RootId {
    RootId::try_from(id).unwrap()
}

fn point(x: f64, y: f64) -> LogicalPoint {
    LogicalPoint::new(x, y).unwrap()
}

fn pixel(x: f64, y: f64) -> PhysicalPoint {
    PhysicalPoint::new(x, y).unwrap()
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> LogicalRect {
    LogicalRect::new(x, y, w, h).unwrap()
}

fn physical(x: f64, y: f64, w: f64, h: f64) -> PhysicalRect {
    PhysicalRect::new(x, y, w, h).unwrap()
}

fn size(w: f64, h: f64) -> LogicalRect {
    rect(0.0, 0.0, w, h)
}

fn workspace(surfaces: impl IntoIterator<Item = DockSurface>, policy: DockPolicy) -> Dockspace {
    Dockspace::from_layout(DockLayout::new(surfaces).unwrap(), policy).unwrap()
}

fn primary(node: DockNode) -> DockSurface {
    DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, node))
}

fn pop(surface: SurfaceId, node: DockNode) -> DockSurface {
    DockSurface::new(surface, DockRoot::new(root(surface.get()), node))
}

fn floating(id: u64, node: DockNode, bounds: LogicalRect) -> FloatingSpec {
    FloatingSpec::new(
        FloatingId::try_from(id).unwrap(),
        DockRoot::new(root(id), node),
        bounds,
    )
}

fn compare() -> TabDecl {
    DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(item(10)), DockNode::pane(item(11))],
    )
    .unwrap()
    .named_tab("Compare Split")
}

fn grid(ids: [u64; 4]) -> DockNode {
    let two = NonZeroUsize::new(2).unwrap();
    DockNode::grid(
        GridShape::Fixed {
            rows: two,
            columns: two,
        },
        ids.map(|id| DockNode::tabs([item(id)])),
    )
    .unwrap()
}

fn tab(ds: &Dockspace, id: u64) -> DragSource {
    let id = item(id);
    let loc = ds.item_location(id).unwrap();
    assert!(
        loc.tab_index.is_some(),
        "{id:?} must have a direct tab handle"
    );
    DragSource::Tab {
        tabs: loc.node,
        key: TabKey::Item(id),
    }
}

fn layout_tab(ds: &Dockspace, tabs: NodeId, title: &str) -> DragSource {
    let member = ds
        .tabs_members(tabs)
        .unwrap()
        .into_iter()
        .find(|m| m.layout_title.as_deref() == Some(title))
        .unwrap();
    assert!(matches!(member.key, TabKey::Layout(_)));
    DragSource::Tab {
        tabs,
        key: member.key,
    }
}

fn begin(ds: &mut Dockspace, source: DragSource) -> SurfaceId {
    ds.begin_drag(source, point(16.0, 12.0), Some((360.0, 240.0)))
        .unwrap()
}

fn frame(
    ds: &mut Dockspace,
    surface: SurfaceId,
    bounds: LogicalRect,
    dir: LayoutDirection,
) -> SurfaceLayout {
    ds.solve_frame(surface, bounds, dir, &DefaultMetrics)
        .unwrap()
}

fn assert_painted(frame: &SurfaceLayout, id: u64) {
    assert!(
        frame.all_panes().any(|pane| pane.item == item(id)
            && pane.clip_bounds.width() > 0.0
            && pane.clip_bounds.height() > 0.0),
        "item {id} is hidden on {:?} under {:?}",
        frame.surface,
        frame.zoomed
    );
}

fn monitors() -> Vec<MonitorWorkArea> {
    [
        (
            physical(0.0, 0.0, 1920.0, 1080.0),
            physical(0.0, 0.0, 1920.0, 1040.0),
            1.0,
            true,
        ),
        (
            physical(-1920.0, 0.0, 1920.0, 1080.0),
            physical(-1920.0, 24.0, 1920.0, 1056.0),
            1.5,
            false,
        ),
        (
            physical(320.0, -1440.0, 2560.0, 1440.0),
            physical(320.0, -1400.0, 2560.0, 1400.0),
            2.0,
            false,
        ),
    ]
    .map(|(bounds, work, scale, primary)| {
        MonitorWorkArea::physical(work, bounds, ScaleFactor::new(scale).unwrap(), primary)
    })
    .to_vec()
}

struct Desktop {
    monitors: Vec<MonitorWorkArea>,
    windows: Vec<ViewportSnapshot>,
    direction: LayoutDirection,
    now: Duration,
}

impl Desktop {
    fn new(
        windows: impl IntoIterator<Item = (SurfaceId, LogicalRect)>,
        direction: LayoutDirection,
    ) -> Self {
        let desktop_slots = [
            (96.0, 80.0, 1.0),
            (-1730.0, 130.0, 1.5),
            (520.0, -1230.0, 2.0),
            (1070.0, 90.0, 1.0),
        ];
        let windows = windows
            .into_iter()
            .zip(desktop_slots)
            .map(|((surface, logical_bounds), (x, y, scale))| {
                let w = logical_bounds.width() * scale;
                let h = logical_bounds.height() * scale;
                ViewportSnapshot {
                    window_client_bounds: None,
                    desktop_unit_scale: ScaleFactor::new(scale).unwrap(),
                    surface,
                    outer_bounds: physical(x - 8.0, y - 28.0, w + 16.0, h + 36.0),
                    client_bounds: physical(x, y, w, h),
                    logical_bounds,
                    scale_factor: ScaleFactor::new(scale).unwrap(),
                    is_focused: surface == MAIN_SURFACE,
                }
            })
            .collect();
        Self {
            monitors: monitors(),
            windows,
            direction,
            now: Duration::ZERO,
        }
    }

    fn cursor(&self, surface: SurfaceId, local: LogicalPoint) -> PhysicalPoint {
        let window = self.windows.iter().find(|v| v.surface == surface).unwrap();
        let scale = window.scale_factor.get();
        pixel(
            window.client_bounds.x() + (local.x() - window.logical_bounds.x()) * scale,
            window.client_bounds.y() + (local.y() - window.logical_bounds.y()) * scale,
        )
    }

    fn sample(&self, cursor: PhysicalPoint) -> DesktopDragInput {
        let window = self
            .windows
            .iter()
            .rev()
            .find(|v| v.outer_bounds.contains(cursor));
        let client = window.filter(|v| v.client_bounds.contains(cursor));
        DesktopDragInput {
            cursor,
            hovered_surface: client.map(|v| v.surface),
            hovered_local_pos: client.map(|v| {
                let scale = v.scale_factor.get();
                point(
                    v.logical_bounds.x() + (cursor.x() - v.client_bounds.x()) / scale,
                    v.logical_bounds.y() + (cursor.y() - v.client_bounds.y()) / scale,
                )
            }),
            over_foreign_window: false,
            over_own_chrome: window.is_some() && client.is_none(),
            monitors: self.monitors.clone(),
            viewports: self.windows.clone(),
        }
    }

    fn feed(
        &mut self,
        ds: &mut Dockspace,
        desktop: DesktopDragInput,
        slot: Option<TabDropSlot>,
        modifiers: DragModifiers,
        metrics: &dyn LayoutMetrics,
    ) -> Result<DragStatus, DockError> {
        self.now += Duration::from_millis(16);
        ds.update_drag(
            &DragUpdate {
                over_own_chrome: false,
                surface: None,
                local_pos: None,
                surface_bounds: None,
                direction: self.direction,
                tab_slot: slot,
                modifiers,
                now: self.now,
                desktop: Some(desktop),
            },
            metrics,
        )
    }

    fn at(
        &mut self,
        ds: &mut Dockspace,
        cursor: PhysicalPoint,
        slot: Option<TabDropSlot>,
    ) -> DragStatus {
        self.feed(
            ds,
            self.sample(cursor),
            slot,
            DragModifiers::default(),
            &DefaultMetrics,
        )
        .unwrap()
    }

    fn on(
        &mut self,
        ds: &mut Dockspace,
        surface: SurfaceId,
        pos: LogicalPoint,
        slot: Option<TabDropSlot>,
    ) -> DragStatus {
        let cursor = self.cursor(surface, pos);
        assert_eq!(self.sample(cursor).hovered_surface, Some(surface));
        self.at(ds, cursor, slot)
    }

    fn bounds_for_live_windows(&self) -> BTreeMap<SurfaceId, LogicalRect> {
        self.windows
            .iter()
            .map(|v| (v.surface, v.logical_bounds))
            .collect()
    }
}

fn preview(status: &DragStatus) -> (SurfaceId, PhysicalRect) {
    let Some(DragTarget::NativeTearOff {
        surface,
        outer_bounds,
    }) = status.target
    else {
        panic!("expected native tear-off, got {status:?}");
    };
    (surface, outer_bounds)
}

#[test]
fn closing_last_zoomed_central_tab_restores_other_roots() {
    for root_zoom in [false, true] {
        let mut ds = workspace(
            [
                primary(DockNode::central_tabs([item(1)])).with_floating(floating(
                    8,
                    DockNode::tabs([item(2)]),
                    rect(250.0, 140.0, 330.0, 240.0),
                )),
            ],
            DockPolicy::default(),
        );
        let node = ds.item_location(item(1)).unwrap().node;
        let zoom = if root_zoom {
            ZoomTarget::Root(MAIN_ROOT)
        } else {
            ZoomTarget::Node(node)
        };
        ds.zoom(MAIN_SURFACE, zoom).unwrap();
        ds.drain_events();
        assert_eq!(
            ds.request_close(CloseScope::Item(item(1))).unwrap(),
            CloseOutcome::Closed {
                items: vec![item(1)]
            }
        );
        assert_eq!(ds.main_root(MAIN_SURFACE), Some(MAIN_ROOT));
        assert_eq!(ds.zoomed(MAIN_SURFACE), None);
        assert!(ds.drain_events().contains(&DockEvent::ZoomChanged {
            surface: MAIN_SURFACE,
            target: None
        }));
        assert_painted(
            &frame(
                &mut ds,
                MAIN_SURFACE,
                size(900.0, 640.0),
                LayoutDirection::Ltr,
            ),
            2,
        );
    }
}

#[test]
fn selecting_an_empty_nested_anchor_does_not_leave_a_blank_zoom() {
    for root_zoom in [false, true] {
        let content = DockNode::composed_tabs([
            item(1).into(),
            DockNode::central_tabs([]).named_tab("Empty canvas"),
        ]);
        let mut ds = workspace([primary(content)], DockPolicy::default());
        let owner = ds.item_location(item(1)).unwrap().node;
        let zoom = if root_zoom {
            ZoomTarget::Root(MAIN_ROOT)
        } else {
            ZoomTarget::Node(owner)
        };
        ds.zoom(MAIN_SURFACE, zoom).unwrap();
        let DragSource::Tab { tabs, key } = layout_tab(&ds, owner, "Empty canvas") else {
            unreachable!()
        };
        ds.drain_events();
        assert!(ds.select_tab(tabs, key).unwrap());
        assert_eq!(ds.zoomed(MAIN_SURFACE), None);
        assert!(ds.drain_events().contains(&DockEvent::ZoomChanged {
            surface: MAIN_SURFACE,
            target: None,
        }));
    }
}

#[test]
fn dock_back_reveals_a_pop_out_in_all_primary_presentations() {
    for dir in DIRECTIONS {
        for scenario in ["empty central", "full", "zoomed", "overlapping floats"] {
            for explicit in [false, true] {
                let empty = scenario == "empty central";
                let mut main = primary(if empty {
                    DockNode::central_tabs([])
                } else {
                    DockNode::equal_split(
                        Axis::Horizontal,
                        [DockNode::central_tabs([item(1)]), DockNode::tabs([item(2)])],
                    )
                    .unwrap()
                });
                if scenario == "overlapping floats" {
                    for i in 3..=5 {
                        main = main.with_floating(floating(
                            i,
                            DockNode::tabs([item(i)]),
                            rect(300.0, 160.0, 330.0, 240.0),
                        ));
                    }
                }
                let mut ds = workspace(
                    [main, pop(LEFT_POP, DockNode::tabs([item(7)]))],
                    DockPolicy::default(),
                );
                if scenario == "zoomed" {
                    ds.zoom(MAIN_SURFACE, ZoomTarget::Item(item(2))).unwrap();
                }
                let bounds = size(900.0, 640.0);
                let before = frame(&mut ds, MAIN_SURFACE, bounds, dir);
                if explicit {
                    let node = if empty {
                        before.all_tabs().next().unwrap().node
                    } else {
                        let id = if scenario == "overlapping floats" {
                            5
                        } else {
                            1
                        };
                        ds.item_location(item(id)).unwrap().node
                    };
                    ds.dock_back(LEFT_POP, node, DropZone::Center).unwrap();
                } else {
                    ds.dock_back_to_primary(LEFT_POP).unwrap();
                }
                assert_eq!(ds.surfaces(), [MAIN_SURFACE], "{scenario}");
                assert_eq!(
                    ds.drain_effects(),
                    [DockEffect::CloseSurface { surface: LEFT_POP }]
                );
                assert_painted(&frame(&mut ds, MAIN_SURFACE, bounds, dir), 7);
            }
        }
    }
}

#[test]
fn dock_back_from_a_zoomed_workspace_reveals_an_inactive_nested_anchor() {
    let main = DockNode::composed_tabs([
        item(1).into(),
        DockNode::central_tabs([item(2)]).named_tab("Nested anchor"),
    ]);
    let mut ds = workspace(
        [primary(main), pop(LEFT_POP, DockNode::tabs([item(3)]))],
        DockPolicy::default(),
    );
    ds.zoom(MAIN_SURFACE, ZoomTarget::Item(item(1))).unwrap();
    ds.dock_back_to_primary(LEFT_POP).unwrap();
    assert_eq!(ds.zoomed(MAIN_SURFACE), None);
    assert_eq!(
        ds.item_location(item(3)).unwrap().node,
        ds.item_location(item(2)).unwrap().node
    );
    assert_painted(
        &frame(
            &mut ds,
            MAIN_SURFACE,
            size(840.0, 580.0),
            LayoutDirection::Ltr,
        ),
        3,
    );
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::CloseSurface { surface: LEFT_POP }]
    );
}

#[test]
fn floats_hidden_by_zoom_are_reachable_after_shrink_on_both_surfaces() {
    for surface in [MAIN_SURFACE, LEFT_POP] {
        let original = rect(620.0, 450.0, 240.0, 160.0);
        let spec = floating(8, DockNode::tabs([item(3)]), original);
        let mut main = primary(DockNode::tabs([item(1)]));
        let mut left = pop(LEFT_POP, DockNode::tabs([item(2)]));
        let active = if surface == MAIN_SURFACE {
            main = main.with_floating(spec);
            1
        } else {
            left = left.with_floating(spec);
            2
        };
        let mut ds = workspace([main, left], DockPolicy::default());
        let big = size(900.0, 640.0);
        let small = size(320.0, 210.0);
        let dir = LayoutDirection::Rtl;
        let initial = frame(&mut ds, surface, big, dir).contained[0].clone();
        ds.zoom(surface, ZoomTarget::Item(item(active))).unwrap();
        let zoomed = frame(&mut ds, surface, small, dir);
        assert!(
            zoomed.contained.is_empty(),
            "zoom must hide the floating frame"
        );
        assert!(ds.unzoom(surface).unwrap());
        let shown = frame(&mut ds, surface, small, dir).contained.remove(0);
        let grip = shown
            .title_bounds
            .intersect(small)
            .expect("float has a reachable title bar");
        assert!(grip.width() >= 40.0 && grip.height() >= 20.0, "{grip:?}");

        let origin = grip.center();
        ds.begin_floating_move(surface, shown.id, origin).unwrap();
        ds.update_resize(point(origin.x() - 12.0, origin.y() - 14.0), &DefaultMetrics)
            .unwrap();
        let moved = frame(&mut ds, surface, small, dir).contained.remove(0);
        assert_eq!(
            moved.outer_bounds,
            shown.outer_bounds.translate(-12.0, -14.0).unwrap()
        );
        assert!(ds.cancel_resize());
        assert_eq!(ds.floating_bounds(surface, shown.id), Some(original));
        assert_eq!(
            frame(&mut ds, surface, big, dir).contained[0].outer_bounds,
            initial.outer_bounds
        );
    }
}

#[test]
fn missing_hover_geometry_cannot_turn_a_known_window_into_empty_desktop() {
    let mut ds = workspace(
        [
            primary(DockNode::tabs([item(1)])),
            pop(LEFT_POP, DockNode::tabs([item(2)])),
        ],
        DockPolicy::default(),
    );
    let bounds = size(800.0, 550.0);
    let mut desktop = Desktop::new(
        [(MAIN_SURFACE, bounds), (LEFT_POP, bounds)],
        LayoutDirection::Ltr,
    );
    let source = tab(&ds, 1);
    begin(&mut ds, source);
    let (provisional, _) = preview(&desktop.at(&mut ds, pixel(-100.0, 800.0), None));
    ds.drain_effects();

    let mut incomplete = desktop.sample(desktop.cursor(LEFT_POP, bounds.center()));
    assert_eq!(incomplete.hovered_surface, Some(LEFT_POP));
    incomplete.viewports.retain(|v| v.surface != LEFT_POP);
    let status = desktop
        .feed(
            &mut ds,
            incomplete,
            None,
            DragModifiers::default(),
            &DefaultMetrics,
        )
        .unwrap();
    assert_eq!(status.target, None);
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::SetSurfaceVisible {
            surface: provisional,
            visible: false
        }]
    );
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    assert_eq!(ds.surface_kind(provisional), None);
    assert_eq!(ds.item_location(item(1)).unwrap().surface, MAIN_SURFACE);
}

#[test]
fn an_occluded_tab_slot_cannot_receive_a_cross_window_drop() {
    let mut ds = workspace(
        [
            (12..=14).fold(primary(DockNode::tabs([item(1)])), |main, id| {
                main.with_floating(floating(
                    id,
                    DockNode::tabs([item(id), item(id + 100)]),
                    rect(240.0, 120.0, 380.0, 300.0),
                ))
            }),
            pop(LEFT_POP, DockNode::tabs([item(2)])),
        ],
        DockPolicy::default(),
    );
    let bounds = size(840.0, 580.0);
    let mut desktop = Desktop::new(
        [(MAIN_SURFACE, bounds), (LEFT_POP, bounds)],
        LayoutDirection::Ltr,
    );
    let lower = ds.item_location(item(12)).unwrap();
    let before = frame(&mut ds, MAIN_SURFACE, bounds, desktop.direction);
    assert_eq!(before.contained.len(), 3);
    let header = before
        .all_tabs()
        .find(|t| t.node == lower.node)
        .unwrap()
        .header_bounds
        .unwrap();
    let slot = TabDropSlot {
        surface: MAIN_SURFACE,
        tabs_node: lower.node,
        index: 1,
        hovered_tab: Some(TabKey::Item(item(112))),
    };
    let source = tab(&ds, 2);
    begin(&mut ds, source);
    let covered = desktop.on(&mut ds, MAIN_SURFACE, header.center(), Some(slot));
    assert!(
        !matches!(covered.target, Some(DragTarget::TabGap { tabs_node, .. }) if tabs_node == lower.node),
        "covered drop target {covered:?}"
    );
    assert_eq!(covered.next_timer, None);

    assert!(
        ds.bring_floating_to_front(MAIN_SURFACE, lower.floating.unwrap())
            .unwrap()
    );
    let exposed = desktop.on(&mut ds, MAIN_SURFACE, header.center(), Some(slot));
    assert!(
        matches!(exposed.target, Some(DragTarget::TabGap { tabs_node, index: 1, .. }) if tabs_node == lower.node)
    );
    let solved = frame(&mut ds, MAIN_SURFACE, bounds, desktop.direction);
    assert_eq!(solved.contained.last().unwrap().id, lower.floating.unwrap());
    assert_eq!(solved.overlay.unwrap().target_floating(), lower.floating);
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
    assert_eq!(ds.item_location(item(2)).unwrap().floating, lower.floating);
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::CloseSurface { surface: LEFT_POP }]
    );
}

#[test]
fn closing_zoom_inside_an_active_desktop_drop_invalidates_its_target() {
    let dir = LayoutDirection::Ltr;
    let bounds = size(840.0, 580.0);
    let mut ds = workspace(
        [
            primary(DockNode::tabs([item(1)])).with_edge_dock(EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(root(3), DockNode::tabs([item(3)])),
                190.0,
            )),
            pop(LEFT_POP, DockNode::tabs([item(2)])),
        ],
        DockPolicy::default(),
    );
    let mut desktop = Desktop::new([(MAIN_SURFACE, bounds), (LEFT_POP, bounds)], dir);
    let drawer = ds.item_location(item(3)).unwrap();
    ds.zoom(MAIN_SURFACE, ZoomTarget::Root(drawer.root))
        .unwrap();
    let zoomed = frame(&mut ds, MAIN_SURFACE, bounds, dir);
    let source = tab(&ds, 2);
    begin(&mut ds, source);
    let header = zoomed.all_tabs().next().unwrap().header_bounds.unwrap();
    let status = desktop.on(
        &mut ds,
        MAIN_SURFACE,
        header.center(),
        Some(TabDropSlot {
            surface: MAIN_SURFACE,
            tabs_node: drawer.node,
            index: 1,
            hovered_tab: None,
        }),
    );
    assert!(matches!(status.target, Some(DragTarget::TabGap { .. })));
    ds.set_edge_dock_open(MAIN_SURFACE, DockSide::Left, false)
        .unwrap();
    assert!(ds.unzoom(MAIN_SURFACE).unwrap());
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    assert_eq!(ds.item_location(item(2)).unwrap().surface, LEFT_POP);
    assert_eq!(ds.active_drag_source(), None);
}

#[test]
fn viewport_shock_or_direction_flip_invalidates_a_cached_desktop_drop() {
    let wide = size(1250.0, 850.0);
    for (bounds, dir) in [
        (size(240.0, 160.0), LayoutDirection::Ltr),
        (wide, LayoutDirection::Rtl),
    ] {
        let mut ds = workspace(
            [drawers(), pop(LEFT_POP, DockNode::tabs([item(40)]))],
            DockPolicy::default(),
        );
        let mut host = HostWindows::mount(&mut ds);
        let mut desktop = Desktop::new(
            [(MAIN_SURFACE, wide), (LEFT_POP, wide)],
            LayoutDirection::Ltr,
        );
        let drawer = ds.item_location(item(31)).unwrap().node;
        let initial = frame(&mut ds, MAIN_SURFACE, wide, desktop.direction);
        let source = tab(&ds, 40);
        begin(&mut ds, source);
        let (provisional, _) = preview(&desktop.at(&mut ds, pixel(-1920.0, 5.0), None));
        host.receive(&mut ds);
        hover_tab(&mut ds, &mut desktop, &initial, drawer);
        assert_eq!(
            host.receive(&mut ds),
            [DockEffect::SetSurfaceVisible {
                surface: provisional,
                visible: false
            }]
        );
        assert!(frame(&mut ds, MAIN_SURFACE, bounds, dir).overlay.is_none());
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
        assert_eq!(
            host.receive(&mut ds),
            [DockEffect::CloseSurface {
                surface: provisional
            }]
        );
        assert_eq!(ds.item_location(item(40)).unwrap().surface, LEFT_POP);
        host.assert_idle(&ds);
    }
}

#[derive(Default)]
struct HostWindows {
    pop_outs: BTreeSet<SurfaceId>,
    provisional: Option<(SurfaceId, bool)>,
}

impl HostWindows {
    fn mount(ds: &mut Dockspace) -> Self {
        ds.emit_open_pop_out_effects();
        let mut host = Self::default();
        host.receive(ds);
        host
    }

    fn receive(&mut self, ds: &mut Dockspace) -> Vec<DockEffect> {
        let effects = ds.drain_effects();
        for effect in &effects {
            match *effect {
                DockEffect::CreateProvisionalSurface { surface, .. } => {
                    assert_eq!(
                        self.provisional.replace((surface, true)),
                        None,
                        "duplicate preview"
                    );
                    assert!(!self.pop_outs.contains(&surface));
                }
                DockEffect::SetSurfaceVisible { surface, visible } => {
                    assert_eq!(
                        self.provisional,
                        Some((surface, !visible)),
                        "unbalanced visibility effect"
                    );
                    self.provisional = Some((surface, visible));
                }
                DockEffect::SetSurfacePassthrough {
                    surface,
                    passthrough,
                } => {
                    assert_eq!(self.provisional, Some((surface, true)));
                    assert!(passthrough);
                }
                DockEffect::MoveSurface { surface, .. } => {
                    assert_eq!(self.provisional, Some((surface, true)));
                }
                DockEffect::CloseSurface { surface } => {
                    if self.provisional.is_some_and(|(id, _)| id == surface) {
                        self.provisional = None;
                    } else {
                        assert!(
                            self.pop_outs.remove(&surface),
                            "closed unknown surface {surface:?}"
                        );
                    }
                    assert_eq!(ds.surface_kind(surface), None);
                }
                DockEffect::OpenSurface { surface, .. } => {
                    assert!(
                        self.pop_outs.insert(surface),
                        "opened surface twice {surface:?}"
                    );
                    assert_ne!(self.provisional.map(|(id, _)| id), Some(surface));
                }
                DockEffect::ActivateSurface { surface }
                | DockEffect::UpdateSurfacePlacement { surface, .. }
                | DockEffect::UpdateSurfaceTitle { surface, .. }
                | DockEffect::FocusItem { surface, .. } => {
                    assert!(
                        surface == MAIN_SURFACE || self.pop_outs.contains(&surface),
                        "effect for absent window {effect:?}"
                    );
                }
            }
        }
        assert_eq!(
            self.pop_outs,
            ds.surfaces()
                .into_iter()
                .filter(|&s| ds.surface_kind(s) == Some(SurfaceKind::PopOut))
                .collect()
        );
        if let Some((id, _)) = self.provisional {
            assert_eq!(ds.surface_kind(id), Some(SurfaceKind::Provisional));
            assert!(ds.to_layout().surfaces.iter().all(|s| s.id != id));
        }
        effects
    }

    fn assert_idle(&self, ds: &Dockspace) {
        assert_eq!(self.provisional, None);
        assert_eq!(ds.active_drag_source(), None);
        assert!(!ds.has_active_gesture());
    }
}

fn header_slot(solved: &SurfaceLayout, node: NodeId) -> (LogicalPoint, TabDropSlot) {
    let tabs = solved
        .all_tabs()
        .find(|tabs| tabs.node == node)
        .expect("target tabs are in the frame");
    let header = tabs
        .header_bounds
        .unwrap()
        .intersect(solved.bounds)
        .expect("visible header");
    (
        header.center(),
        TabDropSlot {
            surface: solved.surface,
            tabs_node: node,
            index: tabs.members.len(),
            hovered_tab: None,
        },
    )
}

fn hover_tab(
    ds: &mut Dockspace,
    desktop: &mut Desktop,
    solved: &SurfaceLayout,
    node: NodeId,
) -> DragStatus {
    let (point, slot) = header_slot(solved, node);
    let status = desktop.on(ds, solved.surface, point, Some(slot));
    assert_eq!(
        status.target,
        Some(DragTarget::TabGap {
            surface: solved.surface,
            tabs_node: node,
            index: slot.index
        })
    );
    status
}

fn assert_title_reachable(bounds: PhysicalRect, monitor: MonitorWorkArea) {
    let work = monitor.work_area;
    let unit = monitor.desktop_unit_scale.get();
    let visible_width = bounds.max().x().min(work.max().x()) - bounds.x().max(work.x());
    assert!(
        visible_width >= 64.0 * unit - 1e-6,
        "{bounds:?}, {monitor:?}"
    );
    assert!(bounds.y() >= work.y() && bounds.y() + 32.0 * unit <= work.max().y());
}

#[derive(Clone, Copy, Debug)]
enum Payload {
    Item,
    Compare,
    Telemetry,
    Tabs,
    Floating,
}

impl Payload {
    fn source(self, ds: &Dockspace, anchor: NodeId, frame_id: FloatingId) -> DragSource {
        match self {
            Self::Item => tab(ds, 2),
            Self::Compare => layout_tab(ds, anchor, "Compare Split"),
            Self::Telemetry => layout_tab(ds, anchor, "Telemetry 2x2"),
            Self::Tabs => DragSource::Tabs(ds.item_location(item(6)).unwrap().node),
            Self::Floating => DragSource::Floating(frame_id),
        }
    }

    fn items(self) -> &'static [u64] {
        match self {
            Self::Item => &[2],
            Self::Compare => &[10, 11],
            Self::Telemetry => &[12, 13, 14, 15],
            Self::Tabs => &[6, 7],
            Self::Floating => &[16, 17],
        }
    }

    fn title(self) -> Option<&'static str> {
        match self {
            Self::Compare => Some("Compare Split"),
            Self::Telemetry => Some("Telemetry 2x2"),
            Self::Floating => Some("Scope Frame"),
            Self::Item | Self::Tabs => None,
        }
    }
}

#[test]
fn desktop_drag_reenters_three_windows_then_retries_and_retires_the_new_pop_out() {
    const FRAME: FloatingId = FloatingId::const_new::<8>();
    let bounds = size(820.0, 540.0);
    for dir in DIRECTIONS {
        for payload in [
            Payload::Item,
            Payload::Compare,
            Payload::Telemetry,
            Payload::Tabs,
            Payload::Floating,
        ] {
            let main = DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::central_composed_tabs([
                        item(1).into(),
                        item(2).into(),
                        compare(),
                        grid([12, 13, 14, 15]).named_tab("Telemetry 2x2"),
                    ]),
                    DockNode::tabs([item(6), item(7)]),
                ],
            )
            .unwrap();
            let floating_split = DockNode::equal_split(
                Axis::Vertical,
                [DockNode::pane(item(16)), DockNode::pane(item(17))],
            )
            .unwrap();
            let mut spec = floating(
                FRAME.get(),
                floating_split,
                rect(180.0, 290.0, 330.0, 220.0),
            );
            spec.root.title = Some("Scope Frame".into());
            let mut ds = workspace(
                [
                    primary(main).with_floating(spec),
                    pop(LEFT_POP, DockNode::tabs([item(30)])),
                    pop(ABOVE_POP, DockNode::tabs([item(31)])),
                ],
                DockPolicy::default(),
            );
            let mut host = HostWindows::mount(&mut ds);
            let mut desktop = Desktop::new(
                [MAIN_SURFACE, LEFT_POP, ABOVE_POP].map(|s| (s, bounds)),
                dir,
            );
            let anchor = ds.item_location(item(1)).unwrap().node;
            let source = payload.source(&ds, anchor, FRAME);
            let main = frame(&mut ds, MAIN_SURFACE, bounds, dir);
            let left = frame(&mut ds, LEFT_POP, bounds, dir);
            let above = frame(&mut ds, ABOVE_POP, bounds, dir);
            let left_node = ds.item_location(item(30)).unwrap().node;
            let above_node = ds.item_location(item(31)).unwrap().node;
            let before = ds.to_layout();
            let original_items: BTreeSet<_> = ds.all_items().into_iter().collect();
            let version = ds.version();

            assert_eq!(begin(&mut ds, source), MAIN_SURFACE);
            for x in [15.0, 25.0, 40.0] {
                let status = desktop.on(&mut ds, MAIN_SURFACE, point(x, 200.0), None);
                assert!(!matches!(
                    status.target,
                    Some(DragTarget::NativeTearOff { .. })
                ));
                assert_eq!(host.receive(&mut ds), []);
            }
            let status = desktop.at(&mut ds, pixel(-200.0, 52.0), None);
            let (first, outer) = preview(&status);
            assert_eq!(
                host.receive(&mut ds),
                [
                    DockEffect::CreateProvisionalSurface {
                        surface: first,
                        bounds: outer,
                        title: None
                    },
                    DockEffect::SetSurfacePassthrough {
                        surface: first,
                        passthrough: true
                    },
                ]
            );
            assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
            assert_eq!(outer.size(), physical(0.0, 0.0, 540.0, 360.0).size());
            assert_title_reachable(outer, desktop.monitors[1]);

            for position in [pixel(-130.0, 19.0), pixel(-60.0, 5.0)] {
                let status = desktop.at(&mut ds, position, None);
                let (moved, bounds) = preview(&status);
                assert_eq!(moved, first);
                assert_title_reachable(bounds, desktop.monitors[1]);
                assert_eq!(
                    host.receive(&mut ds),
                    [DockEffect::MoveSurface {
                        surface: first,
                        bounds
                    }]
                );
            }
            desktop.on(&mut ds, MAIN_SURFACE, main.main_bounds.center(), None);
            assert_eq!(
                host.receive(&mut ds),
                [DockEffect::SetSurfaceVisible {
                    surface: first,
                    visible: false
                }]
            );
            hover_tab(&mut ds, &mut desktop, &left, left_node);
            assert_eq!(host.receive(&mut ds), []);
            hover_tab(&mut ds, &mut desktop, &above, above_node);
            assert_eq!(host.receive(&mut ds), []);
            assert!(ds.cancel_drag());
            assert_eq!(
                host.receive(&mut ds),
                [DockEffect::CloseSurface { surface: first }]
            );
            host.assert_idle(&ds);
            assert_eq!(ds.to_layout(), before, "{payload:?}, {dir:?}");
            assert_eq!(ds.version(), version);

            begin(&mut ds, source);
            hover_tab(&mut ds, &mut desktop, &left, left_node);
            let (retry, bounds_above) = preview(&desktop.at(&mut ds, pixel(490.0, -1438.0), None));
            assert_ne!(retry, first);
            host.receive(&mut ds);
            assert_eq!(bounds_above.size(), physical(0.0, 0.0, 720.0, 480.0).size());
            assert_title_reachable(bounds_above, desktop.monitors[2]);
            let DragCommitOutcome::PoppedOut(new_pop) = ds.commit_drag().unwrap() else {
                panic!("{payload:?} did not materialize");
            };
            assert_ne!(new_pop, retry);
            let placement = ds.surface_viewport_placement(new_pop).unwrap();
            assert_eq!(placement.bounds, bounds_above);
            assert_eq!(placement.scale_factor.to_bits(), 2.0f64.to_bits());
            assert_eq!(
                placement.coordinate_space,
                ViewportCoordinateSpace::Physical
            );
            assert_eq!(
                host.receive(&mut ds),
                [
                    DockEffect::CloseSurface { surface: retry },
                    DockEffect::OpenSurface {
                        surface: new_pop,
                        placement: Some(placement),
                        title: payload.title().map(str::to_owned)
                    },
                    DockEffect::ActivateSurface { surface: new_pop },
                ]
            );
            host.assert_idle(&ds);
            assert_eq!(ds.surfaces().len(), 4);
            assert_eq!(
                ds.all_items().into_iter().collect::<BTreeSet<_>>(),
                original_items
            );
            if matches!(payload, Payload::Floating) {
                assert!(!ds.contained_floatings(MAIN_SURFACE).contains(&FRAME));
                assert!(ds.drain_events().contains(&DockEvent::FloatingRetired {
                    surface: MAIN_SURFACE,
                    floating: FRAME
                }));
            }
            let popped = frame(&mut ds, new_pop, bounds, dir);
            let owner = popped.main.as_ref().unwrap().tabs[0].node;
            for &id in payload.items() {
                assert_eq!(ds.item_location(item(id)).unwrap().surface, new_pop);
            }
            let source = if let Some(title) = payload.title() {
                layout_tab(&ds, owner, title)
            } else if matches!(payload, Payload::Tabs) {
                DragSource::Tabs(owner)
            } else {
                tab(&ds, 2)
            };
            desktop.windows = Desktop::new(
                [MAIN_SURFACE, LEFT_POP, ABOVE_POP, new_pop].map(|s| (s, bounds)),
                dir,
            )
            .windows;
            assert_eq!(begin(&mut ds, source), new_pop);
            hover_tab(&mut ds, &mut desktop, &left, left_node);
            assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
            assert_eq!(
                host.receive(&mut ds),
                [DockEffect::CloseSurface { surface: new_pop }]
            );
            host.assert_idle(&ds);
            for &id in payload.items() {
                assert_eq!(ds.item_location(item(id)).unwrap().surface, LEFT_POP);
            }
            if let Some(title) = payload.title() {
                layout_tab(&ds, left_node, title);
            }
            assert_workspace(
                &mut ds,
                &desktop.bounds_for_live_windows(),
                dir,
                &original_items,
            );
        }
    }
}

#[test]
fn preview_reclamps_when_a_monitor_disconnects_and_distinguishes_retina_points() {
    let bounds = size(820.0, 540.0);
    let mut ds = workspace(
        [primary(DockNode::tabs([item(1), item(2)]))],
        DockPolicy::default(),
    );
    let mut host = HostWindows::mount(&mut ds);
    let mut desktop = Desktop::new([(MAIN_SURFACE, bounds)], LayoutDirection::Ltr);
    let source = tab(&ds, 2);
    begin(&mut ds, source);
    let cursor = pixel(330.0, -1438.0);
    let (id, before) = preview(&desktop.at(&mut ds, cursor, None));
    assert_title_reachable(before, desktop.monitors[2]);
    host.receive(&mut ds);
    let above = desktop.monitors.pop().unwrap();
    let (moved, after) = preview(&desktop.at(&mut ds, cursor, None));
    assert_eq!(moved, id);
    assert_ne!(before, after);
    assert_title_reachable(after, desktop.monitors[0]);
    assert_eq!(after.min(), pixel(150.0, 0.0));
    assert_eq!(after.size(), physical(0.0, 0.0, 360.0, 240.0).size());
    assert_eq!(
        host.receive(&mut ds),
        [DockEffect::MoveSurface {
            surface: id,
            bounds: after
        }]
    );
    desktop.monitors.push(MonitorWorkArea::logical_desktop(
        above.work_area,
        above.bounds,
        above.scale_factor,
        false,
    ));
    let (_, retina) = preview(&desktop.at(&mut ds, cursor, None));
    assert_title_reachable(retina, desktop.monitors[2]);
    assert_eq!(retina.size(), after.size());
    assert_eq!(
        host.receive(&mut ds),
        [DockEffect::MoveSurface {
            surface: id,
            bounds: retina
        }]
    );
    let DragCommitOutcome::PoppedOut(pop) = ds.commit_drag().unwrap() else {
        panic!("expected pop-out");
    };
    let placement = ds.surface_viewport_placement(pop).unwrap();
    assert_eq!(placement.bounds, retina);
    assert_eq!(placement.coordinate_space, ViewportCoordinateSpace::Logical);
    assert_eq!(placement.scale_factor.to_bits(), 2.0f64.to_bits());
    host.receive(&mut ds);
    host.assert_idle(&ds);
}

fn check_node(node: &DockNode, has_chrome: bool, items: &mut BTreeSet<ItemId>) {
    match node {
        DockNode::Pane(id) => {
            assert!(has_chrome, "bare pane {id:?} has no tab or floating frame");
            assert!(items.insert(*id), "duplicated item {id:?}");
        }
        DockNode::Tabs { tabs, .. } => {
            for tab in tabs {
                match tab {
                    TabDecl::Item(id) => assert!(items.insert(*id), "duplicated item {id:?}"),
                    TabDecl::Layout { title, node } => {
                        assert!(!title.trim().is_empty(), "untitled layout tab {node:?}");
                        check_node(node, true, items);
                    }
                }
            }
        }
        DockNode::Split { children, .. } => {
            assert!(children.len() >= 2);
            for (child, weight) in children {
                assert!(weight.is_finite() && *weight > 0.0);
                check_node(child, has_chrome, items);
            }
        }
        DockNode::Grid { children, .. } => {
            assert_ne!(children.as_slice(), []);
            for child in children {
                check_node(child, has_chrome, items);
            }
        }
    }
}

fn assert_finite(r: LogicalRect) {
    assert!(
        [
            r.x(),
            r.y(),
            r.max().x(),
            r.max().y(),
            r.width(),
            r.height()
        ]
        .into_iter()
        .all(f64::is_finite),
        "{r:?}"
    );
    assert!(r.width() >= 0.0 && r.height() >= 0.0, "{r:?}");
}

fn check_frame(ds: &Dockspace, frame: &SurfaceLayout) {
    assert_finite(frame.bounds);
    assert_finite(frame.main_bounds);
    assert!(
        frame.min_required_size.width().is_finite() && frame.min_required_size.height().is_finite()
    );
    for pane in frame.all_panes() {
        assert_finite(pane.layout_bounds);
        assert_finite(pane.clip_bounds);
        let loc = ds.item_location(pane.item).unwrap();
        assert_eq!(loc.surface, frame.surface);
        assert!(
            loc.active,
            "painted pane {:?} is inactive in the model",
            pane.item
        );
    }
    for tabs in frame.all_tabs() {
        for bounds in [
            Some(tabs.bounds),
            tabs.header_bounds,
            Some(tabs.content_bounds),
            Some(tabs.content_clip),
        ]
        .into_iter()
        .flatten()
        {
            assert_finite(bounds);
        }
        for member in &tabs.members {
            if matches!(member.key, TabKey::Layout(_)) {
                assert!(
                    member
                        .layout_title
                        .as_ref()
                        .is_some_and(|title| !title.trim().is_empty())
                );
            }
        }
    }
    for (index, floating) in frame.contained.iter().enumerate() {
        assert_eq!(floating.z_order, index);
        assert_eq!(floating.is_frontmost, index + 1 == frame.contained.len());
        for r in [
            floating.outer_bounds,
            floating.clip_bounds,
            floating.title_bounds,
            floating.content_bounds,
        ] {
            assert_finite(r);
        }
        for edge in &floating.resize_edges {
            assert_finite(edge.hit_bounds);
        }
        if floating.title_bounds.width() > 0.0 && floating.title_bounds.height() > 0.0 {
            assert!(
                floating.title_bounds.intersect(frame.bounds).is_some(),
                "unreachable floating frame {floating:?}"
            );
        }
    }
    for edge in &frame.edge_docks {
        assert_finite(edge.bounds);
        if let Some(r) = edge.resize_handle {
            assert_finite(r);
        }
    }
    for splitter in frame.all_splitters() {
        for r in [
            splitter.draw_bounds,
            splitter.hit_bounds,
            splitter.before_bounds,
            splitter.after_bounds,
        ] {
            assert_finite(r);
        }
    }
    for junction in frame.all_junctions() {
        assert_finite(junction.hit_bounds);
    }
}

fn assert_workspace(
    ds: &mut Dockspace,
    bounds: &BTreeMap<SurfaceId, LogicalRect>,
    dir: LayoutDirection,
    expected: &BTreeSet<ItemId>,
) {
    assert!(!ds.has_active_gesture());
    let layout = ds.to_layout();
    let roundtrip = Dockspace::from_layout_with_config(
        layout.clone(),
        ds.policy().clone(),
        ds.config().clone(),
    )
    .unwrap();
    assert_eq!(roundtrip.surfaces(), ds.surfaces());
    assert_eq!(roundtrip.all_items(), ds.all_items());
    let mut actual = BTreeSet::new();
    for surface in layout.surfaces {
        let before = actual.len();
        if let Some(main) = &surface.main {
            check_node(&main.node, false, &mut actual);
        }
        for dock in &surface.edge_docks {
            check_node(&dock.root.node, false, &mut actual);
        }
        for fl in &surface.floating {
            check_node(&fl.root.node, true, &mut actual);
        }
        let id = surface.id;
        let is_primary = id == MAIN_SURFACE;
        assert_eq!(
            ds.surface_kind(id),
            Some(if is_primary {
                SurfaceKind::Main
            } else {
                SurfaceKind::PopOut
            })
        );
        assert!(is_primary || actual.len() > before, "empty pop-out {id:?}");
        let zoomed = ds.zoomed(id);
        assert_eq!(ds.can_unzoom(id), zoomed.is_some());
        let solved = frame(ds, id, bounds[&id], dir);
        assert_eq!(solved.zoomed, zoomed);
        if let Some(target) = zoomed {
            ds.can_zoom(id, target)
                .expect("live zoom target must still be valid");
            let shown: BTreeSet<_> = solved.all_panes().map(|p| p.item).collect();
            assert!(!shown.is_empty(), "blank zoom on {id:?} to {target:?}");
            assert_eq!(shown, ds.active_items(id).into_iter().collect());
            assert!(solved.edge_docks.is_empty() && solved.contained.is_empty());
        }
        check_frame(ds, &solved);
    }
    assert_eq!(
        &actual, expected,
        "workspace item ownership changed without an authorized close or insertion"
    );
    assert_eq!(actual, ds.all_items().into_iter().collect());
}

#[test]
fn single_tab_pop_out_keeps_its_handle_and_can_tear_off_dock_back_or_close() {
    let bounds = size(780.0, 520.0);
    for hide in [true, false] {
        let policy = DockPolicy::default().with_auto_hide_single_floating_tab_bar(hide);
        let mut ds = workspace(
            [primary(DockNode::central_tabs([item(1), item(2)]))],
            policy,
        );
        let mut host = HostWindows::mount(&mut ds);
        let source = tab(&ds, 2);
        let first = ds.pop_out(source, None, None).unwrap();
        host.receive(&mut ds);
        let dir = LayoutDirection::Rtl;
        let solved = frame(&mut ds, first, bounds, dir);
        let tabs = solved.all_tabs().next().unwrap();
        assert!(
            tabs.header_bounds.is_some() && tabs.can_close_active,
            "hide={hide}"
        );
        assert_eq!(tabs.selected, Some(TabKey::Item(item(2))));
        let mut desktop = Desktop::new([(MAIN_SURFACE, bounds), (first, bounds)], dir);
        let source = tab(&ds, 2);
        assert_eq!(begin(&mut ds, source), first);
        let (_, gap) = header_slot(&solved, tabs.node);
        desktop.on(
            &mut ds,
            first,
            tabs.header_bounds.unwrap().center(),
            Some(gap),
        );
        let (ghost, _) = preview(&desktop.at(&mut ds, pixel(430.0, -1350.0), None));
        host.receive(&mut ds);
        let DragCommitOutcome::PoppedOut(second) = ds.commit_drag().unwrap() else {
            panic!("single tab could not tear off");
        };
        let effects = host.receive(&mut ds);
        assert!(effects.contains(&DockEffect::CloseSurface { surface: first }));
        assert!(effects.contains(&DockEffect::CloseSurface { surface: ghost }));
        host.assert_idle(&ds);
        ds.dock_back_to_primary(second).unwrap();
        assert_eq!(
            host.receive(&mut ds),
            [DockEffect::CloseSurface { surface: second }]
        );
        assert_painted(&frame(&mut ds, MAIN_SURFACE, bounds, dir), 2);

        let third = ds.pop_out(tab(&ds, 2), None, None).unwrap();
        host.receive(&mut ds);
        assert_eq!(
            ds.request_close(CloseScope::Surface(third)).unwrap(),
            CloseOutcome::Closed {
                items: vec![item(2)]
            }
        );
        assert_eq!(
            host.receive(&mut ds),
            [DockEffect::CloseSurface { surface: third }]
        );
        assert_eq!(ds.all_items(), [item(1)]);
    }
}

fn drawers() -> DockSurface {
    SIDES.into_iter().zip(31..=34).fold(
        primary(DockNode::central_composed_tabs([item(1).into(), compare()])),
        |surface, (side, i)| {
            surface.with_edge_dock(
                EdgeDockSpec::new(
                    side,
                    DockRoot::new(root(i), DockNode::tabs([item(i)])),
                    265.0,
                )
                .with_limits(210.0, Some(400.0))
                .with_collapsed_strip(16.0)
                .with_auto_collapse_below_main_min(true),
            )
        },
    )
}

#[test]
fn compare_moves_into_an_edge_dock_survives_auto_collapse_and_exits_as_its_last_tab() {
    let wide = size(1250.0, 850.0);
    let small = size(240.0, 160.0);
    for dir in DIRECTIONS {
        let mut ds = workspace([drawers()], DockPolicy::default());
        let mut host = HostWindows::mount(&mut ds);
        let mut desktop = Desktop::new([(MAIN_SURFACE, wide)], dir);
        let anchor = ds.item_location(item(1)).unwrap().node;
        let drawer = ds.item_location(item(31)).unwrap();
        let solved = frame(&mut ds, MAIN_SURFACE, wide, dir);
        let compare_src = layout_tab(&ds, anchor, "Compare Split");
        begin(&mut ds, compare_src);
        hover_tab(&mut ds, &mut desktop, &solved, drawer.node);
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
        assert_eq!(host.receive(&mut ds), []);
        assert_eq!(ds.item_location(item(10)).unwrap().root, drawer.root);
        ds.request_close(CloseScope::Item(item(31))).unwrap();
        let collapsed = frame(&mut ds, MAIN_SURFACE, small, dir);
        assert!(
            collapsed
                .auto_collapsed_edge_docks
                .contains(&DockSide::Left)
        );
        assert!(!collapsed.all_panes().any(|p| p.item == item(10)));
        assert!(ds.is_edge_dock_open(MAIN_SURFACE, DockSide::Left));
        let wide_frame = frame(&mut ds, MAIN_SURFACE, wide, dir);
        assert_painted(&wide_frame, 10);
        assert_painted(&wide_frame, 11);
        let source = layout_tab(&ds, drawer.node, "Compare Split");
        begin(&mut ds, source);
        let destination = if dir == LayoutDirection::Ltr {
            hover_tab(&mut ds, &mut desktop, &wide_frame, anchor);
            assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
            MAIN_SURFACE
        } else {
            preview(&desktop.at(&mut ds, pixel(-1920.0, 5.0), None));
            host.receive(&mut ds);
            let DragCommitOutcome::PoppedOut(pop) = ds.commit_drag().unwrap() else {
                panic!("expected drawer tear-off");
            };
            pop
        };
        host.receive(&mut ds);
        host.assert_idle(&ds);
        assert!(!ds.has_edge_dock(MAIN_SURFACE, DockSide::Left));
        assert!(!ds.is_edge_dock_open(MAIN_SURFACE, DockSide::Left));
        assert!(ds.edge_dock_size(MAIN_SURFACE, DockSide::Left).is_none());
        assert!(
            !frame(&mut ds, MAIN_SURFACE, wide, dir)
                .edge_docks
                .iter()
                .any(|e| e.side == DockSide::Left)
        );
        assert_eq!(ds.item_location(item(10)).unwrap().surface, destination);
        let after = frame(&mut ds, destination, wide, dir);
        assert!(after.all_tabs().any(|t| {
            t.members
                .iter()
                .any(|m| m.layout_title.as_deref() == Some("Compare Split"))
        }));
        assert_painted(&after, 10);
        assert_painted(&after, 11);
        let expected = [1, 10, 11, 32, 33, 34].map(item).into_iter().collect();
        let bounds = ds.surfaces().into_iter().map(|s| (s, wide)).collect();
        assert_workspace(&mut ds, &bounds, dir, &expected);
    }
}

#[test]
fn four_edge_docks_partition_the_frame_through_rtl_resize_and_collapse_churn() {
    let config = LayoutConfig {
        minimum_pane_size: LogicalSize::new(520.0, 390.0).unwrap(),
        ..LayoutConfig::default()
    };
    let mut ds = Dockspace::from_layout_with_config(
        DockLayout::new([drawers()]).unwrap(),
        DockPolicy::default(),
        config,
    )
    .unwrap();
    let wide = size(1440.0, 1050.0);
    let small = size(300.0, 240.0);
    for turn in 0..12 {
        let dir = DIRECTIONS[turn % 2];
        let side = SIDES[turn % SIDES.len()];
        let solved = frame(&mut ds, MAIN_SURFACE, wide, dir);
        assert_eq!(solved.edge_docks.len(), 4);
        let target = solved.edge_docks.iter().find(|e| e.side == side).unwrap();
        assert!(
            solved
                .edge_docks
                .iter()
                .all(|e| e.open && e.physical_side == e.side.physical(dir))
        );
        let origin = target.resize_handle.unwrap().center();
        let (dx, dy) = match target.physical_side {
            DockSide::Left => (36.0, 0.0),
            DockSide::Right => (-36.0, 0.0),
            DockSide::Top => (0.0, 36.0),
            DockSide::Bottom => (0.0, -36.0),
        };
        ds.begin_edge_dock_resize(MAIN_SURFACE, side, origin, wide, dir, &DefaultMetrics)
            .unwrap();
        assert!(
            ds.update_resize(point(origin.x() + dx, origin.y() + dy), &DefaultMetrics)
                .unwrap()
        );
        assert!(ds.commit_resize().unwrap());
        assert!(ds.edge_dock_size(MAIN_SURFACE, side).unwrap() >= 246.0);
        assert!(ds.set_edge_dock_open(MAIN_SURFACE, side, false).unwrap());
        let closed = frame(&mut ds, MAIN_SURFACE, wide, dir);
        let collapsed = closed.edge_docks.iter().find(|e| e.side == side).unwrap();
        assert!(
            !collapsed.open
                && collapsed.collapsed_strip_bounds.is_some()
                && collapsed.tree.is_none()
        );
        assert!(ds.set_edge_dock_open(MAIN_SURFACE, side, true).unwrap());
        let narrow = frame(&mut ds, MAIN_SURFACE, small, dir);
        assert_eq!(narrow.auto_collapsed_edge_docks.len(), 4);
        assert!(
            narrow
                .edge_docks
                .iter()
                .all(|e| !e.open && e.auto_collapsed)
        );
        assert!(
            SIDES
                .into_iter()
                .all(|s| ds.is_edge_dock_open(MAIN_SURFACE, s))
        );
        for bounds in [wide, small, size(3.0, 2.0)] {
            let solved = frame(&mut ds, MAIN_SURFACE, bounds, dir);
            let regions: Vec<_> = solved
                .edge_docks
                .iter()
                .map(|e| e.bounds)
                .chain([solved.main_bounds])
                .collect();
            let mut area = 0.0;
            for (i, a) in regions.iter().enumerate() {
                assert_eq!(*a, a.clamp_to(bounds));
                assert!(regions[i + 1..].iter().all(|b| a.intersect(*b).is_none()));
                area += a.width() * a.height();
            }
            assert!((area - bounds.width() * bounds.height()).abs() < 1e-6);
            for e in &solved.edge_docks {
                if let Some(handle) = e.resize_handle {
                    assert_eq!(
                        handle,
                        handle.clamp_to(bounds),
                        "off-surface resize handle for {:?} in {bounds:?}",
                        e.side
                    );
                }
            }
            check_frame(&ds, &solved);
        }
    }
}

#[test]
fn floating_split_and_grid_exchange_last_tabs_with_a_pop_out() {
    for dir in DIRECTIONS {
        let bounds = size(900.0, 630.0);
        let mixed = DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([item(4)]), grid([5, 6, 7, 8])],
        )
        .unwrap();
        let spec = floating(41, mixed, rect(120.0, 100.0, 620.0, 400.0));
        let fid = spec.id;
        let mut ds = workspace(
            [
                primary(DockNode::tabs([item(1)])).with_floating(spec),
                pop(LEFT_POP, DockNode::tabs([item(2)])),
            ],
            DockPolicy::default(),
        );
        let mut host = HostWindows::mount(&mut ds);
        let mut desktop = Desktop::new([(MAIN_SURFACE, bounds), (LEFT_POP, bounds)], dir);
        let initial = frame(&mut ds, MAIN_SURFACE, bounds, dir);
        assert_eq!(initial.contained[0].tree.grid_shapes.len(), 1);
        assert_eq!(initial.contained[0].tree.splitters.len(), 3);

        let left = frame(&mut ds, LEFT_POP, bounds, dir);
        let left_node = ds.item_location(item(2)).unwrap().node;
        let source = tab(&ds, 4);
        begin(&mut ds, source);
        hover_tab(&mut ds, &mut desktop, &left, left_node);
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
        host.receive(&mut ds);
        let shrunk = frame(&mut ds, MAIN_SURFACE, bounds, dir);
        assert_eq!(shrunk.contained[0].tree.grid_shapes.len(), 1);
        assert_eq!(shrunk.contained[0].tree.splitters.len(), 2);
        assert_eq!(ds.item_location(item(4)).unwrap().surface, LEFT_POP);

        let grid_cell = ds.item_location(item(5)).unwrap().node;
        let source = tab(&ds, 4);
        begin(&mut ds, source);
        hover_tab(&mut ds, &mut desktop, &shrunk, grid_cell);
        let overlay = frame(&mut ds, MAIN_SURFACE, bounds, dir).overlay.unwrap();
        assert_eq!(overlay.target_floating(), Some(fid));
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
        assert_eq!(ds.item_location(item(4)).unwrap().floating, Some(fid));
        assert_painted(&frame(&mut ds, MAIN_SURFACE, bounds, dir), 4);

        let old_cell = ds.item_location(item(8)).unwrap().node;
        let source = tab(&ds, 8);
        begin(&mut ds, source);
        let left = frame(&mut ds, LEFT_POP, bounds, dir);
        hover_tab(&mut ds, &mut desktop, &left, left_node);
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
        host.receive(&mut ds);
        host.assert_idle(&ds);
        assert!(ds.tabs_members(old_cell).is_none());
        assert_eq!(ds.item_location(item(8)).unwrap().surface, LEFT_POP);
        assert_workspace(
            &mut ds,
            &desktop.bounds_for_live_windows(),
            dir,
            &[1, 2, 4, 5, 6, 7, 8].map(item).into_iter().collect(),
        );
    }
}

#[derive(Clone, Copy, Debug)]
enum ZoomCase {
    Tabs,
    CompareItem,
    GridCell,
    Floating,
    Root,
}

const ZOOM_CASES: [ZoomCase; 5] = [
    ZoomCase::Tabs,
    ZoomCase::CompareItem,
    ZoomCase::GridCell,
    ZoomCase::Floating,
    ZoomCase::Root,
];

impl ZoomCase {
    fn item(self) -> u64 {
        match self {
            Self::Tabs | Self::Root => 1,
            Self::CompareItem => 10,
            Self::GridCell => 12,
            Self::Floating => 7,
        }
    }

    fn source(self, ds: &Dockspace) -> DragSource {
        if matches!(self, Self::CompareItem) {
            layout_tab(ds, ds.item_location(item(1)).unwrap().node, "Compare Split")
        } else {
            tab(ds, self.item())
        }
    }

    fn install(self, surface: SurfaceId, close: ClosePolicy) -> (Dockspace, ZoomTarget) {
        let center = DockNode::central_composed_tabs([
            item(1).into(),
            item(2).into(),
            compare(),
            grid([12, 13, 14, 15]).named_tab("Telemetry 2x2"),
        ]);
        let split =
            DockNode::equal_split(Axis::Horizontal, [center, DockNode::tabs([item(3)])]).unwrap();
        let mut main = primary(DockNode::tabs([item(30)]));
        let mut left = pop(LEFT_POP, DockNode::tabs([item(30)]));
        let changed_surface = if surface == MAIN_SURFACE {
            &mut main
        } else {
            &mut left
        };
        changed_surface.main.as_mut().unwrap().node = split;
        changed_surface.floating.push(floating(
            9,
            DockNode::tabs([item(7), item(8)]),
            rect(410.0, 310.0, 350.0, 230.0),
        ));
        let policy = DockPolicy::default().with_item_rule(
            item(self.item()),
            ItemPolicyRule::default().with_close(close),
        );
        let mut ds = workspace([main, left], policy);
        let id = item(self.item());
        if matches!(self, Self::GridCell) {
            ds.add_item(
                item(18),
                ds.item_location(id).unwrap().node,
                DropZone::Center,
                None,
            )
            .unwrap();
        }
        ds.activate_item(id).unwrap();
        ds.drain_effects();
        ds.drain_events();
        let loc = ds.item_location(id).unwrap();
        let target = match self {
            Self::CompareItem => ZoomTarget::Item(id),
            Self::Root => ZoomTarget::Root(loc.root),
            _ => ZoomTarget::Node(loc.node),
        };
        ds.zoom(surface, target).unwrap();
        (ds, target)
    }
}

fn pending(ds: &mut Dockspace, scope: CloseScope) -> ClosePlan {
    let CloseOutcome::Pending(plan) = ds.request_close(scope).unwrap() else {
        panic!("{scope:?} did not request approval");
    };
    plan
}

#[test]
fn close_approval_and_veto_respect_each_zoom_target_on_primary_and_pop_out() {
    let bounds = size(840.0, 580.0);
    let dir = LayoutDirection::Rtl;
    for surface in [MAIN_SURFACE, LEFT_POP] {
        for case in ZOOM_CASES {
            let (mut ds, zoom) = case.install(surface, ClosePolicy::Confirm);
            let mut host = HostWindows::mount(&mut ds);
            let id = item(case.item());
            let scope = CloseScope::Item(id);
            let original = ds.to_layout();
            let mut expected: BTreeSet<_> = ds.all_items().into_iter().collect();
            assert_painted(&frame(&mut ds, surface, bounds, dir), case.item());
            let vetoed = pending(&mut ds, scope);
            let token = vetoed.pending_items[0].token;
            assert!(ds.is_close_token_valid(token));
            assert_eq!(
                ds.resolve_close(token, CloseDecision::Veto),
                CloseResolution::Cancelled {
                    request_id: vetoed.request_id
                }
            );
            assert_eq!(
                ds.resolve_close(token, CloseDecision::Approve),
                CloseResolution::Stale
            );
            assert_eq!(ds.to_layout(), original);
            assert_eq!(ds.zoomed(surface), Some(zoom));

            let approved = pending(&mut ds, scope);
            assert_eq!(approved.pending_items.len(), 1);
            assert_eq!(
                ds.resolve_close(approved.pending_items[0].token, CloseDecision::Approve),
                CloseResolution::Completed {
                    request_id: approved.request_id,
                    closed_items: vec![id],
                    closed_surface: None,
                }
            );
            assert!(expected.remove(&id));
            let exit_expected = matches!(case, ZoomCase::CompareItem);
            assert_eq!(
                ds.zoomed(surface),
                (!exit_expected).then_some(zoom),
                "{surface:?} {case:?}"
            );
            match case {
                ZoomCase::GridCell | ZoomCase::Floating => {
                    let last = if matches!(case, ZoomCase::GridCell) {
                        item(18)
                    } else {
                        item(8)
                    };
                    assert_painted(&frame(&mut ds, surface, bounds, dir), last.get());
                    assert_eq!(
                        ds.request_close(CloseScope::Item(last)).unwrap(),
                        CloseOutcome::Closed { items: vec![last] }
                    );
                    assert!(expected.remove(&last));
                    assert_eq!(ds.zoomed(surface), None);
                }
                ZoomCase::Root => {
                    let root = ds.main_root(surface).unwrap();
                    let owned = ds.items_in_root(root);
                    ds.request_close(CloseScope::Root(root)).unwrap();
                    expected.retain(|id| !owned.contains(id));
                    assert_eq!(ds.zoomed(surface), None);
                    assert_painted(&frame(&mut ds, surface, bounds, dir), 7);
                }
                ZoomCase::Tabs => assert_painted(&frame(&mut ds, surface, bounds, dir), 2),
                ZoomCase::CompareItem => assert_painted(&frame(&mut ds, surface, bounds, dir), 11),
            }
            assert_eq!(host.receive(&mut ds), []);
            assert!(!ds.has_pending_closes());
            assert_workspace(
                &mut ds,
                &BTreeMap::from([(MAIN_SURFACE, bounds), (LEFT_POP, bounds)]),
                dir,
                &expected,
            );
        }
    }
}

#[test]
fn split_tab_reveals_the_new_split_for_every_zoom_presentation() {
    let bounds = size(900.0, 630.0);
    let dir = LayoutDirection::Ltr;
    for surface in [MAIN_SURFACE, LEFT_POP] {
        for case in ZOOM_CASES {
            let (mut ds, target) = case.install(surface, ClosePolicy::Immediate);
            let DragSource::Tab { tabs, key } = case.source(&ds) else {
                unreachable!()
            };
            assert!(ds.split_tab(tabs, key, DropZone::Right).unwrap());
            let expected_zoom = matches!(case, ZoomCase::Root).then_some(target);
            assert_eq!(ds.zoomed(surface), expected_zoom, "{surface:?} {case:?}");
            let after = frame(&mut ds, surface, bounds, dir);
            assert_painted(&after, case.item());
            let sibling = match case {
                ZoomCase::Tabs | ZoomCase::Root => 2,
                ZoomCase::CompareItem => 1,
                ZoomCase::GridCell => 18,
                ZoomCase::Floating => 8,
            };
            assert_painted(&after, sibling);
            let focus = ds.drain_effects();
            assert_eq!(
                focus,
                [DockEffect::FocusItem {
                    surface,
                    item: item(case.item())
                }]
            );
        }
    }
}

#[test]
fn zoomed_payloads_can_float_pop_out_and_desktop_drag_on_either_surface() {
    let bounds = size(900.0, 630.0);
    let dir = LayoutDirection::Rtl;
    for surface in [MAIN_SURFACE, LEFT_POP] {
        let other = if surface == MAIN_SURFACE {
            LEFT_POP
        } else {
            MAIN_SURFACE
        };
        for case in ZOOM_CASES {
            for operation in ["float", "pop_out", "tear_off", "cross_window"] {
                let (mut ds, _) = case.install(surface, ClosePolicy::Immediate);
                let mut host = HostWindows::mount(&mut ds);
                let source = case.source(&ds);
                let mut desktop = Desktop::new([(MAIN_SURFACE, bounds), (LEFT_POP, bounds)], dir);
                let expected = ds.all_items().into_iter().collect();
                let destination = match operation {
                    "float" => {
                        let frame_id = ds
                            .float_source(source, surface, rect(80.0, 120.0, 320.0, 220.0), None)
                            .unwrap();
                        let after = frame(&mut ds, surface, bounds, dir);
                        assert_eq!(
                            after.contained.last().map(|f| f.id),
                            Some(frame_id),
                            "{surface:?} {case:?}"
                        );
                        surface
                    }
                    "pop_out" => ds.pop_out(source, None, None).unwrap(),
                    "tear_off" => {
                        assert_eq!(begin(&mut ds, source), surface);
                        preview(&desktop.at(&mut ds, pixel(-200.0, 50.0), None));
                        host.receive(&mut ds);
                        let DragCommitOutcome::PoppedOut(pop) = ds.commit_drag().unwrap() else {
                            panic!("{case:?}");
                        };
                        pop
                    }
                    "cross_window" => {
                        assert_eq!(begin(&mut ds, source), surface);
                        let target = ds.item_location(item(30)).unwrap().node;
                        let other_frame = frame(&mut ds, other, bounds, dir);
                        hover_tab(&mut ds, &mut desktop, &other_frame, target);
                        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
                        other
                    }
                    _ => unreachable!(),
                };
                host.receive(&mut ds);
                host.assert_idle(&ds);
                assert_eq!(
                    ds.item_location(item(case.item())).unwrap().surface,
                    destination
                );
                assert_painted(&frame(&mut ds, destination, bounds, dir), case.item());
                let snapshots = ds.surfaces().into_iter().map(|s| (s, bounds)).collect();
                assert_workspace(&mut ds, &snapshots, dir, &expected);
            }
        }
    }
}

#[test]
fn a_desktop_drop_reveals_a_tab_inserted_into_full_bleed_item_zoom() {
    let bounds = size(840.0, 580.0);
    for surface in [MAIN_SURFACE, LEFT_POP] {
        let (mut ds, _) = ZoomCase::CompareItem.install(surface, ClosePolicy::Immediate);
        let mut desktop = Desktop::new(
            [(MAIN_SURFACE, bounds), (LEFT_POP, bounds)],
            LayoutDirection::Ltr,
        );
        let mut host = HostWindows::mount(&mut ds);
        let source = tab(&ds, 30);
        begin(&mut ds, source);
        let status = desktop.on(&mut ds, surface, bounds.center(), None);
        let node = ds.item_location(item(10)).unwrap().node;
        assert_eq!(
            status.target,
            Some(DragTarget::Node {
                surface,
                node,
                zone: DropZone::Center
            })
        );
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
        host.receive(&mut ds);
        host.assert_idle(&ds);
        assert_painted(&frame(&mut ds, surface, bounds, desktop.direction), 30);
    }
}

#[test]
fn a_desktop_outer_split_exits_node_zoom_and_paints_the_payload() {
    let bounds = size(840.0, 580.0);
    let dir = LayoutDirection::Ltr;
    let (mut ds, _) = ZoomCase::Tabs.install(MAIN_SURFACE, ClosePolicy::Immediate);
    let mut host = HostWindows::mount(&mut ds);
    let mut desktop = Desktop::new([(MAIN_SURFACE, bounds), (LEFT_POP, bounds)], dir);
    let source = tab(&ds, 30);
    begin(&mut ds, source);
    desktop.on(&mut ds, MAIN_SURFACE, bounds.center(), None);
    let layout = frame(&mut ds, MAIN_SURFACE, bounds, dir);
    let outer = layout
        .overlay
        .unwrap()
        .guide_clusters
        .into_iter()
        .find(|cluster| cluster.scope == GuideClusterScope::OuterRoot(MAIN_ROOT))
        .unwrap();
    let button = outer
        .buttons
        .iter()
        .find(|button| button.zone == DropZone::Right)
        .unwrap();
    let status = desktop.on(&mut ds, MAIN_SURFACE, button.bounds.center(), None);
    assert_eq!(
        status.target,
        Some(DragTarget::RootEdge {
            surface: MAIN_SURFACE,
            root: MAIN_ROOT,
            side: DockSide::Right
        })
    );
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
    assert_eq!(
        host.receive(&mut ds),
        [DockEffect::CloseSurface { surface: LEFT_POP }]
    );
    assert_eq!(ds.zoomed(MAIN_SURFACE), None);
    assert_painted(&frame(&mut ds, MAIN_SURFACE, bounds, dir), 30);
}

#[test]
fn approving_a_background_layout_tab_close_preserves_the_zoomed_tabs_selection() {
    let contents =
        DockNode::composed_tabs([compare(), item(1).into(), item(2).into()]).with_selected(1);
    let policy = DockPolicy::default().with_item_rule(
        item(10),
        ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
    );
    for surface in [MAIN_SURFACE, LEFT_POP] {
        let roots = if surface == MAIN_SURFACE {
            [
                primary(contents.clone()),
                pop(LEFT_POP, DockNode::tabs([item(99)])),
            ]
        } else {
            [
                primary(DockNode::tabs([item(99)])),
                pop(LEFT_POP, contents.clone()),
            ]
        };
        let mut ds = workspace(roots, policy.clone());
        let owner = ds.item_location(item(1)).unwrap().node;
        ds.zoom(surface, ZoomTarget::Node(owner)).unwrap();
        let DragSource::Tab {
            key: TabKey::Layout(branch),
            ..
        } = layout_tab(&ds, owner, "Compare Split")
        else {
            unreachable!()
        };
        let plan = pending(&mut ds, CloseScope::Node(branch));
        assert_eq!(
            ds.resolve_close(plan.pending_items[0].token, CloseDecision::Approve),
            CloseResolution::Completed {
                request_id: plan.request_id,
                closed_items: vec![item(10), item(11)],
                closed_surface: None,
            }
        );
        assert_eq!(ds.zoomed(surface), Some(ZoomTarget::Node(owner)));
        let after = frame(&mut ds, surface, size(840.0, 580.0), LayoutDirection::Ltr);
        assert_eq!(
            after.all_tabs().next().unwrap().selected,
            Some(item(1).into())
        );
        assert_painted(&after, 1);
    }
}

#[test]
fn a_named_layout_tab_keeps_its_identity_after_one_compare_pane_closes() {
    let bounds = size(840.0, 580.0);
    let (mut ds, _) = ZoomCase::CompareItem.install(MAIN_SURFACE, ClosePolicy::Immediate);
    let mut host = HostWindows::mount(&mut ds);
    ds.request_close(CloseScope::Item(item(10))).unwrap();
    let anchor = ds.item_location(item(1)).unwrap().node;
    let source = layout_tab(&ds, anchor, "Compare Split");
    let mut desktop = Desktop::new(
        [(MAIN_SURFACE, bounds), (LEFT_POP, bounds)],
        LayoutDirection::Ltr,
    );
    begin(&mut ds, source);
    preview(&desktop.at(&mut ds, pixel(-400.0, 60.0), None));
    host.receive(&mut ds);
    let DragCommitOutcome::PoppedOut(popped) = ds.commit_drag().unwrap() else {
        panic!("expected last compare pane to tear off");
    };
    host.receive(&mut ds);
    let solved = frame(&mut ds, popped, bounds, desktop.direction);
    let owner = solved.all_tabs().next().unwrap().node;
    layout_tab(&ds, owner, "Compare Split");
    ds.dock_back_to_primary(popped).unwrap();
    assert_eq!(
        host.receive(&mut ds),
        [DockEffect::CloseSurface { surface: popped }]
    );
    layout_tab(&ds, anchor, "Compare Split");
    assert_painted(&frame(&mut ds, MAIN_SURFACE, bounds, desktop.direction), 11);
}

#[cfg(feature = "serde")]
fn roundtrip_document(ds: &mut Dockspace) {
    let mut keys = ItemKeyMap::new();
    for id in ds.all_items() {
        keys.bind(id, format!("stress:item:{}", id.get())).unwrap();
    }
    let doc = ds.save_document(&keys, Some(44)).unwrap();
    assert_eq!(doc.schema_version, 4);
    let json = doc.to_json().unwrap();
    let decoded = DockDocument::from_json(&json).unwrap();
    assert_eq!(decoded, doc);
    assert_eq!(
        ds.load_document(decoded, &mut keys, |_| true).unwrap(),
        RestoreReport::default()
    );
    assert!(ds.surfaces().into_iter().all(|s| ds.zoomed(s).is_none()));
    assert_eq!(ds.save_document(&keys, Some(44)).unwrap(), doc);
}

#[cfg(feature = "serde")]
#[test]
fn schema_v4_rounding_preserves_zoomed_pop_out_split_weights_across_reloads() {
    let content = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::tabs([item(2)]), 1.0),
            (DockNode::tabs([item(3)]), 1.0),
            (DockNode::tabs([item(4)]), 4.0),
        ],
    )
    .unwrap();
    let mut ds = workspace(
        [primary(DockNode::tabs([item(1)])), pop(LEFT_POP, content)],
        DockPolicy::default(),
    );
    ds.zoom(LEFT_POP, ZoomTarget::Item(item(3))).unwrap();
    roundtrip_document(&mut ds);
}

#[cfg(feature = "serde")]
#[test]
fn schema_v4_reloads_both_zoomed_surfaces_without_reopening_or_losing_placements() {
    let bounds = size(840.0, 580.0);
    let dir = LayoutDirection::Rtl;
    for surface in [MAIN_SURFACE, LEFT_POP] {
        for case in ZOOM_CASES {
            let (mut ds, _) = case.install(surface, ClosePolicy::Confirm);
            let mut host = HostWindows::mount(&mut ds);
            let placement =
                ViewportPlacement::logical(physical(420.0, -1120.0, 640.0, 420.0), 2.0).unwrap();
            ds.record_viewport_placement(LEFT_POP, placement).unwrap();
            let other = if surface == MAIN_SURFACE {
                LEFT_POP
            } else {
                MAIN_SURFACE
            };
            ds.zoom(other, ZoomTarget::Root(ds.main_root(other).unwrap()))
                .unwrap();
            let token =
                pending(&mut ds, CloseScope::Item(item(case.item()))).pending_items[0].token;
            let expected = ds.all_items().into_iter().collect();
            roundtrip_document(&mut ds);
            assert_eq!(
                ds.resolve_close(token, CloseDecision::Approve),
                CloseResolution::Stale
            );
            assert_eq!(ds.surface_viewport_placement(LEFT_POP), Some(placement));
            assert_eq!(host.receive(&mut ds), []);
            assert_workspace(
                &mut ds,
                &BTreeMap::from([(MAIN_SURFACE, bounds), (LEFT_POP, bounds)]),
                dir,
                &expected,
            );
        }
    }
}

struct Rng(u64);

impl Rng {
    fn index(&mut self, len: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % len as u64) as usize
    }

    fn pick<'a, T>(&mut self, choices: &'a [T]) -> Option<&'a T> {
        (!choices.is_empty()).then(|| &choices[self.index(choices.len())])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Action {
    CancelDesktopDrag,
    TearOff,
    CrossWindowDrop,
    PopOut,
    DockBackPrimary,
    DockBackAtNode,
    Split,
    Float,
    DockFloat,
    RaiseFloat,
    Zoom,
    Unzoom,
    EdgeToggle,
    EdgeResize,
    CloseApprove,
    CloseVeto,
    CloseDisabled,
    FlipDirection,
    Shrink,
    Grow,
    Reopen,
    #[cfg(feature = "serde")]
    Reload,
}

const ACTIONS: &[Action] = &[
    Action::CancelDesktopDrag,
    Action::TearOff,
    Action::CrossWindowDrop,
    Action::PopOut,
    Action::DockBackPrimary,
    Action::DockBackAtNode,
    Action::Split,
    Action::Float,
    Action::DockFloat,
    Action::RaiseFloat,
    Action::Zoom,
    Action::Unzoom,
    Action::EdgeToggle,
    Action::EdgeResize,
    Action::CloseApprove,
    Action::CloseVeto,
    Action::CloseDisabled,
    Action::FlipDirection,
    Action::Shrink,
    Action::Grow,
    Action::Reopen,
    #[cfg(feature = "serde")]
    Action::Reload,
];
const PROTECTED: [ItemId; 2] = [ItemId::const_new::<1>(), ItemId::const_new::<40>()];

fn chaos_workspace() -> Dockspace {
    let mut main = drawers();
    main.main.as_mut().unwrap().node = DockNode::equal_split(
        Axis::Horizontal,
        [
            DockNode::central_composed_tabs([
                item(1).into(),
                item(2).into(),
                item(3).into(),
                compare(),
                grid([12, 13, 14, 15]).named_tab("Telemetry 2x2"),
            ]),
            DockNode::tabs([item(4), item(5), item(6)]),
        ],
    )
    .unwrap();
    let a = floating(
        70,
        DockNode::tabs([item(7), item(8)]),
        rect(205.0, 310.0, 385.0, 245.0),
    );
    let b = floating(
        71,
        DockNode::tabs([item(9)]),
        rect(405.0, 345.0, 310.0, 215.0),
    );
    let left = pop(LEFT_POP, DockNode::tabs([item(40), item(41), item(42)]));
    let above = pop(ABOVE_POP, DockNode::tabs([item(43), item(44)]));
    let mut policy = DockPolicy::default();
    for id in PROTECTED {
        policy = policy.with_item_rule(
            id,
            ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
        );
    }
    for id in [2, 6, 7, 10, 12, 32, 41, 43, 51, 53, 55, 57, 59, 61, 63] {
        policy = policy.with_item_rule(
            item(id),
            ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
        );
    }
    workspace(
        [main.with_floating(a).with_floating(b), left, above],
        policy,
    )
}

fn drag_sources(frames: &[SurfaceLayout]) -> Vec<(SurfaceId, DragSource)> {
    let mut sources = Vec::new();
    for f in frames {
        sources.extend(
            f.contained
                .iter()
                .map(|fl| (f.surface, DragSource::Floating(fl.id))),
        );
        for t in f.all_tabs() {
            if t.header_bounds
                .and_then(|header| header.intersect(f.bounds))
                .is_none()
            {
                continue;
            }
            let old_len = sources.len();
            sources.extend(t.members.iter().filter(|m| m.visible).map(|m| {
                (
                    f.surface,
                    DragSource::Tab {
                        tabs: t.node,
                        key: m.key,
                    },
                )
            }));
            if sources.len() > old_len {
                sources.push((f.surface, DragSource::Tabs(t.node)));
            }
        }
    }
    sources
}

fn drop_slots(frames: &[SurfaceLayout]) -> Vec<(LogicalPoint, TabDropSlot)> {
    let mut slots = Vec::new();
    for f in frames {
        for tabs in f.all_tabs() {
            let Some(header) = tabs
                .header_bounds
                .and_then(|header| header.intersect(f.bounds))
            else {
                continue;
            };
            let p = header.center();
            let frame = f
                .contained
                .iter()
                .find(|fl| fl.root == tabs.root)
                .map(|fl| fl.id);
            let hit = f
                .contained
                .iter()
                .rev()
                .find(|fl| fl.clip_bounds.contains(p))
                .map(|fl| fl.id);
            if frame == hit {
                slots.push((
                    p,
                    TabDropSlot {
                        surface: f.surface,
                        tabs_node: tabs.node,
                        index: tabs.members.len(),
                        hovered_tab: None,
                    },
                ));
            }
        }
    }
    slots
}

struct Chaos {
    ds: Dockspace,
    host: HostWindows,
    bounds: BTreeMap<SurfaceId, LogicalRect>,
    expected: BTreeSet<ItemId>,
    dir: LayoutDirection,
}

impl Chaos {
    fn new(dir: LayoutDirection) -> Self {
        let mut ds = chaos_workspace();
        let host = HostWindows::mount(&mut ds);
        let expected = ds.all_items().into_iter().collect();
        let mut run = Self {
            ds,
            host,
            bounds: BTreeMap::new(),
            expected,
            dir,
        };
        run.refresh_bounds();
        run
    }

    fn refresh_bounds(&mut self) {
        self.bounds
            .retain(|&s, _| self.ds.surface_kind(s).is_some());
        for s in self.ds.surfaces() {
            self.bounds.entry(s).or_insert(size(880.0, 575.0));
        }
    }

    fn check(&mut self) {
        self.host.receive(&mut self.ds);
        self.host.assert_idle(&self.ds);
        self.refresh_bounds();
        assert!((1..=4).contains(&self.bounds.len()));
        assert!(PROTECTED.into_iter().all(|id| self.ds.is_item_open(id)));
        assert!(!self.ds.has_pending_closes());
        assert_workspace(&mut self.ds, &self.bounds, self.dir, &self.expected);
        self.ds.drain_events();
    }

    fn desktop_drag(
        &mut self,
        action: Action,
        sources: &[(SurfaceId, DragSource)],
        slots: &[(LogicalPoint, TabDropSlot)],
        rng: &mut Rng,
    ) -> Option<()> {
        if action == Action::TearOff && self.bounds.len() == 4 {
            return None;
        }
        let mut desktop = Desktop::new(self.bounds.iter().map(|(&s, &b)| (s, b)), self.dir);
        let candidates: Vec<_> = sources
            .iter()
            .copied()
            .filter(|(surface, source)| {
                self.ds.can_pop_out(*source).is_ok()
                    && (action != Action::CrossWindowDrop
                        || slots.iter().any(|(_, slot)| slot.surface != *surface))
            })
            .collect();
        let &(surface, source) = rng.pick(&candidates)?;
        let destinations: Vec<_> = slots
            .iter()
            .copied()
            .filter(|(_, slot)| slot.surface != surface)
            .collect();
        let initial = self.ds.to_layout();
        self.ds.drain_events();
        assert_eq!(begin(&mut self.ds, source), surface);

        let outside = [
            pixel(-1870.0, 48.0),
            pixel(460.0, -1360.0),
            pixel(1890.0, 1025.0),
        ];
        let position = *rng.pick(&outside).unwrap();
        let (provisional, _) = preview(&desktop.at(&mut self.ds, position, None));
        self.host.receive(&mut self.ds);
        if let Some(&(p, slot)) = rng.pick(&destinations) {
            let status = desktop.on(&mut self.ds, slot.surface, p, Some(slot));
            assert!(
                matches!(status.target, Some(DragTarget::TabGap { surface, tabs_node, .. }) if surface == slot.surface && tabs_node == slot.tabs_node),
                "{source:?} → {slot:?}: {status:?}"
            );
            assert_eq!(
                self.host.receive(&mut self.ds),
                [DockEffect::SetSurfaceVisible {
                    surface: provisional,
                    visible: false
                }]
            );
        }

        match action {
            Action::CancelDesktopDrag => {
                assert!(self.ds.cancel_drag());
                assert_eq!(self.ds.to_layout(), initial);
            }
            Action::TearOff => {
                let (resumed, _) = preview(&desktop.at(&mut self.ds, position, None));
                assert_eq!(resumed, provisional);
                self.host.receive(&mut self.ds);
                assert!(matches!(
                    self.ds.commit_drag().unwrap(),
                    DragCommitOutcome::PoppedOut(_)
                ));
            }
            Action::CrossWindowDrop => {
                assert_eq!(self.ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
            }
            _ => unreachable!(),
        }
        let effects = self.host.receive(&mut self.ds);
        assert_eq!(
            effects
                .iter()
                .filter(|e| **e
                    == DockEffect::CloseSurface {
                        surface: provisional
                    })
                .count(),
            1
        );
        Some(())
    }

    fn close(&mut self, action: Action, rng: &mut Rng) -> Option<()> {
        if action == Action::CloseDisabled {
            let id = *rng.pick(&PROTECTED).unwrap();
            assert_eq!(
                self.ds.request_close(CloseScope::Item(id)).unwrap(),
                CloseOutcome::Vetoed
            );
            return Some(());
        }
        let confirm: Vec<_> = self
            .expected
            .iter()
            .copied()
            .filter(|&id| self.ds.policy().effective_close(id) == ClosePolicy::Confirm)
            .collect();
        let &id = rng.pick(&confirm)?;
        let loc = self.ds.item_location(id).unwrap();
        let (scope, affected) = match rng.index(3) {
            0 => (CloseScope::Node(loc.node), self.ds.items_in_node(loc.node)),
            1 if loc.surface != MAIN_SURFACE => (
                CloseScope::Surface(loc.surface),
                self.expected
                    .iter()
                    .copied()
                    .filter(|&id| self.ds.item_location(id).unwrap().surface == loc.surface)
                    .collect(),
            ),
            _ => (CloseScope::Item(id), vec![id]),
        };
        let (scope, affected) = if affected.iter().any(|id| PROTECTED.contains(id)) {
            assert_eq!(self.ds.request_close(scope).unwrap(), CloseOutcome::Vetoed);
            (CloseScope::Item(id), vec![id])
        } else {
            (scope, affected)
        };
        let plan = pending(&mut self.ds, scope);
        let required: BTreeSet<_> = affected
            .iter()
            .copied()
            .filter(|id| confirm.contains(id))
            .collect();
        assert_eq!(
            plan.pending_items
                .iter()
                .map(|i| i.item)
                .collect::<BTreeSet<_>>(),
            required
        );
        assert!(affected.iter().all(|&id| self.ds.is_item_open(id)));
        for (n, approval) in plan.pending_items.iter().enumerate() {
            assert!(self.ds.is_close_token_valid(approval.token));
            let decision = if action == Action::CloseVeto && n == plan.pending_items.len() / 2 {
                CloseDecision::Veto
            } else {
                CloseDecision::Approve
            };
            let resolution = self.ds.resolve_close(approval.token, decision);
            assert_eq!(
                self.ds
                    .resolve_close(approval.token, CloseDecision::Approve),
                CloseResolution::Stale
            );
            match resolution {
                CloseResolution::Waiting {
                    request_id,
                    remaining,
                } => {
                    assert_eq!(request_id, plan.request_id);
                    assert_eq!(remaining, plan.pending_items.len() - n - 1);
                    assert!(affected.iter().all(|&id| self.ds.is_item_open(id)));
                }
                CloseResolution::Cancelled { request_id } => {
                    assert_eq!(decision, CloseDecision::Veto);
                    assert_eq!(request_id, plan.request_id);
                    assert!(affected.iter().all(|&id| self.ds.is_item_open(id)));
                    break;
                }
                CloseResolution::Completed {
                    request_id,
                    closed_items,
                    closed_surface,
                } => {
                    assert_eq!(action, Action::CloseApprove);
                    assert_eq!(request_id, plan.request_id);
                    let retired = match scope {
                        CloseScope::Surface(s) if self.ds.surface_kind(s).is_none() => Some(s),
                        _ => None,
                    };
                    assert_eq!(closed_surface, retired);
                    assert_eq!(
                        closed_items.into_iter().collect::<BTreeSet<_>>(),
                        affected.iter().copied().collect()
                    );
                    self.expected.retain(|id| !affected.contains(id));
                }
                CloseResolution::Stale => panic!("live approval became stale: {plan:?}"),
            }
        }
        Some(())
    }

    fn step(&mut self, action: Action, rng: &mut Rng) -> Option<()> {
        let frames: Vec<_> = self
            .bounds
            .iter()
            .map(|(&s, &b)| frame(&mut self.ds, s, b, self.dir))
            .collect();
        let sources = drag_sources(&frames);
        let slots = drop_slots(&frames);
        let surfaces = self.ds.surfaces();
        let &surface = rng.pick(&surfaces).unwrap();
        let zone = SIDES[rng.index(SIDES.len())].as_drop_zone();
        let floats: Vec<_> = surfaces
            .iter()
            .flat_map(|&s| {
                self.ds
                    .contained_floatings(s)
                    .into_iter()
                    .map(move |f| (s, f))
            })
            .collect();
        match action {
            Action::CancelDesktopDrag | Action::TearOff | Action::CrossWindowDrop => {
                self.desktop_drag(action, &sources, &slots, rng)?;
            }
            Action::PopOut if surfaces.len() < 4 => {
                let &(_, source) = rng.pick(&sources)?;
                self.ds
                    .pop_out(source, Some(physical(-1750.0, 60.0, 540.0, 360.0)), None)
                    .unwrap();
            }
            Action::PopOut => return None,
            Action::DockBackPrimary => {
                let choices: Vec<_> = surfaces
                    .iter()
                    .copied()
                    .filter(|&s| self.ds.can_dock_back(s).is_ok())
                    .collect();
                self.ds.dock_back_to_primary(*rng.pick(&choices)?).unwrap();
            }
            Action::DockBackAtNode => {
                let drop = if rng.index(2) == 0 {
                    zone
                } else {
                    DropZone::Center
                };
                let choices: Vec<_> = slots
                    .iter()
                    .flat_map(|(_, slot)| {
                        surfaces.iter().filter_map(|&s| {
                            self.ds
                                .can_dock_back_into(s, slot.tabs_node, drop)
                                .is_ok()
                                .then_some((s, slot.tabs_node))
                        })
                    })
                    .collect();
                let &(s, node) = rng.pick(&choices)?;
                self.ds.dock_back(s, node, drop).unwrap();
            }
            Action::Split => {
                let choices: Vec<_> = sources
                    .iter()
                    .filter_map(|(_, source)| match *source {
                        DragSource::Tab { tabs, key }
                            if self.ds.can_split_tab(tabs, key).is_ok() =>
                        {
                            Some((tabs, key))
                        }
                        _ => None,
                    })
                    .collect();
                let &(tabs, key) = rng.pick(&choices)?;
                assert!(self.ds.split_tab(tabs, key, zone).unwrap());
            }
            Action::Float => {
                let choices: Vec<_> = sources
                    .iter()
                    .filter(|(_, source)| !matches!(source, DragSource::Floating(_)))
                    .collect();
                let &&(_, source) = rng.pick(&choices)?;
                let bounds = [
                    rect(440.0, 310.0, 330.0, 220.0),
                    rect(-140.0, 20.0, 300.0, 220.0),
                ];
                self.ds
                    .float_source(source, surface, bounds[rng.index(bounds.len())], None)
                    .unwrap();
            }
            Action::DockFloat => {
                let &(s, f) = rng.pick(&floats)?;
                self.ds.dock_floating_back(s, f, None).unwrap();
            }
            Action::RaiseFloat => {
                let choices: Vec<_> = floats
                    .iter()
                    .copied()
                    .filter(|&(s, f)| self.ds.contained_floatings(s).last() != Some(&f))
                    .collect();
                let &(s, f) = rng.pick(&choices)?;
                assert!(self.ds.bring_floating_to_front(s, f).unwrap());
            }
            Action::Zoom => {
                let mut choices = Vec::new();
                for f in &frames {
                    let targets = f
                        .all_tabs()
                        .map(|t| ZoomTarget::Node(t.node))
                        .chain(f.all_panes().map(|p| ZoomTarget::Item(p.item)))
                        .chain(self.ds.main_root(f.surface).map(ZoomTarget::Root));
                    choices.extend(
                        targets
                            .filter(|&t| {
                                self.ds.zoomed(f.surface) != Some(t)
                                    && self.ds.can_zoom(f.surface, t).is_ok()
                            })
                            .map(|t| (f.surface, t)),
                    );
                }
                let &(s, target) = rng.pick(&choices)?;
                self.ds.zoom(s, target).unwrap();
            }
            Action::Unzoom => {
                let zoomed: Vec<_> = surfaces
                    .iter()
                    .copied()
                    .filter(|&s| self.ds.can_unzoom(s))
                    .collect();
                assert!(self.ds.unzoom(*rng.pick(&zoomed)?).unwrap());
            }
            Action::EdgeToggle => {
                let ds = &self.ds;
                let choices: Vec<_> = surfaces
                    .iter()
                    .flat_map(|&s| {
                        SIDES
                            .into_iter()
                            .filter_map(move |side| ds.has_edge_dock(s, side).then_some((s, side)))
                    })
                    .collect();
                let &(s, side) = rng.pick(&choices)?;
                let was_open = self.ds.is_edge_dock_open(s, side);
                assert_eq!(self.ds.toggle_edge_dock(s, side).unwrap(), !was_open);
            }
            Action::EdgeResize => {
                let choices: Vec<_> = frames
                    .iter()
                    .flat_map(|f| {
                        f.edge_docks.iter().filter_map(|e| {
                            e.resize_handle
                                .map(|r| (f.surface, e.side, e.physical_side, r.center()))
                        })
                    })
                    .collect();
                let &(s, side, physical, p) = rng.pick(&choices)?;
                self.ds
                    .begin_edge_dock_resize(s, side, p, self.bounds[&s], self.dir, &DefaultMetrics)
                    .unwrap();
                let dx = [60.0, -180.0, 270.0][rng.index(3)];
                let next = match physical {
                    DockSide::Left => point(p.x() + dx, p.y()),
                    DockSide::Right => point(p.x() - dx, p.y()),
                    DockSide::Top => point(p.x(), p.y() + dx),
                    DockSide::Bottom => point(p.x(), p.y() - dx),
                };
                self.ds.update_resize(next, &DefaultMetrics).unwrap();
                if rng.index(3) == 0 {
                    assert!(self.ds.cancel_resize());
                } else {
                    assert!(self.ds.commit_resize().unwrap());
                }
            }
            Action::CloseApprove | Action::CloseVeto | Action::CloseDisabled => {
                self.close(action, rng)?;
            }
            Action::FlipDirection => {
                self.dir = if self.dir == LayoutDirection::Ltr {
                    LayoutDirection::Rtl
                } else {
                    LayoutDirection::Ltr
                }
            }
            Action::Shrink => {
                let shocks = [size(360.0, 240.0), size(110.0, 70.0), size(23.0, 13.0)];
                self.bounds.insert(surface, shocks[rng.index(shocks.len())]);
            }
            Action::Grow => {
                self.bounds.insert(surface, size(900.0, 600.0));
            }
            Action::Reopen => {
                let id = (51..=64).map(item).find(|id| !self.expected.contains(id))?;
                let main = frames.iter().find(|f| f.surface == MAIN_SURFACE).unwrap();
                if let Some(target) = main.all_tabs().next() {
                    self.ds
                        .add_item(id, target.node, DropZone::Center, None)
                        .unwrap();
                } else if self.ds.main_root(MAIN_SURFACE).is_none() {
                    self.ds.add_item_to_empty_surface(id, MAIN_SURFACE).unwrap();
                } else {
                    self.ds
                        .add_item_at_root_edge(
                            id,
                            self.ds.main_root(MAIN_SURFACE).unwrap(),
                            DockSide::Right,
                        )
                        .unwrap();
                }
                assert!(self.expected.insert(id));
            }
            #[cfg(feature = "serde")]
            Action::Reload => roundtrip_document(&mut self.ds),
        }
        Some(())
    }
}

#[test]
fn seeded_multiview_chaos_checks_each_step() {
    const STEPS: usize = 192;
    let mut executed = BTreeMap::<Action, usize>::new();
    let mut surface_counts = BTreeSet::new();
    for direction in DIRECTIONS {
        for seed in [1, 42, 2026, 0x5a17_c0de] {
            let mut rng = Rng(seed);
            let mut chaos = Chaos::new(direction);
            let mut trace = Vec::with_capacity(STEPS);
            for step in 0..STEPS {
                let action = ACTIONS[rng.index(ACTIONS.len())];
                let viewports: Vec<_> = chaos
                    .bounds
                    .iter()
                    .map(|(id, bounds)| (id.get(), bounds.width(), bounds.height()))
                    .collect();
                trace.push(format!(
                    "{step:03} {:?} {action:?} windows={viewports:?} items={}",
                    chaos.dir,
                    chaos.expected.len()
                ));
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // When a chosen action has no valid live target, execute another one so every step
                    // still exercises the engine. The original choice stays in the replay trace.
                    let applied = if chaos.step(action, &mut rng).is_some() {
                        action
                    } else {
                        let chosen = [Action::Reopen, Action::Grow][rng.index(2)];
                        if chaos.step(chosen, &mut rng).is_some() {
                            chosen
                        } else {
                            chaos.step(Action::FlipDirection, &mut rng).unwrap();
                            Action::FlipDirection
                        }
                    };
                    *executed.entry(applied).or_default() += 1;
                    if applied != action {
                        write!(trace.last_mut().unwrap(), " -> {applied:?}").unwrap();
                    }
                    chaos.check();
                    surface_counts.insert(chaos.bounds.len());
                }));
                if let Err(cause) = result {
                    let message = cause
                        .downcast_ref::<String>()
                        .map(String::as_str)
                        .or_else(|| cause.downcast_ref::<&str>().copied())
                        .unwrap_or("non-string panic");
                    panic!(
                        "multiview replay (seed={seed:#x}, direction={direction:?}, step={step})\n{message}\n{}",
                        trace.join("\n")
                    );
                }
            }
        }
    }
    assert_eq!(surface_counts, BTreeSet::from([1, 2, 3, 4]));
    assert_eq!(executed.values().sum::<usize>(), 1536);
    for action in ACTIONS {
        assert!(
            executed.get(action).is_some_and(|&n| n >= 4),
            "under-exercised {action:?}: {executed:?}"
        );
    }
}
