use dockspace::{
    Axis, DockSide, DragHoverState, FloatingId, JunctionId, LogicalRect, NodeId, ResizeEdge,
    SplitterId, SurfaceId, TabKey,
};
use dockspace_host::timing::{DEFAULT_HOVER_REVEAL_DELAY, HoverRevealTimer};
use gpui::{Context, CursorStyle, Pixels, Point, Task};
use std::time::Duration;

use super::Gesture;
use crate::element::local_point;
use crate::multiview_bridge::Stamp;
use crate::workspace::DockWorkspace;

#[derive(Clone)]
pub(crate) enum ResizeControl {
    Splitter(SplitterId, Axis),
    Junction(JunctionId, CursorStyle),
    Drawer(DockSide),
    FloatingEdge(FloatingId, ResizeEdge),
    FloatingMove(FloatingId),
}

impl ResizeControl {
    pub(crate) const fn cursor(&self) -> CursorStyle {
        match self {
            Self::Splitter(_, axis) => axis_cursor(*axis),
            Self::Junction(_, cursor) => *cursor,
            Self::Drawer(side) => axis_cursor(side.axis()),
            Self::FloatingMove(_) => CursorStyle::OpenHand,
            Self::FloatingEdge(_, edge) => match edge {
                ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
                ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
                ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
                ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
            },
        }
    }

    pub(crate) fn hover_target(&self) -> Option<ResizeHover> {
        match self {
            Self::Splitter(id, _) => Some(ResizeHover::Splitter(*id)),
            Self::Junction(id, _) => Some(ResizeHover::Junction(id.clone())),
            Self::Drawer(side) => Some(ResizeHover::EdgeDock(*side)),
            Self::FloatingEdge(..) | Self::FloatingMove(_) => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum ResizeHover {
    Splitter(SplitterId),
    Junction(JunctionId),
    EdgeDock(DockSide),
}

pub(in super::super) struct ChromeHover {
    tab: Option<(Stamp, NodeId, TabKey)>,
    resize_target: Option<(Stamp, ResizeHover)>,
    resize_timer: HoverRevealTimer<(Stamp, ResizeHover)>,
    resize_deadline: Option<Duration>,
    resize_task: Option<Task<()>>,
}

impl Default for ChromeHover {
    fn default() -> Self {
        Self {
            tab: None,
            resize_target: None,
            resize_timer: HoverRevealTimer::new(DEFAULT_HOVER_REVEAL_DELAY),
            resize_deadline: None,
            resize_task: None,
        }
    }
}

impl ChromeHover {
    pub(super) fn reset(&mut self) {
        self.tab = None;
        self.resize_target = None;
        self.resize_timer.reset();
        self.resize_deadline = None;
        self.resize_task = None;
    }

    pub(super) fn has_stamp(&self, stamp: Stamp) -> bool {
        self.tab.is_some_and(|(s, _, _)| s == stamp)
            || self
                .resize_target
                .as_ref()
                .is_some_and(|(s, _)| *s == stamp)
    }
}

pub(crate) const fn axis_cursor(axis: Axis) -> CursorStyle {
    match axis {
        Axis::Horizontal => CursorStyle::ResizeLeftRight,
        Axis::Vertical => CursorStyle::ResizeUpDown,
    }
}

impl DockWorkspace {
    pub(crate) fn hover_chrome(
        &mut self,
        stamp: Stamp,
        tab: Option<(NodeId, TabKey)>,
        target: Option<ResizeHover>,
        cx: &mut Context<Self>,
    ) {
        if tab.is_none() && target.is_none() && !self.chrome_hover.has_stamp(stamp) {
            return;
        }
        let next_tab = tab.map(|(node, key)| (stamp, node, key));
        let tab_changed = self.chrome_hover.tab != next_tab;
        self.chrome_hover.tab = next_tab;

        let next_target = target.map(|hover| (stamp, hover));
        self.chrome_hover.resize_target.clone_from(&next_target);
        let now = self.now(cx);
        let update = self.chrome_hover.resize_timer.update(next_target, now);
        self.sync_chrome_hover_timer(stamp, update.next_deadline, now, cx);
        if tab_changed || update.changed {
            cx.notify();
        }
    }

    fn sync_chrome_hover_timer(
        &mut self,
        stamp: Stamp,
        deadline: Option<Duration>,
        now: Duration,
        cx: &Context<Self>,
    ) {
        if self.chrome_hover.resize_deadline == deadline
            && (deadline.is_none() || self.chrome_hover.resize_task.is_some())
        {
            return;
        }
        self.chrome_hover.resize_deadline = deadline;
        self.chrome_hover.resize_task = deadline.map(|deadline| {
            let session = self.window_session(stamp);
            let timer = cx.background_executor().timer(deadline.saturating_sub(now));
            cx.spawn(async move |weak, cx| {
                timer.await;
                let _ = weak.update(cx, |ws, cx| {
                    if session.current(ws) {
                        ws.poll_chrome_hover(stamp, deadline, cx);
                    }
                });
            })
        });
    }

    fn poll_chrome_hover(
        &mut self,
        stamp: Stamp,
        expected_deadline: Duration,
        cx: &mut Context<Self>,
    ) {
        if self.chrome_hover.resize_deadline != Some(expected_deadline) {
            return;
        }
        self.chrome_hover.resize_task = None;
        self.chrome_hover.resize_deadline = None;
        let now = self.now(cx);
        let target = self.chrome_hover.resize_target.clone();
        let update = self.chrome_hover.resize_timer.update(target, now);
        self.sync_chrome_hover_timer(stamp, update.next_deadline, now, cx);
        if update.changed {
            cx.notify();
        }
    }

    pub(crate) fn hovered_tab(&self, stamp: Stamp) -> Option<(NodeId, TabKey)> {
        self.chrome_hover
            .tab
            .filter(|(hovered_stamp, _, _)| *hovered_stamp == stamp)
            .map(|(_, node, key)| (node, key))
    }

    pub(crate) fn resize_hovered(&self, stamp: Stamp, target: &ResizeHover) -> bool {
        self.chrome_hover
            .resize_timer
            .revealed()
            .is_some_and(|(hovered_stamp, hovered)| *hovered_stamp == stamp && hovered == target)
    }

    pub(crate) fn gesture_cursor(&self, stamp: Stamp) -> Option<CursorStyle> {
        let hovering = self.hover.as_ref().filter(|hover| hover.stamp == stamp);
        if hovering.is_some_and(|hover| hover.external)
            && self
                .last_layout(stamp.surface)
                .and_then(|layout| layout.overlay.as_ref())
                .is_some_and(|overlay| !overlay.drop_allowed)
        {
            return Some(CursorStyle::OperationNotAllowed);
        }
        if (hovering.is_some()
            || matches!(self.gesture, Some(Gesture::Drag(origin)) if origin == stamp))
            && let Some(state) = self.core.active_drag_hover_state()
        {
            return Some(match state {
                DragHoverState::PolicyRejected | DragHoverState::ForeignWindow => {
                    CursorStyle::OperationNotAllowed
                }
                DragHoverState::OutsideWorkspace => CursorStyle::Arrow,
                DragHoverState::OwnChrome | DragHoverState::Target => CursorStyle::ClosedHand,
            });
        }
        match self.gesture.filter(|gesture| gesture.stamp() == stamp)? {
            Gesture::Drag(_) => Some(CursorStyle::ClosedHand),
            Gesture::Resize { cursor, .. } => Some(cursor),
        }
    }

    pub(crate) fn move_over_drawer(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        cx: &mut Context<Self>,
    ) {
        if self.last_layout(surface).is_some_and(|layout| {
            layout
                .edge_docks
                .iter()
                .any(|dock| dock.side == side && dock.can_toggle())
        }) {
            let _ = self.edit(cx, |core| core.toggle_edge_dock(surface, side));
        }
    }

    pub(crate) fn menu_anchor(&self, stamp: Stamp, at: Point<Pixels>) -> Option<LogicalRect> {
        let frame = self.frame(stamp)?;
        let at = local_point(at, frame.bounds.origin)?;
        LogicalRect::new(at.x(), at.y(), 1.0, 1.0).ok()
    }
}
