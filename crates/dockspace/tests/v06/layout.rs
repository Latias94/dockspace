use super::*;
use std::num::NonZeroUsize;

fn fixed(rows: usize, columns: usize) -> GridShape {
    GridShape::Fixed {
        rows: NonZeroUsize::new(rows).unwrap(),
        columns: NonZeroUsize::new(columns).unwrap(),
    }
}

#[test]
fn separator_budget_is_shared_by_measurement_resize_and_accessibility() {
    for direction in [LTR, LayoutDirection::Rtl] {
        for main in [
            DockNode::equal_split(Axis::Horizontal, [pane(1), pane(2)]).unwrap(),
            DockNode::grid(fixed(1, 2), [pane(1), pane(2)]).unwrap(),
        ] {
            let mut ds =
                Dockspace::from_layout(DockLayout::single(main), DockPolicy::new()).unwrap();
            ds.config_mut().surface_padding = EdgeInsets::symmetric(10.0, 20.0);
            ds.config_mut().pane_gap = 40.0;
            ds.config_mut().splitter_thickness = 2.0;
            let before = ds
                .solve(MAIN_SURFACE, work(), direction, &DefaultMetrics)
                .unwrap();
            let divider = before.all_splitters().next().unwrap();
            assert_eq!(
                before
                    .main
                    .as_ref()
                    .unwrap()
                    .splitter_at(divider.hit_bounds.center()),
                Some(divider)
            );
            close(divider.draw_bounds.width(), 2.0);
            close(divider.hit_bounds.width(), 40.0);
            assert_eq!(divider.draw_bounds.center(), work().center());
            close(before.min_required_size.width(), 252.0);
            let range = ds
                .splitter_range(MAIN_SURFACE, divider.id, work(), direction, &DefaultMetrics)
                .unwrap();
            close(range.min, 96.0 / 900.0);
            close(range.max, 1.0 - range.min);
            assert!(
                ds.adjust_splitter(
                    MAIN_SURFACE,
                    divider.id,
                    SplitterAdjustment::Delta(37.0),
                    work(),
                    direction,
                    &DefaultMetrics
                )
                .unwrap()
            );
            let after = ds
                .solve(MAIN_SURFACE, work(), direction, &DefaultMetrics)
                .unwrap();
            close(
                after
                    .node_bounds(ds.item_location(item(1)).unwrap().node)
                    .unwrap()
                    .width(),
                487.0,
            );
            ds.config_mut().overflow_policy = PaneOverflowPolicy::Compress;
            let tiny = ds
                .solve(
                    MAIN_SURFACE,
                    rect(10.0, 40.0, 21.0, 300.0),
                    direction,
                    &DefaultMetrics,
                )
                .unwrap();
            let compressed = tiny.all_splitters().next().unwrap();
            assert!(
                tiny.main
                    .as_ref()
                    .unwrap()
                    .splitter_at(compressed.hit_bounds.center())
                    .is_none()
            );
            assert!(!compressed.operable);
            assert_eq!(compressed.hit_bounds, tiny.padded_bounds);
            assert_eq!(compressed.draw_bounds, tiny.padded_bounds);
        }
    }
}

#[test]
fn wide_gap_junction_preserves_all_arms_and_distinct_parallel_boundaries() {
    let column =
        |first| DockNode::equal_split(Axis::Vertical, [pane(first), pane(first + 1)]).unwrap();
    let main = DockNode::equal_split(Axis::Horizontal, [column(1), column(3), column(5)]).unwrap();
    let mut ds = Dockspace::from_layout(DockLayout::single(main), DockPolicy::new()).unwrap();
    ds.config_mut().pane_gap = 64.0;
    let before = solve(&ds);
    let junctions: Vec<_> = before.all_junctions().collect();
    assert_eq!(junctions.len(), 2);
    let junction = junctions[0];
    assert_eq!(
        before
            .main
            .as_ref()
            .unwrap()
            .junction_at(junction.hit_bounds.center()),
        Some(junction)
    );
    let origin = junction.hit_bounds.center();
    ds.begin_junction_resize(
        MAIN_SURFACE,
        junction.id.clone(),
        origin,
        work(),
        LTR,
        &DefaultMetrics,
    )
    .unwrap();
    ds.update_resize(point(origin.x() + 20.0, origin.y() + 15.0), &DefaultMetrics)
        .unwrap();
    let after = solve(&ds);
    assert!(after.all_junctions().any(|moved| moved.id == junction.id
        && moved.hit_bounds.center() == point(origin.x() + 20.0, origin.y() + 15.0)));
}

struct GridMetrics;
impl LayoutMetrics for GridMetrics {
    fn pane_sizing(&self, id: ItemId) -> PaneSizing {
        if id.get() <= 4 {
            PaneSizing::from_minimum(LogicalSize::new(200.0, 180.0).unwrap())
        } else {
            PaneSizing::default()
        }
    }
}

#[test]
fn parent_splitter_crosses_auto_grid_threshold_without_moving_drawer() {
    struct Metrics;
    impl LayoutMetrics for Metrics {
        fn pane_sizing(&self, id: ItemId) -> PaneSizing {
            let width = if id == item(3) { 150.0 } else { 200.0 };
            PaneSizing::from_minimum(LogicalSize::new(width, 100.0).unwrap())
        }
    }
    let grid = DockNode::grid(GridShape::Auto, [pane(1), pane(2)]).unwrap();
    let main = DockNode::equal_split(Axis::Horizontal, [grid, pane(3)]).unwrap();
    let mut ds = workspace(
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main))
            .with_edge_dock(drawer(DockSide::Left, 10, 300.0).with_limits(140.0, None)),
    );
    ds.config_mut().edge_dock_gap = 0.0;
    ds.config_mut().pane_gap = 10.0;
    let bounds = rect(0.0, 0.0, 810.0, 300.0);
    let frame = |ds: &Dockspace| ds.solve(MAIN_SURFACE, bounds, LTR, &Metrics).unwrap();
    let before = frame(&ds);
    let divider = before
        .all_splitters()
        .find(|divider| matches!(divider.id, SplitterId::Split { .. }))
        .unwrap();
    close(divider.hit_bounds.x(), 550.0);
    let origin = divider.hit_bounds.center();
    ds.begin_splitter_resize(MAIN_SURFACE, divider.id, origin, bounds, LTR, &Metrics)
        .unwrap();
    ds.update_resize(point(origin.x() + 100.0, origin.y()), &Metrics)
        .unwrap();
    let after = frame(&ds);
    close(after.edge_docks[0].bounds.width(), 300.0);
    close(
        after
            .all_splitters()
            .find(|split| split.id == divider.id)
            .unwrap()
            .hit_bounds
            .x(),
        650.0,
    );
    assert_eq!(after.main_bounds, before.main_bounds);
}

#[test]
fn effective_mode_permission_matches_toggle_and_solved_dock() {
    let side = DockSide::Left;
    for (locked, allowed, forced, expected) in [
        (false, true, None, true),
        (true, true, None, false),
        (false, false, None, false),
        (false, true, Some(EdgeDockMode::Island), false),
        (false, true, Some(EdgeDockMode::Docked), false),
    ] {
        let mut layout =
            DockLayout::new([surface().with_edge_dock(drawer(side, 10, 200.0))]).unwrap();
        let mut policy = EdgeDockPolicy::default_for(side);
        policy.allow_mode_change = allowed;
        policy.forced_mode = forced;
        layout
            .apply_edge_dock_policy(MAIN_SURFACE, side, policy)
            .unwrap();
        let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
        ds.policy_mut().locked = locked;
        assert!(!ds.can_change_edge_dock_mode(MAIN_SURFACE, DockSide::Right));
        assert_eq!(ds.can_change_edge_dock_mode(MAIN_SURFACE, side), expected);
        assert_eq!(solve(&ds).edge_docks[0].allow_mode_change, expected);
        assert_eq!(
            ds.toggle_edge_dock_mode(MAIN_SURFACE, side).is_ok(),
            expected
        );
    }
}

#[test]
fn intermediate_auto_grid_fit_survives_splitter_and_junction_pointer_down() {
    let main = DockNode::grid(GridShape::Auto, (1..=3).map(pane)).unwrap();
    let mut ds = workspace(
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main)).with_edge_dock(drawer(
            DockSide::Left,
            10,
            300.0,
        )),
    );
    let bounds = rect(0.0, 0.0, 340.0, 140.0);
    let frame = |ds: &Dockspace| {
        ds.solve(MAIN_SURFACE, bounds, LTR, &DefaultMetrics)
            .unwrap()
    };
    let before = frame(&ds);
    close(before.main_bounds.width(), 290.0);
    let junction = before.all_junctions().next().unwrap();
    let origin = junction.hit_bounds.center();
    for use_junction in [false, true] {
        if use_junction {
            ds.begin_junction_resize(
                MAIN_SURFACE,
                junction.id.clone(),
                origin,
                bounds,
                LTR,
                &DefaultMetrics,
            )
            .unwrap();
        } else {
            let splitter = before
                .all_splitters()
                .find(|split| split.axis == Axis::Horizontal)
                .unwrap();
            ds.begin_splitter_resize(
                MAIN_SURFACE,
                splitter.id,
                origin,
                bounds,
                LTR,
                &DefaultMetrics,
            )
            .unwrap();
        }
        assert_eq!(frame(&ds), before);
        ds.update_resize(point(origin.x() + 8.0, origin.y() + 2.0), &DefaultMetrics)
            .unwrap();
        let after = frame(&ds);
        assert_eq!(after.main_bounds, before.main_bounds);
        assert_eq!(after.edge_docks, before.edge_docks);
        ds.cancel_resize();
    }
}

#[test]
fn freezing_auto_grid_does_not_change_negotiated_drawer_budget() {
    let main = DockNode::grid(GridShape::Auto, (1..=4).map(pane)).unwrap();
    let mut ds = workspace(
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main))
            .with_edge_dock(drawer(DockSide::Left, 10, 450.0).with_limits(0.0, None)),
    );
    let bounds = rect(17.0, 23.0, 598.0, 380.0);
    let frame = |ds: &Dockspace| ds.solve(MAIN_SURFACE, bounds, LTR, &GridMetrics).unwrap();
    let before = frame(&ds);
    let splitter = before.all_splitters().next().unwrap();
    let junction = before.all_junctions().next().unwrap();
    for use_junction in [false, true] {
        let origin = junction.hit_bounds.center();
        if use_junction {
            ds.begin_junction_resize(
                MAIN_SURFACE,
                junction.id.clone(),
                origin,
                bounds,
                LTR,
                &GridMetrics,
            )
            .unwrap();
        } else {
            ds.begin_splitter_resize(MAIN_SURFACE, splitter.id, origin, bounds, LTR, &GridMetrics)
                .unwrap();
        }
        assert_eq!(frame(&ds), before);
        ds.update_resize(origin, &GridMetrics).unwrap();
        assert_eq!(frame(&ds), before);
        ds.cancel_resize();
    }
}

#[test]
fn sparse_grid_preserves_frozen_empty_tracks_when_parent_grows() {
    for direction in [LTR, LayoutDirection::Rtl] {
        let grid = DockNode::grid_with_weights(
            fixed(1, 3),
            [1.0],
            [0.1, 0.4, 0.5],
            [pane(1), pane(2), pane(3)],
        )
        .unwrap();
        let main = DockNode::equal_split(Axis::Horizontal, [grid, pane(5)]).unwrap();
        let mut ds = Dockspace::from_layout(DockLayout::single(main), DockPolicy::new()).unwrap();
        ds.config_mut().pane_gap = 20.0;
        ds.set_item_visibility(item(2), false).unwrap();
        let frame = |ds: &Dockspace| {
            ds.solve(MAIN_SURFACE, work(), direction, &GridMetrics)
                .unwrap()
        };
        let before = frame(&ds);
        let parent = before
            .all_splitters()
            .find(|divider| matches!(divider.id, SplitterId::Split { .. }))
            .unwrap();
        let empty = |layout: &SurfaceLayout| {
            let divider = layout
                .all_splitters()
                .find(|divider| matches!(divider.id, SplitterId::GridTrack { index: 0, .. }))
                .unwrap();
            if direction == LTR {
                divider.after_bounds.width()
            } else {
                divider.before_bounds.width()
            }
        };
        assert!(
            ds.adjust_splitter(
                MAIN_SURFACE,
                parent.id,
                SplitterAdjustment::Delta(50.0),
                work(),
                direction,
                &GridMetrics
            )
            .unwrap()
        );
        let after = frame(&ds);
        close(empty(&after), empty(&before));
        let touching = ds.item_location(item(3)).unwrap().node;
        close(
            after.node_bounds(touching).unwrap().width(),
            before.node_bounds(touching).unwrap().width() + 50.0,
        );
    }
}

#[test]
fn dual_partition_skips_invisible_drawers_and_zoom_uses_padding() {
    let mut ds = workspace(
        surface()
            .with_edge_dock(drawer(DockSide::Left, 10, 160.0))
            .with_edge_dock(drawer(DockSide::Bottom, 11, 80.0).with_open(false))
            .with_edge_dock(island(DockSide::Right, 12, 180.0))
            .with_edge_dock(island(DockSide::Top, 13, 90.0)),
    );
    *ds.config_mut() = LayoutConfig::island();
    let frame = solve(&ds);
    assert_eq!(frame.padded_bounds, rect(56.0, 72.0, 944.0, 624.0));
    assert_eq!(frame.main_bounds, rect(224.0, 72.0, 776.0, 624.0));
    let stage = frame.main_bounds.inset(ds.config().island_inset).unwrap();
    let right = &frame.edge_docks[2];
    let top = &frame.edge_docks[3];
    assert!(right.is_island() && top.is_island());
    close(right.bounds.x() - top.bounds.max().x(), 8.0);
    assert_eq!(right.bounds.max(), stage.max());
    assert_eq!(top.bounds.min(), stage.min());
    assert!(frame.edge_docks[1].resize_handle.is_none());
    close(frame.min_required_size.width(), 16.0 + 40.0 + 8.0 + 96.0);
    let order: Vec<_> = frame.all_tabs().map(|tabs| tabs.root).collect();
    assert_eq!(order, [root(10), MAIN_ROOT, root(12), root(13)]);
    ds.zoom(MAIN_SURFACE, ZoomTarget::Root(MAIN_ROOT)).unwrap();
    let zoom = solve(&ds);
    assert_eq!(zoom.main_bounds, frame.padded_bounds);
    assert_eq!(zoom.edge_docks, [] as [SolvedEdgeDock; 0]);
}

#[test]
fn resize_is_guarded_and_zero_displacement_restores_stored_size() {
    let mut ds = workspace(
        surface().with_edge_dock(
            drawer(DockSide::Left, 10, 1200.0)
                .with_limits(140.0, None)
                .with_auto_collapse_below_main_min(true),
        ),
    );
    let small = rect(10.0, 10.0, 180.0, 400.0);
    let collapsed = ds.solve(MAIN_SURFACE, small, LTR, &DefaultMetrics).unwrap();
    assert!(
        collapsed.edge_docks[0].auto_collapsed && collapsed.edge_docks[0].resize_handle.is_none()
    );
    assert!(!collapsed.edge_docks[0].can_expand());
    assert!(collapsed.edge_docks[0].can_collapse());
    let start = |ds: &mut Dockspace, bounds| {
        ds.begin_edge_dock_resize(
            MAIN_SURFACE,
            DockSide::Left,
            work().center(),
            bounds,
            LTR,
            &DefaultMetrics,
        )
    };
    assert!(matches!(
        start(&mut ds, small),
        Err(DockError::PolicyRejected(_))
    ));
    start(&mut ds, work()).unwrap();
    ds.update_resize(point(-1000.0, 200.0), &DefaultMetrics)
        .unwrap();
    ds.update_resize(work().center(), &DefaultMetrics).unwrap();
    ds.commit_resize().unwrap();
    assert_eq!(
        ds.edge_dock_size(MAIN_SURFACE, DockSide::Left),
        Some(1200.0)
    );
    assert!(ds.is_edge_dock_open(MAIN_SURFACE, DockSide::Left));
    assert!(
        !ds.drain_events()
            .iter()
            .any(|event| matches!(event, DockEvent::EdgeDockToggled { .. }))
    );
    ds.toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Left)
        .unwrap();
    start(&mut ds, work()).unwrap();
    ds.update_resize(point(2500.0, 200.0), &DefaultMetrics)
        .unwrap();
    ds.commit_resize().unwrap();
    let frame = solve(&ds);
    assert_eq!(frame.main_bounds, work());
    let stage = work().inset(ds.config().island_inset).unwrap();
    assert_eq!(frame.edge_docks[0].bounds, stage);
    let handle = frame.edge_docks[0].resize_handle.unwrap();
    assert_eq!(handle.clamp_to(stage), handle);
    close(
        handle.width(),
        ds.config().edge_dock_resize_hit_extent * 0.5,
    );
}

#[test]
fn mode_policy_is_explicit_and_changes_cancel_conflicting_resizes() {
    let mut ds = workspace(surface().with_edge_dock(island(DockSide::Left, 10, 160.0)));
    let version = ds.version();
    assert!(
        !ds.set_edge_dock_mode(MAIN_SURFACE, DockSide::Left, EdgeDockMode::Island)
            .unwrap()
    );
    assert_eq!(ds.version(), version);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    ds.begin_edge_dock_resize(
        MAIN_SURFACE,
        DockSide::Left,
        work().center(),
        work(),
        LTR,
        &DefaultMetrics,
    )
    .unwrap();
    assert_eq!(
        ds.toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Left)
            .unwrap(),
        EdgeDockMode::Docked
    );
    assert!(ds.active_resize_target().is_none());
    assert!(matches!(
        ds.drain_events().as_slice(),
        [
            DockEvent::EdgeDockModeChanged {
                mode: EdgeDockMode::Docked,
                ..
            },
            DockEvent::LayoutChanged { .. }
        ]
    ));
    ds.policy_mut().locked = true;
    assert!(matches!(
        ds.toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Left),
        Err(DockError::PolicyRejected(_))
    ));
    let mut layout = ds.to_layout();
    let mut policy = EdgeDockPolicy::default_for(DockSide::Left);
    policy.forced_mode = Some(EdgeDockMode::Island);
    layout
        .apply_edge_dock_policy(MAIN_SURFACE, DockSide::Left, policy)
        .unwrap();
    policy.forced_mode = None;
    policy.allow_mode_change = false;
    layout
        .apply_edge_dock_policy(MAIN_SURFACE, DockSide::Left, policy)
        .unwrap();
    let mut restored = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    assert_eq!(
        restored.edge_dock_mode(MAIN_SURFACE, DockSide::Left),
        Some(EdgeDockMode::Island)
    );
    assert!(matches!(
        restored.toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Left),
        Err(DockError::PolicyRejected(_))
    ));
}

#[test]
fn topmost_owner_blocks_lower_slots_and_empty_surface_even_when_rejected() {
    let mut ds = workspace(surface().with_edge_dock(island(DockSide::Top, 10, 100.0)));
    ds.config_mut().island_inset = EdgeInsets::ZERO;
    let main = ds.item_location(item(1)).unwrap().node;
    let owner = SurfaceHitOwner::IslandEdge(root(10));
    let update = local(&ds);
    assert_eq!(
        solve(&ds).topmost_hit_owner(update.local_pos.unwrap()),
        Some(owner)
    );
    let preview = ds
        .update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    assert_eq!(preview.overlay.target_owner, Some(owner));
    assert!(preview.overlay.tab_gap.is_none() && preview.overlay.target_floating().is_none());
    assert_ne!(preview.target.unwrap().node, Some(main));
    ds.policy_mut().item_rules.insert(
        item(10),
        ItemPolicyRule::default()
            .with_allow_center_drop(false)
            .with_allow_split(false),
    );
    let rejected = ds
        .update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    assert!(rejected.target.is_none() && rejected.overlay.guide_clusters.is_empty());
    let mut vacant = surface().with_edge_dock(
        island(DockSide::Top, 10, 100.0)
            .with_open(false)
            .with_collapsed_strip(32.0),
    );
    vacant.main = None;
    let mut ds = workspace(vacant);
    ds.config_mut().island_inset = EdgeInsets::ZERO;
    assert_eq!(
        solve(&ds).topmost_hit_owner(update.local_pos.unwrap()),
        Some(owner)
    );
    assert!(
        ds.update_external_drag_sample(&update, &DefaultMetrics)
            .unwrap()
            .target
            .is_none()
    );
    let center = DragUpdate::local(MAIN_SURFACE, work().center(), work(), LTR, Duration::ZERO);
    assert_eq!(
        ds.update_external_drag_sample(&center, &DefaultMetrics)
            .unwrap()
            .overlay
            .target_owner,
        Some(SurfaceHitOwner::Main)
    );
}

#[test]
fn union_of_upper_frames_hides_fully_covered_nodes_but_preserves_partial_headers() {
    let mut ds = workspace(surface().with_edge_dock(island(DockSide::Left, 10, 480.0)));
    ds.config_mut().island_inset = EdgeInsets::ZERO;
    let main = ds.item_location(item(1)).unwrap().node;
    let update = DragUpdate {
        local_pos: Some(point(700.0, 80.0)),
        ..local(&ds)
    };
    let partial = ds
        .update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    assert_eq!(partial.overlay.tab_gap.unwrap().tabs_node, main);
    assert!(solve(&ds).focusable_tabs_nodes().contains(&main));
    let floating = ds
        .add_floating_item(
            item(11),
            MAIN_SURFACE,
            rect(528.0, 64.0, 480.0, 640.0),
            None,
        )
        .unwrap();
    let covered = solve(&ds);
    assert!(covered.is_rect_fully_occluded_by_upper_layers(work(), SurfaceHitOwner::Main));
    assert!(!covered.focusable_tabs_nodes().contains(&main));
    let preview = ds
        .update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    assert!(preview.overlay.tab_gap.is_none());
    assert_eq!(
        covered.topmost_hit_owner(update.local_pos.unwrap()),
        Some(SurfaceHitOwner::Floating(floating))
    );
    let center = DragUpdate {
        local_pos: Some(point(700.0, 300.0)),
        ..update
    };
    let overlay = ds
        .update_external_drag_sample(&center, &DefaultMetrics)
        .unwrap()
        .overlay;
    assert_eq!(
        overlay.target_owner,
        Some(SurfaceHitOwner::Floating(floating))
    );
    assert_eq!(overlay.target_floating(), Some(floating));
}
