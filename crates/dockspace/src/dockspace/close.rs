//! Deferred close requests, approval tokens, and atomic removal.

use std::ops::ControlFlow;

use super::Dockspace;
use crate::close::{
    CloseDecision, CloseOutcome, ClosePlan, CloseResolution, CloseScope, EvaluatedClose,
    ResolvedAction, SurfaceCloseBatch, SurfaceCloseStart, collect_scope_items,
};
use crate::error::DockError;
use crate::events::DockEvent;
use crate::ids::{CloseRequestId, CloseToken, ItemId, SurfaceId};

impl Dockspace {
    /// Returns whether any asynchronous close approval plan is still pending.
    #[must_use]
    pub fn has_pending_closes(&self) -> bool {
        !self.has_aborted_tx_gate()
            && self
                .close
                .live_plans(&self.tree, &self.policy)
                .next()
                .is_some()
    }

    /// Returns whether `token` can still be resolved under the current layout and close policy.
    #[must_use]
    pub fn is_close_token_valid(&self, token: CloseToken) -> bool {
        token.workspace() == self.instance_id()
            && self.close.is_token_valid(&self.tree, &self.policy, token)
    }

    /// Returns the live pending close plans with their outstanding approval tokens.
    #[must_use]
    pub fn pending_close_plans(&self) -> Vec<ClosePlan> {
        if self.has_aborted_tx_gate() {
            return Vec::new();
        }
        self.close.live_plans(&self.tree, &self.policy).collect()
    }

    /// Requests closing `scope` (item, tabs node, floating root, or pop-out surface).
    pub fn request_close(&mut self, scope: CloseScope) -> Result<CloseOutcome, DockError> {
        self.request_close_detailed(scope)
            .map(|result| result.outcome)
    }

    /// Returns the outstanding plan for this exact scope, if still valid.
    pub fn pending_plan_for_scope(&self, scope: CloseScope) -> Option<ClosePlan> {
        if self.has_aborted_tx_gate() {
            return None;
        }
        self.close
            .pending_plan_for_scope(&self.tree, &self.policy, scope)
            .filter(|p| p.request_id.workspace() == self.instance_id())
    }

    /// Identifies the live approval scope for an outstanding local token.
    pub fn scope_for_token(&self, token: CloseToken) -> Option<CloseScope> {
        if self.has_aborted_tx_gate() || token.workspace() != self.instance_id() {
            return None;
        }
        self.close.scope_for_token(&self.tree, &self.policy, token)
    }

    /// Checks shutdown authority, including the primary window and its main root.
    pub fn can_close_for_shutdown(&self, scope: CloseScope) -> Result<(), DockError> {
        if let CloseScope::Surface(id) = scope {
            self.tree.persistent_surface(id)?;
        }
        let disabled = self.visit_scope_items(scope, |id| {
            if self.policy.effective_close(id) == crate::ClosePolicy::Disabled {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })?;
        if self.policy.locked {
            return Err(DockError::PolicyRejected("workspace is locked"));
        }
        if disabled.is_break() {
            return Err(DockError::PolicyRejected("close is disabled"));
        }
        Ok(())
    }

    /// Enforces interactive authority before evaluating a close.
    pub fn request_interactive_close(
        &mut self,
        scope: CloseScope,
    ) -> Result<crate::CloseRequestResult, DockError> {
        self.detach_aborted_transaction();
        self.can_close_scope(scope)?;
        if !self.any_in_scope(scope, |_| true)? {
            return Err(DockError::PolicyRejected("scope has no items to close"));
        }
        self.request_close_detailed_inner(scope, true)
    }

    /// Evaluates an explicit close and distinguishes new approvals from repeated requests.
    pub fn request_close_detailed(
        &mut self,
        scope: CloseScope,
    ) -> Result<crate::CloseRequestResult, DockError> {
        self.request_close_detailed_inner(scope, false)
    }

    fn request_close_detailed_inner(
        &mut self,
        scope: CloseScope,
        interactive: bool,
    ) -> Result<crate::CloseRequestResult, DockError> {
        use crate::PendingOrigin;
        self.detach_aborted_transaction();
        if let CloseScope::Surface(surface) = scope {
            self.tree.persistent_surface(surface)?;
        }
        let (outcome, pending_origin) = match self.close.evaluate(
            self.instance_id,
            &self.tree,
            &self.policy,
            scope,
            interactive,
        )? {
            EvaluatedClose::Existing(plan) => {
                (CloseOutcome::Pending(plan), Some(PendingOrigin::Reused))
            }
            EvaluatedClose::Vetoed => (CloseOutcome::Vetoed, None),
            EvaluatedClose::Immediate { items } => {
                let closed = self.execute_close(&items)?;
                (CloseOutcome::Closed { items: closed }, None)
            }
            EvaluatedClose::Pending(plan) => {
                self.events.push(DockEvent::ClosePending {
                    request: plan.request_id,
                    items: plan.pending_items.iter().map(|i| i.item).collect(),
                });
                (CloseOutcome::Pending(plan), Some(PendingOrigin::Created))
            }
        };
        Ok(crate::CloseRequestResult {
            outcome,
            pending_origin,
        })
    }

    /// Resolves one [`CloseToken`] from a pending [`crate::ClosePlan`].
    pub fn resolve_close(&mut self, token: CloseToken, decision: CloseDecision) -> CloseResolution {
        self.detach_aborted_transaction();
        if token.workspace() != self.instance_id {
            return CloseResolution::Stale;
        }
        let action = self
            .close
            .resolve_batch(&self.tree, &self.policy, &[(token, decision)]);
        self.apply_close_action(action)
    }

    /// Resolves all outstanding approvals for a live plan with a single decision.
    /// A veto cancels the plan. Approval atomically closes the surviving items in its scope.
    pub fn resolve_close_plan(
        &mut self,
        request_id: CloseRequestId,
        decision: CloseDecision,
    ) -> CloseResolution {
        self.detach_aborted_transaction();
        if request_id.workspace() != self.instance_id {
            return CloseResolution::Stale;
        }
        let action = self
            .close
            .resolve_plan(&self.tree, &self.policy, request_id, decision);
        self.apply_close_action(action)
    }

    /// Resolves distinct outstanding tokens belonging to one live plan.
    ///
    /// The decisions are validated together. A veto cancels the entire plan. Approvals
    /// leave any remaining tokens pending, or atomically close the scope when all are approved.
    /// An empty batch or a batch with unknown, duplicate, or mixed-plan tokens returns
    /// [`CloseResolution::Stale`] and preserves any valid plans.
    pub fn resolve_close_batch(
        &mut self,
        decisions: impl IntoIterator<Item = (CloseToken, CloseDecision)>,
    ) -> CloseResolution {
        self.detach_aborted_transaction();
        let mut local = Vec::new();
        for (token, decision) in decisions {
            if token.workspace() != self.instance_id {
                return CloseResolution::Stale;
            }
            local.push((token, decision));
        }
        let action = self.close.resolve_batch(&self.tree, &self.policy, &local);
        self.apply_close_action(action)
    }

    /// Starts an atomic close across one or more persistent surfaces.
    /// See [`SurfaceCloseBatch::begin`] for plan adoption and approval semantics.
    pub fn begin_surface_close_batch(
        &mut self,
        surfaces: impl IntoIterator<Item = SurfaceId>,
    ) -> Result<SurfaceCloseStart, DockError> {
        SurfaceCloseBatch::begin(self, surfaces)
    }

    /// Expands an existing scope to all its items, including hidden members.
    pub fn close_scope_items(&self, scope: CloseScope) -> Result<Vec<ItemId>, DockError> {
        collect_scope_items(&self.tree, scope)
    }

    /// Visits all scope members in layout order, including hidden and inactive items.
    /// Returning [`ControlFlow::Break`] stops traversal immediately.
    pub fn visit_scope_items<B>(
        &self,
        scope: CloseScope,
        mut f: impl FnMut(ItemId) -> ControlFlow<B>,
    ) -> Result<ControlFlow<B>, DockError> {
        self.tree.visit_scope_items(scope, &mut f)
    }

    /// Checks item membership and interactive close policy without allocating.
    pub fn can_close_item(&self, item: ItemId) -> Result<(), DockError> {
        self.tree
            .preflight_close(&self.policy, CloseScope::Item(item))
    }

    /// Preflights an interactive close without creating or changing approval plans.
    /// The primary surface and its main root are persistent. Use a surface close batch
    /// for application shutdown. Items requiring confirmation are eligible.
    pub fn can_close_scope(&self, scope: CloseScope) -> Result<(), DockError> {
        if let CloseScope::Item(item) = scope {
            return self.can_close_item(item);
        }
        if let CloseScope::Surface(surface) = scope {
            self.tree.persistent_surface(surface)?;
        }
        if scope == CloseScope::Surface(self.primary_surface())
            || matches!(scope, CloseScope::Root(root) if self.main_root(self.primary_surface()) == Some(root))
        {
            return Err(DockError::PolicyRejected(
                "cannot close the primary surface or its main root",
            ));
        }
        self.tree.preflight_close(&self.policy, scope)
    }

    pub(crate) fn surface_close_members(
        &self,
        surface: SurfaceId,
    ) -> Result<Vec<(ItemId, u64)>, DockError> {
        self.tree.persistent_surface(surface)?;
        let mut items = self.close_scope_items(CloseScope::Surface(surface))?;
        items.sort_unstable();
        items
            .into_iter()
            .map(|item| {
                let generation = self
                    .tree
                    .item_generation(item)
                    .ok_or(DockError::UnknownItem(item))?;
                Ok((item, generation))
            })
            .collect()
    }

    pub(crate) fn close_plan_instance(&self, id: CloseRequestId) -> Option<&std::sync::Arc<()>> {
        self.close.instance(id)
    }

    pub(crate) const fn close_batch_epoch(&self) -> Option<u64> {
        self.close.batch_epoch()
    }

    pub(crate) fn is_close_plan_valid(&self, plan: &ClosePlan) -> bool {
        self.close.is_plan_valid(&self.tree, &self.policy, plan)
    }

    fn apply_close_action(&mut self, action: ResolvedAction) -> CloseResolution {
        match action {
            ResolvedAction::Stale => CloseResolution::Stale,
            ResolvedAction::Waiting {
                request_id,
                remaining,
            } => CloseResolution::Waiting {
                request_id,
                remaining,
            },
            ResolvedAction::Cancelled { request_id } => {
                self.events.push(DockEvent::CloseCancelled {
                    request: request_id,
                });
                CloseResolution::Cancelled { request_id }
            }
            ResolvedAction::Execute {
                request_id,
                scope,
                items,
            } => {
                let Ok(closed_items) = self.execute_close(&items) else {
                    return CloseResolution::Stale;
                };
                let closed_surface = match scope {
                    CloseScope::Surface(sid) if !self.tree.surfaces.contains_key(&sid) => Some(sid),
                    _ => None,
                };
                CloseResolution::Completed {
                    request_id,
                    closed_items,
                    closed_surface,
                }
            }
        }
    }

    pub(super) fn execute_close(&mut self, items: &[ItemId]) -> Result<Vec<ItemId>, DockError> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let mut staged = self.committed_tree_clone();
        staged.remove_items(items)?;
        let changes = self.commit_structural_edit(staged)?;
        let items = items.to_vec();
        self.events.push(DockEvent::ItemsClosed {
            items: items.clone(),
        });
        self.bump_revision(changes);
        Ok(items)
    }
}
