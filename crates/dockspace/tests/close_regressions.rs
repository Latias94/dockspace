//! Regression tests for deferred close plans and multi-surface close coordination.

use dockspace::*;

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const C: ItemId = ItemId::const_new::<3>();
const D: ItemId = ItemId::const_new::<4>();
const E: ItemId = ItemId::const_new::<5>();
const POP_OUT: SurfaceId = SurfaceId::const_new::<10>();
const OTHER: SurfaceId = SurfaceId::const_new::<11>();
const SURFACES: [SurfaceId; 2] = [MAIN_SURFACE, POP_OUT];

fn confirmed(item: ItemId) -> DockPolicy {
    DockPolicy::new().with_item_rule(
        item,
        ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
    )
}

fn pending(ds: &mut Dockspace, scope: CloseScope) -> ClosePlan {
    let CloseOutcome::Pending(plan) = ds.request_close(scope).unwrap() else {
        panic!("expected a close plan for {scope:?}");
    };
    plan
}

fn move_tab_to_pop_out(ds: &mut Dockspace, item: ItemId) -> SurfaceId {
    let tabs = ds.item_location(item).unwrap().node;
    ds.pop_out(
        DragSource::Tab {
            tabs,
            key: item.into(),
        },
        None,
        None,
    )
    .unwrap()
}

fn surface_layout() -> DockLayout {
    DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([A, B])),
        ),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<10>(), DockNode::tabs([C, D])),
        ),
    ])
    .unwrap()
}

fn pending_surfaces(ds: &mut Dockspace) -> (SurfaceCloseBatch, Vec<ClosePlan>) {
    let SurfaceCloseStart::Pending { batch, new_plans } =
        ds.begin_surface_close_batch(SURFACES).unwrap()
    else {
        panic!("expected a pending surface close batch");
    };
    (batch, new_plans)
}

#[test]
fn pending_token_does_not_revive_after_leaving_its_scope() {
    let mut ds =
        Dockspace::from_layout(DockLayout::single(DockNode::tabs([A, B])), confirmed(A)).unwrap();
    let tabs = ds.item_location(A).unwrap().node;
    let scope = CloseScope::Node(tabs);
    let plan = pending(&mut ds, scope);
    let token = plan.pending_items[0].token;

    let pop_out = move_tab_to_pop_out(&mut ds, A);
    assert!(!ds.is_close_token_valid(token));
    ds.dock_back(pop_out, tabs, DropZone::Center).unwrap();

    assert_eq!(ds.item_location(A).unwrap().node, tabs);
    assert!(!ds.is_close_token_valid(token));
    assert_eq!(
        ds.resolve_close(token, CloseDecision::Approve),
        CloseResolution::Stale
    );
    assert_ne!(pending(&mut ds, scope).request_id, plan.request_id);
}

#[test]
fn set_policy_discards_only_invalidated_plans() {
    let policy = DockPolicy::new().with_close(ClosePolicy::Confirm);
    let mut ds =
        Dockspace::from_layout(DockLayout::single(DockNode::tabs([A, B])), policy.clone()).unwrap();
    let first = pending(&mut ds, CloseScope::Item(A));
    let second = pending(&mut ds, CloseScope::Item(B));
    ds.drain_events();

    ds.set_policy(policy.clone().with_item_rule(
        A,
        ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
    ));
    ds.set_policy(policy);

    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    assert_eq!(
        ds.resolve_close_plan(first.request_id, CloseDecision::Approve),
        CloseResolution::Stale
    );
    assert_eq!(ds.pending_close_plans(), [second]);
    assert_eq!(ds.all_items(), [A, B]);
}

#[test]
fn visibility_commit_discards_a_plan_invalidated_by_a_direct_policy_edit() {
    let policy = confirmed(A);
    let mut ds =
        Dockspace::from_layout(DockLayout::single(DockNode::tabs([A, B])), policy.clone()).unwrap();
    let tabs = ds_item_node(&ds, A);
    let plan = pending(&mut ds, CloseScope::Node(tabs));
    ds.policy_mut().close = ClosePolicy::Disabled;
    ds.set_item_visibility(B, false).unwrap();
    ds.set_policy(policy);

    assert!(!ds.has_pending_closes());
    assert_eq!(
        ds.resolve_close_plan(plan.request_id, CloseDecision::Approve),
        CloseResolution::Stale
    );
}

fn ds_item_node(ds: &Dockspace, item: ItemId) -> NodeId {
    ds.item_location(item).unwrap().node
}

#[test]
fn resolve_close_plan_vetoes_and_approves_a_512_tab_group() {
    let items: Vec<_> = (1..=512).map(|id| ItemId::try_from(id).unwrap()).collect();
    let mut layout =
        DockLayout::single(DockNode::central_tabs(items.clone())).with_hidden_items([A]);
    layout.placeholder_hidden_items.insert(B);
    let mut ds =
        Dockspace::from_layout(layout, DockPolicy::new().with_close(ClosePolicy::Confirm)).unwrap();
    let tabs = ds_item_node(&ds, C);
    let scope = CloseScope::Node(tabs);
    let plan = pending(&mut ds, scope);
    assert_eq!(plan.pending_items.len(), 512);
    ds.drain_events();

    assert_eq!(
        ds.resolve_close_plan(plan.request_id, CloseDecision::Veto),
        CloseResolution::Cancelled {
            request_id: plan.request_id
        }
    );
    assert_eq!(ds.all_items(), items);
    assert_eq!(
        ds.drain_events(),
        [DockEvent::CloseCancelled {
            request: plan.request_id
        }]
    );
    assert!(!ds.is_close_token_valid(plan.pending_items[0].token));

    let plan = pending(&mut ds, scope);
    let version = ds.version();
    ds.drain_events();
    assert_eq!(
        ds.resolve_close_plan(plan.request_id, CloseDecision::Approve),
        CloseResolution::Completed {
            request_id: plan.request_id,
            closed_items: items.clone(),
            closed_surface: None,
        }
    );
    assert_eq!(
        ds.drain_events(),
        [
            DockEvent::ItemsClosed { items },
            DockEvent::LayoutChanged {
                version: version + 1
            }
        ]
    );
    assert_eq!(ds.tabs_members(tabs).unwrap(), [] as [TabMemberInfo; 0]);
    assert!(ds.to_layout().hidden_items.is_empty());
    assert!(ds.to_layout().placeholder_hidden_items.is_empty());
    assert!(!ds.has_pending_closes());
}

#[test]
fn approving_a_close_plan_closes_only_its_surviving_items() {
    let mut ds =
        Dockspace::from_layout(DockLayout::single(DockNode::tabs([A, B])), confirmed(A)).unwrap();
    let tabs = ds_item_node(&ds, A);
    let plan = pending(&mut ds, CloseScope::Node(tabs));
    let pop_out = move_tab_to_pop_out(&mut ds, B);

    assert_eq!(
        ds.resolve_close_plan(plan.request_id, CloseDecision::Approve),
        CloseResolution::Completed {
            request_id: plan.request_id,
            closed_items: vec![A],
            closed_surface: None,
        }
    );
    assert_eq!(ds.item_location(B).unwrap().surface, pop_out);
}

#[test]
fn resolve_close_batch_waits_then_completes_once() {
    let mut ds = Dockspace::from_layout(
        surface_layout(),
        DockPolicy::new().with_close(ClosePolicy::Confirm),
    )
    .unwrap();
    ds.add_item(E, ds_item_node(&ds, C), DropZone::Center, None)
        .unwrap();
    let main = pending(&mut ds, CloseScope::Surface(MAIN_SURFACE));
    let pop_out = pending(&mut ds, CloseScope::Surface(POP_OUT));
    let [c, d, e] = [
        pop_out.pending_items[0].token,
        pop_out.pending_items[1].token,
        pop_out.pending_items[2].token,
    ];
    ds.drain_events();

    assert_eq!(
        ds.resolve_close_batch([(c, CloseDecision::Approve), (d, CloseDecision::Approve)]),
        CloseResolution::Waiting {
            request_id: pop_out.request_id,
            remaining: 1,
        }
    );
    assert!(!ds.is_close_token_valid(c));
    assert!(!ds.is_close_token_valid(d));
    assert!(ds.is_close_token_valid(e));
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    assert_eq!(ds.all_items(), [A, B, C, D, E]);
    assert_eq!(
        ds.resolve_close_batch([(e, CloseDecision::Approve)]),
        CloseResolution::Completed {
            request_id: pop_out.request_id,
            closed_items: vec![C, D, E],
            closed_surface: Some(POP_OUT),
        }
    );
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::CloseSurface { surface: POP_OUT }]
    );

    assert_eq!(
        ds.resolve_close_batch(
            main.pending_items
                .iter()
                .rev()
                .map(|item| (item.token, CloseDecision::Approve))
        ),
        CloseResolution::Completed {
            request_id: main.request_id,
            closed_items: vec![A, B],
            closed_surface: None,
        }
    );
    assert_eq!(ds.all_items(), [] as [ItemId; 0]);
}

#[test]
fn resolve_close_batch_with_a_veto_cancels_all_tokens() {
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B, C])),
        DockPolicy::new().with_close(ClosePolicy::Confirm),
    )
    .unwrap();
    let plan = pending(&mut ds, CloseScope::Root(MAIN_ROOT));
    ds.drain_events();
    assert_eq!(
        ds.resolve_close_batch([
            (plan.pending_items[0].token, CloseDecision::Approve),
            (plan.pending_items[1].token, CloseDecision::Veto),
        ]),
        CloseResolution::Cancelled {
            request_id: plan.request_id
        }
    );
    assert_eq!(
        ds.drain_events(),
        [DockEvent::CloseCancelled {
            request: plan.request_id
        }]
    );
    assert_eq!(ds.all_items(), [A, B, C]);
    assert!(
        plan.pending_items
            .iter()
            .all(|item| !ds.is_close_token_valid(item.token))
    );
}

#[test]
fn malformed_close_batches_preserve_valid_plans_and_purge_referenced_stale_plans() {
    let policy = DockPolicy::new().with_close(ClosePolicy::Confirm);
    let mut ds =
        Dockspace::from_layout(DockLayout::single(DockNode::tabs([A, B])), policy.clone()).unwrap();
    let first = pending(&mut ds, CloseScope::Item(A));
    let second = pending(&mut ds, CloseScope::Item(B));
    let a = (first.pending_items[0].token, CloseDecision::Approve);
    let b = (second.pending_items[0].token, CloseDecision::Veto);
    let unknown = (CloseToken::const_new::<100>(), CloseDecision::Approve);
    ds.drain_events();

    for decisions in [vec![], vec![a, b], vec![a, a], vec![b, unknown]] {
        assert_eq!(ds.resolve_close_batch(decisions), CloseResolution::Stale);
        assert_eq!(ds.pending_close_plans(), [first.clone(), second.clone()]);
    }
    ds.policy_mut().item_rules.insert(
        A,
        ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
    );
    assert_eq!(ds.resolve_close_batch([a, b]), CloseResolution::Stale);
    ds.set_policy(policy);
    assert_eq!(ds.pending_close_plans(), [second]);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    assert_eq!(ds.all_items(), [A, B]);
}

#[test]
fn closes_immediate_surfaces_in_deduplicated_request_order() {
    let mut layout = surface_layout().with_hidden_items([D]);
    layout.surfaces[1].edge_docks.push(
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(RootId::const_new::<12>(), DockNode::pane(E)),
            200.0,
        )
        .with_open(false),
    );
    let mut ds = Dockspace::from_layout(layout, DockPolicy::new()).unwrap();
    let SurfaceCloseStart::Immediate { closed_items } = ds
        .begin_surface_close_batch([POP_OUT, MAIN_SURFACE, POP_OUT])
        .unwrap()
    else {
        panic!("expected an immediate surface close");
    };
    assert_eq!(closed_items, [C, D, E, A, B]);
    assert_eq!(ds.all_items(), [] as [ItemId; 0]);
    assert_eq!(ds.surfaces(), [MAIN_SURFACE]);
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::CloseSurface { surface: POP_OUT }]
    );
}

#[test]
fn confirming_a_pop_out_also_closes_the_immediate_primary_surface() {
    let mut ds = Dockspace::from_layout(surface_layout(), confirmed(C)).unwrap();
    let (mut batch, new_plans) = pending_surfaces(&mut ds);
    let plan = &new_plans[0];
    let token = plan.pending_items[0].token;
    assert_eq!(batch.surfaces(), SURFACES);
    assert_eq!(batch.plans(), new_plans);
    assert_eq!(batch.surface_for_token(token), Some(POP_OUT));
    assert_eq!(batch.request_id_for_token(token), Some(plan.request_id));
    assert_eq!(ds.all_items(), [A, B, C, D]);
    assert!(batch.commit(&mut ds, &SURFACES).is_err());
    assert_eq!(
        batch.resolve(&mut ds, &SURFACES, token, CloseDecision::Approve, true),
        Some(CloseResolution::Completed {
            request_id: plan.request_id,
            closed_items: vec![A, B, C, D],
            closed_surface: Some(POP_OUT),
        })
    );
    assert_eq!(ds.all_items(), [] as [ItemId; 0]);
    assert!(!ds.has_pending_closes());
}

#[test]
fn late_immediate_item_invalidates_a_pending_surface_batch() {
    for target in [A, C] {
        let mut ds = Dockspace::from_layout(surface_layout(), confirmed(C)).unwrap();
        let (mut batch, plans) = pending_surfaces(&mut ds);
        let token = plans[0].pending_items[0].token;
        ds.add_item(E, ds_item_node(&ds, target), DropZone::Center, None)
            .unwrap();

        assert!(!batch.is_current(&ds, &SURFACES));
        assert_eq!(ds.is_close_token_valid(token), target == A);
        let before = ds.to_layout();
        assert_eq!(
            batch.resolve(&mut ds, &SURFACES, token, CloseDecision::Approve, true),
            Some(CloseResolution::Stale)
        );
        assert_eq!(ds.to_layout(), before);
        assert!(!ds.has_pending_closes());
        assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
    }
}

#[test]
fn recreating_an_item_on_an_immediate_surface_invalidates_the_batch() {
    let mut ds = Dockspace::from_layout(surface_layout(), confirmed(C)).unwrap();
    let (mut batch, plans) = pending_surfaces(&mut ds);
    let token = plans[0].pending_items[0].token;
    let before = ds.to_layout();
    ds.remove_item(A).unwrap();
    ds.add_item(A, ds_item_node(&ds, B), DropZone::Center, Some(0))
        .unwrap();
    assert_eq!(ds.to_layout(), before);
    assert!(ds.is_close_token_valid(token));
    assert!(!batch.is_current(&ds, &SURFACES));

    assert_eq!(
        batch.resolve(&mut ds, &SURFACES, token, CloseDecision::Approve, true),
        Some(CloseResolution::Stale)
    );
    assert_eq!(ds.to_layout(), before);
    assert!(!ds.has_pending_closes());
}

#[test]
fn tab_reorder_preserves_the_batch_and_staged_approvals() {
    let mut ds = Dockspace::from_layout(surface_layout(), confirmed(C)).unwrap();
    let (mut batch, plans) = pending_surfaces(&mut ds);
    let token = plans[0].pending_items[0].token;
    for item in [A, C] {
        assert!(
            ds.reorder_tab(ds_item_node(&ds, item), item.into(), 2)
                .unwrap()
        );
    }
    assert!(batch.is_current(&ds, &SURFACES));
    assert!(!batch.is_current(&ds, &[POP_OUT, MAIN_SURFACE]));
    assert!(batch.approve_token(token));
    assert!(!batch.approve_token(token));
    assert!(batch.is_approved(token));
    assert_eq!(batch.remaining(), 0);
    assert!(ds.is_close_token_valid(token));
    assert_eq!(batch.pending_plans(&ds), [] as [ClosePlan; 0]);

    assert_eq!(batch.commit(&mut ds, &SURFACES).unwrap(), [B, A, C, D]);
    assert!(!ds.has_pending_closes());
}

#[test]
fn adopts_surface_plans_and_only_supersedes_overlapping_non_surface_plans() {
    let mut layout = surface_layout();
    let other_root = RootId::const_new::<11>();
    layout.surfaces.push(DockSurface::new(
        OTHER,
        DockRoot::new(other_root, DockNode::pane(E)),
    ));
    let mut ds =
        Dockspace::from_layout(layout, DockPolicy::new().with_close(ClosePolicy::Confirm)).unwrap();
    let pop_out = pending(&mut ds, CloseScope::Surface(POP_OUT));
    ds.resolve_close(pop_out.pending_items[0].token, CloseDecision::Approve);
    let adopted = pending(&mut ds, CloseScope::Surface(POP_OUT));
    let main_tabs = ds_item_node(&ds, A);
    let overlapping = [
        CloseScope::Item(A),
        CloseScope::Node(main_tabs),
        CloseScope::Root(MAIN_ROOT),
    ]
    .map(|scope| pending(&mut ds, scope));
    let unrelated = [CloseScope::Surface(OTHER), CloseScope::Root(other_root)]
        .map(|scope| pending(&mut ds, scope));
    ds.drain_events();

    let mut batch = {
        let SurfaceCloseStart::Pending { batch, new_plans } = ds
            .begin_surface_close_batch([POP_OUT, MAIN_SURFACE, POP_OUT])
            .unwrap()
        else {
            panic!("expected a pending surface close batch");
        };
        assert_eq!(batch.surfaces(), [POP_OUT, MAIN_SURFACE]);
        assert_eq!(new_plans.len(), 1);
        assert_eq!(new_plans[0].scope, CloseScope::Surface(MAIN_SURFACE));
        assert_eq!(batch.plans(), [adopted.clone(), new_plans[0].clone()]);
        batch
    };
    for plan in overlapping {
        assert!(!ds.is_close_token_valid(plan.pending_items[0].token));
        assert!(batch.contains_scope(&ds, plan.scope));
    }
    assert!(batch.contains_scope(&ds, CloseScope::Surface(POP_OUT)));
    let other_token = unrelated[0].pending_items[0].token;
    assert!(!batch.owns_token(other_token));
    assert!(!batch.approve_token(other_token));
    assert_eq!(
        batch.resolve(
            &mut ds,
            &[POP_OUT, MAIN_SURFACE],
            other_token,
            CloseDecision::Veto,
            true
        ),
        None
    );
    assert!(!batch.contains_scope(&ds, CloseScope::Root(other_root)));
    assert!(!batch.contains_scope(&ds, CloseScope::Surface(OTHER)));

    assert!(batch.approve_token(adopted.pending_items[0].token));
    let plans = batch.pending_plans(&ds);
    assert_eq!(&plans[..2], &unrelated);
    assert_eq!(plans[2..], batch.plans()[1..]);
    batch.cancel(&mut ds);
    assert_eq!(ds.all_items(), [A, B, C, D, E]);
    assert_eq!(ds.pending_close_plans(), unrelated);
}

#[test]
fn surface_close_veto_or_host_rejection_cancels_every_plan() {
    for (decision, can_close) in [(CloseDecision::Veto, true), (CloseDecision::Approve, false)] {
        let mut ds = Dockspace::from_layout(
            surface_layout(),
            DockPolicy::new().with_close(ClosePolicy::Confirm),
        )
        .unwrap();
        let (mut batch, plans) = pending_surfaces(&mut ds);
        let first = plans[0].pending_items[0].token;
        let second = plans[1].pending_items[0].token;
        ds.drain_events();

        assert_eq!(
            batch.resolve(&mut ds, &SURFACES, first, CloseDecision::Approve, true),
            Some(CloseResolution::Waiting {
                request_id: plans[0].request_id,
                remaining: 3,
            })
        );
        assert_eq!(
            batch.resolve(&mut ds, &SURFACES, first, CloseDecision::Approve, true),
            Some(CloseResolution::Stale)
        );
        assert_eq!(
            batch.pending_plans(&ds)[0].pending_items,
            plans[0].pending_items[1..]
        );
        assert_eq!(
            batch.resolve(&mut ds, &SURFACES, second, decision, can_close),
            Some(CloseResolution::Cancelled {
                request_id: plans[1].request_id,
            })
        );
        assert_eq!(
            ds.drain_events(),
            plans
                .iter()
                .map(|plan| DockEvent::CloseCancelled {
                    request: plan.request_id
                })
                .collect::<Vec<_>>()
        );
        assert!(!ds.has_pending_closes());
        assert_eq!(ds.all_items(), [A, B, C, D]);
        assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
    }
}

#[test]
fn surface_batch_rejects_invalid_inputs_before_superseding_plans() {
    let policy = confirmed(A).with_item_rule(
        C,
        ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
    );
    let mut ds = Dockspace::from_layout(surface_layout(), policy).unwrap();
    let existing = pending(&mut ds, CloseScope::Item(A));
    ds.drain_events();
    assert!(ds.begin_surface_close_batch([]).is_err());
    assert_eq!(
        ds.begin_surface_close_batch([MAIN_SURFACE, OTHER])
            .unwrap_err(),
        DockError::UnknownSurface(OTHER)
    );
    assert_eq!(
        ds.begin_surface_close_batch(SURFACES).unwrap_err(),
        DockError::PolicyRejected("close is disabled")
    );

    ds.policy_mut().locked = true;
    assert_eq!(
        ds.begin_surface_close_batch(SURFACES).unwrap_err(),
        DockError::PolicyRejected("workspace is locked")
    );
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
    assert_eq!(ds.pending_close_plans(), [existing]);
    assert_eq!(ds.all_items(), [A, B, C, D]);
}
