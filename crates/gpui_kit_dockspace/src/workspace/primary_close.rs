use std::collections::{BTreeMap, BTreeSet};

use dockspace::{
    CloseDecision, CloseOutcome, ClosePlan, ClosePolicy, CloseRequestId, CloseResolution,
    CloseScope, CloseToken, Dockspace, ItemId, SurfaceId,
};
use gpui::{AnyWindowHandle, App, Context, Entity, Window};

use super::{DockWorkspace, SurfaceInstance};

pub(super) struct PrimaryClose {
    instance: SurfaceInstance,
    window: AnyWindowHandle,
    items: BTreeMap<SurfaceId, Vec<ItemId>>,
    plans: BTreeMap<SurfaceId, ClosePlan>,
    approved: BTreeSet<CloseToken>,
}

fn surface_items(core: &Dockspace) -> BTreeMap<SurfaceId, Vec<ItemId>> {
    let mut surfaces: BTreeMap<_, Vec<_>> = core
        .surfaces()
        .into_iter()
        .map(|surface| (surface, Vec::new()))
        .collect();
    for item in core.all_items() {
        if let Some(items) = core
            .item_location(item)
            .and_then(|location| surfaces.get_mut(&location.surface))
        {
            items.push(item);
        }
    }
    for items in surfaces.values_mut() {
        items.sort_unstable();
    }
    surfaces
}

impl PrimaryClose {
    fn prepare(&mut self, staged: &mut Dockspace) -> Option<Vec<ClosePlan>> {
        for plan in staged.pending_close_plans() {
            if let CloseScope::Surface(surface) = plan.scope
                && self.items.contains_key(&surface)
            {
                self.plans.insert(surface, plan);
            } else if let Some(approval) = plan.pending_items.first() {
                // Replace overlapping item and container prompts with one plan per surface.
                staged.resolve_close(approval.token, CloseDecision::Veto);
            }
        }
        let mut new_plans = Vec::new();
        for (&surface, items) in &self.items {
            if self.plans.contains_key(&surface)
                || items
                    .iter()
                    .all(|&item| staged.policy().effective_close(item) == ClosePolicy::Immediate)
            {
                continue;
            }
            let CloseOutcome::Pending(plan) =
                staged.request_close(CloseScope::Surface(surface)).ok()?
            else {
                return None;
            };
            new_plans.push(plan.clone());
            self.plans.insert(surface, plan);
        }
        Some(new_plans)
    }

    fn is_current(&self, core: &Dockspace) -> bool {
        !core.policy().locked
            && self.items == surface_items(core)
            && self.items.iter().all(|(surface, items)| {
                if let Some(plan) = self.plans.get(surface) {
                    plan.pending_items
                        .iter()
                        .all(|approval| core.is_close_token_valid(approval.token))
                } else {
                    items
                        .iter()
                        .all(|&item| core.policy().effective_close(item) == ClosePolicy::Immediate)
                }
            })
    }

    fn commit(&self, staged: &mut Dockspace) -> Option<Vec<ItemId>> {
        let mut closed = Vec::new();
        for &surface in self.items.keys() {
            if let Some(plan) = self.plans.get(&surface) {
                // Retain the actual core tokens until every surface is ready so core can
                // validate the original item generations and policy in this transaction.
                for approval in &plan.pending_items {
                    match staged.resolve_close(approval.token, CloseDecision::Approve) {
                        CloseResolution::Waiting { .. } => {}
                        CloseResolution::Completed { closed_items, .. } => {
                            closed.extend(closed_items);
                        }
                        CloseResolution::Cancelled { .. } | CloseResolution::Stale => return None,
                    }
                }
            } else {
                let CloseOutcome::Closed { items } =
                    staged.request_close(CloseScope::Surface(surface)).ok()?
                else {
                    return None;
                };
                closed.extend(items);
            }
        }
        Some(closed)
    }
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

        let mut close = PrimaryClose {
            instance,
            window: window.window_handle(),
            items: surface_items(&self.dockspace),
            plans: BTreeMap::new(),
            approved: BTreeSet::new(),
        };
        if !self.can_close_primary_surfaces(&close, cx) {
            return false;
        }
        let mut staged = self.dockspace.clone();
        let Some(new_plans) = close.prepare(&mut staged) else {
            return false;
        };
        if close.plans.is_empty() {
            if close.commit(&mut staged).is_none() {
                return false;
            }
            self.dockspace = staged;
            self.cancel_gestures();
            self.sync_and_notify(cx);
            return true;
        }

        self.dockspace = staged;
        self.primary_close = Some(close);
        self.sync_and_notify(cx);
        for plan in new_plans {
            Self::dispatch_close_plan(plan, window, cx);
        }
        false
    }

    /// Returns confirmations that still need a decision, including during primary-window close.
    pub fn pending_close_plans(&self) -> Vec<ClosePlan> {
        let mut plans = self.dockspace.pending_close_plans();
        if let Some(close) = &self.primary_close {
            for plan in &mut plans {
                plan.pending_items
                    .retain(|approval| !close.approved.contains(&approval.token));
            }
            plans.retain(|plan| !plan.pending_items.is_empty());
        }
        plans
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
                        .is_some_and(|close| close.approved.contains(&approval.token))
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

    fn can_close_primary_surfaces(&self, close: &PrimaryClose, cx: &App) -> bool {
        close
            .items
            .keys()
            .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), cx))
    }

    pub(super) fn cancel_stale_primary_close(&mut self) -> bool {
        self.primary_close
            .as_ref()
            .is_some_and(|close| !close.is_current(&self.dockspace))
            && self.cancel_primary_close()
    }

    pub(super) fn cancel_primary_close(&mut self) -> bool {
        let Some(close) = self.primary_close.take() else {
            return false;
        };
        for plan in close.plans.into_values() {
            for approval in plan.pending_items {
                if let CloseResolution::Cancelled { .. } = self
                    .dockspace
                    .resolve_close(approval.token, CloseDecision::Veto)
                {
                    break;
                }
            }
        }
        true
    }

    pub(super) fn resolve_primary_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        cx: &mut Context<Self>,
    ) -> Option<CloseResolution> {
        let close = self.primary_close.as_ref()?;
        let (&surface, plan) = close.plans.iter().find(|(_, plan)| {
            plan.pending_items
                .iter()
                .any(|approval| approval.token == token)
        })?;
        let request_id = plan.request_id;
        if close.approved.contains(&token) {
            return Some(CloseResolution::Stale);
        }
        if self.cancel_stale_primary_close() {
            self.sync_and_notify(cx);
            return Some(CloseResolution::Stale);
        }
        let close = self.primary_close.as_ref()?;
        if decision == CloseDecision::Veto || !self.can_close_primary_surfaces(close, cx) {
            self.cancel_primary_close();
            self.sync_and_notify(cx);
            return Some(CloseResolution::Cancelled { request_id });
        }
        let close = self.primary_close.as_mut()?;
        close.approved.insert(token);
        let remaining = close
            .plans
            .values()
            .map(|plan| plan.pending_items.len())
            .sum::<usize>()
            - close.approved.len();
        if remaining > 0 {
            cx.notify();
            return Some(CloseResolution::Waiting {
                request_id,
                remaining,
            });
        }

        let mut staged = self.dockspace.clone();
        let Some(closed_items) = close.commit(&mut staged) else {
            self.cancel_primary_close();
            self.sync_and_notify(cx);
            return Some(CloseResolution::Stale);
        };
        let (instance, handle) = (close.instance, close.window);
        self.primary_close = None;
        self.dockspace = staged;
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
        Some(CloseResolution::Completed {
            request_id,
            closed_items,
            closed_surface: (surface != instance.surface).then_some(surface),
        })
    }
}
