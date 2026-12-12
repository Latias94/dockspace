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
                        if let Some(workspace) = weak.upgrade() {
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
                    Self::dispatch_close_plan(plan, window, cx);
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

    pub(super) fn dispatch_close_plan(plan: ClosePlan, window: &Window, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            for approval in plan.pending_items {
                let ws = workspace.read(cx);
                if !ws.dockspace.is_close_token_valid(approval.token)
                    || ws
                        .primary_close
                        .as_ref()
                        .is_some_and(|close| close.batch.is_approved(approval.token))
                {
                    continue;
                }
                let decision = if ws.can_close_scope(plan.scope, cx) {
                    ws.panel(approval.item)
                        .and_then(|panel| panel.on_close_request(approval.token, window, cx))
                } else {
                    Some(CloseDecision::Veto)
                };
                if let Some(decision) = decision {
                    workspace.update(cx, |ws, cx| ws.resolve_close(approval.token, decision, cx));
                }
            }
            Self::notify_close_plan(&workspace, plan.request_id, window, cx);
        });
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
                self.primary_close = None;
                self.cancel_gestures();
                self.sync_and_notify(cx);
                // Panel hooks may approve synchronously while the platform close callback is still
                // on the stack. Resume on the next foreground turn, outside both window borrows.
                let weak = cx.weak_entity();
                cx.spawn(async move |_, cx| {
                    cx.update(move |cx| {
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
            CloseResolution::Cancelled { .. } | CloseResolution::Stale => {
                self.primary_close = None;
                self.sync_and_notify(cx);
            }
        }
        Some(res)
    }
}
