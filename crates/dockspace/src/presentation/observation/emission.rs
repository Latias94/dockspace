//! Host paint output, stream admission, and concrete emissions.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::ids::{HostPresentationAttemptId, ReducerTickId, SurfaceId};
use crate::interaction::{ContainedTransformPreviewToken, PreviewToken};
use crate::platform::viewport::CoordinateGeneration;
use crate::presentation::scene::SurfacePlanScene;

use super::{
    HostFrameKey, HostPresentationEndpoint, HostPresentationStreamId, PendingPresentationScene,
    PresentationHostLease, PresentationLedger, PresentationLedgerError,
    PresentationStreamLifecycle, PresentationStreamRetirementCause, PresentationStreamState,
    SurfacePresentationOutputTicket,
};

/// Transient interaction visuals actually included in one host paint.
///
/// These tokens are core-minted at frame begin. A later final-presentation
/// observation can therefore prove that the exact preview, rather than merely
/// the same scene geometry, reached the screen after its publication.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct HostInteractionPresentation {
    drag_preview: Option<PreviewToken>,
    contained_transform_preview: Option<ContainedTransformPreviewToken>,
}

impl HostInteractionPresentation {
    /// Records the exact transient interaction visuals included in one host paint.
    #[must_use]
    pub const fn new(
        drag_preview: Option<PreviewToken>,
        contained_transform_preview: Option<ContainedTransformPreviewToken>,
    ) -> Self {
        Self {
            drag_preview,
            contained_transform_preview,
        }
    }

    /// Returns the exact drag preview included in this paint, when any.
    #[must_use]
    pub const fn drag_preview(self) -> Option<PreviewToken> {
        self.drag_preview
    }

    /// Returns the exact contained-transform preview included in this paint.
    #[must_use]
    pub const fn contained_transform_preview(self) -> Option<ContainedTransformPreviewToken> {
        self.contained_transform_preview
    }
}

/// Semantic payload emitted by one actual host render pass.
///
/// A paint ticket may occur in several emissions. Bootstrap and unavailable
/// output are tracked too so that their stream lifecycle cannot be inferred
/// from callback absence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostPresentationOutputPayload {
    /// One semantic scene output and its frozen interaction visuals were painted.
    Paint {
        /// Exact semantic scene output painted by the host.
        scene: SurfacePresentationOutputTicket,
        /// Coordinate authority frozen into that semantic output.
        coordinate_generation: CoordinateGeneration,
        /// Transient core-owned visuals painted above that scene.
        interaction: HostInteractionPresentation,
    },
    /// A bootstrap placeholder was actually painted.
    Bootstrap,
    /// An unavailable placeholder was actually painted.
    #[allow(
        dead_code,
        reason = "Retained internal protocol case is matched by the shared reducer and exercised by protocol tests"
    )]
    Unavailable,
}

impl HostPresentationOutputPayload {
    /// Returns the painted semantic scene ticket, when this is a paint output.
    #[must_use]
    pub const fn scene(self) -> Option<SurfacePresentationOutputTicket> {
        match self {
            Self::Paint { scene, .. } => Some(scene),
            Self::Bootstrap | Self::Unavailable => None,
        }
    }

    /// Returns the coordinate authority frozen into a painted semantic output.
    #[must_use]
    pub const fn coordinate_generation(self) -> Option<CoordinateGeneration> {
        match self {
            Self::Paint {
                coordinate_generation,
                ..
            } => Some(coordinate_generation),
            Self::Bootstrap | Self::Unavailable => None,
        }
    }

    /// Returns the exact transient visuals included in this paint.
    #[must_use]
    pub const fn interaction(self) -> Option<HostInteractionPresentation> {
        match self {
            Self::Paint { interaction, .. } => Some(interaction),
            Self::Bootstrap | Self::Unavailable => None,
        }
    }
}

/// Whether a terminal renderer result must schedule another host boundary.
///
/// Ordinary presentation provenance does not require an immediate follow-up:
/// the next platform or application event can observe it. Finite interaction
/// and native-lifecycle barriers instead require one more causal boundary once
/// the renderer supplies the exact result that can settle them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum HostPresentationContinuation {
    /// The result records provenance only and must not drive another frame.
    #[default]
    None,
    /// Continue only after the renderer proves a successful final presentation.
    Presented,
    /// Continue after any terminal renderer result, including rejection.
    Terminal,
}

/// Core record returned after one actual host presentation emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HostPresentationOutput {
    key: HostFrameKey,
    stream: HostPresentationStreamId,
    surface: SurfaceId,
    endpoint: HostPresentationEndpoint,
    payload: HostPresentationOutputPayload,
    continuation: HostPresentationContinuation,
}

/// Opaque request identity returned while one core host frame stages an actual
/// paint result.
///
/// This is not a presentation proof. It only binds an adapter's post-paint
/// record to the output that appears in the successful transition for the
/// same host lease and predecessor reducer tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostPresentationEmissionRequest {
    host: PresentationHostLease,
    predecessor_tick: ReducerTickId,
    attempt: HostPresentationAttemptId,
    ordinal: u64,
}

impl HostPresentationEmissionRequest {
    pub(crate) const fn new(
        host: PresentationHostLease,
        predecessor_tick: ReducerTickId,
        attempt: HostPresentationAttemptId,
        ordinal: u64,
    ) -> Self {
        Self {
            host,
            predecessor_tick,
            attempt,
            ordinal,
        }
    }

    pub(crate) const fn host(self) -> PresentationHostLease {
        self.host
    }

    pub(crate) const fn predecessor_tick(self) -> ReducerTickId {
        self.predecessor_tick
    }

    pub(crate) const fn attempt(self) -> HostPresentationAttemptId {
        self.attempt
    }

    pub(crate) const fn ordinal(self) -> u64 {
        self.ordinal
    }
}

/// One actual paint result paired with the core output identity minted only
/// after the host frame committed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HostPresentationEmission {
    request: HostPresentationEmissionRequest,
    output: HostPresentationOutput,
}

impl HostPresentationEmission {
    pub(crate) const fn new(
        request: HostPresentationEmissionRequest,
        output: HostPresentationOutput,
    ) -> Self {
        Self { request, output }
    }

    /// Returns the frame-local request supplied after the actual paint.
    #[must_use]
    #[cfg(test)]
    pub const fn request(self) -> HostPresentationEmissionRequest {
        self.request
    }

    /// Returns the core-minted stream and emission identity.
    #[must_use]
    pub const fn output(self) -> HostPresentationOutput {
        self.output
    }
}

impl HostPresentationOutput {
    /// Returns the concrete emission key that a host may later observe.
    #[must_use]
    pub const fn key(self) -> HostFrameKey {
        self.key
    }

    /// Returns the stream that emitted this output.
    #[must_use]
    pub const fn stream(self) -> HostPresentationStreamId {
        self.stream
    }

    /// Returns the logical surface rendered by this emission.
    #[must_use]
    pub const fn surface(self) -> SurfaceId {
        self.surface
    }

    /// Returns the exact endpoint frozen for this emission.
    #[must_use]
    pub const fn endpoint(self) -> HostPresentationEndpoint {
        self.endpoint
    }

    /// Returns the semantic payload rendered by this emission.
    #[must_use]
    pub const fn payload(self) -> HostPresentationOutputPayload {
        self.payload
    }

    /// Returns the core-owned scheduling contract for this renderer result.
    #[must_use]
    #[cfg(test)]
    pub const fn continuation(self) -> HostPresentationContinuation {
        self.continuation
    }
}

/// Exact stream reuse or endpoint succession observed before encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PresentationStreamAdmission {
    Existing(HostPresentationStreamId),
    New,
    EndpointHandoff {
        predecessor: HostPresentationStreamId,
    },
}

impl PresentationLedger {
    /// Iterates every concrete emission which has not reached an authoritative terminal
    /// settlement watermark.
    pub(crate) fn pending_output_keys(&self) -> impl Iterator<Item = HostFrameKey> + '_ {
        self.streams
            .values()
            .flat_map(|stream| stream.pending.keys().copied())
    }

    /// Finds already emitted copies of this exact preview in its current stream.
    /// A later release inherits their terminal obligations without treating any
    /// unobserved output as presented or admitting a superseded endpoint.
    pub(crate) fn pending_drag_preview_output_keys(
        &self,
        preview: PreviewToken,
    ) -> impl Iterator<Item = HostFrameKey> + '_ {
        self.active_streams
            .get(&preview.scene().surface())
            .and_then(|stream| self.streams.get(stream))
            .filter(|stream| stream.lifecycle == PresentationStreamLifecycle::Active)
            .into_iter()
            .flat_map(|stream| stream.pending.iter())
            .filter_map(move |(key, output)| {
                output
                    .payload
                    .interaction()
                    .is_some_and(|interaction| interaction.drag_preview() == Some(preview))
                    .then_some(*key)
            })
    }

    pub(crate) fn stream_admission(
        &self,
        host: PresentationHostLease,
        surface: SurfaceId,
        endpoint: HostPresentationEndpoint,
    ) -> PresentationStreamAdmission {
        let Some((stream, active_host, active_endpoint)) = self.active_surface_scope(surface)
        else {
            return PresentationStreamAdmission::New;
        };
        if active_host != host {
            return PresentationStreamAdmission::New;
        }
        if active_endpoint == endpoint {
            return PresentationStreamAdmission::Existing(stream);
        }
        if self.streams[&stream].pending.is_empty() {
            PresentationStreamAdmission::EndpointHandoff {
                predecessor: stream,
            }
        } else {
            PresentationStreamAdmission::New
        }
    }

    pub(crate) fn is_endpoint_handoff(
        &self,
        predecessor: HostPresentationStreamId,
        successor: HostPresentationStreamId,
    ) -> bool {
        let (Some(previous), Some(next)) =
            (self.streams.get(&predecessor), self.streams.get(&successor))
        else {
            return false;
        };
        previous.host == next.host
            && previous.surface == next.surface
            && previous.endpoint != next.endpoint
            && previous.lifecycle
                == PresentationStreamLifecycle::Retiring(
                    PresentationStreamRetirementCause::EndpointSuperseded,
                )
            && previous.pending.is_empty()
            && next.lifecycle == PresentationStreamLifecycle::Active
            && self.active_streams.get(&next.surface) == Some(&successor)
    }

    #[cfg(test)]
    pub(crate) fn emit(
        &mut self,
        lease: PresentationHostLease,
        surface: SurfaceId,
        endpoint: HostPresentationEndpoint,
        payload: HostPresentationOutputPayload,
    ) -> Result<HostPresentationOutput, PresentationLedgerError> {
        self.emit_with_continuation(
            lease,
            surface,
            endpoint,
            payload,
            HostPresentationContinuation::None,
            None,
        )
    }

    pub(crate) fn emit_with_continuation(
        &mut self,
        lease: PresentationHostLease,
        surface: SurfaceId,
        endpoint: HostPresentationEndpoint,
        payload: HostPresentationOutputPayload,
        continuation: HostPresentationContinuation,
        scene: Option<Arc<SurfacePlanScene>>,
    ) -> Result<HostPresentationOutput, PresentationLedgerError> {
        self.validate_lease(lease)?;
        if let HostPresentationOutputPayload::Paint { scene, .. } = payload
            && scene.surface() != surface
        {
            return Err(PresentationLedgerError::OutputSurfaceMismatch {
                surface,
                ticket_surface: scene.surface(),
            });
        }
        let stream = self.active_stream_for(lease, surface, endpoint)?;
        let state = self
            .streams
            .get_mut(&stream)
            .ok_or(PresentationLedgerError::UnknownStream { stream })?;
        let ordinal = state
            .next_output_ordinal
            .checked_add(1)
            .ok_or(PresentationLedgerError::OutputOrdinalExhausted { stream })?;
        state.next_output_ordinal = ordinal;
        let key = HostFrameKey { stream, ordinal };
        let previous = state
            .pending
            .insert(key, PendingPresentationScene { payload, scene });
        debug_assert!(previous.is_none());
        Ok(HostPresentationOutput {
            key,
            stream,
            surface,
            endpoint,
            payload,
            continuation,
        })
    }

    fn active_stream_for(
        &mut self,
        lease: PresentationHostLease,
        surface: SurfaceId,
        endpoint: HostPresentationEndpoint,
    ) -> Result<HostPresentationStreamId, PresentationLedgerError> {
        let existing = self.active_streams.get(&surface).copied().filter(|stream| {
            self.streams.get(stream).is_some_and(|state| {
                state.host == lease
                    && state.endpoint == endpoint
                    && state.lifecycle == PresentationStreamLifecycle::Active
            })
        });
        if let Some(stream) = existing {
            return Ok(stream);
        }

        let active_stream = self.active_streams.get(&surface).copied();
        let active_host = active_stream
            .and_then(|stream| self.streams.get(&stream).map(|state| (stream, state.host)));
        let retired_stream_for_surface = self.host(lease)?.streams.iter().copied().find(|stream| {
            self.streams.get(stream).is_some_and(|state| {
                state.surface == surface
                    && matches!(state.lifecycle, PresentationStreamLifecycle::Retiring(_))
            })
        });
        if let Some((active_stream, active_host)) = active_host
            && active_host != lease
            && retired_stream_for_surface.is_some()
        {
            // A foreign host has taken ownership. The superseded host may
            // settle its existing streams but cannot create any successor,
            // regardless of endpoint, and steal the surface back.
            return Err(PresentationLedgerError::SupersededHostCannotEmit {
                host: lease,
                surface,
                active_stream,
            });
        }
        if let Some(stream) = self.host(lease)?.streams.iter().copied().find(|stream| {
            self.streams.get(stream).is_some_and(|state| {
                state.surface == surface
                    && state.endpoint == endpoint
                    && matches!(
                        state.lifecycle,
                        PresentationStreamLifecycle::Retiring(cause)
                            if endpoint != HostPresentationEndpoint::Headless
                                || cause != PresentationStreamRetirementCause::SurfaceRemoved
                    )
            })
        }) {
            // Only surface removal permits a same-host headless successor with a new
            // stream identity. Native endpoints and other retirement causes keep their
            // reuse guard until the exact retiring stream has been reclaimed.
            return Err(PresentationLedgerError::RetiredEndpointCannotEmit {
                surface,
                endpoint,
                stream,
            });
        }

        let serial = self
            .last_stream_serial
            .checked_next()
            .ok_or(PresentationLedgerError::StreamIdExhausted)?;
        let stream = HostPresentationStreamId {
            authority_domain: self.authority_domain,
            serial,
        };
        self.last_stream_serial = serial;
        if let Some(previous) = self.active_streams.insert(surface, stream)
            && let Some(previous) = self.streams.get_mut(&previous)
        {
            previous.lifecycle = PresentationStreamLifecycle::Retiring(
                PresentationStreamRetirementCause::EndpointSuperseded,
            );
        }
        self.streams.insert(
            stream,
            PresentationStreamState {
                host: lease,
                surface,
                endpoint,
                lifecycle: PresentationStreamLifecycle::Active,
                next_output_ordinal: 0,
                last_capture_generation: None,
                settled_through: None,
                pending: BTreeMap::new(),
            },
        );
        let host = self
            .hosts
            .get_mut(&lease)
            .ok_or(PresentationLedgerError::UnknownHostLease)?;
        host.streams.insert(stream);
        Ok(stream)
    }
}
