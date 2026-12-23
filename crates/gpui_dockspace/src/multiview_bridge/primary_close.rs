use super::{DockWorkspace, Stamp, WindowSession};
use dockspace::{
    CloseDecision, ClosePlan, CloseRequestId, CloseResolution, CloseScope, CloseToken,
};
use dockspace_host::close::{CloseContext, PrimaryCommand};
use gpui::{AnyWindowHandle, App, Context, Entity, Window};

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
        if self.windows.primary_close.is_some() {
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

        let allowed = self.shutdown_allowed(cx);
        match self.close.primary(
            &mut self.core,
            CloseContext::<()> {
                allowed,
                children: vec![],
                synchronous: true,
            },
        ) {
            Ok(PrimaryCommand::Accept(_)) => {
                self.clear_interaction(cx);
                self.flush_effects(cx);
                true
            }
            Ok(PrimaryCommand::CancelAndWake(new_plans)) if allowed => {
                self.windows.primary_close = Some((stamp, window.window_handle()));
                self.flush_effects(cx);
                for plan in new_plans {
                    self.dispatch_close_plan(plan, window, cx);
                }
                false
            }
            _ => false,
        }
    }

    /// Returns confirmations that still need a decision, including during primary-window close.
    pub fn pending_close_plans(&self) -> Vec<ClosePlan> {
        self.close.pending_plans(&self.core)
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
        let document = self.session;
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            let ws = workspace.read(cx);
            if ws.session != document
                || ws.binding != dockspace_host::session::CoreBinding::capture(&ws.core)
            {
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
                let surface = ws.close.destination(&ws.core, token, None)?;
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
                approved.retain(|&(token, _)| ws.is_close_token_pending(token));
                if approved.is_empty() {
                    return;
                }
                if ws.in_shutdown(plan.scope) {
                    let allowed = ws.shutdown_allowed(cx);
                    for (token, decision) in approved {
                        ws.resolve_checked(token, decision, allowed, cx);
                    }
                } else {
                    let allowed = ws.can_close_plan(plan.scope, cx);
                    ws.close.resolve_batch(&mut ws.core, &approved, allowed);
                    ws.flush_effects(cx);
                }
            });
        }
        if session.matches(workspace.read(cx), window) {
            Self::notify_close_plan(workspace, plan.request_id, window, cx);
        }
    }

    fn is_close_token_pending(&self, token: CloseToken) -> bool {
        self.close.awaiting(&self.core, token)
    }

    fn shutdown_allowed(&self, cx: &App) -> bool {
        self.close
            .primary_surfaces(&self.core)
            .into_iter()
            .all(|surface| self.can_close_plan(CloseScope::Surface(surface), cx))
    }

    fn in_shutdown(&self, scope: CloseScope) -> bool {
        self.windows.primary_close.is_some()
            && matches!(scope, CloseScope::Surface(surface) if self.close.primary_surfaces(&self.core).contains(&surface))
    }

    fn approval_allowed(&self, scope: CloseScope, cx: &App) -> bool {
        if self.in_shutdown(scope) {
            self.shutdown_allowed(cx)
        } else {
            self.can_close_plan(scope, cx)
        }
    }

    /// Resolves a current confirmation token. Changed panel policy can veto an approval.
    pub fn resolve_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        cx: &mut Context<Self>,
    ) -> CloseResolution {
        let Some(scope) = self.core.scope_for_token(token) else {
            return CloseResolution::Stale;
        };
        if !self.is_close_token_pending(token) {
            return CloseResolution::Stale;
        }
        let allowed = decision == CloseDecision::Approve && self.approval_allowed(scope, cx);
        self.resolve_checked(token, decision, allowed, cx)
    }

    fn resolve_checked(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        allowed: bool,
        cx: &mut Context<Self>,
    ) -> CloseResolution {
        let shutdown = self
            .core
            .scope_for_token(token)
            .is_some_and(|scope| self.in_shutdown(scope));
        let reply = self.close.resolve(
            &mut self.core,
            token,
            decision,
            CloseContext::<()> {
                allowed,
                children: vec![],
                synchronous: false,
            },
        );
        match reply.command {
            PrimaryCommand::CancelAndWake(_) => cx.notify(),
            PrimaryCommand::Resume(_) => {
                if let Some((stamp, handle)) = self.windows.primary_close.take() {
                    self.finish_primary_close(stamp, handle, cx);
                }
            }
            _ => {
                if shutdown {
                    self.windows.primary_close = None;
                }
                self.flush_effects(cx);
            }
        }
        reply.resolution
    }

    fn finish_primary_close(
        &mut self,
        stamp: Stamp,
        handle: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        self.clear_interaction(cx);
        self.flush_effects(cx);
        // Panel hooks may approve synchronously while the platform close callback is still
        // on the stack. Resume on the next foreground turn, outside both window borrows.
        let weak = cx.weak_entity();
        let session = self.window_session(stamp);
        cx.spawn(async move |_, cx| {
            cx.update(move |cx| {
                cx.defer(move |cx| {
                    let Some(workspace) = weak.upgrade() else {
                        return;
                    };
                    let ws = workspace.read(cx);
                    if session.current(ws)
                        && ws.shutdown_allowed(cx)
                        && ws
                            .windows
                            .get(stamp)
                            .and_then(|s| s.handle)
                            .is_some_and(|current| {
                                let live = ws.window_session(stamp).identity();
                                if ws.close.retiring_children() {
                                    session
                                        .identity()
                                        .may_remove_primary(live, &handle, &current, &ws.core)
                                } else {
                                    session.identity().matches(live, &handle, &current)
                                        && ws.core.any_in_scope(
                                            CloseScope::Surface(stamp.surface),
                                            |_| true,
                                        ) == Ok(false)
                                }
                            })
                    {
                        let _ = handle.update(cx, |_, window, cx| {
                            // GPUI removes the window directly, without a second platform callback.
                            workspace.update(cx, |ws, _| ws.close.accept_shutdown(&mut ws.core));
                            window.remove_window();
                        });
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

    pub(crate) fn cancel_stale_primary_close(&mut self) -> bool {
        if self.close.prune(&mut self.core, true) {
            self.windows.primary_close = None;
            true
        } else {
            false
        }
    }

    pub(super) fn cancel_primary_close(&mut self) {
        self.close.cancel_primary(&mut self.core);
        self.windows.primary_close = None;
    }
}
