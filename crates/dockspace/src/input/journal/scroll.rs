use thiserror::Error;

use crate::ids::SurfaceId;
use crate::input::intent::Authority;
use crate::input::scroll::{ScrollDelta, ScrollEvent, ScrollPhase};
use crate::platform::viewport::{CoordinateGeneration, ViewportBinding, WindowBinding};
use crate::presentation::observation::PresentationHostLease;

use super::{
    ScrollCancelReason, ScrollDeviceId, ScrollModifiers, ScrollMomentum, ScrollSequenceId,
};

/// Finite two-axis content movement retained without float equality ambiguity.
///
/// Negative zero is canonicalized to positive zero. NaN and infinity are
/// rejected before an edge can enter a journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FiniteScrollVector {
    x_bits: u64,
    y_bits: u64,
}

/// Exact coordinate authority used to convert one physical-pixel scroll sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PhysicalScrollCoordinates {
    binding: WindowBinding,
    coordinate_generation: CoordinateGeneration,
}

/// Unit retained for one raw scroll sample until its exact receiver is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValidatedScrollDelta {
    /// Native physical pixels with explicit known-or-unknown conversion authority.
    PhysicalPixels {
        /// Raw content movement.
        delta: FiniteScrollVector,
        /// Exact binding and coordinate generation, or why they were unavailable.
        coordinates: Authority<PhysicalScrollCoordinates>,
    },
    /// Renderer-independent logical points.
    LogicalPoints(FiniteScrollVector),
    /// Provider line units, converted only after receiver selection.
    Lines(FiniteScrollVector),
    /// Provider page units, converted only after receiver selection.
    Pages(FiniteScrollVector),
}

/// Native phase of one scroll edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrollEdgePhase {
    /// One independent wheel step which owns no persistent session.
    Discrete,
    /// Start one provider-defined smooth sequence.
    Begin,
    /// Continue one existing smooth sequence.
    Update,
    /// Apply an optional final sample and terminate the sequence.
    End,
    /// Terminate without applying a sample.
    Cancel(ScrollCancelReason),
}

/// Exact presentation endpoint which physically received one scroll edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ScrollDeliveryEndpoint {
    host: PresentationHostLease,
    surface: SurfaceId,
    binding: Option<ViewportBinding>,
    coordinate_generation: CoordinateGeneration,
}

/// Lossless raw scroll sample carried by one pointer edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollEdge {
    device: ScrollDeviceId,
    sequence: Option<ScrollSequenceId>,
    phase: ScrollEdgePhase,
    delta: Option<ValidatedScrollDelta>,
    momentum: ScrollMomentum,
    modifiers: ScrollModifiers,
    delivery: Authority<ScrollDeliveryEndpoint>,
}

/// Structural failure while constructing or validating a scroll edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ScrollEdgeError {
    /// One delta component was NaN or infinite.
    #[error("scroll delta component {axis} must be finite")]
    NonFiniteDelta {
        /// Invalid vector axis.
        axis: &'static str,
    },
    /// Phase, sequence token, and optional delta violate the scroll schema.
    #[error("scroll phase {phase:?} has an invalid sequence-token or delta shape")]
    InvalidPhaseShape {
        /// Rejected native phase.
        phase: ScrollEdgePhase,
    },
    /// A native delivery binding named another logical surface.
    #[error(
        "scroll delivery surface {surface} differs from native binding surface {binding_surface}"
    )]
    DeliverySurfaceMismatch {
        /// Declared logical delivery surface.
        surface: SurfaceId,
        /// Surface frozen into the native binding.
        binding_surface: SurfaceId,
    },
    /// Delivery host and binding belong to different engine authority domains.
    #[error("scroll delivery host and native binding belong to different authority domains")]
    DeliveryAuthorityDomainMismatch,
    /// Physical pixel scale authority did not match the delivery endpoint.
    #[error("physical scroll delta binding or coordinate generation differs from delivery")]
    PhysicalDeltaEndpointMismatch,
}

impl FiniteScrollVector {
    /// Creates a finite content-movement vector.
    ///
    /// # Errors
    ///
    /// Returns [`ScrollEdgeError::NonFiniteDelta`] when either component is NaN
    /// or infinite.
    pub fn new(x: f64, y: f64) -> Result<Self, ScrollEdgeError> {
        if !x.is_finite() {
            return Err(ScrollEdgeError::NonFiniteDelta { axis: "x" });
        }
        if !y.is_finite() {
            return Err(ScrollEdgeError::NonFiniteDelta { axis: "y" });
        }
        Ok(Self {
            x_bits: canonical_scroll_component(x).to_bits(),
            y_bits: canonical_scroll_component(y).to_bits(),
        })
    }

    /// Returns horizontal content movement.
    #[must_use]
    pub const fn x(self) -> f64 {
        f64::from_bits(self.x_bits)
    }

    /// Returns vertical content movement.
    #[must_use]
    pub const fn y(self) -> f64 {
        f64::from_bits(self.y_bits)
    }
}

const fn canonical_scroll_component(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}
impl ValidatedScrollDelta {
    fn from_raw(
        delta: ScrollDelta,
        coordinates: Authority<PhysicalScrollCoordinates>,
    ) -> Result<Self, ScrollEdgeError> {
        Ok(match delta {
            ScrollDelta::PhysicalPixels { x, y } => Self::PhysicalPixels {
                delta: FiniteScrollVector::new(x, y)?,
                coordinates,
            },
            ScrollDelta::LogicalPoints { x, y } => {
                Self::LogicalPoints(FiniteScrollVector::new(x, y)?)
            }
            ScrollDelta::Lines { x, y } => Self::Lines(FiniteScrollVector::new(x, y)?),
            ScrollDelta::Pages { x, y } => Self::Pages(FiniteScrollVector::new(x, y)?),
        })
    }

    /// Returns the raw two-axis content movement.
    #[must_use]
    pub const fn vector(self) -> FiniteScrollVector {
        match self {
            Self::PhysicalPixels { delta, .. }
            | Self::LogicalPoints(delta)
            | Self::Lines(delta)
            | Self::Pages(delta) => delta,
        }
    }
}
impl PhysicalScrollCoordinates {
    /// Creates exact conversion authority for one physical-pixel sample.
    #[must_use]
    pub const fn new(binding: WindowBinding, coordinate_generation: CoordinateGeneration) -> Self {
        Self {
            binding,
            coordinate_generation,
        }
    }

    /// Returns the native viewport incarnation whose scale converts the sample.
    #[must_use]
    pub const fn binding(self) -> WindowBinding {
        self.binding
    }

    /// Returns the exact coordinate generation observed with the sample.
    #[must_use]
    pub const fn coordinate_generation(self) -> CoordinateGeneration {
        self.coordinate_generation
    }
}
impl ScrollDeliveryEndpoint {
    /// Creates one endpoint-bound delivery fact.
    ///
    /// # Errors
    ///
    /// Returns [`ScrollEdgeError`] when a native binding names another surface
    /// or engine authority domain.
    pub fn new(
        host: PresentationHostLease,
        surface: SurfaceId,
        binding: Option<ViewportBinding>,
        coordinate_generation: CoordinateGeneration,
    ) -> Result<Self, ScrollEdgeError> {
        if let Some(binding) = binding {
            if binding.surface() != surface {
                return Err(ScrollEdgeError::DeliverySurfaceMismatch {
                    surface,
                    binding_surface: binding.surface(),
                });
            }
            if binding.authority_domain() != host.authority_domain() {
                return Err(ScrollEdgeError::DeliveryAuthorityDomainMismatch);
            }
        }
        Ok(Self {
            host,
            surface,
            binding,
            coordinate_generation,
        })
    }

    /// Returns the presentation host which received the edge.
    #[must_use]
    pub const fn host(self) -> PresentationHostLease {
        self.host
    }

    /// Returns the logical surface which received the edge.
    #[must_use]
    pub const fn surface(self) -> SurfaceId {
        self.surface
    }

    /// Returns the exact native binding, when delivery was native.
    #[must_use]
    pub const fn binding(self) -> Option<ViewportBinding> {
        self.binding
    }

    /// Returns the coordinate generation observed at delivery.
    #[must_use]
    pub const fn coordinate_generation(self) -> CoordinateGeneration {
        self.coordinate_generation
    }
}
impl ScrollEdge {
    pub(crate) fn from_event(
        event: ScrollEvent,
        delivery: Authority<ScrollDeliveryEndpoint>,
        coordinates: Authority<PhysicalScrollCoordinates>,
    ) -> Result<Self, ScrollEdgeError> {
        let (sequence, phase, delta) = match event.phase() {
            ScrollPhase::Discrete { delta } => (None, ScrollEdgePhase::Discrete, Some(delta)),
            ScrollPhase::Begin { sequence, delta } => {
                (Some(sequence), ScrollEdgePhase::Begin, delta)
            }
            ScrollPhase::Update { sequence, delta } => {
                (Some(sequence), ScrollEdgePhase::Update, Some(delta))
            }
            ScrollPhase::End { sequence, delta } => (Some(sequence), ScrollEdgePhase::End, delta),
            ScrollPhase::Cancel { sequence, reason } => {
                (Some(sequence), ScrollEdgePhase::Cancel(reason), None)
            }
        };
        let delta = delta
            .map(|delta| ValidatedScrollDelta::from_raw(delta, coordinates))
            .transpose()?;
        Self::new(
            event.device(),
            sequence,
            phase,
            delta,
            event.momentum(),
            event.modifiers(),
            delivery,
        )
    }

    /// Creates and structurally validates one scroll sample.
    ///
    /// # Errors
    ///
    /// Returns [`ScrollEdgeError`] when phase, sequence, delta, or physical
    /// coordinate facts do not form a legal edge.
    pub fn new(
        device: ScrollDeviceId,
        sequence: Option<ScrollSequenceId>,
        phase: ScrollEdgePhase,
        delta: Option<ValidatedScrollDelta>,
        momentum: ScrollMomentum,
        modifiers: ScrollModifiers,
        delivery: Authority<ScrollDeliveryEndpoint>,
    ) -> Result<Self, ScrollEdgeError> {
        let edge = Self {
            device,
            sequence,
            phase,
            delta,
            momentum,
            modifiers,
            delivery,
        };
        edge.validate()?;
        Ok(edge)
    }

    pub(super) fn validate(self) -> Result<(), ScrollEdgeError> {
        let legal_shape = match self.phase {
            ScrollEdgePhase::Discrete => self.sequence.is_none() && self.delta.is_some(),
            ScrollEdgePhase::Begin => self.sequence.is_some(),
            ScrollEdgePhase::Update => self.sequence.is_some() && self.delta.is_some(),
            ScrollEdgePhase::End => self.sequence.is_some(),
            ScrollEdgePhase::Cancel(_) => self.sequence.is_some() && self.delta.is_none(),
        };
        if !legal_shape {
            return Err(ScrollEdgeError::InvalidPhaseShape { phase: self.phase });
        }
        if let (
            Some(ValidatedScrollDelta::PhysicalPixels {
                coordinates: Authority::Known(coordinates),
                ..
            }),
            Authority::Known(delivery),
        ) = (self.delta, self.delivery)
            && delivery.binding().map(ViewportBinding::window) != Some(coordinates.binding())
        {
            return Err(ScrollEdgeError::PhysicalDeltaEndpointMismatch);
        }
        Ok(())
    }

    /// Returns the provider-owned device identity.
    #[must_use]
    pub const fn device(self) -> ScrollDeviceId {
        self.device
    }

    /// Returns the provider sequence token for a phaseful sample.
    #[must_use]
    pub const fn sequence(self) -> Option<ScrollSequenceId> {
        self.sequence
    }

    /// Returns the native scroll phase.
    #[must_use]
    pub const fn phase(self) -> ScrollEdgePhase {
        self.phase
    }

    /// Returns the optional raw delta.
    #[must_use]
    pub const fn delta(self) -> Option<ValidatedScrollDelta> {
        self.delta
    }

    /// Returns the event-time modifier authority.
    #[must_use]
    pub const fn modifiers(self) -> ScrollModifiers {
        self.modifiers
    }

    /// Returns the physical delivery endpoint authority.
    #[must_use]
    pub const fn delivery(self) -> Authority<ScrollDeliveryEndpoint> {
        self.delivery
    }
}
