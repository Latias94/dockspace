use dockspace::{
    CloseDecision, ClosePlan, CloseRequestId, CloseResolution, CloseScope, CloseToken,
};
use gpui::{AnyWindowHandle, App, Context, Entity, Window};

use super::{DockWorkspace, SurfaceInstance};
use dockspace_host::close::{CloseContext, PrimaryCommand};

pub(super) struct PrimaryClose {
    instance: SurfaceInstance,
    window: AnyWindowHandle,
}

impl DockWorkspace {
    /// Gates primary-window shutdown across the primary surface and its durable pop-outs.
    ///
    /// Install this in the host window's `on_window_should_close` callback. A veto or an
    /// outstanding confirmation keeps every surface open. Resolve approvals through
    /// [`Self::resolve_close`]. After the final approval this gate resumes closing the
    /// primary window automatically. A same-surface prompt is reused when already pending.
    /// Repeated requests notify the close-plan handler about the remaining confirmations.
    pub fn request_primary_window_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.ensure_bound_core(cx);
        let Some(instance) = self.host_surface_instance(self.dockspace.primary_surface()) else {
            return false;
        };
        if self.register_from_window(instance, window).is_none() {
            return false;
        }
        let allowed = self.primary_allowed(cx);
        if self.close.prune(&mut self.dockspace, allowed) {
            self.primary_close = None;
            self.sync_and_notify(cx);
        }
        if self.primary_close.is_some() {
            if self.close_plan_handler.is_some() {
                for plan in self.pending_close_plans() {
                    let weak = cx.weak_entity();
                    let request_id = plan.request_id;
                    window.defer(cx, move |window, cx| {
                        if let Some(workspace) = weak.upgrade()
                            && workspace.read(cx).matches_window(instance, window)
                        {
                            Self::notify_close_plan(&workspace, request_id, window, cx);
                        }
                    });
                }
            }
            cx.notify();
            return false;
        }

        let context = CloseContext::<()> {
            allowed,
            children: Vec::new(),
            synchronous: true,
        };
        match self.close.primary(&mut self.dockspace, context) {
            Ok(PrimaryCommand::Accept(_)) => {
                self.cancel_gestures();
                self.sync_and_notify(cx);
                true
            }
            Ok(PrimaryCommand::CancelAndWake(plans)) if allowed => {
                self.primary_close = Some(PrimaryClose {
                    instance,
                    window: window.window_handle(),
                });
                self.sync_and_notify(cx);
                for plan in plans {
                    self.dispatch_close_plan(plan, window, cx);
                }
                false
            }
            _ => false,
        }
    }

    /// Returns confirmations that still need a decision, including during primary-window close.
    pub fn pending_close_plans(&self) -> Vec<ClosePlan> {
        self.close.pending_plans(&self.dockspace)
    }

    pub(super) fn dispatch_close_plan(
        &self,
        plan: ClosePlan,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.current_session();
        let origin = self.instance_for_window(window.window_handle().window_id());
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            let ws = workspace.read(cx);
            if ws.current_session() != session || !ws.core_is_current() {
                return;
            }
            let Some(first) = plan
                .pending_items
                .iter()
                .find(|approval| ws.is_close_token_pending(approval.token))
            else {
                return;
            };
            let token = first.token;
            let binding = ws
                .close
                .destination(
                    &ws.dockspace,
                    token,
                    origin
                        .filter(|&i| ws.live_surface_instance(i))
                        .map(SurfaceInstance::surface),
                )
                .and_then(|surface| ws.current_surface_instance(surface));
            if ws.can_close_scope(plan.scope, cx)
                && let Some(instance) = binding
                && let Some(handle) = ws.surface_window_handle(instance.surface())
                && handle
                    .update(cx, |_, window, cx| {
                        if !workspace.read(cx).matches_window(instance, window) {
                            return false;
                        }
                        Self::deliver_close_plan(&workspace, instance, plan, window, cx);
                        true
                    })
                    .unwrap_or(false)
            {
                return;
            }
            workspace.update(cx, |ws, cx| {
                ws.resolve_close(token, CloseDecision::Veto, cx);
            });
        });
    }

    fn deliver_close_plan(
        workspace: &Entity<Self>,
        instance: SurfaceInstance,
        plan: ClosePlan,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut approved = Vec::new();
        for approval in plan.pending_items {
            let panel = {
                let ws = workspace.read(cx);
                if !ws.is_close_token_pending(approval.token) {
                    continue;
                }
                ws.panel(approval.item)
            };
            let decision =
                panel.and_then(|panel| panel.on_close_request(approval.token, window, cx));
            if !workspace.read(cx).matches_window(instance, window) {
                workspace.update(cx, |ws, cx| {
                    if ws.core_is_current()
                        && ws.current_session() == instance.stamp.session
                        && ws.is_close_token_pending(approval.token)
                    {
                        ws.resolve_close(approval.token, CloseDecision::Veto, cx);
                    }
                });
                return;
            }
            match decision {
                Some(CloseDecision::Approve) => {
                    approved.push((approval.token, CloseDecision::Approve));
                }
                Some(CloseDecision::Veto) => {
                    workspace.update(cx, |ws, cx| {
                        ws.resolve_close(approval.token, CloseDecision::Veto, cx);
                    });
                    return;
                }
                None => {}
            }
        }
        if !approved.is_empty() {
            workspace.update(cx, |ws, cx| {
                ws.resolve_close_approvals(plan.scope, approved, cx);
            });
        }
        Self::notify_close_plan(workspace, plan.request_id, window, cx);
    }

    fn is_close_token_pending(&self, token: CloseToken) -> bool {
        self.close.awaiting(&self.dockspace, token)
    }

    fn primary_allowed(&self, cx: &App) -> bool {
        self.close
            .primary_surfaces(&self.dockspace)
            .into_iter()
            .all(|s| self.can_close_scope(CloseScope::Surface(s), cx))
    }

    pub(super) fn approval_allowed(&self, scope: CloseScope, cx: &App) -> bool {
        if self.primary_close.is_some() {
            self.primary_allowed(cx)
        } else {
            self.can_close_scope(scope, cx)
        }
    }

    fn resolve_close_approvals(
        &mut self,
        scope: CloseScope,
        mut approvals: Vec<(CloseToken, CloseDecision)>,
        cx: &mut Context<Self>,
    ) {
        let allowed = self.approval_allowed(scope, cx);
        if self.primary_close.is_some() {
            for (token, decision) in approvals {
                self.resolve_checked(token, decision, allowed, cx);
            }
        } else {
            // Earlier hooks can resolve tokens reentrantly before this plan is delivered.
            approvals.retain(|&(token, _)| self.is_close_token_pending(token));
            self.close
                .resolve_batch(&mut self.dockspace, &approvals, allowed);
        }
        self.sync_and_notify(cx);
    }

    pub(super) fn resolve_checked(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        allowed: bool,
        cx: &mut Context<Self>,
    ) -> CloseResolution {
        if !self.is_close_token_pending(token) {
            return CloseResolution::Stale;
        }
        let result = self.close.resolve(
            &mut self.dockspace,
            token,
            decision,
            CloseContext::<()> {
                allowed,
                children: Vec::new(),
                synchronous: false,
            },
        );
        match result.command {
            PrimaryCommand::Resume(_) => {
                if let Some(close) = self.primary_close.take() {
                    self.finish_primary_close(close.instance, close.window, cx);
                }
            }
            PrimaryCommand::None
                if matches!(
                    result.resolution,
                    CloseResolution::Cancelled { .. } | CloseResolution::Stale
                ) =>
            {
                self.primary_close = None;
            }
            _ => {}
        }
        result.resolution
    }

    fn finish_primary_close(
        &mut self,
        instance: SurfaceInstance,
        handle: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        self.cancel_gestures();
        // Panel hooks may approve synchronously while the platform close callback is still
        // on the stack. Resume on the next foreground turn, outside both window borrows.
        let weak = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            cx.update(move |cx| {
                if !weak
                    .upgrade()
                    .is_some_and(|ws| ws.read(cx).live_surface_instance(instance))
                {
                    return;
                }
                cx.defer(move |cx| {
                    if weak.upgrade().is_some_and(|workspace| {
                        let ws = workspace.read(cx);
                        ws.window_record(instance.surface()).is_some_and(|record| {
                            ws.current_surface_instance(instance.surface())
                                .is_some_and(|current| {
                                    instance.stamp.may_remove_primary(
                                        current.stamp,
                                        &handle,
                                        &record.handle,
                                        &ws.dockspace,
                                    )
                                })
                        })
                    }) {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                });
            });
        })
        .detach();
    }

    fn notify_close_plan(
        workspace: &Entity<Self>,
        request_id: CloseRequestId,
        window: &mut Window,
        cx: &mut App,
    ) {
        let ws = workspace.read(cx);
        if let Some(handler) = ws.close_plan_handler.clone()
            && let Some(plan) = ws
                .pending_close_plans()
                .into_iter()
                .find(|pending| pending.request_id == request_id)
        {
            handler(plan, window, cx);
        }
    }

    pub(super) fn cancel_stale_primary_close(&mut self) -> bool {
        if self.close.prune(&mut self.dockspace, true) {
            self.primary_close = None;
            return true;
        }
        false
    }
    pub(super) fn cancel_primary_close(&mut self) -> bool {
        self.close.cancel_primary(&mut self.dockspace);
        self.primary_close.take().is_some()
    }
}
