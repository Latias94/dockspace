//! Reduce prepared surface contributions and publish their scene candidates.

use super::*;

impl DockEngine {
    pub(in crate::engine) fn reduce_surface_contribution_with_interaction_events(
        &mut self,
        tick: ReducerTickId,
        mut contribution: PreparedSurfaceContribution,
        policy_revision: PolicyRevision,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<SurfaceContributionOutcome, EngineError> {
        let surface = contribution.surface();
        if contribution.invalidated_resize.is_some()
            && !self.invalidated_resize_contribution_is_current(&contribution)
        {
            return Ok(SurfaceContributionOutcome::Rejected {
                surface,
                reason: SurfaceContributionRejection::ResizeProjectionChanged { surface },
            });
        }
        let invalidated = contribution.invalidated_resize.take();
        let base = contribution.token.base();
        let outcome = self.reduce_surface_contribution(tick, contribution, policy_revision)?;
        if matches!(outcome, SurfaceContributionOutcome::Ready { .. })
            && let Some(invalidated) = invalidated
        {
            self.cancel_gesture_owner(
                ReductionCause::SurfaceContribution {
                    tick,
                    surface,
                    base,
                },
                invalidated.owner,
                InteractionCancelReason::SceneUnavailable,
                interaction_events,
            )?;
        }
        Ok(outcome)
    }

    pub(in crate::engine) fn reduce_surface_contribution(
        &mut self,
        tick: ReducerTickId,
        contribution: PreparedSurfaceContribution,
        policy_revision: PolicyRevision,
    ) -> Result<SurfaceContributionOutcome, EngineError> {
        if contribution.invalidated_resize.is_some() {
            return Err(EngineError::ReductionCauseInvariant {
                detail: "resize-invalidating measurements require the interaction event boundary",
            });
        }
        let token = contribution.token;
        let surface = token.surface();
        let cause = ReductionCause::SurfaceContribution {
            tick,
            surface,
            base: token.base(),
        };
        let current = self
            .presentation_authority
            .scene
            .surface(surface)
            .map(SurfaceScene::stamp);
        if current != Some(token.base()) {
            return Ok(SurfaceContributionOutcome::Rejected {
                surface,
                reason: SurfaceContributionRejection::StaleBase {
                    submitted: token.base(),
                    current,
                },
            });
        }
        if contribution.policy_revision != policy_revision {
            return Ok(SurfaceContributionOutcome::Rejected {
                surface,
                reason: SurfaceContributionRejection::PolicyAuthorityChanged {
                    submitted: contribution.policy_revision,
                    current: policy_revision,
                },
            });
        }
        if !Self::coordinate_capture_matches_current(
            token.coordinates,
            self.viewport.viewport(surface),
            self.viewport.surface_coordinate_authority(surface),
        ) {
            return Ok(SurfaceContributionOutcome::Rejected {
                surface,
                reason: SurfaceContributionRejection::CoordinateAuthorityChanged { surface },
            });
        }

        match contribution.state {
            PreparedSurfaceContributionState::Ready { plan } => {
                let geometry =
                    |projection: Option<crate::presentation::scene::ContainedLayoutProjection>| {
                        projection.map(|mut projection| {
                            projection.target_basis = None;
                            projection
                        })
                    };
                if geometry(plan.contained_projection())
                    != geometry(self.contained_layout_projection(surface))
                {
                    return Ok(SurfaceContributionOutcome::Rejected {
                        surface,
                        reason: SurfaceContributionRejection::ContainedProjectionChanged {
                            surface,
                        },
                    });
                }
                let resolved_tab_offsets = plan
                    .tab_bar_records()
                    .iter()
                    .map(|record| {
                        #[cfg(test)]
                        crate::interaction::targeting::resolver::structural_work::record_selection_lookup();
                        let id = *record.id();
                        let selected = plan.selected_in_tabs(id.tabs);
                        (
                            id,
                            record.scroll_offset(),
                            selected,
                            record.layout_viewport().width(),
                        )
                    })
                    .collect::<Vec<_>>();
                let resolved_menu_offset = plan
                    .tab_list_menu_records()
                    .first()
                    .map(|menu| (menu.session(), menu.scroll_offset()));
                let output_serial = self.presentation_authority.issue_scene_output()?;
                let (stamp, ticket) = self
                    .presentation_authority
                    .scene
                    .install_ready(
                        plan,
                        token.coordinates,
                        self.authority_domain,
                        output_serial,
                    )
                    .map_err(|source| Self::contribution_invariant(cause, source.to_string()))?;
                self.presentation_authority
                    .tab_strip_states
                    .adopt_resolved_scroll_offsets(surface, resolved_tab_offsets)
                    .map_err(|source| Self::contribution_invariant(cause, source.to_string()))?;
                if let Some((session, offset)) = resolved_menu_offset {
                    self.presentation_authority
                        .tab_strip_states
                        .adopt_resolved_menu_scroll_offset(session, offset)
                        .map_err(|source| {
                            Self::contribution_invariant(cause, source.to_string())
                        })?;
                }
                self.presentation_authority.last_presentation_output_serial = output_serial;
                #[cfg(feature = "motion")]
                match contribution.next_motion {
                    Some(state) => {
                        self.presentation_authority
                            .motion
                            .surfaces
                            .insert(surface, state);
                    }
                    None => {
                        self.presentation_authority.motion.surfaces.remove(&surface);
                    }
                }
                if self
                    .presentation_authority
                    .selection_rebind
                    .as_ref()
                    .is_some_and(|rebind| rebind.surface == surface)
                {
                    self.presentation_authority.selection_rebind = None;
                }
                Ok(SurfaceContributionOutcome::Ready {
                    surface,
                    stamp,
                    ticket,
                })
            }
            PreparedSurfaceContributionState::Retained { ticket } => {
                let retained = self
                    .presentation_authority
                    .scene
                    .surface(surface)
                    .and_then(SurfaceScene::ready)
                    .filter(|ready| {
                        ready.output_ticket() == ticket
                            && ready
                                .coordinate_capture()
                                .same_projection_authority(token.coordinates)
                    })
                    .map(|ready| (ready.stamp(), ready.output_ticket()));
                match retained {
                    Some((stamp, ticket)) => Ok(SurfaceContributionOutcome::Retained {
                        surface,
                        stamp,
                        ticket,
                    }),
                    None => Ok(SurfaceContributionOutcome::Rejected {
                        surface,
                        reason: SurfaceContributionRejection::StaleBase {
                            submitted: token.base(),
                            current: self
                                .presentation_authority
                                .scene
                                .surface(surface)
                                .map(SurfaceScene::stamp),
                        },
                    }),
                }
            }
            PreparedSurfaceContributionState::Unavailable(reason) => {
                self.publish_unavailable_contribution(cause, surface, reason)
            }
        }
    }

    fn publish_unavailable_contribution(
        &mut self,
        cause: ReductionCause,
        surface: crate::ids::SurfaceId,
        reason: SurfaceContributionUnavailableReason,
    ) -> Result<SurfaceContributionOutcome, EngineError> {
        let has_paint_fallback = matches!(
            self.presentation_authority.scene.surface(surface),
            Some(SurfaceScene::Stale(_))
        ) || matches!(
            self.presentation_authority.scene.surface(surface),
            Some(SurfaceScene::Ready(ready)) if ready.paint_fallback().is_some()
        );
        let stamp = match (reason, has_paint_fallback) {
            (SurfaceContributionUnavailableReason::EmptyBounds, _) => self
                .presentation_authority
                .scene
                .replace_with_bootstrap(surface, BootstrapSurfaceSceneReason::EmptyBounds),
            (SurfaceContributionUnavailableReason::MeasurementsUnavailable(authority), true) => {
                self.presentation_authority.scene.demote_to_stale(
                    surface,
                    StaleSurfaceSceneReason::MeasurementsUnavailable(authority),
                )
            }
            (SurfaceContributionUnavailableReason::MeasurementsUnavailable(authority), false) => {
                self.presentation_authority.scene.replace_with_bootstrap(
                    surface,
                    BootstrapSurfaceSceneReason::MeasurementsUnavailable(authority),
                )
            }
            (SurfaceContributionUnavailableReason::CoordinateAuthorityUnavailable, true) => {
                self.presentation_authority.scene.demote_to_stale(
                    surface,
                    StaleSurfaceSceneReason::CoordinateAuthorityUnavailable,
                )
            }
            (SurfaceContributionUnavailableReason::CoordinateAuthorityUnavailable, false) => {
                self.presentation_authority.scene.replace_with_bootstrap(
                    surface,
                    BootstrapSurfaceSceneReason::CoordinateAuthorityUnavailable,
                )
            }
            (
                SurfaceContributionUnavailableReason::PopupGeometryUnavailable { reason, .. },
                true,
            ) => self.presentation_authority.scene.demote_to_stale(
                surface,
                StaleSurfaceSceneReason::PopupGeometryUnavailable(reason),
            ),
            (
                SurfaceContributionUnavailableReason::PopupGeometryUnavailable { reason, .. },
                false,
            ) => self.presentation_authority.scene.replace_with_bootstrap(
                surface,
                BootstrapSurfaceSceneReason::PopupGeometryUnavailable(reason),
            ),
        }
        .map_err(|source| Self::contribution_invariant(cause, source.to_string()))?;
        #[cfg(feature = "motion")]
        if matches!(
            reason,
            SurfaceContributionUnavailableReason::EmptyBounds
                | SurfaceContributionUnavailableReason::MeasurementsUnavailable(_)
        ) {
            self.presentation_authority.motion.surfaces.remove(&surface);
        }
        Ok(SurfaceContributionOutcome::Unavailable {
            surface,
            stamp,
            reason,
        })
    }

    pub(in crate::engine) fn settle_popup_geometry_unavailability_after_surface_contributions(
        &mut self,
        tick: ReducerTickId,
        outcomes: &[SurfaceContributionOutcome],
        changed_surfaces: &mut BTreeSet<SurfaceId>,
    ) -> Result<(), EngineError> {
        let Some(session) = self
            .presentation_authority
            .tab_strip_states
            .active_menu()
            .map(|menu| menu.session())
        else {
            return Ok(());
        };
        let popup = self
            .presentation_authority
            .presentation_requirements
            .popup();
        if popup.session() != Some(session) || popup.owner() != Some(session.key()) {
            return Ok(());
        }
        let owner_unavailable = outcomes.iter().any(|outcome| {
            matches!(
                outcome,
                SurfaceContributionOutcome::Unavailable {
                    surface,
                    reason:
                        SurfaceContributionUnavailableReason::PopupGeometryUnavailable {
                            session: actual,
                            ..
                        },
                    ..
                } if *surface == session.key().surface() && *actual == session
            )
        });
        if !owner_unavailable {
            return Ok(());
        }

        let cause = ReductionCause::SurfaceContributionBatch { tick };
        let before_authorities = self.presentation_authority.scene.interaction_authorities();
        let mut tab_strip_states = self.presentation_authority.tab_strip_states.clone();
        let delta = tab_strip_states
            .close_tab_list_menu(session)
            .map_err(|source| Self::tab_strip_state_invariant(cause, source))?;
        self.presentation_authority.tab_strip_states = tab_strip_states;
        self.consume_tab_strip_state_delta(cause, &delta)?;
        let after_authorities = self.presentation_authority.scene.interaction_authorities();
        changed_surfaces.extend(
            before_authorities
                .keys()
                .chain(after_authorities.keys())
                .copied()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .filter(|surface| {
                    before_authorities.get(surface) != after_authorities.get(surface)
                }),
        );
        Ok(())
    }

    pub(super) fn contribution_invariant(cause: ReductionCause, detail: String) -> EngineError {
        match cause {
            ReductionCause::SurfaceContribution { surface, base, .. } => {
                EngineError::SurfaceContributionInvariant {
                    surface,
                    base,
                    detail,
                }
            }
            ReductionCause::Input { .. } => EngineError::ReductionCauseInvariant {
                detail: "surface contribution helper received an input cause",
            },
            ReductionCause::PointerEdge { .. } => EngineError::ReductionCauseInvariant {
                detail: "surface contribution helper received a pointer-edge cause",
            },
            ReductionCause::PointerProviderRetirement { .. } => {
                EngineError::ReductionCauseInvariant {
                    detail: "surface contribution helper received a pointer-provider retirement cause",
                }
            }
            ReductionCause::PlatformProviderReplacement { .. } => {
                EngineError::ReductionCauseInvariant {
                    detail: "surface contribution helper received a platform-provider replacement cause",
                }
            }
            ReductionCause::SurfacePresentationObservationBatch { tick } => {
                EngineError::SurfacePresentationObservationBatchInvariant { tick, detail }
            }
            ReductionCause::PresentationObservation { .. } => {
                EngineError::ReductionCauseInvariant {
                    detail: "surface contribution helper received a presentation-observation cause",
                }
            }
            ReductionCause::SurfaceContributionBatch { tick } => {
                EngineError::SurfaceContributionBatchInvariant { tick, detail }
            }
            ReductionCause::PresentationHostRetirement { tick, .. } => {
                EngineError::PresentationHostRetirementInvariant { tick, detail }
            }
        }
    }
}
