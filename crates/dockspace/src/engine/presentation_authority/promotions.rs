//! Reduce final presentation observations and promote exact scene authority.

use super::*;

impl DockEngine {
    pub(in crate::engine) fn reduce_presentation_observation(
        &mut self,
        cause: ReductionCause,
        presentation_host: PresentationHostLease,
        presentation_scope: &BTreeSet<HostPresentationStreamId>,
        observation: HostPresentationObservation,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<
        (
            Vec<HostPresentationObservationOutcome>,
            BTreeSet<crate::ids::SurfaceId>,
            Vec<crate::engine::event::WorkspaceEvent>,
        ),
        EngineError,
    > {
        let reduction = self
            .presentation_authority
            .presentation
            .reduce_observation(presentation_host, presentation_scope, observation)
            .map_err(presentation_ledger_error)?;
        self.apply_presentation_observation_reduction(cause, reduction, interaction_events)
    }

    pub(in crate::engine) fn reduce_presentation_observation_entry(
        &mut self,
        cause: ReductionCause,
        presentation_host: PresentationHostLease,
        entry: HostPresentationObservationEntry,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<
        (
            Vec<HostPresentationObservationOutcome>,
            BTreeSet<crate::ids::SurfaceId>,
            Vec<crate::engine::event::WorkspaceEvent>,
        ),
        EngineError,
    > {
        let reduction = self
            .presentation_authority
            .presentation
            .reduce_observation_entry(presentation_host, entry)
            .map_err(presentation_ledger_error)?;
        self.apply_presentation_observation_reduction(cause, reduction, interaction_events)
    }

    fn apply_presentation_observation_reduction(
        &mut self,
        cause: ReductionCause,
        reduction: PresentationObservationReduction,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<
        (
            Vec<HostPresentationObservationOutcome>,
            BTreeSet<crate::ids::SurfaceId>,
            Vec<crate::engine::event::WorkspaceEvent>,
        ),
        EngineError,
    > {
        let outcomes = reduction.outcomes().to_vec();
        let mut lifecycle_events = Vec::new();
        let changed_surfaces = self.report_reduction(
            &mut lifecycle_events,
            interaction_events,
            |engine, events, interaction_events| {
                engine.apply_presentation_promotions(
                    cause,
                    reduction,
                    &outcomes,
                    events,
                    interaction_events,
                )
            },
        )?;
        Ok((outcomes, changed_surfaces, lifecycle_events))
    }

    fn apply_presentation_promotions(
        &mut self,
        cause: ReductionCause,
        reduction: PresentationObservationReduction,
        outcomes: &[HostPresentationObservationOutcome],
        lifecycle_events: &mut Vec<WorkspaceEvent>,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<BTreeSet<SurfaceId>, EngineError> {
        let mut changed_surfaces = BTreeSet::new();
        let mut superseded_pending_output = None;
        let invalidated_streams = outcomes
            .iter()
            .filter_map(|outcome| match outcome {
                HostPresentationObservationOutcome::CapturedUnknown { stream, .. }
                | HostPresentationObservationOutcome::Retired {
                    stream,
                    promotion_eligible: false,
                    presented: Authority::Known(Some(_)) | Authority::Unknown(_),
                    ..
                } => Some(*stream),
                HostPresentationObservationOutcome::NoUpdate { .. }
                | HostPresentationObservationOutcome::Retired {
                    promotion_eligible: true,
                    ..
                }
                | HostPresentationObservationOutcome::Retired {
                    presented: Authority::Known(None),
                    ..
                }
                | HostPresentationObservationOutcome::Rejected { .. } => None,
            })
            .collect::<BTreeSet<_>>();
        let withdrawn_first_live_streams = outcomes
            .iter()
            .filter_map(|outcome| match outcome {
                HostPresentationObservationOutcome::CapturedUnknown { stream, .. }
                | HostPresentationObservationOutcome::Retired {
                    stream,
                    promotion_eligible: false,
                    ..
                }
                | HostPresentationObservationOutcome::Retired {
                    stream,
                    presented: Authority::Known(None),
                    ..
                } => Some(*stream),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        self.native_admission
            .revoke_observed_streams(&withdrawn_first_live_streams);
        changed_surfaces.extend(
            self.invalidate_interaction_authority_for_current_streams(&invalidated_streams),
        );
        for promotion in reduction.promotions() {
            let HostPresentationOutputPayload::Paint {
                scene: ticket,
                interaction,
                coordinate_generation,
            } = promotion.payload()
            else {
                continue;
            };
            let promotion_stream = BTreeSet::from([promotion.stream()]);
            let exact_first_live_projection = self
                .scene()
                .native_first_live_projection(ticket.surface())
                .is_some_and(|stamp| {
                    promotion.endpoint() == HostPresentationEndpoint::Native(stamp.binding)
                        && self.native_first_live_projection_is_current(stamp)
                        && self
                            .scene()
                            .ready_candidate(ticket.surface())
                            .is_some_and(|candidate| candidate.output_ticket() == ticket)
                });
            if !exact_first_live_projection
                && promotion.scene().is_some_and(|output| {
                    !self.presented_layering_is_current(output.plan())
                        || !self.presented_transient_geometry_is_current(output.plan())
                })
            {
                changed_surfaces.extend(
                    self.invalidate_interaction_authority_for_current_streams(&promotion_stream),
                );
                continue;
            }
            let capture = promotion
                .scene()
                .map(|scene| scene.coordinate_capture())
                .or_else(|| {
                    self.presentation_authority
                        .scene
                        .retained_output_capture(ticket)
                        .ok()
                });
            let Some(capture) = capture else {
                changed_surfaces.extend(
                    self.invalidate_interaction_authority_for_current_streams(&promotion_stream),
                );
                continue;
            };
            if presentation_endpoint_from_capture(capture) != promotion.endpoint()
                || !Self::coordinate_capture_matches_current(
                    capture,
                    self.viewport.viewport(ticket.surface()),
                    self.viewport.surface_coordinate_authority(ticket.surface()),
                )
            {
                changed_surfaces.extend(
                    self.invalidate_interaction_authority_for_current_streams(&promotion_stream),
                );
                continue;
            }
            if capture.authority_generation() != coordinate_generation {
                changed_surfaces.extend(
                    self.invalidate_interaction_authority_for_current_streams(&promotion_stream),
                );
                continue;
            }
            if let Some(output) = promotion.scene()
                && self
                    .presentation_authority
                    .scene
                    .retain_emitted_scene(output)
                    .is_err()
            {
                changed_surfaces.extend(
                    self.invalidate_interaction_authority_for_current_streams(&promotion_stream),
                );
                continue;
            }
            let authority = PresentedSurfaceAuthority::mint_observed(
                ticket,
                promotion.stream(),
                promotion.key(),
                promotion.endpoint(),
                coordinate_generation,
            );
            let awaiting_window_first_live = if let HostPresentationEndpoint::Native(binding) =
                promotion.endpoint()
            {
                self.viewport
                    .viewport(binding.surface())
                    .is_some_and(|record| {
                        record.admission() == crate::platform::registry::ViewportAdmission::Pending
                    })
            } else {
                false
            };
            if awaiting_window_first_live
                && !self
                    .native_first_live_output_requires_follow_up(ticket, promotion.endpoint())?
            {
                continue;
            }
            let mut authorities = if awaiting_window_first_live {
                if self.scene().validate_observed_authority(authority).is_err() {
                    continue;
                }
                let Some(authorities) = self.observe_native_first_live_window(authority) else {
                    continue;
                };
                authorities
            } else {
                vec![authority]
            };
            // A prospective topology owner goes first. Its popup/source checks
            // must finish before any sibling authority is accepted.
            authorities.sort_by_key(|authority| {
                self.scene()
                    .native_first_live_projection(authority.surface())
                    .is_none()
            });
            let mut accepted_member = false;
            for authority in authorities {
                let member_ticket = authority.ticket();
                if let Some(stamp) = self
                    .scene()
                    .native_first_live_projection(member_ticket.surface())
                {
                    if self.scene().validate_observed_authority(authority).is_err()
                        || !self.commit_native_first_live_projection(
                            stamp,
                            authority,
                            cause,
                            lifecycle_events,
                            interaction_events,
                            &mut changed_surfaces,
                        )?
                    {
                        if accepted_member {
                            return Err(EngineError::ReductionCauseInvariant {
                                detail: "first-live window roster changed after committing a member",
                            });
                        }
                        break;
                    }
                    accepted_member = true;
                } else {
                    let member_capture = if member_ticket == ticket {
                        capture
                    } else {
                        self.scene().retained_output_capture(member_ticket).map_err(|_| {
                            EngineError::ReductionCauseInvariant {
                                detail: "validated first-live roster lost its retained coordinate capture",
                            }
                        })?
                    };
                    match self
                        .presentation_authority
                        .scene
                        .accept_observed_authority(authority)
                    {
                        Ok(changed) => {
                            self.admit_first_live_native_output(
                                member_ticket,
                                member_capture,
                                lifecycle_events,
                            )?;
                            changed_surfaces.extend(changed);
                            accepted_member = true;
                        }
                        Err(_) => {
                            if awaiting_window_first_live {
                                return Err(EngineError::ReductionCauseInvariant {
                                    detail: "a validated first-live window roster lost a member before publication",
                                });
                            }
                            changed_surfaces.extend(
                                self.invalidate_interaction_authority_for_current_streams(
                                    &promotion_stream,
                                ),
                            );
                            break;
                        }
                    }
                }
            }
            let current_presentation = self
                .interaction_authority(ticket.surface())
                .is_some_and(|authority| authority.emission() == promotion.key());
            if let Some(pending) = self.pending_mutation.as_mut().filter(|pending| {
                pending.surface() == ticket.surface() && pending.matches_interaction(interaction)
            }) {
                // A native release awaiting source authority must see the cue
                // on the current candidate, even if an older output had its token.
                let native_release = pending.drag_release().is_some_and(|release| {
                    matches!(
                        release.release_decision,
                        PreviewDecision::Publish {
                            visual: PreviewVisual::Native { .. },
                            ..
                        }
                    )
                });
                let candidate = self
                    .presentation_authority
                    .scene
                    .ready_candidate(ticket.surface());
                if !native_release
                    || (current_presentation
                        && candidate.is_some_and(|candidate| candidate.output_ticket() == ticket))
                {
                    pending
                        .presentation_mut()
                        .observe_presented(promotion.key());
                } else if current_presentation
                    && candidate.is_some_and(|candidate| {
                        candidate.stamp().revision() > ticket.scene_stamp().revision()
                    })
                {
                    superseded_pending_output = Some(promotion.key());
                }
            }
            if let Some(token) = interaction.drag_preview()
                && current_presentation
            {
                self.interaction
                    .observe_presented_preview(ticket.scene_stamp(), token);
            }
            if let Some(token) = interaction.contained_transform_preview() {
                self.interaction
                    .observe_presented_contained_transform_preview(ticket.surface(), token);
            }
        }
        if let Some(pending) = self.pending_mutation.as_mut() {
            pending
                .presentation_mut()
                .retire_prefixes(outcomes, superseded_pending_output);
        }
        Ok(changed_surfaces)
    }

    #[cfg(test)]
    pub(in crate::engine) fn observe_pending_mutation_host_retirement(
        &mut self,
        retired_outputs: &BTreeSet<HostFrameKey>,
    ) {
        if let Some(pending) = self.pending_mutation.as_mut() {
            pending.presentation_mut().retire_keys(retired_outputs);
        }
    }

    fn invalidate_interaction_authority_for_current_streams(
        &mut self,
        streams: &BTreeSet<HostPresentationStreamId>,
    ) -> BTreeSet<SurfaceId> {
        let current_surfaces = streams
            .iter()
            .filter_map(|stream| {
                self.presentation_authority
                    .presentation
                    .active_surface_for_stream(*stream)
            })
            .collect::<BTreeSet<_>>();
        self.presentation_authority
            .scene
            .invalidate_interaction_authority_for_current_streams(streams, &current_surfaces)
    }
}
