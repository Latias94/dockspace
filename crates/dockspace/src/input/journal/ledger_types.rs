use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;

use crate::ids::EngineAuthorityDomainId;
use crate::input::intent::{Authority, AuthorityUnavailableReason, PointerButton, PointerId};
use crate::platform::viewport::WindowBinding;
use crate::presentation::observation::PresentationHostLease;

use super::{
    AnyButtonDownAuthority, HostLocalPointerProducerMonitor, PointerAuthorityCheckpoint,
    PointerCaptureOwner, PointerDeviceKind, PointerEdgeJournal, PointerEdgeLocationLane,
    PointerEdgeSequence, PointerEventDeliveryOwner, PointerJournalError, ScrollDeliveryEndpoint,
};

/// Frozen observation domain of one pointer provider incarnation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PointerProviderScope {
    /// One joined native backend with desktop or event-time client coordinates.
    ///
    /// Only joined backend enrollment can mint this scope's provider lease.
    NativeJoined(PresentationHostLease),
    /// One presentation host with routes across its headless surfaces.
    HostLocal(PresentationHostLease),
}

impl PointerProviderScope {
    pub(crate) const fn host(self) -> PresentationHostLease {
        match self {
            Self::NativeJoined(host) | Self::HostLocal(host) => host,
        }
    }

    /// Returns whether this provider requires an affine local producer.
    #[must_use]
    pub const fn is_local(self) -> bool {
        matches!(self, Self::HostLocal(_))
    }

    /// Returns the frozen host-local lease, when present.
    #[must_use]
    pub const fn host_local(self) -> Option<PresentationHostLease> {
        match self {
            Self::HostLocal(host) => Some(host),
            Self::NativeJoined(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub(super) struct PointerProviderIncarnation(pub(super) u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub(super) struct PointerStreamIncarnation(pub(super) u64);

/// Core-minted identity of one pointer provider incarnation and frozen scope.
///
/// The same live lease spans host-frame boundaries; it is not a single-use
/// capability. The private pointer-journal ledger admits exactly one live provider,
/// retires old incarnations, and retains the accepted watermark per lease so a
/// journal cannot be replayed. Private fields and a crate-private constructor
/// prevent adapters from minting or rebinding this authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PointerInputLease {
    pub(super) authority_domain: EngineAuthorityDomainId,
    pub(super) incarnation: PointerProviderIncarnation,
    pub(super) scope: PointerProviderScope,
}

/// Opaque core-minted identity of one pointer stream in one provider lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PointerStreamId {
    pub(super) lease: PointerInputLease,
    pub(super) pointer: PointerId,
    pub(super) incarnation: PointerStreamIncarnation,
}

/// Core-minted acknowledgement identity for one accepted pointer edge.
///
/// The exact provider lease participates in identity so neither another engine
/// nor a later provider incarnation can acknowledge an edge merely by reusing
/// its sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PointerEdgeTicket {
    pub(super) lease: PointerInputLease,
    pub(super) sequence: PointerEdgeSequence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct JournalPointerAuthority {
    pub(super) buttons_complete: bool,
    pub(super) unavailable_reason: AuthorityUnavailableReason,
    pub(super) pressed_buttons: BTreeMap<(PointerId, PointerButton), Option<WindowBinding>>,
    pub(super) captures: BTreeMap<PointerId, JournalPointerCapture>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct JournalPointerCapture {
    pub(super) observed: Authority<PointerCaptureOwner>,
    pub(super) retained_native_binding: Option<WindowBinding>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "reserved for the independent pointer-ledger integration"
)]
pub(super) struct ActivePointerProvider {
    pub(super) lease: PointerInputLease,
    pub(super) committed_through: PointerEdgeSequence,
    pub(super) last_observed_at: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ActivePointerStream {
    pub(super) id: PointerStreamId,
    pub(super) device: PointerDeviceKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "reserved for the independent pointer-ledger integration"
)]
pub(super) struct RetiredPointerInputLease {
    pub(super) lease: PointerInputLease,
    pub(super) committed_through: PointerEdgeSequence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostLocalPointerQuiescenceDisposition {
    RetiredActive,
    CompactedPreviouslyRetired,
}

/// Identity of one in-memory ledger instance.
///
/// A prepared journal keeps this allocation alive and `commit_prepared` uses
/// pointer identity rather than value equality. Two independently-created
/// engines may otherwise have the same authority domain, provider
/// incarnation, and watermark, which would permit a cross-ledger ABA replay.
#[derive(Debug)]
pub(super) struct PointerJournalLedgerIdentity;

/// Monotonic mutation version for one ledger instance.
///
/// A successful empty interval deliberately advances this version even though
/// its watermark is unchanged. That makes a prepared empty journal single-use
/// and prevents it from being replayed indefinitely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub(super) struct PointerJournalLedgerVersion(pub(super) u64);

/// Validated journal candidate that has not yet advanced the ledger.
///
/// This is deliberately non-cloneable and owns the exact journal accepted by
/// `prepare_candidate`. The token is meaningful only for the one ledger
/// instance and mutation version that minted it.
#[derive(Debug)]
#[allow(
    dead_code,
    reason = "reserved for the independent pointer-ledger integration"
)]
pub(crate) struct PreparedPointerJournal {
    pub(super) ledger_identity: Arc<PointerJournalLedgerIdentity>,
    pub(super) ledger_version: PointerJournalLedgerVersion,
    pub(super) lease: PointerInputLease,
    pub(super) committed_through: PointerEdgeSequence,
    pub(super) journal: PointerEdgeJournal,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(
    dead_code,
    reason = "reserved for the independent pointer-ledger integration"
)]
pub(crate) struct AcceptedPointerEdge {
    pub(super) stream: PointerStreamId,
    pub(super) ticket: PointerEdgeTicket,
    pub(super) button_authority_after: AnyButtonDownAuthority,
    pub(super) capture_authority_for_reduction: Authority<PointerCaptureOwner>,
    pub(super) capture_authority_after: Authority<PointerCaptureOwner>,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(
    dead_code,
    reason = "reserved for the independent pointer-ledger integration"
)]
pub(crate) struct PointerJournalCommit {
    pub(super) lease: PointerInputLease,
    pub(super) journal: PointerEdgeJournal,
    pub(super) accepted_edges: Vec<AcceptedPointerEdge>,
}

/// Exact watermark at which a complete authority baseline may be observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PointerAuthorityCheckpointBoundary {
    Enrollment(PointerEdgeSequence),
    /// Recovery follows accepted edges until a complete roster commits.
    RecoveryResync(PointerEdgeSequence),
}

impl PointerAuthorityCheckpointBoundary {
    pub(super) const fn watermark(self) -> PointerEdgeSequence {
        match self {
            Self::Enrollment(through) | Self::RecoveryResync(through) => through,
        }
    }
}

/// Core-owned authority ledger for the sole live pointer provider.
///
/// This is intentionally not an adapter facade. `DockEngine` integration must
/// own this ledger, give its active lease to the platform provider, and reduce
/// only journals returned in [`PointerJournalCommit`].
#[derive(Debug)]
#[allow(
    dead_code,
    reason = "reserved for the independent pointer-ledger integration"
)]
pub(crate) struct PointerJournalLedger {
    pub(super) authority_domain: EngineAuthorityDomainId,
    pub(super) identity: Arc<PointerJournalLedgerIdentity>,
    pub(super) version: PointerJournalLedgerVersion,
    pub(super) last_incarnation: PointerProviderIncarnation,
    pub(super) last_stream_incarnation: PointerStreamIncarnation,
    pub(super) active_streams: BTreeMap<PointerId, ActivePointerStream>,
    pub(super) authority: JournalPointerAuthority,
    pub(super) authority_checkpoint_boundary: Option<PointerAuthorityCheckpointBoundary>,
    pub(super) last_checkpoint: Option<PointerAuthorityCheckpoint>,
    pub(super) active: Option<ActivePointerProvider>,
    pub(super) host_local_producer: Option<(PointerInputLease, HostLocalPointerProducerMonitor)>,
    pub(super) retired_host_local_producers:
        BTreeMap<PointerInputLease, HostLocalPointerProducerMonitor>,
    pub(super) retired: BTreeMap<PointerInputLease, RetiredPointerInputLease>,
    pub(super) compacted_retired_through: PointerProviderIncarnation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[allow(
    dead_code,
    reason = "reserved for the independent pointer-ledger integration"
)]
pub enum PointerJournalLedgerError {
    #[error("pointer continuation at {sequence} does not own an existing stream")]
    ContinuationStreamMismatch { sequence: PointerEdgeSequence },
    #[error("pointer edge {sequence} time {submitted:?} precedes provider time {previous:?}")]
    NonMonotonicTime {
        sequence: PointerEdgeSequence,
        previous: Duration,
        submitted: Duration,
    },
    #[error(
        "pointer edge {sequence} changes live stream {stream:?} device from {expected:?} to {submitted:?}"
    )]
    DeviceKindChanged {
        sequence: PointerEdgeSequence,
        stream: PointerStreamId,
        expected: PointerDeviceKind,
        submitted: PointerDeviceKind,
    },
    #[error("pointer provider {active:?} is already active")]
    ProviderAlreadyActive { active: PointerInputLease },
    #[error("pointer provider incarnation counter is exhausted")]
    ProviderIncarnationExhausted,
    #[error("pointer stream incarnation counter is exhausted")]
    StreamIncarnationExhausted,
    #[error("pointer journal ledger mutation version is exhausted")]
    LedgerVersionExhausted,
    #[error(
        "host-local host {host:?} belongs to authority domain {submitted:?}, expected {expected:?}"
    )]
    ForeignHostLocalHost {
        host: PresentationHostLease,
        expected: EngineAuthorityDomainId,
        submitted: EngineAuthorityDomainId,
    },
    #[error(
        "native joined host {host:?} belongs to authority domain {submitted:?}, expected {expected:?}"
    )]
    ForeignNativeJoinedHost {
        host: PresentationHostLease,
        expected: EngineAuthorityDomainId,
        submitted: EngineAuthorityDomainId,
    },
    #[error("pointer lease belongs to authority domain {submitted:?}, expected {expected:?}")]
    ForeignLease {
        expected: EngineAuthorityDomainId,
        submitted: EngineAuthorityDomainId,
    },
    #[error("pointer input lease {lease:?} was never minted by this ledger")]
    UnknownLease { lease: PointerInputLease },
    #[error("pointer input lease {lease:?} is retired at committed watermark {committed_through}")]
    RetiredLease {
        lease: PointerInputLease,
        committed_through: PointerEdgeSequence,
    },
    #[error("pointer input lease {lease:?} is retired behind a quiesced provider frontier")]
    CompactedLease { lease: PointerInputLease },
    #[error("host-local pointer quiescence receipt for {lease:?} was already consumed")]
    HostLocalQuiescenceReceiptConsumed { lease: PointerInputLease },
    #[error("pointer lease {lease:?} is not a host-local producer")]
    HostLocalQuiescenceScopeMismatch { lease: PointerInputLease },
    #[error(
        "host-local pointer quiescence for {lease:?} reports watermark {submitted}, but core committed through {committed_through}"
    )]
    HostLocalQuiescenceWatermarkMismatch {
        lease: PointerInputLease,
        committed_through: PointerEdgeSequence,
        submitted: PointerEdgeSequence,
    },
    #[error("host-local pointer producer for {lease:?} still has a live owner")]
    HostLocalProducerNotAbandoned { lease: PointerInputLease },
    #[error(
        "pointer journal for {lease:?} replays previous watermark {submitted_previous}; committed watermark is {committed_through}"
    )]
    JournalReplay {
        lease: PointerInputLease,
        committed_through: PointerEdgeSequence,
        submitted_previous: PointerEdgeSequence,
    },
    #[error(
        "pointer journal for {lease:?} starts ahead at {submitted_previous}; committed watermark is {committed_through}"
    )]
    JournalAhead {
        lease: PointerInputLease,
        committed_through: PointerEdgeSequence,
        submitted_previous: PointerEdgeSequence,
    },
    #[error(
        "pointer provider {lease:?} submitted conflicting authority checkpoints at watermark {observed_through}"
    )]
    ConflictingAuthorityCheckpoint {
        lease: PointerInputLease,
        observed_through: PointerEdgeSequence,
    },
    #[error(
        "pointer provider {lease:?} has no authority checkpoint boundary at {observed_through}"
    )]
    AuthorityCheckpointAfterPointerEdges {
        lease: PointerInputLease,
        observed_through: PointerEdgeSequence,
    },
    #[error(
        "pointer edge {sequence} presses button {button:?} which is already down for pointer {pointer:?}"
    )]
    ButtonAlreadyPressed {
        pointer: PointerId,
        button: PointerButton,
        sequence: PointerEdgeSequence,
    },
    #[error(
        "pointer edge {sequence} releases button {button:?} which is not down for pointer {pointer:?}"
    )]
    ButtonNotPressed {
        pointer: PointerId,
        button: PointerButton,
        sequence: PointerEdgeSequence,
    },
    #[error(
        "normal stream end at pointer edge {sequence} leaves a pressed button for pointer {pointer:?}"
    )]
    StreamEndLeavesButtonsPressed {
        pointer: PointerId,
        sequence: PointerEdgeSequence,
    },
    #[error(
        "pointer edge {sequence} location lane {submitted:?} does not match provider lease {lease:?}"
    )]
    LocationScopeMismatch {
        lease: PointerInputLease,
        sequence: PointerEdgeSequence,
        submitted: PointerEdgeLocationLane,
    },
    #[error(
        "pointer edge {sequence} capture owner {submitted:?} does not match provider lease {lease:?}"
    )]
    CaptureScopeMismatch {
        lease: PointerInputLease,
        sequence: PointerEdgeSequence,
        submitted: PointerCaptureOwner,
    },
    #[error(
        "pointer edge {sequence} delivery owner {submitted:?} does not match provider lease {lease:?}"
    )]
    DeliveryScopeMismatch {
        lease: PointerInputLease,
        sequence: PointerEdgeSequence,
        submitted: PointerEventDeliveryOwner,
    },
    #[error(
        "pointer edge {sequence} native delivery binding {binding:?} for {lease:?} belongs to authority domain {submitted:?}, expected {expected:?}"
    )]
    ForeignDeliveryBinding {
        lease: PointerInputLease,
        sequence: PointerEdgeSequence,
        binding: WindowBinding,
        expected: EngineAuthorityDomainId,
        submitted: EngineAuthorityDomainId,
    },
    #[error(
        "pointer edge {sequence} native capture binding {binding:?} for {lease:?} belongs to authority domain {submitted:?}, expected {expected:?}"
    )]
    ForeignCaptureBinding {
        lease: PointerInputLease,
        sequence: PointerEdgeSequence,
        binding: WindowBinding,
        expected: EngineAuthorityDomainId,
        submitted: EngineAuthorityDomainId,
    },
    #[error(
        "pointer edge {sequence} desktop route binding {binding:?} for {lease:?} belongs to authority domain {submitted:?}, expected {expected:?}"
    )]
    ForeignDesktopRouteBinding {
        lease: PointerInputLease,
        sequence: PointerEdgeSequence,
        binding: WindowBinding,
        expected: EngineAuthorityDomainId,
        submitted: EngineAuthorityDomainId,
    },
    #[error(
        "pointer edge {sequence} native-local route binding {binding:?} for {lease:?} belongs to authority domain {submitted:?}, expected {expected:?}"
    )]
    ForeignNativeLocalRouteBinding {
        lease: PointerInputLease,
        sequence: PointerEdgeSequence,
        binding: WindowBinding,
        expected: EngineAuthorityDomainId,
        submitted: EngineAuthorityDomainId,
    },
    #[error(
        "scroll edge {sequence} delivery host {host:?} belongs to another engine for provider {lease:?}"
    )]
    ForeignScrollDeliveryHost {
        lease: PointerInputLease,
        sequence: PointerEdgeSequence,
        host: PresentationHostLease,
    },
    #[error(
        "scroll edge {sequence} delivery endpoint {endpoint:?} is outside provider scope {lease:?}"
    )]
    ScrollDeliveryScopeMismatch {
        lease: PointerInputLease,
        sequence: PointerEdgeSequence,
        endpoint: ScrollDeliveryEndpoint,
    },
    #[error(
        "native scroll edge {sequence} has no native binding in endpoint {endpoint:?} for {lease:?}"
    )]
    NativeScrollDeliveryBindingMissing {
        lease: PointerInputLease,
        sequence: PointerEdgeSequence,
        endpoint: ScrollDeliveryEndpoint,
    },
    #[error(
        "scroll edge {sequence} endpoint {endpoint:?} contradicts delivery owner {owner:?} for {lease:?}"
    )]
    ScrollDeliveryOwnerMismatch {
        lease: PointerInputLease,
        sequence: PointerEdgeSequence,
        endpoint: ScrollDeliveryEndpoint,
        owner: PointerEventDeliveryOwner,
    },
    #[error("pointer journal failed structural validation: {0}")]
    InvalidJournal(PointerJournalError),
    #[error("prepared pointer journal belongs to another ledger instance")]
    ForeignPreparedJournal,
    #[error(
        "prepared pointer journal for {lease:?} is stale: version {prepared_version} at watermark {prepared_committed_through}, active version {active_version} at watermark {active_committed_through}"
    )]
    PreparedJournalStale {
        lease: PointerInputLease,
        prepared_version: u64,
        active_version: u64,
        prepared_committed_through: PointerEdgeSequence,
        active_committed_through: PointerEdgeSequence,
    },
}

impl PointerJournalLedgerError {
    pub(crate) const fn runtime_error_kind(&self) -> crate::runtime::DockspaceErrorKind {
        use crate::runtime::DockspaceErrorKind;

        match self {
            Self::ProviderIncarnationExhausted
            | Self::StreamIncarnationExhausted
            | Self::LedgerVersionExhausted => DockspaceErrorKind::Internal,
            Self::ProviderAlreadyActive { .. }
            | Self::HostLocalQuiescenceReceiptConsumed { .. }
            | Self::HostLocalProducerNotAbandoned { .. } => DockspaceErrorKind::OperationConflict,
            Self::ForeignHostLocalHost { .. }
            | Self::ForeignNativeJoinedHost { .. }
            | Self::ForeignLease { .. }
            | Self::UnknownLease { .. }
            | Self::RetiredLease { .. }
            | Self::CompactedLease { .. }
            | Self::HostLocalQuiescenceScopeMismatch { .. }
            | Self::HostLocalQuiescenceWatermarkMismatch { .. }
            | Self::JournalReplay { .. }
            | Self::JournalAhead { .. }
            | Self::ConflictingAuthorityCheckpoint { .. }
            | Self::AuthorityCheckpointAfterPointerEdges { .. }
            | Self::ButtonAlreadyPressed { .. }
            | Self::ButtonNotPressed { .. }
            | Self::StreamEndLeavesButtonsPressed { .. }
            | Self::LocationScopeMismatch { .. }
            | Self::CaptureScopeMismatch { .. }
            | Self::DeliveryScopeMismatch { .. }
            | Self::ForeignDeliveryBinding { .. }
            | Self::ForeignCaptureBinding { .. }
            | Self::ForeignDesktopRouteBinding { .. }
            | Self::ForeignNativeLocalRouteBinding { .. }
            | Self::ForeignScrollDeliveryHost { .. }
            | Self::ScrollDeliveryScopeMismatch { .. }
            | Self::NativeScrollDeliveryBindingMissing { .. }
            | Self::ScrollDeliveryOwnerMismatch { .. }
            | Self::ContinuationStreamMismatch { .. }
            | Self::NonMonotonicTime { .. }
            | Self::DeviceKindChanged { .. }
            | Self::InvalidJournal(_)
            | Self::ForeignPreparedJournal
            | Self::PreparedJournalStale { .. } => DockspaceErrorKind::HostProtocol,
        }
    }
}
