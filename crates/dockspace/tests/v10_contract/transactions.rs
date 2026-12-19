use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

const ROLLBACK: DockError = DockError::InvalidLayout("rollback");

fn workspace() -> Dockspace {
    Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([A, B])),
        DockPolicy::new().with_close(ClosePolicy::Confirm),
    )
    .unwrap()
}

fn plan(ds: &mut Dockspace) -> ClosePlan {
    let CloseOutcome::Pending(plan) = ds.request_close(CloseScope::Surface(S)).unwrap() else {
        panic!()
    };
    plan
}

fn batch(ds: &mut Dockspace) -> SurfaceCloseBatch {
    let SurfaceCloseStart::Pending { batch, .. } = ds.begin_surface_close_batch([S]).unwrap()
    else {
        panic!()
    };
    batch
}

fn assert_stale(ds: &mut Dockspace, leaked: &ClosePlan) {
    let token = leaked.pending_items[0].token;
    assert!(!ds.is_close_token_valid(token));
    assert_eq!(
        ds.resolve_close(token, CloseDecision::Approve),
        CloseResolution::Stale
    );
    assert_eq!(
        ds.resolve_close_plan(leaked.request_id, CloseDecision::Veto),
        CloseResolution::Stale
    );
}

#[test]
fn foreign_and_mixed_credentials_preserve_the_local_plan() {
    let mut ds = workspace();
    let mut other = workspace();
    let foreign = plan(&mut other);
    let local = plan(&mut ds);
    let token = local.pending_items[0].token;
    let alien = foreign.pending_items[0].token;
    assert_eq!(local.request_id.workspace(), ds.instance_id());
    assert_eq!(token.workspace(), ds.instance_id());
    assert_eq!(token.sequence(), alien.sequence());
    assert_eq!(local.request_id.sequence(), foreign.request_id.sequence());
    assert_ne!(token, alien);
    assert_ne!(local.request_id, foreign.request_id);
    ds.drain_events();
    assert_stale(&mut ds, &foreign);
    for decision in [CloseDecision::Veto, CloseDecision::Approve] {
        assert_eq!(
            ds.resolve_close_batch([
                (token, decision),
                (foreign.pending_items[1].token, decision)
            ]),
            CloseResolution::Stale
        );
    }
    assert_eq!(ds.pending_close_plans(), [local]);
    assert_eq!(ds.drain_events(), [] as [DockEvent; 0]);
}

#[test]
fn reset_and_nested_rollbacks_never_reissue_credentials() {
    let mut ds = workspace();
    let id = ds.instance_id();
    let original = plan(&mut ds);
    let mut leaked = Vec::new();
    let result = ds.try_transaction(|outer| {
        outer.reset_layout(outer.to_layout())?;
        assert_eq!(outer.reset_generation(), 2);
        assert_eq!(
            outer.try_transaction(|inner| {
                leaked.push(plan(inner));
                Err::<(), _>(ROLLBACK)
            }),
            Err(ROLLBACK)
        );
        leaked.push(outer.try_transaction(|inner| Ok(plan(inner)))?);
        assert_stale(outer, &leaked[0]);
        Err::<(), _>(ROLLBACK)
    });
    assert_eq!(result, Err(ROLLBACK));
    assert_eq!(ds.instance_id(), id);
    assert_eq!(ds.reset_generation(), 1);
    assert_eq!(ds.pending_close_plans(), [original]);
    ds.try_transaction(|staged| staged.reset_layout(staged.to_layout()))
        .unwrap();
    assert_eq!(ds.reset_generation(), 2);
    let current = plan(&mut ds);
    for old in &leaked {
        assert!(old.request_id.sequence() < current.request_id.sequence());
        assert_stale(&mut ds, old);
    }
    assert_eq!(ds.pending_close_plans(), [current]);
}

// The first approval exists only in the transaction. Its adopted plan has the
// same instance as the parent, so an epoch or pointer check alone is insufficient.
fn approve_in_stage(ds: &mut Dockspace) -> SurfaceCloseBatch {
    let original = plan(ds);
    assert!(matches!(
        ds.resolve_close(original.pending_items[0].token, CloseDecision::Approve),
        CloseResolution::Waiting { remaining: 1, .. }
    ));
    let mut staged = batch(ds);
    assert!(staged.is_current(ds, &[S]));
    assert!(staged.approve_token(original.pending_items[1].token));
    assert_eq!(staged.pending_plans(ds), [] as [ClosePlan; 0]);
    staged
}

fn assert_inert(ds: &mut Dockspace, leaked: &SurfaceCloseBatch) {
    let live = ds.pending_close_plans();
    assert_ne!(live, [] as [ClosePlan; 0]);
    assert!(!leaked.is_current(ds, &[S]));
    assert_eq!(leaked.pending_plans(ds), live);
    for scope in [
        CloseScope::Item(A),
        CloseScope::Surface(S),
        CloseScope::Root(MAIN_ROOT),
    ] {
        assert!(!leaked.contains_scope(ds, scope));
    }
    assert!(leaked.commit(ds, &[S]).is_err());
    leaked.cancel(ds);
    assert_eq!(ds.pending_close_plans(), live);
    assert_eq!(ds.all_items(), [A, B]);
}

#[test]
fn nested_batches_die_with_either_aborted_ancestor() {
    let mut ds = workspace();
    let original = plan(&mut ds);
    let mut leaker = None;
    let result = ds.try_transaction(|outer| {
        let inner = outer.try_transaction(|inner| {
            leaker = Some(approve_in_stage(inner));
            Err::<(), _>(ROLLBACK)
        });
        assert_eq!(inner, Err(ROLLBACK));
        assert_inert(outer, leaker.as_ref().unwrap());
        let batch = outer.try_transaction(|inner| Ok(approve_in_stage(inner)))?;
        assert!(batch.is_current(outer, &[S]));
        leaker = Some(batch);
        Err::<(), _>(ROLLBACK)
    });
    assert_eq!(result, Err(ROLLBACK));
    ds.set_policy(ds.policy().clone());
    assert_inert(&mut ds, leaker.as_ref().unwrap());
    assert_eq!(ds.pending_close_plans(), [original]);
}

#[test]
fn unwind_aborts_adopted_batches_and_fresh_plans() {
    let mut ds = workspace();
    let original = plan(&mut ds);
    let mut leaked = None;
    let mut after_reset = None;
    let result = catch_unwind(AssertUnwindSafe(|| {
        ds.try_transaction::<()>(|stage| {
            leaked = Some(approve_in_stage(stage));
            stage.reset_layout(stage.to_layout())?;
            after_reset = Some(plan(stage));
            panic!("abort after reset");
        })
    }));
    assert!(result.is_err());
    assert_eq!(ds.reset_generation(), 1);
    assert_inert(&mut ds, &leaked.unwrap());
    assert_eq!(ds.pending_close_plans(), [original]);
    ds.reset_layout(ds.to_layout()).unwrap();
    let current = plan(&mut ds);
    assert_stale(&mut ds, &after_reset.unwrap());
    assert_eq!(ds.pending_close_plans(), [current]);
}

#[test]
fn replacement_aborts_the_displaced_stage_even_on_success() {
    for success in [true, false] {
        let mut ds = workspace();
        let parent = ds.instance_id();
        let original = plan(&mut ds);
        let mut fresh = workspace();
        let new_id = fresh.instance_id();
        let new_plan = plan(&mut fresh);
        let mut displaced = None;
        let mut leaked = None;
        let outcome = ds.try_transaction(|stage| {
            leaked = Some(approve_in_stage(stage));
            displaced = Some(std::mem::replace(stage, fresh));
            if success { Ok(()) } else { Err(ROLLBACK) }
        });
        assert_eq!(outcome.is_ok(), success);
        let leaked = leaked.unwrap();
        assert_inert(&mut ds, &leaked);
        let mut stolen = displaced.unwrap();
        let stolen_id = stolen.instance_id();
        assert_ne!(stolen_id, parent);
        assert_ne!(stolen_id, new_id);
        assert!(!stolen.has_pending_closes());
        assert_eq!(stolen.pending_close_plans(), [] as [ClosePlan; 0]);
        assert_stale(&mut stolen, &original);
        assert_eq!(stolen.instance_id(), stolen_id);
        assert!(!stolen.drain_events().iter().any(|event| matches!(
            event,
            DockEvent::ClosePending { .. } | DockEvent::CloseCancelled { .. }
        )));
        let mut independent = batch(&mut stolen);
        assert_inert(&mut stolen, &leaked);
        let pending = independent.plans()[0].clone();
        assert_eq!(pending.request_id.workspace(), stolen_id);
        assert_stale(&mut ds, &pending);
        for item in pending.pending_items {
            assert!(independent.approve_token(item.token));
        }
        assert_eq!(independent.commit(&mut stolen, &[S]).unwrap(), [A, B]);
        if success {
            assert_eq!(ds.instance_id(), new_id);
            assert_stale(&mut ds, &original);
            assert_eq!(ds.pending_close_plans(), [new_plan]);
        } else {
            assert_eq!(ds.instance_id(), parent);
            assert_stale(&mut ds, &new_plan);
            assert_eq!(ds.pending_close_plans(), [original]);
        }
    }
}

#[test]
fn parent_batch_forgets_approval_on_error_and_unwind() {
    for unwind in [false, true] {
        let mut ds = workspace();
        let mut batch = batch(&mut ds);
        let original = batch.plans()[0].clone();
        let first = original.pending_items[0].token;
        let second = original.pending_items[1].token;
        let waiting = Some(CloseResolution::Waiting {
            request_id: original.request_id,
            remaining: 1,
        });
        let result = catch_unwind(AssertUnwindSafe(|| {
            ds.try_transaction(|stage| {
                assert_eq!(
                    batch.resolve(stage, &[S], first, CloseDecision::Approve, true),
                    waiting
                );
                assert_eq!(batch.remaining(), 1);
                assert!(batch.is_approved(first));
                assert!(!unwind, "abort after approval");
                Err::<(), _>(ROLLBACK)
            })
        }));
        if unwind {
            assert_eq!(
                result.unwrap_err().downcast_ref::<&str>(),
                Some(&"abort after approval")
            );
        } else {
            assert_eq!(result.unwrap(), Err(ROLLBACK));
        }
        assert!(batch.is_current(&ds, &[S]));
        assert!(!batch.is_approved(first));
        assert_eq!(batch.remaining(), 2);
        assert_eq!(batch.pending_plans(&ds), [original]);
        assert_eq!(
            batch.resolve(&mut ds, &[S], second, CloseDecision::Approve, true),
            waiting
        );
        assert!(batch.commit(&mut ds, &[S]).is_err());
        assert_eq!(ds.all_items(), [A, B]);
        assert!(matches!(
            batch.resolve(&mut ds, &[S], first, CloseDecision::Approve, true),
            Some(CloseResolution::Completed { .. })
        ));
    }
}

#[test]
fn nested_approval_requires_commit_of_all_ancestors() {
    for commit in [false, true] {
        let mut ds = workspace();
        let mut batch = batch(&mut ds);
        let first = batch.plans()[0].pending_items[0].token;
        let result = ds.try_transaction(|outer| {
            outer.try_transaction(|inner| {
                assert!(matches!(
                    batch.resolve(inner, &[S], first, CloseDecision::Approve, true),
                    Some(CloseResolution::Waiting { remaining: 1, .. })
                ));
                Ok(())
            })?;
            assert_eq!(batch.pending_plans(outer)[0].pending_items.len(), 1);
            if commit { Ok(()) } else { Err(ROLLBACK) }
        });
        assert_eq!(result.is_ok(), commit);
        assert_eq!(batch.is_approved(first), commit);
        assert_eq!(
            batch.pending_plans(&ds)[0].pending_items.len(),
            if commit { 1 } else { 2 }
        );
    }
}

#[test]
fn reset_only_keeps_post_reset_focus() {
    let mut ds = workspace();
    ds.activate_item(B).unwrap();
    let layout = ds.to_layout();
    ds.reset_layout(layout).unwrap();
    ds.activate_item(A).unwrap();
    assert_eq!(
        ds.drain_effects(),
        [DockEffect::FocusItem {
            surface: S,
            item: A
        }]
    );
}

#[test]
fn public_clone_keeps_drag_dwell_events_and_effects_but_starts_fresh_closes() {
    let mut ds = two_stacks();
    ds.reset_layout(ds.to_layout()).unwrap();
    ds.activate_item(B).unwrap();
    ds.policy_mut().close = ClosePolicy::Confirm;
    let cancelled = plan(&mut ds);
    ds.resolve_close_plan(cancelled.request_id, CloseDecision::Veto);
    let original = plan(&mut ds);
    let tabs = ds.item_location(A).unwrap().node;
    ds.begin_drag(
        DragSource::Tab {
            tabs,
            key: A.into(),
        },
        LogicalPoint::ZERO,
        None,
    )
    .unwrap();
    let status = ds.update_drag(&sample(&ds), &DefaultMetrics).unwrap();
    let mut copy = ds.clone();
    assert_ne!(copy.instance_id(), ds.instance_id());
    assert_eq!(copy.reset_generation(), 2);
    assert_eq!(copy.active_drag_source(), ds.active_drag_source());
    assert_eq!(copy.next_timer_deadline(), Some(status.next_timer.unwrap()));
    assert_eq!(copy.revision(), ds.revision());
    let effects = ds.drain_effects();
    assert_ne!(effects, [] as [DockEffect; 0]);
    assert_eq!(copy.drain_effects(), effects);
    let events: Vec<_> = ds
        .drain_events()
        .into_iter()
        .filter(|event| {
            !matches!(
                event,
                DockEvent::ClosePending { .. } | DockEvent::CloseCancelled { .. }
            )
        })
        .collect();
    assert_ne!(events, [] as [DockEvent; 0]);
    assert_eq!(copy.drain_events(), events);
    assert!(!copy.has_pending_closes());
    let independent = plan(&mut copy);
    assert_stale(&mut copy, &original);
    assert_stale(&mut ds, &independent);
    assert_eq!(ds.pending_close_plans(), [original]);
}

#[cfg(feature = "serde")]
#[test]
fn every_document_entry_advances_exactly_one_generation() {
    let mut ds = workspace();
    let id = ds.instance_id();
    let mut keys = ItemKeyMap::new();
    for item in [A, B] {
        keys.bind(item, item.to_string()).unwrap();
    }
    let doc = ds.save_document(&keys, None).unwrap();
    ds.load_document(doc.clone(), &mut keys, |_| true).unwrap();
    assert_eq!(ds.reset_generation(), 2);
    ds.load_document_with_policy(
        doc.clone(),
        &mut keys,
        UnknownKeyPolicy::KeepVisible,
        |_| true,
    )
    .unwrap();
    assert_eq!(ds.reset_generation(), 3);
    ds.load_document_rebased(
        doc,
        &mut keys,
        &std::collections::BTreeMap::new(),
        FloatingRebaseMode::Proportional,
        |_| true,
    )
    .unwrap();
    assert_eq!(ds.reset_generation(), 4);
    let mut invalid = ds.to_layout();
    invalid.surfaces.clear();
    assert!(ds.reset_layout(invalid).is_err());
    assert_eq!(ds.reset_generation(), 4);
    assert_eq!(ds.instance_id(), id);
}

#[test]
fn validation_cached_inside_rollback_cannot_hide_a_new_surface_approval() {
    let pop = SurfaceId::const_new::<2>();
    let layout = DockLayout::new([
        DockSurface::new(S, DockRoot::new(MAIN_ROOT, DockNode::tabs([A, B]))),
        DockSurface::new(
            pop,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(C)),
        ),
    ])
    .unwrap();
    let policy = DockPolicy::new()
        .with_close(ClosePolicy::Confirm)
        .with_item_rule(
            C,
            ItemPolicyRule::default().with_close(ClosePolicy::Immediate),
        );
    let mut ds = Dockspace::from_layout(layout, policy).unwrap();
    let SurfaceCloseStart::Pending { mut batch, .. } =
        ds.begin_surface_close_batch([S, pop]).unwrap()
    else {
        panic!()
    };
    let first = batch.plans()[0].pending_items[0].token;
    let second = batch.plans()[0].pending_items[1].token;
    let result = ds.try_transaction(|stage| {
        stage.set_policy(stage.policy().clone());
        assert!(matches!(
            batch.resolve(stage, &[S, pop], first, CloseDecision::Approve, true),
            Some(CloseResolution::Waiting { remaining: 1, .. })
        ));
        Err::<(), _>(ROLLBACK)
    });
    assert_eq!(result, Err(ROLLBACK));
    ds.set_policy(DockPolicy::new().with_close(ClosePolicy::Confirm));
    assert!(batch.approve_token(second));
    assert!(!batch.is_current(&ds, &[S, pop]));
    assert!(!batch.contains_scope(&ds, CloseScope::Item(A)));
    assert_eq!(batch.pending_plans(&ds), ds.pending_close_plans());
    assert!(batch.commit(&mut ds, &[S, pop]).is_err());
    assert_eq!(ds.all_items(), [A, B, C]);
}
