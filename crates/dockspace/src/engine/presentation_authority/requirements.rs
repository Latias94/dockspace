//! Workspace revision and per-surface presentation requirements.

use super::*;
use crate::engine::native_projection::NativeFirstLiveProjection;

impl DockEngine {
    pub(in crate::engine) fn advance_revision(
        &mut self,
        input: InputSequence,
    ) -> Result<(), EngineError> {
        self.presentation_authority.selection_rebind = None;
        let revision = self
            .version
            .revision()
            .checked_next()
            .ok_or(EngineError::WorkspaceRevisionExhausted { input })?;
        self.version = WorkspaceVersion::new(self.version.epoch(), revision);
        self.reconcile_close_scopes();
        self.rebuild_presentation_requirements(input)?;
        Ok(())
    }

    pub(in crate::engine) fn advance_selection_revision(
        &mut self,
        input: InputSequence,
        source: &crate::graph::command::TabSource,
    ) -> Result<(), EngineError> {
        self.presentation_authority.selection_rebind = None;
        let revision = self
            .version
            .revision()
            .checked_next()
            .ok_or(EngineError::WorkspaceRevisionExhausted { input })?;
        self.version = WorkspaceVersion::new(self.version.epoch(), revision);
        self.reconcile_close_scopes();
        let eligible = source.tab().item().is_some()
            && self
                .workspace
                .root_structure(source.root())
                .is_some_and(|structure| !structure.has_composition())
            && self.viewport.native_create_sagas().next().is_none()
            && self.surface_recovery.state.is_empty()
            && self.surface_recovery.bound.is_empty()
            && self.presentation_requirements().config()
                == self.presentation_authority.presentation_config_revision
            && self.presentation_requirements().popup()
                == self
                    .presentation_authority
                    .tab_strip_states
                    .popup_requirement();
        if eligible {
            let update = self
                .presentation_requirements()
                .after_selection(
                    &self.workspace,
                    self.version,
                    &self.policy,
                    source.root(),
                    source.tabs(),
                )
                .map_err(|source| {
                    Self::input_requirement_failure(
                        input,
                        PresentationRequirementFailure::Invariant(source.to_string()),
                    )
                })?;
            if let Some((surface, requirements)) = update {
                let snapshot = self
                    .presentation_authority
                    .surface_semantic_snapshots
                    .get(&surface);
                let basis = requirements
                    .workspace_index()
                    .root_fingerprint(source.root());
                if snapshot.is_some_and(|snapshot| {
                    snapshot.main.is_some() && snapshot.contained.is_empty()
                }) && basis.is_some()
                {
                    let previous = self
                        .scene()
                        .surface(surface)
                        .and_then(SurfaceScene::ready)
                        .and_then(|ready| {
                            ready.paint_fallback().filter(|fallback| {
                                fallback.output_ticket() == ready.output_ticket()
                            })
                        })
                        .filter(|previous| {
                            // Rebinding selection keeps every popup fact from the old plan.
                            previous.plan().popup() == requirements.popup()
                                && previous.plan().contained_projection().is_none()
                                && previous.plan().resize_projection().is_empty()
                                // A sampled layout has no valid split partition
                                // or docking targets until motion settles. It
                                // cannot become a selection-only target plan.
                                && previous.plan().partition_available(source.root())
                        })
                        .map(|previous| SelectionRebind {
                            surface,
                            bar: crate::presentation::scene::TabBarSceneId {
                                root: source.root(),
                                tabs: source.tabs(),
                            },
                            version: self.version,
                            coordinates: previous.coordinate_capture(),
                            plan: Arc::clone(previous.shared_plan()),
                        });
                    let basis = basis.cloned();
                    self.presentation_authority
                        .surface_semantic_snapshots
                        .get_mut(&surface)
                        .expect("the selected surface snapshot was checked")
                        .main = basis;
                    self.presentation_authority
                        .surface_requirement_revisions
                        .insert(
                            surface,
                            requirements
                                .surface(surface)
                                .expect("the selected surface is retained")
                                .ticket()
                                .surface_requirement(),
                        );
                    self.presentation_authority.presentation_requirements = requirements;
                    self.presentation_authority.workspace_index_source =
                        Arc::downgrade(self.workspace.as_arc());
                    self.presentation_authority
                        .scene
                        .reconcile_manifest(&self.presentation_authority.presentation_requirements)
                        .map_err(|source| {
                            Self::input_requirement_failure(
                                input,
                                PresentationRequirementFailure::Scene(source),
                            )
                        })?;
                    self.presentation_authority.selection_rebind = previous;
                    return Ok(());
                }
            }
        }
        self.rebuild_presentation_requirements(input)
    }

    pub(in crate::engine) fn advance_revision_caused(
        &mut self,
        cause: ReductionCause,
    ) -> Result<(), EngineError> {
        self.advance_revision_caused_with_influence(cause, None)
    }

    pub(in crate::engine) fn advance_selection_revision_caused(
        &mut self,
        cause: ReductionCause,
        source: &crate::graph::command::TabSource,
    ) -> Result<(), EngineError> {
        self.advance_selection_revision(self.last_input, source)
            .map_err(|source| EngineError::PointerInteractionInvariant {
                cause,
                detail: source.to_string(),
            })
    }

    pub(in crate::engine) fn advance_revision_caused_with_tab_strip_delta(
        &mut self,
        cause: ReductionCause,
        delta: &TabStripStateDelta,
    ) -> Result<(), EngineError> {
        self.advance_revision_caused_with_influence(cause, Some(delta.influence()))
    }

    fn advance_revision_caused_with_influence(
        &mut self,
        cause: ReductionCause,
        influence: Option<&TabStripInfluenceDomain>,
    ) -> Result<(), EngineError> {
        self.presentation_authority.selection_rebind = None;
        let revision = self.version.revision().checked_next().ok_or_else(|| {
            EngineError::PointerInteractionInvariant {
                cause,
                detail: "workspace revision is exhausted".to_owned(),
            }
        })?;
        self.version = WorkspaceVersion::new(self.version.epoch(), revision);
        self.reconcile_close_scopes();
        self.try_rebuild_presentation_requirements(influence)
            .map_err(|source| EngineError::PointerInteractionInvariant {
                cause,
                detail: source.to_string(),
            })?;
        Ok(())
    }

    pub(in crate::engine) fn rebuild_presentation_requirements(
        &mut self,
        input: InputSequence,
    ) -> Result<(), EngineError> {
        self.try_rebuild_presentation_requirements(None)
            .map_err(|failure| Self::input_requirement_failure(input, failure))
    }

    pub(in crate::engine) fn try_rebuild_presentation_requirements(
        &mut self,
        requested_influence: Option<&TabStripInfluenceDomain>,
    ) -> Result<(), PresentationRequirementFailure> {
        let invalidated_creates = self
            .viewport
            .native_create_sagas()
            .filter_map(|(saga, create)| {
                create
                    .prepared()
                    .invalidated_required_surface()
                    .map(|surface| (saga, surface))
            })
            .collect::<Vec<_>>();
        for (saga, surface) in invalidated_creates {
            self.viewport
                .reject_native_create_with_result(
                    saga,
                    crate::engine::event::PresentationRehomeResult::ActionRejected(
                        crate::model::DockspaceActionRejection::SurfaceRequired { surface },
                    ),
                )
                .map_err(|source| PresentationRequirementFailure::Invariant(source.to_string()))?;
            let _ = self.viewport_focus.cancel_activation_reservation(saga);
        }
        let recovering_sources = self
            .viewport
            .native_create_sagas()
            .filter_map(|(saga, create)| {
                let source = create.prepared().source_surface();
                self.surface_recovery
                    .state
                    .pending(source)
                    .is_some()
                    .then_some(saga)
            })
            .collect::<Vec<_>>();
        for saga in recovering_sources {
            // Source recovery revokes every preparation phase, including one
            // which lost readiness before its former first-live scene rebuilt.
            self.viewport
                .reject_native_create_with_result(
                    saga,
                    crate::engine::event::PresentationRehomeResult::SourceUnavailable,
                )
                .map_err(|source| PresentationRequirementFailure::Invariant(source.to_string()))?;
            let _ = self.viewport_focus.cancel_activation_reservation(saga);
        }
        self.native_admission
            .reconcile_pending_creates(&self.viewport);
        let workspace_index = if self
            .presentation_authority
            .workspace_index_for(self.workspace.as_arc(), self.version)
            .is_some()
        {
            self.presentation_requirements().shared_workspace_index()
        } else {
            Arc::new(
                crate::graph::workspace::WorkspaceIndex::build(&self.workspace, self.version).map_err(
                    |source| {
                        let error =
                            crate::presentation::compiler::SceneRequirementDerivationError::WorkspaceIndex {
                                source,
                            };
                        PresentationRequirementFailure::Invariant(error.to_string())
                    },
                )?,
            )
        };
        let mut surface_semantic_snapshots = match self
            .presentation_authority
            .surface_semantic_snapshots_for(self.workspace.as_arc(), self.version)
        {
            Some(snapshots) => snapshots,
            None => Self::capture_surface_semantic_snapshots(&self.workspace, &workspace_index)
                .map_err(|source| PresentationRequirementFailure::Invariant(source.to_string()))?,
        };
        let mut native_projections = BTreeMap::new();
        let pending_creates = self
            .viewport
            .native_create_sagas()
            .filter_map(|(saga, create)| {
                (matches!(
                    create.phase(),
                    crate::platform::frame::NativeCreatePhase::AwaitingFirstLivePresentation { .. }
                ) && self.workspace.surface(create.binding().surface()).is_none())
                .then_some(saga)
            })
            .collect::<Vec<_>>();
        let requirements = self.presentation_requirements();
        let unchanged_roster = surface_semantic_snapshots.len() + pending_creates.len()
            == self.presentation_authority.surface_semantic_snapshots.len()
            && surface_semantic_snapshots
                .iter()
                .all(|(surface, snapshot)| {
                    self.presentation_authority
                        .surface_semantic_snapshots
                        .get(surface)
                        == Some(snapshot)
                })
            && pending_creates.iter().all(|saga| {
                self.viewport
                    .native_create_saga(*saga)
                    .and_then(|create| {
                        self.scene()
                            .native_first_live_projection(create.binding().surface())
                    })
                    .is_some_and(|stamp| self.native_first_live_projection_is_current(stamp))
            });
        if unchanged_roster
            && self.surface_recovery.state.is_empty()
            && self.surface_recovery.bound.is_empty()
            && requested_influence.is_none_or(TabStripInfluenceDomain::is_empty)
            && requirements.workspace() == self.version
            && requirements.config() == self.presentation_authority.presentation_config_revision
            && requirements.policy() == self.policy.revision()
            && requirements.popup()
                == self
                    .presentation_authority
                    .tab_strip_states
                    .popup_requirement()
        {
            // Stable pending children retain only their scene provenance.
            // Materialize a counterfactual workspace only when inputs changed.
            return Ok(());
        }
        for saga in pending_creates {
            let projection = self
                .native_first_live_projection_result(saga)
                .map_err(|source| PresentationRequirementFailure::Invariant(source.to_string()))?;
            let projection = match projection {
                Ok(projection) => projection,
                Err(reason) => {
                    // A revoked candidate ends the semantic operation immediately;
                    // its physical binding continues through compensation cleanup.
                    self.viewport
                        .reject_native_create_with_result(
                            saga,
                            crate::engine::event::PresentationRehomeResult::ActionRejected(reason),
                        )
                        .map_err(|source| {
                            PresentationRequirementFailure::Invariant(source.to_string())
                        })?;
                    let _ = self.viewport_focus.cancel_activation_reservation(saga);
                    continue;
                }
            };
            // A prospective workspace has independent topology and issuance.
            // Its roots must never borrow the live index by matching RootId.
            let mut snapshots =
                Self::capture_surface_semantic_snapshots_with(projection.workspace(), |root| {
                    projection.workspace().root_fingerprint(root)
                })
                .map_err(|source| PresentationRequirementFailure::Invariant(source.to_string()))?;
            let surface = projection.surface();
            let snapshot = snapshots.remove(&surface).ok_or_else(|| {
                PresentationRequirementFailure::Invariant(
                    "native content projection omitted its surface snapshot".to_owned(),
                )
            })?;
            surface_semantic_snapshots.insert(surface, snapshot);
            native_projections.insert(surface, projection);
        }
        self.native_admission
            .reconcile_pending_creates(&self.viewport);
        let previous_surface_roster = self
            .presentation_authority
            .presentation_requirements
            .surfaces()
            .map(|(surface, _)| surface)
            .collect::<BTreeSet<_>>();
        let current_surface_roster = surface_semantic_snapshots
            .keys()
            .copied()
            .collect::<BTreeSet<_>>();
        let native_origins_changed = native_projections.iter().any(|(surface, projection)| {
            self.scene().native_first_live_projection(*surface) != Some(projection.stamp())
        });
        let surface_roster_changed = previous_surface_roster != current_surface_roster;
        let popup_requirement_changed = self
            .presentation_authority
            .presentation_requirements
            .popup()
            != self
                .presentation_authority
                .tab_strip_states
                .popup_requirement();
        let manifest_identity_changed = self
            .presentation_authority
            .presentation_requirements
            .workspace()
            != self.version
            || self
                .presentation_authority
                .presentation_requirements
                .config()
                != self.presentation_authority.presentation_config_revision
            || self
                .presentation_authority
                .presentation_requirements
                .policy()
                != self.policy.revision();
        let requested_influence = requested_influence
            .cloned()
            .unwrap_or_else(|| TabStripInfluenceDomain::Local(BTreeSet::new()));
        if !manifest_identity_changed
            && surface_semantic_snapshots == self.presentation_authority.surface_semantic_snapshots
            && !popup_requirement_changed
            && requested_influence.is_empty()
            && !native_origins_changed
        {
            return Ok(());
        }

        self.presentation_authority.selection_rebind = None;
        let requirement_revision = self
            .presentation_authority
            .presentation_requirements
            .revision()
            .checked_next()
            .ok_or(PresentationRequirementFailure::RequirementRevisionExhausted)?;
        let mut surface_requirement_revisions = self
            .presentation_authority
            .surface_requirement_revisions
            .clone();
        surface_requirement_revisions.retain(|surface, _| current_surface_roster.contains(surface));
        let mut revised_surfaces = BTreeSet::new();
        for surface in current_surface_roster.iter().copied() {
            let semantics_changed = self
                .presentation_authority
                .surface_semantic_snapshots
                .get(&surface)
                != surface_semantic_snapshots.get(&surface)
                || native_projections.get(&surface).is_some_and(|projection| {
                    self.scene().native_first_live_projection(surface) != Some(projection.stamp())
                });
            if semantics_changed {
                let revision = SurfaceRequirementRevision::new(requirement_revision.get());
                surface_requirement_revisions.insert(surface, revision);
                revised_surfaces.insert(surface);
            }
        }
        let mut draft = derive_scene_requirement_draft_with_index(
            self.authority_domain,
            &self.workspace,
            self.version,
            workspace_index,
            self.presentation_authority.presentation_config_revision,
            &self.policy,
            requirement_revision,
            &surface_requirement_revisions,
        )
        .map_err(|source| PresentationRequirementFailure::Invariant(source.to_string()))?;
        for (surface, projection) in &native_projections {
            draft.insert_native_projection(
                projection
                    .requirements()
                    .clone()
                    .with_surface_requirement(surface_requirement_revisions[surface]),
            );
        }
        let mut tab_strip_states = self.presentation_authority.tab_strip_states.clone();
        let tab_strip_delta = Self::reconcile_tab_strip_state_store_with_sources(
            &draft,
            &mut tab_strip_states,
            surface_roster_changed,
            |surface| {
                native_projections
                    .get(&surface)
                    .map_or(&self.workspace, NativeFirstLiveProjection::workspace)
            },
        )
        .map_err(|source| PresentationRequirementFailure::Invariant(source.to_string()))?;
        let popup_mismatch_influence = if popup_requirement_changed {
            TabStripInfluenceDomain::Popup(BTreeSet::new())
        } else {
            TabStripInfluenceDomain::Local(BTreeSet::new())
        };
        let influence = requested_influence
            .merge(popup_mismatch_influence)
            .merge(tab_strip_delta.influence().clone());
        let affected_surfaces = match influence {
            TabStripInfluenceDomain::Local(surfaces) => surfaces,
            TabStripInfluenceDomain::Popup(mut surfaces) => {
                surfaces.extend(
                    self.presentation_requirements()
                        .popup()
                        .owner()
                        .into_iter()
                        .chain(tab_strip_states.popup_requirement().owner())
                        .map(|owner| owner.surface()),
                );
                // Prospective children must compile the current routing context
                // before their exact first-live output may transfer ownership.
                surfaces.extend(native_projections.keys().copied());
                surfaces
            }
        };
        let mut draft_revisions_changed = false;
        for surface in affected_surfaces {
            if !current_surface_roster.contains(&surface) || revised_surfaces.contains(&surface) {
                continue;
            }
            let revision = SurfaceRequirementRevision::new(requirement_revision.get());
            surface_requirement_revisions.insert(surface, revision);
            revised_surfaces.insert(surface);
            draft_revisions_changed = true;
        }
        if draft_revisions_changed {
            let workspace_index = draft.shared_workspace_index();
            draft = derive_scene_requirement_draft_with_index(
                self.authority_domain,
                &self.workspace,
                self.version,
                workspace_index,
                self.presentation_authority.presentation_config_revision,
                &self.policy,
                requirement_revision,
                &surface_requirement_revisions,
            )
            .map_err(|source| PresentationRequirementFailure::Invariant(source.to_string()))?;
            for (surface, projection) in &native_projections {
                draft.insert_native_projection(
                    projection
                        .requirements()
                        .clone()
                        .with_surface_requirement(surface_requirement_revisions[surface]),
                );
            }
        }
        let requirements = draft
            .finalize(tab_strip_states.popup_requirement())
            .map_err(|source| PresentationRequirementFailure::Invariant(source.to_string()))?;
        self.presentation_authority.presentation_requirements = requirements;
        self.presentation_authority.workspace_index_source =
            Arc::downgrade(self.workspace.as_arc());
        self.presentation_authority.tab_strip_states = tab_strip_states;
        let changed_stacking = surface_semantic_snapshots
            .iter()
            .filter_map(|(surface, current)| {
                self.presentation_authority
                    .surface_semantic_snapshots
                    .get(surface)
                    .filter(|previous| {
                        !previous
                            .contained
                            .iter()
                            .map(|record| record.floating)
                            .eq(current.contained.iter().map(|record| record.floating))
                    })
                    .map(|_| *surface)
            })
            .collect::<BTreeSet<_>>();
        self.presentation_authority.surface_semantic_snapshots = surface_semantic_snapshots;
        self.presentation_authority.surface_requirement_revisions = surface_requirement_revisions;
        self.presentation_authority
            .scene
            .reconcile_manifest(&self.presentation_authority.presentation_requirements)
            .map_err(PresentationRequirementFailure::Scene)?;
        self.presentation_authority
            .scene
            .revoke_surface_input(&changed_stacking);
        for surface in current_surface_roster {
            self.presentation_authority
                .scene
                .set_native_first_live_projection(
                    surface,
                    native_projections
                        .get(&surface)
                        .map(|projection| projection.stamp()),
                );
        }
        #[cfg(feature = "motion")]
        self.prune_workspace_layout_motion();
        Ok(())
    }

    pub(in crate::engine) fn reconcile_tab_strip_state_store(
        workspace: &Workspace,
        requirements: &SceneRequirementDraft,
        states: &mut TabStripStateStore,
        surface_roster_changed: bool,
    ) -> Result<TabStripStateDelta, TabStripStateError> {
        Self::reconcile_tab_strip_state_store_with_sources(
            requirements,
            states,
            surface_roster_changed,
            |_| workspace,
        )
    }

    pub(in crate::engine) fn reconcile_tab_strip_state_store_with_sources<'workspace>(
        requirements: &SceneRequirementDraft,
        states: &mut TabStripStateStore,
        surface_roster_changed: bool,
        workspace_for_surface: impl Fn(SurfaceId) -> &'workspace Workspace,
    ) -> Result<TabStripStateDelta, TabStripStateError> {
        let live = requirements
            .surfaces()
            .flat_map(|(surface, requirements)| {
                let workspace = workspace_for_surface(surface);
                requirements.tab_strips().filter_map(move |strip| {
                    let bar = strip.bar();
                    match workspace.node(bar.tabs) {
                        Some(Node::Tabs { .. }) => Some((
                            TabStripStateKey::new(surface, bar),
                            workspace.visible_tab_keys(bar.tabs),
                        )),
                        Some(Node::Pane { .. } | Node::Split { .. } | Node::Grid { .. }) | None => {
                            None
                        }
                    }
                })
            })
            .collect::<Vec<_>>();
        let mut delta = states.reconcile_exact_for_surface_roster(
            live.iter().map(|(key, items)| (*key, items.as_ref())),
            surface_roster_changed,
        )?;

        let active = states.active_menu().map(|menu| menu.session());
        let active_is_enabled = active.is_some_and(|session| {
            requirements
                .surface(session.key().surface())
                .and_then(|surface| surface.tab_bar(session.key().bar()))
                .is_some_and(|bar| {
                    let policy = bar.resolved_policy(session.key().surface(), states);
                    policy.visibility() == crate::policy::TabBarVisibility::Visible
                        && policy.interaction() == TabBarInteraction::Enabled
                })
        });
        if let Some(session) = active
            && !active_is_enabled
        {
            delta = delta.merge(states.close_tab_list_menu(session)?);
        }
        Ok(delta)
    }

    pub(in crate::engine) fn input_requirement_failure(
        input: InputSequence,
        failure: PresentationRequirementFailure,
    ) -> EngineError {
        match failure {
            PresentationRequirementFailure::RequirementRevisionExhausted => {
                EngineError::PresentationRequirementRevisionExhausted { input }
            }
            PresentationRequirementFailure::Invariant(detail) => {
                EngineError::PresentationRequirementInvariant {
                    input: Some(input),
                    detail,
                }
            }
            PresentationRequirementFailure::Scene(source) => {
                Self::scene_revision_error(input, source)
            }
        }
    }

    pub(in crate::engine) fn capture_surface_semantic_snapshots(
        workspace: &Workspace,
        workspace_index: &crate::graph::workspace::WorkspaceIndex,
    ) -> Result<
        BTreeMap<crate::ids::SurfaceId, SurfaceSemanticSnapshot>,
        crate::graph::error::CommandError,
    > {
        Self::capture_surface_semantic_snapshots_with(workspace, |root| {
            workspace_index
                .root_fingerprint(root)
                .cloned()
                .ok_or(crate::graph::error::CommandError::MissingRoot { root })
        })
    }

    fn capture_surface_semantic_snapshots_with(
        workspace: &Workspace,
        mut root_fingerprint: impl FnMut(
            RootId,
        )
            -> Result<NodeFingerprint, crate::graph::error::CommandError>,
    ) -> Result<
        BTreeMap<crate::ids::SurfaceId, SurfaceSemanticSnapshot>,
        crate::graph::error::CommandError,
    > {
        let mut snapshots = BTreeMap::new();
        for (surface, presentation) in workspace.surfaces() {
            let main = presentation
                .main_root
                .map(&mut root_fingerprint)
                .transpose()?;
            let mut contained = Vec::with_capacity(presentation.contained.len());
            for floating in presentation.contained.iter().copied() {
                let record = workspace.contained_floating(floating).ok_or(
                    crate::graph::error::CommandError::Invariant {
                        stage: "capture contained surface semantics",
                    },
                )?;
                let rect = record.rect;
                contained.push(ContainedSemanticSnapshot {
                    floating,
                    root: root_fingerprint(record.root)?,
                    rect_bits: [
                        rect.min().x().to_bits(),
                        rect.min().y().to_bits(),
                        rect.max().x().to_bits(),
                        rect.max().y().to_bits(),
                    ],
                });
            }
            snapshots.insert(surface, SurfaceSemanticSnapshot { main, contained });
        }
        Ok(snapshots)
    }

    pub(in crate::engine) fn scene_revision_error(
        input: InputSequence,
        source: SceneBuildError,
    ) -> EngineError {
        match source {
            SceneBuildError::SurfaceSceneRevisionExhausted { surface } => {
                EngineError::SurfaceSceneRevisionExhausted { input, surface }
            }
            other => EngineError::PresentationRequirementInvariant {
                input: Some(input),
                detail: other.to_string(),
            },
        }
    }

    pub(in crate::engine) fn invalidate_uncovered_changed_resize_presentation(
        &mut self,
        changed_surfaces: &BTreeSet<crate::ids::SurfaceId>,
        input: InputSequence,
        covered_surfaces: &BTreeSet<crate::ids::SurfaceId>,
    ) -> Result<BTreeSet<crate::ids::SurfaceId>, EngineError> {
        let surfaces = changed_surfaces
            .iter()
            .copied()
            .filter(|surface| !covered_surfaces.contains(surface))
            .collect::<BTreeSet<_>>();
        let mut invalidated = BTreeSet::new();
        for surface in &surfaces {
            if !matches!(
                self.presentation_authority.scene.surface(*surface),
                Some(SurfaceScene::Ready(_))
            ) {
                continue;
            }
            self.presentation_authority
                .scene
                .invalidate_presentation_input(*surface)
                .map_err(|source| Self::scene_revision_error(input, source))?;
            invalidated.insert(*surface);
        }
        Ok(invalidated)
    }

    pub(in crate::engine) fn changed_resize_presentation_surfaces(
        &self,
        before: &InteractionState,
    ) -> BTreeSet<SurfaceId> {
        let before_resize = before
            .active_resize_view()
            .filter(|resize| !resize.updates().is_empty());
        let current_resize = self
            .interaction
            .active_resize_view()
            .filter(|resize| !resize.updates().is_empty());
        let unchanged = match (before_resize, current_resize) {
            (None, None) => true,
            (Some(before), Some(current)) => {
                before.surface() == current.surface() && before.updates() == current.updates()
            }
            _ => false,
        };
        if unchanged {
            return BTreeSet::new();
        }

        before_resize
            .iter()
            .map(|resize| resize.surface())
            .chain(current_resize.iter().map(|resize| resize.surface()))
            .collect()
    }

    pub(in crate::engine) fn prepared_surface_matches_resize_projection(
        &self,
        before: &InteractionState,
        surface: SurfaceId,
        contribution: &PreparedSurfaceContribution,
    ) -> bool {
        if contribution.invalidated_resize.is_some() {
            return self.invalidated_resize_contribution_is_current(contribution);
        }
        match &contribution.state {
            PreparedSurfaceContributionState::Ready { plan } => {
                let before_updates = before
                    .active_resize_view()
                    .filter(|resize| resize.surface() == surface)
                    .map(|resize| resize.updates())
                    .unwrap_or_default();
                let current_updates = self
                    .interaction
                    .active_resize_view()
                    .filter(|resize| resize.surface() == surface)
                    .map(|resize| resize.updates())
                    .unwrap_or_default();
                let affected = before_updates
                    .iter()
                    .chain(current_updates)
                    .map(|update| (update.source().root(), update.source().node()))
                    .collect::<BTreeSet<_>>();
                affected.into_iter().all(|(root, split)| {
                    let current = current_updates.iter().find(|update| {
                        update.source().root() == root && update.source().node() == split
                    });
                    match current {
                        Some(expected) => plan
                            .resize_projection()
                            .iter()
                            .any(|actual| actual == expected),
                        None => {
                            !plan.resize_projection().iter().any(|update| {
                                update.source().root() == root && update.source().node() == split
                            }) && self.presented_root_structure_is_current(plan, root)
                        }
                    }
                })
            }
            PreparedSurfaceContributionState::Unavailable(_) => true,
            PreparedSurfaceContributionState::Retained { .. } => false,
        }
    }
}
