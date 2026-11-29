use thiserror::Error;

use crate::geometry::{LogicalPoint, PhysicalPoint};
use crate::ids::{EngineAuthorityDomainId, SurfaceId};
use crate::input::intent::{Authority, AuthorityUnavailableReason};
use crate::platform::provider::PlatformObservationLease;
use crate::platform::registry::ViewportRegistry;
use crate::platform::viewport::{
    CoordinateGeneration, ViewportBinding, WindowBinding, WorkAreaGeneration, WorkAreaToken,
};
use crate::presentation::observation::PresentedSurfaceAuthority;

/// Exact desktop-to-surface coordinate route reported for one native docking
/// viewport.
///
/// The native runtime may report this value, but it does not become core
/// authority merely by being constructed. The reducer must validate the exact
/// binding, coordinate generation, and physical-to-logical conversion against
/// the current registry, then bind it again to the presented output that owns
/// the receiver receipt. Keeping all four facts together prevents a token-only
/// window lookup from accepting an old incarnation after the platform reuses a
/// native token.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DesktopDockRoute {
    binding: ViewportBinding,
    coordinate_generation: CoordinateGeneration,
    desktop_position: PhysicalPoint,
    surface_position: LogicalPoint,
}

/// Authoritative classification of the native window under a desktop pointer.
///
/// `None` is an explicit provider fact that no native window was under the
/// physical pointer. It remains distinct from `Foreign` and `Unknown`: only a
/// native runtime with complete global hover inventory may report it, and core
/// must never infer it from rectangle overlap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DesktopHoveredWindow {
    /// One exact docking viewport binding is under the pointer.
    ///
    /// The independent desktop-to-local coordinate route may still be
    /// unavailable. A known docking hover alone never authorizes a receiver
    /// hit or drop target.
    Dock(WindowBinding),
    /// A foreign native window is under the pointer.
    Foreign,
    /// The provider authoritatively observed no native window under the pointer.
    None,
}

/// Exact platform-work-area selection observed with one outside-all edge.
///
/// The token alone is insufficient because native providers and monitor
/// rosters can be replaced independently. Core accepts this selection only
/// while both the platform-provider lease and work-area generation remain
/// current.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopWorkAreaRoute {
    provider: PlatformObservationLease,
    generation: WorkAreaGeneration,
    token: WorkAreaToken,
}

/// Event-time desktop pointer route facts for one [`PointerEdge`](super::PointerEdge).
///
/// This type makes `Dock`, `Foreign`, explicit no-window, and unavailable
/// hover distinct. The public constructors admit provider facts only; the
/// validator describes whether current facts corroborate them. The engine
/// remains the sole authority consumer: no public reducer entry accepts a
/// validation result in place of a journal fact.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DesktopRouteFact {
    position: Authority<PhysicalPoint>,
    hovered: Authority<DesktopHoveredWindow>,
    dock_route: Option<Authority<DesktopDockRoute>>,
    derive_dock_route_in_core: bool,
    placement: Option<ViewportBinding>,
    work_area: Option<Authority<DesktopWorkAreaRoute>>,
}

/// Core-validated result of one desktop route fact.
///
/// This is a diagnostic validation result. It is not accepted by any input
/// reducer, so constructing one cannot grant routing authority.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DesktopRouteValidation {
    /// Current registry facts prove the exact route classification.
    Known(ValidatedDesktopRoute),
    /// The provider fact could not be made authoritative. Consumers must clear
    /// previews and avoid delivery/drop commits rather than substitute a
    /// geometry-derived target.
    Unavailable(super::DesktopRouteUnavailable),
}

/// One desktop route classification after registry validation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ValidatedDesktopRoute {
    /// A current route into one exact docking viewport.
    Dock(DesktopDockRoute),
    /// A foreign window blocks docking at this event-time position.
    Foreign {
        /// Physical position remains diagnostic only when unavailable.
        position: Authority<PhysicalPoint>,
    },
    /// The provider explicitly observed no native window under the pointer.
    NoWindow {
        /// Physical position required for any later native placement.
        position: Authority<PhysicalPoint>,
        /// Explicit monitor work area selected by the native provider.
        work_area: Authority<DesktopWorkAreaRoute>,
    },
}

/// Typed reason why a desktop route fact cannot authorize interaction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DesktopRouteUnavailable {
    /// The physical window still requires an independently observed placement hit.
    WindowPlacementUnresolved {
        window: WindowBinding,
        position: Authority<PhysicalPoint>,
    },
    /// The native runtime did not know the hovered-window fact.
    HoverUnknown {
        /// The independently known or unavailable physical position.
        position: Authority<PhysicalPoint>,
        /// Reason the hover fact was unavailable.
        reason: crate::input::intent::AuthorityUnavailableReason,
    },
    /// The native viewport under the pointer was known, but its exact
    /// physical-to-logical coordinate route was unavailable.
    CoordinateRouteUnknown {
        /// Exact native binding under the pointer.
        binding: ViewportBinding,
        /// The independently known or unavailable physical position.
        position: Authority<PhysicalPoint>,
        /// Reason the local route could not be reported.
        reason: crate::input::intent::AuthorityUnavailableReason,
    },
    /// The hovered binding was exact, but event-time desktop position was unavailable.
    DesktopPositionUnknown {
        /// Exact native binding under the pointer.
        binding: ViewportBinding,
        /// Reason the desktop position could not be observed.
        reason: crate::input::intent::AuthorityUnavailableReason,
    },
    /// The route binding belongs to another engine authority domain.
    ForeignAuthorityDomain {
        /// Binding reported by the native provider.
        binding: ViewportBinding,
        /// Domain owned by this engine.
        expected: EngineAuthorityDomainId,
        /// Domain encoded by the reported binding.
        submitted: EngineAuthorityDomainId,
    },
    /// No current logical surface owns the reported binding's surface id.
    BindingMissing {
        /// Binding reported by the native provider.
        binding: ViewportBinding,
    },
    /// The surface exists but its exact binding, including incarnation, changed.
    StaleBinding {
        /// Binding reported by the delayed provider edge.
        observed: ViewportBinding,
        /// Exact current binding for the logical surface.
        current: ViewportBinding,
    },
    /// The binding is not currently admitted, visible, and routeable.
    TargetNotRouteable {
        /// Binding reported by the native provider.
        binding: ViewportBinding,
    },
    /// The route named an old coordinate authority generation.
    CoordinateGenerationMismatch {
        /// Binding reported by the native provider.
        binding: ViewportBinding,
        /// Coordinate generation carried by the route.
        submitted: CoordinateGeneration,
        /// Current registry coordinate generation.
        current: CoordinateGeneration,
    },
    /// The route referenced a binding whose coordinates are not authoritative.
    CoordinatesUnavailable {
        /// Binding reported by the native provider.
        binding: ViewportBinding,
    },
    /// The core could not represent the exact physical-to-logical conversion.
    CoordinateConversionUnavailable {
        /// Binding reported by the native provider.
        binding: ViewportBinding,
    },
    /// The adapter-provided logical point differs from the sole exact core
    /// conversion for the submitted physical point and target scale.
    CoordinatePointMismatch {
        /// Binding reported by the native provider.
        binding: ViewportBinding,
        /// Physical point supplied by the native provider.
        physical: PhysicalPoint,
        /// Core-computed logical point.
        expected: LogicalPoint,
        /// Adapter-submitted logical point.
        submitted: LogicalPoint,
    },
}

/// Why an otherwise registry-validated desktop route cannot authorize one
/// exact presented output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DesktopRoutePresentationError {
    /// The output's logical surface differs from the route binding's surface.
    #[error("desktop route surface {route:?} differs from presentation surface {authority:?}")]
    SurfaceMismatch {
        route: SurfaceId,
        authority: SurfaceId,
    },
    /// The output did not originate from the exact native binding incarnation.
    #[error("desktop route binding {route:?} differs from presentation binding {authority:?}")]
    BindingMismatch {
        /// Exact binding carried by the route.
        route: ViewportBinding,
        /// Native binding, if any, retained by the presentation authority.
        authority: Option<ViewportBinding>,
    },
    /// The output was observed with a different coordinate authority generation.
    #[error(
        "desktop route coordinate generation {route:?} differs from presentation generation {authority:?} for {binding:?}"
    )]
    CoordinateGenerationMismatch {
        /// Exact route binding.
        binding: ViewportBinding,
        /// Generation carried by the route.
        route: CoordinateGeneration,
        /// Generation retained by the output authority.
        authority: CoordinateGeneration,
    },
}

impl DesktopDockRoute {
    /// Describes one adapter-observed desktop route.
    ///
    /// This is an input fact, not an authority capability. Callers must submit
    /// it through a desktop-global pointer lease; core validation is required
    /// before it can authorize a receiver or drop target.
    #[must_use]
    pub const fn new(
        binding: ViewportBinding,
        coordinate_generation: CoordinateGeneration,
        desktop_position: PhysicalPoint,
        surface_position: LogicalPoint,
    ) -> Self {
        Self {
            binding,
            coordinate_generation,
            desktop_position,
            surface_position,
        }
    }

    /// Returns the exact native viewport incarnation under the pointer.
    #[must_use]
    pub const fn binding(self) -> ViewportBinding {
        self.binding
    }

    /// Returns the coordinate authority generation used for conversion.
    #[must_use]
    pub const fn coordinate_generation(self) -> CoordinateGeneration {
        self.coordinate_generation
    }

    /// Returns the event-time desktop physical position.
    #[must_use]
    pub const fn desktop_position(self) -> PhysicalPoint {
        self.desktop_position
    }

    /// Returns the event-time point in the target surface's logical space.
    #[must_use]
    pub const fn surface_position(self) -> LogicalPoint {
        self.surface_position
    }

    /// Validates that a final-presentation authority belongs to this exact
    /// native route. The output must retain the same binding incarnation and
    /// coordinate generation; a matching logical surface alone is insufficient.
    pub fn validate_presented_authority(
        self,
        authority: PresentedSurfaceAuthority,
    ) -> Result<(), DesktopRoutePresentationError> {
        if authority.surface() != self.binding.surface() {
            return Err(DesktopRoutePresentationError::SurfaceMismatch {
                route: self.binding.surface(),
                authority: authority.surface(),
            });
        }
        if authority.binding() != Some(self.binding) {
            return Err(DesktopRoutePresentationError::BindingMismatch {
                route: self.binding,
                authority: authority.binding(),
            });
        }
        if authority.coordinate_generation() != self.coordinate_generation {
            return Err(
                DesktopRoutePresentationError::CoordinateGenerationMismatch {
                    binding: self.binding,
                    route: self.coordinate_generation,
                    authority: authority.coordinate_generation(),
                },
            );
        }
        Ok(())
    }
}
impl DesktopWorkAreaRoute {
    /// Describes one explicit event-time work-area selection.
    #[must_use]
    pub const fn new(
        provider: PlatformObservationLease,
        generation: WorkAreaGeneration,
        token: WorkAreaToken,
    ) -> Self {
        Self {
            provider,
            generation,
            token,
        }
    }

    /// Returns the platform-provider incarnation which selected the work area.
    #[must_use]
    pub const fn provider(self) -> PlatformObservationLease {
        self.provider
    }

    /// Returns the exact core work-area generation observed by the provider.
    #[must_use]
    pub const fn generation(self) -> WorkAreaGeneration {
        self.generation
    }

    /// Returns the selected work-area token.
    #[must_use]
    pub const fn token(self) -> WorkAreaToken {
        self.token
    }
}
impl DesktopRouteFact {
    /// Reports one exact docking viewport route.
    #[must_use]
    pub const fn dock(route: DesktopDockRoute) -> Self {
        Self {
            position: Authority::Known(route.desktop_position()),
            hovered: Authority::Known(DesktopHoveredWindow::Dock(route.binding().window())),
            dock_route: Some(Authority::Known(route)),
            derive_dock_route_in_core: false,
            placement: None,
            work_area: None,
        }
    }

    /// Creates an exact placement claim whose logical route core will derive.
    #[must_use]
    #[cfg(test)]
    pub const fn dock_from_desktop_position(
        binding: ViewportBinding,
        position: Authority<PhysicalPoint>,
    ) -> Self {
        Self {
            position,
            hovered: Authority::Known(DesktopHoveredWindow::Dock(binding.window())),
            dock_route: None,
            derive_dock_route_in_core: true,
            placement: Some(binding),
            work_area: None,
        }
    }

    /// Preserves physical window hover without preselecting a logical placement.
    pub const fn window_from_desktop_position(
        window: WindowBinding,
        position: Authority<PhysicalPoint>,
    ) -> Self {
        Self {
            position,
            hovered: Authority::Known(DesktopHoveredWindow::Dock(window)),
            dock_route: None,
            derive_dock_route_in_core: true,
            placement: None,
            work_area: None,
        }
    }

    /// Reports a known docking viewport whose event-time coordinate conversion
    /// was unavailable.
    ///
    /// This preserves the native hover classification without letting a caller
    /// manufacture a logical point from it. Core validation produces a typed
    /// unavailable result, so the edge can still consume ordering while any
    /// receiver or drop operation fails closed.
    #[must_use]
    #[cfg(test)]
    pub const fn dock_without_coordinate_route(
        binding: ViewportBinding,
        position: Authority<PhysicalPoint>,
        reason: crate::input::intent::AuthorityUnavailableReason,
    ) -> Self {
        Self {
            position,
            hovered: Authority::Known(DesktopHoveredWindow::Dock(binding.window())),
            dock_route: Some(Authority::Unknown(reason)),
            derive_dock_route_in_core: false,
            placement: Some(binding),
            work_area: None,
        }
    }

    /// Reports a foreign window at a known or unavailable physical position.
    #[must_use]
    pub const fn foreign(position: Authority<PhysicalPoint>) -> Self {
        Self {
            position,
            hovered: Authority::Known(DesktopHoveredWindow::Foreign),
            dock_route: None,
            derive_dock_route_in_core: false,
            placement: None,
            work_area: None,
        }
    }

    /// Reports that no native window was under a known or unavailable physical
    /// position. This is never synthesized from docking surface geometry.
    #[must_use]
    pub const fn no_window(
        position: Authority<PhysicalPoint>,
        work_area: Authority<DesktopWorkAreaRoute>,
    ) -> Self {
        Self {
            position,
            hovered: Authority::Known(DesktopHoveredWindow::None),
            dock_route: None,
            derive_dock_route_in_core: false,
            placement: None,
            work_area: Some(work_area),
        }
    }

    /// Reports a desktop route whose hovered-window fact is unavailable.
    #[must_use]
    pub const fn unknown(
        position: Authority<PhysicalPoint>,
        reason: crate::input::intent::AuthorityUnavailableReason,
    ) -> Self {
        Self {
            position,
            hovered: Authority::Unknown(reason),
            dock_route: None,
            derive_dock_route_in_core: false,
            placement: None,
            work_area: None,
        }
    }

    /// Returns the event-time desktop physical position.
    #[must_use]
    pub const fn position(self) -> Authority<PhysicalPoint> {
        self.position
    }

    /// Returns the event-time native hovered-window classification.
    #[must_use]
    pub const fn hovered(self) -> Authority<DesktopHoveredWindow> {
        self.hovered
    }

    /// Returns the route-conversion authority for a known dock hover.
    ///
    /// `None` means either that this fact did not identify a docking viewport
    /// or that it deliberately delegated conversion to core. Inspect
    /// [`Self::hovered`] to distinguish those cases. `Some(Unknown(_))` means
    /// the provider explicitly reported that conversion was unavailable.
    #[must_use]
    #[cfg(test)]
    pub const fn dock_route_authority(self) -> Option<Authority<DesktopDockRoute>> {
        self.dock_route
    }

    /// Returns the exact dock route when both hover and coordinate facts were
    /// reported together.
    #[must_use]
    #[cfg(test)]
    pub const fn dock_route(self) -> Option<DesktopDockRoute> {
        match self.dock_route {
            Some(Authority::Known(route)) => Some(route),
            Some(Authority::Unknown(_)) | None => None,
        }
    }

    /// Validates this provider fact against the current core-owned native
    /// viewport registry. A stale or contradictory route becomes a typed
    /// unavailable result rather than a guessed target.
    pub fn validate_against_registry(
        self,
        authority_domain: EngineAuthorityDomainId,
        registry: &ViewportRegistry,
    ) -> DesktopRouteValidation {
        let (binding, submitted_route) = match self.hovered {
            Authority::Known(DesktopHoveredWindow::Dock(window)) => match self.dock_route {
                Some(Authority::Known(route)) if route.binding().window() == window => {
                    (route.binding(), Some(route))
                }
                _ => {
                    let Some(binding) = self.placement.filter(|binding| binding.window() == window)
                    else {
                        return DesktopRouteValidation::Unavailable(
                            DesktopRouteUnavailable::WindowPlacementUnresolved {
                                window,
                                position: self.position,
                            },
                        );
                    };
                    if let Some(Authority::Unknown(reason)) = self.dock_route {
                        return DesktopRouteValidation::Unavailable(
                            DesktopRouteUnavailable::CoordinateRouteUnknown {
                                binding,
                                position: self.position,
                                reason,
                            },
                        );
                    }
                    (binding, None)
                }
            },
            Authority::Known(DesktopHoveredWindow::Foreign) => {
                return DesktopRouteValidation::Known(ValidatedDesktopRoute::Foreign {
                    position: self.position,
                });
            }
            Authority::Known(DesktopHoveredWindow::None) => {
                return DesktopRouteValidation::Known(ValidatedDesktopRoute::NoWindow {
                    position: self.position,
                    work_area: self
                        .work_area
                        .unwrap_or(Authority::Unknown(AuthorityUnavailableReason::NotReported)),
                });
            }
            Authority::Unknown(reason) => {
                return DesktopRouteValidation::Unavailable(
                    DesktopRouteUnavailable::HoverUnknown {
                        position: self.position,
                        reason,
                    },
                );
            }
        };

        if binding.authority_domain() != authority_domain {
            return DesktopRouteValidation::Unavailable(
                DesktopRouteUnavailable::ForeignAuthorityDomain {
                    binding,
                    expected: authority_domain,
                    submitted: binding.authority_domain(),
                },
            );
        }
        let Some(record) = registry.record(binding.surface()) else {
            return DesktopRouteValidation::Unavailable(DesktopRouteUnavailable::BindingMissing {
                binding,
            });
        };
        if record.binding() != binding {
            return DesktopRouteValidation::Unavailable(DesktopRouteUnavailable::StaleBinding {
                observed: binding,
                current: record.binding(),
            });
        }
        if !record.is_routeable() {
            return DesktopRouteValidation::Unavailable(
                DesktopRouteUnavailable::TargetNotRouteable { binding },
            );
        }
        let Some(coordinates) = record.coordinates() else {
            return DesktopRouteValidation::Unavailable(
                DesktopRouteUnavailable::CoordinatesUnavailable { binding },
            );
        };
        if let Some(route) = submitted_route
            && record.coordinate_generation() != route.coordinate_generation
        {
            return DesktopRouteValidation::Unavailable(
                DesktopRouteUnavailable::CoordinateGenerationMismatch {
                    binding,
                    submitted: route.coordinate_generation,
                    current: record.coordinate_generation(),
                },
            );
        }
        let Authority::Known(physical) = self.position else {
            return DesktopRouteValidation::Unavailable(
                DesktopRouteUnavailable::DesktopPositionUnknown {
                    binding,
                    reason: match self.position {
                        Authority::Unknown(reason) => reason,
                        Authority::Known(_) => unreachable!("known position matched above"),
                    },
                },
            );
        };
        let expected = match coordinates.desktop_to_surface(physical) {
            Ok(point) => point,
            Err(_) => {
                return DesktopRouteValidation::Unavailable(
                    DesktopRouteUnavailable::CoordinateConversionUnavailable { binding },
                );
            }
        };
        let route = if let Some(route) = submitted_route {
            if expected != route.surface_position {
                return DesktopRouteValidation::Unavailable(
                    DesktopRouteUnavailable::CoordinatePointMismatch {
                        binding,
                        physical,
                        expected,
                        submitted: route.surface_position,
                    },
                );
            }
            route
        } else {
            DesktopDockRoute::new(binding, record.coordinate_generation(), physical, expected)
        };
        DesktopRouteValidation::Known(ValidatedDesktopRoute::Dock(route))
    }
}
impl DesktopRouteValidation {
    /// Returns the validated docking route, when this fact resolved to one
    /// exact current docking viewport.
    pub const fn dock_route(self) -> Option<DesktopDockRoute> {
        match self {
            Self::Known(ValidatedDesktopRoute::Dock(route)) => Some(route),
            Self::Known(
                ValidatedDesktopRoute::Foreign { .. } | ValidatedDesktopRoute::NoWindow { .. },
            )
            | Self::Unavailable(_) => None,
        }
    }
}
