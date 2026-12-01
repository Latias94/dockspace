//! Recovery rosters, native destruction, and root recovery anchors.

use super::*;

impl DockEngine {
    pub(in crate::engine) fn freeze_surface_recovery_batch(
        &self,
        input: InputSequence,
        actions: &[crate::platform::frame::ViewportLifecycleAction],
    ) -> Result<SurfaceRecoveryBatchContext, EngineError> {
        let active_rosters = self.freeze_destroyed_surface_rosters(input, actions)?;
        let mut targets = BTreeMap::new();
        let windows = actions
            .iter()
            .filter_map(|action| match action {
                crate::platform::frame::ViewportLifecycleAction::SurfaceDestroyed {
                    observation,
                    ..
                } => Some(observation.binding().window()),
                crate::platform::frame::ViewportLifecycleAction::RetryRecovery {
                    source_binding,
                    ..
                } => Some(source_binding.window()),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        for bound in self
            .surface_recovery
            .bound
            .values()
            .filter(|bound| windows.contains(&bound.binding.window()))
        {
            let target_surface = bound.obligation.target().host_surface();
            if let Some(facts) = self.freeze_surface_recovery_target(target_surface) {
                targets.insert(target_surface, facts);
            }
        }
        Ok(SurfaceRecoveryBatchContext {
            active_rosters,
            targets,
        })
    }

    pub(in crate::engine) fn freeze_surface_recovery_target(
        &self,
        surface: crate::ids::SurfaceId,
    ) -> Option<SurfaceRecoveryHostFacts> {
        let coordinates = self
            .viewport
            .viewport(surface)
            .filter(|record| record.is_routeable())?
            .coordinates()?;
        let ready = self.presentation_authority.scene.ready_candidate(surface)?;
        if ready.stamp().requirement().workspace_epoch() != self.version.epoch()
            || !Self::coordinate_capture_matches_current(
                ready.coordinate_capture(),
                self.viewport.viewport(surface),
                self.viewport.surface_coordinate_authority(surface),
            )
        {
            return None;
        }
        SurfaceRecoveryHostFacts::new(surface, ready.stamp(), coordinates, ready.plan().bounds())
            .ok()
    }

    fn freeze_destroyed_surface_rosters(
        &self,
        input: InputSequence,
        actions: &[crate::platform::frame::ViewportLifecycleAction],
    ) -> Result<BTreeMap<crate::ids::SurfaceId, SurfaceRosterDisposition>, EngineError> {
        let mut rosters = BTreeMap::new();
        let mut frozen_windows = BTreeSet::new();
        let coordinates = actions
            .iter()
            .filter_map(|action| match action {
                crate::platform::frame::ViewportLifecycleAction::SurfaceDestroyed {
                    binding,
                    source_coordinates,
                    ..
                } => Some((*binding, *source_coordinates)),
                _ => None,
            })
            .collect::<BTreeMap<_, _>>();
        for action in actions {
            let crate::platform::frame::ViewportLifecycleAction::SurfaceDestroyed {
                observation,
                ..
            } = action
            else {
                continue;
            };
            let binding = observation.binding();
            if !frozen_windows.insert(binding.window()) {
                continue;
            }
            let window_bindings = self.native_window_recovery_bindings(binding.window());
            for binding in window_bindings {
                let surface = binding.surface();
                if self.workspace.surface(surface).is_none() {
                    continue;
                }
                let mut roster = self
                    .capture_surface_roster_with_coordinates(
                        surface,
                        coordinates.get(&binding).copied().flatten().or_else(|| {
                            self.viewport.registry().placement_record(binding).and_then(
                                crate::platform::registry::ViewportRecord::recovery_coordinates,
                            )
                        }),
                    )
                    .map_err(|source| EngineError::SurfaceRoster { input, source })?;
                let _ = self.freeze_surface_roster_minimums(&mut roster);
                rosters.insert(surface, roster);
            }
        }
        Ok(rosters)
    }

    pub(in crate::engine) fn capture_surface_roster(
        &self,
        surface: crate::ids::SurfaceId,
    ) -> Result<SurfaceRosterDisposition, SurfaceRosterCaptureError> {
        let source_coordinates = self
            .viewport
            .viewport(surface)
            .and_then(crate::platform::registry::ViewportRecord::recovery_coordinates);
        self.capture_surface_roster_with_coordinates(surface, source_coordinates)
    }

    fn capture_surface_roster_with_coordinates(
        &self,
        surface: crate::ids::SurfaceId,
        source_coordinates: Option<RecoveryCoordinateSnapshot>,
    ) -> Result<SurfaceRosterDisposition, SurfaceRosterCaptureError> {
        SurfaceRosterDisposition::capture(&self.workspace, surface, source_coordinates)
    }

    pub(super) fn freeze_surface_roster_minimums(
        &self,
        roster: &mut SurfaceRosterDisposition,
    ) -> bool {
        if roster.has_contained_minimum_authority() {
            return true;
        }
        let Some(ready) = self
            .presentation_authority
            .scene
            .ready_candidate(roster.surface())
        else {
            return false;
        };
        if ready.stamp().requirement().workspace_epoch() != self.version.epoch() {
            return false;
        }
        if let Some(coordinates) = roster.source_coordinates() {
            // Minimum measurements belong to the last local scene, independently
            // of the historical desktop projection used to place recovered roots.
            let source = coordinates.content();
            let (local, destroyed) = match self.viewport.viewport(roster.surface()) {
                Some(record) if record.binding() == source.binding() => {
                    let Some(local) = record.coordinates() else {
                        return false;
                    };
                    (
                        local,
                        record.lifecycle()
                            == crate::platform::registry::ViewportLifecycle::Destroyed,
                    )
                }
                Some(_) => return false,
                None => (source, false),
            };
            if !matches!(
                ready.coordinate_capture(),
                SurfaceCoordinateCapture::NativeReady { coordinates: captured, .. }
                    if captured.same_projection_authority(local)
                        // Destruction revokes the placement's live generation without
                        // changing the geometry which measured its recovery minimums.
                        || destroyed
                            && captured.with_generation(local.coordinate_generation()).same_projection_authority(local)
            ) {
                return false;
            }
        }
        roster.freeze_contained_minimums(ready.stamp(), ready.plan().contained_minimums())
    }

    pub(super) fn native_window_recovery_bindings(
        &self,
        window: crate::platform::viewport::WindowBinding,
    ) -> Vec<ViewportBinding> {
        self.viewport
            .registry()
            .bindings_for_window(window)
            .chain(
                self.surface_recovery
                    .bound
                    .values()
                    .filter(|bound| {
                        bound.binding.window() == window
                            && self
                                .surface_recovery
                                .state
                                .pending(bound.binding.surface())
                                .is_some()
                    })
                    .map(|bound| bound.binding),
            )
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// A physical destruction either recovers every hosted child surface or
    /// leaves every source roster pending. No sibling graph is published alone.
    pub(super) fn reduce_destroyed_window_recovery(
        &mut self,
        input: InputSequence,
        window: crate::platform::viewport::WindowBinding,
        action_barrier: &BTreeMap<SurfaceId, SurfaceRosterDisposition>,
        targets: &BTreeMap<SurfaceId, SurfaceRecoveryHostFacts>,
        events: &mut Vec<WorkspaceEvent>,
    ) -> Result<bool, EngineError> {
        let bindings = self.native_window_recovery_bindings(window);
        if bindings.len() < 2 {
            return Ok(false);
        }
        let external_root = self
            .viewport
            .registry()
            .window(window)
            .is_some_and(|record| record.role() == ViewportRole::Root);
        if external_root {
            for binding in bindings {
                self.complete_destroyed_surface(input, binding)?;
            }
            return Ok(true);
        }
        if bindings.iter().any(|binding| {
            self.surface_recovery
                .bound
                .get(&binding.surface())
                .is_some_and(|bound| {
                    self.viewport
                        .recovery_retry_is_suppressed(*binding, bound.obligation.id())
                })
        }) {
            return Ok(true);
        }
        let mut sources = Vec::new();
        let mut transactions = Vec::new();
        let mut blocked = None;
        for &binding in &bindings {
            let surface = binding.surface();
            if self.workspace.surface(surface).is_none() {
                continue;
            }
            let mut roster = action_barrier
                .get(&surface)
                .or_else(|| self.surface_recovery.state.pending(surface))
                .cloned()
                .ok_or(EngineError::MissingSurfaceRoster { input, surface })?;
            let _ = self.freeze_surface_roster_minimums(&mut roster);
            let obligation = self
                .surface_recovery
                .bound
                .get(&surface)
                .filter(|bound| bound.binding == binding)
                .map(|bound| bound.obligation.clone());
            let transaction = obligation.as_ref().and_then(|obligation| {
                if obligation.authority_domain() != self.authority_domain
                    || Self::recovery_policy_request(
                        &self.workspace,
                        surface,
                        obligation.request().host_surface(),
                    )
                    .as_ref()
                        != Ok(obligation.request())
                {
                    blocked.get_or_insert(SurfaceRecoveryBlockedReason::ObligationMismatch);
                    return None;
                }
                let host = obligation.target().host_surface();
                let Some(facts) = targets.get(&host) else {
                    blocked.get_or_insert(SurfaceRecoveryBlockedReason::HostAuthorityUnavailable {
                        surface: host,
                    });
                    return None;
                };
                match roster.compile_recovery_transaction(
                    &self.workspace,
                    obligation.target(),
                    *facts,
                ) {
                    Ok(transaction) => Some(transaction),
                    Err(source) => {
                        blocked.get_or_insert(SurfaceRecoveryBlockedReason::Compile(source));
                        None
                    }
                }
            });
            if obligation.is_none() {
                blocked.get_or_insert(SurfaceRecoveryBlockedReason::ObligationMismatch);
            }
            if let Some(transaction) = transaction {
                transactions.push(transaction);
            }
            sources.push((binding, roster, obligation));
        }
        if blocked.is_none() {
            let programs = transactions.iter().collect::<Vec<_>>();
            match crate::graph::operation::prepare_surface_recovery_transactions(
                &self.workspace,
                &programs,
            ) {
                Ok(prepared) => {
                    let (candidate, report) = prepared.into_parts();
                    let excluded = bindings
                        .iter()
                        .map(|binding| binding.surface())
                        .collect::<BTreeSet<_>>();
                    if excluded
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
                        blocked = Some(SurfaceRecoveryBlockedReason::ProgramRejected);
                    } else {
                        match self.stage_workspace_publication_with_authority(
                            candidate,
                            &self.policy,
                            WorkspacePublicationAuthority::WindowRecoveryCommit { window },
                        ) {
                            Ok(publication) => {
                                self.publish_workspace(publication);
                                self.reconcile_viewport_focus_authority();
                                if report.changed() {
                                    self.advance_revision(input)?;
                                }
                                events.extend(report.into_outcomes().into_iter().map(|outcome| {
                                    WorkspaceEvent::new(
                                        input,
                                        self.version,
                                        WorkspaceEventKind::CommandCommitted(outcome),
                                    )
                                }));
                                for binding in bindings {
                                    if self.viewport.recovery_pending(binding.surface()).is_some() {
                                        self.viewport
                                            .complete_pending_recovery(binding.surface())
                                            .map_err(|source| EngineError::Viewport {
                                                input,
                                                source,
                                            })?;
                                    } else if self
                                        .viewport
                                        .registry()
                                        .placement_record(binding)
                                        .is_some()
                                    {
                                        self.complete_destroyed_surface(input, binding)?;
                                    }
                                    self.surface_recovery
                                        .state
                                        .complete_pending(binding.surface());
                                }
                                return Ok(true);
                            }
                            Err(source) if source.is_expected_rejection() => {
                                blocked = Some(SurfaceRecoveryBlockedReason::ProgramRejected)
                            }
                            Err(source) => {
                                return Err(EngineError::Command {
                                    input,
                                    source: TransactionError::Command { index: 0, source },
                                });
                            }
                        }
                    }
                }
                Err(source) if source.is_expected_rejection() => {
                    blocked = Some(SurfaceRecoveryBlockedReason::ProgramRejected)
                }
                Err(source) => return Err(EngineError::Command { input, source }),
            }
        }
        let reason = blocked.unwrap_or(SurfaceRecoveryBlockedReason::ProgramRejected);
        for (binding, roster, obligation) in sources {
            if let Some(obligation) = obligation {
                self.viewport
                    .defer_destroyed_surface_recovery(binding, obligation.id())
                    .map_err(|source| EngineError::Viewport { input, source })?;
            }
            if !self.surface_recovery.state.defer(roster.clone())
                && !self.surface_recovery.state.update_pending_roster(roster)
            {
                return Err(EngineError::ConflictingSurfaceRecovery {
                    input,
                    surface: binding.surface(),
                });
            }
            self.surface_recovery
                .state
                .mark_blocked(binding.surface(), reason.clone());
        }
        Ok(true)
    }

    pub(super) fn reduce_destroyed_surface(
        &mut self,
        input: InputSequence,
        _focus_causal: FocusCausalStamp,
        binding: crate::platform::viewport::ViewportBinding,
        _activations: &mut Vec<ActivationStart>,
        context: &mut DestroyedSurfaceContext<'_>,
    ) -> Result<(), EngineError> {
        let surface = binding.surface();
        if self.workspace.surface(surface).is_none() {
            self.complete_destroyed_surface(input, binding)?;
            self.surface_recovery.state.complete_pending(surface);
            if self
                .surface_recovery
                .bound
                .get(&surface)
                .is_some_and(|bound| bound.binding == binding)
            {
                self.surface_recovery.bound.remove(&surface);
            }
            return Ok(());
        }

        // Until a CloseCoordinator proof selects a prepared surface plan, destruction is
        // unplanned. Root windows retain their logical roster; child windows recover the complete
        // roster through the explicit contained recovery plan supplied at registration.
        let Some(bound) = self
            .surface_recovery
            .bound
            .get(&surface)
            .filter(|bound| bound.binding == binding)
            .cloned()
        else {
            self.complete_destroyed_surface(input, binding)?;
            return Ok(());
        };
        let recovery_obligation = bound.obligation.id();
        let obligation = bound.obligation;
        let roster = context
            .roster
            .ok_or(EngineError::MissingSurfaceRoster { input, surface })?;
        let current_request = Self::recovery_policy_request(
            &self.workspace,
            surface,
            obligation.request().host_surface(),
        );
        let application = if obligation.authority_domain() != self.authority_domain
            || current_request.as_ref() != Ok(obligation.request())
        {
            ObligatedSurfaceRecoveryApplication::Blocked(
                SurfaceRecoveryBlockedReason::ObligationMismatch,
            )
        } else {
            let recovery_target = obligation.target();
            self.apply_obligated_surface_recovery(
                input,
                roster,
                &obligation,
                SurfaceRecoveryTargetContext::new(
                    context.action_barrier,
                    context
                        .recovery_targets
                        .get(&recovery_target.host_surface()),
                ),
                context.events,
            )?
        };
        if matches!(application, ObligatedSurfaceRecoveryApplication::Applied)
            && self.workspace.surface(surface).is_none()
        {
            self.complete_destroyed_surface(input, binding)?;
            self.surface_recovery.state.complete_pending(surface);
        } else if let ObligatedSurfaceRecoveryApplication::Blocked(reason) = application {
            self.viewport
                .defer_destroyed_surface_recovery(binding, recovery_obligation)
                .map_err(|source| EngineError::Viewport { input, source })?;
            if !self.surface_recovery.state.defer(roster.clone()) {
                return Err(EngineError::ConflictingSurfaceRecovery { input, surface });
            }
            self.surface_recovery.state.mark_blocked(surface, reason);
        }
        Ok(())
    }

    pub(super) fn complete_destroyed_surface(
        &mut self,
        input: InputSequence,
        binding: crate::platform::viewport::ViewportBinding,
    ) -> Result<(), EngineError> {
        self.viewport
            .complete_destroyed_surface(binding)
            .map_err(|source| EngineError::Viewport { input, source })?;
        let _ = self.viewport_focus.clear_binding(binding);
        if self.workspace.surface(binding.surface()).is_none() {
            let _ = self.viewport_focus.clear_surface(binding.surface());
        }
        Ok(())
    }

    pub(super) fn apply_obligated_surface_recovery(
        &mut self,
        input: InputSequence,
        roster: &SurfaceRosterDisposition,
        obligation: &SurfaceRecoveryObligation,
        context: SurfaceRecoveryTargetContext<'_>,
        events: &mut Vec<WorkspaceEvent>,
    ) -> Result<ObligatedSurfaceRecoveryApplication, EngineError> {
        let recovery_target = obligation.target();
        let Some(target_facts) = context.target_facts else {
            return Ok(ObligatedSurfaceRecoveryApplication::Blocked(
                SurfaceRecoveryBlockedReason::HostAuthorityUnavailable {
                    surface: recovery_target.host_surface(),
                },
            ));
        };
        let transaction = match roster.compile_recovery_transaction(
            &self.workspace,
            recovery_target,
            *target_facts,
        ) {
            Ok(transaction) => transaction,
            Err(source) => {
                return Ok(ObligatedSurfaceRecoveryApplication::Blocked(
                    SurfaceRecoveryBlockedReason::Compile(source),
                ));
            }
        };
        let applied = self.apply_surface_roster_transaction(
            input,
            roster,
            &transaction,
            None,
            context.action_barrier,
            events,
            WorkspacePublicationAuthority::RecoveryCommit {
                source_surface: roster.surface(),
                obligation: obligation.id(),
            },
        )?;
        Ok(if applied {
            ObligatedSurfaceRecoveryApplication::Applied
        } else {
            ObligatedSurfaceRecoveryApplication::Blocked(
                SurfaceRecoveryBlockedReason::ProgramRejected,
            )
        })
    }

    pub(in crate::engine) fn apply_surface_roster_transaction(
        &mut self,
        input: InputSequence,
        roster: &SurfaceRosterDisposition,
        transaction: &SurfaceRecoveryTransaction,
        selection: Option<CandidatePaneSelection>,
        action_barrier: &BTreeMap<crate::ids::SurfaceId, SurfaceRosterDisposition>,
        events: &mut Vec<WorkspaceEvent>,
        publication_authority: WorkspacePublicationAuthority,
    ) -> Result<bool, EngineError> {
        let prepared = match crate::graph::operation::prepare_surface_recovery_transaction(
            &self.workspace,
            transaction,
        ) {
            Ok(prepared) => prepared,
            Err(source) if source.is_expected_rejection() => return Ok(false),
            Err(source) => return Err(EngineError::Command { input, source }),
        };
        let (mut candidate, report) = prepared.into_parts();
        let mut changed = report.changed();
        let mut outcomes = report.into_outcomes();
        if let Some(selection) = selection {
            let Some(source) =
                Self::capture_surface_item_source(&candidate, selection.surface, selection.item)
            else {
                return Ok(false);
            };
            let selection_outcome = match crate::graph::operation::apply_owned_draft_command(
                &mut candidate,
                &self.policy,
                &WorkspaceCommand::SelectItem { source },
            ) {
                Ok(outcome) => outcome,
                Err(TransactionError::Command { source, .. }) if source.is_expected_rejection() => {
                    return Ok(false);
                }
                Err(source) => return Err(EngineError::Command { input, source }),
            };
            changed |= candidate != *self.workspace;
            outcomes.push(selection_outcome);
        }
        if candidate.surface(roster.surface()).is_some()
            || self
                .first_workspace_publication_mismatch(
                    &candidate,
                    Some(action_barrier),
                    Some(roster.surface()),
                )
                .is_some()
        {
            return Ok(false);
        }

        let publication = match self.stage_workspace_publication_with_authority(
            candidate,
            &self.policy,
            publication_authority,
        ) {
            Ok(publication) => publication,
            Err(source) if source.is_expected_rejection() => return Ok(false),
            Err(source) => {
                return Err(EngineError::Command {
                    input,
                    source: TransactionError::Command { index: 0, source },
                });
            }
        };
        self.publish_workspace(publication);
        self.reconcile_viewport_focus_authority();
        if changed {
            self.advance_revision(input)?;
            events.extend(outcomes.into_iter().map(|outcome| {
                WorkspaceEvent::new(
                    input,
                    self.version,
                    WorkspaceEventKind::CommandCommitted(outcome),
                )
            }));
        }
        Ok(true)
    }

    pub(in crate::engine) fn issue_root_recovery_anchors(
        &mut self,
        input: InputSequence,
        surfaces: impl IntoIterator<Item = crate::ids::SurfaceId>,
    ) -> Result<(), EngineError> {
        for surface in surfaces {
            if self.surface_recovery.anchors.contains_key(&surface) {
                continue;
            }
            let id = self
                .surface_recovery
                .last_anchor
                .checked_next()
                .ok_or(EngineError::RootRecoveryAnchorExhausted { input })?;
            self.surface_recovery.last_anchor = id;
            self.surface_recovery.anchors.insert(
                surface,
                RootRecoveryAnchor::new(self.authority_domain, id, surface),
            );
        }
        Ok(())
    }

    pub(super) fn issue_admitted_root_recovery_anchors(
        &mut self,
        input: InputSequence,
    ) -> Result<(), EngineError> {
        let surfaces = self
            .viewport
            .registry()
            .records()
            .filter_map(|(surface, record)| {
                (record.role() == ViewportRole::Root
                    && record.admission() == ViewportAdmission::Admitted
                    && self.workspace.surface(surface).is_some())
                .then_some(surface)
            })
            .collect::<Vec<_>>();
        self.issue_root_recovery_anchors(input, surfaces)
    }
}
