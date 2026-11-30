//! Platform observations, effect reports, and native viewport lifecycle actions.

use super::*;

impl DockEngine {
    pub(in crate::engine) fn reduce_platform_snapshot(
        &mut self,
        input: InputSequence,
        provider: PlatformObservationLease,
        expected_epoch: crate::ids::WorkspaceEpoch,
        snapshot: &PlatformSnapshot,
        focus_causal: FocusCausalStamp,
        context: PlatformSnapshotReductionContext<'_>,
    ) -> Result<InputOutcome, EngineError> {
        let PlatformSnapshotReductionContext {
            application_base,
            events,
            interaction_events,
        } = context;
        if let Some(rejected) = self.platform_provider_rejection(provider) {
            return Ok(rejected);
        }
        if expected_epoch != self.version.epoch() {
            return Ok(InputOutcome::PlatformSnapshotStale {
                expected_epoch,
                current_epoch: self.version.epoch(),
            });
        }

        let active_drag_pointer = match self.interaction.status() {
            InteractionStatus::Dragging { session } => self
                .interaction
                .active_drag(session)
                .ok()
                .map(|drag| drag.owner.pointer()),
            InteractionStatus::Idle
            | InteractionStatus::Pressed { .. }
            | InteractionStatus::Armed { .. }
            | InteractionStatus::Resizing { .. }
            | InteractionStatus::ContainedTransforming { .. } => None,
        };
        let previous_confirmed_drag_source =
            active_drag_pointer.and_then(|pointer| self.viewport.confirmed_drag_source(pointer));
        let interaction_dependencies = self.platform_interaction_dependencies();
        let source_input = interaction_dependencies
            .route_input()
            .unwrap_or(crate::platform::NativeDragSourceInput::Preserve);
        let previous_physical_native_drag =
            self.viewport.physical_native_drag_capability(source_input);
        let previous_physical_cross_surface_drag = self
            .viewport
            .physical_cross_surface_drag_capability(source_input);
        let version_before_actions = self.version;
        let transition = self
            .viewport
            .publish_snapshot_with_moving_source(
                snapshot,
                interaction_dependencies.moving_source(previous_confirmed_drag_source),
            )
            .map_err(|source| EngineError::Viewport { input, source })?;
        let destroyed_bindings = transition
            .registry_events()
            .iter()
            .filter_map(|event| match event {
                crate::platform::registry::RegistryEvent::Destroyed { observation } => {
                    Some(observation.binding())
                }
                crate::platform::registry::RegistryEvent::Ready { .. }
                | crate::platform::registry::RegistryEvent::PresentationChanged { .. }
                | crate::platform::registry::RegistryEvent::FactsUnavailable { .. }
                | crate::platform::registry::RegistryEvent::BindingMissing { .. }
                | crate::platform::registry::RegistryEvent::CloseRequested { .. }
                | crate::platform::registry::RegistryEvent::CloseRequestCleared { .. } => None,
            })
            .collect::<BTreeSet<_>>();
        let mut native_close_edges = Vec::new();
        for event in transition.registry_events() {
            match event {
                crate::platform::registry::RegistryEvent::CloseRequested { observation } => {
                    if transition.pre_admission_close_was_consumed(*observation) {
                        continue;
                    }
                    native_close_edges.push(NativeCloseEdge::from_authoritative_requested(
                        self.authority_domain,
                        observation.binding(),
                        observation.generation(),
                        observation.inventory_generation(),
                    ));
                }
                crate::platform::registry::RegistryEvent::CloseRequestCleared {
                    requested,
                    observation,
                } if !destroyed_bindings.contains(&observation.binding()) => {
                    self.settle_cleared_native_surface_close(
                        input,
                        provider,
                        *requested,
                        *observation,
                    )?;
                }
                crate::platform::registry::RegistryEvent::Destroyed { .. } => {}
                crate::platform::registry::RegistryEvent::Ready { .. }
                | crate::platform::registry::RegistryEvent::PresentationChanged { .. }
                | crate::platform::registry::RegistryEvent::FactsUnavailable { .. }
                | crate::platform::registry::RegistryEvent::BindingMissing { .. }
                | crate::platform::registry::RegistryEvent::CloseRequestCleared { .. } => {}
            }
        }
        self.reconcile_viewport_focus_authority();
        let focus = self.reduce_global_focus_observation(
            input,
            provider,
            snapshot.focus(),
            focus_causal,
            events,
        )?;
        let actions = transition.actions().to_vec();
        let recovery_batch = self.freeze_surface_recovery_batch(input, &actions)?;
        let (invalidated_scene_authorities, activations) = self.reduce_platform_lifecycle_actions(
            input,
            provider,
            focus_causal,
            &actions,
            &recovery_batch,
            PlatformSnapshotReductionContext {
                application_base: &mut *application_base,
                events: &mut *events,
                interaction_events: &mut *interaction_events,
            },
        )?;
        let confirmed_drag_source =
            active_drag_pointer.and_then(|pointer| self.viewport.confirmed_drag_source(pointer));
        match self.platform_interaction_reconciliation(
            &interaction_dependencies,
            version_before_actions,
            &transition,
            previous_physical_native_drag,
            previous_physical_cross_surface_drag,
            &invalidated_scene_authorities.bindings,
        ) {
            PlatformInteractionReconciliation::Preserve => {
                if previous_confirmed_drag_source != confirmed_drag_source
                    && let InteractionStatus::Dragging { session } = self.interaction.status()
                {
                    self.interaction
                        .invalidate_drag_position(session)
                        .map_err(|_| EngineError::Interaction {
                            input,
                            source: InteractionCounterError::StateInvariant,
                        })?;
                }
            }
            PlatformInteractionReconciliation::ClearDragFeedback {
                workspace_changed,
                end_routing,
            } => {
                self.clear_platform_drag_feedback(
                    input,
                    workspace_changed,
                    end_routing,
                    interaction_events,
                )?;
            }
            PlatformInteractionReconciliation::Cancel(
                InteractionCancelReason::SceneUnavailable,
            ) => {
                self.cancel_active_interaction_preserving_scene(
                    input,
                    InteractionCancelReason::SceneUnavailable,
                    interaction_events,
                )?;
            }
            PlatformInteractionReconciliation::Cancel(reason) => {
                self.invalidate_transient(input, reason, interaction_events)?;
            }
        }
        Ok(InputOutcome::PlatformSnapshotPublished {
            transition,
            focus,
            activations,
            native_close_edges,
        })
    }

    pub(in crate::engine) fn reduce_native_close_observation(
        &mut self,
        input: InputSequence,
        provider: PlatformObservationLease,
        expected_epoch: crate::ids::WorkspaceEpoch,
        observation: WindowCloseObservation,
        focus_causal: FocusCausalStamp,
        context: PlatformSnapshotReductionContext<'_>,
    ) -> Result<InputOutcome, EngineError> {
        let PlatformSnapshotReductionContext {
            application_base,
            events,
            interaction_events,
        } = context;
        if let Some(rejected) = self.platform_provider_rejection(provider) {
            return Ok(rejected);
        }
        if expected_epoch != self.version.epoch() {
            return Ok(InputOutcome::PlatformSnapshotStale {
                expected_epoch,
                current_epoch: self.version.epoch(),
            });
        }

        let interaction_dependencies = self.platform_interaction_dependencies();
        let source_input = interaction_dependencies
            .route_input()
            .unwrap_or(crate::platform::NativeDragSourceInput::Preserve);
        let previous_physical_native_drag =
            self.viewport.physical_native_drag_capability(source_input);
        let previous_physical_cross_surface_drag = self
            .viewport
            .physical_cross_surface_drag_capability(source_input);
        let version_before_actions = self.version;
        let transition = self
            .viewport
            .publish_close_observation(observation)
            .map_err(|source| EngineError::Viewport { input, source })?;
        let mut native_close_edges = Vec::new();
        for event in transition.registry_events() {
            match event {
                crate::platform::registry::RegistryEvent::CloseRequested { observation } => {
                    if !transition.pre_admission_close_was_consumed(*observation) {
                        native_close_edges.push(NativeCloseEdge::from_authoritative_requested(
                            self.authority_domain,
                            observation.binding(),
                            observation.generation(),
                            observation.inventory_generation(),
                        ));
                    }
                }
                crate::platform::registry::RegistryEvent::CloseRequestCleared {
                    requested,
                    observation,
                } => {
                    self.settle_cleared_native_surface_close(
                        input,
                        provider,
                        *requested,
                        *observation,
                    )?;
                }
                crate::platform::registry::RegistryEvent::Ready { .. }
                | crate::platform::registry::RegistryEvent::PresentationChanged { .. }
                | crate::platform::registry::RegistryEvent::FactsUnavailable { .. }
                | crate::platform::registry::RegistryEvent::BindingMissing { .. }
                | crate::platform::registry::RegistryEvent::Destroyed { .. } => {}
            }
        }

        self.reconcile_viewport_focus_authority();
        let actions = transition.actions().to_vec();
        let recovery_batch = self.freeze_surface_recovery_batch(input, &actions)?;
        let (invalidated_scene_authorities, _activations) = self
            .reduce_platform_lifecycle_actions(
                input,
                provider,
                focus_causal,
                &actions,
                &recovery_batch,
                PlatformSnapshotReductionContext {
                    application_base: &mut *application_base,
                    events: &mut *events,
                    interaction_events: &mut *interaction_events,
                },
            )?;
        match self.platform_interaction_reconciliation(
            &interaction_dependencies,
            version_before_actions,
            &transition,
            previous_physical_native_drag,
            previous_physical_cross_surface_drag,
            &invalidated_scene_authorities.bindings,
        ) {
            PlatformInteractionReconciliation::Preserve => {}
            PlatformInteractionReconciliation::ClearDragFeedback {
                workspace_changed,
                end_routing,
            } => self.clear_platform_drag_feedback(
                input,
                workspace_changed,
                end_routing,
                interaction_events,
            )?,
            PlatformInteractionReconciliation::Cancel(
                InteractionCancelReason::SceneUnavailable,
            ) => self.cancel_active_interaction_preserving_scene(
                input,
                InteractionCancelReason::SceneUnavailable,
                interaction_events,
            )?,
            PlatformInteractionReconciliation::Cancel(reason) => {
                self.invalidate_transient(input, reason, interaction_events)?;
            }
        }
        Ok(InputOutcome::NativeCloseObservationPublished {
            transition,
            native_close_edges,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn reduce_platform_lifecycle_actions(
        &mut self,
        input: InputSequence,
        provider: PlatformObservationLease,
        focus_causal: FocusCausalStamp,
        actions: &[crate::platform::frame::ViewportLifecycleAction],
        recovery_batch: &SurfaceRecoveryBatchContext,
        context: PlatformSnapshotReductionContext<'_>,
    ) -> Result<(InvalidatedSurfaceSceneAuthorities, Vec<ActivationStart>), EngineError> {
        let PlatformSnapshotReductionContext {
            application_base,
            events,
            interaction_events,
        } = context;
        let invalidated_scene_authorities = self.invalidate_changed_surface_scene_authority();
        self.demote_invalidated_surface_scenes(input, &invalidated_scene_authorities)?;
        let mut activations = Vec::new();
        self.reduce_viewport_actions(
            input,
            provider,
            focus_causal,
            actions,
            recovery_batch,
            &mut activations,
            events,
            interaction_events,
        )?;
        self.issue_admitted_root_recovery_anchors(input)?;
        self.surface_recovery
            .state
            .retain_pending(|surface| self.viewport.has_surface_establishment(surface));
        *application_base = self.version;
        Ok((invalidated_scene_authorities, activations))
    }

    pub(in crate::engine) fn reduce_platform_effect(
        &mut self,
        input: InputSequence,
        provider: PlatformObservationLease,
        expected_epoch: crate::ids::WorkspaceEpoch,
        result: EffectResult,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<InputOutcome, EngineError> {
        if let Some(rejected) = self.platform_provider_rejection(provider) {
            return Ok(rejected);
        }
        let native_close = self
            .viewport
            .effects()
            .record(result.effect())
            .and_then(|record| match record.request().effect() {
                PlatformEffect::ResolveNativeClose {
                    request,
                    edge,
                    resolution,
                } => Some((*request, *edge, *resolution)),
                _ => None,
            });
        let is_focus_effect =
            self.viewport
                .effects()
                .record(result.effect())
                .is_some_and(|record| {
                    matches!(
                        record.request().effect(),
                        PlatformEffect::RequestFocus { .. }
                    )
                });
        let active_drag_route_failed = matches!(
            result.result(),
            EffectDispatchResult::DispatchFailed(_) | EffectDispatchResult::Unsupported(_)
        ) && match self.interaction.status() {
            InteractionStatus::Dragging { session } => {
                self.interaction
                    .active_drag(session)
                    .ok()
                    .map(|drag| drag.owner.pointer())
                    .and_then(|pointer| self.viewport.drag_route_effect(pointer))
                    == Some(result.effect())
            }
            InteractionStatus::Idle
            | InteractionStatus::Pressed { .. }
            | InteractionStatus::Armed { .. }
            | InteractionStatus::Resizing { .. }
            | InteractionStatus::ContainedTransforming { .. } => false,
        };
        let current_epoch = self.version.epoch();
        let transition = if expected_epoch == current_epoch
            || expected_epoch == result.receipt_epoch()
                && self.viewport.accepts_retired_create_failure(result)
        {
            self.viewport
                .report_effect_from(provider, current_epoch, result)
                .map_err(|source| EngineError::Viewport { input, source })?
        } else {
            EffectTransition::StaleEpoch
        };
        let focus = (transition == EffectTransition::Applied && is_focus_effect).then(|| {
            self.viewport_focus
                .report_platform_focus_effect(result.effect(), result.result())
        });
        if transition == EffectTransition::Applied && active_drag_route_failed {
            self.cancel_active_interaction_preserving_scene(
                input,
                InteractionCancelReason::PointerRoutingUnavailable,
                interaction_events,
            )?;
        }
        if transition == EffectTransition::Applied
            && let Some((request, edge, resolution)) = native_close
        {
            let plan_is_settled = match self.close.lookup(request) {
                ClosePlanLookup::Detailed(plan) => {
                    if self.close.native_edge(request) != Some(edge) {
                        return Err(EngineError::ClosePlanInvariant {
                            input,
                            detail: format!(
                                "native close effect {:?} does not match close plan {request} edge",
                                result.effect()
                            ),
                        });
                    }
                    plan.is_terminal() || plan.phase() == ClosePlanPhase::Indeterminate
                }
                ClosePlanLookup::RetiredTerminal => true,
                ClosePlanLookup::Unknown => {
                    return Err(EngineError::ClosePlanInvariant {
                        input,
                        detail: format!(
                            "native close effect {:?} names unknown close plan {request}",
                            result.effect()
                        ),
                    });
                }
            };
            if !plan_is_settled {
                let indeterminate = self
                    .close
                    .mark_indeterminate(request, self.close_authority());
                if matches!(indeterminate, CloseAdvanceOutcome::Inert(_)) {
                    return Err(EngineError::ClosePlanInvariant {
                        input,
                        detail: format!(
                            "native close effect {:?} settled without an active close obligation: {indeterminate:?}",
                            result.effect()
                        ),
                    });
                }
                if matches!(
                    result.result(),
                    EffectDispatchResult::DispatchFailed(_) | EffectDispatchResult::Unsupported(_)
                ) && resolution == NativeCloseResolution::Accept
                    && self.native_close_edge_is_current(edge)
                {
                    self.viewport
                        .resume_after_failed_native_close(edge.binding())
                        .map_err(|source| EngineError::Viewport { input, source })?;
                }
            }
        }
        Ok(InputOutcome::PlatformEffectReported {
            effect: result.effect(),
            transition,
            focus,
        })
    }

    pub(in crate::engine) fn reduce_viewport_cleanup_retry(
        &mut self,
        input: InputSequence,
        expected: WorkspaceVersion,
        failed_effect: crate::platform::effect::EffectId,
    ) -> Result<InputOutcome, EngineError> {
        if expected != self.version {
            return Ok(InputOutcome::StaleRejected {
                expected,
                accepted_base: self.version,
            });
        }
        let retry = self
            .viewport
            .retry_cleanup(failed_effect)
            .map_err(|source| EngineError::Viewport { input, source })?;
        Ok(InputOutcome::ViewportCleanupRetried {
            failed_effect,
            retry,
        })
    }

    // Lifecycle actions share one batch-frozen roster/scene barrier and remain ordered in one
    // reduction loop. Native-close semantics are resolved by CloseCoordinator, not by frame.
    pub(in crate::engine) fn reduce_viewport_actions(
        &mut self,
        input: InputSequence,
        provider: PlatformObservationLease,
        focus_causal: FocusCausalStamp,
        actions: &[crate::platform::frame::ViewportLifecycleAction],
        recovery_batch: &SurfaceRecoveryBatchContext,
        activations: &mut Vec<ActivationStart>,
        events: &mut Vec<WorkspaceEvent>,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<(), EngineError> {
        let mut active_barrier = recovery_batch.active_rosters.clone();
        let mut settled_windows = BTreeSet::new();
        for action in actions {
            match action {
                crate::platform::frame::ViewportLifecycleAction::PrepareNativeCreateFirstLive {
                    saga,
                    prepared,
                    proof,
                } => {
                    let Some(current) = self.viewport.native_create_saga(*saga) else {
                        // An earlier action may rebuild requirements and revoke
                        // this exact owner. Unexplained missing sagas remain errors.
                        if proof.retained_resource().is_some_and(|resource| {
                            resource.authority_domain() == self.authority_domain
                                && resource.saga() == *saga
                        }) && self
                            .viewport
                            .recognizes_retired_native_binding(proof.binding())
                        {
                            continue;
                        }
                        return Err(EngineError::Viewport {
                            input,
                            source: crate::platform::frame::ViewportCoordinatorError::MissingCreateSaga {
                                saga: *saga,
                            },
                        });
                    };
                    if current.id() != *saga
                        || current.binding() != proof.binding()
                        || current.create() != proof.create()
                        || Some(current.resource()) != proof.retained_resource()
                        || current.prepared() != prepared.as_ref()
                        || !matches!(
                            current.phase(),
                            crate::platform::frame::NativeCreatePhase::AwaitingFirstLivePreparation {
                                correlation,
                            } if correlation == proof.create()
                        )
                        || self.viewport.native_ready_basis(proof.binding()) != Some(proof.basis())
                    {
                        continue;
                    }
                    let policy = self.policy.clone();
                    let (publication, application) = self
                        .stage_workspace_command_for_native_commit(
                            input,
                            &policy,
                            prepared.command(),
                            Some(&active_barrier),
                            *saga,
                        )?;
                    match application {
                        CommandApplication::Applied { .. } => {
                            let Some(publication) = publication else {
                                return Err(EngineError::MissingCommandOutcome { input });
                            };
                            let obligation = prepared.recovery_obligation();
                            let surface = obligation.request().source_surface();
                            let valid = obligation.authority_domain() == self.authority_domain
                                && surface == prepared.proposal().surface()
                                && !self.surface_recovery.bound.contains_key(&surface)
                                && Self::recovery_policy_request(
                                    &publication.workspace,
                                    surface,
                                    obligation.request().host_surface(),
                                ) == Ok(obligation.request().clone());
                            if !valid {
                                self.viewport
                                    .reject_native_create_with_result(
                                        *saga,
                                        crate::engine::event::PresentationRehomeResult::ActionRejected(
                                            crate::model::DockspaceActionRejection::Conflict,
                                        ),
                                    )
                                    .map_err(|source| EngineError::Viewport { input, source })?;
                                let _ = self.viewport_focus.cancel_activation_reservation(*saga);
                                continue;
                            }
                            let mut viewport = self.viewport.clone();
                            let binding = match viewport
                                .prepare_native_create_first_live(*saga, *proof)
                            {
                                Ok(binding) => binding,
                                Err(_) => {
                                    self.viewport.reject_native_create_with_result(
                                        *saga,
                                        crate::engine::event::PresentationRehomeResult::TargetNotPresented,
                                    ).map_err(
                                        |source| EngineError::Viewport { input, source },
                                    )?;
                                    let _ =
                                        self.viewport_focus.cancel_activation_reservation(*saga);
                                    continue;
                                }
                            };
                            let Some(resource) = proof.retained_resource() else {
                                return Err(EngineError::ReductionCauseInvariant {
                                    detail: "native create proof lost its retained staging resource",
                                });
                            };
                            self.native_admission
                                .reconcile_pending_creates(&self.viewport);
                            let required = viewport
                                .registry()
                                .bindings_for_window(binding.window())
                                .collect::<Vec<_>>();
                            self.native_admission
                                .prepare_window_roster(
                                    &required,
                                    self.presentation_authority.last_presentation_output_serial,
                                )
                                .map_err(|source| EngineError::ReductionCauseInvariant {
                                    detail: source.detail(),
                                })?;
                            self.native_admission
                                .register_native_create(
                                    *saga,
                                    binding,
                                    resource,
                                    self.presentation_authority.last_presentation_output_serial,
                                    proof.basis(),
                                )
                                .map_err(|source| EngineError::ReductionCauseInvariant {
                                    detail: source.detail(),
                                })?;
                            // The checked publication is compiler input only.
                            // Exact semantic first-live acceptance owns transfer.
                            drop(publication);
                            self.viewport = viewport;
                            self.rebuild_presentation_requirements(input)?;
                        }
                        CommandApplication::Rejected(error) => {
                            let reason = Self::native_create_command_rejection(prepared, &error)?;
                            self.viewport
                                .reject_native_create_with_result(
                                    *saga,
                                    crate::engine::event::PresentationRehomeResult::ActionRejected(
                                        reason,
                                    ),
                                )
                                .map_err(|source| EngineError::Viewport { input, source })?;
                            let _ = self.viewport_focus.cancel_activation_reservation(*saga);
                        }
                    }
                }
                crate::platform::frame::ViewportLifecycleAction::SurfaceDestroyed {
                    binding,
                    observation,
                    ..
                } => {
                    let binding = *binding;
                    self.discard_native_first_live_barrier(binding);
                    if settled_windows.contains(&binding.window()) {
                        continue;
                    }
                    let window_bindings = self.native_window_recovery_bindings(binding.window());
                    if self.reduce_planned_destroyed_surface(
                        input,
                        provider,
                        focus_causal,
                        *observation,
                        &active_barrier,
                        activations,
                        events,
                        interaction_events,
                    )? {
                        settled_windows.insert(binding.window());
                        for binding in &window_bindings {
                            active_barrier.remove(&binding.surface());
                        }
                        continue;
                    }
                    if self.reduce_destroyed_window_recovery(
                        input,
                        binding.window(),
                        &active_barrier,
                        &recovery_batch.targets,
                        events,
                    )? {
                        settled_windows.insert(binding.window());
                        for binding in &window_bindings {
                            active_barrier.remove(&binding.surface());
                        }
                        continue;
                    }
                    let mut context = DestroyedSurfaceContext {
                        roster: active_barrier.get(&binding.surface()),
                        action_barrier: &active_barrier,
                        recovery_targets: &recovery_batch.targets,
                        events,
                    };
                    self.reduce_destroyed_surface(
                        input,
                        focus_causal,
                        binding,
                        activations,
                        &mut context,
                    )?;
                    active_barrier.remove(&binding.surface());
                }
                crate::platform::frame::ViewportLifecycleAction::NativeSurfaceReady {
                    origin,
                    binding: replacement_binding,
                    recovery_obligation,
                } => {
                    let surface = origin.binding().surface();
                    if !self
                        .surface_recovery
                        .bound
                        .get(&surface)
                        .is_some_and(|bound| {
                            bound.binding == origin.binding()
                                && bound.obligation.id() == *recovery_obligation
                        })
                    {
                        return Err(EngineError::ConflictingSurfaceRecovery { input, surface });
                    }
                    let replacement_is_focused = self
                        .viewport_focus
                        .focus_observation()
                        .is_some_and(|observation| {
                            matches!(
                                observation.focused(),
                                Authority::Known(
                                    crate::platform::focus::GlobalFocusedWindow::Dock(binding)
                                ) if *binding == replacement_binding.window()
                            )
                        });
                    let focus_is_already_pending = self
                        .viewport_focus
                        .pending_pane_intent()
                        .is_some_and(|intent| intent.native_guard() == Some(*replacement_binding));
                    let recovery_activation = (replacement_is_focused && !focus_is_already_pending)
                        .then(|| {
                            (
                                focus_causal,
                                PaneFocusDisposition::from_record(
                                    self.viewport_focus.panel_focus(surface),
                                ),
                            )
                        });
                    self.native_admission
                        .reconcile_pending_creates(&self.viewport);
                    let required = self
                        .viewport
                        .registry()
                        .bindings_for_window(replacement_binding.window())
                        .collect::<Vec<_>>();
                    self.native_admission
                        .prepare_window_roster(
                            &required,
                            self.presentation_authority.last_presentation_output_serial,
                        )
                        .map_err(|source| EngineError::ReductionCauseInvariant {
                            detail: source.detail(),
                        })?;
                    let ready_basis = self.viewport.native_ready_basis(*replacement_binding).ok_or(
                        EngineError::ReductionCauseInvariant { detail: "replacement readiness action lost its current preparation proof" }
                    )?;
                    self.native_admission
                        .register_native_surface(
                            *origin,
                            *replacement_binding,
                            *recovery_obligation,
                            self.presentation_authority.last_presentation_output_serial,
                            recovery_activation,
                            ready_basis,
                        )
                        .map_err(|source| EngineError::ReductionCauseInvariant {
                            detail: source.detail(),
                        })?;
                    self.renew_recovery_first_live_scene(input, *replacement_binding)?;
                }
                crate::platform::frame::ViewportLifecycleAction::NativeSurfaceLost {
                    origin,
                    binding: replacement_binding,
                    recovery_obligation,
                } => {
                    self.native_admission
                        .cancel_native_surface(*origin, *replacement_binding, *recovery_obligation)
                        .map_err(|source| EngineError::ReductionCauseInvariant {
                            detail: source.detail(),
                        })?;
                }
                crate::platform::frame::ViewportLifecycleAction::RetryRecovery {
                    source_binding: destroyed_binding,
                    recovery_obligation,
                } => {
                    if settled_windows.contains(&destroyed_binding.window()) {
                        continue;
                    }
                    if self.reduce_destroyed_window_recovery(
                        input,
                        destroyed_binding.window(),
                        &active_barrier,
                        &recovery_batch.targets,
                        events,
                    )? {
                        settled_windows.insert(destroyed_binding.window());
                        continue;
                    }
                    // The frame coordinator owns a replacement while its
                    // pre-admission cleanup is unresolved. A queued retry
                    // must not race that cleanup and issue another close for
                    // the same native binding.
                    if self
                        .viewport
                        .recovery_retry_is_suppressed(*destroyed_binding, *recovery_obligation)
                    {
                        continue;
                    }
                    let surface = destroyed_binding.surface();
                    let obligation = self
                        .surface_recovery
                        .bound
                        .get(&surface)
                        .filter(|bound| {
                            bound.binding == *destroyed_binding
                                && bound.obligation.id() == *recovery_obligation
                        })
                        .map(|bound| bound.obligation.clone())
                        .ok_or(EngineError::ConflictingSurfaceRecovery { input, surface })?;
                    let mut roster = self
                        .surface_recovery
                        .state
                        .pending(surface)
                        .cloned()
                        .ok_or(EngineError::MissingSurfaceRoster { input, surface })?;
                    let _ = self.freeze_surface_roster_minimums(&mut roster);
                    if !self
                        .surface_recovery
                        .state
                        .update_pending_roster(roster.clone())
                    {
                        return Err(EngineError::ConflictingSurfaceRecovery { input, surface });
                    }
                    let application = self.apply_obligated_surface_recovery(
                        input,
                        &roster,
                        &obligation,
                        SurfaceRecoveryTargetContext::new(
                            &active_barrier,
                            recovery_batch
                                .targets
                                .get(&obligation.target().host_surface()),
                        ),
                        events,
                    )?;
                    match application {
                        ObligatedSurfaceRecoveryApplication::Applied => {
                            self.viewport
                                .complete_pending_recovery(surface)
                                .map_err(|source| EngineError::Viewport { input, source })?;
                            self.surface_recovery.state.complete_pending(surface);
                        }
                        ObligatedSurfaceRecoveryApplication::Blocked(reason) => {
                            self.surface_recovery.state.mark_blocked(surface, reason);
                        }
                    }
                }
            }
        }
        self.viewport
            .validate_native_staging_resource_conservation()
            .map_err(|source| EngineError::Viewport { input, source })?;
        Ok(())
    }

    pub(in crate::engine) fn invalidate_changed_surface_scene_authority(
        &self,
    ) -> InvalidatedSurfaceSceneAuthorities {
        let mut invalidated = InvalidatedSurfaceSceneAuthorities::default();
        for (surface, state) in self.presentation_authority.scene.surfaces() {
            let SurfaceScene::Ready(ready) = state else {
                continue;
            };
            let capture = ready.coordinate_capture();
            if Self::coordinate_capture_matches_current(
                capture,
                self.viewport.viewport(*surface),
                self.viewport.surface_coordinate_authority(*surface),
            ) {
                continue;
            }
            invalidated.surfaces.insert(*surface);
            if let Some(binding) = Self::coordinate_capture_binding(capture) {
                invalidated.bindings.insert(binding);
            }
        }
        invalidated
    }

    pub(in crate::engine) fn demote_invalidated_surface_scenes(
        &mut self,
        input: InputSequence,
        invalidated: &InvalidatedSurfaceSceneAuthorities,
    ) -> Result<(), EngineError> {
        for surface in &invalidated.surfaces {
            self.invalidate_surface_coordinate_scene(*surface)
                .map_err(|source| Self::scene_revision_error(input, source))?;
        }
        #[cfg(feature = "motion")]
        self.prune_stale_layout_motion_coordinates();
        Ok(())
    }

    pub(in crate::engine) fn invalidate_surface_coordinate_scene(
        &mut self,
        surface: crate::ids::SurfaceId,
    ) -> Result<SurfaceSceneStamp, SceneBuildError> {
        let has_paint_fallback = match self.presentation_authority.scene.surface(surface) {
            Some(SurfaceScene::Ready(ready)) => ready.has_confirmed_paint_fallback(),
            Some(SurfaceScene::Stale(_)) => true,
            Some(SurfaceScene::Bootstrap(_)) => false,
            None => return Err(SceneBuildError::SurfaceOutsideRoster { surface }),
        };
        let stamp = if has_paint_fallback {
            self.presentation_authority
                .scene
                .demote_to_stale(surface, StaleSurfaceSceneReason::CoordinateAuthorityChanged)
        } else {
            self.presentation_authority.scene.replace_with_bootstrap(
                surface,
                BootstrapSurfaceSceneReason::CoordinateAuthorityChanged,
            )
        }?;
        #[cfg(feature = "motion")]
        self.discard_surface_layout_motion(surface);
        Ok(stamp)
    }
}
