use dockspace::{
    Axis, DesktopDragInput, DockError, DockSide, DragHoverState, DragModifiers, DragSource,
    DragStatus, DragUpdate, ExternalDragPreview, ExternalDropTarget, FloatingId, JunctionId,
    LogicalPoint, LogicalRect, NodeId, ResizeEdge, SolvedOverlay, SplitterAdjustment, SplitterId,
    SurfaceId, TabDropSlot, TabKey,
};
use gpui::{
    App, Context, CursorStyle, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, Task, Window,
};
use std::time::Duration;

use super::{DockWorkspace, Metrics, offset_in};
use crate::element::{DropHit, FrameGeometry, local_point};
use crate::multiview_bridge::{Stamp, WindowSession, sample_desktop};

use dockspace_host::{
    drag::{DragPillDescriptor, resolve_drag_pill},
    drop_guard::{DropFrame, PendingDropGuard},
    gesture::GesturePhase,
    press::{
        Button, MiddleClickTrigger, PointerSample, PressContext, PressOutcome, PressPolicy,
        PressTracker, SlopMetric,
    },
    timing::{DEFAULT_HOVER_REVEAL_DELAY, FrameDemand, HoverRevealTimer},
};

type Viewport = (gpui::WindowId, gpui::Size<Pixels>);
struct AcceptedDrop {
    session: WindowSession,
    position: Point<Pixels>,
    guard: PendingDropGuard<Viewport>,
}

impl AcceptedDrop {
    fn sample(
        ws: &DockWorkspace,
        session: WindowSession,
        position: Point<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Option<(DropFrame<Viewport>, DragUpdate)> {
        if !session.matches(ws, window) {
            return None;
        }
        let stamp = session.stamp;
        let frame = ws.mounted_frame(stamp, window)?;
        if frame.viewport != window.viewport_size()
            || frame.scale.to_bits() != window.scale_factor().to_bits()
        {
            return None;
        }
        let layout = ws.last_layout(stamp.surface)?;
        let mut update = DragUpdate::local(
            stamp.surface,
            local_point(position, frame.bounds.origin)?,
            layout.bounds,
            ws.direction,
            ws.now(cx),
        );
        update.tab_slot = match frame.drop_at(ws, position, window) {
            DropHit::Blocked => return None,
            DropHit::Outside => None,
            DropHit::Gap(slot) => Some(slot),
        };
        Some((
            DropFrame {
                stamp: session.identity(),
                viewport: (window.window_handle().window_id(), frame.viewport),
                origin: window_point(frame.bounds.origin),
                size: layout.bounds.size(),
                scale: frame.scale.into(),
                blocked: false,
                needs_slot_resample: ws.resample == Some(stamp),
            },
            update,
        ))
    }

    fn revalidate(
        &self,
        ws: &DockWorkspace,
        window: &Window,
        cx: &App,
    ) -> Option<ExternalDropTarget> {
        let (frame, update) = Self::sample(ws, self.session, self.position, window, cx)?;
        let metrics = Metrics {
            chrome: &ws.style.metrics,
            panels: &ws.panels,
            cx,
        };
        self.guard
            .verify_external(&ws.core, &frame, &update, &metrics)
    }
}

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

pub(super) struct ChromeHover {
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
    fn reset(&mut self) {
        self.tab = None;
        self.resize_target = None;
        self.resize_timer.reset();
        self.resize_deadline = None;
        self.resize_task = None;
    }

    fn has_stamp(&self, stamp: Stamp) -> bool {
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

#[derive(Clone, Copy)]
pub(crate) enum Gesture {
    Drag(Stamp),
    Resize {
        stamp: Stamp,
        moving: Option<FloatingId>,
        cursor: CursorStyle,
    },
}

impl Gesture {
    pub(crate) const fn stamp(self) -> Stamp {
        match self {
            Self::Resize { stamp, .. } | Self::Drag(stamp) => stamp,
        }
    }
}

const SLOP: SlopMetric = SlopMetric::Chebyshev(5.0);
fn window_point(point: Point<Pixels>) -> LogicalPoint {
    LogicalPoint::new(point.x.into(), point.y.into()).unwrap_or(LogicalPoint::ZERO)
}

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
}

impl TabTarget {
    pub(crate) fn accepts_second_click(self, previous: Self) -> bool {
        self.stamp == previous.stamp
            && self.node == previous.node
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
    drag: Option<(DragSource, LogicalRect)>,
    start: LogicalPoint,
    double: bool,
}

pub(super) fn tracker() -> PressTracker<Press> {
    PressTracker::new(PressPolicy {
        slop: SLOP,
        middle: MiddleClickTrigger::OnPress,
        ..PressPolicy::default()
    })
}

#[derive(Clone)]
pub(super) struct DragHover {
    stamp: Stamp,
    at: Point<Pixels>,
    local: LogicalPoint,
    tab: Option<TabDropSlot>,
    external: bool,
    gpui_drag: bool,
    modifiers: Modifiers,
    status: Option<DragStatus>,
}

pub(super) struct HoverTimer {
    deadline: std::time::Duration,
    _task: Task<()>,
}

impl DockWorkspace {
    /// True when a docking, resize, or external drag gesture is armed or active.
    pub fn has_active_gesture(&self) -> bool {
        self.gesture.is_some()
            || self.press.captured().is_some_and(|p| p.drag.is_some())
            || self.gestures.has_active_gesture(&self.core)
    }

    /// Cancels all docking gestures and popups, including a tab press below the drag threshold.
    pub fn cancel_active_gestures(&mut self, cx: &mut Context<Self>) {
        self.clear_interaction(cx);
        self.flush_effects(cx);
    }

    pub(crate) fn clear_interaction(&mut self, cx: &mut Context<Self>) {
        self.gesture = None;
        self.press.cancel();
        self.resample = None;
        self.clear_menu(cx);
        self.chrome_hover.reset();
        self.chrome_pointer = None;
        self.hover = None;
        self.hover_timer = None;
        self.drag_scroll_task = None;
        self.gestures.cancel_all(&mut self.core);
    }

    pub(crate) fn lost_capture(&mut self, stamp: Stamp, cx: &mut Context<Self>) {
        if self.gesture.is_some_and(|gesture| gesture.stamp() == stamp)
            || self.pressed(stamp)
            || self.press.last_click().is_some_and(|p| p.stamp == stamp)
            || self
                .menu
                .as_ref()
                .is_some_and(|menu| menu.session.stamp == stamp)
            || self
                .hover
                .as_ref()
                .is_some_and(|hover| hover.stamp == stamp)
            || self.chrome_pointer == Some(stamp)
            || self.chrome_hover.has_stamp(stamp)
        {
            self.cancel_active_gestures(cx);
        }
    }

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

    pub(crate) fn drag_pill(
        &self,
        stamp: Stamp,
        window: &Window,
    ) -> Option<(LogicalPoint, DragSource, DragPillDescriptor<'_>)> {
        let hover = self
            .hover
            .as_ref()
            .filter(|hover| !hover.external && hover.stamp == stamp)?;
        let source = self.core.active_drag_source()?;
        let status = hover.status.as_ref()?;
        if matches!(
            status.hover_state,
            DragHoverState::OwnChrome
                | DragHoverState::ForeignWindow
                | DragHoverState::OutsideWorkspace
        ) {
            return None;
        }
        let modifiers = DragModifiers::from_keys(
            hover.modifiers.shift,
            hover.modifiers.alt,
            self.docking_with_shift,
        );
        let pill = resolve_drag_pill(
            &self.core,
            status,
            source,
            modifiers,
            self.docking_with_shift,
            self.supports_live_tear_off(window),
        );
        Some((hover.local, source, pill))
    }

    pub(crate) fn external_drag_pointer(&self, stamp: Stamp) -> Option<LogicalPoint> {
        self.hover
            .as_ref()
            .filter(|hover| hover.external && hover.stamp == stamp)
            .map(|hover| hover.local)
    }

    pub(crate) fn blocks_canvas_input(&self, stamp: Stamp) -> bool {
        self.gesture.is_some_and(|g| g.stamp() == stamp)
            || self.hover.as_ref().is_some_and(|h| h.stamp == stamp)
    }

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

    fn visible_tab(&self, node: NodeId, key: TabKey) -> bool {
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

    fn press_context(&self, stamp: Stamp) -> PressContext {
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

    pub(crate) fn begin_resize(
        &mut self,
        stamp: Stamp,
        control: &ResizeControl,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        let frame = self
            .frame(stamp)
            .ok_or(DockError::UnknownSurface(stamp.surface))?;
        let point = local_point(event.position, frame.bounds.origin).unwrap_or(LogicalPoint::ZERO);
        let bounds = self
            .last_layout(stamp.surface)
            .ok_or(DockError::UnknownSurface(stamp.surface))?
            .bounds;
        let metrics = Metrics {
            chrome: &self.style.metrics,
            panels: &self.panels,
            cx,
        };
        let surface = stamp.surface;
        let moving = match control {
            ResizeControl::Splitter(splitter, _) if event.click_count >= 2 => {
                self.core.adjust_splitter(
                    surface,
                    *splitter,
                    SplitterAdjustment::Equalize {
                        all: event.modifiers.alt,
                    },
                    bounds,
                    self.direction,
                    &metrics,
                )?;
                self.flush_effects(cx);
                return Ok(());
            }
            ResizeControl::Splitter(splitter, _) => {
                self.core.begin_splitter_resize(
                    surface,
                    *splitter,
                    point,
                    bounds,
                    self.direction,
                    &metrics,
                )?;
                None
            }
            ResizeControl::Junction(id, _) if event.click_count >= 2 => {
                self.core
                    .equalize_junction(surface, id, bounds, self.direction, &metrics)?;
                self.flush_effects(cx);
                return Ok(());
            }
            ResizeControl::Junction(id, _) => {
                self.core.begin_junction_resize(
                    surface,
                    id.clone(),
                    point,
                    bounds,
                    self.direction,
                    &metrics,
                )?;
                None
            }
            ResizeControl::Drawer(side) => {
                self.core.begin_edge_dock_resize(
                    surface,
                    *side,
                    point,
                    bounds,
                    self.direction,
                    &metrics,
                )?;
                None
            }
            ResizeControl::FloatingEdge(id, edge) => {
                if self
                    .last_layout(surface)
                    .and_then(|layout| layout.resize_target_at(point))
                    != Some(dockspace::SurfaceResizeHit::Floating(*id, *edge))
                {
                    return Ok(());
                }
                self.core
                    .begin_floating_resize(surface, *id, *edge, point)?;
                None
            }
            ResizeControl::FloatingMove(id) => {
                self.core.begin_floating_move(surface, *id, point)?;
                if event.modifiers.alt && self.redock_float(stamp, *id, point).is_ok() {
                    self.flush_effects(cx);
                    return Ok(());
                }
                Some(*id)
            }
        };
        self.gestures.end_external_drag(&mut self.core);
        self.gesture = Some(Gesture::Resize {
            stamp,
            moving,
            cursor: if moving.is_some() {
                CursorStyle::ClosedHand
            } else {
                control.cursor()
            },
        });
        self.hover = None;
        self.chrome_hover.reset();
        self.clear_menu(cx);
        self.flush_effects(cx);
        Ok(())
    }

    fn redock_float(
        &mut self,
        stamp: Stamp,
        id: FloatingId,
        at: LogicalPoint,
    ) -> Result<(), DockError> {
        let bounds = self
            .last_layout(stamp.surface)
            .and_then(|layout| {
                layout
                    .contained
                    .iter()
                    .find(|frame| frame.id == id)
                    .map(|frame| frame.outer_bounds)
            })
            .or_else(|| self.core.floating_bounds(stamp.surface, id))
            .ok_or(DockError::UnknownFloating(id))?;
        self.core.transition_floating_move_to_drag(
            offset_in(bounds, at),
            Some((bounds.width(), bounds.height())),
        )?;
        self.gesture = Some(Gesture::Drag(stamp));
        Ok(())
    }

    pub(crate) fn pointer_move(
        &mut self,
        stamp: Stamp,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pressed(stamp) || self.gesture.is_some_and(|g| g.stamp() == stamp) {
            if event.pressed_button == Some(MouseButton::Left) {
                self.move_gesture(stamp, event.position, event.modifiers, window, cx);
            } else {
                self.cancel_active_gestures(cx);
            }
        } else if self.gesture.is_none() && cx.has_active_drag() {
            let _ = self.update_external_drag(stamp.surface, event.position, window, cx);
        } else if self
            .hover
            .as_ref()
            .is_some_and(|hover| hover.external && hover.stamp == stamp)
        {
            self.clear_external_drag(cx);
        }
    }

    pub(crate) fn modifiers_changed(
        &mut self,
        stamp: Stamp,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            self.gesture,
            Some(
                Gesture::Drag(_)
                    | Gesture::Resize {
                        moving: Some(_),
                        ..
                    }
            )
        ) && self.gesture.is_some_and(|gesture| gesture.stamp() == stamp)
        {
            self.move_gesture(stamp, window.mouse_position(), modifiers, window, cx);
        }
    }

    fn move_gesture(
        &mut self,
        stamp: Stamp,
        position: Point<Pixels>,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(origin) = self.frame(stamp).map(|f| f.bounds.origin) else {
            return;
        };
        let at = local_point(position, origin).unwrap_or(LogicalPoint::ZERO);
        if self.pressed(stamp) {
            let PressOutcome::Drag(
                Press {
                    drag: Some((source, rect)),
                    ..
                },
                start,
            ) = self
                .press
                .motion(self.press_context(stamp), window_point(position))
            else {
                return;
            };
            let origin = LogicalPoint::new(
                start.x() - f64::from(origin.x),
                start.y() - f64::from(origin.y),
            )
            .unwrap_or(at);
            let size = (
                rect.width().clamp(240.0, 580.0),
                rect.height().clamp(180.0, 420.0),
            );
            let grab = offset_in(rect, origin);
            let title_height =
                f64::from(self.style.metrics.floating_title_height).clamp(0.0, size.1);
            let grab = LogicalPoint::new(
                grab.x().clamp(0.0, size.0),
                grab.y().clamp(0.0, title_height),
            )
            .unwrap_or(LogicalPoint::ZERO);
            if self.core.begin_drag(source, grab, Some(size)).is_err() {
                self.cancel_active_gestures(cx);
                return;
            }
            self.gesture = Some(Gesture::Drag(stamp));
        }
        let Some(gesture) = self.gesture else {
            return;
        };
        match gesture {
            Gesture::Drag(_) => {
                self.update_drag(stamp, position, modifiers, window, cx);
            }
            Gesture::Resize { moving, .. } => {
                let metrics = Metrics {
                    chrome: &self.style.metrics,
                    panels: &self.panels,
                    cx,
                };
                let _ = self.core.update_resize(at, &metrics);
                if let Some(id) = moving
                    && modifiers.alt
                    && self.redock_float(stamp, id, at).is_ok()
                {
                    self.update_drag(stamp, position, modifiers, window, cx);
                }
            }
        }
        self.flush_effects(cx);
    }

    pub(crate) fn pointer_up(
        &mut self,
        stamp: Stamp,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.button != MouseButton::Left {
            self.clear_external_hover(stamp, cx);
            if self.gesture.is_some_and(|gesture| gesture.stamp() == stamp) {
                self.cancel_active_gestures(cx);
                return true;
            }
            return false;
        }
        if let Some(gesture) = self.gesture.filter(|gesture| gesture.stamp() == stamp) {
            let consumed = match gesture {
                Gesture::Drag(_) => {
                    self.update_drag(stamp, event.position, event.modifiers, window, cx);
                    self.commit_pointer_drop(stamp, cx);
                    true
                }
                Gesture::Resize { .. } => {
                    if let Some(at) = self
                        .frame(stamp)
                        .and_then(|frame| local_point(event.position, frame.bounds.origin))
                    {
                        let metrics = Metrics {
                            chrome: &self.style.metrics,
                            panels: &self.panels,
                            cx,
                        };
                        let _ = self.core.update_resize(at, &metrics);
                    }
                    let _ = self.core.commit_resize();
                    true
                }
            };
            self.clear_interaction(cx);
            self.flush_effects(cx);
            return consumed;
        }
        if self.gesture.is_none()
            && self.external_drop_handler.is_some()
            && cx.has_active_drag()
            && self
                .finish_external_drag(stamp.surface, event.position, window, cx)
                .is_some()
        {
            cx.stop_active_drag(window);
            return true;
        }
        self.clear_external_hover(stamp, cx);
        false
    }

    fn commit_pointer_drop(&mut self, origin: Stamp, cx: &mut Context<Self>) {
        let destination = self
            .hover
            .as_ref()
            .map(|hover| hover.stamp.surface)
            .filter(|&surface| surface != origin.surface);
        let source = self.core.active_drag_source();
        let moved = destination
            .and(source)
            .map(|source| self.source_items(source));
        let result = self.core.commit_drag();
        if matches!(result, Ok(dockspace::DragCommitOutcome::Docked))
            && let Some(DragSource::Tab { tabs, key }) = source
            && self.visible_tab(tabs, key)
        {
            // A reorder in the original strip keeps the dragged tab selected after edge scrolling.
            let _ = self.core.select_tab(tabs, key);
            self.reveal_selected_tab(tabs);
        }
        if let Some(destination) = destination
            && matches!(
                result,
                Ok(dockspace::DragCommitOutcome::Docked | dockspace::DragCommitOutcome::Floated(_))
            )
        {
            if let Some(item) = moved.into_iter().flatten().find(|&item| {
                self.core
                    .item_location(item)
                    .is_some_and(|location| location.surface == destination && location.active)
            }) {
                let _ = self.core.activate_item(item);
            }
            self.activate_surface_window(destination, cx);
        }
    }

    fn update_drag(
        &mut self,
        stamp: Stamp,
        at: Point<Pixels>,
        modifiers: Modifiers,
        window: &Window,
        cx: &mut App,
    ) {
        // The native sampler already returns zero-origin surface coordinates.
        let desktop = if let Some(sampler) = &self.desktop_sampler {
            sampler(window, cx).map(|d| {
                d.normalize_surface_local(|s| self.last_layout(s).map(|l| l.bounds.size()))
            })
        } else {
            sample_desktop(&self.windows, window, cx)
        };
        let desktop_hit = desktop
            .as_ref()
            .filter(|d| !d.over_foreign_window && !d.over_own_chrome)
            .and_then(|d| d.hovered_surface.zip(d.hovered_local_pos));
        let sample = if let Some((surface, local)) = desktop_hit {
            self.windows.slots.get(&surface).and_then(|slot| {
                let frame = slot.frame.as_ref()?;
                let origin = frame.bounds.origin;
                Some((
                    slot.stamp(surface),
                    gpui::point(
                        origin.x + gpui::px(local.x() as f32),
                        origin.y + gpui::px(local.y() as f32),
                    ),
                ))
            })
        } else if desktop.is_none() {
            Some((stamp, at))
        } else {
            None
        };
        let accepted = sample.and_then(|(stamp, at)| self.drag_hover(stamp, at, false, window, cx));
        // An occluding GPUI hitbox belongs to this application. A pointer beyond
        // the local element, without a desktop observation, has left the workspace.
        let blocked = accepted.is_none()
            && (desktop_hit.is_some()
                || (desktop.is_none()
                    && self
                        .frame(stamp)
                        .is_some_and(|frame| frame.bounds.contains(&at))));
        let update = self.drag_update(accepted.as_ref(), desktop, blocked, modifiers, cx);
        let floatable = self
            .core
            .active_drag_source()
            .is_none_or(|source| self.require_floatable(source, cx).is_ok());
        let metrics = Metrics {
            chrome: &self.style.metrics,
            panels: &self.panels,
            cx,
        };
        let status = self.core.update_drag_with_restrictions(
            &update,
            &metrics,
            dockspace::DragRestrictions {
                deny_contained_floating: !floatable,
                deny_multiview: !floatable,
            },
        );
        self.hover = accepted.and_then(|mut hover| {
            let status = status.ok()?;
            hover.tab = match status.hover_state {
                DragHoverState::Target => update.tab_slot,
                DragHoverState::PolicyRejected => None,
                DragHoverState::OwnChrome
                | DragHoverState::ForeignWindow
                | DragHoverState::OutsideWorkspace => return None,
            };
            hover.modifiers = modifiers;
            hover.status = Some(status);
            Some(hover)
        });
    }

    fn drag_update(
        &self,
        hover: Option<&DragHover>,
        desktop: Option<DesktopDragInput>,
        blocked: bool,
        modifiers: Modifiers,
        cx: &App,
    ) -> DragUpdate {
        let surface = hover.map(|hover| hover.stamp.surface);
        let modifiers =
            DragModifiers::from_keys(modifiers.shift, modifiers.alt, self.docking_with_shift);
        DragUpdate {
            surface,
            local_pos: hover.map(|hover| hover.local),
            surface_bounds: surface
                .and_then(|surface| self.last_layout(surface).map(|layout| layout.bounds)),
            tab_slot: hover
                .filter(|_| !modifiers.suppress_docking)
                .and_then(|hover| hover.tab),
            direction: self.direction,
            modifiers,
            now: self.now(cx),
            over_own_chrome: blocked || desktop.as_ref().is_some_and(|d| d.over_own_chrome),
            desktop,
        }
    }

    fn drag_hover(
        &self,
        stamp: Stamp,
        at: Point<Pixels>,
        external: bool,
        current: &Window,
        cx: &mut App,
    ) -> Option<DragHover> {
        let slot = self.windows.get(stamp)?;
        let handle = slot.handle?;
        let frame = slot.frame.as_ref()?;
        if slot.closing() || self.resample == Some(stamp) {
            return None;
        }
        let hits = |window: &Window| {
            self.mounted_frame(stamp, window)
                .map(|frame| frame.drop_at(self, at, window))
        };
        let hit = if handle == current.window_handle() {
            hits(current)
        } else {
            handle
                .update(cx, |_, window, _| hits(window))
                .ok()
                .flatten()
        }?;
        Some(DragHover {
            stamp,
            at,
            local: local_point(at, frame.bounds.origin)?,
            tab: match hit {
                DropHit::Gap(slot) => Some(slot),
                DropHit::Blocked => return None,
                DropHit::Outside => None,
            },
            external,
            gpui_drag: external && cx.has_active_drag(),
            modifiers: current.modifiers(),
            status: None,
        })
    }

    /// Computes a preview for application data dragged over the current GPUI frame.
    /// Occluding overlays and clipped regions intercept the drag.
    pub fn update_external_drag(
        &mut self,
        surface: SurfaceId,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<ExternalDragPreview, DockError> {
        let stamp = self
            .window_stamp(window)
            .filter(|stamp| stamp.surface == surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        let Some(hover) = self.drag_hover(stamp, position, true, window, cx) else {
            self.clear_external_drag(cx);
            return Ok(ExternalDragPreview {
                target: None,
                overlay: SolvedOverlay {
                    is_external_drag: true,
                    drop_allowed: false,
                    ..SolvedOverlay::default()
                },
                next_timer: None,
            });
        };
        let bounds = self
            .last_layout(surface)
            .ok_or(DockError::UnknownSurface(surface))?
            .bounds;
        if self.gestures.phase(&self.core) != GesturePhase::ExternalDrag {
            self.gesture = None;
            self.press.cancel();
            self.gestures.begin_external_drag(&mut self.core);
        }
        let metrics = Metrics {
            chrome: &self.style.metrics,
            panels: &self.panels,
            cx,
        };
        let preview = match self.core.update_external_drag(
            surface,
            hover.local,
            bounds,
            self.direction,
            hover.tab,
            &metrics,
            self.now(cx),
        ) {
            Ok(preview) => preview,
            Err(err) => {
                self.gestures.end_external_drag(&mut self.core);
                return Err(err);
            }
        };
        self.hover = Some(hover);
        self.flush_effects(cx);
        Ok(preview)
    }

    /// Revalidates the release position against the current GPUI frame before committing a data drop.
    pub fn finish_external_drag(
        &mut self,
        surface: SurfaceId,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<ExternalDropTarget> {
        let preview = self
            .update_external_drag(surface, position, window, cx)
            .ok();
        self.clear_external_drag(cx);
        let preview = preview?;
        let target = preview.target?;
        if let Some(handler) = self.external_drop_handler.clone() {
            let weak = cx.weak_entity();
            let stamp = self.window_stamp(window)?;
            let session = self.window_session(stamp);
            let (frame, update) = AcceptedDrop::sample(self, session, position, window, cx)?;
            let accepted = AcceptedDrop {
                session,
                position,
                guard: PendingDropGuard::external(&self.core, frame, &update, &preview)?,
            };
            window.defer(cx, move |window, cx| {
                let live = weak
                    .upgrade()
                    .and_then(|workspace| accepted.revalidate(workspace.read(cx), window, cx));
                if let Some(target) = live {
                    handler(target, window, cx);
                }
            });
        }
        Some(target)
    }

    /// Clears the external data drag preview.
    pub fn clear_external_drag(&mut self, cx: &mut Context<Self>) {
        if self.hover.as_ref().is_some_and(|hover| hover.external) {
            self.hover = None;
        }
        self.gestures.end_external_drag(&mut self.core);
        self.flush_effects(cx);
    }

    pub(crate) fn clear_external_hover(&mut self, stamp: Stamp, cx: &mut Context<Self>) {
        if self
            .hover
            .as_ref()
            .is_some_and(|hover| hover.external && hover.stamp == stamp)
        {
            self.clear_external_drag(cx);
        }
    }

    pub(super) fn clear_ended_external_drag(&mut self, stamp: Stamp, cx: &mut Context<Self>) {
        if !cx.has_active_drag()
            && self
                .hover
                .as_ref()
                .is_some_and(|hover| hover.gpui_drag && hover.stamp == stamp)
        {
            self.clear_external_drag(cx);
        }
    }

    pub(super) fn schedule_timer(&mut self, cx: &Context<Self>) {
        let deadline = self
            .hover
            .as_ref()
            .and_then(|h| self.last_layout(h.stamp.surface))
            .and_then(|layout| FrameDemand::from_frame(&self.core, layout).next_deadline);
        if self.hover_timer.as_ref().map(|timer| timer.deadline) == deadline {
            return;
        }
        self.hover_timer = deadline.and_then(|deadline| {
            let session = self.window_session(self.hover.as_ref()?.stamp);
            let timer = cx
                .background_executor()
                .timer(deadline.saturating_sub(self.now(cx)));
            let task = cx.spawn(async move |weak, cx| {
                timer.await;
                let _ = weak.update(cx, |ws, cx| {
                    if session.current(ws) {
                        ws.poll_hover(cx);
                    }
                });
            });
            Some(HoverTimer {
                deadline,
                _task: task,
            })
        });
    }

    pub(super) fn schedule_drag_scroll(&mut self, cx: &Context<Self>) {
        let wake = self
            .hover
            .as_ref()
            .filter(|h| self.core.is_dragging() && !h.external && self.resample.is_none())
            .and_then(|hover| {
                let (_, step) = self.frame(hover.stamp)?.drag_scroll(
                    hover.local,
                    hover.tab?.tabs_node,
                    std::time::Duration::ZERO,
                )?;
                FrameDemand::scroll(self.now(cx), step).next_deadline
            });
        if wake.is_none() {
            self.drag_scroll_task = None;
        } else if self.drag_scroll_task.is_none()
            && let Some(hover) = self.hover.as_ref()
            && let Some(deadline) = wake
        {
            let session = self.window_session(hover.stamp);
            let timer = cx
                .background_executor()
                .timer(deadline.saturating_sub(self.now(cx)));
            self.drag_scroll_task = Some(cx.spawn(async move |weak, cx| {
                timer.await;
                let _ = weak.update(cx, |ws, cx| {
                    if session.current(ws) {
                        ws.poll_drag_scroll(cx);
                    }
                });
            }));
        }
    }

    fn poll_drag_scroll(&mut self, cx: &mut Context<Self>) {
        self.drag_scroll_task = None;
        let Some((stamp, at, local, node)) = self
            .hover
            .as_ref()
            .filter(|hover| !hover.external && self.core.is_dragging())
            .and_then(|hover| Some((hover.stamp, hover.at, hover.local, hover.tab?.tabs_node)))
        else {
            return;
        };
        let Some(handle) = self.windows.get(stamp).and_then(|slot| slot.handle) else {
            return;
        };
        let Ok(Some((delta, limit))) = handle.update(cx, |_, window, _| {
            let frame = self.mounted_frame(stamp, window)?;
            let DropHit::Gap(slot) = frame.drop_at(self, at, window) else {
                return None;
            };
            if slot.tabs_node != node {
                return None;
            }
            let (strip, step) =
                frame.drag_scroll(local, node, std::time::Duration::from_millis(16))?;
            step.needs_slot_resample.then_some((
                step.next_offset - strip.scroll_offset,
                strip.max_scroll_offset,
            ))
        }) else {
            return;
        };
        if self.scroll_tabs(node, delta, limit, cx) {
            self.resample = Some(stamp);
        }
    }

    pub(super) fn refresh_drag_after_scroll(
        &self,
        stamp: Stamp,
        next: &FrameGeometry,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self
            .hover
            .as_ref()
            .filter(|hover| !hover.external && hover.stamp == stamp && self.core.is_dragging())
            .and_then(|hover| hover.tab.map(|tab| tab.tabs_node))
        else {
            return;
        };
        let offset = |frame: &FrameGeometry| {
            frame
                .tabs
                .iter()
                .find(|bar| bar.node == node)
                .map(|bar| frame.chrome.scroll_offset(bar.node))
        };
        if self.resample != Some(stamp) && self.frame(stamp).and_then(offset) == offset(next) {
            return;
        }
        let session = self.window_session(stamp);
        let weak = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |ws, cx| {
                if session.matches(ws, window)
                    && let Some((at, modifiers)) = ws
                        .hover
                        .as_ref()
                        .filter(|hover| {
                            !hover.external && hover.stamp == stamp && ws.core.is_dragging()
                        })
                        .map(|hover| (hover.at, hover.modifiers))
                {
                    ws.update_drag(stamp, at, modifiers, window, cx);
                    ws.flush_effects(cx);
                }
            });
        });
    }

    fn poll_hover(&mut self, cx: &mut Context<Self>) {
        self.hover_timer = None;
        let valid = self.hover.as_ref().is_some_and(|hover| {
            let Some(slot) = self.windows.get(hover.stamp) else {
                return false;
            };
            let (Some(handle), Some(frame)) = (slot.handle, slot.frame.as_ref()) else {
                return false;
            };
            handle
                .update(cx, |_, window, _| {
                    frame.drop_at(self, hover.at, window)
                        == hover.tab.map_or(DropHit::Outside, DropHit::Gap)
                })
                .unwrap_or(false)
        });
        if valid {
            self.core.poll_timers(self.now(cx));
        } else if let Some(hover) = self.hover.take() {
            if hover.external {
                self.gestures.end_external_drag(&mut self.core);
            } else if self.core.is_dragging() {
                let update = self.drag_update(None, None, true, hover.modifiers, cx);
                let metrics = Metrics {
                    chrome: &self.style.metrics,
                    panels: &self.panels,
                    cx,
                };
                let _ = self.core.update_drag(&update, &metrics);
            }
        }
        self.flush_effects(cx);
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
