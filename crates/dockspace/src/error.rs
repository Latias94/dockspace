//! Typed error surface for `dockspace`.

use thiserror::Error;

use crate::geometry::{GeometryError, PaneSizingError};
use crate::ids::{CloseToken, FloatingId, ItemId, NodeId, RootId, SplitterId, SurfaceId};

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

    /// Persistence document failed schema, key, or deserialization validation.
    #[error("persistence error: {0}")]
    Persistence(String),

    /// Persistence document declared an unsupported `schema_version`.
    #[error(
        "unsupported dock document schema version {found} (maximum supported: {max_supported})"
    )]
    UnsupportedSchemaVersion {
        /// Schema version found in the document.
        found: u32,
        /// Maximum schema version supported by this build of `dockspace`.
        max_supported: u32,
    },
}
