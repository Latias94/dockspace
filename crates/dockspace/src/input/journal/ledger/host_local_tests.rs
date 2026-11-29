use super::*;
use crate::ids::WorkspaceEpoch;
use crate::platform::viewport::{WindowIncarnation, WindowToken};
use crate::presentation::observation::PresentationLedger;

fn setup() -> (PointerJournalLedger, PresentationLedger, PointerInputLease) {
    let domain = EngineAuthorityDomainId::new_for_test(1);
    let mut presentation = PresentationLedger::new(domain);
    let host = presentation.create_host().expect("host lease");
    let mut ledger = PointerJournalLedger::new(domain);
    let lease = ledger
        .create_provider(
            PointerProviderScope::HostLocal(host),
            PointerEdgeSequence::new(0),
        )
        .expect("host-local provider");
    (ledger, presentation, lease)
}

fn local_edge(kind: PointerEdgeKind) -> PointerEdge {
    PointerEdge::new(
        PointerEdgeSequence::new(1),
        PointerId::new(1),
        kind,
        PointerEdgeLocation::HostLocal {
            manipulation: Authority::Unknown(AuthorityUnavailableReason::NotReported),
            hover: Authority::Unknown(AuthorityUnavailableReason::NotReported),
        },
        Authority::Known(PointerCaptureOwner::ProviderEndpoint),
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

fn native_binding(lease: PointerInputLease) -> ViewportBinding {
    ViewportBinding::new(
        lease.authority_domain(),
        WorkspaceEpoch::new(1),
        SurfaceId::new(1),
        WindowToken::new(1),
        WindowIncarnation::new(1),
    )
}

#[test]
fn foreign_host_enrollment_preserves_the_ledger() {
    let (mut ledger, _, _) = setup();
    let mut foreign = PresentationLedger::new(EngineAuthorityDomainId::new_for_test(2));
    let host = foreign.create_host().expect("foreign host");
    let mut empty = PointerJournalLedger::new(ledger.authority_domain);
    let before = empty.clone();
    assert!(matches!(
        empty.create_provider(
            PointerProviderScope::HostLocal(host),
            PointerEdgeSequence::new(0)
        ),
        Err(PointerJournalLedgerError::ForeignHostLocalHost { .. })
    ));
    assert_eq!(empty, before);
    // An active provider remains the first enrollment barrier.
    assert!(matches!(
        ledger.create_provider(
            PointerProviderScope::HostLocal(host),
            PointerEdgeSequence::new(0)
        ),
        Err(PointerJournalLedgerError::ProviderAlreadyActive { .. })
    ));
}

#[test]
fn host_local_journals_commit_with_implicit_delivery() {
    let (mut ledger, _, lease) = setup();
    let edge = local_edge(PointerEdgeKind::Moved);
    assert_eq!(edge.desktop_route(), None);
    assert_eq!(
        edge.delivery_owner(),
        Authority::Known(PointerEventDeliveryOwner::ProviderEndpoint)
    );
    let journal = journal(edge);
    let prepared = ledger
        .prepare_candidate(lease, journal.clone())
        .expect("local journal");
    ledger.commit_prepared(prepared).expect("local commit");
    assert!(matches!(
        ledger.prepare_candidate(lease, journal),
        Err(PointerJournalLedgerError::JournalReplay { .. })
    ));
}

#[test]
fn host_local_rejects_native_capture_or_delivery() {
    let (ledger, _, lease) = setup();
    let before = ledger.clone();
    let mut edge = local_edge(PointerEdgeKind::Moved);
    edge.capture_owner = Authority::Known(PointerCaptureOwner::Native(
        (native_binding(lease)).window(),
    ));
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(edge)),
        Err(PointerJournalLedgerError::CaptureScopeMismatch { .. })
    ));
    let mut edge = local_edge(PointerEdgeKind::Moved);
    edge.delivery_owner = Authority::Known(PointerEventDeliveryOwner::Native(
        (native_binding(lease)).window(),
    ));
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(edge)),
        Err(PointerJournalLedgerError::DeliveryScopeMismatch { .. })
    ));
    assert_eq!(ledger, before);
}

#[test]
fn host_local_checkpoint_rejects_native_capture() {
    let (ledger, _, lease) = setup();
    let checkpoint = PointerAuthorityCheckpoint::known(
        PointerEdgeSequence::new(0),
        vec![
            PointerStateObservation::new(
                PointerId::new(1),
                Vec::new(),
                Authority::Known(PointerCaptureOwner::Native(
                    (native_binding(lease)).window(),
                )),
            )
            .expect("pointer state"),
        ],
    )
    .expect("checkpoint");
    let journal = journal(local_edge(PointerEdgeKind::Moved))
        .with_authority_checkpoint(checkpoint)
        .expect("checkpoint boundary");
    assert!(matches!(
        ledger.prepare_candidate(lease, journal),
        Err(PointerJournalLedgerError::CaptureScopeMismatch { .. })
    ));
}

#[test]
fn host_local_scroll_accepts_only_same_host_headless_endpoints() {
    let (ledger, mut presentation, lease) = setup();
    let host = lease.scope().host_local().expect("host-local lease");
    let other_host = presentation.create_host().expect("other host");
    for (delivery_host, surface, binding, accepted) in [
        (host, SurfaceId::new(1), None, true),
        (host, SurfaceId::new(2), None, true),
        (other_host, SurfaceId::new(1), None, false),
        (host, SurfaceId::new(1), Some(native_binding(lease)), false),
    ] {
        let delivery = ScrollDeliveryEndpoint::new(
            delivery_host,
            surface,
            binding,
            CoordinateGeneration::new(1),
        )
        .expect("delivery endpoint");
        let scroll = ScrollEdge::new(
            ScrollDeviceId::new(1),
            None,
            ScrollEdgePhase::Discrete,
            Some(ValidatedScrollDelta::LogicalPoints(
                FiniteScrollVector::new(0.0, 1.0).expect("finite delta"),
            )),
            ScrollMomentum::Unknown,
            ScrollModifiers::default(),
            Authority::Known(delivery),
        )
        .expect("scroll sample");
        let result = ledger.prepare_candidate(
            lease,
            journal(local_edge(PointerEdgeKind::Scrolled(scroll))),
        );
        if accepted {
            assert!(result.is_ok());
        } else {
            assert!(matches!(
                result,
                Err(PointerJournalLedgerError::ScrollDeliveryScopeMismatch { .. })
            ));
        }
    }
}

#[test]
fn host_local_producer_drain_compacts_and_abandonment_retires() {
    let (mut ledger, _, lease) = setup();
    let provider = HostLocalPointerProvider::new(lease, PointerEdgeSequence::new(0));
    ledger.bind_host_local_producer(lease, provider.monitor());
    let receipt = provider.drain().expect("producer drains");
    assert_eq!(ledger.abandoned_host_local_provider(), None);
    assert_eq!(
        ledger
            .retire_quiesced_host_local(&receipt)
            .expect("host-local retirement"),
        HostLocalPointerQuiescenceDisposition::RetiredActive,
    );
    assert!(matches!(
        ledger.prepare_candidate(lease, journal(local_edge(PointerEdgeKind::Moved))),
        Err(PointerJournalLedgerError::CompactedLease { .. })
    ));
    let lease = ledger
        .create_provider(lease.scope(), PointerEdgeSequence::new(0))
        .expect("successor");
    let provider = HostLocalPointerProvider::new(lease, PointerEdgeSequence::new(0));
    ledger.bind_host_local_producer(lease, provider.monitor());
    drop(provider);
    assert_eq!(ledger.abandoned_host_local_provider(), Some(lease));
    ledger
        .retire_abandoned_active_host_local(lease)
        .expect("abandoned host-local retirement");
    assert_eq!(ledger.active_lease(), None);
}
