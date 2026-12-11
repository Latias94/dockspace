use dockspace::{DragSource, NodeId, SurfaceId, TabKey, ZoomTarget};
use gpui::{ClickEvent, Context, MouseButton, MouseDownEvent, Pixels, Point, SharedString, Window};

use super::{DockWorkspace, SurfaceInstance, has_focus_area};

/// Minimum pointer travel in logical pixels before a tab or pane press becomes a docking drag.
const DRAG_THRESHOLD_PX: f32 = 5.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabPressPart {
    Body,
    Close,
    Group,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct TabTarget {
    pub(super) instance: SurfaceInstance,
    node: NodeId,
    key: TabKey,
}

#[derive(Clone, Copy)]
pub(super) struct TabPress {
    pub(super) target: TabTarget,
    pub(super) start: Point<Pixels>,
    pub(super) cancelled: bool,
    part: TabPressPart,
    double_click: bool,
}

pub(super) fn tab_pointer_travel(start: Point<Pixels>, position: Point<Pixels>) -> bool {
    let delta = position - start;
    f32::from(delta.x).hypot(f32::from(delta.y)) >= DRAG_THRESHOLD_PX
}

impl DockWorkspace {
    pub(crate) fn begin_tab_mouse_down(&mut self, event: &MouseDownEvent) {
        if event.button != MouseButton::Left || event.click_count != 2 {
            self.last_tab_click = None;
        }
    }

    pub(crate) fn clear_last_tab_click(&mut self) {
        self.last_tab_click = None;
    }

    pub(crate) const fn has_last_tab_click(&self) -> bool {
        self.last_tab_click.is_some()
    }

    pub(crate) fn owns_tab_press(&self, instance: SurfaceInstance) -> bool {
        self.tab_press
            .is_some_and(|press| press.target.instance == instance)
    }

    pub(crate) fn press_tab(
        &mut self,
        surface: SurfaceId,
        (node, key): (NodeId, TabKey),
        part: TabPressPart,
        event: &MouseDownEvent,
        drag_title: Option<SharedString>,
        window: &mut Window,
    ) {
        let Some(instance) = self.current_surface_instance(surface) else {
            return;
        };
        if event.button != MouseButton::Left || !self.matches_window(instance, window) {
            return;
        }
        let target = TabTarget {
            instance,
            node,
            key,
        };
        // The tab's capture listener runs before its close button. Refine the registered part
        // if the button also received this press, and release the tab's armed drag.
        if let Some(press) = &mut self.tab_press {
            if press.target == target && part == TabPressPart::Close {
                press.part = part;
                self.pending_drag = None;
            }
            return;
        }
        if self.has_active_gesture() {
            return;
        }
        let previous = self.last_tab_click.take();
        if let Some(title) = drag_title {
            let source = if part == TabPressPart::Group {
                DragSource::Tabs(node)
            } else {
                DragSource::Tab { tabs: node, key }
            };
            self.arm_drag(surface, source, event.position, title, window);
        }
        self.tab_press = Some(TabPress {
            target,
            start: event.position,
            cancelled: false,
            part,
            // Selecting a clipped tab can scroll its close slot beneath a stationary pointer.
            double_click: event.click_count == 2
                && previous.is_some_and(|click| {
                    click.target == target
                        && (click.part == part
                            || (click.part == TabPressPart::Body && part == TabPressPart::Close))
                        && !tab_pointer_travel(click.start, event.position)
                }),
        });
        self.active_gesture_surface = Some(instance);
        self.claim_gesture_pointer(instance, window);
    }

    pub(super) fn validate_tab_targets(&mut self, instance: SurfaceInstance) {
        if let Some(press) = self.tab_press
            && press.target.instance == instance
            && !press.cancelled
            && !self.tab_target_is_live(
                instance.surface,
                press.target.node,
                press.target.key,
                press.part,
            )
        {
            self.tab_press = Some(TabPress {
                cancelled: true,
                ..press
            });
            self.pending_drag = None;
        }
        if let Some(click) = self.last_tab_click
            && click.target.instance == instance
            && !self.tab_target_is_live(
                instance.surface,
                click.target.node,
                click.target.key,
                click.part,
            )
        {
            self.last_tab_click = None;
        }
    }

    pub(super) fn tab_target_is_live(
        &self,
        surface: SurfaceId,
        node: NodeId,
        key: TabKey,
        part: TabPressPart,
    ) -> bool {
        self.dockspace.tabs_members(node).is_some_and(|members| {
            members.iter().any(|member| {
                member.visible
                    && member.key == key
                    && (part != TabPressPart::Group || member.selected)
            })
        }) && self.measured_tab_bar(surface, node).is_some_and(|bar| {
            part == TabPressPart::Group
                || bar
                    .tabs
                    .iter()
                    .any(|tab| tab.key == key && has_focus_area(tab.visible_bounds))
        })
    }

    pub(super) fn finish_tab_press(
        &mut self,
        press: TabPress,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let TabTarget {
            instance,
            node,
            key,
        } = press.target;
        let surface = instance.surface;
        if press.cancelled
            || tab_pointer_travel(press.start, position)
            || !self.matches_window(instance, window)
            || !self.tab_target_is_live(surface, node, key, press.part)
        {
            return;
        }
        if press.part == TabPressPart::Close && !press.double_click {
            self.request_close_tab_key(key, window, cx);
            return;
        }
        if press.part != TabPressPart::Group && self.select_tab(node, key, window, cx).is_err() {
            return;
        }
        if press.double_click {
            self.zoom_from_tab_click(surface, node, key, window, cx);
        } else {
            self.last_tab_click = Some(press);
        }
    }

    pub(crate) fn activate_tab_control(
        &mut self,
        surface: SurfaceId,
        (node, key): (NodeId, TabKey),
        part: TabPressPart,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Mouse activation is completed by the surface's release listener. Native controls
        // still deliver keyboard, accessibility, and touch activation through on_click.
        if matches!(event, ClickEvent::Mouse(_)) {
            return;
        }
        self.last_tab_click = None;
        if part == TabPressPart::Close {
            self.request_close_tab_key(key, window, cx);
        } else if self.select_tab(node, key, window, cx).is_ok()
            && matches!(event, ClickEvent::Touch(_) if event.click_count() == 2)
        {
            self.zoom_from_tab_click(surface, node, key, window, cx);
        }
    }

    fn zoom_from_tab_click(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        key: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dockspace.can_unzoom(surface) || self.can_zoom_tab_key(surface, node, key, cx) {
            let _ = self.toggle_zoom(surface, ZoomTarget::Node(node), window, cx);
        }
    }
}
