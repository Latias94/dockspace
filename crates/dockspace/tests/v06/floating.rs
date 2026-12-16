use super::*;

const FRAME: FloatingId = FloatingId::const_new::<51>();
const PROPORTIONAL: FloatingRebaseMode = FloatingRebaseMode::Proportional;

fn frame(bounds: LogicalRect) -> FloatingSpec {
    FloatingSpec::new(FRAME, DockRoot::new(root(50), pane(50)), bounds).with_work_rect(work())
}

#[test]
fn zero_net_float_gestures_preserve_bounds_reference_and_version() {
    let small = rect(0.0, 0.0, 200.0, 150.0);
    let origin = small.center();
    for bounds in [
        rect(650.0, 350.0, 270.0, 170.0),
        rect(20.0, 25.0, 60.0, 50.0),
    ] {
        for resize in [false, true] {
            for samples in [vec![], vec![origin], vec![point(65.0, 50.0), origin]] {
                let mut ds = workspace(surface().with_floating(frame(bounds)));
                ds.config_mut().minimum_floating_size = LogicalSize::new(120.0, 90.0).unwrap();
                ds.solve_frame(MAIN_SURFACE, small, LTR, &DefaultMetrics)
                    .unwrap();
                let before = ds.to_layout();
                let version = ds.version();
                ds.drain_events();
                if resize {
                    ds.begin_floating_resize(MAIN_SURFACE, FRAME, ResizeEdge::Right, origin)
                        .unwrap();
                } else {
                    ds.begin_floating_move(MAIN_SURFACE, FRAME, origin).unwrap();
                }
                for pointer in samples {
                    assert!(ds.update_resize(pointer, &DefaultMetrics).unwrap());
                }
                assert!(ds.commit_resize().unwrap());
                assert_eq!(ds.to_layout(), before);
                assert_eq!(ds.version(), version);
                assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
            }
        }
    }
}

#[test]
fn single_edge_resize_ignores_tangential_displacement_on_a_shrunk_surface() {
    let small = rect(0.0, 0.0, 200.0, 150.0);
    let origin = small.center();
    for edge in [
        ResizeEdge::Left,
        ResizeEdge::Right,
        ResizeEdge::Top,
        ResizeEdge::Bottom,
    ] {
        let tangent = if matches!(edge, ResizeEdge::Left | ResizeEdge::Right) {
            point(origin.x(), origin.y() + 1.0)
        } else {
            point(origin.x() + 1.0, origin.y())
        };
        for bounds in [
            rect(650.0, 350.0, 270.0, 170.0),
            rect(20.0, 25.0, 60.0, 50.0),
        ] {
            for excursion in [false, true] {
                let mut ds = workspace(surface().with_floating(frame(bounds)));
                ds.config_mut().minimum_floating_size = LogicalSize::new(120.0, 90.0).unwrap();
                let displayed = ds
                    .solve_frame(MAIN_SURFACE, small, LTR, &DefaultMetrics)
                    .unwrap();
                let before = ds.to_layout();
                let version = ds.version();
                ds.drain_events();
                ds.begin_floating_resize(MAIN_SURFACE, FRAME, edge, origin)
                    .unwrap();
                if excursion {
                    ds.update_resize(point(75.0, 50.0), &DefaultMetrics)
                        .unwrap();
                }
                ds.update_resize(tangent, &DefaultMetrics).unwrap();
                assert_eq!(
                    ds.solve(MAIN_SURFACE, small, LTR, &DefaultMetrics).unwrap(),
                    displayed
                );
                assert!(ds.commit_resize().unwrap());
                assert_eq!(ds.to_layout(), before);
                assert_eq!(ds.version(), version);
                assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
            }
        }
    }
}

#[test]
fn rebase_uses_padded_slack_preserves_size_and_legal_off_edge_ratios() {
    let original = rect(18.0, 174.0, 160.0, 100.0);
    let mut ds = workspace(surface().with_floating(frame(original)));
    ds.config_mut().surface_padding = EdgeInsets::uniform(10.0);
    let mode = FloatingRebaseMode::Proportional;
    assert_eq!(
        ds.rebase_floating_bounds(MAIN_SURFACE, work(), work(), mode)
            .unwrap(),
        0
    );
    assert_eq!(ds.floating_bounds(MAIN_SURFACE, FRAME), Some(original));
    let target = rect(100.0, 100.0, 570.0, 380.0);
    let mut layout = ds.to_layout();
    layout
        .rebase_floating_bounds(MAIN_SURFACE, work(), target, mode, ds.config())
        .unwrap();
    assert_eq!(
        ds.rebase_floating_bounds(MAIN_SURFACE, work(), target, mode)
            .unwrap(),
        1
    );
    assert_eq!(
        ds.floating_bounds(MAIN_SURFACE, FRAME),
        Some(rect(90.0, 160.0, 160.0, 100.0))
    );
    assert_eq!(ds.to_layout(), layout);
    let narrow = rect(200.0, 300.0, 170.0, 380.0);
    ds.rebase_floating_bounds(MAIN_SURFACE, target, narrow, mode)
        .unwrap();
    assert_eq!(
        ds.floating_bounds(MAIN_SURFACE, FRAME),
        Some(rect(190.0, 360.0, 160.0, 100.0))
    );
    let mut outside = workspace(surface().with_floating(frame(rect(-32.0, 174.0, 160.0, 100.0))));
    outside.config_mut().surface_padding = EdgeInsets::uniform(10.0);
    outside
        .rebase_floating_bounds(MAIN_SURFACE, work(), work(), mode)
        .unwrap();
    assert_eq!(
        outside.floating_bounds(MAIN_SURFACE, FRAME),
        Some(rect(10.0, 174.0, 160.0, 100.0))
    );
}

#[test]
fn rebase_validates_before_cancelling_live_resize_and_preserves_close_plans() {
    let original = rect(100.0, 150.0, 300.0, 200.0);
    let mut ds = workspace(surface().with_floating(frame(original)));
    ds.policy_mut().close = ClosePolicy::Confirm;
    ds.request_close(CloseScope::Item(item(1))).unwrap();
    let pending = ds.pending_close_plans();
    assert_eq!(pending.len(), 1);
    ds.begin_floating_resize(MAIN_SURFACE, FRAME, ResizeEdge::Right, work().center())
        .unwrap();
    ds.update_resize(point(600.0, 200.0), &DefaultMetrics)
        .unwrap();
    let previous = ds.to_layout();
    let version = ds.version();
    ds.drain_events();
    ds.config_mut().surface_padding.left = -1.0;
    let target = work().translate(80.0, 50.0).unwrap();
    assert!(
        ds.rebase_floating_bounds(MAIN_SURFACE, work(), target, PROPORTIONAL)
            .is_err()
    );
    assert_eq!(ds.to_layout(), previous);
    assert_eq!(ds.version(), version);
    assert!(ds.has_active_gesture() && ds.drain_events().is_empty());
    ds.config_mut().surface_padding = EdgeInsets::ZERO;
    ds.rebase_floating_bounds(
        MAIN_SURFACE,
        work(),
        target,
        FloatingRebaseMode::PreserveOriginOffset,
    )
    .unwrap();
    assert_eq!(
        ds.floating_bounds(MAIN_SURFACE, FRAME),
        Some(original.translate(80.0, 50.0).unwrap())
    );
    assert!(!ds.has_active_gesture());
    assert_eq!(ds.pending_close_plans(), pending);
    assert_eq!(ds.version(), version + 1);
    assert!(matches!(
        ds.drain_events().as_slice(),
        [
            DockEvent::FloatingUpdated {
                floating: FRAME,
                ..
            },
            DockEvent::LayoutChanged { .. }
        ]
    ));
}

#[test]
fn cancelled_move_and_reset_do_not_author_a_new_work_reference() {
    let mut ds = workspace(surface().with_floating(frame(rect(650.0, 350.0, 270.0, 170.0))));
    let original = ds.to_layout();
    let small = rect(0.0, 0.0, 200.0, 150.0);
    ds.solve_frame(MAIN_SURFACE, small, LTR, &DefaultMetrics)
        .unwrap();
    ds.begin_floating_move(MAIN_SURFACE, FRAME, small.center())
        .unwrap();
    ds.update_resize(point(60.0, 70.0), &DefaultMetrics)
        .unwrap();
    assert_eq!(ds.to_layout(), original);
    ds.cancel_resize();
    assert_eq!(ds.to_layout(), original);
    ds.reset_layout(original).unwrap();
    let bounds = rect(650.0, 350.0, 270.0, 170.0);
    let added = ds
        .add_floating_item(item(55), MAIN_SURFACE, bounds, None)
        .unwrap();
    assert_eq!(ds.floating_bounds(MAIN_SURFACE, added), Some(bounds));
    assert_eq!(ds.to_layout().surfaces[0].floating[1].work_rect, None);
}

#[test]
fn return_to_surviving_tabs_reopens_allowed_drawer_and_falls_back_safely() {
    for variant in 0..4 {
        let mut dock = island(DockSide::Right, 10, 200.0);
        dock.root.node = DockNode::tabs([item(10), item(11), item(12)]);
        let mut ds = workspace(surface().with_edge_dock(dock));
        let source = tab(&ds, 11);
        let floating = ds
            .float_source(source, MAIN_SURFACE, rect(100.0, 100.0, 240.0, 160.0), None)
            .unwrap();
        ds.set_edge_dock_open(MAIN_SURFACE, DockSide::Right, false)
            .unwrap();
        match variant {
            1 => ds.policy_mut().allow_edge_dock_toggle = false,
            2 => {
                for id in [10, 12] {
                    ds.policy_mut().item_rules.insert(
                        item(id),
                        ItemPolicyRule::default().with_allow_center_drop(false),
                    );
                }
            }
            3 => {
                ds.set_edge_dock(MAIN_SURFACE, island(DockSide::Right, 20, 160.0))
                    .unwrap();
            }
            _ => {}
        }
        ds.dock_floating_back(MAIN_SURFACE, floating, None).unwrap();
        let location = ds.item_location(item(11)).unwrap();
        if variant == 0 {
            assert_eq!((location.root, location.tab_index), (root(10), Some(1)));
            assert!(ds.is_edge_dock_open(MAIN_SURFACE, DockSide::Right));
        } else {
            assert_eq!(location.root, MAIN_ROOT);
        }
    }
}

#[test]
fn recovery_preserves_free_island_primary_constraints_and_frame_reference() {
    let first = surface().with_edge_dock(island(DockSide::Left, 10, 200.0).with_open(false));
    let failed = SurfaceId::const_new::<80>();
    let second = DockSurface::new(failed, DockRoot::new(root(80), pane(80)))
        .with_edge_dock(drawer(DockSide::Left, 20, 100.0))
        .with_edge_dock(island(DockSide::Bottom, 21, 200.0))
        .with_floating(frame(rect(120.0, 120.0, 260.0, 200.0)));
    let mut ds =
        Dockspace::from_layout(DockLayout::new([first, second]).unwrap(), DockPolicy::new())
            .unwrap();
    ds.recover_surface_to_primary(failed).unwrap();
    assert_eq!(ds.surfaces(), [MAIN_SURFACE]);
    assert!(ds.is_edge_dock_open(MAIN_SURFACE, DockSide::Left));
    assert_eq!(ds.edge_dock_size(MAIN_SURFACE, DockSide::Left), Some(200.0));
    for side in [DockSide::Left, DockSide::Bottom] {
        assert_eq!(
            ds.edge_dock_mode(MAIN_SURFACE, side),
            Some(EdgeDockMode::Island)
        );
    }
    assert_eq!(ds.item_location(item(20)).unwrap().root, root(10));
    assert_eq!(
        ds.to_layout().surfaces[0].floating[0].work_rect,
        Some(work())
    );
    assert_eq!(ds.contained_floatings(MAIN_SURFACE), [FRAME]);
}

#[cfg(feature = "serde")]
#[test]
fn mixed_references_survive_shrink_save_restore_and_atomic_rebased_load() {
    use std::collections::BTreeMap;
    let mut ds = workspace(surface().with_edge_dock(island(DockSide::Left, 10, 200.0)));
    ds.solve_frame(MAIN_SURFACE, work(), LTR, &DefaultMetrics)
        .unwrap();
    let original = rect(700.0, 400.0, 260.0, 160.0);
    let first = ds
        .add_floating_item(item(11), MAIN_SURFACE, original, None)
        .unwrap();
    let second = ds
        .add_floating_item(item(12), MAIN_SURFACE, original, None)
        .unwrap();
    let mut keys = ItemKeyMap::new();
    for id in ds.all_items() {
        keys.bind(id, format!("key-{}", id.get())).unwrap();
    }
    let small = rect(0.0, 0.0, 440.0, 320.0);
    let shrunk = ds
        .solve_frame(MAIN_SURFACE, small, LTR, &DefaultMetrics)
        .unwrap();
    assert_ne!(shrunk.contained[0].outer_bounds, original);
    let shared = ds.save_document(&keys, None).unwrap();
    assert_eq!(shared.surfaces[0].work_rect, Some(work()));
    assert!(
        shared.surfaces[0]
            .floating
            .iter()
            .all(|saved| saved.work_rect.is_none() && saved.bounds == original)
    );
    ds.set_floating_bounds(MAIN_SURFACE, second, rect(90.0, 80.0, 260.0, 160.0))
        .unwrap();
    let mixed = ds.save_document(&keys, None).unwrap();
    assert_eq!(mixed.surfaces[0].work_rect, None);
    assert_eq!(mixed.surfaces[0].floating[0].work_rect, Some(work()));
    assert_eq!(mixed.surfaces[0].floating[1].work_rect, Some(small));
    let json = serde_json::to_string(&mixed).unwrap();
    assert!(json.contains("\"mode\":\"island\""));
    assert!(json.contains("\"work_rect\":["));
    let mut restored = workspace(surface());
    restored
        .load_document(serde_json::from_str(&json).unwrap(), &mut keys, |_| true)
        .unwrap();
    assert_eq!(restored.save_document(&keys, None).unwrap(), mixed);
    let previous = restored.to_layout();
    let mut fresh = ItemKeyMap::new();
    let invalid = BTreeMap::from([(SurfaceId::const_new::<99>(), work())]);
    assert!(
        restored
            .load_document_rebased(mixed.clone(), &mut fresh, &invalid, PROPORTIONAL, |_| true)
            .is_err()
    );
    assert_eq!(fresh, ItemKeyMap::new());
    assert_eq!(restored.to_layout(), previous);
    let targets = BTreeMap::from([(MAIN_SURFACE, work())]);
    restored
        .load_document_rebased(mixed.clone(), &mut keys, &targets, PROPORTIONAL, |_| true)
        .unwrap();
    assert_eq!(
        restored.floating_bounds(MAIN_SURFACE, first),
        Some(original)
    );
    assert_eq!(
        restored.floating_bounds(MAIN_SURFACE, second),
        Some(rect(398.0, 304.0, 260.0, 160.0))
    );
    let mut projected = mixed;
    projected
        .rebase_floating_bounds(MAIN_SURFACE, small, work(), PROPORTIONAL, ds.config())
        .unwrap();
    assert_eq!(restored.save_document(&keys, None).unwrap(), projected);
    assert_eq!(
        serde_json::from_str::<LayoutConfig>("{}").unwrap(),
        LayoutConfig::docked()
    );
    assert_eq!(
        serde_json::from_str::<EdgeInsets>(r#"{"left":5}"#).unwrap(),
        EdgeInsets::new(5.0, 0.0, 0.0, 0.0)
    );
}
