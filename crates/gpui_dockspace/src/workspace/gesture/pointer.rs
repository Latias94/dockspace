use dockspace::{
    DesktopDragInput, DockError, DragHoverState, DragModifiers, DragSource, DragStatus, DragUpdate,
    FloatingId, LogicalPoint, SplitterAdjustment, TabDropSlot,
};
use dockspace_host::{
    drag::{DragPillDescriptor, DragPillOptions, resolve_drag_pill},
    press::PressOutcome,
};
use gpui::{
    App, Context, CursorStyle, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, Window,
};

use super::{Gesture, Press, ResizeControl, window_point};
use crate::element::{DropHit, local_point};
use crate::multiview_bridge::{Stamp, sample_desktop};
use crate::workspace::{DockWorkspace, Metrics, offset_in};

#[derive(Clone)]
pub(in super::super) struct DragHover {
    pub(super) stamp: Stamp,
    pub(super) at: Point<Pixels>,
    pub(super) local: LogicalPoint,
    pub(super) tab: Option<TabDropSlot>,
    pub(super) external: bool,
    pub(super) gpui_drag: bool,
    pub(super) modifiers: Modifiers,
    pub(super) status: Option<DragStatus>,
}

impl DockWorkspace {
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
            DragPillOptions {
                docking_with_shift: self.docking_with_shift,
                supports_tear_off: self.supports_live_tear_off(window),
            },
        );
        Some((hover.local, source, pill))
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

    pub(super) fn update_drag(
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

    pub(super) fn drag_update(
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

    pub(super) fn drag_hover(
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
}
