//! Semantic actions for menus and shortcuts. Adapters retain presentation and authorization.
use dockspace::{
    CloseScope, DockSide, Dockspace, DragSource, DropZone, EdgeDockMode, FloatingId,
    LayoutDirection, NodeId, SurfaceId, SurfaceLayout, TabKey, TabSelection, ZoomTarget,
};
use std::ops::ControlFlow;

/// An action names its subject without capturing a toolkit callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockAction {
    /// Select one direct member.
    SelectTab(NodeId, TabKey),
    /// Pin one direct tab member to the leading edge of its tab bar.
    PinTab(NodeId, TabKey),
    /// Unpin one pinned direct tab member.
    UnpinTab(NodeId, TabKey),
    /// Close one direct member.
    CloseTab(NodeId, TabKey),
    /// Capture matching keys before dispatching sequential close requests.
    CloseTabs(NodeId, TabSelection),
    /// Close a pane, root or group interactively.
    Close(CloseScope),
    /// Move into a contained frame.
    Float(DragSource),
    /// Open a separate host window.
    PopOut(DragSource),
    /// Dock a persistent child window back to primary.
    DockPopOutBack(SurfaceId),
    /// Dock a contained frame back into its own surface.
    DockFloatingBack(SurfaceId, FloatingId),
    /// Maximize a target within the surface.
    Zoom(SurfaceId, ZoomTarget),
    /// Select a specific tab member and maximize its enclosing `Tabs` container within the surface.
    ZoomTab(SurfaceId, NodeId, TabKey),
    /// Restore the surface layout.
    Unzoom(SurfaceId),
    /// Split off a direct member.
    Split(NodeId, TabKey, DropZone),
    /// Toggle drawer visibility.
    ToggleEdgeDock(SurfaceId, DockSide),
    /// Change between island and docked presentation.
    SetEdgeDockMode(SurfaceId, DockSide, EdgeDockMode),
}

impl DockAction {
    /// Core eligibility. Supply the presented layout for drawer-toggle arbitration.
    pub fn eligible(self, core: &Dockspace, layout: Option<&SurfaceLayout>) -> bool {
        match self {
            Self::SelectTab(n, k) => core
                .drag_source_surface(DragSource::Tab { tabs: n, key: k })
                .is_ok(),
            Self::PinTab(n, k) => core.can_pin_tab(n, k),
            Self::UnpinTab(n, k) => core.can_unpin_tab(n, k),
            Self::CloseTab(n, k) => core.can_close_tab(n, k),
            Self::CloseTabs(n, s) => TabCloseCandidates::any(
                core,
                n,
                s,
                layout.map_or(LayoutDirection::Ltr, |l| l.direction),
            ),
            Self::Close(scope) => core.can_close_scope(scope).is_ok(),
            Self::Float(s) => core.can_float(s).is_ok(),
            Self::PopOut(s) => core.can_pop_out(s).is_ok(),
            Self::DockPopOutBack(s) => core.can_dock_back(s).is_ok(),
            Self::DockFloatingBack(s, f) => core.can_dock_floating_back(s, f).is_ok(),
            Self::Zoom(s, t) => core.can_zoom(s, t).is_ok(),
            Self::ZoomTab(s, tabs, key) => core
                .can_zoom_with(s, ZoomTarget::Node(tabs), Some(key), |_| true)
                .is_ok(),
            Self::Unzoom(s) => core.can_unzoom(s),
            Self::Split(n, k, z) => z != DropZone::Center && core.can_split_tab(n, k).is_ok(),
            Self::ToggleEdgeDock(s, side) => {
                core.policy().allow_edge_dock_toggle
                    && core.edge_dock_mode(s, side).is_some()
                    && layout.is_some_and(|l| {
                        l.surface == s
                            && l.edge_docks
                                .iter()
                                .any(|d| d.side == side && !d.auto_collapsed && d.can_toggle())
                    })
            }
            Self::SetEdgeDockMode(s, side, mode) => {
                core.can_change_edge_dock_mode(s, side)
                    && core.edge_dock_mode(s, side) != Some(mode)
            }
        }
    }
}

/// Visible, interactively closable keys in model order. Physical right respects RTL.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TabCloseCandidates {
    /// Stable keys to recheck against host policy before each close.
    pub keys: Vec<TabKey>,
}

impl TabCloseCandidates {
    /// Snapshot one menu operation in a single traversal, before indices can shift.
    pub fn capture(
        core: &Dockspace,
        tabs: NodeId,
        selection: TabSelection,
        direction: LayoutDirection,
    ) -> Self {
        let mut keys = Vec::new();
        let _ = core.visit_matching_tabs(tabs, selection, direction, |key| {
            if core.can_close_tab(tabs, key) {
                keys.push(key);
            }
            ControlFlow::<()>::Continue(())
        });
        Self { keys }
    }

    /// Short-circuiting menu enablement without building a key vector.
    pub fn any(
        core: &Dockspace,
        tabs: NodeId,
        selection: TabSelection,
        direction: LayoutDirection,
    ) -> bool {
        core.visit_matching_tabs(tabs, selection, direction, |key| {
            if core.can_close_tab(tabs, key) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .is_break()
    }
}
