//! Mountable GPUI surface views (`DockSurfaceView` for main/pop-out windows,
//! and `ProvisionalDragView` for translucent live tear-off previews).

use dockspace::{PhysicalRect, SurfaceId};
use gpui::{
    Context, Entity, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Window, WindowId, div,
};

use crate::element::DockspaceElement;
#[cfg(feature = "native-multiview")]
use crate::multiview_bridge::configure_provisional_window;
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
    _subscription: Subscription,
    activation_sub: Option<(WindowId, Subscription)>,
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
            _subscription: subscription,
            activation_sub: None,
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
            .activation_sub
            .as_ref()
            .is_none_or(|(id, _)| *id != window_id)
        {
            let ws = self.workspace.clone();
            let surface = self.surface;
            let sub = cx.observe_window_activation(window, move |_, window, cx| {
                if !window.is_window_active() {
                    ws.update(cx, |ws, cx| {
                        ws.handle_window_deactivated(surface, cx);
                    });
                }
            });
            self.activation_sub = Some((window_id, sub));
        }

        div()
            .size_full()
            .child(DockspaceElement::new(self.workspace.clone(), self.surface))
    }
}

/// Lightweight translucent preview view mounted inside a provisional tear-off OS window
/// while dragging a tab or group across the desktop.
pub(crate) struct ProvisionalDragView {
    workspace: Entity<DockWorkspace>,
    surface: SurfaceId,
    outer_bounds: PhysicalRect,
    title: SharedString,
    configured: bool,
}

impl ProvisionalDragView {
    pub(crate) const fn new(
        workspace: Entity<DockWorkspace>,
        surface: SurfaceId,
        outer_bounds: PhysicalRect,
        title: SharedString,
    ) -> Self {
        Self {
            workspace,
            surface,
            outer_bounds,
            title,
            configured: false,
        }
    }
}

impl Render for ProvisionalDragView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let skin = self.workspace.read(cx).skin();
        let bounds = window.bounds();
        if !self.configured {
            self.configured = true;
            let surface = self.surface;
            let outer = self.outer_bounds;
            self.workspace.update(cx, |ws, _| {
                ws.register_window_bounds(surface, window, bounds, true);
            });
            #[cfg(feature = "native-multiview")]
            configure_provisional_window(window, outer);
            #[cfg(not(feature = "native-multiview"))]
            let _ = outer;
        }
        skin.render_provisional_ghost(&self.title, cx)
    }
}
