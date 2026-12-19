//! Pane close permissions, approvals, and primary viewport close cascades.

use super::EguiDockWorkspace;
use crate::multiview::PopOutCloseBehavior;
use crate::pane::PaneViewer;
use dockspace::{
    CloseDecision, CloseOutcome, ClosePlan, CloseResolution, CloseScope, CloseToken, DockError,
    SurfaceCloseBatch, SurfaceCloseStart, SurfaceId,
};
use egui::{Context, ViewportCommand, ViewportId};
use std::ops::ControlFlow;

pub(super) struct PrimaryClose {
    ctx: Context,
    viewport: ViewportId,
    batch: SurfaceCloseBatch,
}

impl EguiDockWorkspace {
    /// Returns pending deferred close approval plans awaiting user confirmation.
    #[must_use]
    pub fn pending_close_plans(&self) -> Vec<ClosePlan> {
        match self
            .primary_close
            .as_ref()
            .filter(|_| self.core_is_current())
        {
            Some(close) => close.batch.pending_plans(&self.dockspace),
            None => self.dockspace.pending_close_plans(),
        }
    }

    /// Requests a close using both core policy and the viewer's live close permissions.
    /// Returns `Vetoed` for scopes already participating in a pending primary close cascade.
    /// Synchronous decisions are collected in callback order, with a second scope-wide
    /// permission check before applying approvals. An explicit veto stops the callbacks.
    pub fn request_close(
        &mut self,
        scope: CloseScope,
        viewer: &mut impl PaneViewer,
    ) -> Result<CloseOutcome, DockError> {
        self.reconcile_core_identity();
        self.prune_primary_close(viewer);
        if self
            .primary_close
            .as_ref()
            .is_some_and(|close| close.batch.contains_scope(&self.dockspace, scope))
            || !self.can_close_scope(scope, viewer)
        {
            return Ok(CloseOutcome::Vetoed);
        }
        let existing = self
            .dockspace
            .pending_close_plans()
            .into_iter()
            .find(|plan| plan.scope == scope);
        let outcome = self.dockspace.request_close(scope)?;
        if let CloseOutcome::Pending(plan) = &outcome
            && existing.is_none_or(|existing| existing.request_id != plan.request_id)
        {
            let mut approved = Vec::new();
            for approval in &plan.pending_items {
                match viewer.on_close_request(approval.item, approval.token) {
                    Some(CloseDecision::Approve) => {
                        approved.push((approval.token, CloseDecision::Approve));
                    }
                    Some(CloseDecision::Veto) => {
                        self.dockspace
                            .resolve_close_plan(plan.request_id, CloseDecision::Veto);
                        self.drain_core_outputs();
                        return Ok(CloseOutcome::Vetoed);
                    }
                    None => {}
                }
            }
            if approved.is_empty() {
                self.drain_core_outputs();
            } else {
                let resolution = if self.can_close_scope(scope, viewer) {
                    self.dockspace.resolve_close_batch(approved)
                } else {
                    self.dockspace
                        .resolve_close_plan(plan.request_id, CloseDecision::Veto)
                };
                self.drain_core_outputs();
                match resolution {
                    CloseResolution::Completed { closed_items, .. } => {
                        return Ok(CloseOutcome::Closed {
                            items: closed_items,
                        });
                    }
                    CloseResolution::Cancelled { .. } | CloseResolution::Stale => {
                        return Ok(CloseOutcome::Vetoed);
                    }
                    CloseResolution::Waiting { .. } => {}
                }
            }
            return Ok(self
                .pending_close_plans()
                .into_iter()
                .find(|pending| pending.request_id == plan.request_id)
                .map_or(CloseOutcome::Vetoed, CloseOutcome::Pending));
        }
        self.drain_core_outputs();
        Ok(outcome)
    }

    /// Resolves a pending [`CloseToken`], rechecking the live scope against `viewer` before approval.
    pub fn resolve_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        viewer: &impl PaneViewer,
    ) -> CloseResolution {
        self.reconcile_core_identity();
        if let Some(resolution) = self.resolve_primary_close(token, decision, viewer) {
            return resolution;
        }
        let approve = decision == CloseDecision::Approve
            && self.dockspace.is_close_token_valid(token)
            && self.pending_close_plans().iter().any(|plan| {
                plan.pending_items.iter().any(|item| item.token == token)
                    && self.can_close_scope(plan.scope, viewer)
            });
        let decision = if approve {
            CloseDecision::Approve
        } else {
            CloseDecision::Veto
        };
        let res = self.dockspace.resolve_close(token, decision);
        self.drain_core_outputs();
        res
    }

    pub(super) fn can_close_scope(&self, scope: CloseScope, viewer: &impl PaneViewer) -> bool {
        if let CloseScope::Item(item) = scope {
            return self.dockspace.can_close_item(item).is_ok() && viewer.closable(item);
        }
        // Explicit requests to close every item on the primary surface are also used
        // for shutdown. The interactive preflight deliberately rejects that surface.
        let primary = scope == CloseScope::Surface(self.dockspace.primary_surface());
        let policy = self.dockspace.policy();
        if policy.locked || (!primary && self.dockspace.can_close_scope(scope).is_err()) {
            return false;
        }
        self.dockspace
            .visit_scope_items(scope, |item| {
                if (!primary || policy.effective_close(item) != dockspace::ClosePolicy::Disabled)
                    && viewer.closable(item)
                {
                    ControlFlow::Continue(())
                } else {
                    ControlFlow::Break(())
                }
            })
            .is_ok_and(|flow| flow.is_continue())
    }

    /// Handles a close request from the primary viewport, including pane close confirmations.
    ///
    /// Call this from the primary viewport on every update. With `eframe`, use `App::logic` so
    /// that close requests are also handled while the window is hidden. Use [`Self::resolve_close`]
    /// for deferred decisions. A veto keeps every surface open and a fresh close request can retry.
    /// Returns `true` when the current request is accepted. After asynchronous approval the
    /// workspace sends a new primary `Close` command to resume shutdown.
    pub fn handle_primary_viewport_close_request(
        &mut self,
        ctx: &Context,
        viewer: &mut impl PaneViewer,
    ) -> bool {
        self.reconcile_core_identity();
        let requested = ctx.input(|input| input.viewport().close_requested());
        if self.primary_close.is_some() {
            self.prune_primary_close(viewer);
        } else if requested && self.begin_primary_close(ctx, viewer) {
            return true;
        }
        if requested {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.request_repaint();
        }
        false
    }

    fn primary_close_surfaces(&self) -> Vec<SurfaceId> {
        let mut surfaces = vec![self.dockspace.primary_surface()];
        if self.pop_out_close_behavior == PopOutCloseBehavior::CloseWithMain {
            surfaces.extend(self.pop_out_surfaces());
        }
        surfaces
    }

    fn begin_primary_close(&mut self, ctx: &Context, viewer: &mut impl PaneViewer) -> bool {
        let surfaces = self.primary_close_surfaces();
        if !surfaces
            .iter()
            .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), viewer))
        {
            return false;
        }
        let viewports = self.close_with_main_viewports();
        let (mut batch, new_plans) = match self.dockspace.begin_surface_close_batch(surfaces) {
            Ok(SurfaceCloseStart::Immediate { .. }) => {
                self.finish_primary_close(ctx, viewports);
                return true;
            }
            Ok(SurfaceCloseStart::Pending { batch, new_plans }) => (batch, new_plans),
            Err(_) => return false,
        };
        for approval in new_plans.iter().flat_map(|plan| &plan.pending_items) {
            match viewer.on_close_request(approval.item, approval.token) {
                Some(CloseDecision::Approve) => {
                    batch.approve_token(approval.token);
                }
                Some(CloseDecision::Veto) => {
                    batch.cancel(&mut self.dockspace);
                    self.drain_core_outputs();
                    return false;
                }
                None => {}
            }
        }
        if batch.remaining() == 0 {
            if self.complete_primary_close(&batch, ctx, viewer).is_ok() {
                return true;
            }
            batch.cancel(&mut self.dockspace);
        } else {
            self.primary_close = Some(PrimaryClose {
                ctx: ctx.clone(),
                viewport: ctx.viewport_id(),
                batch,
            });
        }
        self.drain_core_outputs();
        false
    }

    fn prune_primary_close(&mut self, viewer: &impl PaneViewer) {
        let Some(close) = self.primary_close.as_ref() else {
            return;
        };
        let expected = self.primary_close_surfaces();
        if close.batch.is_current(&self.dockspace, &expected)
            && expected
                .iter()
                .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), viewer))
        {
            return;
        }
        close.batch.cancel(&mut self.dockspace);
        self.primary_close = None;
        self.drain_core_outputs();
    }

    fn resolve_primary_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        viewer: &impl PaneViewer,
    ) -> Option<CloseResolution> {
        let mut close = self
            .primary_close
            .take_if(|close| close.batch.owns_token(token))?;
        if close.batch.is_approved(token) {
            self.primary_close = Some(close);
            return Some(CloseResolution::Stale);
        }
        let expected = self.primary_close_surfaces();
        let can_close_all = expected
            .iter()
            .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), viewer));
        let viewports = self.close_with_main_viewports();
        let res = close.batch.resolve(
            &mut self.dockspace,
            &expected,
            token,
            decision,
            can_close_all,
        )?;
        match res {
            CloseResolution::Waiting { .. } => {
                self.primary_close = Some(close);
            }
            CloseResolution::Completed { .. } => {
                self.finish_primary_close(
                    &close.ctx,
                    viewports.into_iter().chain([close.viewport]),
                );
            }
            CloseResolution::Cancelled { .. } | CloseResolution::Stale => self.drain_core_outputs(),
        }
        Some(res)
    }

    fn complete_primary_close(
        &mut self,
        batch: &SurfaceCloseBatch,
        ctx: &Context,
        viewer: &impl PaneViewer,
    ) -> Result<(), DockError> {
        let expected = self.primary_close_surfaces();
        if !expected
            .iter()
            .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), viewer))
        {
            return Err(DockError::PolicyRejected(
                "primary close is no longer valid",
            ));
        }
        let viewports = self.close_with_main_viewports();
        batch.commit(&mut self.dockspace, &expected)?;
        self.finish_primary_close(ctx, viewports);
        Ok(())
    }

    fn close_with_main_viewports(&self) -> Vec<ViewportId> {
        if self.pop_out_close_behavior == PopOutCloseBehavior::CloseWithMain {
            self.pop_out_viewports()
        } else {
            Vec::new()
        }
    }

    fn finish_primary_close(
        &mut self,
        ctx: &Context,
        viewports: impl IntoIterator<Item = ViewportId>,
    ) {
        self.cancel_active_gestures();
        self.drain_core_outputs();
        for viewport in viewports {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Close);
            ctx.request_repaint_of(viewport);
        }
    }

    /// Cascades close commands for an already accepted shutdown.
    ///
    /// Use [`Self::handle_primary_viewport_close_request`] to consult pane close policies.
    /// Standard `eframe` stops all viewports when its root exits, even without this hook.
    pub fn on_primary_viewport_closing(&mut self, ctx: &Context) {
        self.reconcile_core_identity();
        if self.pop_out_close_behavior == PopOutCloseBehavior::CloseWithMain {
            self.close_all_pop_out_viewports(ctx);
        }
    }

    /// Sends `ViewportCommand::Close` to every open pop-out and provisional OS viewport.
    pub fn close_all_pop_out_viewports(&mut self, ctx: &Context) {
        self.reconcile_core_identity();
        let viewports = self.pop_out_viewports();
        let _ = self.cancel_active_gestures();
        for viewport in viewports {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Close);
            ctx.request_repaint_of(viewport);
        }
    }

    fn pop_out_viewports(&self) -> Vec<ViewportId> {
        self.pop_out_surfaces()
            .chain(self.provisional.iter().map(|prov| prov.surface))
            .map(|surface| self.viewport_id(surface))
            .collect()
    }

    pub(super) fn handle_pop_out_close_request(
        &mut self,
        surface: SurfaceId,
        ctx: &Context,
        viewer: &mut impl PaneViewer,
    ) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        match self.request_close(CloseScope::Surface(surface), viewer) {
            Ok(CloseOutcome::Closed { .. }) => {}
            Ok(CloseOutcome::Pending(_) | CloseOutcome::Vetoed) | Err(_) => {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
        }
    }
}
