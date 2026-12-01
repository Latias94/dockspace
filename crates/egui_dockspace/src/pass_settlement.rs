//! Exact final-output ownership for caller-owned official egui runs.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use dockspace::runtime::{
    PreparedPaneFocusObservation,
    paint::{PaintedSurfaceOutput, SurfacePresentationResult},
};
use egui::{Context, FullOutput, Id, Modifiers, RawInput, Ui, UiBuilder, UiStackInfo, ViewportId};

use crate::output_proof::{
    OwnedOutputCheck, SurfaceOutputProof, final_paint_layer_order, scrub_private_markers,
    spans_follow_paint_order,
};
use crate::pane::PaneFocusState;
mod run_input;
mod textures;

pub(super) use run_input::{
    InputPassId, ProductPointerPacket, RUN_SCOPE_TAG, RunScope, pointer_packet,
};
use run_input::{RunInput, RunInputSnapshot, ViewportLifetime, ui_run_scope};
use textures::{OutputTexturesGuard, restore_retained_textures};

/// Complete egui output and the affine receipt for its docking emissions.
///
/// Split this value at the renderer boundary with [`Self::into_parts`]. Returning
/// from egui does not imply presentation. Dropping the receipt retires its exact
/// emissions without granting interaction or pane-focus authority.
#[must_use = "render the output and report its exact final disposition"]
pub struct DockspaceOutput {
    output: FullOutput,
    receipt: DockspaceOutputReceipt,
}

impl DockspaceOutput {
    pub(super) fn new(output: FullOutput, receipt: DockspaceOutputReceipt) -> Self {
        Self { output, receipt }
    }

    /// Borrows the complete egui output before transferring it to the renderer.
    #[must_use]
    pub const fn output(&self) -> &FullOutput {
        &self.output
    }

    /// Mutably borrows the egui output while retaining its settlement receipt.
    ///
    /// Use [`Self::into_parts`] to transfer the receipt. Report `Dropped` if
    /// the output's shapes are filtered, replaced, or reordered.
    #[must_use]
    pub fn output_mut(&mut self) -> &mut FullOutput {
        &mut self.output
    }

    /// Transfers the output and its one-use settlement receipt to the host.
    ///
    /// The host must report `Presented` only after this complete output reaches
    /// presentation. Filtering, replacing, or reordering its shapes requires `Dropped`.
    pub fn into_parts(self) -> (FullOutput, DockspaceOutputReceipt) {
        (self.output, self.receipt)
    }
}

/// One-use final-disposition port for the exact output returned by [`run_ui`].
///
/// A host may retain several receipts and report them in any order. Core settles
/// exact emission order at its next frame boundary. Reporting presentation is a
/// trusted host contract; this value does not observe GPU submission itself.
#[must_use = "report presentation, or drop this receipt to retire its emissions"]
pub struct DockspaceOutputReceipt {
    context: Context,
    viewport: ViewportId,
    deliveries: Vec<SurfaceDelivery>,
    discarded: Vec<DiscardedSurfaceOutput>,
}

impl DockspaceOutputReceipt {
    /// Reports the final renderer result for this exact complete egui output.
    pub fn report(mut self, result: SurfacePresentationResult) {
        self.deliver(result);
    }

    fn deliver(&mut self, result: SurfacePresentationResult) {
        // Retire discarded predecessors together with the terminal result.
        // Retiring them during the next speculative pass would revoke the
        // stream while egui is still producing its replacement output.
        let mut needs_repaint = false;
        let mut output_wakeups = retire_discarded_outputs(&mut self.discarded);
        for delivery in self.deliveries.drain(..) {
            let Some(state) = delivery.state.upgrade() else {
                continue;
            };
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            let lane_matches = state
                .lane
                .as_ref()
                .is_some_and(|lane| lane.is_live() && Arc::ptr_eq(&lane.identity, &delivery.lane));
            if lane_matches {
                needs_repaint |= delivery.needs_repaint;
                state.ready.push(ReadySurfacePresentation {
                    output: delivery.output,
                    result,
                    pane_focus_observation: if result == SurfacePresentationResult::Presented {
                        delivery.pane_focus_observation
                    } else {
                        None
                    },
                });
            } else {
                drop(delivery.output);
                state.output_retired = true;
            }
            if let Some(waiter) = state.take_output_waiter() {
                output_wakeups.push(waiter);
            }
        }
        if needs_repaint {
            self.context.request_repaint_of(self.viewport);
        }
        for (context, viewport) in output_wakeups {
            context.request_repaint_of(viewport);
        }
    }
}

impl Drop for DockspaceOutputReceipt {
    fn drop(&mut self) {
        self.deliver(SurfacePresentationResult::Dropped);
    }
}

/// Runs a complete official egui frame and returns owned renderer settlement.
///
/// Repeated callbacks retire the discarded pass. Only the final pass, after
/// every output hook, can produce eligible receipts. Surface drawing must remain
/// synchronous on the supplied Ui layer; cross-layer writes conservatively make
/// that pass unavailable for presentation authority. Private markers are removed
/// before the output is returned. Unwinding retires the exact open pass.
///
/// An explicit, representable [`RawInput::time`] is retained as the observation
/// time of this entire ordered input batch. Missing or invalid time stays unknown;
/// egui's predicted frame time is not an input observation. This boundary does
/// not supply individual OS event timestamps or classify generic pointer events.
///
/// A callback cannot defer raw input already consumed by the surrounding egui
/// run. Buffered hosts must keep their outstanding output within the rendering
/// budget before calling this function. Prefer [`crate::Dockspace::run_single_surface`]
/// for a single surface; it returns recoverable input on output backpressure
/// before any egui or application callback runs.
///
/// # Panics
///
/// Panics on recursive use with the same Context. Catching that panic does not
/// make the poisoned outer pass eligible for presentation.
pub fn run_ui(
    context: &Context,
    input: RawInput,
    mut add_contents: impl FnMut(&mut Ui),
) -> DockspaceOutput {
    let run = ProductPassSettlementRun::begin(context, &input);
    let mut output = context.run_ui(input, |ui| {
        let scope = run
            .begin_pass(ui)
            .expect("egui_dockspace::run_ui used a foreign context or viewport");
        let _callback = scope.enter(ui);
        ui.scope_builder(
            UiBuilder::new()
                .id_salt(RUN_SCOPE_TAG)
                .ui_stack_info(UiStackInfo::default().with_tag_value(RUN_SCOPE_TAG, scope)),
            &mut add_contents,
        );
    });
    let receipt = run.complete(&mut output);
    DockspaceOutput { output, receipt }
}

#[derive(Default)]
pub(super) struct ProductPassSettlementBatch {
    pub(super) output: Option<PaintedSurfaceOutput>,
    pub(super) proof: Option<SurfaceOutputProof>,
    pub(super) pane_focus_observation: Option<PreparedPaneFocusObservation>,
    pub(super) pane_focus_pending: Option<PendingPaneFocusObservation>,
    pub(super) needs_repaint: bool,
    pub(super) emission_incomplete: bool,
}

#[derive(Default)]
pub(super) struct ReadyProductPassSettlementBatch {
    pub(super) presentations: Vec<ReadySurfacePresentation>,
    pub(super) presentation_failure: Option<PresentationSettlementFailure>,
    pub(super) lane_changed: bool,
}

pub(super) struct ReadySurfacePresentation {
    pub(super) output: PaintedSurfaceOutput,
    pub(super) result: SurfacePresentationResult,
    pub(super) pane_focus_observation: Option<PreparedPaneFocusObservation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PresentationSettlementFailure {
    OutputMismatch,
    Abandoned,
}

pub(super) struct PendingPaneFocusObservation {
    target: Option<Id>,
    observed_during_callback: PaneFocusState,
    focused: PreparedPaneFocusObservation,
    not_focused: PreparedPaneFocusObservation,
    unavailable: PreparedPaneFocusObservation,
}

impl PendingPaneFocusObservation {
    pub(super) fn new(
        target: Option<Id>,
        observed_during_callback: PaneFocusState,
        focused: PreparedPaneFocusObservation,
        not_focused: PreparedPaneFocusObservation,
        unavailable: PreparedPaneFocusObservation,
    ) -> Self {
        Self {
            target,
            observed_during_callback,
            focused,
            not_focused,
            unavailable,
        }
    }

    fn resolve(
        self,
        context: &Context,
        viewport: ViewportId,
        output: &FullOutput,
    ) -> PreparedPaneFocusObservation {
        let terminal = self.target.and_then(|target| {
            output
                .platform_output
                .accesskit_update
                .as_ref()
                .filter(|update| {
                    update
                        .nodes
                        .iter()
                        .any(|(node, _)| *node == target.accesskit_id())
                })
                .map(|update| {
                    if context.input_for(viewport, |input| input.focused)
                        && update.focus == target.accesskit_id()
                    {
                        PaneFocusState::Focused
                    } else {
                        PaneFocusState::Unfocused
                    }
                })
                .or_else(|| {
                    terminal_viewport_focus(context, viewport, output).map(|focused| {
                        if context.input_for(viewport, |input| input.focused)
                            && focused == Some(target)
                        {
                            PaneFocusState::Focused
                        } else {
                            PaneFocusState::Unfocused
                        }
                    })
                })
        });
        match (self.observed_during_callback, terminal) {
            (PaneFocusState::Focused, Some(PaneFocusState::Focused)) => self.focused,
            (PaneFocusState::Unfocused, Some(PaneFocusState::Unfocused)) => self.not_focused,
            _ => self.unavailable,
        }
    }
}

/// Per-Dockspace pending output ownership. Core remains the ordering authority.
#[derive(Default)]
pub(super) struct ProductPassSettlement {
    state: Arc<Mutex<PassSettlementState>>,
}

impl ProductPassSettlement {
    pub(super) fn enroll(&self, ui: &Ui) -> ProductPassEnrollment {
        let Some(portal) = active_run_portal(ui.ctx()) else {
            return ProductPassEnrollment::Unowned;
        };
        let scope = ui_run_scope(ui);
        let context = context_identity(ui.ctx());
        let viewport = ui.ctx().viewport_id();
        let mut portal = portal.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(pass) = portal.current_pass else {
            portal.poisoned = true;
            return ProductPassEnrollment::Conflict;
        };
        if portal.poisoned
            || portal.viewport != viewport
            || scope
                .as_ref()
                .is_none_or(|scope| scope.pass != pass || !Arc::ptr_eq(&scope.run, &portal.run))
        {
            portal.poisoned = true;
            return ProductPassEnrollment::Conflict;
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.active.is_some() {
            portal.poisoned = true;
            return ProductPassEnrollment::Conflict;
        }
        state.bind_lane(&context, viewport, portal.viewport_lifetime.clone());
        state.active = Some(OpenProductPass {
            run: Arc::clone(&portal.run),
            pass,
            batch: None,
        });
        portal.participants.push(Arc::downgrade(&self.state));
        ProductPassEnrollment::Acquired(ProductPassClaim {
            state: Arc::clone(&self.state),
            run: Arc::clone(&portal.run),
            pass,
        })
    }

    pub(super) fn take_ready(&self, ui: &Ui) -> ReadyProductPassSettlementBatch {
        let context = context_identity(ui.ctx());
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.lane_matches(&context, ui.ctx().viewport_id()) {
            return ReadyProductPassSettlementBatch {
                lane_changed: true,
                ..ReadyProductPassSettlementBatch::default()
            };
        }
        state.take_ready()
    }

    /// The owned driver admits output before consuming RawInput in Context::run_ui.
    pub(super) fn take_ready_before_run(
        &self,
        context: &Context,
        viewport: ViewportId,
    ) -> Option<ReadyProductPassSettlementBatch> {
        let context = context_identity(context);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.active.is_some() {
            return None;
        }
        state.bind_lane(&context, viewport, None);
        Some(state.take_ready())
    }

    pub(super) fn wait_for_output(&self, context: &Context, viewport: ViewportId) {
        let identity = context_identity(context);
        let needs_repaint = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if !state.lane_matches(&identity, viewport) {
                return;
            }
            let ready = !state.ready.is_empty() || state.output_retired;
            state.waiting_for_output = (!ready).then(|| (context.clone(), viewport));
            ready
        };
        if needs_repaint {
            context.request_repaint_of(viewport);
        }
    }
}

pub(super) enum ProductPassEnrollment {
    Acquired(ProductPassClaim),
    Unowned,
    Conflict,
}

pub(super) struct ProductPassClaim {
    state: Arc<Mutex<PassSettlementState>>,
    run: Arc<RunIdentity>,
    pass: InputPassId,
}

impl ProductPassClaim {
    pub(super) const fn input_pass(&self) -> InputPassId {
        self.pass
    }

    pub(super) fn stage(self, batch: ProductPassSettlementBatch) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(active) = state
            .active
            .as_mut()
            .filter(|active| active.matches(&self.run, self.pass))
        else {
            return false;
        };
        if active.batch.is_some() {
            return false;
        }
        active.batch = Some(batch);
        true
    }
}

struct SurfaceDelivery {
    state: Weak<Mutex<PassSettlementState>>,
    lane: Arc<LaneIdentity>,
    output: PaintedSurfaceOutput,
    pane_focus_observation: Option<PreparedPaneFocusObservation>,
    needs_repaint: bool,
}

struct DiscardedSurfaceOutput {
    state: Weak<Mutex<PassSettlementState>>,
    output: PaintedSurfaceOutput,
}

fn retire_discarded_outputs(
    discarded: &mut Vec<DiscardedSurfaceOutput>,
) -> Vec<(Context, ViewportId)> {
    let states: Vec<_> = discarded
        .drain(..)
        .map(|discarded| {
            drop(discarded.output);
            discarded.state
        })
        .collect();
    // Release the whole batch before any waiter can retry its output reservation.
    states
        .into_iter()
        .filter_map(|state| {
            let state = state.upgrade()?;
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            state.output_retired = true;
            state.take_output_waiter()
        })
        .collect()
}

pub(super) struct ProductPassSettlementRun {
    context: Context,
    context_identity: Arc<ContextIdentity>,
    viewport: ViewportId,
    portal: Arc<Mutex<ActiveRunPortal>>,
    completed: bool,
    discarded: RefCell<Vec<DiscardedSurfaceOutput>>,
}

/// Exclusively owns shape data from Context return through final settlement.
/// No mutable FullOutput or shape access escapes this private module.
pub(super) struct OwnedRunOutput {
    output: FullOutput,
    check: Option<OwnedOutputCheck>,
}

impl OwnedRunOutput {
    pub(super) fn new(output: FullOutput) -> Self {
        Self {
            output,
            check: None,
        }
    }

    pub(super) fn take_textures<'context>(
        &mut self,
        context: &'context Context,
    ) -> OutputTexturesGuard<'context> {
        OutputTexturesGuard::take(context, &mut self.output)
    }

    pub(super) fn restore_textures(&mut self, textures: OutputTexturesGuard<'_>) {
        textures.restore_into_output(&mut self.output);
    }

    pub(super) fn check(
        &mut self,
        proof: Option<&SurfaceOutputProof>,
        layer_order: &[egui::LayerId],
    ) -> bool {
        self.check = proof.and_then(|proof| proof.check_owned_output(&self.output, layer_order));
        self.check.is_some()
    }
}

impl ProductPassSettlementRun {
    pub(super) fn begin(context: &Context, input: &RawInput) -> Self {
        if let Some(active) = active_run_portal(context) {
            active
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .poisoned = true;
            panic!("nested egui_dockspace::run_ui calls on one Context are unsupported");
        }
        context
            .plugin_or_default::<RunInputSnapshot>()
            .lock()
            .retire_if_pass_reset(context, input.viewport_id);
        let portal = Arc::new(Mutex::new(ActiveRunPortal {
            run: Arc::new(RunIdentity),
            input: None,
            initial_modifiers: Modifiers::NONE,
            viewport_lifetime: None,
            preceding_input_pass: None,
            last_input_pass: None,
            observed_input_pass: None,
            unobserved_input: false,
            observed_at: input
                .time
                .and_then(|time| std::time::Duration::try_from_secs_f64(time).ok()),
            viewport: input.viewport_id,
            current_pass: None,
            poisoned: false,
            participants: Vec::new(),
        }));
        context.data_mut(|data| data.insert_temp(active_run_portal_id(), Arc::clone(&portal)));
        Self {
            context: context.clone(),
            context_identity: context_identity(context),
            viewport: input.viewport_id,
            portal,
            completed: false,
            discarded: RefCell::new(Vec::new()),
        }
    }

    pub(super) fn begin_pass(&self, ui: &Ui) -> Option<RunScope> {
        if ui.ctx().viewport_id() != self.viewport
            || !Arc::ptr_eq(&context_identity(ui.ctx()), &self.context_identity)
        {
            return None;
        }
        self.retire_terminal(false);
        let mut portal = self.portal.lock().unwrap_or_else(PoisonError::into_inner);
        let pass = portal.last_input_pass?;
        portal.current_pass = Some(pass);
        // A caught recursive run poisons the whole run, including later passes.
        Some(RunScope {
            run: Arc::clone(&portal.run),
            pass,
        })
    }

    pub(super) fn layer_order_witness(&self) -> Vec<egui::LayerId> {
        final_paint_layer_order(&self.context, self.viewport)
    }

    pub(super) fn observed_pointer_pass(&self) -> Option<(Arc<RunIdentity>, InputPassId)> {
        let portal = self.portal.lock().unwrap_or_else(PoisonError::into_inner);
        Some((Arc::clone(&portal.run), portal.observed_input_pass?))
    }

    pub(super) fn complete(self, output: &mut FullOutput) -> DockspaceOutputReceipt {
        self.complete_inner(output, None)
    }

    pub(super) fn complete_owned(
        self,
        output: OwnedRunOutput,
    ) -> (FullOutput, DockspaceOutputReceipt) {
        let OwnedRunOutput { mut output, check } = output;
        let receipt = self.complete_inner(&mut output, check);
        (output, receipt)
    }

    fn complete_inner(
        mut self,
        output: &mut FullOutput,
        mut checked: Option<OwnedOutputCheck>,
    ) -> DockspaceOutputReceipt {
        let terminal = self.take_terminal();
        let mut deliveries = Vec::new();
        let mut rejected = Vec::new();
        if let Some((run, pass, poisoned, participants)) = terminal {
            let mut staged = Vec::new();
            let mut invalid = poisoned;
            let mut output_spans = Vec::new();
            for (participant_order, participant) in participants.into_iter().enumerate() {
                let Some(state) = participant.upgrade() else {
                    continue;
                };
                let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(open) = state.take_open(&run, pass) else {
                    invalid = true;
                    continue;
                };
                let Some(batch) = open.batch else {
                    invalid = true;
                    state.failure = Some(PresentationSettlementFailure::Abandoned);
                    continue;
                };
                invalid |= batch.emission_incomplete;
                if batch.output.is_some() {
                    let evidence = batch.proof.as_ref().and_then(|proof| {
                        if checked.as_ref().is_some_and(|check| check.is_for(proof)) {
                            checked.take().map(OwnedOutputCheck::into_spans)
                        } else {
                            proof.present_spans(output)
                        }
                    });
                    match evidence {
                        Some(evidence) => {
                            output_spans.extend(
                                evidence
                                    .spans
                                    .into_iter()
                                    .enumerate()
                                    .map(|(span_order, span)| {
                                        (participant_order, span_order, span)
                                    }),
                            );
                        }
                        _ => invalid = true,
                    }
                }
                let lane = Arc::clone(
                    &state
                        .lane
                        .as_ref()
                        .expect("enrollment installs a lane")
                        .identity,
                );
                staged.push((participant, lane, batch));
            }
            invalid |= !spans_follow_paint_order(&mut output_spans, &self.layer_order_witness());
            for (participant, lane, batch) in staged {
                if invalid {
                    if let Some(state) = participant.upgrade() {
                        state.lock().unwrap_or_else(PoisonError::into_inner).failure =
                            Some(if poisoned {
                                PresentationSettlementFailure::Abandoned
                            } else {
                                PresentationSettlementFailure::OutputMismatch
                            });
                    }
                    if let Some(output) = batch.output {
                        rejected.push(DiscardedSurfaceOutput {
                            state: participant,
                            output,
                        });
                    }
                    continue;
                }
                let focus = batch
                    .pane_focus_pending
                    .map_or(batch.pane_focus_observation, |pending| {
                        Some(pending.resolve(&self.context, self.viewport, output))
                    });
                if let Some(output) = batch.output {
                    deliveries.push(SurfaceDelivery {
                        state: participant,
                        lane,
                        output,
                        pane_focus_observation: focus,
                        needs_repaint: batch.needs_repaint,
                    });
                }
            }
        }
        restore_retained_textures(&self.context, output);
        scrub_private_markers(output);
        self.remove_portal();
        self.completed = true;
        self.wake_for_unobserved_input();
        for (context, viewport) in retire_discarded_outputs(&mut rejected) {
            context.request_repaint_of(viewport);
        }
        DockspaceOutputReceipt {
            context: self.context.clone(),
            viewport: self.viewport,
            deliveries,
            discarded: self.discarded.take(),
        }
    }

    pub(super) fn owns_only(&self, settlement: &ProductPassSettlement) -> bool {
        let portal = self.portal.lock().unwrap_or_else(PoisonError::into_inner);
        !portal.poisoned
            && portal.participants.len() == 1
            && portal.participants[0]
                .upgrade()
                .is_some_and(|state| Arc::ptr_eq(&state, &settlement.state))
    }

    fn take_terminal(
        &self,
    ) -> Option<(
        Arc<RunIdentity>,
        InputPassId,
        bool,
        Vec<Weak<Mutex<PassSettlementState>>>,
    )> {
        let mut portal = self.portal.lock().unwrap_or_else(PoisonError::into_inner);
        portal.current_pass.take().map(|pass| {
            (
                Arc::clone(&portal.run),
                pass,
                portal.poisoned,
                std::mem::take(&mut portal.participants),
            )
        })
    }

    fn retire_terminal(&self, abandoned: bool) {
        let Some((run, pass, poisoned, participants)) = self.take_terminal() else {
            return;
        };
        for participant in participants {
            let Some(state) = participant.upgrade() else {
                continue;
            };
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(open) = state.take_open(&run, pass) {
                if let Some(output) = open.batch.and_then(|batch| batch.output) {
                    self.discarded.borrow_mut().push(DiscardedSurfaceOutput {
                        state: participant,
                        output,
                    });
                }
                if abandoned || poisoned {
                    state.failure = Some(PresentationSettlementFailure::Abandoned);
                }
            }
        }
    }

    fn remove_portal(&self) {
        self.context.data_mut(|data| {
            if data
                .get_temp::<Arc<Mutex<ActiveRunPortal>>>(active_run_portal_id())
                .is_some_and(|current| Arc::ptr_eq(&current, &self.portal))
            {
                data.remove::<Arc<Mutex<ActiveRunPortal>>>(active_run_portal_id());
            }
        });
    }

    fn wake_for_unobserved_input(&self) {
        let unobserved = self
            .portal
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .unobserved_input;
        if unobserved {
            self.context.request_repaint_of(self.viewport);
        }
    }
}

impl Drop for ProductPassSettlementRun {
    fn drop(&mut self) {
        if !self.completed {
            self.retire_terminal(true);
            self.remove_portal();
            self.wake_for_unobserved_input();
            for (context, viewport) in retire_discarded_outputs(self.discarded.get_mut()) {
                context.request_repaint_of(viewport);
            }
        }
    }
}

struct ActiveRunPortal {
    input: Option<Arc<RunInput>>,
    initial_modifiers: Modifiers,
    viewport_lifetime: Option<Weak<ViewportLifetime>>,
    preceding_input_pass: Option<InputPassId>,
    last_input_pass: Option<InputPassId>,
    observed_input_pass: Option<InputPassId>,
    unobserved_input: bool,
    observed_at: Option<std::time::Duration>,
    run: Arc<RunIdentity>,
    viewport: ViewportId,
    current_pass: Option<InputPassId>,
    poisoned: bool,
    participants: Vec<Weak<Mutex<PassSettlementState>>>,
}

pub(crate) struct RunIdentity;
pub(super) struct ContextIdentity;
struct LaneIdentity;

#[derive(Default)]
struct PassSettlementState {
    lane: Option<SettlementLane>,
    active: Option<OpenProductPass>,
    ready: Vec<ReadySurfacePresentation>,
    failure: Option<PresentationSettlementFailure>,
    lane_changed: bool,
    waiting_for_output: Option<(Context, ViewportId)>,
    output_retired: bool,
}

impl PassSettlementState {
    fn bind_lane(
        &mut self,
        context: &Arc<ContextIdentity>,
        viewport: ViewportId,
        lifetime: Option<Weak<ViewportLifetime>>,
    ) {
        if !self.lane_matches(context, viewport) {
            self.lane_changed |= self.lane.is_some();
            if self.lane.as_ref().is_some_and(|lane| !lane.is_live()) {
                // A replacement cannot inherit failures from the retired viewport.
                self.failure = None;
            } else if !self.ready.is_empty() {
                self.failure = Some(PresentationSettlementFailure::Abandoned);
            }
            self.ready.clear();
            self.waiting_for_output = None;
            self.output_retired = false;
            self.lane = Some(SettlementLane {
                context: Arc::downgrade(context),
                viewport,
                lifetime,
                identity: Arc::new(LaneIdentity),
            });
        } else if let Some(lane) = &mut self.lane
            && lane.lifetime.is_none()
        {
            // The owned driver reserves capacity before egui consumes input.
            lane.lifetime = lifetime;
        }
    }

    fn take_ready(&mut self) -> ReadyProductPassSettlementBatch {
        self.waiting_for_output = None;
        self.output_retired = false;
        ReadyProductPassSettlementBatch {
            presentations: std::mem::take(&mut self.ready),
            presentation_failure: self.failure.take(),
            lane_changed: std::mem::take(&mut self.lane_changed),
        }
    }

    fn lane_matches(&self, context: &Arc<ContextIdentity>, viewport: ViewportId) -> bool {
        self.lane.as_ref().is_some_and(|lane| {
            lane.is_live()
                && lane.viewport == viewport
                && lane
                    .context
                    .upgrade()
                    .is_some_and(|current| Arc::ptr_eq(&current, context))
        })
    }

    fn take_output_waiter(&mut self) -> Option<(Context, ViewportId)> {
        self.waiting_for_output
            .take()
            .filter(|_| self.lane.as_ref().is_some_and(SettlementLane::is_live))
    }

    fn take_open(&mut self, run: &Arc<RunIdentity>, pass: InputPassId) -> Option<OpenProductPass> {
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.matches(run, pass))
        {
            self.active.take()
        } else {
            None
        }
    }
}

struct SettlementLane {
    context: Weak<ContextIdentity>,
    viewport: ViewportId,
    lifetime: Option<Weak<ViewportLifetime>>,
    identity: Arc<LaneIdentity>,
}

impl SettlementLane {
    fn is_live(&self) -> bool {
        self.lifetime
            .as_ref()
            .is_none_or(|lifetime| lifetime.strong_count() != 0)
    }
}
struct OpenProductPass {
    run: Arc<RunIdentity>,
    pass: InputPassId,
    batch: Option<ProductPassSettlementBatch>,
}
impl OpenProductPass {
    fn matches(&self, run: &Arc<RunIdentity>, pass: InputPassId) -> bool {
        self.pass == pass && Arc::ptr_eq(&self.run, run)
    }
}

fn active_run_portal_id() -> Id {
    Id::unique(("egui_dockspace", "active_official_run_portal"))
}

fn active_run_portal(context: &Context) -> Option<Arc<Mutex<ActiveRunPortal>>> {
    context.data(|data| data.get_temp(active_run_portal_id()))
}

pub(crate) fn terminal_viewport_focus(
    context: &Context,
    viewport: ViewportId,
    output: &FullOutput,
) -> Option<Option<Id>> {
    let class = output.viewport_output.get(&viewport)?.class;
    // The active parent marks an immediate child used before dispatching its
    // renderer. A custom renderer can leave its class at the default Root.
    // Once the parent ends, it clears that flag for independently run viewports.
    let nested = viewport != ViewportId::ROOT
        && class != egui::ViewportClass::Deferred
        && context.viewport_for(viewport, |viewport| viewport.used);
    if !nested {
        return Some(context.memory(egui::Memory::focused));
    }
    // An immediate child restores the parent's focus memory as its pass ends.
    let update = output.platform_output.accesskit_update.as_ref()?;
    let focus = update.focus;
    if update.tree.as_ref().is_some_and(|tree| tree.root == focus) {
        return Some(None);
    }
    context.viewport_for(viewport, |viewport| {
        viewport
            .prev_pass
            .widgets
            .layers()
            .flat_map(|(_, widgets)| widgets)
            .find(|widget| widget.id.accesskit_id() == focus)
            .map(|widget| Some(widget.id))
    })
}

pub(super) fn context_identity(context: &Context) -> Arc<ContextIdentity> {
    let id = Id::unique(("egui_dockspace", "pass_settlement_context_identity"));
    context.data_mut(|data| {
        if let Some(identity) = data.get_temp::<Arc<ContextIdentity>>(id) {
            identity
        } else {
            let identity = Arc::new(ContextIdentity);
            data.insert_temp(id, Arc::clone(&identity));
            identity
        }
    })
}

#[cfg(test)]
mod tests;
