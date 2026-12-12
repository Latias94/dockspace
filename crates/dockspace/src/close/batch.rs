//! Atomic close coordination for hosts managing multiple surfaces.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::{CloseDecision, CloseOutcome, ClosePlan, CloseResolution, CloseScope};
use crate::ids::{CloseRequestId, CloseToken, ItemId, SurfaceId};
use crate::{ClosePolicy, DockError, Dockspace};

/// Outcome of starting an atomic close across persistent surfaces.
#[derive(Clone, Debug)]
pub enum SurfaceCloseStart {
    /// All items on the participating surfaces were closed in one transaction.
    Immediate {
        /// Items removed, grouped in the order the surfaces were requested.
        closed_items: Vec<ItemId>,
    },
    /// At least one surface requires a host decision before the batch can commit.
    Pending {
        /// Holds the captured surface membership and staged approvals.
        batch: SurfaceCloseBatch,
        /// Plans created by this request. Existing surface plans keep their original tokens.
        new_plans: Vec<ClosePlan>,
    },
}

/// Coordinates one atomic close across persistent surfaces of a [`Dockspace`].
///
/// The host can use [`Self::contains_scope`] to gate overlapping close requests while the
/// batch is active. Approvals stay staged until every token is approved. The host supplies
/// its live close permissions to [`Self::resolve`] and handles any OS window commands.
#[derive(Clone, Debug)]
pub struct SurfaceCloseBatch {
    surfaces: Vec<SurfaceId>,
    members: BTreeMap<SurfaceId, Vec<(ItemId, u64)>>,
    plans: Vec<ClosePlan>,
    tokens: HashMap<CloseToken, (CloseRequestId, SurfaceId)>,
    approved: HashSet<CloseToken>,
}

impl SurfaceCloseBatch {
    /// Begins a close on a nonempty list of persistent surfaces, in first occurrence order.
    ///
    /// Existing surface plans are adopted. Live item, node, and root plans that overlap the
    /// batch are vetoed. The request fails atomically if the workspace is locked, any surface
    /// is invalid, or any participating item has [`ClosePolicy::Disabled`]. When approvals
    /// are needed, all participating surfaces remain open until the batch commits.
    pub fn begin(
        dockspace: &mut Dockspace,
        surfaces: impl IntoIterator<Item = SurfaceId>,
    ) -> Result<SurfaceCloseStart, DockError> {
        if dockspace.policy().locked {
            return Err(DockError::PolicyRejected("workspace is locked"));
        }
        let mut seen = HashSet::new();
        let surfaces: Vec<_> = surfaces
            .into_iter()
            .filter(|&surface| seen.insert(surface))
            .collect();
        if surfaces.is_empty() {
            return Err(DockError::InvalidLayout(
                "surface close batch requires a surface",
            ));
        }

        let mut members = BTreeMap::new();
        for &surface in &surfaces {
            let items = dockspace.surface_close_members(surface)?;
            if items
                .iter()
                .any(|&(item, _)| dockspace.policy().effective_close(item) == ClosePolicy::Disabled)
            {
                return Err(DockError::PolicyRejected("close is disabled"));
            }
            members.insert(surface, items);
        }

        let mut batch = Self {
            surfaces,
            members,
            plans: Vec::new(),
            tokens: HashMap::new(),
            approved: HashSet::new(),
        };
        dockspace.try_transaction(|staged| {
            let mut adopted = BTreeMap::new();
            for plan in staged.pending_close_plans() {
                match plan.scope {
                    CloseScope::Surface(surface) => {
                        if batch.members.contains_key(&surface) {
                            adopted.insert(surface, plan);
                        }
                    }
                    scope if batch.contains_scope(staged, scope) => {
                        staged.resolve_close_plan(plan.request_id, CloseDecision::Veto);
                    }
                    _ => {}
                }
            }

            let mut new_plans = Vec::new();
            for &surface in &batch.surfaces {
                let plan = if let Some(plan) = adopted.remove(&surface) {
                    plan
                } else if batch.members[&surface]
                    .iter()
                    .any(|&(item, _)| staged.policy().effective_close(item) == ClosePolicy::Confirm)
                {
                    let CloseOutcome::Pending(plan) =
                        staged.request_close(CloseScope::Surface(surface))?
                    else {
                        return Err(DockError::InvalidLayout(
                            "expected a pending surface close plan",
                        ));
                    };
                    new_plans.push(plan.clone());
                    plan
                } else {
                    continue;
                };
                batch.tokens.extend(
                    plan.pending_items
                        .iter()
                        .map(|approval| (approval.token, (plan.request_id, surface))),
                );
                batch.plans.push(plan);
            }

            if batch.plans.is_empty() {
                let closed_items = batch.close_surfaces(staged)?;
                Ok(SurfaceCloseStart::Immediate { closed_items })
            } else {
                Ok(SurfaceCloseStart::Pending { batch, new_plans })
            }
        })
    }

    /// Returns the participating surfaces in their original deduplicated order.
    #[must_use]
    pub fn surfaces(&self) -> &[SurfaceId] {
        &self.surfaces
    }

    /// Returns the adopted and newly created plans, in surface order.
    #[must_use]
    pub fn plans(&self) -> &[ClosePlan] {
        &self.plans
    }

    /// Returns the number of approvals still needed before the batch can commit.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.tokens.len() - self.approved.len()
    }

    /// Returns whether the batch has recorded approval for `token`.
    #[must_use]
    pub fn is_approved(&self, token: CloseToken) -> bool {
        self.approved.contains(&token)
    }

    /// Returns whether `token` belongs to a plan captured by this batch.
    #[must_use]
    pub fn owns_token(&self, token: CloseToken) -> bool {
        self.tokens.contains_key(&token)
    }

    /// Returns the request ID associated with a token owned by this batch.
    #[must_use]
    pub fn request_id_for_token(&self, token: CloseToken) -> Option<CloseRequestId> {
        self.tokens.get(&token).map(|&(request_id, _)| request_id)
    }

    /// Returns the surface associated with a token owned by this batch.
    #[must_use]
    pub fn surface_for_token(&self, token: CloseToken) -> Option<SurfaceId> {
        self.tokens.get(&token).map(|&(_, surface)| surface)
    }

    /// Returns the workspace's live plans with staged approvals omitted from their pending items.
    /// Plans with no remaining tokens are omitted as well.
    #[must_use]
    pub fn pending_plans(&self, dockspace: &Dockspace) -> Vec<ClosePlan> {
        let mut plans = dockspace.pending_close_plans();
        for plan in &mut plans {
            plan.pending_items
                .retain(|approval| !self.is_approved(approval.token));
        }
        plans.retain(|plan| !plan.pending_items.is_empty());
        plans
    }

    /// Returns whether `scope` names a participating surface or targets any of its items.
    #[must_use]
    pub fn contains_scope(&self, dockspace: &Dockspace, scope: CloseScope) -> bool {
        let item = match scope {
            CloseScope::Surface(surface) => return self.members.contains_key(&surface),
            CloseScope::Item(item) => Some(item),
            // Items in a node or root all share one owning surface.
            CloseScope::Node(_) | CloseScope::Root(_) => dockspace
                .close_scope_items(scope)
                .ok()
                .and_then(|items| items.first().copied()),
        };
        item.and_then(|item| dockspace.item_location(item))
            .is_some_and(|location| self.members.contains_key(&location.surface))
    }

    /// Checks the ordered surface list, exact item instances, live plans, and close policy.
    /// Reordering tabs within a surface preserves the captured membership.
    #[must_use]
    pub fn is_current(&self, dockspace: &Dockspace, expected_surfaces: &[SurfaceId]) -> bool {
        !dockspace.policy().locked
            && self.surfaces == expected_surfaces
            && self.surface_plans().all(|(surface, plan)| {
                let members = &self.members[&surface];
                dockspace
                    .surface_close_members(surface)
                    .is_ok_and(|live| live == *members)
                    && if let Some(plan) = plan {
                        dockspace.is_close_plan_valid(plan)
                    } else {
                        members.iter().all(|&(item, _)| {
                            dockspace.policy().effective_close(item) == ClosePolicy::Immediate
                        })
                    }
            })
    }

    /// Records a staged approval for an owned token once, without changing the workspace.
    /// Hosts with synchronous confirmation callbacks can use this before [`Self::commit`].
    pub fn approve_token(&mut self, token: CloseToken) -> bool {
        self.owns_token(token) && self.approved.insert(token)
    }

    /// Atomically closes items on the participating surfaces and returns them in surface order.
    /// Requires a current batch with all approvals recorded.
    pub fn commit(
        &self,
        dockspace: &mut Dockspace,
        expected_surfaces: &[SurfaceId],
    ) -> Result<Vec<ItemId>, DockError> {
        if self.remaining() != 0 {
            return Err(DockError::PolicyRejected(
                "surface close batch is awaiting approvals",
            ));
        }
        if !self.is_current(dockspace, expected_surfaces) {
            return Err(DockError::PolicyRejected(
                "surface close batch is no longer valid",
            ));
        }
        dockspace.try_transaction(|staged| self.close_surfaces(staged))
    }

    /// Vetoes all captured plans that are still live.
    pub fn cancel(&self, dockspace: &mut Dockspace) {
        for plan in &self.plans {
            dockspace.resolve_close_plan(plan.request_id, CloseDecision::Veto);
        }
    }

    /// Resolves an owned token using the host's current `can_close_all` permission.
    ///
    /// Returns `None` for tokens outside the batch. A stale batch or a veto cancels
    /// all its plans. The final approval commits all participating surfaces together.
    pub fn resolve(
        &mut self,
        dockspace: &mut Dockspace,
        expected_surfaces: &[SurfaceId],
        token: CloseToken,
        decision: CloseDecision,
        can_close_all: bool,
    ) -> Option<CloseResolution> {
        let &(request_id, surface) = self.tokens.get(&token)?;
        if self.is_approved(token) {
            return Some(CloseResolution::Stale);
        }
        if !self.is_current(dockspace, expected_surfaces) {
            self.cancel(dockspace);
            return Some(CloseResolution::Stale);
        }
        if decision == CloseDecision::Veto || !can_close_all {
            self.cancel(dockspace);
            return Some(CloseResolution::Cancelled { request_id });
        }
        self.approved.insert(token);
        let remaining = self.remaining();
        if remaining != 0 {
            return Some(CloseResolution::Waiting {
                request_id,
                remaining,
            });
        }
        let Ok(closed_items) = self.commit(dockspace, expected_surfaces) else {
            self.cancel(dockspace);
            return Some(CloseResolution::Stale);
        };
        let closed_surface = (surface != dockspace.primary_surface()
            && dockspace.surface_kind(surface).is_none())
        .then_some(surface);
        Some(CloseResolution::Completed {
            request_id,
            closed_items,
            closed_surface,
        })
    }

    fn surface_plans(&self) -> impl Iterator<Item = (SurfaceId, Option<&ClosePlan>)> + '_ {
        let mut plans = self.plans.iter().peekable();
        self.surfaces.iter().map(move |&surface| {
            (
                surface,
                plans.next_if(|plan| plan.scope == CloseScope::Surface(surface)),
            )
        })
    }

    fn close_surfaces(&self, dockspace: &mut Dockspace) -> Result<Vec<ItemId>, DockError> {
        let invalidated = DockError::PolicyRejected("surface close batch is no longer valid");
        let mut closed = Vec::new();
        for (surface, plan) in self.surface_plans() {
            if let Some(plan) = plan {
                let CloseResolution::Completed { closed_items, .. } =
                    dockspace.resolve_close_plan(plan.request_id, CloseDecision::Approve)
                else {
                    return Err(invalidated);
                };
                closed.extend(closed_items);
            } else {
                let CloseOutcome::Closed { items } =
                    dockspace.request_close(CloseScope::Surface(surface))?
                else {
                    return Err(invalidated);
                };
                closed.extend(items);
            }
        }
        Ok(closed)
    }
}
