//! Comprehensive behavioral test suite for `dockspace` v0.3.0.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::time::Duration;

use dockspace::*;

fn item(id: u64) -> ItemId {
    ItemId::try_from(id).unwrap()
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> LogicalRect {
    LogicalRect::new(x, y, w, h).expect("valid rect")
}

fn pt(x: f64, y: f64) -> LogicalPoint {
    LogicalPoint::new(x, y).expect("valid point")
}

fn metrics() -> DefaultMetrics {
    DefaultMetrics
}

struct MapMetrics {
    sizing: BTreeMap<ItemId, PaneSizing>,
}

impl MapMetrics {
    fn new() -> Self {
        Self {
            sizing: BTreeMap::new(),
        }
    }

    fn with_sizing(mut self, id: ItemId, sizing: PaneSizing) -> Self {
        self.sizing.insert(id, sizing);
        self
    }
}

impl LayoutMetrics for MapMetrics {
    fn pane_sizing(&self, id: ItemId) -> PaneSizing {
        self.sizing.get(&id).copied().unwrap_or_default()
    }
}

#[test]
fn canonicalization_rejects_duplicate_items_and_flattens_nested_same_axis_splits() {
    let dup = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::pane(item(1)), DockNode::pane(item(1))],
        )
        .expect("split"),
    );
    let err = Dockspace::from_layout(dup, DockPolicy::default())
        .expect_err("duplicate item must be rejected");
    assert_eq!(err, DockError::DuplicateItem(item(1)));

    // Nested same-axis split should flatten into a single 3-child horizontal split.
    let inner = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(item(1)), DockNode::pane(item(2))],
    )
    .expect("inner");
    let nested = DockLayout::single(
        DockNode::split(
            Axis::Horizontal,
            [(inner, 0.5), (DockNode::pane(item(3)), 0.5)],
        )
        .expect("outer"),
    );
    let ds = Dockspace::from_layout(nested, DockPolicy::default()).expect("valid nested split");
    let solved = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &metrics(),
        )
        .expect("solve");
    let main = solved.main.expect("main tree");
    assert_eq!(main.panes.len(), 3);
    assert_eq!(
        main.splitters.len(),
        2,
        "flattened 3-child split emits 2 splitters"
    );

    // Round-trip `to_layout()` preserves exact solved geometry.
    let ds2 = Dockspace::from_layout(ds.to_layout(), DockPolicy::default()).expect("round-trip");
    let solved2 = ds2
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &metrics(),
        )
        .expect("solve2");
    let main2 = solved2.main.expect("main2");
    assert_eq!(main.panes.len(), main2.panes.len());
    for (a, b) in main.panes.iter().zip(main2.panes.iter()) {
        assert_eq!(a.item, b.item);
        assert!((a.layout_bounds.width() - b.layout_bounds.width()).abs() < 1e-6);
    }
}

#[test]
fn bare_pane_and_tab_bar_visibility_policies() {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::pane(item(1)),
                DockNode::tabs([item(2)]),
                DockNode::tabs([item(3), item(4)]),
            ],
        )
        .expect("split"),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("valid");
    let solved = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 900.0, 600.0),
            LayoutDirection::Ltr,
            &metrics(),
        )
        .expect("solve");
    let main = solved.main.expect("main");
    assert_eq!(main.tabs.len(), 2);
    // Bare pane uses full height without header.
    let p1 = main.panes.iter().find(|p| p.item == item(1)).expect("p1");
    assert!((p1.layout_bounds.height() - 600.0).abs() < 1e-6);
    // Default Always visibility gives single-tab container a header.
    let single_tab = main
        .tabs
        .iter()
        .find(|t| t.members.len() == 1)
        .expect("single");
    assert!(single_tab.header_bounds.is_some());

    // Switch to AutoHideSingle: single-tab container hides header, 2-tab keeps header.
    ds.policy_mut().tab_bar_visibility = TabBarVisibility::AutoHideSingle;
    let solved2 = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 900.0, 600.0),
            LayoutDirection::Ltr,
            &metrics(),
        )
        .expect("solve2");
    let main2 = solved2.main.expect("main2");
    let single2 = main2
        .tabs
        .iter()
        .find(|t| t.members.len() == 1)
        .expect("single2");
    let multi2 = main2
        .tabs
        .iter()
        .find(|t| t.members.len() == 2)
        .expect("multi2");
    assert!(single2.header_bounds.is_none());
    assert!(multi2.header_bounds.is_some());
}

#[test]
fn nested_layout_tab_activation_and_hidden_item_weight_preservation() {
    let nested_sub = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(item(2)), DockNode::pane(item(3))],
    )
    .expect("nested");
    let layout = DockLayout::single(DockNode::composed_tabs([
        TabDecl::Item(item(1)),
        nested_sub.named_tab("Compare Split"),
    ]));
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("valid");
    let solved = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &metrics(),
        )
        .expect("solve");
    let main = solved.main.expect("main");
    assert_eq!(main.panes.len(), 1);
    assert_eq!(main.panes[0].item, item(1));

    // Activating item(3) selects the nested layout tab automatically.
    ds.activate_item(item(3)).expect("activate");
    let solved2 = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &metrics(),
        )
        .expect("solve2");
    let main2 = solved2.main.expect("main2");
    assert_eq!(main2.panes.len(), 2);
    let items: Vec<ItemId> = main2.panes.iter().map(|p| p.item).collect();
    assert!(items.contains(&item(2)) && items.contains(&item(3)));

    // Hiding item(2) preserves its split weight and expands item(3) to fill; re-showing restores.
    let w2_before = main2
        .panes
        .iter()
        .find(|p| p.item == item(2))
        .expect("p2")
        .layout_bounds
        .width();
    ds.set_item_visibility(item(2), false).expect("hide");
    let solved3 = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &metrics(),
        )
        .expect("solve3");
    let main3 = solved3.main.expect("main3");
    assert_eq!(main3.panes.len(), 1);
    assert_eq!(main3.panes[0].item, item(3));
    assert!(main3.panes[0].layout_bounds.width() > w2_before * 1.5);

    ds.set_item_visibility(item(2), true).expect("show");
    let solved4 = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &metrics(),
        )
        .expect("solve4");
    let w2_after = solved4
        .main
        .expect("main4")
        .panes
        .iter()
        .find(|p| p.item == item(2))
        .expect("p2")
        .layout_bounds
        .width();
    assert!((w2_before - w2_after).abs() < 1e-6);
}

#[test]
fn fixed_grid_shared_track_resize_and_junction() {
    let layout = DockLayout::single(
        DockNode::grid(
            GridShape::Fixed {
                rows: NonZeroUsize::new(2).expect("2"),
                columns: NonZeroUsize::new(2).expect("2"),
            },
            [
                DockNode::pane(item(1)),
                DockNode::pane(item(2)),
                DockNode::pane(item(3)),
                DockNode::pane(item(4)),
            ],
        )
        .expect("grid"),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("valid grid");
    let bounds = rect(0.0, 0.0, 1000.0, 600.0);
    let solved = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &metrics())
        .expect("solve");
    let main = solved.main.expect("main");
    assert_eq!(main.panes.len(), 4);
    assert_eq!(
        main.splitters.len(),
        2,
        "2x2 grid has 1 vertical + 1 horizontal shared track splitter"
    );
    assert_eq!(
        main.junctions.len(),
        1,
        "2x2 grid center forms an atomic 2-axis junction"
    );

    // Drag the 2-axis junction by (+100, +50).
    let j = main.junctions[0].clone();
    let origin = j.hit_bounds.center();
    ds.begin_junction_resize(
        MAIN_SURFACE,
        j.id,
        origin,
        bounds,
        LayoutDirection::Ltr,
        &metrics(),
    )
    .expect("begin junction");
    ds.update_resize(pt(origin.x() + 100.0, origin.y() + 50.0), &metrics())
        .expect("update junction");
    ds.commit_resize().expect("commit junction");

    let after = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &metrics())
        .expect("after");
    let m_after = after.main.expect("m_after");
    let p1 = m_after
        .panes
        .iter()
        .find(|p| p.item == item(1))
        .expect("p1");
    let p3 = m_after
        .panes
        .iter()
        .find(|p| p.item == item(3))
        .expect("p3");
    // Shared column track means p1 and p3 have identical widths!
    assert!((p1.layout_bounds.width() - p3.layout_bounds.width()).abs() < 1e-6);
    assert!(
        p1.layout_bounds.width() > 550.0,
        "expected column 0 widened ~596px, got {}",
        p1.layout_bounds.width()
    );
    assert!(
        p1.layout_bounds.height() > 330.0,
        "expected row 0 heightened ~346px, got {}",
        p1.layout_bounds.height()
    );
}

#[test]
fn prefer_central_sizing_constraints_and_cancel_restore() {
    let build = |alloc| {
        let root = DockRoot::new(
            MAIN_ROOT,
            DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::pane(item(1)),
                    DockNode::central_tabs([item(2)]),
                    DockNode::pane(item(3)),
                ],
            )
            .expect("split"),
        )
        .with_allocation(alloc);
        DockLayout::new([DockSurface::new(MAIN_SURFACE, root)]).expect("layout")
    };

    let m = MapMetrics::new()
        .with_sizing(
            item(1),
            PaneSizing::builder()
                .min_width(120.0)
                .preferred_width(180.0)
                .max_width(200.0)
                .build()
                .expect("s1"),
        )
        .with_sizing(
            item(3),
            PaneSizing::builder()
                .min_width(150.0)
                .preferred_width(240.0)
                .build()
                .expect("s3"),
        );

    let bounds = rect(0.0, 0.0, 1200.0, 600.0);
    let ds_weighted =
        Dockspace::from_layout(build(RootAllocation::Weighted), DockPolicy::default())
            .expect("weighted");
    let mut ds =
        Dockspace::from_layout(build(RootAllocation::PreferCentral), DockPolicy::default())
            .expect("prefer central");

    let w_solved = ds_weighted
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &m)
        .expect("w_solve");
    let solved = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &m)
        .expect("solve");
    let w_main = w_solved.main.expect("w_main");
    let main = solved.main.expect("main");

    let p1 = main.panes.iter().find(|p| p.item == item(1)).expect("p1");
    let p2 = main.panes.iter().find(|p| p.item == item(2)).expect("p2");
    let w_p2 = w_main
        .panes
        .iter()
        .find(|p| p.item == item(2))
        .expect("wp2");
    assert!(p1.layout_bounds.width() >= 120.0 && p1.layout_bounds.width() <= 200.0 + 1e-6);
    // PreferCentral routes 100% of sidebar 1's max-clamped surplus to Central (unlike Weighted which splits it with sidebar 3).
    assert!(
        p2.layout_bounds.width() > w_p2.layout_bounds.width() + 50.0,
        "PreferCentral ({}) should give Central strictly more width than Weighted ({})",
        p2.layout_bounds.width(),
        w_p2.layout_bounds.width()
    );

    // Outward propagation + cancel restores initial weights exactly.
    ds.config_mut().resize_propagation = ResizePropagation::Outward;
    let s0 = main.splitters[0];
    let origin = s0.hit_bounds.center();
    ds.begin_splitter_resize(
        MAIN_SURFACE,
        s0.id,
        origin,
        bounds,
        LayoutDirection::Ltr,
        &m,
    )
    .expect("begin");
    ds.update_resize(pt(origin.x() - 40.0, origin.y()), &m)
        .expect("update");
    assert!(ds.cancel_resize(), "cancel restores initial weights");
    let restored = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &m)
        .expect("restored");
    let restored_main = restored.main.expect("r");
    let p1_restored = restored_main
        .panes
        .iter()
        .find(|p| p.item == item(1))
        .expect("p1");
    assert!((p1_restored.layout_bounds.width() - p1.layout_bounds.width()).abs() < 1e-5);
}

#[test]
fn edge_docks_toggle_drag_to_collapse_and_rtl_mirroring() {
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::pane(item(1))),
    )
    .with_edge_dock(EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<10>(), DockNode::pane(item(2))),
        240.0,
    ))
    .with_edge_dock(EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(RootId::const_new::<11>(), DockNode::pane(item(3))),
        180.0,
    ));
    let layout = DockLayout::new([surface]).expect("layout");

    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("valid");
    let bounds = rect(0.0, 0.0, 1200.0, 800.0);
    let ltr = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &metrics())
        .expect("ltr");
    let left_ltr = ltr
        .edge_docks
        .iter()
        .find(|e| e.side == DockSide::Left)
        .expect("left");
    assert!(left_ltr.open);
    assert!((left_ltr.bounds.x() - 0.0).abs() < 1e-6);
    assert!((left_ltr.bounds.width() - 240.0).abs() < 1e-6);

    // In RTL, logical Left dock mirrors to physical right edge!
    let rtl = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Rtl, &metrics())
        .expect("rtl");
    let left_rtl = rtl
        .edge_docks
        .iter()
        .find(|e| e.side == DockSide::Left)
        .expect("left_rtl");
    assert!((left_rtl.bounds.max().x() - 1200.0).abs() < 1e-6);

    // Drag Left edge dock inward past collapse threshold -> snaps closed!
    let handle = left_ltr.resize_handle.expect("handle").center();
    ds.begin_edge_dock_resize(
        MAIN_SURFACE,
        DockSide::Left,
        handle,
        bounds,
        LayoutDirection::Ltr,
        &metrics(),
    )
    .expect("begin edge resize");
    ds.update_resize(pt(handle.x() - 220.0, handle.y()), &metrics())
        .expect("drag inward");
    ds.commit_resize().expect("commit");
    assert!(!ds.is_edge_dock_open(MAIN_SURFACE, DockSide::Left));

    // Toggle back open.
    let now_open = ds
        .toggle_edge_dock(MAIN_SURFACE, DockSide::Left)
        .expect("toggle");
    assert!(now_open);
}

#[test]
fn zoom_and_auto_unzoom_on_close() {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::pane(item(1)), DockNode::pane(item(2))],
        )
        .expect("split"),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("valid");
    let loc1 = ds.item_location(item(1)).expect("loc1");
    ds.zoom(MAIN_SURFACE, ZoomTarget::Node(loc1.node))
        .expect("zoom");
    assert_eq!(ds.zoomed(MAIN_SURFACE), Some(ZoomTarget::Node(loc1.node)));

    let solved = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &metrics(),
        )
        .expect("zoomed solve");
    let main = solved.main.expect("main");
    assert_eq!(main.panes.len(), 1);
    assert_eq!(main.panes[0].item, item(1));
    assert!((main.panes[0].layout_bounds.width() - 1000.0).abs() < 1e-6);

    // Closing the zoomed item automatically clears zoom and restores item(2).
    let outcome = ds
        .request_close(CloseScope::Item(item(1)))
        .expect("close 1");
    assert!(matches!(outcome, CloseOutcome::Closed { .. }));
    assert_eq!(ds.zoomed(MAIN_SURFACE), None);
    let solved2 = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 1000.0, 600.0),
            LayoutDirection::Ltr,
            &metrics(),
        )
        .expect("after unzoom");
    assert_eq!(solved2.main.expect("m2").panes[0].item, item(2));
}

#[test]
fn contained_floating_move_resize_and_z_order() {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::tabs([item(1)]),
                DockNode::tabs([item(2)]),
                DockNode::tabs([item(3)]),
            ],
        )
        .expect("split"),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("valid");
    let loc2 = ds.item_location(item(2)).expect("loc2");
    let loc3 = ds.item_location(item(3)).expect("loc3");
    let fl1 = ds
        .float_source(
            DragSource::Tab {
                tabs: loc2.node,
                key: TabKey::Item(item(2)),
            },
            MAIN_SURFACE,
            rect(100.0, 80.0, 320.0, 220.0),
            Some("Float 2".into()),
        )
        .expect("float 2");
    let fl2 = ds
        .float_source(
            DragSource::Tab {
                tabs: loc3.node,
                key: TabKey::Item(item(3)),
            },
            MAIN_SURFACE,
            rect(160.0, 120.0, 320.0, 220.0),
            Some("Float 3".into()),
        )
        .expect("float 3");

    // Bring fl1 to front.
    assert!(
        ds.bring_floating_to_front(MAIN_SURFACE, fl1)
            .expect("bring front")
    );
    let bounds = rect(0.0, 0.0, 1200.0, 800.0);
    let solved = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &metrics())
        .expect("solve");
    assert_eq!(solved.contained.len(), 2);
    assert_eq!(solved.contained[0].id, fl2);
    assert_eq!(solved.contained[1].id, fl1);

    // Move fl1 by (+50, +30).
    ds.begin_floating_move(MAIN_SURFACE, fl1, pt(200.0, 90.0))
        .expect("begin move");
    ds.update_resize(pt(250.0, 120.0), &metrics())
        .expect("move");
    ds.commit_resize().expect("commit move");

    // Resize fl1 bottom-right corner by (+80, +40).
    ds.begin_floating_resize(MAIN_SURFACE, fl1, ResizeEdge::BottomRight, pt(470.0, 330.0))
        .expect("begin resize");
    ds.update_resize(pt(550.0, 370.0), &metrics())
        .expect("resize");
    ds.commit_resize().expect("commit resize");

    let solved2 = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &metrics())
        .expect("solve2");
    let moved = solved2.contained.iter().find(|f| f.id == fl1).expect("fl1");
    assert!((moved.outer_bounds.x() - 150.0).abs() < 1e-6);
    assert!((moved.outer_bounds.y() - 110.0).abs() < 1e-6);
    assert!((moved.outer_bounds.width() - 400.0).abs() < 1e-6);
    assert!((moved.outer_bounds.height() - 260.0).abs() < 1e-6);
}

#[test]
fn five_way_drag_shift_float_dwell_and_external_drag() {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::tabs([item(1), item(2)]),
                DockNode::tabs([item(3), item(4)]),
            ],
        )
        .expect("split"),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("valid");
    let bounds = rect(0.0, 0.0, 1000.0, 600.0);
    let solved = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &metrics())
        .expect("solve");
    let left_tabs = solved.main.as_ref().expect("m").tabs[0].node;
    let right_tabs = solved.main.as_ref().expect("m").tabs[1].node;
    let right_bounds = solved.main.as_ref().expect("m").tabs[1].bounds;

    // 1. External data drag over right container center + dwell on inactive tab item(4).
    let preview = ds
        .update_external_drag(
            MAIN_SURFACE,
            right_bounds.center(),
            bounds,
            LayoutDirection::Ltr,
            Some(TabDropSlot {
                surface: MAIN_SURFACE,
                tabs_node: right_tabs,
                index: 1,
                hovered_tab: Some(TabKey::Item(item(4))),
            }),
            &metrics(),
            Duration::from_millis(100),
        )
        .expect("ext drag");
    assert!(preview.target.is_some());
    assert!(preview.next_timer.is_some());
    assert!(!ds.poll_timers(Duration::from_millis(200)));
    assert!(
        ds.poll_timers(Duration::from_millis(900)),
        "dwell timer should switch to tab 4"
    );
    let solved_after_dwell = ds
        .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &metrics())
        .expect("s");
    assert_eq!(
        solved_after_dwell.main.expect("m").tabs[1].selected,
        Some(TabKey::Item(item(4)))
    );
    let _ = ds.clear_external_drag();

    // 2. Internal drag of item(2) from left_tabs with Shift held -> contained floating frame.
    ds.begin_drag(
        DragSource::Tab {
            tabs: left_tabs,
            key: TabKey::Item(item(2)),
        },
        pt(20.0, 10.0),
        Some((340.0, 240.0)),
    )
    .expect("begin drag");
    let status = ds
        .update_drag(
            &DragUpdate {
                over_own_chrome: false,
                surface: Some(MAIN_SURFACE),
                local_pos: Some(pt(500.0, 300.0)),
                surface_bounds: Some(bounds),
                direction: LayoutDirection::Ltr,
                modifiers: DragModifiers {
                    suppress_docking: true,
                    preserve_group_as_layout_tab: false,
                },
                tab_slot: None,
                #[cfg(feature = "multiview")]
                desktop: None,
                now: Duration::from_millis(1000),
            },
            &metrics(),
        )
        .expect("update drag");
    assert!(matches!(
        status.target,
        Some(DragTarget::ContainedFloat { .. })
    ));
    let outcome = ds.commit_drag().expect("commit drag");
    assert!(matches!(outcome, DragCommitOutcome::Floated(_)));
    let loc2 = ds.item_location(item(2)).expect("loc2");
    assert_ne!(loc2.root, MAIN_ROOT);
}

#[test]
fn deferred_async_close_approval_veto_and_stale_token() {
    let layout = DockLayout::single(DockNode::tabs([item(1), item(2)]));
    let policy = DockPolicy::default().with_item_rule(
        item(1),
        ItemPolicyRule {
            close: Some(ClosePolicy::Confirm),
            ..ItemPolicyRule::default()
        },
    );
    let mut ds = Dockspace::from_layout(layout, policy).expect("valid");

    let outcome = ds
        .request_close(CloseScope::Item(item(1)))
        .expect("req close");
    let CloseOutcome::Pending(plan) = outcome else {
        panic!("expected pending approval");
    };
    assert_eq!(plan.pending_items.len(), 1);
    let token = plan.pending_items[0].token;

    // Veto keeps item open and cancels plan.
    let res = ds.resolve_close(token, CloseDecision::Veto);
    assert!(matches!(res, CloseResolution::Cancelled { .. }));
    assert!(ds.item_location(item(1)).is_some());

    // Reusing the same token is Stale.
    assert_eq!(
        ds.resolve_close(token, CloseDecision::Approve),
        CloseResolution::Stale
    );

    // Request again and Approve -> closes item.
    let CloseOutcome::Pending(plan2) = ds.request_close(CloseScope::Item(item(1))).expect("req 2")
    else {
        panic!("expected pending 2");
    };
    let res2 = ds.resolve_close(plan2.pending_items[0].token, CloseDecision::Approve);
    assert!(
        matches!(res2, CloseResolution::Completed { ref closed_items, .. } if closed_items == &[item(1)])
    );
    assert!(ds.item_location(item(1)).is_none());
}

#[cfg(feature = "motion")]
#[test]
fn motion_spring_retarget_and_reduced_motion_preference() {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::pane(item(1)), DockNode::pane(item(2))],
        )
        .expect("split"),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("valid");
    let bounds = rect(0.0, 0.0, 1000.0, 600.0);

    // Prime initial settled frame at t = 0.
    let f0 = ds
        .solve_frame_animated(
            MAIN_SURFACE,
            bounds,
            LayoutDirection::Ltr,
            &metrics(),
            Some(MotionFrame {
                now: Duration::from_millis(0),
                settings: MotionSettings::default(),
                preference: MotionPreference::Full,
            }),
        )
        .expect("f0");
    assert!(!f0.motion_active);

    // Mutate layout via split adjustment -> triggers spring animation!
    let s0 = f0.main.expect("m0").splitters[0].id;
    ds.adjust_splitter(
        MAIN_SURFACE,
        s0,
        SplitterAdjustment::Delta(150.0),
        bounds,
        LayoutDirection::Ltr,
        &metrics(),
    )
    .expect("adjust");

    let f1 = ds
        .solve_frame_animated(
            MAIN_SURFACE,
            bounds,
            LayoutDirection::Ltr,
            &metrics(),
            Some(MotionFrame {
                now: Duration::from_millis(40),
                settings: MotionSettings::default(),
                preference: MotionPreference::Full,
            }),
        )
        .expect("f1");
    assert!(
        f1.motion_active,
        "mid-flight spring should report motion_active"
    );

    // Reduced motion settles immediately!
    let f_reduced = ds
        .solve_frame_animated(
            MAIN_SURFACE,
            bounds,
            LayoutDirection::Ltr,
            &metrics(),
            Some(MotionFrame {
                now: Duration::from_millis(50),
                settings: MotionSettings::default(),
                preference: MotionPreference::Reduced,
            }),
        )
        .expect("f_reduced");
    assert!(!f_reduced.motion_active);
}

#[cfg(feature = "multiview")]
#[test]
fn multiview_pop_out_dock_back_and_live_desktop_tear_off() {
    let layout = DockLayout::single(DockNode::tabs([item(1), item(2), item(3)]));
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("valid");
    let loc1 = ds.item_location(item(1)).expect("loc1");
    let loc2 = ds.item_location(item(2)).expect("loc2");

    // 1. Programmatic pop-out & dock-back.
    let pop_bounds = PhysicalRect::new(-1200.0, 120.0, 500.0, 380.0).expect("neg monitor");
    let pop_surf = ds
        .pop_out(
            DragSource::Tab {
                tabs: loc2.node,
                key: TabKey::Item(item(2)),
            },
            Some(pop_bounds),
            Some("Inspector".into()),
        )
        .expect("pop out");
    let effects = ds.drain_effects();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, DockEffect::OpenSurface { surface, .. } if *surface == pop_surf))
    );
    assert_eq!(ds.item_location(item(2)).expect("loc").surface, pop_surf);

    ds.dock_back(pop_surf, loc1.node, DropZone::Right)
        .expect("dock back");
    let effects2 = ds.drain_effects();
    assert!(
        effects2
            .iter()
            .any(|e| matches!(e, DockEffect::CloseSurface { surface } if *surface == pop_surf))
    );
    assert_eq!(
        ds.item_location(item(2)).expect("loc").surface,
        MAIN_SURFACE
    );

    // 2. Live desktop tear-off over a negative-X secondary monitor.
    let bounds = rect(0.0, 0.0, 1000.0, 600.0);
    let loc3 = ds.item_location(item(3)).expect("loc3");
    ds.begin_drag(
        DragSource::Tab {
            tabs: loc3.node,
            key: TabKey::Item(item(3)),
        },
        pt(24.0, 12.0),
        Some((420.0, 300.0)),
    )
    .expect("begin tear-off");

    let left_monitor = MonitorWorkArea::physical(
        PhysicalRect::new(-1920.0, 0.0, 1920.0, 1040.0).expect("wa"),
        PhysicalRect::new(-1920.0, 0.0, 1920.0, 1080.0).expect("b"),
        ScaleFactor::new(1.0).expect("1.0"),
        false,
    );
    let status = ds
        .update_drag(
            &DragUpdate {
                over_own_chrome: false,
                surface: None,
                local_pos: None,
                surface_bounds: None,
                direction: LayoutDirection::Ltr,
                modifiers: DragModifiers::default(),
                tab_slot: None,
                desktop: Some(DesktopDragInput {
                    cursor: PhysicalPoint::new(-900.0, 300.0).expect("pt"),
                    hovered_surface: None,
                    hovered_local_pos: None,
                    over_foreign_window: false,
                    over_own_chrome: false,
                    monitors: vec![left_monitor],
                    viewports: vec![ViewportSnapshot {
                        window_client_bounds: None,
                        desktop_unit_scale: ScaleFactor::new(1.0).expect("1.0"),
                        surface: MAIN_SURFACE,
                        outer_bounds: PhysicalRect::new(100.0, 100.0, 1000.0, 600.0).expect("ob"),
                        client_bounds: PhysicalRect::new(100.0, 100.0, 1000.0, 600.0).expect("cb"),
                        logical_bounds: bounds,
                        scale_factor: ScaleFactor::new(1.0).expect("1.0"),
                        is_focused: true,
                    }],
                }),
                now: Duration::from_millis(50),
            },
            &metrics(),
        )
        .expect("update desktop drag");

    assert!(matches!(
        status.target,
        Some(DragTarget::NativeTearOff { .. })
    ));
    let effects = ds.drain_effects();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, DockEffect::CreateProvisionalSurface { .. }))
    );
    let preview = effects
        .iter()
        .find_map(|effect| match effect {
            DockEffect::CreateProvisionalSurface { surface, .. } => Some(*surface),
            _ => None,
        })
        .unwrap();
    let before = ds.to_layout();
    let version = ds.version();
    let mut snapshot = ds.clone();
    ds.policy_mut().allow_multiview = false;
    assert!(matches!(
        ds.commit_drag(),
        Err(DockError::PolicyRejected(_))
    ));
    assert_eq!(ds.to_layout(), before);
    assert_eq!(ds.version(), version);
    assert_eq!(ds.surface_kind(preview), Some(SurfaceKind::Provisional));
    assert_eq!(ds.active_drag_source(), snapshot.active_drag_source());
    assert_eq!(ds.drain_events(), snapshot.drain_events());
    assert_eq!(ds.drain_effects(), snapshot.drain_effects());
    ds.policy_mut().allow_multiview = true;

    let committed = ds.commit_drag().expect("commit tear-off");
    let DragCommitOutcome::PoppedOut(torn_surface) = committed else {
        panic!("expected PoppedOut outcome, got {committed:?}");
    };
    assert_eq!(
        ds.item_location(item(3)).expect("loc3").surface,
        torn_surface
    );
    let commit_effects = ds.drain_effects();
    assert!(
        commit_effects.iter().any(
            |e| matches!(e, DockEffect::OpenSurface { surface, .. } if *surface == torn_surface)
        )
    );
    assert_eq!(
        commit_effects
            .iter()
            .filter(|e| **e == DockEffect::CloseSurface { surface: preview })
            .count(),
        1
    );
    assert_eq!(ds.surface_kind(preview), None);
}

#[cfg(feature = "multiview")]
#[test]
fn dock_back_to_primary_merges_central_splits_non_central_and_fills_vacant_primary() {
    // 1. Primary surface with a central anchor + side panel: merges pop-out into central anchor.
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::central_tabs([item(1), item(2)]),
                DockNode::tabs([item(3)]),
            ],
        )
        .expect("split"),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("valid");
    let loc1 = ds.item_location(item(1)).expect("loc1");
    let loc2 = ds.item_location(item(2)).expect("loc2");
    let pop = ds
        .pop_out(
            DragSource::Tab {
                tabs: loc2.node,
                key: TabKey::Item(item(2)),
            },
            None,
            Some("Pop".into()),
        )
        .expect("pop out");
    let _ = ds.drain_effects();
    ds.dock_back_to_primary(pop).expect("dock back to central");
    let effects = ds.drain_effects();
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, DockEffect::CloseSurface { surface } if *surface == pop))
    );
    assert_eq!(ds.surface_kind(pop), None);
    assert_eq!(ds.item_location(item(2)).expect("restored").node, loc1.node);

    // 2. Primary surface with a bare non-central pane: splits/merges pop-out back onto primary.
    let bare_layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::pane(item(10)), DockNode::tabs([item(11)])],
        )
        .expect("split"),
    );
    let mut ds_bare = Dockspace::from_layout(bare_layout, DockPolicy::default()).expect("valid");
    let loc11 = ds_bare.item_location(item(11)).expect("loc11");
    let pop_bare = ds_bare
        .pop_out(
            DragSource::Tab {
                tabs: loc11.node,
                key: TabKey::Item(item(11)),
            },
            None,
            None,
        )
        .expect("pop out bare");
    ds_bare
        .dock_back_to_primary(pop_bare)
        .expect("dock back to bare primary");
    assert_eq!(ds_bare.surface_kind(pop_bare), None);
    assert_eq!(
        ds_bare.item_location(item(11)).expect("loc11 back").surface,
        MAIN_SURFACE
    );

    // 3. Vacant primary surface (sole tab popped out leaving main: None): fills primary cleanly.
    let single_layout = DockLayout::single(DockNode::tabs([item(20)]));
    let mut ds_empty = Dockspace::from_layout(single_layout, DockPolicy::default()).expect("valid");
    let loc20 = ds_empty.item_location(item(20)).expect("loc20");
    let pop_empty = ds_empty
        .pop_out(
            DragSource::Tab {
                tabs: loc20.node,
                key: TabKey::Item(item(20)),
            },
            None,
            None,
        )
        .expect("pop out sole item");
    assert!(ds_empty.to_layout().surfaces[0].main.is_none());
    ds_empty
        .dock_back_to_primary(pop_empty)
        .expect("dock back into vacant primary");
    assert_eq!(ds_empty.surface_kind(pop_empty), None);
    assert_eq!(
        ds_empty
            .item_location(item(20))
            .expect("loc20 back")
            .surface,
        MAIN_SURFACE
    );
}

#[cfg(feature = "serde")]
#[test]
fn persistence_external_keys_round_trip_and_unknown_placeholder_preservation() {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([item(1), item(2)]), DockNode::pane(item(3))],
        )
        .expect("split"),
    );
    let ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("valid");
    let mut keys = ItemKeyMap::new();
    keys.bind(item(1), "editor:main.rs").expect("k1");
    keys.bind(item(2), "editor:lib.rs").expect("k2");
    keys.bind(item(3), "terminal:default").expect("k3");

    let doc = ds.save_document(&keys, Some(1)).expect("save");
    let json = doc.to_json_pretty().expect("serialize");
    let parsed = DockDocument::from_json(&json).expect("deserialize");
    assert_eq!(parsed.schema_version, DOCK_DOCUMENT_SCHEMA_VERSION);

    // Restore when `editor:lib.rs` is not yet mounted (plugin unloaded) -> preserved as placeholder!
    let mut restore_keys = ItemKeyMap::new();
    restore_keys.bind(item(10), "editor:main.rs").expect("rk1");
    restore_keys
        .bind(item(30), "terminal:default")
        .expect("rk3");

    let mut restored = Dockspace::from_layout(
        DockLayout::single(DockNode::pane(item(999))),
        DockPolicy::default(),
    )
    .expect("empty");
    let report = restored
        .load_document(parsed, &mut restore_keys, |k| k.as_str() != "editor:lib.rs")
        .expect("load");
    assert_eq!(report.unknown_keys.len(), 1);
    assert_eq!(report.unknown_keys[0].1, ExternalKey::new("editor:lib.rs"));
    assert!(restored.item_location(item(10)).is_some());
    assert!(restored.item_location(item(30)).is_some());

    // Saving again preserves the unknown key!
    let doc2 = restored
        .save_document(&restore_keys, Some(1))
        .expect("resave");
    let json2 = doc2.to_json_pretty().expect("reserialize");
    assert!(
        json2.contains("editor:lib.rs"),
        "unknown placeholder must survive round-trip"
    );
}
