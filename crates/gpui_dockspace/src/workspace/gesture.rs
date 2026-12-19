use dockspace::{
    Axis, DesktopDragInput, DockError, DockSide, DragHoverState, DragModifiers, DragSource,
    DragUpdate, ExternalDragPreview, ExternalDropTarget, FloatingId, JunctionId, LogicalPoint,
    LogicalRect, NodeId, ResizeEdge, SolvedOverlay, SplitterAdjustment, SplitterId, SurfaceId,
    SurfaceLayout, TabDropSlot, TabKey,
};
use gpui::{
    App, Context, CursorStyle, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, Task, Window,
};

use super::{DockWorkspace, Metrics, offset_in};
use crate::element::{DropHit, FrameGeometry, local_point};
use crate::multiview_bridge::{Stamp, WindowSession, sample_desktop};

#[derive(PartialEq)]
struct TabGapContext {
    tabs_node: NodeId,
    index: usize,
    header_bounds: LogicalRect,
    visible_tab_keys: Vec<TabKey>,
    before: Option<TabKey>,
    after: Option<TabKey>,
}

impl TabGapContext {
    fn at(layout: &SurfaceLayout, target: ExternalDropTarget) -> Option<Self> {
        let index = target.tab_index?;
        let tabs = layout.tabs(target.node?)?;
        let (before, after) = tabs.members.split_at_checked(index)?;
        Some(Self {
            tabs_node: tabs.node,
            index,
            header_bounds: tabs.header_bounds?,
            visible_tab_keys: tabs
                .members
                .iter()
                .filter(|member| member.visible)
                .map(|member| member.key)
                .collect(),
            before: before.last().map(|member| member.key),
            after: after.first().map(|member| member.key),
        })
    }
}

struct AcceptedDrop {
    session: WindowSession,
    position: Point<Pixels>,
    target: ExternalDropTarget,
    direction: dockspace::LayoutDirection,
    viewport: gpui::Size<Pixels>,
    scale: f32,
    context: DropContext,
}

#[derive(PartialEq)]
enum DropContext {
    Gap(TabGapContext),
    Area {
        owner: Option<dockspace::SurfaceHitOwner>,
        preview: Option<LogicalRect>,
    },
}

impl DropContext {
    fn at(
        layout: &SurfaceLayout,
        target: ExternalDropTarget,
        overlay: &SolvedOverlay,
    ) -> Option<Self> {
        if target.tab_index.is_some() {
            TabGapContext::at(layout, target).map(Self::Gap)
        } else {
            Some(Self::Area {
                owner: overlay.target_owner,
                preview: overlay.drop_preview,
            })
        }
    }
}

impl AcceptedDrop {
    fn revalidate(
        &self,
        ws: &DockWorkspace,
        window: &Window,
        cx: &App,
    ) -> Option<ExternalDropTarget> {
        if !self.session.matches(ws, window)
            || self.direction != ws.direction
            || self.viewport != window.viewport_size()
            || (self.scale - window.scale_factor()).abs() > f32::EPSILON
        {
            return None;
        }
        let stamp = self.session.stamp;
        let frame = ws.mounted_frame(stamp, window)?;
        let layout = ws.last_layout(stamp.surface)?;
        if frame.viewport != window.viewport_size()
            || (frame.scale - window.scale_factor()).abs() > f32::EPSILON
        {
            return None;
        }
        let metrics = Metrics {
            chrome: &ws.style.metrics,
            panels: &ws.panels,
            cx,
        };
        let mut live = ws
            .core
            .solve(stamp.surface, layout.bounds, ws.direction, &metrics)
            .ok()?;
        // Drag feedback can disappear on release without moving the painted hit regions.
        live.overlay.clone_from(&layout.overlay);
        live.motion_active = layout.motion_active;
        if live != *layout {
            return None;
        }
        let mut update = DragUpdate::local(
            stamp.surface,
            local_point(self.position, frame.bounds.origin)?,
            live.bounds,
            ws.direction,
            ws.now(cx),
        );
        update.tab_slot = match frame.drop_at(ws, self.position, window) {
            DropHit::Blocked => return None,
            DropHit::Gap(slot) => Some(slot),
            DropHit::Outside => None,
        };
        let preview = ws.core.resolve_external_drop(&update, &metrics).ok()?;
        let target = preview.target.filter(|target| *target == self.target)?;
        (DropContext::at(&live, target, &preview.overlay)? == self.context).then_some(target)
    }
}

const CHROME_HOVER_DELAY: std::time::Duration = std::time::Duration::from_millis(130);
const DRAG_SCROLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);

// GPUI records each mounted element in zero-origin logical coordinates.
// The desktop rectangles already include host chrome and must stay unchanged.
fn normalize_desktop(
    mut desktop: DesktopDragInput,
    mounted_size: impl Fn(SurfaceId) -> Option<dockspace::LogicalSize>,
) -> DesktopDragInput {
    for viewport in &mut desktop.viewports {
        let bounds = viewport.logical_bounds;
        if desktop.hovered_surface == Some(viewport.surface)
            && let Some(pos) = desktop.hovered_local_pos
        {
            if !bounds.contains(pos) {
                if !desktop.over_foreign_window {
                    desktop.over_own_chrome = true;
                }
                desktop.hovered_surface = None;
                desktop.hovered_local_pos = None;
            } else if bounds.min() != LogicalPoint::ZERO {
                desktop.hovered_local_pos =
                    LogicalPoint::new(pos.x() - bounds.x(), pos.y() - bounds.y()).ok();
            }
        }
        let size = mounted_size(viewport.surface)
            .filter(|mounted| {
                (mounted.width() - bounds.width()).abs() <= 1e-3
                    && (mounted.height() - bounds.height()).abs() <= 1e-3
            })
            .unwrap_or_else(|| bounds.size());
        viewport.logical_bounds = LogicalRect::from_min_size(LogicalPoint::ZERO, size)
            .expect("valid viewport size at the origin");
    }
    desktop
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
    stamp: Stamp,
    tab: Option<(NodeId, TabKey)>,
    target: Option<ResizeHover>,
    revealed: bool,
    _delay: Option<Task<()>>,
}

pub(crate) const fn axis_cursor(axis: Axis) -> CursorStyle {
    match axis {
        Axis::Horizontal => CursorStyle::ResizeLeftRight,
        Axis::Vertical => CursorStyle::ResizeUpDown,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Gesture {
    Armed {
        stamp: Stamp,
        source: DragSource,
        start: Point<Pixels>,
        rect: LogicalRect,
    },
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
            Self::Armed { stamp, .. } | Self::Resize { stamp, .. } | Self::Drag(stamp) => stamp,
        }
    }
}

const DRAG_THRESHOLD: Pixels = gpui::px(5.0);

fn moved_beyond_threshold(start: Point<Pixels>, position: Point<Pixels>) -> bool {
    let travel = position - start;
    travel.x.abs().max(travel.y.abs()) >= DRAG_THRESHOLD
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TabPressPart {
    Body(TabKey),
    Close(TabKey),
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
                bar.is_tab_visible(key)
                    && ws.core.tabs_members(self.node).is_some_and(|members| {
                        members
                            .iter()
                            .any(|member| member.visible && member.key == key)
                    })
            }
            TabPressPart::Header(key) => ws.core.tabs_members(self.node).is_some_and(|members| {
                members
                    .iter()
                    .find(|member| member.visible && member.selected)
                    .map(|member| member.key)
                    == key
            }),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct TabPress {
    pub(crate) target: TabTarget,
    pub(crate) start: Point<Pixels>,
    pub(crate) double_click: bool,
}

impl TabPress {
    pub(crate) fn stationary(self, position: Point<Pixels>) -> bool {
        !moved_beyond_threshold(self.start, position)
    }
}

#[derive(Clone, Copy)]
pub(super) struct DragHover {
    stamp: Stamp,
    at: Point<Pixels>,
    local: LogicalPoint,
    tab: Option<TabDropSlot>,
    external: bool,
    gpui_drag: bool,
    modifiers: Modifiers,
}

pub(super) struct HoverTimer {
    deadline: std::time::Duration,
    _task: Task<()>,
}

impl DockWorkspace {
    /// True when a docking or resize gesture is armed or active.
    pub fn has_active_gesture(&self) -> bool {
        self.gesture.is_some() || self.core.has_active_gesture()
    }

    /// Cancels all docking gestures and popups, including a tab press below the drag threshold.
    pub fn cancel_active_gestures(&mut self, cx: &mut Context<Self>) {
        self.clear_interaction(cx);
        self.flush_effects(cx);
    }

    pub(crate) fn clear_interaction(&mut self, cx: &mut Context<Self>) {
        self.gesture = None;
        self.tab_press = None;
        self.last_tab_click = None;
        self.clear_menu(cx);
        self.chrome_hover = None;
        self.chrome_pointer = None;
        self.hover = None;
        self.hover_timer = None;
        self.drag_scroll_task = None;
        self.core.cancel_all_gestures();
    }

    pub(crate) fn lost_capture(&mut self, stamp: Stamp, cx: &mut Context<Self>) {
        if self.gesture.is_some_and(|gesture| gesture.stamp() == stamp)
            || self
                .tab_press
                .is_some_and(|press| press.target.stamp == stamp)
            || self
                .last_tab_click
                .is_some_and(|click| click.target.stamp == stamp)
            || self
                .menu
                .as_ref()
                .is_some_and(|menu| menu.session.stamp == stamp)
            || self.hover.is_some_and(|hover| hover.stamp == stamp)
            || self.chrome_pointer == Some(stamp)
            || self
                .chrome_hover
                .as_ref()
                .is_some_and(|hover| hover.stamp == stamp)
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
        if tab.is_none() && target.is_none() {
            if self
                .chrome_hover
                .as_ref()
                .is_some_and(|hover| hover.stamp == stamp)
            {
                self.chrome_hover = None;
                cx.notify();
            }
            return;
        }
        if self
            .chrome_hover
            .as_ref()
            .is_some_and(|hover| hover.stamp == stamp && hover.target == target)
        {
            if let Some(hover) = self.chrome_hover.as_mut()
                && hover.tab != tab
            {
                hover.tab = tab;
                cx.notify();
            }
            return;
        }
        let delay = target.as_ref().map(|_| {
            let session = self.window_session(stamp);
            let timer = cx.background_executor().timer(CHROME_HOVER_DELAY);
            cx.spawn(async move |weak, cx| {
                timer.await;
                let _ = weak.update(cx, |ws, cx| {
                    if session.current(ws)
                        && let Some(hover) = ws
                            .chrome_hover
                            .as_mut()
                            .filter(|hover| hover.stamp == stamp)
                    {
                        hover.revealed = true;
                        cx.notify();
                    }
                });
            })
        });
        self.chrome_hover = Some(ChromeHover {
            stamp,
            tab,
            target,
            revealed: false,
            _delay: delay,
        });
        cx.notify();
    }

    pub(crate) fn hovered_tab(&self, stamp: Stamp) -> Option<(NodeId, TabKey)> {
        self.chrome_hover
            .as_ref()
            .filter(|hover| hover.stamp == stamp)?
            .tab
    }

    pub(crate) fn resize_hovered(&self, stamp: Stamp, target: &ResizeHover) -> bool {
        self.chrome_hover.as_ref().is_some_and(|hover| {
            hover.stamp == stamp && hover.revealed && hover.target.as_ref() == Some(target)
        })
    }

    pub(crate) fn drag_pointer(&self, stamp: Stamp) -> Option<(LogicalPoint, Modifiers)> {
        self.hover
            .filter(|hover| hover.stamp == stamp)
            .map(|hover| (hover.local, hover.modifiers))
    }

    pub(crate) fn blocks_canvas_input(&self, stamp: Stamp) -> bool {
        self.gesture.is_some_and(|gesture| {
            gesture.stamp() == stamp && !matches!(gesture, Gesture::Armed { .. })
        }) || self.hover.is_some_and(|hover| hover.stamp == stamp)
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
        if !self.source_items(source).iter().all(|&item| {
            self.core
                .item_location(item)
                .is_some_and(|location| location.surface == surface)
        }) {
            return Err(DockError::InvalidMove(
                "drag source belongs to another surface",
            ));
        }
        self.clear_interaction(cx);
        self.gesture = Some(Gesture::Armed {
            stamp,
            source,
            start: position,
            rect,
        });
        self.flush_effects(cx);
        Ok(())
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
                self.core.try_transaction(|core| {
                    for &arm in &id.arms {
                        core.adjust_splitter(
                            surface,
                            arm,
                            SplitterAdjustment::Equalize {
                                all: event.modifiers.alt,
                            },
                            bounds,
                            self.direction,
                            &metrics,
                        )?;
                    }
                    Ok(())
                })?;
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
                    .and_then(|layout| layout.contained.iter().find(|f| f.id == *id))
                    .and_then(|f| f.resize_edge_at(point))
                    != Some(*edge)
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
        self.chrome_hover = None;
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
        if self.tab_press.is_some_and(|press| {
            press.target.stamp == stamp
                && (event.pressed_button != Some(MouseButton::Left)
                    || !press.stationary(event.position))
        }) {
            self.tab_press = None;
        }
        if self.gesture.is_some_and(|gesture| gesture.stamp() == stamp) {
            if event.pressed_button == Some(MouseButton::Left) {
                self.move_gesture(stamp, event.position, event.modifiers, window, cx);
            } else {
                self.cancel_active_gestures(cx);
            }
        } else if self.gesture.is_none() && cx.has_active_drag() {
            let _ = self.update_external_drag(stamp.surface, event.position, window, cx);
        } else if self
            .hover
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
        let Some(gesture) = self.gesture else { return };
        let Some(frame) = self.frame(stamp) else {
            return;
        };
        let at = local_point(position, frame.bounds.origin).unwrap_or(LogicalPoint::ZERO);
        match gesture {
            Gesture::Armed {
                source,
                start,
                rect,
                ..
            } => {
                if !moved_beyond_threshold(start, position) {
                    return;
                }
                let origin = local_point(start, frame.bounds.origin).unwrap_or(at);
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
                self.update_drag(stamp, position, modifiers, window, cx);
            }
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
                Gesture::Armed { .. } => false,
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
            .map(|hover| hover.stamp.surface)
            .filter(|&surface| surface != origin.surface);
        let source = self.core.active_drag_source();
        let moved = destination
            .and(source)
            .map(|source| self.source_items(source));
        let result = self.core.commit_drag();
        if matches!(result, Ok(dockspace::DragCommitOutcome::Docked))
            && let Some(DragSource::Tab { tabs, key }) = source
            && self.core.tabs_members(tabs).is_some_and(|members| {
                members
                    .iter()
                    .any(|member| member.key == key && member.visible)
            })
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
        let sampler = self.desktop_sampler.clone();
        let desktop = if let Some(sampler) = sampler {
            sampler(window, cx)
        } else {
            sample_desktop(&self.windows, window, cx)
        }
        .map(|sample| {
            normalize_desktop(sample, |surface| {
                let frame = self.windows.slots.get(&surface)?.frame.as_ref()?;
                dockspace::LogicalSize::new(
                    f64::from(frame.bounds.size.width),
                    f64::from(frame.bounds.size.height),
                )
                .ok()
            })
        });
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
        let update = self.drag_update(accepted, desktop, blocked, modifiers, cx);
        let floatable = self
            .core
            .active_drag_source()
            .is_none_or(|source| self.require_floatable(source, cx).is_ok());
        let floating_policy = self.core.policy().allow_contained_floating;
        let multiview_policy = self.core.policy().allow_multiview;
        if !floatable {
            self.core.policy_mut().allow_contained_floating = false;
            self.core.policy_mut().allow_multiview = false;
        }
        let metrics = Metrics {
            chrome: &self.style.metrics,
            panels: &self.panels,
            cx,
        };
        let status = self.core.update_drag(&update, &metrics);
        if !floatable {
            self.core.policy_mut().allow_contained_floating = floating_policy;
            self.core.policy_mut().allow_multiview = multiview_policy;
        }
        self.hover = accepted.and_then(|mut hover| {
            hover.tab = match status.ok()?.hover_state {
                DragHoverState::Target => update.tab_slot,
                DragHoverState::PolicyRejected => None,
                DragHoverState::OwnChrome
                | DragHoverState::ForeignWindow
                | DragHoverState::OutsideWorkspace => return None,
            };
            hover.modifiers = modifiers;
            Some(hover)
        });
    }

    fn drag_update(
        &self,
        hover: Option<DragHover>,
        desktop: Option<DesktopDragInput>,
        blocked: bool,
        modifiers: Modifiers,
        cx: &App,
    ) -> DragUpdate {
        let surface = hover.map(|hover| hover.stamp.surface);
        let suppress_docking = self.docking_with_shift != modifiers.shift;
        DragUpdate {
            surface,
            local_pos: hover.map(|hover| hover.local),
            surface_bounds: surface
                .and_then(|surface| self.last_layout(surface).map(|layout| layout.bounds)),
            tab_slot: hover
                .filter(|_| !suppress_docking)
                .and_then(|hover| hover.tab),
            direction: self.direction,
            modifiers: DragModifiers {
                suppress_docking,
                preserve_group_as_layout_tab: modifiers.alt,
            },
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
        if slot.closing {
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
        let metrics = Metrics {
            chrome: &self.style.metrics,
            panels: &self.panels,
            cx,
        };
        let preview = self.core.update_external_drag(
            surface,
            hover.local,
            bounds,
            self.direction,
            hover.tab,
            &metrics,
            self.now(cx),
        )?;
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
            let accepted = AcceptedDrop {
                session: self.window_session(stamp),
                position,
                target,
                direction: self.direction,
                viewport: window.viewport_size(),
                scale: window.scale_factor(),
                context: DropContext::at(self.last_layout(surface)?, target, &preview.overlay)?,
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
        if self.hover.is_some_and(|hover| hover.external) {
            self.hover = None;
        }
        self.core.clear_external_drag();
        self.flush_effects(cx);
    }

    pub(crate) fn clear_external_hover(&mut self, stamp: Stamp, cx: &mut Context<Self>) {
        if self
            .hover
            .is_some_and(|hover| hover.external && hover.stamp == stamp)
        {
            self.clear_external_drag(cx);
        }
    }

    pub(super) fn clear_ended_external_drag(&mut self, stamp: Stamp, cx: &mut Context<Self>) {
        if !cx.has_active_drag()
            && self
                .hover
                .is_some_and(|hover| hover.gpui_drag && hover.stamp == stamp)
        {
            self.clear_external_drag(cx);
        }
    }

    pub(super) fn schedule_timer(&mut self, cx: &Context<Self>) {
        let deadline = self.core.next_timer_deadline();
        if self.hover_timer.as_ref().map(|timer| timer.deadline) == deadline {
            return;
        }
        self.hover_timer = deadline.and_then(|deadline| {
            let session = self.window_session(self.hover?.stamp);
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
        let near_tab_edge = self.core.is_dragging()
            && self.hover.is_some_and(|hover| {
                hover.tab.is_some_and(|tab| {
                    self.frame(hover.stamp)
                        .and_then(|frame| frame.drag_scroll(hover.local, tab.tabs_node))
                        .is_some()
                })
            });
        if !near_tab_edge {
            self.drag_scroll_task = None;
        } else if self.drag_scroll_task.is_none()
            && let Some(hover) = self.hover
        {
            let session = self.window_session(hover.stamp);
            let timer = cx.background_executor().timer(DRAG_SCROLL_INTERVAL);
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
        let Some(hover) = self
            .hover
            .filter(|hover| !hover.external && self.core.is_dragging())
        else {
            return;
        };
        let Some(node) = hover.tab.map(|tab| tab.tabs_node) else {
            return;
        };
        let Some(handle) = self.windows.get(hover.stamp).and_then(|slot| slot.handle) else {
            return;
        };
        if let Ok(Some((delta, limit))) = handle.update(cx, |_, window, _| {
            let frame = self.mounted_frame(hover.stamp, window)?;
            if !matches!(frame.drop_at(self, hover.at, window), DropHit::Gap(slot) if slot.tabs_node == node) {
                return None;
            }
            let (bar, delta) = frame.drag_scroll(hover.local, node)?;
            Some((delta, bar.strip.max_scroll_offset))
        }) {
            self.scroll_tabs(node, delta, limit, cx);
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
                .map(|bar| bar.strip.scroll_offset)
        };
        if self.frame(stamp).and_then(offset) == offset(next) {
            return;
        }
        let session = self.window_session(stamp);
        let weak = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |ws, cx| {
                if session.matches(ws, window)
                    && let Some(hover) = ws.hover.filter(|hover| {
                        !hover.external && hover.stamp == stamp && ws.core.is_dragging()
                    })
                {
                    ws.update_drag(stamp, hover.at, hover.modifiers, window, cx);
                    ws.flush_effects(cx);
                }
            });
        });
    }

    fn poll_hover(&mut self, cx: &mut Context<Self>) {
        self.hover_timer = None;
        let valid = self.hover.is_some_and(|hover| {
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
                self.core.clear_external_drag();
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
        let hovering = self.hover.filter(|hover| hover.stamp == stamp);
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
            Gesture::Armed { .. } => None,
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
