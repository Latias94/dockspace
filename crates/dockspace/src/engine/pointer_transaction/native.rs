//! Pointer-driven native placement and delivery through the shared create saga.

use super::*;
use crate::platform::coordinates::TearOffGrabOffset;

impl DockEngine {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_journal_native_delivery(
        &mut self,
        cause: ReductionCause,
        focus_causal: FocusCausalStamp,
        drag: crate::interaction::NativeDragTearOff,
        source_presentation: PresentedSurfaceAuthority,
        payload: MovePayload,
        pane_focus: PaneFocusDisposition,
        command: WorkspaceCommand,
        offer: NativePresentationOffer,
        policy: &DockPolicySnapshot,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<InteractionOutcome, EngineError> {
        let session = drag.session();
        let proposal = offer.proposal();
        if !matches!(proposal.placement(), NativePlacementProof::TearOff(_)) {
            return Ok(InteractionOutcome::Rejected(
                InteractionRejection::TargetChanged,
            ));
        }
        if !self
            .viewport
            .native_placement_is_current(proposal.placement())
        {
            return Ok(InteractionOutcome::Rejected(
                InteractionRejection::TargetChanged,
            ));
        }
        let normalized = crate::platform::frame::NativeCreateProposal::from_tear_off(proposal)
            .with_drag_tear_off(drag);
        let request = match self.start_native_root_create(
            cause,
            focus_causal,
            source_presentation,
            payload,
            command,
            normalized,
            pane_focus,
            &[],
            policy,
        )? {
            Ok(request) => request,
            Err(rejection) => {
                return Ok(InteractionOutcome::Rejected(
                    InteractionRejection::CommandRejected(
                        rejection.into_interaction_command_error(),
                    ),
                ));
            }
        };
        interaction_events.push(InteractionEvent::new_caused(
            cause,
            self.version,
            InteractionEventKind::NativePresentationRequested(request),
        ));
        Ok(InteractionOutcome::DragDelivered {
            session,
            delivery: InteractionDelivery::NativeRequested(request),
        })
    }

    /// Resolves native placement separately from the actual desktop hover.
    /// Foreign windows remain opaque docking blockers; an explicit edge-local
    /// intent can only request creation through this drag's existing authority.
    pub(super) fn resolve_journal_native_preview(
        &self,
        cause: ReductionCause,
        drag: &crate::interaction::ActiveDrag,
        edge: &PointerEdge,
        desktop_route: Option<DesktopRouteValidation>,
        policy: &DockPolicySnapshot,
    ) -> Result<PreviewDecision, EngineError> {
        let intent = edge.native_tear_off();
        let placement = match desktop_route {
            Some(DesktopRouteValidation::Known(ValidatedDesktopRoute::NoWindow {
                position: Authority::Known(position),
                work_area,
            })) => intent
                .map(|intent| (position, intent.work_area))
                .or_else(|| match work_area {
                    Authority::Known(work_area) => Some((position, work_area)),
                    Authority::Unknown(_) => None,
                }),
            Some(DesktopRouteValidation::Known(ValidatedDesktopRoute::Foreign {
                position: Authority::Known(position),
            })) => intent.map(|intent| (position, intent.work_area)),
            _ => None,
        };
        let Some((desktop_position, work_area_route)) = placement else {
            return Ok(PreviewDecision::Clear(
                PreviewResolutionStatus::NativePlacementUnavailable,
            ));
        };
        if intent
            .and_then(|intent| intent.drag)
            .is_some_and(|identity| identity != drag.tear_off_key())
        {
            return Ok(PreviewDecision::Clear(PreviewResolutionStatus::Rejected));
        }
        let pointer_provider = drag.owner.lease();
        if self.platform_provider() != Some(work_area_route.provider())
            || self.viewport.work_area_generation() != work_area_route.generation()
        {
            return Ok(PreviewDecision::Clear(
                PreviewResolutionStatus::NativePlacementUnavailable,
            ));
        }
        let Some(work_area) = self.viewport.work_area(work_area_route.token()) else {
            return Ok(PreviewDecision::Clear(
                PreviewResolutionStatus::NativePlacementUnavailable,
            ));
        };
        if policy.check_tear_off(TearOffPresentation::Native).is_err() {
            return Ok(PreviewDecision::Clear(PreviewResolutionStatus::Rejected));
        }
        let source_input = self.native_drag_source_input(drag);
        let capability = self.viewport.physical_native_drag_capability(source_input);
        if !capability.is_supported() || !self.physical_drag_has_route(drag, edge) {
            let status = Self::physical_drag_preview_status(capability);
            return Ok(PreviewDecision::Clear(status));
        }
        if matches!(
            desktop_route,
            Some(DesktopRouteValidation::Known(
                ValidatedDesktopRoute::NoWindow { .. }
            ))
        ) && !is_primary_release(edge)
            && !drag
                .preview()
                .is_some_and(|preview| matches!(preview.proof(), PreviewProof::Native { .. }))
            && self.native_pointer_is_near_dock_window_border(desktop_position)
        {
            return Ok(PreviewDecision::Clear(PreviewResolutionStatus::KnownNone));
        }
        let Some(reservation) = drag.journal_presentation_reservation else {
            return Ok(PreviewDecision::Clear(
                PreviewResolutionStatus::NativePlacementUnavailable,
            ));
        };
        let Some((source_geometry, initial_pointer)) = drag.tear_off_source_geometry() else {
            return Ok(PreviewDecision::Clear(PreviewResolutionStatus::Unavailable));
        };
        let grab_offset = if let Some(offset) = source_geometry.tab_grab_offset {
            TearOffGrabOffset::Tab(offset)
        } else {
            let Ok(offset) = LogicalSize::new(
                initial_pointer.x() - source_geometry.source_rect.x(),
                initial_pointer.y() - source_geometry.source_rect.y(),
            ) else {
                return Ok(PreviewDecision::Clear(PreviewResolutionStatus::Rejected));
            };
            TearOffGrabOffset::Source(offset)
        };
        let request = TearOffPlacementRequest::new(
            grab_offset,
            source_geometry.source_rect.size(),
            source_geometry.minimum_size,
            work_area_route.token(),
        );
        let placement = match solve_tear_off_placement(
            pointer_provider,
            work_area_route.provider(),
            edge.pointer(),
            source_input,
            desktop_position,
            work_area,
            work_area_route.generation(),
            request,
        ) {
            Ok(placement) => placement,
            Err(_) => {
                return Ok(PreviewDecision::Clear(
                    PreviewResolutionStatus::NativePlacementUnavailable,
                ));
            }
        };
        if placement.pointer() != drag.owner.pointer()
            || placement.desktop_position() != desktop_position
        {
            return Ok(PreviewDecision::Clear(
                PreviewResolutionStatus::NativePlacementUnavailable,
            ));
        }
        let source_scene = self
            .presentation_authority
            .scene
            .ready_surface(drag.source_surface)
            .map(|ready| ready.stamp());
        let Some(source_scene) = source_scene else {
            return Ok(PreviewDecision::Clear(PreviewResolutionStatus::Unavailable));
        };
        // The presented source establishes the drag. A pending cue belongs to
        // the current source candidate, even while an older output is visible.
        let cue_scene = self
            .scene()
            .ready_candidate(drag.source_surface)
            .map_or(source_scene, |candidate| candidate.stamp());
        let command = Self::tear_off_command_from_complete_root(
            &drag.payload,
            RootPresentationTarget::NewSurface {
                surface: reservation.surface,
            },
            reservation.root,
            drag.complete_root.clone(),
        );
        let staged = match self.stage_journal_workspace_command(cause, &command, policy)? {
            Ok(staged) => staged,
            Err(_) => return Ok(PreviewDecision::Clear(PreviewResolutionStatus::Rejected)),
        };
        let recovery_anchor = self
            .surface_recovery_target(drag.source_surface)
            .map(|target| target.anchor())
            .or_else(|| {
                self.surface_recovery
                    .anchors
                    .get(&drag.source_surface)
                    .copied()
            });
        let Some(recovery_anchor) = recovery_anchor else {
            return Ok(PreviewDecision::Clear(PreviewResolutionStatus::Rejected));
        };
        let recovery_target = SurfaceRecoveryTarget::with_converted_main(
            recovery_anchor,
            ConvertedMainRecovery::new(
                reservation.root,
                reservation.floating,
                source_geometry.minimum_size,
            ),
        );
        let obligation = self.authorize_surface_recovery_obligation(
            self.last_input,
            SurfaceRecoveryObligationId::default(),
            &staged.publication.workspace,
            reservation.surface,
            recovery_target,
            policy,
        );
        if obligation.is_err() {
            return Ok(PreviewDecision::Clear(PreviewResolutionStatus::Rejected));
        }
        let offer = NativePresentationOffer::new(
            NativeTearOffProposal::new(
                reservation.surface,
                reservation.root,
                placement,
                ConvertedMainRecovery::new(
                    reservation.root,
                    reservation.floating,
                    source_geometry.minimum_size,
                ),
            )
            .map_err(|error| EngineError::PointerInteractionInvariant {
                cause,
                detail: error.to_string(),
            })?,
            None,
        );
        Ok(PreviewDecision::Publish {
            scene: cue_scene,
            visual: PreviewVisual::Native {
                host_surface: drag.source_surface,
                target_surface: reservation.surface,
                placement: offer.proposal().physical_placement(),
            },
            proof: Box::new(PreviewProof::Native { command, offer }),
            tab_strip: None,
        })
    }

    // Apply a re-entry margin to new live cues only. Docking and release still
    // use the contemporaneous hover and their normal authority checks.
    fn native_pointer_is_near_dock_window_border(
        &self,
        point: crate::geometry::PhysicalPoint,
    ) -> bool {
        let margin = self.presentation_config().native_tear_off_edge_hysteresis();
        if margin == 0.0 {
            return false;
        }
        self.viewport
            .registry()
            .windows()
            .filter(|window| {
                window.is_routeable()
                    && window
                        .input_observation()
                        .and_then(|input| input.known_state())
                        == Some(crate::platform::WindowInputState::ReceivesInput)
            })
            .any(|window| {
                let Some(coordinates) = window.coordinates() else {
                    return false;
                };
                let Some(bounds) = coordinates
                    .outer_bounds()
                    .or_else(|| coordinates.content_bounds())
                else {
                    return false;
                };
                if bounds.contains(point) {
                    return false;
                }
                let dx = (bounds.x() - point.x())
                    .max(point.x() - bounds.max().x())
                    .max(0.0);
                let dy = (bounds.y() - point.y())
                    .max(point.y() - bounds.max().y())
                    .max(0.0);
                let physical_margin = margin * coordinates.native_scale_factor().get();
                physical_margin.is_finite() && dx.hypot(dy) <= physical_margin
            })
    }

    /// Finds a fresh external placement that shares the current source cue.
    pub(super) fn native_placement_for_current_cue(
        &self,
        drag: &crate::interaction::ActiveDrag,
        decision: &PreviewDecision,
    ) -> Option<crate::platform::coordinates::TearOffPlacementProof> {
        let PreviewDecision::Publish {
            scene,
            visual:
                PreviewVisual::Native {
                    host_surface,
                    target_surface,
                    ..
                },
            proof,
            ..
        } = decision
        else {
            return None;
        };
        let previous = drag.preview()?;
        let PreviewVisual::Native {
            host_surface: previous_host,
            target_surface: previous_target,
            ..
        } = previous.public().visual()
        else {
            return None;
        };
        let (
            PreviewProof::Native {
                command: previous_command,
                ..
            },
            PreviewProof::Native { command, offer },
        ) = (previous.proof(), proof.as_ref())
        else {
            return None;
        };
        let NativePlacementProof::TearOff(placement) = offer.proposal().placement() else {
            return None;
        };
        let previous_scene = previous
            .presented_on()
            .unwrap_or(previous.public().token().scene());
        (host_surface == previous_host
            && target_surface == previous_target
            && command == previous_command
            && previous_scene == *scene
            && self
                .scene()
                .ready_candidate(*host_surface)
                .is_some_and(|candidate| candidate.stamp() == *scene))
        .then_some(*placement)
    }

    pub(super) fn physical_drag_has_route(
        &self,
        drag: &crate::interaction::ActiveDrag,
        edge: &PointerEdge,
    ) -> bool {
        let Some(binding) = self.viewport.confirmed_drag_source(drag.owner.pointer()) else {
            return false;
        };
        if binding.surface() != drag.source_surface {
            return false;
        }
        if self.viewport.drag_source_input(drag.owner.pointer())
            != Some(crate::platform::NativeDragSourceInput::Preserve)
        {
            return true;
        }
        // Edge delivery proves the source even when persistent capture is unobservable.
        // The journal gate also checks post-edge capture relinquishment on release.
        edge.delivery_owner()
            == Authority::Known(PointerEventDeliveryOwner::Native(binding.window()))
            && matches!(
                self.journal_capture_action_gate(
                    drag.owner,
                    edge.capture_owner(),
                    is_primary_release(edge)
                ),
                Ok(JournalCaptureActionGate::Authorized)
            )
    }

    pub(super) fn physical_drag_preview_status(
        capability: PlatformCapability,
    ) -> PreviewResolutionStatus {
        match capability {
            PlatformCapability::Unknown(_) => PreviewResolutionStatus::NativeCapabilityUnknown,
            PlatformCapability::Unsupported(_) => {
                PreviewResolutionStatus::NativeCapabilityUnavailable
            }
            PlatformCapability::Supported => PreviewResolutionStatus::Rejected,
        }
    }
}

fn is_primary_release(edge: &PointerEdge) -> bool {
    matches!(
        edge.kind(),
        PointerEdgeKind::ButtonReleased(PointerButton::Primary)
            | PointerEdgeKind::ContactEnded(PointerButton::Primary)
    )
}
