use dockspace::{
    CloseDecision, ClosePlan, CloseRequestId, CloseResolution, CloseScope, CloseToken,
    SurfaceCloseBatch, SurfaceCloseStart,
};
use gpui::{AnyWindowHandle, App, Context, Entity, Window};

use super::{DockWorkspace, Stamp};

pub(super) struct PrimaryClose {
    stamp: Stamp,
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
        let Some(stamp) = self.stamp_for(self.core.primary_surface()) else {
            return false;
        };
        if !self.register_window(stamp, window, cx) {
            return false;
        }
        if self.cancel_stale_primary_close() {
            self.flush_effects(cx);
        }
        if self.primary_close_pending() {
            if self.close_handler.is_some() {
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

        let surfaces = self.core.surfaces();
        if !surfaces
            .iter()
            .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), cx))
        {
            return false;
        }
        match self.core.begin_surface_close_batch(surfaces) {
            Ok(SurfaceCloseStart::Immediate { .. }) => {
                self.clear_interaction(cx);
                self.flush_effects(cx);
                true
            }
            Ok(SurfaceCloseStart::Pending { batch, new_plans }) => {
                self.windows.primary_close = Some(PrimaryClose {
                    stamp,
                    window: window.window_handle(),
                    batch,
                });
                self.flush_effects(cx);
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
        if let Some(close) = &self.windows.primary_close {
            close.batch.pending_plans(&self.core)
        } else {
            self.core.pending_close_plans()
        }
    }

    pub(crate) fn dispatch_close_plan(plan: ClosePlan, window: &Window, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            for approval in plan.pending_items {
                let ws = workspace.read(cx);
                if !ws.core.is_close_token_valid(approval.token)
                    || ws
                        .windows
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
        if let Some(handler) = ws.close_handler.clone()
            && let Some(plan) = ws
                .pending_close_plans()
                .into_iter()
                .find(|pending| pending.request_id == request_id)
        {
            handler(plan, window, cx);
        }
    }

    pub(crate) const fn primary_close_pending(&self) -> bool {
        self.windows.primary_close.is_some()
    }

    pub(crate) fn cancel_stale_primary_close(&mut self) -> bool {
        self.windows
            .primary_close
            .as_ref()
            .is_some_and(|close| !close.batch.is_current(&self.core, &self.core.surfaces()))
            && self.cancel_primary_close()
    }

    pub(super) fn cancel_primary_close(&mut self) -> bool {
        let Some(close) = self.windows.primary_close.take() else {
            return false;
        };
        close.batch.cancel(&mut self.core);
        true
    }

    pub(crate) fn resolve_primary_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        cx: &mut Context<Self>,
    ) -> Option<CloseResolution> {
        let close = self.windows.primary_close.as_ref()?;
        if !close.batch.owns_token(token) {
            return None;
        }
        if close.batch.is_approved(token) {
            return Some(CloseResolution::Stale);
        }
        let expected = self.core.surfaces();
        let can_close_all = expected
            .iter()
            .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), cx));
        let close = self.windows.primary_close.as_mut()?;
        let resolution =
            close
                .batch
                .resolve(&mut self.core, &expected, token, decision, can_close_all)?;

        match resolution {
            CloseResolution::Waiting { .. } => cx.notify(),
            CloseResolution::Completed { .. } => {
                let (stamp, handle) = (close.stamp, close.window);
                self.windows.primary_close = None;
                self.clear_interaction(cx);
                self.flush_effects(cx);
                // Panel hooks may approve synchronously while the platform close callback is still
                // on the stack. Resume on the next foreground turn, outside both window borrows.
                let weak = cx.weak_entity();
                cx.spawn(async move |_, cx| {
                    cx.update(move |cx| {
                        cx.defer(move |cx| {
                            if weak.upgrade().is_some_and(|workspace| {
                                let ws = workspace.read(cx);
                                ws.windows.get(stamp).and_then(|slot| slot.handle) == Some(handle)
                                    && ws.core.surfaces() == [stamp.surface]
                                    && ws.core.all_items().is_empty()
                            }) {
                                let _ = handle.update(cx, |_, window, _| window.remove_window());
                            }
                        });
                    });
                })
                .detach();
            }
            CloseResolution::Cancelled { .. } | CloseResolution::Stale => {
                self.windows.primary_close = None;
                self.flush_effects(cx);
            }
        }
        Some(resolution)
    }
}
