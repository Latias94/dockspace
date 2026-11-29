use super::*;
use crate::input::intent::PointerId;

#[test]
fn host_local_locked_scroll_accepts_unknown_routes_through_its_terminal_edge() {
    use super::super::test_support::{
        MeasurementProfile, TestPresentationHost, complete_host_frame_with_current_outputs,
        complete_host_frame_with_retained_or_unavailable, measurements, publish_surface_with,
    };
    use crate::graph::{Node, RootRecord, SurfacePresentation, Workspace};
    use crate::input::intent::AuthorityUnavailableReason;
    use crate::input::journal::{
        FiniteScrollVector, HostLocalPointerRoute, PointerEdgeJournal, ScrollMomentum,
    };
    use crate::input::receiver::{
        PointerReceiverDelivery, PointerReceiverReceiptBatch, PointerReceiverUnknownReason,
        PresentedPointerReceiverObservation,
    };

    let surface = SurfaceId::new(1);
    let root = RootId::new(10);
    let mut builder = Workspace::builder();
    let tabs = builder.insert_node(Node::tabs([
        ItemId::new(1),
        ItemId::new(2),
        ItemId::new(3),
        ItemId::new(4),
    ]));
    builder.set_root(root, RootRecord::new(tabs).with_central(tabs));
    builder.set_surface(surface, SurfacePresentation::with_main(root));
    let mut engine = DockEngine::new(
        builder.build().expect("scroll workspace is valid"),
        DockPolicy::default(),
    )
    .expect("scroll engine is valid");
    let mut host = TestPresentationHost::new(&mut engine);
    let bounds = LogicalRect::new(0.0, 0.0, 160.0, 180.0).expect("scroll bounds are valid");
    let profile = MeasurementProfile {
        tab_content_width: 88.0,
        ..MeasurementProfile::default()
    };
    publish_surface_with(&mut engine, &mut host, surface, bounds, profile);
    let provider = engine
        .create_host_local_pointer_provider(host.lease(), PointerEdgeSequence::new(0))
        .expect("host-local scroll provider is admitted");
    let projection = engine
        .interaction_projection(surface)
        .expect("overflowing strip is interactive");
    let region = projection
        .hit_manifest()
        .regions()
        .iter()
        .find(|region| {
            matches!(
                region.id().kind(),
                PresentationHitRegionKind::TabStripScroll(_)
            )
        })
        .expect("overflowing strip publishes a scroll receiver");
    let receiver = region.id();
    let rect = region.hit().rect();
    let point = LogicalPoint::new(
        rect.x() + rect.width() * 0.5,
        rect.y() + rect.height() * 0.5,
    )
    .expect("receiver midpoint is finite");
    let initial_route = HostLocalPointerRoute::new(projection.authority(), point);
    let endpoint = ScrollDeliveryEndpoint::new(
        host.lease(),
        surface,
        None,
        projection.authority().coordinate_generation(),
    )
    .expect("headless endpoint belongs to the presentation host");
    let token = ScrollSequenceId::new(41);
    let delta = ValidatedScrollDelta::Lines(
        FiniteScrollVector::new(-1.0, 0.0).expect("scroll delta is finite"),
    );

    for (index, phase, known_receiver, delta) in [
        (1, ScrollEdgePhase::Begin, true, None),
        (2, ScrollEdgePhase::Update, true, Some(delta)),
        (3, ScrollEdgePhase::Update, false, Some(delta)),
        (4, ScrollEdgePhase::End, true, None),
    ] {
        let scroll = ScrollEdge::new(
            ScrollDeviceId::new(1),
            Some(token),
            phase,
            delta,
            ScrollMomentum::Direct,
            ScrollModifiers::default(),
            Authority::Known(endpoint),
        )
        .expect("phaseful scroll edge is valid");
        let manipulation = if index == 1 {
            Authority::Known(initial_route)
        } else {
            Authority::Unknown(AuthorityUnavailableReason::NotReported)
        };
        let edge = PointerEdge::new(
            PointerEdgeSequence::new(index),
            PointerId::new(7),
            PointerEdgeKind::Scrolled(scroll),
            PointerEdgeLocation::HostLocal {
                manipulation,
                hover: Authority::Unknown(AuthorityUnavailableReason::NotReported),
            },
            Authority::Known(PointerCaptureOwner::None),
        );
        let mut frame = host.begin(&engine);
        frame
            .submit_host_pointer_journal(
                &provider,
                PointerEdgeJournal::new(
                    PointerEdgeSequence::new(index - 1),
                    PointerEdgeSequence::new(index),
                    vec![edge],
                )
                .expect("scroll journal is contiguous"),
            )
            .expect("scroll edge stages without a fresh route after begin");
        let candidate = frame
            .pointer_receiver_candidates()
            .expect("scroll edge requests receiver evidence")
            .candidates()[0]
            .clone();
        if index > 1 {
            assert!(matches!(
                candidate.scroll_challenge(),
                Some(ScrollReceiverChallenge::Locked { receiver: actual, .. })
                    if actual == receiver
            ));
        }
        let observation = if known_receiver {
            let projection = frame
                .view()
                .interaction_projection(surface)
                .expect("locked scroll output remains interactive");
            let delivery = PointerReceiverDelivery::new(
                projection,
                PointerReceiverDeliveryDisposition::Dock(receiver),
            )
            .expect("delivery binds the locked receiver to its exact output");
            PointerReceiverObservation::Presented(
                PresentedPointerReceiverObservation::new([PointerReceiverProbeReceipt::Delivery(
                    delivery,
                )])
                .expect("scroll delivery answers the requested probe"),
            )
        } else {
            PointerReceiverObservation::Unknown(PointerReceiverUnknownReason::NotReported)
        };
        frame
            .submit_pointer_receiver_receipts(
                PointerReceiverReceiptBatch::new([candidate.receipt(observation)])
                    .expect("scroll receipt roster is exact"),
            )
            .expect("unknown routes do not turn a locked tail into an invariant failure");
        complete_host_frame_with_retained_or_unavailable(&engine, &mut frame);
        let transition = host.finish(frame, &mut engine);
        let outcomes = transition.reduced_pointer_edges()[0].interaction_outcomes();
        match index {
            1 => assert!(matches!(
                outcomes,
                [InteractionOutcome::Scroll(ScrollReductionOutcome::Began { receiver: actual, .. })]
                    if *actual == receiver
            )),
            2 => assert!(matches!(
                outcomes,
                [InteractionOutcome::Scroll(ScrollReductionOutcome::Applied(application))]
                    if application.receiver() == receiver && application.offset() == 40.0
            )),
            3 => assert!(matches!(
                outcomes,
                [InteractionOutcome::Scroll(
                    ScrollReductionOutcome::Suppressed {
                        reason: ScrollSuppressionReason::ReceiverUnknown,
                        ..
                    }
                )]
            )),
            4 => assert!(matches!(
                outcomes,
                [InteractionOutcome::Scroll(ScrollReductionOutcome::Terminated {
                    receiver: Some(actual), reason: ScrollTerminationReason::Completed, ..
                })] if *actual == receiver
            )),
            _ => unreachable!(),
        }
        if index == 2 {
            assert!(engine.interaction_projection(surface).is_none());
            // Recompile, paint and observe the changed offset without adding input edges.
            for publication_step in 0..3 {
                let mut frame = host.begin(&engine);
                let watermark = provider.committed_through();
                frame
                    .submit_host_pointer_journal(
                        &provider,
                        PointerEdgeJournal::new(watermark, watermark, Vec::new())
                            .expect("paint-only journal preserves the pointer watermark"),
                    )
                    .expect("paint-only frame stages an empty pointer journal");
                frame
                    .submit_pointer_receiver_receipts(
                        PointerReceiverReceiptBatch::new([])
                            .expect("paint-only journal has no receiver receipts"),
                    )
                    .expect("empty receiver roster reduces");
                let publication = match publication_step {
                    0 => {
                        let token = frame
                            .view()
                            .begin_surface_contribution(surface)
                            .expect("scroll surface remains in the frozen roster");
                        let contribution = frame
                            .view()
                            .prepare_surface_contribution(
                                token,
                                measurements(&engine, surface, bounds, profile),
                            )
                            .expect("updated scroll measurements are complete");
                        frame
                            .push_surface_contribution(contribution)
                            .expect("updated surface contribution is unique");
                        host.finish(frame, &mut engine)
                    }
                    1 => {
                        let frame = complete_host_frame_with_current_outputs(&engine, frame);
                        host.finish_presentation(frame, &mut engine)
                    }
                    _ => {
                        complete_host_frame_with_retained_or_unavailable(&engine, &mut frame);
                        host.finish(frame, &mut engine)
                    }
                };
                assert!(publication.reduced_pointer_edges().is_empty());
                assert!(
                    !publication
                        .interaction_events()
                        .iter()
                        .any(|event| matches!(
                            event.kind(),
                            InteractionEventKind::ScrollTerminated { .. }
                        ))
                );
            }
            assert_eq!(provider.committed_through(), PointerEdgeSequence::new(2));
            let refreshed = engine
                .interaction_projection(surface)
                .expect("painted updated output is authoritative before the next input");
            assert_ne!(refreshed.authority(), initial_route.authority());
            assert_eq!(refreshed.plan().tab_bar_records()[0].scroll_offset(), 40.0);
        }
    }
    assert!(engine.pointer_ingress.scroll.active.is_empty());
    assert_eq!(provider.committed_through(), PointerEdgeSequence::new(4));
}

#[test]
fn shift_projection_keeps_raw_f64_precision_in_core() {
    let raw = crate::input::journal::FiniteScrollVector::new(16_777_217.25, -16_777_216.0)
        .expect("the raw scroll vector is finite");
    let projected = core_scroll_vector(raw, ScrollModifiers::new(true, false, false, false))
        .expect("the projected scroll vector is finite");

    assert_eq!(projected.x(), 1.25);
    assert_eq!(projected.y(), 0.0);
}

#[test]
fn retention_manifest_accounts_for_sessions_and_provider_watermarks() {
    let lease = PointerInputLease::new(
        EngineAuthorityDomainId::new_for_test(91),
        1,
        PointerProviderScope::NativeJoined(
            crate::presentation::observation::PresentationLedger::new(
                EngineAuthorityDomainId::new_for_test(91),
            )
            .create_host()
            .expect("test presentation host"),
        ),
    );
    let stream = PointerStreamId::new(lease, PointerId::new(7), 1);
    let key = ScrollSequenceKey::new(
        lease,
        stream,
        ScrollDeviceId::new(3),
        ScrollSequenceId::new(4),
    );
    let mut state = ScrollInteractionState::default();
    state.advance_token_watermark(key);
    state.active.insert(
        key,
        ActiveScrollSession {
            id: ScrollSessionId::new(1),
            native_delivery_binding: None,
            disposition: ActiveScrollDisposition::Suppressed(SuppressedScrollSession {
                reason: ScrollSuppressionReason::ReceiverUnknown,
                endpoint: None,
                popup_routing: PopupRoutingRevision::new_for_test(1),
                policy: PolicyRevision::new(1),
                config: PresentationConfigRevision::new(1),
            }),
        },
    );

    let retained = state.retention_manifest();
    assert_eq!(retained.active_sessions(), 1);
    assert_eq!(retained.sequence_watermark_guards(), 1);
    assert_eq!(retained.retained_structure_count(), 2);

    assert_eq!(state.retire_stream(stream).len(), 1);
    assert_eq!(state.retention_manifest().active_sessions(), 0);
    assert_eq!(state.retention_manifest().sequence_watermark_guards(), 1);
    assert!(state.retire_provider(lease).is_empty());
    assert_eq!(
        state.retention_manifest(),
        crate::engine::resources::ScrollRetentionManifest::default()
    );
}

#[test]
fn completed_scroll_device_churn_keeps_one_watermark_per_provider() {
    let lease = PointerInputLease::new(
        EngineAuthorityDomainId::new_for_test(92),
        1,
        PointerProviderScope::NativeJoined(
            crate::presentation::observation::PresentationLedger::new(
                EngineAuthorityDomainId::new_for_test(92),
            )
            .create_host()
            .expect("test presentation host"),
        ),
    );
    let stream = PointerStreamId::new(lease, PointerId::new(8), 1);
    let mut state = ScrollInteractionState::default();

    for identity in 1..=10_000 {
        let key = ScrollSequenceKey::new(
            lease,
            stream,
            ScrollDeviceId::new(identity),
            ScrollSequenceId::new(identity),
        );
        assert!(!state.key_conflicts(key));
        state.advance_token_watermark(key);
        state.active.insert(
            key,
            ActiveScrollSession {
                id: ScrollSessionId::new(identity),
                native_delivery_binding: None,
                disposition: ActiveScrollDisposition::AwaitingProviderTerminal(
                    AwaitingScrollProviderTerminal {
                        receiver: None,
                        claim_derivative: false,
                    },
                ),
            },
        );
        state
            .retire(key)
            .expect("the completed device sequence remains exact");
    }

    let retained = state.retention_manifest();
    assert_eq!(retained.active_sessions(), 0);
    assert_eq!(retained.sequence_watermark_guards(), 1);
    assert_eq!(state.retire_stream(stream).len(), 0);
    assert_eq!(state.retention_manifest().sequence_watermark_guards(), 1);
    assert!(state.retire_provider(lease).is_empty());
    assert_eq!(
        state.retention_manifest(),
        crate::engine::resources::ScrollRetentionManifest::default()
    );
}

#[test]
fn retired_stream_token_cannot_alias_a_successor_stream() {
    let lease = PointerInputLease::new(
        EngineAuthorityDomainId::new_for_test(93),
        1,
        PointerProviderScope::NativeJoined(
            crate::presentation::observation::PresentationLedger::new(
                EngineAuthorityDomainId::new_for_test(93),
            )
            .create_host()
            .expect("test presentation host"),
        ),
    );
    let predecessor = PointerStreamId::new(lease, PointerId::new(9), 1);
    let successor = PointerStreamId::new(lease, PointerId::new(9), 2);
    let predecessor_key = ScrollSequenceKey::new(
        lease,
        predecessor,
        ScrollDeviceId::new(1),
        ScrollSequenceId::new(41),
    );
    let successor_key = ScrollSequenceKey::new(
        lease,
        successor,
        ScrollDeviceId::new(1),
        ScrollSequenceId::new(42),
    );
    let delayed_predecessor_key = ScrollSequenceKey::new(
        lease,
        successor,
        ScrollDeviceId::new(1),
        ScrollSequenceId::new(41),
    );
    let mut state = ScrollInteractionState::default();

    state.advance_token_watermark(predecessor_key);
    assert!(state.retire_stream(predecessor).is_empty());
    assert!(state.key_conflicts(delayed_predecessor_key));
    assert!(!state.key_conflicts(successor_key));

    state.advance_token_watermark(successor_key);
    state.active.insert(
        successor_key,
        ActiveScrollSession {
            id: ScrollSessionId::new(2),
            native_delivery_binding: None,
            disposition: ActiveScrollDisposition::AwaitingProviderTerminal(
                AwaitingScrollProviderTerminal {
                    receiver: None,
                    claim_derivative: false,
                },
            ),
        },
    );

    assert!(!state.active.contains_key(&delayed_predecessor_key));
    assert!(state.active.contains_key(&successor_key));
}
