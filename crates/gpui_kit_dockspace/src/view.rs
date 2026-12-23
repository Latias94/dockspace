//! Mountable GPUI views for durable dock surfaces and tear-off previews.

use dockspace::{DragSource, ItemId, SurfaceId};
use gpui::{
    Context, Entity, FocusHandle, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Window, WindowId, div,
};
#[cfg(feature = "native-multiview")]
use gpui_kit::component::{ActiveTheme as _, Theme};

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
    window_subscriptions: Option<(
        WindowId,
        Subscription,
        Subscription,
        Subscription,
        Subscription,
    )>,
    #[cfg(feature = "native-multiview")]
    _theme_subscription: Subscription,
    #[cfg(feature = "native-multiview")]
    native_appearance_subscription: Option<Subscription>,
    #[cfg(feature = "native-multiview")]
    native_titlebar_theme: Option<(WindowId, bool)>,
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
        let instance = workspace.update(cx, |ws, cx| {
            ws.ensure_bound_core(cx);
            ws.host_surface_instance(surface)
        });
        Self::build(workspace, surface, instance, cx)
    }

    pub(crate) fn new_for_instance(
        workspace: Entity<DockWorkspace>,
        instance: SurfaceInstance,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(workspace, instance.surface(), Some(instance), cx)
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
            #[cfg(feature = "native-multiview")]
            _theme_subscription: cx.observe_global::<Theme>(|_, cx| cx.notify()),
            #[cfg(feature = "native-multiview")]
            native_appearance_subscription: None,
            #[cfg(feature = "native-multiview")]
            native_titlebar_theme: None,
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
        let Some(instance) = self.instance.and_then(|previous| {
            if self.workspace.read(cx).live_surface_instance(previous) {
                return Some(previous);
            }
            self.workspace.update(cx, |ws, cx| {
                ws.ensure_bound_core(cx);
                ws.mounted_instance(previous)
            })
        }) else {
            return div().size_full();
        };
        if self.instance != Some(instance) {
            self.instance = Some(instance);
            self.surface = instance.surface();
            self.window_subscriptions = None;
        }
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
            let focus_lost = cx.on_focus_lost(window, move |view, window, cx| {
                let scope = view.focus_handle.clone();
                if let Some(ancestor) = window.focus_lost_restore_target(cx)
                    && scope.contains(&ancestor, window)
                    && window
                        .focused(cx)
                        .is_some_and(|focus| !focus.is_rendered(window))
                {
                    // Restore the surviving dock ancestor when scrolling, closing, or moving
                    // a tab removes its focused widget.
                    let workspace = view.workspace.downgrade();
                    window.defer(cx, move |window, cx| {
                        if workspace
                            .upgrade()
                            .is_some_and(|ws| ws.read(cx).matches_window(instance, window))
                            && !window.has_active_prompt()
                            && window
                                .focused(cx)
                                .is_none_or(|focus| !focus.is_rendered(window))
                        {
                            let target = if ancestor.is_rendered(window) {
                                &ancestor
                            } else {
                                &scope
                            };
                            if target.is_rendered(window) {
                                window.focus(target, cx);
                            }
                        }
                    });
                }
            });
            self.window_subscriptions =
                Some((window_id, activation, bounds, visibility, focus_lost));
            #[cfg(feature = "native-multiview")]
            {
                self.native_appearance_subscription =
                    Some(cx.observe_window_appearance(window, |view, _, cx| {
                        view.native_titlebar_theme = None;
                        cx.notify();
                    }));
            }
            self.record_viewport_placement(window, cx);
        }

        #[cfg(feature = "native-multiview")]
        {
            let dark = cx.theme().mode.is_dark();
            if self.native_titlebar_theme != Some((window_id, dark))
                && let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window)
                && dockspace_os::set_window_dark_mode(handle, dark)
            {
                self.native_titlebar_theme = Some((window_id, dark));
            }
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
                surface: instance.surface(),
                title: &self.title,
                source: self.source,
                preview,
            },
            cx,
        )
    }
}
