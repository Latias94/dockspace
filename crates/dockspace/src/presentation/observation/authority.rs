//! Semantic output tickets, presented authority, and native staging capabilities.

use crate::engine::surface_recovery::SurfaceRecoveryObligationId;
use crate::graph::command::MovePayload;
use crate::ids::{EngineAuthorityDomainId, NativeCreateSagaId, SurfaceId};
use crate::platform::viewport::{CoordinateGeneration, ViewportBinding};
use crate::presentation::scene::SurfaceSceneStamp;

#[cfg(test)]
use super::PresentationStreamSerial;
use super::{HostFrameKey, HostPresentationEndpoint, HostPresentationStreamId};

/// Monotonic engine-local identity of one allocated semantic presentation output.
///
/// The representation remains crate-private so adapters cannot infer or mint
/// future tickets from an observed value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub(crate) struct PresentationOutputSerial(u64);

impl PresentationOutputSerial {
    #[cfg(test)]
    pub(crate) const fn new_for_test(value: u64) -> Self {
        Self(value)
    }

    pub(crate) const fn from_allocation(value: u64) -> Self {
        Self(value)
    }

    #[cfg(test)]
    pub(crate) const fn get(self) -> u64 {
        self.0
    }
}

/// Opaque capability for one exact core-committed semantic presentation output.
///
/// A ticket identifies scene output but never proves that a host actually
/// presented it. Concrete presentation proof is represented by a later
/// [`PresentedSurfaceAuthority`] created from a core-owned emission observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SurfacePresentationOutputTicket {
    authority_domain: EngineAuthorityDomainId,
    serial: PresentationOutputSerial,
    surface: SurfaceId,
    scene: SurfaceSceneStamp,
}

impl SurfacePresentationOutputTicket {
    pub(crate) const fn mint(
        authority_domain: EngineAuthorityDomainId,
        serial: PresentationOutputSerial,
        scene: SurfaceSceneStamp,
    ) -> Self {
        Self {
            authority_domain,
            serial,
            surface: scene.surface(),
            scene,
        }
    }

    /// Returns the sole logical surface whose output this ticket names.
    #[must_use]
    pub const fn surface(self) -> SurfaceId {
        self.surface
    }

    pub(crate) const fn was_issued_after(self, floor: PresentationOutputSerial) -> bool {
        self.serial.0 > floor.0
    }

    pub(crate) const fn scene_stamp(self) -> SurfaceSceneStamp {
        self.scene
    }

    #[cfg(test)]
    pub(crate) const fn serial(self) -> PresentationOutputSerial {
        self.serial
    }
}

/// Opaque interaction authority minted only after a core-owned final-presentation
/// observation proves one exact emission.
///
/// Pointer ingress will carry this capability instead of a naked scene stamp.
/// Its stream and emission identity bind interaction to one real output rather
/// than to an adapter-owned frame counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PresentedSurfaceAuthority {
    ticket: SurfacePresentationOutputTicket,
    coordinate_generation: CoordinateGeneration,
    stream: HostPresentationStreamId,
    emission: HostFrameKey,
    endpoint: HostPresentationEndpoint,
}

impl PresentedSurfaceAuthority {
    /// Mints authority from one core-owned final-presentation observation.
    pub(crate) const fn mint_observed(
        ticket: SurfacePresentationOutputTicket,
        stream: HostPresentationStreamId,
        emission: HostFrameKey,
        endpoint: HostPresentationEndpoint,
        coordinate_generation: CoordinateGeneration,
    ) -> Self {
        Self {
            ticket,
            coordinate_generation,
            stream,
            emission,
            endpoint,
        }
    }

    #[cfg(test)]
    pub(crate) const fn mint_observed_for_test(
        ticket: SurfacePresentationOutputTicket,
        coordinate_generation: CoordinateGeneration,
    ) -> Self {
        Self::mint_observed_for_test_with_emission(ticket, coordinate_generation, 1)
    }

    #[cfg(test)]
    pub(crate) const fn mint_observed_for_test_with_emission(
        ticket: SurfacePresentationOutputTicket,
        coordinate_generation: CoordinateGeneration,
        emission_ordinal: u64,
    ) -> Self {
        let stream = HostPresentationStreamId {
            authority_domain: ticket.authority_domain,
            serial: PresentationStreamSerial(1),
        };
        Self::mint_observed(
            ticket,
            stream,
            HostFrameKey {
                stream,
                ordinal: emission_ordinal,
            },
            HostPresentationEndpoint::Headless,
            coordinate_generation,
        )
    }

    /// Returns the sole logical surface whose interaction this authority covers.
    #[must_use]
    pub const fn surface(self) -> SurfaceId {
        self.ticket.surface()
    }

    /// Returns the exact native binding, if the observed output is native.
    #[must_use]
    pub const fn binding(self) -> Option<ViewportBinding> {
        match self.endpoint {
            HostPresentationEndpoint::Headless => None,
            HostPresentationEndpoint::Native(binding) => Some(binding),
        }
    }

    /// Returns the coordinate authority generation frozen by the observation.
    #[must_use]
    pub const fn coordinate_generation(self) -> CoordinateGeneration {
        self.coordinate_generation
    }

    /// Returns the core-owned stream that emitted the observed output.
    #[must_use]
    pub const fn stream(self) -> HostPresentationStreamId {
        self.stream
    }

    /// Returns the exact core-owned emission known to be finally presented.
    #[must_use]
    pub const fn emission(self) -> HostFrameKey {
        self.emission
    }

    /// Returns the endpoint frozen into the observed output.
    #[must_use]
    pub const fn endpoint(self) -> HostPresentationEndpoint {
        self.endpoint
    }

    /// Returns whether this authority proves the exact supplied semantic output.
    #[must_use]
    pub fn matches_output(self, output: SurfacePresentationOutputTicket) -> bool {
        self.ticket == output
    }

    /// Returns whether two observations authorize the same interaction geometry.
    ///
    /// A newer emission may refresh final-presentation provenance without
    /// changing the semantic scene, coordinates, or destination endpoint. Such
    /// a refresh must not clear a live preview merely because its concrete
    /// emission key advanced.
    pub(crate) fn same_interaction_semantics(self, other: Self) -> bool {
        self.ticket == other.ticket
            && self.coordinate_generation == other.coordinate_generation
            && self.endpoint == other.endpoint
    }

    /// A semantic transfer may outlive source repainting or a motion sample.
    /// Its source still needs the same measurement requirements, coordinates
    /// and endpoint; pointer interaction continues to require the exact ticket.
    pub(crate) fn same_presentation_requirements(self, other: Self) -> bool {
        self.ticket.scene.requirement() == other.ticket.scene.requirement()
            && self.coordinate_generation == other.coordinate_generation
            && self.endpoint == other.endpoint
    }

    pub(crate) const fn ticket(self) -> SurfacePresentationOutputTicket {
        self.ticket
    }
}

/// Why an internally observed presentation output could not become scene
/// interaction authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PresentationAuthorityRejection {
    /// The surface no longer belongs to the current scene roster.
    SurfaceOutsideRoster,
    /// The surface currently has no ready scene that can retain an output.
    SurfaceNotReady,
    /// The observed output is no longer the current candidate or retained fallback.
    TicketNotRetained {
        /// Current candidate output identity.
        candidate: SurfacePresentationOutputTicket,
        /// Retained fallback output identity, when one exists.
        paint_fallback: Option<SurfacePresentationOutputTicket>,
    },
    /// The retained output's popup, endpoint, or coordinate generation does not
    /// match the final-presentation proof.
    OutputProofMismatch {
        /// Output named by the rejected proof.
        ticket: SurfacePresentationOutputTicket,
    },
    /// A delayed observation attempted to replace newer concrete presentation
    /// provenance already retained by the scene.
    EmissionRegressed {
        /// The concrete emission currently authorizing interaction.
        current: HostFrameKey,
        /// The delayed concrete emission submitted for promotion.
        submitted: HostFrameKey,
    },
}

/// Core-private owner of exact native readiness and first-live admission.
///
/// Initial surfaces and recovery replacements establish an existing logical
/// surface without a retained create resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum NativeStagingOwner {
    NativeCreate {
        resource: NativeStagingResourceId,
    },
    RecoveryReplacement {
        destroyed_binding: ViewportBinding,
        recovery_obligation: SurfaceRecoveryObligationId,
    },
    InitialSurface {
        binding: ViewportBinding,
        recovery_obligation: SurfaceRecoveryObligationId,
    },
}

impl NativeStagingOwner {
    pub(crate) fn native_create(
        saga: NativeCreateSagaId,
        resource: NativeStagingResourceId,
    ) -> Option<Self> {
        if resource.saga() != saga {
            return None;
        }
        Some(Self::NativeCreate { resource })
    }

    pub(crate) const fn recovery_replacement(
        destroyed_binding: ViewportBinding,
        recovery_obligation: SurfaceRecoveryObligationId,
    ) -> Self {
        Self::RecoveryReplacement {
            destroyed_binding,
            recovery_obligation,
        }
    }

    pub(crate) const fn retained_resource(self) -> Option<NativeStagingResourceId> {
        match self {
            Self::NativeCreate { resource, .. } => Some(resource),
            Self::RecoveryReplacement { .. } | Self::InitialSurface { .. } => None,
        }
    }
}

/// Opaque identity of the retained source resource backing one native-create saga.
///
/// The identity is minted by the core and remains stable across preparation,
/// first-live admission, and exact compensation. Its private fields prevent a
/// host from borrowing source ownership from another engine or create saga.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NativeStagingResourceId {
    authority_domain: EngineAuthorityDomainId,
    saga: NativeCreateSagaId,
}

impl NativeStagingResourceId {
    pub(crate) const fn mint(
        authority_domain: EngineAuthorityDomainId,
        saga: NativeCreateSagaId,
    ) -> Self {
        Self {
            authority_domain,
            saga,
        }
    }

    pub(crate) const fn authority_domain(self) -> EngineAuthorityDomainId {
        self.authority_domain
    }

    pub(crate) const fn saga(self) -> NativeCreateSagaId {
        self.saga
    }
}

/// Immutable source content retained while a native-create saga is unresolved.
///
/// This descriptor names the exact presented source authority and logical move
/// payload. It does not grant mutation authority; the checked workspace command
/// remains the sole topology mutation protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeStagingResourceDescriptor {
    id: NativeStagingResourceId,
    source_presentation: PresentedSurfaceAuthority,
    payload: MovePayload,
}

impl NativeStagingResourceDescriptor {
    pub(crate) fn mint(
        id: NativeStagingResourceId,
        source_presentation: PresentedSurfaceAuthority,
        payload: MovePayload,
    ) -> Option<Self> {
        (id.authority_domain == source_presentation.ticket.authority_domain).then_some(Self {
            id,
            source_presentation,
            payload,
        })
    }

    /// Returns the stable resource identity retained by the core.
    #[must_use]
    pub const fn id(&self) -> NativeStagingResourceId {
        self.id
    }

    /// Returns the exact final-presentation authority of the source content.
    #[must_use]
    pub const fn source_presentation(&self) -> PresentedSurfaceAuthority {
        self.source_presentation
    }

    /// Returns the exact move payload frozen at the native tear-off release.
    #[must_use]
    #[cfg(test)]
    pub const fn payload(&self) -> &MovePayload {
        &self.payload
    }
}
