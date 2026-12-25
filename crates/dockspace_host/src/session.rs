//! Session boundaries and one-shot diffs over the adapter's own window slots.
use crate::close::CloseCoordinator;
use dockspace::{DockEffect, DockError, Dockspace, SurfaceId, SurfaceKind, WorkspaceInstanceId};
use std::collections::BTreeSet;

/// Monotonic installation number local to one host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostSession(u64);
impl HostSession {
    /// Advance even when installing the same controller.
    pub fn advance(&mut self) {
        self.0 = self.0.checked_add(1).expect("host session exhausted");
    }

    /// Numeric generation for diagnostics.
    pub const fn generation(self) -> u64 {
        self.0
    }
}

/// Logical surface and the adapter-issued lifetime of one physical window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SurfaceInstance(pub SurfaceId, pub u64);
/// Capture on deferred work and compare with the current installation and slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionStamp {
    /// Host installation.
    pub session: HostSession,
    /// Window lifetime.
    pub instance: SurfaceInstance,
}

impl SessionStamp {
    /// Validate both the callback identity and the adapter's handle.
    pub fn matches<H: PartialEq>(self, current: Self, handle: &H, current_handle: &H) -> bool {
        self == current && handle == current_handle
    }

    /// Final check immediately before removing an asynchronously closed primary.
    pub fn may_remove_primary<H: PartialEq>(
        self,
        current: Self,
        handle: &H,
        current_handle: &H,
        core: &Dockspace,
    ) -> bool {
        self.matches(current, handle, current_handle)
            && self.instance.0 == core.primary_surface()
            && core.is_empty()
            && core.surfaces_iter().count() == 1
    }
}

/// Constant-time detector for raw replacement and in-place resets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreBinding {
    /// Runtime controller identity.
    pub workspace: WorkspaceInstanceId,
    /// Successful reset count.
    pub reset_generation: u64,
}

impl CoreBinding {
    /// Sample at entry to a host operation.
    pub fn capture(core: &Dockspace) -> Self {
        Self {
            workspace: core.instance_id(),
            reset_generation: core.reset_generation(),
        }
    }
}

/// Lifecycle as reported by the window owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowSlotState {
    /// Creation is outstanding.
    Opening,
    /// A live handle can be rebound.
    Ready,
    /// Removal is outstanding.
    Closing,
}

/// A borrowed or copied slot. The payload can include a viewport ID and mount metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExistingWindowSlot<H = ()> {
    /// Window identity before reconciliation.
    pub instance: SurfaceInstance,
    /// Provisional ghosts must never be rebound.
    pub kind: SurfaceKind,
    /// Physical lifetime state.
    pub state: WindowSlotState,
    /// Adapter-owned handle or delivered effect snapshot.
    pub handle: H,
}

/// Why a slot cannot cross the installation boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetireReason {
    /// Transient drag preview.
    Ghost,
    /// Surface no longer exists.
    Vanished,
    /// Opening or closing callback belongs to the previous installation.
    InFlight,
    /// Another live slot already represents this surface.
    Duplicate,
    /// The host already accepted a cascading shutdown.
    Shutdown,
}

/// Accepted exit survives resets. Only a fresh host starts running again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShutdownMode {
    /// Unexpected window loss requires recovery.
    #[default]
    Running,
    /// Unexpected window loss must not resurrect a window.
    Accepted,
}

/// Apply all retirements before rebinding or opening. Preserve the primary mount separately.
#[derive(Debug)]
pub struct ReconcilePlan<H = ()> {
    /// Remove by old instance and handle, including when an ID is immediately reused.
    pub retire: Vec<(ExistingWindowSlot<H>, RetireReason)>,
    /// Ready survivors retain their physical handle and receive the new session stamp.
    pub rebind: Vec<ExistingWindowSlot<H>>,
    /// Create fresh instances in core order.
    pub open: Vec<SurfaceId>,
}

impl<H> ReconcilePlan<H> {
    /// Pass only delivered slots for custom effect hosts. Discard their undelivered queue.
    pub fn diff(core: &Dockspace, slots: impl IntoIterator<Item = ExistingWindowSlot<H>>) -> Self {
        let mut plan = Self {
            retire: Vec::new(),
            rebind: Vec::new(),
            open: Vec::new(),
        };
        let mut kept = BTreeSet::new();
        for slot in slots {
            let id = slot.instance.0;
            let reason = match slot.kind {
                SurfaceKind::Main => continue,
                SurfaceKind::Provisional => RetireReason::Ghost,
                SurfaceKind::PopOut if slot.state != WindowSlotState::Ready => {
                    RetireReason::InFlight
                }
                SurfaceKind::PopOut if core.surface_kind(id) != Some(SurfaceKind::PopOut) => {
                    RetireReason::Vanished
                }
                SurfaceKind::PopOut if !kept.insert(id) => RetireReason::Duplicate,
                SurfaceKind::PopOut => {
                    plan.rebind.push(slot);
                    continue;
                }
            };
            plan.retire.push((slot, reason));
        }
        plan.open.extend(
            core.surfaces_iter()
                .filter(|&s| s != core.primary_surface() && !kept.contains(&s)),
        );
        plan
    }
}

/// Last effects handed to a custom host. Retain the host's own mount, viewport ID,
/// primary role and provisional epoch in the associated slot payload.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeliveredWindow<'a, H> {
    /// Toolkit identity and mount data.
    pub mount: H,
    /// Last explicit title sent, if any.
    pub title: Option<&'a str>,
    /// Last item used to derive the default title.
    pub title_item: Option<dockspace::ItemId>,
    /// Last applied placement. Use None if a correction still needs to be sent.
    pub placement: Option<dockspace::ViewportPlacement>,
}

impl<H> ReconcilePlan<DeliveredWindow<'_, H>> {
    /// Replace undelivered effects with a diff against delivered slots, then append live
    /// focus requests. Call immediately after installation, before accepting new input.
    /// An absent model placement relinquishes the host's previous correction.
    pub fn rebuild_effects(&self, core: &mut Dockspace, queue: &mut Vec<DockEffect>) {
        let mut focus = core.drain_effects();
        retain_focus_effects(core, &mut focus);
        focus.retain(|effect| match *effect {
            DockEffect::FocusItem { surface, .. } | DockEffect::ActivateSurface { surface } => {
                surface == core.primary_surface()
                    || self.open.contains(&surface)
                    || self.rebind.iter().any(|slot| slot.instance.0 == surface)
            }
            _ => false,
        });
        queue.clear();
        let mut closed = BTreeSet::new();
        for (slot, _) in &self.retire {
            let surface = slot.instance.0;
            if !self.rebind.iter().any(|kept| kept.instance.0 == surface) && closed.insert(surface)
            {
                queue.push(DockEffect::CloseSurface { surface });
            }
        }
        core.emit_open_pop_out_effects();
        for effect in core.drain_effects() {
            let DockEffect::OpenSurface {
                surface,
                placement,
                title,
            } = effect
            else {
                continue;
            };
            if self.open.contains(&surface) {
                queue.push(DockEffect::OpenSurface {
                    surface,
                    placement,
                    title,
                });
            } else if let Some(slot) = self.rebind.iter().find(|s| s.instance.0 == surface) {
                let previous = &slot.handle;
                if previous.title != title.as_deref()
                    || (title.is_none() && previous.title_item != core.first_active_item(surface))
                {
                    queue.push(DockEffect::UpdateSurfaceTitle { surface, title });
                }
                if let Some(placement) = placement
                    && previous.placement != Some(placement)
                {
                    queue.push(DockEffect::UpdateSurfacePlacement { surface, placement });
                }
            }
        }
        queue.extend(focus);
    }
}

/// Keeps live focus requests when rebuilding the window effect queue after a reset.
pub fn retain_focus_effects(core: &Dockspace, effects: &mut Vec<DockEffect>) {
    effects.retain(|e| match *e {
        DockEffect::FocusItem { surface, item } => core
            .item_location(item)
            .is_some_and(|loc| loc.visible && loc.active && loc.surface == surface),
        DockEffect::ActivateSurface { surface } => core.surface_kind(surface).is_some(),
        _ => false,
    });
}

/// Installation state without any window registry.
#[derive(Debug)]
pub struct SessionState {
    primary: SurfaceId,
    binding: CoreBinding,
    session: HostSession,
}

impl SessionState {
    /// Bind the initial controller.
    pub fn new(core: &Dockspace) -> Self {
        Self {
            primary: core.primary_surface(),
            binding: CoreBinding::capture(core),
            session: HostSession::default(),
        }
    }

    /// Current installation.
    pub fn session(&self) -> HostSession {
        self.session
    }

    /// On a mismatch call install before accepting any callback.
    pub fn is_current(&self, core: &Dockspace) -> bool {
        self.binding == CoreBinding::capture(core)
    }

    /// Replace a controller atomically, returning the outgoing controller in the candidate slot.
    /// A mismatched primary leaves both controllers, the session and approvals untouched.
    pub fn replace<H>(
        &mut self,
        current: &mut Dockspace,
        candidate: &mut Dockspace,
        close: &mut CloseCoordinator,
        slots: impl IntoIterator<Item = ExistingWindowSlot<H>>,
    ) -> Result<ReconcilePlan<H>, DockError> {
        if candidate.primary_surface() != self.primary {
            return Err(DockError::InvalidLayout("primary surface mismatch"));
        }
        close.cancel_primary(current);
        std::mem::swap(current, candidate);
        self.install(current, close, slots)
    }

    /// Applies a workspace change atomically, then renews the session and reconciles windows.
    /// An error discards staged core changes and preserves pending approvals and the session.
    /// For raw replacement, validate the candidate's primary surface in the closure before
    /// assigning it. Reset and document loading already perform this check.
    ///
    /// When supplied, the delivered IDs restrict pop-out slots to windows the host has seen.
    /// Provisional previews are always retired. Rebuild queued effects separately.
    pub fn run_workspace_transition<S: Clone, R, E>(
        &mut self,
        core: &mut Dockspace,
        close: &mut CloseCoordinator,
        slots: &[ExistingWindowSlot<S>],
        delivered_pop_outs: Option<&[SurfaceId]>,
        apply: impl FnOnce(&mut Dockspace) -> Result<R, E>,
    ) -> Result<(R, ReconcilePlan<S>), E> {
        let result = core.try_transaction_with_error(apply)?;
        let delivered = slots.iter().filter(|slot| {
            slot.kind != SurfaceKind::PopOut
                || delivered_pop_outs.is_none_or(|ids| ids.contains(&slot.instance.0))
        });
        Ok((result, self.finish_install(core, close, delivered.cloned())))
    }

    /// Validate the incoming controller before replacing the old one. Always renew the session.
    /// Rebuild window effects separately so focus and activation survive the reset.
    pub fn install<H>(
        &mut self,
        core: &mut Dockspace,
        close: &mut CloseCoordinator,
        slots: impl IntoIterator<Item = ExistingWindowSlot<H>>,
    ) -> Result<ReconcilePlan<H>, DockError> {
        if core.primary_surface() != self.primary {
            return Err(DockError::InvalidLayout("primary surface mismatch"));
        }
        Ok(self.finish_install(core, close, slots))
    }

    fn finish_install<H>(
        &mut self,
        core: &mut Dockspace,
        close: &mut CloseCoordinator,
        slots: impl IntoIterator<Item = ExistingWindowSlot<H>>,
    ) -> ReconcilePlan<H> {
        close.cancel_primary(core);
        core.cancel_all_gestures();
        self.session.advance();
        self.binding = CoreBinding::capture(core);
        let mut plan = ReconcilePlan::diff(core, slots);
        if close.retiring_children() {
            plan.open.clear();
            plan.retire.extend(
                plan.rebind
                    .drain(..)
                    .map(|slot| (slot, RetireReason::Shutdown)),
            );
        }
        plan
    }
}
