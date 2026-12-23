//! Pane close permissions, approvals, and primary viewport close cascades.

use super::EguiDockWorkspace;
use crate::multiview::PopOutCloseBehavior;
use crate::pane::PaneViewer;
use dockspace::{
    CloseDecision, CloseOutcome, ClosePlan, CloseResolution, CloseScope, CloseToken, DockError,
    PendingOrigin, SurfaceId,
};
use dockspace_host::close::{
    CloseAuthority, CloseConflictPolicy, CloseContext, CloseCoordinator,
    ExplicitMainRootClosePolicy, PopOutCloseBehavior as Behavior, PrimaryCommand,
};
use egui::{Context, ViewportCommand, ViewportId};

pub(super) fn coordinator(behavior: PopOutCloseBehavior) -> CloseCoordinator {
    CloseCoordinator::new(
        match behavior {
            PopOutCloseBehavior::CloseWithMain => Behavior::CloseWithMain,
            PopOutCloseBehavior::KeepIndependent => Behavior::KeepIndependent,
        },
        CloseConflictPolicy::AllowDisjoint,
        ExplicitMainRootClosePolicy::Forbid,
    )
}

pub(super) struct PrimaryClose {
    ctx: Context,
    viewport: ViewportId,
}

impl EguiDockWorkspace {
    /// Returns pending deferred close approval plans awaiting user confirmation.
    #[must_use]
    pub fn pending_close_plans(&self) -> Vec<ClosePlan> {
        if self.core_is_current() {
            self.closes.pending_plans(&self.dockspace)
        } else {
            self.dockspace.pending_close_plans()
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
        self.request_close_with_authority(scope, viewer, CloseAuthority::Explicit)
    }

    pub(super) fn request_interactive_close(
        &mut self,
        scope: CloseScope,
        viewer: &mut impl PaneViewer,
    ) -> Result<CloseOutcome, DockError> {
        self.request_close_with_authority(scope, viewer, CloseAuthority::Interactive)
    }

    fn request_close_with_authority(
        &mut self,
        scope: CloseScope,
        viewer: &mut impl PaneViewer,
        authority: CloseAuthority,
    ) -> Result<CloseOutcome, DockError> {
        self.reconcile_core_identity();
        self.prune_primary_close(viewer);
        let allowed = self.can_close_scope(scope, viewer);
        let result = self
            .closes
            .request(&mut self.dockspace, scope, authority, allowed)?;
        let outcome = result.outcome;
        if let CloseOutcome::Pending(plan) = &outcome
            && result.pending_origin == Some(PendingOrigin::Created)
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
                .closes
                .pending(&self.dockspace, scope)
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
        if self.closes.prune(&mut self.dockspace, true) {
            self.primary_close = None;
        }
        let scope = self.dockspace.scope_for_token(token);
        let primary = self.primary_close.is_some()
            && matches!(scope, Some(CloseScope::Surface(id)) if self.closes.primary_surfaces(&self.dockspace).contains(&id));
        let context = if primary {
            self.shutdown_context(viewer, false)
        } else {
            CloseContext {
                allowed: scope.is_some_and(|s| self.can_close_scope(s, viewer)),
                children: Vec::new(),
                synchronous: false,
            }
        };
        let reply = self
            .closes
            .resolve(&mut self.dockspace, token, decision, context);
        match reply.command {
            PrimaryCommand::Resume(children) => {
                if let Some(close) = self.primary_close.take() {
                    self.finish_primary_close(
                        &close.ctx,
                        children.into_iter().chain([close.viewport]),
                    );
                }
            }
            PrimaryCommand::CancelAndWake(_) => {
                if let Some(close) = &self.primary_close {
                    close.ctx.request_repaint_of(close.viewport);
                }
            }
            _ if primary && matches!(reply.resolution, CloseResolution::Cancelled { .. }) => {
                self.primary_close = None;
            }
            _ => {}
        }
        self.drain_core_outputs();
        reply.resolution
    }

    pub(super) fn can_close_scope(&self, scope: CloseScope, viewer: &impl PaneViewer) -> bool {
        if let CloseScope::Item(item) = scope {
            return self.dockspace.can_close_item(item).is_ok() && viewer.closable(item);
        }
        // Explicit requests to close every item on the primary surface are also used
        // for shutdown. The interactive preflight deliberately rejects that surface.
        let eligible = if scope == CloseScope::Surface(self.dockspace.primary_surface()) {
            self.dockspace.can_close_for_shutdown(scope)
        } else {
            self.dockspace.can_close_scope(scope)
        };
        eligible.is_ok()
            && self
                .dockspace
                .all_in_scope(scope, |item| viewer.closable(item))
                .unwrap_or(false)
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

    fn shutdown_allowed(&self, viewer: &impl PaneViewer) -> bool {
        self.closes
            .primary_surfaces(&self.dockspace)
            .into_iter()
            .all(|id| self.can_close_scope(CloseScope::Surface(id), viewer))
    }

    fn shutdown_context(
        &self,
        viewer: &impl PaneViewer,
        synchronous: bool,
    ) -> CloseContext<ViewportId> {
        // Commit can remove both live children and the provisional viewport.
        CloseContext {
            allowed: self.shutdown_allowed(viewer),
            children: self.close_with_main_viewports(),
            synchronous,
        }
    }

    fn begin_primary_close(&mut self, ctx: &Context, viewer: &mut impl PaneViewer) -> bool {
        let context = self.shutdown_context(viewer, true);
        if !context.allowed
            && self.closes.shutdown() != dockspace_host::session::ShutdownMode::Accepted
        {
            return false;
        }
        let plans = match self.closes.primary(&mut self.dockspace, context) {
            Ok(PrimaryCommand::Accept(children)) => {
                self.finish_primary_close(ctx, children);
                return true;
            }
            Ok(PrimaryCommand::CancelAndWake(plans)) => plans,
            _ => return false,
        };
        self.primary_close = Some(PrimaryClose {
            ctx: ctx.clone(),
            viewport: ctx.viewport_id(),
        });
        let mut approvals = Vec::new();
        for approval in plans.iter().flat_map(|p| &p.pending_items) {
            match viewer.on_close_request(approval.item, approval.token) {
                Some(CloseDecision::Veto) => {
                    self.closes.cancel_primary(&mut self.dockspace);
                    self.primary_close = None;
                    self.drain_core_outputs();
                    return false;
                }
                Some(CloseDecision::Approve) => approvals.push(approval.token),
                None => {}
            }
        }
        // Check live permissions once after all callbacks, with no further host calls before commit.
        let mut approvals = approvals.into_iter().peekable();
        let allowed = approvals.peek().is_none() || self.shutdown_allowed(viewer);
        while let Some(token) = approvals.next() {
            let children = if approvals.peek().is_none() {
                self.close_with_main_viewports()
            } else {
                Vec::new()
            };
            let context = CloseContext {
                allowed,
                children,
                synchronous: true,
            };
            let reply =
                self.closes
                    .resolve(&mut self.dockspace, token, CloseDecision::Approve, context);
            match reply.command {
                PrimaryCommand::Accept(children) => {
                    self.primary_close = None;
                    self.finish_primary_close(ctx, children);
                    return true;
                }
                PrimaryCommand::CancelAndWake(_) => {}
                _ => {
                    self.primary_close = None;
                    break;
                }
            }
        }
        self.drain_core_outputs();
        false
    }

    fn prune_primary_close(&mut self, viewer: &impl PaneViewer) {
        if self.primary_close.is_some() {
            let allowed = self.shutdown_allowed(viewer);
            if self.closes.prune(&mut self.dockspace, allowed) {
                self.primary_close = None;
                self.drain_core_outputs();
            }
        }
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
        self.closes.accept_shutdown(&mut self.dockspace);
        self.primary_close = None;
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

    pub(super) fn handle_pop_out_close_request(
        &mut self,
        surface: SurfaceId,
        ctx: &Context,
        viewer: &mut impl PaneViewer,
    ) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        match self.request_interactive_close(CloseScope::Surface(surface), viewer) {
            Ok(CloseOutcome::Closed { .. }) => {}
            Ok(CloseOutcome::Pending(_) | CloseOutcome::Vetoed) | Err(_) => {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                ctx.request_repaint();
            }
        }
    }
}
