use dockspace::{LayoutDirection, NodeId, SurfaceId, TabKey};
use gpui::{
    Anchor, AnyElement, Context, DismissEvent, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement as _, ParentElement as _, Pixels, Point, Styled as _,
    Subscription, Window, anchored, deferred, div, px,
};
use gpui_kit::{base::POPUP_PRIORITY, component::menu::PopupMenu};

use super::{DockWorkspace, SurfaceInstance, TabPressPart};

pub(super) struct TabContextMenu {
    instance: SurfaceInstance,
    node: NodeId,
    pub(super) key: TabKey,
    position: Point<Pixels>,
    view: Entity<PopupMenu>,
    previous_focus: Option<FocusHandle>,
    _dismiss: Subscription,
}

impl DockWorkspace {
    pub(crate) fn open_tab_context_menu(
        &mut self,
        surface: SurfaceId,
        (node, key): (NodeId, TabKey),
        position: Point<Pixels>,
        menu: Entity<PopupMenu>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(instance) = self.current_surface_instance(surface) else {
            return;
        };
        if !self.matches_window(instance, window)
            || !self.tab_target_is_live(surface, node, key, TabPressPart::Body)
            || menu.read(cx).is_empty()
        {
            return;
        }
        if let Some(open) = &self.tab_context_menu {
            self.dismiss_tab_context_menu(open.instance, window, cx);
        }
        let previous_focus = window.focused(cx);
        let workspace = cx.weak_entity();
        let dismiss =
            window.subscribe(&menu, cx, move |dismissed, _: &DismissEvent, window, cx| {
                let _ = workspace.update(cx, |ws, cx| {
                    if ws
                        .tab_context_menu
                        .as_ref()
                        .is_some_and(|open| open.view == dismissed)
                    {
                        ws.dismiss_tab_context_menu(instance, window, cx);
                    }
                });
            });
        menu.focus_handle(cx).focus(window, cx);
        self.tab_context_menu = Some(TabContextMenu {
            instance,
            node,
            key,
            position,
            view: menu,
            previous_focus,
            _dismiss: dismiss,
        });
        cx.notify();
    }

    pub(super) fn forget_tab_context_menu(&mut self, instance: SurfaceInstance) {
        self.tab_context_menu
            .take_if(|menu| menu.instance == instance);
    }

    pub(super) fn dismiss_tab_context_menu(
        &mut self,
        instance: SurfaceInstance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self
            .tab_context_menu
            .take_if(|menu| menu.instance == instance)
        else {
            return;
        };
        let focus = menu.view.focus_handle(cx);
        if self.matches_window(instance, window)
            && (focus.is_focused(window) || focus.contains_focused(window, cx))
        {
            let fallback = self
                .window_record(menu.instance.surface())
                .and_then(|record| record.focus_scope.clone());
            if let Some(handle) = menu
                .previous_focus
                .into_iter()
                .chain(fallback)
                .find(|handle| handle.is_rendered(window))
            {
                handle.focus(window, cx);
            } else {
                window.blur(cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn render_tab_context_menu(
        &self,
        instance: SurfaceInstance,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self
            .tab_context_menu
            .as_ref()
            .filter(|menu| menu.instance == instance)?;
        let focus = menu.view.focus_handle(cx);
        if !(focus.is_focused(window) || focus.contains_focused(window, cx))
            || !self.tab_target_is_live(instance.surface(), menu.node, menu.key, TabPressPart::Body)
        {
            let weak = cx.weak_entity();
            let view = menu.view.downgrade();
            window.defer(cx, move |window, cx| {
                let _ = weak.update(cx, |ws, cx| {
                    if ws
                        .tab_context_menu
                        .as_ref()
                        .is_some_and(|menu| menu.view.downgrade() == view)
                    {
                        ws.dismiss_tab_context_menu(instance, window, cx);
                    }
                });
            });
            return None;
        }
        let anchor = if self.direction == LayoutDirection::Rtl {
            Anchor::TopRight
        } else {
            Anchor::TopLeft
        };
        let popup = deferred(
            anchored()
                .position(menu.position)
                .anchor(anchor)
                .snap_to_window_with_margin(px(8.0))
                .child(menu.view.clone()),
        )
        .with_priority(POPUP_PRIORITY);
        #[cfg(feature = "gpui-fast")]
        let popup = popup.beyond_window();
        let viewport = window.viewport_size();
        let scroll_blocker = deferred(
            anchored().position(Point::default()).child(
                div()
                    .w(viewport.width)
                    .h(viewport.height)
                    .on_scroll(|_, _, cx| cx.stop_propagation()),
            ),
        )
        .with_priority(POPUP_PRIORITY);
        Some(
            div()
                .size_full()
                .child(scroll_blocker)
                .child(popup)
                .into_any_element(),
        )
    }
}
