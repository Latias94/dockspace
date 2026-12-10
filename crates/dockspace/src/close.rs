//! Deferred asynchronous close approval plans and single-use tokens.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;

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
    /// Token or its close plan is no longer valid for the current layout and policy.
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

impl PendingPlan {
    fn snapshot(&self) -> ClosePlan {
        ClosePlan {
            request_id: self.id,
            scope: self.scope,
            pending_items: self
                .pending_tokens
                .iter()
                .map(|(&token, &item)| CloseApprovalItem { item, token })
                .collect(),
        }
    }

    fn validated_items(
        &self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        items: &[ItemId],
    ) -> Option<BTreeSet<ItemId>> {
        let live: BTreeSet<_> = items.iter().copied().collect();
        let pending: BTreeSet<_> = self.pending_tokens.values().copied().collect();
        if !pending.is_subset(&live) {
            return None;
        }
        for &item in &live {
            if self.item_generations.get(&item).copied()? != tree.item_generation(item)? {
                return None;
            }
            match policy.effective_close(item) {
                ClosePolicy::Disabled => return None,
                ClosePolicy::Confirm
                    if !pending.contains(&item) && !self.approved_items.contains(&item) =>
                {
                    return None;
                }
                ClosePolicy::Confirm | ClosePolicy::Immediate => {}
            }
        }
        Some(live)
    }

    fn live_items(&self, tree: &WorkspaceTree, policy: &DockPolicy) -> Option<BTreeSet<ItemId>> {
        self.validated_items(tree, policy, &collect_scope_items(tree, self.scope).ok()?)
    }
}

/// Internal manager for pending close approval plans.
#[derive(Clone, Debug, Default)]
pub(crate) struct CloseManager {
    next_seq: u64,
    plans: BTreeMap<CloseRequestId, PendingPlan>,
    token_to_plan: BTreeMap<CloseToken, CloseRequestId>,
}

impl CloseManager {
    fn alloc_seq(&mut self) -> NonZeroU64 {
        let id = NonZeroU64::MIN.saturating_add(self.next_seq);
        self.next_seq = id.get();
        id
    }

    fn remove_plan(&mut self, plan_id: CloseRequestId) -> Option<PendingPlan> {
        let removed = self.plans.remove(&plan_id)?;
        for sibling_token in removed.pending_tokens.keys() {
            self.token_to_plan.remove(sibling_token);
        }
        Some(removed)
    }

    /// Evaluates policy and reuses a live plan with the same scope when one exists.
    pub(crate) fn evaluate(
        &mut self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        scope: CloseScope,
    ) -> Result<EvaluatedClose, DockError> {
        let items = collect_scope_items(tree, scope)?;
        if let Some(existing) = self.plans.values().find(|plan| plan.scope == scope) {
            if existing.validated_items(tree, policy, &items).is_some() {
                return Ok(EvaluatedClose::Existing(existing.snapshot()));
            }
            self.remove_plan(existing.id);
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

        let request_id = CloseRequestId::new(self.alloc_seq());
        let mut pending_tokens = BTreeMap::new();
        let item_generations = items
            .iter()
            .filter_map(|&item| {
                tree.item_generation(item)
                    .map(|generation| (item, generation))
            })
            .collect();
        for item in confirm_items {
            let token = CloseToken::new(self.alloc_seq());
            pending_tokens.insert(token, item);
            self.token_to_plan.insert(token, request_id);
        }
        let plan = PendingPlan {
            id: request_id,
            scope,
            all_items: items,
            item_generations,
            pending_tokens,
            approved_items: BTreeSet::new(),
        };
        let snapshot = plan.snapshot();
        self.plans.insert(request_id, plan);
        Ok(EvaluatedClose::Pending(snapshot))
    }

    /// Resolves one token after verifying current item generations, scope membership, and policy.
    pub(crate) fn resolve(
        &mut self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        token: CloseToken,
        decision: CloseDecision,
    ) -> ResolvedAction {
        let Some(&plan_id) = self.token_to_plan.get(&token) else {
            return ResolvedAction::Stale;
        };
        let Some(plan) = self.plans.get_mut(&plan_id) else {
            return ResolvedAction::Stale;
        };
        let Some(live_items) = plan.live_items(tree, policy) else {
            self.remove_plan(plan_id);
            return ResolvedAction::Stale;
        };
        if decision == CloseDecision::Veto {
            self.remove_plan(plan_id);
            return ResolvedAction::Cancelled {
                request_id: plan_id,
            };
        }
        let Some(item) = plan.pending_tokens.remove(&token) else {
            return ResolvedAction::Stale;
        };
        self.token_to_plan.remove(&token);
        plan.approved_items.insert(item);
        let remaining = plan.pending_tokens.len();
        if remaining > 0 {
            return ResolvedAction::Waiting {
                request_id: plan_id,
                remaining,
            };
        }
        let Some(completed) = self.remove_plan(plan_id) else {
            return ResolvedAction::Stale;
        };
        ResolvedAction::Execute {
            request_id: completed.id,
            scope: completed.scope,
            items: completed
                .all_items
                .into_iter()
                .filter(|item| live_items.contains(item))
                .collect(),
        }
    }

    pub(crate) fn is_token_valid(
        &self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        token: CloseToken,
    ) -> bool {
        self.token_to_plan
            .get(&token)
            .and_then(|id| self.plans.get(id))
            .is_some_and(|plan| plan.live_items(tree, policy).is_some())
    }

    pub(crate) fn live_plans<'a>(
        &'a self,
        tree: &'a WorkspaceTree,
        policy: &'a DockPolicy,
    ) -> impl Iterator<Item = ClosePlan> + 'a {
        self.plans
            .values()
            .filter_map(|plan| plan.live_items(tree, policy).map(|_| plan.snapshot()))
    }

    /// Cancels all pending close plans (used on workspace layout reset).
    pub(crate) fn clear(&mut self) {
        self.plans.clear();
        self.token_to_plan.clear();
    }
}

pub(crate) enum EvaluatedClose {
    Immediate { items: Vec<ItemId> },
    Vetoed,
    Pending(ClosePlan),
    Existing(ClosePlan),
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
