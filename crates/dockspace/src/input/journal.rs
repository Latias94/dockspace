//! Lossless, provider-ordered pointer input facts.
//!
//! A journal covers one complete provider watermark interval `(previous, through]`.
//! Every edge carries the facts observed at that edge, so reducers do not have to
//! reconstruct event order from an end-of-frame pointer snapshot.

use std::collections::BTreeMap;
use std::fmt;
use std::mem::size_of;
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;

#[cfg(test)]
use crate::geometry::{LogicalPoint, PhysicalPoint};
use crate::ids::EngineAuthorityDomainId;
#[cfg(test)]
use crate::ids::SurfaceId;
use crate::input::intent::{Authority, AuthorityUnavailableReason, PointerButton, PointerId};
pub(crate) use crate::input::scroll::{
    ScrollCancelReason, ScrollDeviceId, ScrollModifiers, ScrollMomentum, ScrollSequenceId,
};
use crate::platform::viewport::WindowBinding;
#[cfg(test)]
use crate::platform::viewport::{CoordinateGeneration, ViewportBinding};
#[cfg(test)]
use crate::presentation::observation::PresentationHostLease;

mod desktop_route;
mod host_local;
mod ledger;
mod ledger_types;
mod location;
mod scroll;

pub use desktop_route::{
    DesktopDockRoute, DesktopHoveredWindow, DesktopRouteFact, DesktopRoutePresentationError,
    DesktopRouteUnavailable, DesktopRouteValidation, DesktopWorkAreaRoute, ValidatedDesktopRoute,
};
pub use host_local::{
    HostLocalPointerDrainError, HostLocalPointerDrainReceipt, HostLocalPointerProvider,
    HostLocalPointerProviderError, HostLocalPointerRetirementDisposition,
    HostLocalPointerRetirementOutcome,
};
pub(crate) use host_local::{HostLocalPointerFrameCommit, HostLocalPointerProducerMonitor};
pub(crate) use ledger_types::{
    AcceptedPointerEdge, HostLocalPointerQuiescenceDisposition, PointerJournalCommit,
    PointerJournalLedger, PreparedPointerJournal,
};
use ledger_types::{
    ActivePointerProvider, ActivePointerStream, JournalPointerAuthority, JournalPointerCapture,
    PointerAuthorityCheckpointBoundary, PointerJournalLedgerIdentity, PointerJournalLedgerVersion,
    PointerProviderIncarnation, PointerStreamIncarnation, RetiredPointerInputLease,
};
pub use ledger_types::{
    PointerEdgeTicket, PointerInputLease, PointerJournalLedgerError, PointerProviderScope,
    PointerStreamId,
};
pub(crate) use location::NativePointerRoutes;
pub use location::{
    HostLocalPointerRoute, NativeLocalPointerRoute, NativeSurfacePointerRoute, PointerEdgeLocation,
    PointerEdgeLocationLane,
};
pub use scroll::{
    FiniteScrollVector, PhysicalScrollCoordinates, ScrollDeliveryEndpoint, ScrollEdge,
    ScrollEdgeError, ScrollEdgePhase, ValidatedScrollDelta,
};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod overload;

#[cfg(test)]
mod shared_storage;

/// Physical input class reported for one exact pointer sample.
///
/// An unreported class never implies mouse or touch behavior.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PointerDeviceKind {
    /// The host did not observe the device class.
    #[default]
    Unknown,
    /// A mouse or equivalent indirect pointing device.
    Mouse,
    /// A direct touch contact.
    Touch,
    /// A pen or stylus.
    Pen,
}

/// Event-time device and clock facts retained by the ordered pointer journal.
///
/// Times use one nondecreasing host clock origin for the provider incarnation.
/// Equal times are valid for a batch. Unknown metadata remains unknown rather
/// than inheriting another edge's time or device class.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PointerEventMetadata {
    device: PointerDeviceKind,
    observed_at: Option<Duration>,
    docking_enabled: Option<bool>,
    group_dock_mode: Option<crate::model::TabGroupDockMode>,
}

impl PointerEventMetadata {
    /// Reports no device or clock observation for this edge.
    #[must_use]
    pub const fn unknown() -> Self {
        Self::untimed(PointerDeviceKind::Unknown)
    }

    /// Retains an observed device class when the host has no event timestamp.
    #[must_use]
    pub const fn untimed(device: PointerDeviceKind) -> Self {
        Self {
            device,
            observed_at: None,
            docking_enabled: None,
            group_dock_mode: None,
        }
    }

    /// Reports the device class and monotonic time observed for this edge.
    #[must_use]
    pub const fn new(device: PointerDeviceKind, observed_at: Duration) -> Self {
        Self {
            device,
            observed_at: Some(observed_at),
            docking_enabled: None,
            group_dock_mode: None,
        }
    }

    /// Enables or suspends docking target acquisition for the admitted gesture.
    ///
    /// Hosts map their own modifier or tool mode to this semantic intent. A
    /// missing directive preserves the gesture's previous intent; a new gesture
    /// starts enabled. Disabling also clears explicit guide and tab-gap targets,
    /// while capture and floating-window movement remain active.
    #[must_use]
    pub const fn with_docking_enabled(mut self, enabled: bool) -> Self {
        self.docking_enabled = Some(enabled);
        self
    }

    /// Sets whole-group center insertion for this edge in the provider's order.
    /// Missing metadata retains the gesture's mode; a new gesture starts merging.
    #[must_use]
    pub const fn with_group_dock_mode(mut self, mode: crate::model::TabGroupDockMode) -> Self {
        self.group_dock_mode = Some(mode);
        self
    }

    /// Returns the optional whole-group insertion directive for this edge.
    #[must_use]
    pub const fn group_dock_mode(self) -> Option<crate::model::TabGroupDockMode> {
        self.group_dock_mode
    }

    /// Returns the optional targeting directive carried by this edge.
    #[must_use]
    pub const fn docking_enabled(self) -> Option<bool> {
        self.docking_enabled
    }

    /// Returns the class observed for this edge alone.
    #[must_use]
    pub const fn device(self) -> PointerDeviceKind {
        self.device
    }

    /// Returns the host-clock time observed for this edge alone.
    #[must_use]
    pub const fn observed_at(self) -> Option<Duration> {
        self.observed_at
    }
}

/// Provider-owned, strictly monotonic sequence of pointer edges in one scope.
///
/// This is not a per-device counter. A native provider assigns a total order
/// across every pointer and viewport it reports; a local provider orders
/// every pointer delivered through its frozen host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct PointerEdgeSequence(u64);

impl PointerEdgeSequence {
    /// Creates a sequence from its provider-owned protocol representation.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the provider-owned protocol representation.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Returns the next sequence without permitting integer wrapping.
    #[must_use]
    pub const fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

impl fmt::Display for PointerEdgeSequence {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// Authoritative owner of pointer capture at one input edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointerCaptureOwner {
    /// The host frozen into this local provider lease owns capture.
    ///
    /// Manipulation routes identify the presented surface independently.
    ProviderEndpoint,
    /// One exact native viewport binding owns capture.
    ///
    /// Joined native providers report the complete binding, including its
    /// window incarnation. This keeps a delayed
    /// observation of an old window distinct from a successor which reused the
    /// same platform token; downstream inventory validation must still require
    /// the exact binding.
    Native(WindowBinding),
    /// A receiver outside this docking engine owns capture.
    Foreign,
    /// No receiver owns capture.
    None,
}

/// Exact native or provider endpoint which delivered one pointer edge.
///
/// Delivery is an edge-local fact. It neither implies that the endpoint owns
/// persistent pointer capture nor identifies the window under the pointer.
/// Keeping those three authorities independent lets a backend report events
/// delivered by a frozen source window while global capture is unavailable and
/// hover routes through another window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointerEventDeliveryOwner {
    /// The immutable host endpoint of a local provider delivered the edge.
    ProviderEndpoint,
    /// One exact native viewport incarnation delivered the edge.
    Native(WindowBinding),
    /// A receiver outside this docking engine delivered the edge.
    Foreign,
    /// The edge had no native-window delivery endpoint.
    None,
}

/// Scope-relative proof of whether any pointer button is currently pressed.
///
/// A provider begins with [`Self::Unknown`]. Individual press edges can prove
/// [`Self::KnownDown`], but only a complete authority checkpoint can establish
/// [`Self::KnownAllReleased`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnyButtonDownAuthority {
    /// At least one exact pointer/button pair is known to remain pressed.
    KnownDown,
    /// A complete provider roster proves that every pointer button is released.
    KnownAllReleased,
    /// The provider has not proved a complete all-released state.
    Unknown(crate::input::intent::AuthorityUnavailableReason),
}

/// Complete state of one pointer at an authority checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerStateObservation {
    pointer: PointerId,
    pressed_buttons: Vec<PointerButton>,
    capture_owner: Authority<PointerCaptureOwner>,
}

impl PointerStateObservation {
    /// Creates one canonical pointer-state entry.
    ///
    /// # Errors
    ///
    /// Returns an error when the pressed-button roster contains a duplicate.
    pub fn new(
        pointer: PointerId,
        mut pressed_buttons: Vec<PointerButton>,
        capture_owner: Authority<PointerCaptureOwner>,
    ) -> Result<Self, PointerAuthorityCheckpointError> {
        pressed_buttons.sort_unstable();
        if let Some(button) = pressed_buttons
            .windows(2)
            .find_map(|pair| (pair[0] == pair[1]).then_some(pair[0]))
        {
            return Err(PointerAuthorityCheckpointError::DuplicateButton { pointer, button });
        }
        Ok(Self {
            pointer,
            pressed_buttons,
            capture_owner,
        })
    }

    /// Returns the stable provider pointer identity.
    #[must_use]
    pub const fn pointer(&self) -> PointerId {
        self.pointer
    }

    /// Returns the canonical pressed-button roster.
    #[must_use]
    pub fn pressed_buttons(&self) -> &[PointerButton] {
        &self.pressed_buttons
    }

    /// Returns the capture authority observed for this pointer.
    #[must_use]
    pub const fn capture_owner(&self) -> Authority<PointerCaptureOwner> {
        self.capture_owner
    }
}

/// Complete pointer authority observed immediately after one provider watermark.
///
/// The checkpoint is a baseline for the following journal interval. A known
/// empty roster is the sole representation which proves that all pointer
/// buttons are released when no pointers are active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PointerAuthorityCheckpoint {
    observed_through: PointerEdgeSequence,
    pointers: Authority<Vec<PointerStateObservation>>,
}

impl PointerAuthorityCheckpoint {
    /// Creates a canonical complete pointer roster at one committed watermark.
    ///
    /// # Errors
    ///
    /// Returns an error when a pointer identity occurs more than once.
    pub fn known(
        observed_through: PointerEdgeSequence,
        mut pointers: Vec<PointerStateObservation>,
    ) -> Result<Self, PointerAuthorityCheckpointError> {
        pointers.sort_unstable_by_key(PointerStateObservation::pointer);
        if let Some(pointer) = pointers
            .windows(2)
            .find_map(|pair| (pair[0].pointer == pair[1].pointer).then_some(pair[0].pointer))
        {
            return Err(PointerAuthorityCheckpointError::DuplicatePointer { pointer });
        }
        Ok(Self {
            observed_through,
            pointers: Authority::Known(pointers),
        })
    }

    /// Records that complete pointer authority is unavailable at one watermark.
    #[must_use]
    pub const fn unknown(
        observed_through: PointerEdgeSequence,
        reason: crate::input::intent::AuthorityUnavailableReason,
    ) -> Self {
        Self {
            observed_through,
            pointers: Authority::Unknown(reason),
        }
    }

    /// Returns the exact provider watermark covered by this checkpoint.
    #[must_use]
    pub const fn observed_through(&self) -> PointerEdgeSequence {
        self.observed_through
    }

    /// Returns the complete roster or its explicit unavailable reason.
    #[must_use]
    pub const fn pointers(&self) -> &Authority<Vec<PointerStateObservation>> {
        &self.pointers
    }
}

/// Structural error while constructing a pointer authority checkpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PointerAuthorityCheckpointError {
    /// One pointer listed the same pressed button more than once.
    #[error("pointer {pointer:?} repeats pressed button {button:?}")]
    DuplicateButton {
        /// Pointer carrying the duplicate button.
        pointer: PointerId,
        /// Repeated button.
        button: PointerButton,
    },
    /// A complete checkpoint listed one pointer identity more than once.
    #[error("pointer authority checkpoint repeats pointer {pointer:?}")]
    DuplicatePointer {
        /// Repeated provider pointer identity.
        pointer: PointerId,
    },
}

/// Typed reason why a provider ended one pointer stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointerCancelReason {
    /// The adapter explicitly cancelled the current manipulation.
    ExplicitCancellation,
    /// The provider observed a device-removal boundary and invalidated this stream.
    DeviceRemoved,
    /// The platform explicitly cancelled this stream.
    ExplicitPlatformCancellation,
    /// The exact surface or native endpoint which owned this stream retired.
    BindingRetired,
}

/// One ordered change in a pointer stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerEdgeKind {
    /// The pointer moved.
    Moved,
    /// A host woke to recheck one core-issued stationary gesture action.
    /// This edge reports no motion and never starts a pointer stream.
    Continuation(crate::interaction::PointerContinuationToken),
    /// A host acquired fresh native capture for an existing drag.
    /// This edge only rebases stationary timing and reports no motion.
    CaptureAcquired(crate::interaction::PointerContinuationToken),
    /// One button became pressed.
    ButtonPressed(PointerButton),
    /// One button became released while the provider-local pointer remains live.
    ButtonReleased(PointerButton),
    /// A touch or pen contact released its button and ended its pointer identity.
    ContactEnded(PointerButton),
    /// A buttonless pointer identity ended normally.
    ///
    /// This is distinct from [`Self::ContactEnded`], which must release one
    /// button, and [`Self::StreamCancelled`], which represents abnormal
    /// termination.
    StreamEnded,
    /// The provider observed a capture transition.
    ///
    /// The result exists only in [`PointerEdge::capture_owner`]. A known
    /// [`PointerCaptureOwner::None`] or [`PointerCaptureOwner::Foreign`] may
    /// prove capture loss; [`Authority::Unknown`] preserves the session while
    /// preventing actions that require capture authority.
    CaptureChanged,
    /// The provider explicitly terminated the pointer stream for a typed
    /// lifecycle reason.
    ///
    /// An unavailable event-time fact remains [`Authority::Unknown`] and must
    /// not be converted into cancellation.
    StreamCancelled(PointerCancelReason),
    /// One lossless wheel or trackpad sample.
    Scrolled(ScrollEdge),
}

/// Native placement intent kept separate from the edge's actual hover facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NativeTearOffIntent {
    pub(crate) drag: Option<crate::interaction::NativeDragTearOff>,
    pub(crate) work_area: DesktopWorkAreaRoute,
}

/// One lossless pointer edge with the authority facts observed at event time.
#[derive(Debug, Clone, PartialEq)]
pub struct PointerEdge {
    sequence: PointerEdgeSequence,
    pointer: PointerId,
    kind: PointerEdgeKind,
    location: PointerEdgeLocation,
    delivery_owner: Authority<PointerEventDeliveryOwner>,
    capture_owner: Authority<PointerCaptureOwner>,
    metadata: PointerEventMetadata,
    native_routes: Option<NativePointerRoutes>,
    native_tear_off: Option<NativeTearOffIntent>,
}

impl PointerEdge {
    /// Creates one pointer edge from provider-ordered event-time facts.
    #[must_use]
    pub const fn new(
        sequence: PointerEdgeSequence,
        pointer: PointerId,
        kind: PointerEdgeKind,
        location: PointerEdgeLocation,
        capture_owner: Authority<PointerCaptureOwner>,
    ) -> Self {
        let delivery_owner = match location {
            PointerEdgeLocation::HostLocal { .. } => {
                Authority::Known(PointerEventDeliveryOwner::ProviderEndpoint)
            }
            PointerEdgeLocation::Desktop { .. }
            | PointerEdgeLocation::NativeLocal { .. }
            | PointerEdgeLocation::NativeLocalToDesktop { .. } => {
                Authority::Unknown(AuthorityUnavailableReason::NotReported)
            }
        };
        Self::new_with_delivery(
            sequence,
            pointer,
            kind,
            location,
            delivery_owner,
            capture_owner,
        )
    }

    /// Creates one pointer edge with an explicit edge-local delivery fact.
    ///
    /// Joined native providers use this constructor to identify an explicit
    /// delivery owner. [`Self::new`] uses the implicit provider endpoint for
    /// host-local edges.
    #[must_use]
    pub const fn new_with_delivery(
        sequence: PointerEdgeSequence,
        pointer: PointerId,
        kind: PointerEdgeKind,
        location: PointerEdgeLocation,
        delivery_owner: Authority<PointerEventDeliveryOwner>,
        capture_owner: Authority<PointerCaptureOwner>,
    ) -> Self {
        Self {
            sequence,
            pointer,
            kind,
            location,
            delivery_owner,
            capture_owner,
            metadata: PointerEventMetadata::unknown(),
            native_routes: None,
            native_tear_off: None,
        }
    }

    /// Retains device and clock facts without changing sequence or authority.
    #[must_use]
    pub const fn with_metadata(mut self, metadata: PointerEventMetadata) -> Self {
        self.metadata = metadata;
        self
    }

    /// Returns the device and time observed for this exact edge.
    #[must_use]
    pub const fn metadata(&self) -> PointerEventMetadata {
        self.metadata
    }

    pub(crate) const fn with_native_tear_off(mut self, intent: NativeTearOffIntent) -> Self {
        self.native_tear_off = Some(intent);
        self
    }

    pub(crate) const fn native_tear_off(&self) -> Option<NativeTearOffIntent> {
        self.native_tear_off
    }

    /// Returns this edge's provider-owned sequence.
    #[must_use]
    pub const fn sequence(&self) -> PointerEdgeSequence {
        self.sequence
    }

    /// Returns the stable pointer identity affected by this edge.
    #[must_use]
    pub const fn pointer(&self) -> PointerId {
        self.pointer
    }

    /// Returns the ordered change represented by this edge.
    #[must_use]
    pub const fn kind(&self) -> PointerEdgeKind {
        self.kind
    }

    /// Returns whether accepting this edge must retire its pointer stream.
    #[must_use]
    pub const fn ends_stream(&self) -> bool {
        matches!(
            self.kind,
            PointerEdgeKind::ContactEnded(_)
                | PointerEdgeKind::StreamEnded
                | PointerEdgeKind::StreamCancelled(_)
        )
    }

    /// Returns the event-time location in this provider's frozen scope.
    #[must_use]
    pub const fn location(&self) -> PointerEdgeLocation {
        self.location
    }

    /// Creates a reducer-local view while retaining the original event identity.
    #[must_use]
    pub(crate) fn with_location(&self, location: PointerEdgeLocation) -> Self {
        let mut edge = self.clone();
        edge.location = location;
        edge
    }

    pub(crate) fn with_native_routes(&self, routes: NativePointerRoutes) -> Self {
        let mut edge = self.clone();
        edge.native_routes = Some(routes);
        edge
    }

    pub(crate) const fn native_routes(&self) -> Option<NativePointerRoutes> {
        self.native_routes
    }

    /// Returns the complete desktop route fact when this edge belongs to the
    /// desktop coordinate lane.
    #[must_use]
    pub const fn desktop_route(&self) -> Option<DesktopRouteFact> {
        self.location.desktop_route()
    }

    /// Returns the exact endpoint which delivered this edge.
    ///
    /// This fact is valid only for the edge itself. Consumers must not retain
    /// it as evidence of platform pointer capture or derive hover from it.
    #[must_use]
    pub const fn delivery_owner(&self) -> Authority<PointerEventDeliveryOwner> {
        self.delivery_owner
    }

    /// Returns the event-time pointer capture owner.
    #[must_use]
    pub const fn capture_owner(&self) -> Authority<PointerCaptureOwner> {
        self.capture_owner
    }
}

/// Complete provider watermark interval of ordered pointer edges.
///
/// The journal proves that its edges exactly and contiguously cover
/// `(previous, through]`. An empty journal is therefore valid exactly when the
/// two watermarks are equal. Clones share the immutable edges and authority
/// checkpoint until a clone attaches its own checkpoint.
#[derive(Debug, Clone, PartialEq)]
pub struct PointerEdgeJournal {
    previous: PointerEdgeSequence,
    through: PointerEdgeSequence,
    contents: Arc<PointerEdgeJournalContents>,
}

#[derive(Debug, Clone, PartialEq)]
struct PointerEdgeJournalContents {
    edges: Vec<PointerEdge>,
    authority_checkpoint: Option<PointerAuthorityCheckpoint>,
}

impl PointerEdgeJournal {
    /// Returns the fixed contents data shared by an empty journal's clones.
    pub(crate) const fn empty_owned_contents_capacity_bytes() -> usize {
        size_of::<PointerEdgeJournalContents>()
    }

    /// Returns contents data for one edge without an authority checkpoint.
    pub(crate) const fn single_edge_owned_contents_capacity_bytes() -> usize {
        size_of::<PointerEdgeJournalContents>() + size_of::<PointerEdge>()
    }

    /// Returns shared contents storage and its owned vector capacities.
    ///
    /// Excludes this journal handle and the Arc control block. The caller is
    /// responsible for counting shared contents only once across clones.
    pub(crate) fn owned_contents_capacity_bytes(&self) -> usize {
        let mut bytes = size_of::<PointerEdgeJournalContents>().saturating_add(
            self.contents
                .edges
                .capacity()
                .saturating_mul(size_of::<PointerEdge>()),
        );
        if let Some(PointerAuthorityCheckpoint {
            pointers: Authority::Known(pointers),
            ..
        }) = self.contents.authority_checkpoint.as_ref()
        {
            bytes = bytes.saturating_add(
                pointers
                    .capacity()
                    .saturating_mul(size_of::<PointerStateObservation>()),
            );
            for pointer in pointers {
                bytes = bytes.saturating_add(
                    pointer
                        .pressed_buttons
                        .capacity()
                        .saturating_mul(size_of::<PointerButton>()),
                );
            }
        }
        bytes
    }

    /// Creates a complete journal for `(previous, through]`.
    ///
    /// # Errors
    ///
    /// Returns [`PointerJournalError`] when the watermark interval is reversed
    /// or the supplied edges do not exactly and contiguously cover it.
    pub fn new(
        previous: PointerEdgeSequence,
        through: PointerEdgeSequence,
        edges: Vec<PointerEdge>,
    ) -> Result<Self, PointerJournalError> {
        Self::validate_interval(previous, through, &edges)?;

        Ok(Self {
            previous,
            through,
            contents: Arc::new(PointerEdgeJournalContents {
                edges,
                authority_checkpoint: None,
            }),
        })
    }

    /// Attaches the complete authority baseline observed at this interval's
    /// exclusive lower watermark.
    ///
    /// # Errors
    ///
    /// Returns an error when the checkpoint belongs to another watermark or a
    /// checkpoint was already attached to this journal value.
    pub fn with_authority_checkpoint(
        mut self,
        checkpoint: PointerAuthorityCheckpoint,
    ) -> Result<Self, PointerJournalError> {
        if checkpoint.observed_through() != self.previous {
            return Err(PointerJournalError::AuthorityCheckpointWatermarkMismatch {
                previous: self.previous,
                observed_through: checkpoint.observed_through(),
            });
        }
        if self.contents.authority_checkpoint.is_some() {
            return Err(PointerJournalError::AuthorityCheckpointAlreadyAttached {
                previous: self.previous,
            });
        }
        Arc::make_mut(&mut self.contents).authority_checkpoint = Some(checkpoint);
        Ok(self)
    }

    fn validate(&self) -> Result<(), PointerJournalError> {
        Self::validate_interval(self.previous, self.through, &self.contents.edges)
    }

    fn validate_interval(
        previous: PointerEdgeSequence,
        through: PointerEdgeSequence,
        edges: &[PointerEdge],
    ) -> Result<(), PointerJournalError> {
        if through < previous {
            return Err(PointerJournalError::WatermarkReversed { previous, through });
        }

        let mut cursor = previous;
        for edge in edges {
            let actual = edge.sequence();
            if let PointerEdgeKind::Scrolled(scroll) = edge.kind() {
                scroll
                    .validate()
                    .map_err(|source| PointerJournalError::InvalidScrollEdge {
                        sequence: actual,
                        source,
                    })?;
            }
            if actual <= cursor {
                return Err(PointerJournalError::SequenceNotIncreasing {
                    previous: cursor,
                    actual,
                });
            }
            if actual > through {
                return Err(PointerJournalError::SequenceBeyondThrough { actual, through });
            }

            let expected = cursor
                .checked_next()
                .ok_or(PointerJournalError::SequenceSpaceExhausted { after: cursor })?;
            if actual != expected {
                return Err(PointerJournalError::SequenceGap { expected, actual });
            }
            cursor = actual;
        }

        if cursor != through {
            return Err(PointerJournalError::RangeIncomplete {
                expected_through: through,
                actual_through: cursor,
            });
        }

        Ok(())
    }

    /// Returns the exclusive lower watermark of this complete interval.
    #[must_use]
    pub const fn previous(&self) -> PointerEdgeSequence {
        self.previous
    }

    /// Returns the inclusive upper watermark of this complete interval.
    #[must_use]
    pub const fn through(&self) -> PointerEdgeSequence {
        self.through
    }

    /// Returns the edges in provider order.
    #[must_use]
    pub fn edges(&self) -> &[PointerEdge] {
        &self.contents.edges
    }

    /// Returns the optional complete authority baseline for this interval.
    #[must_use]
    pub fn authority_checkpoint(&self) -> Option<&PointerAuthorityCheckpoint> {
        self.contents.authority_checkpoint.as_ref()
    }

    /// Returns the number of edges in this interval.
    #[must_use]
    pub fn len(&self) -> usize {
        self.contents.edges.len()
    }

    /// Returns whether this interval contains no edges.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.contents.edges.is_empty()
    }

    /// Consumes the journal and returns its provider-ordered edges.
    ///
    /// The vector is moved when this journal is the sole owner; otherwise the
    /// edges are copied so other journal clones retain their immutable contents.
    #[must_use]
    #[cfg(test)]
    pub fn into_edges(self) -> Vec<PointerEdge> {
        match Arc::try_unwrap(self.contents) {
            Ok(contents) => contents.edges,
            Err(contents) => contents.edges.clone(),
        }
    }
}

/// Structural error while constructing a complete pointer journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PointerJournalError {
    /// One scroll edge violated the typed phase or coordinate schema.
    #[error("pointer edge {sequence} contains an invalid scroll sample: {source}")]
    InvalidScrollEdge {
        /// Provider sequence of the malformed edge.
        sequence: PointerEdgeSequence,
        /// Typed scroll schema failure.
        source: ScrollEdgeError,
    },
    /// A checkpoint did not describe the journal's exclusive lower watermark.
    #[error(
        "pointer authority checkpoint covers {observed_through}, but journal starts at {previous}"
    )]
    AuthorityCheckpointWatermarkMismatch {
        /// Exclusive lower watermark required by the journal.
        previous: PointerEdgeSequence,
        /// Watermark actually covered by the checkpoint.
        observed_through: PointerEdgeSequence,
    },
    /// A journal value may carry only one complete authority baseline.
    #[error("pointer journal at watermark {previous} already has an authority checkpoint")]
    AuthorityCheckpointAlreadyAttached {
        /// Journal predecessor watermark.
        previous: PointerEdgeSequence,
    },
    /// The inclusive upper watermark preceded the exclusive lower watermark.
    #[error("pointer journal watermark {through} precedes {previous}")]
    WatermarkReversed {
        /// Exclusive lower watermark.
        previous: PointerEdgeSequence,
        /// Invalid inclusive upper watermark.
        through: PointerEdgeSequence,
    },
    /// An edge repeated or moved behind the last accepted sequence.
    #[error("pointer edge sequence {actual} does not follow increasing sequence {previous}")]
    SequenceNotIncreasing {
        /// Last accepted sequence.
        previous: PointerEdgeSequence,
        /// Repeated or descending sequence.
        actual: PointerEdgeSequence,
    },
    /// An edge exceeded the journal's declared upper watermark.
    #[error("pointer edge sequence {actual} exceeds journal watermark {through}")]
    SequenceBeyondThrough {
        /// Out-of-range edge sequence.
        actual: PointerEdgeSequence,
        /// Inclusive upper watermark.
        through: PointerEdgeSequence,
    },
    /// The provider omitted at least one sequence inside the declared interval.
    #[error("pointer journal expected sequence {expected}, but received {actual}")]
    SequenceGap {
        /// Next contiguous sequence required by the interval.
        expected: PointerEdgeSequence,
        /// Sequence actually supplied.
        actual: PointerEdgeSequence,
    },
    /// The sequence domain could not advance without wrapping.
    #[error("pointer edge sequence space is exhausted after {after}")]
    SequenceSpaceExhausted {
        /// Last accepted sequence.
        after: PointerEdgeSequence,
    },
    /// The supplied edges ended before the declared upper watermark.
    #[error(
        "pointer journal ends at {actual_through}, before declared watermark {expected_through}"
    )]
    RangeIncomplete {
        /// Inclusive upper watermark declared by the provider.
        expected_through: PointerEdgeSequence,
        /// Last sequence actually supplied.
        actual_through: PointerEdgeSequence,
    },
}

#[cfg(test)]
mod capacity_tests {
    use super::*;

    #[test]
    fn contents_capacity_counts_spare_storage_and_is_shared_by_clones() {
        let previous = PointerEdgeSequence::new(0);
        let through = PointerEdgeSequence::new(1);
        let mut edges = Vec::with_capacity(7);
        edges.push(PointerEdge::new(
            through,
            PointerId::new(1),
            PointerEdgeKind::Moved,
            PointerEdgeLocation::HostLocal {
                manipulation: Authority::Unknown(AuthorityUnavailableReason::NotReported),
                hover: Authority::Unknown(AuthorityUnavailableReason::NotReported),
            },
            Authority::Known(PointerCaptureOwner::None),
        ));
        let mut buttons = Vec::with_capacity(11);
        buttons.push(PointerButton::Primary);
        let buttons_ptr = buttons.as_ptr();
        let buttons_bytes = buttons.capacity() * size_of::<PointerButton>();
        let mut pointers = Vec::with_capacity(13);
        pointers.push(
            PointerStateObservation::new(
                PointerId::new(1),
                buttons,
                Authority::Known(PointerCaptureOwner::None),
            )
            .expect("the pointer state validates"),
        );
        assert!(edges.capacity() > edges.len());
        assert!(pointers.capacity() > pointers.len());
        assert!(pointers[0].pressed_buttons.capacity() > pointers[0].pressed_buttons.len());
        let expected = size_of::<PointerEdgeJournalContents>()
            + edges.capacity() * size_of::<PointerEdge>()
            + pointers.capacity() * size_of::<PointerStateObservation>()
            + buttons_bytes;
        let journal = PointerEdgeJournal::new(previous, through, edges)
            .expect("the complete journal validates")
            .with_authority_checkpoint(
                PointerAuthorityCheckpoint::known(previous, pointers)
                    .expect("the pointer roster validates"),
            )
            .expect("the checkpoint matches the journal");

        assert_eq!(journal.owned_contents_capacity_bytes(), expected);
        let cloned = journal.clone();
        assert!(Arc::ptr_eq(&journal.contents, &cloned.contents));
        assert_eq!(cloned.edges().as_ptr(), journal.edges().as_ptr());
        let Authority::Known(cloned_pointers) = cloned.authority_checkpoint().unwrap().pointers()
        else {
            panic!("the clone retains the known pointer roster");
        };
        assert_eq!(cloned_pointers[0].pressed_buttons.as_ptr(), buttons_ptr);
        assert_eq!(cloned.owned_contents_capacity_bytes(), expected);
        drop(journal);
        assert_eq!(cloned.owned_contents_capacity_bytes(), expected);
    }

    #[test]
    fn empty_journal_counts_only_its_shared_contents_storage() {
        let through = PointerEdgeSequence::new(0);
        let journal = PointerEdgeJournal::new(through, through, Vec::new())
            .expect("an empty journal at one watermark validates");

        assert_eq!(
            journal.owned_contents_capacity_bytes(),
            size_of::<PointerEdgeJournalContents>()
        );
    }
}
