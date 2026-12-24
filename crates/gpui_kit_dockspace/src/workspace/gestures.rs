//! Pointer handling for docking drags, floating moves, and resizes.

use std::time::Duration;

use dockspace::{
    ActiveResizeTarget, Axis, DockSide, DragCommitOutcome, DragHoverState, DragModifiers,
    DragSource, FloatingId, JunctionId, LogicalPoint, NodeId, ResizeEdge, SplitterAdjustment,
    SplitterId, SurfaceId, TabKey,
};
use dockspace_host::gesture::GesturePhase;
use gpui::{Context, CursorStyle, Modifiers, Pixels, Point, SharedString, Window};

use crate::multiview_bridge::{invalidate_monitor_cache, point_to_logical};

use super::{DockWorkspace, SurfaceInstance, WorkspaceMetrics};

impl DockWorkspace {
    /// Returns whether any docking drag, resize, external drag, or armed tab/pane gesture is currently active.
    #[must_use]
    pub fn has_active_gesture(&self) -> bool {
        self.presses.captured().is_some() || self.gestures.has_active_gesture(&self.dockspace)
    }

    /// Arms a tab drag gesture from `start_pos`; once the pointer moves past the drag threshold,
    /// `dockspace` begins dragging `DragSource::Tab { tabs: tabs_node, key }`.
    #[allow(clippy::too_many_arguments)]
    pub fn arm_tab_drag(
        &mut self,
        surface: SurfaceId,
        tabs_node: NodeId,
        key: TabKey,
        start_pos: Point<Pixels>,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        self.arm_drag(
            surface,
            DragSource::Tab {
                tabs: tabs_node,
                key,
            },
            start_pos,
            title,
            window,
        );
    }

    /// Arms a drag of the entire tab group from `start_pos`.
    pub fn arm_tabs_group_drag(
        &mut self,
        surface: SurfaceId,
        tabs_node: NodeId,
        start_pos: Point<Pixels>,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        self.arm_drag(
            surface,
            DragSource::Tabs(tabs_node),
            start_pos,
            title,
            window,
        );
    }

    /// Arms a bare-pane drag gesture from `start_pos` so custom pane headers can start drags.
    pub fn arm_pane_drag(
        &mut self,
        surface: SurfaceId,
        pane_node: NodeId,
        start_pos: Point<Pixels>,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        self.arm_drag(
            surface,
            DragSource::Pane(pane_node),
            start_pos,
            title,
            window,
        );
    }

    /// Starts moving a contained floating frame or docking it when Alt is held.
    pub fn begin_floating_move_or_drag(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        window_pos: Point<Pixels>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        let _ = self.dockspace.bring_floating_to_front(surface, floating);
        let (_, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        if modifiers.alt {
            let (grab_offset, size) =
                self.drag_geometry_for_source(surface, DragSource::Floating(floating), local, cx);
            self.active_drag_title = self.title_for_floating(floating, cx);
            if let Ok(source_surface) =
                self.dockspace
                    .begin_drag(DragSource::Floating(floating), grab_offset, Some(size))
            {
                self.external_drag_pointer = None;
                self.active_drag_status = None;
                self.active_gesture_surface = self.current_surface_instance(source_surface);
                self.active_floating_move = None;
                self.active_resize_cursor = None;
            }
        } else if self
            .dockspace
            .begin_floating_move(surface, floating, local)
            .is_ok()
        {
            self.external_drag_pointer = None;
            self.active_drag_status = None;
            self.active_gesture_surface = self.current_surface_instance(surface);
            self.active_floating_move = Some((surface, floating));
            self.active_resize_cursor = Some(CursorStyle::ClosedHand);
            self.last_pointer_state = self
                .active_gesture_surface
                .map(|instance| (instance, window_pos));
        }
        self.sync_and_notify(cx);
    }

    /// Starts resizing a split or grid divider at `window_pos`.
    pub fn begin_splitter_drag(
        &mut self,
        surface: SurfaceId,
        splitter: SplitterId,
        window_pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        let axis = self
            .last_layouts
            .get(&surface)
            .and_then(|l| l.all_splitters().find(|s| s.id == splitter))
            .map(|s| s.axis);
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
            detached: self.live_preview_mount.as_ref(),
        };
        if self
            .dockspace
            .begin_splitter_resize(surface, splitter, local, bounds, self.direction, &metrics)
            .is_ok()
        {
            self.external_drag_pointer = None;
            self.active_drag_status = None;
            self.active_gesture_surface = self.current_surface_instance(surface);
            self.active_floating_move = None;
            self.active_resize_cursor = axis.map(|a| match a {
                Axis::Horizontal => CursorStyle::ResizeLeftRight,
                Axis::Vertical => CursorStyle::ResizeUpDown,
            });
        }
        self.sync_and_notify(cx);
    }

    pub(crate) fn equalize_resize(
        &mut self,
        surface: SurfaceId,
        target: ActiveResizeTarget,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        let (bounds, _) = self.surface_logical_bounds(surface);
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
            detached: self.live_preview_mount.as_ref(),
        };
        if let ActiveResizeTarget::Junction(id) = target {
            let _ = self
                .dockspace
                .equalize_junction(surface, id, bounds, self.direction, &metrics);
        } else if let ActiveResizeTarget::Splitter(splitter) = target {
            let _ = self.dockspace.adjust_splitter(
                surface,
                splitter,
                SplitterAdjustment::Equalize { all: false },
                bounds,
                self.direction,
                &metrics,
            );
        }
        self.sync_and_notify(cx);
    }

    pub(crate) fn begin_junction_drag(
        &mut self,
        surface: SurfaceId,
        junction: JunctionId,
        window_pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
            detached: self.live_preview_mount.as_ref(),
        };
        if self
            .dockspace
            .begin_junction_resize(surface, junction, local, bounds, self.direction, &metrics)
            .is_ok()
        {
            self.external_drag_pointer = None;
            self.active_drag_status = None;
            self.active_gesture_surface = self.current_surface_instance(surface);
            self.active_floating_move = None;
            self.active_resize_cursor = Some(CursorStyle::Crosshair);
        }
        self.sync_and_notify(cx);
    }

    pub(crate) fn begin_edge_dock_drag(
        &mut self,
        surface: SurfaceId,
        side: DockSide,
        window_pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
            detached: self.live_preview_mount.as_ref(),
        };
        if self
            .dockspace
            .begin_edge_dock_resize(surface, side, local, bounds, self.direction, &metrics)
            .is_ok()
        {
            self.external_drag_pointer = None;
            self.active_drag_status = None;
            self.active_gesture_surface = self.current_surface_instance(surface);
            self.active_floating_move = None;
            self.active_resize_cursor = Some(match side.physical(self.direction) {
                DockSide::Left | DockSide::Right => CursorStyle::ResizeLeftRight,
                DockSide::Top | DockSide::Bottom => CursorStyle::ResizeUpDown,
            });
        }
        self.sync_and_notify(cx);
    }

    pub(crate) fn begin_floating_resize_drag(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        edge: ResizeEdge,
        window_pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        let (_, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        if self
            .dockspace
            .begin_floating_resize(surface, floating, edge, local)
            .is_ok()
        {
            self.external_drag_pointer = None;
            self.active_drag_status = None;
            self.active_gesture_surface = self.current_surface_instance(surface);
            self.active_floating_move = None;
            self.active_resize_cursor = Some(match edge {
                ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
                ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
                ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
                ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
            });
        }
        self.sync_and_notify(cx);
    }

    /// Cancels any active drag, resize, or armed tab/pane gesture cleanly.
    ///
    /// Returns `true` if any active gesture was cancelled.
    pub fn cancel_active_gestures(&mut self, cx: &mut Context<Self>) -> bool {
        self.ensure_bound_core(cx);
        let cancelled = self.cancel_gestures();
        if cancelled {
            self.sync_and_notify(cx);
        }
        cancelled
    }

    pub(super) fn cancel_gestures(&mut self) -> bool {
        let had_press = self.presses.captured().is_some();
        let had_external_pointer = self.external_drag_pointer.take().is_some();
        let cancelled =
            self.gestures.cancel_all(&mut self.dockspace) || had_press || had_external_pointer;
        self.presses.cancel();
        self.clear_gesture_state();
        cancelled
    }

    pub(super) fn clear_gesture_state(&mut self) {
        invalidate_monitor_cache();
        self.scroll_sample = None;
        self.scroll_demand = dockspace_host::timing::FrameDemand::default();
        if self.presses.captured().is_some() {
            self.presses.cancel();
        }
        self.active_gesture_surface = None;
        self.active_floating_move = None;
        self.active_resize_cursor = None;
        self.drag_pointer = None;
        self.last_pointer_state = None;
        self.active_drag_modifiers = DragModifiers::default();
        self.active_drag_status = None;
        self.active_drag_title = SharedString::default();
    }

    pub(super) fn reset_interaction_state(&mut self) {
        self.cancel_gestures();
        self.hovered_tab = None;
        self.resize_hover.reset();
        self.hover_timer = None;
        self.external_drop_allowed = false;
        self.tab_context_menu = None;
        self.live_preview_mount = None;
        self.solve_buffers.clear();
        self.last_layouts.clear();
        self.measured_tab_bars.clear();
        self.surface_geometries.clear();
        self.tab_scroll_handles.clear();
        self.rtl_initial_reveal.clear();
        self.focused_nodes.clear();
        for record in self
            .surface_windows
            .values_mut()
            .filter_map(|state| state.record.as_mut())
        {
            record.drop_hitboxes.clear();
            record.focus_scope = None;
            record.element_bounds = gpui::Bounds::default();
        }
    }

    pub(crate) fn active_gesture_cursor(&self, instance: SurfaceInstance) -> Option<CursorStyle> {
        let owns_gesture = self.owns_gesture(instance);
        if self.dockspace.is_dragging()
            && (owns_gesture
                || self
                    .drag_pointer
                    .is_some_and(|(surface, _)| surface == instance.surface()))
        {
            match self.dockspace.active_drag_hover_state()? {
                DragHoverState::OwnChrome => None,
                DragHoverState::Target => Some(CursorStyle::ClosedHand),
                DragHoverState::PolicyRejected => Some(CursorStyle::OperationNotAllowed),
                DragHoverState::OutsideWorkspace => Some(CursorStyle::OpenHand),
                DragHoverState::ForeignWindow => Some(CursorStyle::Arrow),
            }
        } else if owns_gesture && self.dockspace.is_resizing() {
            self.active_resize_cursor
        } else if self
            .external_drag_pointer
            .is_some_and(|pointer| pointer.instance == instance)
            && !self.external_drop_allowed
        {
            Some(CursorStyle::OperationNotAllowed)
        } else {
            None
        }
    }

    fn drag_geometry_for_source(
        &self,
        surface: SurfaceId,
        source: DragSource,
        local_pos: LogicalPoint,
        cx: &gpui::App,
    ) -> (LogicalPoint, (f64, f64)) {
        let bounds = self
            .last_layouts
            .get(&surface)
            .and_then(|layout| layout.drag_source_bounds(source));
        let (w, h) = bounds.map_or((440.0, 320.0), |r| {
            (
                r.width().clamp(280.0, 640.0),
                r.height().clamp(200.0, 480.0),
            )
        });
        let title_h = f64::from(self.skin.floating_title_bar_height(cx)).clamp(0.0, h);
        let grab = bounds.map_or_else(
            || LogicalPoint::new(24.0, (title_h * 0.5).clamp(0.0, h)).unwrap_or(LogicalPoint::ZERO),
            |r| {
                let gx = (local_pos.x() - r.x()).clamp(16.0, (w - 16.0).max(16.0));
                let gy = if title_h > 0.0 {
                    (local_pos.y() - r.y()).clamp(8.0_f64.min(title_h), title_h)
                } else {
                    0.0
                };
                LogicalPoint::new(gx, gy).unwrap_or(LogicalPoint::ZERO)
            },
        );
        (grab, (w, h))
    }

    pub(crate) fn gesture_belongs_to(&self, surface: SurfaceId) -> bool {
        self.active_gesture_surface
            .is_none_or(|owner| self.current_surface_instance(surface) == Some(owner))
    }

    pub(crate) fn routes_gesture_to(&self, instance: SurfaceInstance) -> bool {
        self.has_active_gesture()
            && (self.active_gesture_surface == Some(instance) || self.is_dragging())
    }

    pub(crate) fn owns_gesture(&self, instance: SurfaceInstance) -> bool {
        self.has_active_gesture() && self.active_gesture_surface == Some(instance)
    }

    pub(crate) fn gesture_capture_lost(&self, instance: SurfaceInstance, window: &Window) -> bool {
        self.owns_gesture(instance)
            && self.gesture_capture.is_some_and(|(owner, _, hitbox)| {
                owner == instance && window.captured_hitbox() != Some(hitbox)
            })
    }

    pub(super) fn claim_gesture_pointer(&mut self, instance: SurfaceInstance, window: &mut Window) {
        if self.owns_gesture(instance)
            && self.matches_window(instance, window)
            && self.gesture_capture.is_none()
            && let Some(hitbox) = self
                .window_record(instance.surface())
                .and_then(|record| record.drop_hitboxes.first())
        {
            window.capture_pointer(hitbox.id);
            self.gesture_capture = Some((instance, window.window_handle(), hitbox.id));
        }
    }

    pub(super) fn sync_gesture_capture(&mut self, cx: &mut Context<Self>) {
        if let Some((instance, handle, hitbox)) = self.gesture_capture {
            if !self.owns_gesture(instance) {
                self.gesture_capture = None;
                let workspace = cx.weak_entity();
                cx.defer(move |cx| {
                    if workspace.upgrade().is_some_and(|ws| {
                        ws.read(cx)
                            .gesture_capture
                            .is_some_and(|(_, current_window, current)| {
                                current_window == handle && current == hitbox
                            })
                    }) {
                        return;
                    }
                    let _ = handle.update(cx, |_, window, _| {
                        if window.captured_hitbox() == Some(hitbox) {
                            window.release_pointer();
                        }
                    });
                });
            }
        } else if self.has_active_gesture()
            && let Some(instance) = self.active_gesture_surface
            && let Some(handle) = self
                .window_record(instance.surface())
                .map(|record| record.handle)
        {
            let workspace = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    let _ =
                        workspace.update(cx, |ws, _| ws.claim_gesture_pointer(instance, window));
                });
            });
        }
    }

    pub(crate) fn resize_hover(&self, instance: SurfaceInstance) -> Option<&ActiveResizeTarget> {
        self.resize_hover
            .timer
            .revealed()
            .filter(|(owner, _)| *owner == instance)
            .map(|(_, target)| target)
    }

    pub(crate) fn resize_hover_target(
        &self,
        instance: SurfaceInstance,
    ) -> Option<&ActiveResizeTarget> {
        self.resize_hover
            .hovered
            .as_ref()
            .filter(|(owner, _)| *owner == instance)
            .map(|(_, target)| target)
    }

    fn update_resize_hover(
        &mut self,
        instance: SurfaceInstance,
        target: Option<ActiveResizeTarget>,
        cx: &mut Context<Self>,
    ) {
        let next = target.map(|target| (instance, target));
        let now = self.now(cx);
        let update = self.resize_hover.timer.update(next.clone(), now);
        self.resize_hover.hovered = next;
        if update.changed {
            cx.notify();
        }
        if self
            .resize_hover
            .wake
            .as_ref()
            .map(|(deadline, _)| *deadline)
            != update.next_deadline
        {
            if let Some(deadline) = update.next_deadline {
                self.schedule_resize_hover_wake(deadline, now, cx);
            } else {
                self.resize_hover.wake = None;
            }
        }
    }

    fn schedule_resize_hover_wake(
        &mut self,
        deadline: Duration,
        now: Duration,
        cx: &mut Context<Self>,
    ) {
        let timer = cx.background_executor().timer(deadline.saturating_sub(now));
        let task = cx.spawn(async move |ws, cx| {
            timer.await;
            let _ = ws.update(cx, |ws, cx| {
                if ws.resize_hover.wake.as_ref().map(|(due, _)| *due) != Some(deadline) {
                    return;
                }
                ws.resize_hover.wake = None;
                let now = ws.now(cx);
                let Some(current) = ws.resize_hover.hovered.clone() else {
                    return;
                };
                if !ws.live_surface_instance(current.0) {
                    let was_revealed = ws.resize_hover.timer.revealed().is_some();
                    ws.resize_hover.reset();
                    if was_revealed {
                        cx.notify();
                    }
                    return;
                }
                let update = ws.resize_hover.timer.update(Some(current), now);
                if update.changed {
                    cx.notify();
                }
                if let Some(next_deadline) = update.next_deadline {
                    ws.schedule_resize_hover_wake(next_deadline, now, cx);
                }
            });
        });
        self.resize_hover.wake = Some((deadline, task));
    }

    pub(crate) fn clear_resize_hover(&mut self, instance: SurfaceInstance, cx: &mut Context<Self>) {
        if self.resize_hover.hovered_instance() == Some(instance) {
            self.update_resize_hover(instance, None, cx);
        }
    }

    pub(crate) fn is_resizing(&self) -> bool {
        matches!(
            self.gestures.phase(&self.dockspace),
            GesturePhase::Resize(_)
        )
    }

    pub(crate) fn is_dragging(&self) -> bool {
        matches!(
            self.gestures.phase(&self.dockspace),
            GesturePhase::InternalDrag(_)
        )
    }

    pub(crate) fn handle_window_deactivated(
        &mut self,
        instance: SurfaceInstance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.matches_window(instance, window) {
            self.dismiss_tab_context_menu(instance, window, cx);
            self.clear_resize_hover(instance, cx);
            if self
                .presses
                .last_click()
                .is_some_and(|click| click.instance == instance)
            {
                self.presses.cancel();
            }
            if self.active_gesture_surface == Some(instance) {
                self.cancel_active_gestures(cx);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_pointer_move(
        &mut self,
        instance: SurfaceInstance,
        window_pos: Point<Pixels>,
        modifiers: Modifiers,
        resize_hover: Option<ActiveResizeTarget>,
        surface_unoccluded: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        if !self.live_surface_instance(instance) {
            return;
        }
        let surface = instance.surface();
        self.last_pointer_state = Some((instance, window_pos));
        if self.dockspace.is_resizing() {
            if modifiers.alt
                && let Some((fl_surface, floating)) = self.active_floating_move
                && fl_surface == surface
            {
                self.transition_floating_move_to_dock_drag(
                    surface,
                    floating,
                    window_pos,
                    modifiers,
                    surface_unoccluded,
                    window,
                    cx,
                );
                return;
            }
            let (_, origin) = self.surface_logical_bounds(surface);
            let local = point_to_logical(window_pos, origin);
            let metrics = WorkspaceMetrics {
                panels: &self.panels,
                skin: &self.skin,
                cx,
                detached: self.live_preview_mount.as_ref(),
            };
            if self
                .dockspace
                .update_resize(local, &metrics)
                .unwrap_or(false)
            {
                self.sync_and_notify(cx);
            }
            return;
        }

        // 2. Promote armed tab/pane press into active docking drag once past threshold.
        if let Some((source, start)) = self.drag_press(instance, window_pos) {
            let (_, origin) = self.surface_logical_bounds(surface);
            let start_local = LogicalPoint::new(
                start.x() - f64::from(origin.x),
                start.y() - f64::from(origin.y),
            )
            .unwrap_or(LogicalPoint::ZERO);
            let (grab_offset, size) =
                self.drag_geometry_for_source(surface, source, start_local, cx);
            if let Ok(source_surface) = self.dockspace.begin_drag(source, grab_offset, Some(size)) {
                self.active_gesture_surface = self.current_surface_instance(source_surface);
                self.active_floating_move = None;
                self.active_resize_cursor = None;
            } else {
                self.clear_gesture_state();
            }
        }

        // 3. Active docking drag.
        if self.dockspace.is_dragging() {
            let _ = self.dispatch_drag_update(
                surface,
                window_pos,
                modifiers,
                surface_unoccluded,
                window,
                cx,
            );
            self.sync_and_notify(cx);
            return;
        }

        if self.active_gesture_surface == Some(instance) && !self.has_active_gesture() {
            self.clear_gesture_state();
            self.sync_gesture_capture(cx);
        }
        self.update_resize_hover(instance, resize_hover, cx);
    }

    pub(crate) fn handle_modifiers_changed(
        &mut self,
        surface: SurfaceId,
        modifiers: Modifiers,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        if !self.gesture_belongs_to(surface) {
            return;
        }
        let Some((instance, window_pos)) = self.last_pointer_state else {
            return;
        };
        if instance.surface() != surface || !self.matches_window(instance, window) {
            return;
        }
        let surface_unoccluded = self.window_record(surface).is_some_and(|rec| {
            rec.drop_hitboxes
                .iter()
                .any(|hitbox| hitbox.is_hovered_at(window_pos, window))
        });
        if modifiers.alt
            && self.dockspace.is_resizing()
            && let Some((fl_surface, floating)) = self.active_floating_move
            && fl_surface == surface
        {
            self.transition_floating_move_to_dock_drag(
                surface,
                floating,
                window_pos,
                modifiers,
                surface_unoccluded,
                window,
                cx,
            );
            return;
        }
        if self.dockspace.is_dragging() {
            let _ = self.dispatch_drag_update(
                surface,
                window_pos,
                modifiers,
                surface_unoccluded,
                window,
                cx,
            );
            self.sync_and_notify(cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn transition_floating_move_to_dock_drag(
        &mut self,
        surface: SurfaceId,
        floating: FloatingId,
        window_pos: Point<Pixels>,
        modifiers: Modifiers,
        surface_unoccluded: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (_, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        let (grab_offset, size) =
            self.drag_geometry_for_source(surface, DragSource::Floating(floating), local, cx);
        if let Ok(source_surface) = self
            .dockspace
            .transition_floating_move_to_drag(grab_offset, Some(size))
        {
            self.active_floating_move = None;
            self.active_resize_cursor = None;
            self.active_drag_title = self.title_for_floating(floating, cx);
            self.active_gesture_surface = self.current_surface_instance(source_surface);
            let _ = self.dispatch_drag_update(
                surface,
                window_pos,
                modifiers,
                surface_unoccluded,
                window,
                cx,
            );
            self.sync_and_notify(cx);
        }
    }

    pub(crate) fn handle_pointer_up(
        &mut self,
        surface: SurfaceId,
        window_pos: Point<Pixels>,
        modifiers: Modifiers,
        surface_unoccluded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        if self.dockspace.is_resizing() {
            let (_, origin) = self.surface_logical_bounds(surface);
            let local = point_to_logical(window_pos, origin);
            let metrics = WorkspaceMetrics {
                panels: &self.panels,
                skin: &self.skin,
                cx,
                detached: self.live_preview_mount.as_ref(),
            };
            let _ = self.dockspace.update_resize(local, &metrics);
            let _ = self.dockspace.commit_resize();
            self.clear_gesture_state();
            self.sync_and_notify(cx);
            return;
        }
        if self.dockspace.is_dragging() {
            let origin = self.active_gesture_surface.map(SurfaceInstance::surface);
            // A release consumes the last measured slots without scrolling again.
            self.last_pointer_state = None;
            let updated = self.dispatch_drag_update(
                surface,
                window_pos,
                modifiers,
                surface_unoccluded,
                window,
                cx,
            );
            let moved = self
                .dockspace
                .active_drag_source()
                .and_then(|source| self.dockspace.items_in_drag_source(source).ok())
                .unwrap_or_default();
            match updated.and_then(|_| self.dockspace.commit_drag()) {
                Ok(DragCommitOutcome::NoOp) => {}
                Ok(_) => {
                    if let Some((item, location)) = moved.into_iter().find_map(|item| {
                        let location = self.dockspace.item_location(item)?;
                        (Some(location.surface) != origin && location.active)
                            .then_some((item, location))
                    }) {
                        self.focused_nodes.entry(location.surface).or_default().node =
                            Some(location.node);
                        let _ = self.dockspace.activate_item(item);
                    }
                }
                Err(_) => {
                    self.dockspace.cancel_drag();
                }
            }
        } else if self.presses.captured().is_some() {
            self.finish_tab_press(window_pos, window, cx);
        }
        self.clear_gesture_state();
        self.sync_and_notify(cx);
    }
}
