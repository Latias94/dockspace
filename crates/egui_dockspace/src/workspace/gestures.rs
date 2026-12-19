//! Docking and resize gestures, including native desktop drag sampling.

use super::EguiDockWorkspace;
use super::paint::{logical_bounds, to_egui_pos, to_local_point};
use super::surface::ViewerMetrics;
use super::tab_bar::{TabBar, drawer_for_tabs};
use crate::multiview::invalidate_monitor_cache;
#[cfg(feature = "native-multiview")]
use crate::multiview::{NativeViewportHandles, TrackedSurfaceRect, sample_desktop_drag};
use crate::pane::PaneViewer;
use crate::style::EguiDockStyle;
#[cfg(feature = "native-multiview")]
use dockspace::SurfaceKind;
use dockspace::{
    DesktopDragInput, DockError, DragHoverState, DragModifiers, DragSource, DragTarget, DragUpdate,
    ExternalDropTarget, FloatingId, ItemId, LogicalPoint, LogicalRect, NodeId, SurfaceHitOwner,
    SurfaceId, TabDropSlot, TabKey,
};
use dockspace_chrome::TabDropHit;
use egui::{Context, CursorIcon, Event, Id, Key, Modifiers, PointerButton, Pos2, Rect, Ui};
use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::time::Duration;

pub(super) struct Blocked;

const DRAG_THRESHOLD_PT: f32 = 5.0;
const DRAG_SCROLL_EDGE_PT: f64 = 24.0;
const DRAG_SCROLL_SPEED_PT: f64 = 1000.0;

// Mounted layouts start at zero. Shift the point and work area together so their
// desktop mapping stays unchanged, including points just outside the work area.
fn normalize_desktop_sample(
    mut sample: DesktopDragInput,
    mounted_size: impl Fn(SurfaceId) -> Option<dockspace::LogicalSize>,
) -> DesktopDragInput {
    for viewport in &mut sample.viewports {
        let bounds = viewport.logical_bounds;
        if sample.hovered_surface == Some(viewport.surface)
            && let Some(point) = sample.hovered_local_pos
        {
            if !bounds.contains(point) {
                if !sample.over_foreign_window {
                    sample.over_own_chrome = true;
                }
                sample.hovered_surface = None;
                sample.hovered_local_pos = None;
            } else if bounds.min() != LogicalPoint::ZERO {
                sample.hovered_local_pos =
                    LogicalPoint::new(point.x() - bounds.x(), point.y() - bounds.y()).ok();
            }
        }
        let size = mounted_size(viewport.surface)
            .filter(|mounted| {
                (mounted.width() - bounds.width()).abs() <= 1e-3
                    && (mounted.height() - bounds.height()).abs() <= 1e-3
            })
            .unwrap_or_else(|| bounds.size());
        viewport.logical_bounds = LogicalRect::from_min_size(LogicalPoint::ZERO, size)
            .expect("a validated rectangle has finite dimensions");
    }
    sample
}

#[derive(Default)]
pub(super) enum Gesture {
    #[default]
    Idle,
    Armed(PendingDrag),
    Drag {
        surface: SurfaceId,
        title: String,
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

#[derive(Clone, Debug)]
pub(super) struct PendingDrag {
    surface: SurfaceId,
    source: DragSource,
    start_pos: Pos2,
    title: String,
}

pub(super) struct CrossViewportDrop {
    drag_id: NonZeroU64,
    source: DragSource,
    pub(super) surface: SurfaceId,
    pub(super) first_target_pass: Option<u64>,
    viewport: egui::ViewportId,
    origin: Pos2,
    point: LogicalPoint,
    modifiers: DragModifiers,
    target: DragTarget,
    preview: (Option<SurfaceHitOwner>, Option<LogicalRect>),
    gap: Option<MeasuredGap>,
}

impl CrossViewportDrop {
    fn matches_drag(&self, core: &dockspace::Dockspace) -> bool {
        core.active_drag_id() == Some(self.drag_id)
            && core.active_drag_source() == Some(self.source)
    }
}

#[derive(PartialEq)]
struct MeasuredGap {
    surface: SurfaceId,
    tabs_node: NodeId,
    index: usize,
    header: LogicalRect,
    before: Option<TabKey>,
    after: Option<TabKey>,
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
        self.gesture = Gesture::External {
            surface,
            target: None,
        };
        Ok(())
    }

    /// Returns whether an external data drag overlay is currently active.
    #[must_use]
    pub fn is_external_dragging(&self) -> bool {
        self.core_is_current() && matches!(self.gesture, Gesture::External { .. })
    }

    /// Returns the most recently resolved [`ExternalDropTarget`] during an external drag.
    #[must_use]
    pub fn last_external_drop_target(&self) -> Option<ExternalDropTarget> {
        match self.gesture {
            Gesture::External { target, .. } if self.core_is_current() => target,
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
        self.drain_core_outputs();
        target
    }

    /// Cancels any active drag, resize, or external drag gesture cleanly.
    pub fn cancel_active_gestures(&mut self) -> bool {
        self.reconcile_core_identity();
        if self.discard_stale_cross_viewport_drop() {
            return false;
        }
        let cancelled = !matches!(self.gesture, Gesture::Idle)
            || self.dockspace.is_dragging()
            || self.dockspace.is_resizing();
        self.gesture = Gesture::Idle;
        self.tab_press = None;
        self.middle_tab_press = None;
        self.pending_cross_viewport_drop = None;
        self.dockspace.cancel_all_gestures();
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
        let cancel = ctx.input(|input| {
            input.key_pressed(Key::Escape)
                || input.pointer.button_pressed(PointerButton::Secondary)
                || !input.focused
                || input.viewport().focused == Some(false)
                || input
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::WindowFocused(false)))
        });
        if cancel {
            self.cancel_active_gestures();
            return;
        }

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
                let update = DragUpdate {
                    over_own_chrome,
                    surface: None,
                    local_pos: None,
                    surface_bounds: None,
                    direction: self.direction,
                    tab_slot: hit.ok().flatten(),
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
                        let slot = self.tab_slot_at(surface, local).ok()?;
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
        if let Gesture::Armed(pending) = &self.gesture {
            if !pointer
                .pos
                .is_some_and(|pos| pos.distance(pending.start_pos) >= DRAG_THRESHOLD_PT)
            {
                if pointer.released {
                    self.gesture = Gesture::Idle;
                }
                return;
            }
            let (grab, size) = self.drag_geometry_for_source(
                pending.surface,
                pending.source,
                to_local_point(pending.start_pos, avail),
            );
            let Gesture::Armed(pending) = std::mem::take(&mut self.gesture) else {
                return;
            };
            self.tab_press = None;
            if let Ok(surface) = self.dockspace.begin_drag(pending.source, grab, Some(size)) {
                self.gesture = Gesture::Drag {
                    surface,
                    title: pending.title,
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
            let drag_modifiers = DragModifiers {
                suppress_docking: self.docking_with_shift != pointer.modifiers.shift,
                preserve_group_as_layout_tab: pointer.modifiers.alt,
            };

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
            let updated = self.dockspace.update_drag(&update, &metrics);
            if let Some((target_surf, _)) = desktop_target
                && target_surf != surface
                && let Some(viewport) = self
                    .surface_mounts
                    .get(&target_surf)
                    .and_then(|mount| mount.viewport)
            {
                ctx.request_repaint_of(viewport);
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
                    if let Some(preview) = self.drop_preview(surface, mount.rect, &metrics)
                        && let Some(drag_id) = self.dockspace.active_drag_id()
                        && let Some(source) = self.dockspace.active_drag_source()
                    {
                        self.pending_cross_viewport_drop = Some(CrossViewportDrop {
                            drag_id,
                            source,
                            surface,
                            point,
                            viewport,
                            origin: mount.rect.min,
                            modifiers: drag_modifiers,
                            target,
                            preview,
                            gap: tab_slot.and_then(|slot| self.measured_gap(slot)),
                            first_target_pass: None,
                        });
                    } else {
                        self.finish_tab_drag(false, ctx);
                    }
                } else {
                    self.finish_tab_drag(accepted.is_some(), ctx);
                }
            } else if updated.as_ref().is_ok_and(|status| {
                matches!(status.target, Some(dockspace::DragTarget::TabGap { .. }))
            }) && let Some((_, local)) = target
                && let Some(slot) = tab_slot.filter(|slot| slot.surface == surface)
                && let Some(bar) = tab_bars.get_mut(&slot.tabs_node)
                && self.scroll_tabs_during_drag(slot, local, bar, ui, style, viewer)
            {
                // The insertion marker and the next release must use the strip we paint now.
                let hit = self.tab_slot_at(surface, local);
                update.over_own_chrome = hit.is_err();
                update.tab_slot = hit.ok().flatten();
                let _ = self.dockspace.update_drag(
                    &update,
                    &ViewerMetrics {
                        viewer,
                        metrics: &style.metrics,
                    },
                );
            }
            self.drain_core_outputs();
            ctx.request_repaint();
        }
    }

    pub(super) fn discard_stale_cross_viewport_drop(&mut self) -> bool {
        if self
            .pending_cross_viewport_drop
            .take_if(|drop| !drop.matches_drag(&self.dockspace))
            .is_some()
        {
            self.gesture = Gesture::Idle;
            return true;
        }
        false
    }

    fn drop_preview(
        &self,
        surface: SurfaceId,
        rect: Rect,
        metrics: &ViewerMetrics<'_, impl PaneViewer>,
    ) -> Option<(Option<SurfaceHitOwner>, Option<LogicalRect>)> {
        let overlay = self
            .dockspace
            .solve(surface, logical_bounds(rect), self.direction, metrics)
            .ok()?
            .overlay?;
        overlay
            .drop_allowed
            .then_some((overlay.target_owner, overlay.drop_preview))
    }

    fn measured_gap(&self, slot: TabDropSlot) -> Option<MeasuredGap> {
        let tabs = self.last_layouts.get(&slot.surface)?.tabs(slot.tabs_node)?;
        let key = |index: usize| tabs.members.get(index).map(|member| member.key);
        Some(MeasuredGap {
            surface: slot.surface,
            tabs_node: slot.tabs_node,
            index: slot.index,
            header: tabs.header_bounds?,
            before: slot.index.checked_sub(1).and_then(key),
            after: key(slot.index),
        })
    }

    pub(super) fn confirm_cross_viewport_drop(
        &mut self,
        mut drop: CrossViewportDrop,
        ctx: &Context,
        now: Duration,
        metrics: &ViewerMetrics<'_, impl PaneViewer>,
    ) -> bool {
        if !drop.matches_drag(&self.dockspace) {
            self.gesture = Gesture::Idle;
            return false;
        }
        let surface = drop.surface;
        let rect = self.surface_mounts[&surface].rect;
        let valid = self.dockspace.active_drag_hover_state() == Some(DragHoverState::Target)
            && drop.viewport == ctx.viewport_id()
            && drop.origin == rect.min
            && self
                .dock_point(surface, to_egui_pos(drop.point, rect), ctx)
                .is_some()
            && self.tab_slot_at(surface, drop.point).is_ok_and(|slot| {
                if slot.and_then(|slot| self.measured_gap(slot)) != drop.gap
                    || (matches!(drop.target, DragTarget::TabGap { .. }) && drop.gap.is_none())
                {
                    return false;
                }
                let mut update = DragUpdate::local(
                    surface,
                    drop.point,
                    logical_bounds(rect),
                    self.direction,
                    now,
                );
                update.modifiers = drop.modifiers;
                update.tab_slot = slot;
                self.dockspace
                    .update_drag(&update, metrics)
                    .is_ok_and(|status| {
                        status.hover_state == DragHoverState::Target
                            && status.target == Some(drop.target)
                            && self.drop_preview(surface, rect, metrics) == Some(drop.preview)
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
        for surface in self.dockspace.surfaces() {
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
                normalize_desktop_sample(sample, |sid| {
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
                .map(|p| self.viewport_id(p.surface));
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
        if !matches!(
            layout.topmost_hit_owner(local),
            Some(dockspace::SurfaceHitOwner::Floating(_))
        ) && layout.edge_docks.iter().any(|dock| {
            self.drawer_toggle_rect(surface, dock, avail)
                .is_some_and(|r| r.contains(to_egui_pos(local, avail)))
                || (dock.is_island()
                    && dock.open
                    && !dock.auto_collapsed
                    && dock.resize_handle.is_some_and(|r| r.contains(local)))
        }) {
            return Err(Blocked);
        }
        let Some(tree) = self.hit_tree(layout, local) else {
            return Ok(None);
        };
        for tabs in tree.tabs.iter().rev() {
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
            match strip.drop_slot_at(surface, tabs.node, local) {
                TabDropHit::Outside => {}
                TabDropHit::Blocked => return Err(Blocked),
                TabDropHit::Gap(slot) => {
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
        }
        Ok(None)
    }

    fn scroll_tabs_during_drag(
        &mut self,
        slot: TabDropSlot,
        point: LogicalPoint,
        bar: &mut TabBar,
        ui: &Ui,
        style: &EguiDockStyle,
        viewer: &mut impl PaneViewer,
    ) -> bool {
        let strip = &bar.strip;
        let factor = strip.edge_scroll_factor(point, DRAG_SCROLL_EDGE_PT);
        let dt = f64::from(ui.input(|input| input.stable_dt)).clamp(0.0, 0.05);
        let offset = (strip.scroll_offset + factor * DRAG_SCROLL_SPEED_PT * dt)
            .clamp(0.0, strip.max_scroll_offset);
        if (offset - strip.scroll_offset).abs() <= f64::EPSILON {
            return false;
        }
        let layout = &self.last_layouts[&slot.surface];
        let Some(tabs) = layout.tabs(slot.tabs_node) else {
            return false;
        };
        let Some(header) = tabs.header_bounds else {
            return false;
        };
        self.tab_scroll_offsets.insert(tabs.node, offset);
        *bar = self.prepare_tab_bar(
            slot.surface,
            tabs,
            header,
            drawer_for_tabs(layout, tabs),
            ui,
            style,
            viewer,
        );
        self.last_tab_strips
            .insert((slot.surface, tabs.node), bar.strip.clone());
        true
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
        self.gesture = Gesture::Armed(PendingDrag {
            surface,
            source,
            start_pos,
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

    pub(super) fn drag_source_items(&self) -> Vec<ItemId> {
        let Some(source) = self.dockspace.active_drag_source() else {
            return Vec::new();
        };
        self.dockspace
            .items_in_drag_source(source)
            .unwrap_or_default()
    }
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
        let sample = normalize_desktop_sample(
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
