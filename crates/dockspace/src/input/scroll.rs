//! Provider-owned wheel and trackpad facts shared by both pointer lanes.

/// Provider-owned identity of one physical or virtual scroll device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct ScrollDeviceId(u64);

/// Provider-owned monotonic identity of one explicitly phaseful smooth-scroll sequence.
///
/// Identities must increase strictly across every smooth-scroll sequence emitted
/// by one provider lease. A provider which resets or exhausts this counter
/// must replace its input lease before publishing another smooth sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct ScrollSequenceId(u64);

impl ScrollDeviceId {
    /// Creates a device identity from its provider representation.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the provider representation.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl ScrollSequenceId {
    /// Creates a sequence identity from its provider representation.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the provider representation.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Lossless two-axis scroll delta in the platform-reported unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScrollDelta {
    /// Physical pixels, converted using exact native delivery coordinates.
    PhysicalPixels {
        /// Horizontal delta in physical pixels.
        x: f64,
        /// Vertical delta in physical pixels.
        y: f64,
    },
    /// Logical points in the delivery surface coordinate system.
    LogicalPoints {
        /// Horizontal delta in surface logical points.
        x: f64,
        /// Vertical delta in surface logical points.
        y: f64,
    },
    /// Platform-defined line increments.
    Lines {
        /// Horizontal delta in line units.
        x: f64,
        /// Vertical delta in line units.
        y: f64,
    },
    /// Platform-defined page increments.
    Pages {
        /// Horizontal delta in page units.
        x: f64,
        /// Vertical delta in page units.
        y: f64,
    },
}

/// Phase and payload shape of one scroll sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ScrollPhase {
    /// One standalone wheel sample.
    Discrete {
        /// Scroll delta reported for the wheel tick.
        delta: ScrollDelta,
    },
    /// Starts a smooth sequence and may carry its first delta.
    Begin {
        /// Sequence identity shared across this smooth scroll gesture.
        sequence: ScrollSequenceId,
        /// Optional initial scroll delta delivered with sequence start.
        delta: Option<ScrollDelta>,
    },
    /// Continues a smooth sequence.
    Update {
        /// Sequence identity of the active smooth scroll gesture.
        sequence: ScrollSequenceId,
        /// Scroll delta delivered for this update sample.
        delta: ScrollDelta,
    },
    /// Ends a smooth sequence and may carry its final delta.
    End {
        /// Sequence identity of the completed smooth scroll gesture.
        sequence: ScrollSequenceId,
        /// Optional terminal scroll delta delivered with sequence end.
        delta: Option<ScrollDelta>,
    },
    /// Cancels a smooth sequence for an explicit platform reason.
    Cancel {
        /// Sequence identity of the cancelled smooth scroll gesture.
        sequence: ScrollSequenceId,
        /// Explicit platform cause of cancellation.
        reason: ScrollCancelReason,
    },
}

/// Explicit provider reason for cancelling a phaseful scroll sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrollCancelReason {
    /// The platform cancelled the gesture.
    PlatformCancelled,
    /// The exact native binding retired.
    BindingRetired,
    /// The host observed a device-removal boundary and invalidated this sequence.
    DeviceRemoved,
    /// The provider reset its sequence namespace.
    ProviderReset,
}

/// Direct-versus-momentum authority for one scroll sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrollMomentum {
    /// Direct user-controlled movement.
    Direct,
    /// Platform-generated momentum in the same sequence.
    Momentum,
    /// The platform did not expose event-time momentum provenance.
    Unknown,
}

/// Event-time keyboard modifier authority for one scroll sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScrollModifiers {
    /// Exact modifier state at the event boundary.
    Exact {
        /// Shift was pressed.
        shift: bool,
        /// Control was pressed.
        control: bool,
        /// Alt was pressed.
        alt: bool,
        /// The platform command modifier was pressed.
        command: bool,
    },
    /// The platform did not expose event-time modifier state.
    Unknown,
}

impl ScrollModifiers {
    /// Creates an exact event-time modifier snapshot.
    #[must_use]
    pub const fn new(shift: bool, control: bool, alt: bool, command: bool) -> Self {
        Self::Exact {
            shift,
            control,
            alt,
            command,
        }
    }

    pub(crate) const fn is_reserved(self) -> bool {
        matches!(
            self,
            Self::Exact { control: true, .. } | Self::Exact { command: true, .. }
        )
    }
}

impl Default for ScrollModifiers {
    /// An exact snapshot with no pressed modifiers.
    fn default() -> Self {
        Self::new(false, false, false, false)
    }
}

/// One ordered wheel or trackpad sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollEvent {
    device: ScrollDeviceId,
    phase: ScrollPhase,
    momentum: ScrollMomentum,
    modifiers: ScrollModifiers,
}

impl ScrollEvent {
    /// Creates one lossless scroll sample.
    #[must_use]
    pub const fn new(
        device: ScrollDeviceId,
        phase: ScrollPhase,
        momentum: ScrollMomentum,
        modifiers: ScrollModifiers,
    ) -> Self {
        Self {
            device,
            phase,
            momentum,
            modifiers,
        }
    }

    /// Returns the provider-owned scroll device identity.
    #[must_use]
    pub const fn device(self) -> ScrollDeviceId {
        self.device
    }

    /// Returns the sample phase and its associated delta or cancellation.
    #[must_use]
    pub const fn phase(self) -> ScrollPhase {
        self.phase
    }

    /// Returns the event-time momentum provenance.
    #[must_use]
    pub const fn momentum(self) -> ScrollMomentum {
        self.momentum
    }

    /// Returns the event-time keyboard modifiers.
    #[must_use]
    pub const fn modifiers(self) -> ScrollModifiers {
        self.modifiers
    }
}
