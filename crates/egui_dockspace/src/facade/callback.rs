//! Frame coordination for an existing egui UI callback.

use super::single_surface_frame::{SingleSurfacePass, SurfaceFrameBounds};
use super::{Dockspace, product_response};
use crate::error_detail::DockspaceErrorSource;
use crate::pass_settlement::{
    PresentationSettlementFailure, ProductPassEnrollment, ProductPassSettlementBatch,
};
use crate::render::PointerActionAuthority;
use crate::{
    DockspaceCapability, DockspaceError, DockspaceResponse, DockspaceUnavailableReason, PaneView,
};
use dockspace::model::SurfaceId;
use dockspace::runtime::paint::SurfaceUnavailableReason;
use egui::Ui;

impl Dockspace {
    /// Measures, paints, and publishes the sole surface from an existing egui callback.
    ///
    /// Renderer observations, focus, queued UI intent, and raw pointer input
    /// enter one frame before measurement and encoding. This callback publishes
    /// once. UI actions discovered while encoding enter a bounded queue for the
    /// next original egui run; repeated passes never replay those actions.
    /// The tab-list popup fits inside the supplied UI's paint clip.
    /// If the application skips this Dockspace while processing egui input, the
    /// next committed callback cancels the old gesture and preserves the layout.
    /// Recreating a viewport also retires its output and pending touch menus.
    ///
    /// [`Self::run_single_surface`] is the recommended entry point: it owns the
    /// complete run and can validate terminal output hooks before publication.
    /// This callback does not own that boundary. A later output hook failure or
    /// discard cannot roll back docking state already published here, or pane
    /// side effects. Inside [`crate::run_ui`], exact renderer reports can still
    /// authorize subsequent input. An unowned callback reports presentation
    /// settlement as unavailable and defers response-driven actions too.
    ///
    /// # Errors
    ///
    /// Returns an error when this is not the sole surface, a preceding renderer
    /// report is rejected, measurements or UI intent admission fail, or the
    /// frame cannot publish. Before publication, an error drops the complete
    /// docking candidate. Input already submitted to the candidate is consumed
    /// for the whole egui run, including later passes.
    pub fn show_single_surface(
        &mut self,
        surface: SurfaceId,
        ui: &mut Ui,
        panes: &mut dyn PaneView,
    ) -> Result<DockspaceResponse, DockspaceError> {
        self.validate_single_surface(surface)?;
        #[cfg(test)]
        self.drop_target_observations.clear();
        let bounds = SurfaceFrameBounds::from_ui(ui);
        let settlement_claim = match self.pass_settlement.enroll(ui) {
            ProductPassEnrollment::Acquired(claim) => Some(claim),
            ProductPassEnrollment::Unowned => None,
            ProductPassEnrollment::Conflict => {
                return Err(DockspaceErrorSource::PassSettlementConflict.into());
            }
        };
        let run_sequence = self.ui_actions.enter_run(ui)?;
        let ready = self.pass_settlement.take_ready(ui);
        let presentation_failure = ready.presentation_failure;
        let mut retirement = self.admit_surface_presentations(ready)?;
        let presentation_settlement_available =
            settlement_claim.is_some() && presentation_failure.is_none();
        let pointer_authority = if presentation_settlement_available {
            self.session.enable_host_pointer()?;
            PointerActionAuthority::HostJournal
        } else {
            retirement.include(self.session.disable_host_pointer()?);
            self.pointer.clear();
            PointerActionAuthority::LocalResponses
        };
        let mut pending_actions = None;
        #[cfg(feature = "motion")]
        let motion = self.motion_frame(ui);
        let (session, mut surface_frame) =
            self.single_surface_frame_context(surface, run_sequence, pointer_authority);
        let mut frame = session.begin_host_frame()?;
        #[cfg(feature = "motion")]
        frame.set_motion(motion)?;
        let mut input = surface_frame.begin_encoding(&mut frame, ui, bounds.dock, panes, false)?;
        let (mut pass, capture) = surface_frame.encode(
            &mut frame,
            ui,
            panes,
            &mut pending_actions,
            SingleSurfacePass::Callback {
                bounds,
                claim: settlement_claim.as_ref(),
            },
        )?;
        if let (Some(_), Some(receipt)) = (settlement_claim.as_ref(), pass.receipt.take()) {
            frame.confirm_surface_painted(receipt)?;
        }
        pass.settlement.proof = capture.and_then(|capture| capture.finish(ui.painter()));
        frame.complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)?;
        let mut report = frame.commit()?;

        self.pointer.commit_input(&mut input.pointer);
        self.ui_actions
            .publish(pending_actions, run_sequence, &report);
        let motion_active = pass.motion_is_active(&self.session, surface);
        let output = self.pointer.settle_report(&mut report, pass.presentation);
        self.pending_focus.settle(&input.accepted_focus, &report);
        input.pointer.focus.apply(ui.ctx());
        input.pointer.focus.handoff_after_commit(
            ui.ctx(),
            self.id,
            ui.ctx().viewport_id(),
            input.focus_before_pointer,
            self.session.pane_focus_request(surface),
        );
        crate::pointer::schedule_pointer_continuation(
            &self.session,
            ui.ctx(),
            ui.ctx().viewport_id(),
            input.pointer.observed_at,
        );
        let needs_presentation_settlement = pass.settlement.needs_repaint;
        let continuation_awaits_presentation = self
            .session
            .pointer_continuation_awaits_presentation(surface);
        let settlement_staged = settlement_claim.is_some_and(|claim| {
            claim.stage(ProductPassSettlementBatch {
                emission_incomplete: pass.had_plan && output.is_none(),
                output,
                needs_repaint: needs_presentation_settlement
                    || continuation_awaits_presentation
                    || motion_active,
                ..pass.settlement
            })
        });
        let presentation_settlement_capability = match presentation_failure {
            Some(PresentationSettlementFailure::OutputMismatch) => {
                DockspaceCapability::Unavailable(
                    DockspaceUnavailableReason::PresentationOutputMismatch,
                )
            }
            Some(PresentationSettlementFailure::Abandoned) => DockspaceCapability::Unavailable(
                DockspaceUnavailableReason::PresentationSettlementAbandoned,
            ),
            None if settlement_staged => DockspaceCapability::Supported,
            None => DockspaceCapability::Unavailable(
                DockspaceUnavailableReason::PresentationSettlementRequired,
            ),
        };
        let pane_focus_capability = if settlement_staged {
            pass.focus_capability
        } else {
            DockspaceCapability::Unavailable(
                DockspaceUnavailableReason::PresentationSettlementRequired,
            )
        };
        if !pass.output_backpressured
            && (report.repaint_surfaces().contains(&surface)
                || !self.ui_actions.is_empty()
                || (needs_presentation_settlement && settlement_staged)
                || retirement.repaint_required
                || motion_active)
        {
            ui.ctx().request_repaint();
        }
        let mut response = product_response(
            &report,
            Some(surface),
            pass.missing,
            pass.had_plan,
            presentation_settlement_capability,
            pane_focus_capability,
        )?;
        response.include_preceding_feedback(retirement.feedback);
        if let Some(action) = self
            .ui_actions
            .take_menu_action(run_sequence, pass.menu_action)
        {
            panes.on_menu_action(action);
            ui.ctx().request_repaint();
        }
        Ok(response)
    }
}
