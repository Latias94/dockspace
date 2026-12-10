use std::rc::Rc;

use dockspace::{CloseDecision, CloseToken, PaneSizing};
use gpui::{AnyElement, AnyView, App, Context, Entity, FocusHandle, Render, SharedString, Window};

/// An application view that can be mounted as a docked panel.
pub trait DockPanel: Render + 'static {
    /// Text shown in tabs, menus, and window titles.
    fn title(&self, cx: &App) -> SharedString;

    /// Optional leading decoration in the tab.
    fn tab_icon(&self, _cx: &App) -> Option<AnyElement> {
        None
    }

    /// Live permission to close this panel, in addition to the core close policy.
    fn closable(&self, _cx: &App) -> bool {
        true
    }

    /// Live permission to zoom the panel's container.
    fn zoomable(&self, _cx: &App) -> bool {
        true
    }

    /// Live permission to move the panel into a floating frame or a pop-out.
    fn floatable(&self, _cx: &App) -> bool {
        true
    }

    /// Optional keyboard focus destination when this panel is activated.
    fn focus_handle(&self, _cx: &App) -> Option<FocusHandle> {
        None
    }

    /// Layout constraints for this panel's content area.
    fn sizing(&self, _cx: &App) -> PaneSizing {
        PaneSizing::default()
    }

    /// Handles a close that requires confirmation. Return `None` to resolve the token later.
    fn on_close_request(
        &mut self,
        _token: CloseToken,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<CloseDecision> {
        None
    }

    /// Builds optional content for a live tear-off preview.
    ///
    /// By default the provisional window presents the panel's existing entity.
    fn render_drag_preview(&self, _window: &mut Window, _cx: &mut App) -> Option<AnyElement> {
        None
    }
}

trait PanelEntity {
    fn view(&self) -> AnyView;
    fn title(&self, cx: &App) -> SharedString;
    fn tab_icon(&self, cx: &App) -> Option<AnyElement>;
    fn closable(&self, cx: &App) -> bool;
    fn zoomable(&self, cx: &App) -> bool;
    fn floatable(&self, cx: &App) -> bool;
    fn focus_handle(&self, cx: &App) -> Option<FocusHandle>;
    fn sizing(&self, cx: &App) -> PaneSizing;
    fn on_close_request(
        &self,
        token: CloseToken,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<CloseDecision>;
    fn render_drag_preview(&self, window: &mut Window, cx: &mut App) -> Option<AnyElement>;
}

impl<P: DockPanel> PanelEntity for Entity<P> {
    fn view(&self) -> AnyView {
        self.clone().into()
    }

    fn title(&self, cx: &App) -> SharedString {
        self.read(cx).title(cx)
    }

    fn tab_icon(&self, cx: &App) -> Option<AnyElement> {
        self.read(cx).tab_icon(cx)
    }

    fn closable(&self, cx: &App) -> bool {
        self.read(cx).closable(cx)
    }

    fn zoomable(&self, cx: &App) -> bool {
        self.read(cx).zoomable(cx)
    }

    fn floatable(&self, cx: &App) -> bool {
        self.read(cx).floatable(cx)
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        self.read(cx).focus_handle(cx)
    }

    fn sizing(&self, cx: &App) -> PaneSizing {
        self.read(cx).sizing(cx)
    }

    fn on_close_request(
        &self,
        token: CloseToken,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<CloseDecision> {
        self.update(cx, |panel, cx| panel.on_close_request(token, window, cx))
    }

    fn render_drag_preview(&self, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        self.update(cx, |panel, cx| panel.render_drag_preview(window, cx))
    }
}

/// A shareable, type-erased handle to a GPUI panel entity.
#[derive(Clone)]
pub struct AnyDockPanel(Rc<dyn PanelEntity>);

impl AnyDockPanel {
    /// Erases a registered panel's concrete type while retaining its entity.
    pub fn new<P: DockPanel>(entity: Entity<P>) -> Self {
        Self(Rc::new(entity))
    }

    /// Returns the original panel view.
    pub fn view(&self) -> AnyView {
        self.0.view()
    }

    /// Returns the current panel title.
    pub fn title(&self, cx: &App) -> SharedString {
        self.0.title(cx)
    }

    /// Returns a new leading tab decoration, if provided by the panel.
    pub fn tab_icon(&self, cx: &App) -> Option<AnyElement> {
        self.0.tab_icon(cx)
    }

    /// Returns whether the panel currently allows closing.
    pub fn closable(&self, cx: &App) -> bool {
        self.0.closable(cx)
    }

    /// Returns whether the panel currently allows zoom.
    pub fn zoomable(&self, cx: &App) -> bool {
        self.0.zoomable(cx)
    }

    /// Returns whether the panel currently allows floating or popping out.
    pub fn floatable(&self, cx: &App) -> bool {
        self.0.floatable(cx)
    }

    /// Returns the panel's keyboard focus destination.
    pub fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        self.0.focus_handle(cx)
    }

    pub(crate) fn sizing(&self, cx: &App) -> PaneSizing {
        self.0.sizing(cx)
    }

    pub(crate) fn on_close_request(
        &self,
        token: CloseToken,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<CloseDecision> {
        self.0.on_close_request(token, window, cx)
    }

    pub(crate) fn render_drag_preview(
        &self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0.render_drag_preview(window, cx)
    }
}
