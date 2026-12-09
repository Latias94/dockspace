//! Application-owned pane viewer trait for [`crate::EguiDockWorkspace`].

use dockspace::{CloseDecision, CloseToken, ItemId, NodeId, PaneSizing, SurfaceId};
use egui::{Id, Ui, WidgetText};

/// Application callback interface rendering docked panes and providing per-item metadata.
///
/// Implement this trait on your application state (or a lightweight borrow wrapper) and pass
/// `&mut viewer` into [`crate::EguiDockWorkspace::show`].
pub trait PaneViewer {
    /// Returns the display title rendered inside tab headers and pop-out window titles.
    fn title(&mut self, item: ItemId) -> WidgetText;

    /// Renders the body UI of `item` inside its clipped pane rectangle.
    fn ui(&mut self, ui: &mut Ui, item: ItemId);

    /// Returns a stable `egui::Id` scope for `item` (defaults to `("dockspace_pane", item)`).
    fn id(&self, item: ItemId) -> Id {
        Id::unique(("dockspace_pane", item.get()))
    }

    /// Declares application-owned min/max/preferred logical dimensions for `item`.
    fn sizing(&self, _item: ItemId) -> PaneSizing {
        PaneSizing::default()
    }

    /// Returns whether the user may close `item` from tab buttons or context menus.
    fn closable(&self, _item: ItemId) -> bool {
        true
    }

    /// Returns whether `item` allows temporary zoom-to-maximize.
    fn zoomable(&self, _item: ItemId) -> bool {
        true
    }

    /// Optional per-item hook invoked when `ClosePolicy::Confirm` generates a pending [`CloseToken`].
    ///
    /// Return `Some(CloseDecision::Approve)` to approve immediately, `Some(CloseDecision::Veto)` to
    /// cancel immediately, or `None` to leave the token pending in
    /// [`crate::EguiDockWorkspace::pending_close_plans`] so the app can present a confirmation dialog.
    fn on_close_request(&mut self, _item: ItemId, _token: CloseToken) -> Option<CloseDecision> {
        None
    }

    /// Optional hook to render custom trailing controls (for example a `+` new-tab button) inside a
    /// tab bar's trailing space.
    fn tab_bar_trailing(&mut self, _ui: &mut Ui, _surface: SurfaceId, _tabs_node: NodeId) {}

    /// Optional hook rendered inside a persistent central `Tabs` anchor when all of its tabs
    /// have been closed or dragged elsewhere.
    ///
    /// Hosts building a 3D viewport or pass-through canvas may override this with an empty body
    /// (similar to Dear `ImGui` `ImGuiDockNodeFlags_PassthruCentralNode`).
    fn empty_central_ui(&mut self, ui: &mut Ui, _surface: SurfaceId, _tabs_node: NodeId) {
        ui.centered_and_justified(|ui| {
            ui.weak("Central Area — drag a tab here");
        });
    }

    /// Optional hook rendered when a surface has no docked main root.
    fn empty_surface_ui(&mut self, ui: &mut Ui, _surface: SurfaceId) {
        ui.centered_and_justified(|ui| {
            ui.weak("Drag a panel here to dock");
        });
    }

    /// Optional hook to customize the translucent ghost content painted inside a live OS tear-off
    /// provisional preview window.
    fn provisional_ghost_ui(&mut self, ui: &mut Ui, title: &str) {
        ui.centered_and_justified(|ui| {
            ui.strong(title);
        });
    }
}
