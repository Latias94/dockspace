//! Application requests prepare once and retain execution ownership until completion.

use dockspace::close::{
    CloseDecision, CloseItemDecisionState, ClosePlanTarget, DeferredCloseDecision,
};
use dockspace::model::{
    DockAnchor, DockspaceActionRejection, DockspaceLayout, DockspaceRootView, PreparedTab,
    PreparedTabsGroup, SurfaceId, TabKey,
};
use dockspace::runtime::{close::DockspaceClosePlan, native::NativeSurfaceBinding};
use egui_dockspace::{DockInputConfig, DockStyle, PaneView};

use crate::application_action::{
    NativeActionReceipt, NativeActionRequestError, NativeApplicationAction,
    NativeApplicationCommand,
};

use super::AppState;
use crate::NativeLayoutRequestError;

impl<P: PaneView> AppState<P> {
    pub(crate) fn request_input(
        &mut self,
        input: DockInputConfig,
    ) -> Result<NativeActionReceipt, NativeActionRequestError> {
        self.ensure_application_slot_available()?;
        self.enqueue_application_action(NativeApplicationAction::new(
            self.session.version(),
            NativeApplicationCommand::Input {
                input,
                changed: self.input != input,
            },
        ))
    }

    pub(crate) fn input(&self) -> DockInputConfig {
        self.input
    }

    pub(crate) fn set_initial_input(
        &mut self,
        input: DockInputConfig,
    ) -> Result<(), NativeActionRequestError> {
        self.ensure_application_slot_available()?;
        if self.root_context.is_some() || self.session.has_active_gesture() {
            return Err(NativeActionRequestError::Busy);
        }
        self.input = input;
        Ok(())
    }

    pub(crate) fn request_style(
        &mut self,
        style: DockStyle,
    ) -> Result<NativeActionReceipt, crate::NativeStyleRequestError> {
        self.ensure_application_slot_available()?;
        let presentation = style.presentation_config_with(self.session.presentation_config())?;
        let changed = self.style != style;
        let action = NativeApplicationAction::new(
            self.session.version(),
            NativeApplicationCommand::Style {
                style: Box::new(style),
                presentation: Box::new(presentation),
                changed,
            },
        );
        self.enqueue_application_action(action).map_err(Into::into)
    }

    pub(crate) fn request_layout_reset_rebinding_root(
        &mut self,
        layout: DockspaceLayout,
        incoming_root: SurfaceId,
    ) -> Result<NativeActionReceipt, NativeLayoutRequestError> {
        self.ensure_application_slot_available()?;
        self.validate_replacement_host_at(layout.view(), incoming_root)?;
        let existing_root = self.existing_root_for_continuation()?;
        self.validate_root_continuation_target(existing_root, incoming_root)?;
        let reset = self.session.prepare_layout_reset(layout)?;
        let action = NativeApplicationAction::new(
            self.session.version(),
            NativeApplicationCommand::LayoutResetRebindingRoot {
                reset: Box::new(reset),
                existing_root,
                incoming_root,
            },
        );
        self.enqueue_application_action(action).map_err(Into::into)
    }

    fn existing_root_for_continuation(
        &self,
    ) -> Result<NativeSurfaceBinding, NativeLayoutRequestError> {
        self.current_root_binding()
            .filter(|_| self.root_context.is_some())
            .ok_or_else(|| NativeLayoutRequestError::new_root_window_unavailable(self.root_surface))
    }

    pub(super) fn current_root_binding(&self) -> Option<NativeSurfaceBinding> {
        let session = &self.session;
        session.native_window_bindings().find_map(|window| {
            session
                .native_surface_bindings_for_window(window)
                .find(|binding| binding.surface() == self.root_surface)
        })
    }

    fn validate_root_continuation_target(
        &self,
        existing: NativeSurfaceBinding,
        incoming: SurfaceId,
    ) -> Result<(), NativeLayoutRequestError> {
        if incoming != existing.surface()
            && self.session.view().surface(incoming).is_some()
            && self.session.native_window_bindings().any(|window| {
                self.session
                    .native_surface_bindings_for_window(window)
                    .any(|binding| binding.surface() == incoming)
            })
        {
            return Err(NativeLayoutRequestError::new_root_target_occupied(incoming));
        }
        Ok(())
    }

    #[cfg(feature = "serde")]
    pub(crate) fn request_document_restore_json_rebinding_root(
        &mut self,
        bytes: &[u8],
        incoming_root: SurfaceId,
        recognize: impl Fn(dockspace::runtime::persistence::DockspaceDocumentId, &str) -> bool,
    ) -> Result<NativeActionReceipt, NativeLayoutRequestError> {
        self.ensure_application_slot_available()?;
        if self.arrangement_locked() {
            return Err(NativeLayoutRequestError::new_arrangement_locked());
        }
        let existing_root = self.existing_root_for_continuation()?;
        self.validate_root_continuation_target(existing_root, incoming_root)?;
        let restore = self
            .session
            .prepare_document_restore_json(bytes, recognize)?;
        let root_mappings =
            self.prepare_document_root_mappings(&restore, Some(existing_root), incoming_root)?;
        let action = NativeApplicationAction::new(
            self.session.version(),
            NativeApplicationCommand::DocumentRestore {
                restore: Box::new(restore),
                root_surface: incoming_root,
                root_mappings,
            },
        );
        self.enqueue_application_action(action).map_err(Into::into)
    }

    pub(crate) fn request_layout_reset(
        &mut self,
        layout: DockspaceLayout,
    ) -> Result<NativeActionReceipt, NativeLayoutRequestError> {
        self.ensure_application_slot_available()?;
        self.validate_replacement_host(layout.view())?;
        let reset = self.session.prepare_layout_reset(layout)?;
        let action = NativeApplicationAction::new(
            self.session.version(),
            NativeApplicationCommand::LayoutReset(Box::new(reset)),
        );
        self.enqueue_application_action(action).map_err(Into::into)
    }

    #[cfg(feature = "serde")]
    pub(crate) fn request_document_restore_json(
        &mut self,
        bytes: &[u8],
        recognize: impl Fn(dockspace::runtime::persistence::DockspaceDocumentId, &str) -> bool,
    ) -> Result<NativeActionReceipt, NativeLayoutRequestError> {
        self.ensure_application_slot_available()?;
        if self.arrangement_locked() {
            return Err(NativeLayoutRequestError::new_arrangement_locked());
        }
        let restore = self
            .session
            .prepare_document_restore_json(bytes, recognize)?;
        let root_mappings = self.prepare_document_root_mappings(
            &restore,
            self.current_root_binding(),
            self.root_surface,
        )?;
        let action = NativeApplicationAction::new(
            self.session.version(),
            NativeApplicationCommand::DocumentRestore {
                restore: Box::new(restore),
                root_surface: self.root_surface,
                root_mappings,
            },
        );
        self.enqueue_application_action(action).map_err(Into::into)
    }

    #[cfg(feature = "serde")]
    fn prepare_document_root_mappings(
        &self,
        restore: &dockspace::runtime::persistence::PreparedDockspaceDocumentRestore,
        existing_root: Option<NativeSurfaceBinding>,
        incoming_root: SurfaceId,
    ) -> Result<Vec<(NativeSurfaceBinding, SurfaceId)>, NativeLayoutRequestError> {
        let mut mappings = Vec::new();
        if let Some(existing_root) = existing_root {
            // Keep the representative first for an exact command rejection.
            // Siblings come only from the core's current window roster.
            mappings.push((existing_root, incoming_root));
            mappings.extend(
                self.session
                    .native_surface_bindings_for_window(existing_root.window())
                    .filter(|binding| *binding != existing_root)
                    .filter(|binding| restore.view().surface(binding.surface()).is_some())
                    .map(|binding| (binding, binding.surface())),
            );
        }
        restore.validate_native_surface_hosting_for_roots(
            std::iter::once(incoming_root)
                .chain(mappings.iter().skip(1).map(|(_, target)| *target)),
        )?;
        Ok(mappings)
    }

    #[cfg(feature = "serde")]
    pub(crate) fn save_document_json(&mut self) -> Result<Vec<u8>, NativeLayoutRequestError> {
        self.ensure_application_slot_available()?;
        self.session.save_document_json().map_err(Into::into)
    }

    pub(super) fn ensure_application_slot_available(&self) -> Result<(), NativeActionRequestError> {
        if self.stopping || self.error.is_some() {
            return Err(NativeActionRequestError::stopped());
        }
        if self.application_actions.is_occupied() {
            return Err(NativeActionRequestError::busy());
        }
        Ok(())
    }

    fn validate_replacement_host(
        &self,
        view: dockspace::model::DockspaceView<'_>,
    ) -> Result<(), NativeLayoutRequestError> {
        self.validate_replacement_host_at(view, self.root_surface)
    }

    fn validate_replacement_host_at(
        &self,
        view: dockspace::model::DockspaceView<'_>,
        root_surface: SurfaceId,
    ) -> Result<(), NativeLayoutRequestError> {
        if view.surface(root_surface).is_none() {
            return Err(NativeLayoutRequestError::new_host_surface_missing(
                root_surface,
            ));
        }
        let window = self
            .current_root_binding()
            .map(NativeSurfaceBinding::window);
        if let Some(unhosted) = view.surfaces().find(|surface| {
            let surface = surface.id();
            surface != root_surface
                && (surface == self.root_surface
                    || !window.is_some_and(|window| {
                        self.session
                            .native_surface_bindings_for_window(window)
                            .any(|binding| binding.surface() == surface)
                    }))
        }) {
            return Err(NativeLayoutRequestError::new_unhosted_surface(
                unhosted.id(),
            ));
        }
        Ok(())
    }

    pub(crate) fn capture_tab(&self, key: TabKey) -> Option<PreparedTab> {
        self.session.capture_tab(key)
    }

    pub(crate) fn capture_tabs_group(
        &self,
        anchor: DockAnchor,
    ) -> Result<PreparedTabsGroup, DockspaceActionRejection> {
        self.session.capture_tabs_group(anchor)
    }

    pub(crate) fn request_command(
        &mut self,
        command: crate::NativeCommand,
    ) -> Result<NativeActionReceipt, crate::NativeCommandRequestError> {
        use crate::{NativeCommand, NativeCommandRequestError};

        if let Err(reason) = self.ensure_application_slot_available() {
            return Err(NativeCommandRequestError::new(reason, command));
        }
        let required_surface = self.root_surface;
        let prepared_move = if let NativeCommand::Move { source, target } = &command {
            let session = &self.session;
            let action = session.prepare_move(source.clone(), *target);
            match session.action_availability(&action) {
                Ok(dockspace::model::DockspaceActionAvailability::Unavailable(
                    DockspaceActionRejection::SurfaceRequired { .. },
                )) => {
                    return Err(NativeCommandRequestError::new(
                        NativeActionRequestError::HostSurfaceRequired {
                            surface: required_surface,
                        },
                        command,
                    ));
                }
                Ok(_) => Some(action),
                Err(error) => {
                    let kind = error.kind();
                    self.error = Some(error.into());
                    self.stopping = true;
                    self.application_actions.begin_shutdown(kind);
                    self.request_root_repaint();
                    return Err(NativeCommandRequestError::new(
                        NativeActionRequestError::Stopped,
                        command,
                    ));
                }
            }
        } else {
            None
        };
        if self.content_close_removes_host_surface(&command) {
            return Err(NativeCommandRequestError::new(
                NativeActionRequestError::HostSurfaceRequired {
                    surface: self.root_surface,
                },
                command,
            ));
        }
        let session = &self.session;
        let receipt = self
            .application_actions
            .enqueue(command, |command| {
                if let Some(action) = prepared_move {
                    return action.into();
                }
                match command {
                    NativeCommand::SelectItem { item } => session.prepare_select_item(item).into(),
                    NativeCommand::SetItemVisibility { item, visible } => {
                        session.prepare_set_item_visibility(item, visible).into()
                    }
                    NativeCommand::OpenItem { item, placement } => {
                        session.prepare_open_item(item, placement).into()
                    }
                    NativeCommand::Move { .. } => {
                        unreachable!("move requests retain the action validated before enqueue")
                    }
                    NativeCommand::DockRootBack { root } => {
                        session.prepare_dock_root_back(root).into()
                    }
                    NativeCommand::RaiseContained { item } => {
                        session.prepare_raise_contained(item).into()
                    }
                    NativeCommand::BringContainedIntoView { item } => {
                        session.prepare_bring_contained_into_view(item).into()
                    }
                    NativeCommand::CloseItem { item } => session.prepare_close_item(item).into(),
                    NativeCommand::CloseTab { tab } => session.prepare_close_tab(tab).into(),
                    NativeCommand::CloseRoot { root } => session.prepare_close_root(root).into(),
                    NativeCommand::DecideClose {
                        request,
                        token,
                        decision,
                    } => NativeApplicationAction::new(
                        session.version(),
                        NativeApplicationCommand::DecideClose {
                            request,
                            token,
                            decision,
                        },
                    ),
                    NativeCommand::ContinueClose {
                        request,
                        token,
                        decision,
                    } => NativeApplicationAction::new(
                        session.version(),
                        NativeApplicationCommand::ContinueClose {
                            request,
                            token,
                            decision,
                        },
                    ),
                    NativeCommand::SetPolicy { policy } => NativeApplicationAction::new(
                        session.version(),
                        NativeApplicationCommand::Policy {
                            policy,
                            arrangement_lock: None,
                        },
                    ),
                    NativeCommand::SetArrangementLocked { locked } => {
                        let mut policy = session.policy().clone();
                        policy.set_arrangement_locked(locked);
                        NativeApplicationAction::new(
                            session.version(),
                            NativeApplicationCommand::Policy {
                                policy: Box::new(policy),
                                arrangement_lock: Some(locked),
                            },
                        )
                    }
                }
            })
            .map_err(|command| {
                NativeCommandRequestError::new(NativeActionRequestError::Busy, command)
            })?;
        self.request_root_repaint();
        Ok(receipt)
    }

    fn sole_host_root(&self) -> Option<DockspaceRootView<'_>> {
        let surface = self.session.view().surface(self.root_surface)?;
        let main = surface.main_root();
        if usize::from(main.is_some()) + surface.contained_count() != 1 {
            return None;
        }
        main.or_else(|| surface.contained().next()?.root())
    }

    fn host_root_may_retire(&self, root: DockspaceRootView<'_>) -> bool {
        !root.retains_empty_central_root()
    }

    pub(crate) fn arrangement_locked(&self) -> bool {
        self.session.policy().arrangement_locked()
    }

    pub(crate) fn pending_content_close_plans(&self) -> Vec<DockspaceClosePlan> {
        self.session.pending_content_close_plans().collect()
    }

    pub(super) fn enqueue_application_action(
        &mut self,
        action: impl Into<NativeApplicationAction>,
    ) -> Result<NativeActionReceipt, NativeActionRequestError> {
        self.ensure_application_slot_available()?;
        let receipt = self
            .application_actions
            .enqueue(action, Into::into)
            .map_err(|_| NativeActionRequestError::Busy)?;
        self.request_root_repaint();
        Ok(receipt)
    }

    fn content_close_removes_host_surface(&self, command: &crate::NativeCommand) -> bool {
        use crate::NativeCommand;

        let session = &self.session;
        let target = match command {
            NativeCommand::CloseItem { item } => ClosePlanTarget::Item { item: *item },
            NativeCommand::CloseTab { tab } => {
                return session.is_tab_capture_current(tab)
                    && self.sole_host_root().is_some_and(|root| {
                        self.host_root_may_retire(root) && root.contains_only_tab(tab)
                    });
            }
            NativeCommand::CloseRoot { root } => ClosePlanTarget::Root { root: *root },
            NativeCommand::DecideClose {
                request,
                token,
                decision: CloseDecision::Allow,
            } => {
                let Some(plan) = session.pending_content_close_plans().find(|plan| {
                    plan.request() == *request
                        && plan.items().iter().any(|item| {
                            item.state() == CloseItemDecisionState::Pending
                                && item.token() == *token
                        })
                }) else {
                    return false;
                };
                plan.target()
            }
            NativeCommand::ContinueClose {
                request,
                token,
                decision: DeferredCloseDecision::Allow,
            } => {
                let Some(plan) = session.pending_content_close_plans().find(|plan| {
                    plan.request() == *request
                        && plan
                            .items()
                            .iter()
                            .any(|item| item.deferred_token() == Some(*token))
                }) else {
                    return false;
                };
                plan.target()
            }
            _ => return false,
        };
        let Some(root) = self.sole_host_root() else {
            return false;
        };
        match target {
            ClosePlanTarget::Root { root: target } => root.id() == target,
            ClosePlanTarget::Item { item } => {
                root.contains_only_item(item) && self.host_root_may_retire(root)
            }
            ClosePlanTarget::Tabs {
                root: target,
                group,
            } => {
                root.id() == target
                    && self.host_root_may_retire(root)
                    && session
                        .capture_tabs_group(dockspace::model::DockAnchor::Node(group))
                        .is_ok_and(|group| root.contains_only_tabs_group(&group))
            }
            ClosePlanTarget::Tab { root: target, tab } => {
                root.id() == target
                    && self.host_root_may_retire(root)
                    && session
                        .capture_tab(tab)
                        .is_some_and(|tab| root.contains_only_tab(&tab))
            }
            ClosePlanTarget::Surface { .. } => false,
        }
    }
}
