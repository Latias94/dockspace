//! Shared input and paint work inside the callback or owned run's UI scope.

use std::collections::BTreeSet;

use dockspace::geometry::{LogicalPoint, LogicalRect};
use dockspace::model::{ItemId, SurfaceId};
use dockspace::runtime::{
    DockspaceHostFrame, DockspacePaneFocusRequest, DockspaceSession,
    paint::{
        SurfacePresentationArtifact, SurfaceProgramExecutionReceipt, SurfaceWork,
        SurfaceWorkDeferred,
    },
    pointer::{DockspaceManipulationFeedback, HostPointerRetirement},
};
use egui::emath::GuiRounding;
use egui::{Id, Rect, Sense, Ui};

use super::Dockspace;
use super::owned_run::{UiActionBatch, UiActionQueue};
use crate::error_detail::DockspaceErrorSource;
use crate::focus::PendingFocusObservations;
use crate::output_proof::SurfaceOutputCapture;
use crate::pass_settlement::{
    ProductPassClaim, ProductPassSettlementBatch, ReadyProductPassSettlementBatch,
};
use crate::pointer::{PointerUpdate, ProductPointer, ProductPointerPresentation};
use crate::render::{self, PointerActionAuthority};
use crate::{
    DockMenuAction, DockStyle, DockspaceCapability, DockspaceError, DockspaceUnavailableReason,
    PaneView,
};

#[derive(Default)]
pub(super) struct ViewportRetirement {
    pub(super) feedback: Vec<DockspaceManipulationFeedback>,
    pub(super) repaint_required: bool,
}

impl ViewportRetirement {
    pub(super) fn include(&mut self, retirement: Option<HostPointerRetirement>) {
        if let Some(retirement) = retirement {
            self.feedback
                .extend_from_slice(retirement.manipulation_feedback());
            self.repaint_required |= retirement.repaint_required();
        }
    }
}

impl Dockspace {
    pub(super) fn validate_single_surface(&self, surface: SurfaceId) -> Result<(), DockspaceError> {
        let mut surfaces = self.session.view().surfaces();
        let first = surfaces.next().map(|entry| entry.id());
        let count = usize::from(first.is_some()) + surfaces.count();
        if count != 1 {
            return Err(DockspaceErrorSource::SingleSurfaceRequiresOne { count }.into());
        }
        if first != Some(surface) {
            return Err(DockspaceErrorSource::SurfaceOutsideRoster { surface }.into());
        }
        Ok(())
    }

    pub(super) fn admit_surface_presentations(
        &mut self,
        ready: ReadyProductPassSettlementBatch,
    ) -> Result<ViewportRetirement, DockspaceError> {
        let mut retirement = ViewportRetirement::default();
        if ready.lane_changed {
            retirement.include(self.retire_viewport_input()?);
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
        Ok(retirement)
    }

    pub(super) fn single_surface_frame_context(
        &mut self,
        surface: SurfaceId,
        sequence: u64,
        pointer_authority: PointerActionAuthority,
    ) -> (&mut DockspaceSession, SingleSurfaceFrameContext<'_>) {
        (
            &mut self.session,
            SingleSurfaceFrameContext {
                instance: self.id,
                surface,
                sequence,
                pointer_authority,
                style: &self.style,
                pointer: &mut self.pointer,
                pending_focus: &self.pending_focus,
                ui_actions: &self.ui_actions,
                #[cfg(test)]
                drop_target_observations: &mut self.drop_target_observations,
            },
        )
    }
}

/// Borrows adapter state while the driver holds the session's host frame.
pub(super) struct SingleSurfaceFrameContext<'a> {
    instance: Id,
    surface: SurfaceId,
    sequence: u64,
    pointer_authority: PointerActionAuthority,
    style: &'a DockStyle,
    pointer: &'a mut ProductPointer,
    pending_focus: &'a PendingFocusObservations,
    ui_actions: &'a UiActionQueue,
    #[cfg(test)]
    drop_target_observations: &'a mut Vec<render::RegisteredDropTargetObservation>,
}

#[derive(Default)]
pub(super) struct SingleSurfaceInput {
    pub(super) pointer: PointerUpdate,
    pub(super) focus_before_pointer: Option<DockspacePaneFocusRequest>,
    pub(super) accepted_focus: Vec<SurfacePresentationArtifact>,
}

pub(super) struct SurfaceFrameBounds {
    pub(super) dock: Rect,
    popup: Rect,
}

impl SurfaceFrameBounds {
    pub(super) fn from_ui(ui: &Ui) -> Self {
        Self {
            dock: ui.available_rect_before_wrap(),
            popup: ui.ctx().input(egui::InputState::content_rect).round_ui(),
        }
    }
}

pub(super) enum SingleSurfacePass<'a> {
    Callback {
        bounds: SurfaceFrameBounds,
        claim: Option<&'a ProductPassClaim>,
    },
    Owned {
        claim: &'a ProductPassClaim,
        first: bool,
    },
}

pub(super) struct EncodedSurfacePass {
    pub(super) receipt: Option<SurfaceProgramExecutionReceipt>,
    pub(super) settlement: ProductPassSettlementBatch,
    pub(super) presentation: ProductPointerPresentation,
    pub(super) missing: BTreeSet<ItemId>,
    pub(super) focus_capability: DockspaceCapability,
    pub(super) menu_action: Option<DockMenuAction>,
    pub(super) had_plan: bool,
    pub(super) output_backpressured: bool,
    #[cfg(feature = "motion")]
    motion_needs_repaint: bool,
}

impl EncodedSurfacePass {
    pub(super) fn motion_is_active(&self, session: &DockspaceSession, surface: SurfaceId) -> bool {
        #[cfg(feature = "motion")]
        {
            self.had_plan
                && (session.surface_motion_is_active(surface) || self.motion_needs_repaint)
        }
        #[cfg(not(feature = "motion"))]
        {
            let _ = (session, surface);
            false
        }
    }
}

impl SingleSurfaceFrameContext<'_> {
    /// Reduces input before the first encoding pass of a candidate.
    pub(super) fn begin_encoding(
        &mut self,
        frame: &mut DockspaceHostFrame<'_>,
        ui: &Ui,
        dock_rect: Rect,
        panes: &dyn PaneView,
        fit_contained: bool,
    ) -> Result<SingleSurfaceInput, DockspaceError> {
        let actual_focus = frame.view().surface(self.surface).map(|view| {
            crate::focus::sample_host_focus(
                ui.ctx(),
                view,
                panes,
                ui.make_persistent_id((self.instance, "workspace-focus", self.surface)),
                ui.ctx()
                    .layer_transform_to_global(ui.layer_id())
                    .map_or(dock_rect, |transform| transform * dock_rect),
                self.pointer.presented_focus_bindings(frame, self.surface),
            )
        });
        let accepted_focus = self.pending_focus.submit_current(frame, self.surface)?;
        if let Some(actual_focus) = actual_focus {
            frame.report_host_focus(self.surface, actual_focus)?;
        }
        let focused = ui.memory(egui::Memory::focused);
        for action in self.ui_actions.before(self.sequence, focused) {
            frame.submit_deferred_surface_action(action)?;
        }
        let (focus_before_pointer, pointer) =
            if self.pointer_authority == PointerActionAuthority::HostJournal {
                let before = frame.pane_focus_request(self.surface);
                (before, self.pointer.submit(frame, self.surface, ui)?)
            } else {
                (None, PointerUpdate::default())
            };
        if fit_contained && dock_rect.is_positive() && dock_rect.is_finite() {
            self.fit_contained_to_dock_bounds(frame, dock_rect)?;
        }
        frame.begin_encoding_pass()?;
        Ok(SingleSurfaceInput {
            pointer,
            focus_before_pointer,
            accepted_focus,
        })
    }

    fn fit_contained_to_dock_bounds(
        &self,
        frame: &mut DockspaceHostFrame<'_>,
        dock_rect: Rect,
    ) -> Result<(), DockspaceError> {
        let point = |point: egui::Pos2| LogicalPoint::new(f64::from(point.x), f64::from(point.y));
        let bounds = point(dock_rect.min)
            .and_then(|min| LogicalRect::from_min_max(min, point(dock_rect.max)?))
            .map_err(|_| DockspaceErrorSource::InvalidMeasurement {
                what: "dock bounds",
            })?;
        let roots: Vec<_> = frame
            .view()
            .surface(self.surface)
            .into_iter()
            .flat_map(|surface| surface.contained())
            .filter(|floating| {
                let rect = floating.rect();
                !bounds.contains(rect.min())
                    || rect.max().x() > bounds.max().x()
                    || rect.max().y() > bounds.max().y()
            })
            .filter_map(|floating| floating.root().map(|root| root.id()))
            .collect();
        for root in roots {
            let _ = frame.fit_contained_to_surface_current(root, self.surface, bounds)?;
        }
        Ok(())
    }

    /// Measures and paints one pass, leaving receipt admission to the driver.
    pub(super) fn encode(
        &mut self,
        frame: &mut DockspaceHostFrame<'_>,
        ui: &mut Ui,
        panes: &mut dyn PaneView,
        pending_actions: &mut Option<UiActionBatch>,
        pass: SingleSurfacePass<'_>,
    ) -> Result<(EncodedSurfacePass, Option<SurfaceOutputCapture>), DockspaceError> {
        let callback = matches!(pass, SingleSurfacePass::Callback { .. });
        let (SurfaceFrameBounds { dock, popup }, claim, open_touch_menu) = match pass {
            SingleSurfacePass::Callback { bounds, claim } => (bounds, claim, true),
            SingleSurfacePass::Owned { claim, first } => {
                (SurfaceFrameBounds::from_ui(ui), Some(claim), first)
            }
        };
        let mut resources = render::PaintResources::default();
        let presented_focus_bindings = self.pointer.presented_focus_bindings(frame, self.surface);
        let candidate_version = frame.version();
        let (work, missing) = render::prepare_surface(
            frame,
            self.surface,
            ui,
            dock,
            popup,
            panes,
            self.style,
            Some(&mut resources),
        )?;
        let output_backpressured = matches!(
            &work,
            SurfaceWork::Deferred(SurfaceWorkDeferred::OutputCapacity)
        );
        // A repeated owned pass preserves egui's popup state, including cancellation.
        if open_touch_menu {
            self.ui_actions.stage_touch_menu(
                self.sequence,
                ui,
                self.instance,
                self.surface,
                candidate_version,
            );
        }
        render::prepare_menu_layer(ui, self.instance, self.surface);
        let input_pass = claim.map(ProductPassClaim::input_pass);
        let capture = input_pass.map(|_| SurfaceOutputCapture::begin_multilayer(ui.painter()));
        if output_backpressured {
            crate::focus::retain_presented_surface_input_state(
                ui.ctx(),
                self.instance,
                self.surface,
                presented_focus_bindings,
            );
        }
        let paint = match work {
            SurfaceWork::Ready(plan) => Some(render::paint_surface(
                ui,
                self.instance,
                plan,
                panes,
                self.style,
                resources,
                render::SurfaceInput::new(&self.pointer.input(), self.pointer_authority),
            )?),
            SurfaceWork::Deferred(_) => {
                render::release_host_keys(ui, self.instance, self.surface, Vec::new());
                if callback {
                    ui.allocate_rect(dock, Sense::hover());
                    let visuals = self.style.resolved_visuals(ui.visuals());
                    ui.painter().rect_filled(dock, 0.0, visuals.workspace_fill);
                }
                None
            }
        };
        let presentation = ProductPointerPresentation::new(ui, input_pass);
        // The callback closes its span after accepting the receipt in this UI.
        let (proof, capture) = if callback {
            (None, capture)
        } else {
            (
                capture.and_then(|capture| capture.finish(ui.painter())),
                None,
            )
        };
        let mut encoded = EncodedSurfacePass {
            receipt: None,
            settlement: ProductPassSettlementBatch {
                proof,
                ..Default::default()
            },
            presentation,
            missing,
            focus_capability: DockspaceCapability::Unavailable(
                DockspaceUnavailableReason::SurfaceBoundsUnavailable,
            ),
            menu_action: None,
            had_plan: paint.is_some(),
            output_backpressured,
            #[cfg(feature = "motion")]
            motion_needs_repaint: false,
        };
        if let Some(paint) = paint {
            self.ui_actions
                .capture(pending_actions, self.sequence, paint.local_actions)?;
            #[cfg(test)]
            {
                *self.drop_target_observations = paint.drop_target_observations;
            }
            encoded.receipt = paint.execution_receipt;
            encoded.presentation.receivers = paint.receivers;
            encoded.presentation.focus_bindings = paint.pane_focus_bindings;
            encoded.settlement.pane_focus_observation = paint.pane_focus_observation;
            encoded.settlement.pane_focus_pending = paint.pane_focus_pending;
            encoded.settlement.needs_repaint =
                paint.defer_measurement || paint.pane_focus_needs_repaint;
            encoded.focus_capability = paint.pane_focus_capability;
            encoded.menu_action = paint.menu_action;
            encoded.missing.extend(paint.missing_items);
            #[cfg(feature = "motion")]
            {
                encoded.motion_needs_repaint = paint.motion_needs_repaint;
            }
        }
        Ok((encoded, capture))
    }
}
