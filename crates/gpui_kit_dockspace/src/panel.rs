//! Application-implemented dockable panel trait and type-erased panel handles.

use std::sync::Arc;

use dockspace::{CloseDecision, CloseToken, PaneSizing};
use gpui::{
    AnyElement, AnyView, App, Context, Entity, FocusHandle, IntoElement, Render, SharedString,
    Window,
};
use gpui_kit::component::{Icon, menu::PopupMenu};

/// A dockable GPUI view hosted inside [`crate::DockWorkspace`].
///
/// Panels remain ordinary GPUI entities (`Entity<P>`) with zero wrapper views:
/// `dockspace` solves layout bounds while `gpui_kit_dockspace` mounts the original
/// entity directly inside its clipped pane slot (even across OS pop-out windows).
pub trait DockPanel: Render + 'static {
    /// Optionally renders standalone tear-off content while the panel stays in its source window.
    /// The preview must be independent of the panel's live GPUI view.
    fn render_drag_preview(&self, _window: &mut Window, _cx: &mut App) -> Option<AnyElement> {
        None
    }

    /// Human-readable title string used for OS pop-out window titles, overflow menus, and drag badges.
    fn title_text(&self, cx: &App) -> SharedString;

    /// Arbitrary GPUI title element rendered inside native `gpui-component` tab bars
    /// (supports icons, badges, or rich inline labels).
    fn title(&self, _window: &Window, cx: &App) -> AnyElement {
        self.title_text(cx).into_any_element()
    }

    /// Optional compact icon displayed before the tab title inside the default skin.
    fn tab_icon(&self, _cx: &App) -> Option<Icon> {
        None
    }

    /// Optional hover tooltip displayed for this panel's tab inside the default skin
    /// (for example a full file path or document metadata).
    fn tab_tooltip(&self, _cx: &App) -> Option<SharedString> {
        None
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

    /// Whether the default skin should show an unsaved-changes dot in the tab's close slot.
    fn is_dirty(&self, _cx: &App) -> bool {
        false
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

    /// Adds panel-specific items before the standard actions in the tab bar's popup menu.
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
    /// Optionally renders standalone tear-off content while the panel stays in its source window.
    fn render_drag_preview(&self, _window: &mut Window, _cx: &mut App) -> Option<AnyElement> {
        None
    }

    /// Returns the type-erased GPUI [`AnyView`] to mount into the pane viewport.
    fn view(&self) -> AnyView;

    /// Plain text title for window titles, tooltips, and menus.
    fn title_text(&self, cx: &App) -> SharedString;

    /// Rich GPUI title element rendered in tabs.
    fn title(&self, window: &Window, cx: &App) -> AnyElement;

    /// Optional compact tab icon rendered ahead of the title.
    fn tab_icon(&self, _cx: &App) -> Option<Icon> {
        None
    }

    /// Optional hover tooltip rendered for this panel's tab.
    fn tab_tooltip(&self, _cx: &App) -> Option<SharedString> {
        None
    }

    /// Live sizing constraints queried by the layout solver.
    fn sizing(&self, cx: &App) -> PaneSizing;

    /// Optional focus handle focused when this item is activated.
    fn focus_handle(&self, cx: &App) -> Option<FocusHandle>;

    /// Whether the panel allows user close.
    fn closable(&self, cx: &App) -> bool;

    /// Whether this panel has unsaved changes.
    fn is_dirty(&self, _cx: &App) -> bool {
        false
    }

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
    fn render_drag_preview(&self, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        self.entity
            .update(cx, |panel, cx| panel.render_drag_preview(window, cx))
    }

    fn view(&self) -> AnyView {
        self.entity.clone().into()
    }

    fn title_text(&self, cx: &App) -> SharedString {
        self.entity.read(cx).title_text(cx)
    }

    fn title(&self, window: &Window, cx: &App) -> AnyElement {
        self.entity.read(cx).title(window, cx)
    }

    fn tab_icon(&self, cx: &App) -> Option<Icon> {
        self.entity.read(cx).tab_icon(cx)
    }

    fn tab_tooltip(&self, cx: &App) -> Option<SharedString> {
        self.entity.read(cx).tab_tooltip(cx)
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

    fn is_dirty(&self, cx: &App) -> bool {
        self.entity.read(cx).is_dirty(cx)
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
    /// Returns standalone ghost content when the panel supplies a custom preview.
    pub fn render_drag_preview(&self, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        self.0.render_drag_preview(window, cx)
    }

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

    /// Whether this panel has unsaved changes.
    #[must_use]
    pub fn is_dirty(&self, cx: &App) -> bool {
        self.0.is_dirty(cx)
    }

    /// Optional compact tab icon.
    #[must_use]
    pub fn tab_icon(&self, cx: &App) -> Option<Icon> {
        self.0.tab_icon(cx)
    }

    /// Optional hover tooltip for this panel's tab.
    #[must_use]
    pub fn tab_tooltip(&self, cx: &App) -> Option<SharedString> {
        self.0.tab_tooltip(cx)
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
