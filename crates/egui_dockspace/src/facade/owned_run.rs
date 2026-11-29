//! One unpublished docking update across the actual passes of an owned egui run.

use super::{Dockspace, product_response};
use crate::error_detail::DockspaceErrorSource;
use crate::pass_settlement::{
    DockspaceOutput, OwnedRunOutput, PendingPaneFocusObservation, ProductPassClaim,
    ProductPassEnrollment, ProductPassSettlementBatch, ProductPassSettlementRun, RUN_SCOPE_TAG,
    RunIdentity, pointer_packet,
};
use crate::pointer::{PointerUpdate, ProductPointerPresentation};
use crate::render;
use crate::{
    DockMenuAction, DockspaceCapability, DockspaceError, DockspaceResponse,
    DockspaceUnavailableReason, PaneView,
};
use dockspace::model::{ItemId, SurfaceId};
use dockspace::{
    model::WorkspaceVersion,
    runtime::{
        DockspaceUpdate, HostFrameReport, PreparedPaneFocusObservation,
        paint::{
            DeferredSurfaceAction, SurfaceProgramExecutionReceipt, SurfaceUnavailableReason,
            SurfaceWork, SurfaceWorkDeferred,
        },
        pointer::DockspaceContextMenuRequest,
    },
};
use egui::emath::GuiRounding;
use egui::{Context, RawInput, UiBuilder, UiStackInfo};
use egui::{Id, Ui};
use std::collections::BTreeSet;
use std::sync::Arc;

const UI_ACTION_CAPACITY: usize = 64;

struct UiActionRun {
    context: Context,
    viewport: egui::ViewportId,
    frame: u64,
    first_pass: u64,
    input_run: Option<Arc<RunIdentity>>,
}

impl UiActionRun {
    fn capture(ui: &Ui) -> Self {
        Self {
            context: ui.ctx().clone(),
            viewport: ui.ctx().viewport_id(),
            frame: ui.ctx().cumulative_frame_nr(),
            first_pass: ui
                .ctx()
                .cumulative_pass_nr()
                .saturating_sub(u64::try_from(ui.ctx().current_pass_index()).unwrap_or(u64::MAX)),
            input_run: pointer_packet(ui).map(|packet| Arc::clone(packet.run_identity())),
        }
    }

    fn same_run(&self, other: &Self) -> bool {
        self.context == other.context
            && self.viewport == other.viewport
            && match (&self.input_run, &other.input_run) {
                (Some(left), Some(right)) => Arc::ptr_eq(left, right),
                (None, None) => self.frame == other.frame && self.first_pass == other.first_pass,
                _ => false,
            }
    }
}

pub(super) struct UiActionBatch {
    run: u64,
    actions: Vec<UiActionIntent>,
}

struct UiActionIntent {
    origin: Id,
    action: render::DeferredEguiSurfaceAction,
}

/// UI intent enters a later original run, independently of egui pass retries.
#[derive(Default)]
pub(super) struct UiActionQueue {
    batches: std::collections::VecDeque<UiActionBatch>,
    current: Option<UiActionRun>,
    sequence: u64,
    touch_menu: Option<(u64, DockspaceContextMenuRequest)>,
    delivered_menu_run: Option<u64>,
}

impl UiActionQueue {
    pub(super) fn enter_run(&mut self, ui: &Ui) -> Result<u64, DockspaceError> {
        let current = UiActionRun::capture(ui);
        if self
            .current
            .as_ref()
            .is_none_or(|previous| !previous.same_run(&current))
        {
            self.sequence = self
                .sequence
                .checked_add(1)
                .ok_or(DockspaceErrorSource::PassSettlementConflict)?;
            self.current = Some(current);
        }
        Ok(self.sequence)
    }

    pub(super) fn before(
        &self,
        run: u64,
        focused: Option<Id>,
    ) -> impl Iterator<Item = DeferredSurfaceAction> + '_ {
        self.batches
            .iter()
            .filter(move |batch| batch.run < run)
            .flat_map(move |batch| {
                batch
                    .actions
                    .iter()
                    .map(move |intent| intent.action.resolve(focused))
            })
    }

    /// Preserve the first witnessed batch across repeated passes. Different
    /// original runs with the same intent remain independent events.
    pub(super) fn capture(
        &self,
        pending: &mut Option<UiActionBatch>,
        run: u64,
        actions: Vec<render::EguiSurfaceAction>,
    ) -> Result<(), DockspaceError> {
        if actions.is_empty() {
            return Ok(());
        }
        let retained = self
            .batches
            .iter()
            .map(|batch| batch.actions.len())
            .sum::<usize>();
        let previous = self.batches.back().filter(|batch| batch.run == run);
        let batch = pending.get_or_insert_with(|| UiActionBatch {
            run,
            actions: Vec::new(),
        });
        for action in actions {
            let intent = UiActionIntent {
                origin: action.origin(),
                action: action.into_deferred(),
            };
            let old = batch
                .actions
                .iter()
                .chain(previous.into_iter().flat_map(|batch| &batch.actions))
                .find(|old| old.origin == intent.origin);
            if let Some(old) = old {
                if !old.action.same_intent(&intent.action) {
                    return Err(DockspaceErrorSource::PassSettlementConflict.into());
                }
            } else {
                // Earlier events remain owned until publication, but a successful
                // update acknowledges them before retaining this run's events.
                let surviving = self
                    .batches
                    .iter()
                    .filter(|batch| batch.run >= run)
                    .map(|batch| batch.actions.len())
                    .sum::<usize>();
                if surviving
                    .saturating_add(batch.actions.len())
                    .saturating_add(1)
                    > UI_ACTION_CAPACITY
                    || retained > UI_ACTION_CAPACITY
                {
                    return Err(DockspaceErrorSource::PassSettlementConflict.into());
                }
                batch.actions.push(intent);
            }
        }
        Ok(())
    }

    pub(super) fn publish(
        &mut self,
        pending: Option<UiActionBatch>,
        run: u64,
        report: &HostFrameReport,
    ) {
        self.batches.retain(|batch| batch.run >= run);
        if let Some(batch) = pending {
            self.batches.push_back(batch);
        }
        let same_run_menu = self.touch_menu.filter(|(source_run, _)| *source_run == run);
        self.touch_menu = report
            .inputs()
            .iter()
            .find_map(|input| match input {
                dockspace::runtime::HostInputOutcome::Touch(
                    dockspace::runtime::pointer::DockspaceTouchEvent::ContextMenuRequested(request),
                ) => Some((run, *request)),
                _ => None,
            })
            .or(same_run_menu);
    }

    pub(super) fn stage_touch_menu(
        &self,
        run: u64,
        ui: &Ui,
        instance: Id,
        surface: SurfaceId,
        version: WorkspaceVersion,
    ) {
        if let Some((source_run, request)) = self.touch_menu
            && source_run < run
            && request.surface() == surface
            && request.version() == version
        {
            crate::touch_menu::stage_touch_context_menu(ui, instance, request);
        }
    }

    pub(super) fn clear_touch_menu(&mut self) {
        self.touch_menu = None;
    }

    pub(super) fn take_menu_action(
        &mut self,
        run: u64,
        action: Option<DockMenuAction>,
    ) -> Option<DockMenuAction> {
        if self.delivered_menu_run == Some(run) {
            return None;
        }
        let action = action?;
        self.delivered_menu_run = Some(run);
        Some(action)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.batches.is_empty() && self.touch_menu.is_none()
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod backpressure_rebind_tests;

struct EncodedPass {
    claim: ProductPassClaim,
    receipt: Option<SurfaceProgramExecutionReceipt>,
    proof: Option<crate::output_proof::SurfaceOutputProof>,
    missing: BTreeSet<ItemId>,
    presentation: ProductPointerPresentation,
    pane_focus: Option<PreparedPaneFocusObservation>,
    pending_focus: Option<PendingPaneFocusObservation>,
    focus_needs_repaint: bool,
    #[cfg(feature = "motion")]
    motion_needs_repaint: bool,
    focus_capability: DockspaceCapability,
    defer_measurement: bool,
    had_plan: bool,
}

impl Dockspace {
    /// Owns a complete egui run for one docking surface.
    ///
    /// Raw input is reduced once. Each actual egui pass measures and encodes
    /// into the same unpublished candidate; discarded passes release their
    /// private payloads. Only the terminal output, after output hooks, can
    /// publish docking state and obtain a renderer settlement receipt. Pane UI
    /// runs once per actual pass. The run consumes its original egui input even
    /// when the final proof is rejected and the preceding gesture stays live.
    /// If egui consumed that gesture's terminal input, the next successful run
    /// cancels the gesture and preserves the layout.
    /// A consumed pointer exit clears the old hover on recovery, leaving the
    /// gesture available when a fresh pointer position arrives.
    ///
    /// Chrome actions produced during UI encoding enter a bounded queue for the
    /// next run. The returned response describes this run's single publication.
    /// Renderer submission and actual presentation remain the caller's job.
    ///
    /// When earlier output fills the rendering budget, returns
    /// [`crate::DockspaceErrorKind::OutputBackpressure`] before invoking egui or
    /// application callbacks. Recover the original input with
    /// [`DockspaceError::into_deferred_input`], settle earlier receipts, then retry
    /// that batch before later input. Other failures are not replayable.
    /// Use [`Self::run_single_surface_with_ui`] to compose application panels
    /// around the docking surface within the same owned run.
    pub fn run_single_surface(
        &mut self,
        context: &Context,
        input: RawInput,
        surface: SurfaceId,
        panes: &mut dyn PaneView,
    ) -> Result<(DockspaceOutput, DockspaceResponse), DockspaceError> {
        self.run_single_surface_with_ui(context, input, surface, panes, |_| {})
    }

    /// Owns a complete egui run with application UI before the docking surface.
    ///
    /// `before_docking` runs once per actual egui pass, before docking
    /// measurement and painting. It may use [`egui::Panel::top`],
    /// [`egui::Panel::bottom`], or [`egui::Panel::left`] on the supplied UI;
    /// docking uses its remaining available rectangle.
    ///
    /// Publication and renderer settlement follow [`Self::run_single_surface`].
    /// Repeated passes invoke both the composition callback and pane UI again.
    /// Their external application state and side effects are not rolled back if
    /// the final output is rejected. Record panel command intents outside the
    /// callback, account for repeated passes, and apply them only after this
    /// function returns successfully. Do not nest another egui run or re-enter
    /// Dockspace from the callback.
    pub fn run_single_surface_with_ui(
        &mut self,
        context: &Context,
        input: RawInput,
        surface: SurfaceId,
        panes: &mut dyn PaneView,
        mut before_docking: impl FnMut(&mut Ui),
    ) -> Result<(DockspaceOutput, DockspaceResponse), DockspaceError> {
        let surfaces = self
            .session
            .view()
            .surfaces()
            .map(|entry| entry.id())
            .collect::<Vec<_>>();
        if surfaces.len() != 1 {
            return Err(DockspaceErrorSource::SingleSurfaceRequiresOne {
                count: surfaces.len(),
            }
            .into());
        }
        if surfaces[0] != surface {
            return Err(DockspaceErrorSource::SurfaceOutsideRoster { surface }.into());
        }
        let viewport = input.viewport_id;
        let run = ProductPassSettlementRun::begin(context, &input);
        let mut run_sequence = None;
        let mut pending_actions = None;
        let mut menu_action = None;
        let mut terminal = None;
        let mut error = None;
        let mut pointer_update = PointerUpdate::default();
        let mut focus_before_pointer = None;
        let mut accepted_focus = Vec::new();
        let mut preceding_feedback = Vec::new();
        let mut retirement_repaint = false;
        let ready = self
            .pass_settlement
            .take_ready_before_run(context, input.viewport_id)
            .ok_or(DockspaceErrorSource::PassSettlementConflict)?;
        // Retire the old input before reserving output, which can defer this run.
        if ready.lane_changed
            && let Some(retired) = self.retire_viewport_input()?
        {
            preceding_feedback.extend_from_slice(retired.manipulation_feedback());
            retirement_repaint |= retired.repaint_required();
        }
        for presentation in ready.presentations {
            let artifact = presentation.output.presentation_artifact();
            self.session
                .report_surface_presentation(presentation.output, presentation.result)
                .map_err(DockspaceError::from_detail)?;
            if let Some(focus) = presentation.pane_focus_observation {
                self.pending_focus.push(artifact, focus);
            }
        }
        self.session
            .enable_host_pointer()
            .map_err(DockspaceError::from_detail)?;
        let mut frame = self
            .session
            .begin_host_frame()
            .map_err(DockspaceError::from_detail)?;
        if !frame
            .reserve_surface_output(surface)
            .map_err(DockspaceError::from_detail)?
        {
            self.pass_settlement.wait_for_output(context, viewport);
            return Err(DockspaceErrorSource::OutputBackpressure {
                input: Box::new(input),
            }
            .into());
        }
        let mut update: Option<DockspaceUpdate> = Some(frame.suspend());
        let mut pass_count = 0_usize;
        let mut output = OwnedRunOutput::new(context.run_ui(input, |ui| {
            let Some(scope) = run.begin_pass(ui) else {
                error.get_or_insert_with(|| DockspaceErrorSource::PassSettlementConflict.into());
                return;
            };
            let _callback = scope.enter(ui);
            terminal = None;
            if error.is_some() {
                return;
            }
            before_docking(ui);
            let result = ui
                .scope_builder(
                    UiBuilder::new()
                        .id_salt(RUN_SCOPE_TAG)
                        .ui_stack_info(UiStackInfo::default().with_tag_value(RUN_SCOPE_TAG, scope)),
                    |ui| -> Result<EncodedPass, DockspaceError> {
                        let ProductPassEnrollment::Acquired(claim) =
                            self.pass_settlement.enroll(ui)
                        else {
                            return Err(DockspaceErrorSource::PassSettlementConflict.into());
                        };
                        let first = pass_count == 0;
                        pass_count += 1;
                        let sequence = self.ui_actions.enter_run(ui)?;
                        run_sequence = Some(sequence);
                        #[cfg(feature = "motion")]
                        let motion = self.motion_frame(ui);
                        let mut frame = self
                            .session
                            .resume_update(
                                update
                                    .take()
                                    .ok_or(DockspaceErrorSource::PassSettlementConflict)?,
                            )
                            .map_err(DockspaceError::from_detail)?;
                        if !first {
                            frame
                                .restart_encoding_pass()
                                .map_err(DockspaceError::from_detail)?;
                        }
                        if first {
                            #[cfg(feature = "motion")]
                            frame
                                .set_motion(motion)
                                .map_err(DockspaceError::from_detail)?;
                            let dock_rect = ui.available_rect_before_wrap();
                            let actual_focus = frame.view().surface(surface).map(|view| {
                                crate::focus::sample_host_focus(
                                    ui.ctx(),
                                    view,
                                    panes,
                                    ui.make_persistent_id((self.id, "workspace-focus", surface)),
                                    ui.ctx()
                                        .layer_transform_to_global(ui.layer_id())
                                        .map_or(dock_rect, |transform| transform * dock_rect),
                                    self.pointer.presented_focus_bindings(&frame, surface),
                                )
                            });
                            accepted_focus = self
                                .pending_focus
                                .submit_current(&mut frame, surface)
                                .map_err(DockspaceError::from_detail)?;
                            if let Some(actual_focus) = actual_focus {
                                frame
                                    .report_host_focus(surface, actual_focus)
                                    .map_err(DockspaceError::from_detail)?;
                            }
                            let focused = ui.memory(egui::Memory::focused);
                            for action in self.ui_actions.before(sequence, focused) {
                                frame
                                    .submit_deferred_surface_action(action)
                                    .map_err(DockspaceError::from_detail)?;
                            }
                            focus_before_pointer = frame.pane_focus_request(surface);
                            pointer_update = self
                                .pointer
                                .submit(&mut frame, surface, ui)
                                .map_err(DockspaceError::from_detail)?;
                            frame
                                .begin_encoding_pass()
                                .map_err(DockspaceError::from_detail)?;
                        }
                        let mut resources = render::PaintResources::default();
                        let presented_focus_bindings =
                            self.pointer.presented_focus_bindings(&frame, surface);
                        let candidate_version = frame.version();
                        let (work, missing) = render::prepare_surface(
                            &mut frame,
                            surface,
                            ui,
                            ui.available_rect_before_wrap(),
                            ui.ctx().input(egui::InputState::content_rect).round_ui(),
                            panes,
                            &self.style,
                            Some(&mut resources),
                        )?;
                        let backpressured = matches!(
                            &work,
                            SurfaceWork::Deferred(SurfaceWorkDeferred::OutputCapacity)
                        );
                        if first {
                            // Opening is an input intent, not repeated painting.
                            // Later passes retain egui's popup state, including
                            // cancellation. Failed runs keep the queued request.
                            self.ui_actions.stage_touch_menu(
                                sequence,
                                ui,
                                self.id,
                                surface,
                                candidate_version,
                            );
                        }
                        render::prepare_menu_layer(ui, self.id, surface);
                        let capture = crate::output_proof::SurfaceOutputCapture::begin_multilayer(
                            ui.painter(),
                        );
                        if backpressured {
                            crate::focus::retain_presented_surface_input_state(
                                &context,
                                self.id,
                                surface,
                                presented_focus_bindings,
                            );
                        }
                        let paint = match work {
                            SurfaceWork::Ready(plan) => Some(
                                render::paint_surface(
                                    ui,
                                    self.id,
                                    plan,
                                    panes,
                                    &self.style,
                                    &self.pointer.input(),
                                    resources,
                                    render::PointerActionAuthority::HostJournal,
                                    #[cfg(feature = "native-render-support")]
                                    None,
                                )
                                .map_err(DockspaceError::from_detail)?,
                            ),
                            SurfaceWork::Deferred(_) => {
                                render::release_host_keys(ui, self.id, surface, Vec::new());
                                None
                            }
                        };
                        let had_plan = paint.is_some();
                        let mut pass = EncodedPass {
                            presentation: ProductPointerPresentation::new(
                                ui,
                                Some(claim.input_pass()),
                            ),
                            claim,
                            receipt: None,
                            proof: capture.finish(ui.painter()),
                            missing,
                            pane_focus: None,
                            pending_focus: None,
                            focus_needs_repaint: false,
                            #[cfg(feature = "motion")]
                            motion_needs_repaint: false,
                            focus_capability: DockspaceCapability::Unavailable(
                                DockspaceUnavailableReason::SurfaceBoundsUnavailable,
                            ),
                            defer_measurement: false,
                            had_plan,
                        };
                        if let Some(paint) = paint {
                            menu_action = menu_action.or(paint.menu_action);
                            pass.missing.extend(paint.missing_items);
                            pass.receipt = paint.execution_receipt;
                            pass.presentation.receivers = paint.receivers;
                            pass.presentation.focus_bindings = paint.pane_focus_bindings;
                            pass.pane_focus = paint.pane_focus_observation;
                            pass.pending_focus = paint.pane_focus_pending;
                            pass.focus_needs_repaint = paint.pane_focus_needs_repaint;
                            #[cfg(feature = "motion")]
                            {
                                pass.motion_needs_repaint = paint.motion_needs_repaint;
                            }
                            pass.focus_capability = paint.pane_focus_capability;
                            pass.defer_measurement = paint.defer_measurement;
                            self.ui_actions.capture(
                                &mut pending_actions,
                                sequence,
                                paint.local_actions,
                            )?;
                            #[cfg(test)]
                            {
                                self.drop_target_observations = paint.drop_target_observations;
                            }
                        }
                        pointer_update.focus.apply(ui.ctx());
                        update = Some(frame.suspend());
                        Ok(pass)
                    },
                )
                .inner;
            match result {
                Ok(pass) => terminal = Some(pass),
                Err(failure) => error = Some(failure),
            }
        }));
        if let Some((identity, pass)) = run.observed_pointer_pass() {
            self.pointer.observe_later_pass(&identity, pass);
        }
        let texture_guard = output.take_textures(context);
        if let Some(error) = error {
            return Err(error);
        }
        let layer_order = run.layer_order_witness();
        let Some(pass) = terminal else {
            return Err(DockspaceErrorSource::PassSettlementConflict.into());
        };
        if !run.owns_only(&self.pass_settlement)
            || (pass.had_plan && pass.receipt.is_none())
            || (pass.had_plan && !output.check(pass.proof.as_ref(), &layer_order))
        {
            return Err(DockspaceErrorSource::PassSettlementConflict.into());
        }
        let mut frame = self
            .session
            .resume_update(update.take().unwrap())
            .map_err(DockspaceError::from_detail)?;
        if let Some(receipt) = pass.receipt {
            frame
                .confirm_surface_painted(receipt)
                .map_err(DockspaceError::from_detail)?;
        }
        frame
            .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
            .map_err(DockspaceError::from_detail)?;
        let mut report = frame.commit().map_err(DockspaceError::from_detail)?;
        self.pointer.commit_input(&mut pointer_update);
        pointer_update.focus.handoff_after_commit(
            context,
            self.id,
            viewport,
            focus_before_pointer,
            self.session.pane_focus_request(surface),
        );
        self.ui_actions
            .publish(pending_actions, run_sequence.unwrap(), &report);
        let painted = self.pointer.settle_report(&mut report, pass.presentation);
        self.pending_focus.settle(&accepted_focus, &report);
        crate::pointer::schedule_pointer_continuation(
            &self.session,
            context,
            viewport,
            pointer_update.observed_at,
        );
        let needs_repaint = pass.defer_measurement
            || pass.focus_needs_repaint
            || {
                #[cfg(feature = "motion")]
                {
                    pass.had_plan
                        && (self.session.surface_motion_is_active(surface)
                            || pass.motion_needs_repaint)
                }
                #[cfg(not(feature = "motion"))]
                {
                    false
                }
            }
            || self
                .session
                .pointer_continuation_awaits_presentation(surface);
        if report.repaint_surfaces().contains(&surface)
            || !self.ui_actions.is_empty()
            || retirement_repaint
        {
            context.request_repaint_of(viewport);
        }
        let staged = pass.claim.stage(ProductPassSettlementBatch {
            emission_incomplete: pass.had_plan && painted.is_none(),
            output: painted,
            proof: pass.proof,
            pane_focus_observation: pass.pane_focus,
            pane_focus_pending: pass.pending_focus,
            needs_repaint,
        });
        debug_assert!(staged, "the preflighted terminal enrollment remains exact");
        let mut response = product_response(
            &report,
            surface,
            pass.missing,
            pass.had_plan,
            pass.had_plan,
            DockspaceCapability::Supported,
            pass.focus_capability,
        )?;
        response.include_preceding_feedback(preceding_feedback);
        output.restore_textures(texture_guard);
        let (output, receipt) = run.complete_owned(output);
        if let Some(action) = self
            .ui_actions
            .take_menu_action(run_sequence.unwrap(), menu_action)
        {
            panes.on_menu_action(action);
            context.request_repaint_of(viewport);
        }
        Ok((DockspaceOutput::new(output, receipt), response))
    }
}
