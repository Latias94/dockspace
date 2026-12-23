//! Regression tests covering core engine audit counterexamples and rich desktop shell requirements.

use std::num::NonZeroUsize;
use std::time::Duration;

use dockspace::*;

fn item(n: u64) -> ItemId {
    ItemId::try_from(n).unwrap()
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> LogicalRect {
    LogicalRect::new(x, y, w, h).expect("valid rect")
}

fn pt(x: f64, y: f64) -> LogicalPoint {
    LogicalPoint::new(x, y).expect("valid point")
}

#[derive(Default)]
struct CustomMetrics {
    sizings: std::collections::BTreeMap<ItemId, PaneSizing>,
    item_header_heights: std::collections::BTreeMap<ItemId, f64>,
}

impl LayoutMetrics for CustomMetrics {
    fn pane_sizing(&self, id: ItemId) -> PaneSizing {
        self.sizings.get(&id).copied().unwrap_or_default()
    }

    fn chrome_insets(&self, query: ContainerChromeQuery, config: &LayoutConfig) -> ChromeInsets {
        if let Some(active) = query.active_item
            && let Some(&h) = self.item_header_heights.get(&active)
        {
            return ChromeInsets::header(h);
        }
        match query.kind {
            ContainerChromeKind::TabsWithBar => config.tabs_chrome,
            ContainerChromeKind::Pane | ContainerChromeKind::TabsWithoutBar => ChromeInsets::ZERO,
        }
    }
}

#[test]
fn item_added_to_empty_surface_can_be_confirmed_closed() {
    let mut layout = DockLayout::single(DockNode::pane(item(1)));
    layout.surfaces[0].main = None;
    let mut ds =
        Dockspace::from_layout(layout, DockPolicy::new().with_close(ClosePolicy::Confirm)).unwrap();
    let tabs = ds.add_item_to_empty_surface(item(1), MAIN_SURFACE).unwrap();
    let CloseOutcome::Pending(plan) = ds.request_close(CloseScope::Item(item(1))).unwrap() else {
        panic!("expected confirmation");
    };
    let CloseOutcome::Pending(root_plan) = ds.request_close(CloseScope::Node(tabs)).unwrap() else {
        panic!("expected confirmation for the enclosing tabs");
    };
    let token = plan.pending_items[0].token;
    assert_eq!(
        ds.resolve_close(token, CloseDecision::Approve),
        CloseResolution::Completed {
            request_id: plan.request_id,
            closed_items: vec![item(1)],
            closed_surface: None,
        }
    );
    ds.add_item(item(1), tabs, DropZone::Center, None).unwrap();
    assert_eq!(
        ds.resolve_close(root_plan.pending_items[0].token, CloseDecision::Approve),
        CloseResolution::Stale
    );
    assert!(ds.is_item_open(item(1)));
}

#[test]
fn structural_edit_uses_pre_resize_weights() {
    let bounds = rect(0.0, 0.0, 900.0, 600.0);
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::pane(item(1)), DockNode::pane(item(2))],
        )
        .unwrap(),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let mut expected = ds.clone();
    let target = ds.item_location(item(2)).unwrap().node;
    expected
        .add_item(item(3), target, DropZone::Center, None)
        .unwrap();
    let initial = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let splitter = initial.all_splitters().next().unwrap();
    let start = splitter.draw_bounds.center();
    ds.begin_splitter_resize(
        MAIN_SURFACE,
        splitter.id,
        start,
        bounds,
        LayoutDirection::Ltr,
        &DefaultMetrics,
    )
    .unwrap();
    assert!(
        ds.update_resize(pt(start.x() + 100.0, start.y()), &DefaultMetrics)
            .unwrap()
    );
    ds.add_item(item(3), target, DropZone::Center, None)
        .unwrap();
    assert_eq!(ds.to_layout(), expected.to_layout());
    assert!(!ds.is_resizing());
}

// [Audit A P0] Approving a stale `CloseScope::Surface` plan after a `Disabled` item was added
// must invalidate the plan and MUST NOT delete the new item or retire the surface.
#[test]
fn p0_surface_close_plan_invalidates_when_new_disabled_item_enters_surface() {
    let mut policy = DockPolicy::new();
    policy.item_rules.insert(
        item(1),
        ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
    );
    policy.item_rules.insert(
        item(3),
        ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
    );

    let layout = DockLayout::single(DockNode::tabs([item(1), item(2)]));
    let mut ds = Dockspace::from_layout(layout, policy).expect("valid");
    let loc1 = ds.item_location(item(1)).expect("loc1");
    let pop = ds
        .pop_out(
            DragSource::Tab {
                tabs: loc1.node,
                key: TabKey::Item(item(1)),
            },
            None,
            Some("Pop".into()),
        )
        .expect("pop");
    let _ = ds.drain_events();
    let _ = ds.drain_effects();

    // Request closing pop-out surface `pop` (only contains Confirm item 1).
    let outcome = ds.request_close(CloseScope::Surface(pop)).expect("req");
    let CloseOutcome::Pending(plan) = outcome else {
        panic!("expected Pending close plan");
    };
    assert_eq!(plan.pending_items.len(), 1);
    let token = plan.pending_items[0].token;

    // While confirmation dialog is open, add Disabled item 3 into `pop`!
    let pop_node = ds.item_location(item(1)).expect("loc1 in pop").node;
    ds.add_item(item(3), pop_node, DropZone::Center, None)
        .expect("add item 3");

    // Approving the old token must return Stale and leave BOTH items and `pop` completely intact!
    let res = ds.resolve_close(token, CloseDecision::Approve);
    assert_eq!(res, CloseResolution::Stale);
    assert!(ds.item_location(item(1)).is_some());
    assert!(ds.item_location(item(3)).is_some());
    assert!(ds.surfaces().contains(&pop));
    assert!(ds.all_items().contains(&item(3)));
}

// Closing a drop target cancels its drag. Later dock-back into the retired node must fail atomically.
#[test]
fn closing_a_drop_target_cancels_drag_and_rejects_later_dock_back() {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::tabs([item(1), item(2)]),
                DockNode::tabs([item(3)]),
            ],
        )
        .expect("split"),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).expect("valid");
    let loc1 = ds.item_location(item(1)).expect("loc1");
    let loc3 = ds.item_location(item(3)).expect("loc3");

    // Start dragging item 1 to right pane [item 3] header, then close item 3 before commit!
    let bounds = rect(0.0, 0.0, 1000.0, 600.0);
    ds.begin_drag(
        DragSource::Tab {
            tabs: loc1.node,
            key: TabKey::Item(item(1)),
        },
        pt(10.0, 10.0),
        None,
    )
    .expect("begin drag");
    let _ = ds
        .update_drag(
            &DragUpdate {
                over_own_chrome: false,
                surface: Some(MAIN_SURFACE),
                local_pos: Some(pt(750.0, 300.0)),
                surface_bounds: Some(bounds),
                direction: LayoutDirection::Ltr,
                tab_slot: None,
                modifiers: DragModifiers::default(),
                now: Duration::ZERO,
                #[cfg(feature = "multiview")]
                desktop: None,
            },
            &DefaultMetrics,
        )
        .expect("update");
    assert_eq!(
        ds.request_close(CloseScope::Item(item(3)))
            .expect("close 3"),
        CloseOutcome::Closed {
            items: vec![item(3)]
        }
    );

    let before_layout = ds.to_layout();
    let before_ver = ds.version();
    let _ = ds.drain_events();
    assert!(!ds.is_dragging());
    assert_eq!(ds.commit_drag(), Ok(DragCommitOutcome::NoOp));
    assert_eq!(ds.to_layout(), before_layout);
    assert_eq!(ds.version(), before_ver);
    assert!(ds.item_location(item(1)).is_some());
    assert_eq!(ds.drain_events(), Vec::new());

    // Also verify `dock_back` to a retired NodeId leaves pop-out completely untouched.
    let loc2 = ds.item_location(item(2)).expect("loc2");
    let pop = ds
        .pop_out(
            DragSource::Tab {
                tabs: loc2.node,
                key: TabKey::Item(item(2)),
            },
            None,
            None,
        )
        .expect("pop");
    let before_pop_layout = ds.to_layout();
    let before_pop_ver = ds.version();
    assert!(
        ds.dock_back(pop, loc3.node, DropZone::Right).is_err(),
        "dock_back to retired node must error"
    );
    assert_eq!(ds.to_layout(), before_pop_layout);
    assert_eq!(ds.version(), before_pop_ver);
    assert_eq!(ds.item_location(item(2)).expect("loc2").surface, pop);
}

// [Audit A P1-2 & P1-6] Edge dock validation: rejects MAIN_ROOT collision, duplicate sides, invalid min>max,
// retires replaced root, and advances `next_id`.
#[test]
fn p1_edge_dock_validation_uniqueness_and_replacement_hygiene() {
    let layout = DockLayout::single(DockNode::tabs([item(1)]));
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).expect("valid");

    // Attempt to overwrite MAIN_ROOT via set_edge_dock -> rejected!
    let bad_root_spec = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(MAIN_ROOT, DockNode::pane(item(2))),
        220.0,
    );
    assert!(matches!(
        ds.set_edge_dock(MAIN_SURFACE, bad_root_spec),
        Err(DockError::DuplicateRoot(MAIN_ROOT))
    ));
    assert!(ds.item_location(item(1)).is_some());

    // Attempt invalid limits (min > max) -> rejected!
    let bad_limits = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<10>(), DockNode::pane(item(2))),
        200.0,
    )
    .with_limits(140.0, Some(100.0));
    assert!(ds.set_edge_dock(MAIN_SURFACE, bad_limits).is_err());

    // Duplicate DockSide in declarative layout -> rejected!
    let dup_side_surf = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::pane(item(1))),
    )
    .with_edge_dock(EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<10>(), DockNode::pane(item(2))),
        200.0,
    ))
    .with_edge_dock(EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<11>(), DockNode::pane(item(3))),
        200.0,
    ));
    assert!(
        Dockspace::from_layout(
            DockLayout::new([dup_side_surf]).expect("l"),
            DockPolicy::new()
        )
        .is_err()
    );

    // Replace Left edge dock with a new RootId -> old root & item retired cleanly, explicit RootId reserved!
    ds.set_edge_dock(
        MAIN_SURFACE,
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(RootId::const_new::<50>(), DockNode::pane(item(2))),
            220.0,
        ),
    )
    .expect("install 50");
    ds.set_edge_dock(
        MAIN_SURFACE,
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(RootId::const_new::<51>(), DockNode::pane(item(3))),
            220.0,
        ),
    )
    .expect("replace with 51");
    assert!(ds.item_location(item(2)).is_none());
    assert!(ds.item_location(item(3)).is_some());
    // Subsequent floating root must never collide with RootId(51).
    let fl = ds
        .add_floating_item(item(4), MAIN_SURFACE, rect(20.0, 20.0, 260.0, 180.0), None)
        .expect("float");
    assert_ne!(
        ds.item_location(item(4)).expect("loc4").root,
        RootId::const_new::<51>()
    );
    assert!(fl.get() > 51);
}

// [Audit A P1-3] Stale CloseToken cannot close a re-opened item or an item moved out of scope.
#[test]
fn p1_stale_close_token_cannot_close_reopened_or_moved_item() {
    let mut policy = DockPolicy::new();
    policy.close = ClosePolicy::Confirm;
    let layout = DockLayout::single(DockNode::tabs([item(1), item(2)]));
    let mut ds = Dockspace::from_layout(layout, policy).expect("valid");

    let CloseOutcome::Pending(plan1) = ds.request_close(CloseScope::Item(item(1))).expect("p1")
    else {
        panic!("expected pending");
    };
    let CloseOutcome::Pending(plan2) = ds.request_close(CloseScope::Item(item(1))).expect("p2")
    else {
        panic!("expected pending");
    };

    // Approve plan1 -> item 1 closed.
    assert!(matches!(
        ds.resolve_close(plan1.pending_items[0].token, CloseDecision::Approve),
        CloseResolution::Completed { .. }
    ));
    assert!(ds.item_location(item(1)).is_none());

    // Re-open item 1 with the SAME ItemId.
    let node2 = ds.item_location(item(2)).expect("loc2").node;
    ds.add_item(item(1), node2, DropZone::Center, None)
        .expect("reopen 1");

    // Approving old token from plan2 MUST return Stale and leave re-opened item 1 alive!
    assert_eq!(
        ds.resolve_close(plan2.pending_items[0].token, CloseDecision::Approve),
        CloseResolution::Stale
    );
    assert!(ds.item_location(item(1)).is_some());

    // Request close for Node scope, move item 1 out to a pop-out, then approve -> Stale!
    let tabs_node = ds.item_location(item(1)).expect("loc1").node;
    let CloseOutcome::Pending(node_plan) =
        ds.request_close(CloseScope::Node(tabs_node)).expect("np")
    else {
        panic!("expected pending");
    };
    let _pop = ds
        .pop_out(
            DragSource::Tab {
                tabs: tabs_node,
                key: TabKey::Item(item(1)),
            },
            None,
            None,
        )
        .expect("pop 1");
    let tok1 = node_plan
        .pending_items
        .iter()
        .find(|p| p.item == item(1))
        .expect("tok1")
        .token;
    assert_eq!(
        ds.resolve_close(tok1, CloseDecision::Approve),
        CloseResolution::Stale
    );
    assert!(ds.item_location(item(1)).is_some());
}

// [Audit A P1-4] `reset_layout` preserves monotonic NodeId allocation so stale NodeIds never hit new layouts.
#[test]
fn p1_reset_layout_does_not_reuse_node_ids() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::pane(item(1))),
        DockPolicy::new(),
    )
    .expect("valid");
    let old_node = ds.item_location(item(1)).expect("loc1").node;
    ds.reset_layout(DockLayout::single(DockNode::pane(item(2))))
        .expect("reset");
    let new_node = ds.item_location(item(2)).expect("loc2").node;
    assert_ne!(old_node, new_node);
    assert!(matches!(
        ds.request_close(CloseScope::Node(old_node)),
        Err(DockError::UnknownNode(id)) if id == old_node
    ));
    assert!(ds.item_location(item(2)).is_some());
}

// [Audit A P1-5] Multi-surface layouts with custom non-ascending IDs `[10, 2]` preserve primary surface across round-trips.
#[test]
fn p1_custom_non_ascending_surface_ids_preserve_primary_surface_across_round_trips() {
    let s10 = DockSurface::new(
        SurfaceId::const_new::<10>(),
        DockRoot::new(RootId::const_new::<100>(), DockNode::pane(item(1))),
    );
    let s2 = DockSurface::new(
        SurfaceId::const_new::<2>(),
        DockRoot::new(RootId::const_new::<200>(), DockNode::pane(item(2))),
    );
    let ds1 = Dockspace::from_layout(DockLayout::new([s10, s2]).expect("l"), DockPolicy::new())
        .expect("valid");
    assert_eq!(ds1.primary_surface(), SurfaceId::const_new::<10>());
    assert_eq!(
        ds1.surface_kind(SurfaceId::const_new::<10>()),
        Some(SurfaceKind::Main)
    );
    assert_eq!(
        ds1.surface_kind(SurfaceId::const_new::<2>()),
        Some(SurfaceKind::PopOut)
    );

    let exported1 = ds1.to_layout();
    assert_eq!(exported1.surfaces[0].id, SurfaceId::const_new::<10>());
    let ds2 = Dockspace::from_layout(exported1, DockPolicy::new()).expect("rt1");
    assert_eq!(ds2.primary_surface(), SurfaceId::const_new::<10>());
    assert_eq!(
        ds2.surface_kind(SurfaceId::const_new::<10>()),
        Some(SurfaceKind::Main)
    );
    assert_eq!(
        ds2.surface_kind(SurfaceId::const_new::<2>()),
        Some(SurfaceKind::PopOut)
    );

    // Even if second surface happens to use `MAIN_SURFACE`, only the first surface is `Main`.
    let s20 = DockSurface::new(
        SurfaceId::const_new::<20>(),
        DockRoot::new(RootId::const_new::<201>(), DockNode::pane(item(3))),
    );
    let s1 = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(RootId::const_new::<202>(), DockNode::pane(item(4))),
    );
    let ds3 = Dockspace::from_layout(DockLayout::new([s20, s1]).expect("l3"), DockPolicy::new())
        .expect("valid3");
    assert_eq!(ds3.primary_surface(), SurfaceId::const_new::<20>());
    assert_eq!(
        ds3.surface_kind(SurfaceId::const_new::<20>()),
        Some(SurfaceKind::Main)
    );
    assert_eq!(ds3.surface_kind(MAIN_SURFACE), Some(SurfaceKind::PopOut));
}

// [Audit A P1-7 & P1-8 & P1-9 & P1-10 & P1-11 & P2-14] Solver precision:
// direction-aware track redistribution, single fixed leaf width, Grid envelope maxima independent of row order,
// Fixed Grid capacity rejection, nested Auto Grid single-shape solve, EdgeDock Clip isolation, f64::MAX Compress.
#[test]
fn p1_solver_constraints_envelope_auto_grid_and_clip_isolation() {
    // 1. Direction-aware track redistribution: available=600, A min=350 max=None, B max=100 -> 500/100 (zero lost space!).
    let cfg = LayoutConfig {
        splitter_thickness: 0.0,
        minimum_pane_size: LogicalSize::new(10.0, 10.0).expect("s"),
        ..LayoutConfig::default()
    };
    let mut m = CustomMetrics::default();
    m.sizings.insert(
        item(1),
        PaneSizing::builder().min_width(350.0).build().expect("s"),
    );
    m.sizings.insert(
        item(2),
        PaneSizing::builder().max_width(100.0).build().expect("s"),
    );
    let ds = Dockspace::from_layout_with_config(
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::pane(item(1)), DockNode::pane(item(2))],
            )
            .expect("s"),
        ),
        DockPolicy::new(),
        cfg.clone(),
    )
    .expect("valid");
    let solved = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 600.0, 400.0),
            LayoutDirection::Ltr,
            &m,
        )
        .expect("solve");
    let panes = &solved.main.as_ref().expect("main").panes;
    assert!((panes[0].layout_bounds.width() - 500.0).abs() < 1e-4);
    assert!((panes[1].layout_bounds.width() - 100.0).abs() < 1e-4);

    // 2. Single fixed-width leaf (200px) inside 600px root honors max_width == 200 (ADR-0007).
    let mut m_fixed = CustomMetrics::default();
    m_fixed.sizings.insert(
        item(1),
        PaneSizing::builder().fixed_width(200.0).build().expect("s"),
    );
    let ds_fixed = Dockspace::from_layout_with_config(
        DockLayout::single(DockNode::pane(item(1))),
        DockPolicy::new(),
        cfg.clone(),
    )
    .expect("valid");
    let sf = ds_fixed
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 600.0, 400.0),
            LayoutDirection::Ltr,
            &m_fixed,
        )
        .expect("solve");
    assert!((sf.main.as_ref().expect("m").panes[0].layout_bounds.width() - 200.0).abs() < 1e-4);

    // 3. Grid shared column envelope: top cell fixed 120, bottom cell min 300 unbounded -> row order invariant!
    let mut m_grid = CustomMetrics::default();
    m_grid.sizings.insert(
        item(1),
        PaneSizing::builder().fixed_width(120.0).build().expect("s"),
    );
    m_grid.sizings.insert(
        item(2),
        PaneSizing::builder().min_width(300.0).build().expect("s"),
    );
    let shape_2x1 = GridShape::Fixed {
        rows: NonZeroUsize::new(2).expect("2"),
        columns: NonZeroUsize::new(1).expect("1"),
    };
    let g_ab = Dockspace::from_layout_with_config(
        DockLayout::single(
            DockNode::grid(
                shape_2x1,
                [DockNode::pane(item(1)), DockNode::pane(item(2))],
            )
            .expect("g"),
        ),
        DockPolicy::new(),
        cfg.clone(),
    )
    .expect("ab");
    let g_ba = Dockspace::from_layout_with_config(
        DockLayout::single(
            DockNode::grid(
                shape_2x1,
                [DockNode::pane(item(2)), DockNode::pane(item(1))],
            )
            .expect("g"),
        ),
        DockPolicy::new(),
        cfg.clone(),
    )
    .expect("ba");
    let sab = g_ab
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 600.0, 400.0),
            LayoutDirection::Ltr,
            &m_grid,
        )
        .expect("s");
    let sba = g_ba
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 600.0, 400.0),
            LayoutDirection::Ltr,
            &m_grid,
        )
        .expect("s");
    let p2_ab = sab.all_panes().find(|p| p.item == item(2)).expect("p2");
    let p2_ba = sba.all_panes().find(|p| p.item == item(2)).expect("p2");
    assert!(p2_ab.layout_bounds.width() >= 300.0 - 1e-4);
    assert!((p2_ab.layout_bounds.width() - p2_ba.layout_bounds.width()).abs() < 1e-4);

    // 4. Fixed 1x1 Grid with 2 children MUST be rejected.
    let shape_1x1 = GridShape::Fixed {
        rows: NonZeroUsize::new(1).expect("1"),
        columns: NonZeroUsize::new(1).expect("1"),
    };
    assert!(
        DockNode::grid(
            shape_1x1,
            [DockNode::pane(item(1)), DockNode::pane(item(2))]
        )
        .is_err()
    );

    // 5. Nested Auto Grid precomputes shape once per solve (800x200 split: left 4-pane Auto Grid, right fixed 500).
    let cfg_auto = LayoutConfig {
        splitter_thickness: 0.0,
        ..LayoutConfig::default()
    };
    let mut m_auto = CustomMetrics::default();
    m_auto.sizings.insert(
        item(5),
        PaneSizing::builder().fixed_width(500.0).build().expect("s"),
    );
    let auto_grid = DockNode::grid(
        GridShape::Auto,
        [
            DockNode::pane(item(1)),
            DockNode::pane(item(2)),
            DockNode::pane(item(3)),
            DockNode::pane(item(4)),
        ],
    )
    .expect("ag");
    let ds_auto = Dockspace::from_layout_with_config(
        DockLayout::single(
            DockNode::equal_split(Axis::Horizontal, [auto_grid, DockNode::pane(item(5))])
                .expect("sp"),
        ),
        DockPolicy::new(),
        cfg_auto,
    )
    .expect("valid");
    let s_auto = ds_auto
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 800.0, 200.0),
            LayoutDirection::Ltr,
            &m_auto,
        )
        .expect("solve");
    let right_p = s_auto.all_panes().find(|p| p.item == item(5)).expect("p5");
    assert!((right_p.clip_bounds.width() - 500.0).abs() < 1e-4);
    assert!(!s_auto.overflowed);

    // 6. EdgeDock Clip overflow never bleeds into main area, and overflowed splitters report operable=false.
    let cfg_clip = LayoutConfig {
        splitter_thickness: 0.0,
        ..LayoutConfig::default()
    };
    let edge_root = DockRoot::new(
        RootId::const_new::<2>(),
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::pane(item(2)), DockNode::pane(item(3))],
        )
        .expect("s"),
    );
    let surf = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::pane(item(1))),
    )
    .with_edge_dock(EdgeDockSpec::new(DockSide::Left, edge_root, 100.0).with_limits(80.0, None));
    let ds_clip = Dockspace::from_layout_with_config(
        DockLayout::new([surf]).expect("l"),
        DockPolicy::new(),
        cfg_clip,
    )
    .expect("valid");
    let s_clip = ds_clip
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 600.0, 400.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .expect("solve");
    let dock = &s_clip.edge_docks[0];
    for p in &dock.tree.as_ref().expect("dt").panes {
        assert!(
            p.clip_bounds.max().x() <= dock.bounds.max().x() + 1e-4,
            "drawer pane clipped outside drawer into main area: {:?}",
            p.clip_bounds
        );
    }
    assert!(
        dock.tree
            .as_ref()
            .expect("dt")
            .splitters
            .iter()
            .all(|sp| !sp.operable)
    );

    // 7. Overflow-safe Compress scaling when two panes declare min_width = f64::MAX.
    let cfg_comp = LayoutConfig {
        splitter_thickness: 0.0,
        overflow_policy: PaneOverflowPolicy::Compress,
        ..LayoutConfig::default()
    };
    let mut m_huge = CustomMetrics::default();
    m_huge.sizings.insert(
        item(1),
        PaneSizing::builder()
            .min_width(f64::MAX)
            .build()
            .expect("s"),
    );
    m_huge.sizings.insert(
        item(2),
        PaneSizing::builder()
            .min_width(f64::MAX)
            .build()
            .expect("s"),
    );
    let ds_huge = Dockspace::from_layout_with_config(
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::pane(item(1)), DockNode::pane(item(2))],
            )
            .expect("s"),
        ),
        DockPolicy::new(),
        cfg_comp,
    )
    .expect("valid");
    let s_huge = ds_huge
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 600.0, 400.0),
            LayoutDirection::Ltr,
            &m_huge,
        )
        .expect("solve");
    let hp = &s_huge.main.as_ref().expect("m").panes;
    assert!((hp[0].layout_bounds.width() - 300.0).abs() < 1e-4);
    assert!((hp[1].layout_bounds.width() - 300.0).abs() < 1e-4);
    assert!(s_huge.overflowed);
}

// [Audit A P1-12, P1-13, P1-14, P1-15, P2-4, P2-5, P2-6] Resize safety & precision:
// Preferred under Compress never panics; scoped ActiveResize never clobbers unrelated float edits;
// multi-arm Junction stays collinear; Grid touching-frontier preserves distant track width;
// hidden-sibling Equalize/Preferred; RTL & Outward splitter_range; close parallel grid junctions stay distinct.
#[test]
fn p1_resize_preferred_scoped_snapshot_atomic_junction_and_touching_grid() {
    // 1. Preferred under Compress does not panic.
    let cfg = LayoutConfig {
        overflow_policy: PaneOverflowPolicy::Compress,
        ..LayoutConfig::default()
    };
    let mut m = CustomMetrics::default();
    m.sizings.insert(
        item(1),
        PaneSizing::builder()
            .preferred_width(120.0)
            .build()
            .expect("s"),
    );
    let mut ds_comp = Dockspace::from_layout_with_config(
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::pane(item(1)), DockNode::pane(item(2))],
            )
            .expect("s"),
        ),
        DockPolicy::new(),
        cfg,
    )
    .expect("valid");
    let narrow = rect(0.0, 0.0, 81.0, 400.0);
    let sp = ds_comp
        .solve(MAIN_SURFACE, narrow, LayoutDirection::Ltr, &m)
        .expect("s")
        .all_splitters()
        .next()
        .expect("sp")
        .id;
    assert!(
        !ds_comp
            .adjust_splitter(
                MAIN_SURFACE,
                sp,
                SplitterAdjustment::Preferred,
                narrow,
                LayoutDirection::Ltr,
                &m
            )
            .expect("no panic")
    );

    // 2. Scoped ActiveResize: dragging main splitter A then committing adjust_splitter on float B,
    //    then cancelling A must NOT revert B!
    let surf = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::pane(item(1)), DockNode::pane(item(2))],
            )
            .expect("s"),
        ),
    )
    .with_floating(FloatingSpec::new(
        FloatingId::const_new::<10>(),
        DockRoot::new(
            RootId::const_new::<10>(),
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::pane(item(3)), DockNode::pane(item(4))],
            )
            .expect("s"),
        ),
        rect(40.0, 40.0, 400.0, 300.0),
    ));
    let mut ds_sc = Dockspace::from_layout(DockLayout::new([surf]).expect("l"), DockPolicy::new())
        .expect("valid");
    let b = rect(0.0, 0.0, 1000.0, 600.0);
    let s0 = ds_sc
        .solve(MAIN_SURFACE, b, LayoutDirection::Ltr, &DefaultMetrics)
        .expect("s0");
    let sp_main = s0.main.as_ref().expect("m").splitters[0].id;
    let sp_float = s0.contained[0].tree.splitters[0].id;
    let sp_main_pt = s0.main.as_ref().expect("m").splitters[0]
        .draw_bounds
        .center();

    ds_sc
        .begin_splitter_resize(
            MAIN_SURFACE,
            sp_main,
            sp_main_pt,
            b,
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .expect("begin A");
    ds_sc
        .update_resize(pt(sp_main_pt.x() + 50.0, sp_main_pt.y()), &DefaultMetrics)
        .expect("update A");
    assert!(
        ds_sc
            .adjust_splitter(
                MAIN_SURFACE,
                sp_float,
                SplitterAdjustment::Delta(30.0),
                b,
                LayoutDirection::Ltr,
                &DefaultMetrics
            )
            .expect("adjust B")
    );
    let fl_w_after_b = ds_sc
        .solve(MAIN_SURFACE, b, LayoutDirection::Ltr, &DefaultMetrics)
        .expect("sb")
        .contained[0]
        .tree
        .panes[0]
        .layout_bounds
        .width();
    assert!(ds_sc.cancel_resize());
    let fl_w_after_cancel_a = ds_sc
        .solve(MAIN_SURFACE, b, LayoutDirection::Ltr, &DefaultMetrics)
        .expect("sc")
        .contained[0]
        .tree
        .panes[0]
        .layout_bounds
        .width();
    assert!((fl_w_after_b - fl_w_after_cancel_a).abs() < 1e-4);

    // 3. Atomic multi-arm Junction: top-left capped at max_width=200 prevents BOTH horizontal arms from moving right!
    let top_row = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(item(1)), DockNode::pane(item(2))],
    )
    .expect("t");
    let bot_row = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(item(3)), DockNode::pane(item(4))],
    )
    .expect("b");
    let mut m_j = CustomMetrics::default();
    m_j.sizings.insert(
        item(1),
        PaneSizing::builder().max_width(200.0).build().expect("s"),
    );
    let mut ds_j = Dockspace::from_layout(
        DockLayout::single(DockNode::equal_split(Axis::Vertical, [top_row, bot_row]).expect("v")),
        DockPolicy::new(),
    )
    .expect("valid");
    let jb = rect(0.0, 0.0, 401.0, 401.0);
    let sj0 = ds_j
        .solve(MAIN_SURFACE, jb, LayoutDirection::Ltr, &m_j)
        .expect("sj0");
    let junc = sj0.all_junctions().next().expect("junction").clone();
    let j_origin = junc.hit_bounds.center();
    ds_j.begin_junction_resize(
        MAIN_SURFACE,
        junc.id.clone(),
        j_origin,
        jb,
        LayoutDirection::Ltr,
        &m_j,
    )
    .expect("begin j");
    let moved = ds_j
        .update_resize(pt(j_origin.x() + 20.0, j_origin.y()), &m_j)
        .expect("update j");
    assert!(
        !moved,
        "collinear junction must not split when one arm is at max_width"
    );
    let sj1 = ds_j
        .solve(MAIN_SURFACE, jb, LayoutDirection::Ltr, &m_j)
        .expect("sj1");
    let p1w = sj1
        .all_panes()
        .find(|p| p.item == item(1))
        .expect("p1")
        .layout_bounds
        .width();
    let p3w = sj1
        .all_panes()
        .find(|p| p.item == item(3))
        .expect("p3")
        .layout_bounds
        .width();
    assert!(
        (p1w - p3w).abs() < 1e-4,
        "top and bottom arms must remain collinear"
    );

    // 4. Touching-frontier nested Grid preservation: outer Split([Grid(1x2: A,B), C]) dragged +40 -> A keeps pixel width!
    let grid_ab = DockNode::grid(
        GridShape::Fixed {
            rows: NonZeroUsize::new(1).expect("1"),
            columns: NonZeroUsize::new(2).expect("2"),
        },
        [DockNode::pane(item(1)), DockNode::pane(item(2))],
    )
    .expect("grid");
    let mut ds_tf = Dockspace::from_layout(
        DockLayout::single(
            DockNode::equal_split(Axis::Horizontal, [grid_ab, DockNode::pane(item(3))]).expect("s"),
        ),
        DockPolicy::new(),
    )
    .expect("valid");
    let tb = rect(0.0, 0.0, 1201.0, 400.0);
    let st0 = ds_tf
        .solve(MAIN_SURFACE, tb, LayoutDirection::Ltr, &DefaultMetrics)
        .expect("st0");
    let a_before = st0
        .all_panes()
        .find(|p| p.item == item(1))
        .expect("a")
        .layout_bounds
        .width();
    let outer_sp = st0
        .all_splitters()
        .find(|s| matches!(s.id, SplitterId::Split { .. }))
        .expect("outer sp")
        .id;
    ds_tf
        .adjust_splitter(
            MAIN_SURFACE,
            outer_sp,
            SplitterAdjustment::Delta(40.0),
            tb,
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .expect("drag");
    let st1 = ds_tf
        .solve(MAIN_SURFACE, tb, LayoutDirection::Ltr, &DefaultMetrics)
        .expect("st1");
    let a_after = st1
        .all_panes()
        .find(|p| p.item == item(1))
        .expect("a")
        .layout_bounds
        .width();
    assert!(
        (a_before - a_after).abs() < 1.0,
        "far-side Grid column A moved from {a_before} to {a_after}"
    );

    // 5. RTL & Outward splitter_range obeys min <= current <= max and matches logical order.
    let cfg_out = LayoutConfig {
        resize_propagation: ResizePropagation::Outward,
        ..LayoutConfig::default()
    };
    let ds_rtl = Dockspace::from_layout_with_config(
        DockLayout::single(
            DockNode::split(
                Axis::Horizontal,
                [
                    (DockNode::pane(item(1)), 180.0),
                    (DockNode::pane(item(2)), 120.0),
                    (DockNode::pane(item(3)), 300.0),
                ],
            )
            .expect("s"),
        ),
        DockPolicy::new(),
        cfg_out,
    )
    .expect("valid");
    for dir in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let rb = rect(0.0, 0.0, 602.0, 300.0);
        let sr = ds_rtl
            .solve(MAIN_SURFACE, rb, dir, &DefaultMetrics)
            .expect("s");
        for sp in sr.all_splitters() {
            let range = ds_rtl
                .splitter_range(MAIN_SURFACE, sp.id, rb, dir, &DefaultMetrics)
                .expect("range");
            assert!(
                range.min <= range.current + 1e-6 && range.current <= range.max + 1e-6,
                "invalid range under {dir:?}: {range:?}"
            );
        }
    }
}

// [Audit A P1-16, P2-1, P2-2, P2-3, P2-7, P2-8, P2-9, P2-10, P2-11, P2-12, P2-16]
// Per-item floatable, empty floating central retirement, zoom item_location().active agreement,
// background tab close preserves selected tab, same-container right-shift TabGap, floating occlusion,
// over_foreign_window non-fallback, reset_layout diff effects, load_document atomicity.
#[test]
fn p1_p2_policies_zoom_selection_occlusion_tab_gap_and_reset_effects() {
    // 1. floatable=false blocks float_source, pop_out, and Shift drag.
    let mut policy = DockPolicy::new();
    policy
        .item_rules
        .insert(item(1), ItemPolicyRule::default().with_floatable(false));
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([item(1), item(2), item(3)])),
        policy,
    )
    .expect("valid");
    let tabs_node = ds.item_location(item(1)).expect("l1").node;
    assert!(
        ds.pop_out(
            DragSource::Tab {
                tabs: tabs_node,
                key: TabKey::Item(item(1)),
            },
            None,
            None,
        )
        .is_err()
    );
    assert!(
        ds.float_source(
            DragSource::Tab {
                tabs: tabs_node,
                key: TabKey::Item(item(1)),
            },
            MAIN_SURFACE,
            rect(20.0, 20.0, 260.0, 180.0),
            None,
        )
        .is_err()
    );

    // 2. Same-container right-shift TabGap: [1, 2, 3], drag 1 to gap 2 (between 2 and 3) -> [2, 1, 3]!
    let bounds = rect(0.0, 0.0, 800.0, 500.0);
    ds.begin_drag(
        DragSource::Tab {
            tabs: tabs_node,
            key: TabKey::Item(item(1)),
        },
        pt(10.0, 10.0),
        None,
    )
    .expect("begin");
    let _ = ds
        .update_drag(
            &DragUpdate {
                over_own_chrome: false,
                surface: Some(MAIN_SURFACE),
                local_pos: Some(pt(120.0, 15.0)),
                surface_bounds: Some(bounds),
                direction: LayoutDirection::Ltr,
                tab_slot: Some(TabDropSlot {
                    surface: MAIN_SURFACE,
                    tabs_node,
                    index: 2,
                    hovered_tab: None,
                }),
                modifiers: DragModifiers::default(),
                now: Duration::ZERO,
                #[cfg(feature = "multiview")]
                desktop: None,
            },
            &DefaultMetrics,
        )
        .expect("update");
    assert_eq!(ds.commit_drag().expect("commit"), DragCommitOutcome::Docked);
    let order: Vec<Option<ItemId>> = ds
        .tabs_members(tabs_node)
        .expect("members")
        .into_iter()
        .map(|m| m.item)
        .collect();
    assert_eq!(order, vec![Some(item(2)), Some(item(1)), Some(item(3))]);

    // 3. Closing background tab preserves selected tab (select item 1 at index 1, close item 2 at index 0 -> item 1 stays selected!).
    ds.select_tab(tabs_node, TabKey::Item(item(1)))
        .expect("sel 1");
    let _ = ds
        .request_close(CloseScope::Item(item(2)))
        .expect("close 2");
    let members = ds.tabs_members(tabs_node).expect("members");
    let selected_item = members.iter().find(|m| m.selected).and_then(|m| m.item);
    assert_eq!(selected_item, Some(item(1)));

    // 4. Zoomed floating central anchor retires & unzooms cleanly when its last item closes.
    let fl_surf = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::pane(item(1))),
    )
    .with_floating(FloatingSpec::new(
        FloatingId::const_new::<9>(),
        DockRoot::new(RootId::const_new::<9>(), DockNode::central_tabs([item(2)])),
        rect(40.0, 40.0, 300.0, 200.0),
    ));
    let mut ds_zf =
        Dockspace::from_layout(DockLayout::new([fl_surf]).expect("l"), DockPolicy::new())
            .expect("v");
    ds_zf
        .zoom(MAIN_SURFACE, ZoomTarget::Root(RootId::const_new::<9>()))
        .expect("zoom float");
    // Zoom item_location().active must agree with active_items()!
    assert!(ds_zf.item_location(item(2)).expect("l2").active);
    assert!(!ds_zf.item_location(item(1)).expect("l1").active);
    assert_eq!(ds_zf.active_items(MAIN_SURFACE), vec![item(2)]);
    let _ = ds_zf
        .request_close(CloseScope::Item(item(2)))
        .expect("close 2");
    assert_eq!(ds_zf.zoomed(MAIN_SURFACE), None);
    let s_after = ds_zf
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .expect("s");
    assert_eq!(s_after.contained.len(), 0);

    // 5. Floating window titlebar occludes underlying main panes during drag targeting.
    let occ_surf = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([item(1), item(2)])),
    )
    .with_floating(FloatingSpec::new(
        FloatingId::const_new::<11>(),
        DockRoot::new(RootId::const_new::<11>(), DockNode::pane(item(3))),
        rect(100.0, 100.0, 300.0, 200.0),
    ));
    let mut ds_occ =
        Dockspace::from_layout(DockLayout::new([occ_surf]).expect("l"), DockPolicy::new())
            .expect("v");
    let main_tabs = ds_occ.item_location(item(1)).expect("l1").node;
    ds_occ.policy_mut().allow_contained_floating = false;
    ds_occ
        .begin_drag(
            DragSource::Tab {
                tabs: main_tabs,
                key: TabKey::Item(item(1)),
            },
            pt(5.0, 5.0),
            None,
        )
        .expect("begin");
    // Point on floating window's title bar (150, 110) must NOT punch through to main_tabs!
    let st_occ = ds_occ
        .update_drag(
            &DragUpdate {
                over_own_chrome: false,
                surface: Some(MAIN_SURFACE),
                local_pos: Some(pt(150.0, 110.0)),
                surface_bounds: Some(bounds),
                direction: LayoutDirection::Ltr,
                tab_slot: None,
                modifiers: DragModifiers::default(),
                now: Duration::ZERO,
                #[cfg(feature = "multiview")]
                desktop: None,
            },
            &DefaultMetrics,
        )
        .expect("upd");
    assert_eq!(st_occ.target, None);

    // 6. reset_layout(ds.to_layout()) must NOT re-emit OpenSurface for already-open durable pop-out!
    let mut ds_rt = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([item(1), item(2)])),
        DockPolicy::new(),
    )
    .expect("v");
    let tnode = ds_rt.item_location(item(1)).expect("l1").node;
    let pop = ds_rt
        .pop_out(
            DragSource::Tab {
                tabs: tnode,
                key: TabKey::Item(item(2)),
            },
            None,
            None,
        )
        .expect("pop");
    let _ = ds_rt.drain_effects();
    ds_rt.reset_layout(ds_rt.to_layout()).expect("reset same");
    let effs = ds_rt.drain_effects();
    assert!(
        !effs
            .iter()
            .any(|e| matches!(e, DockEffect::OpenSurface { surface, .. } if *surface == pop)),
        "surviving pop-out must not re-emit OpenSurface"
    );
}

// [Desktop Shell Core Requirements]
// EdgeDock respects main_root 520px/801px min + auto_collapse_below_main_min;
// per-item TabBarVisibility + ContainerChromeQuery; DragSource::Pane; swap_nodes & dock_source_at_root_edge;
// UnknownKeyPolicy::HidePlaceholder & atomic failed load_document.
#[test]
fn desktop_shell_core_requirements_end_to_end() {
    // 1. EdgeDock respects main_root 520px min & auto-collapses when narrow without crushing reading pane!
    let mut m = CustomMetrics::default();
    m.sizings.insert(
        item(1),
        PaneSizing::builder()
            .min_width(520.0)
            .min_height(240.0)
            .build()
            .expect("s"),
    );
    m.item_header_heights.insert(item(1), 0.0); // 0px central reading stage
    m.item_header_heights.insert(item(2), 32.0); // 32px companion header

    let mut policy = DockPolicy::new();
    policy.item_rules.insert(
        item(1),
        ItemPolicyRule::default().with_tab_bar_visibility(TabBarVisibility::Hidden),
    );
    policy.item_rules.insert(
        item(2),
        ItemPolicyRule::default().with_tab_bar_visibility(TabBarVisibility::Always),
    );

    let companion = EdgeDockSpec::new(
        DockSide::Right,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([item(2)])),
        380.0,
    )
    .with_limits(360.0, None)
    .with_auto_collapse_below_main_min(true);

    let surf = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([item(1)])),
    )
    .with_edge_dock(companion);

    let ds = Dockspace::from_layout(DockLayout::new([surf]).expect("l"), policy).expect("valid");

    // Wide window (1200x700): both Reading (820px >= 520) and Companion (380px >= 360) open!
    let wide = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1200.0, 700.0),
            LayoutDirection::Ltr,
            &m,
        )
        .expect("wide");
    assert!(!wide.overflowed);
    assert_eq!(wide.auto_collapsed_edge_docks, Vec::new());
    assert!((wide.min_required_size.width() - 880.0).abs() < 1e-4);
    assert!(wide.edge_docks[0].open);
    // Reading pane has 0px header; Companion has 32px header!
    let main_tabs = &wide.main.as_ref().expect("m").tabs[0];
    assert!(main_tabs.header_bounds.is_none());
    let comp_tabs = &wide.edge_docks[0].tree.as_ref().expect("dt").tabs[0];
    assert!((comp_tabs.header_bounds.expect("h").height() - 32.0).abs() < 1e-4);

    // Narrow window (760x700 < 520 + 360 = 880): Companion auto-collapses, Reading keeps full 760px (>= 520)!
    let narrow = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 760.0, 700.0),
            LayoutDirection::Ltr,
            &m,
        )
        .expect("narrow");
    assert_eq!(narrow.auto_collapsed_edge_docks, vec![DockSide::Right]);
    assert!(!narrow.edge_docks[0].open);
    assert!((narrow.main_bounds.width() - 760.0).abs() < 1e-4);
    // Persisted user intent remains `open == true` so widening the window restores Companion automatically!
    assert!(ds.is_edge_dock_open(MAIN_SURFACE, DockSide::Right));

    // 2. DragSource::Pane + swap_nodes + dock_source_at_root_edge!
    let mut ds_pair = Dockspace::from_layout(
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::pane(item(1)), DockNode::pane(item(2))],
            )
            .expect("s"),
        ),
        DockPolicy::new(),
    )
    .expect("valid");
    let n1 = ds_pair.item_location(item(1)).expect("l1").node;
    let n2 = ds_pair.item_location(item(2)).expect("l2").node;
    let s_before = ds_pair
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .expect("sb");
    assert!(
        s_before
            .all_panes()
            .find(|p| p.item == item(1))
            .expect("1")
            .layout_bounds
            .x()
            < s_before
                .all_panes()
                .find(|p| p.item == item(2))
                .expect("2")
                .layout_bounds
                .x()
    );
    ds_pair.swap_nodes(n1, n2).expect("swap");
    let s_after = ds_pair
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .expect("sa");
    assert!(
        s_after
            .all_panes()
            .find(|p| p.item == item(2))
            .expect("2")
            .layout_bounds
            .x()
            < s_after
                .all_panes()
                .find(|p| p.item == item(1))
                .expect("1")
                .layout_bounds
                .x()
    );
    // Re-dock bare pane 2 to bottom edge of MAIN_ROOT keeping it a bare pane (no forced TabBar)!
    ds_pair
        .dock_source_at_root_edge(DragSource::Pane(n2), MAIN_ROOT, DockSide::Bottom)
        .expect("re-dock bottom");
    assert_eq!(ds_pair.item_location(item(2)).expect("l2").tab_index, None);

    // 3. Persistence: UnknownKeyPolicy::HidePlaceholder hides unloaded plugin while preserving slot across saves,
    //    AND failed load_document leaves caller's ItemKeyMap completely unmodified!
    #[cfg(feature = "serde")]
    {
        let mut keys = ItemKeyMap::new();
        keys.bind(item(1), "reader:primary").expect("b1");
        keys.bind(item(2), "plugin:mindmap").expect("b2");
        let doc = ds_pair.save_document(&keys, Some(1)).expect("save");

        let mut restore_keys = ItemKeyMap::new();
        restore_keys.bind(item(10), "reader:primary").expect("r10");
        let mut ds_r = Dockspace::from_layout(
            DockLayout::single(DockNode::pane(item(99))),
            DockPolicy::new(),
        )
        .expect("v");
        let report = ds_r
            .load_document_with_policy(
                doc,
                &mut restore_keys,
                UnknownKeyPolicy::HidePlaceholder,
                |k| k.as_str() != "plugin:mindmap",
            )
            .expect("load hidden");
        assert_eq!(report.unknown_keys.len(), 1);
        let hidden_id = report.unknown_keys[0].0;
        let loc_hidden = ds_r.item_location(hidden_id).expect("placeholder exists");
        assert!(!loc_hidden.visible, "unloaded plugin must be auto-hidden");
        assert!(!ds_r.active_items(MAIN_SURFACE).contains(&hidden_id));

        // Saving again retains the hidden plugin key cleanly!
        let doc2 = ds_r.save_document(&restore_keys, Some(1)).expect("save2");
        let json2 = doc2.to_json_pretty().expect("json");
        assert!(json2.contains("plugin:mindmap"));

        // Failed load_document (duplicate RootId) must NOT mutate caller's ItemKeyMap!
        let mut bad_doc = doc2.clone();
        bad_doc.surfaces.push(bad_doc.surfaces[0].clone()); // duplicate SurfaceId
        let mut clean_keys = ItemKeyMap::new();
        let snapshot_keys = clean_keys.clone();
        assert!(
            ds_r.load_document(bad_doc, &mut clean_keys, |_| true)
                .is_err()
        );
        assert_eq!(clean_keys, snapshot_keys);
    }
}

#[test]
fn select_tab_emits_focus_item_while_hover_dwell_does_not_steal_focus() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::central_tabs([item(1), item(2)]),
                    DockNode::tabs([item(3)]),
                ],
            )
            .expect("split"),
        ),
        DockPolicy::default(),
    )
    .expect("valid");
    ds.drain_effects();

    let tabs_node = ds.item_location(item(1)).expect("loc").node;
    assert!(
        ds.select_tab(tabs_node, TabKey::Item(item(2)))
            .expect("select")
    );
    assert!(
        ds.drain_effects().into_iter().any(|e| matches!(
            e,
            DockEffect::FocusItem {
                surface: MAIN_SURFACE,
                item: i
            } if i == item(2)
        )),
        "explicit select_tab MUST emit DockEffect::FocusItem for newly selected tab"
    );

    // Clicking an already-selected tab still emits FocusItem so keyboard focus returns to it.
    assert!(
        !ds.select_tab(tabs_node, TabKey::Item(item(2)))
            .expect("re-select")
    );
    assert!(
        ds.drain_effects().into_iter().any(|e| matches!(
            e,
            DockEffect::FocusItem {
                surface: MAIN_SURFACE,
                item: i
            } if i == item(2)
        )),
        "re-selecting the active tab MUST still emit DockEffect::FocusItem"
    );

    // Hover-dwell tab switching during drag must NOT emit mid-drag FocusItem thrash.
    ds.config_mut().hover_tab_dwell = Duration::from_millis(20);
    let src_node = ds.item_location(item(3)).expect("src").node;
    ds.begin_drag(
        DragSource::Tab {
            tabs: src_node,
            key: TabKey::Item(item(3)),
        },
        LogicalPoint::ZERO,
        None,
    )
    .expect("begin drag");
    let bounds = rect(0.0, 0.0, 1000.0, 600.0);
    let update = DragUpdate {
        over_own_chrome: false,
        surface: Some(MAIN_SURFACE),
        local_pos: Some(LogicalPoint::new(100.0, 12.0).expect("pt")),
        surface_bounds: Some(bounds),
        direction: LayoutDirection::Ltr,
        tab_slot: Some(TabDropSlot {
            surface: MAIN_SURFACE,
            tabs_node,
            index: 0,
            hovered_tab: Some(TabKey::Item(item(1))),
        }),
        modifiers: DragModifiers::default(),
        now: Duration::from_millis(100),
        #[cfg(feature = "multiview")]
        desktop: None,
    };
    let _ = ds.update_drag(&update, &DefaultMetrics).expect("update");
    let dwell_at_solve = |ds: &Dockspace| {
        ds.solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
            .unwrap()
            .overlay
            .unwrap()
            .hovered_tab_dwell
    };
    assert_eq!(
        dwell_at_solve(&ds),
        Some(TabDwellIndicator {
            tabs_node,
            tab: item(1).into(),
            progress: 0.0,
        })
    );
    assert!(!ds.poll_timers(Duration::from_millis(110)));
    assert_eq!(
        dwell_at_solve(&ds).unwrap().progress.to_bits(),
        0.5_f32.to_bits()
    );
    ds.drain_effects();
    assert!(ds.poll_timers(Duration::from_millis(150)));
    assert!(ds.item_location(item(1)).expect("i1").active);
    assert_eq!(dwell_at_solve(&ds), None);
    assert!(
        !ds.drain_effects()
            .into_iter()
            .any(|e| matches!(e, DockEffect::FocusItem { .. })),
        "hover-dwell mid-drag must not emit FocusItem"
    );
}

fn nested_dwell_fixture() -> (Dockspace, NodeId, DragUpdate) {
    let root = DockNode::composed_tabs([
        TabDecl::Layout {
            title: "Nested".into(),
            node: Box::new(DockNode::tabs([item(1), item(2)])),
        },
        item(3).into(),
    ]);
    let ds = Dockspace::from_layout(DockLayout::single(root), DockPolicy::new()).unwrap();
    let outer = ds.item_location(item(3)).unwrap().node;
    let nested = ds.item_location(item(1)).unwrap().node;
    let mut update = local_drag_update(MAIN_SURFACE, pt(80.0, 44.0), rect(0.0, 0.0, 800.0, 600.0));
    update.tab_slot = Some(TabDropSlot {
        surface: MAIN_SURFACE,
        tabs_node: nested,
        index: 1,
        hovered_tab: Some(item(2).into()),
    });
    (ds, outer, update)
}

#[test]
fn dwell_requires_an_accepted_tab_gap_instead_of_free_float_or_a_rejected_drop() {
    let (mut ds, _, update) = nested_dwell_fixture();
    drag_item(&mut ds, item(3));
    let accepted = ds.update_drag(&update, &DefaultMetrics).unwrap();
    assert!(accepted.next_timer.is_some());

    let deadline = accepted.next_timer.unwrap();
    let mut suppressed = update.clone();
    suppressed.modifiers.suppress_docking = true;
    for (policy, sample, floats) in [
        (DockPolicy::new(), &suppressed, true),
        (
            DockPolicy::new()
                .with_item_rule(item(3), ItemPolicyRule::default().with_draggable(false)),
            &update,
            false,
        ),
        (
            DockPolicy {
                allow_tab_merge: false,
                allow_split: false,
                allow_contained_floating: false,
                ..DockPolicy::new()
            },
            &update,
            false,
        ),
        (
            DockPolicy::new().with_allow_split(false).with_item_rule(
                item(1),
                ItemPolicyRule::default().with_allow_center_drop(false),
            ),
            &update,
            true,
        ),
    ] {
        let mut drag = ds.clone();
        *drag.policy_mut() = policy;
        let rejected = drag.update_drag(sample, &DefaultMetrics).unwrap();
        if floats {
            assert!(matches!(
                rejected.target,
                Some(DragTarget::ContainedFloat { .. })
            ));
        } else {
            assert_eq!(rejected.target, None);
        }
        assert_eq!(rejected.next_timer, None);
        assert_eq!(drag.next_timer_deadline(), None);
        let layout = drag
            .solve(
                MAIN_SURFACE,
                update.surface_bounds.unwrap(),
                update.direction,
                &DefaultMetrics,
            )
            .unwrap();
        assert!(layout.overlay.unwrap().hovered_tab_dwell.is_none());
        assert!(!drag.poll_timers(deadline));
        assert!(drag.item_location(item(1)).unwrap().active);
    }
}

#[test]
fn dwell_expiry_rechecks_active_ancestors_and_live_drop_policy() {
    for external in [false, true] {
        let (mut ds, outer, update) = nested_dwell_fixture();
        let bounds = update.surface_bounds.unwrap();
        let deadline = if external {
            ds.update_external_drag(
                MAIN_SURFACE,
                update.local_pos.unwrap(),
                bounds,
                update.direction,
                update.tab_slot,
                &DefaultMetrics,
                update.now,
            )
            .unwrap()
            .next_timer
        } else {
            drag_item(&mut ds, item(3));
            ds.update_drag(&update, &DefaultMetrics).unwrap().next_timer
        }
        .unwrap();
        let mut rejected = ds.clone();
        rejected.policy_mut().item_rules.insert(
            item(1),
            ItemPolicyRule::default().with_allow_center_drop(false),
        );
        let mut header_hidden = ds.clone();
        header_hidden.policy_mut().tab_bar_visibility = TabBarVisibility::Hidden;
        let mut inactive = ds.clone();
        inactive.select_tab(outer, item(3).into()).unwrap();
        ds.select_tab(outer, item(3).into()).unwrap();
        ds.select_tab(outer, TabKey::Layout(update.tab_slot.unwrap().tabs_node))
            .unwrap();
        for mut state in [rejected, header_hidden, inactive, ds] {
            assert_eq!(state.next_timer_deadline(), None);
            let layout = state
                .solve(MAIN_SURFACE, bounds, update.direction, &DefaultMetrics)
                .unwrap();
            assert!(layout.overlay.unwrap().hovered_tab_dwell.is_none());
            assert!(!state.poll_timers(deadline));
            assert!(!state.item_location(item(2)).unwrap().active);
        }
    }
}

#[cfg(feature = "motion")]
#[test]
fn animated_buffers_share_the_host_dwell_clock_and_respect_reduced_motion() {
    let (mut ds, _, mut update) = nested_dwell_fixture();
    drag_item(&mut ds, item(3));
    update.now = Duration::from_secs(30);
    let deadline = ds
        .update_drag(&update, &DefaultMetrics)
        .unwrap()
        .next_timer
        .unwrap();
    let mut a = SolveBuffers::default();
    let mut b = SolveBuffers::default();
    for (part, buffers, preference) in [
        (1, &mut a, MotionPreference::Full),
        (2, &mut b, MotionPreference::Reduced),
    ] {
        let frame = MotionFrame {
            now: update.now + deadline.checked_sub(update.now).unwrap() * part / 4,
            preference,
            ..motion_frame(0)
        };
        let layout = ds
            .solve_frame_animated_into(
                MAIN_SURFACE,
                update.surface_bounds.unwrap(),
                update.direction,
                &DefaultMetrics,
                frame,
                buffers,
            )
            .unwrap();
        let dwell = layout.overlay.as_ref().unwrap().hovered_tab_dwell.unwrap();
        assert!((f64::from(dwell.progress) - f64::from(part) / 4.).abs() < 1e-6);
        assert_eq!(layout.motion_active, preference == MotionPreference::Full);
        assert_eq!(ds.next_timer_deadline(), Some(deadline));
    }
    assert!(ds.poll_timers(deadline));
    assert!(ds.item_location(item(2)).unwrap().active);
}

#[cfg(feature = "motion")]
#[test]
fn dwell_animation_uses_global_policy_even_with_instant_geometry() {
    let (mut core, _, update) = nested_dwell_fixture();
    drag_item(&mut core, item(3));
    let deadline = core
        .update_drag(&update, &DefaultMetrics)
        .unwrap()
        .next_timer
        .unwrap();
    for fallback in [false, true] {
        let mut frame = motion_frame(20);
        frame.preference = MotionPreference::Unknown;
        frame.settings.unknown_prefers_reduced_motion = fallback;
        frame.settings.layout = Transition::Instant;
        frame.settings.drop_preview = Transition::Instant;
        let layout = core
            .solve_frame_animated(
                MAIN_SURFACE,
                update.surface_bounds.unwrap(),
                update.direction,
                &DefaultMetrics,
                Some(frame),
            )
            .unwrap();
        assert_eq!(layout.motion_active, !fallback);
        assert_eq!(core.next_timer_deadline(), Some(deadline));
    }
}

#[cfg(feature = "motion")]
#[test]
fn motion_off_preserves_the_discrete_dwell_deadline_without_requesting_frames() {
    let (mut ds, _, update) = nested_dwell_fixture();
    drag_item(&mut ds, item(3));
    let deadline = ds
        .update_drag(&update, &DefaultMetrics)
        .unwrap()
        .next_timer
        .unwrap();
    let mut frame = motion_frame(20);
    frame.settings.mode = MotionMode::Off;
    let layout = ds
        .solve_frame_animated(
            MAIN_SURFACE,
            update.surface_bounds.unwrap(),
            update.direction,
            &DefaultMetrics,
            Some(frame),
        )
        .unwrap();
    assert!(!layout.motion_active);
    assert!(layout.overlay.unwrap().hovered_tab_dwell.is_some());
    assert_eq!(ds.next_timer_deadline(), Some(deadline));
    assert!(ds.poll_timers(deadline));
    assert!(ds.item_location(item(2)).unwrap().active);
}

#[test]
fn auto_collapsed_edge_dock_sets_flag_and_all_hidden_edge_dock_collapses_to_zero() {
    struct MinMainMetrics;
    impl LayoutMetrics for MinMainMetrics {
        fn pane_sizing(&self, id: ItemId) -> PaneSizing {
            if id == item(1) {
                PaneSizing::builder().min_width(520.0).build().expect("s")
            } else {
                PaneSizing::default()
            }
        }
    }

    let left_item = item(10);
    let main_item = item(1);
    let mut edge_spec = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<10>(), DockNode::tabs([left_item])),
        240.0,
    )
    .with_auto_collapse_below_main_min(true);
    edge_spec.min_size = 180.0;
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main_item])),
    )
    .with_edge_dock(edge_spec);
    let mut ds = Dockspace::from_layout(
        DockLayout::new([surface]).expect("layout"),
        DockPolicy::default(),
    )
    .expect("valid");

    // Narrow viewport (600 < 520 + 180) auto-collapses the Left dock while preserving open intent.
    let narrow = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 600.0, 600.0),
            LayoutDirection::Ltr,
            &MinMainMetrics,
        )
        .expect("narrow solve");
    let solved_left = narrow
        .edge_docks
        .iter()
        .find(|d| d.side == DockSide::Left)
        .expect("left dock");
    assert!(!solved_left.open);
    assert!(solved_left.auto_collapsed);
    assert!(ds.is_edge_dock_open(MAIN_SURFACE, DockSide::Left));
    let edge_tabs = ds.item_location(left_item).unwrap().node;
    let main_tabs = ds.item_location(main_item).unwrap().node;
    assert_eq!(
        ds.focusable_tabs_nodes(MAIN_SURFACE),
        [edge_tabs, main_tabs]
    );
    assert_eq!(narrow.focusable_tabs_nodes(), [main_tabs]);

    // Widening back restores open=true, auto_collapsed=false automatically.
    let wide = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &MinMainMetrics,
        )
        .expect("wide solve");
    let solved_left_wide = wide
        .edge_docks
        .iter()
        .find(|d| d.side == DockSide::Left)
        .expect("left dock");
    assert!(solved_left_wide.open);
    assert!(!solved_left_wide.auto_collapsed);
    assert_eq!(wide.focusable_tabs_nodes(), [edge_tabs, main_tabs]);

    // Hiding ALL items inside the EdgeDock collapses it completely (0px carved, main gets full width!),
    // AND works even when `policy.locked` disables user drags/resizes!
    ds.policy_mut().locked = true;
    assert!(
        ds.set_item_visibility(left_item, false)
            .expect("hide under lock")
    );
    let all_hidden = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &MinMainMetrics,
        )
        .expect("all hidden solve");
    assert!(
        all_hidden.edge_docks.is_empty(),
        "EdgeDock with all items hidden must collapse to zero space"
    );
    let main_pane = all_hidden
        .all_panes()
        .find(|p| p.item == main_item)
        .expect("main");
    assert!((main_pane.layout_bounds.width() - 1000.0).abs() < 1e-6);

    // Re-showing the item restores the EdgeDock cleanly with preserved open state.
    assert!(
        ds.set_item_visibility(left_item, true)
            .expect("show under lock")
    );
    let restored = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &MinMainMetrics,
        )
        .expect("restored");
    assert_eq!(restored.edge_docks.len(), 1);
    assert!(restored.edge_docks[0].open);
}

#[cfg(feature = "serde")]
#[test]
fn reset_layout_and_load_document_reject_mismatched_primary_surface_id_atomically() {
    // Regression found by libFuzzer (`fuzz_dock_document_json`): a corrupted document whose
    // primary surface ID was mutated away from `MAIN_SURFACE` MUST be rejected atomically so the
    // live host window bound to `MAIN_SURFACE` can never vanish.
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::central_tabs([item(1), item(2)])),
        DockPolicy::default(),
    )
    .expect("valid");
    let mut keys = ItemKeyMap::new();
    keys.bind(item(1), "a").expect("a");
    keys.bind(item(2), "b").expect("b");

    let mut doc = ds.save_document(&keys, Some(1)).expect("save");
    doc.surfaces[0].id = SurfaceId::const_new::<999>();

    let before_layout = ds.to_layout();
    let before_version = ds.version();
    let before_keys = keys.clone();

    let err = ds
        .load_document(doc, &mut keys, |_| true)
        .expect_err("mismatched primary surface id MUST be rejected");
    assert!(matches!(err, DockError::InvalidLayout(_)));
    assert_eq!(ds.surface_kind(MAIN_SURFACE), Some(SurfaceKind::Main));
    assert_eq!(ds.to_layout(), before_layout);
    assert_eq!(ds.version(), before_version);
    assert_eq!(keys, before_keys);
}

fn local_drag_update(
    surface: SurfaceId,
    position: LogicalPoint,
    bounds: LogicalRect,
) -> DragUpdate {
    DragUpdate {
        over_own_chrome: false,
        surface: Some(surface),
        local_pos: Some(position),
        surface_bounds: Some(bounds),
        direction: LayoutDirection::Ltr,
        tab_slot: None,
        modifiers: DragModifiers::default(),
        now: Duration::ZERO,
        #[cfg(feature = "multiview")]
        desktop: None,
    }
}

fn drag_item(ds: &mut Dockspace, id: ItemId) {
    let loc = ds.item_location(id).unwrap();
    let source = if loc.tab_index.is_some() {
        DragSource::Tab {
            tabs: loc.node,
            key: id.into(),
        }
    } else {
        DragSource::Pane(loc.node)
    };
    ds.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
}

#[test]
fn pending_close_requires_confirmation_for_newly_protected_items() {
    let policy = DockPolicy::new().with_item_rule(
        item(1),
        ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
    );
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([item(1), item(2)])),
        policy,
    )
    .unwrap();
    let CloseOutcome::Pending(plan) = ds.request_close(CloseScope::Root(MAIN_ROOT)).unwrap() else {
        panic!("item 1 needs confirmation");
    };
    assert_eq!(plan.pending_items.len(), 1);
    ds.policy_mut().item_rules.insert(
        item(2),
        ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
    );
    let before = ds.to_layout();
    let version = ds.version();
    ds.drain_events();
    assert_eq!(
        ds.resolve_close(plan.pending_items[0].token, CloseDecision::Approve),
        CloseResolution::Stale
    );
    assert_eq!(ds.to_layout(), before);
    assert_eq!(ds.version(), version);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    assert!(!ds.has_pending_closes());
    let CloseOutcome::Pending(next) = ds.request_close(CloseScope::Root(MAIN_ROOT)).unwrap() else {
        panic!("both items need confirmation");
    };
    assert_eq!(
        next.pending_items
            .iter()
            .map(|pending| pending.item)
            .collect::<Vec<_>>(),
        [item(1), item(2)]
    );
}

#[test]
fn exhausted_ids_leave_layout_version_and_effects_unchanged() {
    for (surface, root, floating) in [(u64::MAX, 2, 3), (9, u64::MAX, 3), (9, 2, u64::MAX)] {
        let pop = SurfaceId::try_from(surface).unwrap();
        let mut layout = DockLayout::single(DockNode::tabs([item(1), item(2)]));
        layout.surfaces.push(
            DockSurface::new(
                pop,
                DockRoot::new(RootId::try_from(root).unwrap(), DockNode::pane(item(3))),
            )
            .with_floating(FloatingSpec::new(
                FloatingId::try_from(floating).unwrap(),
                DockRoot::new(RootId::const_new::<4>(), DockNode::pane(item(4))),
                rect(0.0, 0.0, 320.0, 240.0),
            )),
        );
        let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
        let loc = ds.item_location(item(1)).unwrap();
        let src = DragSource::Tab {
            tabs: loc.node,
            key: item(1).into(),
        };
        let before = ds.to_layout();
        let version = ds.version();
        let exhausted = DockError::InvalidLayout("identifier space exhausted");
        assert_eq!(ds.pop_out(src, None, None), Err(exhausted.clone()));
        assert_eq!(
            ds.add_item(item(5), loc.node, DropZone::Center, None),
            Err(exhausted.clone())
        );
        assert_eq!(
            ds.add_floating_item(item(5), MAIN_SURFACE, rect(0.0, 0.0, 320.0, 240.0), None),
            Err(exhausted)
        );
        assert_eq!(ds.to_layout(), before);
        assert_eq!(ds.version(), version);
        assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
        assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
        assert_eq!(ds.surface_kind(pop), Some(SurfaceKind::PopOut));
        assert!(ds.remove_item(item(3)).unwrap());
        assert!(ds.remove_item(item(4)).unwrap());
        assert_eq!(ds.surface_kind(pop), None);
    }
}

#[test]
fn failed_multi_id_reservation_preserves_remaining_identifier_capacity() {
    let surface = SurfaceId::try_from(u64::MAX - 2).unwrap();
    let layout = DockLayout::new([DockSurface::new(
        surface,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([item(1)])),
    )])
    .unwrap();
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let before = ds.to_layout();
    let exhausted = DockError::InvalidLayout("identifier space exhausted");
    assert_eq!(
        ds.add_floating_item(item(2), surface, rect(0.0, 0.0, 320.0, 240.0), None),
        Err(exhausted.clone())
    );
    assert_eq!(ds.to_layout(), before);
    let node = ds.item_location(item(1)).unwrap().node;
    ds.add_item(item(2), node, DropZone::Center, None).unwrap();
    assert_eq!(ds.all_items(), [item(1), item(2)]);
    let committed = ds.to_layout();
    assert_eq!(
        ds.add_item(item(3), node, DropZone::Center, None),
        Err(exhausted)
    );
    assert_eq!(ds.to_layout(), committed);
}

#[test]
fn swapping_surfaces_cancels_node_and_tab_gap_drags() {
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let other = SurfaceId::const_new::<9>();
    for use_tab_slot in [false, true] {
        let mut layout = DockLayout::single(DockNode::tabs([item(2)]));
        layout.surfaces.push(DockSurface::new(
            other,
            DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([item(3)])),
        ));
        let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
        ds.add_floating_item(item(1), other, rect(0.0, 0.0, 200.0, 200.0), None)
            .unwrap();
        let target = ds.item_location(item(2)).unwrap().node;
        let mut update = local_drag_update(MAIN_SURFACE, bounds.center(), bounds);
        if use_tab_slot {
            update.tab_slot = Some(TabDropSlot {
                surface: MAIN_SURFACE,
                tabs_node: target,
                index: 0,
                hovered_tab: None,
            });
        }
        drag_item(&mut ds, item(1));
        let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
        if use_tab_slot {
            assert!(
                matches!(status.target, Some(DragTarget::TabGap { tabs_node, .. }) if tabs_node == target)
            );
        } else {
            assert!(
                matches!(status.target, Some(DragTarget::Node { node, zone: DropZone::Center, .. }) if node == target)
            );
        }
        ds.swap_nodes(target, ds.item_location(item(3)).unwrap().node)
            .unwrap();
        let before = ds.to_layout();
        let version = ds.version();
        ds.drain_events();
        assert!(!ds.is_dragging());
        assert_eq!(ds.commit_drag(), Ok(DragCommitOutcome::NoOp));
        assert_eq!(ds.to_layout(), before);
        assert_eq!(ds.version(), version);
        assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    }
}

#[test]
fn commit_drag_rechecks_live_float_policy_before_moving_in_place() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::pane(item(1))),
        DockPolicy::new(),
    )
    .unwrap();
    let fid = ds
        .add_floating_item(item(2), MAIN_SURFACE, rect(60.0, 40.0, 220.0, 180.0), None)
        .unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    ds.begin_drag(DragSource::Floating(fid), LogicalPoint::ZERO, None)
        .unwrap();
    let mut update = local_drag_update(MAIN_SURFACE, bounds.center(), bounds);
    update.modifiers.suppress_docking = true;
    assert!(matches!(
        ds.update_drag(&update, &DefaultMetrics).unwrap().target,
        Some(DragTarget::ContainedFloat { .. })
    ));
    ds.policy_mut()
        .item_rules
        .insert(item(2), ItemPolicyRule::default().with_floatable(false));
    let before = ds.to_layout();
    let version = ds.version();
    ds.drain_events();
    assert!(matches!(
        ds.commit_drag(),
        Err(DockError::PolicyRejected(_))
    ));
    assert_eq!(ds.to_layout(), before);
    assert_eq!(ds.version(), version);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
}

#[test]
fn failed_drag_update_clears_drop_target_and_dwell() {
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([item(1), item(2), item(3)])),
        DockPolicy::new(),
    )
    .unwrap();
    let target = ds.item_location(item(1)).unwrap().node;
    drag_item(&mut ds, item(1));
    let mut update = local_drag_update(MAIN_SURFACE, pt(60.0, 14.0), bounds);
    update.tab_slot = Some(TabDropSlot {
        surface: MAIN_SURFACE,
        tabs_node: target,
        index: 3,
        hovered_tab: Some(item(2).into()),
    });
    assert!(matches!(
        ds.update_drag(&update, &DefaultMetrics).unwrap().target,
        Some(DragTarget::TabGap { .. })
    ));
    assert!(ds.next_timer_deadline().is_some());
    let before = ds.to_layout();
    update.surface = Some(SurfaceId::const_new::<777>());
    assert_eq!(
        ds.update_drag(&update, &DefaultMetrics),
        Err(DockError::UnknownSurface(SurfaceId::const_new::<777>()))
    );
    assert_eq!(ds.next_timer_deadline(), None);
    assert!(
        ds.solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
            .unwrap()
            .overlay
            .is_none()
    );
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    assert_eq!(ds.to_layout(), before);
}

#[test]
fn dock_back_rejects_pop_out_with_multiple_roots_atomically() {
    let pop = SurfaceId::const_new::<9>();
    let mut layout = DockLayout::single(DockNode::pane(item(1)));
    layout.surfaces.push(DockSurface::new(
        pop,
        DockRoot::new(RootId::const_new::<2>(), DockNode::pane(item(2))),
    ));
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    ds.add_floating_item(item(3), pop, rect(0.0, 0.0, 200.0, 200.0), None)
        .unwrap();
    let before = ds.to_layout();
    for target in [item(3), item(1)] {
        assert!(matches!(
            ds.dock_back(pop, ds.item_location(target).unwrap().node, DropZone::Right),
            Err(DockError::InvalidMove(_))
        ));
        assert_eq!(ds.to_layout(), before);
    }
    assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
}

#[cfg(feature = "serde")]
#[test]
fn prune_filters_prebound_hidden_keys_from_restored_surfaces() {
    let mut original = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([item(1), item(2), item(3)])),
        DockPolicy::new(),
    )
    .unwrap();
    original.set_item_visibility(item(2), false).unwrap();
    original.set_item_visibility(item(3), false).unwrap();
    let mut keys = ItemKeyMap::new();
    for (id, key) in [(item(1), "main"), (item(2), "plugin"), (item(3), "hidden")] {
        keys.bind(id, key).unwrap();
    }
    let saved = original.save_document(&keys, None).unwrap();
    let report = original
        .load_document_with_policy(saved, &mut keys, UnknownKeyPolicy::Prune, |key| {
            key.as_str() != "plugin"
        })
        .unwrap();
    assert_eq!(report.pruned_keys, [ExternalKey::new("plugin")]);
    assert_eq!(original.all_items(), [item(1), item(3)]);
    assert_eq!(
        original
            .to_layout()
            .hidden_items
            .into_iter()
            .collect::<Vec<_>>(),
        [item(3)]
    );
}

#[cfg(feature = "serde")]
#[test]
fn autosave_uses_committed_dimensions_during_resize() {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::pane(item(1)), DockNode::pane(item(2))],
        )
        .unwrap(),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let mut keys = ItemKeyMap::new();
    keys.bind(item(1), ExternalKey::new("left")).unwrap();
    keys.bind(item(2), ExternalKey::new("right")).unwrap();
    let before = ds.to_layout();
    let before_doc = ds.save_document(&keys, None).unwrap();
    let original = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let splitter = original.all_splitters().next().unwrap();
    let origin = splitter.hit_bounds.center();
    ds.begin_splitter_resize(
        MAIN_SURFACE,
        splitter.id,
        origin,
        bounds,
        LayoutDirection::Ltr,
        &DefaultMetrics,
    )
    .unwrap();
    ds.update_resize(pt(origin.x() + 90.0, origin.y()), &DefaultMetrics)
        .unwrap();
    assert_ne!(
        ds.solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
            .unwrap(),
        original
    );
    assert_eq!(ds.to_layout(), before);
    assert_eq!(ds.save_document(&keys, None).unwrap(), before_doc);
    assert!(ds.cancel_resize());
    assert_eq!(ds.save_document(&keys, None).unwrap(), before_doc);
}

#[cfg(feature = "multiview")]
#[test]
fn provisional_preview_cannot_receive_persistent_mutations_and_hides_on_probe_dropout() {
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let phys = PhysicalRect::new(-1600.0, -200.0, 1200.0, 900.0).unwrap();
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::pane(item(1))),
        DockPolicy::new(),
    )
    .unwrap();
    drag_item(&mut ds, item(1));
    let mut update = local_drag_update(MAIN_SURFACE, bounds.center(), bounds);
    let desktop = DesktopDragInput {
        cursor: PhysicalPoint::new(-350.0, -120.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        viewports: Vec::new(),
        monitors: vec![MonitorWorkArea::physical(
            phys,
            phys,
            ScaleFactor::new(1.5).unwrap(),
            true,
        )],
    };
    update.desktop = Some(desktop.clone());
    let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
    let Some(DragTarget::NativeTearOff {
        surface: preview, ..
    }) = status.target
    else {
        panic!("expected tear-off preview");
    };
    ds.drain_effects();
    let before = ds.to_layout();
    let version = ds.version();
    let source = ds.active_drag_source().unwrap();
    let invalid = DockError::InvalidLayout("cannot target provisional surface");
    let spec = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<200>(), DockNode::pane(item(2))),
        200.0,
    );
    assert_eq!(ds.set_edge_dock(preview, spec), Err(invalid.clone()));
    assert_eq!(
        ds.float_source(source, preview, bounds, None),
        Err(invalid.clone())
    );
    assert_eq!(
        ds.add_floating_item(item(2), preview, bounds, None),
        Err(invalid.clone())
    );
    assert_eq!(
        ds.set_floating_bounds(preview, FloatingId::const_new::<1>(), bounds),
        Err(invalid.clone())
    );
    assert_eq!(
        ds.bring_floating_to_front(preview, FloatingId::const_new::<1>()),
        Err(invalid.clone())
    );
    assert_eq!(
        ds.dock_back(
            preview,
            ds.item_location(item(1)).unwrap().node,
            DropZone::Center
        ),
        Err(invalid.clone())
    );
    assert_eq!(
        ds.record_viewport_bounds(preview, phys),
        Err(invalid.clone())
    );
    assert_eq!(
        ds.request_close(CloseScope::Surface(preview)),
        Err(invalid.clone())
    );
    let bad_hover = DesktopDragInput {
        hovered_surface: Some(preview),
        hovered_local_pos: Some(bounds.center()),
        viewports: vec![ViewportSnapshot {
            window_client_bounds: None,
            desktop_unit_scale: ScaleFactor::new(1.5).unwrap(),
            surface: preview,
            outer_bounds: phys,
            client_bounds: phys,
            logical_bounds: bounds,
            scale_factor: ScaleFactor::new(1.5).unwrap(),
            is_focused: false,
        }],
        ..desktop.clone()
    };
    update.desktop = Some(bad_hover);
    assert_eq!(
        ds.update_drag(&update, &DefaultMetrics),
        Err(invalid.clone())
    );
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::SetSurfaceVisible {
            surface: preview,
            visible: false
        }]
    );
    update.desktop = None;
    update.surface = Some(preview);
    assert_eq!(ds.update_drag(&update, &DefaultMetrics), Err(invalid));
    assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
    update.desktop = Some(desktop);
    let resumed = ds.update_drag(&update, &DefaultMetrics).unwrap();
    assert!(
        matches!(resumed.target, Some(DragTarget::NativeTearOff { surface, .. }) if surface == preview)
    );
    let effects = ds.drain_effects();
    assert_eq!(
        effects[0],
        DockEffect::SetSurfaceVisible {
            surface: preview,
            visible: true
        }
    );
    assert!(
        effects
            .iter()
            .all(|effect| !matches!(effect, DockEffect::CreateProvisionalSurface { .. }))
    );
    update.desktop = None;
    update.surface = None;
    let after_dropout = ds.update_drag(&update, &DefaultMetrics).unwrap();
    assert_eq!(after_dropout.target, None);
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::SetSurfaceVisible {
            surface: preview,
            visible: false
        }]
    );
    ds.update_drag(&update, &DefaultMetrics).unwrap();
    assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
    assert_eq!(ds.commit_drag(), Ok(DragCommitOutcome::NoOp));
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::CloseSurface { surface: preview }]
    );
    assert_eq!(ds.surface_kind(preview), None);
    assert_eq!(ds.to_layout(), before);
    assert_eq!(ds.version(), version);
}

#[cfg(feature = "multiview")]
#[test]
fn desktop_tear_off_with_exhausted_ids_emits_no_preview_effects() {
    let primary = SurfaceId::const_new::<{ u64::MAX }>();
    let layout = DockLayout::new([DockSurface::new(
        primary,
        DockRoot::new(MAIN_ROOT, DockNode::pane(item(1))),
    )])
    .unwrap();
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    drag_item(&mut ds, item(1));
    let mut update = local_drag_update(primary, LogicalPoint::ZERO, rect(0.0, 0.0, 500.0, 400.0));
    update.desktop = Some(DesktopDragInput {
        cursor: PhysicalPoint::new(-100.0, 50.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: Vec::new(),
        viewports: Vec::new(),
    });
    assert_eq!(
        ds.update_drag(&update, &DefaultMetrics),
        Err(DockError::InvalidLayout("identifier space exhausted"))
    );
    assert_eq!(ds.commit_drag(), Ok(DragCommitOutcome::NoOp));
    assert_eq!(ds.surfaces(), [primary]);
    assert_eq!(ds.all_items(), [item(1)]);
    assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
}

#[test]
fn recover_pop_out_preserves_every_root_on_a_custom_primary_surface() {
    let primary = SurfaceId::const_new::<99>();
    let pop = SurfaceId::const_new::<20>();
    let pop_root = RootId::const_new::<30>();
    let new_drawer = RootId::const_new::<31>();
    let shared_drawer = RootId::const_new::<32>();
    let float_root = RootId::const_new::<33>();
    let bounds = rect(20.0, 25.0, 240.0, 200.0);
    for empty_main in [false, true] {
        let mut main = DockSurface::new(primary, DockRoot::new(MAIN_ROOT, DockNode::pane(item(1))))
            .with_edge_dock(EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(RootId::const_new::<2>(), DockNode::pane(item(2))),
                200.0,
            ));
        if empty_main {
            main.main = None;
        }
        let failed = DockSurface::new(
            pop,
            DockRoot::new(pop_root, DockNode::tabs([item(3), item(4)])),
        )
        .with_edge_dock(EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(shared_drawer, DockNode::pane(item(5))),
            200.0,
        ))
        .with_edge_dock(EdgeDockSpec::new(
            DockSide::Bottom,
            DockRoot::new(new_drawer, DockNode::pane(item(6))),
            160.0,
        ))
        .with_floating(FloatingSpec::new(
            FloatingId::const_new::<34>(),
            DockRoot::new(float_root, DockNode::pane(item(7))),
            bounds,
        ));
        let mut ds =
            Dockspace::from_layout(DockLayout::new([main, failed]).unwrap(), DockPolicy::new())
                .unwrap();
        ds.set_item_visibility(item(4), false).unwrap();
        let mut expected = ds.all_items();
        expected.sort_unstable();
        let version = ds.version();
        ds.drain_events();
        ds.policy_mut().locked = true;
        ds.recover_surface_to_primary(pop).unwrap();
        assert_eq!(ds.primary_surface(), primary);
        assert_eq!(ds.surfaces(), [primary]);
        let mut items = ds.all_items();
        items.sort_unstable();
        assert_eq!(items, expected);
        assert_eq!(
            ds.items_in_root(if empty_main { pop_root } else { MAIN_ROOT }),
            if empty_main {
                vec![item(3), item(4)]
            } else {
                vec![item(1), item(3), item(4)]
            }
        );
        assert_eq!(ds.items_in_root(new_drawer), [item(6)]);
        assert_eq!(ds.items_in_root(float_root), [item(7)]);
        assert_eq!(ds.items_in_root(shared_drawer), [] as [ItemId; 0]);
        assert!(!ds.item_location(item(4)).unwrap().visible);
        assert_eq!(
            ds.item_location(item(5)).unwrap().root,
            RootId::const_new::<2>()
        );
        assert_eq!(ds.to_layout().surfaces[0].floating[0].bounds, bounds);
        assert_eq!(
            ds.drain_effects(),
            [DockEffect::CloseSurface { surface: pop }]
        );
        assert_eq!(ds.version(), version + 1);
    }
}

#[test]
fn center_drop_policy_applies_to_guides_tab_slots_and_live_commit() {
    let bounds = rect(0.0, 0.0, 900.0, 600.0);
    for reader_is_tabs in [false, true] {
        let pop = SurfaceId::const_new::<20>();
        let reader = if reader_is_tabs {
            DockNode::central_tabs([item(1)])
        } else {
            DockNode::pane(item(1))
        };
        let layout = DockLayout::new([
            DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, reader)),
            DockSurface::new(
                pop,
                DockRoot::new(RootId::const_new::<2>(), DockNode::pane(item(2))),
            ),
        ])
        .unwrap();
        let class = DockClassId::new("reader");
        let mut ds = Dockspace::from_layout(
            layout,
            DockPolicy::new()
                .with_item_rule(item(1), ItemPolicyRule::default().with_class(class.clone()))
                .with_class_rule(
                    class.clone(),
                    ItemPolicyRule::default().with_allow_center_drop(false),
                ),
        )
        .unwrap();
        ds.policy_mut().allow_contained_floating = false;
        drag_item(&mut ds, item(2));
        let mut update = local_drag_update(MAIN_SURFACE, bounds.center(), bounds);
        if reader_is_tabs {
            update.tab_slot = Some(TabDropSlot {
                surface: MAIN_SURFACE,
                tabs_node: ds.item_location(item(1)).unwrap().node,
                index: 1,
                hovered_tab: None,
            });
        }
        assert_eq!(
            ds.update_drag(&update, &DefaultMetrics).unwrap().target,
            None
        );
        let external = ds
            .update_external_drag(
                MAIN_SURFACE,
                bounds.center(),
                bounds,
                LayoutDirection::Ltr,
                update.tab_slot,
                &DefaultMetrics,
                Duration::ZERO,
            )
            .unwrap();
        assert_eq!(external.target, None);
        ds.clear_external_drag();
        ds.policy_mut()
            .item_rules
            .get_mut(&item(1))
            .unwrap()
            .allow_center_drop = Some(true);
        assert!(
            ds.update_drag(&update, &DefaultMetrics)
                .unwrap()
                .target
                .is_some()
        );
        ds.policy_mut()
            .item_rules
            .get_mut(&item(1))
            .unwrap()
            .allow_center_drop = None;
        assert!(matches!(
            ds.commit_drag(),
            Err(DockError::PolicyRejected(_))
        ));
        assert_eq!(ds.item_location(item(2)).unwrap().surface, pop);
        drag_item(&mut ds, item(2));
        update.tab_slot = None;
        update.local_pos = Some(pt(15.0, 240.0));
        assert!(matches!(
            ds.update_drag(&update, &DefaultMetrics).unwrap().target,
            Some(
                DragTarget::Node {
                    zone: DropZone::Left,
                    ..
                } | DragTarget::RootEdge {
                    side: DockSide::Left,
                    ..
                }
            )
        ));
        assert_eq!(ds.commit_drag(), Ok(DragCommitOutcome::Docked));
        assert_eq!(ds.item_location(item(2)).unwrap().surface, MAIN_SURFACE);
    }
}

#[test]
fn chrome_metrics_receive_surface_root_and_presentation_context() {
    use std::cell::RefCell;

    #[derive(Default)]
    struct Metrics(RefCell<Vec<ContainerChromeQuery>>);
    impl LayoutMetrics for Metrics {
        fn chrome_insets(
            &self,
            query: ContainerChromeQuery,
            _config: &LayoutConfig,
        ) -> ChromeInsets {
            self.0.borrow_mut().push(query);
            ChromeInsets::header(if query.is_zoomed { 44.0 } else { 19.0 })
        }

        fn floating_title_height(
            &self,
            query: FloatingChromeQuery<'_>,
            _config: &LayoutConfig,
        ) -> f64 {
            assert_eq!(query.surface, SurfaceId::const_new::<52>());
            assert_eq!(query.root, RootId::const_new::<54>());
            assert_eq!(query.floating, FloatingId::const_new::<55>());
            assert_eq!(query.title, Some("Inspector"));
            58.0
        }
    }

    let sid = SurfaceId::const_new::<52>();
    let edge_root = RootId::const_new::<53>();
    let float_root = RootId::const_new::<54>();
    let mut root = DockRoot::new(float_root, DockNode::tabs([item(3)]));
    root.title = Some("Inspector".into());
    let layout = DockLayout::new([DockSurface::new(
        sid,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([item(1)])),
    )
    .with_edge_dock(EdgeDockSpec::new(
        DockSide::Right,
        DockRoot::new(edge_root, DockNode::tabs([item(2)])),
        160.0,
    ))
    .with_floating(FloatingSpec::new(
        FloatingId::const_new::<55>(),
        root,
        rect(30.0, 40.0, 260.0, 220.0),
    ))])
    .unwrap();
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let metrics = Metrics::default();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let solved = ds
        .solve(sid, bounds, LayoutDirection::Ltr, &metrics)
        .unwrap();
    let frame = &solved.contained[0];
    assert!((frame.title_bounds.height() - 58.0).abs() < 1e-9);
    assert_eq!(
        frame.title_bounds.max(),
        pt(frame.content_bounds.max().x(), frame.content_bounds.y())
    );
    let queries = metrics.0.take();
    assert!(queries.iter().all(|q| q.surface == sid && !q.is_zoomed));
    for (root, central, floating, edge_dock) in [
        (MAIN_ROOT, true, false, None),
        (edge_root, false, false, Some(DockSide::Right)),
        (float_root, false, true, None),
    ] {
        let mut matches = queries.iter().filter(|q| q.root == root).peekable();
        assert!(matches.peek().is_some());
        assert!(matches.all(|q| q.is_central == central
            && q.is_floating == floating
            && q.edge_dock == edge_dock));
    }
    ds.zoom(sid, ZoomTarget::Root(edge_root)).unwrap();
    ds.solve(sid, bounds, LayoutDirection::Ltr, &metrics)
        .unwrap();
    let zoomed = metrics.0.take();
    assert_ne!(zoomed, [] as [ContainerChromeQuery; 0]);
    assert!(
        zoomed
            .iter()
            .all(|q| q.is_zoomed && q.edge_dock == Some(DockSide::Right) && q.root == edge_root)
    );
}

#[cfg(feature = "motion")]
fn motion_frame(ms: u64) -> MotionFrame {
    MotionFrame {
        now: Duration::from_millis(ms),
        settings: MotionSettings::default(),
        preference: MotionPreference::Full,
    }
}

#[cfg(feature = "motion")]
#[test]
fn animated_tab_panes_preserve_fixed_size_and_all_chrome_insets() {
    struct Metrics;
    impl LayoutMetrics for Metrics {
        fn pane_sizing(&self, id: ItemId) -> PaneSizing {
            if id == item(1) {
                PaneSizing::builder()
                    .fixed_width(180.0)
                    .max_height(220.0)
                    .build()
                    .unwrap()
            } else {
                PaneSizing::default()
            }
        }

        fn chrome_insets(&self, _: ContainerChromeQuery, _: &LayoutConfig) -> ChromeInsets {
            ChromeInsets {
                header_height: 22.0,
                left: 7.0,
                right: 13.0,
                top: 5.0,
                bottom: 11.0,
            }
        }
    }

    for mode in [MotionPreference::Full, MotionPreference::Reduced] {
        for off in [false, true] {
            let main = DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::tabs([item(1)]), DockNode::tabs([item(2)])],
            )
            .unwrap();
            let mut ds =
                Dockspace::from_layout(DockLayout::single(main), DockPolicy::new()).unwrap();
            let bounds = rect(30.0, 55.0, 830.0, 480.0);
            let dir = LayoutDirection::Ltr;
            let metrics = Metrics;
            let frame = |ms| {
                let mut frame = motion_frame(ms);
                frame.preference = mode;
                if off {
                    frame.settings.mode = MotionMode::Off;
                }
                frame
            };
            let first = ds
                .solve_frame_animated(MAIN_SURFACE, bounds, dir, &metrics, Some(frame(0)))
                .unwrap();
            assert_eq!(
                first,
                ds.solve(MAIN_SURFACE, bounds, dir, &metrics).unwrap()
            );
            let a = ds.item_location(item(1)).unwrap().node;
            let b = ds.item_location(item(2)).unwrap().node;
            ds.swap_nodes(a, b).unwrap();
            let start = ds
                .solve_frame_animated(MAIN_SURFACE, bounds, dir, &metrics, Some(frame(10)))
                .unwrap();
            let mid = ds
                .solve_frame_animated(MAIN_SURFACE, bounds, dir, &metrics, Some(frame(60)))
                .unwrap();
            let target = ds.solve(MAIN_SURFACE, bounds, dir, &metrics).unwrap();
            if mode == MotionPreference::Full && !off {
                assert!(start.motion_active && mid.motion_active);
                assert!(
                    start.all_splitters().all(|sp| !sp.operable)
                        && mid.all_junctions().next().is_none()
                );
                assert_ne!(mid.node_bounds(a), start.node_bounds(a));
                assert_ne!(mid.node_bounds(a), target.node_bounds(a));
            } else {
                assert_eq!(mid, target);
            }
            for solved in [first, start, mid] {
                let pane = solved
                    .all_panes()
                    .find(|pane| pane.item == item(1))
                    .unwrap();
                let tabs = solved.all_tabs().find(|tabs| tabs.node == a).unwrap();
                assert_eq!(solved.node_bounds(a), Some(tabs.bounds));
                let outer = tabs.bounds;
                let header = rect(outer.x() + 7.0, outer.y() + 5.0, outer.width() - 20.0, 22.0);
                assert_eq!(tabs.header_bounds, Some(header));
                assert_eq!(
                    tabs.content_bounds,
                    rect(
                        header.x(),
                        header.max().y(),
                        header.width(),
                        outer.height() - 38.0
                    )
                );
                assert_eq!(
                    pane.layout_bounds,
                    rect(header.x(), header.max().y(), 180.0, 220.0)
                );
                assert_eq!(
                    pane.clip_bounds,
                    pane.layout_bounds.clamp_to(solved.main_bounds)
                );
            }
            assert_eq!(
                ds.solve_frame_animated(MAIN_SURFACE, bounds, dir, &metrics, Some(frame(1000)))
                    .unwrap(),
                target
            );
        }
    }
}

#[cfg(feature = "motion")]
#[test]
fn animated_nested_panes_remain_clipped_to_their_parent_content() {
    struct Metrics;
    impl LayoutMetrics for Metrics {
        fn pane_sizing(&self, id: ItemId) -> PaneSizing {
            if id == item(1) || id == item(2) {
                PaneSizing::builder().fixed_width(300.0).build().unwrap()
            } else {
                PaneSizing::default()
            }
        }
    }

    let nested = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(item(1)), DockNode::pane(item(2))],
    )
    .unwrap();
    let tabs = DockNode::composed_tabs([TabDecl::Layout {
        title: "Nested".into(),
        node: Box::new(nested),
    }]);
    let main = DockNode::equal_split(Axis::Vertical, [tabs, DockNode::pane(item(3))]).unwrap();
    let mut ds = Dockspace::from_layout(DockLayout::single(main), DockPolicy::new()).unwrap();
    ds.config_mut().tabs_chrome = ChromeInsets {
        header_height: 24.0,
        left: 10.0,
        right: 30.0,
        top: 8.0,
        bottom: 12.0,
    };
    let bounds = rect(20.0, 40.0, 400.0, 600.0);
    let dir = LayoutDirection::Ltr;
    let first = ds
        .solve_frame_animated(MAIN_SURFACE, bounds, dir, &Metrics, Some(motion_frame(0)))
        .unwrap();
    let parent = first.all_tabs().next().unwrap().node;
    ds.swap_nodes(parent, ds.item_location(item(3)).unwrap().node)
        .unwrap();
    for ms in [10, 60, 1000] {
        let frame = ds
            .solve_frame_animated(MAIN_SURFACE, bounds, dir, &Metrics, Some(motion_frame(ms)))
            .unwrap();
        let tabs = frame.all_tabs().find(|tabs| tabs.node == parent).unwrap();
        let pane = frame.all_panes().find(|pane| pane.item == item(2)).unwrap();
        assert_eq!(pane.layout_bounds.width(), 300.0);
        assert!(pane.layout_bounds.max().x() > tabs.content_clip.max().x());
        assert_eq!(
            pane.clip_bounds,
            pane.layout_bounds.clamp_to(tabs.content_clip)
        );
    }
}

#[cfg(feature = "motion")]
#[test]
fn edge_dock_animation_partitions_the_surface_and_keeps_content_until_closed() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let surface = DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::pane(item(1))),
        )
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([item(2)])),
                240.0,
            )
            .with_collapsed_strip(20.0),
        )
        .with_edge_dock(EdgeDockSpec::new(
            DockSide::Top,
            DockRoot::new(RootId::const_new::<3>(), DockNode::pane(item(3))),
            100.0,
        ));
        let mut ds =
            Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::new()).unwrap();
        let bounds = rect(50.0, 40.0, 880.0, 620.0);
        let first = ds
            .solve_frame_animated(
                MAIN_SURFACE,
                bounds,
                direction,
                &DefaultMetrics,
                Some(motion_frame(0)),
            )
            .unwrap();
        assert!(
            ds.set_edge_dock_open(MAIN_SURFACE, DockSide::Left, false)
                .unwrap()
        );
        let start = ds
            .solve_frame_animated(
                MAIN_SURFACE,
                bounds,
                direction,
                &DefaultMetrics,
                Some(motion_frame(10)),
            )
            .unwrap();
        assert_eq!(start.main_bounds, first.main_bounds);
        let mid = ds
            .solve_frame_animated(
                MAIN_SURFACE,
                bounds,
                direction,
                &DefaultMetrics,
                Some(motion_frame(60)),
            )
            .unwrap();
        assert!(mid.motion_active);
        let left = &mid.edge_docks[0];
        let top = &mid.edge_docks[1];
        assert!(left.open && left.tree.is_some());
        assert!(left.bounds.width() > 20.0 && left.bounds.width() < 240.0);
        assert_eq!(top.bounds.x(), mid.main_bounds.x());
        assert_eq!(top.bounds.max().x(), mid.main_bounds.max().x());
        assert_eq!(top.bounds.max().y(), mid.main_bounds.y());
        match direction {
            LayoutDirection::Ltr => {
                assert!((left.bounds.max().x() - mid.main_bounds.x()).abs() < 1e-9);
            }
            LayoutDirection::Rtl => {
                assert!((left.bounds.x() - mid.main_bounds.max().x()).abs() < 1e-9);
            }
        }
        assert!(
            left.tree
                .as_ref()
                .unwrap()
                .panes
                .iter()
                .all(|pane| pane.clip_bounds == pane.clip_bounds.clamp_to(left.bounds))
        );
        let closed = ds
            .solve_frame_animated(
                MAIN_SURFACE,
                bounds,
                direction,
                &DefaultMetrics,
                Some(motion_frame(300)),
            )
            .unwrap();
        assert_eq!(
            closed,
            ds.solve(MAIN_SURFACE, bounds, direction, &DefaultMetrics)
                .unwrap()
        );
        assert!(!closed.edge_docks[0].open && closed.edge_docks[0].tree.is_none());
        ds.toggle_edge_dock(MAIN_SURFACE, DockSide::Left).unwrap();
        ds.solve_frame_animated(
            MAIN_SURFACE,
            bounds,
            direction,
            &DefaultMetrics,
            Some(motion_frame(310)),
        )
        .unwrap();
        let opening = ds
            .solve_frame_animated(
                MAIN_SURFACE,
                bounds,
                direction,
                &DefaultMetrics,
                Some(motion_frame(360)),
            )
            .unwrap();
        assert!(opening.motion_active && opening.edge_docks[0].open);
        assert!(
            opening.edge_docks[0].bounds.width() > 20.0
                && opening.edge_docks[0].bounds.width() < 240.0
        );
    }
}

#[cfg(feature = "motion")]
#[test]
fn motion_cache_rebases_hidden_nodes_changed_bounds_and_missing_frames() {
    let initial = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(item(1)), DockNode::pane(item(2))],
    )
    .unwrap();
    let mut ds = Dockspace::from_layout(DockLayout::single(initial), DockPolicy::new()).unwrap();
    let sid = MAIN_SURFACE;
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let dir = LayoutDirection::Ltr;
    let m = &DefaultMetrics;
    let first = ds
        .solve_frame_animated(sid, bounds, dir, m, Some(motion_frame(0)))
        .unwrap();
    let a = ds.item_location(item(1)).unwrap().node;
    let b = ds.item_location(item(2)).unwrap().node;
    ds.set_item_visibility(item(1), false).unwrap();
    ds.solve_frame_animated(sid, bounds, dir, m, Some(motion_frame(10)))
        .unwrap();
    ds.swap_nodes(a, b).unwrap();
    ds.set_item_visibility(item(1), true).unwrap();
    let resumed = ds
        .solve_frame_animated(sid, bounds, dir, m, Some(motion_frame(50)))
        .unwrap();
    assert_eq!(
        resumed.node_bounds(a),
        ds.solve(sid, bounds, dir, m).unwrap().node_bounds(a)
    );
    assert_ne!(resumed.node_bounds(a), first.node_bounds(a));
    ds.swap_nodes(a, b).unwrap();
    assert!(
        ds.solve_frame_animated(sid, bounds, dir, m, Some(motion_frame(70)))
            .unwrap()
            .motion_active
    );
    let target = ds.solve(sid, bounds, dir, m).unwrap();
    assert_eq!(
        ds.clone()
            .solve_frame_animated(sid, bounds, dir, m, None)
            .unwrap(),
        target
    );
    assert_eq!(ds.solve_frame(sid, bounds, dir, m).unwrap(), target);
    assert_eq!(
        ds.solve_frame_animated(sid, bounds, dir, m, Some(motion_frame(80)))
            .unwrap(),
        target
    );

    ds.zoom(sid, ZoomTarget::Node(a)).unwrap();
    ds.solve_frame_animated(sid, bounds, dir, m, Some(motion_frame(90)))
        .unwrap();
    let larger = rect(40.0, 30.0, 1000.0, 700.0);
    ds.solve_frame_animated(sid, larger, dir, m, Some(motion_frame(100)))
        .unwrap();
    ds.unzoom(sid).unwrap();
    let drawn = ds
        .solve_frame_animated(sid, larger, dir, m, Some(motion_frame(110)))
        .unwrap();
    assert_eq!(
        drawn.node_bounds(b),
        ds.solve(sid, larger, dir, m).unwrap().node_bounds(b)
    );
    ds.settle_motion();
    assert_eq!(
        ds.solve_frame_animated(sid, larger, dir, m, Some(motion_frame(112)))
            .unwrap(),
        ds.solve(sid, larger, dir, m).unwrap()
    );
}

#[cfg(feature = "motion")]
#[test]
fn resize_commit_and_cancel_settle_even_without_a_final_preview_frame() {
    let main = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::tabs([item(1)]), DockNode::pane(item(2))],
    )
    .unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let dir = LayoutDirection::Ltr;
    let m = &DefaultMetrics;
    for commit in [false, true] {
        let mut ds =
            Dockspace::from_layout(DockLayout::single(main.clone()), DockPolicy::new()).unwrap();
        let initial = ds
            .solve_frame_animated(MAIN_SURFACE, bounds, dir, m, Some(motion_frame(0)))
            .unwrap();
        let splitter = initial.all_splitters().next().unwrap();
        let start = splitter.hit_bounds.center();
        ds.begin_splitter_resize(MAIN_SURFACE, splitter.id, start, bounds, dir, m)
            .unwrap();
        assert_eq!(
            ds.active_resize_target(),
            Some(ActiveResizeTarget::Splitter(splitter.id))
        );
        ds.update_resize(pt(start.x() + 70.0, start.y()), m)
            .unwrap();
        let preview = ds.solve(MAIN_SURFACE, bounds, dir, m).unwrap();
        assert_ne!(preview, initial);
        if commit {
            ds.commit_resize().unwrap();
        } else {
            assert_eq!(
                ds.solve_frame_animated(MAIN_SURFACE, bounds, dir, m, Some(motion_frame(10)))
                    .unwrap(),
                preview
            );
            assert!(ds.cancel_resize());
        }
        assert_eq!(ds.active_resize_target(), None);
        assert_eq!(
            ds.solve_frame_animated(MAIN_SURFACE, bounds, dir, m, Some(motion_frame(20)))
                .unwrap(),
            if commit { preview } else { initial }
        );
    }
}

#[cfg(feature = "motion")]
#[test]
fn edge_and_floating_resize_previews_are_transient_and_settle_on_release() {
    let surface = MAIN_SURFACE;
    let dir = LayoutDirection::Ltr;
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let floating = FloatingId::const_new::<20>();
    let layout = DockLayout::new([DockSurface::new(
        surface,
        DockRoot::new(MAIN_ROOT, DockNode::pane(item(1))),
    )
    .with_edge_dock(EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<2>(), DockNode::pane(item(2))),
        200.0,
    ))
    .with_floating(FloatingSpec::new(
        floating,
        DockRoot::new(RootId::const_new::<3>(), DockNode::pane(item(3))),
        rect(260.0, 90.0, 280.0, 240.0),
    ))])
    .unwrap();
    let metrics = &DefaultMetrics;
    for commit in [false, true] {
        for gesture in 0..3 {
            let mut ds = Dockspace::from_layout(layout.clone(), DockPolicy::new()).unwrap();
            let initial = ds
                .solve_frame_animated(surface, bounds, dir, metrics, Some(motion_frame(0)))
                .unwrap();
            let before = ds.to_layout();
            let target = if gesture == 0 {
                let origin = initial.edge_docks[0].resize_handle.unwrap().center();
                ds.begin_edge_dock_resize(surface, DockSide::Left, origin, bounds, dir, metrics)
                    .unwrap();
                ds.update_resize(pt(origin.x() + 75.0, origin.y()), metrics)
                    .unwrap();
                ActiveResizeTarget::EdgeDock {
                    surface,
                    side: DockSide::Left,
                }
            } else {
                let origin = initial.contained[0].title_bounds.center();
                if gesture == 1 {
                    ds.begin_floating_move(surface, floating, origin).unwrap();
                } else {
                    ds.begin_floating_resize(surface, floating, ResizeEdge::BottomRight, origin)
                        .unwrap();
                }
                ds.update_resize(pt(origin.x() + 80.0, origin.y() + 40.0), metrics)
                    .unwrap();
                ActiveResizeTarget::Floating { surface, floating }
            };
            assert_eq!(ds.active_resize_target(), Some(target));
            assert_eq!(ds.to_layout(), before);
            assert_eq!(
                ds.edge_dock_size(surface, DockSide::Left),
                Some(before.surfaces[0].edge_docks[0].size)
            );
            assert_eq!(
                ds.floating_bounds(surface, floating),
                Some(before.surfaces[0].floating[0].bounds)
            );
            let preview = ds.solve(surface, bounds, dir, metrics).unwrap();
            assert_ne!(preview, initial);
            if commit {
                assert!(ds.commit_resize().unwrap());
                assert_ne!(ds.to_layout(), before);
            } else {
                assert_eq!(
                    ds.solve_frame_animated(surface, bounds, dir, metrics, Some(motion_frame(10)))
                        .unwrap(),
                    preview
                );
                assert!(ds.cancel_resize());
                assert_eq!(ds.to_layout(), before);
            }
            assert_eq!(ds.active_resize_target(), None);
            assert_eq!(
                ds.solve_frame_animated(surface, bounds, dir, metrics, Some(motion_frame(20)))
                    .unwrap(),
                if commit { preview } else { initial }
            );
        }
    }
}

#[test]
fn top_outer_root_guide_clears_all_top_edge_tab_headers() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::tabs([item(1)]), DockNode::tabs([item(2)])],
            )
            .unwrap(),
        ),
        DockPolicy::new(),
    )
    .unwrap();
    let mut metrics = CustomMetrics::default();
    metrics
        .item_header_heights
        .extend([(item(1), 32.0), (item(2), 40.0)]);
    let bounds = rect(20.0, 30.0, 800.0, 600.0);
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let solved = ds.solve(MAIN_SURFACE, bounds, direction, &metrics).unwrap();
        let preview = ds
            .update_external_drag(
                MAIN_SURFACE,
                pt(120.0, 180.0),
                bounds,
                direction,
                None,
                &metrics,
                Duration::ZERO,
            )
            .unwrap();
        let pill = preview
            .overlay
            .guide_clusters
            .iter()
            .find(|cluster| cluster.scope == GuideClusterScope::OuterRoot(MAIN_ROOT))
            .and_then(|cluster| {
                cluster
                    .buttons
                    .iter()
                    .find(|button| button.zone == DropZone::Top)
            })
            .unwrap();
        for tabs in &solved.main.unwrap().tabs {
            let header = tabs.header_bounds.unwrap();
            assert!(
                pill.bounds.y() > header.max().y(),
                "the top pill must clear {header:?}"
            );
            assert!(pill.bounds.intersect(header).is_none());
        }
        let hit = ds
            .update_external_drag(
                MAIN_SURFACE,
                pill.bounds.center(),
                bounds,
                direction,
                None,
                &metrics,
                Duration::ZERO,
            )
            .unwrap();
        let target = hit.target.unwrap();
        assert_eq!(target.root, Some(MAIN_ROOT));
        assert_eq!(target.zone, DropZone::Top);
    }
}

#[test]
fn outer_guides_remain_disjoint_and_hittable_with_inset_and_nested_headers() {
    for (width, height, nested, inset, expect_top) in [
        (800.0, 12.0, false, 5.0, false),
        (800.0, 60.0, false, 5.0, true),
        (800.0, 70.0, false, 9.0, true),
        (800.0, 60.0, true, 5.0, false),
        (800.0, 70.0, true, 5.0, false),
        (800.0, 200.0, true, 7.0, true),
        (24.0, 110.0, false, 5.0, true),
        (44.0, 120.0, true, 6.0, true),
    ] {
        let mut root = DockNode::tabs([item(1), item(2)]);
        if nested {
            root = DockNode::composed_tabs([
                TabDecl::Layout {
                    title: "Nested".into(),
                    node: Box::new(root),
                },
                item(3).into(),
            ]);
        }
        let mut ds = Dockspace::from_layout(DockLayout::single(root), DockPolicy::new()).unwrap();
        ds.config_mut().tabs_chrome = ChromeInsets {
            top: inset,
            ..ChromeInsets::header(32.0)
        };
        let bounds = rect(20.0, 30.0, width, height);
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let solved = ds
                .solve(MAIN_SURFACE, bounds, direction, &DefaultMetrics)
                .unwrap();
            let headers: Vec<_> = solved
                .all_tabs()
                .filter_map(|tabs| tabs.header_bounds)
                .collect();
            assert_eq!(headers.len(), if nested { 2 } else { 1 });
            let mut preview_at = |point| {
                ds.update_external_drag(
                    MAIN_SURFACE,
                    point,
                    bounds,
                    direction,
                    None,
                    &DefaultMetrics,
                    Duration::ZERO,
                )
                .unwrap()
            };
            let preview = preview_at(bounds.center());
            let outer = preview
                .overlay
                .guide_clusters
                .iter()
                .find(|cluster| cluster.scope == GuideClusterScope::OuterRoot(MAIN_ROOT))
                .map_or(&[][..], |cluster| cluster.buttons.as_slice());
            assert_eq!(
                outer.iter().any(|btn| btn.zone == DropZone::Top),
                expect_top
            );
            if height >= 200.0 {
                assert_eq!(outer.len(), 4);
            }
            for (index, button) in outer.iter().enumerate() {
                assert!(button.enabled);
                assert_eq!(button.bounds.intersect(bounds), Some(button.bounds));
                assert_eq!(
                    button.physical_side,
                    button.zone.side().map(|side| side.physical(direction))
                );
                assert!(
                    headers
                        .iter()
                        .all(|header| button.bounds.intersect(*header).is_none()),
                    "{width}x{height} {direction:?} overlaps a header: {button:?}"
                );
                if button.zone == DropZone::Top {
                    assert!(
                        headers
                            .iter()
                            .all(|header| button.bounds.y() >= header.max().y())
                    );
                }
                assert!(
                    outer[index + 1..]
                        .iter()
                        .all(|other| button.bounds.intersect(other.bounds).is_none()),
                    "{width}x{height} {direction:?} overlaps another outer guide: {button:?}"
                );
                let target = preview_at(button.bounds.center()).target.unwrap();
                assert_eq!(target.root, Some(MAIN_ROOT));
                assert_eq!(target.zone, button.zone);
            }
        }
    }
}

#[test]
fn single_tab_floating_chrome_yields_to_its_title_bar_until_a_second_tab_is_added() {
    let mut layout = DockLayout::single(DockNode::tabs([item(1)]));
    layout.surfaces[0].floating.push(FloatingSpec::new(
        FloatingId::const_new::<9>(),
        DockRoot::new(RootId::const_new::<99>(), DockNode::tabs([item(2)])),
        rect(100.0, 100.0, 300.0, 200.0),
    ));
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let solve = |ds: &Dockspace| {
        ds.solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
            .unwrap()
    };
    let single = &solve(&ds).contained[0].tree.tabs[0];
    assert!(single.header_bounds.is_none());
    ds.policy_mut().auto_hide_single_floating_tab_bar = false;
    assert!(solve(&ds).contained[0].tree.tabs[0].header_bounds.is_some());
    *ds.policy_mut() = DockPolicy::new().with_auto_hide_single_floating_tab_bar(true);

    let title_height = ds.config().floating_title_height;
    for height in [0.0, -1.0] {
        ds.config_mut().floating_title_height = height;
        let frame = &solve(&ds).contained[0];
        assert!(frame.title_bounds.height() <= 0.0);
        assert!(frame.tree.tabs[0].header_bounds.is_some());
    }
    ds.config_mut().floating_title_height = title_height;
    ds.zoom(MAIN_SURFACE, ZoomTarget::Root(single.root))
        .unwrap();
    let zoomed = solve(&ds);
    assert_eq!(zoomed.contained, [] as [SolvedFloating; 0]);
    assert!(zoomed.main.unwrap().tabs[0].header_bounds.is_some());
    ds.unzoom(MAIN_SURFACE).unwrap();

    ds.zoom(MAIN_SURFACE, ZoomTarget::Node(single.node))
        .unwrap();
    assert!(solve(&ds).main.unwrap().tabs[0].header_bounds.is_some());
    ds.unzoom(MAIN_SURFACE).unwrap();

    ds.add_item(item(3), single.node, DropZone::Center, None)
        .unwrap();
    assert!(solve(&ds).contained[0].tree.tabs[0].header_bounds.is_some());
    ds.split_tab(single.node, item(3).into(), DropZone::Right)
        .unwrap();
    let solved = solve(&ds);
    let children = &solved.contained[0].tree.tabs;
    assert_eq!(children.len(), 2);
    assert!(children.iter().all(|tabs| tabs.header_bounds.is_some()));
}

#[cfg(feature = "serde")]
#[test]
fn floating_tab_bar_policy_defaults_for_old_json_and_preserves_opt_out() {
    let mut legacy = serde_json::to_value(DockPolicy::new()).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("auto_hide_single_floating_tab_bar");
    let restored: DockPolicy = serde_json::from_value(legacy).unwrap();
    assert!(restored.auto_hide_single_floating_tab_bar);
    let opt_out = restored.with_auto_hide_single_floating_tab_bar(false);
    let saved = serde_json::to_string(&opt_out).unwrap();
    assert_eq!(serde_json::from_str::<DockPolicy>(&saved).unwrap(), opt_out);
}

#[test]
fn drag_preview_and_tab_gap_report_their_target_paint_layer() {
    let back = FloatingId::const_new::<4>();
    let front = FloatingId::const_new::<5>();
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([item(1), item(2)])),
    )
    .with_floating(FloatingSpec::new(
        back,
        DockRoot::new(RootId::const_new::<4>(), DockNode::tabs([item(3), item(4)])),
        rect(120.0, 110.0, 340.0, 300.0),
    ))
    .with_floating(FloatingSpec::new(
        front,
        DockRoot::new(RootId::const_new::<5>(), DockNode::tabs([item(5)])),
        rect(320.0, 180.0, 360.0, 300.0),
    ));
    let mut ds =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::new()).unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    drag_item(&mut ds, item(2));
    for (position, layer) in [
        // Hit the exposed outer pill. The local compass is entirely behind the frames.
        (pt(12.0, 300.0), None),
        (pt(210.0, 210.0), Some(back)),
        (pt(410.0, 270.0), Some(front)),
    ] {
        let update = local_drag_update(MAIN_SURFACE, position, bounds);
        assert!(
            ds.update_drag(&update, &DefaultMetrics)
                .unwrap()
                .target
                .is_some()
        );
        let overlay = ds
            .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
            .unwrap()
            .overlay
            .unwrap();
        assert!(overlay.drop_allowed);
        assert!(overlay.drop_preview.is_some());
        assert_eq!(overlay.target_floating(), layer);
    }
    let back_node = ds.item_location(item(3)).unwrap().node;
    let mut update = local_drag_update(MAIN_SURFACE, pt(210.0, 145.0), bounds);
    let tab_slot = TabDropSlot {
        surface: MAIN_SURFACE,
        tabs_node: back_node,
        index: 1,
        hovered_tab: Some(item(4).into()),
    };
    update.tab_slot = Some(tab_slot);
    ds.update_drag(&update, &DefaultMetrics).unwrap();
    let overlay = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap()
        .overlay
        .unwrap();
    assert_eq!(overlay.target_floating(), Some(back));
    assert_eq!(overlay.tab_gap.unwrap().tabs_node, back_node);
    assert!(overlay.drop_preview.is_none());
    ds.cancel_drag();
    let preview = ds
        .update_external_drag(
            MAIN_SURFACE,
            update.local_pos.unwrap(),
            bounds,
            update.direction,
            Some(tab_slot),
            &DefaultMetrics,
            Duration::ZERO,
        )
        .unwrap();
    assert!(preview.overlay.drop_allowed && preview.overlay.is_external_drag);
    assert_eq!(preview.overlay.target_floating(), Some(back));
    assert_eq!(preview.overlay.tab_gap.unwrap().tabs_node, back_node);
    assert_eq!(
        preview.overlay.hovered_tab_dwell,
        Some(TabDwellIndicator {
            tabs_node: back_node,
            tab: item(4).into(),
            progress: 0.0
        })
    );
    #[cfg(feature = "motion")]
    for (millis, progress, motion_active) in [(200, 0.5_f32, true), (500, 1.0, false)] {
        let layout = ds
            .solve_frame_animated(
                MAIN_SURFACE,
                bounds,
                update.direction,
                &DefaultMetrics,
                Some(motion_frame(millis)),
            )
            .unwrap();
        assert_eq!(layout.motion_active, motion_active);
        let overlay = layout.overlay.unwrap();
        assert_eq!(overlay.target_floating(), Some(back));
        assert_eq!(
            overlay.hovered_tab_dwell.unwrap().progress.to_bits(),
            progress.to_bits()
        );
    }
    assert!(ds.poll_timers(Duration::from_millis(500)));
    assert!(
        ds.solve(MAIN_SURFACE, bounds, update.direction, &DefaultMetrics)
            .unwrap()
            .overlay
            .unwrap()
            .hovered_tab_dwell
            .is_none()
    );
    assert!(ds.item_location(item(4)).unwrap().active);
}

#[test]
fn drag_overlays_distinguish_rejections_from_valid_floating_and_docking_targets() {
    let layout = DockLayout::single(DockNode::tabs([item(1), item(2)]));
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let mut update = local_drag_update(MAIN_SURFACE, bounds.center(), bounds);
    update.modifiers.suppress_docking = true;
    drag_item(&mut ds, item(2));
    let overlay = |ds: &Dockspace| {
        ds.solve(MAIN_SURFACE, bounds, update.direction, &DefaultMetrics)
            .unwrap()
            .overlay
            .unwrap()
    };
    let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
    assert!(matches!(
        status.target,
        Some(DragTarget::ContainedFloat { .. })
    ));
    assert!(overlay(&ds).drop_allowed);
    assert!(overlay(&ds).floating_preview.is_some());
    assert!(overlay(&ds).target_floating().is_none());

    ds.policy_mut()
        .item_rules
        .insert(item(2), ItemPolicyRule::default().with_floatable(false));
    assert!(
        ds.update_drag(&update, &DefaultMetrics)
            .unwrap()
            .target
            .is_none()
    );
    assert!(!overlay(&ds).drop_allowed);
    assert!(overlay(&ds).floating_preview.is_none());

    ds.cancel_drag();
    ds.policy_mut().locked = true;
    let external = ds
        .update_external_drag(
            MAIN_SURFACE,
            bounds.center(),
            bounds,
            update.direction,
            None,
            &DefaultMetrics,
            Duration::ZERO,
        )
        .unwrap();
    assert_eq!(external.target, None);
    assert!(!external.overlay.drop_allowed);
    assert_eq!(external.overlay, overlay(&ds));
    assert!(SolvedOverlay::default().drop_allowed);
}

#[test]
fn responsive_drop_guides_never_overlap_outer_root_pills_or_overflow_narrow_panes() {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::central_tabs([item(1)]), DockNode::tabs([item(2)])],
        )
        .unwrap(),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let narrow_surface = rect(0.0, 0.0, 240.0, 88.0);
    let solved = ds
        .solve(
            MAIN_SURFACE,
            narrow_surface,
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    let target_pane = solved
        .all_panes()
        .find(|p| p.item == item(1))
        .unwrap()
        .layout_bounds;
    drag_item(&mut ds, item(2));
    let update = local_drag_update(MAIN_SURFACE, target_pane.center(), narrow_surface);
    ds.update_drag(&update, &DefaultMetrics).unwrap();
    let with_overlay = ds
        .solve(
            MAIN_SURFACE,
            narrow_surface,
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    let overlay = with_overlay.overlay.expect("overlay");
    let local = overlay
        .guide_clusters
        .iter()
        .find(|c| matches!(c.scope, GuideClusterScope::LocalNode(_)))
        .expect("local cluster");
    let outer = overlay
        .guide_clusters
        .iter()
        .find(|c| matches!(c.scope, GuideClusterScope::OuterRoot(_)))
        .expect("outer cluster");
    for lb in &local.buttons {
        assert!(
            lb.bounds.x() >= narrow_surface.x() - 0.5
                && lb.bounds.y() >= narrow_surface.y() - 0.5
                && lb.bounds.max().x() <= narrow_surface.max().x() + 0.5
                && lb.bounds.max().y() <= narrow_surface.max().y() + 0.5,
            "local guide {:?} must stay inside surface {:?}",
            lb.bounds,
            narrow_surface
        );
        for ob in &outer.buttons {
            assert!(
                lb.bounds.intersect(ob.bounds).is_none(),
                "local guide {:?} must never overlap outer root pill {:?}",
                lb.bounds,
                ob.bounds
            );
        }
    }
}

#[cfg(feature = "multiview")]
#[test]
fn over_own_chrome_suppresses_tear_off_and_cancels_cleanly() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::central_tabs([item(1), item(2)])),
        DockPolicy::new(),
    )
    .unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    drag_item(&mut ds, item(2));
    let mut update = local_drag_update(MAIN_SURFACE, bounds.center(), bounds);
    update.desktop = Some(DesktopDragInput {
        cursor: PhysicalPoint::new(200.0, 12.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: true,
        monitors: Vec::new(),
        viewports: Vec::new(),
    });
    let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
    assert_eq!(status.target, None);
    assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    assert_eq!(ds.surfaces(), [MAIN_SURFACE]);
}

#[cfg(feature = "multiview")]
#[test]
fn desktop_tear_off_hides_an_existing_preview_if_drag_permission_is_revoked() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([item(1), item(2)])),
        DockPolicy::new(),
    )
    .unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    drag_item(&mut ds, item(2));
    let mut update = local_drag_update(MAIN_SURFACE, bounds.center(), bounds);
    update.desktop = Some(DesktopDragInput {
        cursor: PhysicalPoint::new(900.0, 200.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: Vec::new(),
        viewports: Vec::new(),
    });
    let Some(DragTarget::NativeTearOff { surface, .. }) =
        ds.update_drag(&update, &DefaultMetrics).unwrap().target
    else {
        panic!("expected a provisional tear-off");
    };
    ds.drain_effects();
    for policy in [
        DockPolicy::new().with_item_rule(item(2), ItemPolicyRule::default().with_draggable(false)),
        DockPolicy {
            allow_docking: false,
            ..DockPolicy::new()
        },
    ] {
        let mut rejected = ds.clone();
        *rejected.policy_mut() = policy;
        let status = rejected.update_drag(&update, &DefaultMetrics).unwrap();
        assert_eq!(status.target, None);
        assert_eq!(
            rejected.drain_effects(),
            [DockEffect::SetSurfaceVisible {
                surface,
                visible: false
            }]
        );
        rejected.update_drag(&update, &DefaultMetrics).unwrap();
        assert_eq!(rejected.drain_effects(), []);
        assert_eq!(rejected.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    }
}

#[test]
fn floating_move_clamps_titlebar_reachable_and_dock_floating_back_restores_to_main() {
    let floating_id = FloatingId::const_new::<9>();
    let mut layout = DockLayout::single(DockNode::central_tabs([item(1)]));
    layout.surfaces[0].floating.push(FloatingSpec::new(
        floating_id,
        DockRoot::new(RootId::const_new::<99>(), DockNode::tabs([item(2)])),
        rect(100.0, 100.0, 300.0, 200.0),
    ));
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let _ = ds
        .solve_frame(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();

    ds.begin_floating_move(MAIN_SURFACE, floating_id, pt(150.0, 110.0))
        .unwrap();
    ds.update_resize(pt(150.0, 900.0), &DefaultMetrics).unwrap();
    ds.commit_resize().unwrap();
    let after = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let fl_bounds = after.contained[0].outer_bounds;
    assert!(
        fl_bounds.y() <= bounds.height() - ds.config().floating_title_height + 0.5,
        "floating titlebar must remain reachable inside surface: {fl_bounds:?}"
    );

    ds.dock_floating_back(MAIN_SURFACE, floating_id, None)
        .unwrap();
    let restored = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    assert_eq!(restored.contained, [] as [dockspace::SolvedFloating; 0]);
    assert!(ds.item_location(item(2)).is_some());
}

#[test]
fn small_guide_button_extent_and_ultra_narrow_root_never_panic_or_overlap() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::central_tabs([item(1), item(2)])),
        DockPolicy::new(),
    )
    .unwrap();
    ds.config_mut().guide_button_extent = 14.0;
    let narrow_h = rect(0.0, 0.0, 800.0, 80.0);
    drag_item(&mut ds, item(2));
    let _ = ds
        .update_drag(
            &local_drag_update(MAIN_SURFACE, pt(400.0, 56.0), narrow_h),
            &DefaultMetrics,
        )
        .unwrap();
    ds.cancel_drag();

    // Ultra-narrow 44px main pane: outer pills stay inside root and never overlap local guides.
    ds.config_mut().guide_button_extent = 28.0;
    let ultra_narrow = rect(0.0, 0.0, 44.0, 400.0);
    drag_item(&mut ds, item(2));
    let _ = ds
        .update_drag(
            &local_drag_update(MAIN_SURFACE, pt(22.0, 200.0), ultra_narrow),
            &DefaultMetrics,
        )
        .unwrap();
    let solved = ds
        .solve(
            MAIN_SURFACE,
            ultra_narrow,
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    let overlay = solved.overlay.expect("overlay");
    let mut outer_rects = Vec::new();
    let mut local_rects = Vec::new();
    for cluster in &overlay.guide_clusters {
        for btn in cluster.buttons.iter().filter(|b| b.enabled) {
            assert!(
                btn.bounds.x() >= ultra_narrow.x() - 0.5
                    && btn.bounds.max().x() <= ultra_narrow.max().x() + 0.5
                    && btn.bounds.y() >= ultra_narrow.y() - 0.5
                    && btn.bounds.max().y() <= ultra_narrow.max().y() + 0.5,
                "guide button must stay inside ultra-narrow root: {:?}",
                btn.bounds
            );
            if matches!(cluster.scope, GuideClusterScope::OuterRoot(_)) {
                outer_rects.push(btn.bounds);
            } else {
                local_rects.push(btn.bounds);
            }
        }
    }
    for o in &outer_rects {
        for l in &local_rects {
            assert!(
                o.intersect(*l).is_none(),
                "outer {o:?} must not overlap local {l:?}"
            );
        }
    }
}

#[test]
fn dock_floating_back_honors_allow_center_drop_policy() {
    let floating_id = FloatingId::const_new::<11>();
    let mut layout = DockLayout::single(DockNode::central_tabs([item(1)]));
    layout.surfaces[0].floating.push(FloatingSpec::new(
        floating_id,
        DockRoot::new(RootId::const_new::<101>(), DockNode::tabs([item(2)])),
        rect(100.0, 100.0, 300.0, 200.0),
    ));
    let policy = DockPolicy::new().with_item_rule(
        item(1),
        ItemPolicyRule {
            allow_center_drop: Some(false),
            ..ItemPolicyRule::default()
        },
    );
    let mut ds = Dockspace::from_layout(layout, policy).unwrap();
    let main_tabs = ds.item_location(item(1)).unwrap().node;

    // Explicit DropZone::Center must be rejected cleanly without mutating the floating frame.
    let err = ds
        .dock_floating_back(
            MAIN_SURFACE,
            floating_id,
            Some((main_tabs, DropZone::Center)),
        )
        .expect_err("explicit center dock_floating_back must honor allow_center_drop = false");
    assert!(matches!(err, DockError::PolicyRejected(_)));
    assert_eq!(
        ds.item_location(item(2)).unwrap().root,
        RootId::const_new::<101>()
    );

    // Default target falls back to splitting beside the main tabs instead of merging into them.
    ds.dock_floating_back(MAIN_SURFACE, floating_id, None)
        .unwrap();
    let loc1 = ds.item_location(item(1)).unwrap();
    let loc2 = ds.item_location(item(2)).unwrap();
    assert_eq!(loc2.root, MAIN_ROOT);
    assert_ne!(
        loc1.node, loc2.node,
        "default dock_floating_back must split beside a center-drop-forbidden tab group"
    );
}

#[test]
fn zero_clone_queries_empty_surface_insert_and_item_zoom_contract() {
    let mut layout = DockLayout::single(DockNode::tabs([item(1), item(2)]));
    let fl_id = FloatingId::const_new::<42>();
    let fl_root = RootId::const_new::<420>();
    let fl_rect = rect(80.0, 60.0, 260.0, 180.0);
    layout.surfaces[0].floating.push(FloatingSpec::new(
        fl_id,
        DockRoot::new(fl_root, DockNode::tabs([item(3)])),
        fl_rect,
    ));

    let policy = DockPolicy::single_window()
        .with_close(ClosePolicy::Immediate)
        .with_item_rule(
            item(2),
            ItemPolicyRule {
                zoomable: Some(false),
                ..ItemPolicyRule::default()
            },
        );
    assert!(!policy.allow_multiview);
    assert!(policy.allow_contained_floating);

    let mut ds = Dockspace::from_layout(layout, policy).unwrap();
    assert_eq!(ds.main_root(MAIN_SURFACE), Some(MAIN_ROOT));
    assert_eq!(ds.contained_floatings(MAIN_SURFACE), vec![fl_id]);
    assert_eq!(ds.floating_id_for_root(MAIN_SURFACE, fl_root), Some(fl_id));
    assert_eq!(ds.floating_id_for_root(MAIN_SURFACE, MAIN_ROOT), None);
    assert_eq!(ds.floating_root(MAIN_SURFACE, fl_id), Some(fl_root));
    assert_eq!(ds.floating_bounds(MAIN_SURFACE, fl_id), Some(fl_rect));
    assert_eq!(ds.item_location(item(3)).unwrap().floating, Some(fl_id));
    assert_eq!(ds.item_location(item(1)).unwrap().floating, None);
    assert!(ds.is_item_open(item(1)));
    ds.set_item_visibility(item(1), false).unwrap();
    assert!(!ds.is_item_open(item(1)));
    ds.set_item_visibility(item(1), true).unwrap();
    assert!(ds.is_item_open(item(1)));

    // ZoomTarget::Item honors per-item zoomable=false policy and hides tab bars for zoomed item.
    assert!(matches!(
        ds.zoom(MAIN_SURFACE, ZoomTarget::Item(item(2))),
        Err(DockError::PolicyRejected(_))
    ));
    ds.zoom(MAIN_SURFACE, ZoomTarget::Item(item(1))).unwrap();
    assert_eq!(ds.zoomed(MAIN_SURFACE), Some(ZoomTarget::Item(item(1))));
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let zoomed = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let main = zoomed.main.as_ref().expect("zoomed main tree");
    assert!(
        main.tabs.is_empty(),
        "ZoomTarget::Item must hide the enclosing container's tab bar"
    );
    assert_eq!(main.panes.len(), 1);
    assert_eq!(main.panes[0].item, item(1));
    assert_eq!(main.panes[0].layout_bounds, bounds);
    assert!(ds.item_location(item(1)).unwrap().active);
    assert!(!ds.item_location(item(2)).unwrap().active);

    // Removing the zoomed item auto-unzooms cleanly; removing all main items yields empty surface.
    ds.remove_item(item(1)).unwrap();
    assert_eq!(ds.zoomed(MAIN_SURFACE), None);
    ds.remove_item(item(2)).unwrap();
    assert_eq!(ds.main_root(MAIN_SURFACE), None);

    // `add_item_to_empty_surface` restores main root cleanly and rejects duplicate/non-empty calls.
    let new_tabs = ds
        .add_item_to_empty_surface(item(10), MAIN_SURFACE)
        .unwrap();
    assert!(ds.main_root(MAIN_SURFACE).is_some());
    assert_eq!(ds.item_location(item(10)).unwrap().node, new_tabs);
    assert!(matches!(
        ds.add_item_to_empty_surface(item(11), MAIN_SURFACE),
        Err(DockError::InvalidMove(_))
    ));
    assert!(matches!(
        ds.add_item_to_empty_surface(item(10), MAIN_SURFACE),
        Err(DockError::DuplicateItem(_))
    ));
}

#[cfg(feature = "serde")]
#[test]
fn persistence_typed_schema_version_error_json_slice_and_unbind() {
    use dockspace::{DOCK_DOCUMENT_SCHEMA_VERSION, DockDocument, ExternalKey, ItemKeyMap};

    let mut keys = ItemKeyMap::new();
    keys.bind(item(1), "doc.main").unwrap();
    assert_eq!(
        keys.unbind_item(item(1)),
        Some(ExternalKey::new("doc.main"))
    );
    assert_eq!(keys.id_of(&ExternalKey::new("doc.main")), None);
    keys.bind(item(1), "doc.main").unwrap();
    assert_eq!(
        keys.unbind_key(&ExternalKey::new("doc.main")),
        Some(item(1))
    );
    keys.bind(item(1), "doc.main").unwrap();

    let ds = Dockspace::from_layout(
        DockLayout::single(DockNode::central_tabs([item(1)])),
        DockPolicy::new(),
    )
    .unwrap();
    let mut doc = ds.save_document(&keys, Some(1)).unwrap();
    let json = doc.to_json_pretty().unwrap();
    let from_bytes = DockDocument::from_json_slice(json.as_bytes()).unwrap();
    assert_eq!(from_bytes, doc);

    doc.schema_version = DOCK_DOCUMENT_SCHEMA_VERSION + 99;
    let err = doc.migrate_to_current().unwrap_err();
    assert_eq!(
        err,
        DockError::Persistence(dockspace::PersistenceError::UnsupportedVersion {
            found: DOCK_DOCUMENT_SCHEMA_VERSION + 99,
            supported: DOCK_DOCUMENT_SCHEMA_VERSION,
        })
    );
}

#[test]
fn outer_root_drop_obeys_the_root_tabs_split_policy_in_preview_and_commit() {
    let layout = DockLayout::single(DockNode::central_tabs([item(1), item(2)]));
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    drag_item(&mut ds, item(2));
    let mut sample = local_drag_update(MAIN_SURFACE, bounds.center(), bounds);
    ds.update_drag(&sample, &DefaultMetrics).unwrap();
    let frame = ds
        .solve(MAIN_SURFACE, bounds, sample.direction, &DefaultMetrics)
        .unwrap();
    let left = frame
        .overlay
        .unwrap()
        .guide_clusters
        .into_iter()
        .find(|cluster| cluster.scope == GuideClusterScope::OuterRoot(MAIN_ROOT))
        .unwrap()
        .buttons
        .into_iter()
        .find(|button| button.zone == DropZone::Left)
        .unwrap();
    sample.local_pos = Some(left.bounds.center());
    assert_eq!(
        ds.update_drag(&sample, &DefaultMetrics).unwrap().target,
        Some(DragTarget::RootEdge {
            surface: MAIN_SURFACE,
            root: MAIN_ROOT,
            side: DockSide::Left
        })
    );
    let before = ds.to_layout();
    ds.policy_mut()
        .item_rules
        .insert(item(1), ItemPolicyRule::default().with_allow_split(false));
    assert!(matches!(
        ds.commit_drag(),
        Err(DockError::PolicyRejected(_))
    ));
    assert_eq!(ds.to_layout(), before);
    let updated = ds.update_drag(&sample, &DefaultMetrics).unwrap();
    assert!(!matches!(updated.target, Some(DragTarget::RootEdge { .. })));
    let frame = ds
        .solve(MAIN_SURFACE, bounds, sample.direction, &DefaultMetrics)
        .unwrap();
    assert!(
        frame
            .overlay
            .unwrap()
            .guide_clusters
            .iter()
            .all(|cluster| cluster.scope != GuideClusterScope::OuterRoot(MAIN_ROOT))
    );
}

#[test]
fn policy_allow_split_tab_merge_and_central_center_drop_controls() {
    let bounds = rect(0.0, 0.0, 1000.0, 700.0);

    // 1. allow_split = false (tab-merge-only workspace, like ImGui ConfigDockingNoSplit):
    //    outer root guides are suppressed, directional splits disabled, center merge still works.
    let split_layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([item(1)]), DockNode::tabs([item(2)])],
        )
        .unwrap(),
    );
    let mut ds = Dockspace::from_layout(
        split_layout.clone(),
        DockPolicy::new().with_allow_split(false),
    )
    .unwrap();
    let solved = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let left_bounds = solved.main.as_ref().unwrap().tabs[0].bounds;
    drag_item(&mut ds, item(2));
    // Hovering left edge of left pane must NOT offer a split; it stays Center merge.
    let status = ds
        .update_drag(
            &local_drag_update(
                MAIN_SURFACE,
                pt(left_bounds.x() + 10.0, left_bounds.center().y()),
                bounds,
            ),
            &DefaultMetrics,
        )
        .unwrap();
    assert!(matches!(
        status.target,
        Some(DragTarget::Node {
            zone: DropZone::Center,
            ..
        })
    ));
    let overlay = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap()
        .overlay
        .expect("overlay");
    assert!(
        overlay
            .guide_clusters
            .iter()
            .all(|c| !matches!(c.scope, GuideClusterScope::OuterRoot(_))),
        "allow_split = false must suppress outer root guides"
    );
    assert!(
        overlay.guide_clusters[0]
            .buttons
            .iter()
            .filter(|b| b.zone != DropZone::Center)
            .all(|b| !b.enabled),
        "allow_split = false must disable all directional split guide buttons"
    );
    ds.cancel_drag();

    // 2. allow_tab_merge = false (split-only workspace, like ImGui ConfigDockingNoDockingOver):
    //    cross-container center drop & tab-bar drop are forbidden, while same-bar reorder & splits work.
    let mut ds = Dockspace::from_layout(
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::tabs([item(1), item(3)]),
                    DockNode::tabs([item(2)]),
                ],
            )
            .unwrap(),
        ),
        DockPolicy::new().with_allow_tab_merge(false),
    )
    .unwrap();
    let solved = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let left_tabs = solved.main.as_ref().unwrap().tabs[0].node;
    let left_bounds = solved.main.as_ref().unwrap().tabs[0].bounds;

    // Cross-container drag over left pane center yields no docking target (falls back to float).
    drag_item(&mut ds, item(2));
    let status = ds
        .update_drag(
            &local_drag_update(MAIN_SURFACE, left_bounds.center(), bounds),
            &DefaultMetrics,
        )
        .unwrap();
    assert!(
        !matches!(
            status.target,
            Some(DragTarget::Node {
                zone: DropZone::Center,
                ..
            })
        ),
        "allow_tab_merge = false must forbid center drops"
    );
    // Cross-container tab-bar slot is rejected, but directional split near edge still works.
    let mut cross_slot = local_drag_update(MAIN_SURFACE, pt(left_bounds.x() + 10.0, 10.0), bounds);
    cross_slot.tab_slot = Some(TabDropSlot {
        surface: MAIN_SURFACE,
        tabs_node: left_tabs,
        index: 1,
        hovered_tab: None,
    });
    let status = ds.update_drag(&cross_slot, &DefaultMetrics).unwrap();
    assert!(
        !matches!(status.target, Some(DragTarget::TabGap { .. })),
        "allow_tab_merge = false must reject cross-container TabGap drops"
    );
    ds.cancel_drag();

    // Same-container tab reorder remains permitted when allow_tab_merge = false!
    drag_item(&mut ds, item(1));
    let mut reorder = local_drag_update(MAIN_SURFACE, pt(left_bounds.x() + 80.0, 10.0), bounds);
    reorder.tab_slot = Some(TabDropSlot {
        surface: MAIN_SURFACE,
        tabs_node: left_tabs,
        index: 2,
        hovered_tab: None,
    });
    let status = ds.update_drag(&reorder, &DefaultMetrics).unwrap();
    assert!(matches!(status.target, Some(DragTarget::TabGap { .. })));
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);

    // 3. allow_central_center_drop = false (ImGui NoDockingOverCentralNode):
    //    even an EMPTY central anchor forbids center merge while allowing directional splits!
    let mut layout = DockLayout::single(DockNode::central_tabs([]));
    layout.surfaces[0].floating.push(FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([item(10)])),
        rect(40.0, 40.0, 260.0, 180.0),
    ));
    let mut ds = Dockspace::from_layout(
        layout,
        DockPolicy::new().with_allow_central_center_drop(false),
    )
    .unwrap();
    ds.begin_drag(
        DragSource::Floating(FloatingId::const_new::<1>()),
        pt(20.0, 12.0),
        None,
    )
    .unwrap();
    let center_status = ds
        .update_drag(
            &local_drag_update(MAIN_SURFACE, bounds.center(), bounds),
            &DefaultMetrics,
        )
        .unwrap();
    assert!(
        !matches!(
            center_status.target,
            Some(DragTarget::Node {
                zone: DropZone::Center,
                ..
            })
        ),
        "empty central anchor must reject center drop when allow_central_center_drop = false"
    );
    let edge_status = ds
        .update_drag(
            &local_drag_update(MAIN_SURFACE, pt(60.0, bounds.center().y()), bounds),
            &DefaultMetrics,
        )
        .unwrap();
    assert!(matches!(
        edge_status.target,
        Some(DragTarget::Node {
            zone: DropZone::Left,
            ..
        })
    ));
    ds.cancel_drag();
}

#[test]
fn policy_enforce_class_affinity_isolates_classes_and_honors_allow_unclassed() {
    use dockspace::DockClassId;

    let bounds = rect(0.0, 0.0, 1000.0, 700.0);
    let docs = DockClassId::new("docs");
    let tools = DockClassId::new("tools");
    let strict_tools = DockClassId::new("strict_tools");

    let mut layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::tabs([item(1)]), // docs
                DockNode::tabs([item(2)]), // tools (allows unclassed)
                DockNode::tabs([item(3)]), // strict_tools (forbids unclassed)
            ],
        )
        .unwrap(),
    );
    layout.surfaces[0].floating.push(FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<10>(), DockNode::tabs([item(4)])), // docs
        rect(20.0, 20.0, 220.0, 160.0),
    ));
    layout.surfaces[0].floating.push(FloatingSpec::new(
        FloatingId::const_new::<2>(),
        DockRoot::new(RootId::const_new::<11>(), DockNode::tabs([item(5)])), // unclassed
        rect(260.0, 20.0, 220.0, 160.0),
    ));

    let policy = DockPolicy::new()
        .with_enforce_class_affinity(true)
        .with_class_rule(
            strict_tools.clone(),
            ItemPolicyRule::default().with_allow_unclassed_docking(false),
        )
        .with_item_rule(item(1), ItemPolicyRule::default().with_class(docs.clone()))
        .with_item_rule(item(2), ItemPolicyRule::default().with_class(tools.clone()))
        .with_item_rule(
            item(3),
            ItemPolicyRule::default().with_class(strict_tools.clone()),
        )
        .with_item_rule(item(4), ItemPolicyRule::default().with_class(docs));

    let mut ds = Dockspace::from_layout(layout, policy).unwrap();
    let solved = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let tabs = &solved.main.as_ref().unwrap().tabs;
    let docs_node = tabs[0].node;
    let tools_node = tabs[1].node;
    let strict_node = tabs[2].node;
    let tools_center = tabs[1].bounds.center();
    let docs_center = tabs[0].bounds.center();

    // Dragging a `docs` float over `tools` pane must NOT produce a node target, while over `docs` it does.
    ds.begin_drag(
        DragSource::Floating(FloatingId::const_new::<1>()),
        pt(16.0, 12.0),
        None,
    )
    .unwrap();
    let over_tools = ds
        .update_drag(
            &local_drag_update(MAIN_SURFACE, tools_center, bounds),
            &DefaultMetrics,
        )
        .unwrap();
    assert!(
        !matches!(over_tools.target, Some(DragTarget::Node { .. })),
        "docs item must not dock onto tools container when enforce_class_affinity = true"
    );
    let over_docs = ds
        .update_drag(
            &local_drag_update(MAIN_SURFACE, docs_center, bounds),
            &DefaultMetrics,
        )
        .unwrap();
    assert!(matches!(
        over_docs.target,
        Some(DragTarget::Node {
            node,
            zone: DropZone::Center,
            ..
        }) if node == docs_node
    ));
    ds.cancel_drag();

    // Programmatic dock_floating_back enforces affinity identically:
    // - `docs` float into `tools` node -> PolicyRejected
    assert!(matches!(
        ds.dock_floating_back(
            MAIN_SURFACE,
            FloatingId::const_new::<1>(),
            Some((tools_node, DropZone::Center))
        ),
        Err(DockError::PolicyRejected(_))
    ));
    // - `unclassed` float into `strict_tools` (allow_unclassed_docking = false) -> PolicyRejected
    assert!(matches!(
        ds.dock_floating_back(
            MAIN_SURFACE,
            FloatingId::const_new::<2>(),
            Some((strict_node, DropZone::Center))
        ),
        Err(DockError::PolicyRejected(_))
    ));
    // - `unclassed` float into `tools` (default allow_unclassed_docking = true) -> Ok!
    ds.dock_floating_back(
        MAIN_SURFACE,
        FloatingId::const_new::<2>(),
        Some((tools_node, DropZone::Center)),
    )
    .unwrap();
    assert_eq!(ds.item_location(item(5)).unwrap().node, tools_node);
}

#[test]
fn local_five_way_compass_polar_quadrant_eliminates_diagonal_gap_flicker() {
    let bounds = rect(0.0, 0.0, 1000.0, 700.0);
    let mut ds = Dockspace::from_layout(
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::tabs([item(1)]),
                    DockNode::tabs([item(2), item(3)]),
                ],
            )
            .unwrap(),
        ),
        DockPolicy::new(),
    )
    .unwrap();
    let solved = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let left_bounds = solved.main.as_ref().unwrap().tabs[0].bounds;

    drag_item(&mut ds, item(2));
    // Prime the compass overlay to inspect exact arm positions.
    let _ = ds
        .update_drag(
            &local_drag_update(MAIN_SURFACE, left_bounds.center(), bounds),
            &DefaultMetrics,
        )
        .unwrap();
    let overlay = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap()
        .overlay
        .expect("overlay");
    let local = overlay
        .guide_clusters
        .iter()
        .find(|c| matches!(c.scope, GuideClusterScope::LocalNode(_)))
        .expect("local cluster");
    let center_btn = local
        .buttons
        .iter()
        .find(|b| b.zone == DropZone::Center)
        .unwrap();
    let top_btn = local
        .buttons
        .iter()
        .find(|b| b.zone == DropZone::Top)
        .unwrap();
    let right_btn = local
        .buttons
        .iter()
        .find(|b| b.zone == DropZone::Right)
        .unwrap();

    // Diagonal corner between Top and Right buttons (outside every button rectangle!):
    // Slightly more right than up -> must select Right, never flicker to Center!
    let diag_right = pt(
        right_btn.bounds.center().x() - 2.0,
        top_btn.bounds.center().y() + 8.0,
    );
    assert!(local.buttons.iter().all(|b| !b.bounds.contains(diag_right)));
    let st_r = ds
        .update_drag(
            &local_drag_update(MAIN_SURFACE, diag_right, bounds),
            &DefaultMetrics,
        )
        .unwrap();
    assert!(
        matches!(
            st_r.target,
            Some(DragTarget::Node {
                zone: DropZone::Right,
                ..
            })
        ),
        "diagonal gap biased right must select Right without flickering to Center, got {:?}",
        st_r.target
    );

    // Slightly more up than right -> must switch cleanly to Top!
    let diag_top = pt(
        center_btn.bounds.center().x() + 18.0,
        top_btn.bounds.center().y() + 4.0,
    );
    assert!(local.buttons.iter().all(|b| !b.bounds.contains(diag_top)));
    let st_t = ds
        .update_drag(
            &local_drag_update(MAIN_SURFACE, diag_top, bounds),
            &DefaultMetrics,
        )
        .unwrap();
    assert!(
        matches!(
            st_t.target,
            Some(DragTarget::Node {
                zone: DropZone::Top,
                ..
            })
        ),
        "diagonal gap biased up must select Top without flickering to Center, got {:?}",
        st_t.target
    );
    ds.cancel_drag();
}

#[cfg(feature = "serde")]
#[test]
fn persistence_v4_flat_arena_handles_200_deep_splits_and_50_pane_size_budget() {
    use dockspace::{DOCK_DOCUMENT_SCHEMA_VERSION, DockDocument, ItemKeyMap};

    fn build_balanced(start: u64, count: u64, depth: usize, keys: &mut ItemKeyMap) -> DockNode {
        if count == 1 {
            keys.bind(item(start), format!("pane/{start}")).unwrap();
            return DockNode::tabs([item(start)]);
        }
        let left = count / 2;
        let axis = if depth.is_multiple_of(2) {
            Axis::Horizontal
        } else {
            Axis::Vertical
        };
        DockNode::equal_split(
            axis,
            [
                build_balanced(start, left, depth + 1, keys),
                build_balanced(start + left, count - left, depth + 1, keys),
            ],
        )
        .unwrap()
    }

    // 1. 200-level deep linear split chain (nested JSON would hit serde_json's 128 recursion limit at ~31 splits!).
    let mut keys = ItemKeyMap::new();
    let mut deep = DockNode::pane(item(1));
    keys.bind(item(1), "deep/1").unwrap();
    for i in 2..=201u64 {
        keys.bind(item(i), format!("deep/{i}")).unwrap();
        let axis = if i % 2 == 0 {
            Axis::Horizontal
        } else {
            Axis::Vertical
        };
        deep = DockNode::split(axis, [(deep, 0.4), (DockNode::pane(item(i)), 0.6)]).unwrap();
    }
    let deep_ds = Dockspace::from_layout(DockLayout::single(deep), DockPolicy::new()).unwrap();
    let deep_doc = deep_ds.save_document(&keys, Some(1)).unwrap();
    assert_eq!(deep_doc.schema_version, DOCK_DOCUMENT_SCHEMA_VERSION);
    let compact = deep_doc.to_json().unwrap();
    let pretty = deep_doc.to_json_pretty().unwrap();
    let bytes = deep_doc.to_json_bytes().unwrap();
    assert_eq!(compact.as_bytes(), bytes.as_slice());

    let parsed_compact = DockDocument::from_json(&compact).unwrap();
    let parsed_pretty = DockDocument::from_json(&pretty).unwrap();
    let parsed_slice = DockDocument::from_json_slice(&bytes).unwrap();
    assert_eq!(parsed_compact, deep_doc);
    assert_eq!(parsed_pretty, deep_doc);
    assert_eq!(parsed_slice, deep_doc);

    let mut restore_keys = ItemKeyMap::new();
    let (restored_layout, report) = parsed_compact
        .into_layout(&mut restore_keys, |_| true)
        .unwrap();
    assert_eq!(report.unknown_keys, []);
    let restored_ds = Dockspace::from_layout(restored_layout, DockPolicy::new()).unwrap();
    assert_eq!(restored_ds.all_items().len(), 201);

    // 2. 50-pane balanced split size budget gate (v3 pretty JSON bloated to 67,016 bytes!).
    let mut keys50 = ItemKeyMap::new();
    let tree50 = build_balanced(1, 50, 0, &mut keys50);
    let ds50 = Dockspace::from_layout(DockLayout::single(tree50), DockPolicy::new()).unwrap();
    let doc50 = ds50.save_document(&keys50, None).unwrap();
    let compact50 = doc50.to_json().unwrap();
    let pretty50 = doc50.to_json_pretty().unwrap();
    assert!(
        compact50.len() < 6_000,
        "50-pane compact JSON exceeded 6 KB budget: {} bytes",
        compact50.len()
    );
    assert!(
        pretty50.len() < 16_000,
        "50-pane pretty JSON exceeded 16 KB budget: {} bytes",
        pretty50.len()
    );
    // Uniform split weights must be omitted completely from JSON.
    assert!(
        !compact50.contains("\"weights\""),
        "uniform split weights should be omitted from v4 JSON"
    );
}

#[cfg(feature = "serde")]
#[test]
fn persistence_v4_typed_errors_edge_policy_and_cross_platform_viewport_placement() {
    use dockspace::{
        DOCK_DOCUMENT_SCHEMA_VERSION, DockDocument, DockSurface, EdgeDockPolicy, EdgeDockSpec,
        ItemKeyMap, PersistenceError, ViewportCoordinateSpace, ViewportPlacement,
        ViewportWindowState,
    };

    // 1. Default edge dock omits policy fields; custom edge dock preserves overrides; apply_edge_dock_policy updates cleanly.
    let mut keys = ItemKeyMap::new();
    keys.bind(item(1), "main/editor").unwrap();
    keys.bind(item(2), "drawer/left").unwrap();
    keys.bind(item(3), "pop/inspector").unwrap();

    let pop_placement = ViewportPlacement::new(
        PhysicalRect::new(140.0, 120.0, 560.0, 420.0).unwrap(),
        ViewportCoordinateSpace::Logical,
        2.0,
        ViewportWindowState::Maximized,
    )
    .unwrap();
    let mut layout = DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::tabs([item(1)])),
        )
        .with_edge_dock(EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(RootId::const_new::<10>(), DockNode::pane(item(2))),
            260.0,
        )),
        DockSurface::new(
            SurfaceId::const_new::<2>(),
            DockRoot::new(RootId::const_new::<20>(), DockNode::pane(item(3)))
                .with_title("Inspector"),
        )
        .with_viewport_placement(pop_placement),
    ])
    .unwrap();

    let doc = DockDocument::from_layout(&layout, &keys, Some(7)).unwrap();
    let json = doc.to_json().unwrap();
    // Default EdgeDockPolicy fields must be omitted when unchanged!
    assert!(!json.contains("\"collapsible\""));
    assert!(!json.contains("\"min_size\""));
    assert!(!json.contains("\"max_size\""));
    assert!(!json.contains("\"collapsed_strip_extent\""));
    assert!(!json.contains("\"auto_collapse_below_main_min\""));
    assert!(json.contains("\"space\":\"logical\""));
    assert!(json.contains("\"scale\":2.0"));
    assert!(json.contains("\"state\":\"maximized\""));

    let restored_doc = DockDocument::from_json(&json).unwrap();
    let (mut restored_layout, _) = restored_doc.into_layout(&mut keys, |_| true).unwrap();
    assert_eq!(
        restored_layout.surfaces[1].viewport_placement,
        Some(pop_placement)
    );

    // Host ships a new app constraint: min_size = 280, max_size = Some(400), non-collapsible.
    // Applying policy clamps saved size (260 -> 280) and forces open without touching drawer root.
    let updated = restored_layout
        .apply_edge_dock_policy(
            MAIN_SURFACE,
            DockSide::Left,
            EdgeDockPolicy {
                forced_mode: None,
                allow_mode_change: true,
                collapsible: false,
                min_size: 280.0,
                max_size: Some(400.0),
                collapsed_strip_extent: 0.0,
                auto_collapse_below_main_min: true,
            },
        )
        .unwrap();
    assert!(updated);
    let edge = &restored_layout.surfaces[0].edge_docks[0];
    assert_eq!(edge.size, 280.0);
    assert_eq!(edge.min_size, 280.0);
    assert_eq!(edge.max_size, Some(400.0));
    assert!(!edge.collapsible);
    assert!(edge.auto_collapse_below_main_min);

    // 2. Startup emit_open_pop_out_effects + reset_layout UpdateSurfacePlacement.
    let mut ds = Dockspace::from_layout(layout.clone(), DockPolicy::new()).unwrap();
    assert_eq!(ds.drain_effects(), []);
    ds.emit_open_pop_out_effects();
    let startup_effects = ds.drain_effects();
    assert_eq!(startup_effects.len(), 1);
    assert_eq!(
        startup_effects[0],
        DockEffect::OpenSurface {
            surface: SurfaceId::const_new::<2>(),
            placement: Some(pop_placement),
            title: Some("Inspector".into()),
        }
    );

    let moved_placement = ViewportPlacement::new(
        PhysicalRect::new(300.0, 220.0, 640.0, 480.0).unwrap(),
        ViewportCoordinateSpace::Physical,
        1.5,
        ViewportWindowState::Normal,
    )
    .unwrap();
    layout.surfaces[1].viewport_placement = Some(moved_placement);
    ds.reset_layout(layout).unwrap();
    let reset_effects = ds.drain_effects();
    assert!(
        reset_effects.contains(&DockEffect::UpdateSurfacePlacement {
            surface: SurfaceId::const_new::<2>(),
            placement: moved_placement,
        }),
        "reset_layout must emit UpdateSurfacePlacement for repositioned retained pop-out: {reset_effects:?}"
    );

    // 3. Direct typed PersistenceError cases: InvalidJson, MissingExternalKey, KeyBindingConflict, invalid scale, mismatched split weights.
    assert!(matches!(
        DockDocument::from_json("{not valid json"),
        Err(DockError::Persistence(PersistenceError::InvalidJson(_)))
    ));
    let mut conflict_keys = ItemKeyMap::new();
    conflict_keys.bind(item(1), "k1").unwrap();
    assert!(matches!(
        conflict_keys.bind(item(1), "k2"),
        Err(DockError::Persistence(
            PersistenceError::KeyBindingConflict(_)
        ))
    ));
    assert!(matches!(
        DockDocument::from_layout(
            &DockLayout::single(DockNode::pane(item(99))),
            &conflict_keys,
            None
        ),
        Err(DockError::Persistence(PersistenceError::MissingExternalKey(id))) if id == item(99)
    ));
    let bad_scale_json = format!(
        r#"{{"schema_version":{DOCK_DOCUMENT_SCHEMA_VERSION},"surfaces":[{{"id":1,"main":{{"id":1,"root":0}},"viewport":{{"bounds":[0,0,400,300],"scale":0.0}}}}],"nodes":[{{"k":"pane","item":"a"}}]}}"#
    );
    let bad_scale_doc = DockDocument::from_json(&bad_scale_json).unwrap();
    assert!(matches!(
        bad_scale_doc.into_layout(&mut ItemKeyMap::new(), |_| true),
        Err(DockError::Persistence(PersistenceError::InvalidStructure(
            _
        )))
    ));
    let bad_weights_json = format!(
        r#"{{"schema_version":{DOCK_DOCUMENT_SCHEMA_VERSION},"surfaces":[{{"id":1,"main":{{"id":1,"root":0}}}}],"nodes":[{{"k":"split","axis":"Horizontal","children":[1,2],"weights":[0.5]}},{{"k":"pane","item":"a"}},{{"k":"pane","item":"b"}}]}}"#
    );
    let bad_weights_doc = DockDocument::from_json(&bad_weights_json).unwrap();
    assert!(matches!(
        bad_weights_doc.into_layout(&mut ItemKeyMap::new(), |_| true),
        Err(DockError::Persistence(PersistenceError::InvalidStructure(
            _
        )))
    ));
}
