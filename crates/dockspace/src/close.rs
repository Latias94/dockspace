//! Deferred asynchronous close approval plans and single-use tokens.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::DockError;
use crate::ids::{CloseRequestId, CloseToken, ItemId, NodeId, RootId, SurfaceId};
use crate::policy::{ClosePolicy, DockPolicy};
use crate::tree::WorkspaceTree;

/// Semantic scope of a close request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CloseScope {
    /// Close one application item.
    Item(ItemId),
    /// Close every item inside a container node (e.g. a `Tabs` group).
    Node(NodeId),
    /// Close every item inside a docking root (e.g. a contained floating frame).
    Root(RootId),
    /// Close an entire pop-out surface (and all of its content).
    Surface(SurfaceId),
}

/// One item awaiting host confirmation inside a [`ClosePlan`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CloseApprovalItem {
    /// Item to close upon approval.
    pub item: ItemId,
    /// Single-use token passed back to [`crate::Dockspace::resolve_close`].
    pub token: CloseToken,
}

/// Active close plan returned when one or more items require [`ClosePolicy::Confirm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosePlan {
    /// Unique identifier for this pending close plan.
    pub request_id: CloseRequestId,
    /// Original scope requested.
    pub scope: CloseScope,
    /// Items that require explicit [`CloseDecision::Approve`] or [`CloseDecision::Veto`].
    pub pending_items: Vec<CloseApprovalItem>,
}

/// Immediate outcome of requesting a close.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseOutcome {
    /// All target items were closed synchronously.
    Closed {
        /// Items permanently removed.
        items: Vec<ItemId>,
    },
    /// Policy disabled closing one or more target items; nothing was modified.
    Vetoed,
    /// One or more items require asynchronous host confirmation (e.g. "Save changes?" dialog).
    Pending(ClosePlan),
}

/// Host response for one [`CloseToken`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CloseDecision {
    /// Approve closing this item.
    Approve,
    /// Veto closing (cancels the entire pending close plan).
    Veto,
}

/// Result of resolving one [`CloseToken`] via [`crate::Dockspace::resolve_close`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloseResolution {
    /// Approval recorded, but sibling items in the same plan still await decisions.
    Waiting {
        /// Owning close plan identity.
        request_id: CloseRequestId,
        /// Number of tokens still pending.
        remaining: usize,
    },
    /// All tokens approved; surviving items were atomically closed.
    Completed {
        /// Owning close plan identity.
        request_id: CloseRequestId,
        /// Items actually removed (skips items already closed concurrently).
        closed_items: Vec<ItemId>,
        /// Surface retired if the scope was a pop-out surface.
        closed_surface: Option<SurfaceId>,
    },
    /// A token was vetoed; the entire plan was cancelled without closing any items.
    Cancelled {
        /// Cancelled close plan identity.
        request_id: CloseRequestId,
    },
    /// Token was already resolved, cancelled, or belonged to an already-deleted item.
    Stale,
}

#[derive(Clone, Debug)]
struct PendingPlan {
    id: CloseRequestId,
    scope: CloseScope,
    all_items: Vec<ItemId>,
    /// Exact item instance generation recorded when the close plan was created.
    item_generations: BTreeMap<ItemId, u64>,
    pending_tokens: BTreeMap<CloseToken, ItemId>,
    approved_items: BTreeSet<ItemId>,
}

/// Internal manager for pending close approval plans.
#[derive(Clone, Debug, Default)]
pub(crate) struct CloseManager {
    next_seq: u64,
    plans: BTreeMap<CloseRequestId, PendingPlan>,
    token_to_plan: BTreeMap<CloseToken, CloseRequestId>,
}

impl CloseManager {
    fn alloc_request_id(&mut self) -> CloseRequestId {
        self.next_seq = self.next_seq.saturating_add(1).max(1);
        CloseRequestId::new(self.next_seq)
    }

    fn alloc_token(&mut self) -> CloseToken {
        self.next_seq = self.next_seq.saturating_add(1).max(1);
        CloseToken::new(self.next_seq)
    }

    fn remove_plan(&mut self, plan_id: CloseRequestId) -> Option<PendingPlan> {
        let removed = self.plans.remove(&plan_id)?;
        for sibling_token in removed.pending_tokens.keys() {
            self.token_to_plan.remove(sibling_token);
        }
        Some(removed)
    }

    /// Evaluates policy for `scope` and either returns immediate items to close, veto, or creates a [`ClosePlan`].
    pub(crate) fn evaluate(
        &mut self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        scope: CloseScope,
    ) -> Result<EvaluatedClose, DockError> {
        let items = collect_scope_items(tree, scope)?;
        if items.is_empty() {
            return Ok(EvaluatedClose::Immediate { items });
        }
        let mut confirm_items = Vec::new();
        for &item in &items {
            match policy.effective_close(item) {
                ClosePolicy::Disabled => return Ok(EvaluatedClose::Vetoed),
                ClosePolicy::Confirm => confirm_items.push(item),
                ClosePolicy::Immediate => {}
            }
        }
        if confirm_items.is_empty() {
            return Ok(EvaluatedClose::Immediate { items });
        }

        let request_id = self.alloc_request_id();
        let mut pending_items = Vec::with_capacity(confirm_items.len());
        let mut pending_tokens = BTreeMap::new();
        let mut item_generations = BTreeMap::new();
        for &item in &items {
            if let Some(generation) = tree.item_generation(item) {
                item_generations.insert(item, generation);
            }
        }
        for item in confirm_items {
            let token = self.alloc_token();
            pending_items.push(CloseApprovalItem { item, token });
            pending_tokens.insert(token, item);
            self.token_to_plan.insert(token, request_id);
        }
        let approved_items: BTreeSet<ItemId> = items
            .iter()
            .copied()
            .filter(|i| !pending_tokens.values().any(|p| p == i))
            .collect();

        self.plans.insert(
            request_id,
            PendingPlan {
                id: request_id,
                scope,
                all_items: items,
                item_generations,
                pending_tokens,
                approved_items,
            },
        );

        Ok(EvaluatedClose::Pending(ClosePlan {
            request_id,
            scope,
            pending_items,
        }))
    }

    /// Resolves a single [`CloseToken`], re-verifying live item generations, scope membership,
    /// and current close policies before approving execution.
    pub(crate) fn resolve(
        &mut self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        token: CloseToken,
        decision: CloseDecision,
    ) -> ResolvedAction {
        let Some(plan_id) = self.token_to_plan.remove(&token) else {
            return ResolvedAction::Stale;
        };
        let Some(plan) = self.plans.get_mut(&plan_id) else {
            return ResolvedAction::Stale;
        };
        let Some(item) = plan.pending_tokens.remove(&token) else {
            return ResolvedAction::Stale;
        };

        // Verify the item instance targeted by this token still exists with the same generation
        // and still belongs to the plan's original scope.
        let expected_gen = plan.item_generations.get(&item).copied();
        let current_gen = tree.item_generation(item);
        let scope = plan.scope;
        let current_scope_items = collect_scope_items(tree, scope).ok();
        let token_still_valid = expected_gen.is_some()
            && current_gen == expected_gen
            && current_scope_items
                .as_ref()
                .is_some_and(|items| items.contains(&item));

        if !token_still_valid {
            let _ = self.remove_plan(plan_id);
            return ResolvedAction::Stale;
        }

        match decision {
            CloseDecision::Veto => {
                let _ = self.remove_plan(plan_id);
                ResolvedAction::Cancelled {
                    request_id: plan_id,
                }
            }
            CloseDecision::Approve => {
                plan.approved_items.insert(item);
                let remaining = plan.pending_tokens.len();
                if remaining > 0 {
                    ResolvedAction::Waiting {
                        request_id: plan_id,
                        remaining,
                    }
                } else {
                    let completed = self.remove_plan(plan_id).expect("plan exists");
                    let Some(live_scope_items) = current_scope_items else {
                        return ResolvedAction::Stale;
                    };
                    // Every surviving item currently in `scope` MUST have been part of this plan with
                    // the exact same instance generation, and must not now be Disabled or unapproved Confirm.
                    let mut validated_items = Vec::with_capacity(live_scope_items.len());
                    for &live_item in &live_scope_items {
                        let Some(&planned_gen) = completed.item_generations.get(&live_item) else {
                            // A brand-new item entered `scope` after the plan was created — invalidate!
                            return ResolvedAction::Stale;
                        };
                        if tree.item_generation(live_item) != Some(planned_gen) {
                            return ResolvedAction::Stale;
                        }
                        match policy.effective_close(live_item) {
                            ClosePolicy::Disabled => return ResolvedAction::Stale,
                            ClosePolicy::Confirm
                                if !completed.approved_items.contains(&live_item) =>
                            {
                                return ResolvedAction::Stale;
                            }
                            ClosePolicy::Confirm | ClosePolicy::Immediate => {}
                        }
                        validated_items.push(live_item);
                    }
                    // Preserve original plan order for surviving items in scope.
                    let live_set: BTreeSet<ItemId> = validated_items.into_iter().collect();
                    let ordered_items: Vec<ItemId> = completed
                        .all_items
                        .into_iter()
                        .filter(|id| live_set.contains(id))
                        .collect();
                    ResolvedAction::Execute {
                        request_id: completed.id,
                        scope: completed.scope,
                        items: ordered_items,
                    }
                }
            }
        }
    }

    /// Cancels all pending close plans (used on workspace layout reset).
    pub(crate) fn clear(&mut self) {
        self.plans.clear();
        self.token_to_plan.clear();
    }

    /// Returns whether any close plan is currently awaiting resolution.
    #[must_use]
    pub(crate) fn has_pending(&self) -> bool {
        !self.plans.is_empty()
    }
}

pub(crate) enum EvaluatedClose {
    Immediate { items: Vec<ItemId> },
    Vetoed,
    Pending(ClosePlan),
}

pub(crate) enum ResolvedAction {
    Waiting {
        request_id: CloseRequestId,
        remaining: usize,
    },
    Execute {
        request_id: CloseRequestId,
        scope: CloseScope,
        items: Vec<ItemId>,
    },
    Cancelled {
        request_id: CloseRequestId,
    },
    Stale,
}

fn collect_scope_items(tree: &WorkspaceTree, scope: CloseScope) -> Result<Vec<ItemId>, DockError> {
    let mut items = Vec::new();
    match scope {
        CloseScope::Item(item) => {
            if tree.item_location(item).is_none() {
                return Err(DockError::UnknownItem(item));
            }
            items.push(item);
        }
        CloseScope::Node(node) => {
            if !tree.nodes.contains_key(&node) {
                return Err(DockError::UnknownNode(node));
            }
            tree.collect_node_items(node, &mut items);
        }
        CloseScope::Root(root_id) => {
            let root = tree
                .roots
                .get(&root_id)
                .ok_or(DockError::UnknownRoot(root_id))?;
            tree.collect_node_items(root.node, &mut items);
        }
        CloseScope::Surface(surface_id) => {
            let surface = tree
                .surfaces
                .get(&surface_id)
                .ok_or(DockError::UnknownSurface(surface_id))?;
            for rid in WorkspaceTree::surface_roots(surface) {
                if let Some(root) = tree.roots.get(&rid) {
                    tree.collect_node_items(root.node, &mut items);
                }
            }
        }
    }
    Ok(items)
}
