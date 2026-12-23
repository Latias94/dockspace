use super::*;
use SurfaceHitKind as Hit;
use dockspace::{
    DefaultMetrics, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace,
    EdgeDockMode, EdgeDockSpec, FloatingId, FloatingSpec, GridShape, MAIN_ROOT, MAIN_SURFACE,
    RootId, SurfaceHitOwner, SurfaceLayout,
};

const LEFT: RootId = RootId::const_new::<3>();
const RIGHT: RootId = RootId::const_new::<4>();
const BACK: FloatingId = FloatingId::const_new::<5>();
const FRONT: FloatingId = FloatingId::const_new::<6>();
const BACK_ROOT: RootId = RootId::const_new::<7>();

fn layout(open: bool) -> SurfaceLayout {
    let item = |i| ItemId::try_new(i).unwrap();
    let grid = DockNode::grid_with_weights(
        GridShape::Fixed {
            rows: 2.try_into().unwrap(),
            columns: 2.try_into().unwrap(),
        },
        [1., 1.],
        [1., 1.],
        (1..=4).map(|i| DockNode::tabs([item(i), item(i + 10)])),
    )
    .unwrap();
    let surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, grid))
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(LEFT, DockNode::tabs([item(5)])),
                180.,
            )
            .with_open(open)
            .with_collapsed_strip(8.),
        )
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Right,
                DockRoot::new(RIGHT, DockNode::tabs([item(6)])),
                160.,
            )
            .with_open(open)
            .with_collapsed_strip(8.)
            .with_mode(EdgeDockMode::Island),
        )
        .with_floating(FloatingSpec::new(
            BACK,
            DockRoot::new(BACK_ROOT, DockNode::tabs([item(7)])).with_title("Inspector"),
            rect(460., 200., 270., 230.),
        ))
        .with_floating(FloatingSpec::new(
            FRONT,
            DockRoot::new(RootId::const_new::<8>(), DockNode::tabs([item(8)])).with_title("Tools"),
            rect(680., 370., 230., 200.),
        ));
    let mut ds =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::new()).unwrap();
    ds.config_mut().edge_dock_resize_hit_extent = 16.;
    ds.solve(
        MAIN_SURFACE,
        rect(0., 0., 1000., 700.),
        Ltr,
        &DefaultMetrics,
    )
    .unwrap()
}

fn excluding(root: RootId) -> SurfaceHitOptions {
    SurfaceHitOptions {
        excluded_root: Some(root),
        modal_blocked: false,
    }
}

#[test]
fn docked_grip_over_main_precedes_content_even_when_main_is_excluded() {
    let l = layout(true);
    let d = l.edge_dock_for_root(LEFT).unwrap();
    let inner = d.resize_handle.unwrap().intersect(l.main_bounds).unwrap();
    let p = inner.center();
    assert!(!d.bounds.contains(p));
    let state = ChromeSurfaceState::default();
    for opts in [SurfaceHitOptions::default(), excluding(MAIN_ROOT)] {
        let hit = state.hit_test(&l, p, opts);
        assert_eq!(hit.kind, Hit::EdgeDockResize(DockSide::Left));
        assert_eq!(hit.owner, Some(SurfaceHitOwner::DockedEdge(LEFT)));
    }
    assert_ne!(
        state.hit_test(&l, p, excluding(LEFT)).kind,
        Hit::EdgeDockResize(DockSide::Left)
    );
}

#[test]
fn thin_strip_mode_action_beats_resize_and_collapsed_strip_is_opaque() {
    let mut l = layout(false);
    for root in [LEFT, RIGHT] {
        let mut state = ChromeSurfaceState::default();
        let dock = l.edge_docks.iter_mut().find(|d| d.root == root).unwrap();
        let strip = dock.collapsed_strip_bounds.unwrap();
        let side = dock.side;
        let bounds = SolvedEdgeStrip::solve(strip, side, Ltr, true, 24., 2.)
            .mode_bounds
            .unwrap();
        assert_eq!(strip.width().to_bits(), 8_f64.to_bits());
        assert_eq!(
            dock.resize_handle.unwrap().width().to_bits(),
            16_f64.to_bits()
        );
        let p = bounds.center();
        assert_eq!(
            state.hit_test(&l, p, SurfaceHitOptions::default()).kind,
            Hit::EdgeDockResize(side)
        );
        state.register_edge_dock_action(
            root,
            SolvedHeaderAction {
                id: HeaderActionId::Pin,
                bounds,
            },
        );
        assert_eq!(
            state.hit_test(&l, p, SurfaceHitOptions::default()).kind,
            Hit::EdgeDockAction(side, HeaderActionId::Pin)
        );
        assert_ne!(
            state.hit_test(&l, p, excluding(root)).kind,
            Hit::EdgeDockAction(side, HeaderActionId::Pin)
        );
        state.clear_actions();
        l.edge_docks
            .iter_mut()
            .find(|d| d.root == root)
            .unwrap()
            .resize_handle = None;
        assert_eq!(
            state.hit_test(&l, p, SurfaceHitOptions::default()).kind,
            Hit::EdgeDockCollapsedStrip(side)
        );
    }
}

#[test]
fn floating_title_actions_raise_and_opaque_interiors_obey_z_order() {
    let mut l = layout(true);
    let mut state = ChromeSurfaceState::default();
    let opts = SurfaceHitOptions::default();
    let back = l.floating(BACK).unwrap();
    let front = l.floating(FRONT).unwrap();
    let bounds = back.visible_title_bounds().unwrap();
    let title = bounds.center();
    let hit = state.hit_test(&l, title, opts);
    assert_eq!(hit.kind, Hit::FloatingTitle(BACK));
    assert_eq!(hit.raise_floating, Some(BACK));
    state.register_floating_action(
        BACK,
        SolvedHeaderAction {
            id: HeaderActionId::Close,
            bounds,
        },
    );
    assert_eq!(
        state.hit_test(&l, title, opts).kind,
        Hit::FloatingHeaderAction(BACK, HeaderActionId::Close)
    );
    let corner = back.resize_edges[0].hit_bounds.center();
    assert!(matches!(
        state.hit_test(&l, corner, opts).kind,
        Hit::FloatingResize(BACK, _)
    ));
    let overlap = back
        .clip_bounds
        .intersect(front.clip_bounds)
        .unwrap()
        .center();
    let hit = state.hit_test(&l, overlap, opts);
    assert_eq!(hit.owner, Some(SurfaceHitOwner::Floating(FRONT)));
    assert_eq!(hit.raise_floating, None);
    assert_eq!(
        state
            .hit_test(&l, overlap, excluding(front.root))
            .raise_floating,
        Some(BACK)
    );
    let j = &l.main.as_ref().unwrap().junctions[0];
    let p = j.hit_bounds.center();
    assert!(back.clip_bounds.contains(p));
    assert!(matches!(state.hit_test(&l, p, opts).kind, Hit::Pane(_)));
    assert_eq!(
        state.hit_test(&l, p, excluding(BACK_ROOT)).kind,
        Hit::Junction(&j.id)
    );
    l.contained[0].tree.panes.clear();
    assert_eq!(
        state.hit_test(&l, p, opts).kind,
        Hit::FloatingBackground(BACK)
    );
    let island = l.edge_docks.iter_mut().find(|d| d.root == RIGHT).unwrap();
    let p = island.bounds.center();
    island.tree = None;
    assert_eq!(
        state.hit_test(&l, p, opts).kind,
        Hit::EdgeDockBackground(DockSide::Right)
    );
    assert!(matches!(
        state.hit_test(&l, p, excluding(RIGHT)).kind,
        Hit::Pane(_) | Hit::Splitter(_)
    ));
}

#[test]
fn unpresented_strip_loses_geometry_and_popup_but_keeps_scroll() {
    let l = layout(true);
    let tabs = &l.main.as_ref().unwrap().tabs[0];
    let node = tabs.node;
    let header = tabs.header_bounds.unwrap();
    let mut state = ChromeSurfaceState::default();
    state.set_measured(
        node,
        MeasuredTabStrip::from_measurements(&tabs.members, |_| TabMeasurement::new(190.)),
    );
    state
        .reproject(l.surface, node, header, l.direction)
        .unwrap();
    state.set_scroll_offset(node, 50.);
    let menu = PopupMenuRequest::new(header, l.bounds, &tabs.members)
        .solve_with(|_| PopupRowMeasurement::default());
    state.open_popup(OverflowPopup {
        node,
        frame: menu.bounds,
        menu,
    });
    state.retain_presented_strips(|id| id == node);
    assert!(state.strip(node).is_some() && state.popup().is_some());
    state.retain_presented_strips(|_| false);
    assert!(state.strip(node).is_none() && state.popup().is_none());
    assert!(state.measured(node).is_some());
    assert_eq!(state.scroll_offset(node).to_bits(), 50_f64.to_bits());
}

#[test]
fn popup_owns_rows_padding_outer_frame_and_dismissal_until_closed() {
    let l = layout(true);
    let mut state = ChromeSurfaceState::default();
    let tabs = &l.main.as_ref().unwrap().tabs[0];
    let node = tabs.node;
    let header = tabs.header_bounds.unwrap();
    let menu = PopupMenuRequest::new(header, l.bounds, &tabs.members).solve_with(|_| {
        PopupRowMeasurement {
            closable: true,
            trailing_extent: 18.,
            ..Default::default()
        }
    });
    let row = &menu.rows[0];
    let body = row.bounds.center();
    let close = row.close_bounds().unwrap().center();
    let key = row.key;
    let bounds = menu.bounds;
    let frame = rect(
        bounds.x() - 1.,
        bounds.y() - 1.,
        bounds.width() + 2.,
        bounds.height() + 2.,
    );
    state.open_popup(OverflowPopup { node, frame, menu });
    let opts = SurfaceHitOptions::default();
    for (p, kind) in [
        (body, Hit::PopupRow(node, key)),
        (close, Hit::PopupRowClose(node, key)),
        (bounds.min(), Hit::PopupChrome),
        (frame.min(), Hit::PopupChrome),
        (
            l.floating(BACK).unwrap().title_bounds.center(),
            Hit::PopupDismissOutside,
        ),
    ] {
        let hit = state.hit_test(&l, p, opts);
        assert_eq!(hit.kind, kind);
        assert_eq!(hit.raise_floating, None);
        assert_eq!(
            state
                .hit_test(
                    &l,
                    p,
                    SurfaceHitOptions {
                        modal_blocked: true,
                        ..opts
                    }
                )
                .kind,
            Hit::Blocked
        );
        assert!(state.popup().is_some());
    }
    state.set_scroll_offset(node, 50.);
    state.set_measured(
        node,
        MeasuredTabStrip::from_measurements(&tabs.members, |_| TabMeasurement::new(190.)),
    );
    let strip = state
        .reproject(l.surface, node, header, l.direction)
        .unwrap();
    let offset = strip.scroll_offset;
    let p = strip.tabs[0].visible_bounds.center();
    state.prune_nodes(|id| id == node);
    assert_eq!(state.scroll_offset(node).to_bits(), offset.to_bits());
    assert!(state.popup().is_some());
    state.close_popup();
    assert!(
        matches!(state.hit_test(&l,p,opts).kind,Hit::TabStrip(n,TabStripHit::TabBody(_)) if n==node)
    );
    state.prune_nodes(|_| false);
    assert!(state.measured(node).is_none());
    assert!(state.strip(node).is_none());
    assert_eq!(state.scroll_offset(node).to_bits(), 0);
}
