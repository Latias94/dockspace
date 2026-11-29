use super::*;
use crate::ids::WorkspaceEpoch;
use crate::input::journal::PointerProviderScope;
use crate::platform::viewport::CoordinateGeneration;
use crate::policy::PolicyRevision;
use crate::presentation::config::PresentationConfigRevision;
use crate::presentation::manifest::{
    SurfaceMeasurementTicket, SurfaceRequirementRevision, SurfaceSceneRevision,
};
use crate::presentation::observation::{
    PresentationLedger, PresentationOutputSerial, PresentedSurfaceAuthority,
};
use crate::presentation::scene::SurfaceSceneStamp;

fn domain(value: u64) -> EngineAuthorityDomainId {
    EngineAuthorityDomainId::new_for_test(value)
}

fn lease(authority_domain: EngineAuthorityDomainId, incarnation: u64) -> PointerInputLease {
    let host = PresentationLedger::new(authority_domain)
        .create_host()
        .expect("test presentation host must mint");
    PointerInputLease::new(
        authority_domain,
        incarnation,
        PointerProviderScope::NativeJoined(host),
    )
}

fn output(
    authority_domain: EngineAuthorityDomainId,
    surface: SurfaceId,
    serial: u64,
) -> SurfacePresentationOutputTicket {
    let requirement = SurfaceMeasurementTicket::new(
        authority_domain,
        WorkspaceEpoch::new(1),
        PresentationConfigRevision::new(1),
        PolicyRevision::new(1),
        SurfaceRequirementRevision::new(1),
        surface,
    );
    SurfacePresentationOutputTicket::mint(
        authority_domain,
        PresentationOutputSerial::new_for_test(serial),
        SurfaceSceneStamp::new(requirement, SurfaceSceneRevision::new(1)),
    )
}

fn authority(ticket: SurfacePresentationOutputTicket, emission: u64) -> PresentedSurfaceAuthority {
    PresentedSurfaceAuthority::mint_observed_for_test_with_emission(
        ticket,
        CoordinateGeneration::new(1),
        emission,
    )
}

fn presented_output(
    ticket: SurfacePresentationOutputTicket,
    emission: u64,
) -> PointerReceiverPresentedOutput {
    PointerReceiverPresentedOutput {
        ticket,
        authority: authority(ticket, emission),
    }
}

#[test]
fn candidate_roster_freezes_only_referenced_presented_outputs() {
    let authority_domain = domain(7);
    let provider = lease(authority_domain, 1);
    let issuer = PointerReceiverAttemptIssuer::new(authority_domain);
    let outputs = (1..=1_024)
        .map(|identity| {
            let surface = SurfaceId::new(identity);
            let ticket = output(authority_domain, surface, identity);
            (surface, presented_output(ticket, 1))
        })
        .collect::<BTreeMap<_, _>>();
    let delivery_surface = SurfaceId::new(17);
    let hover_surface = SurfaceId::new(997);
    let missing_surface = SurfaceId::new(2_048);
    let missing_ticket = output(authority_domain, missing_surface, 2_048);
    let missing_authority = authority(missing_ticket, 1);

    let roster = PointerReceiverCandidateRoster::freeze_referenced_outputs(
        issuer.issue(provider).expect("attempt"),
        vec![
            PointerReceiverCandidateSpec::delivery(
                PointerEdgeSequence::new(1),
                Some(delivery_surface),
                None,
                PointerReceiverDeliveryRequest::Click,
            ),
            PointerReceiverCandidateSpec::hover_hit(
                PointerEdgeSequence::new(2),
                Some(hover_surface),
                None,
            ),
            PointerReceiverCandidateSpec::delivery(
                PointerEdgeSequence::new(3),
                Some(missing_surface),
                None,
                PointerReceiverDeliveryRequest::Click,
            ),
            PointerReceiverCandidateSpec::not_applicable(PointerEdgeSequence::new(4)),
        ],
        &outputs,
    )
    .expect("roster");

    assert_eq!(
        roster.presented_outputs.keys().copied().collect::<Vec<_>>(),
        vec![delivery_surface, hover_surface],
    );

    let known_missing =
        PresentedPointerReceiverObservation::new([PointerReceiverProbeReceipt::Delivery(
            PointerReceiverDelivery {
                output: Some(missing_ticket),
                authority: Some(missing_authority),
                click: PointerReceiverDeliveryDisposition::Blocked,
                drag: PointerReceiverDeliveryDisposition::Blocked,
                scroll: PointerReceiverDeliveryDisposition::Blocked,
            },
        )])
        .expect("missing output claim is structurally valid");
    let candidates = roster.candidates();
    let receipts = PointerReceiverReceiptBatch::new([
        candidates[0].receipt(PointerReceiverObservation::Unknown(
            PointerReceiverUnknownReason::NotReported,
        )),
        candidates[1].receipt(PointerReceiverObservation::Unknown(
            PointerReceiverUnknownReason::NotReported,
        )),
        candidates[2].receipt(PointerReceiverObservation::Presented(known_missing)),
        candidates[3].receipt(PointerReceiverObservation::NotApplicable),
    ])
    .expect("receipt batch remains exact");

    assert!(matches!(
        roster.validate(receipts),
        Err(
            PointerReceiverReceiptValidationError::PresentationAuthorityNotCurrent {
                candidate,
                submitted_output,
                current_output: None,
                current_authority: None,
                ..
            }
        ) if candidate == candidates[2].id() && submitted_output == missing_ticket
    ));
}

#[test]
fn known_delivery_must_match_its_event_time_surface() {
    let authority_domain = domain(7);
    let provider = lease(authority_domain, 1);
    let first_output = output(authority_domain, SurfaceId::new(1), 1);
    let second_output = output(authority_domain, SurfaceId::new(2), 2);
    let second_authority = authority(second_output, 1);
    let issuer = PointerReceiverAttemptIssuer::new(authority_domain);
    let point = LogicalPoint::new(10.0, 20.0).expect("finite test point");
    let roster = PointerReceiverCandidateRoster::freeze(
        issuer.issue(provider).expect("attempt"),
        vec![PointerReceiverCandidateSpec::delivery(
            PointerEdgeSequence::new(1),
            Some(SurfaceId::new(1)),
            Some(point),
            PointerReceiverDeliveryRequest::Click,
        )],
        vec![
            presented_output(first_output, 1),
            presented_output(second_output, 1),
        ],
    )
    .expect("roster");
    let candidate = &roster.candidates()[0];
    let observation =
        PresentedPointerReceiverObservation::new([PointerReceiverProbeReceipt::Delivery(
            PointerReceiverDelivery {
                output: Some(second_output),
                authority: Some(second_authority),
                click: PointerReceiverDeliveryDisposition::Blocked,
                drag: PointerReceiverDeliveryDisposition::Blocked,
                scroll: PointerReceiverDeliveryDisposition::Blocked,
            },
        )])
        .expect("one delivery answer");

    assert!(matches!(
        roster.validate(
            PointerReceiverReceiptBatch::new([
                candidate.receipt(PointerReceiverObservation::Presented(observation)),
            ])
            .expect("batch")
        ),
        Err(PointerReceiverReceiptValidationError::ProbeSurfaceMismatch {
            candidate: submitted,
            probe: PointerReceiverProbe::Delivery,
            expected,
            submitted: actual,
        }) if submitted == candidate.id()
            && expected == SurfaceId::new(1)
            && actual == SurfaceId::new(2)
    ));
}

#[test]
fn unknown_local_hover_point_accepts_only_a_per_probe_unknown() {
    let authority_domain = domain(7);
    let provider = lease(authority_domain, 1);
    let ticket = output(authority_domain, SurfaceId::new(1), 1);
    let issuer = PointerReceiverAttemptIssuer::new(authority_domain);
    let roster = PointerReceiverCandidateRoster::freeze(
        issuer.issue(provider).expect("attempt"),
        vec![PointerReceiverCandidateSpec::hover_hit(
            PointerEdgeSequence::new(1),
            Some(SurfaceId::new(1)),
            None,
        )],
        vec![presented_output(ticket, 1)],
    )
    .expect("roster");
    let candidate = &roster.candidates()[0];
    let unknown =
        PresentedPointerReceiverObservation::new([PointerReceiverProbeReceipt::HoverHit(
            PointerReceiverHoverHit::unknown(PointerReceiverUnknownReason::NotReported),
        )])
        .expect("per-probe unknown is one exact hover answer");
    roster
        .validate(
            PointerReceiverReceiptBatch::new([
                candidate.receipt(PointerReceiverObservation::Presented(unknown))
            ])
            .expect("batch"),
        )
        .expect("unknown point accepts a per-probe unknown result");

    let known = PresentedPointerReceiverObservation::new([PointerReceiverProbeReceipt::HoverHit(
        PointerReceiverHoverHit {
            output: Some(ticket),
            authority: Some(authority(ticket, 1)),
            point: Some(LogicalPoint::new(10.0, 20.0).expect("finite test point")),
            disposition: PointerReceiverHoverHitDisposition::EmptyLane,
        },
    )])
    .expect("known hover is structurally valid");
    assert!(matches!(
        roster.validate(
            PointerReceiverReceiptBatch::new([
                candidate.receipt(PointerReceiverObservation::Presented(known)),
            ])
            .expect("batch")
        ),
        Err(PointerReceiverReceiptValidationError::HoverHitPointUnavailable {
            candidate: submitted
        }) if submitted == candidate.id()
    ));
}

#[test]
fn known_blocked_or_no_receiver_delivery_must_bind_the_current_output() {
    let authority_domain = domain(7);
    let provider = lease(authority_domain, 1);
    let ticket = output(authority_domain, SurfaceId::new(1), 1);
    let current = authority(ticket, 2);
    let stale = authority(ticket, 1);
    let issuer = PointerReceiverAttemptIssuer::new(authority_domain);
    let route_point = LogicalPoint::new(12.0, 34.0).expect("finite route point");
    let roster = PointerReceiverCandidateRoster::freeze(
        issuer.issue(provider).expect("attempt"),
        vec![PointerReceiverCandidateSpec::delivery(
            PointerEdgeSequence::new(1),
            Some(SurfaceId::new(1)),
            Some(route_point),
            PointerReceiverDeliveryRequest::Click,
        )],
        vec![PointerReceiverPresentedOutput {
            ticket,
            authority: current,
        }],
    )
    .expect("roster");
    let candidate = &roster.candidates()[0];
    assert_eq!(candidate.route_point(), Some(route_point));
    let stale_blocked =
        PresentedPointerReceiverObservation::new([PointerReceiverProbeReceipt::Delivery(
            PointerReceiverDelivery {
                output: Some(ticket),
                authority: Some(stale),
                click: PointerReceiverDeliveryDisposition::Blocked,
                drag: PointerReceiverDeliveryDisposition::Blocked,
                scroll: PointerReceiverDeliveryDisposition::Blocked,
            },
        )])
        .expect("known blocker is structurally valid");
    assert!(matches!(
        roster.validate(
            PointerReceiverReceiptBatch::new([
                candidate.receipt(PointerReceiverObservation::Presented(stale_blocked)),
            ])
            .expect("batch")
        ),
        Err(PointerReceiverReceiptValidationError::PresentationAuthorityNotCurrent {
            probe: PointerReceiverProbe::Delivery,
            submitted_authority,
            ..
        }) if submitted_authority == stale
    ));

    let current_no_receiver =
        PresentedPointerReceiverObservation::new([PointerReceiverProbeReceipt::Delivery(
            PointerReceiverDelivery {
                output: Some(ticket),
                authority: Some(current),
                click: PointerReceiverDeliveryDisposition::EmptyLane,
                drag: PointerReceiverDeliveryDisposition::EmptyLane,
                scroll: PointerReceiverDeliveryDisposition::EmptyLane,
            },
        )])
        .expect("known no-receiver is structurally valid");
    roster
        .validate(
            PointerReceiverReceiptBatch::new([
                candidate.receipt(PointerReceiverObservation::Presented(current_no_receiver))
            ])
            .expect("batch"),
        )
        .expect("current no-receiver authority is accepted");
}

#[test]
fn candidate_receipt_set_is_exact_and_not_applicable_stays_distinct() {
    let authority_domain = domain(7);
    let provider = lease(authority_domain, 1);
    let issuer = PointerReceiverAttemptIssuer::new(authority_domain);
    let roster = PointerReceiverCandidateRoster::freeze(
        issuer.issue(provider).expect("attempt"),
        vec![
            PointerReceiverCandidateSpec::not_applicable(PointerEdgeSequence::new(1)),
            PointerReceiverCandidateSpec::delivery(
                PointerEdgeSequence::new(2),
                Some(SurfaceId::new(1)),
                None,
                PointerReceiverDeliveryRequest::Click,
            ),
            PointerReceiverCandidateSpec::hover_hit(PointerEdgeSequence::new(3), None, None),
        ],
        Vec::new(),
    )
    .expect("roster");
    let first = roster.candidates()[0].receipt(PointerReceiverObservation::NotApplicable);
    assert_eq!(
        PointerReceiverReceiptBatch::new([first.clone(), first]),
        Err(PointerReceiverReceiptBatchError::DuplicateCandidate {
            candidate: roster.candidates()[0].id(),
        })
    );

    let incomplete = PointerReceiverReceiptBatch::new([
        roster.candidates()[0].receipt(PointerReceiverObservation::NotApplicable),
        roster.candidates()[1].receipt(PointerReceiverObservation::Unknown(
            PointerReceiverUnknownReason::NotReported,
        )),
    ])
    .expect("partial exact set is structurally valid");
    assert_eq!(
        roster.validate(incomplete),
        Err(PointerReceiverReceiptValidationError::MissingCandidate {
            candidate: roster.candidates()[2].id(),
        })
    );

    let invalid_not_applicable = PointerReceiverReceiptBatch::new([
        roster.candidates()[0].receipt(PointerReceiverObservation::Unknown(
            PointerReceiverUnknownReason::NotReported,
        )),
        roster.candidates()[1].receipt(PointerReceiverObservation::Unknown(
            PointerReceiverUnknownReason::NotReported,
        )),
        roster.candidates()[2].receipt(PointerReceiverObservation::Unknown(
            PointerReceiverUnknownReason::NotReported,
        )),
    ])
    .expect("exact candidate set");
    assert_eq!(
        roster.validate(invalid_not_applicable),
        Err(
            PointerReceiverReceiptValidationError::UnknownForNotApplicableCandidate {
                candidate: roster.candidates()[0].id(),
            }
        )
    );
}
