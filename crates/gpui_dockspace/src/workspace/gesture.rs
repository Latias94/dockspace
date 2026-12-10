use dockspace::{
    Axis, DockError, DockSide, DragModifiers, DragSource, DragUpdate, ExternalDragPreview,
    ExternalDropTarget, FloatingId, JunctionId, LogicalPoint, LogicalRect, ResizeEdge,
    SolvedOverlay, SplitterAdjustment, SplitterId, SurfaceId, TabDropSlot,
};
use gpui::{
    App, Context, CursorStyle, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, Task, Window,
};

use super::{DockWorkspace, Metrics, offset_in};
use crate::element::local_point;
use crate::multiview_bridge::{Stamp, sample_desktop};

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
            Self::FloatingMove(_) => CursorStyle::ClosedHand,
            Self::FloatingEdge(_, edge) => match edge {
                ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
                ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
                ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
                ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
            },
        }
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

#[derive(Clone, Copy)]
pub(super) struct DragHover {
    stamp: Stamp,
    at: Point<Pixels>,
    tab: Option<TabDropSlot>,
    external: bool,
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
        self.clear_interaction();
        self.flush_effects(cx);
    }

    pub(crate) fn clear_interaction(&mut self) {
        self.gesture = None;
        self.menu = None;
        self.hover = None;
        self.hover_timer = None;
        self.core.cancel_all_gestures();
    }

    pub(crate) fn lost_capture(&mut self, stamp: Stamp, cx: &mut Context<Self>) {
        if self.gesture.is_some_and(|gesture| gesture.stamp() == stamp)
            || self.menu.is_some_and(|menu| menu.stamp == stamp)
            || self.hover.is_some_and(|hover| hover.stamp == stamp)
        {
            self.cancel_active_gestures(cx);
        }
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
        let node = match source {
            DragSource::Tab { tabs, .. } | DragSource::Tabs(tabs) | DragSource::Pane(tabs) => {
                Some(tabs)
            }
            _ => None,
        };
        let local = local_point(position, frame.bounds.origin).unwrap_or(LogicalPoint::ZERO);
        let rect = node
            .and_then(|node| {
                layout
                    .all_tabs()
                    .find(|t| t.node == node)
                    .map(|t| t.bounds)
                    .or_else(|| {
                        layout
                            .all_panes()
                            .find(|pane| pane.node == node)
                            .map(|pane| pane.layout_bounds)
                    })
            })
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
        self.clear_interaction();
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
            skin: self.skin.as_ref(),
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
            cursor: control.cursor(),
        });
        self.hover = None;
        self.menu = None;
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
            .core
            .floating_bounds(stamp.surface, id)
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
                let travel = position - start;
                if travel.x.abs().max(travel.y.abs()) < gpui::px(5.0) {
                    return;
                }
                let origin = local_point(start, frame.bounds.origin).unwrap_or(at);
                let size = (
                    rect.width().clamp(240.0, 580.0),
                    rect.height().clamp(180.0, 420.0),
                );
                let grab = offset_in(rect, origin);
                let grab =
                    LogicalPoint::new(grab.x().clamp(0.0, size.0), grab.y().clamp(0.0, 28.0))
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
                    skin: self.skin.as_ref(),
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
                    let _ = self.core.commit_drag();
                    true
                }
                Gesture::Resize { .. } => {
                    if let Some(at) = self
                        .frame(stamp)
                        .and_then(|frame| local_point(event.position, frame.bounds.origin))
                    {
                        let metrics = Metrics {
                            skin: self.skin.as_ref(),
                            panels: &self.panels,
                            cx,
                        };
                        let _ = self.core.update_resize(at, &metrics);
                    }
                    let _ = self.core.commit_resize();
                    true
                }
            };
            self.cancel_active_gestures(cx);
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
        false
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
        let mut desktop = if let Some(sampler) = sampler {
            sampler(window, cx)
        } else {
            sample_desktop(&self.windows, window, cx)
        };
        let desktop_hit = desktop
            .as_ref()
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
        if desktop_hit.is_some() && accepted.is_none() {
            // Internal GPUI overlays are application chrome for desktop targeting purposes.
            if let Some(desktop) = desktop.as_mut() {
                desktop.hovered_surface = None;
                desktop.hovered_local_pos = None;
                desktop.over_own_chrome = true;
            }
        }
        let mut update = self.drag_update(accepted, desktop, modifiers, cx);
        if modifiers.shift {
            update.tab_slot = None;
        }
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
            skin: self.skin.as_ref(),
            panels: &self.panels,
            cx,
        };
        let _ = self.core.update_drag(&update, &metrics);
        if !floatable {
            self.core.policy_mut().allow_contained_floating = floating_policy;
            self.core.policy_mut().allow_multiview = multiview_policy;
        }
        self.hover = accepted;
    }

    fn drag_update(
        &self,
        hover: Option<DragHover>,
        desktop: Option<dockspace::DesktopDragInput>,
        modifiers: Modifiers,
        cx: &App,
    ) -> DragUpdate {
        let surface = hover.map(|hover| hover.stamp.surface);
        DragUpdate {
            surface,
            local_pos: hover
                .and_then(|hover| local_point(hover.at, self.frame(hover.stamp)?.bounds.origin)),
            surface_bounds: surface
                .and_then(|surface| self.last_layout(surface).map(|layout| layout.bounds)),
            tab_slot: hover.and_then(|hover| hover.tab),
            direction: self.direction,
            modifiers: DragModifiers {
                suppress_docking: modifiers.shift,
                preserve_group_as_layout_tab: modifiers.alt,
            },
            now: self.now(cx),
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
        let hits = |window: &Window| frame.drop_at(at, window);
        let tab = if handle == current.window_handle() {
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
            tab: tab.tab,
            external,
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
                overlay: SolvedOverlay::default(),
                next_timer: None,
            });
        };
        let bounds = self
            .last_layout(surface)
            .ok_or(DockError::UnknownSurface(surface))?
            .bounds;
        let origin = self
            .frame(stamp)
            .ok_or(DockError::UnknownSurface(surface))?
            .bounds
            .origin;
        let at = local_point(position, origin)
            .ok_or(DockError::InvalidMove("invalid pointer position"))?;
        let metrics = Metrics {
            skin: self.skin.as_ref(),
            panels: &self.panels,
            cx,
        };
        let preview = self.core.update_external_drag(
            surface,
            at,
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
        let target = self
            .update_external_drag(surface, position, window, cx)
            .ok()
            .and_then(|preview| preview.target);
        self.clear_external_drag(cx);
        if let Some(target) = target
            && let Some(handler) = self.external_drop_handler.clone()
        {
            let weak = cx.weak_entity();
            let stamp = self.window_stamp(window)?;
            window.defer(cx, move |window, cx| {
                if weak.upgrade().is_some_and(|workspace| {
                    let ws = workspace.read(cx);
                    ws.window_stamp(window) == Some(stamp)
                        && ws
                            .frame(stamp)
                            .is_some_and(|frame| frame.drop_at(position, window).is_some())
                }) {
                    handler(target, window, cx);
                }
            });
        }
        target
    }

    /// Clears the external data drag preview.
    pub fn clear_external_drag(&mut self, cx: &mut Context<Self>) {
        if self.hover.is_some_and(|hover| hover.external) {
            self.hover = None;
        }
        self.core.clear_external_drag();
        self.flush_effects(cx);
    }

    pub(super) fn schedule_timer(&mut self, cx: &Context<Self>) {
        let deadline = self.core.next_timer_deadline();
        if self.hover_timer.as_ref().map(|timer| timer.deadline) == deadline {
            return;
        }
        self.hover_timer = deadline.map(|deadline| {
            let timer = cx
                .background_executor()
                .timer(deadline.saturating_sub(self.now(cx)));
            let task = cx.spawn(async move |weak, cx| {
                timer.await;
                let _ = weak.update(cx, Self::poll_hover);
            });
            HoverTimer {
                deadline,
                _task: task,
            }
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
                    frame
                        .drop_at(hover.at, window)
                        .is_some_and(|hit| hit.tab == hover.tab)
                })
                .unwrap_or(false)
        });
        if valid {
            self.core.poll_timers(self.now(cx));
        } else if self.hover.take().is_some_and(|hover| hover.external) {
            self.core.clear_external_drag();
        } else if self.core.is_dragging() {
            let update = self.drag_update(None, None, Modifiers::default(), cx);
            let metrics = Metrics {
                skin: self.skin.as_ref(),
                panels: &self.panels,
                cx,
            };
            let _ = self.core.update_drag(&update, &metrics);
        }
        self.flush_effects(cx);
    }

    pub(crate) fn gesture_cursor(&self, stamp: Stamp) -> Option<CursorStyle> {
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
        self.edit(cx, |core| core.toggle_edge_dock(surface, side))
            .ok();
    }

    pub(crate) fn menu_anchor(&self, stamp: Stamp, at: Point<Pixels>) -> Option<LogicalRect> {
        let frame = self.frame(stamp)?;
        let at = local_point(at, frame.bounds.origin)?;
        LogicalRect::new(at.x(), at.y(), 1.0, 1.0).ok()
    }
}
