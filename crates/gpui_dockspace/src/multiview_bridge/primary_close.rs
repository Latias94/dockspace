use dockspace::{
    CloseDecision, ClosePlan, CloseRequestId, CloseResolution, CloseScope, CloseToken,
    SurfaceCloseBatch, SurfaceCloseStart,
};
use gpui::{AnyWindowHandle, App, Context, Entity, Window};

use super::{DockWorkspace, Stamp, WindowSession};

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
                    let session = self.window_session(stamp);
                    let request_id = plan.request_id;
                    window.defer(cx, move |window, cx| {
                        if let Some(workspace) = weak.upgrade()
                            && session.matches(workspace.read(cx), window)
                        {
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
            .all(|&surface| self.can_close_plan(CloseScope::Surface(surface), cx))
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
                    self.dispatch_close_plan(plan, window, cx);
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

    pub(crate) fn dispatch_close_plan(
        &self,
        plan: ClosePlan,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let origin = self
            .window_stamp(window)
            .map(|stamp| self.window_session(stamp));
        let document = (self.host_session, self.core.instance_id());
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            let ws = workspace.read(cx);
            if (ws.host_session, ws.core.instance_id()) != document {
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
            let destination = origin.filter(|session| session.current(ws)).or_else(|| {
                let surface = ws.core.item_location(first.item)?.surface;
                let session = ws.window_session(ws.stamp_for(surface)?);
                session.current(ws).then_some(session)
            });
            if let Some(session) = destination
                && let Some(handle) = ws.surface_window_handle(session.stamp.surface)
                && ws.can_close_plan(plan.scope, cx)
                && handle
                    .update(cx, |_, window, cx| {
                        if !session.matches(workspace.read(cx), window) {
                            return false;
                        }
                        Self::deliver_close_plan(&workspace, session, plan, window, cx);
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
        session: WindowSession,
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
            match panel.and_then(|panel| panel.on_close_request(approval.token, window, cx)) {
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
        if session.matches(workspace.read(cx), window) {
            Self::notify_close_plan(workspace, plan.request_id, window, cx);
        }
    }

    fn is_close_token_pending(&self, token: CloseToken) -> bool {
        self.core.is_close_token_valid(token)
            && !self
                .windows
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
            .windows
            .primary_close
            .as_ref()
            .is_some_and(|close| close.batch.owns_token(pending[0]))
        {
            let expected = self.core.surfaces();
            let valid = self
                .windows
                .primary_close
                .as_ref()
                .is_some_and(|close| close.batch.is_current(&self.core, &expected))
                && expected
                    .iter()
                    .all(|&surface| self.can_close_plan(CloseScope::Surface(surface), cx));
            if !valid {
                self.cancel_primary_close();
                self.flush_effects(cx);
                return;
            }
            let Some(close) = self.windows.primary_close.as_mut() else {
                return;
            };
            for token in pending {
                close.batch.approve_token(token);
            }
            if close.batch.remaining() != 0 {
                cx.notify();
                return;
            }
            let (stamp, handle) = (close.stamp, close.window);
            if close.batch.commit(&mut self.core, &expected).is_ok() {
                self.finish_primary_close(stamp, handle, cx);
            } else {
                self.cancel_primary_close();
                self.flush_effects(cx);
            }
            return;
        }
        let allowed = self.can_close_plan(scope, cx);
        self.edit(cx, |core| {
            if allowed {
                core.resolve_close_batch(
                    pending
                        .into_iter()
                        .map(|token| (token, CloseDecision::Approve)),
                )
            } else {
                core.resolve_close_plan(request_id, CloseDecision::Veto)
            }
        });
    }

    fn finish_primary_close(
        &mut self,
        stamp: Stamp,
        handle: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        self.windows.primary_close = None;
        self.clear_interaction(cx);
        self.flush_effects(cx);
        // Panel hooks may approve synchronously while the platform close callback is still
        // on the stack. Resume on the next foreground turn, outside both window borrows.
        let weak = cx.weak_entity();
        let session = self.window_session(stamp);
        cx.spawn(async move |_, cx| {
            cx.update(move |cx| {
                cx.defer(move |cx| {
                    if weak.upgrade().is_some_and(|workspace| {
                        let ws = workspace.read(cx);
                        session.current(ws)
                            && ws.windows.get(stamp).and_then(|slot| slot.handle) == Some(handle)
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
            .all(|&surface| self.can_close_plan(CloseScope::Surface(surface), cx));
        let close = self.windows.primary_close.as_mut()?;
        let resolution =
            close
                .batch
                .resolve(&mut self.core, &expected, token, decision, can_close_all)?;

        match resolution {
            CloseResolution::Waiting { .. } => cx.notify(),
            CloseResolution::Completed { .. } => {
                let (stamp, handle) = (close.stamp, close.window);
                self.finish_primary_close(stamp, handle, cx);
            }
            CloseResolution::Cancelled { .. } | CloseResolution::Stale => {
                self.windows.primary_close = None;
                self.flush_effects(cx);
            }
        }
        Some(resolution)
    }
}
