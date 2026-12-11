//! Pane close permissions, approvals, and primary viewport close cascades.

use super::EguiDockWorkspace;
use super::surface::surface_roots;
use crate::multiview::PopOutCloseBehavior;
use crate::pane::PaneViewer;
use dockspace::{
    CloseDecision, CloseOutcome, ClosePlan, ClosePolicy, CloseResolution, CloseScope, CloseToken,
    DockError, ItemId, SurfaceId, TabKey,
};
use egui::{Context, ViewportCommand, ViewportId};
use std::collections::BTreeSet;

pub(super) struct PrimaryClose {
    ctx: Context,
    viewport: ViewportId,
    surfaces: Vec<SurfaceId>,
    plans: Vec<ClosePlan>,
    approved: BTreeSet<CloseToken>,
}

impl PrimaryClose {
    fn remaining(&self) -> usize {
        self.plans
            .iter()
            .flat_map(|plan| &plan.pending_items)
            .filter(|item| !self.approved.contains(&item.token))
            .count()
    }
}

impl EguiDockWorkspace {
    /// Returns pending deferred close approval plans awaiting user confirmation.
    #[must_use]
    pub fn pending_close_plans(&self) -> Vec<ClosePlan> {
        let mut plans = self.dockspace.pending_close_plans();
        if let Some(close) = &self.primary_close {
            for plan in &mut plans {
                plan.pending_items
                    .retain(|item| !close.approved.contains(&item.token));
            }
            plans.retain(|plan| !plan.pending_items.is_empty());
        }
        plans
    }

    /// Requests a close using both core policy and the viewer's live close permissions.
    /// Returns `Vetoed` for scopes already participating in a pending primary close cascade.
    pub fn request_close(
        &mut self,
        scope: CloseScope,
        viewer: &mut impl PaneViewer,
    ) -> Result<CloseOutcome, DockError> {
        if self
            .primary_close
            .as_ref()
            .is_some_and(|close| self.scope_in_surfaces(scope, &close.surfaces))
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
            for approval in &plan.pending_items {
                if let Some(decision) = viewer.on_close_request(approval.item, approval.token) {
                    match self.resolve_close(approval.token, decision, viewer) {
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
            }
            self.drain_core_outputs();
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
        let policy = self.dockspace.policy();
        if policy.locked {
            return false;
        }
        let items = self.scope_items(scope);
        items.into_iter().all(|item| {
            policy.effective_close(item) != ClosePolicy::Disabled && viewer.closable(item)
        })
    }

    fn scope_items(&self, scope: CloseScope) -> Vec<ItemId> {
        match scope {
            CloseScope::Item(item) => self
                .dockspace
                .item_location(item)
                .map_or_else(Vec::new, |_| vec![item]),
            CloseScope::Node(node) => self.dockspace.items_in_node(node),
            CloseScope::Root(root) => self.dockspace.items_in_root(root),
            CloseScope::Surface(surface) => self
                .dockspace
                .to_layout()
                .surfaces
                .iter()
                .find(|candidate| candidate.id == surface)
                .into_iter()
                .flat_map(surface_roots)
                .flat_map(|root| self.dockspace.items_in_root(root))
                .collect(),
        }
    }

    fn scope_in_surfaces(&self, scope: CloseScope, surfaces: &[SurfaceId]) -> bool {
        if let CloseScope::Surface(surface) = scope {
            return surfaces.contains(&surface);
        }
        self.scope_items(scope).into_iter().any(|item| {
            self.dockspace
                .item_location(item)
                .is_some_and(|location| surfaces.contains(&location.surface))
        })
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
        let requested = ctx.input(|input| input.viewport().close_requested());
        if let Some(close) = self.primary_close.take() {
            if self.primary_close_is_valid(&close, viewer) {
                self.primary_close = Some(close);
            } else {
                self.cancel_primary_close(&close);
            }
        } else if requested && let Some(close) = self.begin_primary_close(ctx, viewer) {
            if close.remaining() != 0 {
                self.primary_close = Some(close);
            } else if self.complete_primary_close(&close, viewer).is_ok() {
                return true;
            } else {
                self.cancel_primary_close(&close);
            }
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

    fn begin_primary_close(
        &mut self,
        ctx: &Context,
        viewer: &mut impl PaneViewer,
    ) -> Option<PrimaryClose> {
        let surfaces = self.primary_close_surfaces();
        let mut needs_confirmation = Vec::new();
        let existing = self.dockspace.pending_close_plans();
        for &surface in &surfaces {
            let scope = CloseScope::Surface(surface);
            if !self.can_close_scope(scope, viewer) {
                return None;
            }
            let plan = existing.iter().find(|plan| plan.scope == scope);
            if plan.is_some()
                || self.scope_items(scope).into_iter().any(|item| {
                    self.dockspace.policy().effective_close(item) == ClosePolicy::Confirm
                })
            {
                needs_confirmation.push((scope, plan.cloned()));
            }
        }
        // A root shutdown takes ownership of all affected panes. Existing whole-surface
        // plans can join it directly. Replace overlapping tab/group plans so a pane cannot
        // be closed independently by an older confirmation while the cascade is pending.
        let superseded = existing
            .iter()
            .filter(|plan| {
                !matches!(plan.scope, CloseScope::Surface(_))
                    && self.scope_in_surfaces(plan.scope, &surfaces)
            })
            .filter_map(|plan| plan.pending_items.first().map(|item| item.token))
            .collect::<Vec<_>>();

        let (plans, new_approvals) = self
            .dockspace
            .try_transaction(|dockspace| {
                for token in superseded {
                    dockspace.resolve_close(token, CloseDecision::Veto);
                }
                let mut plans = Vec::new();
                let mut new_approvals = Vec::new();
                for (scope, existing) in needs_confirmation {
                    if let Some(plan) = existing {
                        plans.push(plan);
                    } else if let Ok(CloseOutcome::Pending(plan)) = dockspace.request_close(scope) {
                        new_approvals.extend(plan.pending_items.iter().copied());
                        plans.push(plan);
                    } else {
                        return Err(DockError::InvalidLayout("expected a pending close plan"));
                    }
                }
                Ok((plans, new_approvals))
            })
            .ok()?;
        let mut close = PrimaryClose {
            ctx: ctx.clone(),
            viewport: ctx.viewport_id(),
            surfaces,
            plans,
            approved: BTreeSet::new(),
        };
        for approval in new_approvals {
            match viewer.on_close_request(approval.item, approval.token) {
                Some(CloseDecision::Approve) => {
                    close.approved.insert(approval.token);
                }
                Some(CloseDecision::Veto) => {
                    self.cancel_primary_close(&close);
                    return None;
                }
                None => {}
            }
        }
        self.drain_core_outputs();
        Some(close)
    }

    fn primary_close_is_valid(&self, close: &PrimaryClose, viewer: &impl PaneViewer) -> bool {
        close.surfaces == self.primary_close_surfaces()
            && close
                .surfaces
                .iter()
                .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), viewer))
            && {
                let live = self.dockspace.pending_close_plans();
                close.plans.iter().all(|plan| live.contains(plan))
            }
    }

    fn resolve_primary_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        viewer: &impl PaneViewer,
    ) -> Option<CloseResolution> {
        let plan = self
            .primary_close
            .as_ref()?
            .plans
            .iter()
            .find(|plan| plan.pending_items.iter().any(|item| item.token == token))?;
        let (request_id, scope) = (plan.request_id, plan.scope);
        let mut close = self.primary_close.take()?;
        if close.approved.contains(&token) {
            self.primary_close = Some(close);
            return Some(CloseResolution::Stale);
        }
        if decision == CloseDecision::Approve && self.primary_close_is_valid(&close, viewer) {
            close.approved.insert(token);
            let remaining = close.remaining();
            if remaining != 0 {
                self.primary_close = Some(close);
                return Some(CloseResolution::Waiting {
                    request_id,
                    remaining,
                });
            }
            if let Ok(closed_items) = self.complete_primary_close(&close, viewer) {
                close
                    .ctx
                    .send_viewport_cmd_to(close.viewport, ViewportCommand::Close);
                // egui-winit delivers the close event on the next pass.
                close.ctx.request_repaint_of(close.viewport);
                let closed_surface = match scope {
                    CloseScope::Surface(surface)
                        if self.dockspace.surface_kind(surface).is_none() =>
                    {
                        Some(surface)
                    }
                    _ => None,
                };
                return Some(CloseResolution::Completed {
                    request_id,
                    closed_items,
                    closed_surface,
                });
            }
        }
        let result = self.dockspace.resolve_close(token, CloseDecision::Veto);
        self.cancel_primary_close(&close);
        Some(result)
    }

    fn complete_primary_close(
        &mut self,
        close: &PrimaryClose,
        viewer: &impl PaneViewer,
    ) -> Result<Vec<ItemId>, DockError> {
        let invalidated = || DockError::PolicyRejected("primary close is no longer valid");
        if !self.primary_close_is_valid(close, viewer) {
            return Err(invalidated());
        }
        let viewports = if self.pop_out_close_behavior == PopOutCloseBehavior::CloseWithMain {
            self.pop_out_viewports()
        } else {
            Vec::new()
        };
        // Core close plans commit per surface. Hold their approvals until they can all commit
        // together, including surfaces that would otherwise close synchronously.
        let closed = self.dockspace.try_transaction(|dockspace| {
            let mut closed = Vec::new();
            for &surface in &close.surfaces {
                let scope = CloseScope::Surface(surface);
                if let Some(plan) = close.plans.iter().find(|plan| plan.scope == scope) {
                    let (last, earlier) =
                        plan.pending_items.split_last().ok_or_else(invalidated)?;
                    for item in earlier {
                        if !matches!(
                            dockspace.resolve_close(item.token, CloseDecision::Approve),
                            CloseResolution::Waiting { .. }
                        ) {
                            return Err(invalidated());
                        }
                    }
                    let CloseResolution::Completed { closed_items, .. } =
                        dockspace.resolve_close(last.token, CloseDecision::Approve)
                    else {
                        return Err(invalidated());
                    };
                    closed.extend(closed_items);
                } else if let Ok(CloseOutcome::Closed { items }) = dockspace.request_close(scope) {
                    closed.extend(items);
                } else {
                    return Err(invalidated());
                }
            }
            Ok(closed)
        })?;
        self.cancel_active_gestures();
        self.drain_core_outputs();
        for viewport in viewports {
            close
                .ctx
                .send_viewport_cmd_to(viewport, ViewportCommand::Close);
            close.ctx.request_repaint_of(viewport);
        }
        Ok(closed)
    }

    fn cancel_primary_close(&mut self, close: &PrimaryClose) {
        for plan in &close.plans {
            for item in &plan.pending_items {
                if self
                    .dockspace
                    .resolve_close(item.token, CloseDecision::Veto)
                    != CloseResolution::Stale
                {
                    break;
                }
            }
        }
        self.drain_core_outputs();
    }

    /// Cascades close commands for an already accepted shutdown.
    ///
    /// Use [`Self::handle_primary_viewport_close_request`] to consult pane close policies.
    /// Standard `eframe` stops all viewports when its root exits, even without this hook.
    pub fn on_primary_viewport_closing(&mut self, ctx: &Context) {
        if self.pop_out_close_behavior == PopOutCloseBehavior::CloseWithMain {
            self.close_all_pop_out_viewports(ctx);
        }
    }

    /// Sends `ViewportCommand::Close` to every open pop-out and provisional OS viewport.
    pub fn close_all_pop_out_viewports(&mut self, ctx: &Context) {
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

pub(super) fn tab_close_scope(key: TabKey) -> CloseScope {
    match key {
        TabKey::Item(item) => CloseScope::Item(item),
        TabKey::Layout(node) => CloseScope::Node(node),
    }
}
