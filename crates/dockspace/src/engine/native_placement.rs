use super::*;
use crate::platform::registry::{NativePlacementRoster, ViewportRegistryError};

impl DockEngine {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn reduce_native_surface_placements(
        &mut self,
        input: InputSequence,
        provider: PlatformObservationLease,
        expected: WorkspaceVersion,
        window: crate::platform::viewport::WindowBinding,
        roster: NativePlacementRoster<'_>,
        focus_causal: FocusCausalStamp,
        context: PlatformSnapshotReductionContext<'_>,
    ) -> Result<InputOutcome, EngineError> {
        if expected != self.version {
            return Ok(InputOutcome::StaleRejected {
                expected,
                accepted_base: self.version,
            });
        }
        if let Some(rejected) = self.platform_provider_rejection(provider) {
            return Ok(rejected);
        }
        let Some(record) = self
            .viewport
            .registry()
            .window(window)
            .filter(|record| match roster {
                NativePlacementRoster::Explicit(_) => {
                    record.role() == ViewportRole::Child
                        || record.ownership() == ViewportOwnership::External
                }
                NativePlacementRoster::WholeClient(_) => {
                    record.role() == ViewportRole::Root
                        && record.ownership() == ViewportOwnership::External
                }
            })
        else {
            return Err(EngineError::Viewport {
                input,
                source: ViewportCoordinatorError::Registry(
                    ViewportRegistryError::WindowPlacementUnavailable { binding: window },
                ),
            });
        };
        let child = (record.role() == ViewportRole::Child).then(|| record.observation_binding());
        let mut removed_root_surfaces = Vec::new();
        if child.is_none() {
            for (surface, _) in roster.entries() {
                let conflict = if self.workspace.surface(surface).is_none() {
                    Some(ViewportRegistryError::MissingSurface { surface })
                } else if self.surface_recovery.bound.contains_key(&surface)
                    || self.viewport.has_surface_establishment(surface)
                {
                    Some(ViewportRegistryError::SurfaceAlreadyRegistered { surface })
                } else {
                    None
                };
                if let Some(error) = conflict {
                    return Err(EngineError::Viewport {
                        input,
                        source: ViewportCoordinatorError::Registry(error),
                    });
                }
            }
            for existing in self.viewport.registry().bindings_for_window(window) {
                let surface = existing.surface();
                if roster.entries().any(|(declared, _)| declared == surface) {
                    continue;
                }
                if self
                    .surface_recovery
                    .bound
                    .values()
                    .any(|bound| bound.obligation.target().host_surface() == surface)
                {
                    return Err(EngineError::Viewport {
                        input,
                        source: ViewportCoordinatorError::Registry(
                            ViewportRegistryError::WindowPlacementUnavailable { binding: window },
                        ),
                    });
                }
                removed_root_surfaces.push(surface);
            }
        }
        let dependencies = self.platform_interaction_dependencies();
        let changed = self
            .viewport
            .set_window_placement_roster(window, roster)
            .map_err(|source| EngineError::Viewport { input, source })?;
        if child.is_none() {
            for surface in removed_root_surfaces {
                self.surface_recovery.anchors.remove(&surface);
            }
            self.issue_root_recovery_anchors(input, roster.entries().map(|(surface, _)| surface))?;
        }
        let placements_changed = !changed.is_empty();
        let revokes_coordinates =
            dependencies.has_revoked_coordinates(|binding| changed.contains(&binding.surface()));
        for surface in changed {
            if child.is_none() || self.scene().surface(surface).is_some() {
                self.invalidate_surface_coordinate_scene(surface)
                    .map_err(|source| Self::scene_revision_error(input, source))?;
            }
        }
        if revokes_coordinates {
            self.clear_platform_drag_feedback(input, false, false, context.interaction_events)?;
        }
        if let Some(child) = child.filter(|_| placements_changed) {
            let actions = self
                .viewport
                .refresh_child_placement_readiness(child)
                .map_err(|source| EngineError::Viewport { input, source })?;
            if !actions.is_empty() {
                let recovery_batch = self.freeze_surface_recovery_batch(input, &actions)?;
                self.reduce_platform_lifecycle_actions(
                    input,
                    provider,
                    focus_causal,
                    &actions,
                    &recovery_batch,
                    context,
                )?;
            }
        }
        Ok(InputOutcome::NativeSurfacePlacementsChanged {
            window,
            changed: placements_changed,
        })
    }
}
