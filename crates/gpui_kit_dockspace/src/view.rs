//! Mountable GPUI views for durable dock surfaces and tear-off previews.

use dockspace::{DragSource, ItemId, SurfaceId};
use gpui::{
    Context, Entity, FocusHandle, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Window, WindowId, div,
};

use crate::element::DockspaceElement;
use crate::panel::DockPanelHandle;
use crate::skin::ProvisionalGhostContext;
use crate::workspace::{DockWorkspace, SurfaceInstance};

/// Mountable GPUI view rendering one [`SurfaceId`] of a [`DockWorkspace`].
///
/// Subscribes to workspace updates so layout edits, selections, and cross-window drags stay
/// synchronized across open windows.
pub struct DockSurfaceView {
    workspace: Entity<DockWorkspace>,
    surface: SurfaceId,
    instance: Option<SurfaceInstance>,
    focus_handle: FocusHandle,
    _subscription: Subscription,
    window_subscriptions: Option<(WindowId, Subscription, Subscription, Subscription)>,
}

impl DockSurfaceView {
    /// Creates a host view for the workspace's primary surface. For pop-outs, wrap the view
    /// supplied by [`crate::PopOutWindowCustomizer`] instead.
    #[must_use]
    pub fn new(
        workspace: Entity<DockWorkspace>,
        surface: SurfaceId,
        cx: &mut Context<Self>,
    ) -> Self {
        let instance = workspace.update(cx, |ws, _| ws.host_surface_instance(surface));
        Self::build(workspace, surface, instance, cx)
    }

    pub(crate) fn new_for_instance(
        workspace: Entity<DockWorkspace>,
        instance: SurfaceInstance,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(workspace, instance.surface, Some(instance), cx)
    }

    fn build(
        workspace: Entity<DockWorkspace>,
        surface: SurfaceId,
        instance: Option<SurfaceInstance>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&workspace, |_, _, cx| cx.notify());
        Self {
            workspace,
            surface,
            instance,
            focus_handle: cx.focus_handle().tab_stop(false),
            _subscription: subscription,
            window_subscriptions: None,
        }
    }

    fn record_viewport_placement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(instance) = self.instance {
            self.workspace.update(cx, |ws, cx| {
                ws.observe_window_placement(instance, window, cx);
            });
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
        let Some(instance) = self
            .instance
            .filter(|&instance| self.workspace.read(cx).live_surface_instance(instance))
        else {
            return div().size_full();
        };
        let window_id = window.window_handle().window_id();
        if self
            .window_subscriptions
            .as_ref()
            .is_none_or(|(id, ..)| *id != window_id)
        {
            let registered = self.workspace.update(cx, |ws, _| {
                ws.register_from_window(instance, window).is_some()
            });
            if !registered {
                return div().size_full();
            }
            let activation = cx.observe_window_activation(window, move |view, window, cx| {
                if !window.is_window_active() {
                    view.workspace.update(cx, |ws, cx| {
                        ws.handle_window_deactivated(instance, window, cx);
                    });
                }
            });
            let bounds = cx.observe_window_bounds(window, Self::record_viewport_placement);
            let visibility = cx.observe_window_visibility(window, |view, _, window, cx| {
                view.record_viewport_placement(window, cx);
            });
            self.window_subscriptions = Some((window_id, activation, bounds, visibility));
            self.record_viewport_placement(window, cx);
        }

        // DockspaceElement registers the focus scope passively. A Div tracking focus would take
        // focus from a child panel on mouse-down in empty tab chrome.
        div().size_full().child(
            DockspaceElement::new(self.workspace.clone(), self.surface)
                .with_surface_instance(instance)
                .with_focus_handle(self.focus_handle.clone()),
        )
    }
}

/// Non-activating tear-off ghost mounted in its own OS window.
pub(crate) struct ProvisionalDragView {
    workspace: Entity<DockWorkspace>,
    instance: SurfaceInstance,
    title: SharedString,
    source: Option<DragSource>,
    panel: Option<(ItemId, DockPanelHandle)>,
    _subscription: Subscription,
}

impl ProvisionalDragView {
    pub(crate) fn new(
        workspace: Entity<DockWorkspace>,
        instance: SurfaceInstance,
        title: SharedString,
        source: Option<DragSource>,
        panel: Option<(ItemId, DockPanelHandle)>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&workspace, |_, _, cx| cx.notify());
        Self {
            workspace,
            instance,
            title,
            source,
            panel,
            _subscription: subscription,
        }
    }
}

impl Render for ProvisionalDragView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let instance = self.instance;
        if !self.workspace.read(cx).ghost_is_visible(instance, window) {
            return div().size_full().into_any_element();
        }
        let preview = self.panel.as_ref().and_then(|(item, panel)| {
            let item = *item;
            let view = panel.view();
            let entity = view.entity_id();
            if let Some(preview) = panel.render_drag_preview(window, cx) {
                let workspace = self.workspace.downgrade();
                cx.defer(move |cx| {
                    if let Some(workspace) = workspace.upgrade() {
                        DockWorkspace::restore_custom_preview_source(
                            &workspace, instance, item, entity, cx,
                        );
                    }
                });
                return Some(preview);
            }
            if self.workspace.read(cx).live_preview_ready(instance, entity) {
                return Some(view.into_any_element());
            }
            let workspace = self.workspace.downgrade();
            let panel = panel.clone();
            cx.defer(move |cx| {
                if let Some(workspace) = workspace.upgrade() {
                    DockWorkspace::request_live_preview(&workspace, instance, item, &panel, cx);
                }
            });
            None
        });
        self.workspace.read(cx).skin().render_provisional_ghost(
            ProvisionalGhostContext {
                surface: instance.surface,
                title: &self.title,
                source: self.source,
                preview,
            },
            cx,
        )
    }
}
