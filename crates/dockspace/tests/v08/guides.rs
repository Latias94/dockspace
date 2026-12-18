use super::*;

const FRAME: FloatingId = FloatingId::const_new::<61>();

fn sample(ds: &mut Dockspace, position: LogicalPoint) -> ExternalDragPreview {
    ds.update_external_drag_sample(
        &DragUpdate::local(MAIN_SURFACE, position, work(), LTR, Duration::ZERO),
        &DefaultMetrics,
    )
    .unwrap()
}

fn buttons(overlay: &SolvedOverlay) -> &[DropGuideButton] {
    &overlay
        .guide_clusters
        .iter()
        .find(|c| matches!(c.scope, GuideClusterScope::LocalNode(_)))
        .unwrap()
        .buttons
}

fn covered(bounds: LogicalRect) -> Dockspace {
    workspace(surface().with_floating(FloatingSpec::new(
        FRAME,
        DockRoot::new(root(61), pane(61)),
        bounds,
    )))
}

fn center_button() -> LogicalRect {
    let preview = sample(&mut workspace(surface()), work().center());
    buttons(&preview.overlay)
        .iter()
        .find(|b| b.zone == DropZone::Center)
        .unwrap()
        .bounds
}

#[test]
fn partially_covered_center_blocks_magnetic_and_polar_center_but_preserves_other_arms() {
    let center = center_button();
    let c = center.center();
    let mut ds = covered(rect(center.max().x() - 1.0, c.y() - 100.0, 230.0, 200.0));
    for pos in [c, point(c.x() - 120.0, c.y()), point(c.x() + 330.0, c.y())] {
        let preview = sample(&mut ds, pos);
        assert_eq!(preview.target, None);
        let local = buttons(&preview.overlay);
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].zone, DropZone::Left);
    }
    // Inside the left polar sector but below the rectangular arm.
    let polar = point(c.x() - 27.0, c.y() + 16.0);
    let preview = sample(&mut ds, polar);
    assert!(
        buttons(&preview.overlay)
            .iter()
            .all(|b| !b.bounds.contains(polar))
    );
    assert_eq!(preview.target.unwrap().zone, DropZone::Left);
}

#[test]
fn covered_compass_cannot_reappear_until_cover_is_excluded() {
    let c = center_button().center();
    let mut ds = covered(rect(c.x() - 120.0, c.y() - 100.0, 240.0, 200.0));
    let pos = point(c.x() - 160.0, c.y());
    let preview = sample(&mut ds, pos);
    assert_eq!(buttons(&preview.overlay), []);
    assert!(preview.target.is_none());
    for source in [DragSource::Floating(FRAME), DragSource::Root(root(61))] {
        ds.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
        let update = DragUpdate::local(MAIN_SURFACE, c, work(), LTR, Duration::ZERO);
        let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
        assert!(matches!(
            status.target,
            Some(DragTarget::Node {
                zone: DropZone::Center,
                ..
            })
        ));
        assert_eq!(buttons(&solve(&ds).overlay.unwrap()).len(), 5);
        ds.cancel_drag();
    }
}

#[test]
fn covered_direction_cannot_win_a_partial_hit_or_a_magnetic_edge() {
    let center = center_button();
    let c = center.center();
    let edge = c.x() + 34.0 + center.width() * 0.5;
    let mut ds = covered(rect(edge - 1.0, c.y() - 100.0, 230.0, 200.0));
    for pos in [
        point(c.x() + 34.0, c.y()),
        point(c.x() + 27.0, c.y() + 16.0),
        point(c.x() + 370.0, c.y()),
    ] {
        let preview = sample(&mut ds, pos);
        assert!(
            buttons(&preview.overlay)
                .iter()
                .all(|b| b.zone != DropZone::Right)
        );
        assert_eq!(preview.target, None);
    }
    let mut touching = covered(rect(edge, c.y() - 100.0, 230.0, 200.0));
    let preview = sample(&mut touching, point(c.x() + 34.0, c.y()));
    assert_eq!(preview.target.unwrap().zone, DropZone::Right);
}

#[test]
fn small_panes_keep_magnetic_splits_for_unmounted_arms() {
    let mut ds = workspace(surface());
    let bounds = rect(0.0, 0.0, 45.0, 250.0);
    let update = DragUpdate::local(MAIN_SURFACE, point(2.0, 70.0), bounds, LTR, Duration::ZERO);
    let preview = ds
        .update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    assert!(
        buttons(&preview.overlay)
            .iter()
            .all(|b| b.zone != DropZone::Left)
    );
    let target = preview.target.unwrap();
    assert!(target.node.is_some());
    assert_eq!(target.zone, DropZone::Left);
}

#[test]
fn invalid_slots_clear_prior_dwell_and_prevent_node_and_float_fallbacks() {
    let mut ds = workspace(surface());
    let mut update = local(&ds);
    begin(&mut ds);
    update.tab_slot.as_mut().unwrap().index = 3;
    assert!(
        ds.update_drag(&update, &DefaultMetrics)
            .unwrap()
            .next_timer
            .is_some()
    );
    update.tab_slot.as_mut().unwrap().index = 4;
    let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
    assert_eq!(status.hover_state, DragHoverState::PolicyRejected);
    assert!(status.target.is_none() && status.next_timer.is_none());
    assert_eq!(solve(&ds).overlay.unwrap(), SolvedOverlay::rejected());
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    let preview = ds
        .update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    assert!(preview.target.is_none() && preview.next_timer.is_none());
    assert_eq!(preview.overlay, SolvedOverlay::external_rejected());
}

#[test]
fn closed_and_unknown_tab_slots_reject_floatable_drag_samples() {
    let mut ds =
        workspace(surface().with_edge_dock(drawer(DockSide::Left, 10, 180.0).with_open(false)));
    let closed = ds.item_location(item(10)).unwrap().node;
    assert!(solve(&ds).tabs(closed).is_none());
    begin(&mut ds);
    let mut float = local(&ds);
    float.modifiers.suppress_docking = true;
    assert!(matches!(
        ds.update_drag(&float, &DefaultMetrics).unwrap().target,
        Some(DragTarget::ContainedFloat { .. })
    ));
    ds.cancel_drag();
    for (tabs_node, index) in [
        (closed, 0),
        (closed, usize::MAX),
        (NodeId::const_new::<888>(), 0),
    ] {
        begin(&mut ds);
        let mut update = local(&ds);
        assert!(
            ds.update_drag(&update, &DefaultMetrics)
                .unwrap()
                .next_timer
                .is_some()
        );
        update.modifiers.suppress_docking = index == usize::MAX;
        update.tab_slot = Some(TabDropSlot {
            tabs_node,
            index,
            hovered_tab: None,
            surface: MAIN_SURFACE,
        });
        let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
        assert_eq!(status.hover_state, DragHoverState::PolicyRejected);
        assert!(status.target.is_none() && status.next_timer.is_none());
        assert_eq!(solve(&ds).overlay.unwrap(), SolvedOverlay::rejected());
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    }
}

#[test]
fn covered_empty_surface_keeps_the_exposed_drop_area_without_a_center_button() {
    let mut main = surface();
    main.main = None;
    let c = work().center();
    let mut ds = workspace(main.with_floating(FloatingSpec::new(
        FRAME,
        DockRoot::new(root(61), pane(61)),
        rect(c.x() - 100.0, c.y() - 80.0, 200.0, 160.0),
    )));
    let preview = sample(&mut ds, point(c.x() - 200.0, c.y()));
    let target = preview.target.unwrap();
    assert_eq!((target.node, target.zone), (None, DropZone::Center));
    assert!(preview.overlay.drop_allowed);
    assert_eq!(preview.overlay.drop_preview, Some(solve(&ds).main_bounds));
    assert_eq!(preview.overlay.guide_clusters, [] as [DropGuideCluster; 0]);
    ds.begin_drag(DragSource::Floating(FRAME), LogicalPoint::ZERO, None)
        .unwrap();
    let update = DragUpdate::local(MAIN_SURFACE, c, work(), LTR, Duration::ZERO);
    assert_eq!(
        ds.update_drag(&update, &DefaultMetrics).unwrap().target,
        Some(DragTarget::EmptySurface {
            surface: MAIN_SURFACE
        })
    );
    assert_eq!(
        solve(&ds).overlay.unwrap().guide_clusters[0].buttons[0].zone,
        DropZone::Center
    );
}
