//! Preserve presented tab identity through animation, native capture and drag promotion.

use std::time::Duration;

use dockspace::{DragSource, LogicalPoint, NodeId, SurfaceId, TabKey, ZoomTarget};
use dockspace_host::press::{
    Button, MiddleClickTrigger, PointerSample, PressContext, PressOutcome, PressPolicy,
    PressTracker, SlopMetric,
};
use gpui::{ClickEvent, Context, MouseButton, MouseDownEvent, Pixels, Point, SharedString, Window};

use super::{DockWorkspace, SurfaceInstance, has_focus_area};
use crate::multiview_bridge::{invalidate_monitor_cache, point_to_logical};

const SLOP: SlopMetric = SlopMetric::Euclidean(5.0);

pub(super) fn tracker() -> PressTracker<PressTarget> {
    PressTracker::new(PressPolicy {
        slop: SLOP,
        middle: MiddleClickTrigger::OnPress,
        ..PressPolicy::default()
    })
}

fn context(instance: SurfaceInstance) -> PressContext {
    PressContext {
        stamp: instance.stamp,
        popup: None,
    }
}

fn sample(pos: Point<Pixels>) -> PointerSample {
    // GPUI supplies its platform click count, so no synthetic click timer is needed.
    PointerSample {
        point: point_to_logical(pos, Point::default()),
        now: Duration::ZERO,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabPressPart {
    Body,
    Close,
    Group,
}

#[derive(Clone, Copy)]
pub(super) struct PressTarget {
    pub(super) instance: SurfaceInstance,
    pub(super) source: DragSource,
    tab: Option<(NodeId, TabKey, TabPressPart)>,
    panel: Option<super::PanelBinding>,
    down: LogicalPoint,
    double: bool,
}

// The location and native click count describe the gesture, not the tab identity.
impl PartialEq for PressTarget {
    fn eq(&self, other: &Self) -> bool {
        self.instance == other.instance
            && self.source == other.source
            && self.tab == other.tab
            && self.panel == other.panel
    }
}

impl DockWorkspace {
    pub(crate) fn begin_tab_mouse_down(&mut self, event: &MouseDownEvent) {
        if event.button != MouseButton::Left || event.click_count != 2 {
            self.presses.cancel();
        }
    }

    pub(crate) fn clear_last_tab_click(&mut self) {
        self.presses.cancel();
    }

    pub(crate) fn has_last_tab_click(&self) -> bool {
        self.presses.last_click().is_some()
    }

    pub(crate) fn owns_tab_press(&self, instance: SurfaceInstance) -> bool {
        self.presses
            .captured()
            .is_some_and(|p| p.instance == instance && p.tab.is_some())
    }

    pub(super) fn arm_drag(
        &mut self,
        surface: SurfaceId,
        source: DragSource,
        start: Point<Pixels>,
        title: SharedString,
        window: &mut Window,
    ) {
        let Some(instance) = self.current_surface_instance(surface) else {
            return;
        };
        if self.has_active_gesture()
            || !self.matches_window(instance, window)
            || self.dockspace.can_drag(source).is_err()
        {
            return;
        }
        let target = PressTarget {
            instance,
            source,
            tab: None,
            panel: None,
            down: sample(start).point,
            double: false,
        };
        self.capture_press(target, start, Some(title), window);
    }

    fn capture_press(
        &mut self,
        mut target: PressTarget,
        pos: Point<Pixels>,
        title: Option<SharedString>,
        window: &mut Window,
    ) {
        let instance = target.instance;
        let draggable = title.is_some() && self.dockspace.can_drag(target.source).is_ok();
        let sample = sample(pos);
        let count = if self
            .presses
            .last_click()
            .is_some_and(|last| !SLOP.crossed(last.down, sample.point))
        {
            2
        } else {
            1
        };
        // GPUI clears the last click on non-double mouse downs in capture phase.
        // The tracker recognizes the second down. Kit commits zoom on release,
        // so capture that second press too, retaining its original coordinates.
        if let PressOutcome::DoubleClick(_) = self.presses.press(
            context(instance),
            target,
            Button::Primary,
            sample,
            Some(count),
            draggable,
        ) {
            target.double = true;
            self.presses.press(
                context(instance),
                target,
                Button::Primary,
                sample,
                Some(1),
                draggable,
            );
        }
        if draggable {
            invalidate_monitor_cache();
            self.active_drag_title = title.unwrap_or_default();
            self.last_pointer_state = Some((instance, pos));
        }
        self.active_gesture_surface = Some(instance);
        self.claim_gesture_pointer(instance, window);
    }

    pub(crate) fn middle_tab(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        key: TabKey,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(instance) = self.current_surface_instance(surface) else {
            return;
        };
        let target = PressTarget {
            instance,
            source: DragSource::Tab { tabs: node, key },
            tab: Some((node, key, TabPressPart::Body)),
            panel: key.item().map(|item| self.panel_binding(item)),
            down: sample(event.position).point,
            double: false,
        };
        if matches!(
            self.presses.press(
                context(instance),
                target,
                Button::Middle,
                sample(event.position),
                None,
                false
            ),
            PressOutcome::Middle(_)
        ) && self.dockspace.can_close_tab(node, key)
        {
            let _ = self.request_interactive_close(key.close_scope(), window, cx);
        }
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
        // Native capture visits the body before its nested close control. Keep the
        // body double-click when a moving close control appears under the pointer.
        if let Some(held) = self.presses.captured().copied() {
            if held.instance == instance
                && held.tab == Some((node, key, TabPressPart::Body))
                && part == TabPressPart::Close
            {
                self.capture_press(
                    PressTarget {
                        tab: Some((node, key, part)),
                        ..held
                    },
                    event.position,
                    None,
                    window,
                );
            }
            return;
        }
        if self.has_active_gesture() {
            return;
        }
        let down = sample(event.position).point;
        let source = if part == TabPressPart::Group {
            DragSource::Tabs(node)
        } else {
            DragSource::Tab { tabs: node, key }
        };
        self.capture_press(
            PressTarget {
                instance,
                source,
                tab: Some((node, key, part)),
                panel: key.item().map(|item| self.panel_binding(item)),
                down,
                double: false,
            },
            event.position,
            drag_title,
            window,
        );
    }

    pub(super) fn cancel_panel_interactions(&mut self, item: dockspace::ItemId) {
        let matches = |target: &PressTarget| target.panel.is_some_and(|panel| panel.item == item);
        if self.presses.captured().is_some_and(matches) {
            self.presses.cancel();
            self.clear_gesture_state();
        } else if self.presses.captured().is_none()
            && self.presses.last_click().is_some_and(matches)
        {
            self.presses.cancel();
        }
        self.tab_context_menu
            .take_if(|menu| menu.key.item() == Some(item));
        self.hovered_tab
            .take_if(|(_, _, key)| key.item() == Some(item));
    }

    pub(super) fn validate_tab_targets(
        &mut self,
        instance: SurfaceInstance,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = self
            .presses
            .captured()
            .or_else(|| self.presses.last_click())
            && p.instance == instance
            && let Some((node, key, part)) = p.tab
            && (p.panel != key.item().map(|item| self.panel_binding(item))
                || !self.tab_target_is_live(instance.surface(), node, key, part))
        {
            self.presses.cancel();
            if self.active_gesture_surface == Some(instance) && !self.has_active_gesture() {
                self.clear_gesture_state();
                self.sync_gesture_capture(cx);
            }
        }
    }

    pub(super) fn drag_press(
        &mut self,
        instance: SurfaceInstance,
        pos: Point<Pixels>,
    ) -> Option<(DragSource, LogicalPoint)> {
        if self
            .presses
            .captured()
            .is_none_or(|p| p.instance != instance)
        {
            return None;
        }
        match self.presses.motion(context(instance), sample(pos).point) {
            PressOutcome::Drag(target, start) => Some((target.source, start)),
            _ => None,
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
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.presses.captured().copied() else {
            return;
        };
        let instance = target.instance;
        let surface = instance.surface();
        // Release against the presented press identity. Animation can move the tab.
        let PressOutcome::Click(press) = self.presses.release(
            context(instance),
            Some(&target),
            Button::Primary,
            sample(position),
        ) else {
            return;
        };
        let Some((node, key, part)) = press.tab else {
            self.presses.cancel();
            return;
        };
        if !self.matches_window(instance, window)
            || press.panel != key.item().map(|item| self.panel_binding(item))
            || !self.tab_target_is_live(surface, node, key, part)
        {
            self.presses.cancel();
            return;
        }
        if part == TabPressPart::Close && !press.double {
            self.presses.cancel();
            let _ = self.request_interactive_close(key.close_scope(), window, cx);
            return;
        }
        if part != TabPressPart::Group && self.select_tab(node, key, window, cx).is_err() {
            self.presses.cancel();
            return;
        }
        if press.double {
            self.presses.cancel();
            self.zoom_from_tab_click(surface, node, key, window, cx);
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
        self.presses.cancel();
        if part == TabPressPart::Close {
            let _ = self.request_interactive_close(key.close_scope(), window, cx);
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
