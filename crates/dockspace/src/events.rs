//! Committed layout notifications ([`DockEvent`]) and typed host side-effects ([`DockEffect`]).

use crate::geometry::{DockSide, LogicalRect, PhysicalRect};
use crate::ids::{CloseRequestId, FloatingId, ItemId, NodeId, SurfaceId, TabKey};
use crate::model::{ViewportPlacement, ZoomTarget};

/// Monotonic change counters for a workspace. Each starts at one and saturates at `u64::MAX`.
/// These counters track committed workspace layout and presentation edits. External solver
/// input changes via [`crate::Dockspace::config_mut`], [`crate::Dockspace::policy_mut`] and
/// [`crate::Dockspace::set_policy`] do not advance them.
/// Compare snapshots from the same workspace. An edit can advance several counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct WorkspaceRevision {
    /// Layout and presentation changes reported by [`DockEvent::LayoutChanged`].
    pub version: u64,
    /// Committed changes affecting layout or visible content, including temporary zoom.
    pub geometry: u64,
    /// Changes to the membership or stacking order of contained floating frames.
    pub z_order: u64,
    /// Persistent edits, including viewport placement and excluding temporary zoom.
    pub durable: u64,
}

/// Observable semantic state change emitted after an accepted workspace edit.
#[derive(Clone, Debug, PartialEq)]
pub enum DockEvent {
    /// The workspace version advanced after a layout or presentation change.
    LayoutChanged {
        /// New monotonic workspace version.
        version: u64,
    },
    /// Active tab changed inside a `Tabs` container.
    TabSelected {
        /// Container node whose selection changed.
        node: NodeId,
        /// Newly selected tab key.
        tab: TabKey,
    },
    /// Pin state of a direct tab changed inside a `Tabs` container.
    TabPinnedChanged {
        /// Container node owning the tab.
        node: NodeId,
        /// Direct tab key whose pin state changed.
        tab: TabKey,
        /// New pinned state.
        pinned: bool,
    },
    /// Application item was activated (all ancestor layout tabs selected).
    ItemActivated {
        /// Activated item.
        item: ItemId,
    },
    /// Item visibility toggled without removing its slot.
    ItemVisibilityChanged {
        /// Affected item.
        item: ItemId,
        /// New visibility flag.
        visible: bool,
    },
    /// One or more items were permanently closed and removed from the layout.
    ItemsClosed {
        /// Closed items in removal order.
        items: Vec<ItemId>,
    },
    /// A deferred close request was created and awaits [`crate::CloseToken`] resolution.
    ClosePending {
        /// Identifier of the pending close plan.
        request: CloseRequestId,
        /// Items awaiting confirmation.
        items: Vec<ItemId>,
    },
    /// A pending close request was vetoed/cancelled.
    CloseCancelled {
        /// Identifier of the cancelled close plan.
        request: CloseRequestId,
    },
    /// Drawer presentation changed.
    EdgeDockModeChanged {
        /// Owning surface.
        surface: SurfaceId,
        /// Logical drawer side.
        side: DockSide,
        /// New presentation.
        mode: crate::EdgeDockMode,
    },
    /// Collapsible edge dock opened or collapsed.
    EdgeDockToggled {
        /// Owning surface.
        surface: SurfaceId,
        /// Edge dock side.
        side: DockSide,
        /// New open state.
        open: bool,
    },
    /// Temporary zoom target changed on a surface.
    ZoomChanged {
        /// Owning surface.
        surface: SurfaceId,
        /// New zoom target, or `None` when restored.
        target: Option<ZoomTarget>,
    },
    /// A contained floating frame was created, moved, resized, or given a new work rectangle.
    FloatingUpdated {
        /// Owning surface.
        surface: SurfaceId,
        /// Affected floating presentation.
        floating: FloatingId,
        /// Current surface-local logical bounds.
        bounds: LogicalRect,
    },
    /// A frame was raised without changing its bounds or work rectangle.
    FloatingRaised {
        /// Owning surface.
        surface: SurfaceId,
        /// Frame brought to the front.
        floating: FloatingId,
    },
    /// A contained floating frame was closed or docked back into a split/tabs container.
    FloatingRetired {
        /// Former owning surface.
        surface: SurfaceId,
        /// Retired floating presentation.
        floating: FloatingId,
    },
    /// A pop-out surface was opened.
    SurfaceOpened {
        /// Newly created pop-out surface.
        surface: SurfaceId,
    },
    /// A pop-out surface was closed/retired.
    SurfaceClosed {
        /// Retired surface.
        surface: SurfaceId,
    },
    /// The recorded desktop placement of a surface changed.
    ViewportPlacementChanged {
        /// Surface whose persisted placement changed.
        surface: SurfaceId,
        /// Newly recorded placement.
        placement: ViewportPlacement,
    },
}

/// Typed platform/UI side-effect requested by [`crate::Dockspace`] for the host adapter to execute.
#[derive(Clone, Debug, PartialEq)]
pub enum DockEffect {
    /// Open a real OS window hosting `surface` (programmatic Pop-out, startup restore, or promoted tear-off).
    OpenSurface {
        /// Logical surface identity to mount.
        surface: SurfaceId,
        /// Optional preferred DPI-aware desktop placement descriptor.
        placement: Option<ViewportPlacement>,
        /// Suggested window title.
        title: Option<String>,
    },
    /// Close and destroy the OS window hosting `surface`.
    CloseSurface {
        /// Logical surface identity to destroy.
        surface: SurfaceId,
    },
    /// Create a lightweight, non-activating, hit-test-passthrough provisional preview OS window during live tear-off.
    CreateProvisionalSurface {
        /// Transient surface identity for this tear-off preview.
        surface: SurfaceId,
        /// Initial outer bounds in desktop units (`AppKit` logical points or Win32/X11
        /// physical pixels). `desktop_unit_scale` converts from layout points, while
        /// `scale_factor` describes backing pixel density.
        bounds: PhysicalRect,
        /// Preview title label.
        title: Option<String>,
    },
    /// Move (and optionally resize) an existing provisional or managed OS window in live desktop coordinates.
    MoveSurface {
        /// Target surface identity.
        surface: SurfaceId,
        /// New outer bounds in the same desktop units as [`Self::CreateProvisionalSurface`].
        bounds: PhysicalRect,
    },
    /// Update an already-open durable pop-out OS window's placement (e.g., after [`crate::Dockspace::reset_layout`]).
    UpdateSurfacePlacement {
        /// Target durable pop-out surface identity.
        surface: SurfaceId,
        /// Desired cross-platform DPI-aware placement descriptor.
        placement: ViewportPlacement,
    },
    /// Updates the suggested title of a reused pop-out OS window after a layout reset.
    UpdateSurfaceTitle {
        /// Target durable pop-out surface identity.
        surface: SurfaceId,
        /// New title, or `None` to use the host's default title.
        title: Option<String>,
    },
    /// Show or hide a provisional OS preview window without destroying it (e.g., when re-entering a dock target).
    SetSurfaceVisible {
        /// Target surface identity.
        surface: SurfaceId,
        /// Whether the preview window should be visible.
        visible: bool,
    },
    /// Toggle pointer hit-test passthrough on a surface's OS window (true during live tear-off drag).
    SetSurfacePassthrough {
        /// Target surface identity.
        surface: SurfaceId,
        /// Whether OS mouse hit-testing should pass through to windows underneath.
        passthrough: bool,
    },
    /// Activate / raise an OS window hosting `surface`.
    ActivateSurface {
        /// Target surface identity.
        surface: SurfaceId,
    },
    /// Request keyboard focus for an application pane item.
    FocusItem {
        /// Surface hosting the item.
        surface: SurfaceId,
        /// Item to focus.
        item: ItemId,
    },
}
