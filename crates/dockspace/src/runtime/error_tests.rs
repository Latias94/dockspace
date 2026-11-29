//! Runtime error categories at the public facade.

use super::{DockspaceErrorKind, DockspaceRuntimeError};
use crate::engine::{CoreHostFrameError, SurfaceContributionPrepareError};
use crate::ids::SurfaceId;
use crate::input::ingress::BackendIngressError;
use crate::presentation::compiler::{PresentationCompilationError, SceneCompilationError};
use crate::presentation::scene::SceneBuildError;
use crate::runtime::PresentationObservationError;

#[test]
fn host_frame_error_kinds_are_actionable() {
    for (error, expected) in [
        (
            CoreHostFrameError::CausalOrdinalExhausted,
            DockspaceErrorKind::Internal,
        ),
        (
            CoreHostFrameError::InputPrefixReductionFailed {
                source: Box::new(crate::engine::EngineError::InputSequenceExhausted),
            },
            DockspaceErrorKind::Internal,
        ),
        (
            CoreHostFrameError::InputPrefixReductionFailed {
                source: Box::new(crate::engine::EngineError::BackendIngress {
                    source: BackendIngressError::ProviderUnavailable,
                }),
            },
            DockspaceErrorKind::Unsupported,
        ),
        (
            CoreHostFrameError::BackendIngressRejected {
                source: BackendIngressError::ProviderUnavailable,
            },
            DockspaceErrorKind::Unsupported,
        ),
        (
            CoreHostFrameError::BackendIngressRejected {
                source: BackendIngressError::ProviderReplacementPending,
            },
            DockspaceErrorKind::OperationConflict,
        ),
        (
            CoreHostFrameError::BackendIngressRequired,
            DockspaceErrorKind::HostProtocol,
        ),
        (
            CoreHostFrameError::PresentationObligationsNotIssued,
            DockspaceErrorKind::Internal,
        ),
    ] {
        assert_eq!(DockspaceRuntimeError::from(error).kind(), expected);
    }
}

#[test]
fn engine_error_kinds_delegate_and_remain_exhaustive() {
    let surface = SurfaceId::new(1);
    for (error, expected) in [
        (
            crate::engine::EngineError::HostFrameContributionRosterIncomplete {
                expected: vec![surface],
                submitted: Vec::new(),
            },
            DockspaceErrorKind::HostProtocol,
        ),
        (
            crate::engine::EngineError::HostFramePoisoned {
                source: CoreHostFrameError::PresentationObligationsNotIssued,
            },
            DockspaceErrorKind::Internal,
        ),
        (
            crate::engine::EngineError::BackendIngress {
                source: BackendIngressError::ProviderReplacementPending,
            },
            DockspaceErrorKind::OperationConflict,
        ),
    ] {
        assert_eq!(DockspaceRuntimeError::from(error).kind(), expected);
    }
}

#[test]
fn surface_prepare_error_kinds_separate_input_from_core_failure() {
    let surface = SurfaceId::new(1);
    for (error, expected) in [
        (
            SurfaceContributionPrepareError::SurfaceOutsideRoster { surface },
            DockspaceErrorKind::HostProtocol,
        ),
        (
            SurfaceContributionPrepareError::Compilation(
                PresentationCompilationError::RequirementsVanished { surface },
            ),
            DockspaceErrorKind::Internal,
        ),
        (
            SurfaceContributionPrepareError::Compilation(PresentationCompilationError::Scene(
                SceneCompilationError::InvalidDockFraction,
            )),
            DockspaceErrorKind::InvalidConfiguration,
        ),
        (
            SurfaceContributionPrepareError::Validation(
                SceneBuildError::SurfaceSceneRevisionExhausted { surface },
            ),
            DockspaceErrorKind::Internal,
        ),
        (
            SurfaceContributionPrepareError::RetainedCandidateUnavailable { surface },
            DockspaceErrorKind::Internal,
        ),
        (
            SurfaceContributionPrepareError::CoordinateAuthorityChanged { surface },
            DockspaceErrorKind::Internal,
        ),
    ] {
        assert_eq!(DockspaceRuntimeError::from(error).kind(), expected);
    }
}

#[test]
fn presentation_observation_errors_are_internal() {
    for error in [
        PresentationObservationError::PendingRosterMismatch,
        PresentationObservationError::CaptureGenerationExhausted,
        PresentationObservationError::BackendReportConflict,
    ] {
        assert_eq!(
            DockspaceRuntimeError::from(error).kind(),
            DockspaceErrorKind::Internal
        );
    }
}
