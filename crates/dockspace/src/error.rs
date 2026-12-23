//! Typed error surface for `dockspace`.

use thiserror::Error;

use crate::geometry::{GeometryError, PaneSizingError};
use crate::ids::{CloseToken, FloatingId, ItemId, NodeId, RootId, SplitterId, SurfaceId};

/// Typed persistence, serialization, and schema validation errors for [`crate::DockDocument`].
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PersistenceError {
    /// Persistence document declared a `schema_version` unsupported by this build.
    #[error("unsupported dock document schema version {found} (supported: {supported})")]
    UnsupportedVersion {
        /// Schema version found in the document.
        found: u32,
        /// Schema version supported by this build of `dockspace`.
        supported: u32,
    },

    /// JSON encoding or decoding failed.
    #[error("invalid JSON: {0}")]
    InvalidJson(String),

    /// An item in the layout had no external key registered in [`crate::ItemKeyMap`].
    #[error("missing external key for item {0:?}")]
    MissingExternalKey(ItemId),

    /// Binding an `(ItemId, ExternalKey)` pair conflicted with an existing binding.
    #[error("external key conflict: {0}")]
    KeyBindingConflict(String),

    /// A saved node index referenced an entry outside `DockDocument::nodes`.
    #[error("invalid node reference {index} (node table length: {node_count})")]
    InvalidNodeRef {
        /// Out-of-bounds node table index.
        index: usize,
        /// Total length of `DockDocument::nodes`.
        node_count: usize,
    },

    /// A saved node chain formed a cycle in `DockDocument::nodes`.
    #[error("cycle detected in saved node table at index {index}")]
    CycleDetected {
        /// Node table index where the cycle was detected.
        index: usize,
    },

    /// A saved node table entry was referenced more than once across the document.
    #[error("node index {index} is referenced more than once")]
    AliasedNodeRef {
        /// Node table index referenced multiple times.
        index: usize,
    },

    /// Document fields violated structural or numeric invariants.
    #[error("invalid document structure: {0}")]
    InvalidStructure(&'static str),
}

/// Errors returned by [`crate::Dockspace`] validation, mutation, layout, and persistence operations.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum DockError {
    /// Geometry construction failed (non-finite, negative, or inverted bounds).
    #[error(transparent)]
    Geometry(#[from] GeometryError),

    /// Pane sizing declaration was invalid.
    #[error(transparent)]
    Sizing(#[from] PaneSizingError),

    /// Duplicate [`ItemId`] encountered across the layout.
    #[error("duplicate item {0:?} in dockspace layout")]
    DuplicateItem(ItemId),

    /// Duplicate [`SurfaceId`] encountered across the layout.
    #[error("duplicate surface {0:?} in dockspace layout")]
    DuplicateSurface(SurfaceId),

    /// Duplicate [`RootId`] encountered across the layout.
    #[error("duplicate root {0:?} in dockspace layout")]
    DuplicateRoot(RootId),

    /// Duplicate [`FloatingId`] encountered across the layout.
    #[error("duplicate floating presentation {0:?} in dockspace layout")]
    DuplicateFloating(FloatingId),

    /// Layout contained no surfaces or an invalid empty container.
    #[error("invalid layout declaration: {0}")]
    InvalidLayout(&'static str),

    /// Split or grid weights must be finite and strictly positive.
    #[error("weights must be finite and strictly positive")]
    InvalidWeights,

    /// Operation referenced an unknown surface.
    #[error("unknown surface {0:?}")]
    UnknownSurface(SurfaceId),

    /// Operation referenced an unknown root.
    #[error("unknown root {0:?}")]
    UnknownRoot(RootId),

    /// Operation referenced an unknown node.
    #[error("unknown node {0:?}")]
    UnknownNode(NodeId),

    /// Operation referenced an unknown item.
    #[error("unknown item {0:?}")]
    UnknownItem(ItemId),

    /// Operation referenced an unknown contained floating presentation.
    #[error("unknown floating presentation {0:?}")]
    UnknownFloating(FloatingId),

    /// Operation referenced an unknown splitter.
    #[error("unknown splitter {0:?}")]
    UnknownSplitter(SplitterId),

    /// Operation referenced an unknown or expired close token.
    #[error("stale or unknown close token {0:?}")]
    StaleCloseToken(CloseToken),

    /// Policy rejected the requested operation.
    #[error("docking policy rejected operation: {0}")]
    PolicyRejected(&'static str),

    /// Target item is currently hidden and cannot be selected or focused.
    #[error("item {0:?} is hidden")]
    ItemHidden(ItemId),

    /// Operation cannot proceed because another interactive gesture is active or none is active.
    #[error("gesture state conflict: {0}")]
    GestureConflict(&'static str),

    /// Operation attempted to drop a subtree into itself or an invalid target.
    #[error("invalid move target: {0}")]
    InvalidMove(&'static str),

    /// Persistence document failed schema, key, graph, or JSON validation.
    #[error(transparent)]
    Persistence(#[from] PersistenceError),
}

/// Stable error classifications without payloads or message parsing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DockErrorReason {
    /// Corresponds to [`DockError::Geometry`].
    Geometry,
    /// Corresponds to [`DockError::Sizing`].
    Sizing,
    /// Corresponds to [`DockError::DuplicateItem`].
    DuplicateItem,
    /// Corresponds to [`DockError::DuplicateSurface`].
    DuplicateSurface,
    /// Corresponds to [`DockError::DuplicateRoot`].
    DuplicateRoot,
    /// Corresponds to [`DockError::DuplicateFloating`].
    DuplicateFloating,
    /// Corresponds to [`DockError::InvalidLayout`].
    InvalidLayout,
    /// Corresponds to [`DockError::InvalidWeights`].
    InvalidWeights,
    /// Corresponds to [`DockError::UnknownSurface`].
    UnknownSurface,
    /// Corresponds to [`DockError::UnknownRoot`].
    UnknownRoot,
    /// Corresponds to [`DockError::UnknownNode`].
    UnknownNode,
    /// Corresponds to [`DockError::UnknownItem`].
    UnknownItem,
    /// Corresponds to [`DockError::UnknownFloating`].
    UnknownFloating,
    /// Corresponds to [`DockError::UnknownSplitter`].
    UnknownSplitter,
    /// Corresponds to [`DockError::StaleCloseToken`].
    StaleCloseToken,
    /// Corresponds to [`DockError::PolicyRejected`].
    PolicyRejected,
    /// Corresponds to [`DockError::ItemHidden`].
    ItemHidden,
    /// Corresponds to [`DockError::GestureConflict`].
    GestureConflict,
    /// Corresponds to [`DockError::InvalidMove`].
    InvalidMove,
    /// Corresponds to [`DockError::Persistence`].
    Persistence,
}

impl DockError {
    /// Classifies the error without inspecting its diagnostic string.
    pub const fn reason(&self) -> DockErrorReason {
        match self {
            Self::Geometry(_) => DockErrorReason::Geometry,
            Self::Sizing(_) => DockErrorReason::Sizing,
            Self::DuplicateItem(_) => DockErrorReason::DuplicateItem,
            Self::DuplicateSurface(_) => DockErrorReason::DuplicateSurface,
            Self::DuplicateRoot(_) => DockErrorReason::DuplicateRoot,
            Self::DuplicateFloating(_) => DockErrorReason::DuplicateFloating,
            Self::InvalidLayout(_) => DockErrorReason::InvalidLayout,
            Self::InvalidWeights => DockErrorReason::InvalidWeights,
            Self::UnknownSurface(_) => DockErrorReason::UnknownSurface,
            Self::UnknownRoot(_) => DockErrorReason::UnknownRoot,
            Self::UnknownNode(_) => DockErrorReason::UnknownNode,
            Self::UnknownItem(_) => DockErrorReason::UnknownItem,
            Self::UnknownFloating(_) => DockErrorReason::UnknownFloating,
            Self::UnknownSplitter(_) => DockErrorReason::UnknownSplitter,
            Self::StaleCloseToken(_) => DockErrorReason::StaleCloseToken,
            Self::PolicyRejected(_) => DockErrorReason::PolicyRejected,
            Self::ItemHidden(_) => DockErrorReason::ItemHidden,
            Self::GestureConflict(_) => DockErrorReason::GestureConflict,
            Self::InvalidMove(_) => DockErrorReason::InvalidMove,
            Self::Persistence(_) => DockErrorReason::Persistence,
        }
    }
}
