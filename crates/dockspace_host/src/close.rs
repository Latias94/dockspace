//! Close authority and command delivery. The core owns all outstanding approvals.
use crate::session::{ExistingWindowSlot, ShutdownMode, SurfaceInstance, WindowSlotState};
use dockspace::{
    CloseDecision, CloseOutcome, ClosePlan, CloseRequestResult, CloseResolution, CloseScope,
    CloseToken, DockError, Dockspace, SurfaceCloseBatch, SurfaceCloseStart, SurfaceId,
};

/// Which windows participate in primary shutdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PopOutCloseBehavior {
    /// Commit every persistent surface atomically.
    CloseWithMain,
    /// Leave child windows alone.
    KeepIndependent,
}

/// Normal requests during primary shutdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseConflictPolicy {
    /// Freeze all new requests.
    BlockAll,
    /// Allow requests outside the batch.
    AllowDisjoint,
}

/// Whether application code may explicitly close the primary main root.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExplicitMainRootClosePolicy {
    /// Protect the main root.
    Forbid,
    /// Permit explicit requests subject to item policy.
    Allow,
}

/// Authority for one non-batch request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAuthority {
    /// Pointer or keyboard interaction.
    Interactive,
    /// Application API.
    Explicit,
}

/// Commands to issue after releasing the controller borrow.
#[derive(Debug, PartialEq, Eq)]
pub enum PrimaryCommand<H> {
    /// No primary window action.
    None,
    /// Cancel this native close, wake the host and prompt only the supplied new plans.
    CancelAndWake(Vec<ClosePlan>),
    /// Accept the original request and close the captured child and preview handles.
    Accept(Vec<H>),
    /// Close these children and send a new close request to the primary.
    Resume(Vec<H>),
}

/// Context captured before either starting or resolving a close.
#[derive(Debug)]
pub struct CloseContext<H = ()> {
    /// Adapter has rechecked every affected item's live permissions.
    pub allowed: bool,
    /// Real child and provisional viewport handles, captured before any commit.
    pub children: Vec<H>,
    /// Whether the original primary close callback is still on the stack.
    pub synchronous: bool,
}

/// Result of a synchronous or deferred decision.
#[derive(Debug)]
pub struct CloseReply<H> {
    /// Authoritative core result.
    pub resolution: CloseResolution,
    /// Action for the adapter.
    pub command: PrimaryCommand<H>,
}

/// Coordinates one primary batch and delegates all token bookkeeping to the core.
#[derive(Debug)]
pub struct CloseCoordinator {
    behavior: PopOutCloseBehavior,
    conflicts: CloseConflictPolicy,
    explicit: ExplicitMainRootClosePolicy,
    batch: Option<SurfaceCloseBatch>,
    shutdown: ShutdownMode,
}

impl CloseCoordinator {
    /// Configure the host's close contract.
    pub fn new(
        behavior: PopOutCloseBehavior,
        conflicts: CloseConflictPolicy,
        explicit: ExplicitMainRootClosePolicy,
    ) -> Self {
        Self {
            behavior,
            conflicts,
            explicit,
            batch: None,
            shutdown: ShutdownMode::Running,
        }
    }

    /// Accepted shutdown is sticky across installations.
    pub fn shutdown(&self) -> ShutdownMode {
        self.shutdown
    }

    /// Whether the adapter must suppress child opens and recovery on window loss.
    pub fn retiring_children(&self) -> bool {
        self.shutdown == ShutdownMode::Accepted
            && self.behavior == PopOutCloseBehavior::CloseWithMain
    }

    /// Record an exit already accepted by the application outside the primary close callback.
    pub fn accept_shutdown(&mut self, core: &mut Dockspace) {
        self.cancel_primary(core);
        self.shutdown = ShutdownMode::Accepted;
    }

    /// Stable ordered membership to preflight before obtaining a close context.
    pub fn primary_surfaces(&self, core: &Dockspace) -> Vec<SurfaceId> {
        let primary = core.primary_surface();
        let mut ids = vec![primary];
        if self.behavior == PopOutCloseBehavior::CloseWithMain {
            ids.extend(core.surfaces_iter().filter(|&id| id != primary));
        }
        ids
    }

    /// Cancel every outstanding plan owned by the unfinished batch, including on reinstall.
    pub fn cancel_primary(&mut self, core: &mut Dockspace) {
        if let Some(batch) = self.batch.take() {
            batch.cancel(core);
        }
    }

    /// Check at entry after changes to model or host policy.
    pub fn prune(&mut self, core: &mut Dockspace, allowed: bool) -> bool {
        if self
            .batch
            .as_ref()
            .is_some_and(|b| !allowed || !b.is_current(core, &self.primary_surfaces(core)))
        {
            self.cancel_primary(core);
            true
        } else {
            false
        }
    }

    /// Only a newly created plan needs callback delivery (see pending origin).
    pub fn request(
        &mut self,
        core: &mut Dockspace,
        scope: CloseScope,
        authority: CloseAuthority,
        allowed: bool,
    ) -> Result<CloseRequestResult, DockError> {
        self.prune(core, true);
        if !allowed
            || self.retiring_children()
            || self.batch.as_ref().is_some_and(|b| {
                self.conflicts == CloseConflictPolicy::BlockAll || b.contains_scope(core, scope)
            })
        {
            return Ok(CloseRequestResult {
                outcome: CloseOutcome::Vetoed,
                pending_origin: None,
            });
        }
        match authority {
            CloseAuthority::Interactive => core.request_interactive_close(scope),
            CloseAuthority::Explicit => {
                if self.explicit == ExplicitMainRootClosePolicy::Forbid
                    && core.main_root(core.primary_surface()).map(CloseScope::Root) == Some(scope)
                {
                    return Err(DockError::PolicyRejected("protected primary main root"));
                }
                core.can_close_for_shutdown(scope)?;
                core.request_close_detailed(scope)
            }
        }
    }

    /// All outstanding prompts, including disjoint requests while a primary batch is waiting.
    pub fn pending_plans(&self, core: &Dockspace) -> Vec<ClosePlan> {
        let mut plans = core.pending_close_plans();
        if let Some(batch) = &self.batch {
            plans.retain_mut(|plan| {
                plan.pending_items.retain(|a| !batch.is_approved(a.token));
                !plan.pending_items.is_empty()
            });
        }
        plans
    }

    /// Pending scope with staged approvals removed, including a disjoint ordinary plan.
    pub fn pending(&self, core: &Dockspace, scope: CloseScope) -> Option<ClosePlan> {
        let mut plan = core.pending_plan_for_scope(scope)?;
        if let Some(batch) = &self.batch {
            plan.pending_items.retain(|a| !batch.is_approved(a.token));
        }
        (!plan.pending_items.is_empty()).then_some(plan)
    }

    /// Check if a token still needs a decision, including staged batch approvals.
    pub fn awaiting(&self, core: &Dockspace, token: CloseToken) -> bool {
        core.scope_for_token(token).is_some()
            && !self.batch.as_ref().is_some_and(|b| b.is_approved(token))
    }

    /// Find the current delivery surface after docking back. Pass a live origin only.
    /// If delivery fails, resolve this token with a veto through the same coordinator.
    pub fn destination(
        &self,
        core: &Dockspace,
        token: CloseToken,
        origin: Option<SurfaceId>,
    ) -> Option<SurfaceId> {
        let scope = core.scope_for_token(token)?;
        let plan = self.pending(core, scope)?;
        let item = plan.pending_items.iter().find(|a| a.token == token)?.item;
        origin
            .filter(|&s| core.surfaces_iter().any(|id| s == id))
            .or_else(|| core.item_location(item).map(|l| l.surface))
    }

    /// Route a deferred confirmation to a ready window or cancel it if delivery is impossible.
    /// The adapter supplies only slots whose session and physical handles it has verified.
    pub fn route_or_veto<H>(
        &mut self,
        core: &mut Dockspace,
        token: CloseToken,
        origin: Option<SurfaceInstance>,
        ready: &[ExistingWindowSlot<H>],
    ) -> Option<SurfaceInstance> {
        if !self.awaiting(core, token) {
            return None;
        }
        let destination = self.destination(core, token, None);
        let live = |slot: &&ExistingWindowSlot<H>| {
            slot.state == WindowSlotState::Ready
                && slot.kind != dockspace::SurfaceKind::Provisional
                && core.surface_kind(slot.instance.0) == Some(slot.kind)
        };
        let slot = ready
            .iter()
            .filter(live)
            .find(|s| Some(s.instance) == origin)
            .or_else(|| {
                ready
                    .iter()
                    .filter(live)
                    .find(|s| Some(s.instance.0) == destination)
            });
        if let Some(slot) = slot {
            return Some(slot.instance);
        }
        self.resolve(
            core,
            token,
            CloseDecision::Veto,
            CloseContext::<()> {
                allowed: false,
                children: Vec::new(),
                synchronous: false,
            },
        );
        None
    }

    fn finish<H>(&mut self, mut ctx: CloseContext<H>) -> PrimaryCommand<H> {
        self.shutdown = ShutdownMode::Accepted;
        if self.behavior == PopOutCloseBehavior::KeepIndependent {
            ctx.children.clear();
        }
        if ctx.synchronous {
            PrimaryCommand::Accept(ctx.children)
        } else {
            PrimaryCommand::Resume(ctx.children)
        }
    }

    /// Invoke for every primary close attempt. Repeat cancellation while waiting.
    pub fn primary<H>(
        &mut self,
        core: &mut Dockspace,
        ctx: CloseContext<H>,
    ) -> Result<PrimaryCommand<H>, DockError> {
        if self.shutdown == ShutdownMode::Accepted {
            return Ok(PrimaryCommand::Accept(Vec::new()));
        }
        if self.prune(core, ctx.allowed) || self.batch.is_some() || !ctx.allowed {
            return Ok(PrimaryCommand::CancelAndWake(Vec::new()));
        }
        let surfaces = self.primary_surfaces(core);
        for &id in &surfaces {
            core.can_close_for_shutdown(CloseScope::Surface(id))?;
        }
        match core.begin_surface_close_batch(surfaces)? {
            SurfaceCloseStart::Immediate { .. } => Ok(self.finish(ctx)),
            SurfaceCloseStart::Pending { batch, new_plans } => {
                self.batch = Some(batch);
                Ok(PrimaryCommand::CancelAndWake(new_plans))
            }
        }
    }

    /// Resolve after rechecking the session, slot, handle and live permissions.
    /// An undeliverable confirmation must use a veto even when its origin has retired.
    pub fn resolve<H>(
        &mut self,
        core: &mut Dockspace,
        token: CloseToken,
        decision: CloseDecision,
        ctx: CloseContext<H>,
    ) -> CloseReply<H> {
        let mut command = PrimaryCommand::None;
        let resolution = if self.batch.as_ref().is_some_and(|b| b.owns_token(token)) {
            let expected = self.primary_surfaces(core);
            let batch = self.batch.as_mut().expect("owned token");
            if batch.is_approved(token) {
                return CloseReply {
                    resolution: CloseResolution::Stale,
                    command,
                };
            }
            let result = batch
                .resolve(core, &expected, token, decision, ctx.allowed)
                .unwrap_or(CloseResolution::Stale);
            match result {
                CloseResolution::Waiting { .. } => {
                    command = PrimaryCommand::CancelAndWake(Vec::new());
                }
                CloseResolution::Completed { .. } => {
                    self.batch = None;
                    command = self.finish(ctx);
                }
                CloseResolution::Cancelled { .. } | CloseResolution::Stale => self.batch = None,
            }
            result
        } else {
            let valid = ctx.allowed
                && core
                    .scope_for_token(token)
                    .is_some_and(|scope| core.can_close_for_shutdown(scope).is_ok());
            core.resolve_close(token, if valid { decision } else { CloseDecision::Veto })
        };
        CloseReply {
            resolution,
            command,
        }
    }
}
