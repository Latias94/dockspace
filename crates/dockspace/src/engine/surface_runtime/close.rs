//! Native close proof and prepared close settlement.

use super::*;

impl DockEngine {
    pub(super) fn settle_cleared_native_surface_close(
        &mut self,
        input: InputSequence,
        provider: PlatformObservationLease,
        requested: WindowCloseObservation,
        observation: WindowCloseObservation,
    ) -> Result<(), EngineError> {
        let edge = NativeCloseEdge::from_authoritative_requested(
            self.authority_domain,
            requested.binding(),
            requested.generation(),
            requested.inventory_generation(),
        );
        let binding = edge.binding();
        let Some(request) = self.close.surface_request_for_edge(edge) else {
            return Ok(());
        };
        let authority = self.close_authority();
        let _ = self.close.request_cancel(request, authority);
        let settled = match observation.acknowledged_effect() {
            CloseEffectAcknowledgement::Known(frontier) => {
                if let Some(effect) = frontier {
                    let transition = self.viewport.observe_effect_applied(
                        provider,
                        effect,
                        binding,
                        observation.inventory_generation(),
                    );
                    if !matches!(
                        transition,
                        EffectTransition::Applied | EffectTransition::Duplicate
                    ) {
                        let _ = self
                            .close
                            .mark_native_edge_indeterminate(request, authority);
                        return Ok(());
                    }
                }
                let proof = CloseCancellationProof::from_authoritative_live_close_cleared(
                    request,
                    binding,
                    self.close.native_close_effect(request),
                    self.close.native_cancellation_effect(request),
                    frontier,
                    observation.generation(),
                    observation.inventory_generation(),
                );
                self.close.settle_native(
                    request,
                    authority,
                    CloseNativeSettlement::CancellationProved(proof),
                )
            }
            CloseEffectAcknowledgement::Unknown(_) => self
                .close
                .mark_native_edge_indeterminate(request, authority),
        };
        if !matches!(settled, CloseAdvanceOutcome::Advanced { .. }) {
            let _ = self
                .close
                .mark_native_edge_indeterminate(request, authority);
        } else {
            self.viewport
                .resume_after_failed_native_close(binding)
                .map_err(|source| EngineError::Viewport { input, source })?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn reduce_planned_destroyed_surface(
        &mut self,
        input: InputSequence,
        provider: PlatformObservationLease,
        focus_causal: FocusCausalStamp,
        observation: WindowCloseObservation,
        action_barrier: &BTreeMap<crate::ids::SurfaceId, SurfaceRosterDisposition>,
        activations: &mut Vec<ActivationStart>,
        events: &mut Vec<WorkspaceEvent>,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<bool, EngineError> {
        let binding = observation.binding();
        let request = match observation.acknowledged_effect() {
            CloseEffectAcknowledgement::Known(Some(effect))
                if self
                    .viewport
                    .effects()
                    .record(effect)
                    .is_some_and(|record| record.provider() == Some(provider)) =>
            {
                self.close.surface_request_for_effect(binding, effect)
            }
            CloseEffectAcknowledgement::Known(Some(_))
            | CloseEffectAcknowledgement::Known(None)
            | CloseEffectAcknowledgement::Unknown(_) => None,
        };
        let Some(request) = request else {
            self.mark_active_surface_close_plans_externally_destroyed_unproved(binding, None);
            return Ok(false);
        };
        let CloseEffectAcknowledgement::Known(Some(acknowledged_effect)) =
            observation.acknowledged_effect()
        else {
            self.mark_active_surface_close_plans_externally_destroyed_unproved(binding, None);
            return Ok(false);
        };
        let Some(prepared) = self.close.prepared(request).cloned() else {
            self.mark_active_surface_close_plans_externally_destroyed_unproved(binding, None);
            return Ok(false);
        };
        let Some(commit) = self.stage_prepared_surface_close(input, &prepared, action_barrier)?
        else {
            self.mark_active_surface_close_plans_externally_destroyed_unproved(binding, None);
            return Ok(false);
        };
        let changed = commit.candidate != *self.workspace;
        let authority = match &prepared {
            PreparedCloseOperation::Window { bindings, .. }
                if bindings
                    .iter()
                    .all(|binding| commit.candidate.surface(binding.surface()).is_none()) =>
            {
                WorkspacePublicationAuthority::WindowRecoveryCommit {
                    window: binding.window(),
                }
            }
            _ => WorkspacePublicationAuthority::Ordinary,
        };
        let publication = match self.stage_workspace_publication_with_authority(
            commit.candidate,
            &self.policy,
            authority,
        ) {
            Ok(publication) => publication,
            Err(source) if source.is_expected_rejection() => {
                self.mark_active_surface_close_plans_externally_destroyed_unproved(binding, None);
                return Ok(false);
            }
            Err(source) => {
                return Err(EngineError::Command {
                    input,
                    source: TransactionError::Command { index: 0, source },
                });
            }
        };

        // Validate on a coordinator copy. If either proof or transaction is
        // invalid, neither close phase nor workspace publication changes.
        let proof = CloseDestroyedProof::from_authoritative_destroyed(
            request,
            binding,
            observation.generation(),
            observation.inventory_generation(),
            acknowledged_effect,
        );
        let mut close = self.close.clone();
        let settlement = close.settle_native(
            request,
            self.close_authority(),
            CloseNativeSettlement::DestroyedProved(proof),
        );
        if !matches!(settlement, CloseAdvanceOutcome::Advanced { .. }) {
            self.mark_active_surface_close_plans_externally_destroyed_unproved(binding, None);
            return Ok(false);
        }

        for stale_request in close.active_surface_requests_for_binding(binding) {
            let _ = close.mark_externally_destroyed_unproved(stale_request, binding);
        }

        self.publish_workspace(publication);
        self.close = close;
        self.reconcile_viewport_focus_authority();
        if changed {
            self.advance_revision(input)?;
            self.reconcile_interaction_after_close(input, interaction_events)?;
        }
        for kind in commit.events {
            events.push(WorkspaceEvent::new(input, self.version, kind));
        }
        let bindings = match &prepared {
            PreparedCloseOperation::Window { bindings, .. } => bindings.as_slice(),
            _ => std::slice::from_ref(&binding),
        };
        for &binding in bindings {
            self.complete_destroyed_surface(input, binding)?;
            self.surface_recovery
                .state
                .complete_pending(binding.surface());
            // An exactly fulfilled close no longer owes content recovery.
            // RetainLayout keeps the surface, so publication alone cannot
            // remove this old window's obligation before a fresh registration.
            if self
                .surface_recovery
                .bound
                .get(&binding.surface())
                .is_some_and(|bound| bound.binding == binding)
            {
                self.surface_recovery.bound.remove(&binding.surface());
            }
        }

        if let Some(surface) = commit.focus_target
            && let Some(target) = self
                .viewport
                .viewport(surface)
                .filter(|record| record.can_accept_activation())
                .map(crate::platform::registry::ViewportRecord::binding)
        {
            activations.push(self.start_viewport_activation(
                ViewportActivationRequest::close_recovery(target, commit.recovery_focus, request),
                focus_causal,
                events,
            )?);
        }
        Ok(true)
    }

    fn mark_active_surface_close_plans_externally_destroyed_unproved(
        &mut self,
        binding: crate::platform::viewport::ViewportBinding,
        except: Option<CloseRequestId>,
    ) {
        for request in self.close.active_surface_requests_for_binding(binding) {
            if Some(request) != except {
                let _ = self
                    .close
                    .mark_externally_destroyed_unproved(request, binding);
            }
        }
    }

    pub(super) fn stage_prepared_surface_close(
        &self,
        input: InputSequence,
        prepared: &PreparedCloseOperation,
        action_barrier: &BTreeMap<crate::ids::SurfaceId, SurfaceRosterDisposition>,
    ) -> Result<Option<PreparedSurfaceCloseCommit>, EngineError> {
        match prepared {
            PreparedCloseOperation::Content(_) => Ok(None),
            PreparedCloseOperation::Window {
                bindings,
                operations,
            } => {
                if !self.native_close_roster_is_current(bindings)
                    || operations.len() != bindings.len()
                {
                    return Ok(None);
                }
                let mut content = Vec::new();
                let mut recovery = Vec::new();
                let mut focus = None;
                for (binding, operation) in bindings.iter().zip(operations) {
                    let roster = match operation {
                        PreparedCloseOperation::SurfaceRetain { roster, .. } => roster,
                        PreparedCloseOperation::SurfaceContent {
                            roster, prepared, ..
                        } => {
                            content.push(prepared);
                            roster
                        }
                        PreparedCloseOperation::SurfaceRehome {
                            roster,
                            transaction,
                            recovery_focus,
                            ..
                        } => {
                            recovery.push(transaction);
                            focus.get_or_insert((transaction.target_surface(), *recovery_focus));
                            roster
                        }
                        PreparedCloseOperation::Window { .. }
                        | PreparedCloseOperation::Content(_) => return Ok(None),
                    };
                    if roster.surface() != binding.surface()
                        || !roster.matches_workspace(&self.workspace)
                    {
                        return Ok(None);
                    }
                }
                if !content.is_empty() && content.len() != operations.len()
                    || !recovery.is_empty() && recovery.len() != operations.len()
                {
                    return Ok(None);
                }
                let (candidate, events) = if !content.is_empty() {
                    match crate::graph::operation::prepare_surface_content_closes(
                        &self.workspace,
                        &self.policy,
                        &content,
                    ) {
                        Ok((candidate, outcomes)) => (
                            candidate,
                            outcomes
                                .into_iter()
                                .map(WorkspaceEventKind::CloseCommitted)
                                .collect(),
                        ),
                        Err(source) if source.is_expected_rejection() => return Ok(None),
                        Err(source) => return Err(EngineError::Command { input, source }),
                    }
                } else if !recovery.is_empty() {
                    match crate::graph::operation::prepare_surface_recovery_transactions(
                        &self.workspace,
                        &recovery,
                    ) {
                        Ok(prepared) => {
                            let (candidate, report) = prepared.into_parts();
                            (
                                candidate,
                                report
                                    .into_outcomes()
                                    .into_iter()
                                    .map(WorkspaceEventKind::CommandCommitted)
                                    .collect(),
                            )
                        }
                        Err(source) if source.is_expected_rejection() => return Ok(None),
                        Err(source) => return Err(EngineError::Command { input, source }),
                    }
                } else {
                    (self.clone_workspace_candidate(), Vec::new())
                };
                let excluded = bindings
                    .iter()
                    .map(|binding| binding.surface())
                    .collect::<BTreeSet<_>>();
                if (!content.is_empty() || !recovery.is_empty())
                    && excluded
                        .iter()
                        .any(|surface| candidate.surface(*surface).is_some())
                    || self
                        .first_workspace_publication_mismatch_excluding(
                            &candidate,
                            Some(action_barrier),
                            &excluded,
                        )
                        .is_some()
                {
                    return Ok(None);
                }
                let (focus_target, recovery_focus) = focus.map_or(
                    (
                        None,
                        PaneFocusDisposition::from_record(PanelFocusRecord::None),
                    ),
                    |(target, pane)| (Some(target), pane),
                );
                Ok(Some(PreparedSurfaceCloseCommit {
                    candidate,
                    events,
                    focus_target,
                    recovery_focus,
                }))
            }
            PreparedCloseOperation::SurfaceRetain {
                roster,
                recovery_focus,
                ..
            } => {
                if !roster.matches_workspace(&self.workspace)
                    || self
                        .first_workspace_publication_mismatch(
                            &self.workspace,
                            Some(action_barrier),
                            None,
                        )
                        .is_some()
                {
                    return Ok(None);
                }
                Ok(Some(PreparedSurfaceCloseCommit {
                    candidate: self.clone_workspace_candidate(),
                    events: Vec::new(),
                    focus_target: None,
                    recovery_focus: *recovery_focus,
                }))
            }
            PreparedCloseOperation::SurfaceRehome {
                roster,
                transaction,
                recovery_focus,
                ..
            } => {
                if !roster.matches_workspace(&self.workspace) {
                    return Ok(None);
                }
                let prepared = match crate::graph::operation::prepare_surface_recovery_transaction(
                    &self.workspace,
                    transaction,
                ) {
                    Ok(prepared) => prepared,
                    Err(source) if source.is_expected_rejection() => return Ok(None),
                    Err(source) => return Err(EngineError::Command { input, source }),
                };
                let (candidate, report) = prepared.into_parts();
                if candidate.surface(roster.surface()).is_some()
                    || self
                        .first_workspace_publication_mismatch(
                            &candidate,
                            Some(action_barrier),
                            Some(roster.surface()),
                        )
                        .is_some()
                {
                    return Ok(None);
                }
                Ok(Some(PreparedSurfaceCloseCommit {
                    candidate,
                    events: report
                        .into_outcomes()
                        .into_iter()
                        .map(WorkspaceEventKind::CommandCommitted)
                        .collect(),
                    focus_target: Some(transaction.target_surface()),
                    recovery_focus: *recovery_focus,
                }))
            }
            PreparedCloseOperation::SurfaceContent {
                roster,
                prepared,
                recovery_focus,
            } => {
                if !roster.matches_workspace(&self.workspace) {
                    return Ok(None);
                }
                let commit =
                    match prepare_surface_content_close(&self.workspace, &self.policy, prepared) {
                        Ok(commit) => commit,
                        Err(source) if source.is_expected_rejection() => return Ok(None),
                        Err(source) => return Err(EngineError::Command { input, source }),
                    };
                if commit.candidate.surface(roster.surface()).is_some()
                    || self
                        .first_workspace_publication_mismatch(
                            &commit.candidate,
                            Some(action_barrier),
                            Some(roster.surface()),
                        )
                        .is_some()
                {
                    return Ok(None);
                }
                Ok(Some(PreparedSurfaceCloseCommit {
                    candidate: commit.candidate,
                    events: vec![WorkspaceEventKind::CloseCommitted(commit.outcome)],
                    focus_target: None,
                    recovery_focus: *recovery_focus,
                }))
            }
        }
    }
}
