#![forbid(unsafe_code)]
use dockspace::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::ControlFlow;
use std::time::Duration;

const DIR: LayoutDirection = LayoutDirection::Ltr;
const FLOAT: FloatingId = FloatingId::const_new::<77>();
const ROOT: RootId = RootId::const_new::<88>();
#[test]
fn reusable_storage_preserves_thread_traits() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Dockspace>();
    assert_send_sync::<SolveBuffers>();
}

fn id(i: u64) -> ItemId {
    ItemId::try_new(i).unwrap()
}

fn rect() -> LogicalRect {
    LogicalRect::new(0., 0., 1000., 700.).unwrap()
}

fn tabs() -> Dockspace {
    Dockspace::from_layout(
        DockLayout::single(DockNode::central_tabs([id(4), id(1), id(2), id(3)])),
        DockPolicy::new(),
    )
    .unwrap()
}

fn layered() -> Dockspace {
    let grid = DockNode::grid_with_weights(
        GridShape::Fixed {
            rows: 2.try_into().unwrap(),
            columns: 2.try_into().unwrap(),
        },
        [1., 3.],
        [2., 3.],
        (1..=4).map(|i| DockNode::tabs([id(i)])),
    )
    .unwrap();
    let s = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, grid))
        .with_edge_dock(EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([id(5)])),
            180.,
        ))
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Right,
                DockRoot::new(RootId::const_new::<4>(), DockNode::tabs([id(6)])),
                150.,
            )
            .with_mode(EdgeDockMode::Island),
        )
        .with_floating(FloatingSpec::new(
            FLOAT,
            DockRoot::new(ROOT, DockNode::tabs([id(7)])).with_title("Inspector"),
            LogicalRect::new(390., 85., 220., 206.).unwrap(),
        ));
    Dockspace::from_layout(DockLayout::new([s]).unwrap(), DockPolicy::new()).unwrap()
}

#[test]
fn close_authority_and_live_approvals() {
    let mut ds = tabs();
    ds.set_policy(DockPolicy::new().with_close(ClosePolicy::Confirm));
    for scope in [
        CloseScope::Surface(MAIN_SURFACE),
        CloseScope::Root(MAIN_ROOT),
    ] {
        ds.can_close_for_shutdown(scope).unwrap();
        assert!(ds.request_interactive_close(scope).is_err());
    }
    let scope = CloseScope::Node(ds.item_location(id(1)).unwrap().node);
    let first = ds.request_interactive_close(scope).unwrap();
    assert_eq!(first.pending_origin, Some(PendingOrigin::Created));
    let plan = ds.pending_plan_for_scope(scope).unwrap();
    assert_eq!(first.outcome, CloseOutcome::Pending(plan.clone()));
    assert_eq!(
        ds.request_close_detailed(scope).unwrap().pending_origin,
        Some(PendingOrigin::Reused)
    );
    assert_eq!(
        ds.drain_events()
            .iter()
            .filter(|e| matches!(e, DockEvent::ClosePending { .. }))
            .count(),
        1
    );
    let token = plan.pending_items[0].token;
    assert_eq!(ds.scope_for_token(token), Some(scope));
    assert_eq!(ds.clone().scope_for_token(token), None);
    ds.resolve_close(token, CloseDecision::Approve);
    assert_eq!(ds.scope_for_token(token), None);
    let other = plan.pending_items[1].token;
    ds.renew_item_instance(plan.pending_items[1].item);
    assert!(ds.pending_plan_for_scope(scope).is_none());
    assert!(ds.scope_for_token(other).is_none());
    ds.policy_mut().locked = true;
    assert!(ds.can_close_for_shutdown(scope).is_err());
    assert!(ds.request_interactive_close(scope).is_err());
    ds.set_policy(DockPolicy::new().with_close(ClosePolicy::Disabled));
    assert!(ds.can_close_for_shutdown(scope).is_err());
    assert_eq!(ds.request_close(scope).unwrap(), CloseOutcome::Vetoed);
}

#[test]
fn aborted_stages_cannot_publish_approvals() {
    let mut ds = tabs();
    ds.set_policy(DockPolicy::new().with_close(ClosePolicy::Confirm));
    let scope = CloseScope::Item(id(1));
    let mut escaped = None;
    let result: Result<(), _> = ds.try_transaction(|staged| {
        let CloseOutcome::Pending(p) = staged.request_close(scope)? else {
            panic!()
        };
        escaped = Some((std::mem::replace(staged, tabs()), p.pending_items[0].token));
        Err(DockError::InvalidWeights)
    });
    assert!(result.is_err());
    let (mut old, token) = escaped.unwrap();
    assert!(old.pending_plan_for_scope(scope).is_none());
    assert!(old.scope_for_token(token).is_none());
    assert_eq!(
        old.request_interactive_close(scope).unwrap().pending_origin,
        Some(PendingOrigin::Created)
    );
}

#[test]
fn direct_capabilities_gap_and_visitors() {
    let mut ds = tabs();
    let node = ds.item_location(id(1)).unwrap().node;
    ds.set_item_visibility(id(1), false).unwrap();
    let key = TabKey::Item(id(4));
    let hidden = TabKey::Item(id(1));
    let unknown = TabKey::Item(id(20));
    assert!(!ds.can_close_tab(node, unknown));
    assert!(ds.tab_capabilities(node, unknown).is_none());
    assert!(!ds.tab_capabilities(node, hidden).unwrap().can_split);
    assert_eq!(
        ds.all_items_iter().collect::<Vec<_>>(),
        [id(1), id(2), id(3), id(4)]
    );
    assert_eq!(
        ds.visit_items(ControlFlow::Break).break_value(),
        Some(id(4))
    );
    assert_eq!(ds.first_active_item(MAIN_SURFACE), Some(id(4)));
    assert_eq!(ds.node_location(node), Some((MAIN_SURFACE, MAIN_ROOT)));
    assert_eq!(ds.selected_tab(node), Some(key));
    assert_eq!(
        ds.visit_matching_tabs(node, TabSelection::RightOf(key), DIR, ControlFlow::Break)
            .break_value(),
        Some(TabKey::Item(id(2)))
    );
    let gap = ds.capture_tab_gap_identity(node, 1, rect()).unwrap();
    assert_eq!((gap.before, gap.after), (Some(key), Some(hidden)));
    assert!(ds.validate_tab_gap_identity(&gap, rect()));
    ds.reorder_tab(node, TabKey::Item(id(3)), 2).unwrap();
    assert!(!ds.validate_tab_gap_identity(&gap, rect()));
    ds.set_policy(DockPolicy::new().with_close(ClosePolicy::Confirm));
    assert!(
        ds.tab_capabilities(node, key)
            .unwrap()
            .requires_confirmation
    );
    ds.policy_mut().locked = true;
    let c = ds.tab_capabilities(node, key).unwrap();
    assert!(!c.can_close && !c.requires_confirmation && !c.can_drag && !c.can_split);
    assert!(
        ds.visit_drag_source_items(DragSource::Tabs(node), ControlFlow::Break)
            .unwrap()
            .is_break()
    );
}

#[derive(Default)]
struct Metrics {
    panes: RefCell<HashSet<PaneSizingQuery>>,
    chrome: RefCell<HashSet<ContainerChromeQuery>>,
    titles: RefCell<HashSet<FloatingId>>,
}

impl LayoutMetrics for Metrics {
    fn pane_sizing_for(&self, q: PaneSizingQuery) -> PaneSizing {
        assert!(self.panes.borrow_mut().insert(q), "duplicate {q:?}");
        PaneSizing::builder()
            .min_width(if q.is_floating { 310. } else { 12. })
            .build()
            .unwrap()
    }

    fn chrome_insets(&self, q: ContainerChromeQuery, c: &LayoutConfig) -> ChromeInsets {
        assert!(self.chrome.borrow_mut().insert(q), "duplicate {q:?}");
        DefaultMetrics.chrome_insets(q, c)
    }

    fn floating_title_height(&self, q: FloatingChromeQuery<'_>, _: &LayoutConfig) -> f64 {
        assert!(self.titles.borrow_mut().insert(q.floating));
        250.
    }
}

#[test]
fn measurement_context_and_overflow_survive_zoom() {
    let mut ds = layered();
    let mut buffers = SolveBuffers::default();
    let metrics = Metrics::default();
    let layout = ds
        .solve_into(MAIN_SURFACE, rect(), DIR, &metrics, &mut buffers)
        .unwrap();
    let pane = layout.pane(id(7)).unwrap();
    assert!(pane.overflowed);
    assert_eq!(pane.sizing.width().minimum().to_bits(), 310f64.to_bits());
    assert!(
        metrics
            .panes
            .borrow()
            .iter()
            .any(|q| q.edge_dock == Some(DockSide::Right))
    );
    let node = pane.node;
    for target in [
        ZoomTarget::Item(id(7)),
        ZoomTarget::Node(node),
        ZoomTarget::Root(ROOT),
    ] {
        ds.zoom(MAIN_SURFACE, target).unwrap();
        let m = Metrics::default();
        let solved = ds
            .solve_frame_into(MAIN_SURFACE, rect(), DIR, &m, &mut buffers)
            .unwrap();
        assert!(!solved.pane(id(7)).unwrap().overflowed);
        assert_eq!(m.panes.borrow().len(), 1);
        assert!(
            m.panes
                .borrow()
                .iter()
                .all(|q| q.is_zoomed && !q.is_floating && q.root == ROOT)
        );
        assert_eq!(ds.first_focusable(solved), Some(node));
        ds.unzoom(MAIN_SURFACE).unwrap();
    }
}

#[cfg(feature = "motion")]
#[test]
fn animation_reflow_shares_outer_measurements() {
    let mut ds = layered();
    let mut buffers = SolveBuffers::default();
    for (ms, x) in [(0, 390.), (16, 430.), (32, 430.)] {
        ds.set_floating_bounds(
            MAIN_SURFACE,
            FLOAT,
            LogicalRect::new(x, 85., 220., 206.).unwrap(),
        )
        .unwrap();
        let metrics = Metrics::default();
        ds.solve_frame_animated_into(
            MAIN_SURFACE,
            rect(),
            DIR,
            &metrics,
            MotionFrame {
                now: Duration::from_millis(ms),
                settings: MotionSettings::default(),
                preference: MotionPreference::Full,
            },
            &mut buffers,
        )
        .unwrap();
        assert_eq!(metrics.titles.borrow().len(), 1);
    }
}

#[test]
fn drawer_resize_measures_each_host_query_once_per_sample() {
    let mut ds = layered();
    let origin = LogicalPoint::new(180., 200.).unwrap();
    ds.begin_edge_dock_resize(
        MAIN_SURFACE,
        DockSide::Left,
        origin,
        rect(),
        DIR,
        &DefaultMetrics,
    )
    .unwrap();
    for x in [220., 245., 202.] {
        let metrics = Metrics::default();
        assert!(
            ds.update_resize(LogicalPoint::new(x, 200.).unwrap(), &metrics)
                .unwrap()
        );
        assert_eq!(metrics.panes.borrow().len(), 4);
    }
}

#[test]
fn equalizing_an_implicit_auto_grid_preserves_the_wide_weights() {
    let grid = DockNode::grid_with_weights(
        GridShape::Auto,
        [1., 1.],
        [1., 2., 3.],
        (1..=6).map(|i| DockNode::tabs([id(i)])),
    )
    .unwrap();
    let mut ds = Dockspace::from_layout(DockLayout::single(grid), DockPolicy::new()).unwrap();
    let narrow = LogicalRect::new(0., 0., 560., 700.).unwrap();
    let wide = ds
        .solve_frame(MAIN_SURFACE, rect(), DIR, &DefaultMetrics)
        .unwrap();
    assert_eq!(
        wide.main
            .as_ref()
            .unwrap()
            .grid_shapes
            .values()
            .next()
            .unwrap()
            .columns,
        3
    );
    assert!(
        wide.pane(id(1)).unwrap().layout_bounds.width()
            < wide.pane(id(2)).unwrap().layout_bounds.width()
    );
    let small = ds
        .solve_frame(MAIN_SURFACE, narrow, DIR, &DefaultMetrics)
        .unwrap();
    let tree = small.main.as_ref().unwrap();
    assert_eq!(tree.grid_shapes.values().next().unwrap().columns, 2);
    let version = ds.version();
    assert!(
        !ds.equalize_junction(
            MAIN_SURFACE,
            &tree.junctions[0].id,
            narrow,
            DIR,
            &DefaultMetrics
        )
        .unwrap()
    );
    assert_eq!(ds.version(), version);
    assert_eq!(
        wide,
        ds.solve_frame(MAIN_SURFACE, rect(), DIR, &DefaultMetrics)
            .unwrap()
    );
}

#[test]
fn stepped_coverage_merges_redundant_floats_and_detects_a_slit() {
    let mut layout = layered()
        .solve(MAIN_SURFACE, rect(), DIR, &DefaultMetrics)
        .unwrap();
    let template = layout.contained.pop().unwrap();
    let area = LogicalRect::new(300., 200., 200., 100.).unwrap();
    for i in 0..10 {
        let y = 200. + f64::from(i) * 10.;
        let step = 50. + f64::from(i) * 10.;
        for (x, width) in [(300., step), (300. + step, 200. - step), (310., 20.)] {
            let mut frame = template.clone();
            frame.id = FloatingId::try_new(layout.contained.len() as u64 + 1).unwrap();
            frame.clip_bounds = LogicalRect::new(x, y, width, 10.).unwrap();
            layout.contained.push(frame);
        }
    }
    assert!(layout.is_rect_fully_occluded_by_upper_layers(area, SurfaceHitOwner::Main));
    layout.contained[16].clip_bounds = LogicalRect::new(401., 250., 99., 10.).unwrap();
    assert!(!layout.is_rect_fully_occluded_by_upper_layers(area, SurfaceHitOwner::Main));
}

#[test]
fn occlusion_and_atomic_junction() {
    let mut ds = layered();
    let layout = ds
        .solve(MAIN_SURFACE, rect(), DIR, &DefaultMetrics)
        .unwrap();
    assert_eq!(layout.layers().count(), 4);
    assert_eq!(
        layout.layers_front_to_back().next().unwrap().owner,
        SurfaceHitOwner::Floating(FLOAT)
    );
    let j = &layout.main.as_ref().unwrap().junctions[0];
    let point = j.hit_bounds.center();
    assert!(layout.floating(FLOAT).unwrap().clip_bounds.contains(point));
    assert!(layout.resize_target_at(point).is_none());
    assert!(matches!(
        layout.resize_target_at_excluding(point, Some(ROOT)),
        Some(SurfaceResizeHit::Junction(_))
    ));
    let dock = &layout.edge_docks[0];
    assert!(matches!(
        layout.resize_target_at(dock.resize_handle.unwrap().center()),
        Some(SurfaceResizeHit::EdgeDock(DockSide::Left))
    ));
    let mut stale = j.id.clone();
    stale.arms.reverse();
    let version = ds.version();
    assert!(
        ds.equalize_junction(MAIN_SURFACE, stale, rect(), DIR, &DefaultMetrics)
            .is_err()
    );
    assert_eq!(ds.version(), version);
    assert!(
        ds.equalize_junction(MAIN_SURFACE, &j.id, rect(), DIR, &DefaultMetrics)
            .unwrap()
    );
    assert_eq!(ds.version(), version + 1);
    assert!(
        !ds.equalize_junction(MAIN_SURFACE, &j.id, rect(), DIR, &DefaultMetrics)
            .unwrap()
    );
    assert_eq!(ds.version(), version + 1);
}

#[test]
fn static_float_commit_uses_the_confirmed_title_measurement() {
    let mut ds = layered();
    ds.solve_frame(MAIN_SURFACE, rect(), DIR, &Metrics::default())
        .unwrap();
    ds.begin_drag(
        DragSource::Floating(FLOAT),
        LogicalPoint::ZERO,
        Some((240., 400.)),
    )
    .unwrap();
    let mut update = DragUpdate::local(
        MAIN_SURFACE,
        LogicalPoint::new(200., 685.).unwrap(),
        rect(),
        DIR,
        Duration::ZERO,
    );
    update.modifiers = DragModifiers::from_keys(true, false, false);
    let mut buffers = SolveBuffers::default();
    let status = ds
        .prepare_static_drag_frame(MAIN_SURFACE, rect(), DIR, &DefaultMetrics, &mut buffers)
        .unwrap()
        .update_drag(&update, DragRestrictions::default())
        .unwrap();
    let Some(DragTarget::ContainedFloat { bounds, .. }) = status.target else {
        panic!()
    };
    assert!(bounds.y() > 600.);
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Floated(FLOAT));
    assert_eq!(ds.floating_bounds(MAIN_SURFACE, FLOAT), Some(bounds));
}

#[test]
fn static_drag_matches_unclipped_height_and_deny_clears_target() {
    let mut ds = layered();
    let mut other = ds.clone();
    for w in [&mut ds, &mut other] {
        w.config_mut().guide_gap = f64::NAN;
        w.begin_drag(
            DragSource::Floating(FLOAT),
            LogicalPoint::ZERO,
            Some((240., 400.)),
        )
        .unwrap();
    }
    let mut update = DragUpdate::local(
        MAIN_SURFACE,
        LogicalPoint::new(200., 685.).unwrap(),
        rect(),
        DIR,
        Duration::ZERO,
    );
    update.modifiers = DragModifiers::from_keys(true, false, false);
    let expected = ds.update_drag(&update, &Metrics::default()).unwrap();
    assert!(matches!(
        expected.target,
        Some(DragTarget::ContainedFloat { .. })
    ));
    let mut buffers = SolveBuffers::default();
    let metrics = Metrics::default();
    {
        let mut frame = other
            .prepare_static_drag_frame(MAIN_SURFACE, rect(), DIR, &metrics, &mut buffers)
            .unwrap();
        assert_eq!(
            frame
                .update_drag(&update, DragRestrictions::default())
                .unwrap(),
            expected
        );
    }
    assert!(
        other
            .solve_frame_into(MAIN_SURFACE, rect(), DIR, &DefaultMetrics, &mut buffers)
            .is_ok()
    );
    let denied = DragRestrictions {
        deny_contained_floating: true,
        deny_multiview: true,
    };
    let policy = other.policy().clone();
    assert!(
        other
            .update_drag_with_restrictions(&update, &DefaultMetrics, denied)
            .unwrap()
            .target
            .is_none()
    );
    assert_eq!(other.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    assert_eq!(other.policy(), &policy);
}

#[cfg(feature = "multiview")]
#[test]
fn desktop_normalization_and_revocation_of_native_preview() {
    let screen = PhysicalRect::new(0., 0., 1000., 700.).unwrap();
    let scale = ScaleFactor::new(1.).unwrap();
    let area = LogicalRect::new(20., 40., 900., 600.).unwrap();
    let mut desktop = DesktopDragInput {
        cursor: PhysicalPoint::new(1750., 20.).unwrap(),
        hovered_surface: Some(MAIN_SURFACE),
        hovered_local_pos: Some(LogicalPoint::new(50., 55.).unwrap()),
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: Vec::new(),
        viewports: vec![ViewportSnapshot::from_element_bounds(
            MAIN_SURFACE,
            screen,
            screen,
            area,
            scale,
            scale,
            true,
        )],
    };
    for (delta, fits) in [(0.0009, true), (0.0011, false)] {
        let size = LogicalSize::new(900. + delta, 600.).unwrap();
        let local = desktop.clone().normalize_surface_local(|_| Some(size));
        assert_eq!(
            local.hovered_local_pos,
            Some(LogicalPoint::new(30., 15.).unwrap())
        );
        assert_eq!(local.viewports[0].logical_bounds.min(), LogicalPoint::ZERO);
        assert_eq!(
            local.viewports[0].logical_bounds.size(),
            if fits { size } else { area.size() }
        );
    }
    desktop.hovered_local_pos = Some(LogicalPoint::ZERO);
    assert!(
        desktop
            .clone()
            .normalize_surface_local(|_| None)
            .over_own_chrome
    );
    desktop.over_foreign_window = true;
    let outside = desktop.normalize_surface_local(|_| None);
    assert!(outside.over_foreign_window && !outside.over_own_chrome);
    assert_eq!(
        (outside.hovered_surface, outside.hovered_local_pos),
        (None, None)
    );
    let mut ds = tabs();
    let source = DragSource::Tab {
        tabs: ds.item_location(id(1)).unwrap().node,
        key: TabKey::Item(id(1)),
    };
    ds.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
    let mut update = DragUpdate::local(
        MAIN_SURFACE,
        LogicalPoint::ZERO,
        rect(),
        DIR,
        Duration::ZERO,
    );
    update.desktop = Some(outside);
    let Some(DragTarget::NativeTearOff { surface: ghost, .. }) =
        ds.update_drag(&update, &DefaultMetrics).unwrap().target
    else {
        panic!()
    };
    assert!(ds.surfaces_iter().eq([MAIN_SURFACE]));
    let denied = DragRestrictions {
        deny_multiview: true,
        ..Default::default()
    };
    let status = ds
        .update_drag_with_restrictions(&update, &DefaultMetrics, denied)
        .unwrap();
    assert_eq!(status.target, None);
    assert!(ds.drain_effects().iter().any(
        |e| matches!(e, DockEffect::SetSurfaceVisible {surface, visible:false} if *surface==ghost)
    ));
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    assert!(ds.policy().allow_multiview);
}

#[test]
fn dock_back_checks_agree_with_commit() {
    let ds = layered();
    let node = ds.item_location(id(2)).unwrap().node;
    let own = ds.item_location(id(7)).unwrap().node;
    for target in [
        None,
        Some((node, DropZone::Center)),
        Some((own, DropZone::Center)),
    ] {
        let result = match target {
            None => ds.can_dock_floating_back(MAIN_SURFACE, FLOAT),
            Some((dest, zone)) => ds.can_dock_floating_back_into(MAIN_SURFACE, FLOAT, dest, zone),
        };
        assert_eq!(
            result,
            ds.clone().dock_floating_back(MAIN_SURFACE, FLOAT, target)
        );
    }
    assert_eq!(
        ds.root_title_source(ROOT),
        Some(TitleSource::Explicit("Inspector"))
    );
}

#[test]
fn unchanged_nan_config_preserves_dwell() {
    let mut ds = tabs();
    ds.config_mut().guide_gap = f64::NAN;
    let node = ds.item_location(id(4)).unwrap().node;
    let mut update = DragUpdate::local(MAIN_SURFACE, rect().center(), rect(), DIR, Duration::ZERO);
    update.tab_slot = Some(TabDropSlot {
        surface: MAIN_SURFACE,
        tabs_node: node,
        index: 1,
        hovered_tab: Some(TabKey::Item(id(1))),
    });
    let source = DragSource::Tab {
        tabs: node,
        key: TabKey::Item(id(3)),
    };
    ds.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
    let deadline = ds
        .update_drag(&update, &DefaultMetrics)
        .unwrap()
        .next_timer
        .unwrap();
    ds.solve_frame(MAIN_SURFACE, rect(), DIR, &DefaultMetrics)
        .unwrap();
    assert_eq!(ds.next_timer_deadline(), Some(deadline));
    assert!(ds.poll_timers(deadline));
    assert_eq!(ds.selected_tab(node), Some(TabKey::Item(id(1))));
}
