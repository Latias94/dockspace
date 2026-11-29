//! Provider, pointer, and presentation-host lifecycle operations.

use super::*;

impl DockEngine {
    /// Creates one core-owned lease for an independent presentation host.
    ///
    /// The lease remains valid across reducer ticks and binds future
    /// presentation streams to this exact engine authority domain. It is not a
    /// native-window handle and cannot be reconstructed from an adapter
    /// context or viewport token.
    ///
    /// # Errors
    ///
    /// Returns a typed engine error only if the engine-local host identity
    /// counter cannot advance without wrapping.
    pub fn create_presentation_host(&mut self) -> Result<PresentationHostLease, EngineError> {
        self.presentation_authority
            .presentation
            .create_host()
            .map_err(presentation_ledger_error)
    }

    /// Atomically enrolls the sole native platform and joined pointer provider.
    ///
    /// The returned non-cloneable recorder is the only constructor of the
    /// provider's cross-lane capture order. Neither underlying provider becomes
    /// visible if any part of enrollment fails.
    #[cfg(test)]
    pub fn create_backend_ingress_provider(
        &mut self,
        presentation_host: PresentationHostLease,
        pointer_committed_through: PointerEdgeSequence,
    ) -> Result<BackendIngressRecorder, EngineError> {
        self.create_backend_ingress_provider_initialized(
            presentation_host,
            pointer_committed_through,
            |_| Ok(()),
        )
    }

    /// Initializes recorder storage and initial facts before publishing either provider.
    /// An initializer error discards the entire enrollment candidate.
    pub(crate) fn create_backend_ingress_provider_initialized(
        &mut self,
        presentation_host: PresentationHostLease,
        pointer_committed_through: PointerEdgeSequence,

        initialize: impl FnOnce(&mut BackendIngressRecorder) -> Result<(), BackendIngressError>,
    ) -> Result<BackendIngressRecorder, EngineError> {
        if let Some(provider) = self.pointer_ingress.journal.abandoned_host_local_provider() {
            return Err(EngineError::HostLocalPointerProviderAbandoned { provider });
        }
        let mut candidate = self.candidate();
        candidate
            .presentation_authority
            .presentation
            .validate_lease(presentation_host)
            .map_err(presentation_ledger_error)?;
        let platform = candidate
            .viewport
            .create_platform_provider()
            .map_err(|source| platform_enrollment_error(candidate.last_input, source))?;
        let pointer = candidate
            .pointer_ingress
            .journal
            .create_provider(
                PointerProviderScope::NativeJoined(presentation_host),
                pointer_committed_through,
            )
            .map_err(|source| EngineError::PointerJournal { source })?;
        let mut recorder = candidate
            .pointer_ingress
            .backend
            .enroll(
                platform,
                pointer,
                presentation_host,
                pointer_committed_through,
            )
            .map_err(|source| EngineError::BackendIngress { source })?;
        initialize(&mut recorder).map_err(|source| EngineError::BackendIngress { source })?;
        self.publish_candidate(candidate);
        Ok(recorder)
    }

    /// Returns the active joined native provider pair, when enrolled.
    #[must_use]
    pub const fn backend_ingress_provider(&self) -> Option<BackendIngressLease> {
        self.pointer_ingress.backend.active()
    }

    /// Returns the last backend ordinal published by a complete host frame.
    #[must_use]
    pub const fn backend_ingress_committed_through(&self) -> BackendIngressOrdinal {
        self.pointer_ingress.backend.committed_through()
    }

    /// Returns an exact provider-bound proof suitable for recorder prefix reclamation.
    #[must_use]
    pub fn backend_ingress_commit_watermark(&self) -> Option<BackendIngressCommitWatermark> {
        self.pointer_ingress.backend.commit_watermark()
    }

    /// Atomically settles one recorder-reclaimed prefix and its binding quiescence facts.
    ///
    /// The affine receipt proves that the sole backend recorder reclaimed only a
    /// core-committed prefix. Every binding named by that prefix must still have
    /// a terminal-binding guard owned by the same platform provider. A failed
    /// validation publishes nothing and leaves the receipt available for an
    /// exact retry. Retired endpoint streams remain allocated while core still
    /// retains their emissions, for example during cleanup of a staging child
    /// that borrowed the predecessor root's presentation.
    ///
    /// # Errors
    ///
    /// Returns an error when the receipt is consumed, belongs to another active
    /// backend, no longer ends at the exact core commit boundary, names a
    /// binding guard that is absent or owned by another platform provider, or
    /// references a presentation stream with unsettled output.
    pub fn settle_backend_ingress_prefix_retirement(
        &mut self,
        receipt: &mut BackendIngressPrefixRetirementReceipt,
    ) -> Result<Vec<ViewportBinding>, EngineError> {
        let mut candidate = self.candidate();
        candidate
            .pointer_ingress
            .backend
            .commit_prefix_retirement(receipt)
            .map_err(|source| EngineError::BackendIngress { source })?;
        let lease = receipt.lease().ok_or(EngineError::BackendIngress {
            source: BackendIngressError::PrefixRetirementReceiptConsumed,
        })?;
        let provider = lease.platform_provider();
        let presentation_host = lease.presentation_host();
        let retained_streams = candidate.retained_presentation_streams();
        for binding in receipt.binding_quiescences() {
            candidate
                .viewport
                .compact_quiesced_terminal_binding_guard(*binding, provider)
                .map_err(|source| EngineError::Viewport {
                    input: candidate.last_input,
                    source,
                })?;
            let streams = candidate
                .presentation_authority
                .presentation
                .retire_native_binding_streams_for_quiescence(presentation_host, *binding)
                .map_err(presentation_ledger_error)?;
            for stream in streams {
                let quiescence = candidate
                    .presentation_authority
                    .presentation
                    .prepare_stream_quiescence(presentation_host, stream)
                    .map_err(presentation_ledger_error)?;
                // Host quiescence retires the endpoint independently of the
                // core resource that may still borrow one of its emissions.
                // Ordinary presentation reclamation compacts the stream once
                // the exact staging cleanup releases that remaining reference.
                if retained_streams.contains(&stream) {
                    continue;
                }
                candidate
                    .presentation_authority
                    .presentation
                    .compact_quiesced_retiring_stream(quiescence, &retained_streams)
                    .map_err(presentation_ledger_error)?;
            }
        }
        candidate.advance_runtime_retention_revision()?;
        let bindings = receipt
            .consume()
            .map_err(|source| EngineError::BackendIngress { source })?;
        self.publish_candidate(candidate);
        Ok(bindings)
    }

    /// Records one renderer-neutral presentation fact in the active backend order.
    ///
    /// The recorder's presentation host is core-bound at provider enrollment.
    /// Callers supply only a core-issued stream entry and cannot redirect it to
    /// another host or a superseded backend lifetime.
    pub fn record_backend_presentation_observation(
        &self,
        recorder: &mut BackendIngressRecorder,
        entry: HostPresentationObservationEntry,
    ) -> Result<BackendIngressOrdinal, EngineError> {
        let expected =
            self.pointer_ingress
                .backend
                .active()
                .ok_or(EngineError::BackendIngress {
                    source: BackendIngressError::ProviderUnavailable,
                })?;
        let submitted = recorder.lease();
        if submitted != expected {
            return Err(EngineError::BackendIngress {
                source: BackendIngressError::ProviderLeaseMismatch {
                    expected,
                    submitted,
                },
            });
        }
        self.presentation_authority
            .presentation
            .validate_observation_entry(expected.presentation_host(), entry)
            .map_err(presentation_ledger_error)?;
        recorder
            .record_presentation_observation(entry)
            .map_err(|source| EngineError::BackendIngress { source })
    }

    /// Enrolls the sole live platform observation provider for this engine.
    ///
    /// The returned opaque lease must accompany native platform ingress. A
    /// delayed callback holding an older lease cannot regain authority after
    /// replacement or retirement.
    #[cfg(test)]
    pub fn create_platform_provider(&mut self) -> Result<PlatformObservationLease, EngineError> {
        self.viewport
            .create_platform_provider()
            .map_err(|source| platform_enrollment_error(self.last_input, source))
    }

    /// Returns the sole currently enrolled platform provider, when present.
    #[must_use]
    pub const fn platform_provider(&self) -> Option<PlatformObservationLease> {
        self.viewport.platform_provider()
    }

    /// Starts replacement after consuming the exact joined ingress producer.
    ///
    /// The affine drain receipt proves that the predecessor cannot mint another backend or
    /// pointer record. Any previously cloned batch remains replay-safe but loses authority in the
    /// same candidate which creates the replacement ticket.
    #[cfg(test)]
    pub fn begin_backend_ingress_provider_replacement(
        &mut self,
        drained: &mut crate::input::ingress::BackendIngressDrainReceipt,
    ) -> Result<BackendIngressProviderReplacementStart, EngineError> {
        let (mut candidate, platform_ticket, transition) =
            self.prepare_joined_backend_provider_replacement(drained)?;
        let ticket = candidate
            .pointer_ingress
            .backend
            .reserve_replacement(platform_ticket, drained)
            .map_err(|source| EngineError::BackendIngress { source })?;
        self.publish_candidate(candidate);
        Ok(BackendIngressProviderReplacementStart::new(
            ticket, transition,
        ))
    }

    /// Reissues a joined replacement ticket from the core-owned handoff state.
    ///
    /// The predecessor recorder was already consumed when the handoff began;
    /// dropping an adapter ticket therefore cannot strand the engine. The
    /// returned ticket is still guarded by the exact pending platform ticket,
    /// provider lease, and persisted drain watermark.
    #[cfg(test)]
    pub fn reissue_backend_ingress_provider_replacement(
        &mut self,
    ) -> Result<BackendIngressProviderReplacementTicket, EngineError> {
        let mut candidate = self.candidate();
        let ticket = candidate
            .pointer_ingress
            .backend
            .reissue_replacement_ticket()
            .map_err(|source| EngineError::BackendIngress { source })?;
        let (authority_domain, handoff, generation, monitor) =
            ticket.authority().ok_or(EngineError::BackendIngress {
                source: BackendIngressError::ProviderReplacementTicketConsumed,
            })?;
        let platform_ticket = candidate
            .pointer_ingress
            .backend
            .replacement_state(authority_domain, handoff, generation, monitor)
            .map_err(|source| EngineError::BackendIngress { source })?
            .platform();
        let pending = candidate
            .viewport
            .pending_platform_provider_replacement()
            .ok_or(EngineError::BackendIngress {
                source: BackendIngressError::ProviderReplacementNotPending,
            })?;
        if pending != platform_ticket {
            return Err(EngineError::BackendIngress {
                source: BackendIngressError::UnknownReplacementTicket,
            });
        }
        candidate.advance_runtime_retention_revision()?;
        self.publish_candidate(candidate);
        Ok(ticket)
    }

    /// Abandons the pending joined handoff and returns the engine to an
    /// explicitly unenrolled provider state.
    ///
    /// The predecessor remains permanently revoked, the reserved successor is
    /// never activated, and the drain proof captured at begin is used to
    /// compact predecessor retention. A later enrollment therefore receives a
    /// fresh platform and pointer incarnation instead of reviving either side
    /// of the abandoned handoff.
    #[cfg(test)]
    pub fn abort_backend_ingress_provider_replacement(
        &mut self,
    ) -> Result<EngineTransition, EngineError> {
        let before = self.version;
        let before_viewport_focus = self.viewport_focus.clone();
        let mut candidate = self.candidate();
        let replacement = candidate
            .pointer_ingress
            .backend
            .pending_replacement_state()
            .map_err(|source| EngineError::BackendIngress { source })?;
        let predecessor = replacement.predecessor();
        let drain = replacement.drain_receipt();

        candidate
            .viewport
            .abort_platform_provider_replacement(replacement.platform())
            .map_err(|source| EngineError::Viewport {
                input: candidate.last_input,
                source,
            })?;
        let _ = candidate
            .viewport
            .compact_quiesced_terminal_binding_guards(predecessor.platform_provider());
        let _ = candidate
            .viewport
            .compact_quiesced_backend_effect_provider(&drain);
        candidate
            .pointer_ingress
            .journal
            .compact_quiesced_backend(&drain)
            .map_err(|source| EngineError::PointerJournal { source })?;
        candidate
            .pointer_ingress
            .backend
            .abort_replacement(replacement.handoff())
            .map_err(|source| EngineError::BackendIngress { source })?;
        candidate.advance_runtime_retention_revision()?;

        let tick = candidate
            .last_reducer_tick
            .checked_next()
            .ok_or(EngineError::ReducerTickExhausted)?;
        candidate.last_reducer_tick = tick;
        let platform_effects = candidate
            .viewport
            .try_take_new_effects()
            .map_err(|source| EngineError::Viewport {
                input: candidate.last_input,
                source,
            })?;
        debug_assert!(platform_effects.is_empty());
        let focus_delta = FocusDelta::between(
            &before_viewport_focus,
            &candidate.viewport_focus,
            self.viewport.effects(),
            candidate.viewport.effects(),
            &[],
        );
        candidate.ensure_native_create_settlements_reported()?;
        let transition = EngineTransition::new(EngineTransitionParts {
            authority_domain: candidate.authority_domain,
            tick,
            before,
            after: candidate.version,
            reduced: Vec::new(),
            reduced_pointer_edges: Vec::new(),
            events: Vec::new(),
            interaction_events: Vec::new(),
            platform_effects,
            focus_delta,
            presentation_observations: Vec::new(),
            presentation_emissions: Vec::new(),
            presentation_dispositions: Vec::new(),
            surface_contributions: Vec::new(),
            surface_scene_deltas: Vec::new(),
            published_state_changed: true,
        });
        self.publish_candidate(candidate);
        Ok(transition)
    }

    /// Reaps an abandoned joined handoff after every live ticket for its
    /// current generation has disappeared.
    ///
    /// Ticket absence is used only to decide whether recovery work may begin;
    /// predecessor quiescence still comes from the drain proof stored by core
    /// when replacement started.
    #[cfg(test)]
    pub fn reap_abandoned_backend_ingress_provider_replacement(
        &mut self,
    ) -> Result<Option<EngineTransition>, EngineError> {
        if !self.pointer_ingress.backend.replacement_ticket_abandoned() {
            return Ok(None);
        }
        self.abort_backend_ingress_provider_replacement().map(Some)
    }

    #[cfg(test)]
    fn prepare_joined_backend_provider_replacement(
        &self,
        drained_backend: &crate::input::ingress::BackendIngressDrainReceipt,
    ) -> Result<(DockEngine, PlatformProviderReservation, EngineTransition), EngineError> {
        drained_backend
            .validate_active()
            .map_err(|source| EngineError::BackendIngress { source })?;
        let drained_ingress = drained_backend.lease();
        let provider = drained_ingress.platform_provider();
        match self.pointer_ingress.backend.active() {
            Some(active) if active != drained_ingress => {
                return Err(EngineError::BackendIngress {
                    source: BackendIngressError::ProviderLeaseMismatch {
                        expected: active,
                        submitted: drained_ingress,
                    },
                });
            }
            None => {
                return Err(EngineError::BackendIngress {
                    source: BackendIngressError::ProviderUnavailable,
                });
            }
            Some(_) => {}
        }
        let committed = self.pointer_ingress.backend.committed_through();
        if drained_backend.recorded_through() < committed {
            return Err(EngineError::BackendIngress {
                source: BackendIngressError::CommittedWatermarkAhead {
                    committed,
                    recorded: drained_backend.recorded_through(),
                },
            });
        }

        let before = self.version;
        let before_viewport = self.viewport.clone();
        let before_viewport_focus = self.viewport_focus.clone();
        let mut candidate = self.candidate();
        let tick = candidate
            .last_reducer_tick
            .checked_next()
            .ok_or(EngineError::ReducerTickExhausted)?;
        candidate.last_reducer_tick = tick;
        let cause = ReductionCause::PlatformProviderReplacement { tick, provider };
        let mut interaction_events = Vec::new();

        candidate
            .pointer_ingress
            .backend
            .revoke(drained_ingress)
            .map_err(|source| EngineError::BackendIngress { source })?;

        if let Some(pointer_provider) = candidate
            .pointer_ingress
            .journal
            .active_lease()
            .filter(|lease| *lease == drained_ingress.pointer_provider())
        {
            candidate
                .pointer_ingress
                .journal
                .retire_provider(pointer_provider)
                .map_err(|source| EngineError::PointerJournal { source })?;
            candidate.cancel_retired_pointer_owner(
                cause,
                pointer_provider,
                InteractionCancelReason::PointerProviderRetired,
                &mut interaction_events,
            )?;
        }

        let mut events = Vec::new();
        let ticket =
            candidate.report_reduction(&mut events, &mut interaction_events, |engine, _, _| {
                engine
                    .viewport
                    .begin_platform_provider_replacement(provider)
                    .map_err(|source| EngineError::Viewport {
                        input: engine.last_input,
                        source,
                    })
            })?;
        let _ = candidate
            .viewport_focus
            .revoke_platform_provider_authority();

        let native_close_plans = candidate
            .close
            .active_plans()
            .filter_map(|plan| {
                candidate
                    .close
                    .native_edge(plan.request())
                    .map(|_| (plan.request(), plan.authority()))
            })
            .collect::<Vec<_>>();
        for (request, authority) in native_close_plans {
            let _ = candidate
                .close
                .mark_native_edge_indeterminate(request, authority);
        }

        let invalidated_scene_authorities = candidate.invalidate_changed_surface_scene_authority();
        candidate.demote_invalidated_surface_scenes(
            candidate.last_input,
            &invalidated_scene_authorities,
        )?;
        let _ = candidate.cancel_revoked_presentation_caused(cause, &mut interaction_events)?;
        candidate.reconcile_viewport_focus_authority();
        candidate.settle_retired_presentation_hosts()?;

        let platform_effects = candidate
            .viewport
            .try_take_new_effects()
            .map_err(|source| EngineError::Viewport {
                input: candidate.last_input,
                source,
            })?;
        debug_assert!(platform_effects.is_empty());
        let focus_delta = FocusDelta::between(
            &before_viewport_focus,
            &candidate.viewport_focus,
            before_viewport.effects(),
            candidate.viewport.effects(),
            &[],
        );
        let surface_scene_deltas = Self::surface_scene_deltas(self, &candidate);
        candidate.ensure_native_create_settlements_reported()?;
        let transition = EngineTransition::new(EngineTransitionParts {
            authority_domain: candidate.authority_domain,
            tick,
            before,
            after: candidate.version,
            reduced: Vec::new(),
            reduced_pointer_edges: Vec::new(),
            events,
            interaction_events,
            platform_effects,
            focus_delta,
            presentation_observations: Vec::new(),
            presentation_emissions: Vec::new(),
            presentation_dispositions: Vec::new(),
            surface_contributions: Vec::new(),
            surface_scene_deltas,
            published_state_changed: true,
        });
        Ok((candidate, ticket, transition))
    }

    /// Activates a platform successor together with a fresh joined native pointer and
    /// joined backend-order namespace in one atomic authority update.
    ///
    /// The successor pointer watermark is derived from the consumed predecessor recorder rather
    /// than supplied by the caller. The replacement host is explicit so a runtime can recover
    /// when the predecessor presentation host retires during handoff. The affine ticket remains
    /// reusable after every failure and becomes consumed only after the complete successor
    /// authority publishes. The same candidate compacts its detailed retired pointer tombstone
    /// only after that producer-quiescence proof is validated.
    #[cfg(test)]
    pub fn finish_backend_ingress_provider_replacement(
        &mut self,
        ticket: &mut BackendIngressProviderReplacementTicket,
        presentation_host: PresentationHostLease,
    ) -> Result<BackendIngressRecorder, EngineError> {
        let mut candidate = self.candidate();
        let (authority_domain, handoff, generation, monitor) =
            ticket.authority().ok_or(EngineError::BackendIngress {
                source: BackendIngressError::ProviderReplacementTicketConsumed,
            })?;
        let replacement = candidate
            .pointer_ingress
            .backend
            .replacement_state(authority_domain, handoff, generation, monitor)
            .map_err(|source| EngineError::BackendIngress { source })?;
        let platform_ticket = replacement.platform();
        let predecessor = replacement.predecessor();
        let predecessor_drain = replacement.drain_receipt();
        candidate
            .presentation_authority
            .presentation
            .validate_lease(presentation_host)
            .map_err(presentation_ledger_error)?;
        let platform = candidate
            .viewport
            .finish_platform_provider_replacement(platform_ticket)
            .map_err(|source| EngineError::Viewport {
                input: candidate.last_input,
                source,
            })?;
        let _ = candidate
            .viewport
            .compact_quiesced_terminal_binding_guards(predecessor.platform_provider());
        let _ = candidate
            .viewport
            .compact_quiesced_backend_effect_provider(&predecessor_drain);
        candidate
            .pointer_ingress
            .journal
            .compact_quiesced_backend(&predecessor_drain)
            .map_err(|source| EngineError::PointerJournal { source })?;
        let pointer_committed_through = replacement.pointer_through();
        let pointer = candidate
            .pointer_ingress
            .journal
            .create_provider(
                PointerProviderScope::NativeJoined(presentation_host),
                pointer_committed_through,
            )
            .map_err(|source| EngineError::PointerJournal { source })?;
        let recorder = candidate
            .pointer_ingress
            .backend
            .enroll(
                platform,
                pointer,
                presentation_host,
                pointer_committed_through,
            )
            .map_err(|source| EngineError::BackendIngress { source })?;
        candidate
            .pointer_ingress
            .backend
            .complete_replacement(authority_domain, handoff, generation, monitor)
            .map_err(|source| EngineError::BackendIngress { source })?;
        let consumed = ticket.consume();
        debug_assert!(consumed);
        self.publish_candidate(candidate);
        Ok(recorder)
    }

    /// Enrolls a desktop reducer fixture without adding a second transport journal.
    #[cfg(test)]
    pub(crate) fn create_test_native_pointer_provider(
        &mut self,
        host: PresentationHostLease,
        committed_through: PointerEdgeSequence,
    ) -> Result<PointerInputLease, EngineError> {
        let scope = PointerProviderScope::NativeJoined(host);
        self.validate_pointer_provider_scope(scope)?;
        self.pointer_ingress
            .journal
            .create_provider(scope, committed_through)
            .map_err(|source| EngineError::PointerJournal { source })
    }

    /// Creates one affine pointer producer for a presentation host.
    ///
    /// Enrollment validates only the host lease. Each edge's presented routes
    /// are validated independently, so removing one surface does not retire
    /// the host's producer.
    pub(crate) fn create_host_local_pointer_provider(
        &mut self,
        host: PresentationHostLease,
        committed_through: PointerEdgeSequence,
    ) -> Result<HostLocalPointerProvider, EngineError> {
        if let Some(provider) = self.pointer_ingress.journal.abandoned_host_local_provider() {
            return Err(EngineError::HostLocalPointerProviderAbandoned { provider });
        }
        let scope = PointerProviderScope::HostLocal(host);
        self.validate_pointer_provider_scope(scope)?;
        let lease = self
            .pointer_ingress
            .journal
            .create_provider(scope, committed_through)
            .map_err(|source| EngineError::PointerJournal { source })?;
        let provider = HostLocalPointerProvider::new(lease, committed_through);
        self.pointer_ingress
            .journal
            .bind_host_local_producer(lease, provider.monitor());
        Ok(provider)
    }

    /// Returns the current sole pointer provider, if the runtime has enrolled
    /// one.
    #[must_use]
    pub const fn pointer_provider(&self) -> Option<PointerInputLease> {
        self.pointer_ingress.journal.active_lease()
    }

    /// Returns the active provider's scope-relative aggregate button authority.
    ///
    /// A newly created or retired provider reports `Unknown`. Only a complete
    /// checkpoint can establish that all buttons are released.
    #[must_use]
    #[cfg(test)]
    pub fn pointer_button_authority(&self) -> crate::input::journal::AnyButtonDownAuthority {
        self.pointer_ingress.journal.button_authority()
    }

    /// Permanently retires the exact native pointer provider used by a test.
    ///
    /// Retirement, exact-owner gesture cancellation, drag-route cleanup, and
    /// the durable lease tombstone publish in one reducer boundary. A retired
    /// lease cannot submit another journal or reuse a receiver candidate.
    /// Local producers must drain and use
    /// [`Self::retire_quiesced_host_local_pointer_provider`].
    #[doc(hidden)]
    #[cfg(test)]
    pub fn retire_pointer_provider(
        &mut self,
        provider: PointerInputLease,
    ) -> Result<EngineTransition, EngineError> {
        if provider.scope().is_local() {
            return Err(EngineError::HostLocalPointerProducerRequired);
        }
        let before = self.version;
        let effect_boundary = self.viewport.latest_effect_id();
        let mut candidate = self.candidate();
        let tick = candidate
            .last_reducer_tick
            .checked_next()
            .ok_or(EngineError::ReducerTickExhausted)?;
        candidate.last_reducer_tick = tick;
        if let Some(ingress) = candidate
            .pointer_ingress
            .backend
            .active()
            .filter(|ingress| ingress.pointer_provider() == provider)
        {
            candidate
                .pointer_ingress
                .backend
                .revoke(ingress)
                .map_err(|source| EngineError::BackendIngress { source })?;
        }
        candidate
            .pointer_ingress
            .journal
            .retire_provider(provider)
            .map_err(|source| EngineError::PointerJournal { source })?;

        let cause = ReductionCause::PointerProviderRetirement { tick, provider };
        let mut interaction_events = Vec::new();
        candidate.cancel_retired_pointer_owner(
            cause,
            provider,
            InteractionCancelReason::PointerProviderRetired,
            &mut interaction_events,
        )?;
        let platform_effects = candidate
            .viewport
            .try_take_new_effects_after(effect_boundary)
            .map_err(|source| EngineError::Viewport {
                input: candidate.last_input,
                source,
            })?;
        candidate
            .record_emitted_native_surface_close_effects(candidate.last_input, &platform_effects)?;
        let focus_delta = FocusDelta::between(
            &self.viewport_focus,
            &candidate.viewport_focus,
            self.viewport.effects(),
            candidate.viewport.effects(),
            &[],
        );
        candidate.ensure_native_create_settlements_reported()?;
        let transition = EngineTransition::new(EngineTransitionParts {
            authority_domain: candidate.authority_domain,
            tick,
            before,
            after: candidate.version,
            reduced: Vec::new(),
            reduced_pointer_edges: Vec::new(),
            events: Vec::new(),
            interaction_events,
            platform_effects,
            focus_delta,
            presentation_observations: Vec::new(),
            presentation_emissions: Vec::new(),
            presentation_dispositions: Vec::new(),
            surface_contributions: Vec::new(),
            surface_scene_deltas: Vec::new(),
            published_state_changed: true,
        });
        self.publish_candidate(candidate);
        Ok(transition)
    }

    /// Retires and compacts one host-local pointer provider after its sole
    /// producer has stopped.
    ///
    /// The receipt remains retryable on every rejected candidate. Successful
    /// publication consumes it only after the core validates the exact lease
    /// and final committed watermark.
    pub fn retire_quiesced_host_local_pointer_provider(
        &mut self,
        receipt: &mut HostLocalPointerDrainReceipt,
    ) -> Result<HostLocalPointerRetirementOutcome, EngineError> {
        let provider = receipt.lease();
        let effect_boundary = self.viewport.latest_effect_id();
        let mut candidate = self.candidate();
        let disposition = candidate
            .pointer_ingress
            .journal
            .retire_quiesced_host_local(receipt)
            .map_err(|source| EngineError::PointerJournal { source })?;
        candidate.advance_runtime_retention_revision()?;

        if disposition == HostLocalPointerQuiescenceDisposition::CompactedPreviouslyRetired {
            let consumed = receipt.consume();
            debug_assert!(consumed, "validated host-local drain proof is affine");
            self.publish_candidate(candidate);
            return Ok(HostLocalPointerRetirementOutcome::compacted_previously_retired());
        }

        let (candidate, outcome) = self.prepare_host_local_pointer_retirement_candidate(
            candidate,
            provider,
            effect_boundary,
        )?;
        let consumed = receipt.consume();
        debug_assert!(consumed, "validated host-local drain proof is affine");
        self.publish_candidate(candidate);
        Ok(outcome)
    }

    /// Reclaims one host-local lane or tombstone after every producer-side
    /// owner vanished.
    ///
    /// A live provider, an in-flight frame guard, and a drain receipt all retain
    /// the same producer state. Reclamation is therefore admitted only when the
    /// core's weak monitor proves that none of those capabilities still exist.
    /// Active authority is retired first; later calls compact abandoned
    /// detailed tombstones without manufacturing another reducer transition.
    ///
    /// # Errors
    ///
    /// Returns a lifecycle error without mutation if local cancellation would
    /// create platform or focus obligations.
    #[cfg(test)]
    pub fn reap_abandoned_host_local_pointer_provider(
        &mut self,
    ) -> Result<Option<HostLocalPointerRetirementOutcome>, EngineError> {
        if let Some(provider) = self.pointer_ingress.journal.abandoned_host_local_provider() {
            let effect_boundary = self.viewport.latest_effect_id();
            let mut candidate = self.candidate();
            candidate
                .pointer_ingress
                .journal
                .retire_abandoned_active_host_local(provider)
                .map_err(|source| EngineError::PointerJournal { source })?;
            candidate.advance_runtime_retention_revision()?;
            let (candidate, outcome) = self.prepare_host_local_pointer_retirement_candidate(
                candidate,
                provider,
                effect_boundary,
            )?;
            self.publish_candidate(candidate);
            return Ok(Some(outcome));
        }
        let Some(provider) = self
            .pointer_ingress
            .journal
            .abandoned_retired_host_local_provider()
        else {
            return Ok(None);
        };
        let mut candidate = self.candidate();
        candidate
            .pointer_ingress
            .journal
            .compact_abandoned_retired_host_local(provider)
            .map_err(|source| EngineError::PointerJournal { source })?;
        candidate.advance_runtime_retention_revision()?;
        self.publish_candidate(candidate);
        Ok(Some(
            HostLocalPointerRetirementOutcome::compacted_previously_retired(),
        ))
    }

    fn prepare_host_local_pointer_retirement_candidate(
        &self,
        mut candidate: Self,
        provider: PointerInputLease,
        effect_boundary: EffectId,
    ) -> Result<(Self, HostLocalPointerRetirementOutcome), EngineError> {
        let tick = candidate
            .last_reducer_tick
            .checked_next()
            .ok_or(EngineError::ReducerTickExhausted)?;
        candidate.last_reducer_tick = tick;
        let cause = ReductionCause::PointerProviderRetirement { tick, provider };
        let mut interaction_events = Vec::new();
        candidate.cancel_retired_pointer_owner(
            cause,
            provider,
            InteractionCancelReason::PointerProviderRetired,
            &mut interaction_events,
        )?;
        let platform_effects = candidate
            .viewport
            .try_take_new_effects_after(effect_boundary)
            .map_err(|source| EngineError::Viewport {
                input: candidate.last_input,
                source,
            })?;
        let focus_delta = FocusDelta::between(
            &self.viewport_focus,
            &candidate.viewport_focus,
            self.viewport.effects(),
            candidate.viewport.effects(),
            &[],
        );
        if !platform_effects.is_empty() || !focus_delta.is_empty() {
            return Err(EngineError::HostLocalPointerRetirementExternalObligation {
                platform_effect_count: platform_effects.len(),
                focus_changed: !focus_delta.is_empty(),
            });
        }
        Ok((
            candidate,
            HostLocalPointerRetirementOutcome::retired_active(interaction_events),
        ))
    }

    pub(super) fn validate_pointer_provider_scope(
        &self,
        scope: PointerProviderScope,
    ) -> Result<(), EngineError> {
        self.presentation_authority
            .presentation
            .validate_lease(scope.host())
            .map_err(presentation_ledger_error)
    }

    pub(super) fn reconcile_pointer_provider_scope(
        &mut self,
        cause: ReductionCause,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<Option<PointerInputLease>, EngineError> {
        let Some(provider) = self.pointer_ingress.journal.active_lease() else {
            return Ok(None);
        };
        if self
            .validate_pointer_provider_scope(provider.scope())
            .is_ok()
        {
            return Ok(None);
        }

        // The lease was valid when this engine minted it, so any later scope
        // rejection is a lifecycle revocation rather than malformed adapter
        // input. Publish the tombstone in the same candidate that changed the
        // presentation-host authority.
        self.pointer_ingress
            .journal
            .retire_provider(provider)
            .map_err(|source| EngineError::PointerJournal { source })?;
        self.cancel_retired_pointer_owner(
            cause,
            provider,
            InteractionCancelReason::PointerProviderRetired,
            interaction_events,
        )?;
        Ok(Some(provider))
    }
}

fn platform_enrollment_error(
    input: InputSequence,
    source: ViewportCoordinatorError,
) -> EngineError {
    match source {
        ViewportCoordinatorError::PlatformProvider(source) => {
            EngineError::PlatformProvider { source }
        }
        source => EngineError::Viewport { input, source },
    }
}

#[cfg(test)]
mod host_local_tests {
    use super::*;
    use crate::graph::{RootRecord, SurfacePresentation};

    fn engine() -> DockEngine {
        let mut builder = Workspace::builder();
        let tabs = builder.insert_node(Node::tabs([ItemId::new(1)]));
        builder.set_root(RootId::new(1), RootRecord::new(tabs).with_central(tabs));
        builder.set_surface(
            SurfaceId::new(1),
            SurfacePresentation::with_main(RootId::new(1)),
        );
        DockEngine::new(builder.build().expect("workspace"), DockPolicy::default()).expect("engine")
    }

    #[test]
    fn native_joined_enrollment_publishes_all_lanes_atomically() {
        let mut engine = engine();
        let host = engine.create_presentation_host().expect("joined host");
        let scope = PointerProviderScope::NativeJoined(host);
        let before = engine.version();
        assert!(matches!(
            engine.create_backend_ingress_provider_initialized(
                host,
                PointerEdgeSequence::new(0),
                |_| Err(BackendIngressError::OrdinalExhausted),
            ),
            Err(EngineError::BackendIngress {
                source: BackendIngressError::OrdinalExhausted
            })
        ));
        assert_eq!(engine.version(), before);
        assert_eq!(engine.pointer_provider(), None);
        assert_eq!(engine.platform_provider(), None);
        assert_eq!(engine.backend_ingress_provider(), None);
        let recorder = engine
            .create_backend_ingress_provider(host, PointerEdgeSequence::new(0))
            .expect("joined enrollment");
        assert_eq!(
            engine.pointer_provider(),
            Some(recorder.lease().pointer_provider())
        );
        assert_eq!(engine.pointer_provider().expect("pointer").scope(), scope);
        assert_eq!(scope.host(), host);
        assert!(!scope.is_local());
    }

    #[test]
    fn native_joined_replacement_freezes_the_successor_host() {
        let mut engine = engine();
        let host = engine.create_presentation_host().expect("predecessor host");
        let recorder = engine
            .create_backend_ingress_provider(host, PointerEdgeSequence::new(4))
            .expect("joined predecessor");
        let predecessor = recorder.lease().pointer_provider();
        let mut drained = recorder.drain();
        let (mut ticket, _) = engine
            .begin_backend_ingress_provider_replacement(&mut drained)
            .expect("begin replacement")
            .into_parts();
        let successor_host = engine.create_presentation_host().expect("successor host");
        let successor = engine
            .finish_backend_ingress_provider_replacement(&mut ticket, successor_host)
            .expect("joined successor");
        let pointer = successor.lease().pointer_provider();
        assert_ne!(pointer, predecessor);
        assert_eq!(
            pointer.scope(),
            PointerProviderScope::NativeJoined(successor_host)
        );
        assert_eq!(successor.lease().presentation_host(), successor_host);
        assert_eq!(engine.pointer_provider(), Some(pointer));
        assert_eq!(successor.pointer_through(), PointerEdgeSequence::new(4));
    }

    #[test]
    fn native_joined_foreign_host_rejection_preserves_both_provider_lanes() {
        let mut engine = engine();
        let mut other = self::engine();
        let foreign_host = other.create_presentation_host().expect("foreign host");
        let before = engine.version();
        assert!(
            engine
                .create_backend_ingress_provider(foreign_host, PointerEdgeSequence::new(0))
                .is_err()
        );
        assert_eq!(engine.version(), before);
        assert_eq!(engine.pointer_provider(), None);
        assert_eq!(engine.platform_provider(), None);
        assert_eq!(engine.backend_ingress_provider(), None);
        assert!(
            engine
                .validate_pointer_provider_scope(PointerProviderScope::NativeJoined(foreign_host))
                .is_err()
        );
    }

    #[test]
    fn host_local_enrollment_needs_no_surface_stream_and_retirement_is_affine() {
        let mut engine = engine();
        let host = engine.create_presentation_host().expect("host");
        let scope = PointerProviderScope::HostLocal(host);
        let producer = engine
            .create_host_local_pointer_provider(host, PointerEdgeSequence::new(0))
            .expect("host-local producer");
        let lease = producer.lease();
        assert!(engine.validate_pointer_provider_scope(scope).is_ok());
        assert!(matches!(
            engine.retire_pointer_provider(lease),
            Err(EngineError::HostLocalPointerProducerRequired)
        ));
        let mut receipt = producer.drain().expect("drain");
        let _ = engine
            .retire_quiesced_host_local_pointer_provider(&mut receipt)
            .expect("retire");
        assert!(receipt.is_consumed());
        assert_eq!(engine.pointer_provider(), None);
    }

    #[test]
    fn host_local_foreign_host_rejection_preserves_enrollment() {
        let mut engine = engine();
        let mut other = self::engine();
        let foreign_host = other.create_presentation_host().expect("foreign host");
        assert!(
            engine
                .create_host_local_pointer_provider(foreign_host, PointerEdgeSequence::new(0))
                .is_err()
        );
        assert_eq!(engine.pointer_provider(), None);
        let host = engine.create_presentation_host().expect("local host");
        let producer = engine
            .create_host_local_pointer_provider(host, PointerEdgeSequence::new(0))
            .expect("local producer");
        drop(producer);
        assert!(
            engine
                .reap_abandoned_host_local_pointer_provider()
                .expect("reap")
                .is_some()
        );
        assert_eq!(engine.pointer_provider(), None);
    }

    #[test]
    fn host_local_host_retirement_revokes_and_compacts_the_provider() {
        let mut engine = engine();
        let host = engine.create_presentation_host().expect("host");
        let producer = engine
            .create_host_local_pointer_provider(host, PointerEdgeSequence::new(0))
            .expect("host-local producer");
        let provider = producer.lease();
        let tick = ReducerTickId::new(1);
        engine
            .presentation_authority
            .presentation
            .retire_host(
                host,
                tick,
                PresentationHostRetirementReason::ExplicitShutdown,
            )
            .expect("host retirement");
        assert!(
            engine
                .validate_pointer_provider_scope(provider.scope())
                .is_err()
        );
        let retired = engine
            .reconcile_pointer_provider_scope(
                ReductionCause::PointerProviderRetirement { tick, provider },
                &mut Vec::new(),
            )
            .expect("scope reconciliation");
        assert_eq!(retired, Some(provider));
        let mut receipt = producer.drain().expect("drain revoked producer");
        let outcome = engine
            .retire_quiesced_host_local_pointer_provider(&mut receipt)
            .expect("compact revoked provider");
        assert_eq!(
            outcome.disposition(),
            crate::input::journal::HostLocalPointerRetirementDisposition::CompactedPreviouslyRetired,
        );
        assert!(receipt.is_consumed());
        assert!(
            engine
                .create_host_local_pointer_provider(host, PointerEdgeSequence::new(0))
                .is_err()
        );
    }
}
