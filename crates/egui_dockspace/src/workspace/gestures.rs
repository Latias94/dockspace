//! Docking and resize gestures, including native desktop drag sampling.

use super::EguiDockWorkspace;
use super::paint::{logical_bounds, to_egui_pos, to_local_point};
use super::surface::ViewerMetrics;
use super::tab_bar::TabBar;
use crate::multiview::invalidate_monitor_cache;
#[cfg(feature = "native-multiview")]
use crate::multiview::{NativeViewportHandles, TrackedSurfaceRect, sample_desktop_drag};
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;
#[cfg(feature = "native-multiview")]
use dockspace::SurfaceKind;
use dockspace::{
    DesktopDragInput, DockError, DragHoverState, DragModifiers, DragSource, DragStatus, DragUpdate,
    ExternalDropTarget, FloatingId, ItemId, LogicalPoint, LogicalRect, NodeId, SurfaceId,
    TabDropSlot, TabKey,
};
use dockspace_chrome::{AutoScrollConfig, AutoScrollStep};
use dockspace_host::{
    drag::resolve_external_tab_slot,
    drop_guard::{DragOrigin, DropFrame, PendingDropGuard},
    gesture::GesturePhase,
    press::{Button, PressOutcome, PressTracker},
    session::SessionStamp,
    timing::FrameDemand,
};
use egui::{Context, CursorIcon, Event, Id, Key, Modifiers, PointerButton, Pos2, Rect, Ui};
use std::collections::BTreeMap;
use std::time::Duration;

pub(super) struct Blocked;

pub(super) fn screen_point(pos: Pos2) -> LogicalPoint {
    LogicalPoint::new(f64::from(pos.x), f64::from(pos.y)).unwrap_or(LogicalPoint::ZERO)
}

const DRAG_SCROLL_EDGE_PT: f64 = 24.0;
const DRAG_SCROLL_SPEED_PT: f64 = 1000.0;

#[derive(Default)]
pub(super) enum Gesture {
    #[default]
    Idle,
    Armed(PendingDrag),
    Drag {
        surface: SurfaceId,
        title: String,
        last_status: Option<DragStatus>,
    },
    Resize {
        surface: SurfaceId,
        cursor: CursorIcon,
        moving: Option<FloatingId>,
        divider: Option<Id>,
    },
    External {
        surface: SurfaceId,
        target: Option<ExternalDropTarget>,
    },
}

impl Gesture {
    pub(super) fn surface(&self) -> Option<SurfaceId> {
        match *self {
            Self::Idle => None,
            Self::Armed(ref pending) => Some(pending.surface),
            Self::Drag { surface, .. }
            | Self::Resize { surface, .. }
            | Self::External { surface, .. } => Some(surface),
        }
    }

    pub(super) const fn blocks_widgets(&self) -> bool {
        matches!(
            self,
            Self::Drag { .. } | Self::Resize { .. } | Self::External { .. }
        )
    }
}

pub(super) struct PointerSample {
    pub(super) pos: Option<Pos2>,
    released: bool,
    down: bool,
    gone: bool,
    modifiers: Modifiers,
}

impl PointerSample {
    pub(super) fn read(ctx: &Context) -> Self {
        ctx.input(|input| {
            let release = input.events.iter().rev().find_map(|event| match event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers,
                } => Some((*pos, *modifiers)),
                _ => None,
            });
            Self {
                pos: release
                    .map(|(pos, _)| pos)
                    .or_else(|| input.pointer.latest_pos()),
                released: release.is_some(),
                down: input.pointer.primary_down(),
                gone: input.pointer.latest_pos().is_none()
                    && input
                        .events
                        .iter()
                        .any(|event| matches!(event, Event::PointerGone)),
                modifiers: release.map_or(input.modifiers, |(_, mods)| mods),
            }
        })
    }
}

pub(super) struct PendingDrag {
    surface: SurfaceId,
    press: PressTracker<DragSource>,
    title: String,
}

pub(super) struct CrossViewportDrop {
    guard: PendingDropGuard<egui::ViewportId>,
    pub(super) surface: SurfaceId,
    pub(super) first_target_pass: Option<u64>,
    point: LogicalPoint,
    modifiers: DragModifiers,
}

pub(super) type DesktopDragSampler = Box<dyn FnMut() -> Option<DesktopDragInput>>;

impl EguiDockWorkspace {
    /// Arms a docking drag from a custom frameless bare [`dockspace::DockNode::Pane`] header (or
    /// any item's tab) when the user presses primary pointer at `pointer_pos`.
    ///
    /// Returns `true` if `item` exists on `surface` and policy permits dragging it.
    pub fn arm_pane_drag(
        &mut self,
        surface: SurfaceId,
        item: ItemId,
        pointer_pos: Pos2,
        title: impl Into<String>,
    ) -> bool {
        self.reconcile_core_identity();
        let Some(loc) = self.dockspace.item_location(item) else {
            return false;
        };
        if loc.surface != surface || !loc.visible {
            return false;
        }
        let source = if loc.tab_index.is_some() {
            DragSource::Tab {
                tabs: loc.node,
                key: TabKey::Item(item),
            }
        } else {
            DragSource::Pane(loc.node)
        };
        self.arm_drag(surface, source, pointer_pos, title.into())
    }

    /// Starts an external data drag overlay (for example, dragging a file from a project tree onto
    /// `dockspace` 5-way drop guides without mutating workspace topology).
    pub fn begin_external_drag(
        &mut self,
        surface: SurfaceId,
        _title: impl Into<String>,
    ) -> Result<(), DockError> {
        self.reconcile_core_identity();
        if self.dockspace.surface_kind(surface).is_none() {
            return Err(DockError::UnknownSurface(surface));
        }
        let _ = self.cancel_active_gestures();
        self.gestures.begin_external_drag(&mut self.dockspace);
        self.gesture = Gesture::External {
            surface,
            target: None,
        };
        Ok(())
    }

    /// Returns whether an external data drag overlay is currently active.
    #[must_use]
    pub fn is_external_dragging(&self) -> bool {
        self.gestures.phase(&self.dockspace) == GesturePhase::ExternalDrag
    }

    /// Returns the most recently resolved [`ExternalDropTarget`] during an external drag.
    #[must_use]
    pub fn last_external_drop_target(&self) -> Option<ExternalDropTarget> {
        match self.gesture {
            Gesture::External { target, .. } if self.is_external_dragging() => target,
            _ => None,
        }
    }

    /// Ends an active external data drag overlay and returns the final resolved drop target.
    pub fn finish_external_drag(&mut self) -> Option<ExternalDropTarget> {
        self.reconcile_core_identity();
        if !self.is_external_dragging() {
            return None;
        }
        self.gesture = Gesture::Idle;
        let target = self.dockspace.clear_external_drag();
        self.gestures.end_external_drag(&mut self.dockspace);
        self.drain_core_outputs();
        target
    }

    /// Filters pinch and Ctrl/Command-wheel zoom while a docking gesture owns input.
    ///
    /// Call before passing each input batch to egui (e.g. in eframe's `raw_input_hook`).
    /// Once egui has processed the batch, its computed zoom delta is read-only.
    pub fn filter_raw_input(&self, input: &mut egui::RawInput) {
        if self.gesture.blocks_widgets() {
            input.events.retain(|event| match event {
                Event::Zoom(_) => false,
                Event::MouseWheel { modifiers, .. } => !modifiers.command && !modifiers.ctrl,
                _ => true,
            });
        }
    }

    // Process cancellation before geometry can short-circuit the pass.
    pub(super) fn check_gesture_input(
        &mut self,
        surface: SurfaceId,
        ctx: &Context,
        interactive: bool,
    ) {
        if self.gesture.surface() != Some(surface) {
            return;
        }
        let cancel = !interactive
            || ctx.input(|input| {
                input.key_pressed(Key::Escape)
                    || input.pointer.button_pressed(PointerButton::Secondary)
                    || !input.focused
                    || input.viewport().focused == Some(false)
                    || input.events.iter().any(|event| match event {
                        Event::WindowFocused(false) => true,
                        Event::PointerButton {
                            button,
                            pressed: false,
                            ..
                        } => *button != PointerButton::Primary,
                        _ => false,
                    })
            });
        if cancel {
            self.cancel_active_gestures();
        } else if matches!(self.gesture, Gesture::Armed(_))
            && ctx.input(|i| i.pointer.primary_pressed())
        {
            // A fresh down supersedes a pending drag, but keeps completed click history.
            self.gesture = Gesture::Idle;
        }
    }

    /// Cancels any active drag, resize, or external drag gesture cleanly.
    pub fn cancel_active_gestures(&mut self) -> bool {
        self.reconcile_core_identity();
        if self.discard_stale_cross_viewport_drop() {
            return false;
        }
        let had_armed = matches!(self.gesture, Gesture::Armed(_));
        let cancelled = self.gestures.cancel_all(&mut self.dockspace) || had_armed;
        self.gesture = Gesture::Idle;
        self.tab_press.cancel();
        self.middle_tab_press.cancel();
        self.pending_cross_viewport_drop = None;
        invalidate_monitor_cache();
        if cancelled {
            self.drain_core_outputs();
        }
        cancelled
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(super) fn step_active_gestures(
        &mut self,
        surface: SurfaceId,
        avail: Rect,
        now: Duration,
        ui: &Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
        tab_bars: &mut BTreeMap<NodeId, TabBar>,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) {
        let ctx = ui.ctx();
        let pointer = PointerSample::read(ctx);
        if pointer.gone && !pointer.released && self.is_external_dragging() {
            self.cancel_active_gestures();
            ctx.request_repaint();
            return;
        }
        if let Gesture::External { target, .. } = &mut self.gesture {
            *target = None;
            let metrics = ViewerMetrics {
                viewer: &*viewer,
                metrics: &style.metrics,
            };
            let mut desktop = self.sample_desktop(
                #[cfg(feature = "native-multiview")]
                handles,
            );
            let preview = if desktop.is_some() {
                let desktop_target = desktop
                    .as_mut()
                    .and_then(|sample| self.desktop_drop_target(sample, ctx));
                let metrics = ViewerMetrics {
                    viewer: &*viewer,
                    metrics: desktop_target
                        .and_then(|(sid, _)| self.surface_metrics.get(&sid))
                        .map_or(&style.metrics, |resolved| &resolved.0),
                };
                let hit = desktop_target.map_or(Ok(None), |(s, lp)| self.tab_slot_at(s, lp));
                let over_own_chrome = hit.is_err()
                    || desktop
                        .as_ref()
                        .is_some_and(|sample| sample.over_own_chrome);
                let tab_slot = resolve_external_tab_slot(hit.ok().flatten(), None, over_own_chrome);
                let update = DragUpdate {
                    over_own_chrome,
                    surface: None,
                    local_pos: None,
                    surface_bounds: None,
                    direction: self.direction,
                    tab_slot,
                    modifiers: DragModifiers::default(),
                    now,
                    desktop,
                };
                self.dockspace
                    .update_external_drag_sample(&update, &metrics)
                    .ok()
            } else {
                pointer
                    .pos
                    .and_then(|pos| self.dock_point(surface, pos, ctx))
                    .and_then(|local| {
                        let hit = self.tab_slot_at(surface, local);
                        let blocked = hit.is_err();
                        let slot = resolve_external_tab_slot(hit.ok().flatten(), None, blocked);
                        if blocked {
                            return None;
                        }
                        self.dockspace
                            .update_external_drag(
                                surface,
                                local,
                                logical_bounds(avail),
                                self.direction,
                                slot,
                                &metrics,
                                now,
                            )
                            .ok()
                    })
            };
            if let Some(preview) = preview {
                self.gesture = Gesture::External {
                    surface,
                    target: preview.target,
                };
            } else {
                self.dockspace.clear_external_drag();
            }
            self.drain_core_outputs();
            ctx.request_repaint();
            return;
        }

        if !pointer.released
            && (!pointer.down || (pointer.gone && !matches!(self.gesture, Gesture::Drag { .. })))
        {
            self.cancel_active_gestures();
            return;
        }
        let context = self.press_context(surface);
        if let Gesture::Armed(pending) = &mut self.gesture {
            let Some(PressOutcome::Drag(source, start)) = pointer
                .pos
                .map(|p| pending.press.motion(context, screen_point(p)))
            else {
                if pointer.released {
                    self.gesture = Gesture::Idle;
                }
                return;
            };
            let (grab, size) = self.drag_geometry_for_source(
                surface,
                source,
                to_local_point(Pos2::new(start.x() as f32, start.y() as f32), avail),
            );
            let Gesture::Armed(pending) = std::mem::take(&mut self.gesture) else {
                return;
            };
            self.tab_press.cancel();
            if let Ok(surface) = self.dockspace.begin_drag(source, grab, Some(size)) {
                self.gesture = Gesture::Drag {
                    surface,
                    title: pending.title,
                    last_status: None,
                };
                invalidate_monitor_cache();
            }
        }

        if let Gesture::Resize { moving, .. } = self.gesture {
            let local = pointer.pos.map(|pos| to_local_point(pos, avail));
            if pointer.modifiers.alt
                && let Some(fid) = moving
                && let Some(local) = local
            {
                let (grab, size) =
                    self.drag_geometry_for_source(surface, DragSource::Floating(fid), local);
                if let Ok(surface) = self
                    .dockspace
                    .transition_floating_move_to_drag(grab, Some(size))
                {
                    self.gesture = Gesture::Drag {
                        surface,
                        title: self.title_for_floating(fid, viewer, style),
                        last_status: None,
                    };
                    invalidate_monitor_cache();
                }
            }
            if matches!(self.gesture, Gesture::Resize { .. }) {
                let metrics = ViewerMetrics {
                    viewer: &*viewer,
                    metrics: &style.metrics,
                };
                if let Some(local) = local {
                    let _ = self.dockspace.update_resize(local, &metrics);
                }
                if pointer.released {
                    if self.dockspace.commit_resize().is_err() {
                        self.dockspace.cancel_resize();
                    }
                    self.gesture = Gesture::Idle;
                }
                self.drain_core_outputs();
                return;
            }
        }

        if matches!(self.gesture, Gesture::Drag { .. }) {
            let excluded = self.dockspace.active_drag_source();
            let drag_modifiers = DragModifiers::from_keys(
                pointer.modifiers.shift,
                pointer.modifiers.alt,
                self.docking_with_shift,
            );

            let mut desktop = self.sample_desktop(
                #[cfg(feature = "native-multiview")]
                handles,
            );
            if pointer.released && pointer.gone {
                desktop =
                    desktop.filter(|sample| sample.over_own_chrome || sample.over_foreign_window);
            }
            if pointer.pos.is_none() && desktop.is_none() {
                self.cancel_active_gestures();
                return;
            }
            let desktop_target = desktop
                .as_mut()
                .and_then(|sample| self.desktop_drop_target(sample, ctx));
            let local_target = if desktop.is_none() {
                pointer
                    .pos
                    .and_then(|pos| self.dock_point(surface, pos, ctx))
            } else {
                None
            };
            let target = desktop_target.or_else(|| local_target.map(|point| (surface, point)));

            let hit = target.map_or(Ok(None), |(s, lp)| self.tab_slot_at(s, lp));
            let over_own_chrome = hit.is_err()
                || desktop.as_ref().map_or_else(
                    || local_target.is_none() && pointer.pos.is_some_and(|pos| avail.contains(pos)),
                    |sample| sample.over_own_chrome,
                );
            let tab_slot = hit.ok().flatten();
            let mut update = DragUpdate {
                over_own_chrome,
                surface: local_target.map(|_| surface),
                local_pos: local_target,
                surface_bounds: local_target.map(|_| logical_bounds(avail)),
                direction: self.direction,
                tab_slot,
                modifiers: drag_modifiers,
                now,
                desktop,
            };
            let metrics = ViewerMetrics {
                viewer,
                metrics: target
                    .and_then(|(sid, _)| self.surface_metrics.get(&sid))
                    .map_or(&style.metrics, |resolved| &resolved.0),
            };
            let prepared = if let Some((id, point)) = target {
                let bounds = update
                    .desktop
                    .as_ref()
                    .and_then(|d| d.viewport(id))
                    .map_or_else(|| logical_bounds(avail), |v| v.logical_bounds);
                self.dockspace
                    .prepare_static_drag_frame(
                        id,
                        bounds,
                        self.direction,
                        &metrics,
                        &mut self.drag_buffers,
                    )
                    .and_then(|mut frame| {
                        let current = frame.layout();
                        if id == surface
                            && self.last_layouts.get(&id).is_none_or(|old| {
                                old.main != current.main
                                    || old.contained != current.contained
                                    || old.edge_docks != current.edge_docks
                                    || old.zoomed != current.zoomed
                            })
                        {
                            return Ok(None);
                        }
                        let mut status =
                            frame.update_drag(&update, dockspace::DragRestrictions::default())?;
                        if !pointer.released
                            && id == surface
                            && matches!(status.target, Some(dockspace::DragTarget::TabGap { .. }))
                            && let Some(slot) = tab_slot
                            && let Some(bar) = tab_bars.get_mut(&slot.tabs_node)
                            && let Some(clip) =
                                drag_header_clip(frame.layout(), slot.tabs_node, excluded)
                            && scroll_tabs_during_drag(point, bar, clip, ui, now)
                        {
                            // Projection is synchronous. Resample the gap before publishing a verdict.
                            self.tab_scroll_offsets
                                .insert(slot.tabs_node, bar.strip.scroll_offset);
                            self.last_tab_strips
                                .insert((surface, slot.tabs_node), bar.strip.clone());
                            self.chrome_states.entry(surface).or_default().set_strip(
                                surface,
                                slot.tabs_node,
                                bar.strip.clone(),
                            );
                            update.tab_slot = bar.strip.drop_hit_at_clipped(point, clip);
                            update.over_own_chrome = update.tab_slot.is_none();
                            status = frame
                                .update_drag(&update, dockspace::DragRestrictions::default())?;
                        }
                        Ok(Some(status))
                    })
            } else {
                self.dockspace.update_drag(&update, &metrics).map(Some)
            };
            let updated = match prepared {
                Ok(Some(status)) => Ok(status),
                Err(error) => Err(error),
                Ok(None) => {
                    // A host sizing callback can change geometry without a model revision.
                    let Some(fresh) = self.drag_buffers.take_layout() else {
                        self.cancel_active_gestures();
                        return;
                    };
                    *tab_bars = self.prepare_surface(&std::rc::Rc::new(fresh), ui, style, viewer);
                    let hit = target.map_or(Ok(None), |(sid, pos)| self.tab_slot_at(sid, pos));
                    update.over_own_chrome = hit.is_err();
                    update.tab_slot = hit.ok().flatten();
                    self.dockspace.update_drag(
                        &update,
                        &ViewerMetrics {
                            viewer,
                            metrics: &style.metrics,
                        },
                    )
                }
            };
            if let Some((target_surf, _)) = desktop_target
                && target_surf != surface
                && let Some(viewport) = self
                    .surface_mounts
                    .get(&target_surf)
                    .and_then(|mount| mount.viewport)
            {
                ctx.request_repaint_of(viewport);
            }
            if let Gesture::Drag { last_status, .. } = &mut self.gesture {
                *last_status = updated.as_ref().ok().cloned();
            }
            if pointer.released {
                let accepted = updated
                    .ok()
                    .filter(|status| status.hover_state == DragHoverState::Target)
                    .and_then(|status| status.target);
                if let Some(target) = accepted
                    && let Some((surface, point)) = desktop_target
                    && let Some(mount) = self.surface_mounts.get(&surface)
                    && let Some(viewport) = mount.viewport
                    && viewport != ctx.viewport_id()
                {
                    let mut local = DragUpdate::local(
                        surface,
                        point,
                        logical_bounds(mount.rect),
                        self.direction,
                        now,
                    );
                    local.modifiers = drag_modifiers;
                    // The dwell hint is consumed by the live sample. Selection can change
                    // while the exact gap (including visible order) remains unchanged.
                    local.tab_slot = update.tab_slot.map(|slot| TabDropSlot {
                        hovered_tab: None,
                        ..slot
                    });
                    if let Some(origin) = self.drag_origin()
                        && let Some(frame) = self.drop_frame(surface)
                        && let Ok(layout) = self.dockspace.solve_into(
                            surface,
                            logical_bounds(mount.rect),
                            self.direction,
                            &ViewerMetrics {
                                viewer,
                                metrics: self
                                    .surface_metrics
                                    .get(&surface)
                                    .map_or(&style.metrics, |r| &r.0),
                            },
                            &mut self.drag_buffers,
                        )
                        && let Some(overlay) = &layout.overlay
                        && let Some(guard) = PendingDropGuard::internal(
                            &self.dockspace,
                            origin,
                            frame,
                            &local,
                            target,
                            overlay,
                        )
                    {
                        self.pending_cross_viewport_drop = Some(CrossViewportDrop {
                            guard,
                            surface,
                            point,
                            modifiers: drag_modifiers,
                            first_target_pass: None,
                        });
                    } else {
                        self.finish_tab_drag(false, ctx);
                    }
                } else {
                    self.finish_tab_drag(accepted.is_some(), ctx);
                }
            }
            self.drain_core_outputs();
            ctx.request_repaint();
        }
    }

    pub(super) fn discard_stale_cross_viewport_drop(&mut self) -> bool {
        if self
            .pending_cross_viewport_drop
            .take_if(|drop| !drop.guard.matches_drag(&self.dockspace))
            .is_some()
        {
            self.gesture = Gesture::Idle;
            return true;
        }
        false
    }

    fn drag_origin(&self) -> Option<DragOrigin<egui::ViewportId>> {
        let id = self
            .dockspace
            .drag_source_surface(self.dockspace.active_drag_source()?)
            .ok()?;
        Some(DragOrigin {
            instance: self.surface_instance(id),
            viewport: self.viewport_id(id),
        })
    }

    fn drop_frame(&self, id: SurfaceId) -> Option<DropFrame<egui::ViewportId>> {
        let mount = self.surface_mounts.get(&id)?;
        Some(DropFrame {
            stamp: SessionStamp {
                session: self.session.session(),
                instance: self.surface_instance(id),
            },
            viewport: mount.viewport?,
            origin: LogicalPoint::new(f64::from(mount.rect.min.x), f64::from(mount.rect.min.y))
                .ok()?,
            size: logical_bounds(mount.rect).size(),
            scale: f64::from(mount.pixels_per_point),
            blocked: !mount.allows_interaction,
            needs_slot_resample: false,
        })
    }

    pub(super) fn confirm_cross_viewport_drop(
        &mut self,
        mut drop: CrossViewportDrop,
        ctx: &Context,
        now: Duration,
        metrics: &ViewerMetrics<'_, impl PaneViewer>,
    ) -> bool {
        if !drop.guard.matches_drag(&self.dockspace) {
            self.gesture = Gesture::Idle;
            return false;
        }
        let surface = drop.surface;
        let rect = self.surface_mounts[&surface].rect;
        let valid = self
            .drop_frame(surface)
            .zip(self.drag_origin())
            .is_some_and(|(frame, origin)| {
                frame.viewport == ctx.viewport_id()
                    && self
                        .dock_point(surface, to_egui_pos(drop.point, rect), ctx)
                        .is_some()
                    && self.tab_slot_at(surface, drop.point).is_ok_and(|slot| {
                        let mut update = DragUpdate::local(
                            surface,
                            drop.point,
                            logical_bounds(rect),
                            self.direction,
                            now,
                        );
                        update.modifiers = drop.modifiers;
                        update.tab_slot = slot.map(|slot| TabDropSlot {
                            hovered_tab: None,
                            ..slot
                        });
                        drop.guard.verify_internal(
                            &mut self.dockspace,
                            &origin,
                            &frame,
                            &update,
                            metrics,
                        )
                    })
            });
        // Immediate children can run several egui passes within one parent pass.
        // Allow the destination a full pass to present any newly opened modal.
        let pass = if self.host_effects.is_none() && surface != self.dockspace.primary_surface() {
            ctx.cumulative_pass_nr_for(ctx.parent_viewport_id())
        } else {
            ctx.cumulative_pass_nr()
        };
        if valid && drop.first_target_pass.is_none_or(|first| first == pass) {
            drop.first_target_pass = Some(pass);
            self.pending_cross_viewport_drop = Some(drop);
            ctx.request_repaint();
            return false;
        }
        self.finish_tab_drag(valid, ctx);
        self.drain_core_outputs();
        true
    }

    pub(super) fn finish_tab_drag(&mut self, valid: bool, ctx: &Context) {
        if !valid || self.dockspace.commit_drag().is_err() {
            self.dockspace.cancel_drag();
        }
        self.gesture = Gesture::Idle;
        invalidate_monitor_cache();
        for surface in self.dockspace.surfaces_iter() {
            ctx.request_repaint_of(self.viewport_id(surface));
        }
    }

    fn desktop_drop_target(
        &self,
        sample: &mut DesktopDragInput,
        ctx: &Context,
    ) -> Option<(SurfaceId, LogicalPoint)> {
        if !sample.over_foreign_window
            && !sample.over_own_chrome
            && let Some((sid, point)) = sample.hovered_surface.zip(sample.hovered_local_pos)
            && let Some(mount) = self.surface_mounts.get(&sid)
            && self
                .dock_point(sid, to_egui_pos(point, mount.rect), ctx)
                .is_some()
        {
            return Some((sid, point));
        }
        if !sample.over_foreign_window && sample.hovered_surface.is_some() {
            sample.over_own_chrome = true;
        }
        sample.hovered_surface = None;
        sample.hovered_local_pos = None;
        None
    }

    fn sample_desktop(
        &mut self,
        #[cfg(feature = "native-multiview")] handles: Option<&impl NativeViewportHandles>,
    ) -> Option<DesktopDragInput> {
        if let Some(sampler) = &mut self.desktop_drag_sampler {
            let sample = sampler();
            return sample.map(|sample| {
                sample.normalize_surface_local(|sid| {
                    let mount = self.surface_mounts.get(&sid)?;
                    dockspace::LogicalSize::new(
                        f64::from(mount.rect.width()),
                        f64::from(mount.rect.height()),
                    )
                    .ok()
                })
            });
        }
        #[cfg(feature = "native-multiview")]
        if self.native_tear_off_available
            && let Some(handles) = handles
        {
            let mut tracked = BTreeMap::new();
            for (&sid, mount) in &self.surface_mounts {
                if !matches!(
                    self.dockspace.surface_kind(sid),
                    Some(SurfaceKind::Main | SurfaceKind::PopOut)
                ) {
                    continue;
                }
                let Some(viewport_id) = mount.viewport else {
                    continue;
                };
                tracked.insert(
                    sid,
                    TrackedSurfaceRect {
                        viewport_id,
                        widget_rect: mount.rect,
                        pixels_per_point: mount.pixels_per_point,
                        native_pixels_per_point: mount.native_pixels_per_point,
                        is_focused: mount.focused,
                    },
                );
            }
            let prov_vid = self
                .provisional
                .as_ref()
                .map(|p| self.viewport_id(p.surface()));
            return sample_desktop_drag(&tracked, prov_vid, handles);
        }
        None
    }

    // A blocked header consumes the sample. Only Outside may fall back to a body drop.
    pub(super) fn tab_slot_at(
        &self,
        surface: SurfaceId,
        local: LogicalPoint,
    ) -> Result<Option<TabDropSlot>, Blocked> {
        let Some(layout) = self.last_layouts.get(&surface) else {
            return Ok(None);
        };
        let avail = self.surface_mounts[&surface].rect;
        let owner = self.hit_owner(layout, local);
        if !matches!(owner, Some(dockspace::SurfaceHitOwner::Floating(_)))
            && layout.edge_docks.iter().any(|dock| {
                self.drawer_toggle_rect(surface, dock, avail)
                    .is_some_and(|r| r.contains(to_egui_pos(local, avail)))
                    || (dock.is_island()
                        && dock.open
                        && !dock.auto_collapsed
                        && dock.resize_handle.is_some_and(|r| r.contains(local)))
            })
        {
            return Err(Blocked);
        }
        let Some(tree) = owner.and_then(|owner| layout.owner_tree(owner)) else {
            return Ok(None);
        };
        for tabs in tree.tabs.iter().rev() {
            if !tabs
                .header_bounds
                .is_some_and(|header| header.contains(local))
            {
                continue;
            }
            let Some(strip) = self.last_tab_strips.get(&(surface, tabs.node)) else {
                continue;
            };
            if self
                .used_tab_suffixes
                .get(&(surface, tabs.node))
                .is_some_and(|r| r.contains(local))
            {
                return Err(Blocked);
            }
            if let Some(clip) =
                drag_header_clip(layout, tabs.node, self.dockspace.active_drag_source())
                && clip.contains(local)
            {
                let Some(slot) = strip.drop_hit_at_clipped(local, clip) else {
                    return Err(Blocked);
                };
                // In a short group the painted compass can overlap its own strip.
                // Let core resolve a direct hit on the guide above the insertion gap.
                let guide_hit = layout.overlay.as_ref().is_some_and(|overlay| {
                    overlay.guide_clusters.iter().any(|cluster| {
                        cluster.scope == dockspace::GuideClusterScope::LocalNode(tabs.node)
                            && cluster
                                .buttons
                                .iter()
                                .any(|button| button.enabled && button.bounds.contains(local))
                    })
                });
                return Ok((!guide_hit).then_some(slot));
            }
        }
        Ok(None)
    }

    pub(super) fn arm_drag(
        &mut self,
        surface: SurfaceId,
        source: DragSource,
        start_pos: Pos2,
        title: String,
    ) -> bool {
        if !matches!(self.gesture, Gesture::Idle) || self.dockspace.can_drag(source).is_err() {
            return false;
        }
        let mut press = super::press_tracker();
        press.press(
            self.press_context(surface),
            source,
            Button::Primary,
            dockspace_host::press::PointerSample {
                point: screen_point(start_pos),
                now: Duration::ZERO,
            },
            Some(1),
            true,
        );
        self.gesture = Gesture::Armed(PendingDrag {
            surface,
            press,
            title,
        });
        true
    }

    pub(super) fn drag_geometry_for_source(
        &self,
        surface: SurfaceId,
        source: DragSource,
        local_pos: LogicalPoint,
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
        let title_height = self
            .surface_metrics
            .get(&surface)
            .map_or(28.0, |resolved| f64::from(resolved.0.floating_title_height));
        let grab = bounds.map_or_else(
            || LogicalPoint::new(24.0, title_height * 0.5).unwrap_or(LogicalPoint::ZERO),
            |r| {
                let gx = (local_pos.x() - r.x()).clamp(16.0, (w - 16.0).max(16.0));
                let gy = (local_pos.y() - r.y()).clamp(title_height.min(8.0), title_height);
                LogicalPoint::new(gx, gy).unwrap_or(LogicalPoint::ZERO)
            },
        );
        (grab, (w, h))
    }
}

fn drag_header_clip(
    layout: &dockspace::SurfaceLayout,
    node: NodeId,
    excluded: Option<DragSource>,
) -> Option<LogicalRect> {
    layout.visible_header_bounds(node).or_else(|| {
        // Match the chrome hit test when lifting the top layer exposes a hidden header.
        if !layout.has_visible_tab_header_excluding(node, excluded?) {
            return None;
        }
        layout
            .tabs(node)?
            .header_bounds?
            .intersect(layout.layer_for_node(node)?.clip_bounds)
    })
}

fn scroll_tabs_during_drag(
    point: LogicalPoint,
    bar: &mut TabBar,
    clip: LogicalRect,
    ui: &Ui,
    now: Duration,
) -> bool {
    let strip = &mut bar.strip;
    let Some(viewport) = strip.viewport.intersect(clip) else {
        return false;
    };
    let dt = ui.input(|i| i.stable_dt).clamp(0.0, 0.05);
    let step: AutoScrollStep = AutoScrollConfig {
        edge_extent: DRAG_SCROLL_EDGE_PT,
        points_per_second: DRAG_SCROLL_SPEED_PT,
        ..Default::default()
    }
    .step(
        viewport,
        point,
        strip.direction,
        strip.scroll_offset,
        strip.max_scroll_offset,
        Duration::from_secs_f32(dt),
    );
    let demand = FrameDemand::scroll(now, step);
    if let Some(deadline) = demand.next_deadline {
        ui.ctx().request_repaint_after(deadline.saturating_sub(now));
    }
    if demand.resample_pointer {
        bar.measured.reproject_into(
            strip.header_bounds,
            step.next_offset,
            strip.direction,
            strip,
        );
    }
    demand.resample_pointer
}

pub(super) fn pointer_press(ctx: &Context, button: PointerButton) -> Option<Pos2> {
    ctx.input(|input| {
        input.events.iter().rev().find_map(|event| match *event {
            Event::PointerButton {
                pos,
                button: actual,
                pressed: true,
                ..
            } if actual == button => Some(pos),
            _ => None,
        })
    })
}

pub(super) fn any_pointer_press(ctx: &Context) -> Option<Pos2> {
    ctx.input(|input| {
        input.events.iter().rev().find_map(|event| match *event {
            Event::PointerButton {
                pos,
                button: PointerButton::Primary | PointerButton::Secondary | PointerButton::Middle,
                pressed: true,
                ..
            } => Some(pos),
            _ => None,
        })
    })
}

pub(super) fn pointer_click(ctx: &Context, button: PointerButton) -> Option<Pos2> {
    ctx.input(|input| {
        if !input.pointer.button_clicked(button) {
            return None;
        }
        input.events.iter().rev().find_map(|event| match *event {
            Event::PointerButton {
                pos,
                button: actual,
                pressed: false,
                ..
            } if actual == button => Some(pos),
            _ => None,
        })
    })
}

pub(super) fn resize_drag_points(
    response: &egui::Response,
    avail: Rect,
) -> Option<(LogicalPoint, LogicalPoint)> {
    if !response.drag_started_by(PointerButton::Primary) {
        return None;
    }
    response.ctx.input(|input| {
        let position = input.pointer.interact_pos()?;
        let origin = input.pointer.press_origin().unwrap_or(position);
        Some((
            to_local_point(origin, avail),
            to_local_point(position, avail),
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::{EdgeInsets, LogicalSize, PhysicalRect, ScaleFactor, ViewportSnapshot};

    #[test]
    fn normalization_preserves_desktop_mapping_and_all_window_metadata() {
        let viewport = |surface, x, dpi, insets, focused| {
            let window = PhysicalRect::new(x, 120.0, 800.0, 600.0).unwrap();
            ViewportSnapshot::with_chrome_insets(
                surface,
                window,
                window,
                LogicalSize::new(800.0, 600.0).unwrap(),
                insets,
                ScaleFactor::new(1.0).unwrap(),
                ScaleFactor::new(dpi).unwrap(),
                focused,
            )
            .unwrap()
        };
        let source = viewport(
            SurfaceId::const_new::<1>(),
            -900.0,
            1.5,
            EdgeInsets::uniform(8.0),
            true,
        );
        let target = viewport(
            SurfaceId::const_new::<2>(),
            100.0,
            2.0,
            EdgeInsets::new(48.0, 64.0, 0.0, 0.0),
            false,
        );
        let point = LogicalPoint::new(58.0, 74.0).unwrap();
        let cursor = target.local_to_desktop(point).unwrap();
        let sample = DesktopDragInput::normalize_surface_local(
            DesktopDragInput {
                cursor,
                hovered_surface: Some(target.surface),
                hovered_local_pos: Some(point),
                over_foreign_window: false,
                over_own_chrome: false,
                monitors: vec![],
                viewports: vec![source, target],
            },
            |_| None,
        );
        let local = LogicalPoint::new(10.0, 10.0).unwrap();
        assert_eq!(sample.hovered_local_pos, Some(local));
        assert_eq!(sample.viewports[1].local_to_desktop(local).unwrap(), cursor);
        assert_eq!(
            sample.viewports,
            [
                ViewportSnapshot {
                    logical_bounds: LogicalRect::new(0.0, 0.0, 784.0, 584.0).unwrap(),
                    ..source
                },
                ViewportSnapshot {
                    logical_bounds: LogicalRect::new(0.0, 0.0, 752.0, 536.0).unwrap(),
                    ..target
                },
            ]
        );
    }
}
