use dockspace::SurfaceId;
use gpui::{
    AnyView, App, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    WindowId, div, px,
};

use crate::element::DockspaceElement;
use crate::multiview_bridge::Stamp;
use crate::{DockHint, DockWorkspace, SurfaceInstanceId};

/// A mountable GPUI view for the primary surface or a workspace-managed pop-out.
pub struct DockSurfaceView {
    workspace: Entity<DockWorkspace>,
    stamp: Option<Stamp>,
    focus: FocusHandle,
    _observation: Subscription,
    window_observers: Option<(WindowId, [Subscription; 3])>,
}

impl DockSurfaceView {
    /// Creates the primary docking surface. Mount one view per workspace.
    pub fn new(workspace: Entity<DockWorkspace>, cx: &mut Context<Self>) -> Self {
        let ws = workspace.read(cx);
        let stamp = ws.stamp_for(ws.dockspace().primary_surface());
        Self::build(workspace, stamp, cx)
    }

    pub(crate) fn for_instance(
        workspace: Entity<DockWorkspace>,
        stamp: Stamp,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(workspace, Some(stamp), cx)
    }

    fn build(
        workspace: Entity<DockWorkspace>,
        stamp: Option<Stamp>,
        cx: &mut Context<Self>,
    ) -> Self {
        let observation = cx.observe(&workspace, |_, _, cx| cx.notify());
        Self {
            workspace,
            stamp,
            focus: cx.focus_handle().tab_stop(false),
            _observation: observation,
            window_observers: None,
        }
    }

    /// Returns the shared workspace entity.
    pub const fn workspace(&self) -> &Entity<DockWorkspace> {
        &self.workspace
    }

    /// Returns the logical surface this view was created to host.
    pub fn surface(&self, cx: &App) -> SurfaceId {
        self.stamp.map_or_else(
            || self.workspace.read(cx).dockspace().primary_surface(),
            |stamp| stamp.surface,
        )
    }

    /// Returns the reservation carried by this view, including during its first frame.
    pub fn instance_id(&self) -> Option<SurfaceInstanceId> {
        self.stamp.map(|stamp| stamp.instance)
    }
}

impl Render for DockSurfaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(stamp) = self.stamp else {
            return div().size_full();
        };
        let id = window.window_handle().window_id();
        if self
            .window_observers
            .as_ref()
            .is_none_or(|(previous, _)| *previous != id)
        {
            if !self
                .workspace
                .update(cx, |ws, cx| ws.register_window(stamp, window, cx))
            {
                return div().size_full();
            }
            let activation = cx.observe_window_activation(window, move |this, window, cx| {
                if !window.is_window_active() {
                    this.workspace
                        .update(cx, |ws, cx| ws.lost_capture(stamp, cx));
                }
            });
            let visibility =
                cx.observe_window_visibility(window, move |this, visibility, window, cx| {
                    if !visibility.is_visible() {
                        this.workspace
                            .update(cx, |ws, cx| ws.lost_capture(stamp, cx));
                    }
                    this.workspace
                        .update(cx, |ws, cx| ws.observe_placement(stamp, window, cx));
                });
            let bounds = cx.observe_window_bounds(window, move |this, window, cx| {
                this.workspace
                    .update(cx, |ws, cx| ws.observe_placement(stamp, window, cx));
            });
            self.window_observers = Some((id, [activation, visibility, bounds]));
        }
        let surface = DockspaceElement::new(self.workspace.clone(), stamp, self.focus.clone());
        let ws = self.workspace.read(cx);
        if !ws.is_pop_out(stamp.surface) {
            return div().size_full().child(surface);
        }
        let theme = ws.theme;
        let label = ws.labels.dock_back_to_main.clone();
        let workspace = self.workspace.clone();
        let dock_back = div()
            .id("dock-back-to-main")
            .px_2()
            .py_1()
            .rounded_sm()
            .cursor_pointer()
            .hover(move |style| style.bg(theme.hover))
            .child(label)
            .on_click(move |_, window, cx| {
                workspace.update(cx, |ws, cx| {
                    if ws.window_stamp(window) == Some(stamp) {
                        let _ = ws.dock_surface_back_to_primary(stamp.surface, cx);
                    }
                });
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .h(px(34.0))
                    .items_center()
                    .px_2()
                    .bg(theme.chrome)
                    .border_b_1()
                    .border_color(theme.border)
                    .text_color(theme.text)
                    .text_size(px(12.0))
                    .child(dock_back),
            )
            .child(div().flex_1().min_h_0().w_full().child(surface))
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
        let ws = self.workspace.read(cx);
        let Some(slot) = ws
            .windows
            .get(self.stamp)
            .filter(|slot| slot.handle == Some(window.window_handle()) && !slot.closing)
        else {
            return div().size_full();
        };
        let Some(ghost) = &slot.ghost else {
            return div().size_full();
        };
        let skin = ws.skin.clone();
        let theme = ws.theme;
        let labels = ws.labels.clone();
        let title = slot.title.clone();
        let item = ghost.item;
        let panel = item
            .filter(|&item| ghost.visible && !ws.windows.panel_is_mounted(item))
            .and_then(|item| ws.panel(item));
        let body = if let Some(panel) = panel {
            panel
                .render_drag_preview(window, cx)
                .unwrap_or_else(|| panel.view().into_any_element())
        } else {
            skin.render_hint(DockHint::DraggingOut, &labels, theme)
        };
        div().size_full().p(px(2.0)).child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded_md()
                .border_1()
                .border_color(theme.accent)
                .bg(theme.surface)
                .child(
                    div()
                        .w_full()
                        .h(skin.floating_title_height())
                        .flex_none()
                        .child(skin.render_title_bar(title, theme)),
                )
                .child(
                    div()
                        .w_full()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .child(body),
                ),
        )
    }
}
