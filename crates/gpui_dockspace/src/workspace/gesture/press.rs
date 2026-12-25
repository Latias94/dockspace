use dockspace::{DockError, DragSource, LogicalPoint, LogicalRect, NodeId, SurfaceId, TabKey};
use dockspace_host::press::{
    Button, MiddleClickTrigger, PointerSample, PressContext, PressOutcome, PressPolicy,
    PressTracker, SlopMetric,
};
use gpui::{App, Context, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, Window};

use super::window_point;
use crate::element::local_point;
use crate::multiview_bridge::Stamp;
use crate::workspace::{DockWorkspace, PanelIdentity};

const SLOP: SlopMetric = SlopMetric::Chebyshev(5.0);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabPressPart {
    Body(TabKey),
    Close(TabKey),
    PopupClose(TabKey),
    Header(Option<TabKey>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct TabTarget {
    pub(crate) stamp: Stamp,
    pub(crate) node: NodeId,
    pub(crate) part: TabPressPart,
    panel: Option<PanelIdentity>,
}

impl TabTarget {
    pub(crate) fn new(ws: &DockWorkspace, stamp: Stamp, node: NodeId, part: TabPressPart) -> Self {
        let key = match part {
            TabPressPart::Body(key) | TabPressPart::Close(key) | TabPressPart::PopupClose(key) => {
                Some(key)
            }
            TabPressPart::Header(key) => key,
        };
        let item = key.and_then(TabKey::item);
        Self {
            stamp,
            node,
            part,
            panel: item.and_then(|item| ws.panel_identity(item)),
        }
    }

    pub(crate) fn covers(self, ws: &DockWorkspace, item: dockspace::ItemId) -> bool {
        match self.part {
            TabPressPart::Body(key) | TabPressPart::Close(key) | TabPressPart::PopupClose(key) => {
                key.item() == Some(item)
                    || key
                        .layout_node()
                        .is_some_and(|node| ws.contains_item(node, item))
            }
            TabPressPart::Header(_) => ws.contains_item(self.node, item),
        }
    }

    pub(crate) fn accepts_second_click(self, previous: Self) -> bool {
        self.stamp == previous.stamp
            && self.node == previous.node
            && self.panel == previous.panel
            && (self.part == previous.part
                // Revealing the selected tab can move its close slot under the pointer.
                || matches!(
                    (previous.part, self.part),
                    (TabPressPart::Body(first), TabPressPart::Close(second)) if first == second
                ))
    }

    pub(crate) fn is_live(self, ws: &DockWorkspace, window: &Window) -> bool {
        let Some(frame) = ws.mounted_frame(self.stamp, window) else {
            return false;
        };
        let Some(bar) = frame.tabs.iter().find(|bar| bar.node == self.node) else {
            return false;
        };
        if self != Self::new(ws, self.stamp, self.node, self.part) {
            return false;
        }
        match self.part {
            TabPressPart::Body(key) | TabPressPart::Close(key) => {
                bar.is_tab_visible(&frame.chrome, key) && ws.visible_tab(self.node, key)
            }
            TabPressPart::PopupClose(key) => {
                ws.menu.as_ref().is_some_and(|menu| {
                    menu.is_focused(window) && menu.tab_list(self.stamp) == Some(self.node)
                }) && ws.visible_tab(self.node, key)
            }
            TabPressPart::Header(key) => {
                ws.core.has_tabs(self.node) && ws.core.selected_tab(self.node) == key
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Press {
    pub(crate) stamp: Stamp,
    pub(crate) tab: Option<TabTarget>,
    pub(super) drag: Option<(DragSource, LogicalRect)>,
    start: LogicalPoint,
    double: bool,
}

pub(in super::super) fn tracker() -> PressTracker<Press> {
    PressTracker::new(PressPolicy {
        slop: SLOP,
        middle: MiddleClickTrigger::OnPress,
        ..PressPolicy::default()
    })
}

impl DockWorkspace {
    /// Arms an application-rendered drag handle for a bare pane, tab group, or root.
    ///
    /// Call on left pointer-down inside the surface. Movement beyond the threshold starts the drag.
    pub fn arm_drag(
        &mut self,
        surface: SurfaceId,
        source: DragSource,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        let stamp = self
            .window_stamp(window)
            .filter(|stamp| stamp.surface == surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        let rect = self.drag_rect(stamp, source, position)?;
        self.clear_interaction(cx);
        self.capture(stamp, None, Some((source, rect)), position, false, cx);
        self.flush_effects(cx);
        Ok(())
    }

    fn drag_rect(
        &self,
        stamp: Stamp,
        source: DragSource,
        position: Point<Pixels>,
    ) -> Result<LogicalRect, DockError> {
        let surface = stamp.surface;
        let frame = self
            .frame(stamp)
            .ok_or(DockError::UnknownSurface(surface))?;
        let layout = self
            .last_layout(surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        let local = local_point(position, frame.bounds.origin).unwrap_or(LogicalPoint::ZERO);
        let rect = layout
            .drag_source_bounds(source)
            .or_else(|| LogicalRect::new(local.x() - 70.0, local.y() - 14.0, 420.0, 280.0).ok())
            .unwrap_or(layout.bounds);
        self.core.can_drag(source)?;
        if self.core.drag_source_surface(source)? != surface {
            return Err(DockError::InvalidMove(
                "drag source belongs to another surface",
            ));
        }
        Ok(rect)
    }

    pub(super) fn visible_tab(&self, node: NodeId, key: TabKey) -> bool {
        use std::ops::ControlFlow;
        self.core
            .visit_matching_tabs(
                node,
                dockspace::TabSelection::All,
                self.direction,
                |candidate| {
                    if key == candidate {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                },
            )
            .is_break()
    }

    pub(crate) fn pressed(&self, stamp: Stamp) -> bool {
        self.press.captured().is_some_and(|p| p.stamp == stamp)
    }

    pub(super) fn press_context(&self, stamp: Stamp) -> PressContext {
        PressContext {
            stamp: self.window_session(stamp).identity(),
            popup: self
                .menu
                .as_ref()
                .and_then(|menu| menu.tab_list(stamp))
                .map(NodeId::get),
        }
    }

    fn capture(
        &mut self,
        stamp: Stamp,
        tab: Option<TabTarget>,
        drag: Option<(DragSource, LogicalRect)>,
        position: Point<Pixels>,
        double: bool,
        cx: &App,
    ) {
        let point = window_point(position);
        let sample = PointerSample {
            point,
            now: self.now(cx),
        };
        let ctx = self.press_context(stamp);
        let press = Press {
            stamp,
            tab,
            drag,
            start: point,
            double,
        };
        self.press
            .press(ctx, press, Button::Primary, sample, Some(1), drag.is_some());
    }

    pub(crate) fn press_tab(
        &mut self,
        target: TabTarget,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        let source = match target.part {
            TabPressPart::Body(key) => Some(DragSource::Tab {
                tabs: target.node,
                key,
            }),
            TabPressPart::Header(_) => Some(DragSource::Tabs(target.node)),
            TabPressPart::Close(_) => None,
            TabPressPart::PopupClose(_) => {
                self.capture(target.stamp, Some(target), None, event.position, false, cx);
                cx.notify();
                return;
            }
        };
        let drag =
            source.and_then(|s| Some((s, self.drag_rect(target.stamp, s, event.position).ok()?)));
        // A reveal can move the close slot under the second body click. Match the
        // original presented target before arming the second press for drag or zoom.
        let point = window_point(event.position);
        let previous = self.press.last_click().copied().filter(|p| {
            p.tab.is_some_and(|old| target.accepts_second_click(old))
                && !SLOP.crossed(p.start, point)
        });
        let double = event.click_count == 2
            && target.part != TabPressPart::Header(None)
            && previous.is_some_and(|old| {
                matches!(
                    self.press.press(
                        self.press_context(target.stamp),
                        old,
                        Button::Primary,
                        PointerSample {
                            point,
                            now: self.now(cx)
                        },
                        Some(2),
                        false,
                    ),
                    PressOutcome::DoubleClick(_)
                )
            });
        self.clear_interaction(cx);
        self.capture(target.stamp, Some(target), drag, event.position, double, cx);
        self.flush_effects(cx);
    }

    pub(crate) fn middle_tab(&mut self, target: TabTarget, at: Point<Pixels>, cx: &App) -> bool {
        let point = window_point(at);
        let press = Press {
            stamp: target.stamp,
            tab: Some(target),
            drag: None,
            start: point,
            double: false,
        };
        matches!(
            self.press.press(
                self.press_context(target.stamp),
                press,
                Button::Middle,
                PointerSample {
                    point,
                    now: self.now(cx)
                },
                Some(1),
                false
            ),
            PressOutcome::Middle(_)
        )
    }

    pub(crate) fn release_tab(
        &mut self,
        stamp: Stamp,
        event: &MouseUpEvent,
        popup_hit: Option<TabTarget>,
        window: &Window,
        cx: &App,
    ) -> Option<(TabTarget, bool)> {
        let press = *self.press.captured().filter(|p| p.stamp == stamp)?;
        if event.button != MouseButton::Left {
            self.press.cancel();
            return None;
        }
        // The painted target may have moved under animation. Recheck its identity,
        // never redirect the release to the tab now under the pointer.
        let hit = press.tab.filter(|t| {
            (!matches!(t.part, TabPressPart::PopupClose(_)) || popup_hit == Some(*t))
                && t.is_live(self, window)
        });
        let sample = PointerSample {
            point: window_point(event.position),
            now: self.now(cx),
        };
        let PressOutcome::Click(p) = self.press.release(
            self.press_context(stamp),
            hit.map(|_| &press),
            Button::Primary,
            sample,
        ) else {
            return None;
        };
        if p.double
            || matches!(
                hit?.part,
                TabPressPart::Close(_) | TabPressPart::PopupClose(_)
            )
        {
            self.press.cancel();
        }
        Some((hit?, p.double))
    }
}
