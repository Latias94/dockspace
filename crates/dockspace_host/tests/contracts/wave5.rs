use super::{CHILD, bounds, confirm, coordinator, item, key, layout, model, point, slot};
use dockspace::*;
use dockspace_host::{close::*, drag::*, gesture::*, session::*, timing::*};
use std::time::Duration;

#[test]
fn hover_reveal_timer_delays_switches_and_resets_monotonically() {
    let mut timer = HoverRevealTimer::default();
    let t0 = Duration::from_secs(10);
    let first = timer.update(Some(1u32), t0);
    assert_eq!(first.revealed, None);
    assert_eq!(first.next_deadline, Some(t0 + DEFAULT_HOVER_REVEAL_DELAY));
    assert!(!first.changed);

    // Before deadline: still pending, not overdue.
    let mid = timer.update(Some(1u32), t0 + Duration::from_millis(80));
    assert_eq!(mid.revealed, None);
    assert!(
        !timer
            .into_frame_demand(t0 + Duration::from_millis(80))
            .animate
    );
    assert!(
        timer
            .into_frame_demand(t0 + DEFAULT_HOVER_REVEAL_DELAY)
            .animate
    );

    // At deadline: reveals cleanly and clears pending deadline.
    let due = timer.update(Some(1u32), t0 + DEFAULT_HOVER_REVEAL_DELAY);
    assert_eq!(due.revealed, Some(1u32));
    assert_eq!(due.next_deadline, None);
    assert!(due.changed);

    // Switching target restarts fresh delay.
    let switched = timer.update(Some(2u32), t0 + Duration::from_millis(200));
    assert_eq!(switched.revealed, None);
    assert!(switched.changed);
    assert_eq!(
        switched.next_deadline,
        Some(t0 + Duration::from_millis(200) + DEFAULT_HOVER_REVEAL_DELAY)
    );
    assert!(timer.reset());
    assert!(!timer.reset());

    // Zero delay reveals immediately.
    let mut instant = HoverRevealTimer::new(Duration::ZERO);
    let now = instant.update(Some(7u32), t0);
    assert_eq!(now.revealed, Some(7u32));
    assert_eq!(now.next_deadline, None);
    assert!(now.changed);
}

#[test]
fn drag_pill_and_external_slot_resolver_cover_modifiers_and_rejection() {
    let core = model();
    let tabs = core.item_location(item(1)).unwrap().node;
    let source = DragSource::Tab { tabs, key: key(1) };
    let docked_target = DragStatus {
        hover_state: DragHoverState::Target,
        target: Some(DragTarget::Node {
            surface: MAIN_SURFACE,
            node: tabs,
            zone: DropZone::Right,
        }),
        next_timer: None,
    };
    let pill = resolve_drag_pill(
        &core,
        &docked_target,
        source,
        DragModifiers::default(),
        DragPillOptions {
            docking_with_shift: false,
            supports_tear_off: true,
        },
    );
    assert_eq!(pill.item_count, 1);
    assert_eq!(pill.title, Some(TitleSource::Item(item(1))));
    assert_eq!(pill.hint, Some(DragHintKind::HoldShiftToFloat));
    assert!(!pill.rejected);

    let float_target = DragStatus {
        hover_state: DragHoverState::Target,
        target: Some(DragTarget::ContainedFloat {
            surface: MAIN_SURFACE,
            bounds: LogicalRect::new(20.0, 20.0, 200.0, 150.0).unwrap(),
        }),
        next_timer: None,
    };
    let shift_dock_pill = resolve_drag_pill(
        &core,
        &float_target,
        source,
        DragModifiers {
            suppress_docking: true,
            preserve_group_as_layout_tab: false,
        },
        DragPillOptions {
            docking_with_shift: true,
            supports_tear_off: true,
        },
    );
    assert_eq!(shift_dock_pill.hint, Some(DragHintKind::HoldShiftToDock));
    assert!(!shift_dock_pill.rejected);

    // Shift-to-dock mode while actively docking over a target advertises ReleaseShiftToFloat,
    // distinct from ReleaseToFloat when hovering a floating target.
    let release_shift_pill = resolve_drag_pill(
        &core,
        &docked_target,
        source,
        DragModifiers::default(),
        DragPillOptions {
            docking_with_shift: true,
            supports_tear_off: true,
        },
    );
    assert_eq!(
        release_shift_pill.hint,
        Some(DragHintKind::ReleaseShiftToFloat)
    );
    assert!(!release_shift_pill.rejected);

    let float_release_pill = resolve_drag_pill(
        &core,
        &float_target,
        source,
        DragModifiers::default(),
        DragPillOptions {
            docking_with_shift: false,
            supports_tear_off: true,
        },
    );
    assert_eq!(float_release_pill.hint, Some(DragHintKind::ReleaseToFloat));
    assert!(!float_release_pill.rejected);

    let rejected = resolve_drag_pill(
        &core,
        &DragStatus {
            hover_state: DragHoverState::PolicyRejected,
            target: None,
            next_timer: None,
        },
        source,
        DragModifiers::default(),
        DragPillOptions {
            docking_with_shift: false,
            supports_tear_off: true,
        },
    );
    assert!(rejected.rejected);
    assert_eq!(rejected.hint, Some(DragHintKind::DropRejected));

    let measured = TabDropSlot {
        surface: MAIN_SURFACE,
        tabs_node: tabs,
        index: 1,
        hovered_tab: Some(key(1)),
    };
    let fallback = TabDropSlot {
        surface: MAIN_SURFACE,
        tabs_node: tabs,
        index: 2,
        hovered_tab: None,
    };
    assert_eq!(
        resolve_external_tab_slot(Some(measured), Some(fallback), false),
        Some(measured)
    );
    assert_eq!(
        resolve_external_tab_slot(None, Some(fallback), false),
        Some(fallback)
    );
    assert_eq!(
        resolve_external_tab_slot(Some(measured), Some(fallback), true),
        None
    );
}

#[test]
fn gesture_coordinator_enforces_mutual_exclusion_and_resets() {
    let mut core = model();
    let mut gestures = GestureCoordinator::default();
    assert_eq!(gestures.phase(&core), GesturePhase::Idle);
    assert!(!gestures.has_active_gesture(&core));

    gestures.begin_external_drag(&mut core);
    assert_eq!(gestures.phase(&core), GesturePhase::ExternalDrag);
    assert!(gestures.has_active_gesture(&core));

    // Starting an internal drag automatically retires external ownership.
    let tabs = core.item_location(item(1)).unwrap().node;
    let source = DragSource::Tab { tabs, key: key(1) };
    core.begin_drag(source, point(10.0, 10.0), None).unwrap();
    assert_eq!(gestures.phase(&core), GesturePhase::InternalDrag(source));
    assert!(gestures.cancel_all(&mut core));
    assert_eq!(gestures.phase(&core), GesturePhase::Idle);
    assert!(!gestures.cancel_all(&mut core));

    // Resetting the layout retires stale external ownership.
    gestures.begin_external_drag(&mut core);
    core.reset_layout(layout()).unwrap();
    assert_eq!(gestures.phase(&core), GesturePhase::Idle);
}

#[test]
fn workspace_transition_is_atomic_on_error_and_reconciles_delivered_windows() {
    let mut core = confirm();
    let mut session = SessionState::new(&core);
    let mut close = coordinator();
    let PrimaryCommand::CancelAndWake(plans) = close
        .primary(
            &mut core,
            CloseContext {
                allowed: true,
                synchronous: true,
                children: vec![1u32],
            },
        )
        .unwrap()
    else {
        panic!("expected pending batch");
    };
    let old_token = plans[0].pending_items[0].token;
    let existing = [slot(WindowSlotState::Ready)];

    // Error keeps pending approvals and session unchanged.
    let err =
        session.run_workspace_transition(&mut core, &mut close, &existing, Some(&[CHILD]), |_| {
            Err::<(), &'static str>("boom")
        });
    assert_eq!(err.unwrap_err(), "boom");
    assert_eq!(session.session().generation(), 0);
    assert!(core.is_close_token_valid(old_token));

    // Success with delivered_pop_outs excluding CHILD does not retire undelivered CHILD.
    let next_layout = DockLayout::single(DockNode::tabs([item(1)]));
    let ((), plan) = session
        .run_workspace_transition(&mut core, &mut close, &existing, Some(&[]), |ds| {
            ds.reset_layout(next_layout)
        })
        .unwrap();
    assert_eq!(session.session().generation(), 1);
    assert!(!core.has_pending_closes());
    assert_eq!(plan.retire.len(), 0);
    assert_eq!(plan.open.len(), 0);
    let _ = bounds();
}
