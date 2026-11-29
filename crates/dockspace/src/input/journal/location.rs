use crate::geometry::{LogicalPoint, PhysicalPoint};
use crate::ids::SurfaceId;
use crate::input::intent::Authority;
use crate::platform::viewport::{CoordinateGeneration, ViewportBinding, WindowBinding};
use crate::presentation::observation::PresentedSurfaceAuthority;

use super::DesktopRouteFact;

/// Event-time client coordinates for one exact native viewport incarnation.
///
/// The joined runtime retains the physical sample and its logical conversion
/// together. Core must validate the binding, coordinate generation, and exact
/// conversion before using the route for manipulation or local hover.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NativeSurfacePointerRoute {
    binding: ViewportBinding,
    coordinate_generation: CoordinateGeneration,
    client_position: PhysicalPoint,
    surface_position: LogicalPoint,
}

impl NativeSurfacePointerRoute {
    #[must_use]
    pub(crate) const fn new(
        binding: ViewportBinding,
        coordinate_generation: CoordinateGeneration,
        client_position: PhysicalPoint,
        surface_position: LogicalPoint,
    ) -> Self {
        Self {
            binding,
            coordinate_generation,
            client_position,
            surface_position,
        }
    }

    /// Returns the exact native viewport incarnation observed with the sample.
    #[must_use]
    pub const fn binding(self) -> ViewportBinding {
        self.binding
    }

    /// Returns the coordinate generation used for this sample's conversion.
    #[must_use]
    pub const fn coordinate_generation(self) -> CoordinateGeneration {
        self.coordinate_generation
    }

    /// Returns the physical position relative to the native client area.
    #[must_use]
    pub const fn client_position(self) -> PhysicalPoint {
        self.client_position
    }

    /// Returns the logical position computed at event time.
    #[must_use]
    pub const fn surface_position(self) -> LogicalPoint {
        self.surface_position
    }
}

/// Original physical client sample for one exact window coordinate generation.
///
/// A sample identifies neither a logical surface nor a hover target. Core derives
/// those independently at the edge's reducer ordinal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NativeLocalPointerRoute {
    binding: WindowBinding,
    coordinate_generation: CoordinateGeneration,
    client_position: PhysicalPoint,
}

impl NativeLocalPointerRoute {
    pub(crate) const fn new(
        binding: WindowBinding,
        coordinate_generation: CoordinateGeneration,
        client_position: PhysicalPoint,
    ) -> Self {
        Self {
            binding,
            coordinate_generation,
            client_position,
        }
    }

    #[must_use]
    pub const fn binding(self) -> WindowBinding {
        self.binding
    }

    #[must_use]
    pub const fn coordinate_generation(self) -> CoordinateGeneration {
        self.coordinate_generation
    }

    #[must_use]
    pub const fn client_position(self) -> PhysicalPoint {
        self.client_position
    }
}

/// Reducer-local projections of one immutable physical edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NativePointerRoutes {
    pub(crate) manipulation: Option<NativeSurfacePointerRoute>,
    pub(crate) hover: Option<NativeSurfacePointerRoute>,
}

/// Event-time route into one presented surface of a local presentation host.
///
/// The engine validates that the authority belongs to the provider's host and
/// names a current headless presentation. A local route never proves that the
/// desktop pointer is outside all windows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HostLocalPointerRoute {
    authority: PresentedSurfaceAuthority,
    position: LogicalPoint,
}

impl HostLocalPointerRoute {
    /// Creates a route whose host eligibility must still be validated by core.
    #[must_use]
    pub(crate) const fn new(authority: PresentedSurfaceAuthority, position: LogicalPoint) -> Self {
        Self {
            authority,
            position,
        }
    }

    /// Returns the logical surface named by the presented authority.
    #[must_use]
    pub const fn surface(self) -> SurfaceId {
        self.authority.surface()
    }

    /// Returns the exact presented output authorizing this route.
    #[must_use]
    pub const fn authority(self) -> PresentedSurfaceAuthority {
        self.authority
    }

    /// Returns the event-time position in the presented surface's coordinates.
    #[must_use]
    pub const fn position(self) -> LogicalPoint {
        self.position
    }
}

/// Event-time position and hover facts in the coordinate lane carried by one edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerEdgeLocation {
    /// Desktop-global physical route facts.
    ///
    /// A known docking hover includes a binding-incarnation and local point;
    /// the core validates both before it can request or accept a receiver hit.
    Desktop { route: DesktopRouteFact },
    /// Client coordinates observed by the joined native backend.
    ///
    /// This lane proves neither global hover nor desktop outside-all facts.
    NativeLocal {
        /// Exact native binding and event-time client-to-logical conversion.
        route: Authority<NativeLocalPointerRoute>,
    },
    /// Client and desktop facts reported for one explicit native handoff.
    ///
    /// Recording both locations grants no desktop authority. Core must prove
    /// gesture continuity and their exact mapping before using a desktop view.
    NativeLocalToDesktop {
        /// Immutable event-time client coordinates in the source viewport.
        local: NativeLocalPointerRoute,
        /// Independently observed desktop position and native hover facts.
        desktop: DesktopRouteFact,
    },
    /// Independent manipulation and hover routes within one presentation host.
    ///
    /// Unknown routes do not imply desktop outside-all authority.
    HostLocal {
        /// Presented route used to continue the current manipulation.
        manipulation: Authority<HostLocalPointerRoute>,
        /// Presented route under the pointer, independent of capture.
        hover: Authority<HostLocalPointerRoute>,
    },
}

/// Coordinate lane carried by one pointer edge.
///
/// This is exposed in ledger diagnostics so a provider can distinguish a
/// desktop, native-local, handoff, or host-local scope mismatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerEdgeLocationLane {
    Desktop,
    NativeLocal,
    NativeLocalToDesktop,
    HostLocal,
}

impl PointerEdgeLocation {
    pub(super) const fn lane(self) -> PointerEdgeLocationLane {
        match self {
            Self::Desktop { .. } => PointerEdgeLocationLane::Desktop,
            Self::NativeLocal { .. } => PointerEdgeLocationLane::NativeLocal,
            Self::NativeLocalToDesktop { .. } => PointerEdgeLocationLane::NativeLocalToDesktop,
            Self::HostLocal { .. } => PointerEdgeLocationLane::HostLocal,
        }
    }

    /// Returns the complete desktop route fact for a desktop edge.
    ///
    /// An explicit handoff returns `None` until core validates a desktop view.
    #[must_use]
    pub const fn desktop_route(self) -> Option<DesktopRouteFact> {
        match self {
            Self::Desktop { route } => Some(route),
            Self::NativeLocal { .. }
            | Self::NativeLocalToDesktop { .. }
            | Self::HostLocal { .. } => None,
        }
    }
}
