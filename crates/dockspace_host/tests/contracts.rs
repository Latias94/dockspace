#![forbid(unsafe_code)]
use dockspace::*;
use dockspace_host::{
    actions::*, close::*, drop_guard::*, focus::*, press::*, session::*, timing::*, windows::*,
};
use std::{collections::BTreeMap, time::Duration};
#[cfg(feature = "chrome")]
#[path = "contracts/chrome.rs"]
mod chrome;
#[path = "contracts/wave5.rs"]
mod wave5;
#[path = "contracts/wave6.rs"]
mod wave6;
const CHILD: SurfaceId = SurfaceId::const_new::<2>();
fn item(n: u64) -> ItemId {
    ItemId::try_new(n).unwrap()
}

fn key(n: u64) -> TabKey {
    TabKey::Item(item(n))
}

fn layout() -> DockLayout {
    DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::tabs((1..=5).map(item))),
        ),
        DockSurface::new(
            CHILD,
            DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([item(6), item(7)])),
        ),
    ])
    .unwrap()
}

fn model() -> Dockspace {
    Dockspace::from_layout(layout(), DockPolicy::default()).unwrap()
}

fn confirm() -> Dockspace {
    Dockspace::from_layout(
        layout(),
        DockPolicy::default().with_close(ClosePolicy::Confirm),
    )
    .unwrap()
}

fn point(x: f64, y: f64) -> LogicalPoint {
    LogicalPoint::new(x, y).unwrap()
}

fn bounds() -> LogicalRect {
    LogicalRect::new(0., 0., 960., 720.).unwrap()
}

fn solve(core: &Dockspace) -> SurfaceLayout {
    core.solve(
        MAIN_SURFACE,
        bounds(),
        LayoutDirection::Ltr,
        &DefaultMetrics,
    )
    .unwrap()
}

fn stamp() -> SessionStamp {
    SessionStamp {
        session: HostSession::default(),
        instance: SurfaceInstance(MAIN_SURFACE, 1),
    }
}

fn coordinator() -> CloseCoordinator {
    CloseCoordinator::new(
        PopOutCloseBehavior::CloseWithMain,
        CloseConflictPolicy::BlockAll,
        ExplicitMainRootClosePolicy::Forbid,
    )
}

fn context() -> CloseContext<u32> {
    CloseContext {
        allowed: true,
        synchronous: true,
        children: vec![17, 23],
    }
}

fn slot(state: WindowSlotState) -> ExistingWindowSlot<u32> {
    ExistingWindowSlot {
        instance: SurfaceInstance(CHILD, 2),
        state,
        kind: SurfaceKind::PopOut,
        handle: 99,
    }
}

#[test]
fn reinstall_cancels_batch_and_rejects_wrong_primary_atomically() {
    let mut core = confirm();
    let mut host = SessionState::new(&core);
    let mut close = coordinator();
    let PrimaryCommand::CancelAndWake(plans) = close.primary(&mut core, context()).unwrap() else {
        panic!()
    };
    let old = plans[0].pending_items[0].token;
    let mut changed = layout();
    changed.surfaces.swap(0, 1);
    let mut wrong = Dockspace::from_layout(changed, DockPolicy::default()).unwrap();
    assert!(host.install::<()>(&mut wrong, &mut close, []).is_err());
    assert!(core.is_close_token_valid(old));
    assert_eq!(host.session().generation(), 0);
    host.install::<()>(&mut core, &mut close, []).unwrap();
    assert_eq!(host.session().generation(), 1);
    assert!(!core.has_pending_closes());
    assert_eq!(
        close
            .resolve(&mut core, old, CloseDecision::Approve, context())
            .resolution,
        CloseResolution::Stale
    );
    assert!(host.is_current(&core));
    assert!(!host.is_current(&core.clone()));
    core.reset_layout(layout()).unwrap();
    assert!(!host.is_current(&core));
}

#[test]
fn delivered_effects_only_and_reused_ids() {
    let mut core = model();
    core.emit_open_pop_out_effects();
    let mut host = SessionState::new(&core);
    let mut close = coordinator();
    core.reset_layout(layout()).unwrap();
    let plan = host.install::<u32>(&mut core, &mut close, []).unwrap();
    assert_eq!(plan.open, [CHILD]);
    assert_eq!(plan.retire, []);
    for state in [WindowSlotState::Opening, WindowSlotState::Closing] {
        let plan = ReconcilePlan::diff(&core, [slot(state)]);
        assert_eq!(plan.retire[0].1, RetireReason::InFlight);
        assert_eq!(plan.open, [CHILD]);
        assert_eq!(plan.rebind, []);
    }
    let live = slot(WindowSlotState::Ready);
    let ghost = ExistingWindowSlot {
        kind: SurfaceKind::Provisional,
        handle: 1,
        ..live
    };
    let plan = ReconcilePlan::diff(&core, [ghost, live]);
    assert_eq!(plan.retire, [(ghost, RetireReason::Ghost)]);
    assert_eq!(plan.rebind, [live]);
    assert_eq!(plan.open, []);
    core.reset_layout(DockLayout::single(DockNode::tabs([item(1)])))
        .unwrap();
    assert_eq!(
        ReconcilePlan::diff(&core, [live]).retire,
        [(live, RetireReason::Vanished)]
    );
    assert_eq!(ReconcilePlan::<()>::diff(&core, []).retire, []);
}

#[test]
fn reset_retains_valid_focus_activation_and_late_title_source() {
    let mut core = model();
    let mut effects = vec![
        DockEffect::CloseSurface { surface: CHILD },
        DockEffect::ActivateSurface { surface: CHILD },
        DockEffect::FocusItem {
            surface: MAIN_SURFACE,
            item: item(6),
        },
        DockEffect::FocusItem {
            surface: CHILD,
            item: item(6),
        },
    ];
    retain_focus_effects(&core, &mut effects);
    assert_eq!(effects.len(), 2);
    assert!(matches!(effects[0], DockEffect::ActivateSurface { .. }));
    core.select_tab(core.item_location(item(6)).unwrap().node, key(7))
        .unwrap();
    assert_eq!(
        core.surface_title_source(CHILD),
        Some(TitleSource::Item(item(7)))
    );
}

#[test]
fn accepted_shutdown_and_delayed_removal_recheck_handle_and_membership() {
    let mut core = model();
    let mut close = coordinator();
    let mut host = SessionState::new(&core);
    let s = stamp();
    assert!(!s.may_remove_primary(s, &1, &1, &core));
    assert_eq!(
        close.primary(&mut core, context()).unwrap(),
        PrimaryCommand::Accept(vec![17, 23])
    );
    assert!(s.may_remove_primary(s, &1, &1, &core));
    assert!(!s.may_remove_primary(s, &1, &2, &core));
    let mut stale = s;
    stale.instance.1 += 1;
    assert!(!s.may_remove_primary(stale, &1, &1, &core));
    core.reset_layout(layout()).unwrap();
    let plan = host.install::<()>(&mut core, &mut close, []).unwrap();
    assert_eq!(plan.open, []);
    let plan = host
        .install(&mut core, &mut close, [slot(WindowSlotState::Ready)])
        .unwrap();
    assert_eq!(plan.retire[0].1, RetireReason::Shutdown);
    assert_eq!(close.shutdown(), ShutdownMode::Accepted);
    assert!(!s.may_remove_primary(s, &1, &1, &core));
}

#[test]
fn primary_resume_cannot_authorize_a_replacement_or_new_members() {
    for replace in [false, true] {
        let mut core = confirm();
        let mut host = SessionState::new(&core);
        let mut close = coordinator();
        let PrimaryCommand::CancelAndWake(plans) = close.primary(&mut core, context()).unwrap()
        else {
            panic!()
        };
        for approval in plans.iter().flat_map(|p| &p.pending_items) {
            close.resolve(
                &mut core,
                approval.token,
                CloseDecision::Approve,
                CloseContext {
                    synchronous: false,
                    ..context()
                },
            );
        }
        assert!(core.is_empty() && close.retiring_children());
        if replace {
            host.replace::<()>(&mut core, &mut confirm(), &mut close, [])
                .unwrap();
        } else {
            core.add_floating_item(item(8), MAIN_SURFACE, bounds(), None)
                .unwrap();
        }
        assert!(
            matches!(close.primary(&mut core, context()).unwrap(), PrimaryCommand::CancelAndWake(plans) if !plans.is_empty())
        );
        assert!(!core.is_empty());
    }
}

#[test]
fn primary_resume_is_one_shot_and_requires_live_permission() {
    for allowed in [false, true] {
        let mut core = model();
        let mut close = coordinator();
        assert!(matches!(
            close
                .primary(
                    &mut core,
                    CloseContext {
                        synchronous: false,
                        ..context()
                    }
                )
                .unwrap(),
            PrimaryCommand::Resume(_)
        ));
        let command = close
            .primary(
                &mut core,
                CloseContext {
                    allowed,
                    ..context()
                },
            )
            .unwrap();
        assert_eq!(
            command,
            if allowed {
                PrimaryCommand::Accept(vec![])
            } else {
                PrimaryCommand::CancelAndWake(vec![])
            }
        );
        assert_eq!(
            close.primary(&mut core, context()).unwrap(),
            PrimaryCommand::Accept(vec![17, 23])
        );
    }
}

#[test]
fn detached_batch_is_cancelled_when_the_original_controller_returns() {
    for reinstall in [false, true] {
        let mut core = confirm();
        let mut host = SessionState::new(&core);
        let mut close = coordinator();
        let PrimaryCommand::CancelAndWake(plans) = close.primary(&mut core, context()).unwrap()
        else {
            panic!()
        };
        let old = plans[0].pending_items[0].token;
        let mut original = std::mem::replace(&mut core, confirm());
        host.install::<()>(&mut core, &mut close, []).unwrap();
        assert!(original.is_close_token_valid(old));
        if reinstall {
            host.replace::<()>(&mut core, &mut original, &mut close, [])
                .unwrap();
        } else {
            core = original;
            close.cancel_detached_for(&mut core);
        }
        assert!(!core.has_pending_closes());
        assert_eq!(
            core.resolve_close(old, CloseDecision::Approve),
            CloseResolution::Stale
        );
    }
}

#[test]
fn detached_approval_before_install_is_stale_and_queues_every_sibling() {
    let mut core = confirm();
    let mut close = coordinator();
    let PrimaryCommand::CancelAndWake(plans) = close.primary(&mut core, context()).unwrap() else {
        panic!()
    };
    let mut placeholder = confirm();
    let old = plans[0].pending_items[0].token;
    let reply = close.resolve(&mut placeholder, old, CloseDecision::Approve, context());
    assert_eq!(reply.resolution, CloseResolution::Stale);
    assert_eq!(reply.command, PrimaryCommand::None);
    assert_eq!(core.pending_close_plans().len(), 2);
    close.prune(&mut core, true);
    assert!(!core.has_pending_closes());
    assert!(core.item_location(item(1)).is_some());
    assert!(core.item_location(item(6)).is_some());
}

#[test]
fn ordinary_batch_resolves_together_and_cannot_bypass_primary() {
    let mut core = confirm();
    let mut close = coordinator();
    let scope = CloseScope::Surface(CHILD);
    for allowed in [false, true] {
        let CloseOutcome::Pending(plan) = close
            .request(&mut core, scope, CloseAuthority::Interactive, true)
            .unwrap()
            .outcome
        else {
            panic!()
        };
        let decisions: Vec<_> = plan
            .pending_items
            .iter()
            .map(|a| (a.token, CloseDecision::Approve))
            .collect();
        assert_eq!(decisions.len(), 2);
        let result = close.resolve_batch(&mut core, &decisions, allowed);
        if allowed {
            assert!(
                matches!(result, CloseResolution::Completed { closed_items, .. } if closed_items.len() == 2)
            );
        } else {
            assert!(matches!(result, CloseResolution::Cancelled { .. }));
        }
    }
    let PrimaryCommand::CancelAndWake(plans) = close.primary(&mut core, context()).unwrap() else {
        panic!()
    };
    let token = plans[0].pending_items[0].token;
    assert_eq!(
        close.resolve_batch(&mut core, &[(token, CloseDecision::Approve)], true),
        CloseResolution::Stale
    );
    assert!(close.awaiting(&core, token));
}

#[test]
fn interactive_explicit_and_shutdown_authority() {
    let mut core = model();
    let mut close = coordinator();
    for scope in [
        CloseScope::Surface(MAIN_SURFACE),
        CloseScope::Root(MAIN_ROOT),
    ] {
        assert!(
            close
                .request(&mut core, scope, CloseAuthority::Interactive, true)
                .is_err()
        );
    }
    assert!(
        close
            .request(
                &mut core,
                CloseScope::Root(MAIN_ROOT),
                CloseAuthority::Explicit,
                true
            )
            .is_err()
    );
    let mut kit = CloseCoordinator::new(
        PopOutCloseBehavior::CloseWithMain,
        CloseConflictPolicy::BlockAll,
        ExplicitMainRootClosePolicy::Allow,
    );
    assert!(matches!(
        kit.request(
            &mut core,
            CloseScope::Root(MAIN_ROOT),
            CloseAuthority::Explicit,
            true
        )
        .unwrap()
        .outcome,
        CloseOutcome::Closed { .. }
    ));
    let mut core = model();
    core.policy_mut().locked = true;
    assert!(close.primary(&mut core, context()).is_err());
    assert!(!core.is_empty());
}

#[test]
fn disjoint_conflicts_and_independent_windows() {
    for conflict in [
        CloseConflictPolicy::BlockAll,
        CloseConflictPolicy::AllowDisjoint,
    ] {
        let mut core = confirm();
        let mut close = CloseCoordinator::new(
            PopOutCloseBehavior::KeepIndependent,
            conflict,
            ExplicitMainRootClosePolicy::Forbid,
        );
        let PrimaryCommand::CancelAndWake(plans) = close.primary(&mut core, context()).unwrap()
        else {
            panic!()
        };
        assert_eq!(plans.len(), 1);
        for n in [1, 6] {
            let result = close
                .request(
                    &mut core,
                    CloseScope::Item(item(n)),
                    CloseAuthority::Interactive,
                    true,
                )
                .unwrap();
            assert_eq!(
                result.outcome == CloseOutcome::Vetoed,
                n == 1 || conflict == CloseConflictPolicy::BlockAll
            );
        }
        for approval in &plans[0].pending_items {
            let reply = close.resolve(&mut core, approval.token, CloseDecision::Approve, context());
            if matches!(reply.resolution, CloseResolution::Completed { .. }) {
                assert_eq!(reply.command, PrimaryCommand::Accept(vec![]));
            }
        }
        assert_eq!(close.shutdown(), ShutdownMode::Accepted);
        assert!(core.item_location(item(6)).is_some());
    }
}

#[test]
fn adopt_without_reprompt_resume_from_final_async_token() {
    let mut core = confirm();
    let mut close = coordinator();
    let scope = CloseScope::Surface(CHILD);
    for origin in [PendingOrigin::Created, PendingOrigin::Reused] {
        assert_eq!(
            close
                .request(&mut core, scope, CloseAuthority::Interactive, true)
                .unwrap()
                .pending_origin,
            Some(origin)
        );
    }
    let adopted = close.pending(&core, scope).unwrap();
    let PrimaryCommand::CancelAndWake(plans) = close.primary(&mut core, context()).unwrap() else {
        panic!()
    };
    assert_eq!(plans.len(), 1);
    assert_ne!(plans[0].scope, scope);
    assert_eq!(
        close.primary(&mut core, context()).unwrap(),
        PrimaryCommand::CancelAndWake(vec![])
    );
    for a in &plans[0].pending_items {
        assert!(matches!(
            close
                .resolve(&mut core, a.token, CloseDecision::Approve, context())
                .resolution,
            CloseResolution::Waiting { .. }
        ));
    }
    let first = adopted.pending_items[0].token;
    close.resolve(&mut core, first, CloseDecision::Approve, context());
    assert_eq!(
        close
            .resolve(&mut core, first, CloseDecision::Approve, context())
            .resolution,
        CloseResolution::Stale
    );
    let last = close.pending(&core, scope).unwrap();
    assert_eq!(last.pending_items.len(), 1);
    let reply = close.resolve(
        &mut core,
        last.pending_items[0].token,
        CloseDecision::Approve,
        CloseContext {
            children: vec![27, 45],
            synchronous: false,
            allowed: true,
        },
    );
    assert_eq!(reply.command, PrimaryCommand::Resume(vec![27, 45]));
    assert!(core.is_empty());
}

#[test]
fn confirmation_follows_item_after_dock_back_or_vetoes() {
    let mut core = confirm();
    let mut close = coordinator();
    let scope = CloseScope::Item(item(6));
    close
        .request(&mut core, scope, CloseAuthority::Interactive, true)
        .unwrap();
    let token = close.pending(&core, scope).unwrap().pending_items[0].token;
    core.dock_back_to_primary(CHILD).unwrap();
    assert_eq!(
        close.destination(&core, token, Some(CHILD)),
        Some(MAIN_SURFACE)
    );
    let reply = close.resolve(
        &mut core,
        token,
        CloseDecision::Approve,
        CloseContext {
            allowed: false,
            ..context()
        },
    );
    assert!(matches!(
        reply.resolution,
        CloseResolution::Cancelled { .. }
    ));
    assert!(!core.has_pending_closes());
    assert!(core.item_location(item(6)).is_some());
}

#[test]
fn physical_right_and_stable_sequential_keys() {
    let mut core = model();
    let tabs = core.item_location(item(1)).unwrap().node;
    core.set_item_visibility(item(2), false).unwrap();
    let capture = |selection, dir| TabCloseCandidates::capture(&core, tabs, selection, dir).keys;
    assert_eq!(
        capture(TabSelection::RightOf(key(3)), LayoutDirection::Rtl),
        [key(1)]
    );
    assert_eq!(
        capture(TabSelection::RightOf(key(3)), LayoutDirection::Ltr),
        [key(4), key(5)]
    );
    assert_eq!(capture(TabSelection::All, LayoutDirection::Ltr).len(), 4);
    let keys = capture(TabSelection::Others(key(3)), LayoutDirection::Ltr);
    for k in keys {
        core.request_interactive_close(k.close_scope()).unwrap();
    }
    assert_eq!(core.selected_tab(tabs), Some(key(3)));
    assert!(core.item_location(item(2)).is_some());
}

#[test]
fn zoom_precedes_focus_and_hidden_focus_is_rejected() {
    let mut core = model();
    let n = core.item_location(item(1)).unwrap().node;
    let other = core.item_location(item(6)).unwrap().node;
    let frame = solve(&core);
    let nav = FocusNavigator {
        core: &core,
        layout: &frame,
    };
    assert_eq!(nav.target(None), Some(n));
    assert_eq!(nav.target(Some(other)), None);
    assert_eq!(
        nav.resolve(Some(n), FocusCommand::FocusPrevTab),
        Some(FocusIntent::Cycle(n, -1))
    );
    core.zoom(MAIN_SURFACE, ZoomTarget::Item(item(1))).unwrap();
    let frame = solve(&core);
    let nav = FocusNavigator {
        core: &core,
        layout: &frame,
    };
    assert_eq!(
        nav.resolve(Some(other), FocusCommand::CloseFocused),
        Some(FocusIntent::Action(DockAction::Close(CloseScope::Item(
            item(1)
        ))))
    );
}

#[test]
fn live_lease_excludes_source_and_pruning_preserves_hidden_nodes() {
    let mut core = model();
    let n = core.item_location(item(6)).unwrap().node;
    let source = DragSource::Tabs(n);
    let mut mount = PreviewMount::default();
    assert!(mount.acquire(&core, source, None).is_none());
    core.set_item_visibility(item(7), false).unwrap();
    assert_eq!(mount.acquire(&core, source, None), Some(item(6)));
    assert_eq!(mount.omit_source(), Some(item(6)));
    assert!(mount.live_item().is_none());
    mount.source_unmounted(item(6));
    assert_eq!(mount.live_item(), Some(item(6)));
    assert!(mount.acquire(&core, source, None).is_none());
    mount.release();
    for policy in [
        CustomPreviewPolicy::KeepSource,
        CustomPreviewPolicy::UnmountSource,
    ] {
        mount.acquire(&core, source, Some(policy));
        mount.source_unmounted(item(6));
        assert!(mount.live_item().is_none());
        assert_eq!(
            mount.omit_source().is_some(),
            policy == CustomPreviewPolicy::UnmountSource
        );
        mount.release();
    }
    core.set_item_visibility(item(6), false).unwrap();
    let mut nodes = BTreeMap::from([(n, 1), (NodeId::const_new::<999>(), 2)]);
    prune_node_map(&core, &mut nodes);
    assert_eq!(nodes.len(), 1);
    assert!(nodes.contains_key(&n));
    let mut surfaces = BTreeMap::from([(CHILD, 1), (SurfaceId::const_new::<999>(), 2)]);
    prune_surface_map(&core, &mut surfaces);
    assert_eq!(surfaces, BTreeMap::from([(CHILD, 1)]));
}

#[test]
fn placement_retries_stale_writes_and_keeps_normal_bounds() {
    let normal = ViewportPlacement::physical(PhysicalRect::new(30., 40., 500., 400.).unwrap());
    let other = ViewportPlacement::physical(PhysicalRect::new(0., 0., 1600., 900.).unwrap());
    let mut sync = PlacementSync::default();
    sync.request(other, false);
    let stale = sync.pending().unwrap();
    sync.request(normal, false);
    sync.acknowledge(stale, true);
    let write = sync.pending().unwrap();
    sync.acknowledge(write, false);
    assert_eq!(sync.pending(), Some(write));
    assert_eq!(sync.observe(other, false), None);
    sync.acknowledge(write, true);
    assert_eq!(sync.observe(normal, false), None);
    assert_eq!(sync.observe(other, true), None);
    let maximized = sync
        .observe(other.with_state(ViewportWindowState::Maximized), false)
        .unwrap();
    assert_eq!(maximized.bounds, normal.bounds);
    assert_eq!(sync.observe(normal, false), Some(normal));
}

fn sample(x: f64, y: f64, ms: u64) -> PointerSample {
    PointerSample {
        point: point(x, y),
        now: Duration::from_millis(ms),
    }
}

#[test]
fn press_slop_and_middle_parity() {
    let ctx = PressContext {
        stamp: stamp(),
        popup: None,
    };
    let down = sample(0., 0., 0);
    for (slop, middle) in [
        (SlopMetric::Chebyshev(5.), MiddleClickTrigger::OnPress),
        (SlopMetric::Euclidean(5.), MiddleClickTrigger::OnRelease),
    ] {
        let mut t = PressTracker::new(PressPolicy {
            slop,
            middle,
            ..PressPolicy::default()
        });
        t.press(ctx, 1, Button::Primary, down, None, true);
        assert_eq!(
            matches!(t.motion(ctx, point(4., 4.)), PressOutcome::Drag(..)),
            middle == MiddleClickTrigger::OnRelease
        );
        assert_eq!(
            t.press(ctx, 1, Button::Middle, down, None, false) == PressOutcome::Middle(1),
            middle == MiddleClickTrigger::OnPress
        );
        assert_eq!(
            t.release(ctx, Some(&1), Button::Middle, down) == PressOutcome::Middle(1),
            middle == MiddleClickTrigger::OnRelease
        );
        t.press(ctx, 1, Button::Middle, down, None, false);
        assert_eq!(
            t.release(ctx, Some(&2), Button::Middle, down),
            PressOutcome::None
        );
    }
}

#[test]
fn last_release_records_the_matching_up_sample() {
    let ctx = PressContext {
        stamp: stamp(),
        popup: None,
    };
    let mut tracker = PressTracker::new(PressPolicy::default());
    tracker.press(ctx, 7, Button::Primary, sample(1., 1., 0), None, true);
    let up = sample(3., 1., 500);
    assert_eq!(
        tracker.release(ctx, Some(&7), Button::Primary, up),
        PressOutcome::Click(7)
    );
    assert_eq!(tracker.last_release(), Some((&7, up)));
    tracker.cancel();
    assert_eq!(tracker.last_release(), None);
}

#[test]
fn double_click_and_generation_boundaries() {
    let ctx = PressContext {
        stamp: stamp(),
        popup: Some(1),
    };
    let mut t = PressTracker::new(PressPolicy::default());
    let p = sample(1., 1., 1);
    for count in [None, Some(2)] {
        t.press(ctx, 1, Button::Primary, p, None, true);
        t.release(ctx, Some(&1), Button::Primary, p);
        assert_eq!(
            t.press(ctx, 1, Button::Primary, sample(2., 2., 120), count, true),
            PressOutcome::DoubleClick(1)
        );
    }
    let mut next = ctx;
    next.stamp.session.advance();
    let mut replaced = ctx;
    replaced.stamp.instance.1 += 1;
    for other in [
        next,
        replaced,
        PressContext {
            popup: Some(3),
            ..ctx
        },
    ] {
        t.press(ctx, 1, Button::Primary, p, None, true);
        assert_eq!(
            t.release(other, Some(&1), Button::Primary, p),
            PressOutcome::None
        );
    }
}

fn frame() -> DropFrame<u32> {
    DropFrame {
        stamp: stamp(),
        viewport: 10,
        origin: LogicalPoint::ZERO,
        size: bounds().size(),
        scale: 1.,
        blocked: false,
        needs_slot_resample: false,
    }
}

fn gap_update(core: &Dockspace) -> DragUpdate {
    let n = core.item_location(item(1)).unwrap().node;
    let header = solve(core).tabs(n).unwrap().header_bounds.unwrap();
    let mut update = DragUpdate::local(
        MAIN_SURFACE,
        header.center(),
        bounds(),
        LayoutDirection::Ltr,
        Duration::ZERO,
    );
    update.tab_slot = Some(TabDropSlot {
        surface: MAIN_SURFACE,
        tabs_node: n,
        index: 1,
        hovered_tab: Some(key(2)),
    });
    update
}

#[test]
fn deferred_gap_survives_unrelated_edits_but_rejects_remote_reorder() {
    let mut core = model();
    let update = gap_update(&core);
    let preview = core
        .resolve_external_drop(&update, &DefaultMetrics)
        .unwrap();
    let guard = PendingDropGuard::external(&core, frame(), &update, &preview).unwrap();
    core.select_tab(core.item_location(item(6)).unwrap().node, key(7))
        .unwrap();
    assert_eq!(
        guard.verify_external(&core, &frame(), &update, &DefaultMetrics),
        preview.target
    );
    for changed in [
        DropFrame {
            scale: 2.,
            ..frame()
        },
        DropFrame {
            origin: point(0., 1.),
            ..frame()
        },
        DropFrame {
            needs_slot_resample: true,
            ..frame()
        },
        DropFrame {
            viewport: 11,
            ..frame()
        },
    ] {
        assert!(
            guard
                .verify_external(&core, &changed, &update, &DefaultMetrics)
                .is_none()
        );
    }
    let mut rtl = update.clone();
    rtl.direction = LayoutDirection::Rtl;
    assert!(
        guard
            .verify_external(&core, &frame(), &rtl, &DefaultMetrics)
            .is_none()
    );
    core.reorder_tab(update.tab_slot.unwrap().tabs_node, key(5), 3)
        .unwrap();
    assert!(
        guard
            .verify_external(&core, &frame(), &update, &DefaultMetrics)
            .is_none()
    );
}

#[test]
fn cross_viewport_modal_and_restarted_drag_are_rejected() {
    let mut core = model();
    let source = DragSource::Tab {
        tabs: core.item_location(item(6)).unwrap().node,
        key: key(6),
    };
    let origin = DragOrigin {
        instance: SurfaceInstance(CHILD, 2),
        viewport: 20,
    };
    let update = gap_update(&core);
    core.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
    let target = core
        .update_drag(&update, &DefaultMetrics)
        .unwrap()
        .target
        .unwrap();
    let overlay = solve(&core).overlay.unwrap();
    let guard =
        PendingDropGuard::internal(&core, origin, frame(), &update, target, &overlay).unwrap();
    assert!(guard.verify_internal(&mut core, &origin, &frame(), &update, &DefaultMetrics));
    assert!(!guard.verify_internal(
        &mut core,
        &origin,
        &DropFrame {
            blocked: true,
            ..frame()
        },
        &update,
        &DefaultMetrics
    ));
    core.cancel_drag();
    core.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
    core.update_drag(&update, &DefaultMetrics).unwrap();
    assert!(!guard.verify_internal(&mut core, &origin, &frame(), &update, &DefaultMetrics));
    assert!(core.is_dragging());
}

#[test]
fn stationary_dwell_and_stamped_timers_without_animation() {
    let mut core = model();
    let update = gap_update(&core);
    core.update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    let deadline = core.next_timer_deadline().unwrap();
    let demand = FrameDemand {
        next_deadline: Some(deadline),
        ..FrameDemand::default()
    }
    .merge(FrameDemand {
        next_deadline: Some(Duration::MAX),
        resample_pointer: true,
        animate: false,
    });
    assert!(demand.resample_pointer && !demand.animate);
    let timer = demand.timer(stamp()).unwrap();
    let mut stale = stamp();
    stale.session.advance();
    assert!(!timer.due(stale, demand, deadline));
    assert!(timer.due(stamp(), demand, deadline));
    assert!(core.poll_timers(deadline));
    assert_eq!(
        core.selected_tab(update.tab_slot.unwrap().tabs_node),
        Some(key(2))
    );
}

#[test]
fn custom_queue_is_rebuilt_from_delivered_mounts_only() {
    let mut core = model();
    core.emit_open_pop_out_effects();
    let mut queue = core.drain_effects();
    assert!(matches!(
        queue.as_slice(),
        [DockEffect::OpenSurface { surface: CHILD, .. }]
    ));
    let mut host = SessionState::new(&core);
    let mut close = coordinator();
    core.reset_layout(DockLayout::single(DockNode::tabs([item(1)])))
        .unwrap();
    let empty = host
        .install::<DeliveredWindow<'_, u32>>(&mut core, &mut close, [])
        .unwrap();
    empty.rebuild_effects(&mut core, &mut queue);
    assert_eq!(queue, []);
    core.reset_layout(layout()).unwrap();
    let current = host
        .install::<DeliveredWindow<'_, u32>>(&mut core, &mut close, [])
        .unwrap();
    current.rebuild_effects(&mut core, &mut queue);
    assert!(matches!(
        queue.as_slice(),
        [DockEffect::OpenSurface { surface: CHILD, .. }]
    ));
    let delivered = ExistingWindowSlot {
        instance: SurfaceInstance(CHILD, 9),
        state: WindowSlotState::Ready,
        kind: SurfaceKind::PopOut,
        handle: DeliveredWindow {
            mount: (77, 1234),
            title: None,
            title_item: Some(item(6)),
            placement: None,
        },
    };
    let mut changed = layout();
    changed.surfaces[1].viewport_placement = Some(ViewportPlacement::physical(
        PhysicalRect::new(0., 0., 500., 400.).unwrap(),
    ));
    core.reset_layout(changed).unwrap();
    core.select_tab(core.item_location(item(6)).unwrap().node, key(7))
        .unwrap();
    let plan = host.install(&mut core, &mut close, [delivered]).unwrap();
    assert_eq!(plan.rebind[0].handle.mount, (77, 1234));
    plan.rebuild_effects(&mut core, &mut queue);
    assert!(matches!(
        queue[0],
        DockEffect::UpdateSurfaceTitle { surface: CHILD, .. }
    ));
    assert!(matches!(
        queue[1],
        DockEffect::UpdateSurfacePlacement { surface: CHILD, .. }
    ));
    assert!(
        queue
            .iter()
            .any(|e| matches!(e,DockEffect::FocusItem{item:i,..} if *i==item(7)))
    );
}

#[test]
fn redirect_only_to_ready_slots_and_veto_when_unmounted() {
    let mut core = confirm();
    let mut close = coordinator();
    let scope = CloseScope::Item(item(6));
    close
        .request(&mut core, scope, CloseAuthority::Interactive, true)
        .unwrap();
    let token = close.pending(&core, scope).unwrap().pending_items[0].token;
    core.dock_back_to_primary(CHILD).unwrap();
    let main = ExistingWindowSlot {
        instance: stamp().instance,
        kind: SurfaceKind::Main,
        ..slot(WindowSlotState::Ready)
    };
    let retired = Some(SurfaceInstance(CHILD, 2));
    assert_eq!(
        close.route_or_veto(&mut core, token, retired, &[main]),
        Some(main.instance)
    );
    assert_eq!(
        close.route_or_veto(
            &mut core,
            token,
            retired,
            &[ExistingWindowSlot {
                state: WindowSlotState::Closing,
                ..main
            }]
        ),
        None
    );
    assert!(!core.has_pending_closes());
}

#[test]
fn area_release_rejects_changed_owner_preview_and_session() {
    let core = model();
    let update = DragUpdate::local(
        MAIN_SURFACE,
        solve(&core).main.unwrap().tabs[0].content_bounds.center(),
        bounds(),
        LayoutDirection::Ltr,
        Duration::ZERO,
    );
    let preview = core
        .resolve_external_drop(&update, &DefaultMetrics)
        .unwrap();
    assert!(preview.overlay.drop_preview.is_some());
    let verify = |p: &ExternalDragPreview, f: DropFrame<u32>| {
        PendingDropGuard::external(&core, frame(), &update, p)
            .unwrap()
            .verify_external(&core, &f, &update, &DefaultMetrics)
    };
    assert_eq!(verify(&preview, frame()), preview.target);
    let mut stale = preview.clone();
    stale.overlay.drop_preview = None;
    assert!(verify(&stale, frame()).is_none());
    stale = preview.clone();
    stale.overlay.target_owner = None;
    assert!(verify(&stale, frame()).is_none());
    let mut replacement = frame();
    replacement.stamp.session.advance();
    assert!(verify(&preview, replacement).is_none());
}

#[test]
fn occluded_focus_does_not_redirect_a_close() {
    let mut core = model();
    let n = core.item_location(item(1)).unwrap().node;
    core.add_floating_item(item(8), MAIN_SURFACE, bounds(), None)
        .unwrap();
    let frame = solve(&core);
    let nav = FocusNavigator {
        core: &core,
        layout: &frame,
    };
    assert!(!frame.is_tabs_focusable(n));
    assert_eq!(nav.resolve(Some(n), FocusCommand::CloseFocused), None);
}

#[test]
fn auto_collapsed_drawer_keeps_node_cache_and_open_intent() {
    let mut doc = layout();
    let edge = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([item(8)])),
        240.,
    )
    .with_limits(180., None)
    .with_auto_collapse_below_main_min(true);
    doc.surfaces[0].edge_docks.push(edge);
    let core = Dockspace::from_layout(doc, DockPolicy::default()).unwrap();
    let n = core.item_location(item(8)).unwrap().node;
    let narrow = core
        .solve(
            MAIN_SURFACE,
            LogicalRect::new(0., 0., 220., 300.).unwrap(),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(narrow.edge_docks[0].auto_collapsed);
    assert!(
        !DockAction::ToggleEdgeDock(MAIN_SURFACE, DockSide::Left).eligible(&core, Some(&narrow))
    );
    let mut nodes = BTreeMap::from([(n, 13)]);
    prune_node_map(&core, &mut nodes);
    assert_eq!(nodes.get(&n), Some(&13));
}

#[test]
fn replace_releases_outgoing_approvals_before_returning_controller() {
    let mut current = confirm();
    let mut candidate = model();
    let expected = candidate.instance_id();
    let mut close = coordinator();
    let mut state = SessionState::new(&current);
    close.primary(&mut current, context()).unwrap();
    assert_eq!(close.pending_plans(&current).len(), 2);
    state
        .replace::<()>(&mut current, &mut candidate, &mut close, [])
        .unwrap();
    assert_eq!(current.instance_id(), expected);
    assert!(!candidate.has_pending_closes());
    assert!(state.is_current(&current));
    assert_eq!(state.session().generation(), 1);
}
