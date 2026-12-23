//! Local and desktop drop targeting, external drags, and hover dwell.

use std::time::Duration;

use dockspace::{
    DesktopDragInput, DockError, DragHoverState, DragModifiers, DragSource, DragStatus, DragUpdate,
    ExternalDragPreview, ExternalDropTarget, FloatingId, GuideClusterScope, LogicalPoint,
    SolvedOverlay, SurfaceId, SurfaceLayout, TabDropSlot, TabKey, TitleSource,
};
use dockspace_host::{
    drag::{DragPillDescriptor, DragPillOptions, resolve_drag_pill, resolve_external_tab_slot},
    drop_guard::{DropFrame, PendingDropGuard},
    gesture::GesturePhase,
    timing::FrameDemand,
};
use gpui::{App, Bounds, Context, Modifiers, Pixels, Point, SharedString, Window, point, px};

use crate::multiview_bridge::point_to_logical;
#[cfg(feature = "native-multiview")]
use crate::multiview_bridge::sample_desktop_drag;
use crate::skin::OverlayRenderContext;

use super::tab_bars::TabSlotHit;
use super::{DockWorkspace, ExternalDragPointer, SurfaceInstance, WorkspaceMetrics};

type DropSample = (DropFrame<(gpui::WindowId, gpui::Size<Pixels>)>, DragUpdate);

impl DockWorkspace {
    /// Updates an external data drag (e.g., dragging a file from a sidebar tree) over `surface`.
    pub fn update_external_drag(
        &mut self,
        surface: SurfaceId,
        window_pos: Point<Pixels>,
        tab_slot: Option<TabDropSlot>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<ExternalDragPreview, DockError> {
        self.ensure_bound_core(cx);
        let instance = self
            .current_surface_instance(surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        if self.gestures.phase(&self.dockspace) != GesturePhase::ExternalDrag {
            self.clear_gesture_state();
            self.gestures.begin_external_drag(&mut self.dockspace);
        }
        let pointer = ExternalDragPointer {
            instance,
            position: window_pos,
            tab_slot,
        };
        self.external_drag_pointer = Some(pointer);
        let hit = self.surface_hit_at(instance, window_pos, Some(window), cx);
        if hit.is_none() {
            // Another window is borrowed. Keep the preview empty until its hitboxes are available.
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |ws, cx| {
                    if ws.live_surface_instance(pointer.instance)
                        && ws.external_drag_pointer == Some(pointer)
                    {
                        let hit = ws.surface_hit_at(pointer.instance, pointer.position, None, cx)
                            == Some(true);
                        let _ = ws.refresh_external_drag(pointer, hit, cx);
                        ws.sync_and_notify(cx);
                    }
                });
            });
        }
        let preview = self.refresh_external_drag(pointer, hit == Some(true), cx)?;
        self.sync_and_notify(cx);
        Ok(preview)
    }

    fn refresh_external_drag(
        &mut self,
        pointer: ExternalDragPointer,
        hit: bool,
        cx: &App,
    ) -> Result<ExternalDragPreview, DockError> {
        self.external_drop_allowed = false;
        let surface = pointer.instance.surface();
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(pointer.position, origin);
        let mut slot_hit = if hit {
            self.external_tab_slot_at(pointer, local)
        } else {
            TabSlotHit::Blocked
        };
        if self.external_drag_pointer.is_some() {
            self.scroll_demand = FrameDemand::default();
            if let TabSlotHit::Gap(slot) = &slot_hit
                && self.auto_scroll_tab_bar_at(surface, slot.tabs_node, local, self.now(cx))
            {
                slot_hit = TabSlotHit::Blocked;
            }
        }
        let slot = match slot_hit {
            TabSlotHit::Gap(slot) => Some(slot),
            TabSlotHit::Outside => None,
            TabSlotHit::Blocked | TabSlotHit::NeedsResample => {
                self.dockspace.clear_external_drag();
                return Ok(ExternalDragPreview {
                    target: None,
                    overlay: SolvedOverlay::external_rejected(),
                    next_timer: None,
                });
            }
        };
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
            detached: self.live_preview_mount.as_ref(),
        };
        let mut preview = self.dockspace.update_external_drag(
            surface,
            local,
            bounds,
            self.direction,
            slot,
            &metrics,
            self.now(cx),
        )?;
        if let Some(layout) = self.last_layouts.get(&surface) {
            clip_unreachable_guides(&mut preview.overlay, layout, None);
        }
        self.external_drop_allowed = preview.overlay.drop_allowed;
        Ok(preview)
    }

    /// Re-samples the last external drag position and commits only a currently reachable target.
    /// The external drop handler runs in the target window outside the workspace borrow.
    pub fn finish_external_drag(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ExternalDropTarget> {
        self.ensure_bound_core(cx);
        let pointer = self.external_drag_pointer.take();
        self.scroll_sample = None;
        self.scroll_demand = FrameDemand::default();
        let release = pointer.filter(|_| commit).and_then(|pointer| {
            let handle = self.surface_window_handle(pointer.instance.surface())?;
            let sample = if handle == window.window_handle() {
                self.drop_sample(pointer, window, cx)
            } else {
                handle
                    .update(cx, |_, window, cx| self.drop_sample(pointer, window, cx))
                    .ok()?
            }?;
            let preview = self.refresh_external_drag(pointer, true, cx).ok()?;
            Some((pointer, handle, sample, preview))
        });
        let target = self.dockspace.clear_external_drag();
        self.gestures.end_external_drag(&mut self.dockspace);
        self.sync_and_notify(cx);
        if !commit {
            return target;
        }
        let (pointer, handle, (frame, update), preview) = release?;
        let target = target?;
        if let Some(handler) = self.external_drop_handler.clone() {
            let guard = PendingDropGuard::external(&self.dockspace, frame, &update, &preview)?;
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let Some(workspace) = weak.upgrade() else {
                    return;
                };
                let _ = handle.update(cx, |_, window, cx| {
                    let ws = workspace.read(cx);
                    let Some((frame, update)) = ws.drop_sample(pointer, window, cx) else {
                        return;
                    };
                    let metrics = WorkspaceMetrics {
                        panels: &ws.panels,
                        skin: &ws.skin,
                        cx,
                        detached: ws.live_preview_mount.as_ref(),
                    };
                    if guard.verify_external(&ws.dockspace, &frame, &update, &metrics)
                        == Some(target)
                    {
                        handler(target, window, cx);
                    }
                });
            });
        }
        Some(target)
    }

    fn drop_sample(
        &self,
        pointer: ExternalDragPointer,
        window: &Window,
        cx: &App,
    ) -> Option<DropSample> {
        let instance = pointer.instance;
        let surface = instance.surface();
        if !self.matches_window(instance, window)
            || !self.surface_hit_in_window(surface, pointer.position, window)
        {
            return None;
        }
        self.last_layout(surface)?;
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(pointer.position, origin);
        let mut update = DragUpdate::local(surface, local, bounds, self.direction, self.now(cx));
        let hit = self.external_tab_slot_at(pointer, local);
        update.tab_slot = match hit {
            TabSlotHit::Gap(slot) => Some(slot),
            TabSlotHit::Outside | TabSlotHit::Blocked | TabSlotHit::NeedsResample => None,
        };
        Some((
            DropFrame {
                stamp: instance.stamp,
                viewport: (window.window_handle().window_id(), window.viewport_size()),
                origin: point_to_logical(origin, Point::default()),
                size: bounds.size(),
                scale: f64::from(window.scale_factor()),
                blocked: matches!(hit, TabSlotHit::Blocked),
                needs_slot_resample: matches!(hit, TabSlotHit::NeedsResample),
            },
            update,
        ))
    }

    // A custom header may supply a more accurate gap than the estimated caret.
    // Never override measured slots, occluding controls, or a pending resample.
    fn external_tab_slot_at(
        &self,
        pointer: ExternalDragPointer,
        local: LogicalPoint,
    ) -> TabSlotHit {
        let surface = pointer.instance.surface();
        let hit = self.tab_slot_at(surface, local, None);
        if matches!(hit, TabSlotHit::NeedsResample) {
            return TabSlotHit::NeedsResample;
        }
        let header_hit_blocked = matches!(hit, TabSlotHit::Blocked);
        let (measured, estimated) = match hit {
            TabSlotHit::Gap(gap) => {
                let is_estimated = self
                    .measured_tab_bar(surface, gap.tabs_node)
                    .is_some_and(super::MeasuredTabBar::is_estimated);
                if is_estimated {
                    (None, Some(gap))
                } else {
                    (Some(gap), None)
                }
            }
            TabSlotHit::Outside | TabSlotHit::Blocked | TabSlotHit::NeedsResample => (None, None),
        };
        let validated_host = pointer.tab_slot.filter(|slot| {
            slot.surface == surface
                && match (estimated, self.measured_tab_bar(surface, slot.tabs_node)) {
                    (Some(gap), Some(_)) => gap.tabs_node == slot.tabs_node,
                    (None, None) => true,
                    _ => false,
                }
                && self.last_layout(surface).is_some_and(|layout| {
                    layout.tabs(slot.tabs_node).is_some_and(|tabs| {
                        slot.index <= tabs.members.len()
                            && layout
                                .owner_for_root(tabs.root)
                                .is_some_and(|owner| layout.topmost_hit_owner(local) == Some(owner))
                            && layout
                                .visible_header_bounds(tabs.node)
                                .is_some_and(|header| header.contains(local))
                    })
                })
        });
        let fallback = validated_host.or(estimated);
        match resolve_external_tab_slot(measured, fallback, header_hit_blocked) {
            Some(slot) => TabSlotHit::Gap(slot),
            None if header_hit_blocked => TabSlotHit::Blocked,
            None => TabSlotHit::Outside,
        }
    }

    pub(crate) fn active_drag_pill(&self) -> Option<DragPillDescriptor<'_>> {
        let source = self.dockspace.active_drag_source()?;
        let mut status = self.active_drag_status.clone()?;
        if let Some(live_hover) = self.dockspace.active_drag_hover_state()
            && live_hover != status.hover_state
        {
            status.hover_state = live_hover;
            if live_hover != DragHoverState::Target {
                status.target = None;
            }
        }
        Some(resolve_drag_pill(
            &self.dockspace,
            &status,
            source,
            self.active_drag_modifiers,
            DragPillOptions {
                docking_with_shift: self.docking_with_shift,
                supports_tear_off: self.supports_live_tear_off(),
            },
        ))
    }

    pub(crate) fn overlay_context<'a>(
        &self,
        surface: SurfaceId,
        surface_bounds: Bounds<Pixels>,
        overlay: &'a SolvedOverlay,
        cx: &App,
    ) -> OverlayRenderContext<'a> {
        if overlay.is_external_drag {
            return OverlayRenderContext {
                surface,
                surface_bounds,
                hover_state: None,
                drag_source: None,
                drag_title: SharedString::default(),
                pointer_pos: self
                    .external_drag_pointer
                    .filter(|pointer| pointer.instance.surface() == surface)
                    .map(|pointer| pointer.position - surface_bounds.origin),
                drag_modifiers: DragModifiers::default(),
                docking_with_shift: self.docking_with_shift,
                can_float: false,
                overlay,
                measured_tab_gap_x: None,
                estimated_tab_gap_x: None,
            };
        }
        let pointer = self
            .drag_pointer
            .and_then(|(target, point)| (target == surface).then_some(point));
        let source = self.dockspace.active_drag_source();
        let title = if self.active_drag_title.is_empty() {
            let pill_title = self
                .active_drag_pill()
                .and_then(|pill| pill.title)
                .or_else(|| source.and_then(|source| self.dockspace.drag_title_source(source)));
            let resolved = match pill_title {
                Some(TitleSource::Explicit(text)) if !text.is_empty() => {
                    SharedString::from(text.to_owned())
                }
                Some(TitleSource::Item(item_id)) => {
                    self.panels
                        .get(&item_id)
                        .map_or_else(SharedString::default, |p| {
                            self.detached_panel_title(item_id)
                                .unwrap_or_else(|| p.title_text(cx))
                        })
                }
                _ => SharedString::default(),
            };
            if resolved.is_empty()
                && let Some(DragSource::Floating(fl_id)) = source
            {
                self.title_for_floating(fl_id, cx)
            } else {
                resolved
            }
        } else {
            self.active_drag_title.clone()
        };
        OverlayRenderContext {
            surface,
            surface_bounds,
            hover_state: self.dockspace.active_drag_hover_state(),
            drag_source: source,
            drag_title: title,
            pointer_pos: pointer,
            drag_modifiers: self.active_drag_modifiers,
            docking_with_shift: self.docking_with_shift,
            can_float: source.is_some_and(|source| self.dockspace.can_float(source).is_ok()),
            overlay,
            measured_tab_gap_x: None,
            estimated_tab_gap_x: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatch_drag_update(
        &mut self,
        surface: SurfaceId,
        window_pos: Point<Pixels>,
        modifiers: Modifiers,
        surface_unoccluded: bool,
        window: &Window,
        cx: &mut App,
    ) -> Result<DragStatus, DockError> {
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(window_pos, origin);
        let mut desktop = self.sample_desktop(window, cx);
        let desktop_target = desktop.as_ref().and_then(|d| {
            (!d.over_foreign_window && !d.over_own_chrome)
                .then_some(d.hovered_surface.zip(d.hovered_local_pos))
                .flatten()
        });
        let desktop_occluded = desktop_target
            .is_some_and(|(target, pos)| !self.surface_is_unoccluded(target, pos, window, cx));
        if desktop_occluded && let Some(sample) = &mut desktop {
            sample.hovered_surface = None;
            sample.hovered_local_pos = None;
            sample.over_own_chrome = true;
        }
        // A captured pointer outside the element is not evidence of modal occlusion.
        let local_occluded = desktop.is_none() && bounds.contains(local) && !surface_unoccluded;
        let local_target = (desktop.is_none() && surface_unoccluded).then_some((surface, local));
        let target = desktop_target
            .filter(|_| !desktop_occluded)
            .or(local_target);
        let drag_modifiers =
            DragModifiers::from_keys(modifiers.shift, modifiers.alt, self.docking_with_shift);
        self.active_drag_modifiers = drag_modifiers;
        let slot_hit = target.map_or(TabSlotHit::Outside, |(surface, pos)| {
            self.tab_slot_at(surface, pos, self.dockspace.active_drag_source())
        });
        let tab_slot = match slot_hit {
            TabSlotHit::Gap(slot) if !drag_modifiers.suppress_docking => Some(slot),
            _ => None,
        };
        let update = DragUpdate {
            surface: local_target.map(|(surface, _)| surface),
            local_pos: local_target.map(|(_, point)| point),
            surface_bounds: local_target.map(|_| bounds),
            direction: self.direction,
            tab_slot,
            modifiers: drag_modifiers,
            now: self.now(cx),
            over_own_chrome: local_occluded
                || desktop_occluded
                || matches!(slot_hit, TabSlotHit::Blocked | TabSlotHit::NeedsResample),
            desktop,
        };
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
            detached: self.live_preview_mount.as_ref(),
        };
        let result = self.dockspace.update_drag(&update, &metrics);
        self.active_drag_status = result.as_ref().ok().cloned();
        // This verdict belongs to the frame under the pointer. Once the scroll
        // handle moves, the strip blocks subsequent hits until native prepaint.
        self.scroll_demand = FrameDemand::default();
        if self.last_pointer_state.is_some()
            && let Ok(status) = &result
            && let Some(dockspace::DragTarget::TabGap {
                surface: target_surface,
                tabs_node,
                ..
            }) = status.target
            && let Some((sid, pos)) = target
            && sid == target_surface
        {
            self.auto_scroll_tab_bar_at(sid, tabs_node, pos, self.now(cx));
        }
        self.drag_pointer = match result.as_ref().map(|status| status.hover_state) {
            Err(_) | Ok(DragHoverState::OwnChrome) => None,
            Ok(DragHoverState::OutsideWorkspace | DragHoverState::ForeignWindow) => {
                Some((surface, window_pos - origin))
            }
            Ok(_) => target
                .map(|(surface, pos)| (surface, point(px(pos.x() as f32), px(pos.y() as f32)))),
        };
        result
    }

    #[cfg_attr(
        not(any(test, feature = "test-support", feature = "native-multiview")),
        allow(clippy::unused_self)
    )]
    fn sample_desktop(&mut self, window: &Window, cx: &mut App) -> Option<DesktopDragInput> {
        if !self.desktop_drag_enabled {
            return None;
        }
        #[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
        if let Some(sampler) = &mut self.desktop_drag_sampler {
            let sample = sampler();
            return sample.map(|sample| {
                sample.normalize_surface_local(|sid| {
                    let (bounds, _) = self.surface_logical_bounds(sid);
                    Some(bounds.size())
                })
            });
        }
        #[cfg(feature = "native-multiview")]
        {
            let snapshots = self.snapshot_for_drag();
            sample_desktop_drag(&snapshots, window, cx)
        }
        #[cfg(not(feature = "native-multiview"))]
        {
            let _ = (window, cx);
            None
        }
    }

    fn surface_is_unoccluded(
        &self,
        surface: SurfaceId,
        local: LogicalPoint,
        window: &Window,
        cx: &mut App,
    ) -> bool {
        let Some(instance) = self.current_surface_instance(surface) else {
            return false;
        };
        let (_, origin) = self.surface_logical_bounds(surface);
        let pos = point(
            origin.x + px(local.x() as f32),
            origin.y + px(local.y() as f32),
        );
        self.surface_hit_at(instance, pos, Some(window), cx) == Some(true)
    }

    fn surface_hit_at(
        &self,
        instance: SurfaceInstance,
        pos: Point<Pixels>,
        current: Option<&Window>,
        cx: &mut App,
    ) -> Option<bool> {
        if !self.live_surface_instance(instance) {
            return Some(false);
        }
        let record = self.window_record(instance.surface())?;
        let hit = |window: &Window| self.surface_hit_in_window(instance.surface(), pos, window);
        if let Some(window) = current.filter(|window| self.matches_window(instance, window)) {
            Some(hit(window))
        } else {
            record.handle.update(cx, |_, window, _| hit(window)).ok()
        }
    }

    fn surface_hit_in_window(
        &self,
        surface: SurfaceId,
        pos: Point<Pixels>,
        window: &Window,
    ) -> bool {
        self.window_record(surface).is_some_and(|record| {
            record
                .drop_hitboxes
                .iter()
                .any(|hitbox| hitbox.is_hovered_at(pos, window))
        })
    }

    pub(super) fn is_dragged_floating(&self, floating: FloatingId) -> bool {
        self.dockspace.active_drag_source() == Some(DragSource::Floating(floating))
    }

    pub(super) fn schedule_hover_timer(&mut self, cx: &Context<Self>) {
        let deadline = self
            .scroll_demand
            .merge(FrameDemand {
                next_deadline: self.dockspace.next_timer_deadline(),
                ..FrameDemand::default()
            })
            .next_deadline;
        if self.hover_timer.as_ref().map(|(deadline, _)| *deadline) == deadline {
            return;
        }
        let session = self.current_session();
        self.hover_timer = deadline.map(|deadline| {
            let timer = cx
                .background_executor()
                .timer(deadline.saturating_sub(self.now(cx)));
            let task = cx.spawn(async move |ws, cx| {
                timer.await;
                let _ = ws.update(cx, |ws, cx| {
                    if ws.current_session() != session || !ws.core_is_current() {
                        return;
                    }
                    ws.hover_timer = None;
                    ws.scroll_demand = FrameDemand::default();
                    ws.resample_dwell_targets(cx);
                    ws.dockspace.poll_timers(ws.now(cx));
                    ws.sync_and_notify(cx);
                });
            });
            (deadline, task)
        });
    }

    fn resample_dwell_targets(&mut self, cx: &mut App) {
        if self.dockspace.is_dragging()
            && let Some((instance, position)) = self.last_pointer_state
        {
            let handle = self
                .window_record(instance.surface())
                .map(|record| record.handle);
            let sampled = self.live_surface_instance(instance)
                && handle.is_some_and(|handle| {
                    handle
                        .update(cx, |_, window, cx| {
                            if self.gesture_capture_lost(instance, window) {
                                self.cancel_gestures();
                                return;
                            }
                            let hit = self.surface_hit_at(instance, position, Some(window), cx)
                                == Some(true);
                            let _ = self.dispatch_drag_update(
                                instance.surface(),
                                position,
                                window.modifiers(),
                                hit,
                                window,
                                cx,
                            );
                        })
                        .is_ok()
                });
            if !sampled {
                self.dockspace.cancel_drag();
                self.clear_gesture_state();
            }
        }
        if let Some(pointer) = self.external_drag_pointer {
            let hit =
                self.surface_hit_at(pointer.instance, pointer.position, None, cx) == Some(true);
            let _ = self.refresh_external_drag(pointer, hit, cx);
        }
    }

    pub(super) fn now(&self, cx: &App) -> Duration {
        cx.background_executor()
            .now()
            .saturating_duration_since(self.epoch)
    }
}

pub(super) fn clip_unreachable_guides(
    overlay: &mut SolvedOverlay,
    layout: &SurfaceLayout,
    source: Option<DragSource>,
) {
    // Core excludes the dragged subtree from hit testing, exposing its parent.
    let excluded = match source {
        Some(
            DragSource::Tab {
                key: TabKey::Layout(node),
                ..
            }
            | DragSource::Tabs(node),
        ) => Some(node),
        _ => None,
    };
    overlay.guide_clusters.retain_mut(|cluster| {
        // Core handles upper layers. A nested layout also masks its parent's guides
        // within the same layer when the pointer would hit the child instead.
        if let GuideClusterScope::LocalNode(node) = cluster.scope
            && let Some(tabs) = layout.tabs(node)
            && let Some(TabKey::Layout(child)) = tabs.selected
            && Some(child) != excluded
        {
            cluster
                .buttons
                .retain(|button| button.bounds.intersect(tabs.content_bounds).is_none());
        }
        !cluster.buttons.is_empty()
    });
}
