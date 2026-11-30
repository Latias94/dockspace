//! Failures at the synchronous native host boundary.

use std::{error::Error as StdError, sync::Arc};

use dockspace::model::SurfaceId;
pub use dockspace::runtime::DockspaceErrorKind as NativeRuntimeErrorKind;
use dockspace::runtime::{DockspaceRuntimeError, paint::SurfacePresentationBatchReportError};
use egui_dockspace::{DockspaceError, DockspaceErrorKind, winit::WinitError};
use thiserror::Error;

/// Failure while running one native docking session.
#[derive(Debug, Clone, Error)]
#[error(transparent)]
pub struct NativeRuntimeError(Arc<Source>);

#[derive(Debug, Error)]
enum Source {
    #[error(transparent)]
    Core(#[from] DockspaceRuntimeError),
    #[error(transparent)]
    Presentation(#[from] SurfacePresentationBatchReportError),
    #[error(transparent)]
    Protocol(#[from] NativeHostProtocolError),
    #[error(transparent)]
    Adapter(#[from] DockspaceError),
    #[error(transparent)]
    Window(#[from] WinitError),
    #[error("{operation}: {source}")]
    Native {
        operation: &'static str,
        #[source]
        source: Box<dyn StdError + Send + Sync>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub(crate) enum NativeHostProtocolError {
    #[error("native root surface {0} is absent from the product session")]
    RootSurfaceUnavailable(SurfaceId),
    #[error(
        "native renderer style field `{field}` differs from the session presentation configuration"
    )]
    StylePresentationMismatch { field: &'static str },
    #[error("core rejected native registration of root surface {0}")]
    RootRegistrationRejected(SurfaceId),
    #[error("a native app can attach to only one event loop")]
    AlreadyAttached,
    #[error("a native window snapshot contains invalid physical geometry or scale")]
    InvalidWindowSnapshot,
    #[error("native input backing is smaller than the selected reservation")]
    InputStorageUnavailable,
    #[error("native resource and close ownership require valid producer and report bounds")]
    NativeOwnerStorageConfiguration,
    #[error("an application action committed without its exact outcome")]
    ApplicationActionOutcomeMissing,
    #[error("native effect returned the wrong acknowledgement category")]
    EffectAcknowledgementMismatch,
    #[error("painted output set differs from the semantic output encoded in this pass")]
    PaintedOutputMismatch,
    #[error("completed egui pass did not preserve its exact scroll receiver identities")]
    ScrollReceiverIdentityMismatch,
    #[error("the native root UI must supply its docking regions once per pass")]
    RootCompositionMissing,
    #[error("native output sequence exhausted")]
    OutputSequenceExhausted,
}

impl NativeRuntimeError {
    /// Returns the stable error category for the failed operation.
    pub fn kind(&self) -> NativeRuntimeErrorKind {
        match self.0.as_ref() {
            Source::Core(error) => error.kind(),
            Source::Adapter(error) => match error.kind() {
                DockspaceErrorKind::InvalidConfiguration => {
                    NativeRuntimeErrorKind::InvalidConfiguration
                }
                DockspaceErrorKind::Persistence => NativeRuntimeErrorKind::Persistence,
                DockspaceErrorKind::Unsupported => NativeRuntimeErrorKind::Unsupported,
                DockspaceErrorKind::OperationConflict => NativeRuntimeErrorKind::OperationConflict,
                DockspaceErrorKind::HostProtocol => NativeRuntimeErrorKind::HostProtocol,
                _ => NativeRuntimeErrorKind::Internal,
            },
            Source::Presentation(_) => NativeRuntimeErrorKind::HostProtocol,
            Source::Window(_) | Source::Native { .. } => NativeRuntimeErrorKind::Internal,
            Source::Protocol(error) => match error {
                NativeHostProtocolError::RootSurfaceUnavailable(_)
                | NativeHostProtocolError::StylePresentationMismatch { .. }
                | NativeHostProtocolError::NativeOwnerStorageConfiguration
                | NativeHostProtocolError::RootCompositionMissing
                | NativeHostProtocolError::AlreadyAttached => {
                    NativeRuntimeErrorKind::InvalidConfiguration
                }
                NativeHostProtocolError::InputStorageUnavailable => {
                    NativeRuntimeErrorKind::OperationConflict
                }
                NativeHostProtocolError::InvalidWindowSnapshot => {
                    NativeRuntimeErrorKind::HostProtocol
                }
                _ => NativeRuntimeErrorKind::Internal,
            },
        }
    }

    pub(crate) fn native(
        operation: &'static str,
        source: impl StdError + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Source::Native {
            operation,
            source: Box::new(source),
        }))
    }
}

impl From<DockspaceRuntimeError> for NativeRuntimeError {
    fn from(source: DockspaceRuntimeError) -> Self {
        Self(Arc::new(source.into()))
    }
}

impl From<SurfacePresentationBatchReportError> for NativeRuntimeError {
    fn from(source: SurfacePresentationBatchReportError) -> Self {
        Self(Arc::new(source.into()))
    }
}

impl From<NativeHostProtocolError> for NativeRuntimeError {
    fn from(source: NativeHostProtocolError) -> Self {
        Self(Arc::new(source.into()))
    }
}

impl From<DockspaceError> for NativeRuntimeError {
    fn from(source: DockspaceError) -> Self {
        Self(Arc::new(source.into()))
    }
}

impl From<WinitError> for NativeRuntimeError {
    fn from(source: WinitError) -> Self {
        Self(Arc::new(source.into()))
    }
}
