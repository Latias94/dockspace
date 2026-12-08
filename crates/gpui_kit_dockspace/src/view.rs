//! Mountable GPUI surface views (`DockSurfaceView` for main/pop-out windows,
//! and `ProvisionalDragView` for translucent live tear-off previews).

use dockspace::{
    DragSource, PhysicalRect, SurfaceId, SurfaceKind, ViewportPlacement, ViewportWindowState,
};
use gpui::{
    Context, Entity, FocusHandle, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Window, WindowId, div,
};

use crate::element::DockspaceElement;
use crate::multiview_bridge::viewport_placement;
#[cfg(feature = "native-multiview")]
use crate::multiview_bridge::{configure_provisional_window, move_window, set_window_visible};
use crate::panel::DockPanelHandle;
use crate::skin::ProvisionalGhostContext;
use crate::workspace::DockWorkspace;

/// Mountable GPUI view rendering one [`SurfaceId`] (main window or OS pop-out window)
/// of a [`DockWorkspace`].
///
/// Subscribes to [`DockWorkspace`] observations so layout edits, tab selections,
/// and cross-window drags stay synchronized across all open windows automatically,
/// and observes window activation so active gestures cancel cleanly if the window loses focus.
pub struct DockSurfaceView {
    workspace: Entity<DockWorkspace>,
    surface: SurfaceId,
    focus_handle: FocusHandle,
    _subscription: Subscription,
    window_subscriptions: Option<(WindowId, Subscription, Subscription)>,
    last_viewport_placement: Option<ViewportPlacement>,
}

impl DockSurfaceView {
    /// Creates a new surface view bound to `workspace` and `surface`.
    #[must_use]
    pub fn new(
        workspace: Entity<DockWorkspace>,
        surface: SurfaceId,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&workspace, |_, _, cx| {
            cx.notify();
        });
        Self {
            workspace,
            surface,
            focus_handle: cx.focus_handle().tab_stop(false),
            _subscription: subscription,
            window_subscriptions: None,
            last_viewport_placement: None,
        }
    }

    fn record_viewport_bounds(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .workspace
            .read(cx)
            .dockspace()
            .surface_kind(self.surface)
            != Some(SurfaceKind::PopOut)
        {
            return;
        }
        let Some(placement) = viewport_placement(window) else {
            // Minimized / iconified window: keep the previously recorded normal placement untouched.
            return;
        };
        #[cfg(not(feature = "native-multiview"))]
        let placement = {
            let mut p = placement;
            if p.state == ViewportWindowState::Maximized
                && let Some(prev) = self.last_viewport_placement
                && prev.state == ViewportWindowState::Normal
            {
                p.bounds = prev.bounds;
            }
            p
        };
        #[cfg(feature = "native-multiview")]
        let _ = ViewportWindowState::Normal;
        if self.last_viewport_placement != Some(placement) {
            let result = self.workspace.update(cx, |ws, _| {
                ws.dockspace_mut()
                    .record_viewport_placement(self.surface, placement)
            });
            if result.is_ok() {
                self.last_viewport_placement = Some(placement);
            }
        }
    }

    /// Returns the workspace entity backing this view.
    #[must_use]
    pub fn workspace(&self) -> &Entity<DockWorkspace> {
        &self.workspace
    }

    /// Returns the logical [`SurfaceId`] rendered by this view.
    #[must_use]
    pub const fn surface(&self) -> SurfaceId {
        self.surface
    }
}

impl Render for DockSurfaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_id = window.window_handle().window_id();
        if self
            .window_subscriptions
            .as_ref()
            .is_none_or(|(id, _, _)| *id != window_id)
        {
            let ws = self.workspace.clone();
            let surface = self.surface;
            let activation = cx.observe_window_activation(window, move |_, window, cx| {
                if !window.is_window_active() {
                    ws.update(cx, |ws, cx| {
                        ws.handle_window_deactivated(surface, cx);
                    });
                }
            });
            let bounds = cx.observe_window_bounds(window, Self::record_viewport_bounds);
            self.window_subscriptions = Some((window_id, activation, bounds));
            self.last_viewport_placement = None;
            self.record_viewport_bounds(window, cx);
        }

        // Do NOT attach `.track_focus(...)` to the outer `div()`: `Div::track_focus` installs an
        // automatic mouse-down focus handler that would steal focus from a focused child panel on
        // empty tab-bar clicks. Instead `DockspaceElement` passively registers `self.focus_handle`
        // via `Window::set_focus_handle` and focuses it only during gestures when no child has focus.
        div().size_full().child(
            DockspaceElement::new(self.workspace.clone(), self.surface)
                .with_focus_handle(self.focus_handle.clone()),
        )
    }
}

/// Lightweight translucent preview view mounted inside a provisional tear-off OS window
/// while dragging a tab or group across the desktop.
pub(crate) struct ProvisionalDragView {
    workspace: Entity<DockWorkspace>,
    surface: SurfaceId,
    outer_bounds: PhysicalRect,
    title: SharedString,
    source: Option<DragSource>,
    panel: Option<DockPanelHandle>,
    visible: bool,
    passthrough: bool,
    configured: bool,
}

impl ProvisionalDragView {
    pub(crate) const fn new(
        workspace: Entity<DockWorkspace>,
        surface: SurfaceId,
        outer_bounds: PhysicalRect,
        title: SharedString,
        source: Option<DragSource>,
        panel: Option<DockPanelHandle>,
    ) -> Self {
        Self {
            workspace,
            surface,
            outer_bounds,
            title,
            source,
            panel,
            visible: true,
            passthrough: false,
            configured: false,
        }
    }

    #[cfg(feature = "test-support")]
    pub(crate) const fn requested_state(&self) -> (bool, bool) {
        (self.visible, self.passthrough)
    }

    fn configure(&mut self, window: &Window) {
        if self.passthrough && !self.configured {
            #[cfg(feature = "native-multiview")]
            {
                self.configured =
                    configure_provisional_window(window, self.outer_bounds, self.visible);
            }
            #[cfg(not(feature = "native-multiview"))]
            let _ = window;
        }
    }

    pub(crate) fn move_to(&mut self, bounds: PhysicalRect, window: &Window) {
        self.outer_bounds = bounds;
        #[cfg(feature = "native-multiview")]
        if self.configured {
            move_window(window, bounds);
        }
        self.configure(window);
    }

    pub(crate) fn set_visible(&mut self, visible: bool, window: &Window, cx: &mut Context<Self>) {
        self.visible = visible;
        #[cfg(feature = "native-multiview")]
        if self.configured {
            set_window_visible(window, visible);
        }
        self.configure(window);
        cx.notify();
    }

    pub(crate) fn set_passthrough(
        &mut self,
        passthrough: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.passthrough = passthrough;
        if !passthrough && self.configured {
            #[cfg(feature = "native-multiview")]
            set_window_visible(window, false);
            self.configured = false;
        }
        self.configure(window);
        cx.notify();
    }
}

impl Render for ProvisionalDragView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.configure(window);
        if self.visible && self.configured {
            self.workspace.read(cx).skin().render_provisional_ghost(
                ProvisionalGhostContext {
                    surface: self.surface,
                    title: &self.title,
                    source: self.source,
                    panel: self.panel.clone(),
                },
                cx,
            )
        } else {
            div().size_full().into_any_element()
        }
    }
}
