//! Native surface creation, cancellation, and viewport registration.

use super::*;

impl DockEngine {
    pub(in crate::engine) fn reduce_queued_native_surface_create(
        &mut self,
        input: InputSequence,
        expected: WorkspaceVersion,
        surface: SurfaceId,
    ) -> Result<InputOutcome, EngineError> {
        let Some(initial) = self.viewport.queued_native_surface(surface).cloned() else {
            return Ok(InputOutcome::NativeSurfaceCreateRejected {
                surface,
                reason: crate::model::DockspaceActionRejection::Conflict,
            });
        };
        if initial.status != crate::platform::frame::QueuedInitialSurfaceStatus::Waiting
            || !self.viewport.queued_native_surface_can_advance(&initial)
        {
            return Ok(InputOutcome::NativeSurfaceCreateRejected {
                surface,
                reason: crate::model::DockspaceActionRejection::NativeUnavailable,
            });
        }
        let saved_placement = initial.request.placement;
        let placement = crate::platform::coordinates::select_native_work_area(
            saved_placement,
            self.viewport.work_areas().map(|(_, area)| area),
        )
        .filter(|(_, intersects)| !intersects)
        .and_then(|(area, _)| {
            crate::platform::coordinates::clamp_physical_rect(saved_placement, area.bounds()).ok()
        })
        .unwrap_or(saved_placement);
        let outcome = self.reduce_native_surface_create(
            input,
            expected,
            surface,
            initial.request.recovery_host,
            placement,
        )?;
        if let InputOutcome::NativeSurfaceCreateRejected { reason, .. } = outcome {
            self.viewport
                .stop_queued_native_surface(
                    surface,
                    crate::platform::frame::QueuedInitialSurfaceStatus::Rejected(reason),
                )
                .map_err(|source| EngineError::Viewport { input, source })?;
        }
        Ok(match outcome {
            InputOutcome::NativeSurfaceCreateRequested { binding } => {
                InputOutcome::NativeSurfaceCreateAdvanced { binding }
            }
            other => other,
        })
    }

    pub(in crate::engine) fn reduce_native_surface_cancellation(
        &mut self,
        input: InputSequence,
        expected: WorkspaceVersion,
        binding: crate::platform::viewport::ViewportBinding,
    ) -> Result<InputOutcome, EngineError> {
        if expected != self.version {
            return Ok(InputOutcome::StaleRejected {
                expected,
                accepted_base: self.version,
            });
        }
        let changed = self
            .viewport
            .cancel_initial_native_surface(binding)
            .map_err(|source| EngineError::Viewport { input, source })?;
        if changed {
            self.discard_native_first_live_barrier(binding);
            self.invalidate_surface_coordinate_scene(binding.surface())
                .map_err(|source| Self::scene_revision_error(input, source))?;
            self.rebuild_presentation_requirements(input)?;
        }
        Ok(InputOutcome::NativeSurfaceCreateCancelled { binding, changed })
    }

    pub(in crate::engine) fn reduce_native_surface_create(
        &mut self,
        input: InputSequence,
        expected: WorkspaceVersion,
        surface: SurfaceId,
        recovery_host: SurfaceId,
        placement: crate::geometry::PhysicalRect,
    ) -> Result<InputOutcome, EngineError> {
        use crate::model::DockspaceActionRejection as Rejection;
        use crate::policy::{
            DockPayloadKind, DockPayloadPolicyFacts, DockPresentationPolicyRequest,
            DockPresentationTarget,
        };

        if expected != self.version {
            return Ok(InputOutcome::StaleRejected {
                expected,
                accepted_base: self.version,
            });
        }
        let reject = |reason| InputOutcome::NativeSurfaceCreateRejected { surface, reason };
        let queued = self.viewport.queued_native_surface(surface);
        if let Some(initial) = queued {
            if initial.request.recovery_host != recovery_host
                || !self.viewport.queued_native_surface_can_advance(initial)
                || !self
                    .surface_recovery
                    .state
                    .pending(surface)
                    .is_some_and(|roster| roster.matches_workspace(&self.workspace))
            {
                return Ok(reject(Rejection::NativeUnavailable));
            }
        }
        if self.policy.policy().arrangement_locked()
            || self
                .policy
                .check_tear_off(TearOffPresentation::Native)
                .is_err()
        {
            return Ok(reject(Rejection::PolicyDenied));
        }
        if placement.width() <= 0.0
            || placement.height() <= 0.0
            || !self
                .viewport
                .native_exact_placement_create_capability()
                .is_supported()
        {
            return Ok(reject(Rejection::NativeUnavailable));
        }
        let Some(main_root) = self.workspace.surface(surface).map(|entry| entry.main_root) else {
            return Ok(reject(Rejection::SurfaceUnavailable { surface }));
        };
        let Some(anchor) = self.surface_recovery.anchors.get(&recovery_host).copied() else {
            return Ok(reject(Rejection::SurfaceUnavailable {
                surface: recovery_host,
            }));
        };
        if surface == recovery_host
            || self.viewport.viewport(surface).is_some()
            || self.surface_recovery.anchors.contains_key(&surface)
            || !self.viewport.viewport(recovery_host).is_some_and(|record| {
                record.role() == ViewportRole::Root
                    && record.admission() == crate::platform::registry::ViewportAdmission::Admitted
            })
            || self.workspace.surface(recovery_host).is_none()
        {
            return Ok(reject(Rejection::Conflict));
        }
        let retry = if let Some(pending) = self.viewport.recovery_pending(surface) {
            let Some(bound) = self.surface_recovery.bound.get(&surface) else {
                return Ok(reject(Rejection::Conflict));
            };
            if !pending.permits_initial_retry()
                || pending.role() != ViewportRole::Child
                || bound.binding != pending.source_binding()
                || bound.obligation.id() != pending.recovery_obligation()
                || bound.obligation.authority_domain() != self.authority_domain
                || bound.obligation.target().anchor() != anchor
                || !self
                    .surface_recovery
                    .state
                    .pending(surface)
                    .is_some_and(|roster| roster.matches_workspace(&self.workspace))
            {
                return Ok(reject(Rejection::Conflict));
            }
            Some((bound.obligation.id(), bound.obligation.target()))
        } else {
            if self.surface_recovery.bound.contains_key(&surface) {
                return Ok(reject(Rejection::Conflict));
            }
            None
        };
        if !self.viewport.native_binding_allocation_available() {
            return Ok(reject(Rejection::NativeUnavailable));
        }

        let mut candidate = self.candidate();
        let (obligation_id, target) = if let Some(retry) = retry {
            retry
        } else {
            let target = if let Some(root) = main_root {
                SurfaceRecoveryTarget::with_converted_main(
                    anchor,
                    ConvertedMainRecovery::new(
                        root,
                        candidate.reserve_presentation_floating_identity()?,
                        candidate.presentation_config().minimum_floating_size(),
                    ),
                )
            } else {
                SurfaceRecoveryTarget::forest_only(anchor)
            };
            (
                candidate.next_surface_recovery_obligation_id(input)?,
                target,
            )
        };
        let obligation = match candidate.authorize_surface_recovery_obligation(
            input,
            obligation_id,
            &candidate.workspace,
            surface,
            target,
            &candidate.policy,
        ) {
            Ok(obligation) => obligation,
            Err(_) => return Ok(reject(Rejection::PolicyDenied)),
        };
        for (root, facts) in obligation.request().roots() {
            let source_mode = if Some(*root) == main_root {
                DockPresentationMode::Tiled
            } else {
                facts.source_presentation()
            };
            // Native hosting authorizes every root while retaining its topology.
            let payload = DockPayloadPolicyFacts::new(
                DockPayloadKind::Root,
                facts.items().iter().copied(),
                *root,
                surface,
                source_mode,
                false,
            );
            if let PolicyDecision::Reject(_) = candidate.policy.evaluate(
                &DockPolicyRequest::Present(DockPresentationPolicyRequest::new(
                    payload,
                    DockPresentationTarget::Native(surface),
                )),
            ) {
                return Ok(reject(Rejection::PolicyDenied));
            }
        }
        let roster = if retry.is_none() && queued.is_none() {
            Some(
                candidate
                    .capture_surface_roster(surface)
                    .map_err(|source| EngineError::SurfaceRoster { input, source })?,
            )
        } else {
            None
        };
        let binding = candidate
            .viewport
            .start_native_surface(surface, placement, obligation_id)
            .map_err(|source| EngineError::Viewport { input, source })?;
        if retry.is_none() {
            candidate.surface_recovery.last_obligation = obligation_id;
        }
        candidate
            .surface_recovery
            .bound
            .insert(surface, BoundSurfaceRecovery::new(binding, obligation));
        if roster.is_some_and(|roster| !candidate.surface_recovery.state.defer(roster)) {
            return Err(EngineError::ConflictingSurfaceRecovery { input, surface });
        }
        candidate
            .invalidate_surface_coordinate_scene(surface)
            .map_err(|source| Self::scene_revision_error(input, source))?;
        candidate.rebuild_presentation_requirements(input)?;
        *self = candidate;
        Ok(InputOutcome::NativeSurfaceCreateRequested { binding })
    }

    pub(in crate::engine) fn reduce_child_viewport_bootstrap_registration(
        &mut self,
        input: InputSequence,
        provider: PlatformObservationLease,
        expected: WorkspaceVersion,
        surface: crate::ids::SurfaceId,
        token: WindowToken,
        recovery: SurfaceRecoveryBootstrap,
    ) -> Result<InputOutcome, EngineError> {
        if let Some(rejected) = self.platform_provider_rejection(provider) {
            return Ok(rejected);
        }
        if expected != self.version {
            return Ok(InputOutcome::StaleRejected {
                expected,
                accepted_base: self.version,
            });
        }
        let Some(main_root) = self
            .workspace
            .surface(surface)
            .map(|presentation| presentation.main_root)
        else {
            return Ok(InputOutcome::ViewportRegistrationRejected { surface });
        };
        let host_surface = recovery.host_surface();
        let Some(anchor) = self.surface_recovery.anchors.get(&host_surface).copied() else {
            return Ok(InputOutcome::ViewportRegistrationRejected { surface });
        };
        if host_surface == surface
            || self.workspace.surface(host_surface).is_none()
            || self.viewport.recovery_pending(surface).is_some()
            || self.viewport.viewport(surface).is_some()
            || self.surface_recovery.anchors.contains_key(&surface)
            || self.surface_recovery.bound.contains_key(&surface)
        {
            return Ok(InputOutcome::ViewportRegistrationRejected { surface });
        }

        let identity_before = self.presentation_identity;
        let target = if let Some(main_root) = main_root {
            let floating = self.reserve_presentation_floating_identity()?;
            SurfaceRecoveryTarget::with_converted_main(
                anchor,
                ConvertedMainRecovery::new(
                    main_root,
                    floating,
                    self.presentation_config().minimum_floating_size(),
                ),
            )
        } else {
            SurfaceRecoveryTarget::forest_only(anchor)
        };
        let outcome = self.reduce_viewport_registration(
            input,
            provider,
            expected,
            surface,
            token,
            ViewportRole::Child,
            Some(target),
            ViewportOwnership::RuntimeOwned,
        )?;
        if !matches!(outcome, InputOutcome::ViewportRegistered { .. }) {
            self.presentation_identity = identity_before;
        }
        Ok(outcome)
    }

    pub(in crate::engine) fn reduce_viewport_registration(
        &mut self,
        input: InputSequence,
        provider: PlatformObservationLease,
        expected: WorkspaceVersion,
        surface: crate::ids::SurfaceId,
        token: WindowToken,
        role: ViewportRole,
        recovery_target: Option<SurfaceRecoveryTarget>,
        ownership: ViewportOwnership,
    ) -> Result<InputOutcome, EngineError> {
        if let Some(rejected) = self.platform_provider_rejection(provider) {
            return Ok(rejected);
        }
        if expected != self.version {
            return Ok(InputOutcome::StaleRejected {
                expected,
                accepted_base: self.version,
            });
        }
        let Some(presentation) = self.workspace.surface(surface) else {
            return Ok(InputOutcome::ViewportRegistrationRejected { surface });
        };
        if self.viewport.registry().record(surface).is_some() {
            return Ok(InputOutcome::ViewportRegistrationRejected { surface });
        }
        if (role == ViewportRole::Child) != recovery_target.is_some() {
            return Ok(InputOutcome::ViewportRegistrationRejected { surface });
        }
        let pending_obligation = self
            .viewport
            .recovery_pending(surface)
            .map(crate::platform::frame::RecoveryPending::recovery_obligation);
        if let Some(target) = recovery_target {
            if target.host_surface() == surface
                || self.workspace.surface(target.host_surface()).is_none()
            {
                return Ok(InputOutcome::ViewportRegistrationRejected { surface });
            }
            match (presentation.main_root, target.converted_main()) {
                (None, None) => {}
                (Some(main_root), Some(converted)) if converted.source_root() == main_root => {
                    let floating = converted.floating();
                    let reserved_elsewhere =
                        self.surface_recovery
                            .bound
                            .iter()
                            .any(|(reserved_surface, bound)| {
                                *reserved_surface != surface
                                    && bound
                                        .obligation
                                        .target()
                                        .converted_main()
                                        .is_some_and(|reserved| reserved.floating() == floating)
                            });
                    if self.workspace.contained_floating(floating).is_some()
                        || reserved_elsewhere
                        || self.native_create_reserves_floating(floating)
                    {
                        return Ok(InputOutcome::ViewportRegistrationRejected { surface });
                    }
                }
                (Some(_), None) | (None, Some(_)) | (Some(_), Some(_)) => {
                    return Ok(InputOutcome::ViewportRegistrationRejected { surface });
                }
            }
        }
        let mut new_obligation = None;
        let mut new_anchor = None;
        let recovery_obligation = if role == ViewportRole::Child {
            let target = recovery_target.ok_or(EngineError::ReductionCauseInvariant {
                detail: "child registration omitted its recovery target after validation",
            })?;
            if let Some(id) = pending_obligation {
                let Some(pending) = self.viewport.recovery_pending(surface) else {
                    return Err(EngineError::ReductionCauseInvariant {
                        detail: "pending recovery disappeared during registration",
                    });
                };
                let Some(bound) = self.surface_recovery.bound.get(&surface) else {
                    return Ok(InputOutcome::ViewportRegistrationRejected { surface });
                };
                let obligation = &bound.obligation;
                let request = match Self::recovery_policy_request(
                    &self.workspace,
                    surface,
                    obligation.request().host_surface(),
                ) {
                    Ok(request) => request,
                    Err(_) => return Ok(InputOutcome::ViewportRegistrationRejected { surface }),
                };
                if pending.replacement_binding().is_some()
                    || pending.role() != role
                    || bound.binding != pending.source_binding()
                    || obligation.id() != id
                    || obligation.authority_domain() != self.authority_domain
                    || target != obligation.target()
                    || request != *obligation.request()
                    || !self
                        .surface_recovery
                        .state
                        .pending(surface)
                        .is_some_and(|roster| roster.matches_workspace(&self.workspace))
                {
                    return Ok(InputOutcome::ViewportRegistrationRejected { surface });
                }
                Some(id)
            } else {
                let anchor_is_current = target.anchor().authority_domain() == self.authority_domain
                    && self.surface_recovery.anchors.get(&target.host_surface())
                        == Some(&target.anchor());
                if !anchor_is_current
                    || self.surface_recovery.anchors.contains_key(&surface)
                    || self.surface_recovery.bound.contains_key(&surface)
                {
                    return Ok(InputOutcome::ViewportRegistrationRejected { surface });
                }
                let id = self.next_surface_recovery_obligation_id(input)?;
                let obligation = match self.authorize_surface_recovery_obligation(
                    input,
                    id,
                    &self.workspace,
                    surface,
                    target,
                    &self.policy,
                ) {
                    Ok(obligation) => obligation,
                    Err(_) => return Ok(InputOutcome::ViewportRegistrationRejected { surface }),
                };
                new_obligation = Some(obligation);
                Some(id)
            }
        } else {
            if role == ViewportRole::Root && self.surface_recovery.bound.contains_key(&surface) {
                return Ok(InputOutcome::ViewportRegistrationRejected { surface });
            }
            if role == ViewportRole::Root && !self.surface_recovery.anchors.contains_key(&surface) {
                let id = self
                    .surface_recovery
                    .last_anchor
                    .checked_next()
                    .ok_or(EngineError::RootRecoveryAnchorExhausted { input })?;
                new_anchor = Some(RootRecoveryAnchor::new(self.authority_domain, id, surface));
            }
            None
        };
        let registration = match ownership {
            ViewportOwnership::External => self.viewport.register_existing(
                self.version.epoch(),
                surface,
                token,
                role,
                recovery_obligation,
            ),
            ViewportOwnership::RuntimeOwned => {
                if recovery_obligation.is_none() {
                    return Ok(InputOutcome::ViewportRegistrationRejected { surface });
                }
                if role != ViewportRole::Child {
                    return Ok(InputOutcome::ViewportRegistrationRejected { surface });
                }
                self.viewport
                    .register_owned_child(self.version.epoch(), surface, token)
            }
        };
        let binding = match registration {
            Ok(binding) => binding,
            Err(
                ViewportCoordinatorError::PendingRecoveryRegistrationMismatch { .. }
                | ViewportCoordinatorError::RetiredTokenReserved { .. }
                | ViewportCoordinatorError::Registry(
                    crate::platform::registry::ViewportRegistryError::NativeBindingCapacity
                    | crate::platform::registry::ViewportRegistryError::SurfaceAlreadyRegistered {
                        ..
                    }
                    | crate::platform::registry::ViewportRegistryError::TokenAlreadyRegistered {
                        ..
                    },
                ),
            ) => {
                return Ok(InputOutcome::ViewportRegistrationRejected { surface });
            }
            Err(source) => return Err(EngineError::Viewport { input, source }),
        };
        if let Some(obligation) = new_obligation {
            self.surface_recovery.last_obligation = obligation.id();
            self.surface_recovery
                .bound
                .insert(surface, BoundSurfaceRecovery::new(binding, obligation));
        }
        if let Some(anchor) = new_anchor {
            self.surface_recovery.last_anchor = anchor.id();
            self.surface_recovery.anchors.insert(surface, anchor);
        }
        let coordinate_result = self.invalidate_surface_coordinate_scene(surface);
        coordinate_result.map_err(|source| Self::scene_revision_error(input, source))?;
        Ok(InputOutcome::ViewportRegistered { binding })
    }

    pub(in crate::engine) fn reduce_native_create_cancellation(
        &mut self,
        input: InputSequence,
        expected: WorkspaceVersion,
        saga: NativeCreateSagaId,
    ) -> Result<InputOutcome, EngineError> {
        if expected != self.version {
            return Ok(InputOutcome::StaleRejected {
                expected,
                accepted_base: self.version,
            });
        }
        let compensation = self
            .viewport
            .cancel_native_create(saga)
            .map_err(|source| EngineError::Viewport { input, source })?;
        let _ = self.viewport_focus.cancel_activation_reservation(saga);
        Ok(InputOutcome::NativeCreateCancelled { saga, compensation })
    }
}
