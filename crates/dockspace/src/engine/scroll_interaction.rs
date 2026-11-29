//! Ordered, device-independent scroll interaction state.

use super::*;
use crate::input::journal::ScrollModifiers;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ScrollSequenceKey {
    provider: PointerInputLease,
    stream: PointerStreamId,
    device: ScrollDeviceId,
    token: ScrollSequenceId,
}

impl ScrollSequenceKey {
    const fn new(
        provider: PointerInputLease,
        stream: PointerStreamId,
        device: ScrollDeviceId,
        token: ScrollSequenceId,
    ) -> Self {
        Self {
            provider,
            stream,
            device,
            token,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ScrollDeviceKey {
    provider: PointerInputLease,
    stream: PointerStreamId,
    device: ScrollDeviceId,
}

impl ScrollDeviceKey {
    const fn from_sequence(key: ScrollSequenceKey) -> Self {
        Self {
            provider: key.provider,
            stream: key.stream,
            device: key.device,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ScrollReceiverGeometry {
    TabStrip {
        key: TabStripStateKey,
        viewport_extent: f64,
        line_extent: f64,
        maximum_offset: f64,
    },
    TabListMenu {
        session: TabListMenuSessionId,
        viewport_extent: f64,
        line_extent: f64,
        maximum_offset: f64,
    },
}

impl ScrollReceiverGeometry {
    const fn maximum_offset(self) -> f64 {
        match self {
            Self::TabStrip { maximum_offset, .. } | Self::TabListMenu { maximum_offset, .. } => {
                maximum_offset
            }
        }
    }

    const fn line_extent(self) -> f64 {
        match self {
            Self::TabStrip { line_extent, .. } | Self::TabListMenu { line_extent, .. } => {
                line_extent
            }
        }
    }

    const fn viewport_extent(self) -> f64 {
        match self {
            Self::TabStrip {
                viewport_extent, ..
            }
            | Self::TabListMenu {
                viewport_extent, ..
            } => viewport_extent,
        }
    }

    const fn primary_component(self, vector: crate::input::journal::FiniteScrollVector) -> f64 {
        match self {
            Self::TabStrip { .. } => {
                if vector.x() != 0.0 {
                    vector.x()
                } else {
                    vector.y()
                }
            }
            Self::TabListMenu { .. } => {
                if vector.y() != 0.0 {
                    vector.y()
                } else {
                    vector.x()
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ScrollOwner {
    receiver: PresentationHitRegionId,
    hit: crate::presentation::hit::PresentationHitRegion,
    endpoint: ScrollDeliveryEndpoint,
    popup_routing: PopupRoutingRevision,
    policy: PolicyRevision,
    config: PresentationConfigRevision,
    geometry: ScrollReceiverGeometry,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct SuppressedScrollSession {
    reason: ScrollSuppressionReason,
    endpoint: Option<ScrollDeliveryEndpoint>,
    popup_routing: PopupRoutingRevision,
    policy: PolicyRevision,
    config: PresentationConfigRevision,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct AwaitingScrollProviderTerminal {
    receiver: Option<PresentationHitRegionId>,
    claim_derivative: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ActiveScrollDisposition {
    Owned(ScrollOwner),
    Suppressed(SuppressedScrollSession),
    AwaitingProviderTerminal(AwaitingScrollProviderTerminal),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ActiveScrollSession {
    id: ScrollSessionId,
    // Preserve the initial native delivery through semantic termination. The
    // receiver or its geometry may already be unavailable when the window dies.
    native_delivery_binding: Option<crate::platform::viewport::WindowBinding>,
    disposition: ActiveScrollDisposition,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ScrollInteractionState {
    last_session: ScrollSessionId,
    active: BTreeMap<ScrollSequenceKey, ActiveScrollSession>,
    token_watermarks: BTreeMap<PointerInputLease, ScrollSequenceId>,
}

impl ScrollInteractionState {
    #[cfg(test)]
    pub(super) fn retention_manifest(&self) -> crate::engine::resources::ScrollRetentionManifest {
        crate::engine::resources::ScrollRetentionManifest::new(
            self.active.len(),
            self.token_watermarks.len(),
        )
    }

    fn issue_session(&mut self) -> Option<ScrollSessionId> {
        let next = self.last_session.checked_next()?;
        self.last_session = next;
        Some(next)
    }

    fn key_conflicts(&self, key: ScrollSequenceKey) -> bool {
        let device = ScrollDeviceKey::from_sequence(key);
        self.active
            .keys()
            .any(|active| ScrollDeviceKey::from_sequence(*active) == device)
            || self
                .token_watermarks
                .get(&key.provider)
                .is_some_and(|watermark| key.token <= *watermark)
    }

    fn advance_token_watermark(&mut self, key: ScrollSequenceKey) {
        self.token_watermarks.insert(key.provider, key.token);
    }

    fn retire(&mut self, key: ScrollSequenceKey) -> Result<ActiveScrollSession, &'static str> {
        let session = self
            .active
            .remove(&key)
            .ok_or("smooth scroll edge has no matching active sequence")?;
        Ok(session)
    }

    fn mark_semantically_terminated(
        &mut self,
        key: ScrollSequenceKey,
        release_derivative_to_framework: bool,
    ) -> Result<ActiveScrollSession, &'static str> {
        let session = self
            .active
            .get(&key)
            .copied()
            .ok_or("smooth scroll edge has no matching active sequence")?;
        if matches!(
            session.disposition,
            ActiveScrollDisposition::AwaitingProviderTerminal(_)
        ) {
            return Err("smooth scroll sequence already terminated semantically");
        }
        self.active
            .get_mut(&key)
            .expect("the scroll session was read from the same active map")
            .disposition =
            ActiveScrollDisposition::AwaitingProviderTerminal(AwaitingScrollProviderTerminal {
                receiver: scroll_session_receiver(session),
                claim_derivative: !release_derivative_to_framework
                    && matches!(session.disposition, ActiveScrollDisposition::Owned(_)),
            });
        Ok(session)
    }

    pub(super) fn retire_provider(
        &mut self,
        provider: PointerInputLease,
    ) -> Vec<(ScrollSessionId, Option<PresentationHitRegionId>)> {
        let keys = self
            .active
            .keys()
            .copied()
            .filter(|key| key.provider == provider)
            .collect::<Vec<_>>();
        let sessions = keys
            .into_iter()
            .filter_map(|key| self.active.remove(&key))
            .filter(scroll_session_is_semantically_active)
            .map(|session| (session.id, scroll_session_receiver(session)))
            .collect();
        self.token_watermarks.remove(&provider);
        sessions
    }

    fn retire_stream(&mut self, stream: PointerStreamId) -> Vec<ActiveScrollSession> {
        let keys = self
            .active
            .keys()
            .copied()
            .filter(|key| key.stream == stream)
            .collect::<Vec<_>>();
        let sessions = keys
            .into_iter()
            .filter_map(|key| self.active.remove(&key))
            .filter(scroll_session_is_semantically_active)
            .collect();
        sessions
    }

    fn retire_all(&mut self) -> Vec<ActiveScrollSession> {
        std::mem::take(&mut self.active)
            .into_values()
            .filter(scroll_session_is_semantically_active)
            .collect()
    }
}

#[derive(Clone, Copy)]
enum ObservedScrollReceiver<'a> {
    Unknown,
    FrameworkBlocked,
    Known {
        disposition: PointerReceiverDeliveryDisposition,
        presentation: &'a JournalSurfacePresentation,
    },
}

impl DockEngine {
    pub(super) fn tab_strip_has_manual_scroll_owner(&self, key: TabStripStateKey) -> bool {
        self.pointer_ingress.scroll.active.values().any(|session| {
            matches!(
                session.disposition,
                ActiveScrollDisposition::Owned(ScrollOwner {
                    receiver,
                    ..
                }) if receiver.surface() == key.surface()
                    && receiver.kind() == PresentationHitRegionKind::TabStripScroll(key.bar())
            )
        })
    }

    pub(super) fn scroll_receiver_challenge(
        &self,
        stream: PointerStreamId,
        scroll: ScrollEdge,
    ) -> ScrollReceiverChallenge {
        if scroll.delta().is_some() && scroll.modifiers().is_reserved() {
            return ScrollReceiverChallenge::FrameworkReserved;
        }
        let projected_delta = scroll_receiver_probe_vector(scroll);
        let Some(token) = scroll.sequence() else {
            return ScrollReceiverChallenge::Spatial { projected_delta };
        };
        let key = ScrollSequenceKey::new(stream.lease(), stream, scroll.device(), token);
        let Some(session) = self.pointer_ingress.scroll.active.get(&key) else {
            return ScrollReceiverChallenge::Spatial { projected_delta };
        };
        match session.disposition {
            ActiveScrollDisposition::Owned(owner) => ScrollReceiverChallenge::Locked {
                receiver: owner.receiver,
                probe_point: scroll_owner_probe_point(owner),
                projected_delta,
            },
            ActiveScrollDisposition::Suppressed(_) => ScrollReceiverChallenge::Unavailable,
            ActiveScrollDisposition::AwaitingProviderTerminal(terminal) => {
                if terminal.claim_derivative {
                    ScrollReceiverChallenge::OwnedTerminal
                } else {
                    ScrollReceiverChallenge::Unavailable
                }
            }
        }
    }

    pub(super) fn reduce_scroll_edge(
        &mut self,
        cause: ReductionCause,
        stream: PointerStreamId,
        edge: &PointerEdge,
        scroll: ScrollEdge,
        receipt: &ValidatedPointerReceiverReceipt,
        snapshot: &JournalPresentationSnapshot,
    ) -> Result<Vec<InteractionOutcome>, EngineError> {
        let mut observed = match (scroll.delta(), scroll.modifiers()) {
            (
                Some(ValidatedScrollDelta::PhysicalPixels {
                    coordinates: Authority::Unknown(_),
                    ..
                }),
                _,
            ) if !matches!(
                edge.delivery_owner(),
                Authority::Known(PointerEventDeliveryOwner::Native(_))
            ) =>
            {
                ObservedScrollReceiver::Unknown
            }
            (Some(_), ScrollModifiers::Unknown) => ObservedScrollReceiver::Unknown,
            (Some(_), modifiers) if modifiers.is_reserved() => {
                ObservedScrollReceiver::FrameworkBlocked
            }
            _ => Self::observed_scroll_receiver(cause, receipt, snapshot)?,
        };
        if let ObservedScrollReceiver::Known { presentation, .. } = &observed
            && self
                .validate_scroll_delivery_endpoint(cause, stream, edge, presentation)?
                .is_none()
        {
            observed = ObservedScrollReceiver::Unknown;
        }
        match scroll.phase() {
            ScrollEdgePhase::Discrete => {
                self.reduce_discrete_scroll(cause, stream, edge, scroll, observed)
            }
            ScrollEdgePhase::Begin => {
                self.begin_smooth_scroll(cause, stream, edge, scroll, observed)
            }
            ScrollEdgePhase::Update => {
                self.update_smooth_scroll(cause, stream, edge, scroll, observed, false)
            }
            ScrollEdgePhase::End => {
                self.update_smooth_scroll(cause, stream, edge, scroll, observed, true)
            }
            ScrollEdgePhase::Cancel(reason) => {
                self.cancel_smooth_scroll(cause, stream, scroll, reason)
            }
        }
    }

    pub(super) fn terminate_scroll_stream(
        &mut self,
        stream: PointerStreamId,
        reason: ScrollTerminationReason,
    ) -> Vec<InteractionOutcome> {
        self.pointer_ingress
            .scroll
            .retire_stream(stream)
            .into_iter()
            .map(|session| {
                InteractionOutcome::Scroll(ScrollReductionOutcome::Terminated {
                    session: session.id,
                    receiver: scroll_session_receiver(session),
                    reason,
                })
            })
            .collect()
    }

    pub(super) fn terminate_all_scroll_sessions_input(
        &mut self,
        input: InputSequence,
        reason: ScrollTerminationReason,
        interaction_events: &mut Vec<InteractionEvent>,
    ) {
        for session in self.pointer_ingress.scroll.retire_all() {
            interaction_events.push(InteractionEvent::new(
                input,
                self.version,
                InteractionEventKind::ScrollTerminated {
                    session: session.id,
                    receiver: scroll_session_receiver(session),
                    reason,
                },
            ));
        }
    }

    pub(super) fn terminate_native_binding_scroll_input(
        &mut self,
        cause: ReductionCause,
        binding: ViewportBinding,
        retired_streams: &[PointerStreamId],
        interaction_events: &mut Vec<InteractionEvent>,
    ) {
        let keys = self
            .pointer_ingress
            .scroll
            .active
            .iter()
            .filter(|(key, session)| {
                session.native_delivery_binding == Some(binding.window())
                    || retired_streams.contains(&key.stream)
            })
            .map(|(key, _)| *key)
            .collect::<Vec<_>>();
        for key in keys {
            let session = self
                .pointer_ingress
                .scroll
                .retire(key)
                .expect("binding-dependent scroll keys came from the same candidate");
            if !scroll_session_is_semantically_active(&session) {
                continue;
            }
            interaction_events.push(InteractionEvent::new_caused(
                cause,
                self.version,
                InteractionEventKind::ScrollTerminated {
                    session: session.id,
                    receiver: scroll_session_receiver(session),
                    reason: if retired_streams.contains(&key.stream) {
                        ScrollTerminationReason::StreamCancelled
                    } else {
                        ScrollTerminationReason::Cancelled(
                            crate::input::journal::ScrollCancelReason::BindingRetired,
                        )
                    },
                },
            ));
        }
    }

    pub(super) fn reconcile_scroll_lifecycle(
        &mut self,
        cause: ReductionCause,
        interaction_events: &mut Vec<InteractionEvent>,
    ) {
        let losses = self
            .pointer_ingress
            .scroll
            .active
            .iter()
            .filter_map(|(key, session)| match session.disposition {
                ActiveScrollDisposition::Owned(owner) => self
                    .scroll_owner_lifecycle_loss(owner)
                    .map(|reason| (*key, reason)),
                ActiveScrollDisposition::Suppressed(suppressed) => self
                    .suppressed_scroll_lifecycle_loss(suppressed)
                    .map(|reason| (*key, reason)),
                ActiveScrollDisposition::AwaitingProviderTerminal(_) => None,
            })
            .collect::<Vec<_>>();
        for (key, reason) in losses {
            let session = self
                .pointer_ingress
                .scroll
                .mark_semantically_terminated(key, false)
                .expect("the lifecycle loss was derived from the same active map");
            interaction_events.push(InteractionEvent::new_caused(
                cause,
                self.version,
                InteractionEventKind::ScrollTerminated {
                    session: session.id,
                    receiver: scroll_session_receiver(session),
                    reason,
                },
            ));
        }
    }

    fn reduce_discrete_scroll(
        &mut self,
        cause: ReductionCause,
        stream: PointerStreamId,
        edge: &PointerEdge,
        scroll: ScrollEdge,
        observed: ObservedScrollReceiver<'_>,
    ) -> Result<Vec<InteractionOutcome>, EngineError> {
        let phase = ScrollEdgePhase::Discrete;
        match self.resolve_initial_scroll_owner(cause, stream, edge, observed)? {
            Ok(owner) => self
                .apply_scroll_delta(cause, None, owner, scroll)
                .map(|outcome| outcome.into_iter().collect()),
            Err(reason) => Ok(vec![scroll_suppressed(None, None, phase, reason)]),
        }
    }

    fn begin_smooth_scroll(
        &mut self,
        cause: ReductionCause,
        stream: PointerStreamId,
        edge: &PointerEdge,
        scroll: ScrollEdge,
        observed: ObservedScrollReceiver<'_>,
    ) -> Result<Vec<InteractionOutcome>, EngineError> {
        let token = scroll
            .sequence()
            .ok_or_else(|| scroll_invariant(cause, "smooth scroll begin has no sequence token"))?;
        let key = ScrollSequenceKey::new(stream.lease(), stream, scroll.device(), token);
        if self.pointer_ingress.scroll.key_conflicts(key) {
            return Err(scroll_invariant(
                cause,
                "smooth scroll begin reuses an active device lane or does not advance its token watermark",
            ));
        }
        let session =
            self.pointer_ingress.scroll.issue_session().ok_or_else(|| {
                scroll_invariant(cause, "scroll session identity space is exhausted")
            })?;
        self.pointer_ingress.scroll.advance_token_watermark(key);

        match self.resolve_initial_scroll_owner(cause, stream, edge, observed)? {
            Ok(owner) => {
                self.pause_drag_continuation_for_scroll(owner.receiver);
                self.pointer_ingress.scroll.active.insert(
                    key,
                    ActiveScrollSession {
                        id: session,
                        native_delivery_binding: native_scroll_delivery_binding(edge),
                        disposition: ActiveScrollDisposition::Owned(owner),
                    },
                );
                let mut outcomes =
                    vec![InteractionOutcome::Scroll(ScrollReductionOutcome::Began {
                        session,
                        receiver: owner.receiver,
                    })];
                if let Some(applied) =
                    self.apply_scroll_delta(cause, Some(session), owner, scroll)?
                {
                    outcomes.push(applied);
                }
                Ok(outcomes)
            }
            Err(reason) => {
                let suppressed = self.capture_suppressed_scroll(edge, reason);
                self.pointer_ingress.scroll.active.insert(
                    key,
                    ActiveScrollSession {
                        id: session,
                        native_delivery_binding: native_scroll_delivery_binding(edge),
                        disposition: ActiveScrollDisposition::Suppressed(suppressed),
                    },
                );
                Ok(vec![scroll_suppressed(
                    Some(session),
                    Some(token),
                    scroll.phase(),
                    reason,
                )])
            }
        }
    }

    fn update_smooth_scroll(
        &mut self,
        cause: ReductionCause,
        stream: PointerStreamId,
        edge: &PointerEdge,
        scroll: ScrollEdge,
        observed: ObservedScrollReceiver<'_>,
        terminal: bool,
    ) -> Result<Vec<InteractionOutcome>, EngineError> {
        let token = scroll.sequence().ok_or_else(|| {
            scroll_invariant(cause, "smooth scroll continuation has no sequence token")
        })?;
        let key = ScrollSequenceKey::new(stream.lease(), stream, scroll.device(), token);
        let active = self
            .pointer_ingress
            .scroll
            .active
            .get(&key)
            .copied()
            .ok_or_else(|| {
                scroll_invariant(
                    cause,
                    "smooth scroll continuation has no matching active sequence",
                )
            })?;

        let outcomes = match active.disposition {
            ActiveScrollDisposition::Suppressed(suppressed) => {
                if terminal {
                    self.terminate_scroll_session(cause, key, ScrollTerminationReason::Completed)?
                } else {
                    vec![scroll_suppressed(
                        Some(active.id),
                        Some(token),
                        scroll.phase(),
                        suppressed.reason,
                    )]
                }
            }
            ActiveScrollDisposition::Owned(owner) => self.reduce_owned_scroll_continuation(
                cause, key, active.id, edge, scroll, observed, owner, terminal,
            )?,
            ActiveScrollDisposition::AwaitingProviderTerminal(terminal) => {
                if matches!(observed, ObservedScrollReceiver::FrameworkBlocked)
                    && terminal.claim_derivative
                {
                    self.pointer_ingress
                        .scroll
                        .active
                        .get_mut(&key)
                        .expect("the provider-terminal session remains active")
                        .disposition = ActiveScrollDisposition::AwaitingProviderTerminal(
                        AwaitingScrollProviderTerminal {
                            claim_derivative: false,
                            ..terminal
                        },
                    );
                }
                Vec::new()
            }
        };
        if terminal {
            self.finish_scroll_provider_terminal(cause, key)?;
        }
        Ok(outcomes)
    }

    #[allow(clippy::too_many_arguments)]
    fn reduce_owned_scroll_continuation(
        &mut self,
        cause: ReductionCause,
        key: ScrollSequenceKey,
        session: ScrollSessionId,
        edge: &PointerEdge,
        scroll: ScrollEdge,
        observed: ObservedScrollReceiver<'_>,
        owner: ScrollOwner,
        terminal: bool,
    ) -> Result<Vec<InteractionOutcome>, EngineError> {
        if let Some(reason) = self.scroll_owner_lifecycle_loss(owner) {
            return self.terminate_scroll_session(cause, key, reason);
        }
        if let Authority::Known(endpoint) = scroll.delivery()
            && endpoint != owner.endpoint
        {
            return self.terminate_scroll_session(
                cause,
                key,
                ScrollTerminationReason::DeliveryEndpointChanged,
            );
        }

        let mut outcomes = Vec::new();
        match observed {
            ObservedScrollReceiver::Unknown => {
                if terminal {
                    return self.terminate_scroll_session(
                        cause,
                        key,
                        ScrollTerminationReason::Completed,
                    );
                }
                outcomes.push(scroll_suppressed(
                    Some(session),
                    Some(key.token),
                    scroll.phase(),
                    ScrollSuppressionReason::ReceiverUnknown,
                ));
                return Ok(outcomes);
            }
            ObservedScrollReceiver::FrameworkBlocked => {
                return self.terminate_scroll_session_releasing_derivative(
                    cause,
                    key,
                    ScrollTerminationReason::ReceiverLost,
                );
            }
            ObservedScrollReceiver::Known {
                disposition: PointerReceiverDeliveryDisposition::Dock(region),
                presentation,
            } => {
                let Some(endpoint) =
                    self.validate_scroll_delivery_endpoint(cause, key.stream, edge, presentation)?
                else {
                    if terminal {
                        return self.terminate_scroll_session(
                            cause,
                            key,
                            ScrollTerminationReason::Completed,
                        );
                    }
                    outcomes.push(scroll_suppressed(
                        Some(session),
                        Some(key.token),
                        scroll.phase(),
                        ScrollSuppressionReason::ReceiverUnknown,
                    ));
                    return Ok(outcomes);
                };
                if endpoint != owner.endpoint {
                    return self.terminate_scroll_session(
                        cause,
                        key,
                        ScrollTerminationReason::DeliveryEndpointChanged,
                    );
                }
                let Some(current) =
                    self.scroll_owner_from_region(cause, region, presentation, endpoint)?
                else {
                    return self.terminate_scroll_session(
                        cause,
                        key,
                        ScrollTerminationReason::ReceiverLost,
                    );
                };
                if current.receiver != owner.receiver
                    || current.hit != owner.hit
                    || current.geometry != owner.geometry
                {
                    return self.terminate_scroll_session(
                        cause,
                        key,
                        ScrollTerminationReason::ReceiverLost,
                    );
                }
                if current.popup_routing != owner.popup_routing {
                    return self.terminate_scroll_session(
                        cause,
                        key,
                        ScrollTerminationReason::PopupRoutingChanged,
                    );
                }
                if current.policy != owner.policy || current.config != owner.config {
                    return self.terminate_scroll_session(
                        cause,
                        key,
                        ScrollTerminationReason::PolicyChanged,
                    );
                }
                if let Some(applied) =
                    self.apply_scroll_delta(cause, Some(session), owner, scroll)?
                {
                    outcomes.push(applied);
                }
            }
            ObservedScrollReceiver::Known { .. } => {
                return self.terminate_scroll_session(
                    cause,
                    key,
                    ScrollTerminationReason::ReceiverLost,
                );
            }
        }

        if terminal {
            outcomes.extend(self.terminate_scroll_session(
                cause,
                key,
                ScrollTerminationReason::Completed,
            )?);
        }
        Ok(outcomes)
    }

    fn cancel_smooth_scroll(
        &mut self,
        cause: ReductionCause,
        stream: PointerStreamId,
        scroll: ScrollEdge,
        reason: crate::input::journal::ScrollCancelReason,
    ) -> Result<Vec<InteractionOutcome>, EngineError> {
        let token = scroll
            .sequence()
            .ok_or_else(|| scroll_invariant(cause, "smooth scroll cancel has no sequence token"))?;
        let key = ScrollSequenceKey::new(stream.lease(), stream, scroll.device(), token);
        let already_terminated =
            self.pointer_ingress
                .scroll
                .active
                .get(&key)
                .is_some_and(|session| {
                    matches!(
                        session.disposition,
                        ActiveScrollDisposition::AwaitingProviderTerminal(_)
                    )
                });
        let outcomes = if already_terminated {
            Vec::new()
        } else {
            self.terminate_scroll_session(cause, key, ScrollTerminationReason::Cancelled(reason))?
        };
        if reason != crate::input::journal::ScrollCancelReason::BindingRetired {
            self.finish_scroll_provider_terminal(cause, key)?;
        }
        Ok(outcomes)
    }

    fn terminate_scroll_session(
        &mut self,
        cause: ReductionCause,
        key: ScrollSequenceKey,
        reason: ScrollTerminationReason,
    ) -> Result<Vec<InteractionOutcome>, EngineError> {
        let session = self
            .pointer_ingress
            .scroll
            .mark_semantically_terminated(key, false)
            .map_err(|detail| scroll_invariant(cause, detail))?;
        Ok(vec![InteractionOutcome::Scroll(
            ScrollReductionOutcome::Terminated {
                session: session.id,
                receiver: scroll_session_receiver(session),
                reason,
            },
        )])
    }

    fn terminate_scroll_session_releasing_derivative(
        &mut self,
        cause: ReductionCause,
        key: ScrollSequenceKey,
        reason: ScrollTerminationReason,
    ) -> Result<Vec<InteractionOutcome>, EngineError> {
        let session = self
            .pointer_ingress
            .scroll
            .mark_semantically_terminated(key, true)
            .map_err(|detail| scroll_invariant(cause, detail))?;
        Ok(vec![InteractionOutcome::Scroll(
            ScrollReductionOutcome::Terminated {
                session: session.id,
                receiver: scroll_session_receiver(session),
                reason,
            },
        )])
    }

    fn finish_scroll_provider_terminal(
        &mut self,
        cause: ReductionCause,
        key: ScrollSequenceKey,
    ) -> Result<(), EngineError> {
        let session = self
            .pointer_ingress
            .scroll
            .active
            .get(&key)
            .copied()
            .ok_or_else(|| {
                scroll_invariant(cause, "provider terminal has no matching scroll sequence")
            })?;
        if !matches!(
            session.disposition,
            ActiveScrollDisposition::AwaitingProviderTerminal(_)
        ) {
            return Err(scroll_invariant(
                cause,
                "provider terminal arrived before semantic scroll termination",
            ));
        }
        self.pointer_ingress
            .scroll
            .retire(key)
            .map_err(|detail| scroll_invariant(cause, detail))?;
        Ok(())
    }

    fn resolve_initial_scroll_owner(
        &self,
        cause: ReductionCause,
        stream: PointerStreamId,
        edge: &PointerEdge,
        observed: ObservedScrollReceiver<'_>,
    ) -> Result<Result<ScrollOwner, ScrollSuppressionReason>, EngineError> {
        if matches!(observed, ObservedScrollReceiver::FrameworkBlocked) {
            return Ok(Err(ScrollSuppressionReason::FrameworkBlocked));
        }
        let ObservedScrollReceiver::Known {
            disposition,
            presentation,
        } = observed
        else {
            return Ok(Err(ScrollSuppressionReason::ReceiverUnknown));
        };
        if self
            .presentation_authority
            .tab_strip_states
            .active_menu()
            .is_some_and(|menu| menu.key().surface() != presentation.surface())
        {
            return Ok(Err(ScrollSuppressionReason::PopupBlocked));
        }
        match disposition {
            PointerReceiverDeliveryDisposition::Dock(region) => {
                let Some(endpoint) =
                    self.validate_scroll_delivery_endpoint(cause, stream, edge, presentation)?
                else {
                    return Ok(Err(ScrollSuppressionReason::ReceiverUnknown));
                };
                Ok(
                    match self.scroll_owner_from_region(cause, region, presentation, endpoint)? {
                        Some(owner) if self.scroll_owner_lifecycle_loss(owner).is_none() => {
                            Ok(owner)
                        }
                        Some(_) => Err(ScrollSuppressionReason::ReceiverUnknown),
                        None => Err(ScrollSuppressionReason::DockBlocker(region)),
                    },
                )
            }
            PointerReceiverDeliveryDisposition::DockCanvas => {
                Ok(Err(ScrollSuppressionReason::DockCanvas))
            }
            PointerReceiverDeliveryDisposition::Blocked => {
                Ok(Err(ScrollSuppressionReason::FrameworkBlocked))
            }
            PointerReceiverDeliveryDisposition::EmptyLane => {
                Ok(Err(ScrollSuppressionReason::NoReceiver))
            }
            PointerReceiverDeliveryDisposition::Unknown(_) => {
                Ok(Err(ScrollSuppressionReason::ReceiverUnknown))
            }
        }
    }

    fn capture_suppressed_scroll(
        &self,
        edge: &PointerEdge,
        reason: ScrollSuppressionReason,
    ) -> SuppressedScrollSession {
        let endpoint = match edge.kind() {
            PointerEdgeKind::Scrolled(scroll) => match scroll.delivery() {
                Authority::Known(endpoint) => Some(endpoint),
                Authority::Unknown(_) => None,
            },
            _ => None,
        };
        SuppressedScrollSession {
            reason,
            endpoint,
            popup_routing: self
                .presentation_authority
                .tab_strip_states
                .popup_requirement()
                .revision(),
            policy: self.policy.revision(),
            config: self.presentation_authority.presentation_config_revision,
        }
    }

    fn observed_scroll_receiver<'snapshot>(
        cause: ReductionCause,
        receipt: &ValidatedPointerReceiverReceipt,
        snapshot: &'snapshot JournalPresentationSnapshot,
    ) -> Result<ObservedScrollReceiver<'snapshot>, EngineError> {
        let PointerReceiverObservation::Presented(observation) = receipt.observation() else {
            return Ok(ObservedScrollReceiver::Unknown);
        };
        let delivery = observation
            .probes()
            .iter()
            .find_map(|probe| match probe {
                PointerReceiverProbeReceipt::Delivery(delivery) => Some(*delivery),
                PointerReceiverProbeReceipt::HoverHit(_) => None,
            })
            .ok_or_else(|| {
                scroll_invariant(cause, "scroll receiver receipt has no delivery probe")
            })?;
        let disposition = delivery.scroll();
        if matches!(disposition, PointerReceiverDeliveryDisposition::Unknown(_)) {
            return Ok(ObservedScrollReceiver::Unknown);
        }
        let (Some(output), Some(authority)) = (delivery.output(), delivery.authority()) else {
            return Err(scroll_invariant(
                cause,
                "known scroll receiver has no atomic presentation binding",
            ));
        };
        let presentation = snapshot.presentation(output, authority).map_err(|source| {
            EngineError::JournalPresentationSnapshot {
                detail: source.to_string(),
            }
        })?;
        Ok(ObservedScrollReceiver::Known {
            disposition,
            presentation,
        })
    }

    fn validate_scroll_delivery_endpoint(
        &self,
        cause: ReductionCause,
        stream: PointerStreamId,
        edge: &PointerEdge,
        presentation: &JournalSurfacePresentation,
    ) -> Result<Option<ScrollDeliveryEndpoint>, EngineError> {
        let scroll = match edge.kind() {
            PointerEdgeKind::Scrolled(scroll) => scroll,
            _ => {
                return Err(scroll_invariant(
                    cause,
                    "scroll reducer received a non-scroll pointer edge",
                ));
            }
        };
        let submitted = scroll.delivery();
        let authority = presentation.authority();
        let host = self
            .presentation_authority
            .presentation
            .host_for_stream(authority.stream())
            .ok_or_else(|| {
                scroll_invariant(cause, "scroll presentation has no owning host lease")
            })?;
        let endpoint = ScrollDeliveryEndpoint::new(
            host,
            presentation.surface(),
            authority.binding(),
            authority.coordinate_generation(),
        )
        .map_err(|_| {
            scroll_invariant(
                cause,
                "scroll presentation produced an invalid delivery endpoint",
            )
        })?;
        if let Authority::Known(submitted) = submitted
            && submitted != endpoint
        {
            return Err(scroll_invariant(
                cause,
                "scroll delivery endpoint differs from final-presentation authority",
            ));
        }
        let expected_owner = match stream.lease().scope() {
            PointerProviderScope::HostLocal(host) => {
                if endpoint.host() != host || endpoint.binding().is_some() {
                    return Err(scroll_invariant(
                        cause,
                        "host-local scroll presentation differs from its headless host endpoint",
                    ));
                }
                // Locked tails use the retained receiver probe, not a new pointer location.
                let locked =
                    matches!(
                        scroll.phase(),
                        ScrollEdgePhase::Update | ScrollEdgePhase::End
                    ) && scroll.sequence().is_some_and(|token| {
                        let key =
                            ScrollSequenceKey::new(stream.lease(), stream, scroll.device(), token);
                        self.pointer_ingress.scroll.active.get(&key).is_some_and(|session| {
                            matches!(
                                session.disposition,
                                ActiveScrollDisposition::Owned(owner) if owner.endpoint == endpoint
                            )
                        })
                    });
                if !locked {
                    let Some(route) = self.journal_host_local_manipulation(edge) else {
                        return Ok(None);
                    };
                    if route.surface() != endpoint.surface() || route.authority() != authority {
                        return Ok(None);
                    }
                }
                PointerEventDeliveryOwner::ProviderEndpoint
            }
            PointerProviderScope::NativeJoined(_) => {
                let Some(binding) = endpoint.binding() else {
                    return Err(scroll_invariant(
                        cause,
                        "desktop scroll presentation has no native binding",
                    ));
                };
                PointerEventDeliveryOwner::Native(binding.window())
            }
        };
        match edge.delivery_owner() {
            Authority::Known(actual) if actual == expected_owner => {}
            Authority::Known(_) => {
                return Err(scroll_invariant(
                    cause,
                    "scroll edge delivery owner differs from final-presentation authority",
                ));
            }
            Authority::Unknown(_) if !matches!(submitted, Authority::Known(_)) => return Ok(None),
            Authority::Unknown(_) => {}
        }
        Ok(Some(endpoint))
    }

    fn scroll_owner_from_region(
        &self,
        cause: ReductionCause,
        region: PresentationHitRegionId,
        presentation: &JournalSurfacePresentation,
        endpoint: ScrollDeliveryEndpoint,
    ) -> Result<Option<ScrollOwner>, EngineError> {
        let plan = presentation.plan();
        let geometry = match region.kind() {
            PresentationHitRegionKind::TabStripScroll(_)
            | PresentationHitRegionKind::TabListMenuScroll(_) => {
                self.scroll_receiver_geometry(region, plan).ok_or_else(|| {
                    scroll_invariant(cause, "scroll receiver has no matching plan geometry")
                })?
            }
            PresentationHitRegionKind::TabListMenuBlocker(_)
            | PresentationHitRegionKind::TabListMenuBackdrop(_)
            | PresentationHitRegionKind::ContainedFrameBlocker(_) => return Ok(None),
            _ => {
                return Err(scroll_invariant(
                    cause,
                    "scroll receipt names a non-scroll semantic receiver",
                ));
            }
        };
        let hit = presentation
            .hit_manifest()
            .region(region)
            .filter(|hit| hit.lanes().contains(PresentationPointerLane::Scroll))
            .copied()
            .ok_or_else(|| {
                scroll_invariant(
                    cause,
                    "scroll receiver is absent from the exact hit manifest",
                )
            })?;
        let requirement = presentation.scene().requirement();
        Ok(Some(ScrollOwner {
            receiver: region,
            hit,
            endpoint,
            popup_routing: presentation.popup_revision(),
            policy: requirement.policy(),
            config: requirement.config(),
            geometry,
        }))
    }

    fn scroll_receiver_geometry(
        &self,
        region: PresentationHitRegionId,
        plan: &PresentationPlan,
    ) -> Option<ScrollReceiverGeometry> {
        match region.kind() {
            PresentationHitRegionKind::TabStripScroll(bar) => {
                let record = plan
                    .tab_bar_records()
                    .iter()
                    .find(|record| *record.id() == bar)?;
                Some(ScrollReceiverGeometry::TabStrip {
                    key: TabStripStateKey::new(region.surface(), bar),
                    viewport_extent: record.viewport().width(),
                    line_extent: self
                        .presentation_authority
                        .presentation_config
                        .tab_strip_scroll_line_extent(),
                    maximum_offset: record.maximum_scroll_offset(),
                })
            }
            PresentationHitRegionKind::TabListMenuScroll(session) => {
                let record = plan
                    .tab_list_menu_records()
                    .iter()
                    .find(|record| record.session() == session)?;
                Some(ScrollReceiverGeometry::TabListMenu {
                    session,
                    viewport_extent: record.viewport().height(),
                    line_extent: menu_line_extent(record)?,
                    maximum_offset: record.maximum_scroll_offset(),
                })
            }
            _ => None,
        }
    }

    fn apply_scroll_delta(
        &mut self,
        cause: ReductionCause,
        session: Option<ScrollSessionId>,
        owner: ScrollOwner,
        scroll: ScrollEdge,
    ) -> Result<Option<InteractionOutcome>, EngineError> {
        let Some(delta) = scroll.delta() else {
            return Ok(None);
        };
        let modifiers = scroll.modifiers();
        if modifiers == ScrollModifiers::Unknown {
            return Err(scroll_invariant(
                cause,
                "scroll application reached core without authoritative modifiers",
            ));
        }
        if modifiers.is_reserved() {
            return Err(scroll_invariant(
                cause,
                "framework-reserved modified scroll reached core application",
            ));
        }
        let requested_delta = self.convert_scroll_delta(cause, owner, delta, modifiers)?;
        self.pause_drag_continuation_for_scroll(owner.receiver);
        let old_offset = match owner.geometry {
            ScrollReceiverGeometry::TabStrip { key, .. } => self
                .presentation_authority
                .tab_strip_states
                .state(key)
                .and_then(|state| state.scroll_offset())
                .ok_or_else(|| scroll_invariant(cause, "tab-strip scroll state is unavailable"))?,
            ScrollReceiverGeometry::TabListMenu { session, .. } => self
                .presentation_authority
                .tab_strip_states
                .active_menu()
                .filter(|menu| menu.session() == session)
                .and_then(|menu| menu.scroll_offset())
                .ok_or_else(|| scroll_invariant(cause, "tab-list scroll state is unavailable"))?,
        };
        let offset = (old_offset + requested_delta).clamp(0.0, owner.geometry.maximum_offset());
        let applied_delta = offset - old_offset;
        let unapplied_delta = requested_delta - applied_delta;

        let state_delta = match owner.geometry {
            ScrollReceiverGeometry::TabStrip { key, .. } => self
                .presentation_authority
                .tab_strip_states
                .set_tab_strip_scroll_offset(key, offset)
                .map_err(|source| Self::tab_strip_state_invariant(cause, source))?,
            ScrollReceiverGeometry::TabListMenu { session, .. } => self
                .presentation_authority
                .tab_strip_states
                .set_active_menu_scroll_offset(session, offset, false)
                .map_err(|source| Self::tab_strip_state_invariant(cause, source))?,
        };
        self.consume_tab_strip_state_delta(cause, &state_delta)?;

        Ok(Some(InteractionOutcome::Scroll(
            ScrollReductionOutcome::Applied(ScrollApplication::new(
                session,
                owner.receiver,
                scroll.phase(),
                requested_delta,
                applied_delta,
                unapplied_delta,
                offset,
            )),
        )))
    }

    fn convert_scroll_delta(
        &self,
        cause: ReductionCause,
        owner: ScrollOwner,
        delta: ValidatedScrollDelta,
        modifiers: ScrollModifiers,
    ) -> Result<f64, EngineError> {
        let vector = core_scroll_vector(delta.vector(), modifiers).map_err(|_| {
            scroll_invariant(
                cause,
                "shift-axis scroll projection produced a non-finite delta",
            )
        })?;
        let component = owner.geometry.primary_component(vector);
        let content_delta = match delta {
            ValidatedScrollDelta::LogicalPoints(_) => component,
            ValidatedScrollDelta::Lines(_) => component * owner.geometry.line_extent(),
            ValidatedScrollDelta::Pages(_) => component * owner.geometry.viewport_extent(),
            ValidatedScrollDelta::PhysicalPixels {
                coordinates: Authority::Known(coordinates),
                ..
            } => {
                let binding = coordinates.binding();
                let coordinate_generation = coordinates.coordinate_generation();
                if owner.endpoint.binding().map(|binding| binding.window()) != Some(binding) {
                    return Err(scroll_invariant(
                        cause,
                        "physical scroll delta differs from the locked delivery endpoint",
                    ));
                }
                let coordinates = self
                    .viewport
                    .registry()
                    .placement_record(owner.endpoint.binding().ok_or_else(|| {
                        scroll_invariant(cause, "physical scroll owner lost its placement")
                    })?)
                    .filter(|record| {
                        record.binding().window() == binding
                            && record.coordinate_generation()
                                == owner.endpoint.coordinate_generation()
                            && record.has_local_coordinate_authority()
                    })
                    .and_then(|record| record.coordinates())
                    .filter(|coordinates| {
                        coordinates.window_coordinates().coordinate_generation()
                            == coordinate_generation
                    })
                    .ok_or_else(|| {
                        scroll_invariant(
                            cause,
                            "physical scroll delta has no current exact coordinate authority",
                        )
                    })?;
                component / coordinates.presentation_scale_factor().get()
            }
            ValidatedScrollDelta::PhysicalPixels {
                coordinates: Authority::Unknown(_),
                ..
            } => {
                let Some(binding) = owner.endpoint.binding() else {
                    return Err(scroll_invariant(
                        cause,
                        "physical scroll application has no native delivery binding",
                    ));
                };
                let coordinates = self
                    .viewport
                    .viewport(binding.surface())
                    .filter(|record| {
                        record.binding() == binding
                            && record.coordinate_generation()
                                == owner.endpoint.coordinate_generation()
                            && record.has_local_coordinate_authority()
                    })
                    .and_then(|record| record.coordinates())
                    .ok_or_else(|| {
                        scroll_invariant(
                            cause,
                            "physical scroll delta has no reducer-current coordinate authority",
                        )
                    })?;
                component / coordinates.presentation_scale_factor().get()
            }
        };
        let requested = -content_delta;
        if !requested.is_finite() {
            return Err(scroll_invariant(
                cause,
                "scroll unit conversion produced a non-finite offset delta",
            ));
        }
        Ok(if requested == 0.0 { 0.0 } else { requested })
    }

    fn scroll_owner_lifecycle_loss(&self, owner: ScrollOwner) -> Option<ScrollTerminationReason> {
        if self.workspace.surface(owner.receiver.surface()).is_none() {
            return Some(ScrollTerminationReason::SurfaceRemoved);
        }
        if self.policy.revision() != owner.policy {
            return Some(ScrollTerminationReason::PolicyChanged);
        }
        if self.presentation_authority.presentation_config_revision != owner.config {
            return Some(ScrollTerminationReason::PresentationConfigChanged);
        }
        if self
            .presentation_authority
            .tab_strip_states
            .popup_requirement()
            .revision()
            != owner.popup_routing
        {
            return Some(ScrollTerminationReason::PopupRoutingChanged);
        }
        if let Some(reason) = self.scroll_endpoint_lifecycle_loss(owner.endpoint) {
            return Some(reason);
        }
        if let Some(projection) = self
            .presentation_authority
            .scene
            .interaction_projection(owner.receiver.surface())
        {
            if !self.presented_receiver_is_current(projection.plan(), owner.receiver) {
                return Some(ScrollTerminationReason::ReceiverLost);
            }
            let Some(current_hit) = projection
                .hit_manifest()
                .region(owner.receiver)
                .filter(|hit| hit.lanes().contains(PresentationPointerLane::Scroll))
            else {
                return Some(ScrollTerminationReason::ReceiverLost);
            };
            let Some(current_geometry) =
                self.scroll_receiver_geometry(owner.receiver, projection.plan())
            else {
                return Some(ScrollTerminationReason::ReceiverLost);
            };
            if *current_hit != owner.hit || current_geometry != owner.geometry {
                return Some(ScrollTerminationReason::ReceiverLost);
            }
        }
        match owner.geometry {
            ScrollReceiverGeometry::TabStrip { key, .. } => {
                if self
                    .presentation_authority
                    .tab_strip_states
                    .state(key)
                    .is_none_or(|state| state.scroll_offset().is_none())
                {
                    return Some(ScrollTerminationReason::ReceiverLost);
                }
            }
            ScrollReceiverGeometry::TabListMenu { session, .. } => {
                if !self
                    .presentation_authority
                    .tab_strip_states
                    .active_menu()
                    .is_some_and(|menu| menu.session() == session)
                {
                    return Some(ScrollTerminationReason::ReceiverLost);
                }
            }
        }
        None
    }

    fn suppressed_scroll_lifecycle_loss(
        &self,
        suppressed: SuppressedScrollSession,
    ) -> Option<ScrollTerminationReason> {
        if self.policy.revision() != suppressed.policy {
            return Some(ScrollTerminationReason::PolicyChanged);
        }
        if self.presentation_authority.presentation_config_revision != suppressed.config {
            return Some(ScrollTerminationReason::PresentationConfigChanged);
        }
        if self
            .presentation_authority
            .tab_strip_states
            .popup_requirement()
            .revision()
            != suppressed.popup_routing
        {
            return Some(ScrollTerminationReason::PopupRoutingChanged);
        }
        suppressed
            .endpoint
            .and_then(|endpoint| self.scroll_endpoint_lifecycle_loss(endpoint))
    }

    fn scroll_endpoint_lifecycle_loss(
        &self,
        endpoint: ScrollDeliveryEndpoint,
    ) -> Option<ScrollTerminationReason> {
        if self.workspace.surface(endpoint.surface()).is_none() {
            return Some(ScrollTerminationReason::SurfaceRemoved);
        }
        if !matches!(
            self.presentation_authority
                .presentation
                .retirement_status(endpoint.host()),
            Ok(PresentationHostRetirementStatus::Live)
        ) {
            return Some(ScrollTerminationReason::PresentationHostRetired);
        }
        match endpoint.binding() {
            Some(binding) => {
                let current = self.viewport.viewport(binding.surface());
                if !current.is_some_and(|record| {
                    record.binding() == binding
                        && record.coordinate_generation() == endpoint.coordinate_generation()
                        && record.has_local_coordinate_authority()
                }) {
                    return Some(ScrollTerminationReason::BindingRetired);
                }
            }
            None => {
                if self.viewport.viewport(endpoint.surface()).is_some() {
                    return Some(ScrollTerminationReason::DeliveryEndpointChanged);
                }
            }
        }
        None
    }
}

fn menu_line_extent(record: &crate::presentation::scene::TabListMenuRecord) -> Option<f64> {
    match record.rows() {
        [first, second, ..] => {
            let pitch = (second.bounds().y() - first.bounds().y()).abs();
            (pitch > 0.0 && pitch.is_finite()).then_some(pitch)
        }
        [only] => {
            let height = only.bounds().height();
            (height > 0.0 && height.is_finite()).then_some(height)
        }
        [] => None,
    }
}

pub(super) fn scroll_receiver_probe_vector(
    scroll: ScrollEdge,
) -> Option<crate::input::journal::FiniteScrollVector> {
    let delta = scroll.delta()?;
    if matches!(
        delta,
        ValidatedScrollDelta::PhysicalPixels {
            coordinates: Authority::Unknown(_),
            ..
        }
    ) {
        return None;
    }
    let modifiers = scroll.modifiers();
    if modifiers == ScrollModifiers::Unknown {
        return None;
    }
    if modifiers.is_reserved() {
        return None;
    }
    core_scroll_vector(delta.vector(), modifiers).ok()
}

fn core_scroll_vector(
    vector: crate::input::journal::FiniteScrollVector,
    modifiers: ScrollModifiers,
) -> Result<crate::input::journal::FiniteScrollVector, crate::input::journal::ScrollEdgeError> {
    if !matches!(modifiers, ScrollModifiers::Exact { shift: true, .. }) {
        return Ok(vector);
    }
    crate::input::journal::FiniteScrollVector::new(vector.x() + vector.y(), 0.0)
}

const fn scroll_session_receiver(session: ActiveScrollSession) -> Option<PresentationHitRegionId> {
    match session.disposition {
        ActiveScrollDisposition::Owned(owner) => Some(owner.receiver),
        ActiveScrollDisposition::Suppressed(_) => None,
        ActiveScrollDisposition::AwaitingProviderTerminal(terminal) => terminal.receiver,
    }
}

fn native_scroll_delivery_binding(
    edge: &PointerEdge,
) -> Option<crate::platform::viewport::WindowBinding> {
    match edge.delivery_owner() {
        Authority::Known(PointerEventDeliveryOwner::Native(binding)) => Some(binding),
        Authority::Known(_) | Authority::Unknown(_) => None,
    }
}

fn scroll_owner_probe_point(owner: ScrollOwner) -> LogicalPoint {
    let rect = owner.hit.hit().rect();
    let min = rect.min();
    let max = rect.max();
    LogicalPoint::new(
        min.x() + (max.x() - min.x()) / 2.0,
        min.y() + (max.y() - min.y()) / 2.0,
    )
    .expect("a validated hit rectangle has a finite midpoint")
}

const fn scroll_session_is_semantically_active(session: &ActiveScrollSession) -> bool {
    !matches!(
        session.disposition,
        ActiveScrollDisposition::AwaitingProviderTerminal(_)
    )
}

const fn scroll_suppressed(
    session: Option<ScrollSessionId>,
    sequence: Option<ScrollSequenceId>,
    phase: ScrollEdgePhase,
    reason: ScrollSuppressionReason,
) -> InteractionOutcome {
    InteractionOutcome::Scroll(ScrollReductionOutcome::Suppressed {
        session,
        sequence,
        phase,
        reason,
    })
}

fn scroll_invariant(cause: ReductionCause, detail: impl Into<String>) -> EngineError {
    EngineError::PointerInteractionInvariant {
        cause,
        detail: detail.into(),
    }
}

#[cfg(test)]
mod tests;
