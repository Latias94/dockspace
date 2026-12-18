//! Deferred asynchronous close approval plans and single-use tokens.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::num::NonZeroU64;
use std::sync::Arc;

use crate::error::DockError;
use crate::ids::{CloseRequestId, CloseToken, ItemId, NodeId, RootId, SurfaceId, TabKey};
use crate::policy::{ClosePolicy, DockPolicy};
use crate::tree::WorkspaceTree;

mod batch;

pub use batch::{SurfaceCloseBatch, SurfaceCloseStart};

/// Semantic scope of a close request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CloseScope {
    /// Close one application item.
    Item(ItemId),
    /// Close every item inside a container node (e.g. a `Tabs` group).
    Node(NodeId),
    /// Close every item inside a docking root (e.g. a contained floating frame).
    Root(RootId),
    /// Close all items on a surface, including its edge docks and floating roots.
    Surface(SurfaceId),
}

impl TabKey {
    /// Close the direct item or the full subtree of a layout tab.
    pub const fn close_scope(self) -> CloseScope {
        match self {
            Self::Item(item) => CloseScope::Item(item),
            Self::Layout(node) => CloseScope::Node(node),
        }
    }
}

impl From<TabKey> for CloseScope {
    fn from(key: TabKey) -> Self {
        key.close_scope()
    }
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

/// Result of resolving a token, a close plan, or a surface close batch.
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
    /// The plan was cancelled without closing any items.
    Cancelled {
        /// Cancelled close plan identity.
        request_id: CloseRequestId,
    },
    /// Token or its close plan is no longer valid for the current layout and policy.
    Stale,
}

#[derive(Clone, Debug)]
struct PendingPlan {
    // A staged transaction clones this handle; an independent plan gets a fresh allocation.
    instance: Arc<()>,
    id: CloseRequestId,
    scope: CloseScope,
    all_items: Vec<ItemId>,
    /// Exact item instance generation recorded when the close plan was created.
    item_generations: HashMap<ItemId, u64>,
    pending_tokens: BTreeMap<CloseToken, ItemId>,
    approved_items: HashSet<ItemId>,
    validated_epoch: Option<u64>,
}

impl PendingPlan {
    fn snapshot(&self) -> ClosePlan {
        ClosePlan {
            request_id: self.id,
            scope: self.scope,
            pending_items: self.approval_items().collect(),
        }
    }

    fn approval_items(&self) -> impl Iterator<Item = CloseApprovalItem> + '_ {
        self.pending_tokens
            .iter()
            .map(|(&token, &item)| CloseApprovalItem { item, token })
    }

    fn validated_items(
        &self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        items: &[ItemId],
    ) -> Option<HashSet<ItemId>> {
        let mut live = HashSet::with_capacity(items.len());
        live.extend(items.iter().copied());
        let mut pending = HashSet::with_capacity(self.pending_tokens.len());
        for &item in self.pending_tokens.values() {
            if !live.contains(&item) {
                return None;
            }
            pending.insert(item);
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

    fn live_items(&self, tree: &WorkspaceTree, policy: &DockPolicy) -> Option<HashSet<ItemId>> {
        self.validated_items(tree, policy, &collect_scope_items(tree, self.scope).ok()?)
    }
}

/// Internal manager for pending close approval plans.
#[derive(Clone, Debug, Default)]
pub(crate) struct CloseManager {
    next_seq: u64,
    /// Bumped whenever workspace topology, visibility, item generations, or policy may change.
    state_epoch: u64,
    /// Bumped on every `state_epoch` change or any pending close plan mutation.
    batch_epoch: u64,
    plans: BTreeMap<CloseRequestId, PendingPlan>,
    token_to_plan: HashMap<CloseToken, CloseRequestId>,
}

impl CloseManager {
    fn alloc_seq(&mut self) -> NonZeroU64 {
        let id = NonZeroU64::MIN.saturating_add(self.next_seq);
        self.next_seq = id.get();
        id
    }

    fn bump_state_epoch(&mut self) {
        self.state_epoch = self.state_epoch.wrapping_add(1);
        self.bump_batch_epoch();
    }

    fn bump_batch_epoch(&mut self) {
        self.batch_epoch = self.batch_epoch.wrapping_add(1);
    }

    pub(crate) const fn batch_epoch(&self) -> u64 {
        self.batch_epoch
    }

    pub(crate) fn invalidate_validation_cache(&mut self) {
        self.bump_state_epoch();
    }

    pub(crate) fn instance(&self, id: CloseRequestId) -> Option<&Arc<()>> {
        self.plans.get(&id).map(|plan| &plan.instance)
    }

    fn remove_plan(&mut self, plan_id: CloseRequestId) -> Option<PendingPlan> {
        let removed = self.plans.remove(&plan_id)?;
        for sibling_token in removed.pending_tokens.keys() {
            self.token_to_plan.remove(sibling_token);
        }
        self.bump_batch_epoch();
        Some(removed)
    }

    pub(crate) fn discard_stale(&mut self, tree: &WorkspaceTree, policy: &DockPolicy) {
        self.bump_state_epoch();
        let epoch = self.state_epoch;
        self.plans.retain(|_, plan| {
            if let Some(live) = plan.live_items(tree, policy) {
                // Surviving members keep their approvals; a returning member must be rechecked.
                plan.approved_items.retain(|item| live.contains(item));
                plan.validated_epoch = Some(epoch);
                return true;
            }
            for token in plan.pending_tokens.keys() {
                self.token_to_plan.remove(token);
            }
            false
        });
    }

    /// Evaluates policy and reuses a live plan with the same scope when one exists.
    pub(crate) fn evaluate(
        &mut self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        scope: CloseScope,
    ) -> Result<EvaluatedClose, DockError> {
        let items = collect_scope_items(tree, scope)?;
        if let Some(existing_id) = self
            .plans
            .values()
            .find(|plan| plan.scope == scope)
            .map(|plan| plan.id)
        {
            if let Some(existing) = self.plans.get_mut(&existing_id)
                && let Some(live) = existing.validated_items(tree, policy, &items)
            {
                existing.approved_items.retain(|item| live.contains(item));
                existing.validated_epoch = Some(self.state_epoch);
                return Ok(EvaluatedClose::Existing(existing.snapshot()));
            }
            self.remove_plan(existing_id);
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
            instance: Arc::new(()),
            id: request_id,
            scope,
            all_items: items,
            item_generations,
            pending_tokens,
            approved_items: HashSet::new(),
            validated_epoch: Some(self.state_epoch),
        };
        let snapshot = plan.snapshot();
        self.plans.insert(request_id, plan);
        self.bump_batch_epoch();
        Ok(EvaluatedClose::Pending(snapshot))
    }

    pub(crate) fn resolve_plan(
        &mut self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        request_id: CloseRequestId,
        decision: CloseDecision,
    ) -> ResolvedAction {
        if decision == CloseDecision::Veto {
            if !self.ensure_plan_valid(tree, policy, request_id) {
                return ResolvedAction::Stale;
            }
            return self.cancel_plan(request_id);
        }
        let Some(live_items) = self.validate_plan(tree, policy, request_id) else {
            return ResolvedAction::Stale;
        };
        self.finish_plan(request_id, CloseDecision::Approve, &live_items)
    }

    pub(crate) fn resolve_batch(
        &mut self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        decisions: &[(CloseToken, CloseDecision)],
    ) -> ResolvedAction {
        let Some(request_id) = self.batch_request_id(tree, policy, decisions) else {
            return ResolvedAction::Stale;
        };
        if decisions
            .iter()
            .any(|&(_, decision)| decision == CloseDecision::Veto)
        {
            if !self.ensure_plan_valid(tree, policy, request_id) {
                return ResolvedAction::Stale;
            }
            return self.cancel_plan(request_id);
        }
        if !self.ensure_plan_valid(tree, policy, request_id) {
            return ResolvedAction::Stale;
        }
        let Some(pending_len) = self.plans.get(&request_id).map(|p| p.pending_tokens.len()) else {
            return ResolvedAction::Stale;
        };
        if pending_len > decisions.len() {
            let Some(plan) = self.plans.get_mut(&request_id) else {
                return ResolvedAction::Stale;
            };
            for &(token, _) in decisions {
                if let Some(item) = plan.pending_tokens.remove(&token) {
                    self.token_to_plan.remove(&token);
                    plan.approved_items.insert(item);
                }
            }
            let remaining = plan.pending_tokens.len();
            self.bump_batch_epoch();
            if remaining > 0 {
                return ResolvedAction::Waiting {
                    request_id,
                    remaining,
                };
            }
        }
        let Some(live_items) = self.validate_plan(tree, policy, request_id) else {
            return ResolvedAction::Stale;
        };
        self.finish_plan(request_id, CloseDecision::Approve, &live_items)
    }

    fn batch_request_id(
        &mut self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        decisions: &[(CloseToken, CloseDecision)],
    ) -> Option<CloseRequestId> {
        if let [(token, _)] = decisions {
            return self.token_to_plan.get(token).copied();
        }

        let mut request_ids = HashSet::new();
        let mut tokens = HashSet::with_capacity(decisions.len());
        for &(token, _) in decisions {
            if let Some(&request_id) = self.token_to_plan.get(&token) {
                request_ids.insert(request_id);
                tokens.insert(token);
            }
        }
        if request_ids.len() == 1 && tokens.len() == decisions.len() {
            return request_ids.into_iter().next();
        }
        // A malformed batch may still reference plans invalidated by a direct policy edit.
        for request_id in request_ids {
            self.validate_plan(tree, policy, request_id);
        }
        None
    }

    fn ensure_plan_valid(
        &mut self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        request_id: CloseRequestId,
    ) -> bool {
        if self
            .plans
            .get(&request_id)
            .is_some_and(|plan| plan.validated_epoch == Some(self.state_epoch))
        {
            return true;
        }
        self.validate_plan(tree, policy, request_id).is_some()
    }

    fn validate_plan(
        &mut self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        request_id: CloseRequestId,
    ) -> Option<HashSet<ItemId>> {
        let live_items = self.plans.get(&request_id)?.live_items(tree, policy);
        if let Some(live) = live_items {
            if let Some(plan) = self.plans.get_mut(&request_id) {
                plan.approved_items.retain(|item| live.contains(item));
                plan.validated_epoch = Some(self.state_epoch);
            }
            Some(live)
        } else {
            self.remove_plan(request_id);
            None
        }
    }

    fn cancel_plan(&mut self, request_id: CloseRequestId) -> ResolvedAction {
        if self.remove_plan(request_id).is_some() {
            ResolvedAction::Cancelled { request_id }
        } else {
            ResolvedAction::Stale
        }
    }

    fn finish_plan(
        &mut self,
        request_id: CloseRequestId,
        decision: CloseDecision,
        live_items: &HashSet<ItemId>,
    ) -> ResolvedAction {
        let Some(completed) = self.remove_plan(request_id) else {
            return ResolvedAction::Stale;
        };
        if decision == CloseDecision::Veto {
            return ResolvedAction::Cancelled { request_id };
        }
        ResolvedAction::Execute {
            request_id,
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
            .is_some_and(|plan| {
                plan.validated_epoch == Some(self.state_epoch)
                    || plan.live_items(tree, policy).is_some()
            })
    }

    pub(crate) fn is_plan_valid(
        &self,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        snapshot: &ClosePlan,
    ) -> bool {
        self.plans.get(&snapshot.request_id).is_some_and(|plan| {
            plan.scope == snapshot.scope
                && plan
                    .approval_items()
                    .eq(snapshot.pending_items.iter().copied())
                && (plan.validated_epoch == Some(self.state_epoch)
                    || plan.live_items(tree, policy).is_some())
        })
    }

    pub(crate) fn live_plans<'a>(
        &'a self,
        tree: &'a WorkspaceTree,
        policy: &'a DockPolicy,
    ) -> impl Iterator<Item = ClosePlan> + 'a {
        let epoch = self.state_epoch;
        self.plans
            .values()
            .filter(move |plan| {
                plan.validated_epoch == Some(epoch) || plan.live_items(tree, policy).is_some()
            })
            .map(PendingPlan::snapshot)
    }

    /// Cancels all pending close plans (used on workspace layout reset).
    pub(crate) fn clear(&mut self) {
        self.plans.clear();
        self.token_to_plan.clear();
        self.bump_state_epoch();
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

pub(crate) fn collect_scope_items(
    tree: &WorkspaceTree,
    scope: CloseScope,
) -> Result<Vec<ItemId>, DockError> {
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
