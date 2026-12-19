use dockspace::{
    CloseDecision, ClosePlan, CloseRequestId, CloseResolution, CloseScope, CloseToken,
    SurfaceCloseBatch, SurfaceCloseStart,
};
use gpui::{AnyWindowHandle, App, Context, Entity, Window};

use super::{DockWorkspace, SurfaceInstance};

pub(super) struct PrimaryClose {
    instance: SurfaceInstance,
    window: AnyWindowHandle,
    batch: SurfaceCloseBatch,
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
        if self.cancel_stale_primary_close() {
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

        let surfaces = self.dockspace.surfaces();
        if !surfaces
            .iter()
            .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), cx))
        {
            return false;
        }
        match self.dockspace.begin_surface_close_batch(surfaces) {
            Ok(SurfaceCloseStart::Immediate { .. }) => {
                self.cancel_gestures();
                self.sync_and_notify(cx);
                true
            }
            Ok(SurfaceCloseStart::Pending { batch, new_plans }) => {
                self.primary_close = Some(PrimaryClose {
                    instance,
                    window: window.window_handle(),
                    batch,
                });
                self.sync_and_notify(cx);
                for plan in new_plans {
                    self.dispatch_close_plan(plan, window, cx);
                }
                false
            }
            Err(_) => false,
        }
    }

    /// Returns confirmations that still need a decision, including during primary-window close.
    pub fn pending_close_plans(&self) -> Vec<ClosePlan> {
        if let Some(close) = &self.primary_close {
            close.batch.pending_plans(&self.dockspace)
        } else {
            self.dockspace.pending_close_plans()
        }
    }

    pub(super) fn dispatch_close_plan(
        &self,
        plan: ClosePlan,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.host_session;
        let origin = self
            .windows
            .instance_for_window(window.window_handle().window_id());
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            let ws = workspace.read(cx);
            if ws.host_session != session || !ws.core_is_current() {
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
            let binding = origin
                .filter(|&instance| ws.live_surface_instance(instance))
                .or_else(|| {
                    let location = ws.dockspace.item_location(first.item)?;
                    ws.current_surface_instance(location.surface)
                });
            if ws.can_close_scope(plan.scope, cx)
                && let Some(instance) = binding
                && let Some(handle) = ws.surface_window_handle(instance.surface)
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
                        && ws.host_session == instance.host_session
                        && ws.is_close_token_pending(approval.token)
                    {
                        ws.resolve_close(approval.token, CloseDecision::Veto, cx);
                    }
                });
                return;
            }
            match decision {
                Some(CloseDecision::Approve) => approved.push(approval.token),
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
                ws.resolve_close_approvals(plan.request_id, plan.scope, approved, cx);
            });
        }
        Self::notify_close_plan(workspace, plan.request_id, window, cx);
    }

    fn is_close_token_pending(&self, token: CloseToken) -> bool {
        self.dockspace.is_close_token_valid(token)
            && !self
                .primary_close
                .as_ref()
                .is_some_and(|close| close.batch.is_approved(token))
    }

    fn resolve_close_approvals(
        &mut self,
        request_id: CloseRequestId,
        scope: CloseScope,
        tokens: Vec<CloseToken>,
        cx: &mut Context<Self>,
    ) {
        let pending: Vec<_> = tokens
            .into_iter()
            .filter(|&token| self.is_close_token_pending(token))
            .collect();
        if pending.is_empty() {
            return;
        }
        if self
            .primary_close
            .as_ref()
            .is_some_and(|close| close.batch.owns_token(pending[0]))
        {
            let expected = self.dockspace.surfaces();
            let valid = self
                .primary_close
                .as_ref()
                .is_some_and(|close| close.batch.is_current(&self.dockspace, &expected))
                && expected
                    .iter()
                    .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), cx));
            if !valid {
                self.cancel_primary_close();
                self.sync_and_notify(cx);
                return;
            }
            let Some(close) = self.primary_close.as_mut() else {
                return;
            };
            for token in pending {
                close.batch.approve_token(token);
            }
            if close.batch.remaining() != 0 {
                cx.notify();
                return;
            }
            let (instance, handle) = (close.instance, close.window);
            if close.batch.commit(&mut self.dockspace, &expected).is_ok() {
                self.finish_primary_close(instance, handle, cx);
            } else {
                self.cancel_primary_close();
                self.sync_and_notify(cx);
            }
            return;
        }
        if self.can_close_scope(scope, cx) {
            self.dockspace.resolve_close_batch(
                pending
                    .into_iter()
                    .map(|token| (token, CloseDecision::Approve)),
            );
        } else {
            self.dockspace
                .resolve_close_plan(request_id, CloseDecision::Veto);
        }
        self.sync_and_notify(cx);
    }

    fn finish_primary_close(
        &mut self,
        instance: SurfaceInstance,
        handle: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        self.primary_close = None;
        self.cancel_gestures();
        self.sync_and_notify(cx);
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
                        ws.current_surface_instance(instance.surface) == Some(instance)
                            && ws
                                .window_record(instance.surface)
                                .map(|record| record.handle)
                                == Some(handle)
                            && ws.dockspace.surfaces() == [instance.surface]
                            && ws.dockspace.all_items().is_empty()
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
        self.primary_close.as_ref().is_some_and(|close| {
            !close
                .batch
                .is_current(&self.dockspace, &self.dockspace.surfaces())
        }) && self.cancel_primary_close()
    }

    pub(super) fn cancel_primary_close(&mut self) -> bool {
        let Some(close) = self.primary_close.take() else {
            return false;
        };
        close.batch.cancel(&mut self.dockspace);
        true
    }

    pub(super) fn resolve_primary_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        cx: &mut Context<Self>,
    ) -> Option<CloseResolution> {
        let close = self.primary_close.as_ref()?;
        if !close.batch.owns_token(token) {
            return None;
        }
        if close.batch.is_approved(token) {
            return Some(CloseResolution::Stale);
        }

        let expected = self.dockspace.surfaces();
        let can_close_all = expected
            .iter()
            .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), cx));
        let close = self.primary_close.as_mut()?;
        let res = close.batch.resolve(
            &mut self.dockspace,
            &expected,
            token,
            decision,
            can_close_all,
        )?;
        match res {
            CloseResolution::Waiting { .. } => cx.notify(),
            CloseResolution::Completed { .. } => {
                let (instance, handle) = (close.instance, close.window);
                self.finish_primary_close(instance, handle, cx);
            }
            CloseResolution::Cancelled { .. } | CloseResolution::Stale => {
                self.primary_close = None;
                self.sync_and_notify(cx);
            }
        }
        Some(res)
    }
}
