//! Deferred close requests, approval tokens, and atomic removal.

use super::Dockspace;
use crate::close::{
    CloseDecision, CloseOutcome, ClosePlan, CloseResolution, CloseScope, EvaluatedClose,
    ResolvedAction,
};
use crate::error::DockError;
use crate::events::DockEvent;
use crate::ids::{CloseToken, ItemId};

impl Dockspace {
    /// Returns whether any asynchronous close approval plan is still pending.
    #[must_use]
    pub fn has_pending_closes(&self) -> bool {
        self.close
            .live_plans(&self.tree, &self.policy)
            .next()
            .is_some()
    }

    /// Returns whether `token` can still be resolved under the current layout and close policy.
    #[must_use]
    pub fn is_close_token_valid(&self, token: CloseToken) -> bool {
        self.close.is_token_valid(&self.tree, &self.policy, token)
    }

    /// Returns the live pending close plans with their outstanding approval tokens.
    #[must_use]
    pub fn pending_close_plans(&self) -> Vec<ClosePlan> {
        self.close.live_plans(&self.tree, &self.policy).collect()
    }

    /// Requests closing `scope` (item, tabs node, floating root, or pop-out surface).
    pub fn request_close(&mut self, scope: CloseScope) -> Result<CloseOutcome, DockError> {
        if let CloseScope::Surface(surface) = scope {
            self.tree.persistent_surface(surface)?;
        }
        match self.close.evaluate(&self.tree, &self.policy, scope)? {
            EvaluatedClose::Existing(plan) => Ok(CloseOutcome::Pending(plan)),
            EvaluatedClose::Vetoed => Ok(CloseOutcome::Vetoed),
            EvaluatedClose::Immediate { items } => {
                let closed = self.execute_close(&items)?;
                Ok(CloseOutcome::Closed { items: closed })
            }
            EvaluatedClose::Pending(plan) => {
                self.events.push(DockEvent::ClosePending {
                    request: plan.request_id,
                    items: plan.pending_items.iter().map(|i| i.item).collect(),
                });
                Ok(CloseOutcome::Pending(plan))
            }
        }
    }

    /// Resolves one [`CloseToken`] from a pending [`crate::ClosePlan`].
    pub fn resolve_close(&mut self, token: CloseToken, decision: CloseDecision) -> CloseResolution {
        match self
            .close
            .resolve(&self.tree, &self.policy, token, decision)
        {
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
        for &item in items {
            staged.remove_item(item)?;
        }
        self.commit_structural_edit(staged)?;
        let items = items.to_vec();
        self.events.push(DockEvent::ItemsClosed {
            items: items.clone(),
        });
        self.bump_layout_version();
        Ok(items)
    }
}
