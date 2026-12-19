use super::*;

fn begin_tab_drag(ds: &mut Dockspace) {
    let tabs = ds.item_location(B).unwrap().node;
    ds.begin_drag(
        DragSource::Tab {
            tabs,
            key: B.into(),
        },
        LogicalPoint::ZERO,
        None,
    )
    .unwrap();
}

#[test]
fn node_reflow_rejects_internal_and_external_targets_without_retargeting() {
    let mut ds = two_stacks();
    let right = ds.item_location(C).unwrap().node;
    let update = DragUpdate::local(S, point(650., 300.), rect(), LTR, Duration::ZERO);
    let before = ds.to_layout();
    let preview = ds
        .update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    assert_eq!(preview.target.unwrap().node, Some(right));
    let new_target = ds
        .resolve_external_drop(&update, &WideLeft)
        .unwrap()
        .target
        .unwrap();
    assert_ne!(new_target.node, Some(right));
    assert!(
        !ds.solve(S, rect(), LTR, &WideLeft)
            .unwrap()
            .overlay
            .unwrap()
            .drop_allowed
    );
    assert_eq!(ds.clear_external_drag(), preview.target);

    ds.update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    ds.solve_frame(S, rect(), LTR, &WideLeft).unwrap();
    assert_eq!(ds.clear_external_drag(), None);

    begin_tab_drag(&mut ds);
    assert!(
        matches!(ds.update_drag(&update, &DefaultMetrics).unwrap().target,
        Some(DragTarget::Node { node, .. }) if node == right)
    );
    let frame = ds.solve_frame(S, rect(), LTR, &WideLeft).unwrap();
    assert!(!frame.overlay.unwrap().drop_allowed);
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    assert_eq!(ds.to_layout(), before);
}

#[test]
fn read_only_external_resolution_preserves_overlay_and_armed_timer() {
    let mut ds = two_stacks();
    let update = initial(&mut ds);
    let predicted = ds.resolve_external_drop(&update, &DefaultMetrics).unwrap();
    assert_eq!(ds.next_timer_deadline(), None);
    assert_eq!(ds.clear_external_drag(), None);
    let live = ds
        .update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    assert_eq!(predicted, live);
    let other = DragUpdate::local(S, point(200., 300.), rect(), LTR, Duration::from_secs(5));
    assert_ne!(
        ds.resolve_external_drop(&other, &DefaultMetrics)
            .unwrap()
            .target,
        live.target
    );
    assert_eq!(ds.next_timer_deadline(), live.next_timer);
    assert_eq!(
        ds.solve(S, rect(), LTR, &DefaultMetrics).unwrap().overlay,
        Some(live.overlay)
    );
    assert_eq!(ds.clear_external_drag(), live.target);
}

#[test]
fn a_new_sample_on_a_moved_header_restarts_dwell_before_recording() {
    for internal in [false, true] {
        let mut ds = two_stacks();
        let mut update = initial(&mut ds);
        if internal {
            begin_tab_drag(&mut ds);
        }
        let sample_deadline =
            |ds: &mut Dockspace, update: &DragUpdate, metrics: &dyn LayoutMetrics| {
                if internal {
                    ds.update_drag(update, metrics).unwrap().next_timer.unwrap()
                } else {
                    ds.update_external_drag_sample(update, metrics)
                        .unwrap()
                        .next_timer
                        .unwrap()
                }
            };
        let first = sample_deadline(&mut ds, &update, &DefaultMetrics);
        update.now = first / 2;
        update.local_pos = Some(point(850., 12.));
        let second = sample_deadline(&mut ds, &update, &WideLeft);
        assert_eq!(second, first + update.now);
        ds.solve_frame(S, rect(), LTR, &WideLeft).unwrap();
        assert!(!ds.poll_timers(first));
        assert!(ds.poll_timers(second));
        assert!(ds.active_items(S).contains(&D));
    }
}

#[test]
fn rejected_resize_preserves_the_last_live_preview() {
    for locked in [false, true] {
        let mut ds = two_stacks();
        ds.policy_mut().locked = locked;
        ds.policy_mut().allow_resizing = true;
        let solve = |ds: &Dockspace| ds.solve(S, rect(), LTR, &DefaultMetrics).unwrap();
        let initial = solve(&ds);
        let splitter = initial.all_splitters().next().unwrap();
        let origin = splitter.draw_bounds.center();
        ds.begin_splitter_resize(S, splitter.id, origin, rect(), LTR, &DefaultMetrics)
            .unwrap();
        assert!(
            ds.update_resize(point(640., 300.), &DefaultMetrics)
                .unwrap()
        );
        let preview = solve(&ds).all_splitters().next().unwrap().draw_bounds;
        assert_ne!(preview, splitter.draw_bounds);
        let padding = ds.config().surface_padding;
        ds.config_mut().surface_padding = EdgeInsets::uniform(f64::NAN);
        assert!(
            ds.update_resize(point(610., 300.), &DefaultMetrics)
                .is_err()
        );
        ds.config_mut().surface_padding = padding;
        assert_eq!(
            solve(&ds).all_splitters().next().unwrap().draw_bounds,
            preview
        );
        ds.policy_mut().allow_resizing = false;
        assert!(matches!(
            ds.update_resize(origin, &DefaultMetrics),
            Err(DockError::PolicyRejected(_))
        ));
        assert!(ds.is_resizing());
        assert_eq!(
            solve(&ds).all_splitters().next().unwrap().draw_bounds,
            preview
        );
        ds.policy_mut().allow_resizing = true;
        assert!(ds.commit_resize().unwrap());
        assert_eq!(
            solve(&ds).all_splitters().next().unwrap().draw_bounds,
            preview
        );
    }
}

#[test]
fn drag_id_distinguishes_restarts_even_after_rollback_and_reset() {
    let mut ds = two_stacks();
    assert_eq!(ds.active_drag_id(), None);
    begin_tab_drag(&mut ds);
    let first = ds.active_drag_id().unwrap();
    assert_eq!(ds.clone().active_drag_id(), Some(first));
    let mut discarded = first;
    let result = ds.try_transaction(|stage| {
        stage.cancel_drag();
        begin_tab_drag(stage);
        discarded = stage.active_drag_id().unwrap();
        Err::<(), _>(DockError::InvalidLayout("rollback"))
    });
    assert!(result.is_err());
    assert!(discarded > first);
    assert_eq!(ds.active_drag_id(), Some(first));
    assert!(ds.cancel_drag());
    assert_eq!(ds.active_drag_id(), None);
    begin_tab_drag(&mut ds);
    let restarted = ds.active_drag_id().unwrap();
    assert!(restarted > discarded);
    ds.reset_layout(ds.to_layout()).unwrap();
    assert_eq!(ds.active_drag_id(), None);
    begin_tab_drag(&mut ds);
    assert!(ds.active_drag_id().unwrap() > restarted);
}

#[test]
fn changed_title_height_invalidates_only_a_reclamped_float() {
    struct Title(f64);
    impl LayoutMetrics for Title {
        fn floating_title_height(&self, _: FloatingChromeQuery<'_>, _: &LayoutConfig) -> f64 {
            self.0
        }
    }
    let mut ds = two_stacks();
    let floating = ds
        .add_floating_item(
            ItemId::const_new::<5>(),
            S,
            LogicalRect::new(10., 10., 240., 180.).unwrap(),
            None,
        )
        .unwrap();
    for floating_source in [true, false] {
        if floating_source {
            ds.begin_drag(DragSource::Floating(floating), LogicalPoint::ZERO, None)
                .unwrap();
        } else {
            begin_tab_drag(&mut ds);
        }
        let mut update = DragUpdate::local(S, point(500., 200.), rect(), LTR, Duration::ZERO);
        update.modifiers.suppress_docking = true;
        ds.update_drag(&update, &Title(24.)).unwrap();
        assert!(
            ds.solve_frame(S, rect(), LTR, &Title(96.))
                .unwrap()
                .overlay
                .unwrap()
                .drop_allowed
        );
        update.local_pos = Some(point(500., 599.));
        let Some(DragTarget::ContainedFloat { bounds, .. }) =
            ds.update_drag(&update, &Title(24.)).unwrap().target
        else {
            panic!()
        };
        assert!(bounds.y() > 550.);
        assert!(
            !ds.solve(S, rect(), LTR, &Title(96.))
                .unwrap()
                .overlay
                .unwrap()
                .drop_allowed
        );
        assert_eq!(
            ds.solve_frame(S, rect(), LTR, &Title(24.))
                .unwrap()
                .overlay
                .unwrap()
                .floating_preview,
            Some(bounds)
        );
        let overlay = ds
            .solve_frame(S, rect(), LTR, &Title(96.))
            .unwrap()
            .overlay
            .unwrap();
        assert!(!overlay.drop_allowed);
        assert_eq!(overlay.floating_preview, None);
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    }
}

#[test]
fn newly_allowed_tab_slot_invalidates_split_fallback() {
    let mut ds = two_stacks();
    ds.policy_mut().allow_tab_merge = false;
    begin_tab_drag(&mut ds);
    let mut update = sample(&ds);
    update.local_pos = Some(point(750., 12.));
    assert!(matches!(
        ds.update_drag(&update, &DefaultMetrics).unwrap().target,
        Some(DragTarget::Node {
            zone: DropZone::Top,
            ..
        })
    ));
    ds.policy_mut().allow_tab_merge = true;
    let frame = ds.solve_frame(S, rect(), LTR, &DefaultMetrics).unwrap();
    assert!(!frame.overlay.unwrap().drop_allowed);
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    begin_tab_drag(&mut ds);
    assert!(matches!(
        ds.update_drag(&update, &DefaultMetrics).unwrap().target,
        Some(DragTarget::TabGap { .. })
    ));
}

#[test]
fn outer_root_guide_is_rechecked_when_the_main_bounds_move() {
    struct WideMain;
    impl LayoutMetrics for WideMain {
        fn pane_sizing(&self, item: ItemId) -> PaneSizing {
            if item == A || item == B {
                PaneSizing::builder().min_width(975.).build().unwrap()
            } else {
                PaneSizing::default()
            }
        }
    }
    let mut ds = drawer();
    let mut update = DragUpdate::local(S, point(550., 300.), rect(), LTR, Duration::ZERO);
    let preview = ds.resolve_external_drop(&update, &DefaultMetrics).unwrap();
    let guide = preview
        .overlay
        .guide_clusters
        .iter()
        .find(|cluster| cluster.scope == GuideClusterScope::OuterRoot(MAIN_ROOT))
        .unwrap()
        .buttons
        .iter()
        .find(|button| button.zone == DropZone::Left)
        .unwrap();
    update.local_pos = Some(guide.bounds.center());
    let accepted = ds
        .update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    assert_eq!(accepted.target.unwrap().root, Some(MAIN_ROOT));
    let before = ds.solve_frame(S, rect(), LTR, &DefaultMetrics).unwrap();
    assert!(before.overlay.unwrap().drop_allowed);
    let after = ds.solve_frame(S, rect(), LTR, &WideMain).unwrap();
    assert_ne!(before.main_bounds, after.main_bounds);
    assert!(!after.overlay.unwrap().drop_allowed);
    assert_eq!(ds.clear_external_drag(), None);
}

#[test]
fn an_empty_grid_cell_cannot_follow_a_shifted_column() {
    struct WideColumn;
    impl LayoutMetrics for WideColumn {
        fn pane_sizing(&self, item: ItemId) -> PaneSizing {
            if item == A {
                PaneSizing::builder().min_width(720.).build().unwrap()
            } else {
                PaneSizing::default()
            }
        }
    }
    let grid = DockNode::grid(GridShape::Auto, [A, B, C].map(DockNode::pane)).unwrap();
    let mut ds = Dockspace::from_layout(DockLayout::single(grid), DockPolicy::default()).unwrap();
    let bounds = LogicalRect::new(0., 0., 900., 600.).unwrap();
    let update = DragUpdate::local(S, point(800., 450.), bounds, LTR, Duration::ZERO);
    let frame = ds.solve(S, bounds, LTR, &DefaultMetrics).unwrap();
    let grid_id = *frame.main.unwrap().grid_shapes.keys().next().unwrap();
    let accepted = ds
        .update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    assert_eq!(accepted.target.unwrap().node, Some(grid_id));
    let current = ds.resolve_external_drop(&update, &WideColumn).unwrap();
    assert_ne!(current.overlay.drop_preview, accepted.overlay.drop_preview);
    let moved = ds.solve_frame(S, bounds, LTR, &WideColumn).unwrap();
    assert!(!moved.overlay.unwrap().drop_allowed);
    assert_eq!(ds.clear_external_drag(), None);
}
