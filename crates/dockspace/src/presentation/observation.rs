//! Core-owned observation of actual presentation output.
//!
//! A [`SurfacePresentationOutputTicket`] identifies semantic scene output. It
//! does not prove that a renderer presented any particular paint pass. This
//! module owns the second identity domain: host leases, render streams, and
//! concrete emissions. Hosts may only report progress for keys the core
//! emitted to that exact stream.

mod authority;
mod emission;
mod retention;
mod settlement;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use thiserror::Error;

#[cfg(test)]
use crate::engine::resources::PresentationHostRetentionManifest;
use crate::ids::{EngineAuthorityDomainId, ReducerTickId, SurfaceId};
#[cfg(test)]
use crate::input::intent::Authority;
use crate::platform::viewport::ViewportBinding;
use crate::presentation::scene::SurfacePlanScene;

pub(crate) use self::authority::{
    NativeStagingOwner, PresentationAuthorityRejection, PresentationOutputSerial,
};
pub use self::authority::{
    NativeStagingResourceDescriptor, NativeStagingResourceId, PresentedSurfaceAuthority,
    SurfacePresentationOutputTicket,
};
pub(crate) use self::emission::PresentationStreamAdmission;
pub use self::emission::{
    HostInteractionPresentation, HostPresentationContinuation, HostPresentationEmission,
    HostPresentationEmissionRequest, HostPresentationOutput, HostPresentationOutputPayload,
};
use self::retention::RetiredPresentationHostRanges;
pub(crate) use self::settlement::PresentationObservationReduction;
pub use self::settlement::{
    HostPresentationCaptureGeneration, HostPresentationObservation,
    HostPresentationObservationEntry, HostPresentationObservationOutcome, HostPresentationProgress,
    HostPresentationStreamObservation, PresentationStreamQuiescence,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
struct PresentationHostSerial(u64);

impl PresentationHostSerial {
    fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
struct PresentationStreamSerial(u64);

impl PresentationStreamSerial {
    fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

/// Opaque core-minted lease for one independent presentation host.
///
/// A host lease is deliberately distinct from a UI framework context or a
/// native window. One host may own multiple streams over its lifetime, and a
/// stream may outlive its logical surface while delayed presentation facts are
/// settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PresentationHostLease {
    authority_domain: EngineAuthorityDomainId,
    serial: PresentationHostSerial,
}

/// Why one presentation runtime permanently relinquished its host lease.
///
/// Retirement is a terminal lifecycle fact. It is deliberately distinct from
/// an observation that no output was presented: destruction proves that the
/// host can never emit or settle another output, not what happened to any
/// particular pending frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PresentationHostRetirementReason {
    /// The complete renderer or native runtime was destroyed.
    RuntimeDestroyed,
    /// The adapter detached this host from the engine while remaining alive.
    AdapterDetached,
    /// The owner performed an orderly explicit shutdown.
    ExplicitShutdown,
}

/// Durable terminal record retained for a retired presentation host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PresentationHostRetirementTombstone {
    retired_at: ReducerTickId,
    reason: PresentationHostRetirementReason,
}

impl PresentationHostRetirementTombstone {
    /// Returns the exact reducer boundary which retired the host.
    #[must_use]
    pub const fn retired_at(self) -> ReducerTickId {
        self.retired_at
    }

    /// Returns the terminal lifecycle reason recorded by the owner.
    #[must_use]
    pub const fn reason(self) -> PresentationHostRetirementReason {
        self.reason
    }
}

impl PresentationHostLease {
    pub(crate) const fn authority_domain(self) -> EngineAuthorityDomainId {
        self.authority_domain
    }
}

/// Opaque core-minted identity of one renderer presentation stream.
///
/// A stream is bound to one host lease, logical surface, and exact endpoint
/// incarnation. It cannot be recreated by a host from a surface identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostPresentationStreamId {
    authority_domain: EngineAuthorityDomainId,
    serial: PresentationStreamSerial,
}

/// Affine renderer acknowledgement that one retiring stream is externally quiescent.
/// Opaque core-minted identity of one actual presentation emission.
///
/// Keys are stream-local and strictly monotonic. The host may retain and later
/// report a key, but cannot construct or advance one itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostFrameKey {
    stream: HostPresentationStreamId,
    ordinal: u64,
}

impl HostFrameKey {
    /// Returns the sole stream that emitted this key.
    #[must_use]
    pub const fn stream(self) -> HostPresentationStreamId {
        self.stream
    }

    #[cfg(test)]
    pub(crate) const fn ordinal_for_test(self) -> u64 {
        self.ordinal
    }
}

/// Provider-captured monotonic generation for observations of one stream.
/// Exact endpoint associated with a core-owned presentation stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HostPresentationEndpoint {
    /// The logical surface was headless when its output was emitted.
    Headless,
    /// The output was emitted for this exact native viewport binding.
    Native(ViewportBinding),
}

/// Typed non-fatal rejection of one stream observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPresentationObservationRejection {
    /// The provider capture generation did not strictly advance.
    CaptureGenerationNotIncreasing {
        /// Previously accepted capture generation.
        previous: HostPresentationCaptureGeneration,
        /// Submitted capture generation.
        submitted: HostPresentationCaptureGeneration,
    },
    /// The terminal watermark belongs to another stream.
    SettlementFromDifferentStream {
        /// Stream expected by the batch entry.
        expected: HostPresentationStreamId,
        /// Stream embedded in the submitted watermark.
        submitted: HostPresentationStreamId,
    },
    /// The terminal watermark did not strictly advance beyond the last one.
    SettlementNotIncreasing {
        /// Previously settled watermark.
        previous: HostFrameKey,
        /// Submitted terminal watermark.
        submitted: HostFrameKey,
    },
    /// The terminal watermark was never emitted or was already settled.
    SettlementNotPending {
        /// Submitted terminal watermark.
        submitted: HostFrameKey,
    },
    /// The known-presented key belongs to another stream.
    PresentedFromDifferentStream {
        /// Stream expected by the batch entry.
        expected: HostPresentationStreamId,
        /// Stream embedded in the submitted key.
        submitted: HostPresentationStreamId,
    },
    /// The known-presented key is outside the newly retired watermark range.
    PresentedOutsideRetirementRange {
        /// Submitted known-presented key.
        presented: HostFrameKey,
        /// Submitted terminal watermark.
        settled_through: HostFrameKey,
    },
    /// The known-presented key was never emitted or was already settled.
    PresentedNotPending {
        /// Submitted known-presented key.
        presented: HostFrameKey,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PresentationStreamLifecycle {
    Active,
    Retiring(PresentationStreamRetirementCause),
    Terminated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PresentationStreamRetirementCause {
    EndpointSuperseded,
    SurfaceRemoved,
    EndpointQuiesced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PresentationHostLifecycle {
    Live,
    #[allow(
        dead_code,
        reason = "Retained internal protocol case is matched by the shared reducer and exercised by protocol tests"
    )]
    Retired(PresentationHostRetirementTombstone),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PresentationHostState {
    lifecycle: PresentationHostLifecycle,
    streams: BTreeSet<HostPresentationStreamId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PresentationHostRetirementStatus {
    Live,
    Detailed(PresentationHostRetirementTombstone),
    Compacted,
}

#[derive(Debug, Clone, PartialEq)]
struct PresentationStreamState {
    host: PresentationHostLease,
    surface: SurfaceId,
    endpoint: HostPresentationEndpoint,
    lifecycle: PresentationStreamLifecycle,
    next_output_ordinal: u64,
    last_capture_generation: Option<HostPresentationCaptureGeneration>,
    settled_through: Option<HostFrameKey>,
    pending: BTreeMap<HostFrameKey, PendingPresentationScene>,
}

/// An admitted emission keeps the immutable scene required by its later result.
/// Retirement of this entry releases that ownership; a promoted scene is then
/// retained by the surface's existing actual-presentation owner.
#[derive(Debug, Clone, PartialEq)]
struct PendingPresentationScene {
    payload: HostPresentationOutputPayload,
    scene: Option<Arc<SurfacePlanScene>>,
}

/// Internal candidate that may grant scene interaction authority after the
/// ledger has accepted a valid final-presentation observation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PresentationPromotionCandidate {
    stream: HostPresentationStreamId,
    key: HostFrameKey,
    surface: SurfaceId,
    endpoint: HostPresentationEndpoint,
    payload: HostPresentationOutputPayload,
    scene: Option<Arc<SurfacePlanScene>>,
}

impl PresentationPromotionCandidate {
    pub(crate) const fn stream(&self) -> HostPresentationStreamId {
        self.stream
    }

    pub(crate) const fn key(&self) -> HostFrameKey {
        self.key
    }

    pub(crate) const fn endpoint(&self) -> HostPresentationEndpoint {
        self.endpoint
    }

    pub(crate) const fn payload(&self) -> HostPresentationOutputPayload {
        self.payload
    }

    pub(crate) fn scene(&self) -> Option<&SurfacePlanScene> {
        self.scene.as_deref()
    }
}

/// Internal exact-set result of retiring one live presentation host.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg(test)]
pub(crate) struct PresentationHostRetirement {
    host: PresentationHostLease,
    tombstone: PresentationHostRetirementTombstone,
    streams: BTreeSet<HostPresentationStreamId>,
    retired_outputs: BTreeSet<HostFrameKey>,
    released_active_surfaces: BTreeSet<SurfaceId>,
}

#[cfg(test)]
impl PresentationHostRetirement {
    #[cfg(test)]
    pub(crate) const fn host(&self) -> PresentationHostLease {
        self.host
    }

    #[cfg(test)]
    pub(crate) const fn tombstone(&self) -> PresentationHostRetirementTombstone {
        self.tombstone
    }

    #[cfg(test)]
    pub(crate) const fn streams(&self) -> &BTreeSet<HostPresentationStreamId> {
        &self.streams
    }

    #[cfg(test)]
    pub(crate) const fn retired_outputs(&self) -> &BTreeSet<HostFrameKey> {
        &self.retired_outputs
    }

    #[cfg(test)]
    pub(crate) const fn released_active_surfaces(&self) -> &BTreeSet<SurfaceId> {
        &self.released_active_surfaces
    }

    #[cfg(test)]
    pub(crate) fn retired_output_count(&self) -> usize {
        self.retired_outputs.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum PresentationLedgerError {
    #[error("presentation host lease serial is exhausted")]
    HostLeaseExhausted,
    #[error("presentation stream serial is exhausted")]
    StreamIdExhausted,
    #[error("presentation output ordinal is exhausted for stream {stream:?}")]
    OutputOrdinalExhausted { stream: HostPresentationStreamId },
    #[error("presentation host lease is not registered in this engine domain")]
    UnknownHostLease,
    #[error("presentation host {host:?} was retired at reducer tick {retired_at:?} ({reason:?})")]
    HostRetired {
        host: PresentationHostLease,
        retired_at: ReducerTickId,
        reason: PresentationHostRetirementReason,
    },
    #[error(
        "presentation host {host:?} was retired and its detailed terminal record was compacted"
    )]
    HostRetiredCompacted { host: PresentationHostLease },
    #[error("live presentation host {host:?} cannot be compacted")]
    HostNotRetiredForCompaction { host: PresentationHostLease },
    #[error("presentation host {host:?} cannot compact non-terminal stream {stream:?}")]
    HostCompactionStreamNotTerminated {
        host: PresentationHostLease,
        stream: HostPresentationStreamId,
    },
    #[error("presentation host {host:?} cannot compact stream {stream:?} with pending outputs")]
    HostCompactionStreamHasPendingOutputs {
        host: PresentationHostLease,
        stream: HostPresentationStreamId,
    },
    #[error(
        "presentation host {host:?} cannot compact stream {stream:?} while it owns surface {surface}"
    )]
    HostCompactionStreamOwnsSurface {
        host: PresentationHostLease,
        stream: HostPresentationStreamId,
        surface: SurfaceId,
    },
    #[error("presentation stream {stream:?} is not registered in this engine domain")]
    UnknownStream { stream: HostPresentationStreamId },
    #[error("presentation stream {stream:?} belongs to host {actual:?}, not {expected:?}")]
    StreamHostMismatch {
        expected: PresentationHostLease,
        actual: PresentationHostLease,
        stream: HostPresentationStreamId,
    },
    #[error("presentation stream {stream:?} is not retiring")]
    StreamNotRetiring { stream: HostPresentationStreamId },
    #[error("presentation stream {stream:?} still has pending outputs")]
    StreamHasPendingOutputs { stream: HostPresentationStreamId },
    #[error(
        "presentation host {host:?} cannot quiesce stream {stream:?} because surface {surface} is not owned by a same-host successor"
    )]
    StreamQuiescenceRequiresSameHostSuccessor {
        host: PresentationHostLease,
        stream: HostPresentationStreamId,
        surface: SurfaceId,
    },
    #[error("presentation stream {stream:?} remains retained by core authority")]
    StreamQuiescenceStillRetained { stream: HostPresentationStreamId },
    #[error(
        "surface-removed presentation stream {stream:?} unexpectedly regained active ownership of surface {surface}"
    )]
    SurfaceRemovedStreamRegainedOwnership {
        stream: HostPresentationStreamId,
        surface: SurfaceId,
    },
    #[error(
        "active presentation owner {stream:?} is inconsistent with surface {surface} during roster retirement"
    )]
    ActiveSurfaceOwnerInvariant {
        stream: HostPresentationStreamId,
        surface: SurfaceId,
    },
    #[error(
        "superseded presentation host {host:?} cannot emit surface {surface} while stream {active_stream:?} is active"
    )]
    SupersededHostCannotEmit {
        host: PresentationHostLease,
        surface: SurfaceId,
        active_stream: HostPresentationStreamId,
    },
    #[error(
        "presentation host cannot reuse retired endpoint {endpoint:?} for surface {surface}; stream {stream:?} owns that retired endpoint"
    )]
    RetiredEndpointCannotEmit {
        surface: SurfaceId,
        endpoint: HostPresentationEndpoint,
        stream: HostPresentationStreamId,
    },
    #[error("presentation output ticket belongs to surface {ticket_surface}, not {surface}")]
    OutputSurfaceMismatch {
        surface: SurfaceId,
        ticket_surface: SurfaceId,
    },

    #[error("presentation observation batch omitted pending streams: {missing:?}")]
    BatchMissingStreams {
        missing: Vec<HostPresentationStreamId>,
    },
    #[error("presentation observation batch contains streams outside the frozen scope: {extra:?}")]
    BatchExtraStreams {
        extra: Vec<HostPresentationStreamId>,
    },
    #[error("presentation observation batch repeats stream {stream:?}")]
    BatchDuplicateStream { stream: HostPresentationStreamId },
}

/// Core-owned presentation host, stream, and emission ledger.
///
/// The ledger intentionally has no adapter-specific timing logic. An adapter
/// reports only lossless capture facts; core owns stream ownership, pending
/// watermarks, and the rule that a retired stream can never regain interaction
/// authority after another stream owns the same surface.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PresentationLedger {
    authority_domain: EngineAuthorityDomainId,
    last_host_serial: PresentationHostSerial,
    last_stream_serial: PresentationStreamSerial,
    hosts: BTreeMap<PresentationHostLease, PresentationHostState>,
    streams: BTreeMap<HostPresentationStreamId, PresentationStreamState>,
    active_streams: BTreeMap<SurfaceId, HostPresentationStreamId>,
    compacted_retired_hosts: RetiredPresentationHostRanges,
}

/// Structural counters used by conformance and lifecycle leak tests.
///
/// This is deliberately a count-only view: it cannot reveal or manufacture
/// host, stream, or emission identities.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg(test)]
pub struct PresentationLedgerDiagnostics {
    live_hosts: usize,
    retired_hosts: usize,
    active_streams: usize,
    retiring_streams: usize,
    terminated_streams: usize,
    active_surface_owners: usize,
    pending_streams: usize,
    pending_outputs: usize,
    compacted_retired_hosts: u64,
    compacted_retirement_ranges: usize,
    retained_host_states: usize,
    retained_stream_states: usize,
}

#[cfg(test)]
impl PresentationLedgerDiagnostics {
    #[must_use]
    #[cfg(test)]
    pub const fn live_hosts(self) -> usize {
        self.live_hosts
    }

    #[must_use]
    #[cfg(test)]
    pub const fn retired_hosts(self) -> usize {
        self.retired_hosts
    }

    #[must_use]
    #[cfg(test)]
    pub const fn active_streams(self) -> usize {
        self.active_streams
    }

    #[must_use]
    #[cfg(test)]
    pub const fn retiring_streams(self) -> usize {
        self.retiring_streams
    }

    #[must_use]
    #[cfg(test)]
    pub const fn terminated_streams(self) -> usize {
        self.terminated_streams
    }

    #[must_use]
    #[cfg(test)]
    pub const fn active_surface_owners(self) -> usize {
        self.active_surface_owners
    }

    #[must_use]
    #[cfg(test)]
    pub const fn pending_streams(self) -> usize {
        self.pending_streams
    }

    #[must_use]
    #[cfg(test)]
    pub const fn pending_outputs(self) -> usize {
        self.pending_outputs
    }

    /// Returns logical retired host identities represented without detailed state.
    #[must_use]
    #[cfg(test)]
    pub const fn compacted_retired_hosts(self) -> u64 {
        self.compacted_retired_hosts
    }

    /// Returns the actual number of disjoint interval records used by compacted hosts.
    #[must_use]
    #[cfg(test)]
    pub const fn compacted_retirement_ranges(self) -> usize {
        self.compacted_retirement_ranges
    }

    /// Returns detailed live and blocked-retirement host records retained in memory.
    #[must_use]
    #[cfg(test)]
    pub const fn retained_host_states(self) -> usize {
        self.retained_host_states
    }

    /// Returns detailed active, retiring, and blocked terminal stream records.
    #[must_use]
    #[cfg(test)]
    pub const fn retained_stream_states(self) -> usize {
        self.retained_stream_states
    }
}

impl PresentationLedger {
    pub(crate) const fn new(authority_domain: EngineAuthorityDomainId) -> Self {
        Self {
            authority_domain,
            last_host_serial: PresentationHostSerial(0),
            last_stream_serial: PresentationStreamSerial(0),
            hosts: BTreeMap::new(),
            streams: BTreeMap::new(),
            active_streams: BTreeMap::new(),
            compacted_retired_hosts: RetiredPresentationHostRanges::new(),
        }
    }

    pub(crate) fn create_host(&mut self) -> Result<PresentationHostLease, PresentationLedgerError> {
        let serial = self
            .last_host_serial
            .checked_next()
            .ok_or(PresentationLedgerError::HostLeaseExhausted)?;
        let lease = PresentationHostLease {
            authority_domain: self.authority_domain,
            serial,
        };
        self.last_host_serial = serial;
        self.hosts.insert(
            lease,
            PresentationHostState {
                lifecycle: PresentationHostLifecycle::Live,
                streams: BTreeSet::new(),
            },
        );
        Ok(lease)
    }

    /// Returns the monotonic allocation frontier for presentation-host leases.
    ///
    /// Host creation deliberately does not advance the reducer tick, so
    /// rollback candidates freeze this independent frontier to prevent a later
    /// publish from discarding a concurrently minted lease and reusing its
    /// serial.
    pub(crate) const fn host_frontier(&self) -> u64 {
        self.last_host_serial.0
    }

    #[cfg(test)]
    pub(crate) fn diagnostics(&self) -> PresentationLedgerDiagnostics {
        let mut diagnostics = PresentationLedgerDiagnostics {
            active_surface_owners: self.active_streams.len(),
            compacted_retired_hosts: self.compacted_retired_hosts.logical_host_count(),
            compacted_retirement_ranges: self.compacted_retired_hosts.interval_count(),
            retained_host_states: self.hosts.len(),
            retained_stream_states: self.streams.len(),
            ..PresentationLedgerDiagnostics::default()
        };
        for host in self.hosts.values() {
            match host.lifecycle {
                PresentationHostLifecycle::Live => diagnostics.live_hosts += 1,
                PresentationHostLifecycle::Retired(_) => diagnostics.retired_hosts += 1,
            }
        }
        for stream in self.streams.values() {
            match stream.lifecycle {
                PresentationStreamLifecycle::Active => diagnostics.active_streams += 1,
                PresentationStreamLifecycle::Retiring(_) => diagnostics.retiring_streams += 1,
                PresentationStreamLifecycle::Terminated => diagnostics.terminated_streams += 1,
            }
            if !stream.pending.is_empty() {
                diagnostics.pending_streams += 1;
                diagnostics.pending_outputs += stream.pending.len();
            }
        }
        diagnostics
    }

    #[cfg(test)]
    pub(crate) fn retention_manifest(&self) -> PresentationHostRetentionManifest {
        let diagnostics = self.diagnostics();
        PresentationHostRetentionManifest::new(
            diagnostics.live_hosts(),
            diagnostics.retired_hosts(),
            diagnostics.retained_stream_states(),
            diagnostics.compacted_retirement_ranges(),
            diagnostics.compacted_retired_hosts(),
        )
    }

    /// Iterates the exact stream incarnations still represented by detailed core state.
    pub(crate) fn retained_stream_ids(
        &self,
    ) -> impl Iterator<Item = HostPresentationStreamId> + '_ {
        self.streams.keys().copied()
    }

    pub(crate) fn active_surface_for_stream(
        &self,
        stream: HostPresentationStreamId,
    ) -> Option<SurfaceId> {
        let state = self.streams.get(&stream)?;
        (state.lifecycle == PresentationStreamLifecycle::Active
            && self.active_streams.get(&state.surface) == Some(&stream))
        .then_some(state.surface)
    }

    pub(crate) fn active_surface_scope(
        &self,
        surface: SurfaceId,
    ) -> Option<(
        HostPresentationStreamId,
        PresentationHostLease,
        HostPresentationEndpoint,
    )> {
        let stream = self.active_streams.get(&surface)?;
        let state = self.streams.get(stream)?;
        (state.lifecycle == PresentationStreamLifecycle::Active).then_some((
            *stream,
            state.host,
            state.endpoint,
        ))
    }

    /// Retires active streams whose semantic surfaces are absent from the tick-final roster.
    ///
    /// This must be called only after every workspace mutation in one reducer tick has settled.
    /// Temporary mid-tick vacancy is not a terminal presentation fact.
    pub(crate) fn retire_absent_surface_streams(
        &mut self,
        live_surfaces: &BTreeSet<SurfaceId>,
    ) -> Result<(), PresentationLedgerError> {
        let retiring = self
            .active_streams
            .iter()
            .filter(|(surface, _)| !live_surfaces.contains(surface))
            .map(|(surface, stream)| (*surface, *stream))
            .collect::<Vec<_>>();
        for (surface, stream) in &retiring {
            let state = self.streams.get(stream).ok_or(
                PresentationLedgerError::ActiveSurfaceOwnerInvariant {
                    stream: *stream,
                    surface: *surface,
                },
            )?;
            if state.surface != *surface || state.lifecycle != PresentationStreamLifecycle::Active {
                return Err(PresentationLedgerError::ActiveSurfaceOwnerInvariant {
                    stream: *stream,
                    surface: *surface,
                });
            }
        }
        for (surface, stream) in retiring {
            let removed = self.active_streams.remove(&surface);
            debug_assert_eq!(removed, Some(stream));
            let state = self
                .streams
                .get_mut(&stream)
                .expect("the complete validation pass retained the active stream");
            state.lifecycle = PresentationStreamLifecycle::Retiring(
                PresentationStreamRetirementCause::SurfaceRemoved,
            );
        }
        Ok(())
    }

    pub(crate) fn host_for_stream(
        &self,
        stream: HostPresentationStreamId,
    ) -> Option<PresentationHostLease> {
        self.streams.get(&stream).map(|state| state.host)
    }

    pub(crate) fn validate_lease(
        &self,
        lease: PresentationHostLease,
    ) -> Result<(), PresentationLedgerError> {
        self.host(lease).map(|_| ())
    }

    pub(crate) fn retirement_status(
        &self,
        lease: PresentationHostLease,
    ) -> Result<PresentationHostRetirementStatus, PresentationLedgerError> {
        if lease.authority_domain() != self.authority_domain {
            return Err(PresentationLedgerError::UnknownHostLease);
        }
        if let Some(host) = self.hosts.get(&lease) {
            return Ok(match host.lifecycle {
                PresentationHostLifecycle::Live => PresentationHostRetirementStatus::Live,
                PresentationHostLifecycle::Retired(tombstone) => {
                    PresentationHostRetirementStatus::Detailed(tombstone)
                }
            });
        }
        if self.compacted_retired_hosts.contains(lease.serial) {
            return Ok(PresentationHostRetirementStatus::Compacted);
        }
        Err(PresentationLedgerError::UnknownHostLease)
    }

    pub(crate) fn detailed_retired_host_rosters(
        &self,
    ) -> impl Iterator<Item = (PresentationHostLease, &BTreeSet<HostPresentationStreamId>)> {
        self.hosts.iter().filter_map(|(host, state)| {
            matches!(state.lifecycle, PresentationHostLifecycle::Retired(_))
                .then_some((*host, &state.streams))
        })
    }

    pub(crate) fn compact_retired_host(
        &mut self,
        lease: PresentationHostLease,
    ) -> Result<bool, PresentationLedgerError> {
        match self.retirement_status(lease)? {
            PresentationHostRetirementStatus::Compacted => return Ok(false),
            PresentationHostRetirementStatus::Live => {
                return Err(PresentationLedgerError::HostNotRetiredForCompaction { host: lease });
            }
            PresentationHostRetirementStatus::Detailed(_) => {}
        }

        let streams = self
            .hosts
            .get(&lease)
            .ok_or(PresentationLedgerError::UnknownHostLease)?
            .streams
            .clone();
        for stream in &streams {
            let state = self
                .streams
                .get(stream)
                .ok_or(PresentationLedgerError::UnknownStream { stream: *stream })?;
            if state.host != lease {
                return Err(PresentationLedgerError::StreamHostMismatch {
                    expected: lease,
                    actual: state.host,
                    stream: *stream,
                });
            }
            if state.lifecycle != PresentationStreamLifecycle::Terminated {
                return Err(PresentationLedgerError::HostCompactionStreamNotTerminated {
                    host: lease,
                    stream: *stream,
                });
            }
            if !state.pending.is_empty() {
                return Err(
                    PresentationLedgerError::HostCompactionStreamHasPendingOutputs {
                        host: lease,
                        stream: *stream,
                    },
                );
            }
            if let Some((surface, _)) = self
                .active_streams
                .iter()
                .find(|(_, active)| **active == *stream)
            {
                return Err(PresentationLedgerError::HostCompactionStreamOwnsSurface {
                    host: lease,
                    stream: *stream,
                    surface: *surface,
                });
            }
        }

        for stream in streams {
            self.streams.remove(&stream);
        }
        self.hosts.remove(&lease);
        let inserted = self.compacted_retired_hosts.insert(lease.serial);
        debug_assert!(
            inserted,
            "a detailed retirement cannot already be compacted"
        );
        Ok(true)
    }

    #[cfg(test)]
    pub(crate) fn retire_host(
        &mut self,
        lease: PresentationHostLease,
        retired_at: ReducerTickId,
        reason: PresentationHostRetirementReason,
    ) -> Result<PresentationHostRetirement, PresentationLedgerError> {
        self.validate_lease(lease)?;
        let streams = self
            .host_state(lease)?
            .streams
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        let tombstone = PresentationHostRetirementTombstone { retired_at, reason };
        let mut retired_outputs = BTreeSet::new();
        let mut released_active_surfaces = BTreeSet::new();

        for stream in &streams {
            let state = self
                .streams
                .get_mut(stream)
                .ok_or(PresentationLedgerError::UnknownStream { stream: *stream })?;
            retired_outputs.extend(state.pending.keys().copied());
            state.pending.clear();
            state.lifecycle = PresentationStreamLifecycle::Terminated;
            if self.active_streams.get(&state.surface) == Some(stream) {
                self.active_streams.remove(&state.surface);
                released_active_surfaces.insert(state.surface);
            }
        }

        let host = self
            .hosts
            .get_mut(&lease)
            .ok_or(PresentationLedgerError::UnknownHostLease)?;
        host.lifecycle = PresentationHostLifecycle::Retired(tombstone);
        Ok(PresentationHostRetirement {
            host: lease,
            tombstone,
            streams,
            retired_outputs,
            released_active_surfaces,
        })
    }

    fn host_state(
        &self,
        lease: PresentationHostLease,
    ) -> Result<&PresentationHostState, PresentationLedgerError> {
        if lease.authority_domain() != self.authority_domain {
            return Err(PresentationLedgerError::UnknownHostLease);
        }
        match self.hosts.get(&lease) {
            Some(host) => Ok(host),
            None if self.compacted_retired_hosts.contains(lease.serial) => {
                Err(PresentationLedgerError::HostRetiredCompacted { host: lease })
            }
            None => Err(PresentationLedgerError::UnknownHostLease),
        }
    }

    fn host(
        &self,
        lease: PresentationHostLease,
    ) -> Result<&PresentationHostState, PresentationLedgerError> {
        let host = self.host_state(lease)?;
        match host.lifecycle {
            PresentationHostLifecycle::Live => Ok(host),
            PresentationHostLifecycle::Retired(tombstone) => {
                Err(PresentationLedgerError::HostRetired {
                    host: lease,
                    retired_at: tombstone.retired_at(),
                    reason: tombstone.reason(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests;
