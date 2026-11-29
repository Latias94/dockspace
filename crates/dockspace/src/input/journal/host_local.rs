use std::sync::{Arc, Mutex, MutexGuard, Weak};

use thiserror::Error;

use super::{PointerEdgeSequence, PointerInputLease};

/// Affine producer ownership for one host-local pointer provider.
///
/// The provider lease remains copyable transport identity, while this value is
/// the sole producer-lifetime capability. A specialized host frame retains an
/// internal commit guard which advances this producer's watermark only when
/// the matching core candidate publishes. The producer cannot be drained while
/// that frame remains uncommitted.
#[derive(Debug)]
#[must_use = "a local pointer producer must be retained or drained"]
pub struct HostLocalPointerProvider {
    lease: PointerInputLease,
    state: Arc<Mutex<HostLocalPointerProducerState>>,
}

#[derive(Debug, PartialEq, Eq)]
struct HostLocalPointerProducerState {
    committed_through: PointerEdgeSequence,
    next_frame_attempt: u64,
    in_flight: Option<HostLocalPointerFrameAttempt>,
}

/// Weak core-side witness for one local producer lifetime.
///
/// A live producer, an in-flight frame guard, or a drain receipt retains the
/// strong state. Once all three disappear, the core can prove that no adapter
/// can submit another edge for this lease and may reclaim the abandoned lane.
#[derive(Debug, Clone)]
pub(crate) struct HostLocalPointerProducerMonitor {
    state: Weak<Mutex<HostLocalPointerProducerState>>,
}

impl HostLocalPointerProducerMonitor {
    pub(crate) fn is_abandoned(&self) -> bool {
        self.state.upgrade().is_none()
    }
}

impl PartialEq for HostLocalPointerProducerMonitor {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.state, &other.state)
    }
}

impl Eq for HostLocalPointerProducerMonitor {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HostLocalPointerFrameAttempt {
    id: u64,
    through: PointerEdgeSequence,
}

#[derive(Debug)]
pub(crate) struct HostLocalPointerFrameCommit {
    lease: PointerInputLease,
    state: Arc<Mutex<HostLocalPointerProducerState>>,
    attempt: HostLocalPointerFrameAttempt,
    finalized: bool,
}

impl HostLocalPointerProvider {
    pub(crate) fn new(lease: PointerInputLease, committed_through: PointerEdgeSequence) -> Self {
        Self::from_state(
            lease,
            Arc::new(Mutex::new(HostLocalPointerProducerState {
                committed_through,
                next_frame_attempt: 0,
                in_flight: None,
            })),
        )
    }

    fn from_state(
        lease: PointerInputLease,
        state: Arc<Mutex<HostLocalPointerProducerState>>,
    ) -> Self {
        Self { lease, state }
    }

    pub(crate) fn monitor(&self) -> HostLocalPointerProducerMonitor {
        HostLocalPointerProducerMonitor {
            state: Arc::downgrade(&self.state),
        }
    }

    /// Returns the exact core-minted provider lease used by pointer journals.
    #[must_use]
    pub const fn lease(&self) -> PointerInputLease {
        self.lease
    }

    /// Returns the final core-committed edge watermark known by this producer.
    #[must_use]
    pub fn committed_through(&self) -> PointerEdgeSequence {
        self.lock_state().committed_through
    }

    pub(crate) fn begin_frame_submission(
        &self,
        previous: PointerEdgeSequence,
        through: PointerEdgeSequence,
    ) -> Result<HostLocalPointerFrameCommit, HostLocalPointerProviderError> {
        let mut state = self.lock_state();
        if previous != state.committed_through {
            return Err(HostLocalPointerProviderError::CommittedWatermarkMismatch {
                lease: self.lease,
                committed_through: state.committed_through,
                submitted_previous: previous,
            });
        }
        if let Some(in_flight) = state.in_flight {
            return Err(HostLocalPointerProviderError::FrameSubmissionInFlight {
                lease: self.lease,
                attempt: in_flight.id,
            });
        }
        let id = state
            .next_frame_attempt
            .checked_add(1)
            .ok_or(HostLocalPointerProviderError::FrameAttemptExhausted { lease: self.lease })?;
        let attempt = HostLocalPointerFrameAttempt { id, through };
        state.next_frame_attempt = id;
        state.in_flight = Some(attempt);
        drop(state);
        Ok(HostLocalPointerFrameCommit {
            lease: self.lease,
            state: Arc::clone(&self.state),
            attempt,
            finalized: false,
        })
    }

    /// Stops this producer and freezes its exact final watermark.
    ///
    /// # Errors
    ///
    /// Returns the still-owned provider when one uncommitted host frame retains
    /// its producer lane.
    pub fn drain(self) -> Result<HostLocalPointerDrainReceipt, super::HostLocalPointerDrainError> {
        let (committed_through, in_flight) = {
            let state = self.lock_state();
            (state.committed_through, state.in_flight)
        };
        if let Some(in_flight) = in_flight {
            return Err(HostLocalPointerDrainError {
                lease: self.lease,
                attempt: in_flight.id,
                provider: self,
            });
        }
        let Self { lease, state } = self;
        Ok(HostLocalPointerDrainReceipt {
            lease,
            committed_through,
            state,
            consumed: false,
        })
    }

    #[cfg(test)]
    pub(super) fn clear_in_flight_for_test(&self) {
        self.lock_state().in_flight = None;
    }

    fn lock_state(&self) -> MutexGuard<'_, HostLocalPointerProducerState> {
        lock_host_local_pointer_state(&self.state)
    }
}

impl PartialEq for HostLocalPointerProvider {
    fn eq(&self, other: &Self) -> bool {
        self.lease == other.lease && Arc::ptr_eq(&self.state, &other.state)
    }
}

impl Eq for HostLocalPointerProvider {}

impl HostLocalPointerFrameCommit {
    pub(crate) fn lease(&self) -> PointerInputLease {
        self.lease
    }

    pub(crate) fn through(&self) -> PointerEdgeSequence {
        self.attempt.through
    }

    pub(crate) fn extend(
        &mut self,
        provider: &HostLocalPointerProvider,
        previous: PointerEdgeSequence,
        through: PointerEdgeSequence,
    ) -> Result<(), HostLocalPointerProviderError> {
        if provider.lease != self.lease || !Arc::ptr_eq(&provider.state, &self.state) {
            return Err(HostLocalPointerProviderError::FrameProviderMismatch {
                expected: self.lease,
                submitted: provider.lease,
            });
        }
        if previous != self.attempt.through {
            return Err(HostLocalPointerProviderError::FrameWatermarkMismatch {
                lease: self.lease,
                expected_previous: self.attempt.through,
                submitted_previous: previous,
            });
        }
        let mut state = lock_host_local_pointer_state(&self.state);
        if state.in_flight != Some(self.attempt) {
            return Err(HostLocalPointerProviderError::FrameSubmissionLost {
                lease: self.lease,
                attempt: self.attempt.id,
            });
        }
        self.attempt.through = through;
        state.in_flight = Some(self.attempt);
        Ok(())
    }

    /// Publishes one already validated core candidate while hiding the producer
    /// watermark behind the same lock.
    ///
    /// The closure must perform only the infallible destination swap. Concurrent
    /// producer readers remain blocked until both the core state and watermark
    /// name the same committed prefix.
    pub(crate) fn publish_with<T>(
        &mut self,
        publish_core: impl FnOnce() -> T,
    ) -> Result<T, HostLocalPointerProviderError> {
        let mut state = lock_host_local_pointer_state(&self.state);
        if state.in_flight != Some(self.attempt) {
            return Err(HostLocalPointerProviderError::FrameSubmissionLost {
                lease: self.lease,
                attempt: self.attempt.id,
            });
        }
        let published = publish_core();
        state.committed_through = self.attempt.through;
        state.in_flight = None;
        self.finalized = true;
        Ok(published)
    }
}

impl Drop for HostLocalPointerFrameCommit {
    fn drop(&mut self) {
        if self.finalized {
            return;
        }
        let mut state = lock_host_local_pointer_state(&self.state);
        if state.in_flight == Some(self.attempt) {
            state.in_flight = None;
        }
    }
}

fn lock_host_local_pointer_state(
    state: &Mutex<HostLocalPointerProducerState>,
) -> MutexGuard<'_, HostLocalPointerProducerState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Failed attempt to stop a producer while a host frame still owns its lane.
#[derive(Debug, Error)]
#[error("host-local pointer provider {lease:?} still has uncommitted host-frame attempt {attempt}")]
pub struct HostLocalPointerDrainError {
    lease: PointerInputLease,
    attempt: u64,
    provider: HostLocalPointerProvider,
}

impl HostLocalPointerDrainError {
    /// Returns the exact provider which remains live and retryable.
    #[must_use]
    pub fn into_provider(self) -> HostLocalPointerProvider {
        self.provider
    }
}

/// Affine proof that one host-local pointer producer has stopped.
///
/// The core consumes this proof only after the exact lease and final watermark
/// match its live pointer ledger. Failed retirement leaves the proof retryable;
/// an adapter may restore the producer with [`Self::into_provider`].
#[derive(Debug)]
#[must_use = "a drained host-local pointer producer must be retired or restored"]
pub struct HostLocalPointerDrainReceipt {
    lease: PointerInputLease,
    committed_through: PointerEdgeSequence,
    state: Arc<Mutex<HostLocalPointerProducerState>>,
    consumed: bool,
}

impl PartialEq for HostLocalPointerDrainReceipt {
    fn eq(&self, other: &Self) -> bool {
        self.lease == other.lease
            && self.committed_through == other.committed_through
            && self.consumed == other.consumed
            && Arc::ptr_eq(&self.state, &other.state)
    }
}

impl Eq for HostLocalPointerDrainReceipt {}

impl HostLocalPointerDrainReceipt {
    /// Returns the exact provider incarnation whose producer stopped.
    #[must_use]
    pub const fn lease(&self) -> PointerInputLease {
        self.lease
    }

    /// Returns the final edge watermark observed before producer shutdown.
    #[must_use]
    pub const fn committed_through(&self) -> PointerEdgeSequence {
        self.committed_through
    }

    /// Returns whether core consumed this proof at a successful retirement boundary.
    #[must_use]
    pub const fn is_consumed(&self) -> bool {
        self.consumed
    }

    /// Restores producer ownership after a rejected retirement attempt.
    ///
    /// # Errors
    ///
    /// Returns an error after core has already consumed the proof.
    pub fn into_provider(self) -> Result<HostLocalPointerProvider, HostLocalPointerProviderError> {
        if self.consumed {
            return Err(HostLocalPointerProviderError::DrainReceiptConsumed { lease: self.lease });
        }
        Ok(HostLocalPointerProvider::from_state(self.lease, self.state))
    }

    pub(crate) fn consume(&mut self) -> bool {
        if self.consumed {
            false
        } else {
            self.consumed = true;
            true
        }
    }
}

/// Result of atomically retiring one drained host-local pointer producer.
///
/// Surface-local retirement cannot delegate platform effects or focus work to
/// the renderer. The core therefore exposes only its authority disposition and
/// the exact local invalidation requirements after cancelling local state.
#[derive(Debug, Clone, PartialEq)]
#[must_use = "host-local retirement authority and repaint work must be handled"]
pub struct HostLocalPointerRetirementOutcome {
    disposition: super::HostLocalPointerRetirementDisposition,
    interaction_changed: bool,
    repaint_required: bool,
    interaction_events: Vec<crate::interaction::InteractionEvent>,
}

impl HostLocalPointerRetirementOutcome {
    pub(crate) fn retired_active(
        interaction_events: Vec<crate::interaction::InteractionEvent>,
    ) -> Self {
        Self {
            disposition: HostLocalPointerRetirementDisposition::RetiredActive,
            interaction_changed: !interaction_events.is_empty(),
            repaint_required: true,
            interaction_events,
        }
    }

    pub(crate) const fn compacted_previously_retired() -> Self {
        Self {
            disposition: HostLocalPointerRetirementDisposition::CompactedPreviouslyRetired,
            interaction_changed: false,
            repaint_required: false,
            interaction_events: Vec::new(),
        }
    }

    /// Returns whether this call retired live authority or only compacted an
    /// already retired provider tombstone.
    #[must_use]
    #[cfg(test)]
    pub const fn disposition(&self) -> HostLocalPointerRetirementDisposition {
        self.disposition
    }

    /// Returns whether retirement changed the active interaction state.
    #[must_use]
    pub const fn interaction_changed(&self) -> bool {
        self.interaction_changed
    }

    /// Returns whether the owning host must repaint.
    #[must_use]
    pub const fn repaint_required(&self) -> bool {
        self.repaint_required
    }

    /// Returns the events published by this exact retirement boundary.
    pub fn interaction_events(&self) -> &[crate::interaction::InteractionEvent] {
        &self.interaction_events
    }
}

/// Authority disposition published by host-local producer settlement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostLocalPointerRetirementDisposition {
    /// The receipt retired the currently active provider authority.
    RetiredActive,
    /// Core had already retired the provider and this call only compacted its tombstone.
    CompactedPreviouslyRetired,
}

/// Failure in the affine host-local pointer producer lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum HostLocalPointerProviderError {
    /// A new frame did not begin at the producer's committed watermark.
    #[error(
        "host-local pointer provider {lease:?} is committed through {committed_through}, but the frame begins at {submitted_previous}"
    )]
    CommittedWatermarkMismatch {
        /// Exact producer whose frame interval was invalid.
        lease: PointerInputLease,
        /// Latest watermark published by the core for this producer.
        committed_through: PointerEdgeSequence,
        /// Frame interval lower bound supplied by the adapter.
        submitted_previous: PointerEdgeSequence,
    },
    /// Another unresolved host frame already owns this producer lane.
    #[error(
        "host-local pointer provider {lease:?} already has host-frame attempt {attempt} in flight"
    )]
    FrameSubmissionInFlight {
        /// Exact producer already retained by another frame.
        lease: PointerInputLease,
        /// Private diagnostic identity of the unresolved frame attempt.
        attempt: u64,
    },
    /// The producer cannot mint another private frame-attempt identity.
    #[error("host-local pointer provider {lease:?} exhausted its frame-attempt identity")]
    FrameAttemptExhausted {
        /// Exact producer whose private attempt identity exhausted.
        lease: PointerInputLease,
    },
    /// A frame attempted to extend a different producer.
    #[error(
        "host-local pointer frame belongs to {expected:?}, but received producer {submitted:?}"
    )]
    FrameProviderMismatch {
        /// Producer retained by the existing frame guard.
        expected: PointerInputLease,
        /// Different producer supplied by the later segment.
        submitted: PointerInputLease,
    },
    /// A later frame segment did not continue the staged producer interval.
    #[error(
        "host-local pointer provider {lease:?} frame continues from {submitted_previous}, expected {expected_previous}"
    )]
    FrameWatermarkMismatch {
        /// Exact producer whose segment interval was discontinuous.
        lease: PointerInputLease,
        /// Final watermark retained by the preceding segment.
        expected_previous: PointerEdgeSequence,
        /// Lower bound supplied by the later segment.
        submitted_previous: PointerEdgeSequence,
    },
    /// The producer no longer retains the exact staged frame attempt.
    #[error("host-local pointer provider {lease:?} lost staged host-frame attempt {attempt}")]
    FrameSubmissionLost {
        /// Exact producer whose staged guard disappeared.
        lease: PointerInputLease,
        /// Private diagnostic identity of the missing frame attempt.
        attempt: u64,
    },
    /// A consumed drain proof cannot recreate its predecessor producer.
    #[error("host-local pointer drain receipt for {lease:?} was already consumed")]
    DrainReceiptConsumed {
        /// Exact producer lease named by the consumed proof.
        lease: PointerInputLease,
    },
}

impl HostLocalPointerProviderError {
    pub(crate) const fn runtime_error_kind(&self) -> crate::runtime::DockspaceErrorKind {
        use crate::runtime::DockspaceErrorKind;

        match self {
            Self::FrameAttemptExhausted { .. } | Self::FrameSubmissionLost { .. } => {
                DockspaceErrorKind::Internal
            }
            Self::FrameSubmissionInFlight { .. } | Self::DrainReceiptConsumed { .. } => {
                DockspaceErrorKind::OperationConflict
            }
            Self::CommittedWatermarkMismatch { .. }
            | Self::FrameProviderMismatch { .. }
            | Self::FrameWatermarkMismatch { .. } => DockspaceErrorKind::HostProtocol,
        }
    }
}
