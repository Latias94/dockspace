//! Local and desktop drop targeting, external drags, and hover dwell.

use std::time::Duration;

#[cfg(feature = "native-multiview")]
use dockspace::SurfaceKind;
use dockspace::{
    DesktopDragInput, DockError, DragHoverState, DragModifiers, DragSource, DragStatus, DragTarget,
    DragUpdate, ExternalDragPreview, ExternalDropTarget, FloatingId, GuideClusterScope,
    LogicalPoint, SolvedOverlay, SurfaceId, SurfaceLayout, TabDropSlot, TabGapIndicator, TabKey,
    TabMemberInfo,
};
use gpui::{App, Bounds, Context, Modifiers, Pixels, Point, SharedString, Window, point, px};

use crate::multiview_bridge::point_to_logical;
#[cfg(feature = "native-multiview")]
use crate::multiview_bridge::sample_desktop_drag;
use crate::skin::OverlayRenderContext;

use super::tab_bars::TabSlotHit;
use super::{DockWorkspace, ExternalDragPointer, SurfaceInstance, WorkspaceMetrics};

// GPUI records layout and tab geometry relative to the mounted element, even when
// the host reports work areas in window-local coordinates.
#[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
fn normalize_desktop_sample(
    mut sample: DesktopDragInput,
    mounted_size: impl Fn(SurfaceId) -> Option<dockspace::LogicalSize>,
) -> DesktopDragInput {
    for viewport in &mut sample.viewports {
        let bounds = viewport.logical_bounds;
        if sample.hovered_surface == Some(viewport.surface)
            && let Some(pos) = sample.hovered_local_pos
        {
            if !bounds.contains(pos) {
                if !sample.over_foreign_window {
                    sample.over_own_chrome = true;
                }
                sample.hovered_surface = None;
                sample.hovered_local_pos = None;
            } else if bounds.min() != LogicalPoint::ZERO {
                sample.hovered_local_pos =
                    LogicalPoint::new(pos.x() - bounds.x(), pos.y() - bounds.y()).ok();
            }
        }
        let size = mounted_size(viewport.surface)
            .filter(|mounted| {
                (mounted.width() - bounds.width()).abs() <= 1e-3
                    && (mounted.height() - bounds.height()).abs() <= 1e-3
            })
            .unwrap_or_else(|| bounds.size());
        viewport.logical_bounds = dockspace::LogicalRect::from_min_size(LogicalPoint::ZERO, size)
            .expect("validated viewport size");
    }
    sample
}

#[derive(PartialEq)]
struct TabGapContext {
    gap: TabGapIndicator,
    visible_tab_keys: Vec<TabKey>,
    before: Option<TabKey>,
    after: Option<TabKey>,
}

impl TabGapContext {
    fn at(layout: &SurfaceLayout, target: ExternalDropTarget) -> Option<Self> {
        let index = target.tab_index?;
        let tabs = layout.tabs(target.node?)?;
        let gap = TabGapIndicator {
            tabs_node: tabs.node,
            index,
            header_bounds: tabs.header_bounds?,
        };
        Self::new(gap, &tabs.members)
    }

    fn new(gap: TabGapIndicator, members: &[TabMemberInfo]) -> Option<Self> {
        let (before, after) = members.split_at_checked(gap.index)?;
        Some(Self {
            gap,
            visible_tab_keys: members
                .iter()
                .filter(|member| member.visible)
                .map(|member| member.key)
                .collect(),
            before: before.last().map(|member| member.key),
            after: after.first().map(|member| member.key),
        })
    }
}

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
        let surface = pointer.instance.surface;
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(pointer.position, origin);
        let slot_hit = if hit {
            self.tab_slot_at(surface, local, None)
        } else {
            TabSlotHit::Blocked
        };
        let slot = match slot_hit {
            TabSlotHit::Gap(slot) => Some(slot),
            TabSlotHit::Outside => pointer.tab_slot.filter(|slot| {
                let Some(layout) = self.last_layouts.get(&surface) else {
                    return false;
                };
                let Some(tabs) = layout.tabs(slot.tabs_node) else {
                    return false;
                };
                let Some(owner) = layout.owner_for_root(tabs.root) else {
                    return false;
                };
                // Prefer measured bar geometry when present; otherwise verify pointer sits inside
                // that container's visible header on the topmost hit layer with a valid gap index.
                let has_measured_bar = self
                    .measured_tab_bars
                    .get(&surface)
                    .is_some_and(|bars| bars.iter().any(|bar| bar.node == slot.tabs_node));
                !has_measured_bar
                    && slot.surface == surface
                    && slot.index <= tabs.members.len()
                    && layout.topmost_hit_owner(local) == Some(owner)
                    && tabs
                        .header_bounds
                        .is_some_and(|header| header.contains(local))
            }),
            TabSlotHit::Blocked => {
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
    /// The external drop handler runs outside the workspace borrow.
    pub fn finish_external_drag(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ExternalDropTarget> {
        self.ensure_bound_core(cx);
        let pointer = self.external_drag_pointer.take();
        let mut accepted_overlay = None;
        if commit {
            if let Some(pointer) = pointer {
                let hit = self.surface_hit_at(pointer.instance, pointer.position, Some(window), cx)
                    == Some(true);
                match self.refresh_external_drag(pointer, hit, cx) {
                    Ok(preview) => accepted_overlay = Some(preview.overlay),
                    Err(_) => {
                        self.dockspace.clear_external_drag();
                    }
                }
            } else {
                self.dockspace.clear_external_drag();
            }
        }
        let target = self.dockspace.clear_external_drag();
        if commit
            && let Some(overlay) = accepted_overlay
            && let (Some(pointer), Some(target), Some(handler)) =
                (pointer, target, self.external_drop_handler.clone())
        {
            let viewport_size = window.viewport_size();
            let scale_factor = window.scale_factor().to_bits();
            let direction = self.direction;
            let accepted_gap = self
                .last_layout(target.surface)
                .and_then(|frame| TabGapContext::at(frame, target));
            let weak = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                let Some(ws) = weak.upgrade() else {
                    return;
                };
                // Cross-window hit testing needs mutable App access. Drop both entity
                // borrows before handing control to a possibly reentrant application.
                let hit = ws.update(cx, |ws, cx| {
                    window.viewport_size() == viewport_size
                        && window.scale_factor().to_bits() == scale_factor
                        && ws.direction == direction
                        && ws.live_surface_instance(pointer.instance)
                        && ws.last_layout(pointer.instance.surface).is_some()
                        && ws.surface_hit_at(pointer.instance, pointer.position, Some(window), cx)
                            == Some(true)
                });
                if hit
                    && ws.read(cx).external_drop_matches(
                        pointer,
                        target,
                        accepted_gap.as_ref(),
                        &overlay,
                        cx,
                    )
                {
                    handler(target, window, cx);
                }
            });
        }
        self.sync_and_notify(cx);
        target
    }

    fn external_drop_matches(
        &self,
        pointer: ExternalDragPointer,
        target: ExternalDropTarget,
        accepted_gap: Option<&TabGapContext>,
        accepted_overlay: &SolvedOverlay,
        cx: &App,
    ) -> bool {
        let surface = pointer.instance.surface;
        if !self.live_surface_instance(pointer.instance) || target.surface != surface {
            return false;
        }
        let (bounds, origin) = self.surface_logical_bounds(surface);
        let local = point_to_logical(pointer.position, origin);
        let mut update = DragUpdate::local(surface, local, bounds, self.direction, self.now(cx));
        update.tab_slot = match self.tab_slot_at(surface, local, None) {
            TabSlotHit::Gap(slot) => Some(slot),
            TabSlotHit::Outside => None,
            TabSlotHit::Blocked => return false,
        };
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
            detached: self.live_preview_mount.as_ref(),
        };
        let Ok(preview) = self.dockspace.resolve_external_drop(&update, &metrics) else {
            return false;
        };
        if preview.target != Some(target) {
            return false;
        }
        if target.tab_index.is_none() {
            return preview.overlay.target_owner == accepted_overlay.target_owner
                && preview.overlay.drop_preview == accepted_overlay.drop_preview;
        }
        // A same-tick edit may precede prepaint. The resolver supplies fresh header
        // geometry, while the live members reveal changes on either side of the gap.
        let Some(gap) = preview.overlay.tab_gap else {
            return false;
        };
        accepted_gap.is_some()
            && self
                .last_layout(surface)
                .and_then(|frame| TabGapContext::at(frame, target))
                .as_ref()
                == accepted_gap
            && self
                .dockspace
                .tabs_members(gap.tabs_node)
                .and_then(|members| TabGapContext::new(gap, &members))
                .as_ref()
                == accepted_gap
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
                    .filter(|pointer| pointer.instance.surface == surface)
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
            match source {
                Some(DragSource::Tab {
                    key: TabKey::Item(item_id),
                    ..
                }) => self
                    .panels
                    .get(&item_id)
                    .map_or_else(SharedString::default, |p| {
                        self.detached_panel_title(item_id)
                            .unwrap_or_else(|| p.title_text(cx))
                    }),
                Some(DragSource::Floating(fl_id)) => self.title_for_floating(fl_id, cx),
                _ => SharedString::default(),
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
        let drag_modifiers = DragModifiers {
            suppress_docking: if self.docking_with_shift {
                !modifiers.shift
            } else {
                modifiers.shift
            },
            preserve_group_as_layout_tab: modifiers.alt,
        };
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
                || matches!(slot_hit, TabSlotHit::Blocked),
            desktop,
        };
        let metrics = WorkspaceMetrics {
            panels: &self.panels,
            skin: &self.skin,
            cx,
            detached: self.live_preview_mount.as_ref(),
        };
        let result = self.dockspace.update_drag(&update, &metrics);
        if let Ok(status) = &result
            && let Some(DragTarget::TabGap {
                surface, tabs_node, ..
            }) = status.target
            && let Some((_, pos)) = target.filter(|(target_surface, _)| *target_surface == surface)
        {
            self.auto_scroll_tab_bar_at(surface, tabs_node, pos);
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
                normalize_desktop_sample(sample, |sid| {
                    let (bounds, _) = self.surface_logical_bounds(sid);
                    Some(bounds.size())
                })
            });
        }
        #[cfg(feature = "native-multiview")]
        {
            let snapshots = self.windows.snapshot_for_drag(|instance| {
                self.live_surface_instance(instance).then(|| {
                    self.dockspace.surface_kind(instance.surface) == Some(SurfaceKind::Provisional)
                })
            });
            sample_desktop_drag(&snapshots, window, cx).map(|sample| {
                normalize_desktop_sample(sample, |sid| {
                    let (bounds, _) = self.surface_logical_bounds(sid);
                    Some(bounds.size())
                })
            })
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
        let record = self.windows.windows.get(&instance)?;
        let hit = |window: &Window| {
            record
                .drop_hitboxes
                .iter()
                .any(|hitbox| hitbox.is_hovered_at(pos, window))
        };
        if let Some(window) = current.filter(|window| self.matches_window(instance, window)) {
            Some(hit(window))
        } else {
            record.handle.update(cx, |_, window, _| hit(window)).ok()
        }
    }

    pub(super) fn is_dragged_floating(&self, floating: FloatingId) -> bool {
        self.dockspace.active_drag_source() == Some(DragSource::Floating(floating))
    }

    pub(super) fn schedule_hover_timer(&mut self, cx: &Context<Self>) {
        let deadline = self.dockspace.next_timer_deadline();
        if self.hover_timer.as_ref().map(|(deadline, _)| *deadline) == deadline {
            return;
        }
        let session = self.host_session;
        self.hover_timer = deadline.map(|deadline| {
            let timer = cx
                .background_executor()
                .timer(deadline.saturating_sub(self.now(cx)));
            let task = cx.spawn(async move |ws, cx| {
                timer.await;
                let _ = ws.update(cx, |ws, cx| {
                    if ws.host_session != session || !ws.core_is_current() {
                        return;
                    }
                    ws.hover_timer = None;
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
                .window_record(instance.surface)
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
                                instance.surface,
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
