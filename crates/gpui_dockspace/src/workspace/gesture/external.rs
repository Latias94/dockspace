use dockspace::{
    DockError, DragUpdate, ExternalDragPreview, ExternalDropTarget, LogicalPoint, SolvedOverlay,
    SurfaceId,
};
use dockspace_host::{
    drop_guard::{DropFrame, PendingDropGuard},
    gesture::GesturePhase,
    timing::FrameDemand,
};
use gpui::{App, Context, Pixels, Point, Task, Window};
use std::time::Duration;

use super::window_point;
use crate::element::{DropHit, FrameGeometry, local_point};
use crate::multiview_bridge::{Stamp, WindowSession};
use crate::workspace::{DockWorkspace, Metrics};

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

pub(in super::super) struct HoverTimer {
    deadline: Duration,
    _task: Task<()>,
}

impl DockWorkspace {
    pub(crate) fn external_drag_pointer(&self, stamp: Stamp) -> Option<LogicalPoint> {
        self.hover
            .as_ref()
            .filter(|hover| hover.external && hover.stamp == stamp)
            .map(|hover| hover.local)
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

    pub(in super::super) fn clear_ended_external_drag(
        &mut self,
        stamp: Stamp,
        cx: &mut Context<Self>,
    ) {
        if !cx.has_active_drag()
            && self
                .hover
                .as_ref()
                .is_some_and(|hover| hover.gpui_drag && hover.stamp == stamp)
        {
            self.clear_external_drag(cx);
        }
    }

    pub(in super::super) fn schedule_timer(&mut self, cx: &Context<Self>) {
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

    pub(in super::super) fn schedule_drag_scroll(&mut self, cx: &Context<Self>) {
        let wake = self
            .hover
            .as_ref()
            .filter(|h| self.core.is_dragging() && !h.external && self.resample.is_none())
            .and_then(|hover| {
                let (_, step) = self.frame(hover.stamp)?.drag_scroll(
                    hover.local,
                    hover.tab?.tabs_node,
                    Duration::ZERO,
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
            let (strip, step) = frame.drag_scroll(local, node, Duration::from_millis(16))?;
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

    pub(in super::super) fn refresh_drag_after_scroll(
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
}
