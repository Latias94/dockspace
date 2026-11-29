use super::*;
use crate::ids::WorkspaceEpoch;
use crate::platform::viewport::{WindowIncarnation, WindowToken};
use crate::presentation::observation::PresentationLedger;

fn setup() -> (PointerJournalLedger, PresentationLedger, PointerInputLease) {
    let domain = EngineAuthorityDomainId::new_for_test(1);
    let mut presentations = PresentationLedger::new(domain);
    let host = presentations.create_host().expect("joined host");
    let mut ledger = PointerJournalLedger::new(domain);
    let lease = ledger
        .create_provider(
            PointerProviderScope::NativeJoined(host),
            PointerEdgeSequence::new(0),
        )
        .expect("native joined provider");
    (ledger, presentations, lease)
}

fn binding(domain: EngineAuthorityDomainId, token: u64) -> ViewportBinding {
    ViewportBinding::new(
        domain,
        WorkspaceEpoch::new(1),
        SurfaceId::new(token),
        WindowToken::new(token),
        WindowIncarnation::new(1),
    )
}

fn local_location(binding: ViewportBinding) -> PointerEdgeLocation {
    PointerEdgeLocation::NativeLocal {
        route: Authority::Known(NativeLocalPointerRoute::new(
            (binding).window(),
            CoordinateGeneration::new(7),
            PhysicalPoint::new(40.0, 20.0).expect("physical point"),
        )),
    }
}

fn handoff_location(
    local_binding: ViewportBinding,
    hovered_binding: ViewportBinding,
) -> PointerEdgeLocation {
    let PointerEdgeLocation::NativeLocal {
        route: Authority::Known(local),
    } = local_location(local_binding)
    else {
        unreachable!("the fixture always supplies exact client coordinates");
    };
    PointerEdgeLocation::NativeLocalToDesktop {
        local,
        desktop: DesktopRouteFact::dock_from_desktop_position(
            hovered_binding,
            Authority::Known(PhysicalPoint::new(440.0, -280.0).expect("desktop point")),
        ),
    }
}

fn edge(binding: ViewportBinding, kind: PointerEdgeKind) -> PointerEdge {
    PointerEdge::new_with_delivery(
        PointerEdgeSequence::new(1),
        PointerId::new(1),
        kind,
        local_location(binding),
        Authority::Known(PointerEventDeliveryOwner::Native((binding).window())),
        Authority::Known(PointerCaptureOwner::None),
    )
}

fn journal(edge: PointerEdge) -> PointerEdgeJournal {
    PointerEdgeJournal::new(
        PointerEdgeSequence::new(0),
        PointerEdgeSequence::new(1),
        vec![edge],
    )
    .expect("complete journal")
}

fn commit_next_edge(
    ledger: &mut PointerJournalLedger,
    lease: PointerInputLease,
    mut edge: PointerEdge,
) -> PointerStreamId {
    let previous = ledger.retained_committed_through(lease).expect("watermark");
    edge.sequence = previous.checked_next().expect("test sequence");
    let journal = PointerEdgeJournal::new(previous, edge.sequence(), vec![edge])
        .expect("one complete next edge");
    let prepared = ledger
        .prepare_candidate(lease, journal)
        .expect("prepare edge");
    ledger
        .commit_prepared(prepared)
        .expect("commit edge")
        .accepted_edges()[0]
        .stream()
}

fn scroll(endpoint: ScrollDeliveryEndpoint) -> PointerEdgeKind {
    PointerEdgeKind::Scrolled(
        ScrollEdge::new(
            ScrollDeviceId::new(1),
            None,
            ScrollEdgePhase::Discrete,
            Some(ValidatedScrollDelta::LogicalPoints(
                FiniteScrollVector::new(0.0, 1.0).expect("finite delta"),
            )),
            ScrollMomentum::Unknown,
            ScrollModifiers::default(),
            Authority::Known(endpoint),
        )
        .expect("scroll sample"),
    )
}

#[test]
fn native_joined_keeps_native_scope_and_event_time_coordinates() {
    let (_, _, lease) = setup();
    let host = lease.scope().host();
    assert_eq!(lease.scope(), PointerProviderScope::NativeJoined(host));
    assert_eq!(lease.scope().host(), host);
    assert!(!lease.scope().is_local());
    assert_eq!(lease.scope().host_local(), None);
    let binding = binding(lease.authority_domain(), 1);
    let location = local_location(binding);
    assert_eq!(location.desktop_route(), None);
    let PointerEdgeLocation::NativeLocal {
        route: Authority::Known(route),
    } = location
    else {
        panic!("native client route");
    };
    assert_eq!(route.binding(), binding.window());
    assert_eq!(route.coordinate_generation(), CoordinateGeneration::new(7));
    assert_eq!(
        route.client_position(),
        PhysicalPoint::new(40.0, 20.0).unwrap()
    );
    let implicit = PointerEdge::new(
        PointerEdgeSequence::new(1),
        PointerId::new(1),
        PointerEdgeKind::Moved,
        location,
        Authority::Known(PointerCaptureOwner::None),
    );
    assert_eq!(
        implicit.delivery_owner(),
        Authority::Unknown(AuthorityUnavailableReason::NotReported)
    );
}

#[test]
fn native_joined_foreign_host_enrollment_is_atomic() {
    let domain = EngineAuthorityDomainId::new_for_test(1);
    let mut ledger = PointerJournalLedger::new(domain);
    let mut foreign = PresentationLedger::new(EngineAuthorityDomainId::new_for_test(2));
    let host = foreign.create_host().expect("foreign host");
    let before = ledger.clone();
    assert!(matches!(
        ledger.create_provider(
            PointerProviderScope::NativeJoined(host),
            PointerEdgeSequence::new(0)
        ),
        Err(PointerJournalLedgerError::ForeignNativeJoinedHost { .. })
    ));
    assert_eq!(ledger, before);
}

#[test]
fn native_joined_mixed_lanes_and_unlocated_release_keep_the_stream() {
    let (mut ledger, _, lease) = setup();
    let binding = binding(lease.authority_domain(), 1);
    let press = edge(
        binding,
        PointerEdgeKind::ButtonPressed(PointerButton::Primary),
    );
    let mut moved = edge(binding, PointerEdgeKind::Moved);
    moved.sequence = PointerEdgeSequence::new(2);
    moved.location = PointerEdgeLocation::Desktop {
        route: DesktopRouteFact::unknown(
            Authority::Unknown(AuthorityUnavailableReason::NotReported),
            AuthorityUnavailableReason::NotReported,
        ),
    };
    let mut release = edge(
        binding,
        PointerEdgeKind::ButtonReleased(PointerButton::Primary),
    );
    release.sequence = PointerEdgeSequence::new(3);
    release.location = PointerEdgeLocation::NativeLocal {
        route: Authority::Unknown(AuthorityUnavailableReason::NotReported),
    };
    let journal = PointerEdgeJournal::new(
        PointerEdgeSequence::new(0),
        PointerEdgeSequence::new(3),
        vec![press, moved, release],
    )
    .expect("complete mixed-lane journal");
    let prepared = ledger
        .prepare_candidate(lease, journal)
        .expect("native lanes");
    let commit = ledger
        .commit_prepared(prepared)
        .expect("commit native lanes");
    let accepted = commit.accepted_edges();
    assert_eq!(accepted.len(), 3);
    assert!(
        accepted
            .iter()
            .all(|edge| edge.stream() == accepted[0].stream())
    );
    assert_eq!(
        ledger.retained_committed_through(lease).expect("watermark"),
        PointerEdgeSequence::new(3)
    );
}

#[test]
fn native_handoff_facts_keep_identity_without_authorizing_desktop() {
    let (mut ledger, _, lease) = setup();
    let native = binding(lease.authority_domain(), 1);
    let mut moved = edge(native, PointerEdgeKind::Moved).with_metadata(PointerEventMetadata::new(
        PointerDeviceKind::Mouse,
        Duration::from_millis(12),
    ));
    moved.location = handoff_location(native, binding(lease.authority_domain(), 2));
    assert_eq!(moved.desktop_route(), None);
    let PointerEdgeLocation::NativeLocalToDesktop { desktop, .. } = moved.location() else {
        panic!("explicit handoff facts");
    };
    let desktop_view = moved.with_location(PointerEdgeLocation::Desktop { route: desktop });
    let mut expected = moved.clone();
    expected.location = PointerEdgeLocation::Desktop { route: desktop };
    assert_eq!(desktop_view, expected);
    assert_eq!(moved.desktop_route(), None);
    assert_eq!(desktop_view.desktop_route(), Some(desktop));

    let implicit = PointerEdge::new(
        moved.sequence(),
        moved.pointer(),
        moved.kind(),
        moved.location(),
        moved.capture_owner(),
    );
    assert_eq!(
        implicit.delivery_owner(),
        Authority::Unknown(AuthorityUnavailableReason::NotReported)
    );
    let stream = commit_next_edge(&mut ledger, lease, moved);
    assert!(!ledger.native_primary_press_continuity(stream, (native).window()));
    let press = edge(
        native,
        PointerEdgeKind::ButtonPressed(PointerButton::Primary),
    );
    assert_eq!(commit_next_edge(&mut ledger, lease, press), stream);
    let mut release = edge(
        native,
        PointerEdgeKind::ButtonReleased(PointerButton::Primary),
    );
    release.location = PointerEdgeLocation::NativeLocal {
        route: Authority::Unknown(AuthorityUnavailableReason::NotReported),
    };
    assert_eq!(commit_next_edge(&mut ledger, lease, release), stream);
    assert_eq!(
        ledger.retained_committed_through(lease).expect("watermark"),
        PointerEdgeSequence::new(3)
    );
}

#[test]
fn host_local_provider_rejects_native_handoff_lane() {
    let (_, mut presentations, lease) = setup();
    let host = presentations.create_host().expect("another host");
    let native = binding(lease.authority_domain(), 1);
    let mut ledger = PointerJournalLedger::new(lease.authority_domain());
    let provider = ledger
        .create_provider(
            PointerProviderScope::HostLocal(host),
            PointerEdgeSequence::new(0),
        )
        .expect("host-local provider");
    let mut moved = edge(native, PointerEdgeKind::Moved);
    moved.location = handoff_location(native, native);
    let before = ledger.clone();
    assert!(matches!(
        ledger.prepare_candidate(provider, journal(moved)),
        Err(PointerJournalLedgerError::LocationScopeMismatch {
            submitted: PointerEdgeLocationLane::NativeLocalToDesktop,
            ..
        })
    ));
    assert_eq!(ledger, before);
}

#[test]
fn native_handoff_facts_retain_native_scope_and_checkpoint_guards() {
    let (ledger, _, lease) = setup();
    let native = binding(lease.authority_domain(), 1);
    let foreign = binding(EngineAuthorityDomainId::new_for_test(2), 1);
    let mut moved = edge(native, PointerEdgeKind::Moved);
    moved.location = handoff_location(foreign, native);
    let before = ledger.clone();
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(moved)),
        Err(PointerJournalLedgerError::ForeignNativeLocalRouteBinding { .. })
    ));
    let mut moved = edge(native, PointerEdgeKind::Moved);
    moved.location = handoff_location(native, foreign);
    assert_eq!(moved.desktop_route(), None);
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(moved)),
        Err(PointerJournalLedgerError::ForeignDesktopRouteBinding { .. })
    ));
    for owner in [
        PointerCaptureOwner::ProviderEndpoint,
        PointerCaptureOwner::Native((foreign).window()),
    ] {
        let mut moved = edge(native, PointerEdgeKind::Moved);
        moved.location = handoff_location(native, native);
        moved.capture_owner = Authority::Known(owner);
        assert!(matches!(
            ledger.prepare_candidate(lease, journal(moved)),
            Err(PointerJournalLedgerError::CaptureScopeMismatch { .. }
                | PointerJournalLedgerError::ForeignCaptureBinding { .. })
        ));
        let mut moved = edge(native, PointerEdgeKind::Moved);
        moved.location = handoff_location(native, native);
        let checkpoint = PointerAuthorityCheckpoint::known(
            PointerEdgeSequence::new(0),
            vec![
                PointerStateObservation::new(
                    PointerId::new(1),
                    Vec::new(),
                    Authority::Known(owner),
                )
                .unwrap(),
            ],
        )
        .unwrap();
        let journal = journal(moved)
            .with_authority_checkpoint(checkpoint)
            .unwrap();
        assert!(matches!(
            ledger.prepare_candidate(lease, journal),
            Err(PointerJournalLedgerError::CaptureScopeMismatch { .. }
                | PointerJournalLedgerError::ForeignCaptureBinding { .. })
        ));
    }
    for owner in [
        PointerEventDeliveryOwner::ProviderEndpoint,
        PointerEventDeliveryOwner::Native((foreign).window()),
    ] {
        let mut moved = edge(native, PointerEdgeKind::Moved);
        moved.location = handoff_location(native, native);
        moved.delivery_owner = Authority::Known(owner);
        assert!(matches!(
            ledger.prepare_candidate(lease, journal(moved)),
            Err(PointerJournalLedgerError::DeliveryScopeMismatch { .. }
                | PointerJournalLedgerError::ForeignDeliveryBinding { .. })
        ));
    }
    assert_eq!(ledger, before);
}

#[test]
fn native_primary_press_continuity_is_exact_and_read_only() {
    let (mut ledger, _, lease) = setup();
    let native = binding(lease.authority_domain(), 1);
    let mut press = edge(
        native,
        PointerEdgeKind::ButtonPressed(PointerButton::Primary),
    );
    press.capture_owner = Authority::Known(PointerCaptureOwner::Native((native).window()));
    let stream = commit_next_edge(&mut ledger, lease, press);
    let mut other_pointer = edge(native, PointerEdgeKind::Moved);
    other_pointer.pointer = PointerId::new(2);
    other_pointer.capture_owner = Authority::Known(PointerCaptureOwner::Native((native).window()));
    let other_stream = commit_next_edge(&mut ledger, lease, other_pointer);
    let mut secondary = edge(
        native,
        PointerEdgeKind::ButtonPressed(PointerButton::Secondary),
    );
    secondary.pointer = PointerId::new(3);
    secondary.capture_owner = Authority::Known(PointerCaptureOwner::Native((native).window()));
    let secondary_stream = commit_next_edge(&mut ledger, lease, secondary);
    let before = ledger.clone();
    assert!(ledger.native_primary_press_continuity(stream, (native).window()));
    assert_eq!(ledger.button_authority(), AnyButtonDownAuthority::KnownDown);
    assert!(!ledger.native_primary_press_continuity(other_stream, (native).window()));
    assert!(!ledger.native_primary_press_continuity(secondary_stream, (native).window()));
    assert!(
        !ledger.native_primary_press_continuity(
            stream,
            (binding(lease.authority_domain(), 2)).window()
        )
    );
    assert!(!ledger.native_primary_press_continuity(
        PointerStreamId::new(lease, stream.pointer(), stream.incarnation() + 1),
        (native).window()
    ));
    assert!(!ledger.native_primary_press_continuity(
        PointerStreamId::new(lease, PointerId::new(4), stream.incarnation()),
        (native).window()
    ));
    let foreign_lease = PointerInputLease::new(
        EngineAuthorityDomainId::new_for_test(2),
        lease.incarnation(),
        lease.scope(),
    );
    assert!(!ledger.native_primary_press_continuity(
        PointerStreamId::new(foreign_lease, stream.pointer(), stream.incarnation()),
        (native).window()
    ));
    assert_eq!(ledger, before);
}

#[test]
fn native_primary_press_continuity_requires_current_observed_capture() {
    for capture in [
        Authority::Unknown(AuthorityUnavailableReason::NotReported),
        Authority::Known(PointerCaptureOwner::None),
        Authority::Known(PointerCaptureOwner::Foreign),
    ] {
        let (mut ledger, _, lease) = setup();
        let native = binding(lease.authority_domain(), 1);
        let mut press = edge(
            native,
            PointerEdgeKind::ButtonPressed(PointerButton::Primary),
        );
        press.capture_owner = Authority::Known(PointerCaptureOwner::Native((native).window()));
        let stream = commit_next_edge(&mut ledger, lease, press);
        assert!(ledger.native_primary_press_continuity(stream, (native).window()));
        let mut changed = edge(native, PointerEdgeKind::CaptureChanged);
        changed.capture_owner = capture;
        assert_eq!(commit_next_edge(&mut ledger, lease, changed), stream);
        if matches!(capture, Authority::Unknown(_)) {
            assert_eq!(
                ledger.authority.captures[&stream.pointer()].retained_native_binding,
                Some(native.window())
            );
        }
        let before = ledger.clone();
        assert!(!ledger.native_primary_press_continuity(stream, (native).window()));
        assert_eq!(ledger, before);
        let mut changed = edge(native, PointerEdgeKind::CaptureChanged);
        changed.capture_owner = Authority::Known(PointerCaptureOwner::Native(
            (binding(lease.authority_domain(), 2)).window(),
        ));
        commit_next_edge(&mut ledger, lease, changed);
        assert!(!ledger.native_primary_press_continuity(stream, (native).window()));
        let mut changed = edge(native, PointerEdgeKind::CaptureChanged);
        changed.capture_owner = Authority::Known(PointerCaptureOwner::Native((native).window()));
        commit_next_edge(&mut ledger, lease, changed);
        assert!(ledger.native_primary_press_continuity(stream, (native).window()));
        let mut release = edge(
            native,
            PointerEdgeKind::ButtonReleased(PointerButton::Primary),
        );
        release.capture_owner = Authority::Known(PointerCaptureOwner::Native((native).window()));
        commit_next_edge(&mut ledger, lease, release);
        assert!(!ledger.native_primary_press_continuity(stream, (native).window()));
    }
}

#[test]
fn native_primary_press_continuity_requires_primary_native_press_origin() {
    let (ledger, _, lease) = setup();
    let native = binding(lease.authority_domain(), 1);
    for delivery in [
        Authority::Unknown(AuthorityUnavailableReason::NotReported),
        Authority::Known(PointerEventDeliveryOwner::None),
        Authority::Known(PointerEventDeliveryOwner::Foreign),
        Authority::Known(PointerEventDeliveryOwner::Native(
            (binding(lease.authority_domain(), 2)).window(),
        )),
    ] {
        let mut ledger = ledger.clone();
        let mut press = edge(
            native,
            PointerEdgeKind::ButtonPressed(PointerButton::Primary),
        );
        press.delivery_owner = delivery;
        press.capture_owner = Authority::Known(PointerCaptureOwner::Native((native).window()));
        let stream = commit_next_edge(&mut ledger, lease, press);
        assert!(!ledger.native_primary_press_continuity(stream, (native).window()));
    }

    let mut ledger = ledger;
    let checkpoint = PointerAuthorityCheckpoint::known(
        PointerEdgeSequence::new(0),
        vec![
            PointerStateObservation::new(
                PointerId::new(1),
                vec![PointerButton::Primary],
                Authority::Known(PointerCaptureOwner::Native((native).window())),
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let mut moved = edge(native, PointerEdgeKind::Moved);
    moved.location = handoff_location(native, native);
    moved.capture_owner = Authority::Known(PointerCaptureOwner::Native((native).window()));
    let journal = journal(moved)
        .with_authority_checkpoint(checkpoint)
        .unwrap();
    let prepared = ledger.prepare_candidate(lease, journal).unwrap();
    let stream = ledger.commit_prepared(prepared).unwrap().accepted_edges()[0].stream();
    assert_eq!(ledger.button_authority(), AnyButtonDownAuthority::KnownDown);
    assert!(!ledger.native_primary_press_continuity(stream, (native).window()));
}

#[test]
fn native_primary_press_continuity_does_not_survive_stream_or_provider_retirement() {
    let (mut ledger, _, lease) = setup();
    let native = binding(lease.authority_domain(), 1);
    let mut press = edge(
        native,
        PointerEdgeKind::ButtonPressed(PointerButton::Primary),
    );
    press.capture_owner = Authority::Known(PointerCaptureOwner::Native((native).window()));
    let stream = commit_next_edge(&mut ledger, lease, press.clone());
    assert!(ledger.native_primary_press_continuity(stream, (native).window()));
    let cancelled = edge(
        native,
        PointerEdgeKind::StreamCancelled(PointerCancelReason::ExplicitPlatformCancellation),
    );
    assert_eq!(commit_next_edge(&mut ledger, lease, cancelled), stream);
    assert!(!ledger.native_primary_press_continuity(stream, (native).window()));
    let successor = commit_next_edge(&mut ledger, lease, press.clone());
    assert_ne!(successor, stream);
    assert!(ledger.native_primary_press_continuity(successor, (native).window()));
    assert!(!ledger.native_primary_press_continuity(stream, (native).window()));
    ledger.retire_provider(lease).unwrap();
    assert!(!ledger.native_primary_press_continuity(successor, (native).window()));
    let replacement = ledger
        .create_provider(lease.scope(), PointerEdgeSequence::new(0))
        .unwrap();
    let current = commit_next_edge(&mut ledger, replacement, press);
    assert!(ledger.native_primary_press_continuity(current, (native).window()));
    assert!(!ledger.native_primary_press_continuity(successor, (native).window()));
}

#[test]
fn native_local_and_host_local_lanes_require_their_matching_scope() {
    let (ledger, mut presentations, lease) = setup();
    let host = presentations.create_host().expect("another host");
    let binding = binding(lease.authority_domain(), 1);
    let mut local_ledger = PointerJournalLedger::new(lease.authority_domain());
    let local_lease = local_ledger
        .create_provider(
            PointerProviderScope::HostLocal(host),
            PointerEdgeSequence::new(0),
        )
        .expect("host-local provider");
    let before = local_ledger.clone();
    let moved = edge(binding, PointerEdgeKind::Moved);
    assert!(matches!(
        local_ledger.prepare_candidate(local_lease, journal(moved.clone())),
        Err(PointerJournalLedgerError::LocationScopeMismatch {
            submitted: PointerEdgeLocationLane::NativeLocal,
            ..
        })
    ));
    assert_eq!(local_ledger, before);

    let moved = moved.with_location(PointerEdgeLocation::HostLocal {
        manipulation: Authority::Unknown(AuthorityUnavailableReason::NotReported),
        hover: Authority::Unknown(AuthorityUnavailableReason::NotReported),
    });
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(moved)),
        Err(PointerJournalLedgerError::LocationScopeMismatch {
            submitted: PointerEdgeLocationLane::HostLocal,
            ..
        })
    ));
}

#[test]
fn native_joined_rejects_provider_endpoints_and_foreign_native_bindings() {
    let (ledger, _, lease) = setup();
    let native = binding(lease.authority_domain(), 1);
    let foreign = binding(EngineAuthorityDomainId::new_for_test(2), 1);
    let before = ledger.clone();
    let mut sample = edge(native, PointerEdgeKind::Moved);
    sample.delivery_owner = Authority::Known(PointerEventDeliveryOwner::ProviderEndpoint);
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(sample)),
        Err(PointerJournalLedgerError::DeliveryScopeMismatch { .. })
    ));
    let mut sample = edge(native, PointerEdgeKind::Moved);
    sample.capture_owner = Authority::Known(PointerCaptureOwner::ProviderEndpoint);
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(sample)),
        Err(PointerJournalLedgerError::CaptureScopeMismatch { .. })
    ));
    let mut sample = edge(native, PointerEdgeKind::Moved);
    sample.delivery_owner = Authority::Known(PointerEventDeliveryOwner::Native((foreign).window()));
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(sample)),
        Err(PointerJournalLedgerError::ForeignDeliveryBinding { .. })
    ));
    let mut sample = edge(native, PointerEdgeKind::Moved);
    sample.capture_owner = Authority::Known(PointerCaptureOwner::Native((foreign).window()));
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(sample)),
        Err(PointerJournalLedgerError::ForeignCaptureBinding { .. })
    ));
    let mut sample = edge(native, PointerEdgeKind::Moved);
    sample.location = local_location(foreign);
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(sample)),
        Err(PointerJournalLedgerError::ForeignNativeLocalRouteBinding { .. })
    ));
    for capture in [
        PointerCaptureOwner::ProviderEndpoint,
        PointerCaptureOwner::Native((foreign).window()),
    ] {
        let checkpoint = PointerAuthorityCheckpoint::known(
            PointerEdgeSequence::new(0),
            vec![
                PointerStateObservation::new(
                    PointerId::new(1),
                    Vec::new(),
                    Authority::Known(capture),
                )
                .expect("pointer state"),
            ],
        )
        .expect("checkpoint");
        let journal = journal(edge(native, PointerEdgeKind::Moved))
            .with_authority_checkpoint(checkpoint)
            .expect("checkpoint boundary");
        assert!(matches!(
            ledger.prepare_candidate(lease, journal),
            Err(PointerJournalLedgerError::CaptureScopeMismatch { .. }
                | PointerJournalLedgerError::ForeignCaptureBinding { .. })
        ));
    }
    assert_eq!(ledger, before);
}

#[test]
fn native_joined_scroll_requires_the_exact_host_and_native_delivery() {
    let (ledger, mut presentations, lease) = setup();
    let host = lease.scope().host();
    let other_host = presentations.create_host().expect("another host");
    let native = binding(lease.authority_domain(), 1);
    let other_native = binding(lease.authority_domain(), 2);
    let endpoint = ScrollDeliveryEndpoint::new(
        host,
        native.surface(),
        Some(native),
        CoordinateGeneration::new(7),
    )
    .expect("native endpoint");
    assert!(
        ledger
            .prepare_candidate(lease, journal(edge(native, scroll(endpoint))))
            .is_ok()
    );
    let endpoint = ScrollDeliveryEndpoint::new(
        other_host,
        native.surface(),
        Some(native),
        CoordinateGeneration::new(7),
    )
    .expect("other host endpoint");
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(edge(native, scroll(endpoint)))),
        Err(PointerJournalLedgerError::ScrollDeliveryScopeMismatch { .. })
    ));
    let endpoint =
        ScrollDeliveryEndpoint::new(host, native.surface(), None, CoordinateGeneration::new(7))
            .expect("headless endpoint");
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(edge(native, scroll(endpoint)))),
        Err(PointerJournalLedgerError::NativeScrollDeliveryBindingMissing { .. })
    ));
    let endpoint = ScrollDeliveryEndpoint::new(
        host,
        other_native.surface(),
        Some(other_native),
        CoordinateGeneration::new(7),
    )
    .expect("other native endpoint");
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(edge(native, scroll(endpoint)))),
        Err(PointerJournalLedgerError::ScrollDeliveryOwnerMismatch { .. })
    ));
    let mut foreign = PresentationLedger::new(EngineAuthorityDomainId::new_for_test(2));
    let foreign_host = foreign.create_host().expect("foreign host");
    let foreign_binding = binding(foreign_host.authority_domain(), 1);
    let endpoint = ScrollDeliveryEndpoint::new(
        foreign_host,
        foreign_binding.surface(),
        Some(foreign_binding),
        CoordinateGeneration::new(7),
    )
    .expect("foreign endpoint");
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(edge(native, scroll(endpoint)))),
        Err(PointerJournalLedgerError::ForeignScrollDeliveryHost { .. })
    ));
}

#[test]
fn native_local_button_and_capture_keep_their_real_binding_until_retirement() {
    for capture_only in [false, true] {
        let (mut ledger, _, lease) = setup();
        let native = binding(lease.authority_domain(), 1);
        let mut initial = if capture_only {
            let mut sample = edge(native, PointerEdgeKind::Moved);
            sample.capture_owner = Authority::Known(PointerCaptureOwner::Native((native).window()));
            sample
        } else {
            edge(
                native,
                PointerEdgeKind::ButtonPressed(PointerButton::Primary),
            )
        };
        // Capture must remain an independent retirement dependency even
        // when the event was delivered through another native endpoint.
        if capture_only {
            initial.delivery_owner = Authority::Known(PointerEventDeliveryOwner::Native(
                (binding(lease.authority_domain(), 2)).window(),
            ));
            initial.location = local_location(binding(lease.authority_domain(), 2));
        }
        let prepared = ledger
            .prepare_candidate(lease, journal(initial))
            .expect("native input");
        let commit = ledger
            .commit_prepared(prepared)
            .expect("commit native input");
        let stream = commit.accepted_edges()[0].stream();
        let mut moved = edge(binding(lease.authority_domain(), 2), PointerEdgeKind::Moved);
        moved.sequence = PointerEdgeSequence::new(2);
        moved.capture_owner = Authority::Unknown(AuthorityUnavailableReason::NotReported);
        moved.location = PointerEdgeLocation::NativeLocal {
            route: Authority::Unknown(AuthorityUnavailableReason::NotReported),
        };
        let journal = PointerEdgeJournal::new(
            PointerEdgeSequence::new(1),
            PointerEdgeSequence::new(2),
            vec![moved],
        )
        .expect("continuation journal");
        let prepared = ledger
            .prepare_candidate(lease, journal)
            .expect("continuation");
        ledger
            .commit_prepared(prepared)
            .expect("commit continuation");
        assert_eq!(
            ledger
                .retire_native_binding_input(lease, (native).window())
                .expect("binding retirement"),
            vec![stream]
        );
        assert_eq!(ledger.active_lease(), Some(lease));
        assert!(ledger.active_streams.is_empty());
        assert_eq!(
            ledger.retained_committed_through(lease).expect("watermark"),
            PointerEdgeSequence::new(2)
        );
    }
}
