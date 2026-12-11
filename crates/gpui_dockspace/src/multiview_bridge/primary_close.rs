use std::collections::{BTreeMap, BTreeSet};

use dockspace::{
    CloseDecision, CloseOutcome, ClosePlan, ClosePolicy, CloseRequestId, CloseResolution,
    CloseScope, CloseToken, Dockspace, ItemId, SurfaceId,
};
use gpui::{AnyWindowHandle, App, Context, Entity, Window};

use super::{DockWorkspace, Stamp};

pub(super) struct PrimaryClose {
    stamp: Stamp,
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

        let mut close = PrimaryClose {
            stamp,
            window: window.window_handle(),
            items: surface_items(&self.core),
            plans: BTreeMap::new(),
            approved: BTreeSet::new(),
        };
        if !self.can_close_primary_surfaces(&close, cx) {
            return false;
        }
        let mut staged = self.core.clone();
        let Some(new_plans) = close.prepare(&mut staged) else {
            return false;
        };
        if close.plans.is_empty() {
            if close.commit(&mut staged).is_none() {
                return false;
            }
            self.core = staged;
            self.clear_interaction(cx);
            self.flush_effects(cx);
            return true;
        }

        self.core = staged;
        self.windows.primary_close = Some(close);
        self.flush_effects(cx);
        for plan in new_plans {
            Self::dispatch_close_plan(plan, window, cx);
        }
        false
    }

    /// Returns confirmations that still need a decision, including during primary-window close.
    pub fn pending_close_plans(&self) -> Vec<ClosePlan> {
        let mut plans = self.core.pending_close_plans();
        if let Some(close) = &self.windows.primary_close {
            for plan in &mut plans {
                plan.pending_items
                    .retain(|approval| !close.approved.contains(&approval.token));
            }
            plans.retain(|plan| !plan.pending_items.is_empty());
        }
        plans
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

    fn can_close_primary_surfaces(&self, close: &PrimaryClose, cx: &App) -> bool {
        close
            .items
            .keys()
            .all(|&surface| self.can_close_scope(CloseScope::Surface(surface), cx))
    }

    pub(crate) fn cancel_stale_primary_close(&mut self) -> bool {
        self.windows
            .primary_close
            .as_ref()
            .is_some_and(|close| !close.is_current(&self.core))
            && self.cancel_primary_close()
    }

    pub(super) fn cancel_primary_close(&mut self) -> bool {
        let Some(close) = self.windows.primary_close.take() else {
            return false;
        };
        for plan in close.plans.into_values() {
            for approval in plan.pending_items {
                if let CloseResolution::Cancelled { .. } =
                    self.core.resolve_close(approval.token, CloseDecision::Veto)
                {
                    break;
                }
            }
        }
        true
    }

    pub(crate) fn resolve_primary_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        cx: &mut Context<Self>,
    ) -> Option<CloseResolution> {
        let close = self.windows.primary_close.as_ref()?;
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
            self.flush_effects(cx);
            return Some(CloseResolution::Stale);
        }
        let close = self.windows.primary_close.as_ref()?;
        if decision == CloseDecision::Veto || !self.can_close_primary_surfaces(close, cx) {
            self.cancel_primary_close();
            self.flush_effects(cx);
            return Some(CloseResolution::Cancelled { request_id });
        }
        let close = self.windows.primary_close.as_mut()?;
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

        let mut staged = self.core.clone();
        let Some(closed_items) = close.commit(&mut staged) else {
            self.cancel_primary_close();
            self.flush_effects(cx);
            return Some(CloseResolution::Stale);
        };
        let (stamp, handle) = (close.stamp, close.window);
        self.windows.primary_close = None;
        self.core = staged;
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
        Some(CloseResolution::Completed {
            request_id,
            closed_items,
            closed_surface: (surface != stamp.surface).then_some(surface),
        })
    }
}
