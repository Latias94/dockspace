use std::{collections::BTreeMap, time::Duration};

use dockspace::{
    geometry::PhysicalRect,
    host::{NativeReportDigest, NativeWindowRetirementState},
    runtime::{
        DockspaceRuntimeError, DockspaceSession, HostFrameReport,
        native::{
            NativeCloseEffectAcknowledgement, NativeEffectOutbox, NativeEffectRequest,
            NativeHostErrorKind, NativeSurfaceBinding, NativeWindowBinding, NativeWindowFacts,
            NativeWorkAreaRoster,
        },
    },
};
use web_time::Instant;
use winit::window::{Window, WindowId};

use super::{NativeWindowRegistryError, NativeWindows, WindowPlacementError, request_outer_bounds};

/// Window resources and native lifecycle bookkeeping for one managed docking session.
///
/// `R` is an application-owned resource that can contain the winit window, a
/// renderer handle, or both. The application drives its event loop and frames,
/// executes effects, and reports the exact result of presenting each painted
/// output. The host does not infer renderer readiness or pointer authority.
///
/// Pass each committed frame to [`Self::accept_report`] in order. Use
/// [`Self::observe`] to record the complete inventory and work-area roster at
/// one event-loop boundary. After committing destruction observations, call
/// [`Self::drain_retirements`] and commit any resulting quiescence records.
#[derive(Debug)]
pub struct NativeWindowHost<R> {
    windows: NativeWindows<R>,
    // A committed root continuation keeps the same physical window and placement.
    initial_placements: BTreeMap<WindowId, InitialPlacement>,
    effects: NativeEffectOutbox<()>,
    retiring: BTreeMap<WindowId, NativeWindowRetirementState>,
    last_snapshot: Option<Snapshot>,
}

#[derive(Debug)]
struct InitialPlacement {
    bounds: PhysicalRect,
    retry: Option<PlacementRetry>,
}

enum PlacementAttempt {
    Pending,
    Finished(Result<(), WindowPlacementError>),
}

#[derive(Clone, Copy, Debug)]
struct PlacementRetry {
    deadline: Instant,
    delay: Duration,
}

impl InitialPlacement {
    fn attempt(
        &mut self,
        now: Instant,
        place: impl FnOnce(PhysicalRect) -> Option<Result<(), WindowPlacementError>>,
    ) -> PlacementAttempt {
        if self.retry.is_some_and(|retry| now < retry.deadline) {
            return PlacementAttempt::Pending;
        }
        match place(self.bounds) {
            None => {
                self.retry = None;
                PlacementAttempt::Pending
            }
            Some(Err(
                WindowPlacementError::GeometryChanged { .. }
                | WindowPlacementError::GeometryUnavailable { .. },
            )) => {
                let delay = self.retry.map_or(Duration::from_millis(32), |retry| {
                    (retry.delay * 2).min(Duration::from_millis(250))
                });
                self.retry = now
                    .checked_add(delay)
                    .map(|deadline| PlacementRetry { deadline, delay });
                PlacementAttempt::Pending
            }
            Some(result) => PlacementAttempt::Finished(result),
        }
    }
}

#[derive(Debug, PartialEq)]
struct Snapshot {
    windows: Vec<(NativeWindowBinding, NativeWindowFacts)>,
    work_areas: NativeWorkAreaRoster,
}

impl<R> Default for NativeWindowHost<R> {
    fn default() -> Self {
        Self {
            windows: NativeWindows::new(),
            initial_placements: BTreeMap::new(),
            effects: NativeEffectOutbox::default(),
            retiring: BTreeMap::new(),
            last_snapshot: None,
        }
    }
}

impl<R> NativeWindowHost<R> {
    /// Creates an empty host for one managed docking session.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the live resource registry for event routing and exact binding lookup.
    #[must_use]
    pub fn windows(&self) -> &NativeWindows<R> {
        &self.windows
    }

    /// Borrows the resource for an exact live binding.
    pub fn window_mut(&mut self, binding: NativeWindowBinding) -> Option<&mut R> {
        self.windows.get_mut(binding)
    }

    /// Visits live resources mutably in binding order.
    pub fn iter_mut(
        &mut self,
    ) -> impl ExactSizeIterator<Item = (NativeWindowBinding, WindowId, &mut R)> {
        self.windows.iter_mut()
    }

    /// Registers resources for an exact core binding and a physical winit window.
    ///
    /// Supply the requested initial outer bounds when the host must compensate
    /// window decorations after creation. Use `None` for an existing window
    /// whose placement is already established.
    ///
    /// # Errors
    ///
    /// Returns the registry conflict and original resource if the binding or
    /// window ID is already registered or still retiring.
    pub fn insert(
        &mut self,
        binding: impl Into<NativeWindowBinding>,
        id: WindowId,
        resource: R,
        initial_outer_bounds: Option<PhysicalRect>,
    ) -> Result<(), (NativeWindowRegistryError, R)> {
        let binding = binding.into();
        if self.retiring.contains_key(&id) {
            return Err((
                NativeWindowRegistryError::WindowAlreadyRegistered { window: id },
                resource,
            ));
        }
        if self
            .retiring
            .values()
            .any(|entry| entry.window() == binding)
        {
            return Err((
                NativeWindowRegistryError::BindingAlreadyRegistered { binding },
                resource,
            ));
        }
        self.windows
            .insert(binding, id, resource)
            .map_err(|error| (error.reason(), error.into_value()))?;
        if let Some(bounds) = initial_outer_bounds {
            self.initial_placements.insert(
                id,
                InitialPlacement {
                    bounds,
                    retry: None,
                },
            );
        }
        Ok(())
    }

    /// Tries to compensate initial decorations after window events.
    ///
    /// Call after initial configure events. `window` can return `None` while the
    /// application is unable to apply placement. A known hidden window defers
    /// placement. Backends with unknown visibility can still apply sizing.
    /// Transient geometry errors retain the bounds and pace subsequent attempts.
    /// Include [`Self::initial_placement_retry_deadline`] in the event loop's
    /// wake deadline and call [`Self::retry_initial_placements`] after waking.
    /// Use [`super::observe_window`] to sample subsequent actual geometry.
    ///
    /// # Errors
    ///
    /// Returns a permanent placement error and discards the pending placement.
    pub fn retry_initial_placement(
        &mut self,
        id: WindowId,
        window: impl FnOnce(&R) -> Option<&Window>,
    ) -> Result<(), WindowPlacementError> {
        self.retry_initial_placement_at(id, Instant::now(), |resource, bounds| {
            place_initial_window(id, window(resource)?, bounds)
        })?;
        Ok(())
    }

    /// Returns the earliest timed initial-placement retry for `ControlFlow::WaitUntil`.
    ///
    /// Recompute this deadline after servicing retries and merge it with other
    /// wake deadlines. An overdue retry can still be serviced on a later event.
    /// Retiring the window clears its deadline.
    #[must_use]
    pub fn initial_placement_retry_deadline(&self) -> Option<Instant> {
        self.initial_placements
            .values()
            .filter_map(|placement| placement.retry.map(|retry| retry.deadline))
            .min()
    }

    /// Services pending initial placements at an event-loop boundary.
    ///
    /// Call from `about_to_wait` after window events have been processed. This
    /// also retries windows that became visible or whose resource became ready
    /// without a redraw. Windows waiting for a resource or visibility have no
    /// timer and are checked again after subsequent events. Returns whether any
    /// placement request was dispatched.
    ///
    /// # Errors
    ///
    /// Discards the failing placement and returns its permanent error. Later
    /// windows remain pending for the next call.
    pub fn retry_initial_placements(
        &mut self,
        now: Instant,
        mut window: impl FnMut(&R) -> Option<&Window>,
    ) -> Result<bool, WindowPlacementError> {
        self.retry_initial_placements_at(now, |id, resource, bounds| {
            place_initial_window(id, window(resource)?, bounds)
        })
    }

    fn retry_initial_placements_at(
        &mut self,
        now: Instant,
        mut place: impl FnMut(WindowId, &R, PhysicalRect) -> Option<Result<(), WindowPlacementError>>,
    ) -> Result<bool, WindowPlacementError> {
        let mut result = Ok(false);
        self.initial_placements.retain(|&id, pending| {
            if result.is_err() {
                return true;
            }
            match pending.attempt(now, |bounds| {
                let resource = self.windows.get(self.windows.binding(id)?)?;
                place(id, resource, bounds)
            }) {
                PlacementAttempt::Pending => true,
                PlacementAttempt::Finished(dispatch) => {
                    result = dispatch.map(|()| true);
                    false
                }
            }
        });
        result
    }

    fn retry_initial_placement_at(
        &mut self,
        id: WindowId,
        now: Instant,
        place: impl FnOnce(&R, PhysicalRect) -> Option<Result<(), WindowPlacementError>>,
    ) -> Result<bool, WindowPlacementError> {
        let Some(pending) = self.initial_placements.get_mut(&id) else {
            return Ok(false);
        };
        let attempt = pending.attempt(now, |bounds| {
            let resource = self.windows.get(self.windows.binding(id)?)?;
            place(resource, bounds)
        });
        match attempt {
            PlacementAttempt::Pending => Ok(false),
            PlacementAttempt::Finished(result) => {
                self.initial_placements.remove(&id);
                result.map(|()| true)
            }
        }
    }

    /// Queues a committed report's effects and applies its root continuations.
    ///
    /// The digest retains close and repaint information for application policy.
    /// The returned detached placements require their own output and callback
    /// retirement before reporting binding quiescence. Any painted outputs
    /// remain in `report` for exact presentation settlement by the application.
    ///
    /// # Errors
    ///
    /// Returns a registry conflict if a committed root continuation cannot be
    /// applied. The entire batch of native effects remains queued on failure.
    pub fn accept_report(
        &mut self,
        report: &mut HostFrameReport,
    ) -> Result<(NativeReportDigest, Vec<NativeSurfaceBinding>), NativeWindowRegistryError> {
        let mut digest = NativeReportDigest::take_from(report);
        self.effects.enqueue(digest.take_effects());
        let retired = digest.apply_to_windows(&mut self.windows)?;
        Ok((digest, retired))
    }

    /// Takes the next exact native effect for synchronous dispatch.
    pub fn take_next_effect(&mut self) -> Option<NativeEffectRequest> {
        self.effects.take_next()
    }

    /// Returns whether the host has queued effects to dispatch.
    #[must_use]
    pub fn has_pending_effects(&self) -> bool {
        !self.effects.is_empty()
    }

    /// Records a changed complete snapshot and returns whether it was submitted.
    ///
    /// Withholds the entire snapshot while a retired window still awaits its
    /// `Destroyed` event. `observe` samples a live resource and receives whether
    /// its initial placement is pending. Supply only fresh effect acknowledgements
    /// and retain them until this method returns `Ok(true)`.
    ///
    /// # Errors
    ///
    /// Returns a sampling or session error. The last accepted snapshot stays
    /// cached and the current facts can be submitted again.
    pub fn observe<E: From<DockspaceRuntimeError>>(
        &mut self,
        session: &mut DockspaceSession,
        work_areas: NativeWorkAreaRoster,
        mut observe: impl FnMut(NativeWindowBinding, &mut R, bool) -> Result<NativeWindowFacts, E>,
    ) -> Result<bool, E> {
        if self.awaiting_destruction() {
            return Ok(false);
        }

        let mut windows = Vec::with_capacity(self.windows.len() + self.retiring.len());
        for (binding, id, resource) in self.windows.iter_mut() {
            let placement_pending = self.initial_placements.contains_key(&id);
            windows.push((binding, observe(binding, resource, placement_pending)?));
        }
        for entry in self.retiring.values() {
            if let Some(destruction) = entry.destruction_facts() {
                let binding = entry.window();
                let facts = if self
                    .last_snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.contains_destruction(binding))
                {
                    NativeWindowFacts::destroyed()
                } else {
                    destruction
                };
                windows.push((binding, facts));
            }
        }

        let mut snapshot = Snapshot {
            windows,
            work_areas,
        };
        if self.last_snapshot.as_ref() == Some(&snapshot) {
            return Ok(false);
        }
        session.report_managed_native_snapshot(
            snapshot.windows.iter().copied(),
            snapshot.work_areas.clone(),
        )?;
        for (_, facts) in &mut snapshot.windows {
            *facts = facts.without_effect_acknowledgements();
        }
        self.last_snapshot = Some(snapshot);
        Ok(true)
    }

    /// Begins retirement of an exact binding and returns its renderer resource.
    ///
    /// Detach any external renderer resources and release the native window
    /// owner to request closure. The later `Destroyed` event, output settlement,
    /// and callback sealing remain separate observations.
    pub fn retire_window(
        &mut self,
        session: &DockspaceSession,
        binding: NativeWindowBinding,
        close: Option<NativeCloseEffectAcknowledgement>,
    ) -> Option<R> {
        let (_, id, _) = self
            .windows
            .iter()
            .find(|(window, _, _)| *window == binding)?;
        let resource = self.windows.remove(binding)?;
        self.initial_placements.remove(&id);
        self.retiring.insert(
            id,
            NativeWindowRetirementState::from_session(session, binding, close),
        );
        Some(resource)
    }

    /// Records the first `Destroyed` event for a retiring winit window.
    ///
    /// Returns its exact binding so the caller can seal any remaining routes.
    pub fn record_destroyed(&mut self, id: WindowId) -> Option<NativeWindowBinding> {
        let entry = self.retiring.get_mut(&id)?;
        if entry.is_native_destroyed() {
            return None;
        }
        entry.mark_native_destroyed();
        Some(entry.window())
    }

    /// Records that every output for a retiring binding has permanently settled.
    pub fn mark_outputs_retired(&mut self, binding: NativeWindowBinding) {
        if let Some(entry) = self.retirement_mut(binding) {
            entry.mark_outputs_retired();
        }
    }

    /// Records that all callback routes for a retiring binding have been sealed.
    pub fn mark_callbacks_sealed(&mut self, binding: NativeWindowBinding) {
        if let Some(entry) = self.retirement_mut(binding) {
            entry.mark_callbacks_sealed();
        }
    }

    /// Returns whether any window still has physical or host retirement work.
    #[must_use]
    pub fn has_retiring_windows(&self) -> bool {
        !self.retiring.is_empty()
    }

    /// Returns the number of live and retiring native window owners.
    #[must_use]
    pub fn window_owner_count(&self) -> usize {
        self.windows.len() + self.retiring.len()
    }

    /// Records permanent quiescence after destruction, outputs and callbacks have retired.
    ///
    /// Waits for earlier native ingress and the complete destruction snapshot
    /// to commit. When ingress fills after partial progress, the host retains
    /// the unreported suffix. Commit the recorded prefix before retrying.
    ///
    /// # Errors
    ///
    /// Returns session errors, including input capacity if this call made no progress.
    pub fn drain_retirements(
        &mut self,
        session: &mut DockspaceSession,
    ) -> Result<(), DockspaceRuntimeError> {
        if session.has_pending_native_input() || self.awaiting_destruction() {
            return Ok(());
        }
        let Some(snapshot) = &mut self.last_snapshot else {
            return Ok(());
        };
        let mut progressed = false;
        let mut failure = None;
        self.retiring.retain(|_, entry| {
            if failure.is_some() || !snapshot.contains_destruction(entry.window()) {
                return true;
            }
            let remaining = entry.placements().len();
            let result = entry.report_quiescence_if_ready(session);
            progressed |= entry.placements().len() < remaining;
            match result {
                Ok(true) => {
                    snapshot
                        .windows
                        .retain(|(binding, _)| *binding != entry.window());
                    false
                }
                Ok(false) => true,
                Err(error) => {
                    failure = Some(error);
                    true
                }
            }
        });
        match failure {
            Some(error)
                if !(progressed
                    && error.native_kind() == Some(NativeHostErrorKind::InputCapacity)) =>
            {
                Err(error)
            }
            _ => Ok(()),
        }
    }

    fn awaiting_destruction(&self) -> bool {
        self.retiring
            .values()
            .any(|entry| !entry.is_native_destroyed())
    }

    fn retirement_mut(
        &mut self,
        binding: NativeWindowBinding,
    ) -> Option<&mut NativeWindowRetirementState> {
        self.retiring
            .values_mut()
            .find(|entry| entry.window() == binding)
    }
}

fn place_initial_window(
    id: WindowId,
    window: &Window,
    bounds: PhysicalRect,
) -> Option<Result<(), WindowPlacementError>> {
    if window.id() != id || window.is_visible() == Some(false) {
        return None;
    }
    Some(request_outer_bounds(window, bounds).map(|_| ()))
}

impl Snapshot {
    fn contains_destruction(&self, binding: NativeWindowBinding) -> bool {
        self.windows
            .contains(&(binding, NativeWindowFacts::destroyed()))
    }
}

#[cfg(test)]
mod tests;
