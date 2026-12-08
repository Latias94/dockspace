//! Application-implemented dockable panel trait and type-erased panel handles.

use std::sync::Arc;

use dockspace::{CloseDecision, CloseToken, PaneSizing};
use gpui::{
    AnyElement, AnyView, App, Context, Entity, FocusHandle, IntoElement, Render, SharedString,
    Window,
};
use gpui_kit::component::menu::PopupMenu;

/// A dockable GPUI view hosted inside [`crate::DockWorkspace`].
///
/// Panels remain ordinary GPUI entities (`Entity<P>`) with zero wrapper views:
/// `dockspace` solves layout bounds while `gpui_kit_dockspace` mounts the original
/// entity directly inside its clipped pane slot (even across OS pop-out windows).
pub trait DockPanel: Render + 'static {
    /// Human-readable title string used for OS pop-out window titles, overflow menus, and drag badges.
    fn title_text(&self, cx: &App) -> SharedString;

    /// Arbitrary GPUI title element rendered inside native `gpui-component` tab bars
    /// (supports icons, dirty dots, badges, or rich inline labels).
    fn title(&self, _window: &Window, cx: &App) -> AnyElement {
        self.title_text(cx).into_any_element()
    }

    /// Optional pane sizing constraints (`min`, `max`, `preferred`, `fixed`) queried on every layout solve.
    fn sizing(&self, _cx: &App) -> PaneSizing {
        PaneSizing::default()
    }

    /// Optional GPUI [`FocusHandle`] focused automatically when [`dockspace::DockEffect::FocusItem`]
    /// activates this panel (for example via [`crate::DockWorkspace::activate_item`]).
    fn focus_handle(&self, _cx: &App) -> Option<FocusHandle> {
        None
    }

    /// Whether this panel displays a close affordance and can be closed by the user.
    fn closable(&self, _cx: &App) -> bool {
        true
    }

    /// Whether this panel's tab container may be temporarily zoomed.
    fn zoomable(&self, _cx: &App) -> bool {
        true
    }

    /// Optional panel-specific toolbar buttons rendered in the right suffix of the active tab bar.
    fn toolbar_buttons(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        Vec::new()
    }

    /// Optional panel-specific items appended to the tab bar's overflow/options popup menu.
    fn popup_menu(&self, menu: PopupMenu, _window: &Window, _cx: &App) -> PopupMenu {
        menu
    }

    /// Hook invoked when a close plan requires confirmation (`ClosePolicy::Confirm`).
    ///
    /// Executed outside any [`crate::DockWorkspace`] borrow so panel code can safely
    /// inspect workspace state or present an async confirmation UI (such as a `gpui-component`
    /// `Dialog`) and later resolve via [`crate::DockWorkspace::resolve_close`].
    ///
    /// Return `Some(CloseDecision)` to decide immediately, or `None` to keep `token` pending.
    fn on_close_request(
        &mut self,
        _token: CloseToken,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<CloseDecision> {
        Some(CloseDecision::Approve)
    }
}

/// Object-safe type-erased interface over any `Entity<P: DockPanel>`.
pub trait DockPanelView: 'static {
    /// Returns the type-erased GPUI [`AnyView`] to mount into the pane viewport.
    fn view(&self) -> AnyView;

    /// Plain text title for window titles, tooltips, and menus.
    fn title_text(&self, cx: &App) -> SharedString;

    /// Rich GPUI title element rendered in tabs.
    fn title(&self, window: &Window, cx: &App) -> AnyElement;

    /// Live sizing constraints queried by the layout solver.
    fn sizing(&self, cx: &App) -> PaneSizing;

    /// Optional focus handle focused when this item is activated.
    fn focus_handle(&self, cx: &App) -> Option<FocusHandle>;

    /// Whether the panel allows user close.
    fn closable(&self, cx: &App) -> bool;

    /// Whether the panel allows zooming.
    fn zoomable(&self, cx: &App) -> bool;

    /// Extra toolbar buttons contributed by the active panel.
    fn toolbar_buttons(&self, window: &mut Window, cx: &mut App) -> Vec<AnyElement>;

    /// Extra popup menu items contributed by the active panel.
    fn popup_menu(&self, menu: PopupMenu, window: &Window, cx: &App) -> PopupMenu;

    /// Deferred close confirmation hook.
    fn on_close_request(
        &self,
        token: CloseToken,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<CloseDecision>;
}

struct EntityPanelView<P: DockPanel> {
    entity: Entity<P>,
}

impl<P: DockPanel> DockPanelView for EntityPanelView<P> {
    fn view(&self) -> AnyView {
        self.entity.clone().into()
    }

    fn title_text(&self, cx: &App) -> SharedString {
        self.entity.read(cx).title_text(cx)
    }

    fn title(&self, window: &Window, cx: &App) -> AnyElement {
        self.entity.read(cx).title(window, cx)
    }

    fn sizing(&self, cx: &App) -> PaneSizing {
        self.entity.read(cx).sizing(cx)
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        self.entity.read(cx).focus_handle(cx)
    }

    fn closable(&self, cx: &App) -> bool {
        self.entity.read(cx).closable(cx)
    }

    fn zoomable(&self, cx: &App) -> bool {
        self.entity.read(cx).zoomable(cx)
    }

    fn toolbar_buttons(&self, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
        self.entity
            .update(cx, |panel, cx| panel.toolbar_buttons(window, cx))
    }

    fn popup_menu(&self, menu: PopupMenu, window: &Window, cx: &App) -> PopupMenu {
        self.entity.read(cx).popup_menu(menu, window, cx)
    }

    fn on_close_request(
        &self,
        token: CloseToken,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<CloseDecision> {
        self.entity
            .update(cx, |panel, cx| panel.on_close_request(token, window, cx))
    }
}

/// Cloneable handle to a registered [`DockPanel`] entity.
#[derive(Clone)]
pub struct DockPanelHandle(Arc<dyn DockPanelView>);

impl DockPanelHandle {
    /// Wraps any `Entity<P: DockPanel>` in a type-erased handle.
    #[must_use]
    pub fn new<P: DockPanel>(entity: Entity<P>) -> Self {
        Self(Arc::new(EntityPanelView { entity }))
    }

    /// Wraps a custom [`DockPanelView`] implementation.
    #[must_use]
    pub fn from_view(view: Arc<dyn DockPanelView>) -> Self {
        Self(view)
    }

    /// Returns the underlying GPUI [`AnyView`].
    #[must_use]
    pub fn view(&self) -> AnyView {
        self.0.view()
    }

    /// Plain text title.
    #[must_use]
    pub fn title_text(&self, cx: &App) -> SharedString {
        self.0.title_text(cx)
    }

    /// Rich tab title element.
    #[must_use]
    pub fn title(&self, window: &Window, cx: &App) -> AnyElement {
        self.0.title(window, cx)
    }

    /// Sizing constraints for `dockspace` layout solving.
    #[must_use]
    pub fn sizing(&self, cx: &App) -> PaneSizing {
        self.0.sizing(cx)
    }

    /// Optional GPUI [`FocusHandle`] for keyboard focus restoration.
    #[must_use]
    pub fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        self.0.focus_handle(cx)
    }

    /// Whether the panel is closable.
    #[must_use]
    pub fn closable(&self, cx: &App) -> bool {
        self.0.closable(cx)
    }

    /// Whether the panel is zoomable.
    #[must_use]
    pub fn zoomable(&self, cx: &App) -> bool {
        self.0.zoomable(cx)
    }

    /// Extra toolbar elements.
    #[must_use]
    pub fn toolbar_buttons(&self, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
        self.0.toolbar_buttons(window, cx)
    }

    /// Extra popup menu items.
    #[must_use]
    pub fn popup_menu(&self, menu: PopupMenu, window: &Window, cx: &App) -> PopupMenu {
        self.0.popup_menu(menu, window, cx)
    }

    /// Close confirmation hook.
    #[must_use]
    pub fn on_close_request(
        &self,
        token: CloseToken,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<CloseDecision> {
        self.0.on_close_request(token, window, cx)
    }
}
