//! Renderer-neutral docking layout, constraint solver, gesture, and multiview engine.
//!
//! `dockspace` owns spatial topology, sizing constraints, 5-way drop-guide targeting,
//! collapsible edge docks, temporary zoom, contained floating windows, deferred async close
//! approval, analytic spring/tween layout motion, Schema v4 flat-arena external-key persistence,
//! and a Dear ImGui-style multi-viewport protocol — while leaving widget rendering, chrome
//! skinning, popups, focus, and text shaping to the host UI framework (such as `gpui-kit`,
//! `egui`, or `ratatui`).
//!
//! # Architecture
//!
//! - [`Dockspace`] is the single authoritative controller: fallible layout mutations stage changes
//!   on a clone and commit atomically, emitting UI-facing [`DockEvent`]s and host window lifecycle
//!   [`DockEffect`]s.
//! - [`Dockspace::revision`] lets hosts track geometry, floating Z-order and persistent edits
//!   independently. Use [`Dockspace::durable_version`] for autosave, including viewport placement.
//!   A [`DockEvent::FloatingRaised`] changes paint and hit-test order while preserving tab geometry.
//! - [`LayoutMetrics`] bridges host chrome measurements (`PaneSizing`, `ChromeInsets`, floating
//!   title heights) into synchronous 0-frame-lag [`Dockspace::solve`] / [`Dockspace::solve_frame`]
//!   calls returning a complete [`SurfaceLayout`].
//! - Zero GUI, GPU, OS, or async runtime dependencies (`#![forbid(unsafe_code)]`, only `thiserror`
//!   plus optional `serde` / `serde_json`).
//!
//! # Feature flags
//!
//! - `motion` *(default)*: analytic spring and cubic-bezier layout/overlay transitions (`motion` module).
//! - `multiview` *(default)*: cross-window desktop drag and monitor snapshots (`multiview` module).
//! - `serde`: Schema v4 flat-arena `DockDocument` JSON persistence (`persistence` module).
//!
//! # Quickstart
//!
//! ```
//! use dockspace::{
//!     Axis, DefaultMetrics, DockLayout, DockNode, DockPolicy, Dockspace, ItemId, LayoutDirection,
//!     LogicalRect, MAIN_SURFACE,
//! };
//!
//! let layout = DockLayout::single(
//!     DockNode::equal_split(
//!         Axis::Horizontal,
//!         [
//!             DockNode::central_tabs([ItemId::const_new::<1>()]),
//!             DockNode::tabs([ItemId::const_new::<2>()]),
//!         ],
//!     )
//!     .expect("valid split"),
//! );
//! let mut ds = Dockspace::from_layout(layout, DockPolicy::default()).expect("workspace");
//! let bounds = LogicalRect::new(0.0, 0.0, 1280.0, 720.0).expect("bounds");
//! let solved = ds
//!     .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &DefaultMetrics)
//!     .expect("solved layout");
//! assert_eq!(solved.main.expect("main tree").panes.len(), 2);
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

pub mod close;
mod dockspace;
pub mod error;
pub mod events;
pub mod geometry;
pub mod history;
pub mod ids;
pub mod interaction;
pub mod layout;
pub mod model;
#[cfg(feature = "motion")]
#[cfg_attr(docsrs, doc(cfg(feature = "motion")))]
pub mod motion;
#[cfg(feature = "multiview")]
#[cfg_attr(docsrs, doc(cfg(feature = "multiview")))]
pub mod multiview;
#[cfg(feature = "serde")]
#[cfg_attr(docsrs, doc(cfg(feature = "serde")))]
pub mod persistence;
pub mod policy;
pub mod resize;
mod tree;

pub use close::{
    CloseApprovalItem, CloseDecision, CloseOutcome, ClosePlan, CloseRequestResult, CloseResolution,
    CloseScope, PendingOrigin, SurfaceCloseBatch, SurfaceCloseStart,
};
pub use dockspace::{Dockspace, StaticDragFrame, TabCapabilities, TabGapIdentity, TitleSource};
pub use error::{DockError, DockErrorReason, PersistenceError};
pub use events::{DockEffect, DockEvent, WorkspaceRevision};
pub use geometry::{
    Axis, AxisSizing, ChromeInsets, Constraints, DockSide, DropZone, EdgeInsets, GeometryError,
    LayoutDirection, LogicalPoint, LogicalRect, LogicalSize, PaneSizing, PaneSizingBuilder,
    PaneSizingError, PhysicalPoint, PhysicalRect, PhysicalSize, ResizeEdge, ScaleFactor,
};
pub use history::LayoutHistory;
pub use ids::{
    CloseRequestId, CloseToken, FloatingId, ItemId, JunctionId, MAIN_ROOT, MAIN_SURFACE, NodeId,
    RootId, SplitterId, SurfaceId, TabKey, WorkspaceInstanceId, ZeroIdError,
};
pub use interaction::{
    DragCommitOutcome, DragHoverState, DragModifiers, DragRestrictions, DragSource, DragStatus,
    DragTarget, DragUpdate, ExternalDragPreview, ExternalDropTarget, TabDropSlot,
};
pub use layout::{
    ContainerChromeKind, ContainerChromeQuery, DefaultMetrics, DropGuideButton, DropGuideCluster,
    FloatingChromeQuery, FloatingTitleTarget, GuideClusterScope, LayoutMetrics, PaneSizingQuery,
    ResizeEdgeSlot, ResolvedGridShape, SolveBuffers, SolvedEdgeDock, SolvedFloating,
    SolvedJunction, SolvedOverlay, SolvedPane, SolvedSplitter, SolvedTabs, SolvedTree,
    SurfaceHitOwner, SurfaceLayerRef, SurfaceLayout, SurfaceRegion, SurfaceResizeHit,
    TabDwellIndicator, TabGapIndicator, resolve_grid_shape, resolve_tab_gap_index,
};
pub use model::{
    DockLayout, DockNode, DockRoot, DockSurface, EdgeDockMode, EdgeDockPolicy, EdgeDockSpec,
    FloatingRebaseMode, FloatingSpec, GridShape, ItemLocation, RootAllocation, SurfaceKind,
    TabDecl, TabMemberInfo, TabSelection, ViewportCoordinateSpace, ViewportPlacement,
    ViewportWindowState, ZoomTarget, select_tab_keys,
};
#[cfg(feature = "motion")]
pub use motion::{
    CubicBezier, Curve, CurveError, MotionFrame, MotionMode, MotionPreference, MotionSettings,
    RectMotion, RectMotionSample, RectVelocity, Transition,
};
#[cfg(feature = "multiview")]
pub use multiview::{
    DesktopDragInput, MonitorWorkArea, PlacementOptions, ResolvedPlacement, ViewportSnapshot,
};
#[cfg(feature = "serde")]
pub use persistence::{
    DOCK_DOCUMENT_SCHEMA_VERSION, DockDocument, ExternalKey, ItemKeyMap, RestoreReport,
    SavedViewport, UnknownKeyPolicy,
};
pub use policy::{
    ClosePolicy, DockClassId, DockPolicy, ItemPolicyRule, LayoutConfig, PaneOverflowPolicy,
    ResizePropagation, TabBarVisibility,
};
pub use resize::{ActiveResizeTarget, SplitterAdjustment, SplitterRange};
