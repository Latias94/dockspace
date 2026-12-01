//! Default egui facade backed by one renderer-neutral [`DockspaceSession`].

use std::collections::BTreeSet;
use std::{fmt::Debug, hash::Hash};

use dockspace::model::{DockspaceItemView, DockspaceLayout, DockspaceView, ItemId, SurfaceId};
use dockspace::policy::DockPolicy;
use dockspace::{
    model::WorkspaceVersion,
    runtime::{
        DockspaceSession, HostFrameReport, paint::SurfaceUnavailableReason,
        pointer::HostPointerRetirement,
    },
};
use egui::Id;

use crate::error_detail::DockspaceErrorSource;
use crate::pass_settlement::ProductPassSettlement;
#[cfg(test)]
use crate::render;
use crate::response::{
    DockspaceCapability, DockspaceMutation, DockspaceResponse, DockspaceSurfaceStatus,
};
use crate::{DockInputConfig, DockStyle, DockspaceBuilder, DockspaceError};

mod actions;
mod callback;
mod owned_run;
#[cfg(feature = "serde")]
mod persistence;
mod single_surface;
mod single_surface_frame;

#[cfg(feature = "motion")]
pub(super) mod motion;

#[cfg(test)]
mod chrome_tests;

/// Stateful egui adapter whose headless session is the sole docking authority.
pub struct Dockspace {
    id: Id,
    session: DockspaceSession,
    style: DockStyle,
    pass_settlement: ProductPassSettlement,
    pending_focus: crate::focus::PendingFocusObservations,
    pointer: crate::pointer::ProductPointer,
    ui_actions: owned_run::UiActionQueue,
    #[cfg(feature = "motion")]
    motion_settings: dockspace::motion::MotionSettings,
    #[cfg(feature = "motion")]
    motion_preference: dockspace::motion::MotionPreference,
    #[cfg(feature = "motion")]
    motion_clock: motion::MotionClock,
    #[cfg(test)]
    drop_target_observations: Vec<render::RegisteredDropTargetObservation>,
}

impl Dockspace {
    /// Starts a builder for a stable egui instance and product docking layout.
    pub fn builder(id_salt: impl Hash + Debug, layout: DockspaceLayout) -> DockspaceBuilder {
        DockspaceBuilder::new(id_salt, layout)
    }

    fn from_session(id: Id, session: DockspaceSession, style: DockStyle) -> Self {
        Self {
            id,
            session,
            style,
            pass_settlement: ProductPassSettlement::default(),
            pending_focus: crate::focus::PendingFocusObservations::default(),
            pointer: crate::pointer::ProductPointer::default(),
            ui_actions: owned_run::UiActionQueue::default(),
            #[cfg(feature = "motion")]
            motion_settings: dockspace::motion::MotionSettings::default(),
            #[cfg(feature = "motion")]
            motion_preference: dockspace::motion::MotionPreference::Unknown,
            #[cfg(feature = "motion")]
            motion_clock: motion::MotionClock::default(),
            #[cfg(test)]
            drop_target_observations: Vec::new(),
        }
    }

    pub(crate) fn from_layout_parts(
        id: Id,
        layout: DockspaceLayout,
        policy: DockPolicy,
        style: DockStyle,
    ) -> Result<Self, DockspaceError> {
        let presentation = style
            .presentation_config()
            .map_err(DockspaceError::from_detail)?;
        let session =
            DockspaceSession::from_layout_with_presentation_config(layout, policy, presentation)
                .map_err(DockspaceError::from_detail)?;
        Ok(Self::from_session(id, session, style))
    }

    /// Returns the stable egui identity used to scope adapter widgets.
    #[must_use]
    pub const fn id(&self) -> Id {
        self.id
    }

    /// Returns the published item/surface-centric workspace view.
    #[must_use]
    pub fn view(&self) -> DockspaceView<'_> {
        self.session.view()
    }

    /// Returns whether the workspace owns this item and its visibility is enabled.
    ///
    /// Unselected tabs remain visible according to this query. Use
    /// [`DockspaceItemView::is_active`] to check the current tab selection path.
    #[must_use]
    pub fn is_item_visible(&self, item: ItemId) -> bool {
        self.view()
            .item(item)
            .is_some_and(DockspaceItemView::is_visible)
    }

    /// Returns the currently observed focused pane across the workspace.
    ///
    /// Selection, pending focus requests, and restoration history do not establish
    /// this value. Workspace, external, none, and unknown focus return `None`.
    #[must_use]
    pub const fn focused_pane(&self) -> Option<ItemId> {
        self.session.focused_pane()
    }

    /// Returns the currently observed focused pane on one logical surface.
    ///
    /// Selection, pending focus requests, and restoration history do not establish
    /// this value. Workspace, external, unknown, and other-surface focus return
    /// `None`.
    #[must_use]
    pub const fn focused_pane_on(&self, surface: SurfaceId) -> Option<ItemId> {
        self.session.focused_pane_on(surface)
    }

    /// Returns the durable workspace version.
    #[must_use]
    pub const fn version(&self) -> WorkspaceVersion {
        self.session.version()
    }

    /// Returns whether the committed workspace owns a pointer press, drag or resize.
    ///
    /// Applications can use this read-only summary when coordinating other
    /// gestures. It grants no receiver, input-delivery or presentation authority.
    #[must_use]
    pub fn has_active_gesture(&self) -> bool {
        self.session.has_active_gesture()
    }

    fn retire_viewport_input(&mut self) -> Result<Option<HostPointerRetirement>, DockspaceError> {
        let retirement = self
            .session
            .disable_host_pointer()
            .map_err(DockspaceError::from_detail)?;
        self.pointer.clear();
        self.pending_focus.clear();
        self.ui_actions.clear_touch_menu();
        Ok(retirement)
    }

    /// Returns the current declarative docking policy.
    #[must_use]
    pub const fn policy(&self) -> &DockPolicy {
        self.session.policy()
    }

    /// Returns the current renderer style.
    #[must_use]
    pub const fn style(&self) -> &DockStyle {
        &self.style
    }

    /// Replaces the complete declarative docking policy atomically.
    ///
    /// # Errors
    ///
    /// Returns an error without changing the published policy when the host frame cannot commit.
    pub fn set_policy(&mut self, policy: DockPolicy) -> Result<DockspaceMutation, DockspaceError> {
        let mut frame = self
            .session
            .begin_host_frame()
            .map_err(DockspaceError::from_detail)?;
        frame
            .replace_policy(policy)
            .map_err(DockspaceError::from_detail)?;
        frame
            .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
            .map_err(DockspaceError::from_detail)?;
        let report = frame.commit().map_err(DockspaceError::from_detail)?;
        Ok(DockspaceMutation::from_runtime_report(&report))
    }

    /// Edits a copy of the current docking policy and publishes it atomically.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::set_policy`].
    pub fn update_policy(
        &mut self,
        edit: impl FnOnce(&mut DockPolicy),
    ) -> Result<DockspaceMutation, DockspaceError> {
        let mut policy = self.policy().clone();
        edit(&mut policy);
        self.set_policy(policy)
    }

    /// Atomically applies an application-owned default or preset layout.
    ///
    /// This path needs no serialization or document lineage. Pane data, item-key
    /// history, configured policy and renderer style remain application/session
    /// owned. Declared root, surface and contained-presentation identities are
    /// preserved in a new workspace epoch. Earlier presentation outputs and
    /// native bindings remain bound to their previous epoch.
    ///
    /// # Errors
    ///
    /// Returns an error without partial publication when the arrangement is
    /// locked, a document-bound item is unknown, or the replacement cannot commit.
    pub fn reset_layout(
        &mut self,
        layout: DockspaceLayout,
    ) -> Result<DockspaceMutation, DockspaceError> {
        let reset = self
            .session
            .prepare_layout_reset(layout)
            .map_err(DockspaceError::from_detail)?;
        let mut frame = self
            .session
            .begin_layout_reset_frame(&reset)
            .map_err(DockspaceError::from_detail)?;
        frame
            .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
            .map_err(DockspaceError::from_detail)?;
        let report = frame.commit().map_err(DockspaceError::from_detail)?;
        self.pending_focus.clear();
        Ok(DockspaceMutation::from_runtime_report(&report))
    }

    /// Returns the adapter's gesture, tab-close and splitter-shortcut bindings.
    #[must_use]
    pub const fn input(&self) -> DockInputConfig {
        self.pointer.input()
    }

    /// Replaces gesture bindings at the next input boundary.
    ///
    /// An active pointer retains its last observed modifiers. The next run
    /// recomputes docking intent without inventing pointer motion or restoring
    /// a previously cleared target.
    pub fn set_input(&mut self, input: DockInputConfig) {
        self.pointer.set_input(input);
    }

    /// Replaces renderer geometry and visual styling atomically.
    ///
    /// Geometry changes commit through core before the adapter publishes the new style. A
    /// visual-only change remains adapter-local, so it cannot disturb an in-flight gesture or
    /// presentation settlement. Failed validation or geometry publication leaves both
    /// authorities unchanged.
    ///
    /// # Errors
    ///
    /// Returns an error when the style is invalid or the host frame cannot commit.
    pub fn set_style(&mut self, style: DockStyle) -> Result<DockspaceMutation, DockspaceError> {
        let presentation = style
            .presentation_config_with(self.session.presentation_config())
            .map_err(DockspaceError::from_detail)?;
        let style_changed = self.style != style;
        let presentation_changed = self.session.presentation_config() != &presentation;
        if !presentation_changed {
            self.style = style;
            let mut mutation = DockspaceMutation::unchanged(self.session.version());
            if style_changed {
                mutation.include_adapter_presentation_change(
                    self.session.view().surfaces().map(|surface| surface.id()),
                );
            }
            return Ok(mutation);
        }
        let mut frame = self
            .session
            .begin_host_frame()
            .map_err(DockspaceError::from_detail)?;
        frame
            .replace_presentation_config(presentation)
            .map_err(DockspaceError::from_detail)?;
        frame
            .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
            .map_err(DockspaceError::from_detail)?;
        let report = frame.commit().map_err(DockspaceError::from_detail)?;
        self.style = style;
        let mut mutation = DockspaceMutation::from_runtime_report(&report);
        if style_changed {
            mutation.include_adapter_presentation_change(
                self.session.view().surfaces().map(|surface| surface.id()),
            );
        }
        Ok(mutation)
    }

    /// Edits a copy of the current renderer style and publishes it atomically.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::set_style`].
    pub fn update_style(
        &mut self,
        edit: impl FnOnce(&mut DockStyle),
    ) -> Result<DockspaceMutation, DockspaceError> {
        let mut style = self.style().clone();
        edit(&mut style);
        self.set_style(style)
    }

    #[cfg(test)]
    fn registered_drop_target_observations(&self) -> &[render::RegisteredDropTargetObservation] {
        &self.drop_target_observations
    }
}

#[cfg(test)]
mod tests;

fn product_response(
    report: &HostFrameReport,
    surface: Option<SurfaceId>,
    missing: BTreeSet<ItemId>,
    had_plan: bool,
    presentation_settlement_capability: DockspaceCapability,
    pane_focus_capability: DockspaceCapability,
) -> Result<DockspaceResponse, DockspaceError> {
    DockspaceResponse::from_product_report(
        report,
        surface,
        missing.into_iter().collect(),
        had_plan,
        if had_plan {
            DockspaceSurfaceStatus::Ready
        } else {
            DockspaceSurfaceStatus::Bootstrap
        },
        presentation_settlement_capability,
        pane_focus_capability,
    )
    .ok_or(DockspaceErrorSource::ApplicationOutcomeUnavailable {
        operation: "surface contribution",
    })
    .map_err(Into::into)
}
