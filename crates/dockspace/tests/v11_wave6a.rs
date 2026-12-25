//! Contract tests for v0.11.0 Wave 6A: first-class tab pinning, optional `LayoutHistory`,
//! focus region/visual tab helpers, and multiview placement helpers.

use std::time::Duration;

use dockspace::*;

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const C: ItemId = ItemId::const_new::<3>();
const D: ItemId = ItemId::const_new::<4>();
const E: ItemId = ItemId::const_new::<5>();
const F: ItemId = ItemId::const_new::<6>();
const S: SurfaceId = MAIN_SURFACE;
const LTR: LayoutDirection = LayoutDirection::Ltr;
const RTL: LayoutDirection = LayoutDirection::Rtl;

fn rect(x: f64, y: f64, w: f64, h: f64) -> LogicalRect {
    LogicalRect::new(x, y, w, h).unwrap()
}

fn work() -> LogicalRect {
    rect(0.0, 0.0, 1000.0, 600.0)
}

fn member_keys(ds: &Dockspace, tabs: NodeId) -> Vec<(TabKey, bool)> {
    ds.tabs_members(tabs)
        .unwrap()
        .into_iter()
        .map(|m| (m.key, m.pinned))
        .collect()
}

// ============================================================================
// 1. First-class Tab Pinning
// ============================================================================

#[test]
fn tab_pinning_partition_selection_events_and_idempotency() {
    let layout = DockLayout::single(
        DockNode::tabs([A, B, C, D])
            .with_selected(2) // C selected
            .with_pinned_count(99), // clamps to 4 on import
    );
    let ds_clamped = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let tabs_clamped = ds_clamped.item_location(A).unwrap().node;
    assert_eq!(ds_clamped.pinned_tab_count(tabs_clamped), 4);
    assert!(ds_clamped.is_tab_pinned(tabs_clamped, D.into()));
    let exported = ds_clamped.to_layout();
    match &exported.surfaces[0].main.as_ref().unwrap().node {
        DockNode::Tabs { pinned_count, .. } => assert_eq!(*pinned_count, 4),
        other => panic!("expected Tabs, got {other:?}"),
    }

    // Standard pin / unpin flow starting from zero pinned tabs.
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B, C, D]).with_selected(2)),
        DockPolicy::default(),
    )
    .unwrap();
    let tabs = ds.item_location(A).unwrap().node;
    assert_eq!(ds.pinned_tab_count(tabs), 0);
    assert!(!ds.is_tab_pinned(tabs, A.into()));
    assert!(ds.can_pin_tab(tabs, C.into()));
    assert!(!ds.can_unpin_tab(tabs, C.into()));

    // TabMemberInfo::new defaults pinned = false and supports .with_pinned(true).
    let info = TabMemberInfo::new(A.into());
    assert!(!info.pinned);
    assert!(info.with_pinned(true).pinned);

    // Pin selected tab C -> moves to index 0, stays selected, bumps GEOMETRY | DURABLE.
    ds.drain_events();
    let before = ds.revision();
    ds.pin_tab(tabs, C.into()).unwrap();
    assert_eq!(
        member_keys(&ds, tabs),
        vec![
            (C.into(), true),
            (A.into(), false),
            (B.into(), false),
            (D.into(), false),
        ]
    );
    assert_eq!(ds.selected_tab(tabs), Some(C.into()));
    assert_eq!(ds.pinned_tab_count(tabs), 1);
    assert!(ds.is_tab_pinned(tabs, C.into()));
    assert!(!ds.can_pin_tab(tabs, C.into()));
    assert!(ds.can_unpin_tab(tabs, C.into()));
    assert_eq!(ds.geometry_version(), before.geometry + 1);
    assert_eq!(ds.durable_version(), before.durable + 1);
    assert_eq!(ds.z_order_version(), before.z_order);
    assert_eq!(
        ds.drain_events(),
        vec![
            DockEvent::TabPinnedChanged {
                node: tabs,
                tab: C.into(),
                pinned: true,
            },
            DockEvent::LayoutChanged {
                version: before.version + 1,
            },
        ]
    );

    // Idempotent no-op when already pinned.
    let rev_after_pin = ds.revision();
    ds.pin_tab(tabs, C.into()).unwrap();
    assert_eq!(ds.revision(), rev_after_pin);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);

    // Pin unselected tab D -> moves to end of pinned prefix (index 1); C remains selected.
    ds.pin_tab(tabs, D.into()).unwrap();
    assert_eq!(
        member_keys(&ds, tabs),
        vec![
            (C.into(), true),
            (D.into(), true),
            (A.into(), false),
            (B.into(), false),
        ]
    );
    assert_eq!(ds.selected_tab(tabs), Some(C.into()));
    assert_eq!(ds.pinned_tab_count(tabs), 2);
    ds.drain_events();

    // Unpin C (at index 0) -> moves to start of unpinned zone (index 1 = pinned_count - 1); C remains selected!
    let rev_before_unpin = ds.revision();
    ds.unpin_tab(tabs, C.into()).unwrap();
    assert_eq!(
        member_keys(&ds, tabs),
        vec![
            (D.into(), true),
            (C.into(), false),
            (A.into(), false),
            (B.into(), false),
        ]
    );
    assert_eq!(ds.selected_tab(tabs), Some(C.into()));
    assert_eq!(ds.pinned_tab_count(tabs), 1);
    assert_eq!(
        ds.drain_events(),
        vec![
            DockEvent::TabPinnedChanged {
                node: tabs,
                tab: C.into(),
                pinned: false,
            },
            DockEvent::LayoutChanged {
                version: rev_before_unpin.version + 1,
            },
        ]
    );

    // Idempotent no-op when already unpinned.
    let rev_after_unpin = ds.revision();
    ds.unpin_tab(tabs, C.into()).unwrap();
    assert_eq!(ds.revision(), rev_after_unpin);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);

    // Policy lock rejects pin and unpin and updates capabilities.
    ds.policy_mut().locked = true;
    assert!(!ds.can_pin_tab(tabs, A.into()));
    assert!(!ds.can_unpin_tab(tabs, D.into()));
    let caps_d = ds.tab_capabilities(tabs, D.into()).unwrap();
    assert!(caps_d.pinned && !caps_d.can_pin && !caps_d.can_unpin && !caps_d.can_close);
    assert!(matches!(
        ds.pin_tab(tabs, A.into()),
        Err(DockError::PolicyRejected(_))
    ));
    assert!(matches!(
        ds.unpin_tab(tabs, D.into()),
        Err(DockError::PolicyRejected(_))
    ));
    assert!(matches!(
        ds.set_tab_pinned(tabs, D.into(), true),
        Err(DockError::PolicyRejected(_))
    ));

    // Error handling for unknown node and missing tab key.
    ds.policy_mut().locked = false;
    assert!(matches!(
        ds.pin_tab(NodeId::const_new::<999>(), A.into()),
        Err(DockError::UnknownNode(_))
    ));
    assert!(matches!(
        ds.pin_tab(tabs, E.into()),
        Err(DockError::InvalidLayout(_))
    ));
}

#[test]
fn hidden_pinned_tab_bumps_durable_only_and_preserves_partition() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B, C]).with_selected(0)).with_hidden_items([B]),
        DockPolicy::default(),
    )
    .unwrap();
    let tabs = ds.item_location(A).unwrap().node;
    ds.drain_events();
    let before = ds.revision();

    // Pinning hidden tab B moves it into the leading pinned prefix and bumps DURABLE only.
    ds.pin_tab(tabs, B.into()).unwrap();
    assert_eq!(
        member_keys(&ds, tabs),
        vec![(B.into(), true), (A.into(), false), (C.into(), false)]
    );
    assert_eq!(ds.pinned_tab_count(tabs), 1);
    assert_eq!(ds.selected_tab(tabs), Some(A.into()));
    assert_eq!(ds.geometry_version(), before.geometry);
    assert_eq!(ds.z_order_version(), before.z_order);
    assert_eq!(ds.durable_version(), before.durable + 1);
    assert_eq!(
        ds.drain_events(),
        vec![
            DockEvent::TabPinnedChanged {
                node: tabs,
                tab: B.into(),
                pinned: true,
            },
            DockEvent::LayoutChanged {
                version: before.version + 1,
            },
        ]
    );

    // Revealing B keeps it pinned at index 0.
    ds.set_item_visibility(B, true).unwrap();
    assert!(ds.is_tab_pinned(tabs, B.into()));
    assert_eq!(ds.pinned_tab_count(tabs), 1);
    assert_eq!(ds.tabs_members(tabs).unwrap()[0].key, B.into());
    assert!(ds.tabs_members(tabs).unwrap()[0].visible);
}

#[test]
fn reorder_tab_and_add_item_enforce_pinned_partition() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B, C, D]).with_pinned_count(2)),
        DockPolicy::default(),
    )
    .unwrap();
    let tabs = ds.item_location(A).unwrap().node;

    // Reordering pinned A past pinned zone clamps to index 1.
    assert!(ds.reorder_tab(tabs, A.into(), 99).unwrap());
    assert_eq!(
        member_keys(&ds, tabs),
        vec![
            (B.into(), true),
            (A.into(), true),
            (C.into(), false),
            (D.into(), false),
        ]
    );
    // Reordering pinned A to index 99 again is a no-op (already at pinned_count - 1).
    assert!(!ds.reorder_tab(tabs, A.into(), 99).unwrap());

    // Reordering unpinned D to index 0 clamps to pinned_count (index 2).
    assert!(ds.reorder_tab(tabs, D.into(), 0).unwrap());
    assert_eq!(
        member_keys(&ds, tabs),
        vec![
            (B.into(), true),
            (A.into(), true),
            (D.into(), false),
            (C.into(), false),
        ]
    );
    // Reordering unpinned D to index 0 again is a no-op (already at pinned_count).
    assert!(!ds.reorder_tab(tabs, D.into(), 0).unwrap());

    // add_item at index 0 clamps into pinned_count..=len (index 2) and inserts unpinned.
    ds.add_item(E, tabs, DropZone::Center, Some(0)).unwrap();
    assert_eq!(
        member_keys(&ds, tabs),
        vec![
            (B.into(), true),
            (A.into(), true),
            (E.into(), false),
            (D.into(), false),
            (C.into(), false),
        ]
    );
    assert_eq!(ds.pinned_tab_count(tabs), 2);
}

#[test]
fn drag_tab_gap_clamps_for_pinned_unpinned_cross_bar_and_external_drags() {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::tabs([A, B, C, D]).with_pinned_count(2),
                DockNode::tabs([E, F]).with_pinned_count(1),
            ],
        )
        .unwrap(),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let left_tabs = ds.item_location(A).unwrap().node;
    let right_tabs = ds.item_location(E).unwrap().node;
    let frame = ds.solve(S, work(), LTR, &DefaultMetrics).unwrap();
    let left_hdr = frame.tabs(left_tabs).unwrap().header_bounds.unwrap();
    let right_hdr = frame.tabs(right_tabs).unwrap().header_bounds.unwrap();

    // 1. Same-bar pinned tab drag (A at 0 dragged to slot 4 -> clamped to 2 -> lands at index 1).
    ds.begin_drag(
        DragSource::Tab {
            tabs: left_tabs,
            key: A.into(),
        },
        LogicalPoint::ZERO,
        None,
    )
    .unwrap();
    let mut upd = DragUpdate::local(S, left_hdr.center(), work(), LTR, Duration::ZERO);
    upd.tab_slot = Some(TabDropSlot {
        surface: S,
        tabs_node: left_tabs,
        index: 4,
        hovered_tab: None,
    });
    let status = ds.update_drag(&upd, &DefaultMetrics).unwrap();
    assert_eq!(
        status.target,
        Some(DragTarget::TabGap {
            surface: S,
            tabs_node: left_tabs,
            index: 2,
        })
    );
    let overlay_frame = ds.solve(S, work(), LTR, &DefaultMetrics).unwrap();
    assert_eq!(overlay_frame.overlay.unwrap().tab_gap.unwrap().index, 2);
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
    assert_eq!(
        member_keys(&ds, left_tabs),
        vec![
            (B.into(), true),
            (A.into(), true),
            (C.into(), false),
            (D.into(), false),
        ]
    );

    // 2. Same-bar unpinned tab drag (D at 3 dragged to slot 0 -> clamped to 2 -> lands at index 2).
    ds.begin_drag(
        DragSource::Tab {
            tabs: left_tabs,
            key: D.into(),
        },
        LogicalPoint::ZERO,
        None,
    )
    .unwrap();
    upd.tab_slot = Some(TabDropSlot {
        surface: S,
        tabs_node: left_tabs,
        index: 0,
        hovered_tab: None,
    });
    let status = ds.update_drag(&upd, &DefaultMetrics).unwrap();
    assert_eq!(
        status.target,
        Some(DragTarget::TabGap {
            surface: S,
            tabs_node: left_tabs,
            index: 2,
        })
    );
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
    assert_eq!(
        member_keys(&ds, left_tabs),
        vec![
            (B.into(), true),
            (A.into(), true),
            (D.into(), false),
            (C.into(), false),
        ]
    );

    // 3. External drag onto left_tabs at slot 0 -> clamps to pinned_count (2).
    let ext = ds
        .update_external_drag(
            S,
            left_hdr.center(),
            work(),
            LTR,
            Some(TabDropSlot {
                surface: S,
                tabs_node: left_tabs,
                index: 0,
                hovered_tab: None,
            }),
            &DefaultMetrics,
            Duration::ZERO,
        )
        .unwrap();
    assert_eq!(ext.target.unwrap().tab_index, Some(2));
    assert_eq!(ext.overlay.tab_gap.unwrap().index, 2);
    ds.clear_external_drag();

    // 4. Cross-bar drag of pinned tab B into right_tabs at slot 0 -> clamps to right pinned_count (1) and unpins B!
    ds.begin_drag(
        DragSource::Tab {
            tabs: left_tabs,
            key: B.into(),
        },
        LogicalPoint::ZERO,
        None,
    )
    .unwrap();
    let mut cross = DragUpdate::local(S, right_hdr.center(), work(), LTR, Duration::ZERO);
    cross.tab_slot = Some(TabDropSlot {
        surface: S,
        tabs_node: right_tabs,
        index: 0,
        hovered_tab: None,
    });
    let status = ds.update_drag(&cross, &DefaultMetrics).unwrap();
    assert_eq!(
        status.target,
        Some(DragTarget::TabGap {
            surface: S,
            tabs_node: right_tabs,
            index: 1,
        })
    );
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
    assert_eq!(ds.pinned_tab_count(left_tabs), 1);
    assert_eq!(
        member_keys(&ds, right_tabs),
        vec![(E.into(), true), (B.into(), false), (F.into(), false)]
    );

    // 5. Splitting, floating, or popping out a pinned tab unpins it naturally.
    assert!(ds.is_tab_pinned(left_tabs, A.into()));
    ds.split_tab(left_tabs, A.into(), DropZone::Bottom).unwrap();
    let split_tabs = ds.item_location(A).unwrap().node;
    assert!(!ds.is_tab_pinned(split_tabs, A.into()));

    assert!(ds.is_tab_pinned(right_tabs, E.into()));
    let floated = ds
        .float_source(
            DragSource::Tab {
                tabs: right_tabs,
                key: E.into(),
            },
            S,
            rect(50.0, 50.0, 300.0, 200.0),
            None,
        )
        .unwrap();
    let float_tabs = ds.item_location(E).unwrap().node;
    assert!(!ds.is_tab_pinned(float_tabs, E.into()));
    assert_eq!(ds.contained_floatings(S), vec![floated]);

    ds.pin_tab(float_tabs, E.into()).unwrap();
    assert!(ds.is_tab_pinned(float_tabs, E.into()));
    let pop = ds
        .pop_out(
            DragSource::Tab {
                tabs: float_tabs,
                key: E.into(),
            },
            None,
            None,
        )
        .unwrap();
    let pop_tabs = ds.item_location(E).unwrap().node;
    assert_eq!(ds.item_location(E).unwrap().surface, pop);
    assert!(!ds.is_tab_pinned(pop_tabs, E.into()));
}

#[test]
fn tab_gap_identity_invalidates_on_in_place_pin_or_unpin() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B])),
        DockPolicy::default(),
    )
    .unwrap();
    let tabs = ds.item_location(A).unwrap().node;
    let hdr = ds
        .solve(S, work(), LTR, &DefaultMetrics)
        .unwrap()
        .tabs(tabs)
        .unwrap()
        .header_bounds
        .unwrap();

    // Capture at index 0 before pinning A in place.
    let gap = ds.capture_tab_gap_identity(tabs, 0, hdr).unwrap();
    assert_eq!(gap.pinned_count, 0);
    assert!(ds.validate_tab_gap_identity(&gap, hdr));

    // Pin A in place: before/after/visible_tab_keys are unchanged, only pinned_count changed!
    ds.pin_tab(tabs, A.into()).unwrap();
    assert!(!ds.validate_tab_gap_identity(&gap, hdr));

    // Re-capture at index 1 with pinned_count = 1, then unpin A in place.
    let gap1 = ds.capture_tab_gap_identity(tabs, 1, hdr).unwrap();
    assert_eq!(gap1.pinned_count, 1);
    assert!(ds.validate_tab_gap_identity(&gap1, hdr));
    ds.unpin_tab(tabs, A.into()).unwrap();
    assert!(!ds.validate_tab_gap_identity(&gap1, hdr));
}

#[test]
fn close_authority_blocks_interactive_close_of_pinned_tabs_but_allows_shutdown_and_programmatic() {
    let pop_surf = SurfaceId::const_new::<2>();
    let pop_root = RootId::const_new::<2>();
    let float_id = FloatingId::const_new::<3>();
    let float_root = RootId::const_new::<3>();

    let main_tabs_decl = DockNode::composed_tabs([
        TabDecl::Item(A),                             // pinned direct item
        DockNode::tabs([B, C]).named_tab("SubGroup"), // pinned direct layout tab
        TabDecl::Item(D),                             // unpinned direct item
    ])
    .with_pinned_count(2);

    let main_surface = DockSurface::new(S, DockRoot::new(MAIN_ROOT, main_tabs_decl)).with_floating(
        FloatingSpec::new(
            float_id,
            DockRoot::new(float_root, DockNode::tabs([E]).with_pinned_count(1)),
            rect(40.0, 40.0, 260.0, 180.0),
        ),
    );
    let popout_surface = DockSurface::new(
        pop_surf,
        DockRoot::new(pop_root, DockNode::tabs([F]).with_pinned_count(1)),
    );

    let mut ds = Dockspace::from_layout(
        DockLayout::new([main_surface, popout_surface]).unwrap(),
        DockPolicy::default().with_close(ClosePolicy::Confirm),
    )
    .unwrap();
    let main_tabs = ds.item_location(A).unwrap().node;
    let sub_layout_node = ds.item_location(B).unwrap().node;
    let sub_key = TabKey::Layout(sub_layout_node);

    // Pinned direct item A rejects interactive close.
    assert!(!ds.can_close_tab(main_tabs, A.into()));
    let caps_a = ds.tab_capabilities(main_tabs, A.into()).unwrap();
    assert!(caps_a.pinned && !caps_a.can_pin && caps_a.can_unpin);
    assert!(!caps_a.can_close && !caps_a.requires_confirmation);
    assert!(matches!(
        ds.can_close_item(A),
        Err(DockError::PolicyRejected(_))
    ));
    assert!(matches!(
        ds.can_close_scope(CloseScope::Item(A)),
        Err(DockError::PolicyRejected(_))
    ));
    assert!(matches!(
        ds.request_interactive_close(CloseScope::Item(A)),
        Err(DockError::PolicyRejected(_))
    ));
    let solved = ds.solve(S, work(), LTR, &DefaultMetrics).unwrap();
    assert!(!solved.tabs(main_tabs).unwrap().can_close_active);

    // Pinned direct layout tab rejects interactive close via CloseScope::Node(sub).
    assert!(!ds.can_close_tab(main_tabs, sub_key));
    let caps_sub = ds.tab_capabilities(main_tabs, sub_key).unwrap();
    assert!(caps_sub.pinned && !caps_sub.can_close && !caps_sub.requires_confirmation);
    assert!(matches!(
        ds.can_close_scope(CloseScope::Node(sub_layout_node)),
        Err(DockError::PolicyRejected(_))
    ));
    assert!(matches!(
        ds.request_interactive_close(CloseScope::Node(sub_layout_node)),
        Err(DockError::PolicyRejected(_))
    ));
    ds.select_tab(main_tabs, sub_key).unwrap();
    assert!(
        !ds.solve(S, work(), LTR, &DefaultMetrics)
            .unwrap()
            .tabs(main_tabs)
            .unwrap()
            .can_close_active
    );

    // Unpinned direct item B inside the pinned layout tab CAN be closed interactively.
    assert!(ds.can_close_tab(sub_layout_node, B.into()));
    assert!(ds.can_close_item(B).is_ok());

    // Unpinned direct item D CAN be closed interactively (requires confirmation).
    assert!(ds.can_close_tab(main_tabs, D.into()));
    let caps_d = ds.tab_capabilities(main_tabs, D.into()).unwrap();
    assert!(!caps_d.pinned && caps_d.can_pin && !caps_d.can_unpin);
    assert!(caps_d.can_close && caps_d.requires_confirmation);
    ds.select_tab(main_tabs, D.into()).unwrap();
    assert!(
        ds.solve(S, work(), LTR, &DefaultMetrics)
            .unwrap()
            .tabs(main_tabs)
            .unwrap()
            .can_close_active
    );

    // CloseScope::Root (floating) and CloseScope::Surface (popout) STILL close pinned tabs cleanly.
    assert!(ds.can_close_scope(CloseScope::Root(float_root)).is_ok());
    assert!(ds.can_close_scope(CloseScope::Surface(pop_surf)).is_ok());
    assert!(ds.can_close_for_shutdown(CloseScope::Item(A)).is_ok());
    assert!(ds.can_close_for_shutdown(CloseScope::Surface(S)).is_ok());

    // Surface close batch closes popout containing pinned tab F cleanly.
    let batch_start = ds.begin_surface_close_batch([pop_surf]).unwrap();
    match batch_start {
        SurfaceCloseStart::Pending {
            mut batch,
            new_plans,
        } => {
            for token in new_plans
                .iter()
                .flat_map(|p| p.pending_items.iter().map(|i| i.token))
            {
                assert!(batch.approve_token(token));
            }
            let closed = batch.commit(&mut ds, &[pop_surf]).unwrap();
            assert_eq!(closed, vec![F]);
        }
        SurfaceCloseStart::Immediate { closed_items } => {
            assert_eq!(closed_items, vec![F]);
        }
    }
    assert!(ds.item_location(F).is_none());

    // Programmatic remove_item and remove_items STILL close pinned tabs cleanly.
    assert!(ds.remove_item(A).unwrap());
    assert!(ds.item_location(A).is_none());
    assert_eq!(ds.pinned_tab_count(main_tabs), 1);
    assert_eq!(ds.remove_items([E]).unwrap(), vec![E]);
    assert!(ds.item_location(E).is_none());
}

#[test]
fn close_node_and_sole_item_of_pinned_layout_are_rejected_while_shutdown_succeeds() {
    let layout = DockLayout::single(
        DockNode::composed_tabs([
            TabDecl::Item(A),
            DockNode::tabs([B, C]).named_tab("PinnedSub"),
            DockNode::tabs([D, E])
                .with_pinned_count(1)
                .named_tab("UnpinnedSubWithPinnedChild"),
        ])
        .with_pinned_count(2),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let main_tabs = ds.item_location(A).unwrap().node;
    let pinned_sub = ds.item_location(B).unwrap().node;
    let unpinned_sub = ds.item_location(D).unwrap().node;

    // CloseScope::Node on a Tabs container holding pinned tabs is rejected.
    assert!(matches!(
        ds.can_close_scope(CloseScope::Node(main_tabs)),
        Err(DockError::PolicyRejected(_))
    ));
    assert!(matches!(
        ds.request_interactive_close(CloseScope::Node(main_tabs)),
        Err(DockError::PolicyRejected(_))
    ));

    // Unpinned TabKey::Layout containing a pinned child is rejected interactively.
    let unpinned_sub_key = TabKey::Layout(unpinned_sub);
    assert!(!ds.is_tab_pinned(main_tabs, unpinned_sub_key));
    assert!(!ds.can_close_tab(main_tabs, unpinned_sub_key));
    assert!(matches!(
        ds.can_close_scope(CloseScope::Node(unpinned_sub)),
        Err(DockError::PolicyRejected(_))
    ));
    assert!(matches!(
        ds.request_interactive_close(CloseScope::Node(unpinned_sub)),
        Err(DockError::PolicyRejected(_))
    ));

    // Closing B inside 2-item pinned layout tab [B, C] is allowed while C survives.
    assert!(ds.can_close_item(B).is_ok());
    let res = ds.request_interactive_close(CloseScope::Item(B)).unwrap();
    assert_eq!(res.outcome, CloseOutcome::Closed { items: vec![B] });

    // Now C is the sole surviving item inside the pinned layout tab -> interactive close rejected!
    assert!(!ds.is_tab_pinned(pinned_sub, C.into()));
    assert!(!ds.can_close_tab(pinned_sub, C.into()));
    assert!(matches!(
        ds.can_close_item(C),
        Err(DockError::PolicyRejected(
            "cannot close the last item of a pinned layout tab"
        ))
    ));
    assert!(matches!(
        ds.request_interactive_close(CloseScope::Item(C)),
        Err(DockError::PolicyRejected(
            "cannot close the last item of a pinned layout tab"
        ))
    ));
    assert!(ds.item_location(C).is_some());

    // Shutdown authority still permits closing C and the full surface cleanly.
    assert!(ds.can_close_for_shutdown(CloseScope::Item(C)).is_ok());
    assert!(ds.can_close_for_shutdown(CloseScope::Surface(S)).is_ok());
    let SurfaceCloseStart::Immediate { closed_items } = ds.begin_surface_close_batch([S]).unwrap()
    else {
        panic!("expected immediate shutdown close");
    };
    assert!(closed_items.contains(&C));
    assert!(ds.item_location(C).is_none());
}

#[test]
fn pinning_invalidates_pending_interactive_close_plans_but_preserves_shutdown_batch() {
    let pop_surf = SurfaceId::const_new::<2>();
    let pop_root = RootId::const_new::<2>();
    let main_surface = DockSurface::new(
        S,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::composed_tabs([
                TabDecl::Item(A),
                DockNode::tabs([B, C]).named_tab("Sub"),
                TabDecl::Item(D),
            ]),
        ),
    );
    let pop_surface = DockSurface::new(pop_surf, DockRoot::new(pop_root, DockNode::tabs([E, F])));
    let mut ds = Dockspace::from_layout(
        DockLayout::new([main_surface, pop_surface]).unwrap(),
        DockPolicy::default().with_close(ClosePolicy::Confirm),
    )
    .unwrap();
    let main_tabs = ds.item_location(A).unwrap().node;
    let sub_node = ds.item_location(B).unwrap().node;
    let pop_tabs = ds.item_location(E).unwrap().node;

    // 1. Pending interactive close on direct item A -> pin A -> token invalidated, A stays open.
    let CloseOutcome::Pending(item_plan) = ds
        .request_interactive_close(CloseScope::Item(A))
        .unwrap()
        .outcome
    else {
        panic!("expected pending item close plan");
    };
    let item_token = item_plan.pending_items[0].token;
    assert!(ds.is_close_token_valid(item_token));

    ds.pin_tab(main_tabs, A.into()).unwrap();
    assert!(!ds.is_close_token_valid(item_token));
    assert_eq!(
        ds.resolve_close(item_token, CloseDecision::Approve),
        CloseResolution::Stale
    );
    assert!(ds.item_location(A).is_some());

    // Unpinning does not revive the discarded token.
    ds.unpin_tab(main_tabs, A.into()).unwrap();
    assert!(!ds.is_close_token_valid(item_token));

    // 2. Pending interactive close on TabKey::Layout -> pin layout tab -> token invalidated.
    let CloseOutcome::Pending(layout_plan) = ds
        .request_interactive_close(CloseScope::Node(sub_node))
        .unwrap()
        .outcome
    else {
        panic!("expected pending layout close plan");
    };
    let layout_token = layout_plan.pending_items[0].token;
    assert!(ds.is_close_token_valid(layout_token));

    ds.pin_tab(main_tabs, TabKey::Layout(sub_node)).unwrap();
    assert!(!ds.is_close_token_valid(layout_token));
    assert_eq!(
        ds.resolve_close(layout_token, CloseDecision::Approve),
        CloseResolution::Stale
    );
    assert!(ds.item_location(B).is_some());
    assert!(ds.item_location(C).is_some());

    // 3. Pending interactive close on item B inside pinned [B, C] -> remove C -> B is now sole
    //    survivor -> pending token becomes stale!
    let CloseOutcome::Pending(sub_item_plan) = ds
        .request_interactive_close(CloseScope::Item(B))
        .unwrap()
        .outcome
    else {
        panic!("expected pending sub-item close plan");
    };
    let sub_item_token = sub_item_plan.pending_items[0].token;
    assert!(ds.is_close_token_valid(sub_item_token));
    assert!(ds.remove_item(C).unwrap());
    assert!(!ds.is_close_token_valid(sub_item_token));
    assert_eq!(
        ds.resolve_close(sub_item_token, CloseDecision::Approve),
        CloseResolution::Stale
    );
    assert!(ds.item_location(B).is_some());

    // 4. Shutdown SurfaceCloseBatch stays valid after pinning and unpinning tabs on the surface.
    let SurfaceCloseStart::Pending {
        mut batch,
        new_plans,
    } = ds.begin_surface_close_batch([pop_surf]).unwrap()
    else {
        panic!("expected pending surface close batch");
    };
    ds.pin_tab(pop_tabs, E.into()).unwrap();
    assert!(batch.is_current(&ds, &[pop_surf]));
    ds.unpin_tab(pop_tabs, E.into()).unwrap();
    assert!(batch.is_current(&ds, &[pop_surf]));
    ds.pin_tab(pop_tabs, F.into()).unwrap();
    assert!(batch.is_current(&ds, &[pop_surf]));
    for token in new_plans
        .iter()
        .flat_map(|p| p.pending_items.iter().map(|item| item.token))
    {
        assert!(batch.approve_token(token));
    }
    let closed = batch.commit(&mut ds, &[pop_surf]).unwrap();
    assert_eq!(closed.len(), 2);
    assert!(ds.item_location(E).is_none());
    assert!(ds.item_location(F).is_none());
}

#[test]
fn dragging_pinned_tab_onto_own_container_center_preserves_pin_state() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B, C]).with_pinned_count(2)),
        DockPolicy::default(),
    )
    .unwrap();
    let tabs = ds.item_location(A).unwrap().node;
    let solved = ds.solve(S, work(), LTR, &DefaultMetrics).unwrap();
    let content_center = solved.tabs(tabs).unwrap().content_bounds.center();

    // Drag pinned tab A onto its own container's DropZone::Center.
    ds.begin_drag(
        DragSource::Tab {
            tabs,
            key: A.into(),
        },
        LogicalPoint::ZERO,
        None,
    )
    .unwrap();
    let upd = DragUpdate::local(S, content_center, work(), LTR, Duration::ZERO);
    let status = ds.update_drag(&upd, &DefaultMetrics).unwrap();
    assert_eq!(
        status.target,
        Some(DragTarget::Node {
            surface: S,
            node: tabs,
            zone: DropZone::Center,
        })
    );
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);

    // A stays pinned inside the pinned prefix (reordered to index 1, still before unpinned C).
    assert_eq!(
        member_keys(&ds, tabs),
        vec![(B.into(), true), (A.into(), true), (C.into(), false)]
    );
    assert_eq!(ds.pinned_tab_count(tabs), 2);
    assert!(ds.is_tab_pinned(tabs, A.into()));
}

#[test]
fn layout_history_ignores_aborted_transaction_stamps_and_captures_real_edit() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B, C]).with_selected(0)),
        DockPolicy::default(),
    )
    .unwrap();
    let tabs = ds.item_location(A).unwrap().node;
    let mut hist = LayoutHistory::with_initial(8, &ds);
    assert_eq!(hist.len(), 1);

    // 1. Mutate + record(staged) inside a rolled-back transaction at durable_version == 2.
    let err = ds.try_transaction_with_error(|staged| {
        staged.select_tab(tabs, B.into()).unwrap();
        assert!(hist.record(staged));
        Err::<(), &'static str>("rollback")
    });
    assert_eq!(err, Err("rollback"));
    assert_eq!(ds.selected_tab(tabs), Some(A.into()));

    // Perform a DIFFERENT real durable edit L3 at the exact same durable_version == 2.
    ds.select_tab(tabs, C.into()).unwrap();
    assert!(hist.record(&ds));
    assert_eq!(hist.current(), Some(&ds.to_layout()));
    assert!(!hist.record(&ds)); // committed fast path still deduplicates

    // 2. apply_undo(staged) inside a rolled-back transaction must not poison subsequent record.
    let err = ds.try_transaction_with_error(|staged| {
        assert!(hist.apply_undo(staged).unwrap());
        Err::<(), &'static str>("rollback-undo")
    });
    assert_eq!(err, Err("rollback-undo"));
    // Real durable edit on ds at the exact same durable_version that staged reached!
    ds.pin_tab(tabs, C.into()).unwrap();
    assert!(hist.record(&ds));
    assert_eq!(hist.current(), Some(&ds.to_layout()));
}

#[test]
fn empty_or_whitespace_explicit_titles_fall_back_to_active_item() {
    let fl_id = FloatingId::const_new::<20>();
    let fl_root = RootId::const_new::<21>();
    let surface = DockSurface::new(
        S,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::composed_tabs([
                TabDecl::Layout {
                    title: "   ".into(),
                    node: Box::new(DockNode::tabs([A, B]).with_selected(1)),
                },
                TabDecl::Layout {
                    title: String::new(),
                    node: Box::new(DockNode::pane(C)),
                },
            ]),
        )
        .with_title("  \t "),
    )
    .with_floating(FloatingSpec::new(
        fl_id,
        DockRoot::new(fl_root, DockNode::tabs([D])).with_title("   "),
        rect(40.0, 40.0, 240.0, 180.0),
    ));
    let ds =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let main_tabs = ds.tabs_members(ds.item_location(A).unwrap().node).unwrap();
    assert_eq!(main_tabs.len(), 2);
    let sub_ab = ds.item_location(A).unwrap().node;
    let sub_c = ds.item_location(C).unwrap().node;
    let outer_tabs = ds
        .solve(S, work(), LTR, &DefaultMetrics)
        .unwrap()
        .main
        .unwrap()
        .tabs
        .into_iter()
        .find(|t| t.members.iter().any(|m| m.key == TabKey::Layout(sub_ab)))
        .unwrap()
        .node;

    // Whitespace / empty layout tab titles fall back to their active items (B and C).
    assert_eq!(
        ds.drag_title_source(DragSource::Tab {
            tabs: outer_tabs,
            key: TabKey::Layout(sub_ab),
        }),
        Some(TitleSource::Item(B))
    );
    assert_eq!(
        ds.drag_title_source(DragSource::Tab {
            tabs: outer_tabs,
            key: TabKey::Layout(sub_c),
        }),
        Some(TitleSource::Item(C))
    );

    // Whitespace root / surface / floating titles also fall back to their active item.
    assert_eq!(ds.root_title_source(MAIN_ROOT), Some(TitleSource::Item(B)));
    assert_eq!(ds.surface_title_source(S), Some(TitleSource::Item(B)));
    assert_eq!(ds.root_title_source(fl_root), Some(TitleSource::Item(D)));
    assert_eq!(
        ds.drag_title_source(DragSource::Floating(fl_id)),
        Some(TitleSource::Item(D))
    );
}

#[cfg(feature = "serde")]
fn build_balanced(start: u64, end: u64, depth: usize, keys: &mut ItemKeyMap) -> DockNode {
    if start == end {
        let item = ItemId::try_new(start).unwrap();
        keys.bind(item, format!("pane/{start}")).unwrap();
        return DockNode::tabs([item]);
    }
    let mid = u64::midpoint(start, end);
    let axis = if depth.is_multiple_of(2) {
        Axis::Horizontal
    } else {
        Axis::Vertical
    };
    DockNode::equal_split(
        axis,
        [
            build_balanced(start, mid, depth + 1, keys),
            build_balanced(mid + 1, end, depth + 1, keys),
        ],
    )
    .unwrap()
}

#[cfg(feature = "serde")]
#[test]
fn persistence_v4_pinning_roundtrip_zero_overhead_prune_placeholder_and_validation() {
    let mut keys = ItemKeyMap::new();
    for (id, key) in [
        (A, "p0"),
        (B, "p1_unknown"),
        (C, "p2"),
        (D, "u3_unknown"),
        (E, "u4"),
    ] {
        keys.bind(id, key).unwrap();
    }

    // 1. Zero extra bytes when pinned_count == 0 & backward compatibility without field.
    let unpinned_doc =
        DockDocument::from_layout(&DockLayout::single(DockNode::tabs([A, C, E])), &keys, None)
            .unwrap();
    let unpinned_json = unpinned_doc.to_json().unwrap();
    assert!(
        !unpinned_json.contains("pinned_count"),
        "pinned_count == 0 must omit field: {unpinned_json}"
    );
    let legacy_json = r#"{"schema_version":4,"surfaces":[{"id":1,"main":{"id":1,"root":0}}],"nodes":[{"k":"tabs","tabs":["p0","p2"]}]}"#;
    let mut legacy_keys = ItemKeyMap::new();
    let (legacy_layout, _) = DockDocument::from_json(legacy_json)
        .unwrap()
        .into_layout(&mut legacy_keys, |_| true)
        .unwrap();
    match &legacy_layout.surfaces[0].main.as_ref().unwrap().node {
        DockNode::Tabs { pinned_count, .. } => assert_eq!(*pinned_count, 0),
        other => panic!("expected Tabs, got {other:?}"),
    }

    // 2. Round-trip with pinned_count = 3 (including hidden pinned tab).
    let pinned_layout = DockLayout::single(DockNode::tabs([A, B, C, D, E]).with_pinned_count(3))
        .with_hidden_items([A]);
    let pinned_doc = DockDocument::from_layout(&pinned_layout, &keys, None).unwrap();
    let pinned_json = pinned_doc.to_json().unwrap();
    assert!(pinned_json.contains("\"pinned_count\":3"));

    let mut rt_keys = keys.clone();
    let (rt_layout, _) = DockDocument::from_json(&pinned_json)
        .unwrap()
        .into_layout(&mut rt_keys, |_| true)
        .unwrap();
    assert_eq!(rt_layout, pinned_layout);

    // 3. UnknownKeyPolicy::Prune recalculates surviving pinned_count (p0 & p2 survive -> 2).
    let mut prune_keys = ItemKeyMap::new();
    let (pruned_layout, report) = DockDocument::from_json(&pinned_json)
        .unwrap()
        .into_layout_with_policy(&mut prune_keys, UnknownKeyPolicy::Prune, |k| {
            !k.as_str().contains("unknown")
        })
        .unwrap();
    assert_eq!(report.pruned_keys.len(), 2);
    match &pruned_layout.surfaces[0].main.as_ref().unwrap().node {
        DockNode::Tabs {
            tabs, pinned_count, ..
        } => {
            assert_eq!(tabs.len(), 3);
            assert_eq!(*pinned_count, 2);
        }
        other => panic!("expected Tabs, got {other:?}"),
    }

    // 4. UnknownKeyPolicy::HidePlaceholder preserves pinned_count = 3 losslessly.
    let mut ph_keys = ItemKeyMap::new();
    let (ph_layout, ph_report) = DockDocument::from_json(&pinned_json)
        .unwrap()
        .into_layout_with_policy(&mut ph_keys, UnknownKeyPolicy::HidePlaceholder, |k| {
            !k.as_str().contains("unknown")
        })
        .unwrap();
    assert_eq!(ph_report.unknown_keys.len(), 2);
    match &ph_layout.surfaces[0].main.as_ref().unwrap().node {
        DockNode::Tabs {
            tabs, pinned_count, ..
        } => {
            assert_eq!(tabs.len(), 5);
            assert_eq!(*pinned_count, 3);
        }
        other => panic!("expected Tabs, got {other:?}"),
    }
    let resaved = DockDocument::from_layout(&ph_layout, &ph_keys, None).unwrap();
    assert_eq!(resaved, pinned_doc);

    // 5. Invalid pinned_count > tabs.len() fails with InvalidStructure without mutating keys.
    let invalid_json = r#"{"schema_version":4,"surfaces":[{"id":1,"main":{"id":1,"root":0}}],"nodes":[{"k":"tabs","tabs":["p0","p2"],"pinned_count":3}]}"#;
    let mut untouched = ItemKeyMap::new();
    untouched.bind(A, "existing").unwrap();
    let before_keys = untouched.clone();
    let err = DockDocument::from_json(invalid_json)
        .unwrap()
        .into_layout(&mut untouched, |_| true)
        .unwrap_err();
    assert!(matches!(
        err,
        DockError::Persistence(PersistenceError::InvalidStructure(_))
    ));
    assert_eq!(untouched, before_keys);

    // 6. 50-pane balanced budget still comfortably passes (< 6,000 compact / < 16,000 pretty).
    let mut keys50 = ItemKeyMap::new();
    let ds50 = Dockspace::from_layout(
        DockLayout::single(build_balanced(1, 50, 0, &mut keys50)),
        DockPolicy::default(),
    )
    .unwrap();
    let doc50 = ds50.save_document(&keys50, None).unwrap();
    let compact = doc50.to_json().unwrap();
    let pretty = doc50.to_json_pretty().unwrap();
    assert!(compact.len() < 6_000, "compact was {} bytes", compact.len());
    assert!(pretty.len() < 16_000, "pretty was {} bytes", pretty.len());
    assert!(!compact.contains("pinned_count"));
}

// ============================================================================
// 2. Optional Layout Undo/Redo (`LayoutHistory`)
// ============================================================================

#[test]
fn layout_history_record_dedup_undo_redo_truncation_capacity_and_rollback() {
    // Default capacity = 64; capacity 0 clamps to 1.
    let default_hist = LayoutHistory::default();
    assert_eq!(default_hist.capacity(), 64);
    assert!(default_hist.is_empty());
    assert_eq!(default_hist.len(), 0);
    assert!(!default_hist.can_undo());
    assert!(!default_hist.can_redo());
    assert_eq!(default_hist.undo_len(), 0);
    assert_eq!(default_hist.redo_len(), 0);
    assert!(default_hist.current().is_none());

    let mut cap1 = LayoutHistory::new(0);
    assert_eq!(cap1.capacity(), 1);
    assert!(cap1.record_layout(DockLayout::single(DockNode::tabs([A]))));
    assert!(cap1.record_layout(DockLayout::single(DockNode::tabs([B]))));
    assert_eq!(cap1.len(), 1);
    assert!(!cap1.can_undo());
    assert_eq!(
        cap1.current(),
        Some(&DockLayout::single(DockNode::tabs([B])))
    );

    // Seed with initial Dockspace and exercise O(1) fast path + value dedup + zoom invariance.
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B, C]).with_selected(0)),
        DockPolicy::default(),
    )
    .unwrap();
    let tabs = ds.item_location(A).unwrap().node;
    let mut hist = LayoutHistory::with_initial(3, &ds);
    assert_eq!(hist.len(), 1);
    assert!(!hist.record(&ds)); // O(1) fast path

    // Temporary zoom does not bump durable_version -> record is a no-op.
    ds.zoom(S, ZoomTarget::Item(A)).unwrap();
    assert!(!hist.record(&ds));
    ds.unzoom(S).unwrap();
    assert!(!hist.record(&ds));

    // Durable edit 1: select B.
    ds.select_tab(tabs, B.into()).unwrap();
    assert!(hist.record(&ds));
    assert_eq!(hist.len(), 2);
    assert_eq!(hist.undo_len(), 1);
    assert_eq!(hist.redo_len(), 0);

    // Durable edit 2: select C, then back to B before recording -> PartialEq value dedup!
    ds.select_tab(tabs, C.into()).unwrap();
    ds.select_tab(tabs, B.into()).unwrap();
    assert!(!hist.record(&ds));
    assert_eq!(hist.len(), 2);

    // Durable edit 3: pin C.
    ds.pin_tab(tabs, C.into()).unwrap();
    assert!(hist.record(&ds));
    assert_eq!(hist.len(), 3);
    assert_eq!(hist.undo_len(), 2);

    // Transactional apply_undo restores previous snapshot & immediate record() preserves redo stack!
    assert!(hist.apply_undo(&mut ds).unwrap());
    assert_eq!(hist.undo_len(), 1);
    assert_eq!(hist.redo_len(), 1);
    let tabs = ds.item_location(A).unwrap().node;
    assert_eq!(ds.pinned_tab_count(tabs), 0);
    assert_eq!(ds.selected_tab(tabs), Some(B.into()));
    assert!(!hist.record(&ds)); // must NOT wipe redo stack!
    assert_eq!(hist.redo_len(), 1);

    // Transactional apply_redo restores pinned C & immediate record() preserves cursor.
    assert!(hist.apply_redo(&mut ds).unwrap());
    let tabs = ds.item_location(A).unwrap().node;
    assert_eq!(ds.pinned_tab_count(tabs), 1);
    assert!(ds.is_tab_pinned(tabs, C.into()));
    assert!(!hist.record(&ds));
    assert!(!hist.apply_redo(&mut ds).unwrap()); // nothing left to redo

    // Undo once, then branch with a new edit -> truncates redo tail.
    assert!(hist.apply_undo(&mut ds).unwrap());
    assert_eq!(hist.redo_len(), 1);
    let tabs = ds.item_location(A).unwrap().node;
    ds.pin_tab(tabs, A.into()).unwrap();
    assert!(hist.record(&ds));
    assert_eq!(hist.redo_len(), 0);
    assert_eq!(hist.len(), 3);

    // Push past capacity (3) evicts oldest snapshot.
    ds.select_tab(tabs, C.into()).unwrap();
    assert!(hist.record(&ds));
    assert_eq!(hist.len(), 3);
    assert_eq!(hist.undo_len(), 2);

    // Manual undo / redo stepping.
    let prev = hist.undo().unwrap().clone();
    assert_eq!(hist.redo_len(), 1);
    let next = hist.redo().unwrap().clone();
    assert_ne!(prev, next);
    assert_eq!(hist.redo_len(), 0);

    // Transactional rollback: mismatched primary surface fails reset_layout without moving cursor.
    let bad_surface = SurfaceId::const_new::<99>();
    let bad_layout = DockLayout::new([DockSurface::new(
        bad_surface,
        DockRoot::new(MAIN_ROOT, DockNode::pane(A)),
    )])
    .unwrap();
    let mut rollback_hist = LayoutHistory::new(4);
    assert!(rollback_hist.record_layout(bad_layout));
    assert!(rollback_hist.record(&ds));
    assert_eq!(rollback_hist.undo_len(), 1);
    assert_eq!(rollback_hist.redo_len(), 0);
    let ds_before = ds.to_layout();
    assert!(rollback_hist.apply_undo(&mut ds).is_err());
    assert_eq!(ds.to_layout(), ds_before);
    assert_eq!(rollback_hist.undo_len(), 1);
    assert_eq!(rollback_hist.redo_len(), 0);
    assert_eq!(rollback_hist.current(), Some(&ds_before));

    // Also verify rollback on apply_redo.
    let mut redo_rollback = LayoutHistory::new(4);
    assert!(redo_rollback.record(&ds));
    assert!(
        redo_rollback.record_layout(
            DockLayout::new([DockSurface::new(
                bad_surface,
                DockRoot::new(MAIN_ROOT, DockNode::pane(A)),
            )])
            .unwrap()
        )
    );
    assert!(redo_rollback.undo().is_some());
    assert_eq!(redo_rollback.undo_len(), 0);
    assert_eq!(redo_rollback.redo_len(), 1);
    assert!(redo_rollback.apply_redo(&mut ds).is_err());
    assert_eq!(redo_rollback.undo_len(), 0);
    assert_eq!(redo_rollback.redo_len(), 1);

    // Clear resets everything.
    hist.clear();
    assert!(hist.is_empty());
    assert_eq!(hist.undo_len(), 0);
    assert_eq!(hist.redo_len(), 0);
    assert!(hist.current().is_none());
    assert!(!hist.apply_undo(&mut ds).unwrap());
}

// ============================================================================
// 3. Focus Helpers (`SolvedTabs` & `focusable_regions(_into)`)
// ============================================================================

#[test]
fn solved_tabs_first_last_and_rtl_visual_adjacent_keys() {
    let ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B, C, D, E])).with_hidden_items([A, C, E]),
        DockPolicy::default(),
    )
    .unwrap();
    let solved = ds.solve(S, work(), LTR, &DefaultMetrics).unwrap();
    let tabs = &solved.main.as_ref().unwrap().tabs[0];

    // Visible tabs in logical order: [B, D].
    assert_eq!(tabs.first_visible_key(), Some(B.into()));
    assert_eq!(tabs.last_visible_key(), Some(D.into()));

    // Three visible tabs [A, C, D] with B hidden for directional stepping.
    let ds3 = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B, C, D])).with_hidden_items([B]),
        DockPolicy::default(),
    )
    .unwrap();
    let solved3 = ds3.solve(S, work(), RTL, &DefaultMetrics).unwrap();
    let tabs3 = &solved3.main.as_ref().unwrap().tabs[0];
    assert_eq!(tabs3.first_visible_key(), Some(A.into()));
    assert_eq!(tabs3.last_visible_key(), Some(D.into()));

    // LTR: visually A | C | D.
    assert_eq!(
        tabs3.visual_adjacent_visible_key(A.into(), 1, LTR),
        Some(C.into())
    );
    assert_eq!(
        tabs3.visual_adjacent_visible_key(A.into(), -1, LTR),
        Some(D.into())
    );
    // RTL: visually D | C | A -> +1 (physical right) goes logically backward, -1 (physical left) goes logically forward.
    assert_eq!(
        tabs3.visual_adjacent_visible_key(A.into(), -1, RTL),
        Some(C.into())
    );
    assert_eq!(
        tabs3.visual_adjacent_visible_key(A.into(), 1, RTL),
        Some(D.into())
    );
    assert_eq!(
        tabs3.visual_adjacent_visible_key(D.into(), 1, RTL),
        Some(C.into())
    );
    assert_eq!(
        tabs3.visual_adjacent_visible_key(C.into(), 0, RTL),
        Some(C.into())
    );
    // Overflow-free on isize::MIN in both LTR and RTL.
    assert!(
        tabs3
            .visual_adjacent_visible_key(A.into(), isize::MIN, LTR)
            .is_some()
    );
    assert!(
        tabs3
            .visual_adjacent_visible_key(A.into(), isize::MIN, RTL)
            .is_some()
    );
    // Hidden or absent current returns None.
    assert_eq!(tabs3.visual_adjacent_visible_key(B.into(), 1, LTR), None);
    assert_eq!(tabs3.visual_adjacent_visible_key(F.into(), 1, RTL), None);

    // Empty central anchor has None for first/last.
    let empty = Dockspace::from_layout(
        DockLayout::single(DockNode::central_tabs([])),
        DockPolicy::default(),
    )
    .unwrap();
    let empty_solved = empty.solve(S, work(), LTR, &DefaultMetrics).unwrap();
    let empty_tabs = &empty_solved.main.as_ref().unwrap().tabs[0];
    assert_eq!(empty_tabs.first_visible_key(), None);
    assert_eq!(empty_tabs.last_visible_key(), None);
}

struct WideMain;

impl LayoutMetrics for WideMain {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        if item == A {
            PaneSizing::builder().min_width(900.0).build().unwrap()
        } else {
            PaneSizing::default()
        }
    }
}

#[test]
fn focusable_regions_handles_zoom_auto_collapse_occlusion_and_non_frontmost_floats() {
    let left_root = RootId::const_new::<10>();
    let right_root = RootId::const_new::<11>();
    let back_float = FloatingId::const_new::<20>();
    let back_root = RootId::const_new::<20>();
    let front_float = FloatingId::const_new::<21>();
    let front_root = RootId::const_new::<21>();

    let surface = DockSurface::new(S, DockRoot::new(MAIN_ROOT, DockNode::central_tabs([A])))
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(left_root, DockNode::tabs([B])),
                200.0,
            )
            .with_auto_collapse_below_main_min(true),
        )
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Right,
                DockRoot::new(right_root, DockNode::tabs([C])),
                200.0,
            )
            .with_open(false),
        )
        .with_floating(FloatingSpec::new(
            back_float,
            DockRoot::new(back_root, DockNode::tabs([D])),
            rect(300.0, 100.0, 260.0, 200.0),
        ))
        .with_floating(FloatingSpec::new(
            front_float,
            DockRoot::new(front_root, DockNode::tabs([E])),
            rect(420.0, 140.0, 260.0, 200.0),
        ));

    let mut ds =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let main_tabs = ds.item_location(A).unwrap().node;
    let left_tabs = ds.item_location(B).unwrap().node;
    let back_tabs = ds.item_location(D).unwrap().node;
    let front_tabs = ds.item_location(E).unwrap().node;

    // 1. Unzoomed with open Left drawer, closed Right drawer, and two partially overlapping floats.
    let layout = ds.solve(S, work(), LTR, &DefaultMetrics).unwrap();
    let regions = ds.focusable_regions(&layout);
    assert_eq!(
        regions,
        vec![
            SurfaceRegion {
                owner: SurfaceHitOwner::Main,
                focus_node: main_tabs,
                raise_floating: None,
            },
            SurfaceRegion {
                owner: SurfaceHitOwner::DockedEdge(left_root),
                focus_node: left_tabs,
                raise_floating: None,
            },
            SurfaceRegion {
                owner: SurfaceHitOwner::Floating(back_float),
                focus_node: back_tabs,
                raise_floating: Some(back_float),
            },
            SurfaceRegion {
                owner: SurfaceHitOwner::Floating(front_float),
                focus_node: front_tabs,
                raise_floating: None,
            },
        ]
    );

    // 2. Auto-collapsed Left drawer is skipped when main min width forces auto-collapse.
    let narrow = ds.solve(S, work(), LTR, &WideMain).unwrap();
    assert!(narrow.auto_collapsed_edge_docks.contains(&DockSide::Left));
    let mut reused = Vec::with_capacity(8);
    ds.focusable_regions_into(&narrow, &mut reused);
    assert!(
        !reused
            .iter()
            .any(|r| r.owner == SurfaceHitOwner::DockedEdge(left_root))
    );
    assert_eq!(reused.len(), 3);

    // 3. Fully occluded back float and main stage are skipped.
    ds.set_floating_bounds(S, front_float, work()).unwrap();
    let occluded_layout = ds.solve(S, work(), LTR, &DefaultMetrics).unwrap();
    ds.focusable_regions_into(&occluded_layout, &mut reused);
    assert_eq!(
        reused,
        vec![SurfaceRegion {
            owner: SurfaceHitOwner::Floating(front_float),
            focus_node: front_tabs,
            raise_floating: None,
        }]
    );

    // 4. Zoomed surface yields a single Main region (both Node and Item zoom).
    ds.zoom(S, ZoomTarget::Node(left_tabs)).unwrap();
    let zoom_node = ds.solve(S, work(), LTR, &DefaultMetrics).unwrap();
    assert_eq!(
        ds.focusable_regions(&zoom_node),
        vec![SurfaceRegion {
            owner: SurfaceHitOwner::Main,
            focus_node: left_tabs,
            raise_floating: None,
        }]
    );
    ds.zoom(S, ZoomTarget::Item(A)).unwrap();
    let zoom_item = ds.solve(S, work(), LTR, &DefaultMetrics).unwrap();
    assert_eq!(
        ds.focusable_regions(&zoom_item),
        vec![SurfaceRegion {
            owner: SurfaceHitOwner::Main,
            focus_node: main_tabs,
            raise_floating: None,
        }]
    );
}

// ============================================================================
// 4. Multiview Placement Helpers
// ============================================================================

#[cfg(feature = "multiview")]
#[test]
fn multiview_select_for_rect_seam_tie_break_and_placement_conversions() {
    let area = |x, y, w, h| PhysicalRect::new(x, y, w, h).unwrap();
    let scale = |s| ScaleFactor::new(s).unwrap();

    // Empty monitors -> None; from_desktop_rect falls back to scale 1.0 honoring desktop_logical.
    let sample_rect = area(100.0, 100.0, 800.0, 600.0);
    assert_eq!(MonitorWorkArea::select_for_rect(&[], sample_rect), None);
    let fallback_logical = ViewportPlacement::from_desktop_rect(sample_rect, &[], true);
    assert_eq!(
        fallback_logical,
        ViewportPlacement::logical(sample_rect, 1.0).unwrap()
    );
    let fallback_physical = ViewportPlacement::from_desktop_rect(sample_rect, &[], false);
    assert_eq!(fallback_physical, ViewportPlacement::physical(sample_rect));

    // Seam test: left primary [0, 1920), right secondary [1920, 3840).
    // Rect centered exactly at x = 1920.0 belongs to right (index 1) due to half-open contains!
    let left = area(0.0, 0.0, 1920.0, 1080.0);
    let right = area(1920.0, 0.0, 1920.0, 1080.0);
    let adjacent = [
        MonitorWorkArea::physical(left, left, scale(1.0), true),
        MonitorWorkArea::physical(right, right, scale(2.0), false),
    ];
    let seam_rect = area(1720.0, 200.0, 400.0, 300.0); // center = (1920, 350)
    assert_eq!(
        MonitorWorkArea::select_for_rect(&adjacent, seam_rect),
        Some((1, &adjacent[1]))
    );
    let from_seam = ViewportPlacement::from_desktop_rect(seam_rect, &adjacent, false);
    assert_eq!(
        from_seam.coordinate_space,
        ViewportCoordinateSpace::Physical
    );
    assert_eq!(from_seam.scale_factor, 2.0);
    assert_eq!(from_seam.state, ViewportWindowState::Normal);

    // Equidistant offscreen tie-break: secondary on left [0, 1000), primary on right [1100, 2100).
    // Center at (1050, 500) is distance 50 from both -> primary (index 1) wins!
    let gap_monitors = [
        MonitorWorkArea::physical(
            area(0.0, 0.0, 1000.0, 1000.0),
            area(0.0, 0.0, 1000.0, 1000.0),
            scale(1.25),
            false,
        ),
        MonitorWorkArea::physical(
            area(1100.0, 0.0, 1000.0, 1000.0),
            area(1100.0, 0.0, 1000.0, 1000.0),
            scale(1.5),
            true,
        ),
    ];
    let equidistant = area(950.0, 400.0, 200.0, 200.0); // center = (1050, 500)
    assert_eq!(
        MonitorWorkArea::select_for_rect(&gap_monitors, equidistant),
        Some((1, &gap_monitors[1]))
    );

    // Equidistant with equal primary flag -> lower index wins deterministically.
    let tied_secondary = [
        MonitorWorkArea::physical(
            area(0.0, 0.0, 1000.0, 1000.0),
            area(0.0, 0.0, 1000.0, 1000.0),
            scale(1.25),
            false,
        ),
        MonitorWorkArea::physical(
            area(1100.0, 0.0, 1000.0, 1000.0),
            area(1100.0, 0.0, 1000.0, 1000.0),
            scale(1.5),
            false,
        ),
    ];
    assert_eq!(
        MonitorWorkArea::select_for_rect(&tied_secondary, equidistant),
        Some((0, &tied_secondary[0]))
    );

    // ResolvedPlacement::to_viewport_placement round-trip preserves state, scale, and space.
    let logical_monitors = [MonitorWorkArea::logical_desktop(
        area(0.0, 0.0, 1440.0, 900.0),
        area(0.0, 0.0, 1440.0, 900.0),
        scale(2.0),
        true,
    )];
    let saved = ViewportPlacement::from_desktop_rect(
        area(120.0, 80.0, 600.0, 400.0),
        &logical_monitors,
        true,
    )
    .with_state(ViewportWindowState::Maximized);
    let resolved = saved
        .resolve_for_monitors(
            &logical_monitors,
            PlacementOptions::new(ViewportCoordinateSpace::Logical),
        )
        .unwrap();
    assert_eq!(resolved.to_viewport_placement(), saved);
}

#[test]
fn equalize_junction_cancels_conflicting_resize_when_committed_already_equalized() {
    let grid = DockNode::grid(
        GridShape::Fixed {
            rows: std::num::NonZeroUsize::new(2).unwrap(),
            columns: std::num::NonZeroUsize::new(2).unwrap(),
        },
        [
            DockNode::tabs([A]),
            DockNode::tabs([B]),
            DockNode::tabs([C]),
            DockNode::tabs([D]),
        ],
    )
    .unwrap();
    let mut ds = Dockspace::from_layout(DockLayout::single(grid), DockPolicy::default()).unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let before = ds
        .solve(S, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let junction = before
        .all_junctions()
        .next()
        .expect("2x2 grid junction")
        .clone();
    let origin = junction.hit_bounds.center();

    ds.begin_junction_resize(
        S,
        junction.id.clone(),
        origin,
        bounds,
        LayoutDirection::Ltr,
        &DefaultMetrics,
    )
    .unwrap();
    let skewed_pos = LogicalPoint::new(origin.x() + 100.0, origin.y() + 80.0).unwrap();
    ds.update_resize(skewed_pos, &DefaultMetrics).unwrap();
    assert!(ds.is_resizing());
    let during = ds
        .solve(S, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    assert!(
        (during.pane(A).unwrap().layout_bounds.width()
            - before.pane(A).unwrap().layout_bounds.width())
        .abs()
            > 10.0,
        "preview resize must skew pane A width"
    );

    // Equalizing a junction whose committed weights are already equalized must still cancel the
    // conflicting active resize and snap live weights back to the committed equalized baseline.
    let changed = ds
        .equalize_junction(
            S,
            &junction.id,
            bounds,
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(!changed);
    assert!(
        !ds.is_resizing(),
        "conflicting active resize must be cancelled"
    );
    let after = ds
        .solve(S, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    assert!(
        (after.pane(A).unwrap().layout_bounds.width()
            - before.pane(A).unwrap().layout_bounds.width())
        .abs()
            < 1e-6,
        "live preview width must snap back to committed equalized baseline"
    );
}

#[test]
fn focusable_regions_updates_raise_floating_against_live_z_order_same_frame() {
    let f1 = FloatingId::const_new::<10>();
    let f2 = FloatingId::const_new::<20>();
    let r1 = RootId::const_new::<100>();
    let r2 = RootId::const_new::<200>();
    let surface = DockSurface::new(S, DockRoot::new(MAIN_ROOT, DockNode::central_tabs([A])))
        .with_floating(FloatingSpec::new(
            f1,
            DockRoot::new(r1, DockNode::tabs([B])),
            rect(40.0, 40.0, 260.0, 200.0),
        ))
        .with_floating(FloatingSpec::new(
            f2,
            DockRoot::new(r2, DockNode::tabs([C])),
            rect(200.0, 80.0, 260.0, 200.0),
        ));
    let mut ds =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let stale_layout = ds
        .solve(
            S,
            rect(0.0, 0.0, 1000.0, 700.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();

    // Initially F1 is behind F2: F1 needs raise, F2 does not.
    let mut regions = Vec::new();
    ds.focusable_regions_into(&stale_layout, &mut regions);
    assert_eq!(
        regions
            .iter()
            .find(|r| r.owner == SurfaceHitOwner::Floating(f1))
            .unwrap()
            .raise_floating,
        Some(f1)
    );
    assert_eq!(
        regions
            .iter()
            .find(|r| r.owner == SurfaceHitOwner::Floating(f2))
            .unwrap()
            .raise_floating,
        None
    );

    // Raise F1 in the same frame before re-solving `stale_layout`: now live Z-order has F1 frontmost,
    // so querying against `stale_layout` must mark F2 as needing `raise_floating: Some(f2)` and
    // F1 as `raise_floating: None` (and list F2 before F1 in live Z-order).
    ds.bring_floating_to_front(S, f1).unwrap();
    ds.focusable_regions_into(&stale_layout, &mut regions);
    assert_eq!(
        regions
            .iter()
            .find(|r| r.owner == SurfaceHitOwner::Floating(f1))
            .unwrap()
            .raise_floating,
        None
    );
    assert_eq!(
        regions
            .iter()
            .find(|r| r.owner == SurfaceHitOwner::Floating(f2))
            .unwrap()
            .raise_floating,
        Some(f2)
    );

    // Dock F2 back (removing it from live contained floats) without re-solving: dead F2 must NOT
    // be emitted at all, and remaining F1 must have `raise_floating: None`.
    ds.dock_floating_back(S, f2, None).unwrap();
    ds.focusable_regions_into(&stale_layout, &mut regions);
    assert!(
        regions
            .iter()
            .all(|r| r.owner != SurfaceHitOwner::Floating(f2)),
        "removed floating frame must not be emitted from stale layout"
    );
    assert_eq!(
        regions
            .iter()
            .find(|r| r.owner == SurfaceHitOwner::Floating(f1))
            .unwrap()
            .raise_floating,
        None
    );

    // Identical overlapping floats: raising occluded bottom float F1 in the same frame makes F1
    // focusable and skips now-occluded F2.
    let overlap_surface =
        DockSurface::new(S, DockRoot::new(MAIN_ROOT, DockNode::central_tabs([A])))
            .with_floating(FloatingSpec::new(
                f1,
                DockRoot::new(r1, DockNode::tabs([B])),
                rect(100.0, 100.0, 260.0, 200.0),
            ))
            .with_floating(FloatingSpec::new(
                f2,
                DockRoot::new(r2, DockNode::tabs([C])),
                rect(100.0, 100.0, 260.0, 200.0),
            ));
    let mut ds2 = Dockspace::from_layout(
        DockLayout::new([overlap_surface]).unwrap(),
        DockPolicy::default(),
    )
    .unwrap();
    let stale_overlap = ds2
        .solve(
            S,
            rect(0.0, 0.0, 1000.0, 700.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    ds2.bring_floating_to_front(S, f1).unwrap();
    ds2.focusable_regions_into(&stale_overlap, &mut regions);
    assert!(
        regions
            .iter()
            .any(|r| r.owner == SurfaceHitOwner::Floating(f1) && r.raise_floating.is_none()),
        "newly raised F1 must be focusable even though stale layout had F2 above it"
    );
    assert!(
        regions
            .iter()
            .all(|r| r.owner != SurfaceHitOwner::Floating(f2)),
        "now-occluded F2 must be skipped against live Z-order"
    );
}

#[test]
fn can_zoom_with_zoom_tab_and_needs_surface_unzoom_fallback() {
    let split =
        DockNode::equal_split(Axis::Horizontal, [DockNode::pane(C), DockNode::pane(D)]).unwrap();
    let tabs_decl =
        DockNode::composed_tabs([TabDecl::Item(A), TabDecl::Item(B), split.named_tab("Sub")])
            .with_selected(0);
    let fl_id = FloatingId::const_new::<30>();
    let fl_root = RootId::const_new::<300>();
    let surface =
        DockSurface::new(S, DockRoot::new(MAIN_ROOT, tabs_decl)).with_floating(FloatingSpec::new(
            fl_id,
            DockRoot::new(fl_root, DockNode::pane(E)),
            rect(40.0, 40.0, 300.0, 220.0),
        ));
    let mut ds =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let tabs_node = ds.item_location(A).unwrap().node;
    let layout_key = ds
        .tabs_members(tabs_node)
        .unwrap()
        .into_iter()
        .find(|m| matches!(m.key, TabKey::Layout(_)))
        .unwrap()
        .key;

    // 1. Inactive sibling B non-zoomable must NOT block zooming active A.
    assert!(
        ds.can_zoom_with(S, ZoomTarget::Node(tabs_node), |item| item != B)
            .is_ok()
    );
    // 2. Explicit unselected key B rejected when host says B is non-zoomable, allowed when zoomable.
    assert!(
        ds.can_zoom_tab_with(S, tabs_node, TabKey::Item(B), |item| item != B)
            .is_err()
    );
    assert!(
        ds.can_zoom_tab_with(S, tabs_node, TabKey::Item(B), |item| item == B)
            .is_ok()
    );
    // 3. Hidden non-zoomable D inside layout tab must NOT block zooming layout tab when C is zoomable.
    ds.set_item_visibility(D, false).unwrap();
    assert!(
        ds.can_zoom_tab_with(S, tabs_node, layout_key, |item| item != D)
            .is_ok()
    );

    // 4. zoom_tab atomically selects and zooms, and leaves selection untouched on core policy rejection.
    ds.set_policy(DockPolicy::default().with_item_rule(
        B,
        ItemPolicyRule {
            zoomable: Some(false),
            ..ItemPolicyRule::default()
        },
    ));
    assert!(ds.zoom_tab(S, tabs_node, TabKey::Item(B)).is_err());
    assert_eq!(ds.selected_tab(tabs_node), Some(TabKey::Item(A)));
    assert_eq!(ds.zoomed(S), None);

    ds.set_policy(DockPolicy::default());
    ds.zoom_tab(S, tabs_node, TabKey::Item(B)).unwrap();
    assert_eq!(ds.selected_tab(tabs_node), Some(TabKey::Item(B)));
    assert_eq!(ds.zoomed(S), Some(ZoomTarget::Node(tabs_node)));

    // 5. needs_surface_unzoom_fallback is false when zoomed Tabs has a header, true when zooming bare pane E.
    let bounds = rect(0.0, 0.0, 900.0, 600.0);
    let zoomed_tabs_layout = ds
        .solve(S, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    assert!(!zoomed_tabs_layout.needs_surface_unzoom_fallback());

    ds.unzoom(S).unwrap();
    ds.zoom(S, ZoomTarget::Item(E)).unwrap();
    let zoomed_bare_layout = ds
        .solve(S, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    assert!(zoomed_bare_layout.needs_surface_unzoom_fallback());
}

#[test]
fn active_resize_cancelled_symmetrically_on_zoom_drawer_tab_and_floating_mutations() {
    let left_root = RootId::const_new::<50>();
    let fl_id = FloatingId::const_new::<60>();
    let fl_root = RootId::const_new::<61>();
    let main_split =
        DockNode::equal_split(Axis::Horizontal, [DockNode::tabs([A]), DockNode::tabs([B])])
            .unwrap();
    let drawer_split =
        DockNode::equal_split(Axis::Vertical, [DockNode::tabs([C]), DockNode::tabs([D])]).unwrap();
    let fl_split =
        DockNode::equal_split(Axis::Horizontal, [DockNode::tabs([E]), DockNode::tabs([F])])
            .unwrap();
    let surface = DockSurface::new(S, DockRoot::new(MAIN_ROOT, main_split))
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(left_root, drawer_split),
                200.0,
            )
            .with_open(true),
        )
        .with_floating(FloatingSpec::new(
            fl_id,
            DockRoot::new(fl_root, fl_split),
            rect(260.0, 60.0, 420.0, 280.0),
        ));
    let mut ds =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let bounds = rect(0.0, 0.0, 1000.0, 700.0);
    let solved = ds
        .solve(S, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();

    // 1. zoom cancels active main splitter resize.
    let main_splitter = *solved.main.as_ref().unwrap().splitters.first().unwrap();
    ds.begin_splitter_resize(
        S,
        main_splitter.id,
        main_splitter.hit_bounds.center(),
        bounds,
        LayoutDirection::Ltr,
        &DefaultMetrics,
    )
    .unwrap();
    assert!(ds.is_resizing());
    ds.zoom(S, ZoomTarget::Item(A)).unwrap();
    assert!(!ds.is_resizing());
    ds.unzoom(S).unwrap();

    // 2. set_edge_dock_open / set_edge_dock_size cancel active splitter resize inside drawer / surface.
    let drawer_splitter = *solved.edge_docks[0]
        .tree
        .as_ref()
        .unwrap()
        .splitters
        .first()
        .unwrap();
    ds.begin_splitter_resize(
        S,
        drawer_splitter.id,
        drawer_splitter.hit_bounds.center(),
        bounds,
        LayoutDirection::Ltr,
        &DefaultMetrics,
    )
    .unwrap();
    assert!(ds.is_resizing());
    ds.set_edge_dock_size(S, DockSide::Left, 260.0).unwrap();
    assert!(!ds.is_resizing());

    let solved2 = ds
        .solve(S, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let drawer_splitter2 = *solved2.edge_docks[0]
        .tree
        .as_ref()
        .unwrap()
        .splitters
        .first()
        .unwrap();
    ds.begin_splitter_resize(
        S,
        drawer_splitter2.id,
        drawer_splitter2.hit_bounds.center(),
        bounds,
        LayoutDirection::Ltr,
        &DefaultMetrics,
    )
    .unwrap();
    assert!(ds.is_resizing());
    ds.set_edge_dock_open(S, DockSide::Left, false).unwrap();
    assert!(!ds.is_resizing());

    // 3. set_floating_bounds cancels active splitter resize inside that floating frame.
    let fl_splitter = *solved2
        .floating(fl_id)
        .unwrap()
        .tree
        .splitters
        .first()
        .unwrap();
    ds.begin_splitter_resize(
        S,
        fl_splitter.id,
        fl_splitter.hit_bounds.center(),
        bounds,
        LayoutDirection::Ltr,
        &DefaultMetrics,
    )
    .unwrap();
    assert!(ds.is_resizing());
    ds.set_floating_bounds(S, fl_id, rect(300.0, 90.0, 420.0, 280.0))
        .unwrap();
    assert!(!ds.is_resizing());

    // 4. select_tab hiding a TabKey::Layout split cancels active splitter resize inside it.
    let nested_split =
        DockNode::equal_split(Axis::Horizontal, [DockNode::pane(A), DockNode::pane(B)]).unwrap();
    let tabs = DockNode::composed_tabs([nested_split.named_tab("Split"), TabDecl::Item(C)])
        .with_selected(0);
    let mut ds_tabs =
        Dockspace::from_layout(DockLayout::single(tabs), DockPolicy::default()).unwrap();
    let tabs_node = ds_tabs.item_location(C).unwrap().node;
    let solved_tabs = ds_tabs
        .solve(S, bounds, LayoutDirection::Ltr, &DefaultMetrics)
        .unwrap();
    let nested_splitter = *solved_tabs
        .main
        .as_ref()
        .unwrap()
        .splitters
        .first()
        .unwrap();
    ds_tabs
        .begin_splitter_resize(
            S,
            nested_splitter.id,
            nested_splitter.hit_bounds.center(),
            bounds,
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(ds_tabs.is_resizing());
    ds_tabs.select_tab(tabs_node, TabKey::Item(C)).unwrap();
    assert!(!ds_tabs.is_resizing());
}

#[cfg(feature = "motion")]
#[test]
fn animated_zoom_ignores_invalid_island_inset_when_no_islands() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B])),
        DockPolicy::default(),
    )
    .unwrap();
    ds.config_mut().island_inset = EdgeInsets::uniform(-10.0);
    ds.zoom(S, ZoomTarget::Item(A)).unwrap();
    let mut buffers = SolveBuffers::default();
    let motion = MotionFrame {
        now: std::time::Duration::from_millis(16),
        settings: MotionSettings::default(),
        preference: MotionPreference::Full,
    };
    let solved = ds
        .solve_frame_animated_into(
            S,
            rect(0.0, 0.0, 800.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
            motion,
            &mut buffers,
        )
        .unwrap();
    assert_eq!(solved.zoomed, Some(ZoomTarget::Item(A)));
}

#[test]
fn solve_buffers_recycle_and_fallback_rect_and_splitter_hit_space() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(
            DockNode::split(
                Axis::Horizontal,
                [(DockNode::pane(A), 1.0), (DockNode::pane(B), 1.0)],
            )
            .unwrap(),
        ),
        DockPolicy::default(),
    )
    .unwrap();
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let mut buffers = SolveBuffers::default();

    // 1. Splitter visual draw bounds in hit-bounds local coordinates.
    let solved = ds
        .solve_frame_into(
            S,
            bounds,
            LayoutDirection::Ltr,
            &DefaultMetrics,
            &mut buffers,
        )
        .unwrap();
    let splitter = solved.all_splitters().next().expect("split has divider");
    let rel = splitter
        .draw_bounds_in_hit_space()
        .expect("positive draw_bounds");
    assert!((rel.x() - (splitter.draw_bounds.x() - splitter.hit_bounds.x())).abs() < 1e-6);
    assert!((rel.y() - (splitter.draw_bounds.y() - splitter.hit_bounds.y())).abs() < 1e-6);
    assert!((rel.width() - splitter.draw_bounds.width()).abs() < 1e-6);
    assert!((rel.height() - splitter.draw_bounds.height()).abs() < 1e-6);
    assert!(
        solved
            .surface_unzoom_fallback_rect(24.0, 24.0, 6.0)
            .is_none()
    );
    assert!(solved.surface_unzoom_fallback_bounds().is_none());

    // 2. Take ownership, zoom bare pane A, recycle into SolveBuffers, and verify LTR/RTL/clamped rect.
    let owned = buffers.take_layout().expect("layout stored");
    assert!(buffers.layout().is_none());
    ds.zoom(S, ZoomTarget::Item(A)).unwrap();
    buffers.recycle_layout(owned);
    let _ = ds
        .solve_frame_into(
            S,
            bounds,
            LayoutDirection::Ltr,
            &DefaultMetrics,
            &mut buffers,
        )
        .unwrap();
    let mut zoomed_ltr = buffers.take_layout().unwrap();
    assert!(zoomed_ltr.needs_surface_unzoom_fallback());
    let ltr_rect = zoomed_ltr
        .surface_unzoom_fallback_rect(24.0, 24.0, 6.0)
        .expect("LTR corner rect");
    assert_eq!(ltr_rect, rect(770.0, 6.0, 24.0, 24.0));
    assert!(
        zoomed_ltr
            .surface_unzoom_fallback_rect(f64::NAN, 24.0, 6.0)
            .is_none()
    );
    assert!(
        zoomed_ltr
            .surface_unzoom_fallback_rect(0.0, 24.0, 6.0)
            .is_none()
    );
    zoomed_ltr.set_surface_unzoom_fallback_bounds(Some(ltr_rect));
    assert_eq!(zoomed_ltr.surface_unzoom_fallback_bounds(), Some(ltr_rect));

    // 3. Recycling into RTL solve clears prior surface_unzoom_fallback_bounds automatically.
    buffers.recycle_layout(zoomed_ltr);
    let zoomed_rtl = ds
        .solve_frame_into(
            S,
            bounds,
            LayoutDirection::Rtl,
            &DefaultMetrics,
            &mut buffers,
        )
        .unwrap();
    assert_eq!(zoomed_rtl.surface_unzoom_fallback_bounds(), None);
    let rtl_rect = zoomed_rtl
        .surface_unzoom_fallback_rect(96.0, 28.0, 6.0)
        .expect("RTL pill rect");
    assert_eq!(rtl_rect, rect(6.0, 6.0, 96.0, 28.0));

    // Narrow surface clamps rect inside main_bounds without overflowing.
    let tiny = ds
        .solve_frame_into(
            S,
            rect(0.0, 0.0, 16.0, 12.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
            &mut buffers,
        )
        .unwrap();
    assert_eq!(
        tiny.surface_unzoom_fallback_rect(24.0, 24.0, 6.0),
        Some(rect(0.0, 0.0, 16.0, 12.0))
    );
}

#[test]
fn deep_audit_zoom_ssot_pinned_close_fallback_and_resize_hygiene() {
    // 1. P0-1: Nested layout tab containing a Tabs node with active zoomable item C and
    //    inactive non-zoomable item D. can_zoom_tab, can_zoom_with, and zoom_tab must agree
    //    and coalesce into one LayoutChanged event; rejecting active item leaves selection untouched.
    let inner_tabs_decl = DockNode::tabs([C, D]).with_selected(0);
    let outer_tabs_decl = DockNode::composed_tabs([
        TabDecl::Item(A),
        inner_tabs_decl.named_tab("NestedTabs"),
        DockNode::equal_split(Axis::Horizontal, [DockNode::pane(E), DockNode::pane(F)])
            .unwrap()
            .named_tab("SplitTab"),
    ])
    .with_selected(0);
    let policy = DockPolicy::default()
        .with_item_rule(D, ItemPolicyRule::default().with_zoomable(false))
        .with_item_rule(F, ItemPolicyRule::default().with_zoomable(false));
    let mut ds = Dockspace::from_layout(DockLayout::single(outer_tabs_decl), policy).unwrap();
    let outer_tabs = ds.item_location(A).unwrap().node;
    let members = ds.tabs_members(outer_tabs).unwrap();
    let nested_key = members[1].key;
    let split_key = members[2].key;

    // Inactive D (non-zoomable) must NOT block zooming nested layout tab when C is active.
    assert!(ds.can_zoom_tab(S, outer_tabs, nested_key).is_ok());
    assert!(
        ds.can_zoom_tab_with(S, outer_tabs, nested_key, |item| item != D)
            .is_ok()
    );
    let ver_before = ds.version();
    ds.drain_events();
    ds.zoom_tab(S, outer_tabs, nested_key).unwrap();
    assert_eq!(ds.selected_tab(outer_tabs), Some(nested_key));
    assert_eq!(ds.zoomed(S), Some(ZoomTarget::Node(outer_tabs)));
    assert_eq!(ds.version(), ver_before + 1);
    let events = ds.drain_events();
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, DockEvent::LayoutChanged { .. }))
            .count(),
        1
    );

    // Selecting non-zoomable split tab (F visible) fails atomically without changing selection.
    assert!(ds.zoom_tab(S, outer_tabs, split_key).is_err());
    assert_eq!(ds.selected_tab(outer_tabs), Some(nested_key));
    // Hiding non-zoomable F unblocks zooming split_key.
    ds.set_item_visibility(F, false).unwrap();
    assert!(ds.can_zoom_tab(S, outer_tabs, split_key).is_ok());
    ds.zoom_tab(S, outer_tabs, split_key).unwrap();
    assert_eq!(ds.selected_tab(outer_tabs), Some(split_key));

    // P1-7: can_select_tab rejects hidden item and accepts visible item.
    ds.set_item_visibility(A, false).unwrap();
    assert!(!ds.can_select_tab(outer_tabs, TabKey::Item(A)));
    assert!(ds.select_tab(outer_tabs, TabKey::Item(A)).is_err());
    ds.set_item_visibility(A, true).unwrap();
    assert!(ds.can_select_tab(outer_tabs, TabKey::Item(A)));

    // P2: ZoomTarget::Root marks root Tabs container as is_zoomed == true.
    ds.unzoom(S).unwrap();
    ds.select_tab(outer_tabs, TabKey::Item(A)).unwrap();
    ds.zoom(S, ZoomTarget::Root(MAIN_ROOT)).unwrap();
    let root_zoomed = ds
        .solve(
            S,
            rect(0.0, 0.0, 800.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(root_zoomed.tabs(outer_tabs).unwrap().is_zoomed);

    // 2. P1-1: Zero-height header causes tabs_geometry to omit header_bounds, triggering
    //    needs_surface_unzoom_fallback, and set_surface_unzoom_fallback_bounds rejects non-fallback frames.
    let mut non_fallback = root_zoomed.clone();
    assert!(!non_fallback.needs_surface_unzoom_fallback());
    non_fallback.set_surface_unzoom_fallback_bounds(Some(rect(10.0, 10.0, 24.0, 24.0)));
    assert_eq!(non_fallback.surface_unzoom_fallback_bounds(), None);

    let tiny_header_layout = ds
        .solve(
            S,
            rect(0.0, 0.0, 0.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(
        tiny_header_layout
            .tabs(outer_tabs)
            .unwrap()
            .header_bounds
            .is_none()
    );
    assert!(tiny_header_layout.needs_surface_unzoom_fallback());

    // 3. P1-2: NodeMemo can_close_active matches preflight_close for pinned ancestor layout tabs
    //    even when zoomed onto an inner node.
    let inner_single = DockNode::composed_tabs([DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(B), DockNode::pane(C)],
    )
    .unwrap()
    .named_tab("InnerSplit")]);
    let outer_pinned =
        DockNode::composed_tabs([inner_single.named_tab("PinnedWrapper"), TabDecl::Item(A)])
            .with_pinned_count(1)
            .with_selected(0);
    let mut ds_pin =
        Dockspace::from_layout(DockLayout::single(outer_pinned), DockPolicy::default()).unwrap();
    let outer_pin_node = ds_pin.item_location(A).unwrap().node;
    let TabKey::Layout(inner_tabs_node) = ds_pin.tabs_members(outer_pin_node).unwrap()[0].key
    else {
        panic!("expected layout tab");
    };
    let inner_layout_key = ds_pin.tabs_members(inner_tabs_node).unwrap()[0].key;
    assert!(!ds_pin.can_close_tab(inner_tabs_node, inner_layout_key));
    let solved_pin = ds_pin
        .solve(
            S,
            rect(0.0, 0.0, 800.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(!solved_pin.tabs(inner_tabs_node).unwrap().can_close_active);
    ds_pin.zoom(S, ZoomTarget::Node(inner_tabs_node)).unwrap();
    let solved_pin_zoomed = ds_pin
        .solve(
            S,
            rect(0.0, 0.0, 800.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(
        !solved_pin_zoomed
            .tabs(inner_tabs_node)
            .unwrap()
            .can_close_active
    );

    // 4. P1-3: activate_item opening a closed drawer cancels an active resize on the opposite drawer.
    let left_root = RootId::const_new::<81>();
    let right_root = RootId::const_new::<82>();
    let surf = DockSurface::new(S, DockRoot::new(MAIN_ROOT, DockNode::tabs([A])))
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(left_root, DockNode::tabs([B])),
                180.0,
            )
            .with_open(false),
        )
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Right,
                DockRoot::new(right_root, DockNode::tabs([C])),
                180.0,
            )
            .with_open(true),
        );
    let mut ds_resize =
        Dockspace::from_layout(DockLayout::new([surf]).unwrap(), DockPolicy::default()).unwrap();
    let bounds = rect(0.0, 0.0, 900.0, 600.0);
    ds_resize
        .begin_edge_dock_resize(
            S,
            DockSide::Right,
            dockspace::LogicalPoint::new(720.0, 300.0).unwrap(),
            bounds,
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(ds_resize.is_resizing());
    ds_resize.activate_item(B).unwrap();
    assert!(ds_resize.is_edge_dock_open(S, DockSide::Left));
    assert!(!ds_resize.is_resizing());
}

#[path = "v11_wave6a/remediation.rs"]
mod remediation;
