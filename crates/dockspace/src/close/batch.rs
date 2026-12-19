//! Atomic close coordination for hosts managing multiple surfaces.

use crate::WorkspaceInstanceId;
use crate::dockspace::{TxGate, gates_live};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::Arc;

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

#[derive(Clone, Debug)]
struct SurfaceCloseBatchInner {
    workspace: WorkspaceInstanceId,
    tx_gates: Vec<TxGate>,
    surfaces: Vec<SurfaceId>,
    members: BTreeMap<SurfaceId, Vec<(ItemId, u64)>>,
    plans: Vec<ClosePlan>,
    instances: BTreeMap<CloseRequestId, Arc<()>>,
    tokens: HashMap<CloseToken, (CloseRequestId, SurfaceId)>,
    approved: HashMap<CloseToken, Vec<TxGate>>,
    validated_epoch: Option<u64>,
}

/// Coordinates one atomic close across persistent surfaces of a [`Dockspace`].
///
/// The host can use [`Self::contains_scope`] to gate overlapping close requests while the
/// batch is active. Approvals stay staged until every token is approved. The host supplies
/// its live close permissions to [`Self::resolve`] and handles any OS window commands.
#[derive(Clone, Debug)]
pub struct SurfaceCloseBatch {
    inner: Box<SurfaceCloseBatchInner>,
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
        dockspace.detach_aborted_transaction();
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
            inner: Box::new(SurfaceCloseBatchInner {
                workspace: dockspace.instance_id(),
                tx_gates: dockspace.tx_gates.clone(),
                surfaces,
                members,
                plans: Vec::new(),
                instances: BTreeMap::new(),
                tokens: HashMap::new(),
                approved: HashMap::new(),
                validated_epoch: None,
            }),
        };
        dockspace.try_transaction(|staged| {
            let mut adopted = BTreeMap::new();
            for plan in staged.pending_close_plans() {
                match plan.scope {
                    CloseScope::Surface(surface) => {
                        if batch.inner.members.contains_key(&surface) {
                            adopted.insert(surface, plan);
                        }
                    }
                    scope if batch.overlaps(staged, scope) => {
                        staged.resolve_close_plan(plan.request_id, CloseDecision::Veto);
                    }
                    _ => {}
                }
            }

            let mut new_plans = Vec::new();
            let surfaces = batch.inner.surfaces.clone();
            for surface in surfaces {
                let plan = if let Some(plan) = adopted.remove(&surface) {
                    plan
                } else if batch.inner.members[&surface]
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
                let instance = staged
                    .close_plan_instance(plan.request_id)
                    .ok_or(DockError::InvalidLayout("missing surface close plan"))?;
                batch
                    .inner
                    .instances
                    .insert(plan.request_id, Arc::clone(instance));
                batch.inner.tokens.extend(
                    plan.pending_items
                        .iter()
                        .map(|approval| (approval.token, (plan.request_id, surface))),
                );
                batch.inner.plans.push(plan);
            }

            if batch.inner.plans.is_empty() {
                let closed_items = batch.close_surfaces(staged)?;
                Ok(SurfaceCloseStart::Immediate { closed_items })
            } else {
                batch.inner.validated_epoch = staged.close_batch_epoch();
                Ok(SurfaceCloseStart::Pending { batch, new_plans })
            }
        })
    }

    /// Returns the participating surfaces in their original deduplicated order.
    #[must_use]
    pub fn surfaces(&self) -> &[SurfaceId] {
        &self.inner.surfaces
    }

    /// Returns the adopted and newly created plans, in surface order.
    #[must_use]
    pub fn plans(&self) -> &[ClosePlan] {
        &self.inner.plans
    }

    /// Returns the number of approvals still needed before the batch can commit.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.remaining_in(None)
    }

    fn remaining_in(&self, active: Option<&[TxGate]>) -> usize {
        self.inner.tokens.len()
            - self
                .inner
                .approved
                .values()
                .filter(|gates| gates_live(gates, active))
                .count()
    }

    /// Returns whether the batch has recorded approval for `token`.
    #[must_use]
    pub fn is_approved(&self, token: CloseToken) -> bool {
        self.approved_in(token, None)
    }

    fn approved_in(&self, token: CloseToken, active: Option<&[TxGate]>) -> bool {
        self.inner
            .approved
            .get(&token)
            .is_some_and(|gates| gates_live(gates, active))
    }

    /// Returns whether `token` belongs to a plan captured by this batch.
    #[must_use]
    pub fn owns_token(&self, token: CloseToken) -> bool {
        self.inner.tokens.contains_key(&token)
    }

    /// Returns the request ID associated with a token owned by this batch.
    #[must_use]
    pub fn request_id_for_token(&self, token: CloseToken) -> Option<CloseRequestId> {
        self.inner
            .tokens
            .get(&token)
            .map(|&(request_id, _)| request_id)
    }

    /// Returns the surface associated with a token owned by this batch.
    #[must_use]
    pub fn surface_for_token(&self, token: CloseToken) -> Option<SurfaceId> {
        self.inner.tokens.get(&token).map(|&(_, surface)| surface)
    }

    fn same_plan(&self, dockspace: &Dockspace, id: CloseRequestId) -> bool {
        self.inner
            .instances
            .get(&id)
            .zip(dockspace.close_plan_instance(id))
            .is_some_and(|(captured, actual)| Arc::ptr_eq(captured, actual))
    }

    /// Returns the workspace's live plans with staged approvals omitted from their pending items.
    /// Plans with no remaining tokens are omitted as well. A stale batch returns
    /// the workspace's live plans without filtering them.
    #[must_use]
    pub fn pending_plans(&self, dockspace: &Dockspace) -> Vec<ClosePlan> {
        let mut plans = dockspace.pending_close_plans();
        if !self.is_current(dockspace, self.surfaces()) {
            return plans;
        }
        for plan in &mut plans {
            if !self.same_plan(dockspace, plan.request_id) {
                continue;
            }
            plan.pending_items
                .retain(|approval| !self.approved_in(approval.token, Some(&dockspace.tx_gates)));
        }
        plans.retain(|plan| !plan.pending_items.is_empty());
        plans
    }

    /// Returns whether this batch is current and the scope overlaps a participating surface.
    #[must_use]
    pub fn contains_scope(&self, dockspace: &Dockspace, scope: CloseScope) -> bool {
        self.is_current(dockspace, self.surfaces()) && self.overlaps(dockspace, scope)
    }

    fn overlaps(&self, dockspace: &Dockspace, scope: CloseScope) -> bool {
        if let CloseScope::Surface(surface) = scope {
            return self.inner.members.contains_key(&surface);
        }
        // Every item in a node or root belongs to the same surface.
        let Ok(ControlFlow::Break(item)) = dockspace.visit_scope_items(scope, ControlFlow::Break)
        else {
            return false;
        };
        self.inner
            .members
            .values()
            .any(|members| members.binary_search_by_key(&item, |&(id, _)| id).is_ok())
    }

    fn session_live(&self, dockspace: &Dockspace) -> bool {
        self.inner.workspace == dockspace.instance_id()
            && gates_live(&self.inner.tx_gates, Some(&dockspace.tx_gates))
    }

    /// Checks the ordered surface list, exact item instances, live plans, and close policy.
    /// Reordering tabs within a surface preserves the captured membership.
    #[must_use]
    pub fn is_current(&self, dockspace: &Dockspace, expected_surfaces: &[SurfaceId]) -> bool {
        if !self.session_live(dockspace)
            || dockspace.policy().locked
            || self.inner.surfaces != expected_surfaces
        {
            return false;
        }
        if !self.inner.plans.is_empty()
            && self.inner.validated_epoch.is_some()
            && self.inner.validated_epoch == dockspace.close_batch_epoch()
            && self
                .inner
                .plans
                .iter()
                .all(|plan| self.same_plan(dockspace, plan.request_id))
        {
            return true;
        }
        self.surface_plans().all(|(surface, plan)| {
            let members = &self.inner.members[&surface];
            dockspace
                .surface_close_members(surface)
                .is_ok_and(|live| live == *members)
                && if let Some(plan) = plan {
                    self.same_plan(dockspace, plan.request_id)
                        && dockspace.is_close_plan_valid(plan)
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
        if !self.owns_token(token) || self.is_approved(token) {
            return false;
        }
        self.inner
            .approved
            .insert(token, self.inner.tx_gates.clone());
        true
    }

    /// Atomically closes items on the participating surfaces and returns them in surface order.
    /// Requires a current batch with all approvals recorded.
    pub fn commit(
        &self,
        dockspace: &mut Dockspace,
        expected_surfaces: &[SurfaceId],
    ) -> Result<Vec<ItemId>, DockError> {
        if self.remaining_in(Some(&dockspace.tx_gates)) != 0 {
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
        if !self.session_live(dockspace) {
            return;
        }
        for plan in &self.inner.plans {
            if self.same_plan(dockspace, plan.request_id) {
                dockspace.resolve_close_plan(plan.request_id, CloseDecision::Veto);
            }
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
        let &(request_id, surface) = self.inner.tokens.get(&token)?;
        if self.approved_in(token, Some(&dockspace.tx_gates)) {
            return Some(CloseResolution::Stale);
        }
        if !self.is_current(dockspace, expected_surfaces) {
            self.cancel(dockspace);
            return Some(CloseResolution::Stale);
        }
        self.inner.validated_epoch = dockspace.close_batch_epoch();
        if decision == CloseDecision::Veto || !can_close_all {
            self.cancel(dockspace);
            return Some(CloseResolution::Cancelled { request_id });
        }
        // The batch may predate this transaction. Each approval follows its own
        // ancestry, so rollback restores the prompt without invalidating the batch.
        self.inner
            .approved
            .insert(token, dockspace.tx_gates.clone());
        let remaining = self.remaining_in(Some(&dockspace.tx_gates));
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
        let mut plans = self.inner.plans.iter().peekable();
        self.inner.surfaces.iter().map(move |&surface| {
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
