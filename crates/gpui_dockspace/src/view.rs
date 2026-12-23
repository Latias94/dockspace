use dockspace::SurfaceId;
use gpui::{
    AnyView, App, Context, Entity, FocusHandle, IntoElement, ParentElement as _, Render,
    Styled as _, Subscription, Window, WindowId, div, prelude::FluentBuilder as _, px,
};

use crate::element::DockspaceElement;
use crate::multiview_bridge::{Stamp, WindowSession};
use crate::{DockHint, DockWorkspace, SurfaceInstanceId};

/// A mountable GPUI view for the primary surface or a workspace-managed pop-out.
pub struct DockSurfaceView {
    workspace: Entity<DockWorkspace>,
    stamp: Option<Stamp>,
    primary: bool,
    focus: FocusHandle,
    _observation: Subscription,
    focus_restore: Option<Subscription>,
    window_observers: Option<(WindowId, WindowSession, Vec<Subscription>)>,
}

impl DockSurfaceView {
    /// Creates the primary docking surface. Mount one view per workspace.
    pub fn new(workspace: Entity<DockWorkspace>, cx: &mut Context<Self>) -> Self {
        let ws = workspace.read(cx);
        let stamp = ws.stamp_for(ws.dockspace().primary_surface());
        Self::build(workspace, stamp, true, cx)
    }

    pub(crate) fn for_instance(
        workspace: Entity<DockWorkspace>,
        stamp: Stamp,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(workspace, Some(stamp), false, cx)
    }

    fn build(
        workspace: Entity<DockWorkspace>,
        stamp: Option<Stamp>,
        primary: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let observation = cx.observe(&workspace, |_, _, cx| cx.notify());
        Self {
            workspace,
            stamp,
            primary,
            focus: cx.focus_handle().tab_stop(false),
            _observation: observation,
            focus_restore: None,
            window_observers: None,
        }
    }

    /// Returns the shared workspace entity.
    pub const fn workspace(&self) -> &Entity<DockWorkspace> {
        &self.workspace
    }

    /// Returns the logical surface currently hosted by this view.
    pub fn surface(&self, cx: &App) -> SurfaceId {
        if !self.primary
            && let Some(stamp) = self.stamp
        {
            return stamp.surface;
        }
        self.workspace.read(cx).dockspace().primary_surface()
    }

    /// Returns the reservation carried by this view, including during its first frame.
    pub fn instance_id(&self) -> Option<SurfaceInstanceId> {
        self.stamp.map(|stamp| stamp.instance)
    }
}

impl Render for DockSurfaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = self.workspace.read(cx);
        if self.primary {
            self.stamp = ws.stamp_for(ws.dockspace().primary_surface());
        }
        let Some(stamp) = self.stamp else {
            return div().size_full();
        };
        let id = window.window_handle().window_id();
        if self
            .window_observers
            .as_ref()
            .is_none_or(|(previous, session, _)| *previous != id || !session.current(ws))
        {
            let session = ws.window_session(stamp);
            if !self
                .workspace
                .update(cx, |ws, cx| ws.register_window(stamp, window, cx))
            {
                return div().size_full();
            }
            let activation = cx.observe_window_activation(window, move |this, window, cx| {
                if !window.is_window_active() && session.matches(this.workspace.read(cx), window) {
                    this.workspace
                        .update(cx, |ws, cx| ws.lost_capture(stamp, cx));
                }
            });
            let visibility =
                cx.observe_window_visibility(window, move |this, visibility, window, cx| {
                    if !session.matches(this.workspace.read(cx), window) {
                        return;
                    }
                    if !visibility.is_visible() {
                        this.workspace
                            .update(cx, |ws, cx| ws.lost_capture(stamp, cx));
                    }
                    this.workspace
                        .update(cx, |ws, cx| ws.observe_placement(stamp, window, cx));
                });
            let bounds = cx.observe_window_bounds(window, move |this, window, cx| {
                if session.matches(this.workspace.read(cx), window) {
                    this.workspace
                        .update(cx, |ws, cx| ws.observe_placement(stamp, window, cx));
                }
            });
            self.workspace
                .update(cx, |ws, cx| ws.observe_placement(stamp, window, cx));
            let focus = cx.on_focus_out(&self.focus, window, move |this, _, _, cx| {
                this.workspace.update(cx, |ws, cx| {
                    if session.current(ws)
                        && ws
                            .menu
                            .as_ref()
                            .is_some_and(|menu| menu.session.stamp == stamp)
                    {
                        ws.clear_menu(cx);
                    }
                });
            });
            // GPUI activates a new focus-lost listener after drawing. Keep the physical
            // window's listener alive through the first frame of a replacement document.
            if self
                .window_observers
                .as_ref()
                .is_none_or(|(previous, _, _)| *previous != id)
            {
                self.focus_restore = Some(cx.on_focus_lost(window, |this, window, cx| {
                    if window
                        .focused(cx)
                        .is_some_and(|focus| !focus.is_rendered(window))
                        && let Some(target) = window.focus_lost_restore_target(cx)
                        && this.focus.contains(&target, window)
                    {
                        target.focus(window, cx);
                    }
                }));
            }
            #[cfg(feature = "native-multiview")]
            let appearance = Some(cx.observe_window_appearance(window, |this, window, cx| {
                crate::multiview_bridge::sync_dark_titlebar(
                    window,
                    this.workspace.read(cx).theme().is_dark(),
                );
            }));
            #[cfg(not(feature = "native-multiview"))]
            let appearance = None;
            self.window_observers = Some((
                id,
                session,
                [activation, visibility, bounds, focus]
                    .into_iter()
                    .chain(appearance)
                    .collect(),
            ));
        }
        div().size_full().child(DockspaceElement::new(
            self.workspace.clone(),
            stamp,
            self.focus.clone(),
        ))
    }
}

pub(crate) struct WindowRoot(pub(crate) Option<AnyView>);

impl Render for WindowRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.0.clone())
    }
}

pub(crate) struct ProvisionalDragView {
    workspace: Entity<DockWorkspace>,
    stamp: Stamp,
    _observation: Subscription,
}

impl ProvisionalDragView {
    pub(crate) fn new(
        workspace: Entity<DockWorkspace>,
        stamp: Stamp,
        cx: &mut Context<Self>,
    ) -> Self {
        let observation = cx.observe(&workspace, |_, _, cx| cx.notify());
        Self {
            workspace,
            stamp,
            _observation: observation,
        }
    }
}

impl Render for ProvisionalDragView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let should_notify = {
            let ws = self.workspace.read(cx);
            let Some(slot) = ws
                .windows
                .get(self.stamp)
                .filter(|slot| slot.handle == Some(window.window_handle()) && !slot.closing())
            else {
                return div().size_full();
            };
            let Some(ghost) = &slot.ghost else {
                return div().size_full();
            };
            if !ghost.coordinator.desired().visible
                && !ghost.coordinator.is_effectively_visible()
                && ghost.mount.borrow().omit_source().is_some()
            {
                ghost.mount.borrow_mut().release();
                true
            } else {
                false
            }
        };
        if should_notify {
            self.workspace.update(cx, |_, cx| cx.notify());
        }
        let ws = self.workspace.read(cx);
        let Some(slot) = ws
            .windows
            .get(self.stamp)
            .filter(|slot| slot.handle == Some(window.window_handle()) && !slot.closing())
        else {
            return div().size_full();
        };
        let Some(ghost) = &slot.ghost else {
            return div().size_full();
        };
        let skin = ws.skin.clone();
        let style = ws.style.clone();
        let title = slot.title.clone();
        let item = ghost.mount.borrow().omit_source();
        let direction = ghost.direction;
        let panel = item
            .filter(|&item| {
                ghost.coordinator.is_effectively_visible() && !ws.windows.panel_is_mounted(item)
            })
            .and_then(|item| ws.panel(item));
        let body = panel
            .and_then(|panel| {
                if let Some(preview) = panel.render_drag_preview(window, cx) {
                    return Some(preview);
                }
                // Only lease the live entity after a frame has removed it from the source.
                let ws = self.workspace.read(cx);
                let ghost = ws.windows.get(self.stamp)?.ghost.as_ref()?;
                let item = item?;
                if ws.windows.panel_is_mounted(item) {
                    return None;
                }
                let mut mount = ghost.mount.borrow_mut();
                if mount.live_item() != Some(item) {
                    let source = ws.core.active_drag_source()?;
                    if ws.core.single_visible_source_item(source) != Some(item) {
                        return None;
                    }
                    mount.release();
                    mount.acquire(&ws.core, source, None);
                    mount.source_unmounted(item);
                }
                mount.live_item().map(|_| panel.view().into_any_element())
            })
            .unwrap_or_else(|| skin.render_hint(DockHint::DraggingOut, &style));
        let border_width = 1.0;
        let viewport = window.viewport_size();
        let frame_bounds = dockspace::LogicalRect::new(
            0.0,
            0.0,
            (f64::from(viewport.width) - 4.0).max(0.0),
            (f64::from(viewport.height) - 4.0).max(0.0),
        )
        .ok();
        let frame_radius = frame_bounds.map_or(style.metrics.floating_radius, |bounds| {
            crate::ResolvedMetrics::radius(style.metrics.floating_radius, bounds)
        });
        let title_width = frame_bounds.map_or_else(
            || f64::from(frame_radius) * 2.0,
            |bounds| (bounds.width() - 2.0 * f64::from(border_width)).max(0.0),
        );
        let mut title_style = (*style).clone();
        title_style.metrics.floating_radius = dockspace::LogicalRect::new(
            0.0,
            0.0,
            title_width,
            f64::from(style.metrics.floating_title_height),
        )
        .map_or(0.0, |bounds| {
            crate::ResolvedMetrics::inner_radius(frame_radius, border_width, bounds)
        });
        div().size_full().p(px(2.0)).child(
            div()
                .size_full()
                .relative()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(style.metrics.floating_radius))
                .p(px(border_width))
                .bg(style.theme.floating.bg)
                .when(style.metrics.floating_title_height > 0.0, |el| {
                    el.child(
                        div()
                            .w_full()
                            .h(px(style.metrics.floating_title_height))
                            .flex_none()
                            .child(skin.render_title_bar(
                                title,
                                true,
                                direction,
                                px(0.0),
                                &title_style,
                            )),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .child(body),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(style.metrics.floating_radius))
                        .border(px(border_width))
                        .border_color(style.theme.floating.border_frontmost),
                ),
        )
    }
}
