//! Reconcile in-flight interaction after presentation or platform changes.

use super::*;

impl DockEngine {
    pub(in crate::engine) fn invalidate_transient(
        &mut self,
        input: InputSequence,
        reason: InteractionCancelReason,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<(), EngineError> {
        let scroll_reason = match reason {
            InteractionCancelReason::PolicyChanged => ScrollTerminationReason::PolicyChanged,
            InteractionCancelReason::PointerProviderRetired => {
                ScrollTerminationReason::ProviderRetired
            }
            InteractionCancelReason::PointerStreamCancelled => {
                ScrollTerminationReason::StreamCancelled
            }
            InteractionCancelReason::PointerStreamEnded => ScrollTerminationReason::StreamEnded,
            InteractionCancelReason::SurfaceClosed
            | InteractionCancelReason::SourceVanished
            | InteractionCancelReason::WorkspaceRestored => ScrollTerminationReason::SurfaceRemoved,
            _ => ScrollTerminationReason::ReceiverLost,
        };
        self.terminate_all_scroll_sessions_input(input, scroll_reason, interaction_events);
        self.viewport
            .end_all_drag_routing()
            .map_err(|source| EngineError::Viewport { input, source })?;
        if let Some(status) = self.cancel_interaction_state(None) {
            interaction_events.push(InteractionEvent::new(
                input,
                self.version,
                InteractionEventKind::Cancelled { status, reason },
            ));
        }
        self.cancel_pending_release_obligations_input(input, reason, interaction_events);
        Ok(())
    }

    pub(in crate::engine) fn cancel_active_interaction_preserving_scene(
        &mut self,
        input: InputSequence,
        reason: InteractionCancelReason,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<(), EngineError> {
        self.viewport
            .end_all_drag_routing()
            .map_err(|source| EngineError::Viewport { input, source })?;
        if let Some(status) = self.cancel_interaction_state(None) {
            interaction_events.push(InteractionEvent::new(
                input,
                self.version,
                InteractionEventKind::Cancelled { status, reason },
            ));
        }
        self.cancel_pending_release_obligations_input(input, reason, interaction_events);
        Ok(())
    }

    pub(in crate::engine) fn platform_interaction_dependencies(
        &self,
    ) -> PlatformInteractionDependencies {
        let mut dependencies = PlatformInteractionDependencies::default();
        match self.interaction.status() {
            InteractionStatus::Idle => {}
            InteractionStatus::Pressed { session } => {
                if let Ok(click) = self.interaction.active_click(session) {
                    self.insert_current_viewport_binding(
                        &mut dependencies.owner_bindings,
                        click.region.surface(),
                    );
                }
            }
            InteractionStatus::Armed { session } => {
                self.collect_armed_platform_dependencies(session, &mut dependencies);
            }
            InteractionStatus::Dragging { session } => {
                self.collect_dragging_platform_dependencies(session, &mut dependencies);
            }
            InteractionStatus::Resizing { session } => {
                if let Ok(resize) = self.interaction.active_resize(session) {
                    self.insert_current_viewport_binding(
                        &mut dependencies.owner_bindings,
                        resize.surface,
                    );
                }
            }
            InteractionStatus::ContainedTransforming { session } => {
                if let Ok(transform) = self.interaction.active_contained_transform(session) {
                    self.insert_current_viewport_binding(
                        &mut dependencies.owner_bindings,
                        transform.surface,
                    );
                }
            }
        }
        if let Some(pending) = self
            .pending_mutation
            .as_ref()
            .and_then(PendingMutation::drag_release)
        {
            self.collect_pending_drag_release_platform_dependencies(pending, &mut dependencies);
        }
        dependencies
    }

    fn collect_pending_drag_release_platform_dependencies(
        &self,
        pending: &PendingDragRelease,
        dependencies: &mut PlatformInteractionDependencies,
    ) {
        if let Some((binding, input)) = pending.physical_route {
            dependencies.owner_bindings.insert(binding);
            dependencies.desktop_route = Some((binding, input));
        } else {
            self.insert_current_viewport_binding(
                &mut dependencies.owner_bindings,
                pending.drag.source_surface,
            );
        }
        if let FrozenDragOrigin::Contained(origin) = &pending.drag.origin {
            self.insert_current_viewport_binding(&mut dependencies.owner_bindings, origin.surface);
        }
        if let PreviewDecision::Publish { visual, .. } = &pending.release_decision {
            match visual {
                PreviewVisual::Dock { surface, .. } | PreviewVisual::Contained { surface, .. } => {
                    self.insert_current_viewport_binding(
                        &mut dependencies.target_bindings,
                        *surface,
                    );
                }
                PreviewVisual::Native { .. } => dependencies.native = true,
            }
        }
    }

    fn collect_armed_platform_dependencies(
        &self,
        session: crate::interaction::DragSessionId,
        dependencies: &mut PlatformInteractionDependencies,
    ) {
        let Ok(drag) = self.interaction.armed_drag(session) else {
            return;
        };
        if let Some(surface) = self.payload_surface(&drag.payload) {
            self.insert_current_viewport_binding(&mut dependencies.owner_bindings, surface);
        }
        if let FrozenDragOrigin::Contained(origin) = &drag.origin {
            self.insert_current_viewport_binding(&mut dependencies.owner_bindings, origin.surface);
        }
    }

    fn collect_dragging_platform_dependencies(
        &self,
        session: crate::interaction::DragSessionId,
        dependencies: &mut PlatformInteractionDependencies,
    ) {
        let Ok(drag) = self.interaction.active_drag(session) else {
            return;
        };
        if let Some(binding) = self.viewport.drag_source(drag.owner.pointer()) {
            dependencies.owner_bindings.insert(binding);
            if drag.owner.is_desktop() {
                dependencies.desktop_route = self
                    .viewport
                    .drag_source_input(drag.owner.pointer())
                    .map(|input| (binding, input));
            }
        } else if let Some(surface) = self.payload_surface(&drag.payload) {
            self.insert_current_viewport_binding(&mut dependencies.owner_bindings, surface);
        }
        if let FrozenDragOrigin::Contained(origin) = &drag.origin {
            self.insert_current_viewport_binding(&mut dependencies.owner_bindings, origin.surface);
        }
        if let Some(offer) = drag.contained_offer {
            self.insert_current_viewport_binding(
                &mut dependencies.target_bindings,
                offer.anchor().surface(),
            );
        }
        if let Some(timed) = &drag.timed {
            self.insert_current_viewport_binding(
                &mut dependencies.target_bindings,
                timed.request().surface,
            );
        }
        if let Some(preview) = drag.preview() {
            match preview.public().visual() {
                PreviewVisual::Dock { surface, .. } | PreviewVisual::Contained { surface, .. } => {
                    self.insert_current_viewport_binding(
                        &mut dependencies.target_bindings,
                        *surface,
                    );
                }
                PreviewVisual::Native { .. } => dependencies.native = true,
            }
        } else if drag.native_offer.is_some()
            && self
                .viewport
                .physical_native_drag_capability(self.native_drag_source_input(drag))
                .is_supported()
        {
            dependencies.native = true;
        }
    }

    fn insert_current_viewport_binding(
        &self,
        bindings: &mut BTreeSet<crate::platform::viewport::ViewportBinding>,
        surface: crate::ids::SurfaceId,
    ) {
        if let Some(binding) = self
            .viewport
            .viewport(surface)
            .map(crate::platform::registry::ViewportRecord::binding)
        {
            bindings.insert(binding);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn platform_interaction_reconciliation(
        &self,
        dependencies: &PlatformInteractionDependencies,
        version_before_actions: WorkspaceVersion,
        transition: &crate::platform::frame::ViewportFrameTransition,
        previous_physical_native_drag: PlatformCapability,
        previous_physical_cross_surface_drag: PlatformCapability,
        invalidated_scene_bindings: &BTreeSet<crate::platform::viewport::ViewportBinding>,
    ) -> PlatformInteractionReconciliation {
        let mut target_authority_lost = false;
        let mut end_routing = false;
        for event in transition.registry_events() {
            let (binding, destroyed) = match event {
                crate::platform::registry::RegistryEvent::Destroyed { observation } => {
                    (observation.binding(), true)
                }
                crate::platform::registry::RegistryEvent::FactsUnavailable { binding } => {
                    (*binding, false)
                }
                crate::platform::registry::RegistryEvent::Ready { .. }
                | crate::platform::registry::RegistryEvent::PresentationChanged { .. }
                | crate::platform::registry::RegistryEvent::CloseRequested { .. }
                | crate::platform::registry::RegistryEvent::CloseRequestCleared { .. }
                | crate::platform::registry::RegistryEvent::BindingMissing { .. } => continue,
            };
            if dependencies.owner_bindings.contains(&binding) {
                if destroyed {
                    return PlatformInteractionReconciliation::Cancel(
                        InteractionCancelReason::SurfaceClosed,
                    );
                }
                target_authority_lost = true;
                end_routing = true;
            }
            if dependencies.target_bindings.contains(&binding) {
                target_authority_lost = true;
            }
        }
        if let Some(owner) = self.interaction.active_owner()
            && let GestureLane::NativeLocal { binding, .. } = owner.lane()
            && !self
                .viewport
                .registry()
                .window(binding)
                .is_some_and(|record| record.is_locally_routeable())
        {
            // A new coordinate envelope can continue a local drag, but the
            // host withdrawing local admission terminates the original press.
            return PlatformInteractionReconciliation::Cancel(
                InteractionCancelReason::SceneUnavailable,
            );
        }
        target_authority_lost |= dependencies
            .has_revoked_coordinates(|binding| invalidated_scene_bindings.contains(&binding));
        let source_input = dependencies
            .route_input()
            .unwrap_or(crate::platform::NativeDragSourceInput::Preserve);
        let current_physical_native_drag =
            self.viewport.physical_native_drag_capability(source_input);
        if dependencies.native
            && previous_physical_native_drag.is_supported()
            && !current_physical_native_drag.is_supported()
        {
            if let Some(reason) =
                Self::physical_drag_capability_loss_reason(current_physical_native_drag)
            {
                return PlatformInteractionReconciliation::Cancel(reason);
            }
        }
        if dependencies.native && transition.work_areas_changed() {
            target_authority_lost = true;
        }
        let current_physical_cross_surface_drag = self
            .viewport
            .physical_cross_surface_drag_capability(source_input);
        if dependencies.desktop_route.is_some()
            && previous_physical_cross_surface_drag.is_supported()
            && !current_physical_cross_surface_drag.is_supported()
        {
            if let Some(reason) =
                Self::physical_drag_capability_loss_reason(current_physical_cross_surface_drag)
            {
                return PlatformInteractionReconciliation::Cancel(reason);
            }
        }
        if target_authority_lost {
            PlatformInteractionReconciliation::ClearDragFeedback {
                workspace_changed: self.version != version_before_actions,
                end_routing,
            }
        } else if self.version != version_before_actions {
            PlatformInteractionReconciliation::Cancel(InteractionCancelReason::WorkspaceChanged)
        } else {
            PlatformInteractionReconciliation::Preserve
        }
    }

    fn physical_drag_capability_loss_reason(
        capability: PlatformCapability,
    ) -> Option<InteractionCancelReason> {
        match capability {
            PlatformCapability::Unknown(_) => {
                Some(InteractionCancelReason::NativeCapabilityUnknown)
            }
            PlatformCapability::Unsupported(_) => {
                Some(InteractionCancelReason::NativeCapabilityUnavailable)
            }
            PlatformCapability::Supported => None,
        }
    }

    pub(in crate::engine) fn clear_platform_drag_feedback(
        &mut self,
        input: InputSequence,
        workspace_changed: bool,
        end_routing: bool,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<(), EngineError> {
        // An active drag can acquire fresh feedback after authority loss. A
        // released drag has frozen its decision and returned its pointer to Idle,
        // so the same invalidation must terminate its presentation obligation.
        self.cancel_pending_release_obligations_input(
            input,
            if workspace_changed {
                InteractionCancelReason::WorkspaceChanged
            } else {
                InteractionCancelReason::SceneUnavailable
            },
            interaction_events,
        );
        let InteractionStatus::Dragging { session } = self.interaction.status() else {
            if workspace_changed {
                self.invalidate_transient(
                    input,
                    InteractionCancelReason::WorkspaceChanged,
                    interaction_events,
                )?;
            }
            return Ok(());
        };
        if workspace_changed && !self.drag_source_is_current(session, input)? {
            let _ = self.cancel_drag(
                input,
                session,
                InteractionCancelReason::SourceVanished,
                interaction_events,
            )?;
            return Ok(());
        }
        let preview_was_present = self.interaction.preview().is_some();
        self.interaction
            .clear_drag_feedback(session)
            .map_err(|_| EngineError::Interaction {
                input,
                source: InteractionCounterError::StateInvariant,
            })?;
        self.clear_drag_continuation(session);
        if preview_was_present {
            interaction_events.push(InteractionEvent::new(
                input,
                self.version,
                InteractionEventKind::PreviewCleared { session },
            ));
        }
        if end_routing {
            self.viewport
                .end_all_drag_routing()
                .map_err(|source| EngineError::Viewport { input, source })?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(in crate::engine) fn reconcile_interaction_after_host_retirement(
        &mut self,
        tick: ReducerTickId,
        host: PresentationHostLease,
        affected_surfaces: &BTreeSet<SurfaceId>,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<(), EngineError> {
        let cause = ReductionCause::PresentationHostRetirement { tick, host };
        self.reconcile_scroll_lifecycle(cause, interaction_events);
        if self
            .cancel_revoked_presentation_caused(cause, interaction_events)?
            .is_some()
        {
            return Ok(());
        }
        match self.presentation_host_retirement_interaction_impact(affected_surfaces) {
            PresentationHostRetirementInteractionImpact::None => {}
            PresentationHostRetirementInteractionImpact::ClearFeedback { end_routing } => {
                let InteractionStatus::Dragging { session } = self.interaction.status() else {
                    return Err(Self::contribution_invariant(
                        cause,
                        "target-only retirement impact requires an active drag".to_owned(),
                    ));
                };
                let preview_was_present = self.interaction.preview().is_some();
                self.interaction
                    .clear_drag_feedback(session)
                    .map_err(|source| Self::contribution_invariant(cause, format!("{source:?}")))?;
                if preview_was_present {
                    interaction_events.push(InteractionEvent::new_caused(
                        cause,
                        self.version,
                        InteractionEventKind::PreviewCleared { session },
                    ));
                }
                if end_routing {
                    self.viewport.end_all_drag_routing().map_err(|source| {
                        EngineError::Viewport {
                            input: self.last_input,
                            source,
                        }
                    })?;
                }
            }
            PresentationHostRetirementInteractionImpact::CancelOwner => {
                self.viewport
                    .end_all_drag_routing()
                    .map_err(|source| EngineError::Viewport {
                        input: self.last_input,
                        source,
                    })?;
                if let Some(status) = self.cancel_interaction_state(None) {
                    interaction_events.push(InteractionEvent::new_caused(
                        cause,
                        self.version,
                        InteractionEventKind::Cancelled {
                            status,
                            reason: InteractionCancelReason::SceneUnavailable,
                        },
                    ));
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    fn presentation_host_retirement_interaction_impact(
        &self,
        surfaces: &BTreeSet<SurfaceId>,
    ) -> PresentationHostRetirementInteractionImpact {
        if surfaces.is_empty() {
            return PresentationHostRetirementInteractionImpact::None;
        }
        match self.interaction.status() {
            InteractionStatus::Idle => PresentationHostRetirementInteractionImpact::None,
            InteractionStatus::Pressed { session } => {
                match self.interaction.active_click(session) {
                    Ok(click) if surfaces.contains(&click.region.surface()) => {
                        PresentationHostRetirementInteractionImpact::CancelOwner
                    }
                    Ok(_) => PresentationHostRetirementInteractionImpact::None,
                    Err(_) => PresentationHostRetirementInteractionImpact::CancelOwner,
                }
            }
            InteractionStatus::Armed { session } => match self.interaction.armed_drag(session) {
                Ok(drag) if surfaces.contains(&drag.source_surface) => {
                    PresentationHostRetirementInteractionImpact::CancelOwner
                }
                Ok(_) => PresentationHostRetirementInteractionImpact::None,
                Err(_) => PresentationHostRetirementInteractionImpact::CancelOwner,
            },
            InteractionStatus::Dragging { session } => {
                match self.interaction.active_drag(session) {
                    Ok(drag)
                        if surfaces.contains(&drag.source_surface)
                            || matches!(
                                &drag.origin,
                                FrozenDragOrigin::Contained(origin)
                                    if surfaces.contains(&origin.surface)
                            ) =>
                    {
                        PresentationHostRetirementInteractionImpact::CancelOwner
                    }
                    Ok(drag) => {
                        let end_routing = false;
                        let target_resource_affected = drag
                            .contained_offer
                            .is_some_and(|offer| surfaces.contains(&offer.anchor().surface()))
                            || drag
                                .drop_affordance()
                                .is_some_and(|affordance| surfaces.contains(&affordance.surface()))
                            || drag.preview().is_some_and(|preview| {
                                surfaces.contains(&preview.public().visual().surface())
                            });
                        if target_resource_affected {
                            PresentationHostRetirementInteractionImpact::ClearFeedback {
                                end_routing,
                            }
                        } else {
                            PresentationHostRetirementInteractionImpact::None
                        }
                    }
                    Err(_) => PresentationHostRetirementInteractionImpact::CancelOwner,
                }
            }
            InteractionStatus::Resizing { session } => {
                match self.interaction.active_resize(session) {
                    Ok(resize) if surfaces.contains(&resize.surface) => {
                        PresentationHostRetirementInteractionImpact::CancelOwner
                    }
                    Ok(_) => PresentationHostRetirementInteractionImpact::None,
                    Err(_) => PresentationHostRetirementInteractionImpact::CancelOwner,
                }
            }
            InteractionStatus::ContainedTransforming { session } => {
                match self.interaction.active_contained_transform(session) {
                    Ok(transform) if surfaces.contains(&transform.surface) => {
                        PresentationHostRetirementInteractionImpact::CancelOwner
                    }
                    Ok(_) => PresentationHostRetirementInteractionImpact::None,
                    Err(_) => PresentationHostRetirementInteractionImpact::CancelOwner,
                }
            }
        }
    }

    pub(in crate::engine) fn reconcile_interaction_after_presentation_observations(
        &mut self,
        tick: ReducerTickId,
        changed_surfaces: &BTreeSet<crate::ids::SurfaceId>,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<(), EngineError> {
        self.reconcile_interaction_after_scene_authority_changes(
            ReductionCause::SurfacePresentationObservationBatch { tick },
            changed_surfaces,
            interaction_events,
        )
    }

    pub(in crate::engine) fn reconcile_interaction_after_ordered_presentation_observation(
        &mut self,
        cause: ReductionCause,
        changed_surfaces: &BTreeSet<crate::ids::SurfaceId>,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<(), EngineError> {
        debug_assert!(matches!(
            cause,
            ReductionCause::PresentationObservation { .. }
        ));
        self.reconcile_interaction_after_scene_authority_changes(
            cause,
            changed_surfaces,
            interaction_events,
        )
    }

    pub(in crate::engine) fn reconcile_interaction_after_surface_contributions(
        &mut self,
        tick: ReducerTickId,
        changed_surfaces: &BTreeSet<crate::ids::SurfaceId>,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<(), EngineError> {
        self.reconcile_interaction_after_scene_authority_changes(
            ReductionCause::SurfaceContributionBatch { tick },
            changed_surfaces,
            interaction_events,
        )
    }

    fn reconcile_interaction_after_scene_authority_changes(
        &mut self,
        cause: ReductionCause,
        changed_surfaces: &BTreeSet<crate::ids::SurfaceId>,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<(), EngineError> {
        self.reconcile_scroll_lifecycle(cause, interaction_events);
        // A continuation preserves source coordinates, never a revoked output.
        // In particular a dropped/captured-unknown result must not be hidden by
        // a live layout compiled for the same gesture.
        if matches!(
            cause,
            ReductionCause::SurfacePresentationObservationBatch { .. }
                | ReductionCause::PresentationObservation { .. }
        ) && let Some(authority) = self.interaction.active_presentation_authority()
            && changed_surfaces.contains(&authority.surface())
            && self.interaction_projection(authority.surface()).is_none()
            && !self
                .interaction
                .active_scene_gesture_continuation()
                .is_some_and(|continuation| {
                    self.scene_gesture_continuation_is_current(continuation)
                })
            && !self.resize_continuation_is_current(authority)
            && let Some(owner) = self.interaction.active_owner()
        {
            self.cancel_gesture_owner(
                cause,
                owner,
                InteractionCancelReason::SceneUnavailable,
                interaction_events,
            )?;
            return Ok(());
        }
        if self
            .cancel_revoked_presentation_caused(cause, interaction_events)?
            .is_some()
        {
            return Ok(());
        }
        if changed_surfaces.is_empty() {
            return Ok(());
        }
        let pending_projection_lost = self
            .pending_mutation
            .as_ref()
            .and_then(PendingMutation::drag_release)
            .is_some_and(|pending| {
                changed_surfaces.contains(&pending.preview.scene().surface())
                    && !self.drag_preview_authority_is_current(&pending.drag)
            });
        if pending_projection_lost {
            self.cancel_pending_release_obligations_caused(
                cause,
                InteractionCancelReason::SceneUnavailable,
                interaction_events,
            );
        }
        match self.interaction.status() {
            InteractionStatus::Pressed { session } => {
                let click = self
                    .interaction
                    .active_click(session)
                    .map_err(|source| Self::contribution_invariant(cause, format!("{source:?}")))?
                    .clone();
                if changed_surfaces.contains(&click.region.surface()) {
                    let current = self
                        .presentation_authority
                        .scene
                        .ready_surface(click.region.surface());
                    let lineage_matches = current.is_some_and(|current| {
                        current.stamp().requirement() == click.measurement
                            && current
                                .coordinate_capture()
                                .same_projection_authority(click.coordinates)
                    });
                    if !lineage_matches {
                        let status = self.interaction.cancel_click(session).map_err(|source| {
                            Self::contribution_invariant(cause, format!("{source:?}"))
                        })?;
                        interaction_events.push(InteractionEvent::new_caused(
                            cause,
                            self.version,
                            InteractionEventKind::Cancelled {
                                status,
                                reason: InteractionCancelReason::SceneUnavailable,
                            },
                        ));
                    }
                }
            }
            InteractionStatus::Dragging { session } => {
                let drag = self
                    .interaction
                    .active_drag(session)
                    .map_err(|source| Self::contribution_invariant(cause, format!("{source:?}")))?
                    .clone();
                if changed_surfaces.contains(&drag.source_surface)
                    && !self.drag_source_presentation_allows_targeting(&drag)
                {
                    // A gesture can keep capture while its source is unavailable.
                    // A dwell cannot span a gap in which motion cannot retarget it.
                    self.clear_drag_continuation(session);
                }
                if matches!(cause, ReductionCause::SurfaceContributionBatch { .. })
                    && drag.preview().is_some_and(|preview| match preview.proof() {
                        PreviewProof::Native { .. } => self.native_drag_source_is_presented(&drag),
                        _ => self.drag_preview_authority_is_current(&drag),
                    })
                {
                    // Compiling a successor does not revoke a proposal resolved
                    // against the exact output which is still actually visible.
                    return Ok(());
                }
                // Promoting the exact preview is an authority change, not a
                // loss of its target. Retirements still remove ready_surface.
                if matches!(
                    cause,
                    ReductionCause::SurfacePresentationObservationBatch { .. }
                        | ReductionCause::PresentationObservation { .. }
                ) && drag.preview().is_some_and(|preview| {
                    preview.painted()
                        && self
                            .presentation_authority
                            .scene
                            .ready_surface(preview.public().token().scene().surface())
                            .is_some_and(|_| self.drag_preview_authority_is_current(&drag))
                }) {
                    return Ok(());
                }
                let affected = drag.preview().is_some_and(|preview| {
                    changed_surfaces.contains(&preview.public().token().scene().surface())
                });
                let position_affected = drag
                    .last_advanced_position()
                    .and_then(ManipulationPositionKey::surface)
                    .is_some_and(|surface| changed_surfaces.contains(&surface));
                let source_projection_owned =
                    self.current_contained_projection_is_owned(drag.source_surface);
                let source_projection_only = source_projection_owned
                    && (drag.preview().is_none() || self.drag_preview_authority_is_current(&drag));
                if (affected || position_affected) && !source_projection_only {
                    let changed = if source_projection_owned {
                        // A new destination layout can retire the old target
                        // without revoking the source's validated movement.
                        self.interaction.clear_drag_target_feedback(session)
                    } else {
                        self.interaction.clear_drag_feedback(session)
                    }
                    .map_err(|source| Self::contribution_invariant(cause, format!("{source:?}")))?;
                    if changed {
                        interaction_events.push(InteractionEvent::new_caused(
                            cause,
                            self.version,
                            InteractionEventKind::PreviewCleared { session },
                        ));
                    }
                }
            }
            InteractionStatus::ContainedTransforming { session } => {
                let transform = self
                    .interaction
                    .active_contained_transform(session)
                    .map_err(|source| Self::contribution_invariant(cause, format!("{source:?}")))?;
                let affected = changed_surfaces.contains(&transform.surface)
                    && (transform.preview.is_some()
                        || self.scene().ready_candidate(transform.surface).is_some());
                let compatible = self.contained_transform_layout_is_compatible(transform)
                    && (transform.preview.is_none()
                        || self.current_contained_projection_is_owned(transform.surface));
                if affected && !compatible {
                    let status = self
                        .interaction
                        .cancel_contained_transform(session)
                        .map_err(|source| {
                            Self::contribution_invariant(cause, format!("{source:?}"))
                        })?;
                    interaction_events.push(InteractionEvent::new_caused(
                        cause,
                        self.version,
                        InteractionEventKind::Cancelled {
                            status,
                            reason: InteractionCancelReason::SceneUnavailable,
                        },
                    ));
                }
            }
            InteractionStatus::Idle
            | InteractionStatus::Armed { .. }
            | InteractionStatus::Resizing { .. } => {}
        }
        Ok(())
    }
}
