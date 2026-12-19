use super::*;

const MAIN: SurfaceId = MAIN_SURFACE;
const SIDE: DockSide = DockSide::Left;

#[track_caller]
fn check(ds: &Dockspace, before: WorkspaceRevision, delta: [u64; 4]) {
    let mut expected = before;
    expected.version += delta[0];
    expected.geometry += delta[1];
    expected.z_order += delta[2];
    expected.durable += delta[3];
    assert_eq!(ds.revision(), expected);
    assert_eq!(ds.version(), expected.version);
    assert_eq!(ds.geometry_version(), expected.geometry);
    assert_eq!(ds.z_order_version(), expected.z_order);
    assert_eq!(ds.durable_version(), expected.durable);
}

fn two_floats() -> (Dockspace, FloatingId, FloatingId) {
    let mut ds = workspace(surface().with_edge_dock(drawer(SIDE, 4, 150.0)));
    ds.solve_frame(MAIN, work(), LTR, &DefaultMetrics).unwrap();
    let mut add = |id, x| {
        ds.add_floating_item(item(id), MAIN, rect(x, 200.0, 300.0, 200.0), None)
            .unwrap()
    };
    let lower = add(5, 300.0);
    let upper = add(6, 520.0);
    ds.drain_events();
    (ds, lower, upper)
}

fn assert_raise(ds: &mut Dockspace, before: WorkspaceRevision, floating: FloatingId) {
    check(ds, before, [1, 0, 1, 1]);
    assert_eq!(ds.contained_floatings(MAIN).last(), Some(&floating));
    assert_eq!(
        ds.drain_events(),
        [
            DockEvent::FloatingRaised {
                surface: MAIN,
                floating
            },
            DockEvent::LayoutChanged {
                version: before.version + 1
            }
        ]
    );
}

#[test]
fn stack_changes_and_transaction_rollback() {
    let mut ds = workspace(surface());
    let initial = ds.revision();
    assert_eq!(
        [
            initial.version,
            initial.geometry,
            initial.z_order,
            initial.durable
        ],
        [1; 4]
    );
    let tabs = ds.item_location(item(1)).unwrap().node;
    ds.reorder_tab(tabs, item(2).into(), 0).unwrap();
    check(&ds, initial, [1, 1, 0, 1]);
    let before = ds.revision();
    let bounds = rect(90.0, 120.0, 250.0, 200.0);
    let lower = ds.add_floating_item(item(4), MAIN, bounds, None).unwrap();
    check(&ds, before, [1; 4]);
    ds.drain_events();
    let before = ds.revision();
    let result = ds.try_transaction(|ws| {
        ws.add_floating_item(item(5), MAIN, bounds, None)?;
        check(ws, before, [1; 4]);
        ws.add_floating_item(item(4), MAIN, bounds, None)
    });
    assert!(matches!(result, Err(DockError::DuplicateItem(_))));
    check(&ds, before, [0; 4]);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    ds.add_floating_item(item(5), MAIN, bounds, None).unwrap();
    let before = ds.revision();
    ds.reset_layout(ds.to_layout()).unwrap();
    check(&ds, before, [1, 1, 0, 0]);
    let mut layout = ds.to_layout();
    layout.surfaces[0].floating.reverse();
    let before = ds.revision();
    ds.reset_layout(layout).unwrap();
    check(&ds, before, [1; 4]);
    let before = ds.revision();
    ds.dock_floating_back(MAIN, lower, None).unwrap();
    check(&ds, before, [1; 4]);
    let before = ds.revision();
    ds.remove_item(item(5)).unwrap();
    check(&ds, before, [1; 4]);
}

#[test]
fn zoom_activation_visibility_and_drawer_persistence() {
    let mut ds = workspace(surface().with_edge_dock(drawer(SIDE, 4, 160.0).with_open(false)));
    let saved = ds.to_layout();
    let before = ds.revision();
    ds.zoom(MAIN, ZoomTarget::Item(item(1))).unwrap();
    check(&ds, before, [1, 1, 0, 0]);
    let before = ds.revision();
    assert!(ds.unzoom(MAIN).unwrap());
    check(&ds, before, [1, 1, 0, 0]);
    ds.zoom(MAIN, ZoomTarget::Item(item(2))).unwrap();
    let before = ds.revision();
    assert!(ds.activate_item(item(1)).unwrap());
    check(&ds, before, [1, 1, 0, 0]);
    assert_eq!(ds.to_layout(), saved);
    for id in [2, 4] {
        let before = ds.revision();
        assert!(ds.activate_item(item(id)).unwrap());
        check(&ds, before, [1, 1, 0, 1]);
    }
    for visible in [false, true] {
        let before = ds.revision();
        assert!(ds.set_item_visibility(item(3), visible).unwrap());
        check(&ds, before, [1, 1, 0, 1]);
    }
}

#[test]
fn viewport_placement_only_advances_durable() {
    let mut ds = workspace(surface());
    let before = ds.revision();
    let surface = ds.pop_out(tab(&ds, 3), None, None).unwrap();
    check(&ds, before, [1, 1, 0, 1]);
    ds.drain_events();
    for x in [50.0, 90.0] {
        let bounds = PhysicalRect::new(x, 20.0, 900.0, 640.0).unwrap();
        let placement = ViewportPlacement::physical(bounds);
        let before = ds.revision();
        if ds.surface_viewport_placement(surface).is_none() {
            ds.record_viewport_placement(surface, placement).unwrap();
        } else {
            ds.record_viewport_bounds(surface, bounds).unwrap();
        }
        ds.record_viewport_bounds(surface, bounds).unwrap();
        check(&ds, before, [0, 0, 0, 1]);
        assert_eq!(
            ds.drain_events(),
            [DockEvent::ViewportPlacementChanged { surface, placement }]
        );
    }
}

#[test]
fn background_move_and_resize_raise_immediately_and_keep_the_raise() {
    for resize in [false, true] {
        for cancel in [false, true] {
            let (mut ds, lower, _) = two_floats();
            let before = ds.revision();
            let origin = work().center();
            let bounds = ds.floating_bounds(MAIN, lower);
            if resize {
                ds.begin_floating_resize(MAIN, lower, ResizeEdge::Right, origin)
                    .unwrap();
            } else {
                ds.begin_floating_move(MAIN, lower, origin).unwrap();
            }
            assert_raise(&mut ds, before, lower);
            let raised = ds.revision();
            if cancel {
                ds.update_resize(point(600.0, 400.0), &DefaultMetrics)
                    .unwrap();
                assert!(ds.cancel_resize());
            } else {
                ds.update_resize(origin, &DefaultMetrics).unwrap();
                assert!(ds.commit_resize().unwrap());
            }
            assert!(!ds.bring_floating_to_front(MAIN, lower).unwrap());
            assert_eq!(ds.floating_bounds(MAIN, lower), bounds);
            check(&ds, raised, [0; 4]);
            assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
        }
    }
}

#[test]
fn setters_compare_committed_geometry_before_cancelling_previews() {
    let (mut ds, _, upper) = two_floats();
    let before = ds.revision();
    let bounds = ds.floating_bounds(MAIN, upper).unwrap();
    ds.begin_floating_move(MAIN, upper, work().center())
        .unwrap();
    ds.update_resize(point(600.0, 420.0), &DefaultMetrics)
        .unwrap();
    ds.set_floating_bounds(MAIN, upper, bounds).unwrap();
    assert!(!ds.is_resizing());
    ds.begin_edge_dock_resize(MAIN, SIDE, work().center(), work(), LTR, &DefaultMetrics)
        .unwrap();
    ds.update_resize(point(620.0, 400.0), &DefaultMetrics)
        .unwrap();
    ds.set_edge_dock_size(MAIN, SIDE, 150.0).unwrap();
    assert!(!ds.is_resizing());
    check(&ds, before, [0; 4]);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    ds.solve_frame(MAIN, rect(0.0, 0.0, 1100.0, 800.0), LTR, &DefaultMetrics)
        .unwrap();
    ds.set_floating_bounds(MAIN, upper, bounds).unwrap();
    check(&ds, before, [1, 1, 0, 1]);
    assert!(matches!(
        ds.drain_events().as_slice(),
        [
            DockEvent::FloatingUpdated { .. },
            DockEvent::LayoutChanged { .. }
        ]
    ));
    ds.set_edge_dock_size(MAIN, SIDE, 0.0).unwrap();
    let clamped = ds.revision();
    ds.drain_events();
    ds.set_edge_dock_size(MAIN, SIDE, 20.0).unwrap();
    check(&ds, clamped, [0; 4]);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
}

#[test]
fn floating_drop_distinguishes_move_raise_both_and_neither() {
    for raised in [false, true] {
        for moved in [false, true] {
            let (mut ds, lower, upper) = two_floats();
            let floating = if raised { lower } else { upper };
            let mut bounds = ds.floating_bounds(MAIN, floating).unwrap();
            if moved {
                bounds = bounds.translate(30.0, 10.0).unwrap();
            }
            let before = ds.revision();
            ds.begin_drag(
                DragSource::Floating(floating),
                LogicalPoint::ZERO,
                Some((bounds.width(), bounds.height())),
            )
            .unwrap();
            let mut sample = DragUpdate::local(MAIN, bounds.min(), work(), LTR, Duration::ZERO);
            sample.modifiers.suppress_docking = true;
            assert_eq!(
                ds.update_drag(&sample, &DefaultMetrics).unwrap().target,
                Some(DragTarget::ContainedFloat {
                    surface: MAIN,
                    bounds
                })
            );
            assert_eq!(
                ds.commit_drag().unwrap(),
                DragCommitOutcome::Floated(floating)
            );
            assert!(!ds.has_active_gesture());
            if moved {
                check(&ds, before, [1, 1, u64::from(raised), 1]);
                assert_eq!(
                    ds.drain_events(),
                    [
                        DockEvent::FloatingUpdated {
                            surface: MAIN,
                            floating,
                            bounds
                        },
                        DockEvent::LayoutChanged {
                            version: before.version + 1
                        }
                    ]
                );
            } else if raised {
                assert_raise(&mut ds, before, floating);
            } else {
                check(&ds, before, [0; 4]);
                assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
            }
        }
    }
}

#[test]
fn splitter_and_junction_commit_only_net_weight_changes() {
    for junction in [false, true] {
        let node = if junction {
            DockNode::grid(
                GridShape::Fixed {
                    rows: 2.try_into().unwrap(),
                    columns: 2.try_into().unwrap(),
                },
                [pane(1), pane(2), pane(3), pane(4)],
            )
            .unwrap()
        } else {
            DockNode::equal_split(Axis::Horizontal, [pane(1), pane(2)]).unwrap()
        };
        let mut ds =
            Dockspace::from_layout(DockLayout::single(node), DockPolicy::default()).unwrap();
        let origin = work().center();
        let away = point(620.0, 480.0);
        let limit = point(3000.0, 3000.0);
        for (samples, changed) in [
            (vec![], false),
            (vec![origin], false),
            (vec![away, origin], false),
            (vec![away], true),
            (vec![limit], true),
            (vec![limit], false),
        ] {
            let before = ds.revision();
            let saved = ds.to_layout();
            let main = solve(&ds).main.unwrap();
            if junction {
                ds.begin_junction_resize(
                    MAIN,
                    main.junctions[0].id.clone(),
                    origin,
                    work(),
                    LTR,
                    &DefaultMetrics,
                )
                .unwrap();
            } else {
                ds.begin_splitter_resize(
                    MAIN,
                    main.splitters[0].id,
                    origin,
                    work(),
                    LTR,
                    &DefaultMetrics,
                )
                .unwrap();
            }
            for sample in samples {
                ds.update_resize(sample, &DefaultMetrics).unwrap();
            }
            assert!(ds.commit_resize().unwrap());
            assert!(!ds.is_resizing());
            if changed {
                assert_ne!(ds.to_layout(), saved);
                check(&ds, before, [1, 1, 0, 1]);
                assert_eq!(
                    ds.drain_events(),
                    [DockEvent::LayoutChanged {
                        version: before.version + 1
                    }]
                );
            } else {
                assert_eq!(ds.to_layout(), saved);
                check(&ds, before, [0; 4]);
                assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
            }
        }
    }
}

#[test]
fn unchanged_setters_keep_a_live_drop_on_the_same_surface() {
    let (mut ds, _, upper) = two_floats();
    let before = ds.revision();
    let mut sample = local(&ds);
    sample.local_pos = Some(
        solve(&ds)
            .tabs(slot(&ds).tabs_node)
            .unwrap()
            .header_bounds
            .unwrap()
            .center(),
    );
    begin(&mut ds);
    let target = ds.update_drag(&sample, &DefaultMetrics).unwrap().target;
    assert!(matches!(target, Some(DragTarget::TabGap { .. })));
    ds.set_floating_bounds(MAIN, upper, ds.floating_bounds(MAIN, upper).unwrap())
        .unwrap();
    ds.set_edge_dock_size(MAIN, SIDE, 150.0).unwrap();
    assert!(!ds.bring_floating_to_front(MAIN, upper).unwrap());
    check(&ds, before, [0; 4]);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
    check(&ds, before, [1, 1, 0, 1]);
}

#[test]
fn real_resize_and_rebase_advance_geometry_and_durable_once() {
    let (mut ds, _, upper) = two_floats();
    let origin = work().center();
    let away = point(600.0, 410.0);
    for edge in [false, true] {
        let before = ds.revision();
        if edge {
            ds.begin_edge_dock_resize(MAIN, SIDE, origin, work(), LTR, &DefaultMetrics)
                .unwrap();
        } else {
            ds.begin_floating_resize(MAIN, upper, ResizeEdge::Right, origin)
                .unwrap();
        }
        ds.update_resize(away, &DefaultMetrics).unwrap();
        check(&ds, before, [0; 4]);
        assert!(ds.commit_resize().unwrap());
        check(&ds, before, [1, 1, 0, 1]);
    }
    let before = ds.revision();
    let next = work().translate(30.0, 40.0).unwrap();
    let mode = FloatingRebaseMode::PreserveOriginOffset;
    assert_eq!(
        ds.rebase_floating_bounds(MAIN, work(), next, mode).unwrap(),
        2
    );
    check(&ds, before, [1, 1, 0, 1]);
    assert_eq!(
        ds.rebase_floating_bounds(MAIN, next, next, mode).unwrap(),
        0
    );
    check(&ds, before, [1, 1, 0, 1]);
}

#[test]
fn solver_inputs_are_independent_of_committed_revisions() {
    let mut ds = workspace(surface());
    let before = ds.revision();
    let layout = solve(&ds);
    ds.config_mut().surface_padding = EdgeInsets::uniform(12.0);
    ds.policy_mut().allow_resizing = false;
    ds.set_policy(DockPolicy::default());
    assert_ne!(solve(&ds).padded_bounds, layout.padded_bounds);
    check(&ds, before, [0; 4]);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
}

#[test]
fn identical_drawer_replacement_and_self_drop_only_refresh_geometry() {
    let spec = drawer(SIDE, 4, 150.0);
    let main = DockSurface::new(
        MAIN,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([item(1), item(2)])),
    );
    let mut ds = workspace(main.with_edge_dock(spec.clone()));
    let saved = ds.to_layout();
    let before = ds.revision();
    ds.set_edge_dock(MAIN, spec).unwrap();
    assert_eq!(ds.to_layout(), saved);
    check(&ds, before, [1, 1, 0, 0]);
    ds.activate_item(item(2)).unwrap();
    let before = ds.revision();
    let saved = ds.to_layout();
    let node = ds.item_location(item(2)).unwrap().node;
    let center = solve(&ds).tabs(node).unwrap().content_bounds.center();
    ds.begin_drag(tab(&ds, 2), LogicalPoint::ZERO, None)
        .unwrap();
    let sample = DragUpdate::local(MAIN, center, work(), LTR, Duration::ZERO);
    assert_eq!(
        ds.update_drag(&sample, &DefaultMetrics).unwrap().target,
        Some(DragTarget::Node {
            surface: MAIN,
            node,
            zone: DropZone::Center
        })
    );
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
    assert_eq!(ds.to_layout(), saved);
    check(&ds, before, [1, 1, 0, 0]);
}

#[test]
fn explicitly_hiding_selected_placeholder_can_switch_effective_tab() {
    let mut layout = DockLayout::new([surface()]).unwrap();
    layout.placeholder_hidden_items.insert(item(1));
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let node = ds.item_location(item(1)).unwrap().node;
    ds.reorder_tab(node, item(3).into(), 0).unwrap();
    assert_eq!(ds.active_items(MAIN), [item(3)]);
    let before = ds.revision();
    ds.drain_events();
    assert!(ds.set_item_visibility(item(1), false).unwrap());
    assert_eq!(ds.active_items(MAIN), [item(2)]);
    check(&ds, before, [1, 1, 0, 1]);
    assert_eq!(
        ds.drain_events(),
        [DockEvent::LayoutChanged {
            version: before.version + 1
        }]
    );
}

fn sample_external(ds: &mut Dockspace) -> Duration {
    let mut sample = local(ds);
    sample.local_pos = Some(
        solve(ds)
            .tabs(slot(ds).tabs_node)
            .unwrap()
            .header_bounds
            .unwrap()
            .center(),
    );
    let preview = ds
        .update_external_drag_sample(&sample, &DefaultMetrics)
        .unwrap();
    assert!(preview.target.is_some() && preview.overlay.drop_allowed);
    preview.next_timer.unwrap()
}

fn assert_expired(ds: &mut Dockspace) {
    assert_eq!(ds.next_timer_deadline(), None);
    assert!(
        solve(ds)
            .overlay
            .is_none_or(|overlay| !overlay.drop_allowed && overlay.tab_gap.is_none())
    );
    assert_eq!(ds.clear_external_drag(), None);
}

#[test]
fn resize_preview_updates_and_completion_expire_same_surface_external_drops() {
    for edge in [false, true] {
        let (mut ds, _, floating) = two_floats();
        let saved = ds.to_layout();
        let before = ds.revision();
        let origin = work().center();
        if edge {
            ds.begin_edge_dock_resize(MAIN, SIDE, origin, work(), LTR, &DefaultMetrics)
                .unwrap();
        } else {
            ds.begin_floating_move(MAIN, floating, origin).unwrap();
        }
        sample_external(&mut ds);
        let mut zero = ds.clone();
        assert!(zero.commit_resize().unwrap());
        assert_expired(&mut zero);
        check(&zero, before, [0; 4]);
        assert!(
            ds.update_resize(point(600.0, 420.0), &DefaultMetrics)
                .unwrap()
        );
        assert!(ds.is_resizing());
        assert_expired(&mut ds);
        sample_external(&mut ds);
        let mut cancelled = ds.clone();
        assert!(cancelled.cancel_resize());
        assert_expired(&mut cancelled);
        check(&cancelled, before, [0; 4]);
        let mut committed = ds.clone();
        assert!(committed.commit_resize().unwrap());
        assert_expired(&mut committed);
        check(&committed, before, [1, 1, 0, 1]);
        if edge {
            ds.set_edge_dock_size(MAIN, SIDE, 150.0).unwrap();
        } else {
            ds.set_floating_bounds(MAIN, floating, ds.floating_bounds(MAIN, floating).unwrap())
                .unwrap();
        }
        assert!(!ds.is_resizing());
        assert_expired(&mut ds);
        assert_eq!(ds.to_layout(), saved);
        check(&ds, before, [0; 4]);
        assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    }
}

#[test]
fn external_drop_survives_other_surface_resize_and_conflicting_adjustment() {
    let other = SurfaceId::const_new::<20>();
    let split = DockNode::equal_split(Axis::Horizontal, [pane(4), pane(5)]).unwrap();
    let layout = DockLayout::new([
        surface(),
        DockSurface::new(other, DockRoot::new(root(20), split)),
    ])
    .unwrap();
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let splitter = ds
        .solve(other, work(), LTR, &DefaultMetrics)
        .unwrap()
        .main
        .unwrap()
        .splitters[0]
        .id;
    ds.begin_splitter_resize(
        other,
        splitter,
        work().center(),
        work(),
        LTR,
        &DefaultMetrics,
    )
    .unwrap();
    let deadline = sample_external(&mut ds);
    let before = ds.revision();
    ds.update_resize(point(600.0, 420.0), &DefaultMetrics)
        .unwrap();
    for adjustment in [
        None,
        Some(SplitterAdjustment::Delta(0.0)),
        Some(SplitterAdjustment::Maximum),
    ] {
        let mut release = ds.clone();
        let changed = adjustment != Some(SplitterAdjustment::Delta(0.0));
        if let Some(command) = adjustment {
            assert_eq!(
                release
                    .adjust_splitter(other, splitter, command, work(), LTR, &DefaultMetrics)
                    .unwrap(),
                changed
            );
        } else {
            assert!(release.commit_resize().unwrap());
        }
        assert!(!release.is_resizing());
        check(
            &release,
            before,
            if changed { [1, 1, 0, 1] } else { [0; 4] },
        );
        assert_eq!(release.next_timer_deadline(), Some(deadline));
        assert_eq!(release.clear_external_drag().unwrap().tab_index, Some(1));
    }
}

#[test]
fn repeated_rebase_preserves_live_drop_and_dwell() {
    for external in [false, true] {
        let (mut ds, _, _) = two_floats();
        let mut sample = local(&ds);
        sample.local_pos = Some(
            solve(&ds)
                .tabs(slot(&ds).tabs_node)
                .unwrap()
                .header_bounds
                .unwrap()
                .center(),
        );
        if external {
            ds.update_external_drag_sample(&sample, &DefaultMetrics)
                .unwrap();
        } else {
            begin(&mut ds);
            ds.update_drag(&sample, &DefaultMetrics).unwrap();
        }
        let deadline = ds.next_timer_deadline().unwrap();
        let overlay = solve(&ds).overlay.unwrap();
        let before = ds.revision();
        for _ in 0..2 {
            assert_eq!(
                ds.rebase_floating_bounds(MAIN, work(), work(), FloatingRebaseMode::Proportional)
                    .unwrap(),
                0
            );
        }
        check(&ds, before, [0; 4]);
        assert_eq!(solve(&ds).overlay, Some(overlay));
        assert_eq!(ds.next_timer_deadline(), Some(deadline));
        assert!(ds.clone().poll_timers(deadline));
        if external {
            assert_eq!(ds.clear_external_drag().unwrap().tab_index, Some(1));
        } else {
            assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
        }
    }
}

#[test]
fn explicit_drawer_commands_supersede_opposite_preview() {
    for open in [true, false] {
        let mut ds = workspace(surface().with_edge_dock(drawer(SIDE, 4, 150.0).with_open(open)));
        let before = ds.revision();
        ds.begin_edge_dock_resize(MAIN, SIDE, work().center(), work(), LTR, &DefaultMetrics)
            .unwrap();
        ds.update_resize(
            point(if open { 200.0 } else { 720.0 }, 380.0),
            &DefaultMetrics,
        )
        .unwrap();
        assert_eq!(ds.is_edge_dock_open(MAIN, SIDE), !open);
        for requested in [open, !open] {
            let mut command = ds.clone();
            let changed = requested != open;
            assert_eq!(
                command.set_edge_dock_open(MAIN, SIDE, requested).unwrap(),
                changed
            );
            assert!(!command.cancel_resize());
            assert_eq!(command.is_edge_dock_open(MAIN, SIDE), requested);
            assert_eq!(command.edge_dock_size(MAIN, SIDE), Some(150.0));
            if changed {
                check(&command, before, [1, 1, 0, 1]);
                assert_eq!(
                    command.drain_events(),
                    [
                        DockEvent::EdgeDockToggled {
                            surface: MAIN,
                            side: SIDE,
                            open: requested
                        },
                        DockEvent::LayoutChanged {
                            version: before.version + 1
                        }
                    ]
                );
            } else {
                check(&command, before, [0; 4]);
                assert_eq!(command.drain_events(), [] as [DockEvent; 0]);
            }
        }
        assert_eq!(ds.activate_item(item(4)).unwrap(), !open);
        assert!(!ds.cancel_resize());
        assert!(ds.is_edge_dock_open(MAIN, SIDE));
        assert_eq!(ds.edge_dock_size(MAIN, SIDE), Some(150.0));
        check(&ds, before, if open { [0; 4] } else { [1, 1, 0, 1] });
    }
}

fn adjust(ds: &mut Dockspace, splitter: SplitterId, command: SplitterAdjustment) -> bool {
    ds.adjust_splitter(MAIN, splitter, command, work(), LTR, &DefaultMetrics)
        .unwrap()
}

#[test]
fn tiny_grid_weights_are_compared_exactly_even_during_a_conflicting_drag() {
    for conflict in [false, true] {
        for command in [
            SplitterAdjustment::Equalize { all: false },
            SplitterAdjustment::Preferred,
        ] {
            let grid = DockNode::grid_with_weights(
                GridShape::Fixed {
                    rows: 1.try_into().unwrap(),
                    columns: 2.try_into().unwrap(),
                },
                [1.0],
                [1e-10, 3e-10],
                [pane(1), pane(2)],
            )
            .unwrap();
            let mut ds =
                Dockspace::from_layout(DockLayout::single(grid), DockPolicy::default()).unwrap();
            let splitter = solve(&ds).main.unwrap().splitters[0].id;
            let before = ds.revision();
            if conflict {
                ds.begin_splitter_resize(
                    MAIN,
                    splitter,
                    work().center(),
                    work(),
                    LTR,
                    &DefaultMetrics,
                )
                .unwrap();
                ds.update_resize(point(640.0, 400.0), &DefaultMetrics)
                    .unwrap();
            }
            assert!(adjust(&mut ds, splitter, command));
            assert!(!ds.is_resizing());
            check(&ds, before, [1, 1, 0, 1]);
            let saved = ds.to_layout();
            let DockNode::Grid { col_weights, .. } = &saved.surfaces[0].main.as_ref().unwrap().node
            else {
                panic!()
            };
            assert_eq!(col_weights, &[2e-10, 2e-10]);
            let before = ds.revision();
            ds.drain_events();
            assert!(!adjust(&mut ds, splitter, command));
            assert_eq!(ds.to_layout(), saved);
            assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
            check(&ds, before, [0; 4]);
        }
    }
}

#[test]
fn saturated_splitter_adjustments_leave_stored_weights_and_revisions_unchanged() {
    let split = DockNode::equal_split(Axis::Horizontal, [pane(1), pane(2)]).unwrap();
    let mut ds = Dockspace::from_layout(DockLayout::single(split), DockPolicy::default()).unwrap();
    let splitter = solve(&ds).main.unwrap().splitters[0].id;
    for limit in [SplitterAdjustment::Minimum, SplitterAdjustment::Maximum] {
        assert!(adjust(&mut ds, splitter, limit));
        let saved = ds.to_layout();
        let before = ds.revision();
        ds.drain_events();
        for conflict in [false, true] {
            if conflict {
                ds.begin_splitter_resize(
                    MAIN,
                    splitter,
                    work().center(),
                    work(),
                    LTR,
                    &DefaultMetrics,
                )
                .unwrap();
                let x = if limit == SplitterAdjustment::Maximum {
                    350.0
                } else {
                    700.0
                };
                assert!(ds.update_resize(point(x, 400.0), &DefaultMetrics).unwrap());
            }
            assert!(!adjust(&mut ds, splitter, limit));
            assert!(!ds.cancel_resize());
            assert_eq!(ds.to_layout(), saved);
            check(&ds, before, [0; 4]);
            assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
        }
    }
}

#[test]
fn hidden_heavy_sibling_preserves_shared_junction_alignment_and_weight_ratios() {
    let top = DockNode::split(
        Axis::Horizontal,
        [(pane(1), 1.0), (pane(2), 1.0), (pane(3), 1_999_998.0)],
    )
    .unwrap();
    let bottom = DockNode::equal_split(Axis::Horizontal, [pane(4), pane(5)]).unwrap();
    let layout = DockLayout::single(DockNode::equal_split(Axis::Vertical, [top, bottom]).unwrap())
        .with_hidden_items([item(3)]);
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let junction = solve(&ds).main.unwrap().junctions.remove(0);
    let origin = junction.hit_bounds.center();
    ds.begin_junction_resize(MAIN, junction.id, origin, work(), LTR, &DefaultMetrics)
        .unwrap();
    ds.update_resize(point(origin.x() + 90.0, origin.y()), &DefaultMetrics)
        .unwrap();
    ds.commit_resize().unwrap();
    let saved = ds.to_layout();
    let DockNode::Split { children, .. } = &saved.surfaces[0].main.as_ref().unwrap().node else {
        panic!()
    };
    let DockNode::Split {
        children: upper, ..
    } = &children[0].0
    else {
        panic!()
    };
    let DockNode::Split {
        children: lower, ..
    } = &children[1].0
    else {
        panic!()
    };
    assert!(upper[0].1 > upper[1].1);
    close(upper[0].1 / upper[1].1, lower[0].1 / lower[1].1);
    close(upper[2].1, 0.999_999);
    let restored = Dockspace::from_layout(saved, DockPolicy::default()).unwrap();
    for ws in [&ds, &restored] {
        let layout = solve(ws);
        let arms: Vec<_> = layout
            .all_splitters()
            .filter(|s| s.axis == Axis::Horizontal)
            .map(|s| s.draw_bounds.center().x())
            .collect();
        assert_eq!(arms.len(), 2);
        close(arms[0], arms[1]);
        close(arms[0], origin.x() + 90.0);
    }
}

#[test]
fn equalizing_tiny_visible_split_weights_preserves_hidden_sibling() {
    for all in [false, true] {
        let split = DockNode::split(
            Axis::Horizontal,
            [(pane(1), 1e-10), (pane(2), 3e-10), (pane(3), 1.0)],
        )
        .unwrap();
        let layout = DockLayout::single(split).with_hidden_items([item(3)]);
        let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
        let splitter = solve(&ds).main.unwrap().splitters[0].id;
        let before = ds.revision();
        let command = SplitterAdjustment::Equalize { all };
        assert!(adjust(&mut ds, splitter, command));
        assert!(!adjust(&mut ds, splitter, command));
        check(&ds, before, [1, 1, 0, 1]);
        let saved = ds.to_layout();
        let DockNode::Split { children, .. } = &saved.surfaces[0].main.as_ref().unwrap().node
        else {
            panic!()
        };
        assert_eq!(children[0].1.to_bits(), children[1].1.to_bits());
        close(children[0].1 / children[2].1 * 1e10, 2.0);
    }
}

#[test]
fn restoring_splitter_and_junction_previews_expires_external_dwell_before_release() {
    for junction in [false, true] {
        let tabs = DockNode::tabs([item(1), item(2), item(3)]);
        let node = if junction {
            DockNode::grid(
                GridShape::Fixed {
                    rows: 2.try_into().unwrap(),
                    columns: 2.try_into().unwrap(),
                },
                [tabs, pane(4), pane(5), pane(6)],
            )
            .unwrap()
        } else {
            DockNode::equal_split(Axis::Horizontal, [tabs, pane(4)]).unwrap()
        };
        let mut ds =
            Dockspace::from_layout(DockLayout::single(node), DockPolicy::default()).unwrap();
        let before = ds.revision();
        let main = solve(&ds).main.unwrap();
        let origin = work().center();
        if junction {
            ds.begin_junction_resize(
                MAIN,
                main.junctions[0].id.clone(),
                origin,
                work(),
                LTR,
                &DefaultMetrics,
            )
            .unwrap();
        } else {
            ds.begin_splitter_resize(
                MAIN,
                main.splitters[0].id,
                origin,
                work(),
                LTR,
                &DefaultMetrics,
            )
            .unwrap();
        }
        assert!(
            ds.update_resize(point(640.0, 440.0), &DefaultMetrics)
                .unwrap()
        );
        sample_external(&mut ds);
        let mut cancel = ds.clone();
        assert!(cancel.cancel_resize());
        assert_expired(&mut cancel);
        ds.update_resize(origin, &DefaultMetrics).unwrap();
        assert_expired(&mut ds);
        assert!(ds.is_resizing());
        assert!(ds.commit_resize().unwrap());
        check(&ds, before, [0; 4]);
    }
}
